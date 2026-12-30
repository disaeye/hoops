//! Building, persisting and loading the `HCKP` checkpoint index of a finished match.
//!
//! The index is derived data next to the `.hreplay`: FullTrace batch runs capture it
//! while the engine still runs (no extra simulation); every other archive gets it
//! lazily from its replay on the first What-If request and keeps it on disk. A
//! missing, unreadable or inconsistent index only sends What-If back to the
//! full-replay path.
use hoops_core::{
    step_with_batch_ai, CanonicalLeBytes, CommandPhase, EngineCheckpointSnapshotV2, EngineCursor,
    MatchInitSpecV2, NullSimSink, ReplayManifest, SimulationEngine, StepStatus, TickHashesRecord,
    VecSimSink,
};
use hoops_output::{CheckpointIndex, CHECKPOINT_INDEX_INTERVAL, REPLAY_HASH_CHECKPOINT_STRIDE};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::archive_store::{ArchiveStore, SimulationDirectoryEntry};
use crate::error::ApiError;

/// Content-addressed sidecar path. A published replay URI can be replaced at the same
/// epoch; hashing the manifest in the path keeps in-flight readers of the previous
/// publication from thrashing/overwriting the newer one. The index also stores this hash.
pub fn checkpoint_index_uri(replay_uri: &str, manifest: &ReplayManifest) -> Option<String> {
    let stem = replay_uri.strip_suffix(".hreplay")?;
    let digest = Sha256::digest(manifest.to_canonical_le_bytes());
    Some(format!("{stem}.{}.hckp", hex::encode(digest)))
}

/// Captures index material while an engine runs to completion.
#[derive(Debug, Default)]
pub struct CheckpointIndexBuilder {
    hash_records: Vec<TickHashesRecord>,
    score_changes: Vec<(u32, [u16; 2])>,
    snapshots: Vec<(u32, EngineCheckpointSnapshotV2)>,
    last_score: Option<[u16; 2]>,
    frame_count: u32,
    final_tick: u32,
    raw_stream_sha256: [u8; 32],
}

/// On-court score, exactly as the What-If baseline reports it (official overrides
/// such as a forfeit's 2:0 are deliberately not applied here, matching the old path).
fn baseline_scores(eng: &SimulationEngine) -> [u16; 2] {
    [
        eng.state.team_states[0].score_on_court,
        eng.state.team_states[1].score_on_court,
    ]
}

impl CheckpointIndexBuilder {
    /// Anchor for the state right after construction (before tick 1).
    pub fn after_construction(&mut self, eng: &SimulationEngine) {
        if eng.state.sim_tick == 1 {
            self.snapshots.push((1, eng.capture_checkpoint_snapshot()));
        }
        self.observe_score(eng);
    }

    /// Call before every step: anchors the state before each interval multiple.
    pub fn before_step(&mut self, eng: &SimulationEngine) {
        let tick = eng.state.sim_tick;
        if tick > 0
            && tick.is_multiple_of(CHECKPOINT_INDEX_INTERVAL)
            && tick != 1
            && self.snapshots.last().is_none_or(|(t, _)| *t != tick)
        {
            self.snapshots
                .push((tick, eng.capture_checkpoint_snapshot()));
        }
    }

    /// Called by the batch runner after it prepares the HDBG artifact.
    pub fn set_raw_stream_sha256(&mut self, digest: [u8; 32]) {
        self.raw_stream_sha256 = digest;
    }

    /// Call after every step: records on-court score changes at the frame tick.
    pub fn after_step(&mut self, eng: &SimulationEngine) {
        self.observe_score(eng);
    }

    fn observe_score(&mut self, eng: &SimulationEngine) {
        let score = baseline_scores(eng);
        if self.last_score != Some(score) {
            self.last_score = Some(score);
            if score != [0, 0] {
                self.score_changes
                    .push((eng.state.sim_tick.saturating_sub(1), score));
            }
        }
    }

    /// Collect the tick hashes and final tick watermarks.
    pub fn finish_run(&mut self, hashes: &[TickHashesRecord], frame_count: u32, final_tick: u32) {
        self.frame_count = frame_count;
        self.final_tick = final_tick;
        self.hash_records = hashes
            .iter()
            .filter(|r| r.0 % REPLAY_HASH_CHECKPOINT_STRIDE == 0)
            .copied()
            .collect();
    }

    pub fn finish(mut self, manifest: &ReplayManifest) -> CheckpointIndex {
        self.hash_records.sort_by_key(|r| r.0);
        self.hash_records.dedup_by_key(|r| r.0);
        CheckpointIndex {
            replay_digest: Sha256::digest(manifest.to_canonical_le_bytes()).into(),
            raw_stream_sha256: self.raw_stream_sha256,
            frame_count: self.frame_count,
            final_tick: self.final_tick,
            hash_records: self.hash_records,
            score_changes: self.score_changes,
            snapshots: self.snapshots,
        }
    }
}

/// Build the index by replaying a manifest to the end (the lazy path for archives
/// that were published without one).
pub fn build_checkpoint_index(
    manifest: &ReplayManifest,
    raw_stream_sha256: [u8; 32],
) -> Result<CheckpointIndex, ApiError> {
    let mut sink = VecSimSink::default();
    let mut eng = Box::new(
        SimulationEngine::new(&manifest.init_spec, &mut sink)
            .map_err(|e| ApiError::internal(format!("index engine init: {e:?}")))?,
    );
    let mut builder = CheckpointIndexBuilder::default();
    builder.after_construction(&eng);
    let cmds = &manifest.applied_commands;
    let mut ci = 0usize;
    let mut guard = 0usize;
    while !matches!(eng.state.cursor, EngineCursor::GameFinished) && guard < 220_000 {
        guard += 1;
        // An anchor is before that tick's PreTick receipts, not merely before step().
        builder.before_step(&eng);
        while ci < cmds.len()
            && cmds[ci].resolved_tick == eng.state.sim_tick
            && cmds[ci].resolved_phase == CommandPhase::PreTick
        {
            eng.replay_anchored_command(cmds[ci], &mut sink)
                .map_err(|e| ApiError::internal(format!("index replay pretick cmd: {e:?}")))?;
            ci += 1;
        }
        let mut st = eng.step(&mut sink);
        while let StepStatus::AwaitingPostWhistle { .. } = st {
            while ci < cmds.len()
                && cmds[ci].resolved_tick == eng.state.sim_tick
                && cmds[ci].resolved_phase == CommandPhase::PostWhistle
            {
                eng.replay_anchored_command(cmds[ci], &mut sink)
                    .map_err(|e| {
                        ApiError::internal(format!("index replay postwhistle cmd: {e:?}"))
                    })?;
                ci += 1;
            }
            st = eng.step(&mut sink);
        }
        builder.after_step(&eng);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    let frame_count = sink.public_frames.len() as u32;
    if frame_count == 0 {
        return Err(ApiError::internal("index replay produced no frames"));
    }
    builder.finish_run(&sink.hashes, frame_count, eng.state.sim_tick);
    builder.set_raw_stream_sha256(raw_stream_sha256);
    Ok(builder.finish(manifest))
}

/// Replay a batch FullTrace match to its end with the batch AI, returning the sink, the
/// anchored commands and the index. Shared by the scheduler and by tests.
pub struct FullTraceRun {
    pub sink: VecSimSink,
    pub commands: Vec<hoops_core::AnchoredCommand>,
    pub builder: CheckpointIndexBuilder,
    pub final_tick: u32,
    pub final_state_hash: [u8; 32],
    pub final_rolling_hash: [u8; 32],
    /// The engine reached `GameFinished` within the tick limit.
    pub finished: bool,
    pub chain_events: Vec<hoops_core::engine::l3_cognition::ChainTransitionEvent>,
}

pub fn run_full_trace_with_index(
    init_spec: &MatchInitSpecV2,
    max_ticks: usize,
) -> Result<FullTraceRun, ApiError> {
    let mut sink = VecSimSink::default();
    let mut eng = Box::new(
        SimulationEngine::new(init_spec, &mut sink)
            .map_err(|e| ApiError::bad_request("EngineInitError", format!("{e:?}")))?,
    );
    let mut cmds = Vec::new();
    let mut builder = CheckpointIndexBuilder::default();
    builder.after_construction(&eng);
    for _ in 0..max_ticks {
        if matches!(eng.state.cursor, EngineCursor::GameFinished) {
            break;
        }
        // Batch AI currently synthesizes no PreTick player receipts; it only closes
        // PostWhistle windows after `step()`. If that helper starts accepting
        // same-tick PreTick actions in future, split acceptance from stepping here.
        builder.before_step(&eng);
        let st = step_with_batch_ai(&mut eng, &mut sink, &mut cmds);
        builder.after_step(&eng);
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    let frame_count = sink.public_frames.len() as u32;
    if frame_count == 0 {
        return Err(ApiError::internal("full trace produced no frames"));
    }
    builder.finish_run(&sink.hashes, frame_count, eng.state.sim_tick);
    let (final_state_hash, _, final_rolling_hash) = eng.last_hashes;
    let finished = matches!(eng.state.cursor, EngineCursor::GameFinished);
    Ok(FullTraceRun {
        sink,
        commands: cmds,
        builder,
        final_tick: eng.state.sim_tick,
        final_state_hash,
        final_rolling_hash,
        finished,
        chain_events: eng.chain_events().to_vec(),
    })
}

pub(crate) fn write_index(store: &ArchiveStore, uri: &str, index: &CheckpointIndex) {
    let bytes = index.to_bytes();
    if let Err(e) = store.write_atomic_artifact(uri, &bytes) {
        warn!(uri, error = %e, "checkpoint index not persisted; What-If will rebuild it");
    }
}

/// The FullTrace producer uses this strict form after its raw HDBG has been durably
/// written but before publishing the archive manifest. This prevents an orphaned index
/// from being mistaken for an index of a valid/matching HDBG file.
pub(crate) fn write_index_strict(
    store: &ArchiveStore,
    uri: &str,
    index: &CheckpointIndex,
) -> Result<(), ApiError> {
    store
        .write_atomic_artifact(uri, &index.to_bytes())
        .map(|_| ())
        .map_err(|e| ApiError::insufficient_storage("CheckpointIndexWriteFailed", e.to_string()))
}

/// Load the index for a published replay, building and persisting it when absent or stale.
pub fn load_or_build_checkpoint_index(
    store: &ArchiveStore,
    entry: &SimulationDirectoryEntry,
    manifest: &ReplayManifest,
    raw_stream_sha256: [u8; 32],
) -> Result<CheckpointIndex, ApiError> {
    let Some(uri) = entry
        .published_replay_uri
        .as_deref()
        .and_then(|path| checkpoint_index_uri(path, manifest))
    else {
        return Err(ApiError::internal("replay has no published index identity"));
    };
    if let Ok(bytes) = store.read_artifact(&uri) {
        match CheckpointIndex::from_bytes(&bytes) {
            Ok(index) if index.matches_replay(manifest) => {
                if index.raw_stream_sha256 == raw_stream_sha256 {
                    return Ok(index);
                }
                return Err(ApiError::internal(
                    "checkpoint index does not match the authoritative raw bundle",
                ));
            }
            Ok(_) => warn!(
                uri,
                "checkpoint index does not match its replay; rebuilding"
            ),
            Err(e) => warn!(uri, error = %e, "checkpoint index unreadable; rebuilding"),
        }
    }
    let index = build_checkpoint_index(manifest, raw_stream_sha256)?;
    if index.raw_stream_sha256 != raw_stream_sha256 {
        return Err(ApiError::internal(
            "replayed raw stream does not match the published authoritative bundle",
        ));
    }
    write_index(store, &uri, &index);
    Ok(index)
}

/// Load an existing `HCKP` checkpoint index for a published replay without decoding `HDBG`,
/// falling back to an in-memory replay build if the sidecar is absent or stale.
pub fn load_or_build_checkpoint_index_for_replay(
    store: &ArchiveStore,
    entry: &SimulationDirectoryEntry,
    manifest: &ReplayManifest,
) -> Result<CheckpointIndex, ApiError> {
    if let Some(uri) = entry
        .published_replay_uri
        .as_deref()
        .and_then(|path| checkpoint_index_uri(path, manifest))
    {
        if let Ok(bytes) = store.read_artifact(&uri) {
            match CheckpointIndex::from_bytes(&bytes) {
                Ok(index) if index.matches_replay(manifest) => return Ok(index),
                Ok(_) => warn!(
                    uri,
                    "checkpoint index does not match its replay; rebuilding in memory"
                ),
                Err(e) => {
                    warn!(uri, error = %e, "checkpoint index unreadable; rebuilding in memory")
                }
            }
        }
    }
    build_checkpoint_index(manifest, [0u8; 32])
}

/// Restores a `SimulationEngine` from the nearest `HCKP` checkpoint anchor `<= target_tick`
/// and deterministically advances it (replaying anchored PreTick/PostWhistle commands) so that
/// `eng.state.sim_tick == target_tick.max(1)`.
///
/// Returns `(engine, next_cmd_index)` where `next_cmd_index` points to the first anchored command
/// at or after `target_tick.max(1)`. Shared by both What-If branching and on-demand `/diagnose`.
pub fn restore_engine_at_tick(
    manifest: &ReplayManifest,
    index: &CheckpointIndex,
    target_tick: u32,
) -> Result<(Box<SimulationEngine>, usize), ApiError> {
    let init_spec = &manifest.init_spec;
    let cmds = &manifest.applied_commands;
    let effective_tick = target_tick.max(1);
    let internal = |msg: &str| ApiError::internal(msg);

    let anchor_tick = index
        .anchor_tick_for(effective_tick)
        .ok_or_else(|| internal("checkpoint index has no anchor"))?;
    let snapshot = index
        .anchor_for(effective_tick)
        .ok_or_else(|| internal("checkpoint index has no anchor"))?;

    let mut sink = NullSimSink;
    let mut eng = Box::new(
        SimulationEngine::from_checkpoint_snapshot(init_spec, snapshot.clone(), &mut sink)
            .map_err(|e| internal(&format!("index engine restore: {e:?}")))?,
    );
    if eng.state.sim_tick != anchor_tick {
        return Err(internal("restored engine tick disagrees with its anchor"));
    }
    let mut ci = cmds.partition_point(|c| c.resolved_tick < anchor_tick);
    let expected_ingress = cmds.get(ci).map_or_else(
        || cmds.last().map_or(1, |c| c.ingress_seq.saturating_add(1)),
        |c| c.ingress_seq,
    );
    if expected_ingress != eng.state.next_ingress_seq {
        return Err(internal(
            "checkpoint ingress watermark disagrees with replay",
        ));
    }

    let mut guard = 0usize;
    while eng.state.sim_tick < effective_tick && guard <= CHECKPOINT_INDEX_INTERVAL as usize {
        guard += 1;
        while ci < cmds.len()
            && cmds[ci].resolved_tick == eng.state.sim_tick
            && cmds[ci].resolved_phase == CommandPhase::PreTick
        {
            eng.replay_anchored_command(cmds[ci], &mut sink)
                .map_err(|e| internal(&format!("index catch-up pretick cmd: {e:?}")))?;
            ci += 1;
        }
        let mut st = eng.step(&mut sink);
        while let StepStatus::AwaitingPostWhistle { .. } = st {
            while ci < cmds.len()
                && cmds[ci].resolved_tick == eng.state.sim_tick
                && cmds[ci].resolved_phase == CommandPhase::PostWhistle
            {
                eng.replay_anchored_command(cmds[ci], &mut sink)
                    .map_err(|e| internal(&format!("index catch-up postwhistle cmd: {e:?}")))?;
                ci += 1;
            }
            st = eng.step(&mut sink);
        }
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }
    if eng.state.sim_tick != effective_tick {
        return Err(internal(
            "match ended before target tick during checkpoint index catch-up",
        ));
    }
    Ok((eng, ci))
}
