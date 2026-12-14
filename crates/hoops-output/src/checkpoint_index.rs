//! Checkpoint index for finished-match archives (`HCKP`).
//!
//! A What-If branch used to replay the whole match from tick 0 to reach the
//! branch tick. This sidecar stores, for one published replay, the engine
//! anchors needed to restore near any tick, the per-100-tick hash records that
//! replay verification consumes, and the on-court score change points, so
//! a branch costs at most one catch-up interval of simulation plus an archive
//! decode. It is derived data: deleting the file only sends What-If back to the
//! full-replay path, and the lazy builder regenerates it from the `.hreplay`.
//!
//! Layout (canonical little-endian): magic `HCKP`, version, flags, reserved, the
//! SHA-256 of the replay manifest the index describes, tick counts, three sections
//! (hash records, score changes, zstd engine snapshots), then a SHA-256 over
//! everything before it. An index is only used when its replay digest equals the
//! digest of the `.hreplay` it sits next to and a SHA-256 of the exact canonical raw
//! frame/debug/event stream decoded from the corresponding published debug bundle.
use std::io::Read;

use hoops_core::{
    CanonicalLeBytes, CanonicalReader, DecodeError, EngineCheckpointSnapshotV2, TickHashesRecord,
};
use sha2::{Digest, Sha256};

use crate::error::OutputError;

pub const CHECKPOINT_INDEX_MAGIC: [u8; 4] = *b"HCKP";
pub const CHECKPOINT_INDEX_VERSION: u16 = 2;
/// Engine anchors are stored before every multiple of this tick (and at tick 1).
pub const CHECKPOINT_INDEX_INTERVAL: u32 = 600;
/// Hash records are kept at this stride, matching replay verification checkpoints.
pub const REPLAY_HASH_CHECKPOINT_STRIDE: u32 = 100;
pub const MAX_CHECKPOINT_INDEX_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_CHECKPOINT_SNAPSHOT_BYTES: u32 = 4 * 1024 * 1024;
const HEADER_BYTES: usize = 4 + 2 + 1 + 1 + 32 + 32 + 4 * 5;
const DIGEST_BYTES: usize = 32;

#[derive(Debug, Clone, PartialEq)]
pub struct CheckpointIndex {
    /// SHA-256 of the canonical `ReplayManifest` bytes this index was built from.
    pub replay_digest: [u8; 32],
    /// SHA-256 of `encode_raw_stream(public_frames, Some(debug_frames), events)` from
    /// the same engine run as the index; binds the published bundle to this trace.
    pub raw_stream_sha256: [u8; 32],
    /// Number of frames in the match (ticks `0..=last_frame_tick`).
    pub frame_count: u32,
    /// Engine `sim_tick` after the final step, as `ReplayVerificationV1.final_tick`.
    pub final_tick: u32,
    /// `(tick, state, event, rolling)` for every `tick % 100 == 0`, ascending.
    pub hash_records: Vec<TickHashesRecord>,
    /// On-court score after completing `after_tick`, only where it changed; the
    /// score before the first entry is `[0, 0]`. Official overrides are not applied,
    /// matching the What-If baseline's `score_on_court` semantics.
    pub score_changes: Vec<(u32, [u16; 2])>,
    /// `(anchor_tick, snapshot)`: the snapshot is the state BEFORE `anchor_tick`
    /// (`sim_tick == anchor_tick` once restored), ascending.
    pub snapshots: Vec<(u32, EngineCheckpointSnapshotV2)>,
}

impl CheckpointIndex {
    /// Largest stored anchor with `anchor_tick <= branch_tick`, if any.
    pub fn anchor_for(&self, branch_tick: u32) -> Option<&EngineCheckpointSnapshotV2> {
        let end = self.snapshots.partition_point(|(t, _)| *t <= branch_tick);
        end.checked_sub(1).map(|i| &self.snapshots[i].1)
    }

    /// Anchor tick that `anchor_for` would return, for diagnostics and tests.
    pub fn anchor_tick_for(&self, branch_tick: u32) -> Option<u32> {
        let end = self.snapshots.partition_point(|(t, _)| *t <= branch_tick);
        end.checked_sub(1).map(|i| self.snapshots[i].0)
    }

    /// Hash records with `tick < bound_tick` (the records that exist before a step at `bound_tick`).
    pub fn hash_records_before(&self, bound_tick: u32) -> &[TickHashesRecord] {
        let end = self.hash_records.partition_point(|r| r.0 < bound_tick);
        &self.hash_records[..end]
    }

    /// On-court score after completing `after_tick` (or `[0, 0]` when nothing changed yet).
    pub fn score_after(&self, after_tick: u32) -> [u16; 2] {
        let end = self
            .score_changes
            .partition_point(|(t, _)| *t <= after_tick);
        end.checked_sub(1)
            .map(|i| self.score_changes[i].1)
            .unwrap_or([0, 0])
    }

    /// True when this index was built from exactly these replay manifest bytes.
    pub fn matches_replay(&self, manifest: &hoops_core::ReplayManifest) -> bool {
        self.replay_digest == <[u8; 32]>::from(Sha256::digest(manifest.to_canonical_le_bytes()))
    }

    /// True only when the index is bound to the exact published raw bundle bytes.
    pub fn matches_raw_stream(&self, raw: &[u8]) -> bool {
        self.raw_stream_sha256 == <[u8; 32]>::from(Sha256::digest(raw))
    }

    fn validate(&self) -> Result<(), DecodeError> {
        let frames = self.frame_count as usize;
        let bad = |field: &'static str| DecodeError::InvalidFieldValue { field };
        if self.hash_records.len() > frames / REPLAY_HASH_CHECKPOINT_STRIDE as usize + 2
            || self.snapshots.len() > frames / CHECKPOINT_INDEX_INTERVAL as usize + 2
            || self.score_changes.len() > frames * 2 + 2
        {
            return Err(bad("CheckpointIndex.counts"));
        }
        if self
            .hash_records
            .iter()
            .any(|r| r.0 % REPLAY_HASH_CHECKPOINT_STRIDE != 0 || r.0 >= self.frame_count)
            || self.hash_records.windows(2).any(|w| w[0].0 >= w[1].0)
        {
            return Err(bad("CheckpointIndex.hash_records"));
        }
        if self
            .score_changes
            .iter()
            .any(|(t, _)| *t > self.frame_count)
            || self.score_changes.windows(2).any(|w| w[0].0 >= w[1].0)
        {
            return Err(bad("CheckpointIndex.score_changes"));
        }
        let anchors_ok = self.snapshots.first().is_none_or(|(t, _)| *t == 1)
            && self
                .snapshots
                .iter()
                .skip(1)
                .all(|(t, _)| *t % CHECKPOINT_INDEX_INTERVAL == 0 && *t <= self.frame_count)
            && self.snapshots.windows(2).all(|w| w[0].0 < w[1].0);
        if !anchors_ok || self.final_tick > self.frame_count + 1 {
            return Err(bad("CheckpointIndex.snapshots"));
        }
        Ok(())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let snapshot_bytes: Vec<(u32, usize, Vec<u8>)> = self
            .snapshots
            .iter()
            .map(|(t, s)| {
                let raw = s
                    .try_to_canonical_le_bytes()
                    .expect("encode checkpoint snapshot");
                (
                    *t,
                    raw.len(),
                    zstd::encode_all(&raw[..], 3).expect("zstd compress snapshot"),
                )
            })
            .collect();
        let mut out = Vec::with_capacity(
            HEADER_BYTES
                + self.hash_records.len() * 100
                + self.score_changes.len() * 8
                + snapshot_bytes.iter().map(|s| 12 + s.2.len()).sum::<usize>()
                + DIGEST_BYTES,
        );
        out.extend_from_slice(&CHECKPOINT_INDEX_MAGIC);
        out.extend_from_slice(&CHECKPOINT_INDEX_VERSION.to_le_bytes());
        out.push(0); // flags == 0
        out.push(0); // reserved == 0
        out.extend_from_slice(&self.replay_digest);
        out.extend_from_slice(&self.raw_stream_sha256);
        out.extend_from_slice(&self.frame_count.to_le_bytes());
        out.extend_from_slice(&self.final_tick.to_le_bytes());
        out.extend_from_slice(&(self.hash_records.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.score_changes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(snapshot_bytes.len() as u32).to_le_bytes());
        for (tick, state, event, rolling) in &self.hash_records {
            out.extend_from_slice(&tick.to_le_bytes());
            out.extend_from_slice(state);
            out.extend_from_slice(event);
            out.extend_from_slice(rolling);
        }
        for (after_tick, score) in &self.score_changes {
            out.extend_from_slice(&after_tick.to_le_bytes());
            out.extend_from_slice(&score[0].to_le_bytes());
            out.extend_from_slice(&score[1].to_le_bytes());
        }
        for (anchor, raw_len, zst) in &snapshot_bytes {
            out.extend_from_slice(&anchor.to_le_bytes());
            out.extend_from_slice(&(*raw_len as u32).to_le_bytes());
            out.extend_from_slice(&(zst.len() as u32).to_le_bytes());
            out.extend_from_slice(zst);
        }
        let digest = Sha256::digest(&out);
        out.extend_from_slice(&digest);
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, OutputError> {
        let decode = |e: DecodeError| OutputError::Decode(e);
        if bytes.len() < HEADER_BYTES + DIGEST_BYTES {
            return Err(decode(DecodeError::UnexpectedEof {
                offset: bytes.len(),
            }));
        }
        if bytes.len() > MAX_CHECKPOINT_INDEX_BYTES {
            return Err(decode(DecodeError::ManifestTooLarge {
                bytes: bytes.len(),
                limit: MAX_CHECKPOINT_INDEX_BYTES,
            }));
        }
        let (body, digest) = bytes.split_at(bytes.len() - DIGEST_BYTES);
        if Sha256::digest(body).as_slice() != digest {
            return Err(decode(DecodeError::ChecksumMismatch));
        }
        let mut r = CanonicalReader::new(body);
        if r.read_bytes(4)? != CHECKPOINT_INDEX_MAGIC {
            return Err(decode(DecodeError::InvalidMagic));
        }
        let version = u16::read_canonical_le(&mut r)?;
        if version != CHECKPOINT_INDEX_VERSION {
            return Err(decode(DecodeError::UnsupportedVersion { version }));
        }
        let flags = r.read_u8()?;
        if flags != 0 {
            return Err(decode(DecodeError::InvalidFieldValue {
                field: "CheckpointIndex.flags",
            }));
        }
        r.read_zero_pad(1)?;
        let replay_digest = <[u8; 32]>::read_canonical_le(&mut r)?;
        let raw_stream_sha256 = <[u8; 32]>::read_canonical_le(&mut r)?;
        let frame_count = u32::read_canonical_le(&mut r)?;
        let final_tick = u32::read_canonical_le(&mut r)?;
        let hash_count = u32::read_canonical_le(&mut r)? as usize;
        let score_count = u32::read_canonical_le(&mut r)? as usize;
        let snapshot_count = u32::read_canonical_le(&mut r)? as usize;
        // Bound every count by the bytes that remain before allocating.
        let remaining = body.len() - HEADER_BYTES;
        if hash_count > remaining / 100
            || score_count > remaining / 8
            || snapshot_count > remaining / 12
        {
            return Err(decode(DecodeError::InvalidFieldValue {
                field: "CheckpointIndex.counts",
            }));
        }
        let mut hash_records = Vec::with_capacity(hash_count);
        for _ in 0..hash_count {
            let tick = u32::read_canonical_le(&mut r)?;
            let state = <[u8; 32]>::read_canonical_le(&mut r)?;
            let event = <[u8; 32]>::read_canonical_le(&mut r)?;
            let rolling = <[u8; 32]>::read_canonical_le(&mut r)?;
            hash_records.push((tick, state, event, rolling));
        }
        let mut score_changes = Vec::with_capacity(score_count);
        for _ in 0..score_count {
            let after_tick = u32::read_canonical_le(&mut r)?;
            let home = u16::read_canonical_le(&mut r)?;
            let away = u16::read_canonical_le(&mut r)?;
            score_changes.push((after_tick, [home, away]));
        }
        let mut snapshots = Vec::with_capacity(snapshot_count);
        for _ in 0..snapshot_count {
            let anchor = u32::read_canonical_le(&mut r)?;
            let raw_len = u32::read_canonical_le(&mut r)?;
            let zst_len = u32::read_canonical_le(&mut r)? as usize;
            if raw_len == 0 || raw_len > MAX_CHECKPOINT_SNAPSHOT_BYTES {
                return Err(decode(DecodeError::InvalidFieldValue {
                    field: "CheckpointIndex.snapshot_raw_bytes",
                }));
            }
            let zst = r.read_bytes(zst_len)?;
            let mut raw = Vec::with_capacity(raw_len as usize);
            zstd::stream::read::Decoder::new(zst)
                .map_err(|e| OutputError::Zstd(e.to_string()))?
                .take(u64::from(raw_len) + 1)
                .read_to_end(&mut raw)
                .map_err(|e| OutputError::Zstd(e.to_string()))?;
            if raw.len() != raw_len as usize {
                return Err(decode(DecodeError::InvalidFieldValue {
                    field: "CheckpointIndex.snapshot_raw_bytes",
                }));
            }
            snapshots.push((
                anchor,
                EngineCheckpointSnapshotV2::from_canonical_le_bytes(&raw)?,
            ));
        }
        if r.remaining() != 0 {
            return Err(decode(DecodeError::InvalidFieldValue {
                field: "CheckpointIndex.trailing_bytes",
            }));
        }
        let index = Self {
            replay_digest,
            raw_stream_sha256,
            frame_count,
            final_tick,
            hash_records,
            score_changes,
            snapshots,
        };
        index.validate()?;
        Ok(index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hoops_core::SimulationEngine;

    fn sample() -> CheckpointIndex {
        CheckpointIndex {
            replay_digest: [7; 32],
            raw_stream_sha256: [8; 32],
            frame_count: 1_500,
            final_tick: 1_499,
            hash_records: vec![
                (0, [1; 32], [2; 32], [3; 32]),
                (1_000, [4; 32], [5; 32], [6; 32]),
            ],
            score_changes: vec![(12, [2, 0]), (900, [2, 3])],
            snapshots: vec![],
        }
    }

    #[test]
    fn empty_anchor_set_round_trips_and_lookups_follow_tick_bounds() {
        let index = sample();
        let bytes = index.to_bytes();
        assert_eq!(CheckpointIndex::from_bytes(&bytes).unwrap(), index);
        assert!(index.anchor_for(1_400).is_none());
        assert_eq!(index.hash_records_before(1_000).len(), 1);
        assert_eq!(index.hash_records_before(1_001).len(), 2);
        assert_eq!(index.score_after(11), [0, 0]);
        assert_eq!(index.score_after(12), [2, 0]);
        assert_eq!(index.score_after(900), [2, 3]);
    }

    #[test]
    fn corruption_wrong_magic_flags_and_trailing_bytes_are_rejected() {
        let bytes = sample().to_bytes();
        let mut bad = bytes.clone();
        bad[70] ^= 1; // inside the body: digest mismatch
        assert!(matches!(
            CheckpointIndex::from_bytes(&bad),
            Err(OutputError::Decode(DecodeError::ChecksumMismatch))
        ));
        let mut bad = bytes.clone();
        let n = bad.len();
        bad[n - 1] ^= 1; // digest byte
        assert!(CheckpointIndex::from_bytes(&bad).is_err());
        let mut bad = bytes.clone();
        bad[0] = b'X';
        let n = bad.len();
        let digest = Sha256::digest(&bad[..n - DIGEST_BYTES]);
        bad[n - DIGEST_BYTES..].copy_from_slice(&digest);
        assert!(CheckpointIndex::from_bytes(&bad).is_err());
        let mut bad = bytes.clone();
        bad[6] = 1; // flags
        let n = bad.len();
        let digest = Sha256::digest(&bad[..n - DIGEST_BYTES]);
        bad[n - DIGEST_BYTES..].copy_from_slice(&digest);
        assert!(CheckpointIndex::from_bytes(&bad).is_err());
        let mut trailing = bytes.clone();
        trailing.insert(n - DIGEST_BYTES, 0);
        let digest = Sha256::digest(&trailing[..n - DIGEST_BYTES]);
        trailing[n - DIGEST_BYTES + 1..].copy_from_slice(&digest);
        assert!(CheckpointIndex::from_bytes(&trailing).is_err());
        assert!(CheckpointIndex::from_bytes(&bytes[..HEADER_BYTES]).is_err());
        let mut counts = bytes.clone();
        let hash_count_at = HEADER_BYTES - 12; // three u32 counts follow frame_count and final_tick
        counts[hash_count_at..hash_count_at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        let digest = Sha256::digest(&counts[..counts.len() - DIGEST_BYTES]);
        let n = counts.len();
        counts[n - DIGEST_BYTES..].copy_from_slice(&digest);
        assert!(CheckpointIndex::from_bytes(&counts).is_err());
    }

    fn snapshot_fixture() -> EngineCheckpointSnapshotV2 {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../configs");
        let bundle = hoops_config::ConfigBundle::load_from_dir(&root).unwrap();
        let spec = bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "mile_high_hub",
                42,
                hoops_core::StateHashMode::PerTickRolling,
            )
            .unwrap();
        let mut sink = hoops_core::VecSimSink::default();
        SimulationEngine::new(&spec, &mut sink)
            .unwrap()
            .capture_checkpoint_snapshot()
    }

    #[test]
    fn out_of_stride_records_and_anchors_are_rejected() {
        let mut index = sample();
        index.hash_records[1].0 = 1_001;
        assert!(index.validate().is_err());
        let mut index = sample();
        index.snapshots = vec![(601, snapshot_fixture())];
        assert!(index.validate().is_err());
        let mut index = sample();
        index.snapshots = vec![
            (1, snapshot_fixture()),
            (600, snapshot_fixture()),
            (1_200, snapshot_fixture()),
        ];
        assert!(index.validate().is_ok());
        let bytes = index.to_bytes();
        assert_eq!(CheckpointIndex::from_bytes(&bytes).unwrap(), index);
        assert_eq!(index.anchor_for(0), None);
        assert!(index.anchor_for(1).is_some());
        assert_eq!(index.anchor_tick_for(599), Some(1));
        assert_eq!(index.anchor_tick_for(600), Some(600));
        assert_eq!(index.anchor_tick_for(1_500), Some(1_200));
    }
}
