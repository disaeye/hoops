// 持球人动作评估与打分：常规 EPV、决胜时刻 WP、传球风险与犯规/施压判定。

use crate::engine::SimulationEngine;
use crate::execution_hooks;
use crate::intent_state::SELF_COACH_NONE;
use crate::{OffBallIntent, PlayerIntent};
use crate::model::{FollowPlayTarget, SUB_DS_UNITS};
use crate::physics::pass;
use crate::resolve::{
    compute_shot_probabilities, weak_hand_finish, ShotEvalInputs, ShotForm, ShotOutcomeProbs,
};
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::player_fatigue;
use crate::rules::{compute_shot_clock_reset, is_team_in_bonus, ShotClockScenario};
use crate::tactics::{
    evaluate_drive_arrival_advantage, evaluate_wp_hold, evaluate_wp_pass, evaluate_wp_shoot,
    follow_play_late_penalty, is_high_post_hub_player, is_interior_post_player, Advantage3v3Read,
    CandidateAction, ClutchHierarchyRead, DuelPlayerKinematics, EndgameWpContext, EpvEvaluator,
    EpvShotContext, OffensiveIdentityModulation, Pnr2v2Read, PumpFakeDuelAssessment,
    ShotWindowAssessment, WpPassInput,
};
use crate::{config_ir::*, enums::*, state::*};

pub(in crate::engine) struct SelfCoachDecisionRecord {
    pub(in crate::engine) decision_action: u8,
    pub(in crate::engine) handler_epv_centi: i16,
    pub(in crate::engine) pass1_slot: u8,
    pub(in crate::engine) pass1_value_centi: i16,
    pub(in crate::engine) pass1_intercept_permille: u16,
    pub(in crate::engine) pass2_slot: u8,
    pub(in crate::engine) pass2_value_centi: i16,
    pub(in crate::engine) pass2_intercept_permille: u16,
}

#[derive(Clone, Copy)]
pub(super) struct HandlerHazardContext {
    pub(super) off_idx: usize,
    pub(super) def_idx: usize,
    pub(super) off_side: CommandSide,
    pub(super) owner_r: u8,
    pub(super) nearest_def_r: u8,
    pub(super) nearest_def_slot: u8,
    pub(super) ox: f64,
    pub(super) oy: f64,
    pub(super) min_def_d: f64,
    pub(super) second_def_d: f64,
    pub(super) in_backcourt_phase: bool,
    pub(super) handler_feet_ticks: u16,
    pub(super) cid: u8,
    pub(super) rank: usize,
}

pub(super) struct HandlerWpScoreContext<'a> {
    pub(super) off_idx: usize,
    pub(super) def_idx: usize,
    pub(super) owner_r: u8,
    pub(super) ox: f64,
    pub(super) oy: f64,
    pub(super) attack_dir: f64,
    pub(super) in_backcourt_phase: bool,
    pub(super) min_def_d: f64,
    pub(super) score_diff: i32,
    pub(super) shooter_snap: &'a CompiledPlayerSnapshot,
    pub(super) shot_probs: ShotOutcomeProbs,
    pub(super) is_three: bool,
    pub(super) windup_ticks: u8,
    pub(super) follow_play_target: Option<FollowPlayTarget>,
    pub(super) fake_gain: f64,
}

pub(super) struct HandlerEpvScoreContext<'a> {
    pub(super) off_idx: usize,
    pub(super) def_idx: usize,
    pub(super) owner_slot: u8,
    pub(super) owner_r: u8,
    pub(super) ox: f64,
    pub(super) oy: f64,
    pub(super) attack_dir: f64,
    pub(super) in_backcourt_phase: bool,
    pub(super) dist_rim: f64,
    pub(super) c_geom: f64,
    pub(super) rim_help: f64,
    pub(super) sc_ds: u16,
    pub(super) is_buzzer_situation: bool,
    pub(super) is_three: bool,
    pub(super) zone: u8,
    pub(super) fat_pen: f64,
    pub(super) pass_age: u32,
    pub(super) last_passer_opt: Option<u8>,
    pub(super) is_catch_and_shoot: bool,
    pub(super) form: ShotForm,
    pub(super) assist_quality: f64,
    pub(super) clutch: bool,
    pub(super) handler_feet_ticks: u16,
    pub(super) observed_coverage: Option<PnrCoverageKind>,
    pub(super) pnr_read: Pnr2v2Read,
    pub(super) adv_3v3: Advantage3v3Read,
    pub(super) team_identity: OffensiveIdentityModulation,
    pub(super) clutch_read: ClutchHierarchyRead,
    pub(super) follow_play_target: Option<FollowPlayTarget>,
    pub(super) switch_iso_drive_bonus: f64,
    pub(super) switch_iso_shot_bonus: f64,
    pub(super) atk_duel: DuelPlayerKinematics,
    pub(super) def_duel: Option<DuelPlayerKinematics>,
    pub(super) shot_window: ShotWindowAssessment,
    pub(super) pump_fake_duel: PumpFakeDuelAssessment,
    pub(super) shooter_snap: &'a CompiledPlayerSnapshot,
    pub(super) def_snap: &'a CompiledPlayerSnapshot,
    pub(super) epv_eval: &'a EpvEvaluator<'a>,
    pub(super) off_team_eval: &'a [(u8, &'a CompiledPlayerSnapshot, f64, f64)],
    pub(super) handler_eval_idx: usize,
}

/// Decide the trajectory kind of a pass from the live geometry.
///
/// `is_dho_candidate` marks a close pass to the handler's DHO target, and
/// `fake_dho_keep` marks the case where the graph asks the handler to keep the
/// ball instead of handing it off. A real hand-off therefore requires a DHO
/// action *and* the absence of the fake keep.
#[allow(clippy::too_many_arguments)]
pub fn select_pass_kind(
    is_dho_candidate: bool,
    fake_dho_keep: bool,
    best_lane_d: f64,
    dist_m: f64,
    pass_accuracy: f64,
    in_backcourt_phase: bool,
    forward_delta_m: f64,
) -> u8 {
    if is_dho_candidate && !fake_dho_keep {
        return pass::HANDOFF;
    }
    if best_lane_d < 0.85 && dist_m >= 7.0 && pass_accuracy >= 0.68 {
        return pass::LOB;
    }
    if best_lane_d < 0.65 && (2.8..=8.0).contains(&dist_m) {
        return pass::BOUNCE;
    }
    if in_backcourt_phase && dist_m > 8.0 && forward_delta_m > 6.0 {
        return pass::OUTLET;
    }
    pass::CHEST
}

impl SimulationEngine {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) fn endgame_wp_pass_value(
        &self,
        ctx: &EndgameWpContext<'_>,
        off_idx: usize,
        def_idx: usize,
        target_slot: u8,
        ox: f64,
        oy: f64,
        attack_dir: f64,
        in_backcourt_phase: bool,
        shooter_snap: &CompiledPlayerSnapshot,
    ) -> f64 {
        let target_pos = usize::from(target_slot) % 5;
        let target_r = self.state.team_states[off_idx].active_lineup_slots[target_pos];
        if target_r == ROSTER_IDX_NONE || usize::from(target_slot) / 5 != off_idx {
            return -100.0;
        }
        let receiver = &self.state.players[usize::from(target_r)];
        let (tx, ty) = (receiver.x_m, receiver.y_m);
        if receiver.oob_reentry_pending
            || (self.state.ball_in_frontcourt && tx * attack_dir <= 0.45)
            || self.geom.half_length_m - libm::fabs(tx) < 0.40
            || self.geom.half_width_m - libm::fabs(ty) < 0.40
        {
            return -100.0;
        }

        let mut lane_distance = f64::INFINITY;
        let mut lane_defender = ROSTER_IDX_NONE;
        let mut nearest_defender = f64::INFINITY;
        for &defender_r in &self.state.team_states[def_idx].active_lineup_slots {
            if defender_r == ROSTER_IDX_NONE {
                continue;
            }
            let defender = &self.state.players[usize::from(defender_r)];
            let segment_distance =
                Self::point_to_segment_dist(defender.x_m, defender.y_m, ox, oy, tx, ty);
            if segment_distance < lane_distance {
                lane_distance = segment_distance;
                lane_defender = defender_r;
            }
            nearest_defender =
                nearest_defender.min(libm::hypot(defender.x_m - tx, defender.y_m - ty));
        }
        let lane_snapshot = &self.teams[def_idx].players[usize::from(lane_defender) % 15];
        let (p_clean, p_bobble) = crate::resolve::compute_pass_intercept_prob(
            shooter_snap,
            lane_snapshot,
            lane_distance,
            1.55,
            &self.tunables,
        );
        let distance = libm::hypot(tx - ox, ty - oy).max(0.5);
        let pass_accuracy = f64::from(shooter_snap.attributes[AttrIdx::PassAccuracy]) / 99.0;
        let [min_speed, max_speed] = self.tunables.physics.pass_speed_min_max;
        let speed = min_speed + pass_accuracy * (max_speed - min_speed);
        let flight_ticks = (10.0 * distance / speed).round().clamp(2.0, 24.0) as u16;
        let receiver_rank = usize::from(target_r).saturating_sub(off_idx * 15);
        let receiver_snapshot = &self.teams[off_idx].players[receiver_rank];
        let catch_loss = crate::physics::pass::catch_loss_probability(
            receiver_snapshot.attributes[AttrIdx::HandsCatch],
            speed,
            nearest_defender,
            p_bobble > 0.0,
        );
        let receiver_steal_per_ds = if nearest_defender < 2.0 {
            0.002 * (1.0 - nearest_defender / 2.0)
        } else {
            0.0
        };
        let mut after = *ctx;
        let flight_units = u32::from(flight_ticks) * SUB_DS_UNITS;
        after.gc_rem_10us = after.gc_rem_10us.saturating_sub(flight_units);
        after.sc_rem_10us = after
            .sc_rem_10us
            .map(|remaining| remaining.saturating_sub(flight_units));
        let distance_cost = 0.05 + 0.008 * distance;
        let return_cost = if self.state.ball.last_passer_roster_idx == Some(target_r)
            && self
                .state
                .sim_tick
                .saturating_sub(self.state.ball.last_pass_completed_tick)
                < 16
        {
            0.20 + 0.008
                * f64::from(
                    16u32.saturating_sub(
                        self.state
                            .sim_tick
                            .saturating_sub(self.state.ball.last_pass_completed_tick),
                    ),
                )
        } else {
            0.0
        };
        after.delta_s -= distance_cost + return_cost;
        after.lambda_steal_per_ds = receiver_steal_per_ds;
        let value = evaluate_wp_pass(
            ctx,
            WpPassInput {
                flight_ds: flight_ticks,
                distance_m: distance,
                p_clean_intercept: p_clean,
                p_bobble,
                p_catch_loss: catch_loss,
                receiver_steal_per_ds,
                return_cost_points: return_cost,
                backcourt_phase: in_backcourt_phase,
                receiver_shot_wp: Some(evaluate_wp_shoot(
                    &after,
                    {
                        let radius = self.geom.dist_to_rim(tx, ty, attack_dir);
                        let recv_is_cas =
                            receiver.footwork.dribble_status == DribbleStatus::LiveTripleThreat;
                        let form = crate::resolve::shot_form_in_context(
                            receiver_snapshot,
                            radius,
                            ty,
                            recv_is_cas,
                            receiver.action_state == PlayerActionState::PostBackdown,
                        );
                        compute_shot_probabilities(
                            receiver_snapshot,
                            &self.tunables,
                            &self.badges,
                            ShotEvalInputs {
                                form,
                                weak_hand_finish: weak_hand_finish(
                                    receiver_snapshot.physical.dominant_hand,
                                    ty,
                                    attack_dir,
                                ),
                                clutch: true,
                                assist_quality: 0.0,
                                zone: self.geom.shot_zone(tx, ty, attack_dir),
                                is_three: self.geom.is_three_pointer(tx, ty, attack_dir),
                                dist_to_rim_m: radius,
                                is_catch_and_shoot: recv_is_cas,
                                c_geom: (1.0 - nearest_defender / 2.6).clamp(0.0, 1.0),
                                backboard_angle_factor: self.geom.backboard_angle_factor(
                                    tx,
                                    ty,
                                    attack_dir,
                                    self.geom.is_three_pointer(tx, ty, attack_dir),
                                ),
                                fatigue_penalty: player_fatigue(receiver, &self.tunables),
                                rhythm_score: receiver.rhythm_score,
                                release_foul: false,
                                allow_release_block: true,
                                imbalance_logit_pen: 0.0,
                            },
                            nearest_defender * 12.0,
                            nearest_defender * 10.0,
                        )
                    },
                    if self.geom.is_three_pointer(tx, ty, attack_dir) {
                        3
                    } else {
                        2
                    },
                    0,
                    15,
                )),
            },
        );
        #[cfg(test)]
        crate::engine::clutch_probe::wp_pass_detail(crate::engine::clutch_probe::WpPassDetail {
            target_slot,
            score: ctx.delta_s,
            receiver_value: value,
            hold_value: evaluate_wp_hold(ctx).unwrap_or(f64::NAN),
            shot_wp: value,
            lane_distance_m: lane_distance,
            nearest_defender_m: nearest_defender,
            p_clean,
            p_deflect: p_bobble,
            catch_loss,
            flight_ticks,
            return_pass_cost: return_cost,
        });
        value
    }

    /// Data for the own-side coach sidecar after one handler decision: the chosen action kind,
    /// the handler's best value, and the top-2 pass candidates with their intercept risk
    /// (same formula as the pass resolution, without consuming RNG).
    pub(in crate::engine) fn self_coach_decision_record(
        &self,
        off_idx: usize,
        owner_slot: u8,
        owner_r: u8,
        chosen: CandidateAction,
        scored: &[(CandidateAction, f64)],
        owner_xy: (f64, f64),
    ) -> SelfCoachDecisionRecord {
        let def_idx = 1 - off_idx;
        let (ox, oy) = owner_xy;
        let mut best: [(u8, f64); 2] = [(SELF_COACH_NONE, f64::NEG_INFINITY); 2];
        for (act, value) in scored {
            let CandidateAction::Pass { target_slot, .. } = act else {
                continue;
            };
            if *value > best[0].1 {
                best[1] = best[0];
                best[0] = (*target_slot, *value);
            } else if *value > best[1].1 {
                best[1] = (*target_slot, *value);
            }
        }
        let none = (SELF_COACH_NONE, 0i16, 0u16);
        let describe = |slot: u8, value: f64| -> (u8, i16, u16) {
            if slot == SELF_COACH_NONE {
                return none;
            }
            let target_r =
                self.state.team_states[off_idx].active_lineup_slots[usize::from(slot) % 5];
            let target = &self.state.players[usize::from(target_r)];
            let shooter_snap = &self.teams[off_idx].players[(owner_r as usize) % 15];
            let permille = self.pass_intercept_permille(
                def_idx,
                shooter_snap,
                (ox, oy),
                (target.x_m, target.y_m),
            );
            (
                slot,
                (100.0 * value).round().clamp(-32768.0, 32767.0) as i16,
                permille,
            )
        };
        let p1 = describe(best[0].0, best[0].1);
        let p2 = describe(best[1].0, best[1].1);
        SelfCoachDecisionRecord {
            decision_action: chosen.order_key().0,
            handler_epv_centi: self.transient_epv_centi[usize::from(owner_slot)],
            pass1_slot: p1.0,
            pass1_value_centi: p1.1,
            pass1_intercept_permille: p1.2,
            pass2_slot: p2.0,
            pass2_value_centi: p2.1,
            pass2_intercept_permille: p2.2,
        }
    }

    /// Deflection probability of a pass from (ox, oy) to (tx, ty), mirroring the pass
    /// resolution's lane search; returns permille (0..=1000). Pure, no RNG.
    pub(in crate::engine) fn pass_intercept_permille(
        &self,
        def_idx: usize,
        shooter_snap: &CompiledPlayerSnapshot,
        (ox, oy): (f64, f64),
        (tx, ty): (f64, f64),
    ) -> u16 {
        let mut best_lane_d = 9.0_f64;
        let mut lane_def_r = self.state.team_states[def_idx].active_lineup_slots[0];
        for p_pos in 0..5 {
            let dr = self.state.team_states[def_idx].active_lineup_slots[p_pos];
            if dr != ROSTER_IDX_NONE {
                let dp = &self.state.players[usize::from(dr)];
                let d_seg = Self::point_to_segment_dist(dp.x_m, dp.y_m, ox, oy, tx, ty);
                if d_seg < best_lane_d {
                    best_lane_d = d_seg;
                    lane_def_r = dr;
                }
            }
        }
        let lane_def_snap = &self.teams[def_idx].players[(lane_def_r as usize) % 15];
        let (_, p_defl) = crate::resolve::compute_pass_intercept_prob(
            shooter_snap,
            lane_def_snap,
            best_lane_d,
            1.55,
            &self.tunables,
        );
        (1000.0 * p_defl).round().clamp(0.0, 1000.0) as u16
    }

    pub(super) fn maybe_commit_intentional_foul(
        &mut self,
        off_idx: usize,
        def_idx: usize,
        off_side: CommandSide,
        owner_slot: u8,
        owner_r: u8,
        (ox, oy): (f64, f64),
    ) -> bool {
        // Intentional-foul mode targets the actual on-ball defender. When a
        // per-opponent HackTarget is configured, only foul when that target has
        // the ball, and assign the foul to the defender currently guarding it.
        let handler_pos = usize::from(owner_slot) % 5;
        let hack_target = self.hack_target_slot(def_idx, self.teams[off_idx].team_id.as_str());
        if self.state.team_states[def_idx].intentional_foul_mode
            && self.state.possession_tick >= 4
            && hack_target.is_none_or(|target| target == handler_pos)
        {
            let guard_pos = (0..5).find(|&dp| {
                self.state.defense_plans[def_idx].matchups()[dp] as usize == handler_pos
            });
            let def_r = guard_pos
                .map(|dp| self.state.team_states[def_idx].active_lineup_slots[dp])
                .filter(|&roster| roster != ROSTER_IDX_NONE)
                .unwrap_or(self.state.team_states[def_idx].active_lineup_slots[0]);
            let def_policy_side = Self::policy_side(def_idx);
            let has_custom_gm = self.decision_router.has_custom_provider(
                def_policy_side,
                crate::decision::DecisionKind::GameManagement,
            );
            if self.decision_router.should_invoke(
                def_policy_side,
                crate::decision::DecisionKind::GameManagement,
            ) {
                let mut gm_ctx = std::collections::BTreeMap::new();
                gm_ctx.insert(
                    "situation".to_string(),
                    "intentional_foul_window".to_string(),
                );
                let legal = vec![
                    crate::decision::LegalAction {
                        id: "commit_intentional_foul".to_string(),
                        label: "Commit Intentional Foul".to_string(),
                        description: "Foul the ball handler immediately to stop the clock."
                            .to_string(),
                        code_score: Some(1.0),
                    },
                    crate::decision::LegalAction {
                        id: "play_straight_defense".to_string(),
                        label: "Play Straight Defense".to_string(),
                        description: "Defend without fouling and force a tough shot or turnover."
                            .to_string(),
                        code_score: Some(0.2),
                    },
                ];
                let mut rng = || 0.5;
                if let Some(chosen) = self.invoke_decision(
                    def_idx,
                    crate::decision::DecisionKind::GameManagement,
                    None,
                    "Decide whether to commit an intentional foul or play straight defense.",
                    legal,
                    gm_ctx,
                    &mut rng,
                ) {
                    if has_custom_gm && chosen == "play_straight_defense" {
                        return false;
                    }
                }
            }
            let def_side = off_side.opponent();
            let mut victim_r = owner_r;
            let mut offender_r = def_r;
            let observation = self.team_policy_observation(def_idx);
            let policy = self
                .policies
                .at::<execution_hooks::SelectFoulActors>(observation.side);
            let mut choices = [execution_hooks::FoulActors {
                defender: def_r,
                opponent: owner_r,
            }; 26];
            let mut choice_count = usize::from(def_r != ROSTER_IDX_NONE);
            // Without a named HackTarget the trailing defense takes the nearest
            // foulable opponent; off the ball in Q4/OT L2M that is an
            // away-from-the-play foul (NBA Rule 12B §X: one free throw, ball stays).
            if hack_target.is_none() {
                let guard_dist = libm::hypot(
                    self.state.players[usize::from(def_r)].x_m - ox,
                    self.state.players[usize::from(def_r)].y_m - oy,
                );
                let mut nearest: Option<(f64, u8, u8)> = None;
                for o_pos in 0..5 {
                    let o_r = self.state.team_states[off_idx].active_lineup_slots[o_pos];
                    if o_r == ROSTER_IDX_NONE || o_r == owner_r {
                        continue;
                    }
                    for d_pos in 0..5 {
                        let d_r = self.state.team_states[def_idx].active_lineup_slots[d_pos];
                        if d_r == ROSTER_IDX_NONE {
                            continue;
                        }
                        let op = &self.state.players[usize::from(o_r)];
                        let dp = &self.state.players[usize::from(d_r)];
                        let d = libm::hypot(op.x_m - dp.x_m, op.y_m - dp.y_m);
                        if d <= 1.1 {
                            if nearest.is_none_or(|n| d < n.0) {
                                nearest = Some((d, o_r, d_r));
                            }
                            if guard_dist > 3.0 {
                                choices[choice_count] = execution_hooks::FoulActors {
                                    defender: d_r,
                                    opponent: o_r,
                                };
                                choice_count += 1;
                            }
                        }
                    }
                }
                if let Some((_, o_r, d_r)) = nearest {
                    if guard_dist > 3.0 {
                        victim_r = o_r;
                        offender_r = d_r;
                    }
                }
            }
            let legacy = execution_hooks::FoulActors {
                defender: offender_r,
                opponent: victim_r,
            };
            let choices = &choices[..choice_count];
            let proposed = execution_hooks::decide_without_rng(
                policy,
                &observation,
                choices,
                &legacy,
                |default| Some(*default),
                |choice| {
                    choices.contains(choice)
                        || (choice.defender == offender_r && choice.opponent == victim_r)
                },
            );
            if let Some(actors) =
                self.accept_policy::<execution_hooks::SelectFoulActors>(def_idx, proposed)
            {
                let away_from_play = actors.opponent != owner_r
                    && self.state.quarter >= 4
                    && self.state.game_clock_ds <= 1200;
                let rule_code = if away_from_play {
                    RuleCode::FOUL_AWAY_FROM_PLAY
                } else {
                    RuleCode::FOUL_REACH_COMMON
                };
                let ft_count = u8::from(away_from_play);
                let rid = self.state.next_ruling_id;
                self.state.next_ruling_id += 1;
                let call = RuleCallSnapshot {
                    rule_code,
                    offending_side: def_side,
                    offender_roster_idx: actors.defender,
                    victim_roster_idx: Some(actors.opponent),
                    ft_count,
                    ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                    interruption_spot: InboundSpot::NearestToInterruption,
                    stoppage_sideline_side: CourtSideLine::from_y_m(oy),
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
                return true;
            }
        }
        false
    }

    pub(super) fn check_handler_pressure_hazards(
        &mut self,
        ctx: &HandlerHazardContext,
    ) -> Result<bool, RngBudgetExceeded> {
        let shooter_snap = &self.teams[ctx.off_idx].players[ctx.rank];

        // Hard double-team trap pressure -> Held Ball or occasional forced pickup (DribbleStatus::Gathered)
        if !ctx.in_backcourt_phase
            && ctx.min_def_d < 0.85
            && ctx.second_def_d < 1.15
            && ctx.handler_feet_ticks >= 12
            && ctx.handler_feet_ticks.is_multiple_of(5)
        {
            let u_trap = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                ctx.cid,
                RngPurpose::ContactAndFoulRoll,
            )?;
            if u_trap < 0.009 {
                let rid = self.state.next_ruling_id;
                self.state.next_ruling_id += 1;
                self.state.oob_spot_xy = [ctx.ox, ctx.oy];
                self.state.oob_is_endline = false;
                let call = RuleCallSnapshot {
                    rule_code: RuleCode::HELD_BALL,
                    offending_side: ctx.off_side,
                    offender_roster_idx: ctx.owner_r,
                    victim_roster_idx: Some(ctx.nearest_def_r),
                    ball_in_frontcourt_at_call: self.state.ball_in_frontcourt,
                    interruption_spot: InboundSpot::NearestToInterruption,
                    stoppage_sideline_side: CourtSideLine::from_y_m(ctx.oy),
                    ..RuleCallSnapshot::default()
                };
                self.open_pending_ruling(rid, self.state.sim_tick, call, false);
                return Ok(true);
            } else if u_trap < 0.14 {
                let owner_p = &mut self.state.players[ctx.owner_r as usize];
                crate::engine::frames::register_gather(
                    &mut owner_p.footwork,
                    ctx.ox,
                    ctx.oy,
                    self.state.sim_tick,
                    self.state.game_clock_ds,
                );
            }
        }

        // 合球后被贴防的持球人面临更高的剥球风险
        if !ctx.in_backcourt_phase
            && ctx.min_def_d < 0.85
            && self.state.players[usize::from(ctx.owner_r)]
                .footwork
                .dribble_status
                == DribbleStatus::Gathered
        {
            let def_rank = (ctx.nearest_def_r as usize) % 15;
            let def_snap = &self.teams[ctx.def_idx].players[def_rank];
            let ball_handle = f64::from(shooter_snap.attributes[AttrIdx::BallHandle]) / 99.0;
            let def_steal = f64::from(def_snap.attributes[AttrIdx::Steal]) / 99.0;
            let p_strip = (self.tunables.resolution.steal_hazard_base
                * self.tunables.resolution.gathered_steal_hazard_mult
                * if self.shot_kinematics.is_some() {
                    4.20
                } else {
                    1.4
                }
                * (0.4 + 0.8 * def_steal)
                * (1.0 - 0.5 * ball_handle))
                .clamp(
                    0.0,
                    if self.shot_kinematics.is_some() {
                        0.24
                    } else {
                        0.08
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
                return Ok(true);
            }
        }

        Ok(false)
    }

    pub(super) fn score_endgame_wp_actions(
        &self,
        ctx: &HandlerWpScoreContext<'_>,
        legal: &[CandidateAction],
    ) -> ([(CandidateAction, f64); 16], usize) {
        let mut scored = [(CandidateAction::Hold, 0.0); 16];
        let mut scored_len = 0usize;
        let wp_ctx = EndgameWpContext {
            delta_s: ctx.score_diff as f64,
            gc_rem_10us: self.state.game_clock_rem_10us,
            sc_rem_10us: self.state.shot_clock_rem_10us,
            is_deadball_restart: false,
            opp_in_bonus_on_next_foul: is_team_in_bonus(
                &self.state.team_states[ctx.def_idx],
                self.state.quarter,
                self.state.game_clock_ds,
                &self.ruleset.fouls,
                1,
            ),
            intentional_foul_policy: self.intentional_foul_policy,
            lambda_steal_per_ds: if ctx.min_def_d >= 2.0 {
                0.0
            } else {
                0.002 * (1.0 - ctx.min_def_d / 2.0)
            },
            lambda_foul_per_ds: if self.state.team_states[ctx.def_idx].intentional_foul_mode {
                0.08
            } else {
                0.0
            },
            p_ft: (0.50
                + 0.42 * (f64::from(ctx.shooter_snap.attributes[AttrIdx::FreeThrow]) / 99.0))
                .clamp(0.45, 0.95),
            p_orb: 0.24,
            p_orb_ft: 0.14,
            ruleset: &self.ruleset,
            tunables: &self.tunables,
        };
        let wp_paint_urgent = self.state.players[ctx.owner_r as usize].paint_timer_ds >= 16;
        for &act in legal {
            let val = match act {
                CandidateAction::Hold => {
                    let base = evaluate_wp_hold(&wp_ctx).unwrap_or(0.0);
                    if wp_paint_urgent {
                        base - 10.0
                    } else {
                        base
                    }
                }
                CandidateAction::Shoot => evaluate_wp_shoot(
                    &wp_ctx,
                    ctx.shot_probs,
                    if ctx.is_three { 3 } else { 2 },
                    u16::from(ctx.windup_ticks),
                    15,
                ),
                CandidateAction::Pass { target_slot, .. } => self.endgame_wp_pass_value(
                    &wp_ctx,
                    ctx.off_idx,
                    ctx.def_idx,
                    target_slot,
                    ctx.ox,
                    ctx.oy,
                    ctx.attack_dir,
                    ctx.in_backcourt_phase,
                    ctx.shooter_snap,
                ),
                CandidateAction::Drive { corridor } => {
                    let shoot_val = if corridor == 3 { 3 } else { 2 };
                    evaluate_wp_shoot(&wp_ctx, ctx.shot_probs, shoot_val, 8, 16) * 0.96
                }
                CandidateAction::Pivot { .. } => {
                    let base = evaluate_wp_hold(&wp_ctx).unwrap_or(0.4) * 0.94;
                    if wp_paint_urgent {
                        base - 10.0
                    } else {
                        base
                    }
                }
                CandidateAction::FollowPlay => {
                    debug_assert!(ctx.follow_play_target.is_some());
                    // Preference, not eligibility: continuing a set play buys
                    // no time once the shot clock is nearly gone, so it is
                    // scored down rather than removed from the legal set.
                    let base = evaluate_wp_hold(&wp_ctx).unwrap_or(0.4) * 0.94;
                    let late = follow_play_late_penalty(self.state.shot_clock_ds, &self.tunables);
                    let val = base - late;
                    if wp_paint_urgent {
                        val - 10.0
                    } else {
                        val
                    }
                }
                CandidateAction::PumpFake => {
                    let base = evaluate_wp_hold(&wp_ctx).unwrap_or(0.4) * 0.94;
                    let val = base + ctx.fake_gain;
                    if wp_paint_urgent {
                        val - 10.0
                    } else {
                        val
                    }
                }
            };
            assert!(scored_len < scored.len(), "scored action capacity exceeded");
            scored[scored_len] = (act, val);
            scored_len += 1;
        }
        (scored, scored_len)
    }

    pub(super) fn score_regular_epv_actions(
        &self,
        ctx: &HandlerEpvScoreContext<'_>,
        legal: &[CandidateAction],
    ) -> (
        [(CandidateAction, f64); 16],
        usize,
        Option<execution_hooks::DecisionError>,
    ) {
        let mut scored = [(CandidateAction::Hold, 0.0); 16];
        let mut scored_len = 0usize;
        let def_c_geom_fn = |x: f64, y: f64| -> f64 {
            let mut bd = 8.0_f64;
            for p_pos in 0..5 {
                let dr = self.state.team_states[ctx.def_idx].active_lineup_slots[p_pos];
                if dr != ROSTER_IDX_NONE {
                    let d = libm::hypot(
                        self.state.players[dr as usize].x_m - x,
                        self.state.players[dr as usize].y_m - y,
                    );
                    if d < bd {
                        bd = d;
                    }
                }
            }
            (1.0 - bd / 2.6).clamp(0.0, 1.0)
        };
        let off_team_eval_count = ctx.off_team_eval.len();
        let mut pass_cache = [f64::NEG_INFINITY; 5];
        let mut best_pass_all = f64::NEG_INFINITY;
        for (j, cache_slot) in pass_cache.iter_mut().enumerate().take(off_team_eval_count) {
            if j == ctx.handler_eval_idx {
                continue;
            }
            let pv = ctx.epv_eval.epv_pass(
                ctx.handler_eval_idx,
                j,
                2,
                ctx.off_team_eval,
                &def_c_geom_fn,
            );
            *cache_slot = pv;
            if pv > best_pass_all {
                best_pass_all = pv;
            }
        }

        // Pace half-court set execution scaled by active_pace, transition window, and playbook triggers
        let handler_pos_idx = (ctx.owner_slot as usize) % 5;
        let handler_role_idx =
            self.state.slot_bindings[ctx.off_idx].role_for_slot_or_default(handler_pos_idx);
        let active_phase = self.active_play_phase(ctx.off_idx);
        let handler_act = self
            .active_play_graph_action(ctx.off_idx, handler_pos_idx)
            .map(CompiledActionV2::as_legacy_action)
            .or_else(|| {
                active_phase
                    .as_ref()
                    .map(|phase| phase.actions[handler_role_idx])
            });
        let in_transition =
            !ctx.in_backcourt_phase && self.state.transition_window_ds[ctx.off_idx] > 0;
        let has_screen_advantage = !ctx.in_backcourt_phase
            && (self.screen_used_this_tick || self.state.play_screen_contact_ds[ctx.off_idx] >= 1);
        let screen_ready =
            !ctx.in_backcourt_phase && self.state.screen_ready_ticks[ctx.off_idx] >= 1;
        let ball_screen_forming = !ctx.in_backcourt_phase
            && !in_transition
            && !screen_ready
            && !has_screen_advantage
            && self.state.closely_guarded_timer_ds < 25
            && self.state.play_phase_elapsed_ds[ctx.off_idx] >= 2
            && ctx.sc_ds > 80
            && ctx.dist_rim > 4.2
            && (ctx.c_geom >= 0.08 || !ctx.is_three || ctx.sc_ds > 120)
            && active_phase.as_ref().is_some_and(|phase| {
                phase.actions.iter().enumerate().any(|(role, act)| {
                    if act.0 != 2 {
                        return false;
                    }
                    let tgt_role = usize::from(act.3).min(4);
                    if tgt_role != handler_role_idx {
                        return false;
                    }
                    let Some(s_slot) = self.bound_role_slot(ctx.off_idx, role) else {
                        return false;
                    };
                    let s_r = self.state.team_states[ctx.off_idx].active_lineup_slots
                        [usize::from(s_slot)];
                    if s_r == ROSTER_IDX_NONE || s_r == ctx.owner_r {
                        return false;
                    }
                    let sp = &self.state.players[usize::from(s_r)];
                    sp.x_m * ctx.attack_dir > 0.5
                        && libm::hypot(sp.x_m - ctx.ox, sp.y_m - ctx.oy) < 7.0
                })
            });
        let active_pnr_cov = if screen_ready || has_screen_advantage {
            ctx.observed_coverage.unwrap_or(PnrCoverageKind::Drop)
        } else {
            PnrCoverageKind::Drop
        };
        let handoff_proposal = active_phase.as_ref().map_or(Ok(None), |phase| {
            self.plan_play_handoff(ctx.off_idx, phase, screen_ready || has_screen_advantage)
        });
        let mut handoff_error = None;
        let handoff = match handoff_proposal {
            Ok(plan) => plan,
            Err(error) => {
                handoff_error = Some(error);
                None
            }
        };
        let is_post_handler = handler_act.is_some_and(|a| a.0 == 1 && a.1 == 6);
        let paint_timer_ds = self.state.players[ctx.owner_r as usize].paint_timer_ds;
        let paint_urgent = paint_timer_ds >= 16;
        let paint_passive_penalty = if paint_urgent {
            1.15 + 0.10 * f64::from(paint_timer_ds.saturating_sub(16))
        } else {
            0.0
        };
        let is_active_drive =
            self.state.players[ctx.owner_r as usize].action_state == PlayerActionState::Drive;

        let pace_inv = (1.45 - 0.006 * f64::from(self.state.active_pace[ctx.off_idx]))
            * self.tunables.decision.pace_tempo_scale;
        let set_play_rhythm = if ctx.in_backcourt_phase {
            1.62
        } else if in_transition {
            if ctx.dist_rim <= 4.4 || (ctx.c_geom < 0.22 && ctx.dist_rim <= 8.2) {
                0.58
            } else {
                1.02
            }
        } else if ctx.sc_ds > 140 {
            1.44 * pace_inv * (1.0 + ctx.team_identity.early_clock_patience_delta).clamp(0.82, 1.18)
        } else if ctx.sc_ds > 85 {
            1.08 * pace_inv
        } else if ctx.sc_ds > 50 {
            0.84
        } else {
            0.42
        };

        for &act in legal {
            let mut val = match act {
                CandidateAction::Shoot => {
                    let shoot_c_geom = (ctx.shot_window.projected_c_geom + ctx.rim_help).clamp(0.0, 1.0);
                    let base = if self.shot_kinematics.is_some() {
                        let shoot_ctx = EpvShotContext {
                            x_m: ctx.ox,
                            y_m: ctx.oy,
                            c_geom: shoot_c_geom,
                            def_interior: f64::from(
                                ctx.def_snap.attributes[AttrIdx::InteriorDefense],
                            ),
                            def_block: f64::from(ctx.def_snap.attributes[AttrIdx::Block]),
                            fatigue_pen: ctx.fat_pen,
                            rhythm: self.state.players[ctx.owner_r as usize].rhythm_score
                                + self.state.team_states[ctx.off_idx].team_momentum * 0.25,
                            p_orb: 0.24,
                            p_orb_ft: 0.14,
                        };
                        let imbalance_pen = if let Some(skc) = self.shot_kinematics.as_ref() {
                            let shooter_state = &self.state.players[usize::from(ctx.owner_r)];
                            let rim_xy = self.geom.rim_xy(ctx.attack_dir);
                            let prep_ticks = if shooter_state.z_m <= 0.0
                                && shooter_state.vz_m_s <= 0.0
                                && matches!(ctx.form, ShotForm::Jumper | ShotForm::Floater)
                            {
                                2u8
                            } else {
                                0u8
                            };
                            let pred = crate::physics::predict_ground_prep_takeoff(
                                ctx.ox,
                                ctx.oy,
                                shooter_state.vx_m_s,
                                shooter_state.vy_m_s,
                                shooter_state.facing_rad,
                                rim_xy,
                                prep_ticks,
                                skc,
                                self.state.sim_tick.saturating_add(u32::from(prep_ticks)),
                            );
                            crate::resolve::compute_imbalance_logit_pen(
                                pred,
                                ctx.form,
                                ctx.is_catch_and_shoot,
                                skc,
                            )
                        } else {
                            0.0
                        };
                        let shoot_inputs = ctx.epv_eval.build_current_handler_shot_inputs(
                            ctx.shooter_snap,
                            shoot_ctx,
                            ctx.is_catch_and_shoot,
                            Some(ctx.form),
                            ctx.assist_quality,
                            ctx.clutch,
                            imbalance_pen,
                        );
                        ctx.epv_eval.epv_shoot_with_inputs(
                            ctx.shooter_snap,
                            shoot_inputs,
                            shoot_ctx,
                        )
                    } else {
                        ctx.epv_eval.epv_shoot_at(
                            ctx.shooter_snap,
                            EpvShotContext {
                                x_m: ctx.ox,
                                y_m: ctx.oy,
                                c_geom: shoot_c_geom,
                                def_interior: f64::from(
                                    ctx.def_snap.attributes[AttrIdx::InteriorDefense],
                                ),
                                def_block: f64::from(ctx.def_snap.attributes[AttrIdx::Block]),
                                fatigue_pen: ctx.fat_pen,
                                rhythm: self.state.players[ctx.owner_r as usize].rhythm_score,
                                p_orb: 0.24,
                                p_orb_ft: 0.14,
                            },
                        )
                    };
                    let urgent = self.state.shot_clock_ds.map_or(0.0, |sc| {
                        if sc <= 50 {
                            1.20 * (1.0 - (sc as f64) / 50.0) + 0.22
                        } else if sc <= self.tunables.decision.epv_urgent_shot_clock_ds {
                            self.tunables.decision.epv_urgent_shot_bonus_max
                                * (1.0
                                    - (sc as f64)
                                        / (self.tunables.decision.epv_urgent_shot_clock_ds.max(1)
                                            as f64))
                        } else {
                            0.0
                        }
                    });
                    let rim_bonus = if ctx.dist_rim <= 2.5 {
                        0.45
                    } else if shoot_c_geom < 0.25
                        && ctx.dist_rim <= 7.8
                        && !ctx.in_backcourt_phase
                        && ctx.sc_ds <= 135
                    {
                        0.08
                    } else {
                        0.0
                    };
                    let base_screen_open = Self::screen_open_bonus(
                        shoot_c_geom < 0.28,
                        ctx.in_backcourt_phase,
                        has_screen_advantage,
                        screen_ready,
                        ctx.pass_age,
                        ctx.is_catch_and_shoot,
                        active_pnr_cov == PnrCoverageKind::Drop
                            && ctx.shooter_snap.attributes[AttrIdx::ThreePoint] >= 80,
                    );
                    let screen_open_bonus = if !ctx.in_backcourt_phase && ctx.pnr_read.is_active() {
                        if ctx.pnr_read.shoot_bonus < 0.0 {
                            ctx.pnr_read.shoot_bonus
                        } else {
                            let non_pnr_quick = Self::screen_open_bonus(
                                shoot_c_geom < 0.28,
                                ctx.in_backcourt_phase,
                                false,
                                false,
                                ctx.pass_age,
                                ctx.is_catch_and_shoot,
                                false,
                            );
                            non_pnr_quick.max(ctx.pnr_read.shoot_bonus)
                        }
                    } else {
                        base_screen_open
                    };
                    let paint_clock_bonus = if paint_urgent { 0.28 } else { 0.0 };
                    let midrange_discipline = if !ctx.in_backcourt_phase
                        && !ctx.is_three
                        && ctx.form != ShotForm::Floater
                        && ctx.dist_rim > 3.5
                        && ctx.sc_ds > 45
                        && !ctx.is_buzzer_situation
                    {
                        let contest_pen = if shoot_c_geom > 0.22 {
                            -(0.28 + 0.45 * (shoot_c_geom - 0.22))
                        } else {
                            0.0
                        };
                        let long_two_pen = if ctx.dist_rim > 4.4 && ctx.sc_ds > 50 {
                            if ctx.shooter_snap.attributes[AttrIdx::MidRange] >= 88 {
                                -0.07
                            } else {
                                -0.15
                            }
                        } else {
                            0.0
                        };
                        contest_pen + long_two_pen
                    } else {
                        0.0
                    };
                    let early_discipline = if ctx.in_backcourt_phase && !ctx.is_buzzer_situation {
                        -2.5
                    } else if ctx.sc_ds > 140
                        && ctx.dist_rim > 2.5
                        && !in_transition
                        && !has_screen_advantage
                        && !screen_ready
                    {
                        -0.42
                    } else if ctx.sc_ds > 170 && ctx.dist_rim <= 2.5 && shoot_c_geom > 0.25 {
                        -0.20
                    } else if ctx.is_three && shoot_c_geom > 0.30 && ctx.sc_ds > 45 {
                        -0.18
                    } else {
                        0.0
                    } + midrange_discipline;
                    let deep_three_discipline = if ctx.is_three
                        && ctx.dist_rim > 8.10
                        && ctx.sc_ds > 40
                        && !ctx.is_buzzer_situation
                    {
                        let excess_m = ctx.dist_rim - 8.10;
                        let range_factor = (1.0
                            - (f64::from(ctx.shooter_snap.attributes[AttrIdx::ShotRange]) - 75.0)
                                .max(0.0)
                                * 0.012)
                            .clamp(0.55, 1.0);
                        -(0.32 * excess_m + 0.14 * excess_m * excess_m) * range_factor
                    } else {
                        0.0
                    };
                    let eff_switch_iso_shot = if ctx.pnr_read.observed_coverage
                        == crate::tactics::ObservedPnrCoverage::Switch
                        && ctx.pnr_read.shoot_bonus > 0.0
                    {
                        (ctx.switch_iso_shot_bonus - ctx.pnr_read.shoot_bonus).max(0.0)
                    } else {
                        ctx.switch_iso_shot_bonus
                    };
                    let identity_shot_bias = if !ctx.in_backcourt_phase && !ctx.is_buzzer_situation {
                        let three_mod = if ctx.is_three && shoot_c_geom < 0.30 {
                            ctx.team_identity.perimeter_three_bias
                        } else {
                            0.0
                        };
                        let paint_mod = if !ctx.is_three && ctx.dist_rim <= 3.6 && shoot_c_geom < 0.42 {
                            0.35 * ctx.team_identity.post_feed_bias
                        } else {
                            0.0
                        };
                        let clutch_mod = if ctx.clutch_read.clutch_hierarchy_active {
                            let is_closer = ctx.clutch_read.primary_closer_slot == Some(ctx.owner_slot % 5);
                            if is_closer && shoot_c_geom < 0.36 {
                                (0.06 + 0.32 * ctx.clutch_read.closer_margin).clamp(0.06, 0.14)
                            } else if !is_closer && ctx.sc_ds > 50 && shoot_c_geom >= 0.20 {
                                -0.10
                            } else {
                                0.0
                            }
                        } else {
                            0.0
                        };
                        three_mod + paint_mod + clutch_mod
                    } else {
                        0.0
                    };
                    base + urgent
                        + rim_bonus
                        + screen_open_bonus
                        + paint_clock_bonus
                        + early_discipline
                        + deep_three_discipline
                        + eff_switch_iso_shot
                        + identity_shot_bias
                }
                CandidateAction::Pass { target_slot, .. } => {
                    let t_idx = ctx
                        .off_team_eval
                        .iter()
                        .position(|&(s, _, _, _)| s == target_slot)
                        .unwrap_or(0);
                    if t_idx == ctx.handler_eval_idx {
                        -1.0
                    } else {
                        let target_pos = (target_slot as usize) % 5;
                        let target_x = ctx.off_team_eval[t_idx].2;
                        let target_y = ctx.off_team_eval[t_idx].3;
                        let target_r =
                            self.state.team_states[ctx.off_idx].active_lineup_slots[target_pos];
                        let target_c = def_c_geom_fn(target_x, target_y);
                        let target_dist_rim =
                            self.geom.dist_to_rim(target_x, target_y, ctx.attack_dir);
                        let target_role_idx = self.state.slot_bindings[ctx.off_idx]
                            .role_for_slot_or_default(target_pos);
                        let target_act = active_phase.map(|ph| ph.actions[target_role_idx]);
                        let adv_tm = ctx.adv_3v3.for_slot(target_slot);
                        let is_extra_pass_target =
                            adv_tm.is_some_and(|t| t.is_extra_pass_target);
                        let mut v = pass_cache[t_idx];
                        if handoff.is_some_and(|plan| plan.outlet == Some(target_slot)) {
                            v += 0.25;
                        }
                        if target_r != ROSTER_IDX_NONE {
                            let tp = &self.state.players[target_r as usize];
                            if tp.oob_reentry_pending
                                || self.geom.half_length_m - libm::fabs(tp.x_m) < 0.40
                                || self.geom.half_width_m - libm::fabs(tp.y_m) < 0.40
                            {
                                v -= 5.0;
                            }
                        }
                        if ctx.handler_feet_ticks < 6 && !is_extra_pass_target {
                            v -= 0.26;
                        }
                        if ctx.last_passer_opt == Some(target_r) {
                            if ctx.pass_age < 16 {
                                v -= 0.42;
                            } else if ctx.pass_age < 24 && target_c >= 0.25 && target_dist_rim > 5.0
                            {
                                v -= 0.24;
                            }
                        }
                        if ctx.in_backcourt_phase {
                            if (target_x - ctx.ox) * ctx.attack_dir > 3.0
                                && ctx.handler_feet_ticks >= 4
                            {
                                v += if in_transition {
                                    (0.12 + 0.5 * ctx.team_identity.transition_push_bonus)
                                        .clamp(0.02, 0.24)
                                } else {
                                    -0.05
                                };
                            } else {
                                v -= 0.85;
                            }
                        } else {
                            if self.state.ball_in_frontcourt && (target_x * ctx.attack_dir) <= 0.35
                            {
                                v -= 6.0;
                            }
                            if (target_x * ctx.attack_dir) > 0.5 && ctx.sc_ds > 45 {
                                v += 0.04;
                            }
                            if in_transition
                                && (target_x - ctx.ox) * ctx.attack_dir > 3.5
                                && target_c < 0.35
                            {
                                v += (0.35 + ctx.team_identity.transition_push_bonus)
                                    .clamp(0.16, 0.56);
                            }
                            if let Some(ph) = active_phase {
                                if ph.exit_trigger_kind == PhaseExitTriggerKind::OnPassCompleted
                                    && handler_role_idx != (ph.exit_target_role as usize).min(4)
                                    && target_role_idx == (ph.exit_target_role as usize).min(4)
                                    && ctx.handler_feet_ticks >= 5
                                    && (target_x * ctx.attack_dir) > 0.5
                                {
                                    v += 0.32;
                                }
                                if ph
                                    .actions
                                    .iter()
                                    .any(|a| a.0 == 2 && (a.3 as usize).min(4) == target_role_idx)
                                    && target_c < 0.26
                                {
                                    v += 0.30;
                                }
                            }
                            // DHO hand-off bonus when cutter wraps tightly past hub
                            if let Some(ha) = handler_act {
                                let pass_dist = libm::hypot(target_x - ctx.ox, target_y - ctx.oy);
                                if ha.0 == 5
                                    && (ha.3 as usize).min(4) == target_role_idx
                                    && pass_dist <= 2.45
                                {
                                    v += 0.48;
                                }
                            }
                            // Pocket/lob pass to active rim roller or backdoor cutter,
                            // deduplicated via `.max()` against unified Phase 3 2v2 PnR pocket pass
                            // (strictly driven by public `ctx.pnr_read`, zero reads of private defense plans).
                            let legacy_roll_pass: f64 = if target_act
                                .is_some_and(|ta| ta.0 == 3 || ta.0 == 4)
                                && target_dist_rim < 4.5
                                && target_c < 0.38
                            {
                                0.38
                            } else {
                                0.0
                            };
                            let pnr_pocket_pass = if ctx.pnr_read.is_active()
                                && ctx.pnr_read.screener_roster == Some(target_r)
                                && (target_c < 0.48
                                    || matches!(
                                        ctx.pnr_read.observed_coverage,
                                        crate::tactics::ObservedPnrCoverage::HedgeOrBlitz
                                    ))
                            {
                                ctx.pnr_read.pocket_pass_bonus
                            } else {
                                0.0
                            };
                            v += legacy_roll_pass.max(pnr_pocket_pass);
                            // Open off-ball cutter read (Pass&Cut, Backdoor, Curl, Flare) + Phase 5 motion/hub/post/clutch feeds
                            let is_active_l3_cutter = target_r != ROSTER_IDX_NONE
                                && matches!(
                                    self.state.players[target_r as usize].decision_clock.active_intent,
                                    PlayerIntent::OffBall(
                                        OffBallIntent::CutToRim | OffBallIntent::BackdoorCut
                                    )
                                );
                            if target_r != ROSTER_IDX_NONE
                                && matches!(
                                    self.state.players[target_r as usize].offball_cut_kind,
                                    1 | 2 | 4 | 5
                                )
                                && target_c < 0.34
                            {
                                v += 0.36 + ctx.team_identity.motion_cut_pass_bias;
                            } else if !in_transition && is_active_l3_cutter && target_c < 0.34 {
                                v += 0.12 + ctx.team_identity.motion_cut_pass_bias;
                            }
                            let is_clutch_closer_feed = ctx.clutch_read.clutch_hierarchy_active
                                && ctx.sc_ds > 35
                                && ctx.c_geom >= 0.18
                                && ctx.clutch_read.primary_closer_slot == Some(target_pos as u8)
                                && ctx.clutch_read.primary_closer_slot != Some(ctx.owner_slot % 5)
                                && target_c < 0.36;
                            if is_clutch_closer_feed {
                                v += (0.14 + 0.40 * ctx.clutch_read.closer_margin)
                                    .clamp(0.14, 0.28);
                            }
                            if !in_transition && target_r != ROSTER_IDX_NONE {
                                let target_snap = ctx.off_team_eval[t_idx].1;
                                if target_dist_rim <= 4.6
                                    && target_c < 0.42
                                    && is_interior_post_player(target_snap)
                                {
                                    v += ctx.team_identity.post_feed_bias;
                                }
                                if (3.2..=7.8).contains(&target_dist_rim)
                                    && target_c < 0.38
                                    && is_high_post_hub_player(target_snap)
                                {
                                    v += ctx.team_identity.hub_entry_bias;
                                }
                            }
                            // Unproductive perimeter pass-chain damping: penalize lateral
                            // perimeter-to-perimeter passes that create neither an open look
                            // nor paint/cutter/play advantage, escalating on back-to-back chains.
                            let is_play_or_cut_pass = target_act
                                .is_some_and(|ta| ta.0 == 3 || ta.0 == 4)
                                || (target_r != ROSTER_IDX_NONE
                                    && matches!(
                                        self.state.players[target_r as usize].offball_cut_kind,
                                        1 | 2 | 4 | 5
                                    ))
                                || active_phase.is_some_and(|ph| {
                                    ph.exit_trigger_kind == PhaseExitTriggerKind::OnPassCompleted
                                        && target_role_idx == (ph.exit_target_role as usize).min(4)
                                })
                                || handler_act.is_some_and(|ha| {
                                    ha.0 == 5 && (ha.3 as usize).min(4) == target_role_idx
                                });
                            let is_advantage_3v3_pass = is_extra_pass_target
                                || adv_tm.is_some_and(|t| t.kickout_pass_bonus >= 0.20);
                            if !in_transition
                                && !is_play_or_cut_pass
                                && !is_advantage_3v3_pass
                                && !is_clutch_closer_feed
                                && ctx.dist_rim > 5.8
                                && target_dist_rim > 5.8
                                && target_c >= 0.22
                                && target_c >= ctx.c_geom - 0.08
                            {
                                let chain_pen =
                                    if ctx.last_passer_opt.is_some() && ctx.pass_age <= 30 {
                                        if ctx.sc_ds <= 120 {
                                            -0.46
                                        } else {
                                            -0.34
                                        }
                                    } else {
                                        -0.14
                                    };
                                v += chain_pen;
                            }
                            // Phase 4: Unified 3v3 Drive-and-Kick & 0.5s Extra Pass scoring
                            // (strictly public-information-only via `ctx.adv_3v3`, deduplicated
                            // against legacy kickout via `.max()` with zero double counting).
                            let target_is_three =
                                self.geom
                                    .is_three_pointer(target_x, target_y, ctx.attack_dir);
                            let legacy_kickout: f64 =
                                if (is_active_drive || is_post_handler || paint_urgent)
                                    && target_c < 0.25
                                    && target_is_three
                                {
                                    0.35
                                } else if paint_urgent {
                                    0.20
                                } else {
                                    0.0
                                };
                            let adv_kickout = adv_tm.map_or(0.0, |t| t.kickout_pass_bonus);
                            let adv_extra = adv_tm.map_or(0.0, |t| t.extra_pass_bonus);
                            v += legacy_kickout.max(adv_kickout).max(adv_extra);
                            if self.shot_kinematics.is_some() {
                                // Phase J: Feed post/roll size-strength mismatch near the paint
                                if target_r != ROSTER_IDX_NONE
                                    && target_dist_rim <= 4.8
                                    && target_c < 0.45
                                {
                                    let target_snap = ctx.off_team_eval[t_idx].1;
                                    let mut best_td = f64::INFINITY;
                                    let mut best_dr = ROSTER_IDX_NONE;
                                    for &dr in
                                        &self.state.team_states[ctx.def_idx].active_lineup_slots
                                    {
                                        if dr == ROSTER_IDX_NONE {
                                            continue;
                                        }
                                        let dp = &self.state.players[dr as usize];
                                        let d = libm::hypot(target_x - dp.x_m, target_y - dp.y_m);
                                        if d < best_td {
                                            best_td = d;
                                            best_dr = dr;
                                        }
                                    }
                                    if best_dr != ROSTER_IDX_NONE {
                                        let td_snap = &self.teams[ctx.def_idx].players
                                            [usize::from(best_dr) % 15];
                                        let mm = crate::tactics::assess_mismatch_advantage(
                                            target_snap,
                                            td_snap,
                                            target_dist_rim,
                                        );
                                        if mm.post_seal_edge > 0.08 {
                                            v += mm.post_seal_edge;
                                        }
                                    }
                                }
                            }
                        }
                        v
                    }
                }
                CandidateAction::Drive { corridor } => {
                    let mut dv = ctx.epv_eval.epv_drive_with_cached_best_pass(
                        ctx.handler_eval_idx,
                        corridor,
                        2,
                        ctx.off_team_eval,
                        &def_c_geom_fn,
                        if best_pass_all.is_finite() {
                            Some(best_pass_all)
                        } else {
                            None
                        },
                    );
                    let screen_adv = has_screen_advantage || screen_ready;
                    if ctx.in_backcourt_phase {
                        dv -= 0.45;
                    } else {
                        if ctx.sc_ds > 145 && ctx.c_geom >= 0.12 && !in_transition && !screen_adv {
                            dv -= 0.22;
                        } else {
                            if ctx.handler_feet_ticks < 5 && !screen_adv {
                                dv -= 0.14;
                            }
                            if ctx.dist_rim >= 2.2
                                && ctx.dist_rim <= 6.2
                                && corridor <= 2
                                && ctx.c_geom < 0.55
                                && (ctx.sc_ds <= 135 || screen_adv)
                            {
                                dv += 0.30;
                            } else if ctx.dist_rim > 6.2
                                && ctx.dist_rim < 10.5
                                && corridor <= 2
                                && ctx.sc_ds <= 135
                            {
                                dv += 0.22;
                            }
                            if in_transition && corridor <= 2 && ctx.dist_rim > 2.6 {
                                dv += (0.26 + ctx.team_identity.transition_push_bonus)
                                    .clamp(0.10, 0.48);
                            }
                            if is_post_handler && corridor <= 2 {
                                dv += 0.25;
                            }
                        }
                        if ctx.pnr_read.is_active() && corridor <= 2 {
                            dv += ctx.pnr_read.drive_bonus;
                        } else if !ctx.pnr_read.is_active() && screen_adv && corridor <= 2 {
                            dv += if matches!(
                                active_pnr_cov,
                                PnrCoverageKind::Drop
                                    | PnrCoverageKind::Switch
                                    | PnrCoverageKind::Ice
                            ) {
                                0.36
                            } else {
                                0.26
                            };
                        } else if (screen_adv || ctx.pnr_read.is_active())
                            && corridor == 3
                            && ctx.shooter_snap.attributes[AttrIdx::ThreePoint] >= 80
                        {
                            dv += 0.18;
                        }
                    }
                    // 小打大: attack the switched-on big off the dribble (any corridor,
                    // including a retreat dribble into a pull-up).
                    let paint_drive_boost = if paint_urgent && corridor != 3 {
                        0.22
                    } else {
                        0.0
                    };
                    let drive_adv = evaluate_drive_arrival_advantage(
                        &self.geom,
                        ctx.attack_dir,
                        corridor,
                        &ctx.atk_duel,
                        ctx.def_duel.as_ref(),
                    );
                    let closeout_drive_boost = if !ctx.in_backcourt_phase && corridor <= 2 {
                        if drive_adv.delta_t_s >= 0.0 {
                            0.36 * (drive_adv.delta_t_s / 0.55).clamp(0.0, 1.0)
                        } else {
                            -0.22 * ((-drive_adv.delta_t_s - 0.08).max(0.0) / 0.45).clamp(0.0, 1.0)
                        }
                    } else {
                        0.0
                    };
                    let screen_drive_attack = if !ctx.in_backcourt_phase
                        && !ctx.pnr_read.is_active()
                        && corridor <= 2
                        && (has_screen_advantage || screen_ready)
                        && ctx.c_geom < 0.35
                        && !matches!(
                            active_pnr_cov,
                            PnrCoverageKind::Blitz | PnrCoverageKind::HighShowAndRecover
                        ) {
                        0.22
                    } else {
                        0.0
                    };
                    let mm_perimeter_edge = if self.shot_kinematics.is_some()
                        && !ctx.in_backcourt_phase
                        && corridor <= 2
                    {
                        crate::tactics::assess_mismatch_advantage(
                            ctx.shooter_snap,
                            ctx.def_snap,
                            ctx.dist_rim,
                        )
                        .perimeter_drive_edge
                    } else {
                        0.0
                    };
                    let is_switch_corridor = ctx.pnr_read.observed_coverage
                        == crate::tactics::ObservedPnrCoverage::Switch
                        && corridor <= 2;
                    let mismatch_screen_boost = if is_switch_corridor {
                        // Deduplicate same-source speed/size mismatch against `pnr_read.drive_bonus`.
                        (mm_perimeter_edge - ctx.pnr_read.drive_bonus.max(0.0)).max(0.0)
                            + screen_drive_attack
                    } else {
                        mm_perimeter_edge + screen_drive_attack
                    };
                    let eff_switch_iso_drive = if is_switch_corridor {
                        let already_credited =
                            ctx.pnr_read.drive_bonus.max(0.0).max(mm_perimeter_edge);
                        (ctx.switch_iso_drive_bonus - already_credited).max(0.0)
                    } else {
                        ctx.switch_iso_drive_bonus
                    };
                    let clutch_drive_boost = if ctx.clutch_read.clutch_hierarchy_active
                        && !ctx.in_backcourt_phase
                        && corridor <= 2
                        && ctx.c_geom < 0.55
                        && ctx.clutch_read.primary_closer_slot == Some(ctx.owner_slot % 5)
                    {
                        (0.08 + 0.30 * ctx.clutch_read.closer_margin).clamp(0.08, 0.18)
                    } else {
                        0.0
                    };
                    dv + eff_switch_iso_drive
                        + paint_drive_boost
                        + closeout_drive_boost
                        + mismatch_screen_boost
                        + clutch_drive_boost
                }
                CandidateAction::Pivot { .. } => {
                    ctx.epv_eval.epv_hold(0.004)
                        - self.tunables.decision.epv_pivot_delay_cost
                        - 0.12
                        - paint_passive_penalty
                }
                CandidateAction::FollowPlay => {
                    debug_assert!(ctx.follow_play_target.is_some());
                    let base_follow =
                        if !ctx.in_backcourt_phase && (screen_ready || has_screen_advantage) {
                            set_play_rhythm - 0.45
                        } else if ball_screen_forming {
                            set_play_rhythm + 0.42
                        } else if !ctx.in_backcourt_phase
                            && active_phase.is_some_and(|ph| {
                                ph.exit_trigger_kind == PhaseExitTriggerKind::OnPassCompleted
                                    && handler_role_idx != (ph.exit_target_role as usize).min(4)
                            })
                        {
                            set_play_rhythm - 0.18
                        } else {
                            set_play_rhythm
                        };
                    let handoff_wait = if handoff
                        .is_some_and(|p| p.mode != crate::model::PlayHandoffMode::Continue)
                    {
                        0.30
                    } else {
                        0.0
                    };
                    let late = follow_play_late_penalty(self.state.shot_clock_ds, &self.tunables);
                    let extra_pass_urgency = if !ctx.in_backcourt_phase
                        && ctx.adv_3v3.extra_pass_window
                        && ctx.adv_3v3.extra_pass_clean_window
                        && !ctx.shot_window.shot_window_clear
                    {
                        0.12
                    } else {
                        0.0
                    };
                    base_follow - paint_passive_penalty - handoff_wait - late - extra_pass_urgency
                }
                CandidateAction::Hold => {
                    let screen_wait_bonus = if self.shot_kinematics.is_some()
                        && !ctx.in_backcourt_phase
                        && ctx.sc_ds > 50
                        && (self.state.screen_ready_ticks[ctx.off_idx] > 0 || has_screen_advantage)
                    {
                        let held = self
                            .state
                            .screen_read_persistence
                            .filter(|s| usize::from(s.side == CommandSide::Away) == ctx.off_idx)
                            .map_or(0, |s| s.hold_ticks);
                        if held < 3 {
                            0.07 * (1.0 - f64::from(held) / 3.0)
                        } else {
                            0.0
                        }
                    } else {
                        0.0
                    };
                    let extra_pass_urgency = if !ctx.in_backcourt_phase
                        && ctx.adv_3v3.extra_pass_window
                        && ctx.adv_3v3.extra_pass_clean_window
                        && !ctx.shot_window.shot_window_clear
                    {
                        0.12
                    } else {
                        0.0
                    };
                    ctx.epv_eval.epv_hold(0.004).max(set_play_rhythm - 0.22) - paint_passive_penalty
                        + screen_wait_bonus
                        - extra_pass_urgency
                }
                CandidateAction::PumpFake => {
                    ctx.epv_eval.epv_hold(0.004) - paint_passive_penalty
                        + ctx.pump_fake_duel.duel_bonus
                }
            };
            let tendencies = &ctx.shooter_snap.tendencies;
            let tendency_cap = self.tunables.decision.epv_tendency_bias_cap;
            match act {
                CandidateAction::Shoot => {
                    let iq =
                        f64::from(ctx.shooter_snap.attributes[AttrIdx::ShotSelectionIq]) / 99.0;
                    let shoot_c_geom =
                        (ctx.shot_window.projected_c_geom + ctx.rim_help).clamp(0.0, 1.0);
                    val -= self.tunables.decision.epv_bad_shot_iq_penalty_scale
                        * (1.0 - iq)
                        * shoot_c_geom;
                    let zone_weight = tendencies.zone_weights[usize::from(ctx.zone)];
                    val += tendency_cap
                        * ((zone_weight - 0.2) * 2.0 + 0.5 - tendencies.pass_vs_shoot + 0.5
                            - tendencies.drive_vs_pullup)
                            .clamp(-1.0, 1.0);
                    if self.shot_kinematics.is_some() {
                        // Phase L: High ShotSelectionIq avoids heavily contested looks;
                        // elite ThreePoint specialists press open 3PT windows.
                        if iq > 0.75 {
                            val -= 0.10 * ((iq - 0.75) / 0.25) * shoot_c_geom;
                        }
                        if ctx.is_three
                            && shoot_c_geom < 0.20
                            && ctx.shooter_snap.attributes[AttrIdx::ThreePoint] >= 88
                        {
                            val += 0.04;
                        }
                    }
                }
                CandidateAction::Drive { .. } => {
                    val += tendency_cap * (tendencies.drive_vs_pullup - 0.5);
                    if self.shot_kinematics.is_some()
                        && !ctx.in_backcourt_phase
                        && ctx.c_geom < 0.48
                    {
                        let bh = f64::from(ctx.shooter_snap.attributes[AttrIdx::BallHandle]);
                        let spd = f64::from(ctx.shooter_snap.attributes[AttrIdx::TopSpeed]);
                        let create = (((bh + spd) * 0.5 - 76.0) / 20.0).clamp(0.0, 1.0);
                        val += 0.14 * create;
                    }
                }
                CandidateAction::Pass { .. } => {
                    val += tendency_cap * (tendencies.pass_vs_shoot - 0.5);
                    if self.shot_kinematics.is_some() && !ctx.in_backcourt_phase {
                        let pv = f64::from(ctx.shooter_snap.attributes[AttrIdx::PassVision]);
                        val += 0.04 * ((pv - 78.0) / 21.0).clamp(-0.8, 1.0);
                    }
                }
                _ => {}
            }
            assert!(scored_len < scored.len(), "scored action capacity exceeded");
            scored[scored_len] = (act, val);
            scored_len += 1;
        }
        (scored, scored_len, handoff_error)
    }
}
