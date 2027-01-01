//! Versioned, compressed native slice files. Not a replacement for the public replay archive.

use std::io::Read;

use hoops_core::execution_hooks::{DecisionPointId, SwitchPolicyBinding, TeamSide};
use hoops_core::journal::{PossessionJournal, PossessionJournalEntry};
use hoops_core::slice::{
    ReplayPosition, ReplaySegment, SliceBoundary, SliceRunOutput, SliceStopReason,
};
use hoops_core::{
    sha256_bytes, AcceptedSliceInput, AnchoredCommand, CanonicalLeBytes, CanonicalReader,
    CommandPhase, DecodeError, MatchInitSpecV2, SliceCheckpointError, SliceCheckpointV3,
    SliceIngress, SliceIngressError, SliceInput, MAX_INIT_SPEC_BYTES, MAX_SIM_TICKS,
};
use thiserror::Error;

const VERSION: u16 = 1;
const HEADER_LEN: usize = 52;
const MAX_RAW: usize = 256 << 20;
const MAX_COMPRESSED: usize = 128 << 20;
const MAX_JOURNAL: usize = 8 << 20;
const MAX_INPUTS: usize = 131_072;
const MAX_CHECKPOINT: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SliceFileKind {
    Match,
    Standalone,
}

impl SliceFileKind {
    fn magic(self) -> &'static [u8; 4] {
        match self {
            Self::Match => b"HPSX",
            Self::Standalone => b"HSLC",
        }
    }
}

#[derive(Debug, Error)]
pub enum SliceArchiveError {
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error(transparent)]
    Checkpoint(#[from] SliceCheckpointError),
    #[error(transparent)]
    Ingress(#[from] SliceIngressError),
    #[error("journal or index JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("slice compression: {0}")]
    Compression(#[from] std::io::Error),
    #[error("invalid slice archive: {0}")]
    Invalid(&'static str),
    #[error("slice index {0} is out of range")]
    Index(usize),
}

pub type SliceDigest = [u8; 32];

#[derive(Debug, Clone)]
pub struct ArchivedSlice {
    pub inputs: Vec<AcceptedSliceInput>,
    pub stop_reason: SliceStopReason,
    pub output_sha256: SliceDigest,
    pub journal_entries: Vec<PossessionJournalEntry>,
}

impl ArchivedSlice {
    /// Only copy inputs consumed by this slice. Later receipts belong to its successor.
    pub fn from_run(
        inputs: &[AcceptedSliceInput],
        output: &SliceRunOutput,
    ) -> Result<Self, SliceArchiveError> {
        let consumed = inputs
            .get(..output.consumed_inputs)
            .ok_or(SliceArchiveError::Invalid("consumed input count"))?;
        Ok(Self {
            inputs: consumed.to_vec(),
            stop_reason: output.stop_reason,
            output_sha256: slice_output_sha256(output),
            journal_entries: output.journal_entries.clone(),
        })
    }
}

/// Indexed by physical replay segment, not by any statistical projection. Slice i
/// uses boundaries i and i+1: adjacent slices literally share a stored boundary.
#[derive(Debug, Clone)]
pub struct SliceArchive {
    pub kind: SliceFileKind,
    pub init_spec: MatchInitSpecV2,
    pub boundaries: Vec<SliceBoundary>,
    pub slices: Vec<ArchivedSlice>,
}

impl SliceArchive {
    pub fn standalone(&self, index: usize) -> Result<Self, SliceArchiveError> {
        let slice = self
            .slices
            .get(index)
            .ok_or(SliceArchiveError::Index(index))?;
        let end = index
            .checked_add(1)
            .ok_or(SliceArchiveError::Index(index))?;
        let boundaries = self
            .boundaries
            .get(index..=end)
            .ok_or(SliceArchiveError::Index(index))?;
        Ok(Self {
            kind: SliceFileKind::Standalone,
            init_spec: self.init_spec.clone(),
            boundaries: boundaries.to_vec(),
            slices: vec![slice.clone()],
        })
    }

    pub fn validate(&self) -> Result<(), SliceArchiveError> {
        if self.slices.is_empty()
            || self.slices.len() > MAX_SIM_TICKS as usize
            || self.boundaries.len() != self.slices.len() + 1
            || (self.kind == SliceFileKind::Standalone && self.slices.len() != 1)
        {
            return Err(SliceArchiveError::Invalid("boundary or slice count"));
        }
        let spec = self.init_spec.to_canonical_le_bytes();
        if spec.len() > MAX_INIT_SPEC_BYTES {
            return Err(SliceArchiveError::Invalid("match spec size"));
        }
        let spec_hash = sha256_bytes(&spec);
        for b in &self.boundaries {
            if b.checkpoint.init_spec_sha256() != spec_hash {
                return Err(SliceArchiveError::Invalid("match spec hash mismatch"));
            }
            if b.journal.last_completed_tick() != boundary_completed_tick(b) {
                return Err(SliceArchiveError::Invalid(
                    "journal/checkpoint tick mismatch",
                ));
            }
        }
        if self.kind == SliceFileKind::Match
            && (self.boundaries[0].checkpoint.boundary().position()
                != (ReplayPosition::ReadyForPreTick {
                    next_tick_to_execute: 1,
                })
                || self.boundaries[0].checkpoint.boundary().segment() != ReplaySegment::Opening
                || !matches!(
                    self.boundaries
                        .last()
                        .unwrap()
                        .checkpoint
                        .boundary()
                        .position(),
                    ReplayPosition::GameFinished { .. }
                ))
        {
            return Err(SliceArchiveError::Invalid(
                "match must include opening and terminal boundaries",
            ));
        }
        for (slice, pair) in self.slices.iter().zip(self.boundaries.windows(2)) {
            validate_segment(slice, &pair[0], &pair[1])?;
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, SliceArchiveError> {
        self.validate()?;
        let mut raw = Vec::new();
        write_block(
            &self.init_spec.to_canonical_le_bytes(),
            &mut raw,
            MAX_INIT_SPEC_BYTES,
        )?;
        (self.slices.len() as u32).write_canonical_le(&mut raw);
        for b in &self.boundaries {
            write_block(&b.checkpoint.encode()?, &mut raw, MAX_CHECKPOINT)?;
            write_block(&serde_json::to_vec(&b.journal)?, &mut raw, MAX_JOURNAL)?;
        }
        for s in &self.slices {
            write_block(
                &serde_json::to_vec(&(&s.stop_reason, &s.journal_entries))?,
                &mut raw,
                MAX_JOURNAL,
            )?;
            s.output_sha256.write_canonical_le(&mut raw);
            (s.inputs.len() as u32).write_canonical_le(&mut raw);
            for input in &s.inputs {
                write_input(input, &mut raw)?;
                if raw.len() > MAX_RAW {
                    return Err(SliceArchiveError::Invalid("archive payload size"));
                }
            }
        }
        let compressed = zstd::bulk::compress(&raw, 3)?;
        if compressed.len() > MAX_COMPRESSED {
            return Err(SliceArchiveError::Invalid("compressed size"));
        }
        let mut out = Vec::with_capacity(HEADER_LEN + compressed.len());
        out.extend_from_slice(self.kind.magic());
        VERSION.write_canonical_le(&mut out);
        out.extend_from_slice(&[1, 0]);
        (raw.len() as u64).write_canonical_le(&mut out);
        (compressed.len() as u32).write_canonical_le(&mut out);
        sha256_bytes(&raw).write_canonical_le(&mut out);
        out.extend_from_slice(&compressed);
        Ok(out)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, SliceArchiveError> {
        let mut r = CanonicalReader::new(bytes);
        let kind = match r.read_bytes(4)? {
            b"HPSX" => SliceFileKind::Match,
            b"HSLC" => SliceFileKind::Standalone,
            _ => return Err(DecodeError::InvalidMagic.into()),
        };
        let version = u16::read_canonical_le(&mut r)?;
        if version != VERSION {
            return Err(DecodeError::UnsupportedVersion { version }.into());
        }
        if r.read_u8()? != 1 {
            return Err(SliceArchiveError::Invalid("compression codec"));
        }
        r.read_zero_pad(1)?;
        let raw_len = u64::read_canonical_le(&mut r)?;
        let compressed_len = u32::read_canonical_le(&mut r)? as usize;
        let digest = SliceDigest::read_canonical_le(&mut r)?;
        if raw_len > MAX_RAW as u64 || compressed_len > MAX_COMPRESSED {
            return Err(SliceArchiveError::Invalid("archive size"));
        }
        let compressed = r.read_bytes(compressed_len)?;
        r.ensure_eof()?;
        if zstd::zstd_safe::find_frame_compressed_size(compressed).ok() != Some(compressed_len) {
            return Err(SliceArchiveError::Invalid(
                "expected exactly one compressed frame",
            ));
        }
        let mut decoder = zstd::stream::read::Decoder::new(compressed)?;
        decoder.window_log_max(28)?;
        let mut raw = Vec::new();
        decoder.take(raw_len + 1).read_to_end(&mut raw)?;
        if raw.len() as u64 != raw_len || sha256_bytes(&raw) != digest {
            return Err(DecodeError::ChecksumMismatch.into());
        }
        let mut r = CanonicalReader::new(&raw);
        let init_spec =
            MatchInitSpecV2::from_canonical_le_bytes(read_block(&mut r, MAX_INIT_SPEC_BYTES)?)?;
        let count = u32::read_canonical_le(&mut r)? as usize;
        if count == 0
            || count > MAX_SIM_TICKS as usize
            || (kind == SliceFileKind::Standalone && count != 1)
        {
            return Err(SliceArchiveError::Invalid("slice count"));
        }
        let mut boundaries = Vec::with_capacity((count + 1).min(512));
        for _ in 0..=count {
            let checkpoint = SliceCheckpointV3::decode(read_block(&mut r, MAX_CHECKPOINT)?)?;
            let journal: PossessionJournal =
                serde_json::from_slice(read_block(&mut r, MAX_JOURNAL)?)?;
            boundaries.push(SliceBoundary {
                checkpoint,
                journal,
            });
        }
        let mut slices = Vec::with_capacity(count.min(512));
        for _ in 0..count {
            let (stop_reason, journal_entries) =
                serde_json::from_slice(read_block(&mut r, MAX_JOURNAL)?)?;
            let output_sha256 = SliceDigest::read_canonical_le(&mut r)?;
            let input_count = u32::read_canonical_le(&mut r)? as usize;
            if input_count > MAX_INPUTS {
                return Err(SliceArchiveError::Invalid("input count"));
            }
            let mut inputs = Vec::with_capacity(input_count.min(256));
            for _ in 0..input_count {
                inputs.push(read_input(&mut r)?);
            }
            slices.push(ArchivedSlice {
                inputs,
                stop_reason,
                output_sha256,
                journal_entries,
            });
        }
        r.ensure_eof()?;
        let archive = Self {
            kind,
            init_spec,
            boundaries,
            slices,
        };
        archive.validate()?;
        Ok(archive)
    }
}

fn boundary_completed_tick(b: &SliceBoundary) -> Option<u32> {
    match b.checkpoint.boundary().position() {
        ReplayPosition::ReadyForPreTick {
            next_tick_to_execute,
        } => next_tick_to_execute.checked_sub(1),
        ReplayPosition::GameFinished { final_tick } => Some(final_tick),
    }
}

fn validate_segment(
    slice: &ArchivedSlice,
    start: &SliceBoundary,
    end: &SliceBoundary,
) -> Result<(), SliceArchiveError> {
    let a = start.checkpoint.boundary();
    let b = end.checkpoint.boundary();
    let ReplayPosition::ReadyForPreTick {
        next_tick_to_execute: first,
    } = a.position()
    else {
        return Err(SliceArchiveError::Invalid("terminal start"));
    };
    let last = boundary_completed_tick(end).ok_or(SliceArchiveError::Invalid("end tick"))?;
    let reason_valid = match slice.stop_reason {
        SliceStopReason::PlayOpened { offense } => {
            a.segment() == ReplaySegment::Opening
                && b.segment() == (ReplaySegment::Play { offense })
                && a.quarter() == b.quarter()
        }
        SliceStopReason::PossessionEnded { previous, next } => {
            previous != next
                && a.segment() == (ReplaySegment::Play { offense: previous })
                && b.segment() == (ReplaySegment::Play { offense: next })
                && a.quarter() == b.quarter()
        }
        SliceStopReason::PeriodEnded => {
            a.segment() != ReplaySegment::PeriodTransition
                && b.segment() == ReplaySegment::PeriodTransition
                && a.quarter() == b.quarter()
        }
        SliceStopReason::PeriodTransitionComplete => {
            a.segment() == ReplaySegment::PeriodTransition
                && matches!(
                    b.segment(),
                    ReplaySegment::Opening | ReplaySegment::Play { .. }
                )
                && a.quarter().checked_add(1) == Some(b.quarter())
                && first == last
        }
        SliceStopReason::GameOver { reason } => {
            b.segment() == (ReplaySegment::Finished { reason }) && a.quarter() == b.quarter()
        }
    };
    if !reason_valid
        || first > last
        || last > MAX_SIM_TICKS
        || slice.inputs.len() > MAX_INPUTS
        || slice
            .inputs
            .iter()
            .any(|r| !(first..=last).contains(&r.accepted_at_tick))
    {
        return Err(SliceArchiveError::Invalid(
            "segment, interval, or input count",
        ));
    }
    let mut command_seq = start.checkpoint.next_ingress_seq();
    let mut policy_seq = start.checkpoint.next_policy_sequence();
    SliceIngress::new(&slice.inputs, a.position(), command_seq, policy_seq)?;
    for i in &slice.inputs {
        match i.input {
            SliceInput::Command(_) => command_seq += 1,
            SliceInput::PolicySwitch { .. } => policy_seq += 1,
        }
    }
    if command_seq != end.checkpoint.next_ingress_seq()
        || policy_seq != end.checkpoint.next_policy_sequence()
    {
        return Err(SliceArchiveError::Invalid("end input watermarks"));
    }
    Ok(())
}

fn write_block(bytes: &[u8], out: &mut Vec<u8>, max: usize) -> Result<(), SliceArchiveError> {
    if bytes.len() > max || out.len().saturating_add(bytes.len() + 4) > MAX_RAW {
        return Err(SliceArchiveError::Invalid("block size"));
    }
    (bytes.len() as u32).write_canonical_le(out);
    out.extend_from_slice(bytes);
    Ok(())
}

fn read_block<'a>(r: &mut CanonicalReader<'a>, max: usize) -> Result<&'a [u8], SliceArchiveError> {
    let len = u32::read_canonical_le(r)? as usize;
    if len > max {
        return Err(SliceArchiveError::Invalid("block size"));
    }
    Ok(r.read_bytes(len)?)
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
}

fn write_input(input: &AcceptedSliceInput, out: &mut Vec<u8>) -> Result<(), SliceArchiveError> {
    input.accepted_at_tick.write_canonical_le(out);
    input.accepted_phase.write_canonical_le(out);
    match &input.input {
        SliceInput::Command(c) => {
            out.push(0);
            c.write_canonical_le(out);
        }
        SliceInput::PolicySwitch {
            sequence,
            request,
            params_hash,
        } => {
            if !valid_id(&request.policy_id) {
                return Err(SliceArchiveError::Invalid("policy identifier"));
            }
            out.push(1);
            sequence.write_canonical_le(out);
            out.push(u8::from(request.side == TeamSide::Away));
            request.point.name().to_owned().write_canonical_le(out);
            request.policy_id.write_canonical_le(out);
            request.not_before_tick.write_canonical_le(out);
            params_hash.write_canonical_le(out);
        }
    }
    Ok(())
}

fn read_input(r: &mut CanonicalReader<'_>) -> Result<AcceptedSliceInput, SliceArchiveError> {
    let accepted_at_tick = u32::read_canonical_le(r)?;
    let accepted_phase = CommandPhase::read_canonical_le(r)?;
    let input = match r.read_u8()? {
        0 => SliceInput::Command(AnchoredCommand::read_canonical_le(r)?),
        1 => {
            let sequence = u64::read_canonical_le(r)?;
            let side = match r.read_u8()? {
                0 => TeamSide::Home,
                1 => TeamSide::Away,
                _ => return Err(SliceArchiveError::Invalid("policy side")),
            };
            let point = DecisionPointId::from_name(&String::read_canonical_le(r)?)
                .ok_or(SliceArchiveError::Invalid("decision point"))?;
            let policy_id = String::read_canonical_le(r)?;
            if !valid_id(&policy_id) {
                return Err(SliceArchiveError::Invalid("policy identifier"));
            }
            let not_before_tick = u32::read_canonical_le(r)?;
            let params_hash = SliceDigest::read_canonical_le(r)?;
            SliceInput::PolicySwitch {
                sequence,
                request: SwitchPolicyBinding {
                    side,
                    point,
                    policy_id,
                    not_before_tick,
                },
                params_hash,
            }
        }
        _ => return Err(SliceArchiveError::Invalid("input tag")),
    };
    Ok(AcceptedSliceInput {
        accepted_at_tick,
        accepted_phase,
        input,
    })
}

/// For replay verification, independent of journal bytes, checkpoints and compression.
/// Streams are grouped in order, each prefixed by its record count.
pub fn slice_output_sha256(output: &SliceRunOutput) -> SliceDigest {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(b"HOOPS_SLICE_OUTPUT_V1\0");
    let s = &output.outputs;
    for len in [
        s.public_frames.len(),
        s.debug_frames.len(),
        s.self_coach_frames.len(),
        s.events.len(),
        s.hashes.len(),
    ] {
        h.update((len as u64).to_le_bytes());
    }
    let mut scratch = Vec::new();
    for frame in &s.public_frames {
        frame.write_le(&mut scratch);
        h.update(&scratch);
        scratch.clear();
    }
    for frame in &s.debug_frames {
        frame.write_le(&mut scratch);
        h.update(&scratch);
        scratch.clear();
    }
    for (side, frame) in &s.self_coach_frames {
        h.update([*side]);
        frame.write_le(&mut scratch);
        h.update(&scratch);
        scratch.clear();
    }
    for event in &s.events {
        event.write_le(&mut scratch);
        h.update(&scratch);
        scratch.clear();
    }
    for (tick, state, event, rolling) in &s.hashes {
        h.update(tick.to_le_bytes());
        h.update(state);
        h.update(event);
        h.update(rolling);
    }
    h.finalize().into()
}
