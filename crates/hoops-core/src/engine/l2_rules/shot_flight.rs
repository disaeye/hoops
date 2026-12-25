//! L2 投篮飞行裁决：封盖手部碰撞、干扰球、篮筐命中/打铁、得分与 24 秒违例。

use crate::engine::l1_physics::shot_hand::{
    reflect_ball_from_hand, shot_hand_contacts, shot_hand_state_at, ShotHandStart, ShotHandTrack,
};
/// Maximum 2PT rim distance (m) covered by L2 3D release hand-sweep block detection (L2/L3 SSOT).
pub(in crate::engine) const FLIGHT_BLOCK_SWEEP_MAX_RIM_DIST_M: f64 = 5.5;

/// Maximum horizontal distance (m) from ball for an in-flight defender contest jump trigger (L2/L3 SSOT).
pub(in crate::engine) const IN_FLIGHT_CONTEST_TRIGGER_DIST_M: f64 = 1.25;

/// L2/L3 SSOT in-flight 3D hand-sweep block probability estimate aligned with `step_live_ball_shot_flight`.
/// Covers the full `<= 5.5m` 2PT hand-sweep envelope (full strength inside 3.2m, smooth taper 3.2..5.5m).
#[inline]
pub(in crate::engine) fn estimate_flight_block_prob(
    dist_rim_m: f64,
    is_three: bool,
    c_geom: f64,
) -> f64 {
    if is_three || dist_rim_m > FLIGHT_BLOCK_SWEEP_MAX_RIM_DIST_M || c_geom <= 0.20 {
        return 0.0;
    }
    let dist_scale = if dist_rim_m <= 3.2 {
        1.0
    } else {
        ((FLIGHT_BLOCK_SWEEP_MAX_RIM_DIST_M - dist_rim_m)
            / (FLIGHT_BLOCK_SWEEP_MAX_RIM_DIST_M - 3.2))
            .clamp(0.0, 1.0)
            * 0.55
    };
    (((c_geom - 0.20) * 0.28).clamp(0.0, 0.24)) * dist_scale
}

use crate::engine::{referee_decision, SimulationEngine};
use crate::execution_hooks;
use crate::physics::shot::{ShotBasket, ShotTerminal};
use crate::physics::{evaluate_flight_touch, FlightTouchOutcome};
use crate::rng::RngBudgetExceeded;
use crate::rules::{
    advance_clocks_sub_ds, charge_team_timeout_with_mandatory_slots, compute_shot_clock_reset,
    set_clocks_exact_ds, ShotClockScenario,
};
use crate::{config_ir::*, enums::*, events::*, state::*};

pub(in crate::engine) fn should_call_shot_clock_violation_after_airball(
    ruleset: &RuleSet,
    shot_clock_expired: bool,
    rim_touched: bool,
    opponent_has_clear_control: bool,
) -> bool {
    shot_clock_expired
        && !rim_touched
        && (!ruleset.clocks.shot_clock_airball_defense_control_continues
            || !opponent_has_clear_control)
}

impl SimulationEngine {
    pub(in crate::engine) fn step_shot_in_flight(&mut self) -> Result<(), RngBudgetExceeded> {
        let mut sctx = match self.state.ball.shot_ctx.take() {
            Some(s) => s,
            None => {
                self.step_player_vertical_kinematics();
                self.state.game_phase = GamePhase::LiveBall;
                return Ok(());
            }
        };
        self.state.shot_stage_ticks = self.state.shot_stage_ticks.saturating_add(1);

        let shooter_team_idx = if (sctx.shooter_roster_idx as usize) < 15 {
            0
        } else {
            1
        };
        let attack_dir = crate::rules::attack_direction(self.state.quarter, shooter_team_idx);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let shooter_side = if shooter_team_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let shooter_slot = self.state.team_states[shooter_team_idx]
            .active_lineup_slots
            .iter()
            .position(|&r| r == sctx.shooter_roster_idx)
            .map_or((shooter_team_idx * 5) as u8, |p| {
                (shooter_team_idx * 5 + p) as u8
            });

        let basket = ShotBasket {
            rim_xy,
            rim_z: self.geom.rim_height_m,
            attack_dir,
        };
        let elapsed_ticks = self.state.sim_tick.saturating_sub(sctx.release_tick);
        let def_idx = 1 - shooter_team_idx;
        let mut start_hands: [Option<ShotHandStart>; 5] = [None; 5];
        if elapsed_ticks >= 2 && sctx.deferred_foul_call.is_none() {
            let ball_xy = (self.state.ball.position_m[0], self.state.ball.position_m[1]);
            // 防守阅读球飞行轨迹：仅在球未碰筐/未碰板且尚未高速下坠（vz >= -1.0）时发起新的飞行中起跳封盖，
            // 且站位处于篮筐正下方圆柱体内（< 0.72m）的地面防守人不再垂直起跳白送篮筐干扰违例。
            if libm::hypot(ball_xy.0 - rim_xy.0, ball_xy.1 - rim_xy.1) <= 2.6
                && !sctx.rim_touched
                && sctx.backboard_contact == BackboardContact::None
                && self.state.ball.velocity_m_s[2] >= -1.0
            {
                for roster in self.state.team_states[def_idx].active_lineup_slots {
                    if roster == ROSTER_IDX_NONE {
                        continue;
                    }
                    let player = &self.state.players[usize::from(roster)];
                    if player.z_m <= 0.01
                        && libm::hypot(player.x_m - rim_xy.0, player.y_m - rim_xy.1) >= 0.72
                        && libm::hypot(player.x_m - ball_xy.0, player.y_m - ball_xy.1)
                            <= IN_FLIGHT_CONTEST_TRIGGER_DIST_M
                        && self.choose_contest(def_idx, roster, execution_hooks::ShotCue::InFlight)
                    {
                        let player = &mut self.state.players[usize::from(roster)];
                        let rank = usize::from(roster).saturating_sub(def_idx * 15);
                        let vertical = f64::from(
                            self.teams[def_idx].players[rank].attributes[AttrIdx::Vertical],
                        );
                        player.vz_m_s =
                            crate::engine::l2_rules::shot_execution::defender_flight_block_takeoff(
                                vertical,
                            );
                        player.action_state = PlayerActionState::ContestJump;
                        player.action_timer_ds = 5;
                    }
                }
            }
        }
        // 手-球扫掠覆盖离手后的飞行：5.5m 内两分终结/近中投（含 ISS-004 5.0m 判例）在离手首拍建手轨以判定已腾空防守人的起跳封盖；
        // 三分与 >5.5m 远投在离手瞬间已由 L2 `p_blk_tov` 按物理概率裁决封盖，首拍（elapsed_ticks <= 1）不重复以静态手球体确定性硬截，
        // 且不与第 2 拍起的 InFlight 补防起跳窗口（elapsed_ticks >= 2）重叠。
        let ball_dist_rim_xy = libm::hypot(
            self.state.ball.position_m[0] - rim_xy.0,
            self.state.ball.position_m[1] - rim_xy.1,
        );
        let skip_perimeter_release_hand_sweep = elapsed_ticks <= 1
            && (sctx.shot_value == 3 || ball_dist_rim_xy > FLIGHT_BLOCK_SWEEP_MAX_RIM_DIST_M);
        if sctx.deferred_foul_call.is_none() && !skip_perimeter_release_hand_sweep {
            for (p_pos, start_hand) in start_hands.iter_mut().enumerate() {
                let roster = self.state.team_states[def_idx].active_lineup_slots[p_pos];
                if roster == ROSTER_IDX_NONE {
                    continue;
                }
                let rank = usize::from(roster).saturating_sub(def_idx * 15);
                let player = &self.state.players[usize::from(roster)];
                let facing = (libm::cos(player.facing_rad), libm::sin(player.facing_rad));
                *start_hand = Some((
                    (def_idx * 5 + p_pos) as u8,
                    roster,
                    [
                        player.x_m + 0.35 * facing.0,
                        player.y_m + 0.35 * facing.1,
                        self.teams[def_idx].players[rank].physical.standing_reach_cm / 100.0
                            + player.z_m,
                    ],
                    player.z_m,
                    player.vz_m_s,
                    player.facing_rad,
                    player.z_m > 0.05 || (elapsed_ticks >= 2 && player.vz_m_s > 0.05),
                ));
            }
        }
        // 投篮飞行期每拍驱动攻防全部 10 名球员运行 L3 认知闭环（更新 WorldBelief、重评冲板/卡位/退防并转译 MotorCommand）
        self.step_l3_cognition(shooter_team_idx, def_idx);
        self.step_player_vertical_kinematics();
        let reb_plans = self.plan_shot_or_rebound_motor_plans(shooter_team_idx, def_idx, true);
        self.step_shot_or_rebound_kinematics(&reb_plans)?;
        let mut hand_tracks: [Option<ShotHandTrack>; 5] = [None; 5];
        for (p_pos, start_hand) in start_hands.into_iter().enumerate() {
            let Some((
                slot,
                roster,
                start,
                player_z,
                player_vz,
                facing_start_rad,
                started_airborne,
            )) = start_hand
            else {
                continue;
            };
            let rank = usize::from(roster).saturating_sub(def_idx * 15);
            let player = &self.state.players[usize::from(roster)];
            let facing = (libm::cos(player.facing_rad), libm::sin(player.facing_rad));
            let standing_reach_m =
                self.teams[def_idx].players[rank].physical.standing_reach_cm / 100.0;
            let end = [
                player.x_m + 0.35 * facing.0,
                player.y_m + 0.35 * facing.1,
                standing_reach_m + player.z_m,
            ];
            hand_tracks[p_pos] = Some(ShotHandTrack {
                slot,
                roster,
                start,
                end,
                player_z,
                player_vz,
                standing_reach_m,
                facing_start_rad,
                facing_end_rad: player.facing_rad,
                airborne: started_airborne,
            });
        }
        let shooter_occlusion = {
            let sh_p = &self.state.players[usize::from(sctx.shooter_roster_idx)];
            let sh_rank =
                usize::from(sctx.shooter_roster_idx).saturating_sub(shooter_team_idx * 15);
            let sh_snap = &self.teams[shooter_team_idx].players[sh_rank];
            Some((
                [sh_p.x_m, sh_p.y_m],
                sh_snap.physical.collision_radius_m(),
                sh_snap.physical.height_cm * 0.01 + sh_p.z_m,
            ))
        };
        let mut flight_touch: Option<(u8, u8, FlightTouchOutcome, f64)> = None;
        let flight = basket.sweep(
            &mut self.state.ball.position_m,
            &mut self.state.ball.velocity_m_s,
            sctx.rim_touched,
            |segment| {
                let mut contacts = shot_hand_contacts(segment, &hand_tracks, shooter_occlusion);
                let mut first_legal_touch = None;
                for _ in 0..5 {
                    let mut earliest = None;
                    for (index, contact) in contacts.iter().enumerate() {
                        if let Some((time, slot, roster)) = contact {
                            if earliest.is_none_or(|(best, _, _, _)| *time < best) {
                                earliest = Some((*time, *slot, *roster, index));
                            }
                        }
                    }
                    let Some((time, slot, roster, index)) = earliest else {
                        break;
                    };
                    contacts[index] = None;
                    let (position, velocity) = segment.sample(time);
                    let outcome = evaluate_flight_touch(
                        self.ruleset.fouls.goaltend_mode,
                        false,
                        0,
                        None,
                        false,
                        false,
                        segment.rim_touched,
                        segment.board,
                        position,
                        velocity,
                        rim_xy,
                        self.geom.rim_height_m,
                        sctx.whistle_tick.is_some(),
                        self.state.game_clock_running
                            && self.state.game_clock_rem_10us
                                <= ((segment.start_s + time) * 100_000.0).round() as u32,
                        false,
                    );
                    if outcome != FlightTouchOutcome::LegalNoChange {
                        first_legal_touch = Some((time, slot, roster, outcome));
                        break;
                    }
                }
                if let Some((time, slot, roster, outcome)) = first_legal_touch {
                    flight_touch = Some((slot, roster, outcome, segment.start_s + time));
                    Some(time)
                } else {
                    None
                }
            },
        );
        if flight.board != BackboardContact::None {
            sctx.backboard_contact = flight.board;
            self.state.ball.backboard_contact_this_shot = flight.board;
            self.state.ball_fx_flags |= 0x02;
            self.state.ball_fx_timer_ds = 5;
        }
        if flight.rim_touched {
            sctx.rim_touched = true;
            self.state.ball.rim_touched_this_shot = true;
            self.state.ball_fx_flags |= 0x01;
            self.state.ball_fx_timer_ds = 5;
        }

        // Advance clocks unless deferred foul whistle already stopped clocks
        let mut gc_exp = false;
        let mut sc_exp = false;
        if sctx.whistle_tick.is_none() {
            let delta_tau = (flight.elapsed_s / 0.1).clamp(0.0, 1.0);
            let (_, g, s) = advance_clocks_sub_ds(&mut self.state, delta_tau);
            gc_exp = g;
            sc_exp = s;
        } else {
            self.state.game_clock_ticked_this_step = false;
        }

        self.state.shot_gc_expired_pending |= gc_exp;
        let shot_clock_expired_during_flight =
            sc_exp || (self.state.shot_clock_running && self.state.shot_clock_rem_10us == Some(0));

        if flight.terminal == ShotTerminal::Contact {
            let def_idx = 1 - shooter_team_idx;
            let (d_slot, dr, ft, contact_time_s) =
                flight_touch.expect("contact terminal requires a classified defender touch");
            match ft {
                FlightTouchOutcome::Blocked => {
                    self.reset_substage_counters();
                    let ev_seq = self.state.next_event_seq;
                    self.push_event(GameRecordEventPayload::ShotResolved {
                        shot_id: sctx.shot_id,
                        shooter_roster_idx: sctx.shooter_roster_idx,
                        scorer_team: 0xFF,
                        points_awarded: 0,
                        outcome_class: IntendedOutcomeClass::Blocked as u8,
                        rim_touched: 0,
                        backboard_contact: sctx.backboard_contact as u8,
                        is_blocked: 1,
                        blocker_roster_idx: dr,
                        is_goaltend: 0,
                        assist_roster_idx: 0xFF,
                        foul_on_shot: 0,
                        telemetry: ShotTelemetryPublic {
                            release_tick: sctx.release_tick,
                            release_game_clock_ds: sctx.release_game_clock_ds,
                            whistle_game_clock_ds: 0xFFFF,
                            whistle_tick: 0xFFFF_FFFF,
                            flight_resolved_tick: self.state.sim_tick,
                            basket_scored_tick: 0xFFFF_FFFF,
                        },
                    });
                    self.record_reviewable_event(ReviewableEventEntry {
                        event_seq: ev_seq,
                        tick: self.state.sim_tick,
                        quarter: self.state.quarter,
                        game_clock_ds: self.state.game_clock_ds,
                        points_awarded: 0,
                        original_rule_code: RuleCode::NONE as u16,
                        scorer_side: None,
                        shooter_roster_idx: Some(sctx.shooter_roster_idx),
                        assist_roster_idx: None,
                        blocker_roster_idx: Some(dr),
                        original_is_three_pointer: sctx.shot_value == 3,
                        original_fga_counted: true,
                        stoppage_occurred_since: false,
                        shot_clock_expired_before_release: !sctx.released_before_shot_clock_zero,
                        ground_truth_is_three_pointer: sctx.ground_truth_is_three_pointer,
                        ground_truth_oob_by_side: None,
                        ground_truth_goaltend_violation: false,
                        ground_truth_def_foul_after_motion_start: false,
                        official_not_reasonably_certain: false,
                    });
                    if shot_clock_expired_during_flight
                        && !self
                            .ruleset
                            .clocks
                            .shot_clock_airball_defense_control_continues
                    {
                        self.state.deferred_def_3s_violation = None;
                        self.trigger_shot_clock_violation();
                        return Ok(());
                    }
                    if let Some((defender, _)) = self.state.deferred_def_3s_violation.take() {
                        self.open_defensive_three_seconds(
                            shooter_side,
                            defender,
                            Some(sctx.shooter_roster_idx),
                        );
                        return Ok(());
                    }
                    self.state.ball.ball_state = BallState::Loose;
                    self.state.ball.owner_slot = None;
                    self.state.ball.last_touched_by_slot = Some(d_slot);
                    self.state.ball.last_passer_roster_idx = None;
                    let track = hand_tracks[usize::from(d_slot % 5)]
                        .expect("contacting defender must have a shot hand track");
                    let (hand_position, hand_velocity) = shot_hand_state_at(track, contact_time_s);
                    let normal =
                        core::array::from_fn(|i| self.state.ball.position_m[i] - hand_position[i]);
                    self.state.ball.velocity_m_s =
                        reflect_ball_from_hand(self.state.ball.velocity_m_s, hand_velocity, normal);
                    self.state.ball_fx_flags |= 0x04;
                    self.state.ball_fx_timer_ds = 5;
                    self.state.scramble_origin = Some(ScrambleOrigin::FromNoRimMissOrBlock {
                        prior_offense: shooter_side,
                    });
                    self.state.game_phase = GamePhase::ReboundScramble;
                    self.state.scramble_ticks = 0;
                    self.interrupt_harnesses_on_world_event(
                        crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED
                            | crate::engine::l3_cognition::harness::abort_flags::SHOT_RELEASED,
                    );
                    return Ok(());
                }
                FlightTouchOutcome::Goaltending
                | FlightTouchOutcome::BasketInterferenceDefenseScore { .. } => {
                    self.state.deferred_def_3s_violation = None;
                    let rule_code = if matches!(ft, FlightTouchOutcome::Goaltending) {
                        RuleCode::VIO_GOALTEND
                    } else {
                        RuleCode::VIO_BASKET_INTERFERENCE
                    };
                    let points = sctx.shot_value;
                    let def_side = shooter_side.opponent();
                    self.reset_substage_counters();
                    self.state.team_states[shooter_team_idx].score_on_court += points as u16;
                    self.state.scoring_run_pts[shooter_team_idx] =
                        self.state.scoring_run_pts[shooter_team_idx].saturating_add(points);
                    self.state.scoring_run_pts[def_idx] = 0;
                    self.record_defense_possession_outcome(def_idx, shooter_team_idx, points);
                    self.record_shot_outcome_in_memory(
                        shooter_team_idx,
                        sctx.shooter_roster_idx,
                        sctx.shot_value >= 3,
                        true,
                    );
                    self.state.ball.position_m =
                        [rim_xy.0, rim_xy.1, self.geom.rim_height_m - 0.12];
                    self.state.ball.velocity_m_s = [0.0, 0.0, -2.35];
                    self.state.ball.ball_state = BallState::Loose;
                    self.state.ball_fx_flags |= 0x08 | 0x10;
                    self.state.ball_fx_timer_ds = 6;
                    self.push_event(GameRecordEventPayload::ViolationTriggered {
                        offender_roster_idx: dr,
                        team_side: def_side as u8,
                        rule_code: rule_code as u16,
                        footwork: self.footwork_telemetry_for(dr),
                    });
                    let ev_seq = self.state.next_event_seq;
                    self.push_event(GameRecordEventPayload::ShotResolved {
                        shot_id: sctx.shot_id,
                        shooter_roster_idx: sctx.shooter_roster_idx,
                        scorer_team: shooter_team_idx as u8,
                        points_awarded: points,
                        outcome_class: IntendedOutcomeClass::Goaltended as u8,
                        rim_touched: if sctx.rim_touched { 1 } else { 0 },
                        backboard_contact: sctx.backboard_contact as u8,
                        is_blocked: 0,
                        blocker_roster_idx: dr,
                        is_goaltend: 1,
                        assist_roster_idx: sctx.assist_roster_idx.unwrap_or(0xFF),
                        foul_on_shot: 0,
                        telemetry: ShotTelemetryPublic {
                            release_tick: sctx.release_tick,
                            release_game_clock_ds: sctx.release_game_clock_ds,
                            whistle_game_clock_ds: self.state.game_clock_ds,
                            whistle_tick: self.state.sim_tick,
                            flight_resolved_tick: self.state.sim_tick,
                            basket_scored_tick: self.state.sim_tick,
                        },
                    });
                    self.record_reviewable_event(ReviewableEventEntry {
                        event_seq: ev_seq,
                        tick: self.state.sim_tick,
                        quarter: self.state.quarter,
                        game_clock_ds: self.state.game_clock_ds,
                        points_awarded: points,
                        original_rule_code: rule_code as u16,
                        scorer_side: Some(shooter_side),
                        shooter_roster_idx: Some(sctx.shooter_roster_idx),
                        assist_roster_idx: sctx.assist_roster_idx,
                        blocker_roster_idx: Some(dr),
                        original_is_three_pointer: sctx.shot_value == 3,
                        original_fga_counted: true,
                        stoppage_occurred_since: false,
                        shot_clock_expired_before_release: !sctx.released_before_shot_clock_zero,
                        ground_truth_is_three_pointer: sctx.ground_truth_is_three_pointer,
                        ground_truth_oob_by_side: None,
                        ground_truth_goaltend_violation: true,
                        ground_truth_def_foul_after_motion_start: false,
                        official_not_reasonably_certain: false,
                    });
                    if self.state.game_clock_rem_10us == 0 || self.state.shot_gc_expired_pending {
                        self.handle_period_expiration();
                        return Ok(());
                    }
                    let stop_last_sec = if self.state.quarter >= 4 {
                        self.ruleset.clocks.stop_on_made_final_ot_sec
                    } else {
                        self.ruleset.clocks.stop_on_made_reg_last_sec
                    };
                    let stop_clock = self.state.game_clock_ds <= stop_last_sec * 10;
                    if stop_clock {
                        self.state.game_clock_running = false;
                    }
                    self.state.shot_clock_running = false;
                    let sc = compute_shot_clock_reset(
                        ShotClockScenario::TurnoverOpponentToOwnBackcourt,
                        self.state.shot_clock_ds,
                        self.state.game_clock_ds,
                        &self.ruleset,
                    );
                    self.state.game_phase = GamePhase::InboundSetup;
                    self.state.inbound_context = Some(InboundContext {
                        side: def_side,
                        spot: InboundSpot::BackcourtEndline,
                        sideline_side: CourtSideLine::TableSide,
                        allow_endline_run: true,
                        stop_clock_until_touch: stop_clock,
                        inbound_ball_at_disposal: false,
                        inbound_touched_court_player: false,
                        inbound_5s_timer_ds: 0,
                        original_spot: InboundSpot::BackcourtEndline,
                        pending_shot_clock_ds: sc,
                        is_period_start_arrow_inbound: false,
                        allow_both_sides_advance: false,
                        post_made_fg: true,
                        post_made_last_ft: false,
                    });
                    return Ok(());
                }
                FlightTouchOutcome::InterceptedLive => {
                    if should_call_shot_clock_violation_after_airball(
                        &self.ruleset,
                        shot_clock_expired_during_flight,
                        sctx.rim_touched,
                        true,
                    ) {
                        self.state.deferred_def_3s_violation = None;
                        self.trigger_shot_clock_violation();
                        return Ok(());
                    }
                    if let Some((defender, _)) = self.state.deferred_def_3s_violation.take() {
                        self.open_defensive_three_seconds(
                            shooter_side,
                            defender,
                            Some(sctx.shooter_roster_idx),
                        );
                        return Ok(());
                    }
                    self.state.ball.ball_state = BallState::Held;
                    self.state.ball.owner_slot = Some(d_slot);
                    self.state.ball.last_touched_by_slot = Some(d_slot);
                    self.state.ball.last_passer_roster_idx = None;
                    self.state.possession_side = Some(shooter_side.opponent());
                    self.record_defense_possession_outcome(def_idx, shooter_team_idx, 0);
                    self.reset_possession_epoch();
                    self.reset_substage_counters();
                    self.record_shot_outcome_in_memory(
                        shooter_team_idx,
                        sctx.shooter_roster_idx,
                        sctx.shot_value >= 3,
                        false,
                    );
                    self.state.game_phase = GamePhase::LiveBall;
                    self.state.ball.last_team_control_side = self.state.possession_side;
                    let dr_p = &self.state.players[dr as usize];
                    self.state.ball_in_frontcourt = (dr_p.x_m * (-attack_dir)) > 0.0;
                    self.state.backcourt_8s_timer_ds = 0;
                    let sc = compute_shot_clock_reset(
                        ShotClockScenario::LiveStealOrDefRebound,
                        self.state.shot_clock_ds,
                        self.state.game_clock_ds,
                        &self.ruleset,
                    );
                    let gc_ds = self.state.game_clock_ds;
                    set_clocks_exact_ds(&mut self.state, gc_ds, sc);
                    self.state.shot_clock_running = sc.is_some();
                    // Only the legal, committed catch starts the new offense.
                    self.start_offensive_possession(def_idx, false, true);
                    self.push_event(GameRecordEventPayload::ShotResolved {
                        shot_id: sctx.shot_id,
                        shooter_roster_idx: sctx.shooter_roster_idx,
                        scorer_team: 0xFF,
                        points_awarded: 0,
                        outcome_class: IntendedOutcomeClass::InterceptedLive as u8,
                        rim_touched: 0,
                        backboard_contact: sctx.backboard_contact as u8,
                        is_blocked: 0,
                        blocker_roster_idx: dr,
                        is_goaltend: 0,
                        assist_roster_idx: 0xFF,
                        foul_on_shot: 0,
                        telemetry: ShotTelemetryPublic {
                            release_tick: sctx.release_tick,
                            release_game_clock_ds: sctx.release_game_clock_ds,
                            whistle_game_clock_ds: 0xFFFF,
                            whistle_tick: 0xFFFF_FFFF,
                            flight_resolved_tick: self.state.sim_tick,
                            basket_scored_tick: 0xFFFF_FFFF,
                        },
                    });
                    return Ok(());
                }
                FlightTouchOutcome::BasketInterferenceOffenseCancel
                | FlightTouchOutcome::LegalNoChange => unreachable!(
                    "contact terminal requires a scoring, blocking, or interception ruling"
                ),
            }
        }

        if flight.terminal == ShotTerminal::InFlight {
            let bx = self.state.ball.position_m[0];
            let by = self.state.ball.position_m[1];
            let bz = self.state.ball.position_m[2];
            let is_nba = self.ruleset.fouls.goaltend_mode == 0;

            // OOB airball / behind backboard before reaching target
            if !sctx.intended_outcome.is_make()
                && (self.geom.is_over_or_behind_backboard(
                    self.state.ball.position_m,
                    attack_dir,
                    is_nba,
                ) || (bz <= 0.14 && self.geom.is_out_of_bounds(bx, by)))
            {
                let combined_gc_exp = gc_exp || self.state.shot_gc_expired_pending;
                self.reset_substage_counters();
                self.state.ball.last_passer_roster_idx = None;
                let ev_seq = self.state.next_event_seq;
                self.push_event(GameRecordEventPayload::ShotResolved {
                    shot_id: sctx.shot_id,
                    shooter_roster_idx: sctx.shooter_roster_idx,
                    scorer_team: 0xFF,
                    points_awarded: 0,
                    outcome_class: sctx.intended_outcome as u8,
                    rim_touched: 0,
                    backboard_contact: sctx.backboard_contact as u8,
                    is_blocked: 0,
                    blocker_roster_idx: 0xFF,
                    is_goaltend: 0,
                    assist_roster_idx: 0xFF,
                    foul_on_shot: if sctx.deferred_foul_call.is_some() {
                        1
                    } else {
                        0
                    },
                    telemetry: ShotTelemetryPublic {
                        release_tick: sctx.release_tick,
                        release_game_clock_ds: sctx.release_game_clock_ds,
                        whistle_game_clock_ds: 0xFFFF,
                        whistle_tick: 0xFFFF_FFFF,
                        flight_resolved_tick: self.state.sim_tick,
                        basket_scored_tick: 0xFFFF_FFFF,
                    },
                });
                self.record_reviewable_event(ReviewableEventEntry {
                    event_seq: ev_seq,
                    tick: self.state.sim_tick,
                    quarter: self.state.quarter,
                    game_clock_ds: self.state.game_clock_ds,
                    points_awarded: 0,
                    original_rule_code: RuleCode::NONE as u16,
                    scorer_side: None,
                    shooter_roster_idx: Some(sctx.shooter_roster_idx),
                    assist_roster_idx: None,
                    blocker_roster_idx: None,
                    original_is_three_pointer: sctx.shot_value == 3,
                    original_fga_counted: sctx.deferred_foul_call.is_none(),
                    stoppage_occurred_since: false,
                    shot_clock_expired_before_release: !sctx.released_before_shot_clock_zero,
                    ground_truth_is_three_pointer: sctx.ground_truth_is_three_pointer,
                    ground_truth_oob_by_side: Some(shooter_side),
                    ground_truth_goaltend_violation: false,
                    ground_truth_def_foul_after_motion_start: sctx.deferred_foul_call.is_some(),
                    official_not_reasonably_certain: false,
                });
                if let Some(df) = sctx.deferred_foul_call {
                    self.state.deferred_def_3s_violation = None;
                    let mut call = df.call;
                    call.basket_made_on_play = false;
                    call.ft_count = sctx.shot_value;
                    let rid = self.state.next_ruling_id;
                    self.state.next_ruling_id += 1;
                    let period_exp =
                        df.whistle_game_clock_ds == 0 || self.state.game_clock_rem_10us == 0;
                    self.open_pending_ruling(rid, df.whistle_tick, call, period_exp);
                    return Ok(());
                }
                if combined_gc_exp || self.state.game_clock_rem_10us == 0 {
                    self.state.deferred_def_3s_violation = None;
                    self.handle_period_expiration();
                    return Ok(());
                }
                if should_call_shot_clock_violation_after_airball(
                    &self.ruleset,
                    shot_clock_expired_during_flight,
                    sctx.rim_touched,
                    false,
                ) {
                    self.state.deferred_def_3s_violation = None;
                    self.trigger_shot_clock_violation();
                    return Ok(());
                }
                if let Some((defender, _)) = self.state.deferred_def_3s_violation.take() {
                    self.open_defensive_three_seconds(
                        shooter_side,
                        defender,
                        Some(sctx.shooter_roster_idx),
                    );
                    return Ok(());
                }
                self.trigger_oob_violation(bx, by, Some(shooter_slot), shooter_side, false, true);
                return Ok(());
            }

            self.state.ball.shot_ctx = Some(sctx);
            // 投篮飞行期持续推进三秒区计时器，使 rules_commit.rs 的投篮飞行期防守 3 秒延后吹罚真正可达
            self.check_paint_clocks(shooter_side);
            return Ok(());
        }

        // 按实际球路和接触记录结算。
        let combined_gc_exp = gc_exp || self.state.shot_gc_expired_pending;
        self.state.shot_sub_stage = 0;
        self.state.shot_stage_ticks = 0;
        self.state.shot_gc_expired_pending = false;
        sctx.flight_resolved_tick = Some(self.state.sim_tick);
        let shooter_side = if shooter_team_idx == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let made = flight.terminal == ShotTerminal::Made;
        // Both leagues accept a pre-expiry release that enters or contacts the ring while
        // in flight; only an unsuccessful no-rim attempt enters the airball continuation rule.
        let points = if made { sctx.shot_value } else { 0 };
        let foul_on_shot = sctx.deferred_foul_call.is_some();
        if made || !foul_on_shot {
            self.record_shot_rhythm(sctx.shooter_roster_idx, made);
        }
        let hit_board = sctx.backboard_contact != BackboardContact::None;
        let outcome = match (made, hit_board, sctx.rim_touched) {
            (true, true, _) => IntendedOutcomeClass::BankMake,
            (true, false, true) => IntendedOutcomeClass::RimIn,
            (true, false, false) => IntendedOutcomeClass::Swish,
            (false, true, true) => IntendedOutcomeClass::BankMiss,
            (false, true, false) => IntendedOutcomeClass::BackboardOnlyMiss,
            (false, false, true) => IntendedOutcomeClass::RimOut,
            (false, false, false) => IntendedOutcomeClass::Airball,
        };
        self.state.ball.last_passer_roster_idx = None;

        if made {
            sctx.basket_scored_tick = Some(self.state.sim_tick);
            self.state.team_states[shooter_team_idx].score_on_court += points as u16;
            self.state.scoring_run_pts[shooter_team_idx] =
                self.state.scoring_run_pts[shooter_team_idx].saturating_add(points);
            self.state.scoring_run_pts[1 - shooter_team_idx] = 0;
            self.record_defense_possession_outcome(1 - shooter_team_idx, shooter_team_idx, points);
            // Realistic nylon-net drag on made basket: damp horizontal shot velocity aggressively
            // and drop briskly downward through the net cylinder instead of rocketing past the baseline.
            let horiz_keep = match outcome {
                IntendedOutcomeClass::Swish => 0.14,
                _ => 0.22,
            };
            self.state.ball.velocity_m_s[0] *= horiz_keep;
            self.state.ball.velocity_m_s[1] *= horiz_keep;
            self.state.ball.velocity_m_s[2] = self.state.ball.velocity_m_s[2].clamp(-3.1, -1.7);
            self.state.ball.ball_state = BallState::Loose;
            self.state.ball_fx_flags |= 0x10;
            self.state.ball_fx_timer_ds = 6;
        }
        self.record_shot_outcome_in_memory(
            shooter_team_idx,
            sctx.shooter_roster_idx,
            sctx.shot_value >= 3,
            made,
        );

        let shot_event_seq = self.state.next_event_seq;
        self.push_event(GameRecordEventPayload::ShotResolved {
            shot_id: sctx.shot_id,
            shooter_roster_idx: sctx.shooter_roster_idx,
            scorer_team: if made { shooter_team_idx as u8 } else { 0xFF },
            points_awarded: points,
            outcome_class: outcome as u8,
            rim_touched: u8::from(sctx.rim_touched),
            backboard_contact: sctx.backboard_contact as u8,
            is_blocked: 0,
            blocker_roster_idx: 0xFF,
            is_goaltend: 0,
            assist_roster_idx: if made {
                sctx.assist_roster_idx.unwrap_or(0xFF)
            } else {
                0xFF
            },
            foul_on_shot: if foul_on_shot { 1 } else { 0 },
            telemetry: ShotTelemetryPublic {
                release_tick: sctx.release_tick,
                release_game_clock_ds: sctx.release_game_clock_ds,
                whistle_game_clock_ds: sctx.whistle_game_clock_ds.unwrap_or(0xFFFF),
                whistle_tick: sctx.whistle_tick.unwrap_or(0xFFFF_FFFF),
                flight_resolved_tick: self.state.sim_tick,
                basket_scored_tick: sctx.basket_scored_tick.unwrap_or(0xFFFF_FFFF),
            },
        });

        // Push to BoundedReviewableEventRing for FIBA Appendix F.3 HCC
        self.record_reviewable_event(ReviewableEventEntry {
            event_seq: shot_event_seq,
            tick: self.state.sim_tick,
            quarter: self.state.quarter,
            game_clock_ds: self.state.game_clock_ds,
            points_awarded: points,
            original_rule_code: RuleCode::NONE as u16,
            scorer_side: if made { Some(shooter_side) } else { None },
            shooter_roster_idx: Some(sctx.shooter_roster_idx),
            assist_roster_idx: if made { sctx.assist_roster_idx } else { None },
            blocker_roster_idx: sctx.blocker_roster_idx,
            original_is_three_pointer: sctx.shot_value == 3,
            original_fga_counted: made || !foul_on_shot,
            stoppage_occurred_since: false,
            shot_clock_expired_before_release: !sctx.released_before_shot_clock_zero,
            ground_truth_is_three_pointer: sctx.ground_truth_is_three_pointer,
            ground_truth_oob_by_side: None,
            ground_truth_goaltend_violation: false,
            ground_truth_def_foul_after_motion_start: foul_on_shot,
            official_not_reasonably_certain: false,
        });

        // Priority 1: Deferred shooting foul or deferred def 3s (when missed)
        if let Some(df) = sctx.deferred_foul_call {
            self.state.deferred_def_3s_violation = None;
            let mut call = df.call;
            let continuation_good = if made {
                let sp = &self.state.players[usize::from(sctx.shooter_roster_idx)];
                let view_conf = self.compute_referee_view_confidence(sp.x_m, sp.y_m);
                let gz_ev = referee_decision::GrayZoneContactEvent::new(
                    df.whistle_tick,
                    &self.referee_profile,
                    referee_decision::GrayZoneKind::Continuation,
                    sctx.shooter_roster_idx,
                    df.call.offender_roster_idx,
                    0.20,
                    view_conf,
                    df.call.offending_side.team_index().unwrap_or(0),
                );
                self.adjudicate_gray_zone(&gz_ev)
                    == referee_decision::RefereeVerdict::ContinuationGood
            } else {
                false
            };
            call.basket_made_on_play = made && continuation_good;
            call.ft_count = if made {
                if continuation_good {
                    1
                } else {
                    0
                }
            } else {
                sctx.shot_value
            };
            let rid = self.state.next_ruling_id;
            self.state.next_ruling_id += 1;
            let period_exp = df.whistle_game_clock_ds == 0 || self.state.game_clock_rem_10us == 0;
            self.open_pending_ruling(rid, df.whistle_tick, call, period_exp);
            return Ok(());
        }

        // Priority 2: Period expired
        if combined_gc_exp || self.state.game_clock_rem_10us == 0 {
            self.state.deferred_def_3s_violation = None;
            self.handle_period_expiration();
            return Ok(());
        }

        // Priority 3: Normal make -> InboundSetup, Miss -> shot_clock_violation -> deferred_def_3s -> ReboundScramble
        if made {
            self.state.deferred_def_3s_violation = None;
            let opp = shooter_side.opponent();
            let stop_last_sec = if self.state.quarter >= 4 {
                self.ruleset.clocks.stop_on_made_final_ot_sec
            } else {
                self.ruleset.clocks.stop_on_made_reg_last_sec
            };
            let stop_clock = self.state.game_clock_ds <= stop_last_sec * 10;
            if stop_clock {
                self.state.game_clock_running = false;
            }
            self.state.shot_clock_running = false;
            let sc = compute_shot_clock_reset(
                ShotClockScenario::TurnoverOpponentToOwnBackcourt,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            );
            let pending_to = self.state.pending_fiba_timeout_request[1 - shooter_team_idx];
            if pending_to && self.ruleset.challenges.mode == 2 {
                self.state.pending_fiba_timeout_request[1 - shooter_team_idx] = false;
                if let Some((rtag, dur, ch)) =
                    charge_team_timeout_with_mandatory_slots(&mut self.state, opp, &self.ruleset)
                {
                    self.state.inbound_context = Some(InboundContext {
                        side: opp,
                        spot: InboundSpot::BackcourtEndline,
                        sideline_side: CourtSideLine::TableSide,
                        allow_endline_run: true,
                        stop_clock_until_touch: true,
                        inbound_ball_at_disposal: false,
                        inbound_touched_court_player: false,
                        inbound_5s_timer_ds: 0,
                        original_spot: InboundSpot::BackcourtEndline,
                        pending_shot_clock_ds: sc,
                        is_period_start_arrow_inbound: false,
                        allow_both_sides_advance: true,
                        post_made_fg: true,
                        post_made_last_ft: false,
                    });
                    self.state.game_phase = GamePhase::InboundSetup;
                    self.enter_timeout_state(rtag, dur, ch);
                    return Ok(());
                }
            }
            self.state.game_phase = GamePhase::InboundSetup;
            self.reset_substage_counters();
            self.state.inbound_context = Some(InboundContext {
                side: opp,
                spot: InboundSpot::BackcourtEndline,
                sideline_side: CourtSideLine::TableSide,
                allow_endline_run: true,
                stop_clock_until_touch: stop_clock,
                inbound_ball_at_disposal: false,
                inbound_touched_court_player: false,
                inbound_5s_timer_ds: 0,
                original_spot: InboundSpot::BackcourtEndline,
                pending_shot_clock_ds: sc,
                is_period_start_arrow_inbound: false,
                allow_both_sides_advance: false,
                post_made_fg: true,
                post_made_last_ft: false,
            });
            return Ok(());
        }

        // Missed shot -> resolve violations BEFORE mutating shot_clock_ds / scramble_origin
        // FIBA Art. 29.1.2 allows the miss to continue only if the opponents gain
        // immediate, clear control; ReboundScramble enforces that by rejecting an
        // offensive recovery or a non-controlling tip when the clock is already zero.
        // NBA Rule 7 §II requires ring contact for any legal attempt on both misses/makes.
        if !sctx.rim_touched
            && shot_clock_expired_during_flight
            && !self
                .ruleset
                .clocks
                .shot_clock_airball_defense_control_continues
        {
            self.state.deferred_def_3s_violation = None;
            self.trigger_shot_clock_violation();
            return Ok(());
        }
        if let Some((defender, _)) = self.state.deferred_def_3s_violation.take() {
            self.open_defensive_three_seconds(
                shooter_side,
                defender,
                Some(sctx.shooter_roster_idx),
            );
            return Ok(());
        }
        if sctx.rim_touched {
            self.state.scramble_origin = Some(ScrambleOrigin::FromRimContact {
                prior_offense: shooter_side,
            });
            self.state.shot_clock_running = false;
            self.state.shot_clock_ds = None;
            self.state.shot_clock_rem_10us = None;
        } else {
            self.state.scramble_origin = Some(ScrambleOrigin::FromNoRimMissOrBlock {
                prior_offense: shooter_side,
            });
        }
        self.state.game_phase = GamePhase::ReboundScramble;
        self.state.scramble_ticks = 0;
        self.state.ball.ball_state = BallState::Loose;
        self.interrupt_harnesses_on_world_event(
            crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED
                | crate::engine::l3_cognition::harness::abort_flags::SHOT_RELEASED,
        );
        Ok(())
    }
}
