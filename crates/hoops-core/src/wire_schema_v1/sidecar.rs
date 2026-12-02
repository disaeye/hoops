//! Own-side coach sidecar (P2.2, ARCH §10.5): a fixed 45-byte little-endian record with zero
//! padding, emitted every tick for each side and delivered only to that side's authenticated
//! coach. It carries the current own handler's last valid decision (action, EPV, top-2 pass candidates
//! with intercept risk) plus own-team state; it never reads the opponent's private plan.
use crate::canonical_le_bytes::{CanonicalLeBytes, CanonicalReader, DecodeError};

pub const SELF_COACH_SIDECAR_BYTES: usize = 45;
/// Sentinel for "none" in slot / coverage fields.
pub const SELF_COACH_NONE: u8 = 0xFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfCoachFrameSidecar {
    pub tick: u32,
    /// Owning side (0 home, 1 away); a subscriber only receives its own side.
    pub side: u8,
    /// Own ball handler's team-local slot, or -1.
    pub handler_slot: i8,
    /// `CandidateAction::order_key().0` for the current continuous holder (0 Hold .. 6 PumpFake), 0xFF none.
    pub decision_action: u8,
    pub handler_epv_centi: i16,
    /// Global court slot: home 0–4, away 5–9, 0xFF none.
    pub pass1_slot: u8,
    pub pass1_value_centi: i16,
    pub pass1_intercept_permille: u16,
    /// Same global slot convention as `pass1_slot`.
    pub pass2_slot: u8,
    pub pass2_value_centi: i16,
    pub pass2_intercept_permille: u16,
    /// Own defensive matchups: defender slot -> guarded offensive slot, 0xFF none.
    pub matchups: [u8; 5],
    pub screen_ready_ticks: u8,
    pub switch_iso_ticks_left: u8,
    /// `PnrCoverageKind` observed by the own offense against the opponent (public observation).
    pub observed_coverage: u8,
    pub play_phase_idx: u8,
    pub possession_id: u32,
    pub decision_tick: u32,
    pub reserved: [u8; 9],
}

impl Default for SelfCoachFrameSidecar {
    fn default() -> Self {
        Self {
            tick: 0,
            side: 0,
            handler_slot: -1,
            decision_action: SELF_COACH_NONE,
            handler_epv_centi: 0,
            pass1_slot: SELF_COACH_NONE,
            pass1_value_centi: 0,
            pass1_intercept_permille: 0,
            pass2_slot: SELF_COACH_NONE,
            pass2_value_centi: 0,
            pass2_intercept_permille: 0,
            matchups: [SELF_COACH_NONE; 5],
            screen_ready_ticks: 0,
            switch_iso_ticks_left: 0,
            observed_coverage: SELF_COACH_NONE,
            play_phase_idx: 0,
            possession_id: 0,
            decision_tick: 0,
            reserved: [0; 9],
        }
    }
}

impl SelfCoachFrameSidecar {
    pub fn empty(tick: u32, side: u8) -> Self {
        Self {
            tick,
            side,
            ..Self::default()
        }
    }

    pub(crate) fn clear_decision(&mut self) {
        self.decision_action = SELF_COACH_NONE;
        self.handler_epv_centi = 0;
        self.pass1_slot = SELF_COACH_NONE;
        self.pass1_value_centi = 0;
        self.pass1_intercept_permille = 0;
        self.pass2_slot = SELF_COACH_NONE;
        self.pass2_value_centi = 0;
        self.pass2_intercept_permille = 0;
        self.decision_tick = 0;
    }

    pub fn write_le(&self, out: &mut Vec<u8>) {
        self.tick.write_canonical_le(out);
        self.side.write_canonical_le(out);
        self.handler_slot.write_canonical_le(out);
        self.decision_action.write_canonical_le(out);
        self.handler_epv_centi.write_canonical_le(out);
        self.pass1_slot.write_canonical_le(out);
        self.pass1_value_centi.write_canonical_le(out);
        self.pass1_intercept_permille.write_canonical_le(out);
        self.pass2_slot.write_canonical_le(out);
        self.pass2_value_centi.write_canonical_le(out);
        self.pass2_intercept_permille.write_canonical_le(out);
        for m in self.matchups {
            m.write_canonical_le(out);
        }
        self.screen_ready_ticks.write_canonical_le(out);
        self.switch_iso_ticks_left.write_canonical_le(out);
        self.observed_coverage.write_canonical_le(out);
        self.play_phase_idx.write_canonical_le(out);
        self.possession_id.write_canonical_le(out);
        self.decision_tick.write_canonical_le(out);
        for b in self.reserved {
            b.write_canonical_le(out);
        }
    }

    pub fn read_le(r: &mut CanonicalReader<'_>) -> Result<Self, DecodeError> {
        let tick = u32::read_canonical_le(r)?;
        let side = u8::read_canonical_le(r)?;
        let handler_slot = i8::read_canonical_le(r)?;
        let decision_action = u8::read_canonical_le(r)?;
        let handler_epv_centi = i16::read_canonical_le(r)?;
        let pass1_slot = u8::read_canonical_le(r)?;
        let pass1_value_centi = i16::read_canonical_le(r)?;
        let pass1_intercept_permille = u16::read_canonical_le(r)?;
        let pass2_slot = u8::read_canonical_le(r)?;
        let pass2_value_centi = i16::read_canonical_le(r)?;
        let pass2_intercept_permille = u16::read_canonical_le(r)?;
        let mut matchups = [0u8; 5];
        for m in matchups.iter_mut() {
            *m = u8::read_canonical_le(r)?;
        }
        let screen_ready_ticks = u8::read_canonical_le(r)?;
        let switch_iso_ticks_left = u8::read_canonical_le(r)?;
        let observed_coverage = u8::read_canonical_le(r)?;
        let play_phase_idx = u8::read_canonical_le(r)?;
        let possession_id = u32::read_canonical_le(r)?;
        let decision_tick = u32::read_canonical_le(r)?;
        let mut reserved = [0u8; 9];
        for (i, b) in reserved.iter_mut().enumerate() {
            *b = u8::read_canonical_le(r)?;
            if *b != 0 {
                return Err(DecodeError::NonZeroPadding {
                    offset: 36 + i,
                    value: *b,
                });
            }
        }
        Ok(Self {
            tick,
            side,
            handler_slot,
            decision_action,
            handler_epv_centi,
            pass1_slot,
            pass1_value_centi,
            pass1_intercept_permille,
            pass2_slot,
            pass2_value_centi,
            pass2_intercept_permille,
            matchups,
            screen_ready_ticks,
            switch_iso_ticks_left,
            observed_coverage,
            play_phase_idx,
            possession_id,
            decision_tick,
            reserved,
        })
    }

    pub fn to_bytes(&self) -> [u8; SELF_COACH_SIDECAR_BYTES] {
        let mut out = Vec::with_capacity(SELF_COACH_SIDECAR_BYTES);
        self.write_le(&mut out);
        debug_assert_eq!(out.len(), SELF_COACH_SIDECAR_BYTES);
        let mut bytes = [0u8; SELF_COACH_SIDECAR_BYTES];
        bytes.copy_from_slice(&out);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = CanonicalReader::new(bytes);
        let s = Self::read_le(&mut r)?;
        r.ensure_eof()?;
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sidecar_is_exactly_45_bytes_and_round_trips() {
        let s = SelfCoachFrameSidecar {
            tick: 0x0102_0304,
            side: 1,
            handler_slot: 3,
            decision_action: 1,
            handler_epv_centi: -1234,
            pass1_slot: 4,
            pass1_value_centi: 1050,
            pass1_intercept_permille: 37,
            pass2_slot: 2,
            pass2_value_centi: -50,
            pass2_intercept_permille: 1000,
            matchups: [0, 2, 1, 4, 3],
            screen_ready_ticks: 7,
            switch_iso_ticks_left: 12,
            observed_coverage: 1,
            play_phase_idx: 2,
            possession_id: 77,
            decision_tick: 0x0102_0303,
            reserved: [0; 9],
        };
        let b = s.to_bytes();
        assert_eq!(b.len(), SELF_COACH_SIDECAR_BYTES);
        assert_eq!(
            &b[0..4],
            &0x0102_0304u32.to_le_bytes(),
            "little-endian tick first"
        );
        assert_eq!(SelfCoachFrameSidecar::decode(&b).unwrap(), s);
        // A composite coach message is 1 tag byte + 45 + 124 = 170 bytes.
        assert_eq!(
            1 + SELF_COACH_SIDECAR_BYTES + crate::wire_schema_v1::PUBLIC_FRAME_BYTES,
            170
        );
    }

    #[test]
    fn sidecar_defaults_use_sentinels_and_reject_nonzero_padding() {
        let s = SelfCoachFrameSidecar::empty(9, 0);
        assert_eq!(
            (
                s.handler_slot,
                s.decision_action,
                s.pass1_slot,
                s.observed_coverage
            ),
            (-1, 0xFF, 0xFF, 0xFF)
        );
        assert_eq!(s.matchups, [0xFF; 5]);
        let mut b = s.to_bytes();
        b[36 + 3] = 1;
        assert!(matches!(
            SelfCoachFrameSidecar::decode(&b),
            Err(DecodeError::NonZeroPadding {
                offset: 39,
                value: 1
            })
        ));
        assert!(
            SelfCoachFrameSidecar::decode(&b[..44]).is_err(),
            "truncated input is rejected"
        );
    }
}
