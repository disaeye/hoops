//! Physical observations for one tick of a scripted screen. Geometry sets up
//! the screen; a defender contact and a beneficiary's route are separate facts.
use super::{OffBallScreen, SimulationEngine};
use crate::enums::{BallState, GamePhase, PlayerActionState, ROSTER_IDX_NONE};
use crate::state::ScreenReadinessPair;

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
    pub(super) fn screen_beneficiary_available(&self, roster: u8) -> bool {
        if roster == ROSTER_IDX_NONE || self.state.game_phase != GamePhase::LiveBall {
            return false;
        }
        let p = &self.state.players[usize::from(roster)];
        p.z_m <= 0.02
            && p.vz_m_s <= 0.0
            && p.shot_windup_ticks == 0
            && !matches!(
                p.action_state,
                PlayerActionState::ShootJumper | PlayerActionState::Layup | PlayerActionState::Dunk
            )
            && !self.player_has_pending_shot(roster)
    }

    pub(super) fn screen_has_live_handler(&self, off: usize, slot: usize) -> bool {
        self.state.ball.owner_slot == Some((off * 5 + slot) as u8)
            && matches!(
                self.state.ball.ball_state,
                BallState::Held | BallState::Dribble
            )
            && self
                .screen_beneficiary_available(self.state.team_states[off].active_lineup_slots[slot])
    }

    pub(super) fn revoke_onball_screen(&mut self, off: usize, former_handler: usize) {
        self.state.screen_ready_ticks[off] = 0;
        self.state.screen_readiness_pair[off] = ScreenReadinessPair::default();
        self.state.play_screen_contact_ds[off] = 0;
        self.screen_used_this_tick = false;
        for obs in &mut self.screen_observations {
            if obs.is_some_and(|v| v.on_ball) {
                *obs = None;
            }
        }
        if let Some(phase) = self.active_play_phase(off) {
            let play = self
                .playbooks
                .iter()
                .find(|p| p.play_id == self.state.active_play_id[off]);
            let binding = self.state.slot_bindings[off];
            for (role, action) in phase.actions.into_iter().enumerate() {
                let target_role = usize::from(action.3).min(4);
                let onball = binding.slot_for_role(target_role) == Some(former_handler)
                    || phase.actions[target_role].0 == 1
                    || play
                        .is_some_and(|pb| usize::from(pb.role_priority[0]).min(4) == target_role);
                let Some(slot) = binding.slot_for_role(role) else {
                    continue;
                };
                let r = self.state.team_states[off].active_lineup_slots[slot];
                if action.0 == 2 && onball && r != ROSTER_IDX_NONE {
                    let p = &mut self.state.players[usize::from(r)];
                    if p.action_state == PlayerActionState::SetScreen {
                        p.action_state = PlayerActionState::Idle;
                        self.transient_target_xy[5 * off + slot] = (p.x_m, p.y_m);
                    }
                }
            }
        }
    }

    pub(super) fn observe_screen_tick(
        &mut self,
        off: usize,
        ball_screen: Option<(usize, usize)>,
        offball: &[OffBallScreen],
        pairs: &[(u8, u8)],
        pre_positions: &[(f64, f64); 5],
        pre_defense: &[(f64, f64); 5],
    ) {
        #[cfg(any(test, feature = "baseline-probe"))]
        let ready_ticks_before = self.state.screen_ready_ticks[off];
        self.screen_observations = [None; 5];
        let def = 1 - off;
        let offense = self.state.team_states[off].active_lineup_slots;
        let defense = self.state.team_states[def].active_lineup_slots;
        let mut ball_ready = false;
        let mut ball_contact = false;
        let mut ball_use = false;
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
            let ready = !self.moving_screen_attempt[usize::from(sa)]
                && setter.action_state == PlayerActionState::SetScreen
                && setter.z_m <= 0.02
                && setter.vz_m_s <= 0.0
                && libm::hypot(setter.vx_m_s, setter.vy_m_s) <= 0.75;
            let sd = (def * 5 + d) as u8;
            let close = pairs
                .iter()
                .any(|&(a, b)| (a == sa && b == sd) || (a == sd && b == sa))
                || self.body_screen_contacts[usize::from(sa)] & (1 << (sd % 5)) != 0;
            let contact = ready && close;
            let (before_x, before_y) = pre_positions[b];
            let (dx, dy) = (cutter.x_m - before_x, cutter.y_m - before_y);
            let (sx, sy) = (setter.x_m - before_x, setter.y_m - before_y);
            let advanced = dx * sx + dy * sy > 0.0
                && libm::hypot(dx, dy) >= 0.12
                && (setter.x_m - cutter.x_m) * dx + (setter.y_m - cutter.y_m) * dy
                    < 0.70 * libm::hypot(dx, dy)
                && libm::hypot(cutter.x_m - setter.x_m, cutter.y_m - setter.y_m) < 2.8;
            let used = contact
                && advanced
                && libm::hypot(cutter.x_m - defender.x_m, cutter.y_m - defender.y_m) >= 1.05;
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
            }
        }
        let current_pair = ball_screen.map(|(screener, handler)| ScreenReadinessPair {
            screener_slot: Some(screener as u8),
            handler_slot: Some(handler as u8),
            possession_id: self.state.possession_id,
        });
        if ball_ready {
            if let Some(pair) = current_pair {
                if self.state.screen_readiness_pair[off].slots() == pair.slots()
                    && self.state.screen_readiness_pair[off].possession_id == pair.possession_id
                {
                    self.state.screen_ready_ticks[off] =
                        self.state.screen_ready_ticks[off].saturating_add(1);
                } else {
                    self.state.screen_readiness_pair[off] = pair;
                    self.state.screen_ready_ticks[off] = 1;
                }
            }
        } else {
            self.state.screen_ready_ticks[off] = 0;
            self.state.screen_readiness_pair[off] = ScreenReadinessPair::default();
        }
        self.state.play_screen_contact_ds[off] = if ball_contact {
            self.state.play_screen_contact_ds[off].saturating_add(1)
        } else {
            0
        };
        self.screen_used_this_tick = ball_use;
        #[cfg(any(test, feature = "baseline-probe"))]
        if super::baseline_probe::enabled() {
            let sample = if let Some((screener_slot, handler_slot)) = ball_screen {
                let observation = self.screen_observations[screener_slot];
                let screener_roster = offense[screener_slot];
                super::baseline_probe::ScreenSample {
                    tick: self.state.sim_tick,
                    possession_id: self.state.possession_id,
                    side: off as u8,
                    handler_slot: (off * 5 + handler_slot) as u8,
                    handler_roster: offense[handler_slot],
                    screener_slot: Some((off * 5 + screener_slot) as u8),
                    screener_roster: Some(screener_roster),
                    observed: screener_roster != ROSTER_IDX_NONE,
                    ready: observation.is_some_and(|value| value.ready),
                    contact: observation.is_some_and(|value| value.contact),
                    used: observation.is_some_and(|value| value.used),
                    ready_ticks_before,
                    ready_ticks_after: self.state.screen_ready_ticks[off],
                }
            } else {
                let owner = self
                    .state
                    .ball
                    .owner_slot
                    .filter(|slot| usize::from(*slot) / 5 == off);
                super::baseline_probe::ScreenSample {
                    tick: self.state.sim_tick,
                    possession_id: self.state.possession_id,
                    side: off as u8,
                    handler_slot: owner.unwrap_or(u8::MAX),
                    handler_roster: owner
                        .map_or(ROSTER_IDX_NONE, |slot| offense[usize::from(slot) % 5]),
                    screener_slot: None,
                    screener_roster: None,
                    observed: false,
                    ready: false,
                    contact: false,
                    used: false,
                    ready_ticks_before,
                    ready_ticks_after: self.state.screen_ready_ticks[off],
                }
            };
            super::baseline_probe::record_screen(sample);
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
    use crate::state::RoleBindings;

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
            e.state.active_play_id[0] = e.playbooks[0].play_id;
            e.state.slot_bindings[0] = RoleBindings::identity();
            let phase = &mut e.playbooks[0].phases[0];
            phase.actions[0].0 = 1;
            phase.actions[1].0 = 2;
            phase.actions[1].3 = 0;
            phase.actions[2].0 = 2;
            phase.actions[2].3 = 4;
            phase.actions[4].0 = 0;
            e.state.players[line[2] as usize].action_state = PlayerActionState::SetScreen;
            e.state.screen_ready_ticks[0] = 4;
            e.state.screen_readiness_pair[0] = ScreenReadinessPair {
                screener_slot: Some(2),
                handler_slot: Some(0),
                possession_id: e.state.possession_id,
            };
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
