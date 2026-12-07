//! Native strict policy adapters. Legacy call sites remain the fallback when unbound.

use super::{decision, offense::OffensePlan, OffBallScreen, SimulationEngine};
use crate::config_ir::PlayActionKindV2;
use crate::intent::{MoveCommitment, MoveWindow, ObservedPlay, OffBallMoveIntent, OffBallRoute};
use crate::offball::{
    plan_offball, MoveTarget, OffBallActor, OffBallJob, OffBallRequest, StrictOffBallObservation,
};
use crate::perception::request::{observed_contest, ContestIntent, ShotMotionObservation};
use crate::perception::{project_player_observation, AssignedRole, CoachInstruction, PlayerMemory};
use crate::screen_intent::{OwnScreenFacts, ScreenDirective, ScreenProgress};
use crate::{CommandSide, PlayerActionState};

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct StrictActorState {
    pub(crate) memory: PlayerMemory,
    pub(crate) movement: MoveCommitment,
    pub(crate) screen: ScreenProgress,
    pub(crate) assignment: Option<CoachInstruction>,
    pub(crate) contact_tick: Option<u32>,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct StrictPolicyState {
    pub(crate) actors: [Option<Box<StrictActorState>>; 30],
}

impl StrictPolicyState {
    pub(crate) fn valid_at(&self, completed_tick: u32) -> bool {
        self.actors.iter().any(Option::is_some)
            && self.actors.iter().enumerate().all(|(roster, a)| {
                a.as_ref().is_none_or(|actor| {
                    let roster = roster as u8;
                    actor.memory.valid_at(roster, completed_tick)
                        && actor.movement.valid_at(completed_tick)
                        && actor.screen.valid_at(roster, completed_tick)
                        && actor.contact_tick.is_none_or(|t| t <= completed_tick)
                        && actor.assignment.is_none_or(|a| {
                            let anchor = match a.role {
                                AssignedRole::Space { anchor_m }
                                | AssignedRole::Cut { anchor_m } => anchor_m,
                                AssignedRole::Screen {
                                    anchor_m,
                                    beneficiary,
                                } => {
                                    if beneficiary == roster || beneficiary / 15 != roster / 15 {
                                        return false;
                                    }
                                    anchor_m
                                }
                            };
                            a.recipient == roster
                                && a.sent_tick <= completed_tick
                                && a.expires_at_tick > a.sent_tick
                                && anchor.into_iter().all(f64::is_finite)
                        })
                })
            })
    }
}

const SCREEN_RELEASE_CANDIDATES: [OffBallMoveIntent; 5] = [
    OffBallMoveIntent {
        route: OffBallRoute::RollToRim,
        commit_ticks: 10,
    },
    OffBallMoveIntent {
        route: OffBallRoute::ShortRoll,
        commit_ticks: 10,
    },
    OffBallMoveIntent {
        route: OffBallRoute::PopOut,
        commit_ticks: 10,
    },
    OffBallMoveIntent {
        route: OffBallRoute::Slip,
        commit_ticks: 10,
    },
    OffBallMoveIntent {
        route: OffBallRoute::GortatRoute,
        commit_ticks: 10,
    },
];

pub(super) struct StrictOffballSlots<'a> {
    pub(super) off: usize,
    pub(super) enabled: [bool; 5],
    pub(super) engine_owned: [bool; 5],
    pub(super) must_exit: &'a [bool; 5],
}

impl SimulationEngine {
    pub(super) fn uses_strict_offball(&self, team: usize, roster: u8) -> bool {
        roster < 30
            && (self
                .intent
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

    /// Slots whose strict off-ball policy is asked. The committed holder is the
    /// only exclusion: the in-flight receiver is a hidden orchestration fact, so
    /// asking them is not conditional on it. Execution still keeps the catch
    /// target (passed as engine-owned below).
    pub(super) fn strict_offball_slots(&self, team: usize, handler: Option<usize>) -> [bool; 5] {
        core::array::from_fn(|slot| {
            let roster = self.state.team_states[team].active_lineup_slots[slot];
            Some(slot) != handler && self.uses_strict_offball(team, roster)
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
        let actor = self
            .intent
            .strict_policy
            .get_or_insert_with(Box::default)
            .actors[usize::from(roster)]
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

    /// A committed stoppage is a fact every actor can hear: no off-ball route
    /// survives it. Idempotent, and it needs no extra checkpoint field because
    /// the phase itself carries the fact.
    pub(super) fn release_routes_on_committed_stoppage(&mut self) {
        if !self.state.game_phase.is_committed_stoppage() {
            return;
        }
        if let Some(strict) = self.intent.strict_policy.as_mut() {
            for actor in strict.actors.iter_mut().flatten() {
                if actor.movement.active().is_some() {
                    actor.movement = MoveCommitment::default();
                }
            }
        }
    }

    /// The actor's own role in the active play phase, expressed only as the
    /// target and task that actor needs. Static spacing and cut roles are
    /// delivered as `Space`/`Cut`; a screen stays a screen; roll/handoff actions
    /// have no separately delivered instruction yet. The team graph and other
    /// players' roles are never part of this payload.
    pub(super) fn offball_role_instruction(
        &self,
        off: usize,
        slot: usize,
        attack_dir: f64,
    ) -> Option<AssignedRole> {
        if self.state.ball.owner_slot == Some((off * 5 + slot) as u8) {
            return None;
        }
        if let Some(action) = self.active_play_graph_action(off, slot) {
            let (x, y) = crate::tactics::resolve_anchor_coord(
                &self.geom,
                action.anchor_kind,
                action.side_tag,
                action.dx_m,
                action.dy_m,
                attack_dir,
                self.state.play_mirrored[off],
            );
            let (ax, ay) = self.geom.inbounds_nav_bounds(0.85).clamp(x, y);
            let anchor_m = [ax, ay];
            return match action.action_kind {
                PlayActionKindV2::SpaceAnchor
                | PlayActionKindV2::DribbleHold
                | PlayActionKindV2::ZoneHighLow => Some(AssignedRole::Space { anchor_m }),
                PlayActionKindV2::OffballCut | PlayActionKindV2::Backdoor => {
                    Some(AssignedRole::Cut { anchor_m })
                }
                _ => None,
            };
        }

        // V1 compiled playbooks are still the configured source of most actual
        // five-out/high-post sets. Their static SpaceAnchor, DribbleHold, and
        // HoverPaint duties carry the same semantic anchor tuple; do not infer
        // a screen or roll assignment here, since those have separate engine
        // execution contracts.
        let phase = self.active_play_phase(off)?;
        let role = self.state.slot_bindings[off].role_for_slot(slot)?;
        let (kind, anchor_kind, side_tag, _, dx_m, dy_m, _) = phase.actions[role.min(4)];
        let role_kind = match kind {
            0 | 1 => 0,
            4 => 1,
            _ => return None,
        };
        let (x, y) = crate::tactics::resolve_anchor_coord(
            &self.geom,
            anchor_kind,
            side_tag,
            dx_m,
            dy_m,
            attack_dir,
            self.state.play_mirrored[off],
        );
        let (x, y) = self.geom.inbounds_nav_bounds(0.85).clamp(x, y);
        Some(if role_kind == 0 {
            AssignedRole::Space { anchor_m: [x, y] }
        } else {
            AssignedRole::Cut { anchor_m: [x, y] }
        })
    }

    fn resolve_strict_offball(
        policy: decision::ResolvedPolicy<'_, decision::StrictOffBall>,
        request: OffBallRequest<'_>,
        slot: usize,
        lanes: &[Option<crate::offball::TransitionLaneCue>; 5],
        directives: &[Option<ScreenDirective>; 5],
    ) -> Option<OffBallMoveIntent> {
        let observation = StrictOffBallObservation {
            player: request.observation.clone(),
            own_intent: request.own_intent,
            own_transition_lane: lanes[slot],
        };
        let legacy_release = match directives[slot] {
            Some(ScreenDirective::Released(route)) => Some(OffBallMoveIntent {
                route,
                commit_ticks: 10,
            }),
            _ => None,
        };
        let releasing = legacy_release.is_some();
        let candidates = if releasing {
            &SCREEN_RELEASE_CANDIDATES[..]
        } else {
            &[]
        };
        decision::decide_without_rng(
            policy,
            &observation,
            candidates,
            &legacy_release,
            |fallback| *fallback,
            |proposal| proposal.route.is_finite() && (!releasing || candidates.contains(proposal)),
        )
        .ok()
        .flatten()
    }

    /// Strict-policy off-ball adapter for non-legacy off-ball bindings.
    /// Legacy slots stay untouched when `enabled[slot]` is false.
    pub(super) fn apply_strict_offball(
        &mut self,
        slots: StrictOffballSlots<'_>,
        on_ball_screen: Option<(usize, usize)>,
        offball_screens: &[OffBallScreen],
        plans: &mut [Option<OffensePlan>; 10],
    ) {
        let StrictOffballSlots {
            off,
            enabled,
            engine_owned,
            must_exit,
        } = slots;
        let side = if off == 0 {
            CommandSide::Home
        } else {
            CommandSide::Away
        };
        let dir = crate::rules::attack_direction(self.state.quarter, off);
        let tick = self.state.sim_tick;
        let lineup = self.state.team_states[off].active_lineup_slots;
        // Committed control: whoever holds the ball no longer runs an off-ball
        // route. `strict_offball_slots` excludes the holder before the window is
        // consulted, so the kernel clears that intent here instead of on the
        // next window read (which may never happen while they hold).
        let holder = self
            .state
            .ball
            .owner_slot
            .filter(|slot| usize::from(*slot) / 5 == off)
            .map(|slot| usize::from(slot) % 5);
        // Personal role instructions are frozen with every other input, before any
        // policy runs. Each actor sees only its own role and anchor.
        let mut roles = [None; 5];
        let mut lanes = [None; 5];
        for slot in 0..5 {
            if enabled[slot] {
                roles[slot] = self.offball_role_instruction(off, slot, dir);
                // A locked fast-break lane is a personal fact of this transition,
                // not part of the play graph or another actor's duty.
                lanes[slot] = self.transition_lane_cue(off, slot);
            }
        }
        let policies = &self.policies;
        let strict = self.intent.strict_policy.get_or_insert_with(Box::default);
        if let Some(slot) = holder {
            let r = lineup[slot];
            if r != crate::ROSTER_IDX_NONE {
                if let Some(actor) = strict.actors[usize::from(r)].as_mut() {
                    // The route is an off-ball intent; an in-flight action keeps
                    // the kernel's ownership through its own contract.
                    actor.movement = MoveCommitment::default();
                }
            }
        }
        let mut views = core::array::from_fn::<_, 5, _>(|_| None);
        let mut plays = [ObservedPlay::Continuing; 5];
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
            let current = actor.assignment;
            if let Some(beneficiary) = assignment {
                if !current.is_some_and(|a| a.expires_at_tick > tick && matches!(a.role, AssignedRole::Screen { beneficiary: b, .. } if b == beneficiary)) {
                    // Coach sends only an actor-specific anchor and teammate identity.
                    let p = &self.state.players[usize::from(beneficiary)];
                    let flank = if p.y_m < 0.0 { -1.0 } else { 1.0 };
                    let (x, y) = self
                        .geom
                        .inbounds_nav_bounds(0.85)
                        .clamp(p.x_m + dir * 1.9, p.y_m + flank * 0.9);
                    actor.assignment = Some(CoachInstruction {
                        recipient: roster,
                        sent_tick: tick,
                        expires_at_tick: tick.saturating_add(25),
                        role: AssignedRole::Screen {
                            anchor_m: [x, y],
                            beneficiary,
                        },
                    });
                }
            } else if let Some(role) = roles[slot] {
                let unchanged = current
                    .filter(|a| a.expires_at_tick > tick && same_assigned_role(&a.role, &role));
                actor.assignment = match unchanged {
                    // Same task: extend the horizon without pretending a new
                    // instruction was sent, so the accepting player keeps its route.
                    Some(a) if a.expires_at_tick <= tick.saturating_add(5) => {
                        Some(CoachInstruction {
                            expires_at_tick: tick.saturating_add(25),
                            ..a
                        })
                    }
                    Some(_) => unchanged,
                    None => Some(CoachInstruction {
                        recipient: roster,
                        sent_tick: tick,
                        expires_at_tick: tick.saturating_add(25),
                        role,
                    }),
                };
            } else if let Some(previous) = current {
                actor.assignment = None;
                // A withdrawn Space/Cut is a personal interruption: drop the route
                // so the next window starts from the new facts instead of walking
                // to an anchor nobody assigned any more.
                if !matches!(previous.role, AssignedRole::Screen { .. }) {
                    actor.movement = MoveCommitment::default();
                }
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
            // Only a committed stoppage interrupts an accepted route; a pending
            // whistle or review is not a fact the actor may act on yet.
            let play = if view.play_stopped {
                ObservedPlay::Stopped
            } else {
                ObservedPlay::Continuing
            };
            plays[slot] = play;
            windows[slot] = actor.movement.open_window(&view, play, in_flight);
            if !in_flight {
                directives[slot] = actor.screen.advance(
                    &view,
                    OwnScreenFacts {
                        planted: p.action_state == PlayerActionState::SetScreen
                            && libm::hypot(p.vx_m_s, p.vy_m_s) <= 0.75,
                        felt_contact: actor.contact_tick.and_then(|t| t.checked_add(1))
                            == Some(tick),
                        forced_exit: must_exit[slot],
                    },
                );
            }
            views[slot] = Some(view);
        }
        let jobs = core::array::from_fn(|slot| {
            let roster = lineup[slot];
            let p = self.state.players.get(usize::from(roster))?;
            let (x, y, _, tempo, _) = plans[off * 5 + slot]?;
            let fixed_target = MoveTarget { xy: [x, y], tempo };
            let fixed = OffBallJob::Fixed(fixed_target);
            let job = match (&views[slot], windows[slot], directives[slot]) {
                // The kernel owns an in-flight atomic action (often a catch). Ask
                // from the same personal observation anyway, but neither admit
                // the result to arbitration nor alter the execution target.
                (Some(view), MoveWindow::EngineOwned, _) => OffBallJob::ObserveThenFixed {
                    target: fixed_target,
                    observation: view,
                },
                // The kernel keeps this target, but the actor is still asked:
                // the reason stays in execution, not in the request.
                (Some(view), MoveWindow::Request, _) if must_exit[slot] || engine_owned[slot] => {
                    OffBallJob::ObserveThenFixed {
                        target: fixed_target,
                        observation: view,
                    }
                }
                (_, _, _) if must_exit[slot] => fixed,
                (
                    Some(_),
                    MoveWindow::Request | MoveWindow::Keep(_),
                    Some(ScreenDirective::Move(OffBallRoute::ApproachScreen { anchor_m })),
                ) => OffBallJob::Fixed(MoveTarget {
                    xy: anchor_m,
                    tempo: 0.66,
                }),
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
                        own_intent: None,
                    })
                }
                (Some(_), MoveWindow::Keep(active), _) => OffBallJob::Keep(active),
                (Some(view), MoveWindow::Request, directive) => OffBallJob::Ask(OffBallRequest {
                    observation: view,
                    own_intent: if matches!(directive, Some(ScreenDirective::Released(_))) {
                        None
                    } else {
                        strict.actors[usize::from(roster)]
                            .as_ref()
                            .and_then(|a| a.movement.active())
                    },
                }),
                _ => fixed,
            };
            Some(OffBallActor {
                roster,
                position_m: [p.x_m, p.y_m],
                job,
            })
        });
        let policy_side = Self::policy_side(off);
        let resolved = plan_offball(&self.geom, side, self.state.quarter, jobs, |request| {
            let roster = request.observation.own.roster;
            let slot = lineup.iter().position(|&bound| bound == roster)?;
            let policy =
                policies.at_actor::<decision::StrictOffBall>(policy_side, roster, Some(slot as u8));
            Self::resolve_strict_offball(policy, request, slot, &lanes, &directives)
        });
        for slot in 0..5 {
            if !enabled[slot]
                || engine_owned[slot]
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
            if must_exit[slot] || matches!(directives[slot], Some(ScreenDirective::Move(_))) {
                actor.movement = MoveCommitment::default();
            } else if let Some(proposal) = output.proposed {
                if matches!(directives[slot], Some(ScreenDirective::Released(_)))
                    && actor.movement.active().is_some_and(|active| {
                        matches!(active.route, OffBallRoute::ApproachScreen { .. })
                    })
                {
                    actor.movement = MoveCommitment::default();
                }
                actor.movement.accept(view, plays[slot], false, proposal);
            }
            let planted = self.state.players[usize::from(lineup[slot])].action_state
                == PlayerActionState::SetScreen;
            let action = if must_exit[slot] {
                // The paint/legality exit owns this movement. Clear the screen
                // action while the actor leaves, then the preserved assignment
                // can approach and plant again on a later tick.
                None
            } else {
                match directives[slot] {
                    Some(ScreenDirective::Plant(_)) => Some(PlayerActionState::SetScreen),
                    Some(ScreenDirective::Hold) if planted => Some(PlayerActionState::SetScreen),
                    _ => None,
                }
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
        let Some(state) = self.intent.strict_policy.as_mut() else {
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

/// Same delivered task, allowing for floating-point anchor resolution.
fn same_assigned_role(left: &AssignedRole, right: &AssignedRole) -> bool {
    let close =
        |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).abs() <= 1.0e-9 && (a[1] - b[1]).abs() <= 1.0e-9;
    match (left, right) {
        (AssignedRole::Space { anchor_m: a }, AssignedRole::Space { anchor_m: b })
        | (AssignedRole::Cut { anchor_m: a }, AssignedRole::Cut { anchor_m: b }) => close(*a, *b),
        (
            AssignedRole::Screen {
                anchor_m: a,
                beneficiary: ab,
            },
            AssignedRole::Screen {
                anchor_m: b,
                beneficiary: bb,
            },
        ) => ab == bb && close(*a, *b),
        _ => false,
    }
}
