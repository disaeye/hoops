//! Inter-tick replay boundaries and slice execution, independent of statistical counting.

pub use crate::engine::slice_runner::{
    run_period_transition, run_slice, start_slice_match, SliceBoundary, SlicePolicyOverride,
    SliceRunError, SliceRunInput, SliceRunOutput,
};

use crate::{
    BallState, CommandSide, EngineCursor, GameEndReason, GamePhase, GameState, StepStatus,
    SuspendedGameState,
};

/// The terminal tick is an anchor, not another tick to execute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReplayPosition {
    ReadyForPreTick { next_tick_to_execute: u32 },
    GameFinished { final_tick: u32 },
}

/// Physical replay segments. An opening or intermission is not a statistical possession.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReplaySegment {
    Opening,
    Play { offense: CommandSide },
    PeriodTransition,
    Finished { reason: GameEndReason },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SliceStopReason {
    PlayOpened {
        offense: CommandSide,
    },
    PossessionEnded {
        previous: CommandSide,
        next: CommandSide,
    },
    PeriodEnded,
    PeriodTransitionComplete,
    GameOver {
        reason: GameEndReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReplayBoundaryError {
    NotBetweenTicks,
    InconsistentState,
    WrongTick,
    InvalidPeriodTransition,
    AlreadyFinished,
}

/// Small routing state shared by checkpoint capture and the slice runner. The segment
/// must be carried across ticks with no new authority, e.g. during an unresolved shot or tip.
/// This is not a full checkpoint and contains no projected statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReplayBoundary {
    position: ReplayPosition,
    quarter: u8,
    segment: ReplaySegment,
}

impl ReplayBoundary {
    /// Bootstrap from the post-initialization anchor, not from an arbitrary legacy checkpoint.
    pub fn opening(state: &GameState) -> Result<Self, ReplayBoundaryError> {
        let position = replay_position(state)?;
        let ReplayPosition::ReadyForPreTick {
            next_tick_to_execute: 1,
        } = position
        else {
            return Err(ReplayBoundaryError::InconsistentState);
        };
        if state.quarter != 1 || state.game_phase != GamePhase::JumpBall {
            return Err(ReplayBoundaryError::InconsistentState);
        }
        Ok(Self {
            position,
            quarter: state.quarter,
            segment: ReplaySegment::Opening,
        })
    }

    pub fn position(&self) -> ReplayPosition {
        self.position
    }
    pub fn quarter(&self) -> u8 {
        self.quarter
    }
    pub fn segment(&self) -> ReplaySegment {
        self.segment
    }

    pub(crate) fn restore_position(
        state: &GameState,
        quarter: u8,
        segment: ReplaySegment,
    ) -> Result<Self, ReplayBoundaryError> {
        let anchor = Self {
            position: replay_position(state)?,
            quarter,
            segment,
        };
        anchor.validate(state)?;
        Ok(anchor)
    }

    /// Validate a restored routing anchor against the associated core checkpoint.
    pub fn validate(&self, state: &GameState) -> Result<(), ReplayBoundaryError> {
        if self.position != replay_position(state)? || self.quarter != state.quarter {
            return Err(ReplayBoundaryError::InconsistentState);
        }
        let consistent = match (state.game_phase, self.segment) {
            (GamePhase::GameOver, ReplaySegment::Finished { reason }) => {
                state.end_reason == Some(reason)
            }
            (GamePhase::PeriodBreak, ReplaySegment::PeriodTransition) => true,
            (GamePhase::GameOver | GamePhase::PeriodBreak, _)
            | (_, ReplaySegment::Finished { .. } | ReplaySegment::PeriodTransition) => false,
            (_, ReplaySegment::Play { offense }) => {
                offense.team_index().is_some()
                    && committed_slice_side(state).is_none_or(|side| side == offense)
            }
            (_, ReplaySegment::Opening) => committed_slice_side(state).is_none(),
        };
        if !consistent {
            return Err(ReplayBoundaryError::InconsistentState);
        }
        Ok(())
    }

    /// Observe the result of the *next* engine step. A PostWhistle pause returns `None`
    /// (no new boundary); call again with the same anchor after the tick is finalized.
    /// When a stop is returned, the completed tick and all of its outputs belong to the
    /// old segment. Pass the returned anchor directly to the next segment; changing its
    /// policies cannot change decisions made during the completed tick.
    pub fn observe_step(
        &self,
        status: StepStatus,
        state: &GameState,
    ) -> Result<Option<(Self, Option<SliceStopReason>)>, ReplayBoundaryError> {
        use ReplayBoundaryError as Error;
        let ReplayPosition::ReadyForPreTick {
            next_tick_to_execute,
        } = self.position
        else {
            return Err(Error::AlreadyFinished);
        };
        let position = match status {
            StepStatus::AwaitingPostWhistle {
                window_open_tick,
                ruling_id,
                ..
            } => {
                if state.sim_tick != next_tick_to_execute
                    || state.cursor
                        != (EngineCursor::PausedInPostWhistle {
                            window_open_tick,
                            ruling_id,
                        })
                {
                    return Err(Error::InconsistentState);
                }
                return Ok(None);
            }
            StepStatus::TickCompleted { tick } => {
                if tick != next_tick_to_execute || tick.checked_add(1) != Some(state.sim_tick) {
                    return Err(Error::WrongTick);
                }
                let pos = replay_position(state)?;
                if !matches!(pos, ReplayPosition::ReadyForPreTick { .. }) {
                    return Err(Error::InconsistentState);
                }
                pos
            }
            StepStatus::Finished { tick } | StepStatus::Aborted { tick, .. } => {
                if tick != next_tick_to_execute || tick != state.sim_tick {
                    return Err(Error::WrongTick);
                }
                let pos = replay_position(state)?;
                let aborted = matches!(status, StepStatus::Aborted { .. });
                if !matches!(pos, ReplayPosition::GameFinished { .. })
                    || aborted
                        != (state.end_reason == Some(GameEndReason::DeterminismInvariantViolation))
                {
                    return Err(Error::InconsistentState);
                }
                pos
            }
        };
        let (segment, stop) = if let Some(reason) = state.end_reason {
            (
                ReplaySegment::Finished { reason },
                Some(SliceStopReason::GameOver { reason }),
            )
        } else if self.segment == ReplaySegment::PeriodTransition {
            if self.quarter.checked_add(1) != Some(state.quarter)
                || state.game_phase == GamePhase::PeriodBreak
            {
                return Err(Error::InvalidPeriodTransition);
            }
            (
                segment_from_committed_side(state),
                Some(SliceStopReason::PeriodTransitionComplete),
            )
        } else if state.quarter != self.quarter {
            return Err(Error::InvalidPeriodTransition);
        } else if state.game_phase == GamePhase::PeriodBreak {
            (
                ReplaySegment::PeriodTransition,
                Some(SliceStopReason::PeriodEnded),
            )
        } else if let Some(next) = committed_slice_side(state) {
            let stop = match self.segment {
                ReplaySegment::Opening => Some(SliceStopReason::PlayOpened { offense: next }),
                ReplaySegment::Play { offense: previous } if previous != next => {
                    Some(SliceStopReason::PossessionEnded { previous, next })
                }
                _ => None,
            };
            (ReplaySegment::Play { offense: next }, stop)
        } else {
            (self.segment, None)
        };
        Ok(Some((
            Self {
                position,
                quarter: state.quarter,
                segment,
            },
            stop,
        )))
    }
}

pub fn replay_position(state: &GameState) -> Result<ReplayPosition, ReplayBoundaryError> {
    match state.cursor {
        EngineCursor::ReadyForPreTick
            if state.game_phase != GamePhase::GameOver && state.end_reason.is_none() =>
        {
            Ok(ReplayPosition::ReadyForPreTick {
                next_tick_to_execute: state.sim_tick,
            })
        }
        EngineCursor::GameFinished
            if state.game_phase == GamePhase::GameOver && state.end_reason.is_some() =>
        {
            Ok(ReplayPosition::GameFinished {
                final_tick: state.sim_tick,
            })
        }
        EngineCursor::ReadyForPreTick | EngineCursor::GameFinished => {
            Err(ReplayBoundaryError::InconsistentState)
        }
        _ => Err(ReplayBoundaryError::NotBetweenTicks),
    }
}

fn segment_from_committed_side(state: &GameState) -> ReplaySegment {
    committed_slice_side(state).map_or(ReplaySegment::Opening, |offense| ReplaySegment::Play {
        offense,
    })
}

/// Stable end-of-tick observations, not the official NBA/FIBA definition of team control.
/// Prefer the actual restart entitlement over the prior live side. A timeout may suspend
/// that entitlement before Stage 8. A free throw, shot flight, loose ball, whistle or jump
/// tap is inconclusive on its own; leave the current replay segment open.
pub(crate) fn committed_slice_side(state: &GameState) -> Option<CommandSide> {
    let side = match state.game_phase {
        GamePhase::LiveBall => match state.ball.ball_state {
            BallState::Held | BallState::Dribble if state.ball.owner_slot.is_some() => {
                state.possession_side
            }
            BallState::PassFlight if state.ball.pass_ctx.is_some() => state.possession_side,
            _ => None,
        },
        GamePhase::InboundSetup => state.inbound_context.as_ref().map(|inbound| inbound.side),
        GamePhase::Timeout => {
            let top = usize::from(state.suspended_states.len).checked_sub(1)?;
            match state.suspended_states.items.get(top).copied().flatten()? {
                SuspendedGameState::Inbound(inbound) => Some(inbound.side),
                _ => None,
            }
        }
        _ => None,
    };
    side.filter(|side| side.team_index().is_some())
}
