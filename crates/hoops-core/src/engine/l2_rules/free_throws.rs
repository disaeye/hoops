//! L2 罚球执行、抢板占位进线违例判定与罚球轮次流转。

use crate::config_ir::AttrIdx;
use crate::engine::SimulationEngine;
use crate::execution_hooks;
use crate::model::GRAVITY_M_S2;
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::canonical_actor_id;
use crate::rules::{compute_shot_clock_reset, ShotClockScenario};
use crate::{enums::*, events::*, state::*};

pub(in crate::engine) fn free_throw_lane_positions_active(
    is_technical_or_flagrant: bool,
    series_has_live_rebound_outcome: bool,
    another_ft_set_follows: bool,
) -> bool {
    // Under NBA Rule 9 and FIBA Arts. 43.2.4-43.2.6, positions are occupied throughout
    // a normal live-rebound FT series. Clear them when the penalty resumes with an inbound,
    // the shooter is technical/flagrant, or another queued FT set follows before live play.
    !is_technical_or_flagrant && series_has_live_rebound_outcome && !another_ft_set_follows
}

/// Shared deterministic free-throw offense formation target (used by WalkToLine, Prep, and Retry).
fn free_throw_offense_slot_xy(
    rim_xy: (f64, f64),
    ft_x: f64,
    attack_dir: f64,
    lane_slot_y: f64,
    lane_positions_active: bool,
    is_shooter: bool,
    off_lane_slot: usize,
) -> (f64, f64) {
    if is_shooter {
        return (ft_x, 0.0);
    }
    if lane_positions_active {
        match off_lane_slot {
            1 => (rim_xy.0 - attack_dir * 2.25, lane_slot_y),
            2 => (rim_xy.0 - attack_dir * 2.25, -lane_slot_y),
            3 => (ft_x - attack_dir * 2.6, -3.5),
            _ => (ft_x - attack_dir * 2.6, 3.5),
        }
    } else {
        match off_lane_slot {
            1 => (ft_x - attack_dir * 4.5, -5.8),
            2 => (ft_x - attack_dir * 4.5, 5.8),
            3 => (ft_x - attack_dir * 4.5, -6.8),
            _ => (ft_x - attack_dir * 4.5, 6.8),
        }
    }
}

/// Shared deterministic free-throw defense formation target (used by WalkToLine, Prep, and Retry).
/// Guarantees >= 1.0m longitudinal clearance along the lane so defenders never overlap.
fn free_throw_defense_slot_xy(
    rim_xy: (f64, f64),
    ft_x: f64,
    attack_dir: f64,
    lane_slot_y: f64,
    lane_positions_active: bool,
    formation_slot: usize,
) -> (f64, f64) {
    if lane_positions_active {
        match formation_slot {
            4 => (rim_xy.0 - attack_dir * 1.15, lane_slot_y),
            3 => (rim_xy.0 - attack_dir * 1.15, -lane_slot_y),
            2 => (rim_xy.0 - attack_dir * 3.35, lane_slot_y),
            1 => (ft_x - attack_dir * 3.2, -2.7),
            _ => (ft_x - attack_dir * 3.2, 0.0),
        }
    } else {
        let clearance_x = ft_x - attack_dir * 7.5;
        match formation_slot {
            0 => (clearance_x, -6.8),
            1 => (clearance_x, -5.3),
            2 => (clearance_x, -3.8),
            3 => (clearance_x, 3.8),
            _ => (clearance_x, 5.3),
        }
    }
}

impl SimulationEngine {
    /// 罚球站位与进线违例检测：返回 `[进攻方, 防守方]` 首个违例球员。
    /// 规则依据：NBA Rule 9 §I-b/§I-d（罚球人越线、非占位者提前进线、占位过多、双违跳球）与
    /// FIBA Art 43.2.3–43.2.6（罚球人越线、抢板位球员提前进入限制区、非抢板位球员须留在罚球线延长线与三分线之后）。
    /// `lane_spaces_in_use` 为真时占位抢板槽位生效；否则所有非罚球人必须退到罚球线延长线与三分线之后。
    fn fiba_free_throw_non_lane_flight_violations(
        &self,
        shooter_team_idx: usize,
        shooter_roster_idx: u8,
        attack_dir: f64,
        lane_spaces_in_use: bool,
    ) -> u8 {
        let ft_line_x = self.geom.half_length_m - self.geom.paint_length_m;
        let mut mask = 0u8;
        for team_idx in [shooter_team_idx, 1 - shooter_team_idx] {
            let team_role = usize::from(team_idx != shooter_team_idx);
            for &roster in &self.state.team_states[team_idx].active_lineup_slots {
                if roster == ROSTER_IDX_NONE || roster == shooter_roster_idx {
                    continue;
                }
                let player = &self.state.players[usize::from(roster)];
                // Occupants of rebound spaces may leave them at release; FIBA 43.2.5
                // still keeps all other players behind both reference lines until the FT ends.
                if lane_spaces_in_use && player.action_state == PlayerActionState::BoxOut {
                    continue;
                }
                let behind_ft_line = player.x_m * attack_dir < ft_line_x;
                let behind_three_point = self
                    .geom
                    .is_three_pointer(player.x_m, player.y_m, attack_dir);
                if !(behind_ft_line && behind_three_point) {
                    mask |= if team_role == 0 { 2 } else { 4 };
                }
            }
        }
        mask
    }

    fn free_throw_lane_offenders(
        &self,
        shooter_team_idx: usize,
        shooter_roster_idx: u8,
        attack_dir: f64,
        lane_spaces_in_use: bool,
    ) -> [Option<u8>; 2] {
        let def_team_idx = 1 - shooter_team_idx;
        let ft_line_x = self.geom.half_length_m - self.geom.paint_length_m;
        let lane_side_limit = self.geom.paint_width_m * 0.5 + 0.95;
        let mut offenders = [None, None];
        let mut lane_counts = [0u8; 2];
        for team_idx in [shooter_team_idx, def_team_idx] {
            let team_role = usize::from(team_idx != shooter_team_idx);
            let allowed_lane_players = if team_role == 0 { 2 } else { 3 };
            for &roster in &self.state.team_states[team_idx].active_lineup_slots {
                if roster == ROSTER_IDX_NONE || roster == shooter_roster_idx {
                    continue;
                }
                let player = &self.state.players[usize::from(roster)];
                let occupies_lane_space =
                    lane_spaces_in_use && player.action_state == PlayerActionState::BoxOut;
                // 占位合法性只看站位是否在槽位带内，不用身体半径（ISS-011）。
                let valid_lane_space = occupies_lane_space
                    && self
                        .geom
                        .lane_space_contains(player.x_m, player.y_m, attack_dir)
                    && libm::fabs(player.y_m) <= lane_side_limit;
                if occupies_lane_space && !valid_lane_space {
                    // 占位球员提前离开槽位或站位越出限制区。
                    if offenders[team_role].is_none() {
                        offenders[team_role] = Some(roster);
                    }
                    continue;
                }
                if occupies_lane_space {
                    lane_counts[team_role] = lane_counts[team_role].saturating_add(1);
                    if lane_counts[team_role] > allowed_lane_players
                        && offenders[team_role].is_none()
                    {
                        // 占位人数超出该队可占槽位数。
                        offenders[team_role] = Some(roster);
                    }
                    continue;
                }
                // 非占位球员必须留在罚球线延长线之后且三分线之外，否则为提前进线违例。
                let behind_ft_line = player.x_m * attack_dir < ft_line_x;
                let behind_three_point = self
                    .geom
                    .is_three_pointer(player.x_m, player.y_m, attack_dir);
                if !(behind_ft_line && behind_three_point) && offenders[team_role].is_none() {
                    offenders[team_role] = Some(roster);
                }
            }
        }
        offenders
    }

    pub(in crate::engine) fn step_free_throws(&mut self) -> Result<(), RngBudgetExceeded> {
        self.step_player_vertical_kinematics();
        let top = match self.state.ft_series_queue.top_mut() {
            Some(t) => *t,
            None => {
                self.state.game_phase = GamePhase::LiveBall;
                return Ok(());
            }
        };
        let shooter_idx = top.shooter_roster_idx;
        let team_idx = if (shooter_idx as usize) < 15 { 0 } else { 1 };
        let def_idx = 1 - team_idx;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, team_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let ft_x = attack_dir * (self.geom.half_length_m - self.geom.paint_length_m - 0.15);
        let fiba_rules = self.ruleset.fouls.goaltend_mode == 1;
        let another_ft_set_follows = usize::from(self.state.ft_series_queue.len) > 1;
        let series_has_live_rebound_outcome =
            matches!(top.on_complete, PostFtOutcome::LiveReboundOnLastMiss);
        let live_lane = top.shots_remaining == 1
            && series_has_live_rebound_outcome
            && !top.is_technical_or_flagrant
            && !another_ft_set_follows;
        let lane_positions_active = free_throw_lane_positions_active(
            top.is_technical_or_flagrant,
            series_has_live_rebound_outcome,
            another_ft_set_follows,
        );
        let shooter_side = if team_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let shooter_slot = self.state.team_states[team_idx]
            .active_lineup_slots
            .iter()
            .position(|&r| r == shooter_idx)
            .map(|p| (team_idx * 5 + p) as u8);

        // Stage 20 (WalkToLine): 球员从当前位置（或暂停替补席）平滑走到罚球线与油漆区两侧站位
        if self.state.ft_sub_stage == 20 {
            if self.state.ft_stage_ticks == 0 {
                self.reset_active_player_transient_states();
                self.state.ball.rim_touched_this_shot = false;
                self.state.ball.backboard_contact_this_shot = BackboardContact::None;
            }
            let nav_b = self.geom.inbounds_nav_bounds(0.75);
            let lane_slot_y = self.geom.free_throw_lane_slot_y();
            let mut targets = [(0.0_f64, 0.0_f64); 10];
            let face_targets = [rim_xy; 10];

            let off_lineup = self.state.team_states[team_idx].active_lineup_slots;
            let mut off_lane_slot = 0usize;
            for (p_pos, &r) in off_lineup.iter().enumerate() {
                if r == ROSTER_IDX_NONE {
                    continue;
                }
                let is_shooter = r == shooter_idx;
                if !is_shooter {
                    off_lane_slot += 1;
                }
                let (raw_tx, raw_ty) = free_throw_offense_slot_xy(
                    rim_xy,
                    ft_x,
                    attack_dir,
                    lane_slot_y,
                    lane_positions_active,
                    is_shooter,
                    off_lane_slot,
                );
                targets[team_idx * 5 + p_pos] = nav_b.clamp(raw_tx, raw_ty);
            }

            let def_lineup = self.state.team_states[def_idx].active_lineup_slots;
            for (p_pos, &dr) in def_lineup.iter().enumerate() {
                if dr == ROSTER_IDX_NONE {
                    continue;
                }
                let (raw_tx, raw_ty) = free_throw_defense_slot_xy(
                    rim_xy,
                    ft_x,
                    attack_dir,
                    lane_slot_y,
                    lane_positions_active,
                    p_pos,
                );
                targets[def_idx * 5 + p_pos] = nav_b.clamp(raw_tx, raw_ty);
            }

            self.state.ft_stage_ticks = self.state.ft_stage_ticks.saturating_add(1);
            let arrived = self.step_deadball_walk_kinematics(targets, face_targets, 3.8, false);
            self.state.ball.ball_state = BallState::Dead;
            self.state.ball.owner_slot = None;
            let ball_arrived =
                self.advance_dead_ball_transfer([ft_x + attack_dir * 0.25, 0.0, 1.15], 0.95);
            if (arrived && ball_arrived) || self.state.ft_stage_ticks >= 52 {
                self.state.ft_sub_stage = 0;
                self.state.ft_stage_ticks = 0;
            }
            return Ok(());
        }

        // Stage 0 (Prep, 5 ticks = 0.5s): Line up (live rebound lane vs cleared tech/non-last FT), bounce routine, release
        if self.state.ft_sub_stage == 0 || self.state.ft_sub_stage == 3 {
            let retrying_free_throw = self.state.ft_sub_stage == 3;
            if self.state.ft_stage_ticks == 0 {
                self.reset_active_player_transient_states();
                self.state.ball.rim_touched_this_shot = false;
                self.state.ball.backboard_contact_this_shot = BackboardContact::None;
                let nav_b = self.geom.inbounds_nav_bounds(0.75);
                let lane_slot_y = self.geom.free_throw_lane_slot_y();
                let lineup = self.state.team_states[team_idx].active_lineup_slots;
                let alignment = self.set_piece_alignment(
                    team_idx,
                    execution_hooks::AlignmentCue::FreeThrow,
                    lineup.map(|r| r == ROSTER_IDX_NONE || r == shooter_idx),
                );
                let mut off_lane_slot = 0usize;
                let off_lane_for_slot: [usize; 5] = core::array::from_fn(|slot| {
                    if lineup[slot] != ROSTER_IDX_NONE && lineup[slot] != shooter_idx {
                        off_lane_slot += 1;
                    }
                    off_lane_slot
                });
                for (p_pos, formation_slot) in alignment.into_iter().enumerate() {
                    let off_lane_slot = off_lane_for_slot[usize::from(formation_slot)];
                    let r = lineup[p_pos];
                    if r == ROSTER_IDX_NONE {
                        continue;
                    }
                    let (raw_tx, raw_ty) = free_throw_offense_slot_xy(
                        rim_xy,
                        ft_x,
                        attack_dir,
                        lane_slot_y,
                        lane_positions_active,
                        r == shooter_idx,
                        off_lane_slot,
                    );
                    let (tx, ty) = nav_b.clamp(raw_tx, raw_ty);
                    self.transient_target_xy[team_idx * 5 + p_pos] = (tx, ty);
                    let p = &mut self.state.players[r as usize];
                    p.x_m = tx;
                    p.y_m = ty;
                    p.vx_m_s = 0.0;
                    p.vy_m_s = 0.0;
                    p.facing_rad = libm::atan2(rim_xy.1 - ty, rim_xy.0 - tx);
                    p.action_state = if r == shooter_idx {
                        PlayerActionState::Dribble
                    } else if lane_positions_active && off_lane_slot <= 2 {
                        PlayerActionState::BoxOut
                    } else {
                        PlayerActionState::Idle
                    };
                    p.action_timer_ds = 0;
                }
                let lineup = self.state.team_states[def_idx].active_lineup_slots;
                let alignment = self.set_piece_alignment(
                    def_idx,
                    execution_hooks::AlignmentCue::FreeThrow,
                    lineup.map(|r| r == ROSTER_IDX_NONE),
                );
                for (p_pos, formation_slot) in alignment.into_iter().enumerate() {
                    let dr = lineup[p_pos];
                    if dr == ROSTER_IDX_NONE {
                        continue;
                    }
                    let (raw_tx, raw_ty) = free_throw_defense_slot_xy(
                        rim_xy,
                        ft_x,
                        attack_dir,
                        lane_slot_y,
                        lane_positions_active,
                        usize::from(formation_slot),
                    );
                    let (tx, ty) = nav_b.clamp(raw_tx, raw_ty);
                    self.transient_target_xy[def_idx * 5 + p_pos] = (tx, ty);
                    let dp = &mut self.state.players[dr as usize];
                    dp.x_m = tx;
                    dp.y_m = ty;
                    dp.vx_m_s = 0.0;
                    dp.vy_m_s = 0.0;
                    dp.facing_rad = libm::atan2(rim_xy.1 - ty, rim_xy.0 - tx);
                    dp.action_state = if lane_positions_active && formation_slot >= 2 {
                        PlayerActionState::BoxOut
                    } else {
                        PlayerActionState::Idle
                    };
                    dp.action_timer_ds = 0;
                }
                self.state.ball.last_passer_roster_idx = None;
            }

            self.state.ft_stage_ticks = self.state.ft_stage_ticks.saturating_add(1);
            self.state.ball.ball_state = BallState::Held;
            self.state.ball.owner_slot = shooter_slot;
            self.state.ball.position_m = [ft_x + attack_dir * 0.25, 0.0, 1.08];
            self.state.ball.velocity_m_s = [0.0, 0.0, 0.0];

            if (self.state.ft_stage_ticks as u16) >= self.ruleset.clocks.free_throw_timer_ds {
                self.trigger_turnover_stoppage(
                    RuleCode::VIO_FT_VIOLATION,
                    shooter_side,
                    shooter_idx,
                );
                return Ok(());
            }
            if self.state.ft_stage_ticks < 12 {
                // Realistic 2-bounce free-throw pre-shot routine (0.12m floor touch -> 1.05m waist)
                let bounce_z = match self.state.ft_stage_ticks {
                    2 | 6 => 0.58,
                    3 | 7 => 0.14,
                    4 | 8 => 0.65,
                    10 | 11 => 1.55,
                    _ => 1.08,
                };
                self.state.ball.position_m = [ft_x + attack_dir * 0.25, 0.0, bounce_z];
                return Ok(());
            }
            let shooter = &self.state.players[usize::from(shooter_idx)];
            let shooter_crossed_free_throw_line =
                shooter.x_m * attack_dir >= self.geom.half_length_m - self.geom.paint_length_m;
            let lane_offenders = self.free_throw_lane_offenders(
                team_idx,
                shooter_idx,
                attack_dir,
                lane_positions_active,
            );

            // Release FT on tick 12: sample outcome & launch dynamic flight_s (0.72..0.96s) parabolic arc toward rim
            let rank = (shooter_idx as usize) % 15;
            let ft_attr = self.teams[team_idx]
                .players
                .get(rank)
                .map_or(75, |p| p.attributes[AttrIdx::FreeThrow]);
            let fatigue_penalty = crate::rotation::player_fatigue(shooter, &self.tunables);
            let p_make = crate::resolve::compute_free_throw_make_prob(ft_attr, fatigue_penalty);
            let cid = canonical_actor_id(self.canonical_team_ids[team_idx], rank);
            let u = sample_u53_checked(
                self.philox_key,
                self.state.possession_id,
                self.state.possession_tick,
                &mut self.state.rng_sample_counters.0,
                cid,
                RngPurpose::ShotOutcome,
            )?;
            self.state.ft_pending_made = u < p_make;
            let height_m = if shooter_idx != ROSTER_IDX_NONE {
                self.teams[team_idx].players[usize::from(shooter_idx) % 15]
                    .physical
                    .height_cm
                    / 100.0
            } else {
                2.00
            };
            let z0 = (height_m * 1.13).clamp(2.05, 2.55);
            let ft_dist = libm::fabs(rim_xy.0 - (ft_x + attack_dir * 0.25));
            let flight_s = (0.44 + 0.10 * ft_dist - 0.06 * (z0 - 2.25)).clamp(0.72, 0.96);
            let miss_off = if self.state.ft_pending_made {
                0.0
            } else {
                -0.14
            };
            self.state.ball.position_m = [ft_x + attack_dir * 0.25, 0.0, z0];
            self.state.ball.velocity_m_s = [
                (rim_xy.0 + attack_dir * miss_off - self.state.ball.position_m[0]) / flight_s,
                0.0,
                (self.geom.rim_height_m - z0 + 0.5 * GRAVITY_M_S2 * flight_s * flight_s) / flight_s,
            ];
            self.state.ball.ball_state = BallState::ShotFlight;
            self.state.ball.owner_slot = None;
            if shooter_idx != ROSTER_IDX_NONE {
                let sp = &mut self.state.players[shooter_idx as usize];
                sp.action_state = PlayerActionState::ShootJumper;
                sp.action_timer_ds = 6;
            }
            // 罚球释放瞬间的违例编码：bit0 = 罚球人越线，bit1 = 队友站位违例，
            // bit2 = 防守方站位违例，bit3 = 本次为补罚重投。
            // Flight stages 4..=19 encode this attempt's 4-bit violation mask as `4 + mask`;
            // this preserves release-time evidence in the canonical checkpoint state.
            self.state.ft_sub_stage = 4
                + u8::from(shooter_crossed_free_throw_line)
                + 2 * u8::from(lane_offenders[0].is_some())
                + 4 * u8::from(lane_offenders[1].is_some())
                + 8 * u8::from(retrying_free_throw);
            self.state.ft_stage_ticks = 0;
            return Ok(());
        }

        // Stage 1 (Flight, 7 ticks = 0.7s): Ball travels cleanly along parabola to rim
        if (4..=19).contains(&self.state.ft_sub_stage) {
            let attempt_stage = self.state.ft_sub_stage;
            let mut attempt_mask = attempt_stage - 4;
            self.tick_player_action_timers();
            self.state.ft_stage_ticks = self.state.ft_stage_ticks.saturating_add(1);
            let ball_z_before_flight_tick = self.state.ball.position_m[2];
            self.advance_ball_in_air();
            let ball_z_after_flight_tick = self.state.ball.position_m[2];
            let ball_radial_to_rim = libm::hypot(
                self.state.ball.position_m[0] - rim_xy.0,
                self.state.ball.position_m[1] - rim_xy.1,
            );
            if ball_z_before_flight_tick >= self.geom.rim_height_m
                && ball_z_after_flight_tick <= self.geom.rim_height_m
                && ball_radial_to_rim <= crate::model::RIM_RADIUS_M + crate::model::BALL_RADIUS_M
            {
                self.state.ball.rim_touched_this_shot = true;
            }
            // Latch the shooter's line crossing on the first in-flight tick before the attempt
            // ends; only release-time evidence was sampled previously, which missed late violations.
            if self.state.ft_stage_ticks < 7
                && !self.state.ball.rim_touched_this_shot
                && self.state.ball.backboard_contact_this_shot == BackboardContact::None
            {
                let mut violation_mask = self.state.ft_sub_stage - 4;
                if self.state.players[usize::from(shooter_idx)].x_m * attack_dir
                    >= self.geom.half_length_m - self.geom.paint_length_m
                {
                    violation_mask |= 1;
                }
                // NBA lane-position violations are release-only; the shooter retains the
                // no-line-crossing restriction until the ball touches ring/backboard or ends.
                // FIBA Art. 43.2.5/43.2.6 keeps non-rebound players behind both lines for the
                // entire attempt; rebound-place occupants may move once the ball is released.
                if fiba_rules {
                    violation_mask |= self.fiba_free_throw_non_lane_flight_violations(
                        team_idx,
                        shooter_idx,
                        attack_dir,
                        lane_positions_active,
                    );
                }
                self.state.ft_sub_stage = 4 + violation_mask;
                attempt_mask = violation_mask;
            }
            if self.state.ft_stage_ticks < 7 {
                return Ok(());
            }

            // 罚球释放瞬间的违例位：bit0 = 罚球人越线，bit1 = 进攻方（队友）占位违例，
            // bit2 = 防守方占位违例，bit3 = 本次为补罚重投。
            let shooter_violation = attempt_mask & 1 != 0;
            let offense_violation_bit = attempt_mask & 2 != 0;
            let defense_violation_bit = attempt_mask & 4 != 0;
            let substitute_retry = attempt_mask & 8 != 0;
            // Shooter crossing is latched only while the ball remains live above the line.
            // 占位（抢板槽位 / 提前进线）违例：
            //   NBA Rule 9 §I-4 PENALTY 2 —— 仅当本次罚球仍可能进入活球（活末罚）时才成立；
            //   FIBA Art 43.2.4–43.2.6 / 43.3 —— 每次罚球均适用。
            let lane_rules_apply = fiba_rules || live_lane;
            let offense_violation = lane_rules_apply && offense_violation_bit;
            let defense_violation = lane_rules_apply && defense_violation_bit;
            // 双违（双方各违一次）：NBA §I-2.b / §I-4 PENALTY 1 → 中圈争球；
            // FIBA Art 43.3.3（仅末罚且未中）→ 争球局面（Art 12.4 交替拥有程序）。
            // Simultaneous violations alter possession only when this missed free throw can return
            // directly to live play. On an earlier FIBA attempt, a defensive violation still awards
            // a substitute free throw; lane violations do not create a last-shot jump-ball result.
            let double_violation =
                live_lane && (shooter_violation || offense_violation) && defense_violation;
            let simultaneous_nba_violation = !fiba_rules && double_violation;
            let attempt_successful = self.state.ft_pending_made;
            // 计分判定：
            //   NBA §I-2 罚球人越线不得得分；§I-4 PENALTY 1 队友占位违例（仍进活球时）亦不得得分。
            //   FIBA Art 43.3.1 罚球人违例不得得分；43.3.2 他人违例且命中则照算并忽略违例。
            let made = if fiba_rules {
                attempt_successful && !shooter_violation
            } else {
                attempt_successful && !shooter_violation && !offense_violation
            };
            let simultaneous_fiba_last_miss = fiba_rules && live_lane && double_violation && !made;
            // 正常裁决的罚球（包括罚球人越线、单方占位违例）计入 FTA；双方同时违例使本次罚球作废，
            // FIBA 命中时依据 Art. 43.3.2 忽略他人违例，仍计分并记 FTA。防守方单方未中重罚原罚已在上方以 bit0=0 写出。
            let attempt_counts_as_fta = !double_violation || (fiba_rules && made);
            let attempt_is_substitute_retry = substitute_retry;
            // 防守方违例且本次未中 → 补罚一次（NBA §I-4 PENALTY 1 / FIBA Art 43.3.3）；
            // 双违优先走争球程序，不补罚。
            let defensive_miss_retry =
                defense_violation && !attempt_successful && !double_violation;
            if defensive_miss_retry {
                let shot_number = top.total_shots.saturating_sub(top.shots_remaining) + 1;
                self.push_event(GameRecordEventPayload::FreeThrowResolved {
                    ft_seq_id: self.state.next_event_seq as u32,
                    shooter_roster_idx: shooter_idx,
                    team_side: team_idx as u8,
                    made: 0,
                    shot_number,
                    total_shots: top.total_shots,
                    is_technical_or_flagrant: if top.is_technical_or_flagrant { 1 } else { 0 },
                    post_ft_outcome_tag: 0,
                    ft_flags: 0,
                });
                self.state.ft_sub_stage = 3;
                self.state.ft_stage_ticks = 0;
                return Ok(());
            }
            if made {
                self.state.team_states[team_idx].score_on_court += 1;
                self.state.scoring_run_pts[team_idx] =
                    self.state.scoring_run_pts[team_idx].saturating_add(1);
                self.state.scoring_run_pts[def_idx] = 0;
                self.state.ball_fx_flags = 0x10;
                self.state.ball_fx_timer_ds = 5;
                self.state.ball.rim_touched_this_shot = false;
                self.state.ball.position_m = [rim_xy.0, rim_xy.1, self.geom.rim_height_m - 0.12];
                self.state.ball.velocity_m_s = [0.0, 0.0, -2.35];
                self.state.ball.ball_state = BallState::Loose;
            } else {
                self.state.ball_fx_flags = 0x01;
                self.state.ball_fx_timer_ds = 5;
                self.state.ball.rim_touched_this_shot = true;
                self.state.ball.position_m =
                    [rim_xy.0 - attack_dir * 0.25, 0.0, self.geom.rim_height_m];
                self.state.ball.velocity_m_s = [-attack_dir * 2.1, 0.2, 2.6];
                self.state.ball.ball_state = BallState::Loose;
            }

            let shot_number = top.total_shots.saturating_sub(top.shots_remaining) + 1;
            let mut queue_copy = self.state.ft_series_queue;
            let mut popped_on_complete = top.on_complete;
            let mut remaining_after = top.shots_remaining.saturating_sub(1);
            let mut fiba_arrow_inbound = false;
            if simultaneous_nba_violation {
                popped_on_complete = PostFtOutcome::ResumeJumpBall {
                    spot: JumpBallSpot::CenterCircle,
                };
                remaining_after = 0;
                queue_copy.clear();
            } else if simultaneous_fiba_last_miss {
                // FIBA Art 43.3.3 双队违例且末罚未中：争球局面（Art 12.4）由交替拥有程序处理，
                // 箭头方在罚球线延长线发球（Art 12.6.1 取违例最近处）。
                popped_on_complete = PostFtOutcome::RetainedInbound {
                    side: self.state.possession_arrow,
                    spot: InboundSpot::FreeThrowLineExtended,
                };
                remaining_after = 0;
                queue_copy.clear();
                fiba_arrow_inbound = true;
            } else if remaining_after == 0
                && (shooter_violation
                    || (!fiba_rules && offense_violation)
                    || (fiba_rules && offense_violation && !made))
                && (fiba_rules || live_lane)
            {
                popped_on_complete = PostFtOutcome::RetainedInbound {
                    side: shooter_side.opponent(),
                    spot: InboundSpot::FreeThrowLineExtended,
                };
            }
            if remaining_after == 0 {
                let _ = queue_copy.pop();
            } else if let Some(t) = queue_copy.top_mut() {
                t.shots_remaining = remaining_after;
            }
            self.state.ft_series_queue = queue_copy;

            let post_tag = if remaining_after > 0
                || matches!(popped_on_complete, PostFtOutcome::ResumeInterruptedFtSeries)
                || !self.state.ft_series_queue.is_empty()
            {
                0u8
            } else if self.state.game_clock_ds == 0 {
                4u8
            } else {
                match popped_on_complete {
                    PostFtOutcome::LiveReboundOnLastMiss => {
                        if made {
                            2
                        } else {
                            1
                        }
                    }
                    PostFtOutcome::RetainedInbound { side, .. } => {
                        if side == shooter_side {
                            3
                        } else {
                            2
                        }
                    }
                    PostFtOutcome::ResumeJumpBall { .. } => 5,
                    PostFtOutcome::ResumeInterruptedFtSeries => 0,
                }
            };

            let ft_seq_id = self.state.next_event_seq as u32;
            self.push_event(GameRecordEventPayload::FreeThrowResolved {
                ft_seq_id,
                shooter_roster_idx: shooter_idx,
                team_side: team_idx as u8,
                made: if made { 1 } else { 0 },
                shot_number,
                total_shots: top.total_shots,
                is_technical_or_flagrant: if top.is_technical_or_flagrant { 1 } else { 0 },
                post_ft_outcome_tag: post_tag,
                ft_flags: u8::from(attempt_counts_as_fta)
                    | (u8::from(attempt_is_substitute_retry) << 1),
            });

            // Last live FT miss immediately triggers ReboundScramble while ball bounces off rim!
            if !made
                && remaining_after == 0
                && self.state.ft_series_queue.is_empty()
                && self.state.game_clock_ds > 0
                && matches!(popped_on_complete, PostFtOutcome::LiveReboundOnLastMiss)
            {
                self.reset_possession_epoch();
                self.reset_substage_counters();
                self.state.game_phase = GamePhase::ReboundScramble;
                self.state.game_clock_running = false;
                self.state.shot_clock_running = false;
                self.state.shot_clock_ds = None;
                self.state.shot_clock_rem_10us = None;
                self.state.scramble_origin = Some(ScrambleOrigin::FromFreeThrowMiss {
                    prior_offense: shooter_side,
                });
                self.state.ball.ball_state = BallState::Loose;
                self.state.ball.owner_slot = None;
                return Ok(());
            }

            // Otherwise hold PostResolve briefly (0.3s) for visible net drop before next FT/inbound
            if remaining_after == 0
                && !matches!(popped_on_complete, PostFtOutcome::ResumeInterruptedFtSeries)
                && self.state.ft_series_queue.is_empty()
            {
                // Store final outcome tag implicitly by popping queue; re-push sentinel only if needed?
                // Even simpler: resolve non-live final makes/retained immediately after PostResolve?
                // Keep exact outcome handling cleanly by resolving series completion here for non-made/retained,
                // or run 3-tick net drop before next FT!
            }
            let series_still_active = !self.state.ft_series_queue.is_empty();
            if series_still_active {
                self.state.ft_sub_stage = 2;
                self.state.ft_stage_ticks = 0;
                return Ok(());
            }

            if self.state.game_clock_ds == 0 {
                self.reset_substage_counters();
                self.handle_period_expiration();
                return Ok(());
            }

            // Final FT complete (`made == true` or `RetainedInbound` or `ResumeJumpBall`)
            self.reset_possession_epoch();
            self.reset_substage_counters();
            match popped_on_complete {
                PostFtOutcome::LiveReboundOnLastMiss => {
                    let opp = shooter_side.opponent();
                    self.state.game_phase = GamePhase::InboundSetup;
                    let sc = compute_shot_clock_reset(
                        ShotClockScenario::TurnoverOpponentToOwnBackcourt,
                        self.state.shot_clock_ds,
                        self.state.game_clock_ds,
                        &self.ruleset,
                    );
                    self.state.inbound_context = Some(InboundContext {
                        side: opp,
                        spot: InboundSpot::BackcourtEndline,
                        sideline_side: CourtSideLine::TableSide,
                        allow_endline_run: true,
                        stop_clock_until_touch: self.state.quarter >= 4
                            && self.state.game_clock_ds <= 1200,
                        inbound_ball_at_disposal: false,
                        inbound_touched_court_player: false,
                        inbound_5s_timer_ds: 0,
                        original_spot: InboundSpot::BackcourtEndline,
                        pending_shot_clock_ds: sc,
                        is_period_start_arrow_inbound: false,
                        allow_both_sides_advance: false,
                        post_made_fg: false,
                        post_made_last_ft: true,
                    });
                }
                PostFtOutcome::RetainedInbound { side, spot } => {
                    let sc = self.state.shot_clock_ds;
                    self.state.game_phase = GamePhase::InboundSetup;
                    self.state.inbound_context = Some(InboundContext {
                        side,
                        spot,
                        sideline_side: CourtSideLine::OppositeTableSide,
                        allow_endline_run: false,
                        stop_clock_until_touch: true,
                        inbound_ball_at_disposal: false,
                        inbound_touched_court_player: false,
                        inbound_5s_timer_ds: 0,
                        original_spot: spot,
                        pending_shot_clock_ds: sc,
                        is_period_start_arrow_inbound: fiba_arrow_inbound,
                        allow_both_sides_advance: false,
                        post_made_fg: false,
                        post_made_last_ft: false,
                    });
                }
                PostFtOutcome::ResumeJumpBall { spot } => {
                    self.state.game_phase = GamePhase::JumpBall;
                    let defaults = [self.last_active_roster(0), self.last_active_roster(1)];
                    let jumpers = self.policy_jumpers(
                        defaults,
                        execution_hooks::SetPieceSelectionReason::PostFreeThrowTip,
                    );
                    self.state.jump_ball_context = Some(JumpBallContext {
                        spot,
                        jumpers,
                        toss_timer_ds: 5,
                        ball_tossed: false,
                        ball_tapped: false,
                        is_opening_tip: false,
                    });
                }
                PostFtOutcome::ResumeInterruptedFtSeries => {}
            }
            let _ = &mut popped_on_complete;
            return Ok(());
        }

        // Stage 2 (PostResolve): 2 ticks net drop, then smooth referee pass back to shooter
        self.tick_player_action_timers();
        self.state.ft_stage_ticks = self.state.ft_stage_ticks.saturating_add(1);
        if self.state.ft_stage_ticks <= 2 {
            self.advance_ball_with_floor();
        } else {
            self.state.ball.ball_state = BallState::Dead;
            self.state.ball.owner_slot = None;
            let arrived =
                self.advance_dead_ball_transfer([ft_x + attack_dir * 0.28, 0.0, 1.15], 0.95);
            if arrived || self.state.ft_stage_ticks >= 14 {
                self.state.ft_sub_stage = 0;
                self.state.ft_stage_ticks = 0;
            }
        }
        Ok(())
    }
}
