use std::collections::{BTreeMap, HashSet};
#[cfg(unix)]
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use bytes::Bytes;
use hoops_output::{project_soa_archive, ArchiveSidecars};
use serde::{Deserialize, Serialize};

use crate::config::FINALIZE_FLUSH_TIMEOUT_MS;
use crate::wal::now_wall_ms;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FinalizeOriginPath {
    HealthyTail,
    Backfill,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ArchiveStatus {
    ArchiveLiveHealthy,
    ArchiveLiveDegraded,
    ArchiveLiveResumedWithGaps,
    ArchiveFinishedPendingBackfill {
        spool_uri: String,
        replay_uri: String,
    },
    ArchiveFinalizingRetry {
        origin_path: FinalizeOriginPath,
        candidate_artifact_uri: String,
        spool_uri: Option<String>,
        replay_uri: String,
        attempt_count: u8,
        retry_started_wall_ms: u64,
    },
    ArchiveComplete {
        published_artifact_uri: String,
        published_replay_uri: String,
    },
    ArchiveFailed {
        reason: String,
    },
}

impl ArchiveStatus {
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            Self::ArchiveComplete { .. } | Self::ArchiveFailed { .. }
        )
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SimulationKind {
    Live,
    BatchFast,
    BatchFullTrace,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MatchLifecycleState {
    Running,
    Finished,
    Aborted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimulationDirectoryEntry {
    pub sim_id: String,
    pub kind: SimulationKind,
    pub owner_user_id: String,
    pub home_participant_id: String,
    pub away_participant_id: String,
    pub rule_id: String,
    pub home_team_id: String,
    pub away_team_id: String,
    pub pace_multiplier: u8,
    #[serde(default)]
    pub playback_paused: bool,
    pub lease_epoch: u64,
    pub owner_node_id: String,
    pub lifecycle: MatchLifecycleState,
    pub abort_reason: Option<String>,
    pub archive_status: ArchiveStatus,
    pub published_artifact_uri: Option<String>,
    pub published_replay_uri: Option<String>,
    pub published_debug_uri: Option<String>,
    pub score_home: u16,
    pub score_away: u16,
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub game_phase: u8,
    #[serde(default)]
    pub last_tick: u32,
    pub created_wall_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CasOutcome {
    Updated,
    AlreadyPublishedSameUri,
    AlreadyCompleted {
        published_artifact_uri: String,
        published_replay_uri: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CasError {
    NotFound,
    StaleLeaseEpoch { expected: u64, got: u64 },
    Persistence(String),
    AlreadyTerminal,
}

const INDEX_FILE: &str = "published-v1.json";
const MAX_INDEX_BYTES: u64 = 64 * 1024;
#[cfg(unix)]
const PROJECTION_CACHE_BYTES: usize = 16 * 1024 * 1024;
#[cfg(unix)]
const PROJECTION_CACHE_ENTRIES: usize = 32;

#[cfg(unix)]
#[derive(Debug, PartialEq, Eq)]
struct FileGeneration {
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

#[cfg(unix)]
impl FileGeneration {
    fn get(file: &File) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata()?;
        Ok(Self {
            device: m.dev(),
            inode: m.ino(),
            len: m.len(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        })
    }
}

#[cfg(unix)]
struct FrameProjection {
    uri: String,
    generation: FileGeneration,
    keep: ArchiveSidecars,
    bytes: Bytes,
}

#[cfg(unix)]
#[derive(Default)]
struct FrameProjections {
    fifo: VecDeque<FrameProjection>,
    bytes: usize,
}

#[cfg(unix)]
impl FrameProjections {
    fn insert(&mut self, entry: FrameProjection) {
        if entry.bytes.len() > PROJECTION_CACHE_BYTES {
            return;
        }
        self.fifo.retain(|e| {
            e.uri != entry.uri || (e.generation == entry.generation && e.keep != entry.keep)
        });
        self.bytes = self.fifo.iter().map(|e| e.bytes.len()).sum();
        while self.fifo.len() >= PROJECTION_CACHE_ENTRIES
            || self.bytes + entry.bytes.len() > PROJECTION_CACHE_BYTES
        {
            let Some(removed) = self.fifo.pop_front() else {
                return;
            };
            self.bytes -= removed.bytes.len();
        }
        self.bytes += entry.bytes.len();
        self.fifo.push_back(entry);
    }
}

pub struct ArchiveStore {
    pub base_dir: PathBuf,
    entries: Mutex<BTreeMap<String, SimulationDirectoryEntry>>,
    #[cfg(unix)]
    frame_projections: Mutex<FrameProjections>,
}

fn validate_published_entry(
    base: &Path,
    sim_id: &str,
    entry: &SimulationDirectoryEntry,
) -> io::Result<()> {
    use std::path::Component;

    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid published archive index",
        )
    };
    if sim_id.is_empty()
        || !sim_id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        || entry.sim_id != sim_id
        || entry.lifecycle != MatchLifecycleState::Finished
        || entry.kind == SimulationKind::BatchFast
        || !fs::symlink_metadata(base.join(sim_id)).is_ok_and(|m| m.is_dir())
    {
        return Err(invalid());
    }
    let ArchiveStatus::ArchiveComplete {
        published_artifact_uri,
        published_replay_uri,
    } = &entry.archive_status
    else {
        return Err(invalid());
    };
    if entry.published_artifact_uri.as_ref() != Some(published_artifact_uri)
        || entry.published_replay_uri.as_ref() != Some(published_replay_uri)
    {
        return Err(invalid());
    }
    for uri in [published_artifact_uri, published_replay_uri]
        .into_iter()
        .chain(&entry.published_debug_uri)
    {
        let mut components = Path::new(uri).components();
        if components.next() != Some(Component::Normal(sim_id.as_ref()))
            || !matches!(components.next(), Some(Component::Normal(_)))
            || components.next().is_some()
            || !fs::symlink_metadata(base.join(uri)).is_ok_and(|m| m.is_file())
        {
            return Err(invalid());
        }
    }
    Ok(())
}

fn load_published_entries(base: &Path) -> io::Result<BTreeMap<String, SimulationDirectoryEntry>> {
    let mut result = BTreeMap::new();
    for child in fs::read_dir(base)? {
        let child = child?;
        if !child.file_type()?.is_dir() {
            continue;
        }
        let manifest = child.path().join(INDEX_FILE);
        match fs::symlink_metadata(&manifest) {
            Ok(m) if m.is_file() && m.len() <= MAX_INDEX_BYTES => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Ok(_) => {
                tracing::warn!(?manifest, "invalid archive index; ignored");
                continue;
            }
            Err(e) => return Err(e),
        }
        let name = child.file_name();
        let Some(sim_id) = name.to_str() else {
            continue;
        };
        let mut input = Vec::new();
        File::open(&manifest)?
            .take(MAX_INDEX_BYTES + 1)
            .read_to_end(&mut input)?;
        let parsed = if input.len() as u64 <= MAX_INDEX_BYTES {
            serde_json::from_slice::<SimulationDirectoryEntry>(&input).ok()
        } else {
            None
        };
        match parsed {
            Some(entry) if validate_published_entry(base, sim_id, &entry).is_ok() => {
                result.insert(sim_id.to_owned(), entry);
            }
            _ => tracing::warn!(
                ?manifest,
                "invalid archive index or missing artifacts; ignored"
            ),
        }
    }
    Ok(result)
}

#[derive(Debug, Clone, Copy)]
pub struct MatchProgressUpdate {
    pub lease_epoch: u64,
    pub score_home: u16,
    pub score_away: u16,
    pub quarter: u8,
    pub game_clock_ds: u16,
    pub game_phase: u8,
    pub last_tick: u32,
    pub lifecycle: MatchLifecycleState,
}

impl ArchiveStore {
    pub fn new(base_dir: impl Into<PathBuf>) -> Result<Self, std::io::Error> {
        let dir = base_dir.into();
        fs::create_dir_all(&dir)?;
        let entries = load_published_entries(&dir)?;
        Ok(Self {
            base_dir: dir,
            entries: Mutex::new(entries),
            #[cfg(unix)]
            frame_projections: Mutex::default(),
        })
    }

    fn lock_entries(
        &self,
    ) -> std::sync::MutexGuard<'_, BTreeMap<String, SimulationDirectoryEntry>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn insert_entry(&self, entry: SimulationDirectoryEntry) {
        self.lock_entries().insert(entry.sim_id.clone(), entry);
    }

    /// Publish an already completed entry (e.g. a saved WhatIf) without inventing
    /// ownership information from file names during recovery.
    pub(crate) fn insert_published_entry(&self, entry: SimulationDirectoryEntry) -> io::Result<()> {
        let mut map = self.lock_entries();
        if map.contains_key(&entry.sim_id) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "archive id already published",
            ));
        }
        self.persist_published_entry(&entry)?;
        map.insert(entry.sim_id.clone(), entry);
        Ok(())
    }

    fn persist_published_entry(&self, entry: &SimulationDirectoryEntry) -> io::Result<()> {
        validate_published_entry(&self.base_dir, &entry.sim_id, entry)?;
        let manifest = serde_json::to_vec(entry)?;
        if manifest.len() as u64 > MAX_INDEX_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "archive index is too large",
            ));
        }
        let sim_dir = self.base_dir.join(&entry.sim_id);
        // Persist the source artifact directory and its parent before committing
        // the publication. The immutable artifact bytes have already been synced.
        File::open(&sim_dir)?.sync_all()?;
        File::open(&self.base_dir)?.sync_all()?;
        self.write_atomic_artifact(&format!("{}/{INDEX_FILE}", entry.sim_id), &manifest)?;
        File::open(sim_dir)?.sync_all()
    }

    /// Full archive projections only. The route authorizes the effective role
    /// before calling this method. Each lookup opens the currently published file;
    /// even a replacement at the same path gets a different generation key.
    pub(crate) fn read_frame_projection(
        &self,
        uri: &str,
        keep: ArchiveSidecars,
    ) -> io::Result<Bytes> {
        let mut source = File::open(self.base_dir.join(uri))?;
        #[cfg(unix)]
        let generation = FileGeneration::get(&source)?;
        #[cfg(unix)]
        if let Some(hit) = self
            .frame_projections
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .fifo
            .iter()
            .find(|e| e.uri == uri && e.keep == keep && e.generation == generation)
        {
            return Ok(hit.bytes.clone());
        }

        let mut input = Vec::new();
        source.read_to_end(&mut input)?;
        let mut projected = project_soa_archive(input, keep).map_err(io::Error::other)?;
        projected.shrink_to_fit();
        let bytes = Bytes::from(projected);
        #[cfg(unix)]
        if FileGeneration::get(&source)? == generation {
            self.frame_projections
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .insert(FrameProjection {
                    uri: uri.to_owned(),
                    generation,
                    keep,
                    bytes: bytes.clone(),
                });
        } else {
            return Err(io::Error::other("archive changed while projecting"));
        }
        Ok(bytes)
    }

    pub fn get_entry(&self, sim_id: &str) -> Option<SimulationDirectoryEntry> {
        self.lock_entries().get(sim_id).cloned()
    }

    pub fn list_entries(&self) -> Vec<SimulationDirectoryEntry> {
        self.lock_entries().values().cloned().collect()
    }

    pub fn update_progress(&self, sim_id: &str, update: MatchProgressUpdate) {
        if let Some(ent) = self.lock_entries().get_mut(sim_id) {
            if ent.lease_epoch == update.lease_epoch
                && !matches!(ent.archive_status, ArchiveStatus::ArchiveComplete { .. })
            {
                ent.score_home = update.score_home;
                ent.score_away = update.score_away;
                ent.quarter = update.quarter;
                ent.game_clock_ds = update.game_clock_ds;
                ent.game_phase = update.game_phase;
                ent.last_tick = update.last_tick;
                ent.lifecycle = update.lifecycle;
                if update.lifecycle != MatchLifecycleState::Running {
                    ent.playback_paused = false;
                }
            }
        }
    }

    pub fn set_playback_paused(&self, sim_id: &str, lease_epoch: u64, paused: bool) -> bool {
        let mut entries = self.lock_entries();
        let Some(entry) = entries.get_mut(sim_id) else {
            return false;
        };
        if entry.lease_epoch != lease_epoch || entry.lifecycle != MatchLifecycleState::Running {
            return false;
        }
        entry.playback_paused = paused;
        true
    }

    pub fn bump_lease_epoch(&self, sim_id: &str, new_owner_node: String) -> Result<u64, CasError> {
        let mut map = self.lock_entries();
        let ent = map.get_mut(sim_id).ok_or(CasError::NotFound)?;
        if matches!(ent.archive_status, ArchiveStatus::ArchiveComplete { .. }) {
            return Err(CasError::AlreadyTerminal);
        }
        ent.lease_epoch += 1;
        ent.owner_node_id = new_owner_node;
        Ok(ent.lease_epoch)
    }

    pub fn mark_aborted(
        &self,
        sim_id: &str,
        lease_epoch: u64,
        reason: String,
    ) -> Result<(), CasError> {
        let mut map = self.lock_entries();
        let ent = map.get_mut(sim_id).ok_or(CasError::NotFound)?;
        if ent.lease_epoch != lease_epoch {
            return Err(CasError::StaleLeaseEpoch {
                expected: ent.lease_epoch,
                got: lease_epoch,
            });
        }
        if matches!(ent.archive_status, ArchiveStatus::ArchiveComplete { .. }) {
            return Err(CasError::AlreadyTerminal);
        }
        ent.lifecycle = MatchLifecycleState::Aborted;
        ent.playback_paused = false;
        ent.abort_reason = Some(reason.clone());
        ent.archive_status = ArchiveStatus::ArchiveFailed { reason };
        Ok(())
    }

    pub fn cas_set_archive_status(
        &self,
        sim_id: &str,
        lease_epoch: u64,
        new_status: ArchiveStatus,
    ) -> Result<CasOutcome, CasError> {
        if let ArchiveStatus::ArchiveComplete {
            published_artifact_uri,
            published_replay_uri,
        } = new_status
        {
            return self.cas_publish_complete(
                sim_id,
                lease_epoch,
                published_artifact_uri,
                published_replay_uri,
                None,
            );
        }
        let mut map = self.lock_entries();
        let ent = map.get_mut(sim_id).ok_or(CasError::NotFound)?;
        if ent.lease_epoch != lease_epoch {
            return Err(CasError::StaleLeaseEpoch {
                expected: ent.lease_epoch,
                got: lease_epoch,
            });
        }
        if let ArchiveStatus::ArchiveComplete {
            published_artifact_uri,
            published_replay_uri,
        } = &ent.archive_status
        {
            // A published manifest cannot be downgraded by any later status.
            return Ok(CasOutcome::AlreadyCompleted {
                published_artifact_uri: published_artifact_uri.clone(),
                published_replay_uri: published_replay_uri.clone(),
            });
        }

        if let ArchiveStatus::ArchiveFinishedPendingBackfill { ref replay_uri, .. }
        | ArchiveStatus::ArchiveFinalizingRetry { ref replay_uri, .. } = new_status
        {
            ent.published_replay_uri = Some(replay_uri.clone());
        }
        ent.archive_status = new_status;
        Ok(CasOutcome::Updated)
    }

    pub fn cas_publish_complete(
        &self,
        sim_id: &str,
        lease_epoch: u64,
        artifact_uri: String,
        replay_uri: String,
        debug_uri: Option<String>,
    ) -> Result<CasOutcome, CasError> {
        let mut map = self.lock_entries();
        let ent = map.get_mut(sim_id).ok_or(CasError::NotFound)?;
        if ent.lease_epoch != lease_epoch {
            return Err(CasError::StaleLeaseEpoch {
                expected: ent.lease_epoch,
                got: lease_epoch,
            });
        }
        if matches!(&ent.archive_status, ArchiveStatus::ArchiveComplete {
            published_artifact_uri, published_replay_uri,
        } if published_artifact_uri == &artifact_uri && published_replay_uri == &replay_uri)
            && ent.published_debug_uri == debug_uri
        {
            return Ok(CasOutcome::AlreadyPublishedSameUri);
        }
        let mut candidate = ent.clone();
        candidate.lifecycle = MatchLifecycleState::Finished;
        candidate.playback_paused = false;
        candidate.abort_reason = None;
        candidate.archive_status = ArchiveStatus::ArchiveComplete {
            published_artifact_uri: artifact_uri.clone(),
            published_replay_uri: replay_uri.clone(),
        };
        candidate.published_artifact_uri = Some(artifact_uri);
        candidate.published_replay_uri = Some(replay_uri);
        candidate.published_debug_uri = debug_uri;
        self.persist_published_entry(&candidate)
            .map_err(|e| CasError::Persistence(e.to_string()))?;
        *ent = candidate;
        Ok(CasOutcome::Updated)
    }

    /// Never delete a published or retry/backfill artifact, or its publication record.
    pub fn safe_delete_unpublished_candidate(&self, sim_id: &str, candidate_path: &str) -> bool {
        use std::path::Component;
        let mut components = Path::new(candidate_path).components();
        if components.next() != Some(Component::Normal(sim_id.as_ref()))
            || !matches!(components.next(), Some(Component::Normal(name)) if name != INDEX_FILE)
            || components.next().is_some()
        {
            return false;
        }
        let map = self.lock_entries();
        if let Some(ent) = map.get(sim_id) {
            if ent.published_artifact_uri.as_deref() == Some(candidate_path)
                || ent.published_replay_uri.as_deref() == Some(candidate_path)
                || ent.published_debug_uri.as_deref() == Some(candidate_path)
            {
                return false;
            }
            match &ent.archive_status {
                ArchiveStatus::ArchiveFinishedPendingBackfill {
                    spool_uri,
                    replay_uri,
                } => {
                    if spool_uri == candidate_path || replay_uri == candidate_path {
                        return false;
                    }
                }
                ArchiveStatus::ArchiveFinalizingRetry {
                    spool_uri,
                    replay_uri,
                    retry_started_wall_ms,
                    ..
                } => {
                    if spool_uri.as_deref() == Some(candidate_path) || replay_uri == candidate_path
                    {
                        return false;
                    }
                    if now_wall_ms().saturating_sub(*retry_started_wall_ms)
                        < FINALIZE_FLUSH_TIMEOUT_MS
                    {
                        // Leave active retry check intact unless explicitly abandoned
                    }
                }
                ArchiveStatus::ArchiveComplete {
                    published_artifact_uri,
                    published_replay_uri,
                } if (published_artifact_uri == candidate_path
                    || published_replay_uri == candidate_path) =>
                {
                    return false;
                }
                _ => {}
            }
        }
        // Keep the publication lock across the existence check and removal.
        fs::remove_file(self.base_dir.join(candidate_path)).is_ok()
    }

    pub fn write_atomic_artifact(
        &self,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<String, std::io::Error> {
        self.write_atomic_artifact_with(rel_path, |writer| writer.write_all(bytes))
    }

    pub fn write_atomic_artifact_with(
        &self,
        rel_path: &str,
        write: impl FnOnce(&mut File) -> std::io::Result<()>,
    ) -> std::io::Result<String> {
        let full = self.base_dir.join(rel_path);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.base_dir.join(format!("{rel_path}.tmp"));
        let result = (|| {
            let mut file = File::create(&tmp)?;
            write(&mut file)?;
            file.sync_data()?;
            fs::rename(&tmp, &full)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result?;
        Ok(rel_path.to_owned())
    }

    pub fn read_artifact(&self, rel_path: &str) -> Result<Vec<u8>, std::io::Error> {
        fs::read(self.base_dir.join(rel_path))
    }

    pub async fn read_artifact_async(&self, rel_path: &str) -> Result<Vec<u8>, std::io::Error> {
        tokio::fs::read(self.base_dir.join(rel_path)).await
    }

    pub async fn write_atomic_artifact_async(
        self: &std::sync::Arc<Self>,
        rel_path: String,
        bytes: Vec<u8>,
    ) -> Result<String, std::io::Error> {
        let store = std::sync::Arc::clone(self);
        tokio::task::spawn_blocking(move || store.write_atomic_artifact(&rel_path, &bytes))
            .await
            .map_err(|e| std::io::Error::other(format!("artifact write task panicked: {e}")))?
    }

    /// Reclaim disk space by pruning oldest terminal archives (by age, count, and
    /// total bytes), orphan directories, and stale `.tmp` files. Never removes
    /// `Running` matches, non-terminal archive states, or IDs in `active_sim_ids`.
    pub fn prune_old_archives(
        &self,
        max_retained: usize,
        max_age_secs: u64,
        max_total_bytes: u64,
        orphan_grace_secs: u64,
        active_sim_ids: &HashSet<String>,
    ) -> ArchivePruneReport {
        let now_ms = now_wall_ms();
        let max_age_ms = max_age_secs.saturating_mul(1_000);
        let orphan_cutoff = std::time::SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(orphan_grace_secs));
        let mut report = ArchivePruneReport::default();

        let mut map = self.lock_entries();

        let mut terminal_candidates: Vec<(String, u64, u64)> = Vec::new();
        let mut non_terminal_bytes: u64 = 0;
        for (sim_id, ent) in map.iter() {
            let dir_bytes = dir_size_bytes(&self.base_dir.join(sim_id));
            if !active_sim_ids.contains(sim_id)
                && ent.lifecycle != MatchLifecycleState::Running
                && ent.archive_status.is_terminal()
            {
                terminal_candidates.push((sim_id.clone(), ent.created_wall_ms, dir_bytes));
            } else {
                non_terminal_bytes = non_terminal_bytes.saturating_add(dir_bytes);
            }
        }

        // Oldest first so age, count, and total-byte caps always evict oldest matches.
        terminal_candidates.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        let mut to_remove: Vec<(String, u64)> = Vec::new();
        let mut kept: Vec<(String, u64, u64)> = Vec::with_capacity(terminal_candidates.len());

        for (sim_id, created_ms, bytes) in terminal_candidates {
            if max_age_ms > 0 && now_ms.saturating_sub(created_ms) > max_age_ms {
                to_remove.push((sim_id, bytes));
            } else {
                kept.push((sim_id, created_ms, bytes));
            }
        }

        if max_retained > 0 && kept.len() > max_retained {
            let excess = kept.len() - max_retained;
            for (sim_id, _, bytes) in kept.drain(0..excess) {
                to_remove.push((sim_id, bytes));
            }
        }

        let mut total_bytes = non_terminal_bytes
            .saturating_add(kept.iter().map(|(_, _, b)| *b).sum::<u64>());
        if max_total_bytes > 0 && total_bytes > max_total_bytes {
            for (sim_id, _, bytes) in kept.drain(..) {
                if total_bytes <= max_total_bytes {
                    break;
                }
                total_bytes = total_bytes.saturating_sub(bytes);
                to_remove.push((sim_id, bytes));
            }
        }

        let mut removed_ids = HashSet::with_capacity(to_remove.len());
        for (sim_id, bytes) in to_remove {
            map.remove(&sim_id);
            let sim_dir = self.base_dir.join(&sim_id);
            if sim_dir.exists() && fs::remove_dir_all(&sim_dir).is_ok() {
                report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(bytes);
            }
            removed_ids.insert(sim_id.clone());
            report.removed_sim_ids.push(sim_id);
        }

        #[cfg(unix)]
        if !removed_ids.is_empty() {
            let mut cache = self
                .frame_projections
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            cache.fifo.retain(|e| {
                !e.uri
                    .split_once('/')
                    .is_some_and(|(id, _)| removed_ids.contains(id))
            });
            cache.bytes = cache.fifo.iter().map(|e| e.bytes.len()).sum();
        }

        // Clean orphan directories and stale `.tmp` files outside tracked/active entries.
        if let Ok(read_dir) = fs::read_dir(&self.base_dir) {
            for entry in read_dir.flatten() {
                let path = entry.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                let is_stale = orphan_grace_secs == 0
                    || orphan_cutoff.is_some_and(|cutoff| {
                        meta.modified().is_ok_and(|mtime| mtime <= cutoff)
                    });
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                if meta.is_file() && name_str.ends_with(".tmp") && is_stale {
                    let sz = meta.len();
                    if fs::remove_file(&path).is_ok() {
                        report.removed_tmp_files += 1;
                        report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(sz);
                    }
                    continue;
                }
                if meta.is_dir() {
                    if !map.contains_key(name_str)
                        && !active_sim_ids.contains(name_str)
                        && is_stale
                    {
                        let sz = dir_size_bytes(&path);
                        if fs::remove_dir_all(&path).is_ok() {
                            report.removed_orphan_dirs += 1;
                            report.reclaimed_bytes = report.reclaimed_bytes.saturating_add(sz);
                        }
                    } else if let Ok(inner) = fs::read_dir(&path) {
                        for f in inner.flatten() {
                            let fpath = f.path();
                            let fname = f.file_name();
                            if !fname.to_string_lossy().ends_with(".tmp") {
                                continue;
                            }
                            if let Ok(fmeta) = fs::symlink_metadata(&fpath) {
                                let fstale = orphan_grace_secs == 0
                                    || orphan_cutoff.is_some_and(|cutoff| {
                                        fmeta.modified().is_ok_and(|mtime| mtime <= cutoff)
                                    });
                                if fmeta.is_file() && fstale {
                                    let sz = fmeta.len();
                                    if fs::remove_file(&fpath).is_ok() {
                                        report.removed_tmp_files += 1;
                                        report.reclaimed_bytes =
                                            report.reclaimed_bytes.saturating_add(sz);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        report
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArchivePruneReport {
    pub removed_sim_ids: Vec<String>,
    pub removed_orphan_dirs: usize,
    pub removed_tmp_files: usize,
    pub reclaimed_bytes: u64,
}

impl ArchivePruneReport {
    pub fn is_empty(&self) -> bool {
        self.removed_sim_ids.is_empty()
            && self.removed_orphan_dirs == 0
            && self.removed_tmp_files == 0
    }
}

fn dir_size_bytes(path: &Path) -> u64 {
    let mut total: u64 = 0;
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        } else if meta.is_dir() {
            total = total.saturating_add(dir_size_bytes(&entry.path()));
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(
        sim_id: &str,
        created_wall_ms: u64,
        lifecycle: MatchLifecycleState,
        archive_status: ArchiveStatus,
    ) -> SimulationDirectoryEntry {
        SimulationDirectoryEntry {
            sim_id: sim_id.to_owned(),
            kind: SimulationKind::BatchFullTrace,
            owner_user_id: "u1".to_owned(),
            home_participant_id: "h".to_owned(),
            away_participant_id: "a".to_owned(),
            rule_id: "default".to_owned(),
            home_team_id: "t1".to_owned(),
            away_team_id: "t2".to_owned(),
            pace_multiplier: 1,
            playback_paused: false,
            lease_epoch: 1,
            owner_node_id: "n1".to_owned(),
            lifecycle,
            abort_reason: None,
            archive_status,
            published_artifact_uri: None,
            published_replay_uri: None,
            published_debug_uri: None,
            score_home: 0,
            score_away: 0,
            quarter: 4,
            game_clock_ds: 0,
            game_phase: 0,
            last_tick: 100,
            created_wall_ms,
        }
    }

    #[test]
    fn prune_keeps_running_and_evicts_oldest_by_count_age_and_bytes() {
        let base = std::env::temp_dir().join(format!("hoops_prune_test_{}", uuid::Uuid::new_v4()));
        let store = ArchiveStore::new(&base).unwrap();
        let now = now_wall_ms();

        // 1. Running match must never be removed even if old
        let running = make_entry(
            "sim_running",
            now.saturating_sub(100_000_000),
            MatchLifecycleState::Running,
            ArchiveStatus::ArchiveLiveHealthy,
        );
        store.write_atomic_artifact("sim_running/data.bin", &[1u8; 64]).unwrap();
        store.insert_entry(running);

        // 2. Old terminal match (should be evicted by age)
        let old = make_entry(
            "sim_old",
            now.saturating_sub(10 * 3600 * 1000),
            MatchLifecycleState::Finished,
            ArchiveStatus::ArchiveComplete {
                published_artifact_uri: "sim_old/data.bin".to_owned(),
                published_replay_uri: "sim_old/data.bin".to_owned(),
            },
        );
        store.write_atomic_artifact("sim_old/data.bin", &[2u8; 64]).unwrap();
        store.insert_entry(old);

        // 3. Three recent terminal matches (keep newest 2 by count, then byte cap keeps 1)
        for (idx, id) in ["sim_a", "sim_b", "sim_c"].iter().enumerate() {
            let ent = make_entry(
                id,
                now.saturating_sub((3 - idx as u64) * 10_000),
                MatchLifecycleState::Finished,
                ArchiveStatus::ArchiveComplete {
                    published_artifact_uri: format!("{id}/data.bin"),
                    published_replay_uri: format!("{id}/data.bin"),
                },
            );
            store.write_atomic_artifact(&format!("{id}/data.bin"), &[3u8; 100]).unwrap();
            store.insert_entry(ent);
        }

        // 4. Orphan dir and stale .tmp file
        fs::create_dir_all(base.join("orphan_dir")).unwrap();
        fs::write(base.join("orphan_dir/junk.bin"), vec![9u8; 32]).unwrap();
        fs::write(base.join("sim_c/partial.tmp"), vec![8u8; 16]).unwrap();

        let report = store.prune_old_archives(2, 3600, 200, 0, &HashSet::new());
        assert!(report.removed_sim_ids.contains(&"sim_old".to_owned()));
        assert!(report.removed_sim_ids.contains(&"sim_a".to_owned()));
        assert!(report.removed_sim_ids.contains(&"sim_b".to_owned()));
        assert_eq!(report.removed_orphan_dirs, 1);
        assert_eq!(report.removed_tmp_files, 1);

        assert!(store.get_entry("sim_running").is_some());
        assert!(base.join("sim_running").exists());
        assert!(store.get_entry("sim_c").is_some());
        assert!(base.join("sim_c").exists());
        assert!(!base.join("sim_c/partial.tmp").exists());
        assert!(!base.join("orphan_dir").exists());

        let _ = fs::remove_dir_all(&base);
    }
}
