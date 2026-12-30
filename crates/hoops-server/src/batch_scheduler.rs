use std::sync::Arc;

use hoops_core::{
    GameRecordEventV1, MatchInitSpecV2, ReplayManifest, ReplayVerificationV1, VecSimSink,
};
use hoops_output::{
    encode_soa_zstd_archive_with_coach_sidecars, HReplayContainer, Hps1Header, LiveBoxScoreState,
    PbpZhContext, StreamVisibility,
};
use serde::{Deserialize, Serialize};

use crate::archive_store::{ArchiveStatus, ArchiveStore, MatchLifecycleState, MatchProgressUpdate};
use crate::checkpoint_index::{
    checkpoint_index_uri, run_full_trace_with_index, write_index_strict,
};
use crate::config::BATCH_POOL_HWM_BYTES;
use crate::error::ApiError;
use crate::live_actor::decode_raw_bundle_for_browser;
use crate::quota::{QuotaGuard, ServerQuotas};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BatchMode {
    FastBatch,
    FullTrace,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchResultRecord {
    pub sim_id: String,
    pub mode: BatchMode,
    pub header_pub: Option<Hps1Header>,
    pub header_auth: Option<Hps1Header>,
    pub boxscore: LiveBoxScoreState,
    pub events: Vec<(GameRecordEventV1, String)>,
    #[serde(default)]
    pub chain_events: Vec<hoops_core::engine::l3_cognition::ChainTransitionEvent>,
    pub final_rolling_hash: String,
    pub total_ticks: u32,
    pub _quota_guard_bytes: usize,
}

pub struct BatchOutputWithGuard {
    pub record: BatchResultRecord,
    pub guard: QuotaGuard,
}

pub async fn run_batch_simulation(
    sim_id: String,
    mode: BatchMode,
    init_spec: MatchInitSpecV2,
    max_ticks: Option<u32>,
    quotas: Arc<ServerQuotas>,
    archive_store: Arc<ArchiveStore>,
) -> Result<BatchOutputWithGuard, ApiError> {
    if mode == BatchMode::FullTrace && quotas.batch_pool.used() >= BATCH_POOL_HWM_BYTES {
        return Err(ApiError::too_many(
            "BatchPoolBackpressure",
            "batch quota pool reached high-water mark (176 MiB)",
            2,
        ));
    }

    let permit = quotas
        .batch_semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| {
            ApiError::service_unavailable("BatchSemaphoreClosed", "shutting down", Some(1))
        })?;

    let est_bytes = if mode == BatchMode::FullTrace {
        2 * 1024 * 1024
    } else {
        128 * 1024
    };
    let guard = quotas.batch_pool.try_reserve(est_bytes).ok_or_else(|| {
        ApiError::insufficient_storage("ArtifactQuotaExhausted", "batch artifact quota exhausted")
    })?;

    let limit = max_ticks.unwrap_or(50_000).min(200_000) as usize;
    let sim_id_clone = sim_id.clone();

    let res = tokio::task::spawn_blocking(move || -> Result<BatchResultRecord, ApiError> {
        // The run also captures the What-If checkpoint index while the engine is live.
        let mut run = run_full_trace_with_index(&init_spec, limit)?;
        let VecSimSink {
            public_frames,
            events,
            debug_frames,
            self_coach_frames,
            hashes,
            ..
        } = &mut run.sink;
        let eng_final_tick = run.final_tick;
        let game_finished = run.finished;

        let header_pub = Hps1Header::from_init_spec(&init_spec, StreamVisibility::PublicOnly);
        let mut boxscore = LiveBoxScoreState::from_init_spec(&init_spec);
        let mut ev_idx = 0usize;
        for f in public_frames.iter() {
            boxscore.on_frame(f);
            while ev_idx < events.len() && events[ev_idx].tick <= f.tick {
                boxscore.apply_event(&events[ev_idx]);
                ev_idx += 1;
            }
        }
        while ev_idx < events.len() {
            boxscore.apply_event(&events[ev_idx]);
            ev_idx += 1;
        }

        let pf = public_frames
            .last()
            .ok_or_else(|| ApiError::internal("full trace produced no frames"))?;
        let final_rh = hex::encode(run.final_rolling_hash);
        let total_ticks = public_frames.len() as u32;

        if mode == BatchMode::FastBatch {
            // FastBatch: ZERO frames/events/replay artifacts persisted
            archive_store.update_progress(
                &sim_id_clone,
                MatchProgressUpdate {
                    lease_epoch: 1,
                    score_home: pf.score_home,
                    score_away: pf.score_away,
                    quarter: pf.quarter,
                    game_clock_ds: pf.game_clock_ds,
                    game_phase: pf.game_phase,
                    last_tick: pf.tick,
                    lifecycle: MatchLifecycleState::Finished,
                },
            );
            return Ok(BatchResultRecord {
                sim_id: sim_id_clone,
                mode,
                header_pub: None,
                header_auth: None,
                boxscore,
                events: Vec::new(),
                chain_events: Vec::new(),
                final_rolling_hash: final_rh,
                total_ticks,
                _quota_guard_bytes: est_bytes,
            });
        }

        let header_auth =
            Hps1Header::from_init_spec(&init_spec, StreamVisibility::AuthoritativeFull);
        let mut pbp_context = PbpZhContext::default();
        let events_with_pbp: Vec<_> = events
            .iter()
            .map(|e| (e.clone(), pbp_context.render(&header_pub, e)))
            .collect();

        let zstd_arc = encode_soa_zstd_archive_with_coach_sidecars(
            &header_pub,
            public_frames,
            events,
            self_coach_frames,
            3,
        )
        .map_err(|e| ApiError::internal(format!("encode archive: {e}")))?;

        let raw_dbg_bundle =
            decode_raw_bundle_for_browser(&header_auth, public_frames, Some(debug_frames), events);
        let mut builder = run.builder;
        // Hash the exact raw payload that the HPS1 wrapper carries; HDBG is persisted
        // before its index so a failed bundle write cannot publish a successful match.
        let hps_len = u32::from_le_bytes(
            raw_dbg_bundle
                .get(..4)
                .ok_or_else(|| ApiError::internal("short HDBG bundle"))?
                .try_into()
                .unwrap(),
        ) as usize;
        let hps_end = 4usize
            .checked_add(hps_len)
            .ok_or_else(|| ApiError::internal("HDBG offset overflow"))?;
        let hps_bytes = raw_dbg_bundle
            .get(4..hps_end)
            .ok_or_else(|| ApiError::internal("short HDBG header"))?;
        let hps = Hps1Header::from_bytes(hps_bytes)
            .map_err(|e| ApiError::internal(format!("invalid HDBG HPS1 header: {e}")))?;
        if hps != header_auth {
            return Err(ApiError::internal(
                "HDBG HPS1 header does not match the init spec",
            ));
        }
        let raw_stream = raw_dbg_bundle
            .get(hps_end..)
            .ok_or_else(|| ApiError::internal("short HDBG raw stream"))?;
        let raw_stream_sha256 = hoops_core::sha256_bytes(raw_stream);
        builder.set_raw_stream_sha256(raw_stream_sha256);

        let checkpoints: Vec<(u32, [u8; 32])> = hashes
            .iter()
            .filter(|&&(t, _, _, _)| t % 100 == 0)
            .map(|&(t, sh, _, _)| (t, sh))
            .collect();

        let replay = HReplayContainer {
            manifest: ReplayManifest {
                init_spec,
                applied_commands: std::mem::take(&mut run.commands),
                verification: if game_finished {
                    Some(ReplayVerificationV1 {
                        state_hash_checkpoints: checkpoints,
                        final_tick: eng_final_tick,
                        final_state_hash: run.final_state_hash,
                    })
                } else {
                    None
                },
            },
            hash_trace: None,
        };
        let replay_bytes = replay.to_bytes();

        let art_uri = format!("{sim_id_clone}/epoch_1_gen_0.hframes.zst");
        let rep_uri = format!("{sim_id_clone}/epoch_1.hreplay");
        let dbg_uri = format!("{sim_id_clone}/epoch_1_gen_0.hdbg.bundle");
        archive_store
            .write_atomic_artifact(&art_uri, &zstd_arc)
            .map_err(|e| ApiError::insufficient_storage("ArtifactWriteFailed", e.to_string()))?;
        archive_store
            .write_atomic_artifact(&rep_uri, &replay_bytes)
            .map_err(|e| ApiError::insufficient_storage("ReplayWriteFailed", e.to_string()))?;
        let index_uri = checkpoint_index_uri(&rep_uri, &replay.manifest)
            .expect("replay uri ends with .hreplay");
        let index = builder.finish(&replay.manifest);
        archive_store
            .write_atomic_artifact(&dbg_uri, &raw_dbg_bundle)
            .map_err(|e| ApiError::insufficient_storage("DebugWriteFailed", e.to_string()))?;
        write_index_strict(&archive_store, &index_uri, &index)?;

        archive_store.update_progress(
            &sim_id_clone,
            MatchProgressUpdate {
                lease_epoch: 1,
                score_home: pf.score_home,
                score_away: pf.score_away,
                quarter: pf.quarter,
                game_clock_ds: pf.game_clock_ds,
                game_phase: pf.game_phase,
                last_tick: pf.tick,
                lifecycle: MatchLifecycleState::Finished,
            },
        );
        archive_store
            .cas_publish_complete(&sim_id_clone, 1, art_uri, rep_uri, Some(dbg_uri))
            .map_err(|e| {
                ApiError::service_unavailable(
                    "ArchivePublicationFailed",
                    format!("publish archive: {e:?}"),
                    None,
                )
            })?;

        Ok(BatchResultRecord {
            sim_id: sim_id_clone,
            mode,
            header_pub: Some(header_pub),
            header_auth: Some(header_auth),
            boxscore,
            events: events_with_pbp,
            chain_events: run.chain_events,
            final_rolling_hash: final_rh,
            total_ticks,
            _quota_guard_bytes: est_bytes,
        })
    })
    .await
    .map_err(|e| ApiError::internal(format!("batch task panic: {e}")))??;

    drop(permit);
    Ok(BatchOutputWithGuard { record: res, guard })
}

pub fn _check_archive_complete_status(s: &ArchiveStatus) -> bool {
    matches!(s, ArchiveStatus::ArchiveComplete { .. })
}
