//! Native strict policy adapters. Legacy call sites remain the fallback when unbound.

use super::{decision, offense::OffensePlan, OffBallScreen, SimulationEngine};
use crate::intent::{MoveCommitment, MoveWindow, ObservedPlay, OffBallMoveIntent, OffBallRoute};
use crate::offball::{
    plan_offball, MoveTarget, OffBallActor, OffBallJob, OffBallRequest, StrictOffBallObservation,
};
use crate::perception::request::{observed_contest, ContestIntent, ShotMotionObservation};
use crate::perception::{project_player_observation, AssignedRole, CoachInstruction, PlayerMemory};
use crate::screen_intent::{OwnScreenFacts, ScreenDirective, ScreenProgress};
use crate::{CommandSide, PlayerActionState};

#[derive(Debug, Default, Clone)]
pub(super) struct StrictActorState {
    pub(super) memory: PlayerMemory,
    pub(super) movement: MoveCommitment,
    pub(super) screen: ScreenProgress,
    pub(super) assignment: Option<CoachInstruction>,
    pub(super) contact_tick: Option<u32>,
}

#[derive(Debug, Default, Clone)]
pub(super) struct StrictPolicyState {
    pub(super) actors: [Option<Box<StrictActorState>>; 30],
}

impl SimulationEngine {
    pub(super) fn uses_strict_offball(&self, team: usize, roster: u8) -> bool {
        roster < 30
            && (self
                .strict_policy
                .as_ref()
                .and_then(|state| state.actors[usize::from(roster)].as_ref())
                .and_then(|actor| actor.movement.active())
                .is_some_and(|active| self.state.sim_tick < active.until_tick)
                || !self
                    .policies
                    .at_actor::<decision::StrictOffBall>(
                        Self::policy_side(team),
                        roster,
                        self.player_policy_slot(roster),
                    )
                    .is_legacy())
    }

    pub(super) fn strict_offball_slots(
        &self,
        team: usize,
        handler: Option<usize>,
        receiver: Option<usize>,
    ) -> [bool; 5] {
        core::array::from_fn(|slot| {
            let roster = self.state.team_states[team].active_lineup_slots[slot];
            Some(slot) != handler
                && Some(slot) != receiver
                && self.uses_strict_offball(team, roster)
        })
    }

    pub(super) fn strict_shot_motion(&mut self, team: usize, roster: u8) -> Option<bool> {
        let policy = self.policies.at_actor::<decision::StrictShotMotion>(
            Self::policy_side(team),
            roster,
            self.player_policy_slot(roster),
        );
        if policy.is_legacy() {
            return None;
        }
        let actor = self.strict_policy.get_or_insert_with(Box::default).actors[usize::from(roster)]
            .get_or_insert_with(Box::default);
        let Some(player) = project_player_observation(&self.state, roster, &mut actor.memory, None)
        else {
            return Some(false);
        };
        let Some(request) = observed_contest(&player) else {
            return Some(false);
        };
        let candidates = request.candidates();
        let observation = ShotMotionObservation {
            player: player.clone(),
            trigger: request.trigger,
        };
        let selected = decision::decide_without_rng(
            policy,
            &observation,
            candidates,
            &(),
            |_| None,
            |intent| candidates.contains(intent),
        );
        Some(matches!(selected, Ok(Some(ContestIntent::Jump))))
    }

    pub(super) fn apply_strict_offball(
        &mut self,
        off: usize,
        enabled: [bool; 5],
        must_exit: &[bool; 5],
        on_ball_screen: Option<(usize, usize)>,
        offball_screens: &[OffBallScreen],
        plans: &mut [Option<OffensePlan>; 10],
    ) {
        let side = if off == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let dir = if off == 0 { 1.0 } else { -1.0 };
        let tick = self.state.sim_tick;
        let lineup = self.state.team_states[off].active_lineup_slots;
        let policies = &self.policies;
        let strict = self.strict_policy.get_or_insert_with(Box::default);
        let mut views = core::array::from_fn::<_, 5, _>(|_| None);
        let mut windows = [MoveWindow::Inactive; 5];
        let mut directives = [None; 5];
        // Freeze all personal inputs before invoking any policy or modifying any plan.
        for slot in 0..5 {
            if !enabled[slot] {
                continue;
            }
            let roster = lineup[slot];
            let actor = strict.actors[usize::from(roster)].get_or_insert_with(Box::default);
            let assignment = on_ball_screen
                .filter(|&(s, _)| s == slot)
                .map(|(_, b)| b)
                .or_else(|| {
                    offball_screens
                        .iter()
                        .find(|s| s.screener_pos == slot)
                        .map(|s| s.cutter_pos)
                })
                .and_then(|b| lineup.get(b).copied())
                .filter(|&r| r < 30);
            if let Some(beneficiary) = assignment {
                if !actor.assignment.is_some_and(|a| a.expires_at_tick > tick && matches!(a.role, AssignedRole::Screen { beneficiary: b, .. } if b == beneficiary)) {
                    // Coach sends only an actor-specific anchor and teammate identity.
                    let p = &self.state.players[usize::from(beneficiary)];
                    let flank = if p.y_m < 0.0 { -1.0 } else { 1.0 };
                    let (x, y) = self.geom.inbounds_nav_bounds(0.85).clamp(p.x_m + dir * 1.9, p.y_m + flank * 0.9);
                    actor.assignment = Some(CoachInstruction {
                        recipient: roster, sent_tick: tick, expires_at_tick: tick.saturating_add(25),
                        role: AssignedRole::Screen { anchor_m: [x, y], beneficiary },
                    });
                }
            } else {
                actor.assignment = None;
            }
            let Some(view) = project_player_observation(
                &self.state,
                roster,
                &mut actor.memory,
                actor.assignment,
            ) else {
                continue;
            };
            let p = &self.state.players[usize::from(roster)];
            let in_flight = p.z_m > 0.0
                || p.vz_m_s > 0.0
                || p.shot_windup_ticks > 0
                || p.action_timer_ds > 0
                    && matches!(
                        p.action_state,
                        PlayerActionState::Catch
                            | PlayerActionState::Drive
                            | PlayerActionState::Pass
                    );
            windows[slot] = actor
                .movement
                .open_window(&view, ObservedPlay::Continuing, in_flight);
            if !in_flight {
                directives[slot] = actor.screen.advance(
                    &view,
                    OwnScreenFacts {
                        planted: p.action_state == PlayerActionState::SetScreen
                            && libm::hypot(p.vx_m_s, p.vy_m_s) <= 0.75,
                        felt_contact: actor.contact_tick.and_then(|t| t.checked_add(1))
                            == Some(tick),
                    },
                );
            }
            views[slot] = Some(view);
        }
        let jobs = core::array::from_fn(|slot| {
            let roster = lineup[slot];
            let p = self.state.players.get(usize::from(roster))?;
            let (x, y, _, tempo, _) = plans[off * 5 + slot]?;
            let fixed = OffBallJob::Fixed(MoveTarget { xy: [x, y], tempo });
            let job = match (&views[slot], windows[slot], directives[slot]) {
                (_, _, _) if must_exit[slot] => fixed,
                (
                    Some(view),
                    MoveWindow::Request | MoveWindow::Keep(_),
                    Some(ScreenDirective::Plant(_) | ScreenDirective::Hold),
                ) => OffBallJob::Fixed(MoveTarget {
                    xy: [view.own.position_m[0], view.own.position_m[1]],
                    tempo: 0.0,
                }),
                (Some(view), MoveWindow::Keep(active), Some(ScreenDirective::Released(_)))
                    if matches!(active.route, OffBallRoute::ApproachScreen { .. }) =>
                {
                    OffBallJob::Ask(OffBallRequest {
                        observation: view,
                        own_intent: Some(active),
                    })
                }
                (Some(_), MoveWindow::Keep(active), _) => OffBallJob::Keep(active),
                (Some(view), MoveWindow::Request, _) => OffBallJob::Ask(OffBallRequest {
                    observation: view,
                    own_intent: strict.actors[usize::from(roster)]
                        .as_ref()
                        .and_then(|a| a.movement.active()),
                }),
                _ => fixed,
            };
            Some(OffBallActor {
                roster,
                position_m: [p.x_m, p.y_m],
                job,
            })
        });
        let resolved = plan_offball(&self.geom, side, jobs, |request| {
            let roster = request.observation.own.roster;
            let slot = usize::from(self.state.players[usize::from(roster)].on_court_slot? % 5);
            // Screen progress is a personal, semantically explicit interruption.
            if let Some(ScreenDirective::Released(route)) = directives[slot] {
                return Some(OffBallMoveIntent {
                    route,
                    commit_ticks: 10,
                });
            }
            let observation = StrictOffBallObservation {
                player: request.observation.clone(),
                own_intent: request.own_intent,
            };
            let policy = policies.at_actor::<decision::StrictOffBall>(
                Self::policy_side(off),
                roster,
                Some(slot as u8),
            );
            decision::decide_without_rng(
                policy,
                &observation,
                &[],
                &(),
                |_| None,
                |p| p.route.is_finite(),
            )
            .ok()
            .flatten()
        });
        for slot in 0..5 {
            if !enabled[slot]
                || must_exit[slot]
                || matches!(
                    windows[slot],
                    MoveWindow::EngineOwned | MoveWindow::Inactive
                )
            {
                continue;
            }
            let (Some(output), Some(view)) = (resolved[slot], views[slot].as_ref()) else {
                continue;
            };
            let actor = strict.actors[usize::from(lineup[slot])]
                .as_mut()
                .expect("strict observation has state");
            if let Some(proposal) = output.proposed {
                if matches!(directives[slot], Some(ScreenDirective::Released(_)))
                    && actor.movement.active().is_some_and(|active| {
                        matches!(active.route, OffBallRoute::ApproachScreen { .. })
                    })
                {
                    actor.movement = MoveCommitment::default();
                }
                actor
                    .movement
                    .accept(view, ObservedPlay::Continuing, false, proposal);
            }
            let planted = self.state.players[usize::from(lineup[slot])].action_state
                == PlayerActionState::SetScreen;
            let action = match directives[slot] {
                Some(ScreenDirective::Plant(_)) => Some(PlayerActionState::SetScreen),
                Some(ScreenDirective::Hold) if planted => Some(PlayerActionState::SetScreen),
                _ => None,
            };
            let [x, y] = output.target.xy;
            plans[off * 5 + slot] = Some((x, y, action, output.target.tempo, false));
        }
    }

    pub(super) fn record_strict_screen_contacts(
        &mut self,
        off: usize,
        enabled: [bool; 5],
        pairs: &[(u8, u8)],
    ) {
        let Some(state) = self.strict_policy.as_mut() else {
            return;
        };
        for (pos, enabled) in enabled.into_iter().enumerate() {
            if !enabled {
                continue;
            }
            let slot = (off * 5 + pos) as u8;
            let roster = self.state.team_states[off].active_lineup_slots[pos];
            let Some(actor) = state.actors[usize::from(roster)].as_mut() else {
                continue;
            };
            let p = &self.state.players[usize::from(roster)];
            if p.action_state == PlayerActionState::SetScreen
                && pairs.iter().any(|&(a, b)| {
                    (a == slot && usize::from(b) / 5 != off)
                        || (b == slot && usize::from(a) / 5 != off)
                })
            {
                actor.contact_tick = Some(self.state.sim_tick);
            }
        }
    }
}
