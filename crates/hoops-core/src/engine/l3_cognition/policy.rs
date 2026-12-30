//! L3 统一策略裁决层（DecisionPolicy）：
//! - 默认内置 0-alloc 确定性效用快路径（直接对 `AffordanceSet` 计算综合效用并结合迟滞选出 `ActiveIntent`）。
//! - 可选 `DecisionRouter` 外部钩子：仅当挂载了非默认外部 `DecisionProvider` 时才组装 `DecisionInput` 调用。
//! - 接入只读 5 阶段 `DecisionDiagnosticProbe`（关闭时 0 分配）。

use crate::decision::{DecisionKind, LegalAction};
use crate::engine::l3_cognition::advantage::AdvantageState;
use crate::engine::l3_cognition::affordance::{Affordance, AffordanceSet};
use crate::engine::l3_cognition::defensive_shell::classify_defensive_shell;
use crate::engine::l3_cognition::harness::{ActiveIntent, IntentKind, PublicCue};
use crate::engine::probes::decision_diagnostic_probe::{
    DecisionDiagnosticConfig, DecisionDiagnosticProbe, DecisionDiagnosticRecord,
    DiagnosticCandidateScore, DiagnosticDecisionStage, DiagnosticExecutionStage,
    DiagnosticIntentStage, DiagnosticOpportunityStage, DiagnosticPerceptionStage,
};
use crate::engine::SimulationEngine;
use crate::enums::{PlayerActionState, ROSTER_IDX_NONE};
use hoops_spec::AttrIdx;

/// 意图切换迟滞门槛：新意图效用必须高出当前已承诺意图至少该值，才在承诺期内打断切换。
const SWITCH_HYSTERESIS_BONUS: f32 = 0.22;
/// 承诺期结束后切换不同动作程序的最小认知/运动切换代价，消除 0.01 噪声触发的高频抽搐切换。
const BASE_SWITCH_COST: f32 = 0.08;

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

        let offball_crowded = if is_offense
            && !is_handler
            && !matches!(prev_kind, IntentKind::SetScreen | IntentKind::Cut)
        {
            let b = &self.player_harnesses[slot].belief;
            let my_xy = b.actors[slot].pos_xy;
            let active_cut_or_pop = prev_kind == IntentKind::PopOut;
            let mut min_m = 99.0_f64;
            for t_pos in 0..5 {
                let ts = off_idx * 5 + t_pos;
                if ts != slot && b.actors[ts].active {
                    let d = libm::hypot(
                        b.actors[ts].pos_xy[0] - my_xy[0],
                        b.actors[ts].pos_xy[1] - my_xy[1],
                    );
                    let thresh = if active_cut_or_pop {
                        1.85
                    } else if self.state.ball.owner_slot == Some(ts as u8) {
                        super::floor_spacing::HANDLER_SPACE_COMPROMISED_M
                    } else {
                        super::floor_spacing::MATE_SPACE_COMPROMISED_M
                    };
                    if d < thresh {
                        min_m = 0.0;
                        break;
                    }
                }
            }
            min_m < 1.0
        } else {
            false
        };
        let def_3s_urgent = !is_offense
            && self.ruleset.clocks.defensive_3sec_enabled
            && self.state.players[usize::from(roster)].paint_timer_ds >= 12;
        let off_3s_urgent =
            is_offense && self.state.players[usize::from(roster)].paint_timer_ds >= 15;
        // 防守端仅在真实紧急事件（防三秒、主防持球、传球在空、持球突破/起投/呼掩护、队友 SwitchCall 语音或正在扑防换防）下即刻重决策，
        // 平稳无球落位防守恢复受 `HelpDefenseIq` 驱动的异步认知节拍 `next_decision_tick`
        let def_urgent = !is_offense && {
            let b = &self.player_harnesses[slot].belief;
            let hs = b.ball.owner_slot as usize;
            let has_h = hs < 10 && hs / 5 == off_idx && b.actors[hs].active;
            let is_zone_def = self.coach_intents[def_idx].shell_structure.is_zone();
            let my_off_pos =
                usize::from(self.state.defense_plans[def_idx].matchups()[pos_idx]).min(4);
            let my_off_slot = off_idx * 5 + my_off_pos;
            let is_on_ball_def = has_h
                && ((!is_zone_def && hs == my_off_slot)
                    || prev_kind == IntentKind::GuardBall
                    || usize::from(self.player_harnesses[slot].intent.target_slot) == hs);
            let is_help_role = matches!(
                crate::engine::l3_cognition::defensive_shell::ShellRole::from_u8(
                    self.player_harnesses[slot].prev_shell_role
                ),
                Some(
                    crate::engine::l3_cognition::defensive_shell::ShellRole::LowMan
                        | crate::engine::l3_cognition::defensive_shell::ShellRole::NailHelper
                )
            );
            let offball_drift_urgent =
                !is_on_ball_def && !is_zone_def && b.actors[my_off_slot].active && {
                    let mxy = b.actors[slot].pos_xy;
                    let oxy = b.actors[my_off_slot].pos_xy;
                    let txy = self.player_harnesses[slot].intent.target_xy;
                    let (gap_thresh, drift_thresh) =
                        if is_help_role { (4.2, 2.8) } else { (2.8, 2.4) };
                    libm::hypot(oxy[0] - mxy[0], oxy[1] - mxy[1]) > gap_thresh
                        && libm::hypot(oxy[0] - txy[0], oxy[1] - txy[1]) > drift_thresh
                };
            let is_shot_cue = |cue: u8| {
                matches!(
                    PlayerActionState::from_u8(cue),
                    Some(
                        PlayerActionState::ShootJumper
                            | PlayerActionState::Layup
                            | PlayerActionState::Dunk
                    )
                )
            };
            let can_help_on_drive = if has_h {
                let attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
                let def_rim = self.geom.rim_xy(attack_dir);
                let my_r = self.state.team_states[def_idx].active_lineup_slots[slot % 5];
                let h_r = self.state.team_states[off_idx].active_lineup_slots[hs % 5];
                let my_v = if my_r != ROSTER_IDX_NONE {
                    crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                        &self.tunables,
                        &self.teams[def_idx].players[usize::from(my_r) % 15],
                    )
                } else {
                    6.0
                };
                let h_v = if h_r != ROSTER_IDX_NONE {
                    crate::engine::l1_physics::kinematics::player_max_offball_speed_mps(
                        &self.tunables,
                        &self.teams[off_idx].players[usize::from(h_r) % 15],
                    )
                } else {
                    6.0
                };
                super::chain_physics::can_intercept_drive_before_rim(
                    b.actors[slot].pos_xy,
                    my_v,
                    b.actors[hs].pos_xy,
                    h_v,
                    def_rim,
                )
            } else {
                false
            };
            let guarding_screen_or_roll = b.actors[my_off_slot].active
                && (b.actors[my_off_slot].action_cue == PlayerActionState::SetScreen as u8
                    || b.actors[my_off_slot].signal_cue == PublicCue::SlipOrRoll as u8
                    || (has_h
                        && b.actors[hs].signal_cue == PublicCue::CallScreen as u8
                        && b.actors[hs].signal_target_slot == my_off_slot as u8));
            let handler_active_threat = has_h
                && (is_shot_cue(b.actors[hs].action_cue)
                    || guarding_screen_or_roll
                    || (b.actors[hs].action_cue == PlayerActionState::Drive as u8
                        && (is_help_role || can_help_on_drive)));
            let my_off_shooting = if is_zone_def {
                let mxy = b.actors[slot].pos_xy;
                (0..5).any(|o_pos| {
                    let os = off_idx * 5 + o_pos;
                    b.actors[os].active
                        && is_shot_cue(b.actors[os].action_cue)
                        && libm::hypot(
                            b.actors[os].pos_xy[0] - mxy[0],
                            b.actors[os].pos_xy[1] - mxy[1],
                        ) < 4.5
                })
            } else {
                b.actors[my_off_slot].active && is_shot_cue(b.actors[my_off_slot].action_cue)
            };
            let teammate_switch_call = (0..5).any(|d_pos| {
                let ds = def_idx * 5 + d_pos;
                ds != slot
                    && b.actors[ds].active
                    && b.actors[ds].signal_cue == PublicCue::SwitchCall as u8
            });
            def_3s_urgent
                || is_on_ball_def
                || offball_drift_urgent
                || b.ball.in_flight
                || handler_active_threat
                || my_off_shooting
                || teammate_switch_call
                || matches!(
                    prev_kind,
                    IntentKind::ContestShot
                        | IntentKind::RotateCloseout
                        | IntentKind::SwitchAssign
                        | IntentKind::BoxOut
                )
        };
        let called_for_screen_urgent = is_offense
            && !is_handler
            && matches!(prev_kind, IntentKind::Relocate | IntentKind::HoldSpace)
            && {
                let b = &self.player_harnesses[slot].belief;
                let hs = b.ball.owner_slot as usize;
                hs < 10
                    && hs / 5 == off_idx
                    && b.actors[hs].active
                    && b.actors[hs].signal_cue == PublicCue::CallScreen as u8
                    && b.actors[hs].signal_target_slot == slot as u8
            };

        let my_xy_now = self.player_harnesses[slot].belief.actors[slot].pos_xy;
        let oob_urgent = self.geom.is_out_of_bounds(my_xy_now[0], my_xy_now[1]);
        let txy_now = self.player_harnesses[slot].intent.target_xy;
        let dist_tgt_now = libm::hypot(txy_now[0] - my_xy_now[0], txy_now[1] - my_xy_now[1]);

        // 已接受的持球 Hold 意图在承诺期内持续生效（遇到世界事件中断、三秒/24秒/8秒紧急态或腾空持球时立即唤醒）
        let handler_hold_committed = is_handler
            && !domain_changed
            && !off_3s_urgent
            && prev_kind == IntentKind::Hold
            && self.player_harnesses[slot].intent.elapsed_ticks
                < self.player_harnesses[slot].intent.commit_ticks
            && self.state.shot_clock_ds.is_none_or(|sc| sc > 30)
            && self.state.backcourt_8s_timer_ds <= 55
            && self.state.players[usize::from(roster)]
                .footwork
                .dribble_status
                != crate::enums::DribbleStatus::AirborneWithBall;

        if handler_hold_committed
            || (!is_handler
                && !domain_changed
                && !offball_crowded
                && !off_3s_urgent
                && !oob_urgent
                && !def_urgent
                && !called_for_screen_urgent
                && sim_tick < self.player_harnesses[slot].next_decision_tick
                && (dist_tgt_now > 0.45
                    || self.player_harnesses[slot].intent.elapsed_ticks
                        < self.player_harnesses[slot].intent.commit_ticks))
        {
            if self.should_diagnose_slot(slot, roster) {
                self.record_l3_diagnostic_cooldown(
                    slot, roster, team_idx, off_idx, def_idx, is_offense,
                );
            }
            return;
        }

        let (affordances, computed_shell_role) =
            self.extract_affordances_with_shell(slot, off_idx, def_idx);
        if let Some(sr_u8) = computed_shell_role {
            self.player_harnesses[slot].prev_shell_role = sr_u8;
        }
        if affordances.len == 0 {
            return;
        }

        let in_commit = !domain_changed
            && !def_3s_urgent
            && !off_3s_urgent
            && !oob_urgent
            && !called_for_screen_urgent
            && !(offball_crowded
                && ((prev_kind == IntentKind::HoldSpace
                    && self.player_harnesses[slot].intent.elapsed_ticks >= 6)
                    || (prev_kind == IntentKind::Relocate
                        && self.player_harnesses[slot].intent.elapsed_ticks >= 6)))
            && self.player_harnesses[slot].intent.elapsed_ticks
                < self.player_harnesses[slot].intent.commit_ticks;

        let mut best_idx = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        for (idx, cand) in affordances.as_slice().iter().enumerate() {
            let mut score = affordance_utility(cand);
            if !domain_changed && cand.kind == prev_kind {
                score += if in_commit {
                    SWITCH_HYSTERESIS_BONUS
                } else {
                    BASE_SWITCH_COST
                };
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
                if !domain_changed && cand.kind == prev_kind {
                    score += if in_commit {
                        SWITCH_HYSTERESIS_BONUS
                    } else {
                        BASE_SWITCH_COST
                    };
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
        if prev_intent.kind == IntentKind::SetScreen
            && chosen.kind != IntentKind::SetScreen
            && prev_intent.action_engaged
        {
            h.last_screen_end_tick = sim_tick;
        }
        if prev_intent.kind == IntentKind::Drive && chosen.kind != IntentKind::Drive {
            h.drive_stall_ticks = 0;
        }
        let same_kind = !domain_changed && chosen.kind == prev_intent.kind;
        let same_target_slot = chosen.target_slot == prev_intent.target_slot;
        let is_tracking_intent = matches!(
            chosen.kind,
            IntentKind::Relocate
                | IntentKind::Drive
                | IntentKind::GuardBall
                | IntentKind::HelpRim
                | IntentKind::StuntRecover
                | IntentKind::FightOverScreen
                | IntentKind::GoUnderScreen
                | IntentKind::DenyPass
                | IntentKind::TransitionBack
                | IntentKind::ContestShot
                | IntentKind::RotateCloseout
        );
        let target_shifted = if is_tracking_intent {
            !same_target_slot
        } else {
            !same_target_slot
                || libm::hypot(
                    final_target[0] - prev_intent.target_xy[0],
                    final_target[1] - prev_intent.target_xy[1],
                ) > 1.00
        };
        let action_engaged = if same_kind && !target_shifted {
            prev_intent.action_engaged
        } else {
            false
        };
        h.intent = ActiveIntent {
            kind: chosen.kind,
            target_slot: chosen.target_slot,
            target_xy: final_target,
            commit_ticks: chosen.commit_ticks,
            elapsed_ticks: if same_kind && !target_shifted {
                prev_intent.elapsed_ticks
            } else {
                0
            },
            utility: chosen_utility,
            start_tick: if same_kind && !target_shifted {
                prev_intent.start_tick
            } else {
                sim_tick
            },
            abort_mask: chosen.abort_mask,
            action_engaged,
        };
        h.next_decision_tick = sim_tick.saturating_add(cadence_ticks);

        if self.should_diagnose_slot(slot, roster) {
            self.record_l3_diagnostic(
                slot,
                roster,
                team_idx,
                off_idx,
                def_idx,
                is_offense,
                is_handler,
                cadence_ticks as u8,
                used_custom,
                &affordances,
                chosen_idx,
            );
        }
    }

    /// Enable the read-only 5-stage decision diagnostic probe with optional court slot filter
    /// (`0..10`, where `0..5`=Home, `5..10`=Away) and explicit `max_records` cap.
    /// Does not affect RNG, `GameState`, or `rolling_hash`.
    pub fn enable_decision_diagnostic_filtered(
        &mut self,
        config: DecisionDiagnosticConfig,
        slot_filter: Option<u8>,
        max_records: usize,
    ) {
        self.diagnostic_probe = Some(DecisionDiagnosticProbe::new_with_filter(
            config,
            slot_filter,
            max_records,
        ));
    }

    /// Returns true if the active diagnostic probe dropped records due to `max_records`.
    pub fn diagnostic_truncated(&self) -> bool {
        self.diagnostic_probe.as_ref().is_some_and(|p| p.truncated)
    }

    #[inline]
    pub(in crate::engine) fn should_diagnose_slot(&mut self, slot: usize, roster_idx: u8) -> bool {
        if !self.should_diagnose_player(roster_idx) {
            return false;
        }
        let tick = self.state.sim_tick;
        self.diagnostic_probe
            .as_mut()
            .is_some_and(|probe| probe.try_match_slot(tick, slot as u8, roster_idx))
    }

    #[allow(clippy::too_many_arguments)]
    fn build_perception_stage(
        &self,
        slot: usize,
        roster: u8,
        team_idx: usize,
        off_idx: usize,
        def_idx: usize,
        is_offense: bool,
        is_handler: bool,
    ) -> DiagnosticPerceptionStage {
        let h = self.player_harnesses[slot];
        let my_xy = h.belief.actors[slot].pos_xy;
        let my_vel = h.belief.actors[slot].vel_xy;
        let my_yaw = h.belief.actors[slot].facing_rad;
        let off_attack_dir = crate::rules::attack_direction(self.state.quarter, off_idx);
        let off_rim_xy = self.geom.rim_xy(off_attack_dir);
        let dist_rim = libm::hypot(off_rim_xy.0 - my_xy[0], off_rim_xy.1 - my_xy[1]);

        let mut nearest_opp = 99.0_f64;
        let mut second_opp = 99.0_f64;
        let mut nearest_opp_r = ROSTER_IDX_NONE;
        let mut nearest_opp_slot: Option<usize> = None;
        let opp_team = 1 - team_idx;
        for d_pos in 0..5 {
            let opp_slot = opp_team * 5 + d_pos;
            let ds = h.belief.actors[opp_slot];
            if ds.active {
                let d = libm::hypot(ds.pos_xy[0] - my_xy[0], ds.pos_xy[1] - my_xy[1]);
                if d < nearest_opp {
                    second_opp = nearest_opp;
                    nearest_opp = d;
                    nearest_opp_r = self.state.team_states[opp_team].active_lineup_slots[d_pos];
                    nearest_opp_slot = Some(opp_slot);
                } else if d < second_opp {
                    second_opp = d;
                }
            }
        }

        // Directional rim-protection corridor & reachable paint protectors (Wave A–C grounded)
        let mut rim_corridor_protectors = 0u8;
        let mut paint_rim_protectors = 0u8;
        let mut nearest_rim_protector_dist_m: Option<f64> = None;
        let to_rim_x = off_rim_xy.0 - my_xy[0];
        let to_rim_y = off_rim_xy.1 - my_xy[1];
        let to_rim_len = dist_rim.max(1e-4);
        let rx_u = to_rim_x / to_rim_len;
        let ry_u = to_rim_y / to_rim_len;
        let corridor_half_w = if dist_rim < 2.6 { 1.30 } else { 1.55 };

        for d_pos in 0..5 {
            let d_slot = def_idx * 5 + d_pos;
            let ds = h.belief.actors[d_slot];
            if !ds.active {
                continue;
            }
            let d_rim = libm::hypot(ds.pos_xy[0] - off_rim_xy.0, ds.pos_xy[1] - off_rim_xy.1);
            if d_rim < 3.4 {
                paint_rim_protectors = paint_rim_protectors.saturating_add(1);
                if nearest_rim_protector_dist_m.is_none_or(|cur| d_rim < cur) {
                    nearest_rim_protector_dist_m = Some(d_rim);
                }
            }
            if is_offense {
                let dx = ds.pos_xy[0] - my_xy[0];
                let dy = ds.pos_xy[1] - my_xy[1];
                let proj = dx * rx_u + dy * ry_u;
                let perp = libm::fabs(dx * (-ry_u) + dy * rx_u);
                let in_rim_corridor =
                    d_rim < 2.8 && proj > 0.05 && proj < dist_rim + 0.55 && perp < corridor_half_w;
                let tight_front_contest = proj > -0.15 && proj < 1.35 && perp < 0.95;
                if in_rim_corridor || tight_front_contest {
                    rim_corridor_protectors = rim_corridor_protectors.saturating_add(1);
                }
            }
        }

        // Local observable AdvantageState V(s)
        let adv = AdvantageState::compute(
            &h.belief,
            &self.geom,
            off_idx,
            def_idx,
            off_rim_xy,
            self.state.shot_clock_ds.unwrap_or(240),
        );

        // Decentralized defensive ShellRole for defenders
        let handler_slot_opt = self
            .state
            .ball
            .owner_slot
            .map(usize::from)
            .filter(|&s| s < 10 && s / 5 == off_idx && h.belief.actors[s].active);
        let (has_handler, handler_slot_idx, handler_xy, handler_is_driving) =
            if let Some(hs) = handler_slot_opt {
                let hb = h.belief.actors[hs];
                let h_spd = libm::hypot(hb.vel_xy[0], hb.vel_xy[1]);
                let driving = hb.action_cue == PlayerActionState::Drive as u8
                    || hb.signal_cue == PublicCue::AttackRim as u8
                    || h_spd > 3.2;
                (true, hs, hb.pos_xy, driving)
            } else {
                (false, off_idx * 5, h.belief.ball.pos_xy, false)
            };

        let mut any_roller_visible = false;
        let mut pnr_screen_angle_quality = 0.0_f64;
        let mut pnr_roller_advantage_cm: i16 = 0;
        let mut advantage_pass_target_open_cm: u16 = 0;

        for o_pos in 0..5 {
            let o_slot = off_idx * 5 + o_pos;
            let ob = h.belief.actors[o_slot];
            if !ob.active {
                continue;
            }
            if ob.signal_cue == PublicCue::SlipOrRoll as u8 {
                any_roller_visible = true;
                let mut roller_nearest_d = 99.0_f64;
                for d_pos in 0..5 {
                    let db = h.belief.actors[def_idx * 5 + d_pos];
                    if db.active {
                        let d =
                            libm::hypot(db.pos_xy[0] - ob.pos_xy[0], db.pos_xy[1] - ob.pos_xy[1]);
                        if d < roller_nearest_d {
                            roller_nearest_d = d;
                        }
                    }
                }
                let adv_cm = ((roller_nearest_d - 1.5) * 100.0).clamp(-3000.0, 3000.0) as i16;
                if adv_cm > pnr_roller_advantage_cm {
                    pnr_roller_advantage_cm = adv_cm;
                }
            }
            if ob.action_cue == PlayerActionState::SetScreen as u8
                && has_handler
                && o_slot != handler_slot_idx
            {
                let sx = ob.pos_xy[0] - handler_xy[0];
                let sy = ob.pos_xy[1] - handler_xy[1];
                let sd = libm::hypot(sx, sy);
                if sd > 0.2 && sd < 4.5 {
                    let qual = (1.0 - libm::fabs(sd - 1.45) / 3.05).clamp(0.0, 1.0);
                    if qual > pnr_screen_angle_quality {
                        pnr_screen_angle_quality = qual;
                    }
                }
            }
            if o_slot != slot {
                let mut tm_nearest_d = 99.0_f64;
                for d_pos in 0..5 {
                    let db = h.belief.actors[def_idx * 5 + d_pos];
                    if db.active {
                        let d =
                            libm::hypot(db.pos_xy[0] - ob.pos_xy[0], db.pos_xy[1] - ob.pos_xy[1]);
                        if d < tm_nearest_d {
                            tm_nearest_d = d;
                        }
                    }
                }
                let open_cm = (tm_nearest_d * 100.0).clamp(0.0, 65000.0) as u16;
                if open_cm > advantage_pass_target_open_cm {
                    advantage_pass_target_open_cm = open_cm;
                }
            }
        }

        let shell_role = if !is_offense {
            let mut off_three_attrs = [0.68_f32; 5];
            for (o_pos, three_slot) in off_three_attrs.iter_mut().enumerate() {
                let r = self.state.team_states[off_idx].active_lineup_slots[o_pos];
                if r != ROSTER_IDX_NONE {
                    *three_slot = f32::from(
                        self.teams[off_idx].players[usize::from(r) % 15].attributes
                            [AttrIdx::ThreePoint],
                    ) / 99.0;
                }
            }
            let shell = classify_defensive_shell(
                &h.belief,
                &self.geom,
                slot,
                off_idx,
                def_idx,
                off_rim_xy,
                off_attack_dir,
                &self.state.defense_plans[def_idx].matchups(),
                &self.coach_intents[def_idx].def_roles,
                &off_three_attrs,
                handler_xy,
                has_handler,
                handler_slot_idx,
                handler_is_driving,
                any_roller_visible,
                crate::engine::l3_cognition::defensive_shell::ShellRole::from_u8(h.prev_shell_role),
            );
            Some(format!("{:?}", shell.role))
        } else {
            None
        };

        // Defender hip-lag & closeout overshoot
        let wrap_angle_abs = |a: f64, b: f64| -> f64 {
            let mut d = (a - b) % (2.0 * core::f64::consts::PI);
            if d > core::f64::consts::PI {
                d -= 2.0 * core::f64::consts::PI;
            } else if d < -core::f64::consts::PI {
                d += 2.0 * core::f64::consts::PI;
            }
            libm::fabs(d)
        };

        let (defender_hip_lag_rad, defender_closeout_overshoot, drive_delta_t_ms) = if is_offense {
            if let Some(ds_idx) = nearest_opp_slot {
                let db = h.belief.actors[ds_idx];
                let desired_yaw = libm::atan2(my_xy[1] - db.pos_xy[1], my_xy[0] - db.pos_xy[0]);
                let hip_lag = wrap_angle_abs(db.facing_rad, desired_yaw);
                let d_spd = libm::hypot(db.vel_xy[0], db.vel_xy[1]);
                let overshoot = (db.action_cue == PlayerActionState::Closeout as u8 && d_spd > 2.6)
                    || (d_spd > 3.2 && hip_lag > 0.65);
                let def_dist_rim =
                    libm::hypot(off_rim_xy.0 - db.pos_xy[0], off_rim_xy.1 - db.pos_xy[1]);
                let delta_ms =
                    (((def_dist_rim - dist_rim) / 5.5) * 1000.0).clamp(-5000.0, 5000.0) as i16;
                (hip_lag, overshoot, delta_ms)
            } else {
                (0.0, false, 0)
            }
        } else {
            let target_xy = if let Some(ds_idx) = nearest_opp_slot {
                h.belief.actors[ds_idx].pos_xy
            } else {
                h.belief.ball.pos_xy
            };
            let desired_yaw = libm::atan2(target_xy[1] - my_xy[1], target_xy[0] - my_xy[0]);
            let hip_lag = wrap_angle_abs(my_yaw, desired_yaw);
            let my_spd = libm::hypot(my_vel[0], my_vel[1]);
            let overshoot = (h.belief.actors[slot].action_cue == PlayerActionState::Closeout as u8
                && my_spd > 2.6)
                || (my_spd > 3.2 && hip_lag > 0.65);
            (hip_lag, overshoot, 0)
        };

        let openness_m = if is_offense {
            nearest_opp
        } else {
            let my_off_pos =
                usize::from(self.state.defense_plans[def_idx].matchups()[slot % 5]).min(4);
            let my_off_b = h.belief.actors[off_idx * 5 + my_off_pos];
            if my_off_b.active {
                libm::hypot(my_off_b.pos_xy[0] - my_xy[0], my_off_b.pos_xy[1] - my_xy[1])
            } else {
                nearest_opp
            }
        };

        let ball_holder_slot = self.state.ball.owner_slot.unwrap_or(0xFF);
        let ball_holder_roster_idx = if ball_holder_slot < 10 {
            self.state.team_states[usize::from(ball_holder_slot) / 5].active_lineup_slots
                [usize::from(ball_holder_slot) % 5]
        } else if is_handler {
            roster
        } else {
            ROSTER_IDX_NONE
        };

        let play_concept = self.active_tactical_action(off_idx).map_or_else(
            || "freelance".to_owned(),
            |action| action.name.as_str().to_owned(),
        );
        let planned_pnr_coverage = format!("{:?}", self.audit_defensive_coverage(def_idx));
        // 严格基于当前球员自身 WorldBelief 观测场上是否正在发生挡拆及其防守呈现，绝不偷读对手教练计划
        let handler_in_frontcourt_belief = has_handler && handler_xy[0] * off_attack_dir >= 0.0;
        let observed_pnr_coverage = if !handler_in_frontcourt_belief
            || pnr_screen_angle_quality <= 0.05
        {
            "None".to_string()
        } else {
            let scr_xy_opt = (0..5).find_map(|op| {
                let os = off_idx * 5 + op;
                let ob = h.belief.actors[os];
                if os != handler_slot_idx
                    && ob.active
                    && ob.action_cue == PlayerActionState::SetScreen as u8
                    && libm::hypot(ob.pos_xy[0] - handler_xy[0], ob.pos_xy[1] - handler_xy[1])
                        <= 3.2
                {
                    Some(ob.pos_xy)
                } else {
                    None
                }
            });
            let off_rim_xy = self.geom.rim_xy(off_attack_dir);
            let scr_rim_opt =
                scr_xy_opt.map(|sxy| libm::hypot(off_rim_xy.0 - sxy[0], off_rim_xy.1 - sxy[1]));
            let mut switch_call_seen = false;
            let mut primary_def_pos: Option<usize> = None;
            let mut primary_def_d = 99.0_f64;
            let mut def_dh = [99.0_f64; 5];
            for (d_pos, dh_out) in def_dh.iter_mut().enumerate() {
                let db = h.belief.actors[def_idx * 5 + d_pos];
                if !db.active {
                    continue;
                }
                if db.signal_cue == PublicCue::SwitchCall as u8 {
                    switch_call_seen = true;
                }
                if has_handler {
                    let dh =
                        libm::hypot(db.pos_xy[0] - handler_xy[0], db.pos_xy[1] - handler_xy[1]);
                    *dh_out = dh;
                    if dh < primary_def_d {
                        primary_def_d = dh;
                        primary_def_pos = Some(d_pos);
                    }
                }
            }
            let mut near_handler_defs = 0u8;
            for (d_pos, &dh) in def_dh.iter().enumerate() {
                if dh > 1.78 {
                    continue;
                }
                let db = h.belief.actors[def_idx * 5 + d_pos];
                let is_sagging_behind_screen = Some(d_pos) != primary_def_pos
                    && dh > 1.38
                    && match (scr_xy_opt, scr_rim_opt) {
                        (Some(sxy), Some(scr_rim)) => {
                            let d_scr = libm::hypot(db.pos_xy[0] - sxy[0], db.pos_xy[1] - sxy[1]);
                            let d_rim = libm::hypot(
                                off_rim_xy.0 - db.pos_xy[0],
                                off_rim_xy.1 - db.pos_xy[1],
                            );
                            d_scr + 0.15 < dh || d_rim + 0.65 < scr_rim
                        }
                        _ => false,
                    };
                if !is_sagging_behind_screen {
                    near_handler_defs = near_handler_defs.saturating_add(1);
                }
            }
            if near_handler_defs >= 2 {
                "Blitz".to_string()
            } else if switch_call_seen {
                "Switch".to_string()
            } else if paint_rim_protectors >= 1 {
                "Drop".to_string()
            } else {
                "Show".to_string()
            }
        };

        DiagnosticPerceptionStage {
            ball_holder_roster_idx,
            ball_holder_slot,
            ball_pos_m: h.belief.ball.pos_xy,
            player_pos_m: my_xy,
            handler_speed_m_s: libm::hypot(my_vel[0], my_vel[1]),
            handler_yaw_rad: my_yaw,
            dist_to_rim_m: dist_rim,
            nearest_def_roster_idx: nearest_opp_r,
            nearest_def_dist_m: nearest_opp,
            second_def_dist_m: second_opp,
            shot_clock_ds: self.state.shot_clock_ds,
            game_clock_ds: self.state.game_clock_ds,
            quarter: self.state.quarter,
            in_backcourt_phase: !self.state.ball_in_frontcourt,
            pre_catch_scanned: h.belief.ball.visible && h.belief.ball.staleness_ticks == 0,
            drive_delta_t_ms,
            contest_at_release_cm: (nearest_opp * 100.0).clamp(0.0, 65000.0) as u16,
            shot_window_clear: is_offense && nearest_opp > 1.65 && rim_corridor_protectors == 0,
            defender_closeout_overshoot,
            observed_pnr_coverage,
            planned_pnr_coverage,
            resolved_pnr_coverage: if !is_offense && pnr_screen_angle_quality > 0.05 && has_handler
            {
                let h_pos = handler_slot_idx % 5;
                let h_r = self.state.team_states[off_idx].active_lineup_slots[h_pos];
                let scr_opt = (0..5).find(|&op| {
                    let os = off_idx * 5 + op;
                    os != handler_slot_idx
                        && h.belief.actors[os].active
                        && h.belief.actors[os].action_cue == PlayerActionState::SetScreen as u8
                });
                scr_opt.and_then(|s_pos| {
                    let s_r = self.state.team_states[off_idx].active_lineup_slots[s_pos];
                    let bm = self.state.defense_plans[def_idx].matchups();
                    let hd_pos = (0..5).find(|&dp| usize::from(bm[dp]).min(4) == h_pos)?;
                    let sd_pos = (0..5).find(|&dp| usize::from(bm[dp]).min(4) == s_pos)?;
                    let hd_r = self.state.team_states[def_idx].active_lineup_slots[hd_pos];
                    let sd_r = self.state.team_states[def_idx].active_lineup_slots[sd_pos];
                    if h_r != ROSTER_IDX_NONE
                        && s_r != ROSTER_IDX_NONE
                        && hd_r != ROSTER_IDX_NONE
                        && sd_r != ROSTER_IDX_NONE
                    {
                        let (cov, _, _) =
                            self.resolve_live_pnr_coverage(def_idx, off_idx, h_r, s_r, hd_r, sd_r);
                        Some(format!("{cov:?}"))
                    } else {
                        None
                    }
                })
            } else {
                None
            },
            pnr_screen_angle_quality,
            pnr_roller_advantage_cm,
            help_pull_count: paint_rim_protectors,
            advantage_pass_target_open_cm,
            extra_pass_window: advantage_pass_target_open_cm >= 240,
            team_identity_profile: play_concept.clone(),
            clutch_hierarchy_active: self.coach_intents[team_idx].star_usage_bias > 0.65,
            rim_corridor_protectors,
            paint_rim_protectors,
            nearest_rim_protector_dist_m,
            shell_role,
            play_concept,
            defender_hip_lag_rad,
            openness_m,
            on_ball_advantage: adv.on_ball_advantage,
            rim_protection_index: adv.rim_protection_index,
            help_rotation_gap: adv.help_rotation_gap,
            clock_urgency: adv.clock_urgency,
            def_set_index: adv.def_set_index,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_l3_diagnostic_cooldown(
        &mut self,
        slot: usize,
        roster: u8,
        team_idx: usize,
        off_idx: usize,
        def_idx: usize,
        is_offense: bool,
    ) {
        let perception = self
            .build_perception_stage(slot, roster, team_idx, off_idx, def_idx, is_offense, false);
        let h = self.player_harnesses[slot];
        let p = &self.state.players[usize::from(roster)];
        let snap = &self.teams[team_idx].players[usize::from(roster) % 15];
        let active_str = h.intent.kind.as_str().to_string();
        let cooldown_remaining = h
            .next_decision_tick
            .saturating_sub(self.state.sim_tick)
            .max(u32::from(
                h.intent.commit_ticks.saturating_sub(h.intent.elapsed_ticks),
            ));
        let role = if is_offense && self.state.ball.owner_slot == Some(slot as u8) {
            "on_ball"
        } else if is_offense {
            "off_ball"
        } else {
            "defense"
        }
        .to_string();

        let rec = DecisionDiagnosticRecord {
            tick: self.state.sim_tick,
            possession_id: self.state.possession_id,
            team_side: team_idx as u8,
            player_slot: slot as u8,
            player_roster_idx: roster,
            player_name: snap.display_name.clone(),
            role,
            perception,
            opportunity: DiagnosticOpportunityStage {
                mode: "l3_cooldown_skip".to_string(),
                legal_count: 0,
                top_candidates: Vec::new(),
            },
            decision: DiagnosticDecisionStage {
                chosen_action: Some(active_str.clone()),
                window_state: "cooldown".to_string(),
                source: "cooldown_hold".to_string(),
                feet_set_ticks: p.feet_set_ticks,
                cadence_ticks: cooldown_remaining.min(u32::from(u8::MAX)) as u8,
                next_eval_tick: h.next_decision_tick,
                cooldown_remaining_ticks: cooldown_remaining,
                active_intent: active_str.clone(),
                commit_ticks: u16::from(h.intent.commit_ticks),
                elapsed_ticks: u16::from(h.intent.elapsed_ticks),
            },
            intent: DiagnosticIntentStage {
                active_play_id: self.active_action_name(team_idx).as_str().to_string(),
                play_phase_idx: self.state.play_phase_idx[team_idx],
                play_status: "Cooldown".to_string(),
                action_state: format!("{:?}", p.action_state),
                action_timer_ds: p.action_timer_ds,
                hold_active: h.intent.kind == IntentKind::Hold
                    || h.intent.kind == IntentKind::HoldSpace,
                follow_play_active: false,
                switch_iso_active: h.intent.kind == IntentKind::SwitchAssign,
                transition_reason: "cooldown_hold".to_string(),
                intent_interrupt_reason: None,
                pump_fake_active: p.pump_fake_ticks > 0,
            },
            execution: DiagnosticExecutionStage {
                applied_action: Some(active_str),
                veto_reason: None,
            },
        };
        if let Some(probe) = self.diagnostic_probe.as_mut() {
            probe.push(rec);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_l3_diagnostic(
        &mut self,
        slot: usize,
        roster: u8,
        team_idx: usize,
        off_idx: usize,
        def_idx: usize,
        is_offense: bool,
        is_handler: bool,
        cadence_ticks: u8,
        used_custom: bool,
        affordances: &AffordanceSet,
        chosen_idx: usize,
    ) {
        let perception = self.build_perception_stage(
            slot, roster, team_idx, off_idx, def_idx, is_offense, is_handler,
        );
        let h = self.player_harnesses[slot];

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
                expected_value: a.expected_value,
                spacing_value: a.spacing_value,
                coach_alignment: a.coach_alignment,
                risk_cost: a.risk_cost,
                target_slot: if a.target_slot < 10 {
                    Some(a.target_slot)
                } else {
                    None
                },
                target_xy: Some(a.target_xy),
            })
            .collect();
        scored.sort_by(|a, b| b.score.total_cmp(&a.score));
        scored.truncate(max_cands);

        let chosen = affordances.items[chosen_idx];
        let p = &self.state.players[usize::from(roster)];
        let snap = &self.teams[team_idx].players[usize::from(roster) % 15];
        let chosen_str = chosen.kind.as_str().to_string();
        let role = if is_handler {
            "on_ball"
        } else if is_offense {
            "off_ball"
        } else {
            "defense"
        }
        .to_string();

        let rec = DecisionDiagnosticRecord {
            tick: self.state.sim_tick,
            possession_id: self.state.possession_id,
            team_side: team_idx as u8,
            player_slot: slot as u8,
            player_roster_idx: roster,
            player_name: snap.display_name.clone(),
            role,
            perception,
            opportunity: DiagnosticOpportunityStage {
                mode: "l3_affordance_utility".to_string(),
                legal_count: affordances.len,
                top_candidates: scored,
            },
            decision: DiagnosticDecisionStage {
                chosen_action: Some(chosen_str.clone()),
                window_state: "open".to_string(),
                source: if used_custom {
                    "decision_router".to_string()
                } else {
                    "l3_utility_fast_path".to_string()
                },
                feet_set_ticks: p.feet_set_ticks,
                cadence_ticks,
                next_eval_tick: h.next_decision_tick,
                cooldown_remaining_ticks: 0,
                active_intent: h.intent.kind.as_str().to_string(),
                commit_ticks: u16::from(h.intent.commit_ticks),
                elapsed_ticks: u16::from(h.intent.elapsed_ticks),
            },
            intent: DiagnosticIntentStage {
                active_play_id: self.active_action_name(team_idx).as_str().to_string(),
                play_phase_idx: self.state.play_phase_idx[team_idx],
                play_status: self.intent.play_status[team_idx].as_str().to_string(),
                action_state: format!("{:?}", p.action_state),
                action_timer_ds: p.action_timer_ds,
                hold_active: chosen.kind == IntentKind::Hold
                    || chosen.kind == IntentKind::HoldSpace,
                follow_play_active: self.state.play_phase_idx[team_idx] != 0
                    || self
                        .tactical_context(
                            team_idx,
                            if self.state.quarter >= 4 && self.state.game_clock_ds <= 1800 {
                                crate::tactical_ir::GameSituation::Clutch
                            } else {
                                crate::tactical_ir::GameSituation::RegularHalfcourt
                            },
                        )
                        .is_some_and(|context| context.action_id != 0),
                switch_iso_active: chosen.kind == IntentKind::SwitchAssign,
                transition_reason: chosen_str.clone(),
                intent_interrupt_reason: None,
                pump_fake_active: p.pump_fake_ticks > 0,
            },
            execution: DiagnosticExecutionStage {
                applied_action: Some(chosen_str),
                veto_reason: None,
            },
        };
        if let Some(probe) = self.diagnostic_probe.as_mut() {
            probe.push(rec);
        }
    }
}
