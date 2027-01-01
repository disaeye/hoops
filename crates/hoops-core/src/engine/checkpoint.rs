//! Native, phase-boundary checkpoint; independent of the legacy checkpoint and wire hash.

use super::l3_cognition::{
    harness::{
        read_ael1_tlv_opt, read_coi1_tlv_opt, read_plh1_tlv_opt, write_ael1_tlv, write_coi1_tlv,
        write_plh1_tlv,
    },
    PlayerHarness,
};
use super::l4_coach::coach_intent::{ActionEfficiencyLedger, CoachIntent};
use super::{RefereeOverride, SimulationEngine, SwitchIsoState};
use crate::execution_hooks::{
    DecisionPointId, MatchPolicies, PersonalScope, PolicyBindingSnapshot, PolicySwitchError,
    SetPieceRoles, SwitchPolicyBinding, TeamSide,
};
use crate::intent_state::{DecisionOwner, EngineIntentState};
use crate::slice::{ReplayBoundary, ReplayBoundaryError, ReplayPosition, ReplaySegment};
use crate::wire_schema_v1::intent_state::{
    read_follow_play_carry, read_hold_commitments, read_strict_policy, write_follow_play_carry,
    write_hold_commitments, write_strict_policy,
};
use crate::{
    compute_state_hash, sha256_bytes, BoundedTickEventBuf, CanonicalLeBytes, CanonicalReader,
    CommandSide, DebugOverlayFrameV1, DecodeError, EngineCheckpointSnapshotV2, EngineInitError,
    GameEndReason, MatchInitSpecV2, NullSimSink, PendingPolicySwitchSnapshot,
    PolicyControlSnapshot, PublicFrameV1, SelfCoachFrameSidecar, StateHashMode,
};

const MAGIC: &[u8; 4] = b"HSC3";
/// v6: adds Phase 1 `PlayStatus`, `PreCatchScan`, and Hold-acceptance baselines to the intent block.
const VERSION: u16 = 6;
/// v5: the pre-Phase-1 intent block rides in the body with the `INT1` intent codec (`DEC-075`).
const V5: u16 = 5;
/// v4 added the persistent Hold commitment and FollowPlay carry as scattered fields.
const V4: u16 = 4;
const LEGACY_VERSION: u16 = 3;
const MAX_BYTES: usize = 1 << 20;
const MAX_POLICY_BINDINGS: usize = 2 * DecisionPointId::ALL.len() * 21;
const MAX_PENDING: usize = 64;

type Hash = [u8; 32];

#[derive(Debug, thiserror::Error)]
pub enum SliceCheckpointError {
    #[error("invalid replay boundary: {0:?}")]
    Boundary(ReplayBoundaryError),
    #[error("match specification does not match the checkpoint")]
    ConfigMismatch,
    #[error("invalid checkpoint field: {0}")]
    Invalid(&'static str),
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error(transparent)]
    Policy(#[from] PolicySwitchError),
    #[error("cannot initialize checkpoint configuration: {0:?}")]
    Init(EngineInitError),
}

/// Full native continuation at a replay anchor. The public type name is retained
/// for API compatibility; `encode` writes the current HSC3 container version 4.
/// The embedded legacy core format and emitted hashes stay unchanged.
#[derive(Debug, Clone)]
pub struct SliceCheckpointV3 {
    anchor: ReplayBoundary,
    spec_hash: Hash,
    core: EngineCheckpointSnapshotV2,
    last_hashes: (Hash, Hash, Hash),
    public_frame: PublicFrameV1,
    debug_frame: DebugOverlayFrameV1,
    target_xy: [[u64; 2]; 10],
    frame_epv_centi: [i16; 10],
    frame_debug_flags: [u8; 10],
    frame_def_rule_idx: u16,
    persistent_hold_semantics: bool,
    /// Every engine-side commitment. The v5 body carries it with the single
    /// intent codec; v3/v4 bodies are normalised into it on decode.
    intent: EngineIntentState,
    policies: PolicyControlSnapshot,
    ccd_hooks: (bool, bool),
    referee: Option<RefereeOverride>,
    player_harnesses: [PlayerHarness; 10],
    coach_intents: Option<[CoachIntent; 2]>,
    action_ledgers: Option<[ActionEfficiencyLedger; 2]>,
}

impl SliceCheckpointV3 {
    /// The intent block a restored engine continues from.
    pub fn intent(&self) -> &EngineIntentState {
        &self.intent
    }
}

impl SimulationEngine {
    /// Capture just after a completed tick (or after commands accepted at its ready anchor).
    pub fn capture_slice_checkpoint(
        &self,
        anchor: ReplayBoundary,
    ) -> Result<SliceCheckpointV3, SliceCheckpointError> {
        anchor
            .validate(&self.state)
            .map_err(SliceCheckpointError::Boundary)?;
        if self.pending_audit != Default::default() {
            return Err(SliceCheckpointError::Invalid("pending audit"));
        }
        let c = SliceCheckpointV3 {
            anchor,
            spec_hash: self.init_spec_sha256,
            // The slice body carries the intent block itself; the embedded
            // snapshot must not repeat it.
            core: EngineCheckpointSnapshotV2 {
                intent: None,
                player_harnesses: None,
                coach_intents: None,
                action_ledgers: None,
                ..self.capture_checkpoint_snapshot()
            },
            last_hashes: self.last_hashes,
            public_frame: self.last_public_frame,
            debug_frame: self.last_debug_frame,
            target_xy: self
                .transient_target_xy
                .map(|(x, y)| [x.to_bits(), y.to_bits()]),
            frame_epv_centi: self.transient_epv_centi,
            frame_debug_flags: self.transient_debug_flags,
            frame_def_rule_idx: self.transient_def_rule_idx,
            persistent_hold_semantics: self.persistent_hold_semantics,
            intent: self.intent.clone(),
            policies: self.snapshot_policy_control(),
            ccd_hooks: (
                self.debug_ccd_hooks.force_dykstra_early_exit,
                self.debug_ccd_hooks.capture_sub_segments,
            ),
            referee: self.debug_referee_override,
            player_harnesses: self.player_harnesses,
            coach_intents: Some(self.coach_intents),
            action_ledgers: Some(self.action_ledgers),
        };
        c.validate()?;
        Ok(c)
    }

    /// Rebuild base configuration with the legacy policy and a null sink, then
    /// restore the saved runtime state. No historical output is re-emitted and
    /// no registered policy is activated as part of restoration.
    pub fn from_slice_checkpoint(
        spec: &MatchInitSpecV2,
        checkpoint: &SliceCheckpointV3,
        policies: MatchPolicies,
    ) -> Result<Self, SliceCheckpointError> {
        checkpoint.validate()?;
        if sha256_bytes(&spec.to_canonical_le_bytes()) != checkpoint.spec_hash {
            return Err(SliceCheckpointError::ConfigMismatch);
        }
        if spec.state_hash_mode == StateHashMode::Disabled
            && (checkpoint.last_hashes != ([0; 32], [0; 32], [0; 32])
                || checkpoint.core.prev_rolling_hash != [0; 32])
        {
            return Err(SliceCheckpointError::Invalid("disabled hash mode"));
        }
        let mut engine = Self::new(spec, &mut NullSimSink).map_err(SliceCheckpointError::Init)?;
        engine.state = checkpoint.core.state.clone();
        engine.current_tick_events =
            BoundedTickEventBuf::from_vec(checkpoint.core.current_tick_events.clone());
        engine.prev_rolling_hash = checkpoint.core.prev_rolling_hash;
        engine.last_hashes = checkpoint.last_hashes;
        engine.last_public_frame = checkpoint.public_frame;
        engine.last_debug_frame = checkpoint.debug_frame;
        engine.transient_target_xy = checkpoint
            .target_xy
            .map(|[x, y]| (f64::from_bits(x), f64::from_bits(y)));
        engine.transient_epv_centi = checkpoint.frame_epv_centi;
        engine.transient_debug_flags = checkpoint.frame_debug_flags;
        engine.transient_def_rule_idx = checkpoint.frame_def_rule_idx;
        engine.persistent_hold_semantics = checkpoint.persistent_hold_semantics;
        engine.intent = checkpoint.intent.clone();
        engine.debug_ccd_hooks.force_dykstra_early_exit = checkpoint.ccd_hooks.0;
        engine.debug_ccd_hooks.capture_sub_segments = checkpoint.ccd_hooks.1;
        engine.debug_referee_override = checkpoint.referee;
        engine.player_harnesses = checkpoint.player_harnesses;
        if let Some(pl) = checkpoint.action_ledgers {
            engine.action_ledgers = pl;
        }
        if let Some(ci) = checkpoint.coach_intents {
            engine.coach_intents = ci;
        } else {
            engine.refresh_coach_intents();
        }
        engine.policies = policies;
        engine.restore_policy_control(&checkpoint.policies)?;
        Ok(engine)
    }
}

impl SliceCheckpointV3 {
    /// Read-only view of the embedded engine state at the boundary (diagnostics and
    /// golden-fixture comparisons).
    pub fn core(&self) -> &EngineCheckpointSnapshotV2 {
        &self.core
    }

    pub fn boundary(&self) -> ReplayBoundary {
        self.anchor
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(super) fn hold_commitments_for_test(&self) -> [Option<super::HoldCommitment>; 2] {
        self.intent.hold_commitments
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(super) fn persistent_hold_semantics_for_test(&self) -> bool {
        self.persistent_hold_semantics
    }
    pub fn init_spec_sha256(&self) -> Hash {
        self.spec_hash
    }
    pub fn next_ingress_seq(&self) -> u64 {
        self.core.state.next_ingress_seq
    }
    pub fn next_policy_sequence(&self) -> u64 {
        self.policies.next_sequence
    }
    pub fn original_rolling_hash(&self) -> Hash {
        self.core.prev_rolling_hash
    }
    /// Hash of the captured core, which may differ from the last emitted frame's state hash.
    pub fn core_state_hash(&self) -> Hash {
        compute_state_hash(&self.core.state)
    }
    /// Versioned digest of the whole boundary (including continuity and policy parameters).
    pub fn boundary_hash(&self) -> Hash {
        sha256_bytes(&self.payload_unchecked())
    }

    fn validate(&self) -> Result<(), SliceCheckpointError> {
        self.anchor
            .validate(&self.core.state)
            .map_err(SliceCheckpointError::Boundary)?;
        let frame_tick = match self.anchor.position() {
            ReplayPosition::ReadyForPreTick {
                next_tick_to_execute,
            } => next_tick_to_execute.checked_sub(1),
            ReplayPosition::GameFinished { final_tick } => Some(final_tick),
        };
        if self
            .intent
            .strict_policy
            .as_ref()
            .is_some_and(|state| !frame_tick.is_some_and(|tick| state.valid_at(tick)))
        {
            return Err(SliceCheckpointError::Invalid("strict policy continuity"));
        }
        let events = &self.core.current_tick_events;
        if frame_tick != Some(self.public_frame.tick)
            || self.debug_frame.tick != self.public_frame.tick
            || self
                .intent
                .self_coach
                .iter()
                .enumerate()
                .any(|(i, s)| s.tick != self.public_frame.tick || usize::from(s.side) != i)
            || self.last_hashes.2 != self.core.prev_rolling_hash
            || self.policies.tick != self.core.state.sim_tick
            || self.policies.bindings.len() > MAX_POLICY_BINDINGS
            || self.policies.pending.len() > MAX_PENDING
            || events.len() > 48
            || usize::from(self.core.state.emitted_tick_event_cursor) > events.len()
            || events.iter().any(|e| {
                e.tick != self.core.state.sim_tick || e.event_seq >= self.core.state.next_event_seq
            })
            || events.windows(2).any(|w| w[0].event_seq >= w[1].event_seq)
        {
            return Err(SliceCheckpointError::Invalid(
                "anchor, replay buffer, or policy counts",
            ));
        }
        if self.intent.loose_pass_target.is_some_and(|r| r >= 30)
            || self.intent.switch_iso.iter().any(|s| {
                [s.handler, s.prev_guard, s.guard]
                    .into_iter()
                    .flatten()
                    .any(|r| r >= 30)
            })
            || self
                .intent
                .decision_owner
                .iter()
                .flatten()
                .any(|(_, slot, r)| *slot >= 10 || *r >= 30)
            || self
                .intent
                .hold_commitments
                .iter()
                .enumerate()
                .any(|(side, hold)| {
                    hold.is_some_and(|h| {
                        h.owner_slot >= 10
                            || h.holder_roster >= 30
                            || usize::from(h.owner_slot) / 5 != side
                            || self.core.state.ball.owner_slot != Some(h.owner_slot)
                            || self.core.state.possession_id != h.possession_id
                            || usize::from(
                                self.core.state.team_states[side].active_lineup_slots
                                    [usize::from(h.owner_slot) % 5],
                            ) != usize::from(h.holder_roster)
                    })
                })
            || self
                .intent
                .follow_play_carry
                .iter()
                .enumerate()
                .any(|(side, target)| {
                    target.is_some_and(|(target, accepted_tick)| {
                        !valid_follow_play_carry(target, accepted_tick, side, &self.core.state)
                    })
                })
            || self
                .intent
                .inbound_roles
                .is_some_and(|(side, lineup, roles)| {
                    side.team_index().is_none()
                        || roles.initiator >= 5
                        || roles.receiver >= 5
                        || lineup
                            .into_iter()
                            .any(|r| r >= 30 && r != crate::ROSTER_IDX_NONE)
                })
            || self
                .intent
                .pre_catch_scan
                .iter()
                .flatten()
                .any(|scan| scan.receiver_roster >= 30)
        {
            return Err(SliceCheckpointError::Invalid("continuity slots"));
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>, SliceCheckpointError> {
        self.validate()?;
        let mut bytes = self.try_payload()?;
        let checksum = sha256_bytes(&bytes);
        bytes.extend_from_slice(&checksum);
        check_size(bytes.len())?;
        Ok(bytes)
    }

    fn try_payload(&self) -> Result<Vec<u8>, DecodeError> {
        let core_bytes = self.core.try_to_canonical_le_bytes()?;
        Ok(self.payload_version_with_core_bytes(VERSION, &core_bytes))
    }

    fn payload_unchecked(&self) -> Vec<u8> {
        let core_bytes = self.core.to_canonical_le_bytes_unchecked();
        self.payload_version_with_core_bytes(VERSION, &core_bytes)
    }

    fn payload_version_with_core_bytes(&self, version: u16, core_bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        version.write_canonical_le(&mut out);
        self.spec_hash.write_canonical_le(&mut out);
        self.anchor.quarter().write_canonical_le(&mut out);
        match self.anchor.segment() {
            ReplaySegment::Opening => 0u8.write_canonical_le(&mut out),
            ReplaySegment::Play { offense } => {
                1u8.write_canonical_le(&mut out);
                offense.write_canonical_le(&mut out);
            }
            ReplaySegment::PeriodTransition => 2u8.write_canonical_le(&mut out),
            ReplaySegment::Finished { reason } => {
                3u8.write_canonical_le(&mut out);
                reason.write_canonical_le(&mut out);
            }
        }
        core_bytes.to_vec().write_canonical_le(&mut out);
        self.last_hashes.write_canonical_le(&mut out);
        self.public_frame.write_le(&mut out);
        self.debug_frame.write_le(&mut out);
        self.target_xy.write_canonical_le(&mut out);
        self.frame_epv_centi.write_canonical_le(&mut out);
        self.frame_debug_flags.write_canonical_le(&mut out);
        self.frame_def_rule_idx.write_canonical_le(&mut out);
        if version >= VERSION {
            self.persistent_hold_semantics.write_canonical_le(&mut out);
            self.intent.write_canonical_le(&mut out);
        } else if version == V5 {
            self.persistent_hold_semantics.write_canonical_le(&mut out);
            self.intent.write_v1_canonical_le(&mut out);
        } else {
            // Frozen v3/v4 body: the intent fields are scattered here.
            for iso in self.intent.switch_iso {
                (
                    iso.possession,
                    iso.handler,
                    iso.prev_guard,
                    iso.guard,
                    iso.ticks_left,
                    iso.flagged,
                    iso.small_vs_big,
                )
                    .write_canonical_le(&mut out);
            }
            self.intent.loose_pass_target.write_canonical_le(&mut out);
            for own in self.intent.self_coach {
                own.write_le(&mut out);
            }
            self.intent.decision_owner.write_canonical_le(&mut out);
            if version >= V4 {
                self.persistent_hold_semantics.write_canonical_le(&mut out);
                write_hold_commitments(&self.intent.hold_commitments, &mut out);
                write_follow_play_carry(&self.intent.follow_play_carry, &mut out);
            }
            self.intent.observed_coverage.write_canonical_le(&mut out);
            self.intent
                .inbound_roles
                .map(|(side, lineup, roles)| (side, lineup, roles.initiator, roles.receiver))
                .write_canonical_le(&mut out);
        }
        write_policy(&self.policies, &mut out);
        self.ccd_hooks.write_canonical_le(&mut out);
        self.referee
            .map(|r| match r {
                RefereeOverride::InadvertentWhistle => 0u8,
                RefereeOverride::Flopping => 1,
                RefereeOverride::InboundBump => 2,
                RefereeOverride::MovingScreen => 3,
            })
            .write_canonical_le(&mut out);
        if version < V5 {
            if let Some(state) = &self.intent.strict_policy {
                write_strict_policy(state, &mut out);
            }
        }
        if version >= VERSION {
            write_plh1_tlv(&self.player_harnesses, &mut out);
            if let Some(ci) = &self.coach_intents {
                write_coi1_tlv(ci, &mut out);
            }
            if let Some(pl) = &self.action_ledgers {
                write_ael1_tlv(pl, &mut out);
            }
        }
        out
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub(super) fn encode_legacy_v3(&self) -> Result<Vec<u8>, SliceCheckpointError> {
        self.validate()?;
        let core_bytes = self.core.try_to_canonical_le_bytes()?;
        let mut bytes = self.payload_version_with_core_bytes(LEGACY_VERSION, &core_bytes);
        let checksum = sha256_bytes(&bytes);
        bytes.extend_from_slice(&checksum);
        check_size(bytes.len())?;
        Ok(bytes)
    }

    /// Encode in the frozen `HSC3 v5` (`INT1`) format for backward-compatibility tests.
    #[doc(hidden)]
    pub fn encode_legacy_v5(&self) -> Result<Vec<u8>, SliceCheckpointError> {
        self.validate()?;
        let core_bytes = self.core.try_to_canonical_le_bytes()?;
        let mut bytes = self.payload_version_with_core_bytes(V5, &core_bytes);
        let checksum = sha256_bytes(&bytes);
        bytes.extend_from_slice(&checksum);
        check_size(bytes.len())?;
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SliceCheckpointError> {
        check_size(bytes.len())?;
        let (payload, checksum) = bytes
            .split_at_checked(bytes.len().saturating_sub(32))
            .ok_or(DecodeError::InvalidMagic)?;
        let mut r = CanonicalReader::new(payload);
        if r.read_bytes(4)? != MAGIC {
            return Err(DecodeError::InvalidMagic.into());
        }
        let version = u16::read_canonical_le(&mut r)?;
        if version != VERSION && version != V5 && version != V4 && version != LEGACY_VERSION {
            return Err(DecodeError::UnsupportedVersion { version }.into());
        }
        if sha256_bytes(payload).as_slice() != checksum {
            return Err(DecodeError::ChecksumMismatch.into());
        }
        let spec_hash = Hash::read_canonical_le(&mut r)?;
        let quarter = u8::read_canonical_le(&mut r)?;
        let segment = match r.read_u8()? {
            0 => ReplaySegment::Opening,
            1 => ReplaySegment::Play {
                offense: CommandSide::read_canonical_le(&mut r)?,
            },
            2 => ReplaySegment::PeriodTransition,
            3 => ReplaySegment::Finished {
                reason: GameEndReason::read_canonical_le(&mut r)?,
            },
            _ => return Err(SliceCheckpointError::Invalid("segment tag")),
        };
        let length = u32::read_canonical_le(&mut r)? as usize;
        let core = EngineCheckpointSnapshotV2::from_canonical_le_bytes(r.read_bytes(length)?)?;
        let anchor = ReplayBoundary::restore_position(&core.state, quarter, segment)
            .map_err(SliceCheckpointError::Boundary)?;
        let last_hashes = <(Hash, Hash, Hash)>::read_canonical_le(&mut r)?;
        let public_frame = PublicFrameV1::read_le(&mut r, 30)?;
        let debug_frame = DebugOverlayFrameV1::read_le(&mut r, u16::MAX, u16::MAX, &public_frame)?;
        let target_xy = <[[u64; 2]; 10]>::read_canonical_le(&mut r)?;
        let frame_epv_centi = <[i16; 10]>::read_canonical_le(&mut r)?;
        let frame_debug_flags = <[u8; 10]>::read_canonical_le(&mut r)?;
        let frame_def_rule_idx = u16::read_canonical_le(&mut r)?;
        let (persistent_hold_semantics, intent) = if version >= VERSION {
            let persistent_hold_semantics = bool::read_canonical_le(&mut r)?;
            let intent = EngineIntentState::read_canonical_le(&mut r)?;
            (persistent_hold_semantics, intent)
        } else if version == V5 {
            let persistent_hold_semantics = bool::read_canonical_le(&mut r)?;
            let intent = EngineIntentState::read_v1_canonical_le(&mut r)?;
            (persistent_hold_semantics, intent)
        } else {
            // Frozen v3/v4 body: read the scattered fields, then normalise.
            let mut switch_iso = [SwitchIsoState::default(); 2];
            for iso in &mut switch_iso {
                let (possession, handler, prev_guard, guard, ticks_left, flagged, small_vs_big) =
                    <(u32, Option<u8>, Option<u8>, Option<u8>, u8, bool, bool)>::read_canonical_le(
                        &mut r,
                    )?;
                *iso = SwitchIsoState {
                    possession,
                    handler,
                    prev_guard,
                    guard,
                    ticks_left,
                    flagged,
                    small_vs_big,
                };
            }
            let loose_pass_target = Option::<u8>::read_canonical_le(&mut r)?;
            let self_coach = [
                SelfCoachFrameSidecar::read_le(&mut r)?,
                SelfCoachFrameSidecar::read_le(&mut r)?,
            ];
            let decision_owner = <[DecisionOwner; 2]>::read_canonical_le(&mut r)?;
            // V3 predates the persistent Hold commitment. Its checkpoints remain
            // readable with the old one-tick no-op semantics; V4 carries the new
            // continuation explicitly instead of inferring a decision that never ran.
            let (persistent_hold_semantics, hold_commitments, follow_play_carry) = if version >= V4
            {
                (
                    bool::read_canonical_le(&mut r)?,
                    read_hold_commitments(&mut r)?,
                    read_follow_play_carry(&mut r)?,
                )
            } else {
                (false, [None; 2], [None; 2])
            };
            let observed_coverage = <[u8; 2]>::read_canonical_le(&mut r)?;
            let inbound_roles = Option::<(CommandSide, [u8; 5], u8, u8)>::read_canonical_le(
                &mut r,
            )?
            .map(|(side, lineup, initiator, receiver)| {
                (
                    side,
                    lineup,
                    SetPieceRoles {
                        initiator,
                        receiver,
                    },
                )
            });
            let pre_strict = EngineIntentState {
                switch_iso,
                loose_pass_target,
                self_coach,
                decision_owner,
                hold_commitments,
                follow_play_carry,
                observed_coverage,
                inbound_roles,
                strict_policy: None,
                play_status: [crate::intent_state::PlayStatus::Forming; 2],
                pre_catch_scan: [None; 2],
                hold_accepted_min_def_cm: [0; 2],
                hold_accepted_open_outlet: [false; 2],
            };
            (persistent_hold_semantics, pre_strict)
        };
        let policies = read_policy(&mut r)?;
        let ccd_hooks = <(bool, bool)>::read_canonical_le(&mut r)?;
        let referee = match Option::<u8>::read_canonical_le(&mut r)? {
            None => None,
            Some(0) => Some(RefereeOverride::InadvertentWhistle),
            Some(1) => Some(RefereeOverride::Flopping),
            Some(2) => Some(RefereeOverride::InboundBump),
            Some(3) => Some(RefereeOverride::MovingScreen),
            _ => return Err(SliceCheckpointError::Invalid("referee tag")),
        };
        let mut intent = intent;
        if version < V5 {
            intent.strict_policy = read_strict_policy(&mut r)?;
        }
        let (player_harnesses, coach_intents, action_ledgers) = if version >= VERSION {
            let ph = read_plh1_tlv_opt(&mut r)?.unwrap_or([PlayerHarness::default(); 10]);
            let ci = read_coi1_tlv_opt(&mut r)?;
            let pl = read_ael1_tlv_opt(&mut r)?;
            (ph, ci, pl)
        } else {
            ([PlayerHarness::default(); 10], None, None)
        };
        r.ensure_eof()?;
        let checkpoint = Self {
            anchor,
            spec_hash,
            core,
            last_hashes,
            public_frame,
            debug_frame,
            target_xy,
            frame_epv_centi,
            frame_debug_flags,
            frame_def_rule_idx,
            persistent_hold_semantics,
            intent,
            policies,
            ccd_hooks,
            referee,
            player_harnesses,
            coach_intents,
            action_ledgers,
        };
        checkpoint.validate()?;
        if version == VERSION && checkpoint.try_payload()? != payload {
            return Err(SliceCheckpointError::Invalid("noncanonical encoding"));
        }
        Ok(checkpoint)
    }
}

fn check_size(bytes: usize) -> Result<(), DecodeError> {
    if bytes > MAX_BYTES {
        return Err(DecodeError::ChunkPayloadTooLarge {
            bytes,
            limit: MAX_BYTES,
        });
    }
    Ok(())
}

fn write_reference(
    side: TeamSide,
    point: DecisionPointId,
    id: &str,
    hash: Hash,
    out: &mut Vec<u8>,
) {
    u8::from(side == TeamSide::Away).write_canonical_le(out);
    write_name(point.name(), out);
    write_name(id, out);
    hash.write_canonical_le(out);
}

fn write_name(value: &str, out: &mut Vec<u8>) {
    (value.len() as u8).write_canonical_le(out);
    out.extend_from_slice(value.as_bytes());
}

fn read_name<'a>(r: &mut CanonicalReader<'a>) -> Result<&'a str, SliceCheckpointError> {
    let len = r.read_u8()?;
    if len == 0 || len > 64 {
        return Err(SliceCheckpointError::Invalid("policy identifier length"));
    }
    core::str::from_utf8(r.read_bytes(usize::from(len))?)
        .map_err(|_| DecodeError::InvalidUtf8.into())
}

fn read_reference(
    r: &mut CanonicalReader<'_>,
) -> Result<(TeamSide, DecisionPointId, String, Hash), SliceCheckpointError> {
    let side = match r.read_u8()? {
        0 => TeamSide::Home,
        1 => TeamSide::Away,
        _ => return Err(SliceCheckpointError::Invalid("policy team")),
    };
    let point = DecisionPointId::from_name(read_name(r)?)
        .ok_or(SliceCheckpointError::Invalid("policy decision point"))?;
    let id = read_name(r)?.to_owned();
    if !id
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
    {
        return Err(SliceCheckpointError::Invalid("policy identifier"));
    }
    Ok((side, point, id, Hash::read_canonical_le(r)?))
}

fn valid_follow_play_carry(
    target: crate::model::FollowPlayTarget,
    accepted_tick: u32,
    side: usize,
    state: &crate::wire_schema_v1::GameState,
) -> bool {
    accepted_tick <= state.sim_tick
        && usize::from(target.handler_role) < 5
        && usize::from(target.task_role) < 5
        && target.play_id == state.active_play_id[side]
        && target.phase_idx == state.play_phase_idx[side]
        && state.ball.owner_slot.is_some_and(|slot| {
            usize::from(slot) / 5 == side
                && usize::from(slot) % 5 == usize::from(target.handler_role)
                && state.team_states[side].active_lineup_slots[usize::from(target.handler_role)]
                    != crate::ROSTER_IDX_NONE
        })
}

fn write_policy(policy: &PolicyControlSnapshot, out: &mut Vec<u8>) {
    (
        policy.tick,
        policy.next_sequence,
        policy.established_control,
        policy.control_boundary,
    )
        .write_canonical_le(out);
    (policy.bindings.len() as u16).write_canonical_le(out);
    for b in &policy.bindings {
        write_reference(b.side, b.point, &b.policy_id, b.params_hash, out);
        match b.scope {
            None => 0u8.write_canonical_le(out),
            Some(PersonalScope::RosterRank(n)) => {
                1u8.write_canonical_le(out);
                n.write_canonical_le(out);
            }
            Some(PersonalScope::LineupSlot(n)) => {
                2u8.write_canonical_le(out);
                n.write_canonical_le(out);
            }
        }
    }
    (policy.pending.len() as u8).write_canonical_le(out);
    for p in &policy.pending {
        (p.sequence, p.request.not_before_tick).write_canonical_le(out);
        write_reference(
            p.request.side,
            p.request.point,
            &p.request.policy_id,
            p.params_hash,
            out,
        );
    }
}

fn read_policy(r: &mut CanonicalReader<'_>) -> Result<PolicyControlSnapshot, SliceCheckpointError> {
    let (tick, next_sequence, established_control, control_boundary) =
        <(u32, u64, Option<CommandSide>, bool)>::read_canonical_le(r)?;
    let count = usize::from(u16::read_canonical_le(r)?);
    if count > MAX_POLICY_BINDINGS {
        return Err(SliceCheckpointError::Invalid("policy binding count"));
    }
    let mut bindings = Vec::with_capacity(count);
    let mut previous_key = None;
    for _ in 0..count {
        let (side, point, policy_id, params_hash) = read_reference(r)?;
        let scope = match r.read_u8()? {
            0 => None,
            1 => Some(PersonalScope::RosterRank(r.read_u8()?)),
            2 => Some(PersonalScope::LineupSlot(r.read_u8()?)),
            _ => return Err(SliceCheckpointError::Invalid("policy scope")),
        };
        // Registry snapshots group team bindings first, then individual bindings.
        let key = (scope.is_some(), side, point, scope);
        if previous_key.is_some_and(|prev| prev >= key) {
            return Err(SliceCheckpointError::Invalid("policy binding order"));
        }
        previous_key = Some(key);
        bindings.push(PolicyBindingSnapshot {
            side,
            point,
            policy_id,
            params_hash,
            scope,
        });
    }
    let count = usize::from(r.read_u8()?);
    if count > MAX_PENDING {
        return Err(SliceCheckpointError::Invalid("policy switch count"));
    }
    let mut pending = Vec::with_capacity(count);
    for _ in 0..count {
        let (sequence, not_before_tick) = <(u64, u32)>::read_canonical_le(r)?;
        let (side, point, policy_id, params_hash) = read_reference(r)?;
        pending.push(PendingPolicySwitchSnapshot {
            sequence,
            request: SwitchPolicyBinding {
                side,
                point,
                policy_id,
                not_before_tick,
            },
            params_hash,
        });
    }
    Ok(PolicyControlSnapshot {
        tick,
        bindings,
        next_sequence,
        pending,
        established_control,
        control_boundary,
    })
}
