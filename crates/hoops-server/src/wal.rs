use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hoops_core::{
    sha256_bytes, AnchoredCommand, CanonicalLeBytes, DebugOverlayFrameV1,
    EngineCheckpointSnapshotV2, EngineCursor, GameRecordEventV1, MatchInitSpecV2, PublicFrameV1,
    SimulationEngine, StepStatus, VecSimSink,
};
use hoops_output::LiveBoxScoreState;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::oneshot;

use crate::config::{WAL_GROUP_COMMIT_MAX_RECORDS, WAL_GROUP_COMMIT_MAX_WAIT_MS};

pub const WAL_FRAME_MAGIC: u32 = 0x4857_414C; // "HWAL"
pub const WAL_COMPACT_THRESHOLD_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalCompactionStats {
    pub bytes_before: u64,
    pub bytes_after: u64,
    pub records_kept: u64,
    pub records_dropped: u64,
    pub oldest_retained_wal_seq: u64,
    pub pruned_checkpoint_files: u64,
}

/// File name for the revision 2 match init spec.
pub const INIT_SPEC_FILENAME_V2: &str = "init_spec_v2.bin";
/// File name for the revision 1 match init spec, kept for archives written before V2.
pub const INIT_SPEC_FILENAME_V1: &str = "init_spec_v1.bin";

/// Read the persisted match init spec, accepting either revision's file name.
///
/// Revision 2 is preferred; a revision 1 file from an archive written before V2
/// is still accepted so a takeover can resume an older live session.
fn read_init_spec_bytes(sim_dir: &std::path::Path) -> Result<Vec<u8>, WalError> {
    let v2 = sim_dir.join(INIT_SPEC_FILENAME_V2);
    if v2.exists() {
        return fs::read(&v2).map_err(|e| WalError::Io(e.to_string()));
    }
    let v1 = sim_dir.join(INIT_SPEC_FILENAME_V1);
    if v1.exists() {
        return fs::read(&v1).map_err(|e| WalError::Io(e.to_string()));
    }
    Err(WalError::Io(format!(
        "no init spec found in {}",
        sim_dir.display()
    )))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[repr(u8)]
pub enum StorageFaultDomain {
    Healthy = 0,
    ArchiveStoreOnly = 1,
    WalWriteStalled = 2,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[repr(u8)]
pub enum ServiceTimerKind {
    None = 0,
    WindowClose = 1,
    GrantConfirm = 2,
    DeadTimeDwell = 3,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ServiceTimerState {
    pub kind: u8,
    pub ruling_id: u64,
    pub window_epoch: u32,
    pub request_seq: u32,
    pub deadline_wall_ms: u64,
    pub paused_open_remaining_ms: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveSessionConfigV1 {
    pub schema_version: u16,
    pub sim_id: String,
    pub tick_rate_hz: u8,
    pub pace_multiplier: u8,
    pub home_participant_id: String,
    pub away_participant_id: String,
    pub spectator_policy: u8,
    pub film_room_policy: u8,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SealedChunkMetaV1 {
    pub first_tick: u32,
    pub tick_count: u16,
    pub first_event_seq: u64,
    pub last_event_seq: u64,
    pub writer_lease_epoch: u64,
    pub chunk_bytes: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SealedCmdSegMetaV1 {
    pub writer_lease_epoch: u64,
    pub first_ingress_seq: u64,
    pub last_ingress_seq: u64,
    pub uncompressed_bytes: u32,
    pub seg_sha256: [u8; 32],
}

mod canonical_checkpoint_serde {
    use hoops_core::EngineCheckpointSnapshotV2;
    use serde::{
        de::Error as _, ser::Error as _, Deserialize, Deserializer, Serialize, Serializer,
    };

    pub fn serialize<S: Serializer>(
        cp: &EngineCheckpointSnapshotV2,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        cp.try_to_canonical_le_bytes()
            .map_err(|e| S::Error::custom(format!("{e:?}")))?
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Box<EngineCheckpointSnapshotV2>, D::Error> {
        let val = serde_json::Value::deserialize(deserializer)?;
        if val.is_array() {
            let bytes: Vec<u8> = serde_json::from_value(val).map_err(D::Error::custom)?;
            EngineCheckpointSnapshotV2::decode_compat(&bytes)
                .map(Box::new)
                .map_err(|e| D::Error::custom(format!("{e:?}")))
        } else {
            serde_json::from_value(val)
                .map(Box::new)
                .map_err(D::Error::custom)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveServiceCheckpointV1 {
    pub schema_version: u16,
    pub sim_id: String,
    pub cp_gen: u64,
    pub writer_lease_epoch: u64,
    pub wal_applied_seq: u64,
    pub sim_wal_applied_seq: u64,
    pub service_timer: ServiceTimerState,
    #[serde(with = "canonical_checkpoint_serde")]
    pub engine_checkpoint: Box<EngineCheckpointSnapshotV2>,
    pub boxscore_state: LiveBoxScoreState,
    pub unsealed_tail_frames: Vec<PublicFrameV1>,
    pub unsealed_debug_frames: Vec<DebugOverlayFrameV1>,
    pub sealed_chunks: Vec<SealedChunkMetaV1>,
    pub sealed_cmd_segs: Vec<SealedCmdSegMetaV1>,
    pub max_sealed_cmd_ingress_seq: u64,
    pub durable_published_frame_tick: u32,
    pub durable_published_rolling_hash: [u8; 32],
    pub durable_published_event_seq: u64,
    pub applied_commands: Vec<AnchoredCommand>,
    pub events_snapshot: Vec<GameRecordEventV1>,
    pub state_hash_checkpoints: Vec<(u32, [u8; 32])>,
    pub missing_frame_ranges: Vec<(u32, u32)>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[repr(u8)]
pub enum WalWriteClass {
    NormalWrite = 0,
    TakeoverCloseoutWrite = 1,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[repr(u8)]
pub enum WalRecord {
    AnchoredCommand {
        wal_seq: u64,
        anchored: AnchoredCommand,
        request_fingerprint: [u8; 32],
        post_service_timer: ServiceTimerState,
    } = 0,
    StepCommit {
        wal_seq: u64,
        pre_sim_tick: u32,
        step_count: u8,
        pre_cursor: EngineCursor,
        post_sim_tick: u32,
        post_cursor: EngineCursor,
        post_last_event_seq: u64,
        post_state_hash: [u8; 32],
        post_rolling_hash: [u8; 32],
        post_service_timer: ServiceTimerState,
        durable_completed_frame_tick: u32,
        durable_completed_rolling_hash: [u8; 32],
        durable_published_event_seq: u64,
        expected_resume_sim_tick: u32,
        expected_resume_cursor: EngineCursor,
    } = 1,
    PublishWatermarkOnly {
        watermark_wal_seq: u64,
        durable_completed_frame_tick: u32,
        durable_completed_rolling_hash: [u8; 32],
        durable_published_event_seq: u64,
        expected_resume_sim_tick: u32,
        expected_resume_cursor: EngineCursor,
        post_service_timer: ServiceTimerState,
    } = 2,
}

impl WalRecord {
    pub fn kind(&self) -> u8 {
        match self {
            Self::AnchoredCommand { .. } => 0,
            Self::StepCommit { .. } => 1,
            Self::PublishWatermarkOnly { .. } => 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WalSimSlotV1 {
    pub active: bool,
    pub sim_id: String,
    pub lease_epoch: u64,
    pub last_committed_wal_seq: u64,
    pub committed_sim_wal_seq: u64,
    pub durable_checkpoint_gen: u64,
    pub durable_checkpoint_writer_epoch: u64,
    pub durable_checkpoint_wal_seq: u64,
    pub durable_checkpoint_sim_wal_seq: u64,
    pub first_uncheckpointed_wal_seq: u64,
    pub checkpoint_demand_wall_ms: u64,
    pub uncheckpointed_takeover_closeouts: u8,
    pub init_spec_sha256: [u8; 32],
    pub session_config_sha256: [u8; 32],
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct WalCommitManifest {
    pub manifest_generation: u64,
    pub authoritative_committed_wal_seq: u64,
    pub oldest_retained_wal_seq: u64,
    pub slots: BTreeMap<String, WalSimSlotV1>,
}

#[derive(Debug, Error)]
pub enum WalError {
    #[error("stale lease epoch (expected {expected}, got {got})")]
    StaleLeaseEpoch { expected: u64, got: u64 },
    #[error("unknown simulation slot {0}")]
    UnknownSim(String),
    #[error("wal io failure: {0}")]
    Io(String),
    #[error("wal corrupted unrecoverable: {0}")]
    Corrupted(String),
    #[error("wal channel closed")]
    Closed,
}

pub fn now_wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Framed binary WAL record serialized on disk:
/// magic(4) + wal_seq(8) + sim_wal_seq(8) + lease_epoch(8) + sim_id_len(2) + sim_id + kind(1) + payload_len(4) + payload(json) + crc32(4)
/// Turn a staged batch outcome into the ack payload: a durable IO failure overrides
/// the per-item result for every ack in the batch.
fn ack_with_io_err<T>(io_err: &Option<String>, res: Result<T, WalError>) -> Result<T, WalError> {
    io_err
        .as_ref()
        .map_or(res, |e| Err(WalError::Io(e.clone())))
}

fn encode_wal_frame_bytes(
    sim_id: &str,
    lease_epoch: u64,
    wal_seq: u64,
    sim_wal_seq: u64,
    record: &WalRecord,
) -> Vec<u8> {
    let payload = serde_json::to_vec(record).expect("serialize WalRecord");
    let sb = sim_id.as_bytes();
    let mut out = Vec::with_capacity(35 + sb.len() + payload.len());
    out.extend_from_slice(&WAL_FRAME_MAGIC.to_le_bytes());
    out.extend_from_slice(&wal_seq.to_le_bytes());
    out.extend_from_slice(&sim_wal_seq.to_le_bytes());
    out.extend_from_slice(&lease_epoch.to_le_bytes());
    out.extend_from_slice(&(sb.len() as u16).to_le_bytes());
    out.extend_from_slice(sb);
    out.push(record.kind());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    let crc = crc32fast::hash(&out);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

struct PendingCommitItem {
    sim_id: String,
    lease_epoch: u64,
    write_class: WalWriteClass,
    record: WalRecord,
    ack: oneshot::Sender<Result<(u64, u64), WalError>>,
}

struct PendingRegisterCp {
    sim_id: String,
    lease_epoch: u64,
    cp_gen: u64,
    wal_applied_seq: u64,
    sim_wal_applied_seq: u64,
    ack: oneshot::Sender<Result<(), WalError>>,
}

enum CommitterMsg {
    Append(Box<PendingCommitItem>),
    RegisterCheckpoint(PendingRegisterCp),
    Compact(oneshot::Sender<Result<WalCompactionStats, WalError>>),
}

type PendingAppendAck = (
    oneshot::Sender<Result<(u64, u64), WalError>>,
    Result<(u64, u64), WalError>,
);
type PendingCpAck = (oneshot::Sender<Result<(), WalError>>, Result<(), WalError>);
type PendingCompactAck = (
    oneshot::Sender<Result<WalCompactionStats, WalError>>,
    Result<WalCompactionStats, WalError>,
);

pub type RecoveredWalSimulation = (
    MatchInitSpecV2,
    LiveSessionConfigV1,
    Box<LiveServiceCheckpointV1>,
    Box<SimulationEngine>,
    Vec<(u64, u64, WalRecord)>,
);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WalLatencyBreakdown {
    pub last_total_us: u64,
    pub last_batch_wait_us: u64,
    pub last_wal_write_sync_us: u64,
    pub last_manifest_persist_us: u64,
    pub last_compaction_us: u64,
    pub max_wal_write_sync_us: u64,
    pub max_manifest_persist_us: u64,
}

struct WalSharedState {
    base_dir: PathBuf,
    manifest: Mutex<WalCommitManifest>,
    fault_domain: Mutex<StorageFaultDomain>,
    /// Once a durable write fails, the committed boundary is uncertain. Refuse
    /// all subsequent mutations until a new store validates the on-disk prefix.
    poisoned: AtomicBool,
    wal_batches_total: AtomicU64,
    last_commit_latency_us: AtomicU64,
    last_batch_wait_us: AtomicU64,
    last_wal_write_sync_us: AtomicU64,
    last_manifest_persist_us: AtomicU64,
    last_compaction_us: AtomicU64,
    max_wal_write_sync_us: AtomicU64,
    max_manifest_persist_us: AtomicU64,
    /// Test-only fault injection: the next batch's frame write is failed without
    /// touching the file, to exercise the manifest rollback path.
    fail_next_wal_write: AtomicBool,
}

impl WalSharedState {
    fn lock_manifest(&self) -> std::sync::MutexGuard<'_, WalCommitManifest> {
        self.manifest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_fault_domain(&self) -> std::sync::MutexGuard<'_, StorageFaultDomain> {
        self.fault_domain
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn ensure_writable(&self) -> Result<(), WalError> {
        if self.poisoned.load(Ordering::Acquire) {
            Err(WalError::Io(
                "WAL requires reopen after an IO failure".to_owned(),
            ))
        } else {
            Ok(())
        }
    }

    fn persist_manifest_locked(&self, m: &mut WalCommitManifest) -> Result<(), WalError> {
        self.ensure_writable()?;
        let result = self.write_manifest_locked(m);
        if result.is_err() {
            self.poisoned.store(true, Ordering::Release);
        }
        result
    }

    fn write_manifest_locked(&self, m: &mut WalCommitManifest) -> Result<(), WalError> {
        m.manifest_generation += 1;
        let bytes = serde_json::to_vec(m).map_err(|e| WalError::Io(e.to_string()))?;
        let crc = crc32fast::hash(&bytes);
        let mut frame = Vec::with_capacity(8 + bytes.len());
        frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        frame.extend_from_slice(&crc.to_le_bytes());
        frame.extend_from_slice(&bytes);

        // Ping-pong alternation between manifest_a.bin and manifest_b.bin
        let fname = if m.manifest_generation.is_multiple_of(2) {
            "manifest_a.bin"
        } else {
            "manifest_b.bin"
        };
        let target = self.base_dir.join(fname);
        let tmp = self.base_dir.join(format!("{fname}.tmp"));
        let mut f = File::create(&tmp).map_err(|e| WalError::Io(e.to_string()))?;
        f.write_all(&frame)
            .map_err(|e| WalError::Io(e.to_string()))?;
        f.sync_all().map_err(|e| WalError::Io(e.to_string()))?;
        fs::rename(&tmp, &target).map_err(|e| WalError::Io(e.to_string()))?;
        File::open(&self.base_dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| WalError::Io(e.to_string()))?;
        Ok(())
    }

    fn load_latest_manifest(base_dir: &Path) -> Result<WalCommitManifest, WalError> {
        let mut best: Option<WalCommitManifest> = None;
        let mut found_manifest = false;
        for fname in ["manifest_a.bin", "manifest_b.bin"] {
            let p = base_dir.join(fname);
            if !p.exists() {
                continue;
            }
            found_manifest = true;
            let data = fs::read(&p).map_err(|e| WalError::Io(e.to_string()))?;
            if data.len() < 8 {
                continue;
            }
            let len = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
            let expected_crc = u32::from_le_bytes(data[4..8].try_into().unwrap());
            if data.len() != 8 + len {
                continue;
            }
            let actual_crc = crc32fast::hash(&data[8..]);
            if actual_crc != expected_crc {
                continue;
            }
            if let Ok(m) = serde_json::from_slice::<WalCommitManifest>(&data[8..]) {
                if best
                    .as_ref()
                    .is_none_or(|b| m.manifest_generation > b.manifest_generation)
                {
                    best = Some(m);
                }
            }
        }
        match best {
            Some(manifest) => Ok(manifest),
            None if found_manifest => Err(WalError::Corrupted("no valid WAL manifest".to_owned())),
            None => {
                let log = base_dir.join("wal_log.bin");
                if fs::metadata(log).is_ok_and(|meta| meta.len() != 0) {
                    return Err(WalError::Corrupted(
                        "WAL data exists without a manifest".to_owned(),
                    ));
                }
                Ok(WalCommitManifest::default())
            }
        }
    }
}

#[derive(Clone)]
pub struct SharedDurableWalStore {
    shared: Arc<WalSharedState>,
    tx: mpsc::Sender<CommitterMsg>,
    shutdown: Arc<AtomicBool>,
}

impl Drop for SharedDurableWalStore {
    fn drop(&mut self) {
        if Arc::strong_count(&self.shared) <= 2 {
            self.shutdown.store(true, Ordering::Release);
        }
    }
}

impl SharedDurableWalStore {
    pub fn open(base_dir: impl AsRef<Path>) -> Result<Self, WalError> {
        let dir = base_dir.as_ref().to_path_buf();
        fs::create_dir_all(dir.join("sims")).map_err(|e| WalError::Io(e.to_string()))?;
        let manifest = WalSharedState::load_latest_manifest(&dir)?;
        let wal_path = dir.join("wal_log.bin");
        let mut wal_file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&wal_path)
            .map_err(|e| WalError::Io(e.to_string()))?;
        validate_and_trim_wal(&mut wal_file, &manifest)?;
        let shared = Arc::new(WalSharedState {
            base_dir: dir,
            manifest: Mutex::new(manifest),
            fault_domain: Mutex::new(StorageFaultDomain::Healthy),
            poisoned: AtomicBool::new(false),
            wal_batches_total: AtomicU64::new(0),
            last_commit_latency_us: AtomicU64::new(0),
            last_batch_wait_us: AtomicU64::new(0),
            last_wal_write_sync_us: AtomicU64::new(0),
            last_manifest_persist_us: AtomicU64::new(0),
            last_compaction_us: AtomicU64::new(0),
            max_wal_write_sync_us: AtomicU64::new(0),
            max_manifest_persist_us: AtomicU64::new(0),
            fail_next_wal_write: AtomicBool::new(false),
        });

        let (tx, rx) = mpsc::channel::<CommitterMsg>();
        let shutdown = Arc::new(AtomicBool::new(false));
        let worker_shared = Arc::clone(&shared);
        let worker_shut = Arc::clone(&shutdown);

        std::thread::Builder::new()
            .name("shared-wal-group-committer".to_owned())
            .spawn(move || {
                while !worker_shut.load(Ordering::Acquire) {
                    let first = match rx.recv_timeout(Duration::from_millis(50)) {
                        Ok(m) => m,
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    };

                    let batch_start = Instant::now();
                    let mut batch = Vec::with_capacity(WAL_GROUP_COMMIT_MAX_RECORDS);
                    batch.push(first);
                    let deadline =
                        batch_start + Duration::from_millis(WAL_GROUP_COMMIT_MAX_WAIT_MS);
                    while batch.len() < WAL_GROUP_COMMIT_MAX_RECORDS {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        match rx.recv_timeout(deadline - now) {
                            Ok(m) => batch.push(m),
                            Err(_) => break,
                        }
                    }
                    let batch_wait_us = batch_start.elapsed().as_micros() as u64;
                    let batch_records = batch.len();

                    let fd = *worker_shared.lock_fault_domain();
                    let mut manifest = worker_shared.lock_manifest();
                    let poisoned = worker_shared.poisoned.load(Ordering::Acquire);
                    // Stage this batch's sequence/checkpoint changes on a copy. The
                    // in-memory manifest is only advanced once both the WAL frames and
                    // the manifest itself are durable, so a failed write never leaves a
                    // sequence number that was never on disk.
                    let mut pending = manifest.clone();
                    let mut raw_buf = Vec::with_capacity(64 * 1024);
                    let mut pending_acks: Vec<PendingAppendAck> = Vec::new();
                    let mut cp_acks: Vec<PendingCpAck> = Vec::new();
                    let mut compact_acks: Vec<
                        oneshot::Sender<Result<WalCompactionStats, WalError>>,
                    > = Vec::new();
                    let mut checkpoint_registered = false;
                    let mut prunable_sims: BTreeMap<String, (u64, u64)> = BTreeMap::new();

                    for msg in batch {
                        match msg {
                            CommitterMsg::Append(item) => {
                                if fd == StorageFaultDomain::WalWriteStalled || poisoned {
                                    pending_acks.push((
                                        item.ack,
                                        Err(WalError::Io("StorageWalUnavailable".to_owned())),
                                    ));
                                    continue;
                                }
                                let new_wal_seq = pending.authoritative_committed_wal_seq + 1;
                                let Some(slot) = pending.slots.get_mut(&item.sim_id) else {
                                    pending_acks
                                        .push((item.ack, Err(WalError::UnknownSim(item.sim_id))));
                                    continue;
                                };
                                if slot.lease_epoch != item.lease_epoch {
                                    pending_acks.push((
                                        item.ack,
                                        Err(WalError::StaleLeaseEpoch {
                                            expected: slot.lease_epoch,
                                            got: item.lease_epoch,
                                        }),
                                    ));
                                    continue;
                                }

                                let new_sim_seq = slot.committed_sim_wal_seq + 1;
                                let mut rec = item.record;
                                match &mut rec {
                                    WalRecord::AnchoredCommand { wal_seq, .. } => {
                                        *wal_seq = new_wal_seq
                                    }
                                    WalRecord::StepCommit { wal_seq, .. } => *wal_seq = new_wal_seq,
                                    WalRecord::PublishWatermarkOnly {
                                        watermark_wal_seq, ..
                                    } => *watermark_wal_seq = new_wal_seq,
                                }
                                let frame = encode_wal_frame_bytes(
                                    &item.sim_id,
                                    item.lease_epoch,
                                    new_wal_seq,
                                    new_sim_seq,
                                    &rec,
                                );
                                raw_buf.extend_from_slice(&frame);

                                slot.last_committed_wal_seq = new_wal_seq;
                                slot.committed_sim_wal_seq = new_sim_seq;
                                if slot.first_uncheckpointed_wal_seq == 0 {
                                    slot.first_uncheckpointed_wal_seq = new_wal_seq;
                                }
                                if item.write_class == WalWriteClass::TakeoverCloseoutWrite {
                                    slot.uncheckpointed_takeover_closeouts =
                                        slot.uncheckpointed_takeover_closeouts.saturating_add(1);
                                }
                                pending.authoritative_committed_wal_seq = new_wal_seq;
                                pending_acks.push((item.ack, Ok((new_wal_seq, new_sim_seq))));
                            }
                            CommitterMsg::RegisterCheckpoint(cp) => {
                                if fd == StorageFaultDomain::WalWriteStalled || poisoned {
                                    cp_acks.push((
                                        cp.ack,
                                        Err(WalError::Io("StorageWalUnavailable".to_owned())),
                                    ));
                                    continue;
                                }
                                let Some(slot) = pending.slots.get_mut(&cp.sim_id) else {
                                    cp_acks.push((cp.ack, Err(WalError::UnknownSim(cp.sim_id))));
                                    continue;
                                };
                                if slot.lease_epoch != cp.lease_epoch {
                                    cp_acks.push((
                                        cp.ack,
                                        Err(WalError::StaleLeaseEpoch {
                                            expected: slot.lease_epoch,
                                            got: cp.lease_epoch,
                                        }),
                                    ));
                                    continue;
                                }
                                if cp.cp_gen > slot.durable_checkpoint_gen {
                                    slot.durable_checkpoint_gen = cp.cp_gen;
                                    slot.durable_checkpoint_writer_epoch = cp.lease_epoch;
                                    slot.durable_checkpoint_wal_seq = cp.wal_applied_seq;
                                    slot.durable_checkpoint_sim_wal_seq = cp.sim_wal_applied_seq;
                                    slot.uncheckpointed_takeover_closeouts = 0;
                                    slot.checkpoint_demand_wall_ms = 0;
                                    if slot.committed_sim_wal_seq <= cp.sim_wal_applied_seq {
                                        slot.first_uncheckpointed_wal_seq = 0;
                                    }
                                    checkpoint_registered = true;
                                    prunable_sims.insert(
                                        cp.sim_id,
                                        (
                                            slot.durable_checkpoint_writer_epoch,
                                            slot.durable_checkpoint_gen,
                                        ),
                                    );
                                }
                                cp_acks.push((cp.ack, Ok(())));
                            }
                            CommitterMsg::Compact(ack) => {
                                compact_acks.push(ack);
                            }
                        }
                    }

                    let mut io_err: Option<String> = None;
                    let wal_sync_start = Instant::now();
                    if !raw_buf.is_empty() {
                        if worker_shared
                            .fail_next_wal_write
                            .swap(false, Ordering::AcqRel)
                        {
                            io_err = Some("injected WAL write failure (test)".to_owned());
                        } else if let Err(e) = wal_file.write_all(&raw_buf) {
                            io_err = Some(e.to_string());
                        } else if let Err(e) = wal_file.sync_data() {
                            io_err = Some(e.to_string());
                        }
                    }
                    let wal_write_sync_us = if !raw_buf.is_empty() {
                        wal_sync_start.elapsed().as_micros() as u64
                    } else {
                        0
                    };
                    let manifest_start = Instant::now();
                    let mut manifest_persisted = false;
                    if io_err.is_none()
                        && !poisoned
                        && fd != StorageFaultDomain::WalWriteStalled
                        && (!pending_acks.is_empty() || !cp_acks.is_empty())
                    {
                        manifest_persisted = true;
                        if let Err(e) = worker_shared.persist_manifest_locked(&mut pending) {
                            io_err = Some(e.to_string());
                        }
                    }
                    let manifest_persist_us = if manifest_persisted {
                        manifest_start.elapsed().as_micros() as u64
                    } else {
                        0
                    };
                    if io_err.is_some() {
                        worker_shared.poisoned.store(true, Ordering::Release);
                    }
                    if io_err.is_none() {
                        // Frames and manifest are both durable: commit the staged manifest.
                        *manifest = pending;
                        for (sim_id, (keep_epoch, keep_gen)) in &prunable_sims {
                            let sdir = worker_shared.base_dir.join("sims").join(sim_id);
                            let _ = prune_superseded_checkpoints(&sdir, *keep_epoch, *keep_gen);
                        }
                    }

                    // Ack before any compaction: the batch above is already durable (or
                    // failed), so a compaction in the same batch must not delay its acks.
                    for (tx_ack, res) in pending_acks {
                        let _ = tx_ack.send(ack_with_io_err(&io_err, res));
                    }
                    for (tx_ack, res) in cp_acks {
                        let _ = tx_ack.send(ack_with_io_err(&io_err, res));
                    }

                    let compact_start = Instant::now();
                    let mut ran_compaction = false;
                    let mut compact_results: Vec<PendingCompactAck> =
                        Vec::with_capacity(compact_acks.len());
                    if !compact_acks.is_empty() {
                        if fd == StorageFaultDomain::WalWriteStalled || poisoned {
                            for ack in compact_acks {
                                compact_results.push((
                                    ack,
                                    Err(WalError::Io("StorageWalUnavailable".to_owned())),
                                ));
                            }
                        } else if let Some(e) = &io_err {
                            for ack in compact_acks {
                                compact_results.push((ack, Err(WalError::Io(e.clone()))));
                            }
                        } else {
                            ran_compaction = true;
                            let res = compact_wal_locked(
                                &worker_shared,
                                &mut wal_file,
                                &wal_path,
                                &mut manifest,
                            );
                            match res {
                                Ok(stats) => {
                                    for ack in compact_acks {
                                        compact_results.push((ack, Ok(stats)));
                                    }
                                }
                                Err(e) => {
                                    let msg = e.to_string();
                                    for ack in compact_acks {
                                        compact_results.push((ack, Err(WalError::Io(msg.clone()))));
                                    }
                                }
                            }
                        }
                    } else if checkpoint_registered
                        && io_err.is_none()
                        && fd != StorageFaultDomain::WalWriteStalled
                        && !poisoned
                        && fs::metadata(&wal_path)
                            .map(|m| m.len() >= WAL_COMPACT_THRESHOLD_BYTES)
                            .unwrap_or(false)
                    {
                        // Best-effort: the batch's appends are already durable and acked, so a
                        // failed compaction must not affect them. `compact_wal_locked` only
                        // swaps `wal_file` after a successful rename, so an error here never
                        // leaves the committer holding a stale handle.
                        ran_compaction = true;
                        let _ = compact_wal_locked(
                            &worker_shared,
                            &mut wal_file,
                            &wal_path,
                            &mut manifest,
                        );
                    }
                    drop(manifest);

                    let compaction_us = if ran_compaction {
                        compact_start.elapsed().as_micros() as u64
                    } else {
                        0
                    };
                    let total_us = batch_start.elapsed().as_micros() as u64;
                    worker_shared
                        .wal_batches_total
                        .fetch_add(1, Ordering::Relaxed);
                    worker_shared
                        .last_commit_latency_us
                        .store(total_us, Ordering::Relaxed);
                    worker_shared
                        .last_batch_wait_us
                        .store(batch_wait_us, Ordering::Relaxed);
                    worker_shared
                        .last_wal_write_sync_us
                        .store(wal_write_sync_us, Ordering::Relaxed);
                    worker_shared
                        .last_manifest_persist_us
                        .store(manifest_persist_us, Ordering::Relaxed);
                    worker_shared
                        .last_compaction_us
                        .store(compaction_us, Ordering::Relaxed);
                    worker_shared
                        .max_wal_write_sync_us
                        .fetch_max(wal_write_sync_us, Ordering::Relaxed);
                    worker_shared
                        .max_manifest_persist_us
                        .fetch_max(manifest_persist_us, Ordering::Relaxed);
                    if wal_write_sync_us.saturating_add(manifest_persist_us) >= 50_000 {
                        eprintln!(
                            "[wal.slow_commit] records={} bytes={} batch_wait_us={} wal_sync_us={} manifest_us={} compact_us={} total_us={}",
                            batch_records,
                            raw_buf.len(),
                            batch_wait_us,
                            wal_write_sync_us,
                            manifest_persist_us,
                            compaction_us,
                            total_us,
                        );
                    }

                    for (tx_ack, res) in compact_results {
                        let _ = tx_ack.send(res);
                    }
                }
            })
            .map_err(|e| WalError::Io(e.to_string()))?;

        Ok(Self {
            shared,
            tx,
            shutdown,
        })
    }

    pub fn sim_dir(&self, sim_id: &str) -> PathBuf {
        self.shared.base_dir.join("sims").join(sim_id)
    }

    pub fn set_fault_domain(&self, domain: StorageFaultDomain) {
        *self.shared.lock_fault_domain() = domain;
    }

    pub fn fault_domain(&self) -> StorageFaultDomain {
        if self.shared.poisoned.load(Ordering::Acquire) {
            StorageFaultDomain::WalWriteStalled
        } else {
            *self.shared.lock_fault_domain()
        }
    }

    #[cfg(test)]
    pub(crate) fn inject_next_write_failure(&self) {
        self.shared
            .fail_next_wal_write
            .store(true, Ordering::Release);
    }

    pub fn stats(&self) -> (u64, u64, u64) {
        let m = self.shared.lock_manifest();
        (
            m.authoritative_committed_wal_seq,
            self.shared.wal_batches_total.load(Ordering::Relaxed),
            self.shared.last_commit_latency_us.load(Ordering::Relaxed),
        )
    }

    pub fn latency_breakdown(&self) -> WalLatencyBreakdown {
        WalLatencyBreakdown {
            last_total_us: self.shared.last_commit_latency_us.load(Ordering::Relaxed),
            last_batch_wait_us: self.shared.last_batch_wait_us.load(Ordering::Relaxed),
            last_wal_write_sync_us: self.shared.last_wal_write_sync_us.load(Ordering::Relaxed),
            last_manifest_persist_us: self.shared.last_manifest_persist_us.load(Ordering::Relaxed),
            last_compaction_us: self.shared.last_compaction_us.load(Ordering::Relaxed),
            max_wal_write_sync_us: self.shared.max_wal_write_sync_us.load(Ordering::Relaxed),
            max_manifest_persist_us: self.shared.max_manifest_persist_us.load(Ordering::Relaxed),
        }
    }

    pub fn register_live_simulation(
        &self,
        sim_id: &str,
        lease_epoch: u64,
        init_spec: &MatchInitSpecV2,
        session_cfg: &LiveSessionConfigV1,
        baseline_cp: &LiveServiceCheckpointV1,
    ) -> Result<([u8; 32], [u8; 32]), WalError> {
        self.shared.ensure_writable()?;
        let sdir = self.sim_dir(sim_id);
        fs::create_dir_all(&sdir).map_err(|e| WalError::Io(e.to_string()))?;

        let spec_bytes = init_spec.to_canonical_le_bytes();
        let spec_sha = sha256_bytes(&spec_bytes);
        let mut spec_file = File::create(sdir.join(INIT_SPEC_FILENAME_V2))
            .map_err(|e| WalError::Io(e.to_string()))?;
        spec_file
            .write_all(&spec_bytes)
            .and_then(|_| spec_file.sync_all())
            .map_err(|e| WalError::Io(e.to_string()))?;

        let cfg_bytes = serde_json::to_vec(session_cfg).map_err(|e| WalError::Io(e.to_string()))?;
        let cfg_sha = sha256_bytes(&cfg_bytes);
        let mut cfg_file = File::create(sdir.join("live_session_config_v1.json"))
            .map_err(|e| WalError::Io(e.to_string()))?;
        cfg_file
            .write_all(&cfg_bytes)
            .and_then(|_| cfg_file.sync_all())
            .map_err(|e| WalError::Io(e.to_string()))?;

        let cp_bytes = serde_json::to_vec(baseline_cp).map_err(|e| WalError::Io(e.to_string()))?;
        let mut cp_file =
            File::create(sdir.join(format!("epoch_{lease_epoch}_checkpoint_gen_0.bin")))
                .map_err(|e| WalError::Io(e.to_string()))?;
        cp_file
            .write_all(&cp_bytes)
            .and_then(|_| cp_file.sync_all())
            .map_err(|e| WalError::Io(e.to_string()))?;

        File::open(&sdir)
            .and_then(|f| f.sync_all())
            .and_then(|_| File::open(self.shared.base_dir.join("sims")))
            .and_then(|f| f.sync_all())
            .map_err(|e| WalError::Io(e.to_string()))?;
        let mut m = self.shared.lock_manifest();
        self.shared.ensure_writable()?;
        m.slots.insert(
            sim_id.to_owned(),
            WalSimSlotV1 {
                active: true,
                sim_id: sim_id.to_owned(),
                lease_epoch,
                last_committed_wal_seq: 0,
                committed_sim_wal_seq: 0,
                durable_checkpoint_gen: 0,
                durable_checkpoint_writer_epoch: lease_epoch,
                durable_checkpoint_wal_seq: 0,
                durable_checkpoint_sim_wal_seq: 0,
                first_uncheckpointed_wal_seq: 0,
                checkpoint_demand_wall_ms: 0,
                uncheckpointed_takeover_closeouts: 0,
                init_spec_sha256: spec_sha,
                session_config_sha256: cfg_sha,
            },
        );
        self.shared.persist_manifest_locked(&mut m)?;
        Ok((spec_sha, cfg_sha))
    }

    /// [`Self::register_live_simulation`] off the async runtime (three file writes
    /// plus a manifest fsync).
    pub async fn register_live_simulation_blocking(
        &self,
        sim_id: String,
        lease_epoch: u64,
        init_spec: Arc<MatchInitSpecV2>,
        session_cfg: LiveSessionConfigV1,
        baseline_cp: Box<LiveServiceCheckpointV1>,
    ) -> Result<([u8; 32], [u8; 32]), WalError> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || {
            store.register_live_simulation(
                &sim_id,
                lease_epoch,
                &init_spec,
                &session_cfg,
                &baseline_cp,
            )
        })
        .await
        .map_err(|e| WalError::Io(format!("register task panicked: {e}")))?
    }

    pub fn fence_new_lease(&self, sim_id: &str, new_lease_epoch: u64) -> Result<(), WalError> {
        let mut m = self.shared.lock_manifest();
        self.shared.ensure_writable()?;
        let slot = m
            .slots
            .get_mut(sim_id)
            .ok_or_else(|| WalError::UnknownSim(sim_id.to_owned()))?;
        if new_lease_epoch <= slot.lease_epoch {
            return Err(WalError::StaleLeaseEpoch {
                expected: slot.lease_epoch,
                got: new_lease_epoch,
            });
        }
        slot.lease_epoch = new_lease_epoch;
        self.shared.persist_manifest_locked(&mut m)?;
        Ok(())
    }

    pub fn active_slots_count(&self) -> usize {
        self.shared
            .lock_manifest()
            .slots
            .values()
            .filter(|s| s.active)
            .count()
    }

    /// Mark a simulation terminal, then drop its slot and on-disk session directory.
    ///
    /// Finished matches live on in the archive store; keeping the WAL slot (and the
    /// `sims/<sim_id>/` init spec + checkpoints) would grow the manifest and the data
    /// directory without bound. The manifest is persisted *before* the directory is
    /// removed so a crash in between leaves at worst an unreferenced directory.
    pub fn deregister_terminal_sim(&self, sim_id: &str, lease_epoch: u64) -> Result<(), WalError> {
        let mut m = self.shared.lock_manifest();
        self.shared.ensure_writable()?;
        if let Some(slot) = m.slots.get(sim_id) {
            if slot.lease_epoch != lease_epoch {
                return Err(WalError::StaleLeaseEpoch {
                    expected: slot.lease_epoch,
                    got: lease_epoch,
                });
            }
            m.slots.remove(sim_id);
            self.shared.persist_manifest_locked(&mut m)?;
        }
        drop(m);
        let sdir = self.shared.base_dir.join("sims").join(sim_id);
        match fs::remove_dir_all(&sdir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(WalError::Io(e.to_string())),
        }
        Ok(())
    }

    /// [`Self::deregister_terminal_sim`] off the async runtime (it fsyncs the manifest
    /// and removes a directory).
    pub async fn deregister_terminal_sim_blocking(
        &self,
        sim_id: String,
        lease_epoch: u64,
    ) -> Result<(), WalError> {
        let store = self.clone();
        tokio::task::spawn_blocking(move || store.deregister_terminal_sim(&sim_id, lease_epoch))
            .await
            .map_err(|e| WalError::Io(format!("deregister task panicked: {e}")))?
    }

    pub async fn append_record(
        &self,
        sim_id: &str,
        lease_epoch: u64,
        write_class: WalWriteClass,
        record: WalRecord,
    ) -> Result<(u64, u64), WalError> {
        let (ack_tx, ack_rx) = oneshot::channel();
        self.tx
            .send(CommitterMsg::Append(Box::new(PendingCommitItem {
                sim_id: sim_id.to_owned(),
                lease_epoch,
                write_class,
                record,
                ack: ack_tx,
            })))
            .map_err(|_| WalError::Closed)?;
        ack_rx.await.map_err(|_| WalError::Closed)?
    }

    pub async fn compact_wal(&self) -> Result<WalCompactionStats, WalError> {
        let (ack_tx, ack_rx) = oneshot::channel();
        self.tx
            .send(CommitterMsg::Compact(ack_tx))
            .map_err(|_| WalError::Closed)?;
        ack_rx.await.map_err(|_| WalError::Closed)?
    }

    pub async fn save_and_register_checkpoint(
        &self,
        sim_id: &str,
        lease_epoch: u64,
        cp: &LiveServiceCheckpointV1,
    ) -> Result<(), WalError> {
        self.shared.ensure_writable()?;
        let sdir = self.sim_dir(sim_id);
        let cp_path = sdir.join(format!(
            "epoch_{lease_epoch}_checkpoint_gen_{}.bin",
            cp.cp_gen
        ));
        let tmp_path = sdir.join(format!(
            "epoch_{lease_epoch}_checkpoint_gen_{}.bin.tmp",
            cp.cp_gen
        ));
        let bytes = serde_json::to_vec(cp).map_err(|e| WalError::Io(e.to_string()))?;
        let tmp_write = tmp_path.clone();
        let cp_write = cp_path.clone();
        tokio::task::spawn_blocking(move || -> Result<(), WalError> {
            let mut f = File::create(&tmp_write).map_err(|e| WalError::Io(e.to_string()))?;
            f.write_all(&bytes)
                .map_err(|e| WalError::Io(e.to_string()))?;
            f.sync_all().map_err(|e| WalError::Io(e.to_string()))?;
            fs::rename(&tmp_write, &cp_write).map_err(|e| WalError::Io(e.to_string()))?;
            let dir = cp_write
                .parent()
                .ok_or_else(|| WalError::Io("checkpoint has no parent directory".to_owned()))?;
            File::open(dir)
                .and_then(|f| f.sync_all())
                .map_err(|e| WalError::Io(e.to_string()))?;
            Ok(())
        })
        .await
        .map_err(|e| WalError::Io(format!("checkpoint write task panicked: {e}")))??;

        let (ack_tx, ack_rx) = oneshot::channel();
        self.tx
            .send(CommitterMsg::RegisterCheckpoint(PendingRegisterCp {
                sim_id: sim_id.to_owned(),
                lease_epoch,
                cp_gen: cp.cp_gen,
                wal_applied_seq: cp.wal_applied_seq,
                sim_wal_applied_seq: cp.sim_wal_applied_seq,
                ack: ack_tx,
            }))
            .map_err(|_| WalError::Closed)?;
        ack_rx.await.map_err(|_| WalError::Closed)?
    }

    /// Reconstruct `MatchInitSpecV2`, `LiveSessionConfigV1`, `SimulationEngine`, and committed tail WAL records for cross-node takeover.
    pub fn recover_simulation_from_wal(
        &self,
        sim_id: &str,
    ) -> Result<RecoveredWalSimulation, WalError> {
        let manifest = self.shared.lock_manifest().clone();
        let slot = manifest
            .slots
            .get(sim_id)
            .ok_or_else(|| WalError::UnknownSim(sim_id.to_owned()))?;
        let sdir = self.sim_dir(sim_id);

        let spec_bytes = read_init_spec_bytes(&sdir)?;
        if sha256_bytes(&spec_bytes) != slot.init_spec_sha256 {
            return Err(WalError::Corrupted("init_spec sha256 mismatch".to_owned()));
        }
        let init_spec = MatchInitSpecV2::decode_compat(&spec_bytes)
            .map_err(|e| WalError::Corrupted(format!("{e:?}")))?;

        let cfg_bytes = fs::read(sdir.join("live_session_config_v1.json"))
            .map_err(|e| WalError::Io(e.to_string()))?;
        if sha256_bytes(&cfg_bytes) != slot.session_config_sha256 {
            return Err(WalError::Corrupted(
                "session_config sha256 mismatch".to_owned(),
            ));
        }
        let session_cfg: LiveSessionConfigV1 =
            serde_json::from_slice(&cfg_bytes).map_err(|e| WalError::Corrupted(e.to_string()))?;

        let cp_path = sdir.join(format!(
            "epoch_{}_checkpoint_gen_{}.bin",
            slot.durable_checkpoint_writer_epoch, slot.durable_checkpoint_gen
        ));
        let cp_bytes = fs::read(&cp_path).map_err(|e| WalError::Io(e.to_string()))?;
        let cp: Box<LiveServiceCheckpointV1> = Box::new(
            serde_json::from_slice(&cp_bytes).map_err(|e| WalError::Corrupted(e.to_string()))?,
        );
        if cp.sim_id != sim_id
            || cp.cp_gen != slot.durable_checkpoint_gen
            || cp.writer_lease_epoch != slot.durable_checkpoint_writer_epoch
            || cp.wal_applied_seq != slot.durable_checkpoint_wal_seq
            || cp.sim_wal_applied_seq != slot.durable_checkpoint_sim_wal_seq
        {
            return Err(WalError::Corrupted(format!(
                "checkpoint identity or WAL sequence mismatch for {sim_id}"
            )));
        }

        let mut null_sink = VecSimSink::default();
        let mut engine = Box::new(
            SimulationEngine::from_checkpoint_snapshot(
                &init_spec,
                (*cp.engine_checkpoint).clone(),
                &mut null_sink,
            )
            .map_err(|e| WalError::Corrupted(format!("checkpoint engine init: {e:?}")))?,
        );

        // Scan wal_log.bin bounded by authoritative_committed_wal_seq and > cp.wal_applied_seq
        let wal_path = self.shared.base_dir.join("wal_log.bin");
        let tail_records = if wal_path.exists() {
            read_committed_sim_records(
                &wal_path,
                sim_id,
                manifest.authoritative_committed_wal_seq,
                cp.wal_applied_seq,
            )?
        } else {
            Vec::new()
        };

        let mut expected_sim_seq = cp.sim_wal_applied_seq;
        let mut last_wal_seq = cp.wal_applied_seq;
        for (wseq, sseq, _) in &tail_records {
            expected_sim_seq = expected_sim_seq.checked_add(1).ok_or_else(|| {
                WalError::Corrupted("simulation WAL sequence overflow".to_owned())
            })?;
            if *sseq != expected_sim_seq || *wseq <= last_wal_seq {
                return Err(WalError::Corrupted(format!(
                    "missing or duplicate WAL record for {sim_id}"
                )));
            }
            last_wal_seq = *wseq;
        }
        if expected_sim_seq != slot.committed_sim_wal_seq
            || (expected_sim_seq > cp.sim_wal_applied_seq
                && last_wal_seq != slot.last_committed_wal_seq)
        {
            return Err(WalError::Corrupted(format!(
                "incomplete committed WAL tail for {sim_id}"
            )));
        }

        let mut sink = VecSimSink::default();
        for (_wseq, _sseq, rec) in &tail_records {
            match rec {
                WalRecord::AnchoredCommand { anchored, .. } => {
                    engine
                        .replay_anchored_command(*anchored, &mut sink)
                        .map_err(|e| WalError::Corrupted(format!("replay anchored: {e:?}")))?;
                }
                WalRecord::StepCommit { step_count, .. } => {
                    for _ in 0..*step_count {
                        let st = engine.step(&mut sink);
                        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                            break;
                        }
                    }
                }
                WalRecord::PublishWatermarkOnly { .. } => {}
            }
        }
        Ok((init_spec, session_cfg, cp, engine, tail_records))
    }
}

/// Validate all active simulations' committed tails using bounded memory, then
/// remove bytes after the last valid committed frame before accepting new writes.
fn validate_and_trim_wal(file: &mut File, manifest: &WalCommitManifest) -> Result<(), WalError> {
    let len = file
        .metadata()
        .map_err(|e| WalError::Io(e.to_string()))?
        .len();
    file.seek(SeekFrom::Start(0))
        .map_err(|e| WalError::Io(e.to_string()))?;
    let mut reader = BufReader::new(&mut *file);
    let mut progress = BTreeMap::new();
    for (id, slot) in &manifest.slots {
        if slot.active {
            if slot.durable_checkpoint_sim_wal_seq > slot.committed_sim_wal_seq {
                return Err(WalError::Corrupted(format!(
                    "checkpoint sequence exceeds committed sequence for {id}"
                )));
            }
            progress.insert(
                id.as_str(),
                (
                    slot.durable_checkpoint_sim_wal_seq,
                    slot.durable_checkpoint_wal_seq,
                ),
            );
        }
    }
    let mut offset = 0u64;
    let mut previous_seq = 0u64;
    let mut scratch = [0u8; 16 * 1024];
    let mut uncommitted_header_read = false;
    while len - offset >= 30 {
        let mut header = [0u8; 30];
        reader
            .read_exact(&mut header)
            .map_err(|e| WalError::Io(e.to_string()))?;
        let magic = u32::from_le_bytes(header[0..4].try_into().unwrap());
        let seq = u64::from_le_bytes(header[4..12].try_into().unwrap());
        let sim_seq = u64::from_le_bytes(header[12..20].try_into().unwrap());
        let id_len = u16::from_le_bytes(header[28..30].try_into().unwrap()) as usize;
        if magic != WAL_FRAME_MAGIC {
            return Err(WalError::Corrupted(format!(
                "invalid WAL magic at byte {offset}; refusing to truncate ambiguous data"
            )));
        }
        if seq > manifest.authoritative_committed_wal_seq {
            // A corrupted committed frame can also appear to have a large sequence.
            // When a complete frame is present, verify its CRC before treating it
            // as an uncommitted tail; incomplete higher-sequence tails remain
            // recoverable once all active committed records have been found.
            let meta_len = 30 + id_len as u64 + 5;
            if len - offset >= meta_len {
                let mut id_and_meta = vec![0u8; id_len + 5];
                reader
                    .read_exact(&mut id_and_meta)
                    .map_err(|e| WalError::Io(e.to_string()))?;
                let payload_len =
                    u32::from_le_bytes(id_and_meta[id_len + 1..id_len + 5].try_into().unwrap())
                        as u64;
                let frame_len = meta_len + payload_len + 4;
                if frame_len <= len - offset {
                    let mut hasher = crc32fast::Hasher::new();
                    hasher.update(&header);
                    hasher.update(&id_and_meta);
                    let mut remaining = payload_len;
                    while remaining > 0 {
                        let n = remaining.min(scratch.len() as u64) as usize;
                        reader
                            .read_exact(&mut scratch[..n])
                            .map_err(|e| WalError::Io(e.to_string()))?;
                        hasher.update(&scratch[..n]);
                        remaining -= n as u64;
                    }
                    let mut crc = [0u8; 4];
                    reader
                        .read_exact(&mut crc)
                        .map_err(|e| WalError::Io(e.to_string()))?;
                    if hasher.finalize() != u32::from_le_bytes(crc) {
                        return Err(WalError::Corrupted(format!(
                            "CRC mismatch in WAL tail at byte {offset}"
                        )));
                    }
                }
            }
            uncommitted_header_read = true;
            break;
        }
        if seq == 0 || seq <= previous_seq {
            return Err(WalError::Corrupted(format!(
                "non-increasing WAL sequence {seq}"
            )));
        }
        if len - offset < 30 + id_len as u64 + 9 {
            return Err(WalError::Corrupted(format!(
                "truncated committed WAL header {seq}"
            )));
        }
        let mut id = vec![0u8; id_len];
        reader
            .read_exact(&mut id)
            .map_err(|e| WalError::Io(e.to_string()))?;
        let mut meta = [0u8; 5];
        reader
            .read_exact(&mut meta)
            .map_err(|e| WalError::Io(e.to_string()))?;
        let payload_len = u32::from_le_bytes(meta[1..5].try_into().unwrap()) as u64;
        let frame_len = 30 + id_len as u64 + 5 + payload_len + 4;
        if frame_len > len - offset {
            return Err(WalError::Corrupted(format!(
                "truncated committed WAL payload {seq}"
            )));
        }
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&header);
        hasher.update(&id);
        hasher.update(&meta);
        let mut remaining = payload_len;
        while remaining > 0 {
            let n = remaining.min(scratch.len() as u64) as usize;
            reader
                .read_exact(&mut scratch[..n])
                .map_err(|e| WalError::Io(e.to_string()))?;
            hasher.update(&scratch[..n]);
            remaining -= n as u64;
        }
        let mut crc = [0u8; 4];
        reader
            .read_exact(&mut crc)
            .map_err(|e| WalError::Io(e.to_string()))?;
        if hasher.finalize() != u32::from_le_bytes(crc) {
            return Err(WalError::Corrupted(format!(
                "CRC mismatch in committed WAL {seq}"
            )));
        }
        let id = std::str::from_utf8(&id)
            .map_err(|_| WalError::Corrupted("invalid WAL simulation id".to_owned()))?;
        if let Some((last_sim_seq, last_wal_seq)) = progress.get_mut(id) {
            let slot = &manifest.slots[id];
            if seq > slot.durable_checkpoint_wal_seq {
                let next = last_sim_seq.checked_add(1).ok_or_else(|| {
                    WalError::Corrupted("simulation WAL sequence overflow".to_owned())
                })?;
                if sim_seq != next {
                    return Err(WalError::Corrupted(format!(
                        "missing or duplicate WAL record for {id}"
                    )));
                }
                *last_sim_seq = sim_seq;
                *last_wal_seq = seq;
            }
        }
        offset += frame_len;
        previous_seq = seq;
    }
    for (id, (sim_seq, wal_seq)) in progress {
        let slot = &manifest.slots[id];
        if sim_seq != slot.committed_sim_wal_seq
            || (sim_seq > slot.durable_checkpoint_sim_wal_seq
                && wal_seq != slot.last_committed_wal_seq)
        {
            return Err(WalError::Corrupted(format!(
                "incomplete committed WAL tail for {id}"
            )));
        }
    }
    let remaining = len - offset;
    if (1..30).contains(&remaining) && !uncommitted_header_read {
        if remaining < 12 {
            return Err(WalError::Corrupted(format!(
                "ambiguous truncated WAL header at byte {offset}"
            )));
        }
        let mut tail_header = [0u8; 12];
        reader
            .read_exact(&mut tail_header)
            .map_err(|e| WalError::Io(e.to_string()))?;
        let magic = u32::from_le_bytes(tail_header[0..4].try_into().unwrap());
        let seq = u64::from_le_bytes(tail_header[4..12].try_into().unwrap());
        if magic != WAL_FRAME_MAGIC || seq <= manifest.authoritative_committed_wal_seq {
            return Err(WalError::Corrupted(format!(
                "ambiguous truncated WAL header at byte {offset}"
            )));
        }
    }
    drop(reader);
    if offset < len {
        file.set_len(offset)
            .map_err(|e| WalError::Io(e.to_string()))?;
        file.sync_all().map_err(|e| WalError::Io(e.to_string()))?;
    }
    Ok(())
}

struct WalFrameView<'a> {
    raw_frame: &'a [u8],
    wal_seq: u64,
    sim_wal_seq: u64,
    sim_id: &'a str,
    payload: &'a [u8],
}

fn for_each_committed_wal_frame<'a>(
    buf: &'a [u8],
    auth_seq: u64,
    mut on_frame: impl FnMut(WalFrameView<'a>) -> Result<(), WalError>,
) -> Result<(), WalError> {
    let mut pos = 0usize;
    let mut previous_seq = 0u64;
    while pos + 35 <= buf.len() {
        let magic = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap());
        if magic != WAL_FRAME_MAGIC {
            return Err(WalError::Corrupted(format!(
                "invalid WAL magic at byte {pos}"
            )));
        }
        let wal_seq = u64::from_le_bytes(buf[pos + 4..pos + 12].try_into().unwrap());
        let sim_wal_seq = u64::from_le_bytes(buf[pos + 12..pos + 20].try_into().unwrap());
        let _lease_epoch = u64::from_le_bytes(buf[pos + 20..pos + 28].try_into().unwrap());
        let id_len = u16::from_le_bytes(buf[pos + 28..pos + 30].try_into().unwrap()) as usize;
        if wal_seq > auth_seq {
            return Ok(());
        }
        if wal_seq == 0 || wal_seq <= previous_seq {
            return Err(WalError::Corrupted(format!(
                "non-increasing WAL sequence {wal_seq}"
            )));
        }
        if pos + 30 + id_len + 5 > buf.len() {
            return Err(WalError::Corrupted(format!(
                "truncated committed record wal_seq={wal_seq}"
            )));
        }
        let rec_sim_id = std::str::from_utf8(&buf[pos + 30..pos + 30 + id_len])
            .map_err(|_| WalError::Corrupted("invalid utf8 sim_id in wal".to_owned()))?;
        let _kind = buf[pos + 30 + id_len];
        let p_len_off = pos + 30 + id_len + 1;
        let payload_len =
            u32::from_le_bytes(buf[p_len_off..p_len_off + 4].try_into().unwrap()) as usize;
        let p_start = p_len_off + 4;
        let frame_end = p_start + payload_len + 4;
        if frame_end > buf.len() {
            return Err(WalError::Corrupted(format!(
                "truncated committed payload wal_seq={wal_seq}"
            )));
        }
        let expected_crc =
            u32::from_le_bytes(buf[p_start + payload_len..frame_end].try_into().unwrap());
        let actual_crc = crc32fast::hash(&buf[pos..p_start + payload_len]);
        if actual_crc != expected_crc {
            return Err(WalError::Corrupted(format!(
                "crc mismatch on committed wal_seq={wal_seq}"
            )));
        }
        let raw_frame = &buf[pos..frame_end];
        pos = frame_end;
        previous_seq = wal_seq;
        on_frame(WalFrameView {
            raw_frame,
            wal_seq,
            sim_wal_seq,
            sim_id: rec_sim_id,
            payload: &buf[p_start..p_start + payload_len],
        })?;
    }
    if pos < buf.len() && buf.len() - pos < 35 {
        let remaining = &buf[pos..];
        if remaining.len() >= 12 {
            let magic = u32::from_le_bytes(remaining[0..4].try_into().unwrap());
            let seq = u64::from_le_bytes(remaining[4..12].try_into().unwrap());
            if magic == WAL_FRAME_MAGIC && seq > auth_seq {
                return Ok(());
            }
        }
        return Err(WalError::Corrupted(format!(
            "truncated WAL frame at byte {pos}"
        )));
    }
    Ok(())
}

fn prune_superseded_checkpoints(
    sim_dir: &Path,
    keep_epoch: u64,
    keep_gen: u64,
) -> Result<u64, WalError> {
    let entries = match fs::read_dir(sim_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(WalError::Io(e.to_string())),
    };
    let keep_name = format!("epoch_{keep_epoch}_checkpoint_gen_{keep_gen}.bin");
    let mut pruned = 0u64;
    for entry in entries {
        let entry = entry.map_err(|e| WalError::Io(e.to_string()))?;
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name != keep_name
            && name.starts_with("epoch_")
            && name.contains("_checkpoint_gen_")
            && name.ends_with(".bin")
        {
            fs::remove_file(entry.path()).map_err(|e| WalError::Io(e.to_string()))?;
            pruned += 1;
        }
    }
    Ok(pruned)
}

fn compact_wal_locked(
    shared: &WalSharedState,
    wal_file: &mut File,
    wal_path: &Path,
    manifest: &mut WalCommitManifest,
) -> Result<WalCompactionStats, WalError> {
    let buf = if wal_path.exists() {
        fs::read(wal_path).map_err(|e| WalError::Io(e.to_string()))?
    } else {
        Vec::new()
    };
    let bytes_before = buf.len() as u64;
    let mut kept_bytes = Vec::with_capacity(buf.len());
    let mut records_kept = 0u64;
    let mut records_dropped = 0u64;
    let mut min_retained_wal_seq: Option<u64> = None;

    for_each_committed_wal_frame(&buf, manifest.authoritative_committed_wal_seq, |frame| {
        let retain = manifest
            .slots
            .get(frame.sim_id)
            .is_some_and(|s| s.active && frame.wal_seq > s.durable_checkpoint_wal_seq);
        if retain {
            kept_bytes.extend_from_slice(frame.raw_frame);
            records_kept += 1;
            min_retained_wal_seq =
                Some(min_retained_wal_seq.map_or(frame.wal_seq, |m| m.min(frame.wal_seq)));
        } else {
            records_dropped += 1;
        }
        Ok(())
    })?;

    let tmp_path = shared.base_dir.join("wal_log.bin.compact.tmp");
    // Take the replacement append handle on the temp file *before* renaming it over
    // the live log. The handle follows the inode across the rename, so the committer
    // never holds a handle to an unlinked old `wal_log.bin` (which would make every
    // later `write_all` succeed into a deleted file while the manifest advances). Any
    // failure below the swap leaves both the live file and the current handle intact.
    let replacement = {
        let mut tmp_file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp_path)
            .map_err(|e| WalError::Io(e.to_string()))?;
        tmp_file
            .write_all(&kept_bytes)
            .map_err(|e| WalError::Io(e.to_string()))?;
        tmp_file
            .sync_data()
            .map_err(|e| WalError::Io(e.to_string()))?;
        drop(tmp_file);
        OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(&tmp_path)
            .map_err(|e| WalError::Io(e.to_string()))?
    };
    if let Err(e) = fs::rename(&tmp_path, wal_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(WalError::Io(e.to_string()));
    }
    if let Ok(dir_file) = File::open(&shared.base_dir) {
        let _ = dir_file.sync_data();
    }
    *wal_file = replacement;

    let mut pruned_checkpoint_files = 0u64;
    for slot in manifest.slots.values() {
        let sdir = shared.base_dir.join("sims").join(&slot.sim_id);
        pruned_checkpoint_files += prune_superseded_checkpoints(
            &sdir,
            slot.durable_checkpoint_writer_epoch,
            slot.durable_checkpoint_gen,
        )?;
    }

    manifest.oldest_retained_wal_seq =
        min_retained_wal_seq.unwrap_or(manifest.authoritative_committed_wal_seq);
    shared.persist_manifest_locked(manifest)?;

    Ok(WalCompactionStats {
        bytes_before,
        bytes_after: kept_bytes.len() as u64,
        records_kept,
        records_dropped,
        oldest_retained_wal_seq: manifest.oldest_retained_wal_seq,
        pruned_checkpoint_files,
    })
}

fn read_committed_sim_records(
    wal_path: &Path,
    sim_id: &str,
    auth_seq: u64,
    after_wal_seq: u64,
) -> Result<Vec<(u64, u64, WalRecord)>, WalError> {
    let mut f = File::open(wal_path).map_err(|e| WalError::Io(e.to_string()))?;
    let mut buf = Vec::new();
    f.seek(SeekFrom::Start(0))
        .map_err(|e| WalError::Io(e.to_string()))?;
    f.read_to_end(&mut buf)
        .map_err(|e| WalError::Io(e.to_string()))?;

    let mut out = Vec::new();
    for_each_committed_wal_frame(&buf, auth_seq, |frame| {
        if frame.wal_seq > after_wal_seq && frame.sim_id == sim_id {
            let rec: WalRecord = serde_json::from_slice(frame.payload)
                .map_err(|e| WalError::Corrupted(e.to_string()))?;
            out.push((frame.wal_seq, frame.sim_wal_seq, rec));
        }
        Ok(())
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_sim_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "hoops_wal_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A takeover prefers the revision 2 spec file, still accepts the
    /// revision 1 file name of an archive written before V2, and fails
    /// loudly when neither exists.
    #[test]
    fn read_init_spec_bytes_prefers_v2_then_accepts_v1_archive_name() {
        let dir = temp_sim_dir("v1only");
        std::fs::write(dir.join(INIT_SPEC_FILENAME_V1), b"legacy").unwrap();
        assert_eq!(read_init_spec_bytes(&dir).unwrap(), b"legacy".to_vec());
        std::fs::write(dir.join(INIT_SPEC_FILENAME_V2), b"current").unwrap();
        assert_eq!(read_init_spec_bytes(&dir).unwrap(), b"current".to_vec());
        std::fs::remove_dir_all(&dir).unwrap();

        let dir = temp_sim_dir("none");
        assert!(matches!(read_init_spec_bytes(&dir), Err(WalError::Io(_))));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn make_step_commit(engine: &mut SimulationEngine) -> WalRecord {
        let pre_sim_tick = engine.state.sim_tick;
        let pre_cursor = engine.state.cursor;
        let mut sink = VecSimSink::default();
        let _ = engine.step(&mut sink);
        let (sh, _eh, rh) = engine.last_hashes;
        let last_ev_seq = sink.events.last().map_or(0, |e| e.event_seq);
        WalRecord::StepCommit {
            wal_seq: 0,
            pre_sim_tick,
            step_count: 1,
            pre_cursor,
            post_sim_tick: engine.state.sim_tick,
            post_cursor: engine.state.cursor,
            post_last_event_seq: last_ev_seq,
            post_state_hash: sh,
            post_rolling_hash: rh,
            post_service_timer: ServiceTimerState::default(),
            durable_completed_frame_tick: 0,
            durable_completed_rolling_hash: rh,
            durable_published_event_seq: last_ev_seq,
            expected_resume_sim_tick: engine.state.sim_tick,
            expected_resume_cursor: engine.state.cursor,
        }
    }

    fn make_checkpoint(
        sim_id: &str,
        lease_epoch: u64,
        cp_gen: u64,
        wal_applied_seq: u64,
        engine: &SimulationEngine,
    ) -> Box<LiveServiceCheckpointV1> {
        Box::new(LiveServiceCheckpointV1 {
            schema_version: 1,
            sim_id: sim_id.to_owned(),
            cp_gen,
            writer_lease_epoch: lease_epoch,
            wal_applied_seq,
            sim_wal_applied_seq: wal_applied_seq,
            service_timer: ServiceTimerState::default(),
            engine_checkpoint: Box::new(engine.capture_checkpoint_snapshot()),
            boxscore_state: LiveBoxScoreState::default(),
            unsealed_tail_frames: Vec::new(),
            unsealed_debug_frames: Vec::new(),
            sealed_chunks: Vec::new(),
            sealed_cmd_segs: Vec::new(),
            max_sealed_cmd_ingress_seq: 0,
            durable_published_frame_tick: 0,
            durable_published_rolling_hash: [0; 32],
            durable_published_event_seq: 0,
            applied_commands: Vec::new(),
            events_snapshot: Vec::new(),
            state_hash_checkpoints: Vec::new(),
            missing_frame_ranges: Vec::new(),
        })
    }

    #[tokio::test]
    async fn wal_compaction_drops_checkpointed_records_and_preserves_tail_recovery() {
        let dir = temp_sim_dir("compact");
        let cfg_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../configs");
        let bundle = hoops_config::ConfigBundle::load_from_dir(&cfg_dir).unwrap();
        let spec = bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "mile_high_hub",
                42,
                hoops_core::StateHashMode::PerTickRolling,
            )
            .unwrap();
        let mut null_sink = hoops_core::NullSimSink;
        let mut ref_engine = Box::new(SimulationEngine::new(&spec, &mut null_sink).unwrap());

        let store = SharedDurableWalStore::open(&dir).unwrap();
        let session_cfg = LiveSessionConfigV1 {
            schema_version: 1,
            sim_id: "sim-1".to_owned(),
            tick_rate_hz: 10,
            pace_multiplier: 1,
            home_participant_id: "*".to_owned(),
            away_participant_id: "*".to_owned(),
            spectator_policy: 0,
            film_room_policy: 0,
        };
        let cp0 = make_checkpoint("sim-1", 1, 0, 0, &ref_engine);
        store
            .register_live_simulation("sim-1", 1, &spec, &session_cfg, &cp0)
            .unwrap();

        let rec1 = make_step_commit(&mut ref_engine);
        let (w1, _) = store
            .append_record("sim-1", 1, WalWriteClass::NormalWrite, rec1)
            .await
            .unwrap();
        let rec2 = make_step_commit(&mut ref_engine);
        let (w2, _) = store
            .append_record("sim-1", 1, WalWriteClass::NormalWrite, rec2)
            .await
            .unwrap();
        assert_eq!((w1, w2), (1, 2));
        let cp1 = make_checkpoint("sim-1", 1, 1, w2, &ref_engine);

        let rec3 = make_step_commit(&mut ref_engine);
        let (w3, _) = store
            .append_record("sim-1", 1, WalWriteClass::NormalWrite, rec3)
            .await
            .unwrap();
        assert_eq!(w3, 3);

        store
            .save_and_register_checkpoint("sim-1", 1, &cp1)
            .await
            .unwrap();
        let sim_dir = store.sim_dir("sim-1");
        assert!(!sim_dir.join("epoch_1_checkpoint_gen_0.bin").exists());
        assert!(sim_dir.join("epoch_1_checkpoint_gen_1.bin").exists());

        for expected_seq in [4u64, 5u64] {
            let rec = make_step_commit(&mut ref_engine);
            let (wseq, _) = store
                .append_record("sim-1", 1, WalWriteClass::NormalWrite, rec)
                .await
                .unwrap();
            assert_eq!(wseq, expected_seq);
        }

        let stats = store.compact_wal().await.unwrap();
        assert_eq!(stats.records_dropped, 2);
        assert_eq!(stats.records_kept, 3);
        assert!(stats.bytes_after < stats.bytes_before);
        assert_eq!(stats.oldest_retained_wal_seq, 3);

        // Appending after compaction must target the reopened new inode.
        let rec6 = make_step_commit(&mut ref_engine);
        let (w6, _) = store
            .append_record("sim-1", 1, WalWriteClass::NormalWrite, rec6)
            .await
            .unwrap();
        assert_eq!(w6, 6);

        let (_spec, _cfg, cp, recovered_engine, tail) =
            store.recover_simulation_from_wal("sim-1").unwrap();
        assert_eq!(tail.len(), 4);
        assert_eq!(cp.engine_checkpoint, cp1.engine_checkpoint);
        assert_eq!(recovered_engine.state.sim_tick, ref_engine.state.sim_tick);
        assert_eq!(recovered_engine.last_hashes, ref_engine.last_hashes);

        store.deregister_terminal_sim("sim-1", 1).unwrap();
        let final_stats = store.compact_wal().await.unwrap();
        assert_eq!(final_stats.records_kept, 0);
        assert_eq!(final_stats.records_dropped, 4);
        assert_eq!(final_stats.bytes_after, 0);
        assert_eq!(fs::metadata(dir.join("wal_log.bin")).unwrap().len(), 0);

        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn failed_wal_write_does_not_advance_the_in_memory_manifest() {
        let dir = temp_sim_dir("rollback");
        let cfg_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../configs");
        let bundle = hoops_config::ConfigBundle::load_from_dir(&cfg_dir).unwrap();
        let spec = bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "mile_high_hub",
                42,
                hoops_core::StateHashMode::PerTickRolling,
            )
            .unwrap();
        let mut null_sink = hoops_core::NullSimSink;
        // `wal_engine` is the actor's engine: it steps and commits. `durable_engine`
        // only steps after a commit is acknowledged, so it always equals what the WAL
        // can recover — the invariant an actor upholds by aborting on a failed append.
        let mut wal_engine = Box::new(SimulationEngine::new(&spec, &mut null_sink).unwrap());
        let mut durable_engine = Box::new(SimulationEngine::new(&spec, &mut null_sink).unwrap());

        let store = SharedDurableWalStore::open(&dir).unwrap();
        let session_cfg = LiveSessionConfigV1 {
            schema_version: 1,
            sim_id: "sim-1".to_owned(),
            tick_rate_hz: 10,
            pace_multiplier: 1,
            home_participant_id: "*".to_owned(),
            away_participant_id: "*".to_owned(),
            spectator_policy: 0,
            film_room_policy: 0,
        };
        let cp0 = make_checkpoint("sim-1", 1, 0, 0, &durable_engine);
        store
            .register_live_simulation("sim-1", 1, &spec, &session_cfg, &cp0)
            .unwrap();

        // 1. A durable append advances the sequence to 1.
        let (w1, _) = store
            .append_record(
                "sim-1",
                1,
                WalWriteClass::NormalWrite,
                make_step_commit(&mut wal_engine),
            )
            .await
            .unwrap();
        assert_eq!(w1, 1);
        let _ = make_step_commit(&mut durable_engine);
        assert_eq!(store.stats().0, 1);

        // 2. The next frame write fails on disk: the ack is an error and the in-memory
        //    manifest must stay at the durable sequence instead of recording a seq that
        //    was never written.
        store.inject_next_write_failure();
        let failed = store
            .append_record(
                "sim-1",
                1,
                WalWriteClass::NormalWrite,
                make_step_commit(&mut wal_engine),
            )
            .await;
        assert!(failed.is_err(), "injected failure must reach the caller");
        assert_eq!(
            store.stats().0,
            1,
            "in-memory authoritative seq must not advance past the durable seq"
        );

        // 3. Recovery sees exactly the durable prefix (checkpoint 0 + record 1) and
        //    matches the engine that never ran ahead of the WAL.
        let (_, _, cp, recovered, tail) = store.recover_simulation_from_wal("sim-1").unwrap();
        assert_eq!(cp.engine_checkpoint, cp0.engine_checkpoint);
        assert_eq!(tail.len(), 1);
        assert_eq!(recovered.state.sim_tick, durable_engine.state.sim_tick);
        assert_eq!(recovered.last_hashes, durable_engine.last_hashes);

        assert!(store.deregister_terminal_sim("sim-1", 1).is_err());
        drop(store);
        tokio::time::sleep(Duration::from_millis(60)).await;
        let reopened = SharedDurableWalStore::open(&dir).unwrap();
        reopened.deregister_terminal_sim("sim-1", 1).unwrap();
        assert!(!dir.join("sims").join("sim-1").exists());
        drop(reopened);
        fs::remove_dir_all(&dir).unwrap();
    }

    fn recovery_fixture(tag: &str) -> (PathBuf, SharedDurableWalStore, Box<SimulationEngine>) {
        let dir = temp_sim_dir(tag);
        let cfg_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../configs");
        let bundle = hoops_config::ConfigBundle::load_from_dir(&cfg_dir).unwrap();
        let spec = bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "mile_high_hub",
                42,
                hoops_core::StateHashMode::PerTickRolling,
            )
            .unwrap();
        let engine = Box::new(SimulationEngine::new(&spec, &mut hoops_core::NullSimSink).unwrap());
        let store = SharedDurableWalStore::open(&dir).unwrap();
        let session = LiveSessionConfigV1 {
            schema_version: 1,
            sim_id: "sim-1".to_owned(),
            tick_rate_hz: 10,
            pace_multiplier: 1,
            home_participant_id: "*".to_owned(),
            away_participant_id: "*".to_owned(),
            spectator_policy: 0,
            film_room_policy: 0,
        };
        let cp = make_checkpoint("sim-1", 1, 0, 0, &engine);
        store
            .register_live_simulation("sim-1", 1, &spec, &session, &cp)
            .unwrap();
        (dir, store, engine)
    }

    #[tokio::test]
    async fn committed_frame_corruption_and_missing_tail_fail_closed() {
        let (dir, store, mut engine) = recovery_fixture("corruption");
        store
            .append_record(
                "sim-1",
                1,
                WalWriteClass::NormalWrite,
                make_step_commit(&mut engine),
            )
            .await
            .unwrap();
        let log = dir.join("wal_log.bin");
        let good = fs::read(&log).unwrap();
        let mut bad_magic = good.clone();
        bad_magic[0] ^= 0xff;
        let mut bad_crc = good.clone();
        *bad_crc.last_mut().unwrap() ^= 0xff;
        let mut bad_sequence = good.clone();
        bad_sequence[11] ^= 0x80;
        for damaged in [
            Vec::new(),
            good[..1].to_vec(),
            bad_magic,
            bad_crc,
            bad_sequence,
        ] {
            fs::write(&log, damaged).unwrap();
            assert!(
                matches!(
                    store.recover_simulation_from_wal("sim-1"),
                    Err(WalError::Corrupted(_))
                ),
                "an acknowledged but missing or corrupt record must not recover successfully"
            );
            assert!(matches!(
                SharedDurableWalStore::open(&dir),
                Err(WalError::Corrupted(_))
            ));
        }
        fs::write(&log, good).unwrap();
        store.deregister_terminal_sim("sim-1", 1).unwrap();
        drop(store);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn startup_rejects_wal_data_without_a_valid_manifest() {
        let dir = temp_sim_dir("missing-manifest");
        fs::write(dir.join("wal_log.bin"), b"legacy WAL data").unwrap();
        assert!(matches!(
            SharedDurableWalStore::open(&dir),
            Err(WalError::Corrupted(_))
        ));
        assert_eq!(
            fs::read(dir.join("wal_log.bin")).unwrap(),
            b"legacy WAL data"
        );
        fs::write(dir.join("manifest_a.bin"), b"damaged").unwrap();
        fs::write(dir.join("manifest_b.bin"), b"damaged").unwrap();
        assert!(matches!(
            SharedDurableWalStore::open(&dir),
            Err(WalError::Corrupted(_))
        ));
        assert_eq!(
            fs::read(dir.join("wal_log.bin")).unwrap(),
            b"legacy WAL data"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn startup_does_not_truncate_ambiguous_corruption_even_without_active_slots() {
        let (dir, store, mut engine) = recovery_fixture("startup-corruption");
        store
            .append_record(
                "sim-1",
                1,
                WalWriteClass::NormalWrite,
                make_step_commit(&mut engine),
            )
            .await
            .unwrap();
        store.deregister_terminal_sim("sim-1", 1).unwrap();
        drop(store);
        tokio::time::sleep(Duration::from_millis(60)).await;
        let log = dir.join("wal_log.bin");
        let original = fs::read(&log).unwrap();
        for damaged in [original[..1].to_vec(), {
            let mut b = original.clone();
            b[0] ^= 0xff;
            b
        }] {
            fs::write(&log, &damaged).unwrap();
            assert!(matches!(
                SharedDurableWalStore::open(&dir),
                Err(WalError::Corrupted(_))
            ));
            assert_eq!(
                fs::read(&log).unwrap(),
                damaged,
                "failed startup must not destroy ambiguous bytes"
            );
        }
        fs::write(&log, &original).unwrap();
        let reopened = SharedDurableWalStore::open(&dir).unwrap();
        drop(reopened);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn multiple_sim_tails_and_truncated_uncommitted_record_recover_without_loss() {
        let (dir, store, mut first) = recovery_fixture("multi-sim-reopen");
        let spec = hoops_config::ConfigBundle::load_from_dir(
            &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../configs"),
        )
        .unwrap()
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            hoops_core::StateHashMode::PerTickRolling,
        )
        .unwrap();
        let mut second =
            Box::new(SimulationEngine::new(&spec, &mut hoops_core::NullSimSink).unwrap());
        let cfg = LiveSessionConfigV1 {
            schema_version: 1,
            sim_id: "sim-2".to_owned(),
            tick_rate_hz: 10,
            pace_multiplier: 1,
            home_participant_id: "*".to_owned(),
            away_participant_id: "*".to_owned(),
            spectator_policy: 0,
            film_room_policy: 0,
        };
        store
            .register_live_simulation(
                "sim-2",
                1,
                &spec,
                &cfg,
                &make_checkpoint("sim-2", 1, 0, 0, &second),
            )
            .unwrap();
        assert_eq!(
            store
                .append_record(
                    "sim-1",
                    1,
                    WalWriteClass::NormalWrite,
                    make_step_commit(&mut first)
                )
                .await
                .unwrap(),
            (1, 1)
        );
        assert_eq!(
            store
                .append_record(
                    "sim-2",
                    1,
                    WalWriteClass::NormalWrite,
                    make_step_commit(&mut second)
                )
                .await
                .unwrap(),
            (2, 1)
        );
        let mut cp = make_checkpoint("sim-2", 1, 1, 2, &second);
        cp.sim_wal_applied_seq = 1;
        store
            .save_and_register_checkpoint("sim-2", 1, &cp)
            .await
            .unwrap();
        assert_eq!(
            store
                .append_record(
                    "sim-1",
                    1,
                    WalWriteClass::NormalWrite,
                    make_step_commit(&mut first)
                )
                .await
                .unwrap(),
            (3, 2)
        );
        store.compact_wal().await.unwrap();
        drop(store);
        tokio::time::sleep(Duration::from_millis(60)).await;
        let log = dir.join("wal_log.bin");
        let good_len = fs::metadata(&log).unwrap().len();
        let bogus = encode_wal_frame_bytes("sim-1", 1, 4, 3, &make_step_commit(&mut first));
        for prefix_len in [12, 20, 30, bogus.len()] {
            OpenOptions::new()
                .append(true)
                .open(&log)
                .unwrap()
                .write_all(&bogus[..prefix_len])
                .unwrap();
            let reopened = SharedDurableWalStore::open(&dir).unwrap();
            assert_eq!(
                fs::metadata(&log).unwrap().len(),
                good_len,
                "uncommitted prefix {prefix_len}"
            );
            drop(reopened);
            tokio::time::sleep(Duration::from_millis(60)).await;
        }
        let reopened = SharedDurableWalStore::open(&dir).unwrap();
        let (_, _, _, restored_first, tail) =
            reopened.recover_simulation_from_wal("sim-1").unwrap();
        assert_eq!(
            tail.iter().map(|(w, s, _)| (*w, *s)).collect::<Vec<_>>(),
            [(1, 1), (3, 2)]
        );
        assert_eq!(restored_first.state.sim_tick + 1, first.state.sim_tick);
        let (_, _, restored_cp, restored_second, tail) =
            reopened.recover_simulation_from_wal("sim-2").unwrap();
        assert_eq!(restored_cp.sim_wal_applied_seq, 1);
        assert!(tail.is_empty());
        assert_eq!(restored_second.state.sim_tick, second.state.sim_tick);
        assert_eq!(
            restored_second
                .capture_checkpoint_snapshot()
                .try_to_canonical_le_bytes()
                .expect("encode checkpoint"),
            second
                .capture_checkpoint_snapshot()
                .try_to_canonical_le_bytes()
                .expect("encode checkpoint"),
            "checkpoint-only recovery must restore the canonical engine snapshot"
        );
        let cp_path = reopened
            .sim_dir("sim-2")
            .join("epoch_1_checkpoint_gen_1.bin");
        let cp_bytes = fs::read(&cp_path).unwrap();
        let mut altered: Box<LiveServiceCheckpointV1> =
            Box::new(serde_json::from_slice(&cp_bytes).unwrap());
        altered.sim_wal_applied_seq = 0;
        fs::write(&cp_path, serde_json::to_vec(&altered).unwrap()).unwrap();
        assert!(matches!(
            reopened.recover_simulation_from_wal("sim-2"),
            Err(WalError::Corrupted(_))
        ));
        fs::write(cp_path, cp_bytes).unwrap();
        let original = fs::read(&log).unwrap();
        OpenOptions::new()
            .append(true)
            .open(&log)
            .unwrap()
            .write_all(&original)
            .unwrap();
        assert!(matches!(reopened.compact_wal().await, Err(WalError::Io(_))));
        assert_eq!(fs::read(&log).unwrap().len(), original.len() * 2);
        fs::write(&log, original).unwrap();
        reopened.deregister_terminal_sim("sim-1", 1).unwrap();
        reopened.deregister_terminal_sim("sim-2", 1).unwrap();
        drop(reopened);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn failed_manifest_commit_cannot_reuse_a_sequence_before_reopen() {
        let (dir, store, mut engine) = recovery_fixture("manifest-failure");
        let first = store
            .append_record(
                "sim-1",
                1,
                WalWriteClass::NormalWrite,
                make_step_commit(&mut engine),
            )
            .await
            .unwrap();
        assert_eq!(first, (1, 1));
        let good_len = fs::metadata(dir.join("wal_log.bin")).unwrap().len();
        let next_generation = store.shared.lock_manifest().manifest_generation + 1;
        let fname = if next_generation.is_multiple_of(2) {
            "manifest_a.bin.tmp"
        } else {
            "manifest_b.bin.tmp"
        };
        let blocker = dir.join(fname);
        fs::create_dir(&blocker).unwrap();
        assert!(store
            .append_record(
                "sim-1",
                1,
                WalWriteClass::NormalWrite,
                make_step_commit(&mut engine),
            )
            .await
            .is_err());
        fs::remove_dir(&blocker).unwrap();
        assert_eq!(store.stats().0, 1);
        let (_, _, _, _, committed_tail) = store.recover_simulation_from_wal("sim-1").unwrap();
        assert_eq!(
            committed_tail.len(),
            1,
            "failed manifest must not expose the uncommitted frame"
        );
        assert_eq!(store.fault_domain(), StorageFaultDomain::WalWriteStalled);
        store.set_fault_domain(StorageFaultDomain::Healthy);
        assert_eq!(store.fault_domain(), StorageFaultDomain::WalWriteStalled);
        assert!(matches!(store.compact_wal().await, Err(WalError::Io(_))));
        assert!(store.deregister_terminal_sim("sim-1", 1).is_err());
        assert!(store.sim_dir("sim-1").exists());
        assert!(
            store
                .append_record(
                    "sim-1",
                    1,
                    WalWriteClass::NormalWrite,
                    make_step_commit(&mut engine),
                )
                .await
                .is_err(),
            "an uncertain write must poison the committer until it is reopened"
        );
        drop(store);
        tokio::time::sleep(Duration::from_millis(60)).await;
        let reopened = SharedDurableWalStore::open(&dir).unwrap();
        assert_eq!(
            fs::metadata(dir.join("wal_log.bin")).unwrap().len(),
            good_len
        );
        let (_, _, _, _, tail) = reopened.recover_simulation_from_wal("sim-1").unwrap();
        assert_eq!(
            tail.iter().map(|(w, s, _)| (*w, *s)).collect::<Vec<_>>(),
            [(1, 1)]
        );
        let mut resumed = reopened.recover_simulation_from_wal("sim-1").unwrap().3;
        assert_eq!(
            reopened
                .append_record(
                    "sim-1",
                    1,
                    WalWriteClass::NormalWrite,
                    make_step_commit(&mut resumed)
                )
                .await
                .unwrap(),
            (2, 2)
        );
        let (_, _, _, _, tail) = reopened.recover_simulation_from_wal("sim-1").unwrap();
        assert_eq!(
            tail.iter().map(|(w, s, _)| (*w, *s)).collect::<Vec<_>>(),
            [(1, 1), (2, 2)]
        );
        reopened.compact_wal().await.unwrap();
        let (_, _, _, _, tail) = reopened.recover_simulation_from_wal("sim-1").unwrap();
        assert_eq!(
            tail.iter().map(|(w, s, _)| (*w, *s)).collect::<Vec<_>>(),
            [(1, 1), (2, 2)]
        );
        reopened.deregister_terminal_sim("sim-1", 1).unwrap();
        drop(reopened);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn wal_latency_breakdown_tracks_segmented_stages() {
        let (dir, store, mut engine) = recovery_fixture("latency-breakdown");
        store
            .append_record(
                "sim-1",
                1,
                WalWriteClass::NormalWrite,
                make_step_commit(&mut engine),
            )
            .await
            .unwrap();
        // Allow committer loop to publish post-ack metrics
        tokio::time::sleep(Duration::from_millis(20)).await;
        let b = store.latency_breakdown();
        assert!(b.last_total_us >= b.last_wal_write_sync_us);
        assert!(b.last_total_us >= b.last_manifest_persist_us);
        assert!(b.max_wal_write_sync_us >= b.last_wal_write_sync_us);
        assert!(b.max_manifest_persist_us >= b.last_manifest_persist_us);
        let _ = fs::remove_dir_all(&dir);
    }
}
