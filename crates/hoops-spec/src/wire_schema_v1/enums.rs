//! Canonical wire codecs for the domain enums (`PSM`).
use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};

pub use crate::enums::*;

impl TriStateShotClock {
    pub fn to_wire(self) -> u16 {
        match self {
            Self::Value(v) => v,
            Self::None => 0xFFFF,
            Self::Unchanged => 0xFFFE,
        }
    }

    pub fn from_wire(v: u16, allow_unchanged: bool) -> Result<Self, DecodeError> {
        if v <= 240 {
            Ok(Self::Value(v))
        } else if v == 0xFFFF {
            Ok(Self::None)
        } else if allow_unchanged && v == 0xFFFE {
            Ok(Self::Unchanged)
        } else {
            Err(DecodeError::InvalidEnumValue {
                field: "shot_clock_ds",
                value: v as u32,
            })
        }
    }
}

impl CanonicalLeBytes for RuleCode {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        (*self as u16).write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = u16::read_canonical_le(reader)?;
        Self::from_u16(v).ok_or(DecodeError::InvalidEnumValue {
            field: "RuleCode",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for CommandRejectReason {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        (*self as u16).write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = u16::read_canonical_le(reader)?;
        Self::from_u16(v).ok_or(DecodeError::InvalidEnumValue {
            field: "CommandRejectReason",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for CommandAbortReason {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "CommandAbortReason",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for CommandSide {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "CommandSide",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for CommandPhase {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "CommandPhase",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for EngineCursor {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::ReadyForPreTick => out.push(0),
            Self::PausedInPostWhistle {
                window_open_tick,
                ruling_id,
            } => {
                out.push(1);
                window_open_tick.write_canonical_le(out);
                ruling_id.write_canonical_le(out);
            }
            Self::PendingForfeitFinalize {
                forfeiting_side,
                cleared_ruling_id,
            } => {
                out.push(2);
                forfeiting_side.write_canonical_le(out);
                cleared_ruling_id.write_canonical_le(out);
            }
            Self::GameFinished => out.push(3),
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::ReadyForPreTick),
            1 => Ok(Self::PausedInPostWhistle {
                window_open_tick: u32::read_canonical_le(reader)?,
                ruling_id: u64::read_canonical_le(reader)?,
            }),
            2 => Ok(Self::PendingForfeitFinalize {
                forfeiting_side: CommandSide::read_canonical_le(reader)?,
                cleared_ruling_id: Option::<u64>::read_canonical_le(reader)?,
            }),
            3 => Ok(Self::GameFinished),
            v => Err(DecodeError::InvalidEnumValue {
                field: "EngineCursor",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for GamePhase {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "GamePhase",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for GameEndReason {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "GameEndReason",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for PlayerActionState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "PlayerActionState",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for PlayerInjuryState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::Healthy => out.push(0),
            Self::ConcussionEvaluation => out.push(1),
            Self::MinorOut {
                recovery_remaining_live_ticks,
            } => {
                out.push(2);
                recovery_remaining_live_ticks.write_canonical_le(out);
            }
            Self::OutForGame => out.push(3),
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Healthy),
            1 => Ok(Self::ConcussionEvaluation),
            2 => Ok(Self::MinorOut {
                recovery_remaining_live_ticks: u16::read_canonical_le(reader)?,
            }),
            3 => Ok(Self::OutForGame),
            v => Err(DecodeError::InvalidEnumValue {
                field: "PlayerInjuryState",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for FibaSubReentryLock {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "FibaSubReentryLock",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for BallState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "BallState",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for DribbleStatus {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "DribbleStatus",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for PivotFoot {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "PivotFoot",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for BackboardContact {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "BackboardContact",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for ScrambleOrigin {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(self.tag());
        self.prior_offense().write_canonical_le(out);
        if let Self::FromLoosePass {
            passer_roster_idx, ..
        } = self
        {
            out.push(*passer_roster_idx);
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let tag = reader.read_u8()?;
        let side = CommandSide::read_canonical_le(reader)?;
        match tag {
            0 => Ok(Self::FromRimContact {
                prior_offense: side,
            }),
            1 => Ok(Self::FromFreeThrowMiss {
                prior_offense: side,
            }),
            2 => Ok(Self::FromNoRimMissOrBlock {
                prior_offense: side,
            }),
            3 => {
                let passer_roster_idx = reader.read_u8()?;
                let Some(team_idx) = side.team_index() else {
                    return Err(DecodeError::InvalidEnumValue {
                        field: "ScrambleOrigin.loose_pass_side",
                        value: side as u32,
                    });
                };
                let team_start = (team_idx * 15) as u8;
                if !(team_start..team_start + 15).contains(&passer_roster_idx) {
                    return Err(DecodeError::InvalidEnumValue {
                        field: "ScrambleOrigin.passer_roster_idx",
                        value: u32::from(passer_roster_idx),
                    });
                }
                Ok(Self::FromLoosePass {
                    prior_offense: side,
                    passer_roster_idx,
                })
            }
            v => Err(DecodeError::InvalidEnumValue {
                field: "ScrambleOrigin",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for InboundSpot {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "InboundSpot",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for CourtSideLine {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "CourtSideLine",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for JumpBallSpot {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "JumpBallSpot",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for TimeoutReason {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::TeamCalled { side } => {
                out.push(0);
                side.write_canonical_le(out);
            }
            Self::Mandatory { team_side } => {
                out.push(1);
                team_side.write_canonical_le(out);
            }
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::TeamCalled {
                side: CommandSide::read_canonical_le(reader)?,
            }),
            1 => Ok(Self::Mandatory {
                team_side: CommandSide::read_canonical_le(reader)?,
            }),
            v => Err(DecodeError::InvalidEnumValue {
                field: "TimeoutReason",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for ChallengeWindowState {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::Open => out.push(0),
            Self::PendingRefereeGrant { requester } => {
                out.push(1);
                requester.write_canonical_le(out);
            }
            Self::UnderReview => out.push(2),
            Self::ClosedCommitted => out.push(3),
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Open),
            1 => Ok(Self::PendingRefereeGrant {
                requester: CommandSide::read_canonical_le(reader)?,
            }),
            2 => Ok(Self::UnderReview),
            3 => Ok(Self::ClosedCommitted),
            v => Err(DecodeError::InvalidEnumValue {
                field: "ChallengeWindowState",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for ChallengeWindowKind {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::LiveDeadball => out.push(0),
            Self::TimeoutPending { reason } => {
                out.push(1);
                reason.write_canonical_le(out);
            }
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::LiveDeadball),
            1 => Ok(Self::TimeoutPending {
                reason: TimeoutReason::read_canonical_le(reader)?,
            }),
            v => Err(DecodeError::InvalidEnumValue {
                field: "ChallengeWindowKind",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for ChallengeTarget {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::Ruling(id) => {
                out.push(0);
                id.write_canonical_le(out);
            }
            Self::RecentScoringOrClockEvent { event_seq } => {
                out.push(1);
                event_seq.write_canonical_le(out);
            }
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Ruling(u64::read_canonical_le(reader)?)),
            1 => Ok(Self::RecentScoringOrClockEvent {
                event_seq: u64::read_canonical_le(reader)?,
            }),
            v => Err(DecodeError::InvalidEnumValue {
                field: "ChallengeTarget",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for AdvanceOption {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "AdvanceOption",
            value: v as u32,
        })
    }
}

impl<T: CanonicalLeBytes> CanonicalLeBytes for PatchField<T> {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match self {
            Self::Keep => out.push(0),
            Self::Clear => out.push(1),
            Self::Set(v) => {
                out.push(2);
                v.write_canonical_le(out);
            }
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Keep),
            1 => Ok(Self::Clear),
            2 => Ok(Self::Set(T::read_canonical_le(reader)?)),
            v => Err(DecodeError::InvalidEnumValue {
                field: "PatchField",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for IntendedOutcomeClass {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "IntendedOutcomeClass",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for PnrCoverageKind {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let v = reader.read_u8()?;
        Self::from_u8(v).ok_or(DecodeError::InvalidEnumValue {
            field: "PnrCoverageKind",
            value: v as u32,
        })
    }
}

impl CanonicalLeBytes for StateHashMode {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Disabled),
            1 => Ok(Self::PerTickRolling),
            v => Err(DecodeError::InvalidEnumValue {
                field: "StateHashMode",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for IntentionalFoulPolicy {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Auto),
            1 => Ok(Self::Disabled),
            2 => Ok(Self::ForceEnabled),
            v => Err(DecodeError::InvalidEnumValue {
                field: "IntentionalFoulPolicy",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for FoulUpThreePolicy {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Never),
            1 => Ok(Self::Under6sIfBonus),
            v => Err(DecodeError::InvalidEnumValue {
                field: "FoulUpThreePolicy",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for ShotClockResetPolicy {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::NbaRule7),
            1 => Ok(Self::FibaArt29),
            v => Err(DecodeError::InvalidEnumValue {
                field: "ShotClockResetPolicy",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for MandatoryFirstChargePolicy {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::HomeFirst),
            1 => Ok(Self::CanonicalAlphaFirst),
            v => Err(DecodeError::InvalidEnumValue {
                field: "MandatoryFirstChargePolicy",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for PostFtOutcome {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::LiveReboundOnLastMiss => out.push(0),
            Self::RetainedInbound { side, spot } => {
                out.push(1);
                side.write_canonical_le(out);
                spot.write_canonical_le(out);
            }
            Self::ResumeJumpBall { spot } => {
                out.push(2);
                spot.write_canonical_le(out);
            }
            Self::ResumeInterruptedFtSeries => out.push(3),
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::LiveReboundOnLastMiss),
            1 => Ok(Self::RetainedInbound {
                side: CommandSide::read_canonical_le(reader)?,
                spot: InboundSpot::read_canonical_le(reader)?,
            }),
            2 => Ok(Self::ResumeJumpBall {
                spot: JumpBallSpot::read_canonical_le(reader)?,
            }),
            3 => Ok(Self::ResumeInterruptedFtSeries),
            v => Err(DecodeError::InvalidEnumValue {
                field: "PostFtOutcome",
                value: v as u32,
            }),
        }
    }
}
