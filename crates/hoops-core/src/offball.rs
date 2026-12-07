//! Strict off-ball planning. Observations are collected before any policy runs;
//! neither other proposals nor arbitration results enter a policy request.

use crate::intent::{
    ActiveMoveIntent, OffBallMoveIntent, OffBallRoute, MAX_COMMIT_TICKS, MIN_COMMIT_TICKS,
};
use crate::perception::PlayerObservation;
use crate::physics::CourtGeometry;
use crate::CommandSide;

const MIN_TARGET_SEPARATION_M: f64 = 1.6;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveTarget {
    pub xy: [f64; 2],
    pub tempo: f64,
}

/// An actor's own actionable input. In particular, the previously accepted
/// intent is not the actor's resolved or displaced target.
#[derive(Debug, Clone, Copy)]
pub struct OffBallRequest<'a> {
    pub observation: &'a PlayerObservation,
    pub own_intent: Option<ActiveMoveIntent>,
}

/// The actor's own locked fast-break lane while the team is in transition.
/// Present only for a committed plan; it is not a projection of the whole
/// assignment or of anyone else's lane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionLaneCue {
    pub lane: u8,
    pub anchor_m: [f64; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct StrictOffBallObservation {
    pub player: PlayerObservation,
    pub own_intent: Option<ActiveMoveIntent>,
    pub own_transition_lane: Option<TransitionLaneCue>,
}

/// Baseline for the strict lane: follow an individual assignment, or space
/// away from a currently seen teammate holding the ball. An unseen ball does
/// not reveal its position via a fallback target.
pub fn local_spacing(view: &StrictOffBallObservation) -> OffBallMoveIntent {
    use crate::perception::AssignedRole;
    let player = &view.player;
    let route = if let Some(lane) = view.own_transition_lane {
        // The team already committed this actor's fast-break lane; until the
        // transition ends the lane duty outranks a play's static spacing role.
        OffBallRoute::CustomSpot {
            anchor_m: lane.anchor_m,
        }
    } else if let Some(instruction) = player.instruction {
        match instruction.role {
            AssignedRole::Space { anchor_m } => OffBallRoute::Space { anchor_m },
            AssignedRole::Cut { anchor_m } => OffBallRoute::Cut { anchor_m },
            AssignedRole::Screen { anchor_m, .. } => OffBallRoute::ApproachScreen { anchor_m },
        }
    } else if let Some(holder) = player
        .ball
        .current()
        .and_then(|ball| ball.holder)
        .and_then(|roster| player.players.get(usize::from(roster)))
        .and_then(|cue| cue.current())
        .filter(|cue| cue.side == player.own.side)
    {
        let [x, y, _] = player.own.position_m;
        let [hx, hy, _] = holder.position_m;
        let d = libm::hypot(x - hx, y - hy);
        if d < 4.0 {
            let flank = if y >= hy { 1.0 } else { -1.0 };
            OffBallRoute::Space {
                anchor_m: [x, hy + flank * 4.4],
            }
        } else {
            OffBallRoute::Hold
        }
    } else {
        OffBallRoute::Hold
    };
    OffBallMoveIntent {
        route,
        commit_ticks: 7,
    }
}

#[derive(Debug, Clone, Copy)]
pub enum OffBallJob<'a> {
    /// The kernel owns this target (e.g. an in-flight action or a paint exit).
    /// The actor is still asked, but its candidate is not admitted to arbitration
    /// or reservation. The decision stays private; execution remains authoritative.
    ObserveThenFixed {
        target: MoveTarget,
        observation: &'a PlayerObservation,
    },
    Fixed(MoveTarget),
    Keep(ActiveMoveIntent),
    Ask(OffBallRequest<'a>),
}

#[derive(Debug, Clone, Copy)]
pub struct OffBallActor<'a> {
    pub roster: u8,
    pub position_m: [f64; 2],
    pub job: OffBallJob<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedOffBall {
    pub target: MoveTarget,
    /// Fresh valid semantic proposal, even if this tick's target was displaced.
    /// Accepting the same intent regardless of disputes prevents leaking a teammate's
    /// private intent through future commitment/decision-cadence changes.
    pub proposed: Option<OffBallMoveIntent>,
}

/// Collect independent proposals from prebuilt immutable observations, then
/// arbitrate within one offense. Results are indexed by the original slots and
/// consumed only by the engine. The kernel still owns final target separation,
/// paint/legal constraints, speed/turning, collision and action submission.
pub fn plan_offball(
    geom: &CourtGeometry,
    side: CommandSide,
    quarter: u8,
    actors: [Option<OffBallActor<'_>>; 5],
    mut policy: impl FnMut(OffBallRequest<'_>) -> Option<OffBallMoveIntent>,
) -> [Option<ResolvedOffBall>; 5] {
    let Some(team) = side.team_index() else {
        return [None; 5];
    };
    let dir = crate::rules::attack_direction(quarter, team);
    let mut order = [0, 1, 2, 3, 4];
    order.sort_unstable_by_key(|&idx| actors[idx].map_or(u8::MAX, |a| a.roster));
    let mut needs = [None; 5];
    for idx in order {
        let Some(actor) = actors[idx].filter(|a| {
            usize::from(a.roster) / 15 == team && a.position_m.into_iter().all(f64::is_finite)
        }) else {
            continue;
        };
        needs[idx] = Some(match actor.job {
            OffBallJob::ObserveThenFixed {
                target,
                observation,
            } => {
                if observation.own.roster == actor.roster && observation.own.side == side {
                    let _ = policy(OffBallRequest {
                        observation,
                        own_intent: None,
                    });
                }
                Candidate {
                    target,
                    priority: 0,
                    lane: false,
                    fixed: true,
                    proposed: None,
                }
            }
            OffBallJob::Fixed(target) => Candidate {
                target,
                priority: 0,
                lane: false,
                fixed: true,
                proposed: None,
            },
            OffBallJob::Keep(intent) => {
                candidate(geom, dir, actor.position_m, intent.route, true, None)
            }
            OffBallJob::Ask(request) => {
                let proposal = (request.observation.own.roster == actor.roster
                    && request.observation.own.side == side)
                    .then(|| policy(request))
                    .flatten()
                    .filter(|p| valid_proposal(*p));
                candidate(
                    geom,
                    dir,
                    actor.position_m,
                    proposal.map_or(OffBallRoute::Hold, |p| p.route),
                    false,
                    proposal,
                )
            }
        });
    }
    order.sort_unstable_by_key(|&idx| {
        (
            needs[idx].map_or(u8::MAX, |p| p.priority),
            actors[idx].map_or(u8::MAX, |a| a.roster),
            idx,
        )
    });
    let mut output = [None; 5];
    let mut reserved = [None; 5];
    for idx in order {
        let (Some(c), Some(actor)) = (needs[idx], actors[idx]) else {
            continue;
        };
        let conflicts = |target: MoveTarget, lane: bool| {
            reserved.iter().flatten().any(|&(xy, claimed_lane)| {
                (lane && claimed_lane) || distance(target.xy, xy) < MIN_TARGET_SEPARATION_M
            })
        };
        let (target, lane) = if c.fixed || !conflicts(c.target, c.lane) {
            (c.target, c.lane)
        } else {
            let [x, y] = actor.position_m;
            let near_side = if y < 0.0 { -1.0 } else { 1.0 };
            let y = near_side * (geom.paint_width_m * 0.5 + 2.0);
            let mut options = [
                [(geom.half_length_m - geom.paint_length_m - 0.9) * dir, y],
                [(geom.half_length_m - geom.paint_length_m - 2.7) * dir, y],
                [x, y],
                [(geom.half_length_m - geom.paint_length_m - 0.9) * dir, -y],
            ];
            options.sort_by(|a, b| {
                distance(*a, actor.position_m).total_cmp(&distance(*b, actor.position_m))
            });
            let alternative = options
                .into_iter()
                .map(|xy| clamp_target(geom, xy, 0.72))
                .find(|t| !geom.is_in_paint(t.xy[0], t.xy[1], dir, 0.0) && !conflicts(*t, false));
            (
                alternative.unwrap_or_else(|| clamp_target(geom, actor.position_m, 0.0)),
                false,
            )
        };
        reserved[idx] = Some((target.xy, lane));
        output[idx] = Some(ResolvedOffBall {
            target,
            proposed: c.proposed,
        });
    }
    output
}

fn valid_proposal(proposal: OffBallMoveIntent) -> bool {
    (MIN_COMMIT_TICKS..=MAX_COMMIT_TICKS).contains(&proposal.commit_ticks)
        && proposal.route.is_finite()
}

#[derive(Clone, Copy)]
struct Candidate {
    target: MoveTarget,
    priority: u8,
    lane: bool,
    fixed: bool,
    proposed: Option<OffBallMoveIntent>,
}

fn candidate(
    geom: &CourtGeometry,
    dir: f64,
    position: [f64; 2],
    route: OffBallRoute,
    committed: bool,
    proposed: Option<OffBallMoveIntent>,
) -> Candidate {
    use OffBallRoute::*;
    let flank = if position[1] < 0.0 { -1.0 } else { 1.0 };
    let (rim_x, _) = geom.rim_xy(dir);
    let elbow = (geom.half_length_m - geom.paint_length_m) * dir;
    let (xy, tempo) = match route {
        Hold => (position, 0.0),
        Space { anchor_m } | CustomSpot { anchor_m } => (anchor_m, 0.72),
        Cut { anchor_m } => (anchor_m, 0.95),
        ApproachScreen { anchor_m } => (anchor_m, 0.66),
        RollToRim | Slip => ([rim_x - dir * 0.7, flank * 0.6], 0.96),
        ShortRoll => (
            [elbow + dir * 0.75, flank * (geom.paint_width_m * 0.5 - 0.2)],
            0.88,
        ),
        PopOut => ([rim_x - dir * 5.0, flank * (geom.half_width_m - 1.0)], 0.82),
        GortatRoute => (
            [rim_x - dir * 1.5, flank * (geom.paint_width_m * 0.5 - 0.2)],
            0.88,
        ),
    };
    let target = clamp_target(geom, xy, tempo);
    let lane = matches!(route, RollToRim | ShortRoll | Slip | GortatRoute)
        || matches!(route, Cut { .. }) && geom.is_in_paint(target.xy[0], target.xy[1], dir, 0.0);
    let priority = match (route, committed, lane) {
        // Kernel-owned targets reserve first. A semantic Hold is the next fixed
        // duty, before any mobile lane/cut can claim its occupied spot.
        (Hold, _, _) => 1,
        (_, true, _) => 2,
        (ApproachScreen { .. }, false, _) => 3,
        (RollToRim | ShortRoll | Slip | GortatRoute, false, true) => 3,
        (_, false, true) => 4,
        _ => 5,
    };
    Candidate {
        target,
        priority,
        lane,
        fixed: matches!(route, Hold),
        proposed,
    }
}

fn clamp_target(geom: &CourtGeometry, xy: [f64; 2], tempo: f64) -> MoveTarget {
    let (x, y) = geom.inbounds_nav_bounds(0.85).clamp(xy[0], xy[1]);
    MoveTarget { xy: [x, y], tempo }
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    libm::hypot(a[0] - b[0], a[1] - b[1])
}
