//! Physical observations for one tick of a scripted screen. Geometry sets up
//! the screen; a defender contact and a beneficiary's route are separate facts.
use crate::engine::{OffBallScreen, SimulationEngine};
use crate::enums::{BallState, GamePhase, PlayerActionState, ROSTER_IDX_NONE};

/// Maximum horizontal speed (m/s) for a legally planted stationary screen (L1/L2/L3 SSOT).
/// 地面接触高度容差（米），用于判定双脚着地立定掩护。
const GROUND_CLEARANCE_TOLERANCE_M: f64 = 0.02;
/// 借掩护生效判定：受益人单拍最小推进位移（米）与过掩护对齐系数。
const MIN_CUTTER_ADVANCE_M: f64 = 0.12;
const SCREEN_PASS_ALIGNMENT_COS: f64 = 0.70;
/// 上升沿掩护碰撞触发恢复惩罚的最小法向逼近速度（m/s）与掩护角度质量下界。
const SCREEN_IMPACT_MIN_APPROACH_MPS: f64 = 0.15;
const SCREEN_IMPACT_MIN_ANGLE_QUALITY: f64 = 0.45;

#[inline]
fn screen_contact_recovery_ticks(approach_speed: f64, angle_quality: f64) -> Option<u8> {
    if approach_speed > SCREEN_IMPACT_MIN_APPROACH_MPS
        && angle_quality >= SCREEN_IMPACT_MIN_ANGLE_QUALITY
    {
        Some((2.0 + (2.0 * angle_quality).round()).clamp(2.0, 4.0) as u8)
    } else {
        None
    }
}

pub(in crate::engine) const SCREEN_PLANTED_MAX_SPEED_M_S: f64 = crate::world_physics::SCREEN_PLANTED_MAX_SPEED_M_S;

/// Returns true iff horizontal velocity `(vx_m_s, vy_m_s)` satisfies the legal planted-screen
/// stationary speed bound (`<= SCREEN_PLANTED_MAX_SPEED_M_S`).
#[inline]
pub(in crate::engine) fn is_screen_legally_planted_speed(vx_m_s: f64, vy_m_s: f64) -> bool {
    vx_m_s * vx_m_s + vy_m_s * vy_m_s <= SCREEN_PLANTED_MAX_SPEED_M_S * SCREEN_PLANTED_MAX_SPEED_M_S
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScreenObservation {
    pub screener: u8,
    pub beneficiary: u8,
    pub defender: u8,
    pub ready: bool,
    pub contact: bool,
    pub used: bool,
    pub on_ball: bool,
}

impl SimulationEngine {
    pub(in crate::engine) fn screen_beneficiary_available(&self, roster: u8) -> bool {
        if roster == ROSTER_IDX_NONE || self.state.game_phase != GamePhase::LiveBall {
            return false;
        }
        let p = &self.state.players[usize::from(roster)];
        p.z_m <= GROUND_CLEARANCE_TOLERANCE_M
            && p.vz_m_s <= 0.0
            && p.shot_windup_ticks == 0
            && !matches!(
                p.action_state,
                PlayerActionState::ShootJumper | PlayerActionState::Layup | PlayerActionState::Dunk
            )
            && !self.player_has_pending_shot(roster)
    }

    pub(in crate::engine) fn screen_has_live_handler(&self, off: usize, slot: usize) -> bool {
        self.state.ball.owner_slot == Some((off * 5 + slot) as u8)
            && matches!(
                self.state.ball.ball_state,
                BallState::Held | BallState::Dribble
            )
            && self
                .screen_beneficiary_available(self.state.team_states[off].active_lineup_slots[slot])
    }

    pub(in crate::engine) fn revoke_onball_screen(&mut self, off: usize, former_handler: usize) {
        self.state.screen_ready_ticks[off] = 0;
        self.state.play_screen_contact_ds[off] = 0;
        self.screen_used_this_tick = false;
        let mut observed_onball_screeners = [false; 5];
        for (slot, obs) in self.screen_observations.iter_mut().enumerate() {
            if obs.is_some_and(|v| v.on_ball) {
                observed_onball_screeners[slot] = true;
                *obs = None;
            }
        }
        let former_global = (5 * off + former_handler) as u8;
        for (slot, &observed_onball) in observed_onball_screeners.iter().enumerate() {
            let r = self.state.team_states[off].active_lineup_slots[slot];
            if r == ROSTER_IDX_NONE {
                continue;
            }
            let global_slot = 5 * off + slot;
            let intent = self.player_harnesses[global_slot].intent;
            let targeting_former_handler = intent.kind
                == crate::engine::l3_cognition::harness::IntentKind::SetScreen
                && intent.target_slot == former_global;
            if observed_onball || targeting_former_handler {
                let p = &mut self.state.players[usize::from(r)];
                if p.action_state == PlayerActionState::SetScreen {
                    p.action_state = PlayerActionState::Idle;
                    self.transient_target_xy[global_slot] = (p.x_m, p.y_m);
                }
            }
        }
    }

    pub(in crate::engine) fn observe_screen_tick(
        &mut self,
        off: usize,
        ball_screen: Option<(usize, usize)>,
        offball: &[OffBallScreen],
        pairs: &[(u8, u8)],
        pre_positions: &[(f64, f64); 5],
        pre_defense: &[(f64, f64); 5],
    ) {
        let prev_offball_contact_mask: u8 = self
            .screen_observations
            .iter()
            .enumerate()
            .fold(0u8, |mask, (idx, obs)| {
                if obs.is_some_and(|o| !o.on_ball && o.contact) {
                    mask | (1 << idx)
                } else {
                    mask
                }
            });
        self.screen_observations = [None; 5];
        let def = 1 - off;
        let offense = self.state.team_states[off].active_lineup_slots;
        let defense = self.state.team_states[def].active_lineup_slots;
        let mut ball_ready = false;
        let mut ball_contact = false;
        let mut ball_use = false;
        let mut ball_contact_recovery: Option<(u8, u8)> = None;
        let mut offball_contact_rising = false;
        let mut offball_contact_recoveries: [(u8, u8); 5] = [(ROSTER_IDX_NONE, 0); 5];
        let mut offball_rec_len = 0usize;
        let attack_dir = crate::rules::attack_direction(self.state.quarter, off);
        let rim_xy = self.geom.rim_xy(attack_dir);
        let assignments = ball_screen.into_iter().map(|(s, b)| (s, b, true)).chain(
            offball
                .iter()
                .map(|s| (s.screener_pos, s.cutter_pos, false)),
        );
        for (s, b, is_ball) in assignments {
            let (sr, br) = (offense[s], offense[b]);
            if sr == ROSTER_IDX_NONE || !self.screen_beneficiary_available(br) {
                continue;
            }
            let setter = &self.state.players[usize::from(sr)];
            let cutter = &self.state.players[usize::from(br)];
            let Some((d, defender)) = defense
                .iter()
                .enumerate()
                .filter(|(_, r)| **r != ROSTER_IDX_NONE)
                .map(|(d, r)| (d, &self.state.players[usize::from(*r)]))
                .min_by(|(a, _), (d, _)| {
                    let (x, y) = pre_positions[b];
                    let distance =
                        |i: usize| libm::hypot(pre_defense[i].0 - x, pre_defense[i].1 - y);
                    distance(*a).total_cmp(&distance(*d))
                })
            else {
                continue;
            };
            let sa = (off * 5 + s) as u8;
            // 合法立定判定必须基于碰撞前速度（run_ccd_on_actors 已写入 moving_screen_attempt），
            // 不可用碰撞后受牛顿第三定律反冲的 setter.vx_m_s/vy_m_s 覆盖，否则真实撞墙掩护会在接触当拍自我证伪。
            let ready = !self.moving_screen_attempt[usize::from(sa)]
                && setter.action_state == PlayerActionState::SetScreen
                && setter.z_m <= GROUND_CLEARANCE_TOLERANCE_M
                && setter.vz_m_s <= 0.0;
            let sd = (def * 5 + d) as u8;
            let close = pairs
                .iter()
                .any(|&(a, b)| (a == sa && b == sd) || (a == sd && b == sa))
                || self.body_screen_contacts[usize::from(sa)] & (1 << (sd % 5)) != 0;
            let contact = ready && close;
            let (before_x, before_y) = pre_positions[b];
            let (dx, dy) = (cutter.x_m - before_x, cutter.y_m - before_y);
            let (sx, sy) = (setter.x_m - before_x, setter.y_m - before_y);
            let setter_scr_hw = self.teams[off].players[usize::from(sr) % 15]
                .physical
                .screen_half_width_m();
            let cutter_sh_hw = self.teams[off].players[usize::from(br) % 15]
                .physical
                .shoulder_half_width_m();
            let def_sh_hw = self.teams[def].players[usize::from(defense[d]) % 15]
                .physical
                .shoulder_half_width_m();
            let max_screen_use_dist = (setter_scr_hw + cutter_sh_hw) * 4.0;
            let min_screen_sep_dist = setter_scr_hw + cutter_sh_hw + def_sh_hw;
            let advanced = dx * sx + dy * sy > 0.0
                && libm::hypot(dx, dy) >= MIN_CUTTER_ADVANCE_M
                && (setter.x_m - cutter.x_m) * dx + (setter.y_m - cutter.y_m) * dy
                    < SCREEN_PASS_ALIGNMENT_COS * libm::hypot(dx, dy)
                && libm::hypot(cutter.x_m - setter.x_m, cutter.y_m - setter.y_m)
                    < max_screen_use_dist;
            let used = contact
                && advanced
                && libm::hypot(cutter.x_m - defender.x_m, cutter.y_m - defender.y_m)
                    >= min_screen_sep_dist;
            // Debug flags are already authorized, but the current wire bits are
            // not reclaimed. Per-pair evidence is exposed by in-process inspection.
            self.screen_observations[s] = Some(ScreenObservation {
                screener: sr,
                beneficiary: br,
                defender: defense[d],
                ready,
                contact,
                used,
                on_ball: is_ball,
            });
            if is_ball {
                ball_ready = ready;
                ball_contact = contact;
                ball_use = used;
                // 移除 defender.contact_recovery_ticks == 0 守卫：run_ccd_on_actors 已在同拍先置 >= 2，
                // 仅用上升沿 play_screen_contact_ds[off] == 0 保证基于 angle_quality 的掩护恢复惩罚不被遮蔽。
                if contact && self.state.play_screen_contact_ds[off] == 0 {
                    let rub_sign = crate::tactics::choose_screen_rub_sign(
                        (cutter.x_m, cutter.y_m),
                        (setter.x_m, setter.y_m),
                        self.geom.half_width_m,
                    );
                    let geom = crate::tactics::compute_ball_screen_geometry(
                        (cutter.x_m, cutter.y_m),
                        (setter.x_m, setter.y_m),
                        setter.facing_rad,
                        (defender.x_m, defender.y_m),
                        rim_xy,
                        rub_sign,
                    );
                    // Pure L1 geometry & kinematics: only penalize on rising-edge contact when
                    // the defender is not already cleanly on the rim-side bypass zone and has
                    // positive normal approach velocity into the screen body.
                    let def_rim_side_bypass =
                        (defender.x_m - setter.x_m) * attack_dir >= setter_scr_hw;
                    let to_scr_x = setter.x_m - defender.x_m;
                    let to_scr_y = setter.y_m - defender.y_m;
                    let to_scr_d = libm::hypot(to_scr_x, to_scr_y).max(1.0e-4);
                    let approach_speed =
                        (defender.vx_m_s * to_scr_x + defender.vy_m_s * to_scr_y) / to_scr_d;
                    if !def_rim_side_bypass {
                        if let Some(rec) =
                            screen_contact_recovery_ticks(approach_speed, geom.angle_quality)
                        {
                            ball_contact_recovery = Some((defense[d], rec));
                        }
                    }
                }
            } else if contact && (prev_offball_contact_mask & (1 << s)) == 0 {
                // 纯 L1 几何与运动学：无球掩护上升沿碰撞按相同 angle_quality 模型推导恢复时长，不被 CCD 预置遮蔽
                let rub_sign = crate::tactics::choose_screen_rub_sign(
                    (cutter.x_m, cutter.y_m),
                    (setter.x_m, setter.y_m),
                    self.geom.half_width_m,
                );
                let geom = crate::tactics::compute_ball_screen_geometry(
                    (cutter.x_m, cutter.y_m),
                    (setter.x_m, setter.y_m),
                    setter.facing_rad,
                    (defender.x_m, defender.y_m),
                    rim_xy,
                    rub_sign,
                );
                let to_scr_x = setter.x_m - defender.x_m;
                let to_scr_y = setter.y_m - defender.y_m;
                let to_scr_d = libm::hypot(to_scr_x, to_scr_y).max(1.0e-4);
                let approach_speed =
                    (defender.vx_m_s * to_scr_x + defender.vy_m_s * to_scr_y) / to_scr_d;
                if offball_rec_len < 5 {
                    if let Some(rec) =
                        screen_contact_recovery_ticks(approach_speed, geom.angle_quality)
                    {
                        offball_contact_recoveries[offball_rec_len] = (defense[d], rec);
                        offball_rec_len += 1;
                        offball_contact_rising = true;
                    }
                }
            }
        }
        let had_ball_contact_recovery = ball_contact_recovery.is_some();
        if let Some((def_r, rec)) = ball_contact_recovery {
            if def_r != ROSTER_IDX_NONE {
                let dp = &mut self.state.players[usize::from(def_r)];
                dp.contact_recovery_ticks = dp.contact_recovery_ticks.max(rec);
            }
        }
        for &(def_r, rec) in &offball_contact_recoveries[..offball_rec_len] {
            if def_r != ROSTER_IDX_NONE {
                let dp = &mut self.state.players[usize::from(def_r)];
                dp.contact_recovery_ticks = dp.contact_recovery_ticks.max(rec);
            }
        }
        let rising_screen_contact =
            (ball_contact && self.state.play_screen_contact_ds[off] == 0) || offball_contact_rising;
        self.state.screen_ready_ticks[off] = if ball_ready {
            self.state.screen_ready_ticks[off].saturating_add(1)
        } else {
            0
        };
        self.state.play_screen_contact_ds[off] = if ball_contact {
            self.state.play_screen_contact_ds[off].saturating_add(1)
        } else {
            0
        };
        let prev_screen_used = self.screen_used_this_tick;
        self.screen_used_this_tick = ball_use;
        if rising_screen_contact {
            let mut wake_mask = crate::engine::l3_cognition::harness::abort_flags::SCREEN_CONTACT;
            if ball_use || had_ball_contact_recovery {
                wake_mask |=
                    crate::engine::l3_cognition::harness::abort_flags::DEFENDER_OPENED_LANE;
            }
            self.interrupt_harnesses_on_world_event(wake_mask);
        } else if ball_use && !prev_screen_used {
            self.interrupt_harnesses_on_world_event(
                crate::engine::l3_cognition::harness::abort_flags::DEFENDER_OPENED_LANE,
            );
        }
    }
}

#[cfg(test)]
use crate::test_common as common;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config_ir::RuleSet;
    use crate::enums::{CommandSide, RuleCode};
    use crate::physics::CcdActor;

    fn scene(moving: bool) -> (SimulationEngine, [CcdActor; 2]) {
        let spec =
            super::common::make_init_spec_with_ruleset(14, RuleSet::nba_default(), "h", "a", 12);
        let mut sink = crate::model::NullSimSink;
        let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
        engine.state.game_phase = GamePhase::LiveBall;
        engine.state.possession_side = Some(CommandSide::Home);
        engine.state.ball.owner_slot = Some(0);
        engine.state.ball.ball_state = BallState::Dribble;
        let h = engine.state.team_states[0].active_lineup_slots;
        let a = engine.state.team_states[1].active_lineup_slots;
        let p = &mut engine.state.players[h[0] as usize];
        p.x_m = 6.7;
        p.y_m = -0.8;
        let setter = &mut engine.state.players[h[1] as usize];
        setter.x_m = 7.0;
        setter.y_m = 0.0;
        setter.action_state = PlayerActionState::SetScreen;
        let defender = &mut engine.state.players[a[0] as usize];
        defender.x_m = 7.55;
        defender.y_m = 0.0;
        defender.action_state = PlayerActionState::DefSlide;
        for &r in &a[1..] {
            engine.state.players[r as usize].x_m = 12.0;
            engine.state.players[r as usize].y_m = 5.0;
        }
        let actor = |slot, x, vx| CcdActor {
            slot,
            canonical_actor_id: slot as u8,
            x,
            y: 0.0,
            vx,
            vy: 0.0,
            radius: 0.26,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: 0.26,
            side_half_m: 0.26,
            inv_mass: 0.01,
            bounds: engine.geom.playable_bounds(0.26),
        };
        let actors = [
            actor(1, 7.0, if moving { 1.30 } else { 0.0 }),
            actor(5, 7.55, -1.75),
        ];
        (engine, actors)
    }

    fn observe(
        e: &mut SimulationEngine,
        pairs: &[(u8, u8)],
        from: (f64, f64),
    ) -> ScreenObservation {
        let mut a = [(0.0, 0.0); 5];
        a[0] = from;
        let xy = e.state.team_states[1].active_lineup_slots.map(|r| {
            let p = e.state.players[r as usize];
            (p.x_m, p.y_m)
        });
        e.observe_screen_tick(0, Some((1, 0)), &[], pairs, &a, &xy);
        e.screen_observations[1].unwrap()
    }

    #[test]
    fn planted_setter_contact_and_beneficiary_use_are_distinct() {
        let (mut e, mut actors) = scene(false);
        let static_beneficiary = (6.7, -0.8);
        let empty = observe(&mut e, &[], static_beneficiary);
        assert!(empty.ready && !empty.contact && !empty.used);
        let pairs = e.run_ccd_on_actors(&mut actors);
        assert!(pairs
            .as_slice()
            .iter()
            .any(|&(a, b)| (a, b) == (1, 5) || (a, b) == (5, 1)));
        let stopped = observe(&mut e, pairs.as_slice(), static_beneficiary);
        assert!(stopped.ready && stopped.contact && !stopped.used);
        let passing_route = observe(&mut e, pairs.as_slice(), (5.9, -0.8));
        assert!(passing_route.ready && passing_route.contact && passing_route.used);
        let rejected = observe(&mut e, pairs.as_slice(), (7.2, -0.2));
        assert!(rejected.contact && !rejected.used);
    }

    #[test]
    fn onball_screen_ends_at_windup_and_transfer_but_other_cutter_stays_eligible() {
        for transfer in [false, true] {
            let (mut e, _) = scene(false);
            let line = e.state.team_states[0].active_lineup_slots;
            e.player_harnesses[1].intent.kind =
                crate::engine::l3_cognition::harness::IntentKind::SetScreen;
            e.player_harnesses[1].intent.target_slot = 0;
            e.player_harnesses[2].intent.kind =
                crate::engine::l3_cognition::harness::IntentKind::SetScreen;
            e.player_harnesses[2].intent.target_slot = 4;
            e.state.players[line[2] as usize].action_state = PlayerActionState::SetScreen;
            e.state.screen_ready_ticks[0] = 4;
            e.state.play_screen_contact_ds[0] = 1;
            assert!(e.screen_has_live_handler(0, 0));
            if transfer {
                e.state.ball.owner_slot = Some(3);
            } else {
                e.state.players[line[0] as usize].shot_windup_ticks = 3;
            }
            assert!(!e.screen_has_live_handler(0, 0));
            e.revoke_onball_screen(0, 0);
            assert_eq!(e.state.screen_ready_ticks[0], 0);
            assert_eq!(e.state.play_screen_contact_ds[0], 0);
            assert_eq!(
                e.state.players[line[1] as usize].action_state,
                PlayerActionState::Idle
            );
            assert_eq!(
                e.state.players[line[2] as usize].action_state,
                PlayerActionState::SetScreen
            );
            assert!(e.screen_beneficiary_available(line[4]));
        }
    }

    #[test]
    fn moving_screen_contact_is_foulable_not_usable() {
        let (mut e, mut actors) = scene(true);
        let pairs = e.run_ccd_on_actors(&mut actors);
        let result = observe(&mut e, pairs.as_slice(), (6.1, -0.8));
        assert!(!result.ready && !result.contact && !result.used);
        // The public frame must never present an internal moving attempt as
        // a planted screen; keep the internal action for referee evaluation.
        let setter = e.state.team_states[0].active_lineup_slots[1] as usize;
        let (vx, vy) = (
            e.state.players[setter].vx_m_s,
            e.state.players[setter].vy_m_s,
        );
        e.state.players[setter].vx_m_s = 1.25;
        let (frame, _) = e.build_frames(1);
        assert_eq!(
            frame.players[1].visible_action,
            PlayerActionState::Jog as u8
        );
        assert_eq!(frame.players[1].public_flags & 0x02, 0);
        e.state.players[setter].vx_m_s = vx;
        e.state.players[setter].vy_m_s = vy;
        e.debug_referee_override = Some(crate::engine::RefereeOverride::MovingScreen);
        assert!(e
            .evaluate_live_contact_fouls(0, 1, pairs.as_slice())
            .unwrap());
        assert_eq!(
            e.state
                .active_pending_ruling
                .as_ref()
                .unwrap()
                .perceived_call
                .rule_code,
            RuleCode::FOUL_ILLEGAL_SCREEN
        );
    }
}
