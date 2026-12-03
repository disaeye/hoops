//! Player movement commitments are separate from atomic engine actions.

use serde::{Deserialize, Serialize};

use crate::perception::{read_finite, write_finite, PlayerObservation};
use crate::{CanonicalLeBytes, CanonicalReader, DecodeError};

pub const MIN_COMMIT_TICKS: u8 = 5;
pub const MAX_COMMIT_TICKS: u8 = 25;

/// Route semantics only. None of these variants grants contact, changes ball
/// ownership, or commits an engine animation/action state.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum OffBallRoute {
    Hold,
    Space { anchor_m: [f64; 2] },
    Cut { anchor_m: [f64; 2] },
    ApproachScreen { anchor_m: [f64; 2] },
    RollToRim,
    ShortRoll,
    PopOut,
    Slip,
    GortatRoute,
    CustomSpot { anchor_m: [f64; 2] },
}

impl OffBallRoute {
    pub fn is_finite(self) -> bool {
        match self {
            Self::Space { anchor_m }
            | Self::Cut { anchor_m }
            | Self::ApproachScreen { anchor_m }
            | Self::CustomSpot { anchor_m } => anchor_m.into_iter().all(f64::is_finite),
            _ => true,
        }
    }
}

impl CanonicalLeBytes for OffBallRoute {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        let (tag, anchor) = match *self {
            Self::Hold => (0, None),
            Self::Space { anchor_m } => (1, Some(anchor_m)),
            Self::Cut { anchor_m } => (2, Some(anchor_m)),
            Self::ApproachScreen { anchor_m } => (3, Some(anchor_m)),
            Self::RollToRim => (4, None),
            Self::ShortRoll => (5, None),
            Self::PopOut => (6, None),
            Self::Slip => (7, None),
            Self::GortatRoute => (8, None),
            Self::CustomSpot { anchor_m } => (9, Some(anchor_m)),
        };
        out.push(tag);
        if let Some(anchor) = anchor {
            write_finite(anchor, out);
        }
    }

    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(match r.read_u8()? {
            0 => Self::Hold,
            1 => Self::Space {
                anchor_m: read_finite(r)?,
            },
            2 => Self::Cut {
                anchor_m: read_finite(r)?,
            },
            3 => Self::ApproachScreen {
                anchor_m: read_finite(r)?,
            },
            4 => Self::RollToRim,
            5 => Self::ShortRoll,
            6 => Self::PopOut,
            7 => Self::Slip,
            8 => Self::GortatRoute,
            9 => Self::CustomSpot {
                anchor_m: read_finite(r)?,
            },
            value => {
                return Err(DecodeError::InvalidEnumValue {
                    field: "off-ball route",
                    value: value.into(),
                })
            }
        })
    }
}

/// A request for an already supported atomic interaction. The kernel alone
/// checks eligibility and executes it; this type is not an action-state write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InteractionIntent {
    SetScreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct OffBallMoveIntent {
    pub route: OffBallRoute,
    pub commit_ticks: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ActiveMoveIntent {
    pub route: OffBallRoute,
    pub accepted_at_tick: u32,
    /// Exclusive; acceptance on T with a five-tick commitment lasts through T+4.
    pub until_tick: u32,
    instruction_sent_tick: Option<u32>,
}

/// Judge from an official stoppage that the actor can hear or see, not a
/// pending hidden ruling or a predicted whistle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservedPlay {
    Continuing,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MoveWindow {
    /// The kernel is still executing a prior action. Keep the route untouched.
    EngineOwned,
    Inactive,
    Keep(ActiveMoveIntent),
    Request,
}

/// Engine-owned per-roster commitment. Rebinding a policy does not touch it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MoveCommitment {
    active: Option<ActiveMoveIntent>,
}

impl CanonicalLeBytes for MoveCommitment {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.active
            .map(|a| {
                (
                    a.route,
                    a.accepted_at_tick,
                    a.until_tick,
                    a.instruction_sent_tick,
                )
            })
            .write_canonical_le(out);
    }

    fn read_canonical_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let active = Option::<(OffBallRoute, u32, u32, Option<u32>)>::read_canonical_le(r)?.map(
            |(route, accepted_at_tick, until_tick, instruction_sent_tick)| ActiveMoveIntent {
                route,
                accepted_at_tick,
                until_tick,
                instruction_sent_tick,
            },
        );
        Ok(Self { active })
    }
}

impl MoveCommitment {
    pub(crate) fn valid_at(&self, completed_tick: u32) -> bool {
        self.active.is_none_or(|a| {
            a.accepted_at_tick <= completed_tick
                && a.route.is_finite()
                && a.until_tick
                    .checked_sub(a.accepted_at_tick)
                    .is_some_and(|n| {
                        (u32::from(MIN_COMMIT_TICKS)..=u32::from(MAX_COMMIT_TICKS)).contains(&n)
                    })
                && a.instruction_sent_tick
                    .is_none_or(|tick| tick <= a.accepted_at_tick)
        })
    }

    pub fn active(&self) -> Option<ActiveMoveIntent> {
        self.active
    }

    /// Resolve in-flight execution before looking at policy-usable cues. An
    /// accepted route ends at expiration or on a visible personal interruption.
    /// This return value is for orchestration, not feedback to a callback.
    pub fn open_window(
        &mut self,
        observation: &PlayerObservation,
        play: ObservedPlay,
        engine_action_in_flight: bool,
    ) -> MoveWindow {
        if engine_action_in_flight {
            return MoveWindow::EngineOwned;
        }
        if observation.own.controls_ball || play == ObservedPlay::Stopped {
            self.active = None;
            return MoveWindow::Inactive;
        }
        if let Some(active) = self.active {
            let superseded = observation.instruction.is_some_and(|instruction| {
                instruction.sent_tick
                    > active
                        .instruction_sent_tick
                        .unwrap_or(active.accepted_at_tick)
            });
            if (active.accepted_at_tick..active.until_tick).contains(&observation.tick)
                && !superseded
            {
                return MoveWindow::Keep(active);
            }
            self.active = None;
        }
        MoveWindow::Request
    }

    /// Accept a proposal after arbitration, only if the window is still open.
    /// Repeated proposals cannot renew or overwrite an active commitment.
    pub fn accept(
        &mut self,
        observation: &PlayerObservation,
        play: ObservedPlay,
        engine_action_in_flight: bool,
        proposal: OffBallMoveIntent,
    ) -> Option<ActiveMoveIntent> {
        let duration = proposal.commit_ticks;
        if !(MIN_COMMIT_TICKS..=MAX_COMMIT_TICKS).contains(&duration) || !proposal.route.is_finite()
        {
            return None;
        }
        let until_tick = observation.tick.checked_add(u32::from(duration))?;
        if self.open_window(observation, play, engine_action_in_flight) != MoveWindow::Request {
            return None;
        }
        let active = ActiveMoveIntent {
            route: proposal.route,
            accepted_at_tick: observation.tick,
            until_tick,
            instruction_sent_tick: observation
                .instruction
                .map(|instruction| instruction.sent_tick),
        };
        self.active = Some(active);
        Some(active)
    }
}
