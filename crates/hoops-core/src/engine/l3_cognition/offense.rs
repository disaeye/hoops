// 进攻模块：持球人决策编排与动作执行（突破、传球、投篮启动）。
// 本模块只读取公开球场观测（双方场上位置、速度、动作与球）与本队剧本，不读取对方私有防守计划。

use crate::canonical_le_bytes::quantize_mm;
use crate::engine::SimulationEngine;
use crate::execution_hooks;
use crate::model::{PnrAuditEvent, SUB_DS_UNITS};
use crate::physics::pass;
use crate::resolve::{
    apply_badges_for_hook, compute_shot_probabilities, weak_hand_finish, ShotEvalInputs, ShotForm,
};
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::{canonical_actor_id, player_fatigue};
use crate::rules::{compute_shot_clock_reset, set_clocks_exact_ds, ShotClockScenario};
use crate::tactics::{
    choose_screen_rub_sign, compute_ball_screen_geometry, evaluate_advantage_3v3_read,
    evaluate_clutch_hierarchy, evaluate_drive_arrival_advantage, evaluate_offensive_identity,
    evaluate_pnr_2v2_read, evaluate_pump_fake_duel, evaluate_shot_window_at_release,
    legal_actions_for_holder, observe_pnr_coverage, pump_fake_is_legal, Advantage3v3Read,
    CandidateAction, ClutchHierarchyRead, DuelPlayerKinematics, EpvEvaluator,
    ObservedPnrCoverage, OffensiveIdentityModulation, Pnr2v2Read, Public3v3Player, PublicPnrPlayer,
    TeamIdentityProfile,
};
use crate::{config_ir::*, enums::*, events::*, state::*};

// Preserve the established public path while state lives outside engine execution.
pub(in crate::engine) use super::offense_kinematics::{
    ActiveTeammatePairs, OffenseKinematicTarget, OffensePlan, OffenseTargetContext,
    TargetSeparationContext, OFF_SCREEN_PAIR_MIN_SEP_M,
};
pub(in crate::engine) use super::offense_possession::select_initial_play;
pub use super::offense_possession::{
    ato_window_is_open, select_offensive_play, ATO_PLAY_ID, ATO_SELECTION_MAX_SHOT_CLOCK_DS,
    ATO_WEIGHT_MULTIPLIER,
};
pub use super::offense_scoring::select_pass_kind;
use super::offense_scoring::{HandlerEpvScoreContext, HandlerHazardContext, HandlerWpScoreContext};
use super::offense_shooting::{shot_action_for, shot_windup_for};
pub use crate::intent_state::SwitchIsoState;

#[derive(Clone, Copy)]
struct HandlerExecutionContext {
    off_idx: usize,
    def_idx: usize,
    off_side: CommandSide,
    owner_slot: CourtSlot,
    owner_r: u8,
    rank: usize,
    def_rank: usize,
    nearest_def_slot: u8,
    nearest_def_r: u8,
    ox: f64,
    oy: f64,
    attack_dir: f64,
    min_def_d: f64,
    second_def_d: f64,
    in_backcourt_phase: bool,
    pass_age: u32,
    cid: u8,
    screener: Option<u8>,
    observed_coverage: Option<PnrCoverageKind>,
    form: ShotForm,
    shot_action: PlayerActionState,
    windup_ticks: u8,
    is_catch_and_shoot: bool,
    def_steal_attr: f64,
    handler_bh_attr: f64,
    shooter_speed_attr: f64,
}

struct HandlerDiagnosticSnapshot<'a> {
    off_idx: usize,
    owner_slot: u8,
    owner_r: u8,
    rank: usize,
    ox: f64,
    oy: f64,
    handler_speed_m_s: f64,
    handler_yaw_rad: f64,
    dist_rim: f64,
    nearest_def_r: u8,
    min_def_d: f64,
    second_def_d: f64,
    in_backcourt_phase: bool,
    pre_catch_scanned: bool,
    drive_delta_t_ms: i16,
    contest_at_release_cm: u16,
    shot_window_clear: bool,
    defender_closeout_overshoot: bool,
    observed_pnr_coverage: ObservedPnrCoverage,
    pnr_screen_angle_quality: f64,
    pnr_roller_advantage_cm: i16,
    help_pull_count: u8,
    advantage_pass_target_open_cm: u16,
    extra_pass_window: bool,
    team_identity_profile: TeamIdentityProfile,
    clutch_hierarchy_active: bool,
    pump_fake_active: bool,
    switch_iso_active: bool,
    mode: &'static str,
    scored: &'a [(CandidateAction, f64)],
    chosen_action: Option<String>,
    window_state: &'static str,
    source: &'static str,
    transition_reason: &'static str,
    intent_interrupt_reason: Option<&'static str>,
    applied_action: Option<String>,
    veto_reason: Option<&'static str>,
}

impl SimulationEngine {
    pub(in crate::engine) fn evaluate_own_offensive_identity_and_clutch(
        &self,
        off_idx: usize,
    ) -> (OffensiveIdentityModulation, ClutchHierarchyRead) {
        let on_court: [Option<&CompiledPlayerSnapshot>; 5] = core::array::from_fn(|pos| {
            let r = self.state.team_states[off_idx].active_lineup_slots[pos];
            if r == ROSTER_IDX_NONE {
                None
            } else {
                let rank = usize::from(r).saturating_sub(off_idx * 15);
                self.teams[off_idx].players.get(rank)
            }
        });
        let team_identity = evaluate_offensive_identity(
            &self.teams[off_idx].tactics,
            self.state.active_pace[off_idx],
            &on_court,
        );
        let clutch_read = evaluate_clutch_hierarchy(
            self.state.quarter,
            self.state.game_clock_ds,
            self.state.team_states[off_idx].score_on_court,
            self.state.team_states[1 - off_idx].score_on_court,
            &on_court,
        );
        (team_identity, clutch_read)
    }

    fn record_handler_diagnostic(&mut self, snap: HandlerDiagnosticSnapshot<'_>) {
        let Some(max_candidates) = self
            .diagnostic_probe
            .as_ref()
            .filter(|p| p.config.matches(self.state.sim_tick, snap.owner_r))
            .map(|p| p.config.max_candidates)
        else {
            return;
        };

        let p = &self.state.players[usize::from(snap.owner_r)];
        let player_name = self.teams[snap.off_idx]
            .players
            .get(snap.rank)
            .map(|pl| pl.display_name.clone())
            .unwrap_or_else(|| format!("roster_{}", snap.owner_r));
        let record = crate::engine::DecisionDiagnosticRecord {
            tick: self.state.sim_tick,
            possession_id: self.state.possession_id,
            team_side: snap.off_idx as u8,
            player_roster_idx: snap.owner_r,
            player_name,
            perception: crate::engine::DiagnosticPerceptionStage {
                ball_holder_roster_idx: snap.owner_r,
                ball_holder_slot: snap.owner_slot,
                ball_pos_m: [snap.ox, snap.oy],
                handler_speed_m_s: snap.handler_speed_m_s,
                handler_yaw_rad: snap.handler_yaw_rad,
                dist_to_rim_m: snap.dist_rim,
                nearest_def_roster_idx: snap.nearest_def_r,
                nearest_def_dist_m: snap.min_def_d,
                second_def_dist_m: snap.second_def_d,
                shot_clock_ds: self.state.shot_clock_ds,
                game_clock_ds: self.state.game_clock_ds,
                quarter: self.state.quarter,
                in_backcourt_phase: snap.in_backcourt_phase,
                pre_catch_scanned: snap.pre_catch_scanned,
                drive_delta_t_ms: snap.drive_delta_t_ms,
                contest_at_release_cm: snap.contest_at_release_cm,
                shot_window_clear: snap.shot_window_clear,
                defender_closeout_overshoot: snap.defender_closeout_overshoot,
                observed_pnr_coverage: snap.observed_pnr_coverage.as_str().to_owned(),
                pnr_screen_angle_quality: (snap.pnr_screen_angle_quality * 1000.0).round() / 1000.0,
                pnr_roller_advantage_cm: snap.pnr_roller_advantage_cm,
                help_pull_count: snap.help_pull_count,
                advantage_pass_target_open_cm: snap.advantage_pass_target_open_cm,
                extra_pass_window: snap.extra_pass_window,
                team_identity_profile: snap.team_identity_profile.as_str().to_owned(),
                clutch_hierarchy_active: snap.clutch_hierarchy_active,
            },
            opportunity: crate::engine::DiagnosticOpportunityStage {
                mode: snap.mode.to_owned(),
                legal_count: snap.scored.len(),
                top_candidates:
                    crate::engine::probes::decision_diagnostic_probe::top_candidate_scores(
                        snap.scored,
                        max_candidates,
                    ),
            },
            decision: crate::engine::DiagnosticDecisionStage {
                chosen_action: snap.chosen_action,
                window_state: snap.window_state.to_owned(),
                source: snap.source.to_owned(),
                feet_set_ticks: p.feet_set_ticks,
                cadence_ticks: p.decision_clock.last_cadence_ticks,
                next_eval_tick: p.decision_clock.next_eval_tick,
            },
            intent: crate::engine::DiagnosticIntentStage {
                active_play_id: self.state.active_play_id[snap.off_idx].as_str().to_owned(),
                play_phase_idx: self.state.play_phase_idx[snap.off_idx],
                play_status: self.intent.play_status[snap.off_idx].as_str().to_owned(),
                action_state: format!("{:?}", p.action_state),
                action_timer_ds: p.action_timer_ds,
                hold_active: self.intent.hold_commitments[snap.off_idx].is_some(),
                follow_play_active: self.intent.follow_play_carry[snap.off_idx].is_some(),
                switch_iso_active: snap.switch_iso_active,
                transition_reason: snap.transition_reason.to_owned(),
                intent_interrupt_reason: snap.intent_interrupt_reason.map(str::to_owned),
                pump_fake_active: snap.pump_fake_active,
            },
            execution: crate::engine::DiagnosticExecutionStage {
                applied_action: snap.applied_action,
                veto_reason: snap.veto_reason.map(str::to_owned),
            },
        };

        if let Some(probe) = self.diagnostic_probe.as_mut() {
            probe.push(record);
        }
    }

    pub(in crate::engine) fn evaluate_ball_handler_decision(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        owner_slot: u8,
        owner_r: u8,
        (ox, oy): (f64, f64),
        attack_dir: f64,
    ) -> Result<(), RngBudgetExceeded> {
        // Validate the handler slot once at entry; `HandlerExecutionContext` and
        // `PassFlightContext` carry the typed `CourtSlot` cleanly without re-checking.
        let owner_slot_checked =
            CourtSlot::try_from_raw(owner_slot).expect("ball handler must be a court slot 0..10");
        let owner_slot = owner_slot_checked.raw();
        #[cfg(test)]
        crate::engine::clutch_probe::entered(owner_r);
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let rank = (owner_r as usize) - off_idx * 15;
        let cid = canonical_actor_id(self.canonical_team_ids[off_idx], rank);

        let uninitialized_cadence_overdue = {
            let clutch_active = self.state.quarter >= 4
                && self.state.game_clock_ds <= 1200
                && self.state.team_states[0]
                    .score_on_court
                    .abs_diff(self.state.team_states[1].score_on_court)
                    <= 5;
            let onball_attrs = self.teams[off_idx]
                .players
                .get(rank)
                .map(|p| p.attributes.0);
            let owner_p = &mut self.state.players[owner_r as usize];
            let had_uninitialized_cadence = owner_p.decision_clock.last_cadence_ticks == 0 || owner_p.decision_clock.next_eval_tick == 0;
            owner_p.feet_set_ticks = owner_p.feet_set_ticks.saturating_add(1);
            if owner_p.action_timer_ds > 0 {
                owner_p.action_timer_ds -= 1;
            }
            if let Some(attrs) = onball_attrs {
                // Latch per-ownership cadence at catch (feet_set_ticks == 1) and refresh on
                // cadence boundaries with neutral 0.5 jitter so `first_eval_ticks` is monotonic
                // and never skipped by per-tick +/-1 oscillation.
                let refresh_cadence = owner_p.feet_set_ticks == 1
                    || owner_p.decision_clock.last_cadence_ticks == 0
                    || self.state.sim_tick >= owner_p.decision_clock.next_eval_tick;
                if refresh_cadence {
                    let cadence = owner_p.decision_clock.compute_cadence(
                        &attrs,
                        crate::decision::DecisionRoleContext::OnBall,
                        owner_p.cumulative_stamina,
                        owner_p.burst_energy,
                        owner_p.contact_recovery_ticks,
                        clutch_active,
                        0.5,
                    );
                    owner_p.decision_clock.last_cadence_ticks = cadence;
                    owner_p.decision_clock.next_eval_tick =
                        self.state.sim_tick.saturating_add(u32::from(cadence));
                }
            }
            had_uninitialized_cadence
                && owner_p.feet_set_ticks >= u16::from(owner_p.decision_clock.last_cadence_ticks.max(2))
        };

        if self.maybe_commit_intentional_foul(
            off_idx,
            def_idx,
            off_side,
            owner_slot,
            owner_r,
            (ox, oy),
        ) {
            return Ok(());
        }

        let mut min_def_d = 9.0_f64;
        let mut second_def_d = 9.0_f64;
        let mut nearest_def_slot = (def_idx * 5) as u8;
        let mut nearest_def_r = self.state.team_states[def_idx].active_lineup_slots[0];
        for p_pos in 0..5 {
            let d_slot = (def_idx * 5 + p_pos) as u8;
            let dr = self.state.team_states[def_idx].active_lineup_slots[p_pos];
            if dr != ROSTER_IDX_NONE {
                let d = libm::hypot(
                    self.state.players[dr as usize].x_m - ox,
                    self.state.players[dr as usize].y_m - oy,
                );
                if d < min_def_d {
                    second_def_d = min_def_d;
                    min_def_d = d;
                    nearest_def_slot = d_slot;
                    nearest_def_r = dr;
                } else if d < second_def_d {
                    second_def_d = d;
                }
            }
        }
        Self::update_switch_iso(
            &mut self.intent.switch_iso[off_idx],
            &self.state,
            &self.teams,
            off_idx,
            owner_r,
            (nearest_def_r, min_def_d),
        );
        let read = self.intent.switch_iso[off_idx];
        let switch_iso_active = if read.ticks_left > 0 && read.guard == Some(nearest_def_r) {
            let side = Self::policy_side(off_idx);
            let has_custom_read = self.decision_router.has_custom_provider_for_actor(
                side,
                Some(owner_r),
                crate::decision::DecisionKind::OnBallDecision,
            );
            let mut router_override = None;
            if self.decision_router.should_invoke_for_actor(
                side,
                Some(owner_r),
                crate::decision::DecisionKind::OnBallDecision,
            ) {
                let mut ctx = std::collections::BTreeMap::new();
                ctx.insert("sub_decision".to_string(), "switch_iso_read".to_string());
                ctx.insert("ticks_left".to_string(), read.ticks_left.to_string());
                ctx.insert("small_vs_big".to_string(), read.small_vs_big.to_string());
                let legal = vec![
                    crate::decision::LegalAction {
                        id: "attack_mismatch".to_string(),
                        label: "Attack Mismatch".to_string(),
                        description: "Exploit the switch mismatch in isolation".to_string(),
                        code_score: Some(1.0),
                    },
                    crate::decision::LegalAction {
                        id: "stay_in_set".to_string(),
                        label: "Stay In Set".to_string(),
                        description: "Keep running the called play instead of hunting the switch"
                            .to_string(),
                        code_score: Some(0.35),
                    },
                ];
                let mut rng = || 0.5;
                if let Some(chosen_id) = self.invoke_decision(
                    off_idx,
                    crate::decision::DecisionKind::OnBallDecision,
                    Some(owner_r),
                    "Decide whether to attack the switch mismatch or stay in the offensive set.",
                    legal,
                    ctx,
                    &mut rng,
                ) {
                    if has_custom_read {
                        router_override = Some(chosen_id == "attack_mismatch");
                    }
                }
            }
            if let Some(v) = router_override {
                v
            } else {
                let observation = execution_hooks::SwitchReadObservation {
                    player: self.player_policy_observation(off_idx, owner_r),
                    ticks_left: read.ticks_left,
                    small_vs_big: read.small_vs_big,
                };
                let proposed = execution_hooks::decide_without_rng(
                    self.policies.at_player::<execution_hooks::OnBallRead>(
                        observation.player,
                        self.player_policy_slot(observation.player.roster),
                    ),
                    &observation,
                    &[false, true],
                    &(),
                    |_| Some(true),
                    |_| true,
                );
                self.accept_policy::<execution_hooks::OnBallRead>(off_idx, proposed)
                    .unwrap_or(false)
            }
        } else {
            false
        };
        let mut branch = self.state.pnr_read_branch[off_idx];
        if switch_iso_active || read.ticks_left == 0 {
            Self::flag_switch_iso_read(&mut self.intent.switch_iso[off_idx], &mut branch);
        } else if read.flagged {
            branch = 0;
            self.intent.switch_iso[off_idx].flagged = false;
        }
        self.state.pnr_read_branch[off_idx] = branch;
        let dist_rim = self.geom.dist_to_rim(ox, oy, attack_dir);
        let rim_help = if dist_rim <= 3.0 {
            (1.0 - second_def_d / 3.4).clamp(0.0, 1.0) * 0.35
        } else {
            0.0
        };
        let (base_primary_c, _closeout_blowby) =
            if self.shot_kinematics.is_some() && nearest_def_r != ROSTER_IDX_NONE {
                let nd = &self.state.players[usize::from(nearest_def_r)];
                let assess = crate::resolve::assess_defender_contest_kinematics(
                    (nd.x_m, nd.y_m),
                    (nd.vx_m_s, nd.vy_m_s),
                    nd.facing_rad,
                    nd.z_m,
                    nd.vz_m_s,
                    (ox, oy),
                );
                (
                    (1.0 - min_def_d / 2.6).clamp(0.0, 1.0) * assess.contest_scale,
                    assess.closeout_blowby,
                )
            } else {
                ((1.0 - min_def_d / 2.6).clamp(0.0, 1.0), 0.0)
            };
        let in_backcourt_phase = !self.state.ball_in_frontcourt || (ox * attack_dir) < 0.9;
        let atk_duel = DuelPlayerKinematics::from_state(
            &self.state.players[usize::from(owner_r)],
            &self.teams[off_idx].players[rank],
            &self.tunables,
            false,
        );
        let def_duel = (nearest_def_r != ROSTER_IDX_NONE).then(|| {
            let def_rank = usize::from(nearest_def_r) % 15;
            DuelPlayerKinematics::from_state(
                &self.state.players[usize::from(nearest_def_r)],
                &self.teams[def_idx].players[def_rank],
                &self.tunables,
                true,
            )
        });
        let est_release_z = atk_duel.standing_reach_m + 0.16;
        let est_windup = self.tunables.physics.shot_release_duration_ds.max(2) as u8;
        let shot_window = evaluate_shot_window_at_release(
            &atk_duel,
            def_duel.as_ref(),
            est_release_z,
            est_windup,
        );
        let mut best_drive_adv = evaluate_drive_arrival_advantage(
            &self.geom,
            attack_dir,
            0,
            &atk_duel,
            def_duel.as_ref(),
        );
        for c in 1u8..=2 {
            let adv = evaluate_drive_arrival_advantage(
                &self.geom,
                attack_dir,
                c,
                &atk_duel,
                def_duel.as_ref(),
            );
            if adv.delta_t_s > best_drive_adv.delta_t_s {
                best_drive_adv = adv;
            }
        }
        let drive_delta_t_ms = best_drive_adv.delta_t_ms();
        let contest_at_release_cm = shot_window.contest_at_release_cm;
        let shot_window_clear = shot_window.shot_window_clear;
        let defender_closeout_overshoot =
            shot_window.defender_closeout_overshoot || best_drive_adv.defender_overshoot_risk;
        let c_geom = (base_primary_c + rim_help).clamp(0.0, 1.0);

        // Phase 3: Detect active ball screener & evaluate 2v2 PnR read strictly from public state.
        let screener = if in_backcourt_phase {
            None
        } else {
            let obs_screener = self.screen_observations.iter().find_map(|obs| {
                obs.and_then(|o| (o.on_ball && o.beneficiary == owner_r).then_some(o.screener))
            });
            let play_screener = if self.intent.play_status[off_idx].is_terminal() {
                None
            } else {
                self.playbooks
                    .iter()
                    .find(|play| play.play_id == self.state.active_play_id[off_idx])
                    .and_then(|play| {
                        play.phases
                            .get(usize::from(self.state.play_phase_idx[off_idx]))
                    })
                    .and_then(|phase| {
                        phase
                            .actions
                            .iter()
                            .position(|action| action.0 == 2 || action.0 == 3)
                    })
                    .and_then(|role| {
                        self.state.slot_bindings[off_idx]
                            .slot_for_role(role)
                            .and_then(|pos| {
                                self.state.team_states[off_idx].active_lineup_slots.get(pos)
                            })
                    })
                    .copied()
                    .filter(|&r| r != ROSTER_IDX_NONE && r != owner_r)
            };
            let planted_screener = self.state.team_states[off_idx]
                .active_lineup_slots
                .iter()
                .copied()
                .filter(|&r| r != ROSTER_IDX_NONE && r != owner_r)
                .filter(|&r| {
                    let sp = &self.state.players[usize::from(r)];
                    sp.action_state == PlayerActionState::SetScreen
                        && libm::hypot(sp.x_m - ox, sp.y_m - oy) <= 4.2
                })
                .min_by(|&a, &b| {
                    let pa = &self.state.players[usize::from(a)];
                    let pb = &self.state.players[usize::from(b)];
                    libm::hypot(pa.x_m - ox, pa.y_m - oy)
                        .total_cmp(&libm::hypot(pb.x_m - ox, pb.y_m - oy))
                });
            obs_screener.or(planted_screener).or(play_screener)
        };
        let pnr_read: Pnr2v2Read = if in_backcourt_phase {
            Pnr2v2Read::default()
        } else if let Some(scr_r) = screener {
            let scr_rank = (scr_r as usize).saturating_sub(off_idx * 15);
            if let Some(scr_snap) = self.teams[off_idx].players.get(scr_rank) {
                let handler_pub = PublicPnrPlayer::from_state(
                    owner_r,
                    &self.state.players[usize::from(owner_r)],
                    &self.teams[off_idx].players[rank],
                );
                let screener_pub = PublicPnrPlayer::from_state(
                    scr_r,
                    &self.state.players[usize::from(scr_r)],
                    scr_snap,
                );
                let mut def_pubs: [Option<PublicPnrPlayer>; 5] = [None; 5];
                for (dr, slot_pub) in self.state.team_states[def_idx]
                    .active_lineup_slots
                    .iter()
                    .copied()
                    .zip(def_pubs.iter_mut())
                {
                    if dr != ROSTER_IDX_NONE {
                        let d_rank = (dr as usize).saturating_sub(def_idx * 15);
                        if let Some(dsnap) = self.teams[def_idx].players.get(d_rank) {
                            *slot_pub = Some(PublicPnrPlayer::from_state(
                                dr,
                                &self.state.players[usize::from(dr)],
                                dsnap,
                            ));
                        }
                    }
                }
                let screen_engaged_or_ready = self.state.screen_ready_ticks[off_idx] >= 1
                    || self.state.play_screen_contact_ds[off_idx] >= 1
                    || self.screen_used_this_tick
                    || self.state.players[usize::from(scr_r)].action_state
                        == PlayerActionState::SetScreen;
                evaluate_pnr_2v2_read(
                    &handler_pub,
                    Some(&screener_pub),
                    &def_pubs,
                    &self.geom,
                    attack_dir,
                    dist_rim,
                    self.geom.is_three_pointer(ox, oy, attack_dir),
                    shot_window_clear,
                    (shot_window.projected_c_geom + rim_help).clamp(0.0, 1.0),
                    screen_engaged_or_ready,
                )
            } else {
                Pnr2v2Read::default()
            }
        } else {
            Pnr2v2Read::default()
        };
        let observed_pnr_coverage = pnr_read.observed_coverage;
        let pnr_screen_angle_quality = pnr_read.screen_angle_quality;
        let pnr_roller_advantage_cm = pnr_read.roller_advantage_cm;

        // Phase 4: Public-only 3v3 advantage transfer read (help pull, drive-and-kick openness,
        // and 0.5-second extra-pass window). Computed in Stage 1 before all early returns.
        let adv_3v3: Advantage3v3Read = if in_backcourt_phase {
            Advantage3v3Read::default()
        } else {
            let handler_pub3 = Public3v3Player::from_state(
                owner_r,
                owner_slot,
                &self.state.players[usize::from(owner_r)],
                &self.teams[off_idx].players[rank],
            );
            let mut off_pubs3: [Option<Public3v3Player>; 5] = [None; 5];
            for (pos, &or) in self.state.team_states[off_idx]
                .active_lineup_slots
                .iter()
                .enumerate()
            {
                if or == ROSTER_IDX_NONE {
                    continue;
                }
                let o_rank = (or as usize).saturating_sub(off_idx * 15);
                if let Some(osnap) = self.teams[off_idx].players.get(o_rank) {
                    off_pubs3[pos] = Some(Public3v3Player::from_state(
                        or,
                        (off_idx * 5 + pos) as u8,
                        &self.state.players[usize::from(or)],
                        osnap,
                    ));
                }
            }
            let mut def_pubs3: [Option<Public3v3Player>; 5] = [None; 5];
            for (pos, &dr) in self.state.team_states[def_idx]
                .active_lineup_slots
                .iter()
                .enumerate()
            {
                if dr == ROSTER_IDX_NONE {
                    continue;
                }
                let d_rank = (dr as usize).saturating_sub(def_idx * 15);
                if let Some(dsnap) = self.teams[def_idx].players.get(d_rank) {
                    def_pubs3[pos] = Some(Public3v3Player::from_state(
                        dr,
                        (def_idx * 5 + pos) as u8,
                        &self.state.players[usize::from(dr)],
                        dsnap,
                    ));
                }
            }
            let pass_age_s1 = self
                .state
                .sim_tick
                .saturating_sub(self.state.ball.last_pass_completed_tick);
            let feet_s1 = self.state.players[usize::from(owner_r)].feet_set_ticks;
            evaluate_advantage_3v3_read(
                &handler_pub3,
                &off_pubs3,
                &def_pubs3,
                &self.geom,
                attack_dir,
                in_backcourt_phase,
                pass_age_s1,
                feet_s1,
                self.state.ball.last_passer_roster_idx,
                defender_closeout_overshoot,
            )
        };
        let help_pull_count = adv_3v3.help_pull_count;
        let advantage_pass_target_open_cm = adv_3v3.advantage_pass_target_open_cm;
        let extra_pass_window = adv_3v3.extra_pass_window;
        let (team_identity, clutch_read) = self.evaluate_own_offensive_identity_and_clutch(off_idx);
        let team_identity_profile = team_identity.profile;
        let clutch_hierarchy_active = clutch_read.clutch_hierarchy_active;

        if let Some(pending) = self.state.ball.pending_release {
            assert_eq!(pending.shooter_roster_idx, owner_r);
            if self.state.players[usize::from(owner_r)]
                .footwork
                .foot_touched_down_while_lifted
                && self.state.players[usize::from(owner_r)]
                    .footwork
                    .release_tick
                    .is_none()
            {
                self.clear_pending_shot();
                self.trigger_turnover_stoppage(RuleCode::VIO_TRAVEL, off_side, owner_r);
                return Ok(());
            }
            let windup_finished = match (
                self.state.shot_lifecycle.phase,
                self.state.shot_lifecycle.release_at_tick,
            ) {
                (ShotPhase::GroundPrep | ShotPhase::AirRise, Some(release_at_tick)) => {
                    let remaining = release_at_tick
                        .saturating_sub(self.state.sim_tick)
                        .min(u32::from(u8::MAX)) as u8;
                    self.state.players[usize::from(owner_r)].shot_windup_ticks = remaining;
                    self.state.sim_tick >= release_at_tick
                }
                _ => {
                    // Explicit legacy mid-windup fallback (pre-SHL1 V2 checkpoints or
                    // direct pending_release fixtures with ShotPhase::None).
                    let shooter = &mut self.state.players[usize::from(owner_r)];
                    shooter.shot_windup_ticks = shooter.shot_windup_ticks.saturating_sub(1);
                    shooter.shot_windup_ticks == 0
                }
            };
            if self.landing_zone_foul_during_windup(off_idx, owner_r)? {
                return Ok(());
            }
            if windup_finished {
                let takeoff_snapshot = self.state.shot_lifecycle.takeoff_snapshot;
                let initiated_off_screen = self.pending_shot_off_screen.take()
                    == Some((self.state.possession_id, owner_r));
                self.clear_pending_shot();
                return self.release_field_goal(
                    off_idx,
                    owner_slot,
                    owner_r,
                    nearest_def_slot,
                    nearest_def_r,
                    min_def_d,
                    pending.is_catch_and_shoot,
                    pending.deferred_foul,
                    takeoff_snapshot,
                    initiated_off_screen,
                );
            }
            return Ok(());
        }
        if self.state.players[usize::from(owner_r)].pump_fake_ticks > 0 {
            let defender = &self.state.players[usize::from(nearest_def_r)];
            let defender_committed = defender.action_state == PlayerActionState::ContestJump
                || defender.z_m > 0.05
                || defender.vz_m_s > 0.05;
            if crate::engine::rip_through_foul_window(
                in_backcourt_phase,
                min_def_d,
                defender_committed,
            ) {
                let def_rank = usize::from(nearest_def_r) % 15;
                let def_snap = &self.teams[def_idx].players[def_rank];
                let reach_foul = apply_badges_for_hook(
                    self.tunables.referee.reach_foul_contact_base
                        * (0.9 + 0.6 * f64::from(def_snap.attributes[AttrIdx::Steal]) / 99.0),
                    3,
                    &def_snap.badge_indices,
                    &self.badges,
                )
                .clamp(0.0, 0.18);
                let u_rip = sample_u53_checked(
                    self.philox_key,
                    self.state.possession_id,
                    self.state.possession_tick,
                    &mut self.state.rng_sample_counters.0,
                    cid,
                    RngPurpose::ContactAndFoulRoll,
                )?;
                if u_rip < reach_foul {
                    if self.should_diagnose_player(owner_r) {
                        let p = &self.state.players[usize::from(owner_r)];
                        self.record_handler_diagnostic(HandlerDiagnosticSnapshot {
                            off_idx,
                            owner_slot,
                            owner_r,
                            rank,
                            ox,
                            oy,
                            handler_speed_m_s: libm::hypot(p.vx_m_s, p.vy_m_s),
                            handler_yaw_rad: p.facing_rad,
                            dist_rim,
                            nearest_def_r,
                            min_def_d,
                            second_def_d,
                            in_backcourt_phase,
                            pre_catch_scanned: false,
                            drive_delta_t_ms,
                            contest_at_release_cm,
                            shot_window_clear,
                            defender_closeout_overshoot,
                    observed_pnr_coverage,
                    pnr_screen_angle_quality,
                    pnr_roller_advantage_cm,
                    help_pull_count,
                    advantage_pass_target_open_cm,
                            extra_pass_window,
                            team_identity_profile,
                            clutch_hierarchy_active,
                            pump_fake_active: true,
                            switch_iso_active,
                            mode: "skipped",
                            scored: &[],
                            chosen_action: None,
                            window_state: "pump_fake_active",
                            source: "engine_gate",
                            transition_reason: "rip_through_foul",
                            intent_interrupt_reason: None,
                            applied_action: None,
                            veto_reason: Some("rip_through_foul"),
                        });
                    }
                    self.open_rip_through_foul(off_idx, owner_r, nearest_def_r, ox, oy);
                    return Ok(());
                }
            }
            if self.should_diagnose_player(owner_r) {
                let p = &self.state.players[usize::from(owner_r)];
                self.record_handler_diagnostic(HandlerDiagnosticSnapshot {
                    off_idx,
                    owner_slot,
                    owner_r,
                    rank,
                    ox,
                    oy,
                    handler_speed_m_s: libm::hypot(p.vx_m_s, p.vy_m_s),
                    handler_yaw_rad: p.facing_rad,
                    dist_rim,
                    nearest_def_r,
                    min_def_d,
                    second_def_d,
                    in_backcourt_phase,
                    pre_catch_scanned: false,
                    drive_delta_t_ms,
                    contest_at_release_cm,
                    shot_window_clear,
                    defender_closeout_overshoot,
                    observed_pnr_coverage,
                    pnr_screen_angle_quality,
                    pnr_roller_advantage_cm,
                    help_pull_count,
                    advantage_pass_target_open_cm,
                    extra_pass_window,
                    team_identity_profile,
                    clutch_hierarchy_active,
                    pump_fake_active: true,
                    switch_iso_active,
                    mode: "skipped",
                    scored: &[],
                    chosen_action: None,
                    window_state: "pump_fake_active",
                    source: "engine_gate",
                    transition_reason: "pump_fake_in_progress",
                    intent_interrupt_reason: None,
                    applied_action: None,
                    veto_reason: Some("pump_fake_active"),
                });
            }
            return Ok(());
        }

        // Continue an active physical drive smoothly to finish at rim/stepback, unless collapsed help forces kick-out read
        let drive_collapsed = self.state.active_drive_corridor <= 2
            && dist_rim < 5.5
            && (second_def_d < 2.25
                || (adv_3v3.help_pull_count > 0 && adv_3v3.advantage_pass_target_open_cm >= 120));
        if self.state.players[owner_r as usize].action_state == PlayerActionState::Drive
            && self.state.players[owner_r as usize].action_timer_ds > 0
            && dist_rim > 2.30
            && !drive_collapsed
            && self.state.shot_clock_ds.is_none_or(|sc| sc > 18)
        {
            if self.should_diagnose_player(owner_r) {
                let p = &self.state.players[usize::from(owner_r)];
                self.record_handler_diagnostic(HandlerDiagnosticSnapshot {
                    off_idx,
                    owner_slot,
                    owner_r,
                    rank,
                    ox,
                    oy,
                    handler_speed_m_s: libm::hypot(p.vx_m_s, p.vy_m_s),
                    handler_yaw_rad: p.facing_rad,
                    dist_rim,
                    nearest_def_r,
                    min_def_d,
                    second_def_d,
                    in_backcourt_phase,
                    pre_catch_scanned: false,
                    drive_delta_t_ms,
                    contest_at_release_cm,
                    shot_window_clear,
                    defender_closeout_overshoot,
                    observed_pnr_coverage,
                    pnr_screen_angle_quality,
                    pnr_roller_advantage_cm,
                    help_pull_count,
                    advantage_pass_target_open_cm,
                    extra_pass_window,
                    team_identity_profile,
                    clutch_hierarchy_active,
                    pump_fake_active: p.pump_fake_ticks > 0 || p.action_state == PlayerActionState::PumpFake,
                    switch_iso_active,
                    mode: "skipped",
                    scored: &[],
                    chosen_action: None,
                    window_state: "drive_continuation",
                    source: "engine_gate",
                    transition_reason: "active_drive_timer",
                    intent_interrupt_reason: None,
                    applied_action: None,
                    veto_reason: Some("drive_continuation"),
                });
            }
            return Ok(());
        }

        let score_diff = (self.state.team_states[off_idx].score_on_court as i32)
            - (self.state.team_states[def_idx].score_on_court as i32);
        let endgame_wp = self.state.quarter >= 4
            && ((self.state.game_clock_ds <= self.tunables.decision.wp_mode_max_game_clock_ds
                && score_diff.unsigned_abs()
                    <= (self.tunables.decision.wp_mode_max_abs_score_diff as u32))
                || self.state.shot_clock_ds.is_none());

        let handler_feet_ticks = self.state.players[owner_r as usize].feet_set_ticks;
        #[cfg(test)]
        crate::engine::clutch_probe::mode(endgame_wp, handler_feet_ticks);
        let last_passer_opt = self.state.ball.last_passer_roster_idx;
        let pass_age = self
            .state
            .sim_tick
            .saturating_sub(self.state.ball.last_pass_completed_tick);
        let sc_ds = self
            .state
            .shot_clock_ds
            .unwrap_or(self.state.game_clock_ds.min(240));
        let is_buzzer_situation = self.state.game_clock_ds <= 25 || sc_ds <= 25;
        let observed_coverage = if in_backcourt_phase {
            None
        } else {
            pnr_read
                .observed_coverage
                .to_legacy_pnr_coverage()
                .or_else(|| {
                    screener.and_then(|r| {
                        let screen = &self.state.players[usize::from(r)];
                        let defenders = self.state.team_states[def_idx]
                            .active_lineup_slots
                            .map(|d| {
                                self.state
                                    .players
                                    .get(usize::from(d))
                                    .map(|p| (p.x_m, p.y_m))
                            });
                        observe_pnr_coverage(
                            (ox, oy),
                            (screen.x_m, screen.y_m),
                            &defenders,
                            attack_dir,
                        )
                    })
                })
        };

        let hazard_ctx = HandlerHazardContext {
            off_idx,
            def_idx,
            off_side,
            owner_r,
            nearest_def_r,
            nearest_def_slot,
            ox,
            oy,
            min_def_d,
            second_def_d,
            in_backcourt_phase,
            handler_feet_ticks,
            cid,
            rank,
        };
        if self.check_handler_pressure_hazards(&hazard_ctx)? {
            return Ok(());
        }

        // This replaces only the ordinary cadence. Urgent opportunities and
        // in-progress actions are still governed by the existing engine gates.
        // A previously accepted Hold stays in force: the window stays closed while
        // the same holder still controls the ball and nothing has invalidated the
        // commitment. Persisting is not standing still — the holder keeps its
        // ordinary movement and remains exposed to steals (ISS-040).
        // Pre-catch scan: receiver already perceived defender separation while the pass was in flight.
        let matching_pre_catch = self.intent.pre_catch_scan[off_idx].filter(|scan| {
            scan.possession_id == self.state.possession_id
                && scan.receiver_roster == owner_r
                && pass_age <= 2
        });
        let pre_catch_scanned = matching_pre_catch.is_some();
        let pre_catch_open_read = matching_pre_catch.is_some_and(|scan| {
            scan.open_read
                && !in_backcourt_phase
                && self.state.players[usize::from(owner_r)].contact_recovery_ticks == 0
                && min_def_d >= 1.65
                && dist_rim <= 9.2
        });
        if !pre_catch_scanned && self.intent.pre_catch_scan[off_idx].is_some() {
            self.intent.pre_catch_scan[off_idx] = None;
        }

        let (hold_status, hold_interrupt_reason) = self.hold_commitment_interrupt_reason(
            off_idx,
            owner_r,
            owner_slot,
            dist_rim,
            min_def_d,
            in_backcourt_phase,
            sc_ds,
        );
        if hold_status == crate::engine::HoldCommitmentStatus::Active {
            #[cfg(test)]
            crate::engine::clutch_probe::no_request("hold_continuation");
            if self.should_diagnose_player(owner_r) {
                let p = &self.state.players[usize::from(owner_r)];
                self.record_handler_diagnostic(HandlerDiagnosticSnapshot {
                    off_idx,
                    owner_slot,
                    owner_r,
                    rank,
                    ox,
                    oy,
                    handler_speed_m_s: libm::hypot(p.vx_m_s, p.vy_m_s),
                    handler_yaw_rad: p.facing_rad,
                    dist_rim,
                    nearest_def_r,
                    min_def_d,
                    second_def_d,
                    in_backcourt_phase,
                    pre_catch_scanned,
                    drive_delta_t_ms,
                    contest_at_release_cm,
                    shot_window_clear,
                    defender_closeout_overshoot,
                    observed_pnr_coverage,
                    pnr_screen_angle_quality,
                    pnr_roller_advantage_cm,
                    help_pull_count,
                    advantage_pass_target_open_cm,
                    extra_pass_window,
                    team_identity_profile,
                    clutch_hierarchy_active,
                    pump_fake_active: p.pump_fake_ticks > 0 || p.action_state == PlayerActionState::PumpFake,
                    switch_iso_active,
                    mode: "skipped",
                    scored: &[],
                    chosen_action: None,
                    window_state: "hold_continuation",
                    source: "engine_gate",
                    transition_reason: "hold_commitment_active",
                    intent_interrupt_reason: None,
                    applied_action: None,
                    veto_reason: Some("hold_continuation"),
                });
            }
            return Ok(());
        }
        if hold_status == crate::engine::HoldCommitmentStatus::Reevaluate {
            self.clear_hold_commitment(off_idx);
        }

        let follow_play_target = self.executable_follow_play_target(off_idx, owner_slot, owner_r);
        let follow_play_continuing =
            self.intent.follow_play_carry[off_idx].is_some_and(|(target, _accepted_tick)| {
                Some(target) == follow_play_target
                    && !switch_iso_active
                    && !self.intent.play_status[off_idx].is_terminal()
                    && self.follow_play_carry_is_active(off_idx, target)
            });
        let follow_play_interrupted =
            self.intent.follow_play_carry[off_idx].is_some() && !follow_play_continuing;
        if follow_play_interrupted {
            self.clear_follow_play_carry(off_idx);
        }
        let handler = &self.state.players[usize::from(owner_r)];
        let screen_active_read = !in_backcourt_phase
            && handler_feet_ticks >= 2
            && (self.state.screen_ready_ticks[off_idx] >= 1
                || self.state.play_screen_contact_ds[off_idx] >= 1);
        let screen_onset_read = !in_backcourt_phase
            && handler_feet_ticks >= 2
            && (self.state.screen_ready_ticks[off_idx] == 1 || self.screen_used_this_tick);
        let double_team_trap = !in_backcourt_phase && second_def_d <= Self::HOLD_TRAP_RADIUS_M;
        let extra_pass_urgent = !in_backcourt_phase
            && adv_3v3.extra_pass_window
            && handler.contact_recovery_ticks == 0;
        let drive_kick_urgent = !in_backcourt_phase && drive_collapsed && adv_3v3.advantage_pass_target_open_cm >= 140;
        let base_urgent = dist_rim <= 2.45
            || sc_ds <= 45
            || self.state.game_clock_ds <= 35
            || double_team_trap
            || extra_pass_urgent
            || drive_kick_urgent
            || handler.footwork.dribble_status == DribbleStatus::Gathered
            || handler.paint_timer_ds >= 16
            || (self.state.closely_guarded_timer_ds >= 25
                && handler.footwork.dribble_status != DribbleStatus::AirborneWithBall);
        let urgent_for_carry = base_urgent || screen_active_read;
        if follow_play_continuing && !urgent_for_carry {
            #[cfg(test)]
            crate::engine::clutch_probe::no_request("follow_play_continuation");
            if self.should_diagnose_player(owner_r) {
                let p = &self.state.players[usize::from(owner_r)];
                self.record_handler_diagnostic(HandlerDiagnosticSnapshot {
                    off_idx,
                    owner_slot,
                    owner_r,
                    rank,
                    ox,
                    oy,
                    handler_speed_m_s: libm::hypot(p.vx_m_s, p.vy_m_s),
                    handler_yaw_rad: p.facing_rad,
                    dist_rim,
                    nearest_def_r,
                    min_def_d,
                    second_def_d,
                    in_backcourt_phase,
                    pre_catch_scanned,
                    drive_delta_t_ms,
                    contest_at_release_cm,
                    shot_window_clear,
                    defender_closeout_overshoot,
                    observed_pnr_coverage,
                    pnr_screen_angle_quality,
                    pnr_roller_advantage_cm,
                    help_pull_count,
                    advantage_pass_target_open_cm,
                    extra_pass_window,
                    team_identity_profile,
                    clutch_hierarchy_active,
                    pump_fake_active: p.pump_fake_ticks > 0 || p.action_state == PlayerActionState::PumpFake,
                    switch_iso_active,
                    mode: "skipped",
                    scored: &[],
                    chosen_action: None,
                    window_state: "follow_play_continuation",
                    source: "engine_gate",
                    transition_reason: "follow_play_carry_active",
                    intent_interrupt_reason: None,
                    applied_action: None,
                    veto_reason: Some("follow_play_continuation"),
                });
            }
            return Ok(());
        }
        let carry_broken_urgent = follow_play_continuing && urgent_for_carry;
        if carry_broken_urgent {
            self.clear_follow_play_carry(off_idx);
        }

        let interrupt_reason: Option<crate::intent_state::IntentInterruptReason> =
            if let Some(reason) = hold_interrupt_reason {
                Some(reason)
            } else if pre_catch_open_read {
                Some(crate::intent_state::IntentInterruptReason::PreCatchOpenRead)
            } else if follow_play_interrupted {
                match self.intent.play_status[off_idx] {
                    crate::intent_state::PlayStatus::Completed => {
                        Some(crate::intent_state::IntentInterruptReason::PlayCompleted)
                    }
                    crate::intent_state::PlayStatus::Broken => {
                        Some(crate::intent_state::IntentInterruptReason::PlayBroken)
                    }
                    crate::intent_state::PlayStatus::Expired => {
                        Some(crate::intent_state::IntentInterruptReason::PlayExpired)
                    }
                    _ => Some(crate::intent_state::IntentInterruptReason::OpenWindow),
                }
            } else if sc_ds <= 45 {
                Some(crate::intent_state::IntentInterruptReason::ShotClockUrgency)
            } else if self.state.game_clock_ds <= 35 {
                Some(crate::intent_state::IntentInterruptReason::GameClockUrgency)
            } else if double_team_trap {
                Some(crate::intent_state::IntentInterruptReason::DoubleTeamTrap)
            } else if screen_onset_read || (carry_broken_urgent && screen_active_read) {
                Some(crate::intent_state::IntentInterruptReason::ScreenReadyOrContact)
            } else if dist_rim <= 2.45 || extra_pass_urgent || drive_kick_urgent {
                Some(crate::intent_state::IntentInterruptReason::OpenWindow)
            } else if self.state.players[usize::from(owner_r)]
                .footwork
                .dribble_status
                == DribbleStatus::Gathered
                || self.state.players[usize::from(owner_r)].paint_timer_ds >= 16
            {
                Some(crate::intent_state::IntentInterruptReason::DribbleGatheredOrPaint)
            } else {
                None
            };
        let interrupt_reason_str =
            interrupt_reason.map(crate::intent_state::IntentInterruptReason::as_str);

        // One window contract for ordinary and win-probability play. Urgency or a clean
        // pre-catch open read opens the window immediately; otherwise individual cognitive
        // cadence (`decision_clock.last_cadence_ticks`) governs the default window policy.
        {
            let urgent =
                base_urgent || screen_onset_read || carry_broken_urgent || pre_catch_open_read;
            if !urgent
                && hold_status != crate::engine::HoldCommitmentStatus::Reevaluate
                && !follow_play_interrupted
            {
                let handler = &self.state.players[usize::from(owner_r)];
                let first_eval_ticks = u16::from(handler.decision_clock.last_cadence_ticks.max(2));
                let reeval_period = (first_eval_ticks.saturating_mul(2)).clamp(6, 16);
                let observation = execution_hooks::CadenceObservation {
                    player: self.player_policy_observation(off_idx, owner_r),
                    feet_set_ticks: handler_feet_ticks,
                    recovering_from_fake: handler.action_state == PlayerActionState::PumpFake,
                    endgame_wp,
                };
                let proposed = execution_hooks::decide_without_rng(
                    self.policies.at_player::<execution_hooks::OnBallCadence>(
                        observation.player,
                        self.player_policy_slot(observation.player.roster),
                    ),
                    &observation,
                    &[false, true],
                    &(
                        observation,
                        first_eval_ticks,
                        reeval_period,
                        uninitialized_cadence_overdue,
                    ),
                    |&(obs, first_eval, period, overdue)| {
                        Some(if obs.endgame_wp {
                            // Late-game play re-reads the situation every tick unless
                            // the window policy closes it.
                            true
                        } else {
                            overdue
                                || obs.recovering_from_fake
                                || obs.feet_set_ticks == first_eval
                                || (obs.feet_set_ticks > first_eval
                                    && (obs.feet_set_ticks - first_eval).is_multiple_of(period))
                        })
                    },
                    |_| true,
                );
                if self.accept_policy::<execution_hooks::OnBallCadence>(off_idx, proposed)
                    != Some(true)
                {
                    #[cfg(test)]
                    crate::engine::clutch_probe::no_request("window_closed");
                    if self.should_diagnose_player(owner_r) {
                        let p = &self.state.players[usize::from(owner_r)];
                        self.record_handler_diagnostic(HandlerDiagnosticSnapshot {
                            off_idx,
                            owner_slot,
                            owner_r,
                            rank,
                            ox,
                            oy,
                            handler_speed_m_s: libm::hypot(p.vx_m_s, p.vy_m_s),
                            handler_yaw_rad: p.facing_rad,
                            dist_rim,
                            nearest_def_r,
                            min_def_d,
                            second_def_d,
                            in_backcourt_phase,
                            pre_catch_scanned,
                            drive_delta_t_ms,
                            contest_at_release_cm,
                            shot_window_clear,
                            defender_closeout_overshoot,
                    observed_pnr_coverage,
                    pnr_screen_angle_quality,
                    pnr_roller_advantage_cm,
                    help_pull_count,
                    advantage_pass_target_open_cm,
                            extra_pass_window,
                            team_identity_profile,
                            clutch_hierarchy_active,
                            pump_fake_active: p.pump_fake_ticks > 0 || p.action_state == PlayerActionState::PumpFake,
                            switch_iso_active,
                            mode: "skipped",
                            scored: &[],
                            chosen_action: None,
                            window_state: "window_closed",
                            source: "cadence_policy",
                            transition_reason: "cadence_wait",
                            intent_interrupt_reason: None,
                            applied_action: None,
                            veto_reason: Some("window_closed"),
                        });
                    }
                    return Ok(());
                }
            }
        }
        if pre_catch_open_read {
            self.intent.pre_catch_scan[off_idx] = None;
        }
        let shooter_snap = &self.teams[off_idx].players[rank];

        // Fixed-size lineup scratch avoids heap allocation in each active possession decision.
        let fallback_snap = &self.teams[off_idx].players[0];
        let mut teammates = [(0u8, 0u8); 4];
        let mut teammate_count = 0usize;
        let mut off_team_eval = [(0u8, fallback_snap, 0.0, 0.0); 5];
        let mut off_team_eval_count = 0usize;
        let mut handler_eval_idx = 0usize;
        for p_pos in 0..5 {
            let slot = (off_idx * 5 + p_pos) as u8;
            let r = self.state.team_states[off_idx].active_lineup_slots[p_pos];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let r_rank = (r as usize) - off_idx * 15;
            let t_snap = &self.teams[off_idx].players[r_rank];
            let t_cid = canonical_actor_id(self.canonical_team_ids[off_idx], r_rank);
            if slot == owner_slot {
                handler_eval_idx = off_team_eval_count;
            } else {
                teammates[teammate_count] = (slot, t_cid);
                teammate_count += 1;
            }
            off_team_eval[off_team_eval_count] = (
                slot,
                t_snap,
                self.state.players[r as usize].x_m,
                self.state.players[r as usize].y_m,
            );
            off_team_eval_count += 1;
        }

        let mut legal = legal_actions_for_holder(
            &self.state.players[owner_r as usize].footwork,
            &teammates[..teammate_count],
            follow_play_target.is_some(),
        );
        let owner = &self.state.players[usize::from(owner_r)];
        let has_unused_dribble = owner.footwork.dribble_status == DribbleStatus::LiveTripleThreat;
        // Reuse the ordinary read. A prepared receiver can use the existing
        // catch-and-shoot windup; no additional action-policy sample is needed.
        let facing_rim = self.geom.rim_xy(attack_dir);
        let rim_vec = (facing_rim.0 - ox, facing_rim.1 - oy);
        let direct_catch = last_passer_opt.is_some()
            && owner.footwork.gather_tick == Some(self.state.ball.last_pass_completed_tick);
        let prepared_catch = has_unused_dribble
            && direct_catch
            && !in_backcourt_phase
            && owner.action_state == PlayerActionState::Catch
            && ((pass_age == 7 && owner.action_timer_ds == 1)
                || (pre_catch_open_read && pass_age <= 2))
            && owner.z_m <= 0.02
            && owner.vz_m_s <= 0.0
            && !owner.footwork.foot_touched_down_while_lifted
            && owner.contact_recovery_ticks == 0
            && libm::hypot(owner.vx_m_s, owner.vy_m_s) <= 0.45
            && min_def_d >= 2.4
            && libm::cos(owner.facing_rad) * rim_vec.0 + libm::sin(owner.facing_rad) * rim_vec.1
                >= 0.85 * dist_rim;
        // Legal triple threat is not sufficient evidence of catch-and-shoot
        // preparation. In particular, preserving Held through a moving catch
        // must not add stationary-shot attributes, badges or assist quality.
        let is_catch_and_shoot = has_unused_dribble && (!direct_catch || prepared_catch);
        let pivot_release_required = owner.footwork.pivot_lifted_for_shot_or_pass;
        let immediate = self.state.ball.live_ball_03s_restricted || pivot_release_required;
        let form = if immediate {
            crate::engine::shot_forms::field_goal_form(
                shooter_snap,
                owner,
                &self.geom,
                attack_dir,
                owner.z_m,
                is_catch_and_shoot,
            )
        } else {
            crate::engine::shot_forms::planned_field_goal_form(
                shooter_snap,
                owner,
                &self.geom,
                attack_dir,
                self.tunables.physics.shot_windup_params[1],
                is_catch_and_shoot,
            )
        };
        let shot_action = shot_action_for(form);
        let windup_ticks = if immediate {
            0
        } else {
            shot_windup_for(&self.tunables, shot_action, is_catch_and_shoot)
        };
        let clock_remaining = self
            .state
            .shot_clock_rem_10us
            .map_or(self.state.game_clock_rem_10us, |sc| {
                sc.min(self.state.game_clock_rem_10us)
            });
        let fake_ticks = self.tunables.physics.shot_windup_params[2] as u8;
        legal.retain(|act| match act {
            CandidateAction::FollowPlay => !switch_iso_active && follow_play_target.is_some(),
            CandidateAction::Drive { corridor: 3 } => {
                !in_backcourt_phase && (ox * attack_dir) >= 4.5
            }
            CandidateAction::Shoot => clock_remaining > u32::from(windup_ticks) * SUB_DS_UNITS,
            CandidateAction::PumpFake => pump_fake_is_legal(
                in_backcourt_phase,
                self.state.ball.live_ball_03s_restricted,
                owner.action_state == PlayerActionState::PumpFake,
                clock_remaining > (u32::from(fake_ticks) + u32::from(windup_ticks)) * SUB_DS_UNITS,
            ),
            _ => true,
        });
        if legal.is_empty() {
            #[cfg(test)]
            crate::engine::clutch_probe::no_request("no_feasible_candidate");
            if self.should_diagnose_player(owner_r) {
                let p = &self.state.players[usize::from(owner_r)];
                self.record_handler_diagnostic(HandlerDiagnosticSnapshot {
                    off_idx,
                    owner_slot,
                    owner_r,
                    rank,
                    ox,
                    oy,
                    handler_speed_m_s: libm::hypot(p.vx_m_s, p.vy_m_s),
                    handler_yaw_rad: p.facing_rad,
                    dist_rim,
                    nearest_def_r,
                    min_def_d,
                    second_def_d,
                    in_backcourt_phase,
                    pre_catch_scanned,
                    drive_delta_t_ms,
                    contest_at_release_cm,
                    shot_window_clear,
                    defender_closeout_overshoot,
                    observed_pnr_coverage,
                    pnr_screen_angle_quality,
                    pnr_roller_advantage_cm,
                    help_pull_count,
                    advantage_pass_target_open_cm,
                    extra_pass_window,
                    team_identity_profile,
                    clutch_hierarchy_active,
                    pump_fake_active: p.pump_fake_ticks > 0 || p.action_state == PlayerActionState::PumpFake,
                    switch_iso_active,
                    mode: "skipped",
                    scored: &[],
                    chosen_action: None,
                    window_state: "no_feasible_candidate",
                    source: "legal_mask",
                    transition_reason: "all_actions_filtered",
                    intent_interrupt_reason: interrupt_reason_str,
                    applied_action: None,
                    veto_reason: Some("no_feasible_candidate"),
                });
            }
            return Ok(());
        }

        let is_three = self.geom.is_three_pointer(ox, oy, attack_dir);
        let zone = self.geom.shot_zone(ox, oy, attack_dir);
        let fat_pen = player_fatigue(&self.state.players[usize::from(owner_r)], &self.tunables);
        let def_rank = (nearest_def_r as usize) % 15;
        let def_snap = &self.teams[def_idx].players[def_rank];

        let assist_quality = self.shot_assist_quality(off_idx, is_catch_and_shoot);
        let rhythm = self.state.players[usize::from(owner_r)].rhythm_score
            + self.state.team_states[off_idx].team_momentum * 0.25;
        let shot_inp = ShotEvalInputs {
            clutch: endgame_wp,
            assist_quality,
            form,
            weak_hand_finish: weak_hand_finish(shooter_snap.physical.dominant_hand, oy, attack_dir),
            zone,
            is_three,
            dist_to_rim_m: dist_rim,
            is_catch_and_shoot,
            c_geom,
            backboard_angle_factor: self
                .geom
                .backboard_angle_factor(ox, oy, attack_dir, is_three),
            fatigue_penalty: fat_pen,
            rhythm_score: rhythm,
            release_foul: false,
            allow_release_block: true,
            imbalance_logit_pen: 0.0,
        };
        let shot_probs = compute_shot_probabilities(
            shooter_snap,
            &self.tunables,
            &self.badges,
            shot_inp,
            f64::from(def_snap.attributes[AttrIdx::InteriorDefense]),
            f64::from(def_snap.attributes[AttrIdx::Block]),
        );

        let epv_eval = EpvEvaluator {
            geom: &self.geom,
            tunables: &self.tunables,
            badges: &self.badges,
            shot_clock_ds: self.state.shot_clock_ds,
            attack_dir,
            shot_kinematics: self.shot_kinematics.as_ref(),
        };

        let (switch_iso_drive_bonus, switch_iso_shot_bonus) = if switch_iso_active {
            (
                self.switch_iso_bonus(off_idx, nearest_def_r, true),
                self.switch_iso_bonus(off_idx, nearest_def_r, false),
            )
        } else {
            (0.0, 0.0)
        };
        // A pump fake that cannot sell is legal but scored down, never removed
        // from the legal set (ISS-038). Unified 1v1 duel assessment for both EPV and WP.
        let pump_fake_duel = evaluate_pump_fake_duel(
            dist_rim,
            f64::from(shooter_snap.attributes[AttrIdx::ThreePoint]),
            f64::from(shooter_snap.attributes[AttrIdx::MidRange]),
            handler_feet_ticks,
            sc_ds,
            self.state.players[usize::from(owner_r)].action_state == PlayerActionState::PumpFake,
            &atk_duel,
            def_duel.as_ref(),
            &shot_window,
            best_drive_adv.delta_t_s,
        );

        let (scored_buf, scored_len) = if endgame_wp {
            let wp_ctx = HandlerWpScoreContext {
                off_idx,
                def_idx,
                owner_r,
                ox,
                oy,
                attack_dir,
                in_backcourt_phase,
                min_def_d,
                score_diff,
                shooter_snap,
                shot_probs,
                is_three,
                windup_ticks,
                follow_play_target,
                fake_gain: pump_fake_duel.duel_bonus,
            };
            self.score_endgame_wp_actions(&wp_ctx, &legal)
        } else {
            let epv_ctx = HandlerEpvScoreContext {
                off_idx,
                def_idx,
                owner_slot,
                owner_r,
                ox,
                oy,
                attack_dir,
                in_backcourt_phase,
                dist_rim,
                c_geom,
                rim_help,
                sc_ds,
                is_buzzer_situation,
                is_three,
                zone,
                fat_pen,
                pass_age,
                last_passer_opt,
                is_catch_and_shoot,
                form,
                assist_quality,
                clutch: endgame_wp,
                handler_feet_ticks,
                observed_coverage,
                pnr_read,
                adv_3v3,
                team_identity,
                clutch_read,
                follow_play_target,
                switch_iso_drive_bonus,
                switch_iso_shot_bonus,
                atk_duel,
                def_duel,
                shot_window,
                pump_fake_duel,
                shooter_snap,
                def_snap,
                epv_eval: &epv_eval,
                off_team_eval: &off_team_eval[..off_team_eval_count],
                handler_eval_idx,
            };
            let (buf, len, handoff_err) = self.score_regular_epv_actions(&epv_ctx, &legal);
            if let Some(error) = handoff_err {
                Self::accept_policy_at::<execution_hooks::PlayHandoff>(
                    &mut self.first_policy_rejection,
                    self.state.sim_tick,
                    off_idx,
                    Err(error),
                );
            }
            (buf, len)
        };

        let scored = &scored_buf[..scored_len];
        if !endgame_wp {
            let epv = scored
                .iter()
                .map(|(_, value)| *value)
                .fold(f64::NEG_INFINITY, f64::max);
            self.transient_epv_centi[usize::from(owner_slot)] =
                (100.0 * epv).round().clamp(-32767.0, 32767.0) as i16;
        }

        let unified_side = Self::policy_side(off_idx);
        let has_custom_on_ball = self.decision_router.has_custom_provider_for_actor(
            unified_side,
            Some(owner_r),
            crate::decision::DecisionKind::OnBallDecision,
        );
        let unified_chosen: Option<CandidateAction> = if self
            .decision_router
            .should_invoke_for_actor(
                unified_side,
                Some(owner_r),
                crate::decision::DecisionKind::OnBallDecision,
            ) {
            let mut uctx = std::collections::BTreeMap::new();
            uctx.insert("endgame_wp".to_string(), endgame_wp.to_string());
            uctx.insert(
                "dribble_status".to_string(),
                format!(
                    "{:?}",
                    self.state.players[usize::from(owner_r)]
                        .footwork
                        .dribble_status
                ),
            );
            let legal: Vec<crate::decision::LegalAction> = scored
                .iter()
                .map(|&(action, val)| {
                    let (id, label, desc) = match action {
                        CandidateAction::Shoot => (
                            "shoot".to_string(),
                            "Shoot".to_string(),
                            "Attempt a field goal from current position".to_string(),
                        ),
                        CandidateAction::Drive { corridor } => (
                            format!("drive_{corridor}"),
                            format!("Drive Corridor {corridor}"),
                            format!("Attack the basket along driving lane {corridor}"),
                        ),
                        CandidateAction::Pass { target_slot, .. } => (
                            format!("pass_slot_{target_slot}"),
                            format!("Pass to Slot {target_slot}"),
                            format!("Pass the ball to teammate in lineup slot {target_slot}"),
                        ),
                        CandidateAction::Pivot { dir_idx } => (
                            format!("pivot_{dir_idx}"),
                            format!("Pivot {dir_idx}"),
                            format!("Pivot to create separation in direction {dir_idx}"),
                        ),
                        CandidateAction::PumpFake => (
                            "pump_fake".to_string(),
                            "Pump Fake".to_string(),
                            "Shot fake to get the defender airborne".to_string(),
                        ),
                        CandidateAction::Hold => (
                            "hold".to_string(),
                            "Hold / Wait".to_string(),
                            "Hold the ball and read the defense or wait for a screen".to_string(),
                        ),
                        CandidateAction::FollowPlay => (
                            "follow_play".to_string(),
                            "Follow Play".to_string(),
                            "Continue executing the active offensive play".to_string(),
                        ),
                    };
                    crate::decision::LegalAction {
                        id,
                        label,
                        description: desc,
                        code_score: Some(val),
                    }
                })
                .collect();
            let mut fixed_rng = || 0.5;
            let decided = self.invoke_decision(
                off_idx,
                crate::decision::DecisionKind::OnBallDecision,
                Some(owner_r),
                "Choose the optimal on-ball basketball action from the legal candidates.",
                legal,
                uctx,
                &mut fixed_rng,
            );
            if has_custom_on_ball {
                decided.and_then(|chosen_id| {
                    scored.iter().map(|&(a, _)| a).find(|a| match a {
                        CandidateAction::Shoot => chosen_id == "shoot",
                        CandidateAction::Drive { corridor } => {
                            chosen_id == format!("drive_{corridor}")
                        }
                        CandidateAction::Pass { target_slot, .. } => {
                            chosen_id == format!("pass_slot_{target_slot}")
                        }
                        CandidateAction::Pivot { dir_idx } => {
                            chosen_id == format!("pivot_{dir_idx}")
                        }
                        CandidateAction::PumpFake => chosen_id == "pump_fake",
                        CandidateAction::Hold => chosen_id == "hold",
                        CandidateAction::FollowPlay => chosen_id == "follow_play",
                    })
                })
            } else {
                None
            }
        } else {
            None
        };
        let chosen = if let Some(u_chosen) = unified_chosen {
            u_chosen
        } else {
            let observation = self.on_ball_observation(off_idx, owner_r, attack_dir, def_idx);
            let policy = self.policies.at_player::<execution_hooks::OnBallAction>(
                observation.player,
                self.player_policy_slot(observation.player.roster),
            );
            let mut candidates = [CandidateAction::Hold; 16];
            for (slot, &(action, _)) in candidates.iter_mut().zip(scored) {
                *slot = action;
            }
            let candidates = &candidates[..scored.len()];
            let use_argmax = endgame_wp
                && self.state.game_clock_ds <= self.tunables.decision.wp_argmax_clock_threshold_ds;
            let key = self.philox_key;
            let possession = self.state.possession_id;
            let tick = self.state.possession_tick;
            let counters = &mut self.state.rng_sample_counters.0;
            let mut draw =
                || execution_hooks::sample_legacy_on_ball(key, possession, tick, counters, cid);
            let mut rng = execution_hooks::DecisionRng::engine_source(&mut draw);
            let proposed = policy.decide(
                execution_hooks::DecisionRequest {
                    observation: &observation,
                    candidates,
                },
                &mut rng,
                &scored,
                |scored_input, rng| {
                    execution_hooks::select_scored_on_ball(
                        scored_input,
                        use_argmax,
                        endgame_wp,
                        self.tunables.decision.decision_softmax_temp_base,
                        self.tunables.decision.wp_prune_delta,
                        rng,
                    )
                },
                |proposed| candidates.contains(proposed),
            );
            #[cfg(test)]
            crate::engine::clutch_probe::dispatch(observation, scored, use_argmax, proposed);
            if let Err(execution_hooks::DecisionError::Random(
                execution_hooks::DecisionRandomError::Budget(error),
            )) = proposed
            {
                return Err(error);
            }
            let Some(chosen) =
                self.accept_policy::<execution_hooks::OnBallAction>(off_idx, proposed)
            else {
                if self.should_diagnose_player(owner_r) {
                    let p = &self.state.players[usize::from(owner_r)];
                    self.record_handler_diagnostic(HandlerDiagnosticSnapshot {
                        off_idx,
                        owner_slot,
                        owner_r,
                        rank,
                        ox,
                        oy,
                        handler_speed_m_s: libm::hypot(p.vx_m_s, p.vy_m_s),
                        handler_yaw_rad: p.facing_rad,
                        dist_rim,
                        nearest_def_r,
                        min_def_d,
                        second_def_d,
                        in_backcourt_phase,
                        pre_catch_scanned,
                        drive_delta_t_ms,
                        contest_at_release_cm,
                        shot_window_clear,
                        defender_closeout_overshoot,
                    observed_pnr_coverage,
                    pnr_screen_angle_quality,
                    pnr_roller_advantage_cm,
                    help_pull_count,
                    advantage_pass_target_open_cm,
                        extra_pass_window,
                        team_identity_profile,
                        clutch_hierarchy_active,
                        pump_fake_active: p.pump_fake_ticks > 0 || p.action_state == PlayerActionState::PumpFake,
                        switch_iso_active,
                        mode: if endgame_wp { "endgame_wp" } else { "epv" },
                        scored,
                        chosen_action: None,
                        window_state: "policy_rejected",
                        source: "legacy_policy",
                        transition_reason: "policy_rejected_on_ball_action",
                        intent_interrupt_reason: interrupt_reason_str,
                        applied_action: None,
                        veto_reason: Some("policy_rejected_on_ball_action"),
                    });
                }
                if follow_play_target.is_some() {
                    self.clear_follow_play_carry(off_idx);
                }
                return Ok(());
            };
            chosen
        };

        if chosen != CandidateAction::FollowPlay {
            self.clear_follow_play_carry(off_idx);
        }

        // Own-side coach sidecar: bind the snapshot to the actual decision maker.
        // Stage 8 invalidates it as soon as possession or control changes.
        let record =
            self.self_coach_decision_record(off_idx, owner_slot, owner_r, chosen, scored, (ox, oy));
        self.intent.decision_owner[off_idx] = Some((self.state.possession_id, owner_slot, owner_r));
        {
            let sc = &mut self.intent.self_coach[off_idx];
            sc.decision_action = record.decision_action;
            sc.handler_epv_centi = record.handler_epv_centi;
            sc.pass1_slot = record.pass1_slot;
            sc.pass1_value_centi = record.pass1_value_centi;
            sc.pass1_intercept_permille = record.pass1_intercept_permille;
            sc.pass2_slot = record.pass2_slot;
            sc.pass2_value_centi = record.pass2_value_centi;
            sc.pass2_intercept_permille = record.pass2_intercept_permille;
            sc.decision_tick = self.state.sim_tick;
        }

        // Any newly selected action supersedes the previous Hold. A Hold is
        // refreshed below; a different accepted intent must not inherit it.
        if !matches!(chosen, CandidateAction::Hold) {
            self.clear_hold_commitment(off_idx);
        }

        let exec_ctx = HandlerExecutionContext {
            off_idx,
            def_idx,
            off_side,
            owner_slot: owner_slot_checked,
            owner_r,
            rank,
            def_rank,
            nearest_def_slot,
            nearest_def_r,
            ox,
            oy,
            attack_dir,
            min_def_d,
            second_def_d,
            in_backcourt_phase,
            pass_age,
            cid,
            screener,
            observed_coverage,
            form,
            shot_action,
            windup_ticks,
            is_catch_and_shoot,
            def_steal_attr: f64::from(
                self.teams[def_idx].players[def_rank].attributes[AttrIdx::Steal],
            ),
            handler_bh_attr: f64::from(
                self.teams[off_idx].players[rank].attributes[AttrIdx::BallHandle],
            ),
            shooter_speed_attr: f64::from(
                self.teams[off_idx].players[rank].attributes[AttrIdx::TopSpeed],
            ),
        };
        if self.shot_kinematics.is_some() && !matches!(chosen, CandidateAction::Hold) {
            self.state.screen_read_persistence = None;
        }
        let pre_exec_kinematics = if self.should_diagnose_player(owner_r) {
            let p = &self.state.players[usize::from(owner_r)];
            Some((libm::hypot(p.vx_m_s, p.vy_m_s), p.facing_rad))
        } else {
            None
        };
        if chosen != CandidateAction::PumpFake {
            let holder_st = &mut self.state.players[usize::from(owner_r)];
            if holder_st.action_state == PlayerActionState::PumpFake
                && holder_st.pump_fake_ticks == 0
            {
                holder_st.action_state = PlayerActionState::Idle;
            }
        }
        let exec_veto: Option<&'static str> = match chosen {
            CandidateAction::Hold => {
                if self.shot_kinematics.is_some() {
                    if self.state.game_phase == GamePhase::LiveBall
                        && self.state.possession_side == Some(off_side)
                        && self.state.screen_ready_ticks[off_idx] > 0
                    {
                        let prev_ticks = self
                            .state
                            .screen_read_persistence
                            .filter(|s| s.side == off_side)
                            .map_or(0, |s| s.hold_ticks);
                        self.state.screen_read_persistence =
                            Some(crate::state::ScreenReadPersistence {
                                side: off_side,
                                hold_ticks: prev_ticks.saturating_add(1).min(20),
                            });
                    } else {
                        self.state.screen_read_persistence = None;
                    }
                }
                self.record_hold_commitment(off_idx, owner_slot, owner_r);
                #[cfg(test)]
                crate::engine::clutch_probe::accepted_without_action();
                None
            }
            CandidateAction::FollowPlay => {
                if let Some(target) = follow_play_target {
                    self.set_follow_play_carry(off_idx, target);
                    self.pending_audit.follow_play_target = Some(target);
                    #[cfg(test)]
                    crate::engine::clutch_probe::follow_play_accepted(target);
                    None
                } else {
                    Some("no_follow_play_target")
                }
            }
            CandidateAction::Pivot { dir_idx } => {
                let shooter = &mut self.state.players[usize::from(owner_r)];
                let pivot_foot =
                    crate::tactics::pivot_foot_for_action(shooter.footwork.pivot_foot, dir_idx)
                        .expect("legal action mask must exclude pivot while both feet are locked");
                shooter.footwork.pivot_foot = pivot_foot;
                shooter.footwork.dribble_status = DribbleStatus::Gathered;
                shooter
                    .footwork
                    .gather_tick
                    .get_or_insert(self.state.sim_tick);
                shooter
                    .footwork
                    .gather_game_clock_ds
                    .get_or_insert(self.state.game_clock_ds);
                let (pivot_x, _) =
                    quantize_mm(ox).expect("in-court pivot location must fit frame coordinates");
                let (pivot_y, _) =
                    quantize_mm(oy).expect("in-court pivot location must fit frame coordinates");
                shooter.footwork.pivot_pos_mm = Some((pivot_x, pivot_y));
                let turn = if dir_idx == 0 { -1.0 } else { 1.0 } * (core::f64::consts::PI / 3.0);
                shooter.facing_rad = libm::atan2(
                    libm::sin(shooter.facing_rad + turn),
                    libm::cos(shooter.facing_rad + turn),
                );
                shooter.vx_m_s = 0.0;
                shooter.vy_m_s = 0.0;
                None
            }
            CandidateAction::PumpFake => {
                let shooter = &mut self.state.players[usize::from(owner_r)];
                shooter.pump_fake_ticks = fake_ticks;
                shooter.action_state = PlayerActionState::PumpFake;
                self.react_to_shot_motion(def_idx, nearest_def_r, ox, oy, min_def_d);
                None
            }
            CandidateAction::Drive { corridor } => {
                self.execute_handler_drive(&exec_ctx, corridor)?
            }
            CandidateAction::Pass { target_slot, .. } => {
                let target_slot = CourtSlot::try_from_raw(target_slot)
                    .expect("pass target must be a court slot 0..10");
                self.execute_handler_pass(&exec_ctx, target_slot)?
            }
            CandidateAction::Shoot => self.execute_handler_shoot(&exec_ctx)?,
        };

        if let Some((handler_speed_m_s, handler_yaw_rad)) = pre_exec_kinematics {
            let chosen_label =
                crate::engine::probes::decision_diagnostic_probe::format_candidate_action(chosen);
            let transition_reason = if switch_iso_active {
                "switch_iso_active"
            } else if follow_play_interrupted {
                "follow_play_interrupted"
            } else if carry_broken_urgent {
                "carry_broken_urgent"
            } else if hold_status == crate::engine::HoldCommitmentStatus::Reevaluate {
                "hold_reevaluated"
            } else {
                "cadence_evaluated"
            };
            self.record_handler_diagnostic(HandlerDiagnosticSnapshot {
                off_idx,
                owner_slot,
                owner_r,
                rank,
                ox,
                oy,
                handler_speed_m_s,
                handler_yaw_rad,
                dist_rim,
                nearest_def_r,
                min_def_d,
                second_def_d,
                in_backcourt_phase,
                pre_catch_scanned,
                drive_delta_t_ms,
                contest_at_release_cm,
                shot_window_clear,
                defender_closeout_overshoot,
                    observed_pnr_coverage,
                    pnr_screen_angle_quality,
                    pnr_roller_advantage_cm,
                    help_pull_count,
                    advantage_pass_target_open_cm,
                extra_pass_window,
                team_identity_profile,
                clutch_hierarchy_active,
                pump_fake_active: chosen == CandidateAction::PumpFake || self.state.players[usize::from(owner_r)].pump_fake_ticks > 0,
                switch_iso_active,
                mode: if endgame_wp { "endgame_wp" } else { "epv" },
                scored,
                chosen_action: Some(chosen_label.clone()),
                window_state: "evaluated",
                source: if unified_chosen.is_some() {
                    "decision_router"
                } else {
                    "legacy_policy"
                },
                transition_reason,
                intent_interrupt_reason: interrupt_reason_str,
                applied_action: if exec_veto.is_none() {
                    Some(chosen_label)
                } else {
                    None
                },
                veto_reason: exec_veto,
            });
        }

        Ok(())
    }

    fn execute_handler_drive(
        &mut self,
        ctx: &HandlerExecutionContext,
        corridor: u8,
    ) -> Result<Option<&'static str>, RngBudgetExceeded> {
        if crate::tactics::violates_double_dribble(
            &self.state.players[usize::from(ctx.owner_r)].footwork,
            PlayerActionState::Drive,
        ) {
            self.trigger_turnover_stoppage(RuleCode::VIO_DOUBLE_DRIBBLE, ctx.off_side, ctx.owner_r);
            return Ok(Some("vio_double_dribble"));
        }
        // On-ball strip turnover or reach-in foul risk during frontcourt drive
        if !ctx.in_backcourt_phase && ctx.min_def_d < 1.5 {
            let def_snap = &self.teams[ctx.def_idx].players[ctx.def_rank];
            let ball_handle = ctx.handler_bh_attr / 99.0;
            let gamble = def_snap.tendencies.gamble_steal.clamp(0.0, 1.0);
            let p_strip = apply_badges_for_hook(
                self.tunables.resolution.steal_hazard_base
                    * (0.45 + 0.55 * ctx.def_steal_attr / 99.0)
                    * (1.0 - 0.5 * ball_handle)
                    * (0.75 + 0.5 * gamble),
                4,
                &def_snap.badge_indices,
                &self.badges,
            )
            .clamp(0.0, 0.15);
            let fatigue = player_fatigue(
                &self.state.players[usize::from(ctx.nearest_def_r)],
                &self.tunables,
            );
            let p_strip = if self.shot_kinematics.is_some() {
                (p_strip * 4.80).clamp(0.0, 0.34)
            } else {
                p_strip
            };
            let p_reach = (self.tunables.referee.reach_foul_contact_base
                * (1.1 + 0.65 * (1.0 - ctx.def_steal_attr / 99.0) + fatigue + 0.25 * gamble)
                * if self.shot_kinematics.is_some() {
                    1.22
                } else {
                    1.0
                })
            .clamp(
                0.0,
                if self.shot_kinematics.is_some() {
                    0.22
                } else {
                    0.18
                },
            );
            let u_strip = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                ctx.cid,
                RngPurpose::StealRoll,
            )?;
            if u_strip < p_strip {
                self.award_live_steal(
                    ctx.off_idx,
                    ctx.owner_r,
                    ctx.nearest_def_r,
                    ctx.nearest_def_slot,
                );
                return Ok(Some("live_steal"));
            } else if u_strip < p_strip + p_reach {
                let rid = self.state.next_ruling_id;
                self.state.next_ruling_id += 1;
                self.state.oob_spot_xy = [ctx.ox, ctx.oy];
                self.state.oob_is_endline = false;
                let call = RuleCallSnapshot {
                    rule_code: RuleCode::FOUL_REACH_COMMON,
                    offending_side: ctx.off_side.opponent(),
                    offender_roster_idx: ctx.nearest_def_r,
                    victim_roster_idx: Some(ctx.owner_r),
                    ball_in_frontcourt_at_call: true,
                    interruption_spot: InboundSpot::NearestToInterruption,
                    stoppage_sideline_side: CourtSideLine::from_y_m(ctx.oy),
                    restart_shot_clock_ds: compute_shot_clock_reset(
                        ShotClockScenario::OffenseFrontcourtNonShotDefFoul,
                        self.state.shot_clock_ds,
                        self.state.game_clock_ds,
                        &self.ruleset,
                    ),
                    foul_category: 0,
                    ..RuleCallSnapshot::default()
                };
                self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                return Ok(Some("foul_reach_common"));
            }
        }

        self.state.active_drive_corridor = corridor;
        self.state.players[ctx.owner_r as usize]
            .footwork
            .dribble_status = DribbleStatus::Dribbling;
        self.state.players[ctx.owner_r as usize].action_state = PlayerActionState::Drive;
        self.state.players[ctx.owner_r as usize].action_timer_ds = 10;

        let handler_pos_idx = ctx.owner_slot.lineup_pos();
        let valid_scr_r = ctx.screener.unwrap_or(ctx.owner_r);
        let cov = ctx.observed_coverage.unwrap_or(PnrCoverageKind::Drop);
        let switch_iso_active = self.intent.switch_iso[ctx.off_idx].ticks_left > 0;

        // Steer initial velocity cleanly off screen / toward driving corridor
        let rim_xy = self.geom.rim_xy(ctx.attack_dir);
        let (raw_tx, raw_ty) = if self.state.ball_in_frontcourt
            && (self.state.screen_ready_ticks[ctx.off_idx] >= 1
                || self.state.play_screen_contact_ds[ctx.off_idx] >= 1)
            && corridor <= 2
            && valid_scr_r != ctx.owner_r
        {
            let sx = self.state.players[valid_scr_r as usize].x_m;
            let sy = self.state.players[valid_scr_r as usize].y_m;
            let scr_dist = libm::hypot(sx - ctx.ox, sy - ctx.oy);
            let rub_sign =
                choose_screen_rub_sign((ctx.ox, ctx.oy), (sx, sy), self.geom.half_width_m);
            let chase_xy = if ctx.nearest_def_r != ROSTER_IDX_NONE {
                let dp = &self.state.players[usize::from(ctx.nearest_def_r)];
                (dp.x_m, dp.y_m)
            } else {
                (ctx.ox + ctx.attack_dir * 1.1, ctx.oy)
            };
            let scr_geom = compute_ball_screen_geometry(
                (ctx.ox, ctx.oy),
                (sx, sy),
                self.state.players[valid_scr_r as usize].facing_rad,
                chase_xy,
                rim_xy,
                rub_sign,
            );
            let corridor_matches_rub = corridor == 2
                || (corridor == 0 && rub_sign > 0.0)
                || (corridor == 1 && rub_sign < 0.0);
            let need_shoulder_rub = self.state.play_screen_contact_ds[ctx.off_idx] == 0
                && (sx - ctx.ox) * ctx.attack_dir > -0.35
                && scr_dist < 4.5
                && corridor_matches_rub;
            match cov {
                PnrCoverageKind::Switch => {
                    if ctx.observed_coverage.is_some() {
                        self.state.pnr_read_branch[ctx.off_idx] = 5;
                    }
                    if need_shoulder_rub {
                        scr_geom.shoulder_rub_xy
                    } else {
                        (rim_xy.0 - ctx.attack_dir * 1.35, ctx.oy * 0.65)
                    }
                }
                PnrCoverageKind::Ice => {
                    if ctx.observed_coverage.is_some() && !switch_iso_active {
                        self.state.pnr_read_branch[ctx.off_idx] = 2;
                    }
                    (rim_xy.0 - ctx.attack_dir * 1.65, ctx.oy * 0.55)
                }
                _ => {
                    if ctx.observed_coverage.is_some() && !switch_iso_active {
                        self.state.pnr_read_branch[ctx.off_idx] = 1;
                    }
                    if need_shoulder_rub {
                        scr_geom.shoulder_rub_xy
                    } else {
                        (rim_xy.0 - ctx.attack_dir * 2.1, ctx.oy * 0.42)
                    }
                }
            }
        } else {
            match corridor {
                0 => (
                    rim_xy.0 - ctx.attack_dir * 1.15,
                    (ctx.oy + 1.4).clamp(-1.8, 2.3),
                ),
                1 => (
                    rim_xy.0 - ctx.attack_dir * 1.15,
                    (ctx.oy - 1.4).clamp(-2.3, 1.8),
                ),
                2 => (rim_xy.0 - ctx.attack_dir * 1.05, ctx.oy * 0.35),
                _ => (
                    ctx.ox - ctx.attack_dir * 1.5,
                    ctx.oy + if ctx.oy >= 0.0 { 0.85 } else { -0.85 },
                ),
            }
        };
        let (mut tx, ty) = self.geom.inbounds_nav_bounds(0.85).clamp(raw_tx, raw_ty);
        if self.state.ball_in_frontcourt {
            tx = if ctx.attack_dir > 0.0 {
                tx.max(1.35)
            } else {
                tx.min(-1.35)
            };
        }
        self.state.active_drive_target_xy = [tx, ty];
        let max_spd = self.tunables.physics.max_offball_speed_min_max_m_s[0]
            + (ctx.shooter_speed_attr / 99.0)
                * (self.tunables.physics.max_offball_speed_min_max_m_s[1]
                    - self.tunables.physics.max_offball_speed_min_max_m_s[0]);
        let dir_x = if self.state.ball_in_frontcourt
            && (ctx.ox * ctx.attack_dir) < 2.2
            && (tx - ctx.ox) * ctx.attack_dir < 0.0
        {
            0.0
        } else {
            tx - ctx.ox
        };
        let dir_y = ty - ctx.oy;
        let dn = libm::hypot(dir_x, dir_y).max(0.1);
        self.state.players[ctx.owner_r as usize].vx_m_s = (dir_x / dn) * (max_spd * 0.72);
        self.state.players[ctx.owner_r as usize].vy_m_s = (dir_y / dn) * (max_spd * 0.72);

        // Log PnR audit event with actual screener & coverage context
        if self.state.ball_in_frontcourt
            && (self.state.play_screen_contact_ds[ctx.off_idx] >= 1
                || self.state.screen_ready_ticks[ctx.off_idx] >= 1
                || self.state.pnr_read_branch[ctx.off_idx] > 0)
        {
            self.pending_audit.pnr_events.push(PnrAuditEvent {
                tick: self.state.sim_tick,
                possession_id: self.state.possession_id,
                offense_side: ctx.off_side,
                coverage: cov,
                handler_pullup_3: false,
                passed_out_of_blitz: false,
                roller_drew_help: ctx.second_def_d < 2.6,
                extra_pass_to_corner: false,
                open_corner_3_attempt: false,
                handler_tov: false,
                pre_switch_triggered: cov == PnrCoverageKind::Switch,
                big_forced_iso: handler_pos_idx >= 3 && ctx.min_def_d < 2.0,
            });
        }
        Ok(None)
    }

    fn execute_handler_pass(
        &mut self,
        ctx: &HandlerExecutionContext,
        target_slot: CourtSlot,
    ) -> Result<Option<&'static str>, RngBudgetExceeded> {
        let target_team = target_slot.team_index();
        let target_r =
            self.state.team_states[target_team].active_lineup_slots[target_slot.lineup_pos()];
        let receiver = self.state.players[usize::from(target_r)];
        let (tx, ty) = (receiver.x_m, receiver.y_m);
        let dist = libm::hypot(tx - ctx.ox, ty - ctx.oy);
        let shooter_snap = &self.teams[ctx.off_idx].players[ctx.rank];
        let pass_accuracy = f64::from(shooter_snap.attributes[AttrIdx::PassAccuracy]) / 99.0;
        let [min_speed, max_speed] = self.tunables.physics.pass_speed_min_max;
        let speed = min_speed + pass_accuracy * (max_speed - min_speed);

        // Evaluate passing lane bobble risk against closest defender to pass segment
        let mut best_lane_d = 9.0_f64;
        let mut lane_def_r = self.state.team_states[ctx.def_idx].active_lineup_slots[0];
        for p_pos in 0..5 {
            let dr = self.state.team_states[ctx.def_idx].active_lineup_slots[p_pos];
            if dr != ROSTER_IDX_NONE {
                let dp = &self.state.players[dr as usize];
                let d_seg = Self::point_to_segment_dist(dp.x_m, dp.y_m, ctx.ox, ctx.oy, tx, ty);
                if d_seg < best_lane_d {
                    best_lane_d = d_seg;
                    lane_def_r = dr;
                }
            }
        }
        let lane_def_snap = &self.teams[ctx.def_idx].players[(lane_def_r as usize) % 15];
        let (_, p_defl) = crate::resolve::compute_pass_intercept_prob(
            shooter_snap,
            lane_def_snap,
            best_lane_d,
            1.55,
            &self.tunables,
        );
        let handler_pos_idx = ctx.owner_slot.lineup_pos();
        let handler_role_idx =
            self.state.slot_bindings[ctx.off_idx].role_for_slot_or_default(handler_pos_idx);
        let target_pos_idx = target_slot.lineup_pos();
        let target_role_idx =
            self.state.slot_bindings[ctx.off_idx].role_for_slot_or_default(target_pos_idx);
        let handler_action = self.active_play_graph_action(ctx.off_idx, handler_pos_idx);
        let is_dho_pass = !ctx.in_backcourt_phase
            && dist <= 2.45
            && handler_action
                .map(|action| {
                    matches!(
                        action.action_kind,
                        PlayActionKindV2::Dho | PlayActionKindV2::FakeDhoKeep
                    ) && usize::from(action.target_role).min(4) == target_role_idx
                })
                .unwrap_or_else(|| {
                    self.active_play_phase(ctx.off_idx).is_some_and(|phase| {
                        let action = phase.actions[handler_role_idx];
                        action.0 == PlayActionKindV2::Dho as u8
                            && usize::from(action.3).min(4) == target_role_idx
                    })
                });
        // A "fake DHO keep" is a DHO action the handler declines to hand
        // off: the cutter keeps the ball and the handler keeps space.
        // It is a real hand-off only when the graph says so.
        let fake_dho_keep = handler_action.is_some_and(|action| {
            action.action_kind == PlayActionKindV2::FakeDhoKeep
                && usize::from(action.target_role).min(4) == target_role_idx
        });
        let forward_delta = (tx - ctx.ox) * ctx.attack_dir;
        let observation = execution_hooks::PassStyleObservation {
            player: self.player_policy_observation(ctx.off_idx, ctx.owner_r),
            target_slot: target_slot.raw(),
            receiver_distance_m: dist,
        };
        let options = if is_dho_pass && !fake_dho_keep {
            &[PassKind::Handoff][..]
        } else if ctx.in_backcourt_phase && dist > 8.0 && forward_delta > 6.0 {
            &[
                PassKind::Chest,
                PassKind::Bounce,
                PassKind::Lob,
                PassKind::Outlet,
            ][..]
        } else {
            &[PassKind::Chest, PassKind::Bounce, PassKind::Lob][..]
        };
        let proposed = execution_hooks::decide_without_rng(
            self.policies.at_player::<execution_hooks::PassStyle>(
                observation.player,
                self.player_policy_slot(observation.player.roster),
            ),
            &observation,
            options,
            &(
                is_dho_pass,
                fake_dho_keep,
                best_lane_d,
                dist,
                pass_accuracy,
                ctx.in_backcourt_phase,
                forward_delta,
            ),
            |&(dho, fake, lane, distance, accuracy, backcourt, ahead)| {
                PassKind::from_u8(select_pass_kind(
                    dho, fake, lane, distance, accuracy, backcourt, ahead,
                ))
            },
            |kind| options.contains(kind),
        );
        let Some(mut kind) =
            self.accept_policy::<execution_hooks::PassStyle>(ctx.off_idx, proposed)
        else {
            return Ok(Some("policy_rejected_pass_style"));
        };
        {
            let side = Self::policy_side(ctx.off_idx);
            let has_custom_pass = self.decision_router.has_custom_provider_for_actor(
                side,
                Some(ctx.owner_r),
                crate::decision::DecisionKind::OnBallDecision,
            );
            if options.len() > 1
                && self.decision_router.should_invoke_for_actor(
                    side,
                    Some(ctx.owner_r),
                    crate::decision::DecisionKind::OnBallDecision,
                )
            {
                let mut dctx = std::collections::BTreeMap::new();
                dctx.insert("sub_decision".to_string(), "pass_style".to_string());
                dctx.insert("pass_dist_m".to_string(), format!("{dist:.2}"));
                dctx.insert("lane_clearance_m".to_string(), format!("{best_lane_d:.2}"));
                dctx.insert(
                    "in_backcourt".to_string(),
                    ctx.in_backcourt_phase.to_string(),
                );
                let legal: Vec<crate::decision::LegalAction> = options
                    .iter()
                    .map(|&opt| {
                        let (id, label, desc) = match opt {
                            PassKind::Chest => ("chest", "Chest Pass", "Fast direct chest pass"),
                            PassKind::Bounce => (
                                "bounce",
                                "Bounce Pass",
                                "Low bounce pass under defender arms",
                            ),
                            PassKind::Lob => {
                                ("lob", "Lob Pass", "High-arc lob pass over the defense")
                            }
                            PassKind::Handoff => ("handoff", "Handoff", "Close dribble handoff"),
                            PassKind::Outlet => {
                                ("outlet", "Outlet Pass", "Long transition outlet pass")
                            }
                            PassKind::Reserved => ("chest", "Chest Pass", "Fast direct chest pass"),
                        };
                        crate::decision::LegalAction {
                            id: id.to_string(),
                            label: label.to_string(),
                            description: desc.to_string(),
                            code_score: Some(if opt == kind { 1.0 } else { 0.4 }),
                        }
                    })
                    .collect();
                let mut rng = || 0.5;
                if let Some(chosen_id) = self.invoke_decision(
                    ctx.off_idx,
                    crate::decision::DecisionKind::OnBallDecision,
                    Some(ctx.owner_r),
                    "Choose the pass trajectory/style for this pass.",
                    legal,
                    dctx,
                    &mut rng,
                ) {
                    if has_custom_pass {
                        let mapped = match chosen_id.as_str() {
                            "chest" => Some(PassKind::Chest),
                            "bounce" => Some(PassKind::Bounce),
                            "lob" => Some(PassKind::Lob),
                            "handoff" => Some(PassKind::Handoff),
                            "outlet" => Some(PassKind::Outlet),
                            _ => None,
                        };
                        if let Some(k) = mapped.filter(|k| options.contains(k)) {
                            kind = k;
                        }
                    }
                }
            }
        }
        let pass_kind_u8 = kind as u8;
        // The physics draw remains after a successful legal pass choice;
        // a rejected pass style must not spend the StealRoll budget.
        let u_steal = sample_u53_checked(
            self.philox_key,
            self.state.possession_id,
            self.state.possession_tick,
            &mut self.state.rng_sample_counters.0,
            ctx.cid,
            RngPurpose::StealRoll,
        )?;
        let intercepted_by = None;
        let will_bobble = u_steal < p_defl * 0.28;
        let flight_scale = match pass_kind_u8 {
            pass::LOB => 0.60,
            pass::BOUNCE => 0.85,
            _ => 1.0,
        };
        let start = [
            ctx.ox,
            ctx.oy,
            1.4 + self.state.players[usize::from(ctx.owner_r)].z_m,
        ];
        let target_z = if pass_kind_u8 == pass::BOUNCE {
            1.15 + receiver.z_m
        } else {
            1.35 + receiver.z_m
        };
        let final_flight_ticks = if is_dho_pass && !fake_dho_keep {
            2
        } else if pass_kind_u8 == pass::LOB {
            pass::lob_flight_ticks(start, [tx, ty, target_z])
        } else {
            (10.0 * dist / (speed * flight_scale))
                .round()
                .clamp(2.0, 24.0) as u16
        };
        let lead_s = if is_dho_pass && !fake_dho_keep {
            0.0
        } else {
            (f64::from(final_flight_ticks) * 0.1 * 0.40).min(0.38)
        };
        let bounds = self.geom.inbounds_nav_bounds(0.55);
        let (catch_x, catch_y) =
            bounds.clamp(tx + receiver.vx_m_s * lead_s, ty + receiver.vy_m_s * lead_s);
        let target = [catch_x, catch_y, target_z];
        let is_extra = self.state.ball.last_passer_roster_idx.is_some() && ctx.pass_age <= 12;
        let receiver_min_def_d = {
            let mut dmin = f64::INFINITY;
            for &dr in &self.state.team_states[ctx.def_idx].active_lineup_slots {
                if dr == ROSTER_IDX_NONE {
                    continue;
                }
                let dp = &self.state.players[usize::from(dr)];
                let d = libm::hypot(dp.x_m - tx, dp.y_m - ty);
                if d < dmin {
                    dmin = d;
                }
            }
            dmin
        };
        let is_extra_rotation_chain =
            is_extra && (self.state.xout_timer_ds[ctx.def_idx] > 0 || receiver_min_def_d >= 2.2);

        // Activate weak-side X-Out rotation on penetration/PnR kickout or genuine rotation-chain extra pass
        if self.state.ball_in_frontcourt
            && (self.geom.dist_to_rim(ctx.ox, ctx.oy, ctx.attack_dir) < 5.8
                || self.state.screen_ready_ticks[ctx.off_idx] >= 2
                || is_extra_rotation_chain)
        {
            let tgt_rim_d = self.geom.dist_to_rim(tx, ty, ctx.attack_dir);
            if tgt_rim_d > 5.6
                && ty.abs() > 3.2
                && (ty * ctx.oy < 0.0 || ctx.oy.abs() < 2.6 || is_extra_rotation_chain)
            {
                let on_ball_dp = (ctx.nearest_def_r != ROSTER_IDX_NONE)
                    .then_some(usize::from(ctx.nearest_def_slot) % 5);
                let mut best_dp = None;
                let mut eligible = [0; 5];
                let mut count = 0;
                let mut best_d = 6.5_f64;
                for dp in 0..5 {
                    if Some(dp) == on_ball_dp {
                        continue;
                    }
                    let dr = self.state.team_states[ctx.def_idx].active_lineup_slots[dp];
                    if dr == ROSTER_IDX_NONE {
                        continue;
                    }
                    let d_corner = libm::hypot(
                        self.state.players[dr as usize].x_m - tx,
                        self.state.players[dr as usize].y_m - ty,
                    );
                    if d_corner > 1.6 && d_corner < 6.5 {
                        eligible[count] = dp as u8;
                        count += 1;
                        if d_corner < best_d {
                            best_d = d_corner;
                            best_dp = Some(dp as u8);
                        }
                    }
                }
                let team = self.team_policy_observation(ctx.def_idx);
                let eligible = &eligible[..count];
                let proposed = execution_hooks::decide_without_rng(
                    self.policies.at::<execution_hooks::XOut>(team.side),
                    &team,
                    eligible,
                    &best_dp,
                    |slot| *slot,
                    |slot| eligible.contains(slot),
                );
                let mut chosen_rot_dp = self
                    .accept_policy::<execution_hooks::XOut>(ctx.def_idx, proposed)
                    .map(usize::from);
                if !eligible.is_empty() {
                    let def_side = Self::policy_side(ctx.def_idx);
                    let has_custom_xout = self.decision_router.has_custom_provider(
                        def_side,
                        crate::decision::DecisionKind::DefensiveDecision,
                    );
                    if self
                        .decision_router
                        .should_invoke(def_side, crate::decision::DecisionKind::DefensiveDecision)
                    {
                        let mut dctx = std::collections::BTreeMap::new();
                        dctx.insert("sub_decision".to_string(), "xout_rotation".to_string());
                        let mut legal = Vec::with_capacity(eligible.len() + 1);
                        for &dp in eligible {
                            legal.push(crate::decision::LegalAction {
                                id: format!("rotate_slot_{dp}"),
                                label: format!("X-Out Rotate Slot {dp}"),
                                description:
                                    "Rotate weak-side defender to cover corner/wing shooter"
                                        .to_string(),
                                code_score: Some(if Some(usize::from(dp)) == chosen_rot_dp {
                                    1.0
                                } else {
                                    0.45
                                }),
                            });
                        }
                        legal.push(crate::decision::LegalAction {
                            id: "no_xout".to_string(),
                            label: "Hold Assignments".to_string(),
                            description: "Do not trigger X-Out rotation on this pass".to_string(),
                            code_score: Some(if chosen_rot_dp.is_none() { 1.0 } else { 0.25 }),
                        });
                        let mut rng = || 0.5;
                        if let Some(chosen_id) = self.invoke_decision(
                            ctx.def_idx,
                            crate::decision::DecisionKind::DefensiveDecision,
                            None,
                            "Choose which weak-side defender executes the X-Out rotation on the kickout pass.",
                            legal,
                            dctx,
                            &mut rng,
                        ) {
                            if has_custom_xout {
                                if chosen_id == "no_xout" {
                                    chosen_rot_dp = None;
                                } else if let Some(rest) = chosen_id.strip_prefix("rotate_slot_") {
                                    if let Ok(dp) = rest.parse::<u8>() {
                                        if eligible.contains(&dp) {
                                            chosen_rot_dp = Some(usize::from(dp));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(rot_dp) = chosen_rot_dp {
                    self.transient_debug_flags[ctx.def_idx * 5 + rot_dp] |= 1 << 4;
                    self.state.xout_rotator_slot[ctx.def_idx] =
                        CourtSlot::from_team_pos(ctx.def_idx, rot_dp);
                    self.state.xout_timer_ds[ctx.def_idx] = 14;
                }
            }
            if self.state.screen_ready_ticks[ctx.off_idx] >= 2 {
                let cov = self.audit_defensive_coverage(ctx.def_idx);
                if matches!(
                    cov,
                    PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover
                ) {
                    self.pending_audit.pnr_events.push(PnrAuditEvent {
                        tick: self.state.sim_tick,
                        possession_id: self.state.possession_id,
                        offense_side: ctx.off_side,
                        coverage: cov,
                        handler_pullup_3: false,
                        passed_out_of_blitz: true,
                        roller_drew_help: ctx.second_def_d < 2.8,
                        extra_pass_to_corner: is_extra && ty.abs() > 5.2,
                        open_corner_3_attempt: false,
                        handler_tov: false,
                        pre_switch_triggered: false,
                        big_forced_iso: false,
                    });
                }
            }
        }

        {
            let passer = &mut self.state.players[usize::from(ctx.owner_r)];
            crate::engine::frames::register_gather(
                &mut passer.footwork,
                ctx.ox,
                ctx.oy,
                self.state.sim_tick,
                self.state.game_clock_ds,
            );
            passer.action_state = PlayerActionState::Pass;
            passer.facing_rad = libm::atan2(ty - ctx.oy, tx - ctx.ox);
            passer.footwork.release_tick = Some(self.state.sim_tick);
        }
        self.state.ball.ball_state = BallState::PassFlight;
        self.state.ball.owner_slot = None;
        self.state.ball.position_m = start;
        self.state.ball.pass_ctx = Some(PassFlightContext {
            passer_slot: ctx.owner_slot,
            target_slot,
            pass_kind: pass_kind_u8,
            is_extra_pass: is_extra,
            ticks_elapsed: 0,
            total_flight_ticks: final_flight_ticks,
            start_pos_m: start,
            target_pos_m: target,
            intercepted_by,
            will_bobble,
        });
        self.push_event(GameRecordEventPayload::PassReleased {
            passer_roster_idx: ctx.owner_r,
            target_roster_idx: target_r,
            pass_kind: pass_kind_u8,
            is_extra_pass: if is_extra { 1 } else { 0 },
            flight_ticks: final_flight_ticks,
        });
        Ok(None)
    }

    fn execute_handler_shoot(
        &mut self,
        ctx: &HandlerExecutionContext,
    ) -> Result<Option<&'static str>, RngBudgetExceeded> {
        let shooter = &self.state.players[usize::from(ctx.owner_r)];
        let is_aerial_tap = crate::engine::is_aerial_rebound_tap(shooter.z_m, shooter.action_state);
        if self.state.ball.live_ball_03s_restricted
            && !crate::engine::live_ball_03s_allows_shot(ctx.form, is_aerial_tap)
        {
            self.trigger_turnover_stoppage(RuleCode::VIO_03S_EXPIRED, ctx.off_side, ctx.owner_r);
            return Ok(Some("vio_03s_expired"));
        }
        if ctx.windup_ticks == 0 {
            self.clear_pending_shot();
            let immediate_snapshot = if self.shot_kinematics.is_some() {
                let owner = &self.state.players[usize::from(ctx.owner_r)];
                let attack_dir = crate::rules::attack_direction(self.state.quarter, ctx.off_idx);
                let rim_xy = self.geom.rim_xy(attack_dir);
                let rim_dx = rim_xy.0 - owner.x_m;
                let rim_dy = rim_xy.1 - owner.y_m;
                let facing_err_rad = if libm::hypot(rim_dx, rim_dy) > 1.0e-9 {
                    crate::physics::wrap_angle_pi(libm::atan2(rim_dy, rim_dx) - owner.facing_rad)
                        .abs()
                        .min(core::f64::consts::PI)
                } else {
                    0.0
                };
                Some(crate::TakeoffKinematicsSnapshot {
                    horiz_speed_m_s: libm::hypot(owner.vx_m_s, owner.vy_m_s),
                    facing_err_rad,
                    takeoff_tick: self.state.sim_tick,
                })
            } else {
                None
            };
            let initiated_off_screen = self.state.ball_in_frontcourt
                && (self.state.play_screen_contact_ds[ctx.off_idx] >= 1
                    || self.state.screen_ready_ticks[ctx.off_idx] >= 1);
            self.release_field_goal(
                ctx.off_idx,
                ctx.owner_slot.raw(),
                ctx.owner_r,
                ctx.nearest_def_slot,
                ctx.nearest_def_r,
                ctx.min_def_d,
                ctx.is_catch_and_shoot,
                None,
                immediate_snapshot,
                initiated_off_screen,
            )?;
            return Ok(None);
        }
        let start_tick = self.state.sim_tick;
        let release_at_tick = start_tick.saturating_add(u32::from(ctx.windup_ticks));
        let takeoff = crate::engine::shot_forms::shot_takeoff(
            &self.teams[ctx.off_idx].players[ctx.rank],
            ctx.form,
        );
        let can_ground_prep = !is_aerial_tap
            && matches!(ctx.form, ShotForm::Jumper | ShotForm::Floater)
            && shooter.z_m <= 0.0
            && shooter.vz_m_s <= 0.0
            && !shooter.footwork.pivot_lifted_for_shot_or_pass
            && !shooter.footwork.foot_touched_down_while_lifted
            && matches!(
                shooter.footwork.dribble_status,
                DribbleStatus::LiveTripleThreat
                    | DribbleStatus::Dribbling
                    | DribbleStatus::Gathered
            );
        let shooter = &mut self.state.players[usize::from(ctx.owner_r)];
        crate::engine::frames::register_gather(
            &mut shooter.footwork,
            ctx.ox,
            ctx.oy,
            start_tick,
            self.state.game_clock_ds,
        );
        shooter.shot_windup_ticks = ctx.windup_ticks;
        shooter.action_state = ctx.shot_action;
        if can_ground_prep {
            // A one-tick windup has no full preparation tick available: it
            // takes off on the next tick. Longer windups reserve one complete
            // grounded kinematic tick before takeoff.
            let takeoff_at_tick = if ctx.windup_ticks >= 2 {
                start_tick.saturating_add(2)
            } else {
                start_tick.saturating_add(1)
            };
            self.state.shot_lifecycle = ShotLifecycleState {
                phase: ShotPhase::GroundPrep,
                takeoff_at_tick: Some(takeoff_at_tick),
                release_at_tick: Some(release_at_tick),
                takeoff_snapshot: None,
            };
        } else {
            shooter.footwork.gather_tick.get_or_insert(start_tick);
            shooter.footwork.dribble_status = DribbleStatus::AirborneWithBall;
            shooter.footwork.jump_tick = Some(start_tick);
            shooter
                .footwork
                .gather_game_clock_ds
                .get_or_insert(self.state.game_clock_ds);
            // 起跳离手前抬起中枢脚合法，但球必须在重新触地前离手
            if shooter.footwork.pivot_foot != PivotFoot::Unset {
                shooter.footwork.pivot_lifted_for_shot_or_pass = true;
            }
            shooter.footwork.foot_touched_down_while_lifted = false;
            shooter.footwork.release_tick = None;
            if shooter.z_m == 0.0 && shooter.vz_m_s == 0.0 {
                shooter.vz_m_s = takeoff;
            }
            self.state.shot_lifecycle = ShotLifecycleState {
                phase: ShotPhase::AirRise,
                takeoff_at_tick: None,
                release_at_tick: Some(release_at_tick),
                takeoff_snapshot: None,
            };
        }
        self.pending_shot_off_screen = if self.state.ball_in_frontcourt
            && (self.state.play_screen_contact_ds[ctx.off_idx] >= 1
                || self.state.screen_ready_ticks[ctx.off_idx] >= 1)
        {
            Some((self.state.possession_id, ctx.owner_r))
        } else {
            None
        };
        self.state.ball.pending_release = Some(PendingShotRelease {
            shooter_roster_idx: ctx.owner_r,
            is_catch_and_shoot: ctx.is_catch_and_shoot,
            deferred_foul: None,
        });
        // Wind-up starts after the normal owner-sync phase for this tick; explicitly
        // freeze the live dribble state and attach the ball to the shooter's hand now.
        let release_facing = self.state.players[usize::from(ctx.owner_r)].facing_rad;
        let standing_reach_cm = self.teams[ctx.off_idx].players[ctx.rank]
            .physical
            .standing_reach_cm;
        self.state.ball.ball_state = BallState::Held;
        self.state.ball.position_m = [
            ctx.ox + libm::cos(release_facing) * 0.28,
            ctx.oy + libm::sin(release_facing) * 0.28,
            if can_ground_prep {
                1.30
            } else {
                standing_reach_cm * 0.009
            } + self.state.players[usize::from(ctx.owner_r)].z_m,
        ];
        self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];
        self.react_to_shot_motion(
            ctx.def_idx,
            ctx.nearest_def_r,
            ctx.ox,
            ctx.oy,
            ctx.min_def_d,
        );
        Ok(None)
    }

    /// 活球抢断：球权交给防守方并以其抢断人位置建立新的进攻回合
    pub(super) fn award_live_steal(
        &mut self,
        off_idx: usize,
        victim_r: u8,
        stealer_r: u8,
        stealer_slot: u8,
    ) {
        let def_idx = 1 - off_idx;
        let off_side = if off_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let def_side = off_side.opponent();
        self.push_event(GameRecordEventPayload::TurnoverCommitted {
            offender_roster_idx: victim_r,
            team_side: off_idx as u8,
            turnover_rule_code: RuleCode::NONE as u16,
            stealer_roster_idx: stealer_r,
            is_live_steal: 1,
        });
        self.state.possession_side = Some(def_side);
        self.reset_possession_epoch();
        self.record_defense_possession_outcome(def_idx, off_idx, 0);
        let sc = compute_shot_clock_reset(
            ShotClockScenario::LiveStealOrDefRebound,
            self.state.shot_clock_ds,
            self.state.game_clock_ds,
            &self.ruleset,
        );
        let gc_ds = self.state.game_clock_ds;
        set_clocks_exact_ds(&mut self.state, gc_ds, sc);
        self.state.shot_clock_running = sc.is_some();
        self.state.ball.ball_state = BallState::Held;
        self.state.ball.owner_slot = Some(stealer_slot);
        self.state.ball.last_touched_by_slot = Some(stealer_slot);
        self.state.ball.last_team_control_side = Some(def_side);
        let gather_tick = self.state.sim_tick;
        let gather_game_clock_ds = self.state.game_clock_ds;
        {
            let victim = &mut self.state.players[usize::from(victim_r)];
            victim.pump_fake_ticks = 0;
            if victim.action_state == PlayerActionState::PumpFake {
                victim.action_state = PlayerActionState::Idle;
            }
        }
        let (dx, dy) = {
            let dp = &mut self.state.players[usize::from(stealer_r)];
            dp.action_state = PlayerActionState::Catch;
            dp.action_timer_ds = 4;
            dp.feet_set_ticks = 0;
            dp.footwork = crate::engine::frames::footwork_for_catch(
                dp.z_m > 0.02 || dp.vz_m_s > 0.0,
                gather_tick,
                gather_game_clock_ds,
            );
            (dp.x_m, dp.y_m)
        };
        self.state.ball.position_m = [dx, dy, 1.25];
        self.state.ball_in_frontcourt =
            self.player_control_is_in_frontcourt(def_idx, stealer_r, dx);
        self.state.backcourt_8s_timer_ds = 0;
        // StartPlay and its setup policies must read the committed steal, not the victim's clock.
        self.start_offensive_possession(def_idx, false, true);
        self.push_event(GameRecordEventPayload::PossessionEstablished {
            possession_id: self.state.possession_id,
            side: def_idx as u8,
            handler_roster_idx: stealer_r,
            trigger_kind: 3,
            new_shot_clock_ds: encode_shot_clock_opt(self.state.shot_clock_ds),
        });
    }
}

impl SimulationEngine {
    pub(in crate::engine) fn decide_crash_offensive_glass(
        &mut self,
        off_idx: usize,
        crash: &mut [bool; 5],
    ) {
        let side = Self::policy_side(off_idx);
        let has_custom_crash = self
            .decision_router
            .has_custom_provider(side, crate::decision::DecisionKind::OffBallDecision);
        if !self
            .decision_router
            .should_invoke(side, crate::decision::DecisionKind::OffBallDecision)
        {
            return;
        }
        let mut dctx = std::collections::BTreeMap::new();
        dctx.insert(
            "sub_decision".to_string(),
            "crash_offensive_glass".to_string(),
        );
        let legal = vec![
            crate::decision::LegalAction {
                id: "balanced_crash".to_string(),
                label: "Balanced Glass".to_string(),
                description: "Use standard offensive glass crash assignments".to_string(),
                code_score: Some(1.0),
            },
            crate::decision::LegalAction {
                id: "crash_aggressive".to_string(),
                label: "Crash Aggressively".to_string(),
                description:
                    "Send up to 3 players to crash the offensive glass (risks transition defense)"
                        .to_string(),
                code_score: Some(0.5),
            },
            crate::decision::LegalAction {
                id: "get_back_transition".to_string(),
                label: "Get Back on D".to_string(),
                description: "Prioritize transition defense over offensive rebounds".to_string(),
                code_score: Some(0.5),
            },
        ];
        let mut rng = || 0.5;
        if let Some(chosen_id) = self.invoke_decision(
            off_idx,
            crate::decision::DecisionKind::OffBallDecision,
            None,
            "A shot is in the air. Decide offensive rebounding crash posture vs transition defense.",
            legal,
            dctx,
            &mut rng,
        ) {
            if has_custom_crash {
                match chosen_id.as_str() {
                    "crash_aggressive" => {
                        let mut count = crash.iter().filter(|&&c| c).count();
                        for c in crash.iter_mut() {
                            if !*c && count < 3 {
                                *c = true;
                                count += 1;
                            }
                        }
                    }
                    "get_back_transition" => {
                        *crash = [false; 5];
                    }
                    _ => {}
                }
            }
        }
    }
}
