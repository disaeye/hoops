//! Canonical wire codecs for the domain commands (`PSM`).
use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};
use crate::enums::*;

pub use crate::commands::*;

impl CanonicalLeBytes for InlineId64 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        (self.len as u32).write_canonical_le(out);
        out.extend_from_slice(&self.bytes[..self.len as usize]);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let len = u32::read_canonical_le(reader)? as usize;
        if len == 0 || len > 64 {
            return Err(DecodeError::IdLengthOutOfRange { len });
        }
        let slice = reader.read_bytes(len)?;
        let s = core::str::from_utf8(slice).map_err(|_| DecodeError::InvalidUtf8)?;
        Self::new(s)
    }
}

impl<const N: usize> CanonicalLeBytes for InlinePlayerList<N> {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.len.write_canonical_le(out);
        let l = (self.len as usize).min(N);
        for i in 0..N {
            if i < l {
                self.items[i].write_canonical_le(out);
            } else {
                ROSTER_IDX_NONE.write_canonical_le(out);
            }
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let len = reader.read_u8()?;
        let mut items = [ROSTER_IDX_NONE; N];
        for slot in items.iter_mut() {
            *slot = reader.read_u8()?;
        }
        let list = Self { len, items };
        list.validate()?;
        Ok(list)
    }
}

impl CanonicalLeBytes for PlayerCoachCommand {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match self {
            Self::CallTimeout {
                queue_if_live_disallowed,
                advance,
            } => {
                out.push(0);
                queue_if_live_disallowed.write_canonical_le(out);
                advance.write_canonical_le(out);
            }
            Self::ChallengeCall {
                target,
                expected_window_epoch,
            } => {
                out.push(1);
                target.write_canonical_le(out);
                expected_window_epoch.write_canonical_le(out);
            }
            Self::WithdrawChallenge {
                target,
                expected_request_seq,
                expected_window_epoch,
            } => {
                out.push(2);
                target.write_canonical_le(out);
                expected_request_seq.write_canonical_le(out);
                expected_window_epoch.write_canonical_le(out);
            }
            Self::Substitute {
                out_player,
                in_player,
            } => {
                out.push(3);
                out_player.write_canonical_le(out);
                in_player.write_canonical_le(out);
            }
            Self::SetOffensivePlay {
                play_id,
                force_immediate,
            } => {
                out.push(4);
                play_id.write_canonical_le(out);
                force_immediate.write_canonical_le(out);
            }
            Self::SetDefensiveGameplan {
                gameplan_id,
                protect_targets,
                pnr_rule_override,
                matchup_override,
            } => {
                out.push(5);
                gameplan_id.write_canonical_le(out);
                protect_targets.write_canonical_le(out);
                pnr_rule_override.write_canonical_le(out);
                matchup_override.write_canonical_le(out);
            }
            Self::SetPaceAndPressure {
                pace,
                full_court_press,
            } => {
                out.push(6);
                pace.write_canonical_le(out);
                full_court_press.write_canonical_le(out);
            }
            Self::SetTimeoutAdvance {
                advance,
                expected_window_epoch,
            } => {
                out.push(7);
                advance.write_canonical_le(out);
                expected_window_epoch.write_canonical_le(out);
            }
            Self::ForfeitMatch => out.push(8),
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::CallTimeout {
                queue_if_live_disallowed: bool::read_canonical_le(reader)?,
                advance: AdvanceOption::read_canonical_le(reader)?,
            }),
            1 => Ok(Self::ChallengeCall {
                target: ChallengeTarget::read_canonical_le(reader)?,
                expected_window_epoch: Option::<u32>::read_canonical_le(reader)?,
            }),
            2 => Ok(Self::WithdrawChallenge {
                target: ChallengeTarget::read_canonical_le(reader)?,
                expected_request_seq: u32::read_canonical_le(reader)?,
                expected_window_epoch: Option::<u32>::read_canonical_le(reader)?,
            }),
            3 => Ok(Self::Substitute {
                out_player: u8::read_canonical_le(reader)?,
                in_player: u8::read_canonical_le(reader)?,
            }),
            4 => Ok(Self::SetOffensivePlay {
                play_id: PlayId::read_canonical_le(reader)?,
                force_immediate: bool::read_canonical_le(reader)?,
            }),
            5 => Ok(Self::SetDefensiveGameplan {
                gameplan_id: PatchField::<GameplanId>::read_canonical_le(reader)?,
                protect_targets: PatchField::<InlinePlayerList<5>>::read_canonical_le(reader)?,
                pnr_rule_override: PatchField::<PnrRuleId>::read_canonical_le(reader)?,
                matchup_override: PatchField::<(RosterIdx, RosterIdx)>::read_canonical_le(reader)?,
            }),
            6 => Ok(Self::SetPaceAndPressure {
                pace: PatchField::<u8>::read_canonical_le(reader)?,
                full_court_press: PatchField::<bool>::read_canonical_le(reader)?,
            }),
            7 => Ok(Self::SetTimeoutAdvance {
                advance: AdvanceOption::read_canonical_le(reader)?,
                expected_window_epoch: Option::<u32>::read_canonical_le(reader)?,
            }),
            8 => Ok(Self::ForfeitMatch),
            v => Err(DecodeError::InvalidEnumValue {
                field: "PlayerCoachCommand",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for SystemCommand {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match *self {
            Self::ConfirmChallengeGrant {
                ruling_id,
                request_seq,
            } => {
                out.push(0);
                ruling_id.write_canonical_le(out);
                request_seq.write_canonical_le(out);
            }
            Self::CloseChallengeWindow {
                ruling_id,
                window_epoch,
            } => {
                out.push(1);
                ruling_id.write_canonical_le(out);
                window_epoch.write_canonical_le(out);
            }
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::ConfirmChallengeGrant {
                ruling_id: u64::read_canonical_le(reader)?,
                request_seq: u32::read_canonical_le(reader)?,
            }),
            1 => Ok(Self::CloseChallengeWindow {
                ruling_id: u64::read_canonical_le(reader)?,
                window_epoch: u32::read_canonical_le(reader)?,
            }),
            v => Err(DecodeError::InvalidEnumValue {
                field: "SystemCommand",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for CommandPayload {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        match self {
            Self::Player(p) => {
                out.push(0);
                p.write_canonical_le(out);
            }
            Self::System(s) => {
                out.push(1);
                s.write_canonical_le(out);
            }
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        match reader.read_u8()? {
            0 => Ok(Self::Player(PlayerCoachCommand::read_canonical_le(reader)?)),
            1 => Ok(Self::System(SystemCommand::read_canonical_le(reader)?)),
            v => Err(DecodeError::InvalidEnumValue {
                field: "CommandPayload",
                value: v as u32,
            }),
        }
    }
}

impl CanonicalLeBytes for IngressCommand {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.client_request_id.write_canonical_le(out);
        self.apply_at_tick.write_canonical_le(out);
        self.phase.write_canonical_le(out);
        self.side.write_canonical_le(out);
        self.payload.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            client_request_id: u64::read_canonical_le(reader)?,
            apply_at_tick: Option::<u32>::read_canonical_le(reader)?,
            phase: CommandPhase::read_canonical_le(reader)?,
            side: CommandSide::read_canonical_le(reader)?,
            payload: CommandPayload::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for AnchoredCommand {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.client_request_id.write_canonical_le(out);
        self.enqueued_at_tick.write_canonical_le(out);
        self.enqueued_phase.write_canonical_le(out);
        self.requested_apply_at_tick.write_canonical_le(out);
        self.resolved_tick.write_canonical_le(out);
        self.resolved_phase.write_canonical_le(out);
        self.ingress_seq.write_canonical_le(out);
        self.side.write_canonical_le(out);
        self.payload.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            client_request_id: u64::read_canonical_le(reader)?,
            enqueued_at_tick: u32::read_canonical_le(reader)?,
            enqueued_phase: CommandPhase::read_canonical_le(reader)?,
            requested_apply_at_tick: Option::<u32>::read_canonical_le(reader)?,
            resolved_tick: u32::read_canonical_le(reader)?,
            resolved_phase: CommandPhase::read_canonical_le(reader)?,
            ingress_seq: u64::read_canonical_le(reader)?,
            side: CommandSide::read_canonical_le(reader)?,
            payload: CommandPayload::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for DedupEntry {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.client_request_id.write_canonical_le(out);
        self.request_fingerprint.write_canonical_le(out);
        self.anchored.write_canonical_le(out);
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            client_request_id: u64::read_canonical_le(reader)?,
            request_fingerprint: <[u8; 32]>::read_canonical_le(reader)?,
            anchored: AnchoredCommand::read_canonical_le(reader)?,
        })
    }
}

impl CanonicalLeBytes for BoundedDedupWindow32 {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        let len = self.len.min(32);
        self.head.write_canonical_le(out);
        len.write_canonical_le(out);
        for i in 0..(len as usize) {
            self.entries[i].write_canonical_le(out);
        }
    }
    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let head = u8::read_canonical_le(reader)?;
        let len = u8::read_canonical_le(reader)?;
        if len > 32 || (len > 0 && head >= len && len == 32 && head >= 32) {
            return Err(DecodeError::InvalidFieldValue {
                field: "BoundedDedupWindow32.len",
            });
        }
        let mut entries = [None; 32];
        for slot in entries.iter_mut().take(len as usize) {
            *slot = Option::<DedupEntry>::read_canonical_le(reader)?;
        }
        Ok(Self { head, len, entries })
    }
}

impl CanonicalLeBytes for BoundedCommandQueue {
    fn write_canonical_le(&self, out: &mut Vec<u8>) {
        self.len.write_canonical_le(out);
        self.player_len.write_canonical_le(out);
        self.system_reserved_len.write_canonical_le(out);
        for i in 0..(self.len as usize).min(68) {
            let slot = self.order[i] as usize;
            if let Some(cmd) = self.entries[slot] {
                cmd.write_canonical_le(out);
            }
        }
    }

    fn read_canonical_le(reader: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let len = reader.read_u8()?;
        let player_len = reader.read_u8()?;
        let system_reserved_len = reader.read_u8()?;
        if len as usize > 68 || player_len as usize > 64 || system_reserved_len as usize > 4 {
            return Err(DecodeError::InvalidFieldValue {
                field: "BoundedCommandQueue.len",
            });
        }
        let mut q = Self::new();
        for _ in 0..len {
            let cmd = AnchoredCommand::read_canonical_le(reader)?;
            q.push(cmd).map_err(|_| DecodeError::InvalidFieldValue {
                field: "BoundedCommandQueue",
            })?;
        }
        if q.player_len != player_len || q.system_reserved_len != system_reserved_len {
            return Err(DecodeError::InvalidFieldValue {
                field: "BoundedCommandQueue.counts",
            });
        }
        Ok(q)
    }
}
