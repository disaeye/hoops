//! Strategy-facing requests derived only from an actor's observation.
//! The candidate list is an offer, not an authoritative legality prediction.

use serde::Serialize;

use super::{BodyCue, PlayerObservation};

const CONTEST_MOTION_RANGE_M: f64 = 2.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PlayerTrigger {
    OpponentShotMotionObserved { opponent: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ContestIntent {
    StayDown,
    Jump,
}

/// Owned observation payload for a registered strict shot-motion policy.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ShotMotionObservation {
    pub player: PlayerObservation,
    pub trigger: PlayerTrigger,
}

/// The same visible inputs produce the same trigger and ordered offer. No
/// authoritative state, opponent intent, or execution result is referenced.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContestRequest<'a> {
    pub observation: &'a PlayerObservation,
    pub trigger: PlayerTrigger,
    candidates: &'static [ContestIntent],
}

impl ContestRequest<'_> {
    pub fn candidates(&self) -> &[ContestIntent] {
        self.candidates
    }

    /// Internal execution is deliberately write-only from the policy's point of
    /// view. The kernel can reject a proposal, but must not feed its reason back
    /// as part of the request, retry the callback, or change the offered mask.
    pub(crate) fn offered(&self, intent: ContestIntent) -> bool {
        self.candidates.contains(&intent)
    }
}

/// Derive a local reaction opportunity from a visible opponent holding the ball
/// and showing shooting motion. Past sightings and airborne trajectories do
/// not identify a new shot-motion opportunity.
pub fn observed_contest(observation: &PlayerObservation) -> Option<ContestRequest<'_>> {
    let opponent = observation.ball.current()?.holder?;
    let actor = observation.players.get(usize::from(opponent))?.current()?;
    if actor.side == observation.own.side || actor.body != BodyCue::ShotMotion {
        return None;
    }
    let [x, y, _] = actor.position_m;
    let [own_x, own_y, own_z] = observation.own.position_m;
    let dist = libm::hypot(x - own_x, y - own_y);
    if !dist.is_finite() || dist > CONTEST_MOTION_RANGE_M {
        return None;
    }
    let own_vz = observation.own.velocity_m_s[2];
    let candidates: &'static [ContestIntent] = if own_z <= 0.02 && own_vz <= 0.0 {
        &[ContestIntent::StayDown, ContestIntent::Jump]
    } else {
        &[ContestIntent::StayDown]
    };
    Some(ContestRequest {
        observation,
        trigger: PlayerTrigger::OpponentShotMotionObserved { opponent },
        candidates,
    })
}

/// Run a proposal once. A locally unoffered option is ignored. The callback is
/// finished before the kernel executes, and cannot observe its return value.
/// The engine remains responsible for checking real eligibility on execution.
pub fn dispatch_contest<E>(
    request: &ContestRequest<'_>,
    policy: impl FnOnce(&ContestRequest<'_>) -> Option<ContestIntent>,
    execute: impl FnOnce(ContestIntent) -> E,
) {
    if let Some(intent) = policy(request).filter(|&intent| request.offered(intent)) {
        let _ = execute(intent);
    }
}
