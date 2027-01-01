//! Jump-ball toss, legal first touch, and symmetric loose-ball control.
use crate::engine::{frames::footwork_for_catch, physics, SimulationEngine};
use crate::execution_hooks;
use crate::model::{BALL_RADIUS_M, GRAVITY_M_S2, SUB_DS_UNITS};
use crate::physics::{CcdActor, MAX_CCD_ACTORS};
use crate::rng::{sample_u53_checked, RngBudgetExceeded, RngPurpose};
use crate::rotation::canonical_actor_id;
use crate::rules::{compute_shot_clock_reset, ShotClockScenario};
use crate::{config_ir::*, enums::*, events::*, state::*};

impl SimulationEngine {
    pub(in crate::engine) fn step_jump_ball(&mut self) -> Result<(), RngBudgetExceeded> {
        self.step_player_vertical_kinematics();
        let Some(mut jb) = self.state.jump_ball_context else {
            self.state.game_phase = GamePhase::LiveBall;
            return Ok(());
        };
        if !jb.ball_tossed {
            for (side, jumper) in jb.jumpers.iter_mut().enumerate() {
                let line = self.state.team_states[side].active_lineup_slots;
                if *jumper == ROSTER_IDX_NONE || !line.contains(jumper) {
                    *jumper = line
                        .into_iter()
                        .rev()
                        .find(|&r| r != ROSTER_IDX_NONE)
                        .unwrap_or(ROSTER_IDX_NONE);
                }
            }
        }
        let center = self.jump_circle_x(jb.spot);
        self.state.possession_side = None;
        self.state.ball.owner_slot = None;
        self.state.game_clock_running = false;
        self.state.shot_clock_running = false;
        let targets = self.jump_formation(center, Some(jb));
        self.move_jump_players(targets, [center, 0.0], Some(jb));
        if !jb.ball_tossed {
            jb.toss_timer_ds = jb.toss_timer_ds.saturating_sub(1);
            self.state.ball.position_m = [center, 0.0, 1.45];
            self.state.ball.velocity_m_s = [0.0; 3];
            self.state.ball.ball_state = BallState::Dead;
            self.state.ball.last_touched_by_slot = None;
            self.state.ball.last_passer_roster_idx = None;
            let ready = jb.jumpers.iter().enumerate().all(|(side, &r)| {
                let Some(p) = self.state.players.get(usize::from(r)) else {
                    return false;
                };
                let stand = if side == 0 {
                    center - 0.60
                } else {
                    center + 0.60
                };
                p.z_m <= 0.02 && libm::hypot(p.x_m - stand, p.y_m) <= 0.24
            });
            if jb.toss_timer_ds <= 5 && ready {
                jb.ball_tossed = true;
                self.state.ball.position_m[2] = 2.42;
                self.state.ball.velocity_m_s[2] = 4.2;
                self.state.ball.ball_state = BallState::Loose;
            }
            self.state.jump_ball_context = Some(jb);
            return Ok(());
        }

        let old = self.state.ball.position_m;
        let old_vz = self.state.ball.velocity_m_s[2];
        // Jump before the toss peaks, so hand reach is evaluated while airborne.
        if old_vz > 1.4 && old_vz <= 2.3 {
            for (side, &r) in jb.jumpers.iter().enumerate() {
                if self.state.players.get(usize::from(r)).is_some() {
                    let player = self.player_policy_observation(side, r);
                    use execution_hooks::Reaction::{Jump, StayDown};
                    let proposal = execution_hooks::decide_without_rng(
                        self.policies.at_player::<execution_hooks::JumpTiming>(
                            player,
                            self.player_policy_slot(player.roster),
                        ),
                        &player,
                        &[StayDown, Jump],
                        &(),
                        |_| Some(Jump),
                        |_| true,
                    );
                    if self.accept_policy::<execution_hooks::JumpTiming>(side, proposal)
                        != Some(Jump)
                    {
                        continue;
                    }
                    let p = &mut self.state.players[usize::from(r)];
                    let vertical =
                        self.teams[side].players[usize::from(r) % 15].attributes[AttrIdx::Vertical];
                    p.vz_m_s = crate::world_physics::takeoff_vz_for_height_m(
                        crate::world_physics::no_step_vert_m(vertical),
                    );
                    p.action_state = PlayerActionState::ReboundJump;
                    p.action_timer_ds = 6;
                }
            }
        }
        self.advance_ball_in_air();
        let ball = self.state.ball.position_m;
        if old_vz <= 0.0 && self.state.ball.velocity_m_s[2] < 0.0 {
            let reaches = jb.jumpers.map(|r| self.legal_jump_touch(r, ball));
            let tapper_side = match reaches {
                [Some(a), Some(b)] => {
                    let u = sample_u53_checked(
                        self.philox_key,
                        self.state.possession_id,
                        self.state.possession_tick,
                        &mut self.state.rng_sample_counters.0,
                        0xFF,
                        RngPurpose::ReboundBounce,
                    )?;
                    let p_home = (0.5 + (a - b) * 0.9).clamp(0.20, 0.80);
                    Some(usize::from(u >= p_home))
                }
                [Some(_), None] => Some(0),
                [None, Some(_)] => Some(1),
                _ => None,
            };
            if let Some(side) = tapper_side {
                let r = jb.jumpers[side];
                let sign = if side == 0 { -1.0 } else { 1.0 };
                // A playable direction, not a homing pass to a named receiver.
                use execution_hooks::TapDirection::{NegativeY, PositiveY};
                let default = if (self.state.possession_id + u32::from(self.state.quarter))
                    .is_multiple_of(2)
                {
                    PositiveY
                } else {
                    NegativeY
                };
                let player = self.player_policy_observation(side, r);
                let proposed = execution_hooks::decide_without_rng(
                    self.policies.at_player::<execution_hooks::JumpTap>(
                        player,
                        self.player_policy_slot(player.roster),
                    ),
                    &player,
                    &[NegativeY, PositiveY],
                    &default,
                    |value| Some(*value),
                    |_| true,
                );
                let direction = self
                    .accept_policy::<execution_hooks::JumpTap>(side, proposed)
                    .unwrap_or(default);
                let lateral = if direction == PositiveY { 2.45 } else { -2.45 };
                self.state.ball.velocity_m_s = [3.65 * sign, lateral, -0.80];
                self.state.ball.last_touched_by_slot =
                    self.state.players[usize::from(r)].on_court_slot;
                self.state.ball.ball_state = BallState::Loose;
                self.state.tip_flight_ticks = 1; // jumpers cannot catch before another player or the floor touches
                self.state.game_phase = GamePhase::LiveBall;
                self.state.game_clock_running = true;
                jb.ball_tapped = true;
                self.state.jump_ball_context = Some(jb);
                self.push_event(GameRecordEventPayload::JumpBallTapped {
                    tip_winner_side: side as u8,
                    tapper_roster_idx: r,
                    ball_tapped: 1,
                });
                self.interrupt_harnesses_on_world_event(
                    crate::engine::l3_cognition::harness::abort_flags::ALL_LIVE_EVENTS,
                );
                // Touch is at the end of this discrete segment. No game time before it.
                return Ok(());
            }
        }
        if old[2] > 0.25 && ball[2] <= 0.25 {
            // An untouched toss is redone; it is never treated as established control.
            jb.ball_tossed = false;
            jb.toss_timer_ds = 6;
            self.state.ball.position_m = [center, 0.0, 1.45];
            self.state.ball.velocity_m_s = [0.0; 3];
            self.state.ball.ball_state = BallState::Dead;
        }
        self.state.jump_ball_context = Some(jb);
        Ok(())
    }

    fn jump_circle_x(&self, spot: JumpBallSpot) -> f64 {
        match spot {
            JumpBallSpot::HomeFreeThrowCircle => {
                -(self.geom.half_length_m - self.geom.paint_length_m)
            }
            JumpBallSpot::AwayFreeThrowCircle => self.geom.half_length_m - self.geom.paint_length_m,
            JumpBallSpot::NearestCircle => self.state.oob_spot_xy[0].clamp(
                -self.geom.half_length_m + 5.8,
                self.geom.half_length_m - 5.8,
            ),
            JumpBallSpot::CenterCircle => 0.0,
        }
    }

    fn legal_jump_touch(&self, r: u8, ball: [f64; 3]) -> Option<f64> {
        let p = self.state.players.get(usize::from(r))?;
        let snap = &self.teams[usize::from(r) / 15].players[usize::from(r) % 15];
        let horizontal = libm::hypot(p.x_m - ball[0], p.y_m - ball[1]);
        let reach = snap.physical.standing_reach_cm / 100.0 + p.z_m;
        (p.on_court_slot.is_some()
            && p.z_m > 0.04
            && horizontal <= snap.physical.collision_radius_m() + 0.43 + BALL_RADIUS_M
            && ball[2] >= 1.95 + p.z_m
            && ball[2] <= reach + BALL_RADIUS_M)
            .then_some(reach - 0.45 * horizontal)
    }

    fn jump_formation(&mut self, x: f64, jb: Option<JumpBallContext>) -> [[f64; 2]; 10] {
        const WINGS: [[f64; 2]; 4] = [[2.7, 0.0], [2.0, -2.0], [2.0, 2.0], [3.45, -1.8]];
        let mut out = [[0.0; 2]; 10];
        for side in 0..2 {
            let sign = if side == 0 { -1.0 } else { 1.0 };
            let mut flank = 0;
            for (pos, &r) in self.state.team_states[side]
                .active_lineup_slots
                .iter()
                .enumerate()
            {
                let [dx, y] = if jb.is_some_and(|j| j.jumpers[side] == r) || flank == WINGS.len() {
                    [0.60, 0.0]
                } else {
                    let p = WINGS[flank];
                    flank += 1;
                    p
                };
                out[side * 5 + pos] = [x + dx * sign, y];
            }
            let fixed = self.state.team_states[side]
                .active_lineup_slots
                .map(|r| r == ROSTER_IDX_NONE || jb.is_some_and(|j| j.jumpers[side] == r));
            let indices =
                self.set_piece_alignment(side, execution_hooks::AlignmentCue::JumpBall, fixed);
            let default: [[f64; 2]; 5] = out[side * 5..side * 5 + 5].try_into().unwrap();
            for (slot, target) in indices.into_iter().enumerate() {
                out[side * 5 + slot] = default[usize::from(target)];
            }
        }
        out
    }

    fn move_jump_players(
        &mut self,
        targets: [[f64; 2]; 10],
        look: [f64; 2],
        jb: Option<JumpBallContext>,
    ) {
        let locomotion = physics::LocomotionProfile::from_tunables(&self.tunables.physics);
        let nav_bounds = self
            .geom
            .inbounds_nav_bounds(physics::NavigationVelocity::STOP_BUFFER_M);
        let mut actors = [CcdActor::placeholder(nav_bounds); MAX_CCD_ACTORS];
        let mut count = 0;
        for (slot, [x, y]) in targets.into_iter().enumerate() {
            let side = slot / 5;
            let r = self.state.team_states[side].active_lineup_slots[slot % 5];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let snap = &self.teams[side].players[usize::from(r) % 15];
            let p = &mut self.state.players[usize::from(r)];
            let (tx, ty) = nav_bounds.clamp(x, y);
            self.transient_target_xy[slot] = (tx, ty);
            p.oob_reentry_pending = false;
            let in_air = p.z_m > 0.02 || p.vz_m_s > 0.0;
            if !in_air {
                let jb_decel = crate::world_physics::ground_decel_mps2(
                    snap.attributes[AttrIdx::Acceleration],
                    snap.physical.weight_kg,
                );
                let nav =
                    physics::NavigationVelocity::for_player(p, nav_bounds, jb_decel, &locomotion);
                let speed = if jb.is_some_and(|j| !j.ball_tapped) {
                    4.5
                } else {
                    5.4
                };
                Self::steer_player_velocity(
                    p,
                    tx - p.x_m,
                    ty - p.y_m,
                    speed,
                    8.0,
                    jb_decel,
                    &locomotion,
                    nav,
                );
                p.facing_rad = libm::atan2(look[1] - p.y_m, look[0] - p.x_m);
            }
            p.action_state = if in_air && jb.is_some_and(|j| j.jumpers.contains(&r)) {
                PlayerActionState::ReboundJump
            } else if libm::hypot(p.vx_m_s, p.vy_m_s) > 0.55 {
                PlayerActionState::Jog
            } else {
                PlayerActionState::Idle
            };
            let radius = snap.physical.collision_radius_m();
            let (front_half_m, side_half_m) = crate::physics::actor_body_half_extents(
                &snap.physical,
                p.action_state,
                !in_air,
                libm::hypot(p.vx_m_s, p.vy_m_s),
            );
            actors[count] = CcdActor {
                slot,
                canonical_actor_id: canonical_actor_id(
                    self.canonical_team_ids[side],
                    usize::from(r) % 15,
                ),
                x: p.x_m,
                y: p.y_m,
                vx: p.vx_m_s,
                vy: p.vy_m_s,
                radius,
                facing_x: libm::cos(p.facing_rad),
                facing_y: libm::sin(p.facing_rad),
                front_half_m,
                side_half_m,
                inv_mass: 1.0 / snap.physical.weight_kg.max(55.0),
                bounds: self.geom.playable_bounds(radius),
            };
            count += 1;
        }
        self.run_ccd_on_actors(&mut actors[..count]);
    }

    pub(in crate::engine) fn step_loose_jump_ball(&mut self) {
        let jb = self.state.jump_ball_context;
        let from = self.state.ball.position_m;
        let v = self.state.ball.velocity_m_s;
        let touched_floor = from[2] + v[2] * 0.1 - 0.5 * GRAVITY_M_S2 * 0.01 <= BALL_RADIUS_M;
        let restrict_jumpers = self.state.tip_flight_ticks > 0 && !touched_floor;
        let before = core::array::from_fn::<_, 10, _>(|slot| {
            let r = self.state.team_states[slot / 5].active_lineup_slots[slot % 5];
            self.state
                .players
                .get(usize::from(r))
                .map_or([0.0; 2], |p| [p.x_m, p.y_m])
        });
        self.advance_ball_with_floor();
        let to = self.state.ball.position_m;
        let forecast = [to[0] + v[0] * 0.24, to[1] + v[1] * 0.24];
        let mut targets = self.jump_formation(jb.map_or(0.0, |j| self.jump_circle_x(j.spot)), jb);
        for side in 0..2 {
            let line = self.state.team_states[side].active_lineup_slots;
            let mut eligible = [0; 5];
            let mut count = 0;
            for (slot, r) in line.into_iter().enumerate() {
                if r != ROSTER_IDX_NONE
                    && !(restrict_jumpers && jb.is_some_and(|j| j.jumpers.contains(&r)))
                {
                    eligible[count] = slot as u8;
                    count += 1;
                }
            }
            let eligible = &eligible[..count];
            let team = self.team_policy_observation(side);
            let observation = execution_hooks::TipRecoveryObservation {
                team,
                ball_forecast_m: forecast,
            };
            let proposed = execution_hooks::decide_without_rng(
                self.policies.at::<execution_hooks::TipRecovery>(team.side),
                &observation,
                eligible,
                &before,
                |before| {
                    eligible.iter().copied().min_by(|a, b| {
                        let [ax, ay] = before[side * 5 + usize::from(*a)];
                        let [bx, by] = before[side * 5 + usize::from(*b)];
                        libm::hypot(ax - forecast[0], ay - forecast[1])
                            .total_cmp(&libm::hypot(bx - forecast[0], by - forecast[1]))
                    })
                },
                |slot| eligible.contains(slot),
            );
            if let Some(slot) = self.accept_policy::<execution_hooks::TipRecovery>(side, proposed) {
                targets[side * 5 + usize::from(slot)] = forecast;
            }
        }
        self.move_jump_players(targets, [to[0], to[1]], jb);
        if touched_floor {
            self.state.tip_flight_ticks = 0;
        }
        let mut best = None;
        for &t in &[0.25, 0.50, 0.75, 1.0] {
            let b = core::array::from_fn::<_, 3, _>(|i| from[i] + t * (to[i] - from[i]));
            if self.geom.is_out_of_bounds(b[0], b[1]) {
                break;
            }
            for (slot, [px, py]) in before.iter().copied().enumerate() {
                let side = slot / 5;
                let r = self.state.team_states[side].active_lineup_slots[slot % 5];
                if r == ROSTER_IDX_NONE
                    || (restrict_jumpers && jb.is_some_and(|j| j.jumpers.contains(&r)))
                {
                    continue;
                }
                let p = &self.state.players[usize::from(r)];
                let snap = &self.teams[side].players[usize::from(r) % 15];
                let d = libm::hypot(
                    b[0] - (px + t * (p.x_m - px)),
                    b[1] - (py + t * (p.y_m - py)),
                );
                if d > snap.physical.collision_radius_m() + 0.36
                    || b[2] > p.z_m + snap.physical.standing_reach_cm / 100.0 - 0.10
                {
                    continue;
                }
                let cid = canonical_actor_id(self.canonical_team_ids[side], usize::from(r) % 15);
                if best.is_none_or(|(_, _, old_d, old_id): (usize, u8, f64, u8)| {
                    (d, cid) < (old_d, old_id)
                }) {
                    best = Some((slot, r, d, cid));
                }
            }
            if let Some((slot, r, _, _)) = best {
                self.establish_jump_control(slot, r, b, jb);
                return;
            }
        }
        if self.geom.is_out_of_bounds(to[0], to[1]) {
            self.out_after_jump_touch(to, jb);
        }
    }

    fn establish_jump_control(
        &mut self,
        slot: usize,
        r: u8,
        ball: [f64; 3],
        jb: Option<JumpBallContext>,
    ) {
        let off = slot / 5;
        let side = if off == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let prior = self.state.ball.last_team_control_side;
        self.state.possession_side = Some(side);
        self.reset_possession_epoch();
        if jb.is_some_and(|j| j.is_opening_tip) {
            self.state.opening_tip_winner = Some(side);
            self.state.possession_arrow = side.opponent();
        }
        // A held-ball re-jump does not buy the previous offense more time.
        // Keep its exact sub-tick remainder; a new offense gets the usual full clock.
        if prior != Some(side) {
            let sc = compute_shot_clock_reset(
                ShotClockScenario::OpeningTipOrOtJumpControl,
                self.state.shot_clock_ds,
                self.state.game_clock_ds,
                &self.ruleset,
            );
            self.state.shot_clock_ds = sc;
            self.state.shot_clock_rem_10us = sc.map(|ds| u32::from(ds) * SUB_DS_UNITS);
        }
        let sc = self.state.shot_clock_ds;
        self.state.shot_clock_running = sc.is_some();
        self.state.tip_flight_ticks = 0;
        self.state.jump_ball_context = None;
        self.state.ball.ball_state = BallState::Held;
        self.state.ball.owner_slot = Some(slot as u8);
        self.state.ball.last_touched_by_slot = Some(slot as u8);
        self.state.ball.last_team_control_side = Some(side);
        let p = &mut self.state.players[usize::from(r)];
        p.action_state = PlayerActionState::Catch;
        p.action_timer_ds = 4;
        p.feet_set_ticks = 0;
        p.dribbles_since_catch = 0;
        p.dribble_cycle_ds = 0;
        p.dribble_hand = 0;
        p.dribble_switch_ticks = 0;
        p.caught_ball_inside_ldb = false;
        p.footwork = footwork_for_catch(
            p.z_m > 0.02 || p.vz_m_s > 0.0,
            self.state.sim_tick,
            self.state.game_clock_ds,
        );
        self.state.ball.position_m = ball;
        self.state.ball.velocity_m_s = [0.0; 3];
        self.state.ball_in_frontcourt = self.player_control_is_in_frontcourt(off, r, ball[0]);
        self.state.backcourt_8s_timer_ds = 0;
        // A tap starts game time; only committed control starts the new play.
        self.start_offensive_possession(off, false, true);
        self.push_event(GameRecordEventPayload::PossessionEstablished {
            possession_id: self.state.possession_id,
            side: off as u8,
            handler_roster_idx: r,
            trigger_kind: 0,
            new_shot_clock_ds: encode_shot_clock_opt(sc),
        });
        self.interrupt_harnesses_on_world_event(
            crate::engine::l3_cognition::harness::abort_flags::POSSESSION_CHANGED
                | crate::engine::l3_cognition::harness::abort_flags::BALL_OWNER_CHANGED,
        );
    }

    fn out_after_jump_touch(&mut self, to: [f64; 3], jb: Option<JumpBallContext>) {
        let Some(slot) = self.state.ball.last_touched_by_slot.filter(|s| *s < 10) else {
            return;
        };
        let side = if slot < 5 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        if jb.is_some_and(|j| j.is_opening_tip) {
            // On an immediate out, the first team entitled to control is the throw-in team.
            self.state.opening_tip_winner = Some(side.opponent());
            self.state.possession_arrow = side;
        }
        self.state.jump_ball_context = None;
        self.state.tip_flight_ticks = 0;
        let r = self.state.team_states[usize::from(slot) / 5].active_lineup_slots
            [usize::from(slot) % 5];
        self.state.oob_spot_xy = [to[0], to[1]];
        self.state.oob_is_endline =
            to[0].abs() / self.geom.half_length_m >= to[1].abs() / self.geom.half_width_m;
        let restart_shot_clock_ds =
            if self.state.ball.last_team_control_side == Some(side.opponent()) {
                self.state.shot_clock_ds
            } else {
                compute_shot_clock_reset(
                    ShotClockScenario::OpeningTipOrOtJumpControl,
                    self.state.shot_clock_ds,
                    self.state.game_clock_ds,
                    &self.ruleset,
                )
            };
        self.push_event(GameRecordEventPayload::ViolationTriggered {
            offender_roster_idx: r,
            team_side: side as u8,
            rule_code: RuleCode::VIO_OOB as u16,
            footwork: self.footwork_telemetry_for(r),
        });
        let id = self.state.next_ruling_id;
        self.state.next_ruling_id += 1;
        self.open_pending_ruling(
            id,
            self.state.sim_tick,
            RuleCallSnapshot {
                rule_code: RuleCode::VIO_OOB,
                offending_side: side,
                offender_roster_idx: r,
                interruption_spot: InboundSpot::NearestToInterruption,
                stoppage_sideline_side: CourtSideLine::from_y_m(to[1]),
                restart_shot_clock_ds,
                ..RuleCallSnapshot::default()
            },
            false,
        );
    }
}
