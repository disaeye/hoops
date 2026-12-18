//! L3 统一策略裁决层（DecisionPolicy）：
//! - 默认内置 0-alloc 确定性效用快路径（直接对 `AffordanceSet` 计算综合效用并结合迟滞选出 `ActiveIntent`）。
//! - 可选 `DecisionRouter` 外部钩子：仅当挂载了非默认外部 `DecisionProvider` 时才组装 `DecisionInput` 调用。
//! - 接入只读 5 阶段 `DecisionDiagnosticProbe`（关闭时 0 分配）。

use crate::decision::{DecisionKind, LegalAction};
use crate::engine::l3_cognition::affordance::{Affordance, AffordanceSet};
use crate::engine::l3_cognition::harness::{ActiveIntent, IntentKind};
use crate::engine::probes::decision_diagnostic_probe::{
    DecisionDiagnosticRecord, DiagnosticCandidateScore, DiagnosticDecisionStage,
    DiagnosticExecutionStage, DiagnosticIntentStage, DiagnosticOpportunityStage,
    DiagnosticPerceptionStage,
};
use crate::engine::SimulationEngine;
use crate::enums::ROSTER_IDX_NONE;
use hoops_spec::AttrIdx;

/// 意图切换迟滞门槛：新意图效用必须高出当前已承诺意图至少该值，才在承诺期内打断切换。
const SWITCH_HYSTERESIS_BONUS: f32 = 0.16;

#[inline]
pub(super) fn affordance_utility(a: &Affordance) -> f32 {
    a.expected_value + a.spacing_value + a.coach_alignment - a.risk_cost
}

impl SimulationEngine {
    /// 为场上槽位 `slot` 执行统一决策：
    /// 1. 检查异步认知节拍 `next_decision_tick` 与承诺拍数；
    /// 2. 0-alloc 计算 `AffordanceSet` 综合效用并应用迟滞；
    /// 3. 若挂载了自定义 `DecisionRouter`，则走外部覆写钩子；
    /// 4. 写回 `PlayerHarness.intent` 并在开启探针时记录 5 阶段诊断。
    pub(in crate::engine) fn decide_player_intent(
        &mut self,
        slot: usize,
        off_idx: usize,
        def_idx: usize,
    ) {
        let team_idx = slot / 5;
        let pos_idx = slot % 5;
        let roster = self.state.team_states[team_idx].active_lineup_slots[pos_idx];
        if roster == ROSTER_IDX_NONE {
            return;
        }
        let sim_tick = self.state.sim_tick;
        let is_offense = team_idx == off_idx;
        let is_handler = is_offense && self.state.ball.owner_slot == Some(slot as u8);

        {
            let h = &mut self.player_harnesses[slot];
            h.intent.elapsed_ticks = h.intent.elapsed_ticks.saturating_add(1);
        }

        let prev_kind = self.player_harnesses[slot].intent.kind;
        let domain_changed = (is_handler && !prev_kind.is_on_ball())
            || (is_offense && !is_handler && !prev_kind.is_off_ball())
            || (!is_offense && !prev_kind.is_defense());

        let offball_crowded = if is_offense && !is_handler && prev_kind != IntentKind::SetScreen {
            let b = &self.player_harnesses[slot].belief;
            let my_xy = b.actors[slot].pos_xy;
            let mut min_m = 99.0_f64;
            for t_pos in 0..5 {
                let ts = off_idx * 5 + t_pos;
                if ts != slot && b.actors[ts].active {
                    let d = libm::hypot(
                        b.actors[ts].pos_xy[0] - my_xy[0],
                        b.actors[ts].pos_xy[1] - my_xy[1],
                    );
                    if d < min_m {
                        min_m = d;
                    }
                }
            }
            min_m < 2.60
        } else {
            false
        };
        let is_on_ball_def = !is_offense
            && self.state.ball.owner_slot.is_some_and(|os| {
                let os_usize = usize::from(os);
                if os_usize / 5 != off_idx {
                    return false;
                }
                if usize::from(self.state.defense_plans[def_idx].matchups()[pos_idx])
                    == os_usize % 5
                {
                    return true;
                }
                // 结合自身 WorldBelief 判定物理最近主防人（与 kinematics.rs 口径一致，换防/错位瞬间不丢高响应频率）
                let b = &self.player_harnesses[slot].belief;
                if !b.actors[os_usize].active {
                    return false;
                }
                let h_xy = b.actors[os_usize].pos_xy;
                let my_xy = b.actors[slot].pos_xy;
                let my_d = libm::hypot(h_xy[0] - my_xy[0], h_xy[1] - my_xy[1]);
                if my_d > 4.0 {
                    return false;
                }
                for d_pos in 0..5 {
                    let ds = def_idx * 5 + d_pos;
                    if ds != slot && b.actors[ds].active {
                        let d = libm::hypot(
                            h_xy[0] - b.actors[ds].pos_xy[0],
                            h_xy[1] - b.actors[ds].pos_xy[1],
                        );
                        if d + 0.05 < my_d {
                            return false;
                        }
                    }
                }
                true
            });
        let def_3s_urgent = !is_offense
            && self.ruleset.clocks.defensive_3sec_enabled
            && self.state.players[usize::from(roster)].paint_timer_ds >= 12;
        let ball_transition_urgent = {
            let b = &self.player_harnesses[slot].belief.ball;
            let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
            let rim_xy = self.geom.rim_xy(attack_dir);
            let ball_dist_rim = libm::hypot(rim_xy.0 - b.pos_xy[0], rim_xy.1 - b.pos_xy[1]);
            let ball_spd = libm::hypot(b.vel_xy[0], b.vel_xy[1]);
            ball_dist_rim > self.geom.half_length_m || ball_spd > 3.5
        };
        let def_urgent = !is_offense
            && (is_on_ball_def
                || def_3s_urgent
                || self.player_harnesses[slot].belief.ball.in_flight
                || ball_transition_urgent);

        let my_xy_now = self.player_harnesses[slot].belief.actors[slot].pos_xy;
        let txy_now = self.player_harnesses[slot].intent.target_xy;
        let dist_tgt_now = libm::hypot(txy_now[0] - my_xy_now[0], txy_now[1] - my_xy_now[1]);

        if !is_handler
            && !domain_changed
            && !offball_crowded
            && !def_urgent
            && sim_tick < self.player_harnesses[slot].next_decision_tick
            && (dist_tgt_now > 0.45
                || self.player_harnesses[slot].intent.elapsed_ticks
                    < self.player_harnesses[slot].intent.commit_ticks)
        {
            return;
        }

        let affordances = self.extract_affordances(slot, off_idx, def_idx);
        if affordances.len == 0 {
            return;
        }

        let in_commit = !domain_changed
            && !def_3s_urgent
            && !(offball_crowded
                && (prev_kind == IntentKind::HoldSpace
                    || (prev_kind == IntentKind::Relocate
                        && self.player_harnesses[slot].intent.elapsed_ticks >= 2)))
            && self.player_harnesses[slot].intent.elapsed_ticks
                < self.player_harnesses[slot].intent.commit_ticks;

        let mut best_idx = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        for (idx, cand) in affordances.as_slice().iter().enumerate() {
            let mut score = affordance_utility(cand);
            if in_commit && cand.kind == prev_kind {
                score += SWITCH_HYSTERESIS_BONUS;
            }
            if score > best_score {
                best_score = score;
                best_idx = idx;
            }
        }

        let decision_kind = if is_handler {
            DecisionKind::OnBallDecision
        } else if is_offense {
            DecisionKind::OffBallDecision
        } else {
            DecisionKind::DefensiveDecision
        };
        let side = Self::policy_side(team_idx);
        if is_handler {
            let on_ball_policy = self
                .policies
                .at_actor::<crate::execution_hooks::OnBallAction>(
                    side,
                    roster,
                    Some(pos_idx as u8),
                );
            if on_ball_policy.is_registered() {
                use crate::engine::l3_cognition::affordance::MAX_AFFORDANCES;
                use crate::execution_hooks::{decide_without_rng, OnBallAction};
                use crate::tactics::CandidateAction;

                let mut cands = [CandidateAction::Hold; MAX_AFFORDANCES];
                let mut cand_aff_idx = [0usize; MAX_AFFORDANCES];
                let mut cand_len = 0usize;
                for (idx, a) in affordances.as_slice().iter().enumerate() {
                    let action = match a.kind {
                        IntentKind::Shoot => CandidateAction::Shoot,
                        IntentKind::Pass => CandidateAction::Pass {
                            target_slot: a.target_slot % 5,
                            receiver_cid: a.target_slot,
                        },
                        IntentKind::Drive => CandidateAction::Drive {
                            corridor: idx as u8,
                        },
                        IntentKind::PostUp => CandidateAction::Pivot { dir_idx: idx as u8 },
                        IntentKind::CallScreen => CandidateAction::FollowPlay,
                        IntentKind::Hold => CandidateAction::Hold,
                        _ => continue,
                    };
                    cands[cand_len] = action;
                    cand_aff_idx[cand_len] = idx;
                    cand_len += 1;
                }
                if cand_len > 0 {
                    let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
                    let obs = self.on_ball_observation(off_idx, roster, attack_dir, def_idx);
                    let cand_slice = &cands[..cand_len];
                    let proposed = decide_without_rng(
                        on_ball_policy,
                        &obs,
                        cand_slice,
                        &(),
                        |_| None,
                        |choice| cand_slice.contains(choice),
                    );
                    if let Some(chosen) = self.accept_policy::<OnBallAction>(team_idx, proposed) {
                        if let Some(pos) = cand_slice.iter().position(|c| *c == chosen) {
                            best_idx = cand_aff_idx[pos];
                        }
                    }
                }
            }
        }
        let has_custom =
            self.decision_router
                .has_custom_provider_for_actor(side, Some(roster), decision_kind);
        let mut chosen_idx = best_idx;
        let mut used_custom = false;
        if has_custom
            && self
                .decision_router
                .should_invoke_for_actor(side, Some(roster), decision_kind)
        {
            let mut legal = Vec::with_capacity(affordances.len);
            for (idx, cand) in affordances.as_slice().iter().enumerate() {
                let mut score = affordance_utility(cand);
                if in_commit && cand.kind == prev_kind {
                    score += SWITCH_HYSTERESIS_BONUS;
                }
                legal.push(LegalAction {
                    id: format!("{}_{}", cand.kind.as_str(), idx),
                    label: cand.kind.as_str().to_string(),
                    description: format!(
                        "{} target=({:.1},{:.1})",
                        cand.kind.as_str(),
                        cand.target_xy[0],
                        cand.target_xy[1]
                    ),
                    code_score: Some(f64::from(score)),
                });
            }
            let mut ctx = std::collections::BTreeMap::new();
            let my_xy = self.player_harnesses[slot].belief.actors[slot].pos_xy;
            let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
            let rim_xy = self.geom.rim_xy(attack_dir);
            let dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);
            ctx.insert(
                "role".to_string(),
                if is_handler {
                    "on_ball"
                } else if is_offense {
                    "off_ball"
                } else {
                    "defense"
                }
                .to_string(),
            );
            ctx.insert(
                "shot_clock_ds".to_string(),
                self.state.shot_clock_ds.unwrap_or(240).to_string(),
            );
            ctx.insert("dist_rim_m".to_string(), format!("{dist_rim:.2}"));
            ctx.insert(
                "in_frontcourt".to_string(),
                self.state.ball_in_frontcourt.to_string(),
            );
            ctx.insert(
                "ball_in_flight".to_string(),
                self.player_harnesses[slot]
                    .belief
                    .ball
                    .in_flight
                    .to_string(),
            );
            let mut rng_state = self.seed
                ^ (u64::from(sim_tick).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                ^ (u64::from(self.state.possession_id).wrapping_mul(0xBF58_476D_1CE4_E5B9))
                ^ ((slot as u64).wrapping_mul(0x94D0_49BB_1331_11EB));
            let mut rng = || {
                rng_state = rng_state.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = rng_state;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                z ^= z >> 31;
                ((z >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))
            };
            if let Some(chosen_id) = self.invoke_decision(
                team_idx,
                decision_kind,
                Some(roster),
                "Select the highest-value basketball intent from legal affordances.",
                legal,
                ctx,
                &mut rng,
            ) {
                if let Some(pos) = affordances
                    .as_slice()
                    .iter()
                    .enumerate()
                    .position(|(i, c)| format!("{}_{}", c.kind.as_str(), i) == chosen_id)
                {
                    chosen_idx = pos;
                    used_custom = true;
                }
            }
        }

        let mut chosen = affordances.items[chosen_idx];
        if is_offense && !is_handler && !used_custom {
            let strict_off_ball = self
                .policies
                .at_actor::<crate::execution_hooks::StrictOffBall>(
                    side,
                    roster,
                    Some(pos_idx as u8),
                );
            if strict_off_ball.is_registered() {
                use crate::execution_hooks::{decide_without_rng, StrictOffBall};
                use crate::intent::OffBallRoute;
                use crate::offball::StrictOffBallObservation;
                use crate::perception::{project_player_observation, PlayerMemory};

                let mut mem = PlayerMemory::default();
                if let Some(player_obs) =
                    project_player_observation(&self.state, roster, &mut mem, None)
                {
                    let obs = StrictOffBallObservation {
                        player: player_obs,
                        own_intent: None,
                        own_transition_lane: None,
                    };
                    let proposed =
                        decide_without_rng(strict_off_ball, &obs, &[], &(), |_| None, |_| true);
                    if let Some(move_intent) =
                        self.accept_policy::<StrictOffBall>(team_idx, proposed)
                    {
                        let half_l = self.geom.half_length_m - 0.6;
                        let half_w = self.geom.half_width_m - 0.6;
                        let clamp_xy = |xy: [f64; 2]| {
                            [xy[0].clamp(-half_l, half_l), xy[1].clamp(-half_w, half_w)]
                        };
                        match move_intent.route {
                            OffBallRoute::Space { anchor_m }
                            | OffBallRoute::CustomSpot { anchor_m } => {
                                chosen.kind = IntentKind::Relocate;
                                chosen.target_xy = clamp_xy(anchor_m);
                            }
                            OffBallRoute::Cut { anchor_m } => {
                                chosen.kind = IntentKind::Cut;
                                chosen.target_xy = clamp_xy(anchor_m);
                            }
                            OffBallRoute::ApproachScreen { anchor_m } => {
                                chosen.kind = IntentKind::SetScreen;
                                chosen.target_xy = clamp_xy(anchor_m);
                            }
                            OffBallRoute::PopOut => {
                                chosen.kind = IntentKind::PopOut;
                            }
                            OffBallRoute::RollToRim
                            | OffBallRoute::ShortRoll
                            | OffBallRoute::Slip
                            | OffBallRoute::GortatRoute => {
                                let attack_dir =
                                    crate::rules::attack_direction(self.state.quarter, off_idx);
                                let rim = self.geom.rim_xy(attack_dir);
                                chosen.kind = IntentKind::Cut;
                                chosen.target_xy = [rim.0, rim.1];
                            }
                            OffBallRoute::Hold => {
                                let p = &self.state.players[usize::from(roster)];
                                chosen.kind = IntentKind::HoldSpace;
                                chosen.target_xy = [p.x_m, p.y_m];
                            }
                        }
                        chosen.commit_ticks = move_intent.commit_ticks.max(1);
                    }
                }
            }
        }
        let chosen_utility = affordance_utility(&chosen);

        let snap = &self.teams[team_idx].players[usize::from(roster) % 15];
        let iq = (u32::from(snap.attributes[AttrIdx::PassVision])
            + u32::from(snap.attributes[AttrIdx::HelpDefenseIq]))
            / 2;
        let cadence_ticks: u32 = if is_handler || def_urgent || offball_crowded {
            1
        } else if iq >= 85 {
            2
        } else if iq >= 70 {
            3
        } else {
            4
        };

        let prev_intent = self.player_harnesses[slot].intent;
        let keep_target = !domain_changed
            && chosen.kind == prev_intent.kind
            && chosen.kind == IntentKind::HoldSpace;
        let final_target = if keep_target {
            prev_intent.target_xy
        } else {
            chosen.target_xy
        };

        let h = &mut self.player_harnesses[slot];
        let same_kind = !domain_changed && chosen.kind == prev_intent.kind;
        let target_shifted = libm::hypot(
            final_target[0] - prev_intent.target_xy[0],
            final_target[1] - prev_intent.target_xy[1],
        ) > 0.60;
        let arrived_signaled = if same_kind && !target_shifted {
            prev_intent.arrived_signaled
        } else {
            false
        };
        h.intent = ActiveIntent {
            kind: chosen.kind,
            target_slot: chosen.target_slot,
            target_xy: final_target,
            commit_ticks: chosen.commit_ticks,
            elapsed_ticks: if same_kind {
                prev_intent.elapsed_ticks
            } else {
                0
            },
            utility: chosen_utility,
            start_tick: if same_kind {
                prev_intent.start_tick
            } else {
                sim_tick
            },
            abort_mask: chosen.abort_mask,
            arrived_signaled,
        };
        h.next_decision_tick = sim_tick.saturating_add(cadence_ticks);

        if is_handler && self.should_diagnose_player(roster) {
            self.record_l3_diagnostic(
                slot,
                roster,
                team_idx,
                cadence_ticks as u8,
                used_custom,
                &affordances,
                chosen_idx,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_l3_diagnostic(
        &mut self,
        slot: usize,
        roster: u8,
        team_idx: usize,
        cadence_ticks: u8,
        used_custom: bool,
        affordances: &AffordanceSet,
        chosen_idx: usize,
    ) {
        let h = self.player_harnesses[slot];
        let my_xy = h.belief.actors[slot].pos_xy;
        let my_vel = h.belief.actors[slot].vel_xy;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, team_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let dist_rim = libm::hypot(rim_xy.0 - my_xy[0], rim_xy.1 - my_xy[1]);

        let mut nearest_def = 99.0_f64;
        let mut second_def = 99.0_f64;
        let mut nearest_def_r = ROSTER_IDX_NONE;
        let opp_team = 1 - team_idx;
        for d_pos in 0..5 {
            let ds = h.belief.actors[opp_team * 5 + d_pos];
            if ds.active {
                let d = libm::hypot(ds.pos_xy[0] - my_xy[0], ds.pos_xy[1] - my_xy[1]);
                if d < nearest_def {
                    second_def = nearest_def;
                    nearest_def = d;
                    nearest_def_r = self.state.team_states[opp_team].active_lineup_slots[d_pos];
                } else if d < second_def {
                    second_def = d;
                }
            }
        }

        let max_cands = self
            .diagnostic_probe
            .as_ref()
            .map_or(5, |p| p.config.max_candidates);
        let mut scored: Vec<DiagnosticCandidateScore> = affordances
            .as_slice()
            .iter()
            .map(|a| DiagnosticCandidateScore {
                action: a.kind.as_str().to_string(),
                score: f64::from(affordance_utility(a)),
            })
            .collect();
        scored.sort_by(|a, b| b.score.total_cmp(&a.score));
        scored.truncate(max_cands);

        let chosen = affordances.items[chosen_idx];
        let p = &self.state.players[usize::from(roster)];
        let snap = &self.teams[team_idx].players[usize::from(roster) % 15];
        let rec = DecisionDiagnosticRecord {
            tick: self.state.sim_tick,
            possession_id: self.state.possession_id,
            team_side: team_idx as u8,
            player_roster_idx: roster,
            player_name: snap.display_name.clone(),
            perception: DiagnosticPerceptionStage {
                ball_holder_roster_idx: roster,
                ball_holder_slot: slot as u8,
                ball_pos_m: h.belief.ball.pos_xy,
                handler_speed_m_s: libm::hypot(my_vel[0], my_vel[1]),
                handler_yaw_rad: h.belief.actors[slot].facing_rad,
                dist_to_rim_m: dist_rim,
                nearest_def_roster_idx: nearest_def_r,
                nearest_def_dist_m: nearest_def,
                second_def_dist_m: second_def,
                shot_clock_ds: self.state.shot_clock_ds,
                game_clock_ds: self.state.game_clock_ds,
                quarter: self.state.quarter,
                in_backcourt_phase: !self.state.ball_in_frontcourt,
                pre_catch_scanned: false,
                drive_delta_t_ms: 0,
                contest_at_release_cm: (nearest_def * 100.0).clamp(0.0, 65000.0) as u16,
                shot_window_clear: nearest_def > 1.65,
                defender_closeout_overshoot: false,
                observed_pnr_coverage: "emergent".to_string(),
                pnr_screen_angle_quality: 0.0,
                pnr_roller_advantage_cm: 0,
                help_pull_count: 0,
                advantage_pass_target_open_cm: 0,
                extra_pass_window: false,
                team_identity_profile: "coach_intent".to_string(),
                clutch_hierarchy_active: self.coach_intents[team_idx].star_usage_bias > 0.65,
            },
            opportunity: DiagnosticOpportunityStage {
                mode: "l3_affordance_utility".to_string(),
                legal_count: affordances.len,
                top_candidates: scored,
            },
            decision: DiagnosticDecisionStage {
                chosen_action: Some(chosen.kind.as_str().to_string()),
                window_state: "open".to_string(),
                source: if used_custom {
                    "decision_router".to_string()
                } else {
                    "l3_utility_fast_path".to_string()
                },
                feet_set_ticks: p.feet_set_ticks,
                cadence_ticks,
                next_eval_tick: h.next_decision_tick,
            },
            intent: DiagnosticIntentStage {
                active_play_id: self.state.active_play_id[team_idx].as_str().to_string(),
                play_phase_idx: self.state.play_phase_idx[team_idx],
                play_status: "Emergent".to_string(),
                action_state: format!("{:?}", p.action_state),
                action_timer_ds: p.action_timer_ds,
                hold_active: chosen.kind == IntentKind::Hold,
                follow_play_active: false,
                switch_iso_active: false,
                transition_reason: chosen.kind.as_str().to_string(),
                intent_interrupt_reason: None,
                pump_fake_active: p.pump_fake_ticks > 0,
            },
            execution: DiagnosticExecutionStage {
                applied_action: Some(chosen.kind.as_str().to_string()),
                veto_reason: None,
            },
        };
        if let Some(probe) = self.diagnostic_probe.as_mut() {
            probe.push(rec);
        }
    }
}
