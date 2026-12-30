use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use hoops_core::NullSimSink;
use hoops_core::{
    sha256_bytes, AnchoredCommand, ChallengeWindowState, CommandPayload, CommandPhase, CommandSide,
    DebugOverlayFrameV1, DecisionDiagnosticConfig, DecisionDiagnosticRecord,
    DiagnosticCandidateScore, EngineCheckpointSnapshotV2, EngineCursor, GameRecordEventV1,
    IngressCommand, MatchInitSpecV2, PublicFrameV1, ReplayManifest, ReplayVerificationV1,
    SimulationEngine, StepStatus, SystemCommand, VecSimSink,
};
use hoops_output::{
    compute_whatif_causal_delta, decode_raw_stream, decode_soa_zstd_archive,
    decode_soa_zstd_archive_range, encode_soa_zstd_archive, project_match_analytics,
    AnalyticsVisibility, CheckpointIndex, HReplayContainer, Hps1Header, LiveBoxScoreState,
    MatchAnalyticsSummary, PbpZhContext, StreamVisibility, WhatIfCausalDelta,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::archive_store::{
    ArchiveStatus, ArchiveStore, MatchLifecycleState, SimulationDirectoryEntry, SimulationKind,
};
use crate::auth::{Claims, ExternalCoachCommand, ExternalCommandRequest, Role};
use crate::batch_scheduler::{BatchMode, BatchResultRecord};
use crate::checkpoint_index::{
    load_or_build_checkpoint_index, load_or_build_checkpoint_index_for_replay,
    restore_engine_at_tick,
};
use crate::config::BATCH_POOL_HWM_BYTES;
use crate::error::ApiError;
use crate::live_actor::decode_raw_bundle_for_browser;
use crate::routes::AppState;
use crate::wal::now_wall_ms;

const MAX_OVERRIDE_COMMANDS: usize = 64;
const MAX_WHATIF_SEED_VARIANTS: u8 = 8;
const MAX_WHATIF_HORIZON_TICKS: u32 = 50_000;
const WHATIF_VARIANT_RESERVE_BYTES: usize = 512 * 1024;
const WHATIF_PERSIST_RESERVE_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Deserialize)]
pub struct WhatIfCommandSpec {
    #[serde(default)]
    pub apply_at_tick: Option<u32>,
    #[serde(default)]
    pub phase: Option<u8>,
    #[serde(flatten)]
    pub command: ExternalCoachCommand,
}

#[derive(Debug, Clone, Deserialize)]
pub struct WhatIfRequest {
    pub branch_tick: u32,
    #[serde(default)]
    pub side: Option<CommandSide>,
    #[serde(default)]
    pub override_commands: Vec<WhatIfCommandSpec>,
    #[serde(default = "default_seed_variants")]
    pub seed_variants: u8,
    #[serde(default)]
    pub horizon_ticks: Option<u32>,
    #[serde(default)]
    pub retain_side_history_after_branch: bool,
    #[serde(default)]
    pub persist_counterfactual_replay: bool,
}

fn default_seed_variants() -> u8 {
    1
}

#[derive(Debug, Clone, Serialize)]
pub struct WhatIfCommandOutcome {
    pub index: usize,
    pub apply_at_tick: u32,
    pub phase: u8,
    pub accepted: bool,
    pub rejected_reason: Option<String>,
    pub anchored_tick: Option<u32>,
    pub ingress_seq: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WhatIfVariantSummary {
    pub variant_index: u8,
    pub seed: u64,
    pub final_tick: u32,
    pub score_home: u16,
    pub score_away: u16,
    pub margin_from_side: i16,
    pub baseline_paired_score: [u16; 2],
    pub baseline_paired_margin_from_side: i16,
    pub won: bool,
    pub causal_delta: WhatIfCausalDelta,
}

#[derive(Debug, Clone, Serialize)]
pub struct WhatIfResponse {
    pub sim_id: String,
    pub branch_tick: u32,
    pub side: CommandSide,
    pub seed_variants: u8,
    pub baseline_score: [u16; 2],
    pub baseline_margin_from_side: i16,
    pub whatif_mean_margin_from_side: f64,
    pub margin_ci95: [f64; 2],
    pub whatif_win_rate: f64,
    /// `causal_delta.delta_ortg - causal_delta.delta_drtg`: net rating change from the side's view.
    pub delta_net_rtg: f64,
    /// `whatif_win_rate - baseline_won` (baseline counted as 1 when its margin from the side is > 0).
    pub delta_win_probability: f64,
    pub causal_delta: WhatIfCausalDelta,
    pub primary_causal_delta: WhatIfCausalDelta,
    pub command_outcomes: Vec<WhatIfCommandOutcome>,
    pub variants: Vec<WhatIfVariantSummary>,
    pub counterfactual_sim_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct AnalyticsQuery {
    #[serde(default)]
    pub side: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AnalyticsResponse {
    pub sim_id: String,
    pub visibility: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side: Option<CommandSide>,
    #[serde(flatten)]
    pub summary: MatchAnalyticsSummary,
}

/// Opt-in phase timing for `/whatif` (`HOOPS_WHATIF_TIMING=1`): JSON lines to stderr for
/// attribution probes. Off by default; the production path pays one `OnceLock` read.
static WHATIF_TIMING: OnceLock<bool> = OnceLock::new();
fn whatif_timing() -> bool {
    *WHATIF_TIMING.get_or_init(|| std::env::var_os("HOOPS_WHATIF_TIMING").is_some())
}

/// Rollback lever: `HOOPS_WHATIF_NO_INDEX=1` keeps every What-If on the full-replay
/// path regardless of any `HCKP` sidecar (deleting the sidecars has the same effect
/// for one match).
static WHATIF_NO_INDEX: OnceLock<bool> = OnceLock::new();
static WHATIF_INDEX_DISABLED: AtomicBool = AtomicBool::new(false);
fn whatif_index_disabled() -> bool {
    WHATIF_INDEX_DISABLED.load(Ordering::Relaxed)
        || *WHATIF_NO_INDEX.get_or_init(|| std::env::var_os("HOOPS_WHATIF_NO_INDEX").is_some())
}

/// Runtime rollback lever for the What-If checkpoint index: `true` keeps every
/// What-If on the full-replay path without a restart. `false` restores the index.
pub fn set_whatif_index_disabled(disabled: bool) {
    WHATIF_INDEX_DISABLED.store(disabled, Ordering::Relaxed);
}

fn whatif_phase(sim_id: &str, phase: &str, started: Instant, detail: u64) {
    if whatif_timing() {
        eprintln!(
            "{{\"whatif_timing\":\"{sim_id}\",\"phase\":\"{phase}\",\"ms\":{},\"detail\":{detail}}}",
            started.elapsed().as_millis()
        );
    }
}

struct PreparedOverrideCommand {
    index: usize,
    side: CommandSide,
    scheduled_tick: u32,
    phase: CommandPhase,
    raw_phase: u8,
    payload: hoops_core::CommandPayload,
}

struct VariantRunOutput {
    variant_index: u8,
    seed: u64,
    final_tick: u32,
    final_state_hash: [u8; 32],
    final_rolling_hash: [u8; 32],
    cursor_finished: bool,
    score_home: u16,
    score_away: u16,
    margin_from_side: i16,
    baseline_paired_score: [u16; 2],
    baseline_paired_margin_from_side: i16,
    causal_delta: WhatIfCausalDelta,
    command_outcomes: Vec<WhatIfCommandOutcome>,
    persisted_frames: Option<Vec<PublicFrameV1>>,
    persisted_debug_frames: Option<Vec<DebugOverlayFrameV1>>,
    persisted_events: Option<Vec<GameRecordEventV1>>,
    persisted_hashes: Option<Vec<hoops_core::TickHashesRecord>>,
    persisted_commands: Option<Vec<AnchoredCommand>>,
}

struct SimulationRunResult {
    sink: VecSimSink,
    applied_commands: Vec<AnchoredCommand>,
    score_home: u16,
    score_away: u16,
    final_tick: u32,
    final_state_hash: [u8; 32],
    final_rolling_hash: [u8; 32],
    cursor_finished: bool,
    command_outcomes: Vec<WhatIfCommandOutcome>,
}

struct BaselineReplayOutput {
    init_spec: MatchInitSpecV2,
    applied_commands: Vec<AnchoredCommand>,
    base_sink: VecSimSink,
    branch_snapshot: Box<EngineCheckpointSnapshotV2>,
    branch_prefix_frames: usize,
    branch_prefix_debug: usize,
    branch_prefix_events: usize,
    branch_prefix_hashes: usize,
    branch_cmd_split_idx: usize,
    baseline_score: [u16; 2],
    baseline_analytics: MatchAnalyticsSummary,
}

pub async fn whatif_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<WhatIfRequest>,
) -> Result<Json<WhatIfResponse>, ApiError> {
    let claims = state.auth.extract_from_headers_or_query(&headers, None)?;
    check_sim_token_binding(&claims, &sim_id)?;
    if claims.role == Role::Spectator {
        return Err(ApiError::forbidden(
            "SpectatorCannotRunWhatIf",
            "spectators cannot run counterfactual what-if simulations",
        ));
    }

    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;

    if entry.kind == SimulationKind::BatchFast {
        return Err(ApiError::conflict(
            "ArtifactsDisabledInFastBatch",
            "FastBatch simulations have no replay artifacts for what-if branching",
        ));
    }
    if entry.lifecycle == MatchLifecycleState::Aborted {
        return Err(ApiError::gone(
            "MatchAborted",
            entry.abort_reason.unwrap_or_else(|| "aborted".to_owned()),
        ));
    }
    if entry.lifecycle != MatchLifecycleState::Finished {
        return Err(ApiError::forbidden(
            "WhatIfForbiddenBeforeMatchEnd",
            "what-if branching is strictly locked until match completion",
        ));
    }

    let side = resolve_whatif_side(&claims, &entry, req.side)?;
    validate_whatif_request(&req)?;

    let effective_branch_tick = if req.branch_tick == 0 {
        1
    } else {
        req.branch_tick
    };
    let prepared_overrides = prepare_override_commands(
        &req.override_commands,
        side,
        req.branch_tick,
        effective_branch_tick,
    )?;

    let replay_uri = resolve_replay_uri(&entry)?;
    let replay_bytes = state
        .archive_store
        .read_artifact_async(&replay_uri)
        .await
        .map_err(|e| ApiError::internal(format!("read replay: {e}")))?;
    let hreplay = HReplayContainer::from_bytes(&replay_bytes)
        .map_err(|e| ApiError::internal(format!("decode replay: {e}")))?;

    let orig_final_tick = hreplay
        .manifest
        .verification
        .as_ref()
        .map_or(entry.last_tick, |v| v.final_tick);
    if req.branch_tick > orig_final_tick {
        return Err(ApiError::bad_request(
            "BranchTickOutOfRange",
            format!(
                "branch_tick {} exceeds match final_tick {}",
                req.branch_tick, orig_final_tick
            ),
        ));
    }

    if state.quotas.batch_pool.used() >= BATCH_POOL_HWM_BYTES {
        return Err(ApiError::too_many(
            "BatchPoolBackpressure",
            "batch quota pool reached high-water mark (176 MiB)",
            2,
        ));
    }

    let _permit = state
        .quotas
        .batch_semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| {
            ApiError::service_unavailable("BatchSemaphoreClosed", "shutting down", Some(1))
        })?;

    let runtime_reserve = usize::from(req.seed_variants) * WHATIF_VARIANT_RESERVE_BYTES;
    let runtime_guard = state
        .quotas
        .batch_pool
        .try_reserve(runtime_reserve)
        .ok_or_else(|| {
            ApiError::insufficient_storage(
                "ArtifactQuotaExhausted",
                "batch artifact quota exhausted for what-if execution",
            )
        })?;

    let mut persist_guard = if req.persist_counterfactual_replay {
        Some(
            state
                .quotas
                .batch_pool
                .try_reserve(WHATIF_PERSIST_RESERVE_BYTES)
                .ok_or_else(|| {
                    ApiError::insufficient_storage(
                        "ArtifactQuotaExhausted",
                        "batch artifact quota exhausted for counterfactual replay persistence",
                    )
                })?,
        )
    } else {
        None
    };

    let branch_tick = req.branch_tick;
    let seed_variants = req.seed_variants;
    let horizon_cutoff = req.horizon_ticks.map(|h| h.min(MAX_WHATIF_HORIZON_TICKS));
    let retain_side_history = req.retain_side_history_after_branch;
    let persist_replay = req.persist_counterfactual_replay;
    let archive_store = Arc::clone(&state.archive_store);
    let orig_sim_id = sim_id.clone();
    let owner_sub = claims.sub.clone();
    let base_entry = entry.clone();

    let blocking_out = tokio::task::spawn_blocking(
        move || -> Result<(WhatIfResponse, Option<(String, BatchResultRecord)>), ApiError> {
            let baseline = baseline_for_branch(
                &orig_sim_id,
                &archive_store,
                &base_entry,
                hreplay.manifest,
                branch_tick,
                horizon_cutoff,
            )?;
            let sim_id = orig_sim_id.as_str();

            let baseline_margin_from_side =
                margin_for_side(side, baseline.baseline_score[0], baseline.baseline_score[1]);
            let post_branch_cmds = &baseline.applied_commands[baseline.branch_cmd_split_idx..];

            let mut variant_outputs = Vec::with_capacity(usize::from(seed_variants));
            for v_idx in 0..seed_variants {
                let v_seed = if v_idx == 0 {
                    baseline.init_spec.seed
                } else {
                    derive_crn_seed(baseline.init_spec.seed, branch_tick, v_idx)
                };

                let phase_started = Instant::now();
                let out = execute_single_variant(
                    sim_id,
                    &baseline,
                    post_branch_cmds,
                    side,
                    v_idx,
                    v_seed,
                    horizon_cutoff,
                    retain_side_history,
                    &prepared_overrides,
                    persist_replay && v_idx == 0,
                )?;
                whatif_phase(sim_id, "variant_total", phase_started, u64::from(v_idx));
                variant_outputs.push(out);
            }

            let mut counterfactual_sim_id = None;
            let mut persisted_record = None;
            if persist_replay {
                if let Some(v0) = variant_outputs.first_mut() {
                    let cf_id = format!("whatif_{}", Uuid::new_v4().simple());
                    let phase_started = Instant::now();
                    let rec = persist_variant_zero_artifacts(
                        &cf_id,
                        &owner_sub,
                        &base_entry,
                        &baseline.init_spec,
                        v0,
                        &archive_store,
                    )?;
                    whatif_phase(sim_id, "persist_variant_zero", phase_started, 0);
                    counterfactual_sim_id = Some(cf_id.clone());
                    persisted_record = Some((cf_id, rec));
                }
            }

            let resp = build_whatif_response(
                orig_sim_id,
                branch_tick,
                side,
                seed_variants,
                baseline.baseline_score,
                baseline_margin_from_side,
                variant_outputs,
                counterfactual_sim_id,
            );
            Ok((resp, persisted_record))
        },
    )
    .await
    .map_err(|e| ApiError::internal(format!("whatif task panic: {e}")))??;

    let (resp, persisted_opt) = blocking_out;
    if let (Some((cf_id, rec)), Some(pg)) = (persisted_opt, persist_guard.take()) {
        crate::routes::retain_batch_result(&state, cf_id, rec, pg).await;
    }
    drop(runtime_guard);
    drop(_permit);

    Ok(Json(resp))
}

pub async fn analytics_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    Query(q): Query<AnalyticsQuery>,
    headers: HeaderMap,
) -> Result<Json<AnalyticsResponse>, ApiError> {
    let claims = state
        .auth
        .extract_from_headers_or_query(&headers, q.token.as_deref())?;
    check_sim_token_binding(&claims, &sim_id)?;

    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;

    if entry.kind == SimulationKind::BatchFast {
        return Err(ApiError::conflict(
            "ArtifactsDisabledInFastBatch",
            "FastBatch simulations do not retain frame or analytics artifacts",
        ));
    }
    if entry.lifecycle == MatchLifecycleState::Aborted {
        return Err(ApiError::gone(
            "MatchAborted",
            entry.abort_reason.unwrap_or_else(|| "aborted".to_owned()),
        ));
    }
    if claims.role == Role::Spectator {
        return Err(ApiError::forbidden(
            "AnalyticsForbiddenForSpectator",
            "spectators cannot access match tactical analytics",
        ));
    }

    if entry.lifecycle != MatchLifecycleState::Finished {
        let own_side = match claims.role {
            Role::Home => {
                if entry.kind == SimulationKind::Live
                    && entry.home_participant_id != "*"
                    && entry.home_participant_id != claims.sub
                {
                    return Err(ApiError::forbidden(
                        "NotHomeParticipant",
                        "caller is not bound as Home coach",
                    ));
                }
                CommandSide::Home
            }
            Role::Away => {
                if entry.kind == SimulationKind::Live
                    && entry.away_participant_id != "*"
                    && entry.away_participant_id != claims.sub
                {
                    return Err(ApiError::forbidden(
                        "NotAwayParticipant",
                        "caller is not bound as Away coach",
                    ));
                }
                CommandSide::Away
            }
            Role::ServiceAdmin => match q.side.as_deref() {
                Some("away") => CommandSide::Away,
                _ => CommandSide::Home,
            },
            Role::Spectator => unreachable!(),
        };

        let handle = state
            .live_handles
            .read()
            .await
            .get(&sim_id)
            .cloned()
            .ok_or_else(|| {
                ApiError::service_unavailable(
                    "ArchiveFinalizingInProgress",
                    "live match actor unavailable",
                    Some(1),
                )
            })?;
        let snap = handle.query_state().await?;
        let init_spec = Arc::clone(&handle.init_spec);
        let archive_store = Arc::clone(&state.archive_store);

        let summary = tokio::task::spawn_blocking(move || {
            let mut all_frames = Vec::new();
            for (_, _, c_path) in &snap.sealed_chunk_paths {
                if let Ok(bytes) = archive_store.read_artifact(c_path) {
                    if let Ok(dec) = decode_soa_zstd_archive_range(&bytes, 0, u32::MAX) {
                        all_frames.extend(dec.frames);
                    }
                }
            }
            all_frames.extend(snap.tail_frames);
            all_frames.sort_by_key(|f| f.tick);
            all_frames.dedup_by_key(|f| f.tick);
            let events: Vec<GameRecordEventV1> = snap.events.into_iter().map(|(e, _)| e).collect();
            project_match_analytics(
                &init_spec,
                &all_frames,
                None,
                &events,
                AnalyticsVisibility::PublicLiveOwnSide(own_side),
            )
        })
        .await
        .map_err(|e| ApiError::internal(format!("live analytics task panic: {e}")))?;

        return Ok(Json(AnalyticsResponse {
            sim_id,
            visibility: "public_live_own_side",
            side: Some(own_side),
            summary,
        }));
    }

    let replay_uri = resolve_replay_uri(&entry)?;
    let archive_store = Arc::clone(&state.archive_store);
    let summary =
        tokio::task::spawn_blocking(move || -> Result<MatchAnalyticsSummary, ApiError> {
            let replay_bytes = archive_store
                .read_artifact(&replay_uri)
                .map_err(|e| ApiError::internal(format!("read replay: {e}")))?;
            let hreplay = HReplayContainer::from_bytes(&replay_bytes)
                .map_err(|e| ApiError::internal(format!("decode replay: {e}")))?;
            let init_spec = hreplay.manifest.init_spec;

            if let Some(ref dbg_uri) = entry.published_debug_uri {
                if let Ok(raw_bytes) = archive_store.read_artifact(dbg_uri) {
                    if raw_bytes.len() >= 4 {
                        let decoded = if &raw_bytes[..4] == b"HRW1" {
                            let hdr = Hps1Header::from_init_spec(
                                &init_spec,
                                StreamVisibility::AuthoritativeFull,
                            );
                            decode_raw_stream(
                                &raw_bytes,
                                hdr.roster_count,
                                hdr.play_dict.len() as u16,
                                hdr.def_dict.len() as u16,
                            )
                        } else {
                            let hlen =
                                u32::from_le_bytes(raw_bytes[0..4].try_into().unwrap()) as usize;
                            if raw_bytes.len() >= 4 + hlen {
                                let hdr = Hps1Header::from_bytes(&raw_bytes[4..4 + hlen])
                                    .map_err(|e| ApiError::internal(format!("decode hps1: {e}")))?;
                                decode_raw_stream(
                                    &raw_bytes[4 + hlen..],
                                    hdr.roster_count,
                                    hdr.play_dict.len() as u16,
                                    hdr.def_dict.len() as u16,
                                )
                            } else {
                                return Err(ApiError::internal("corrupt debug bundle header"));
                            }
                        };
                        if let Ok((frames, dbg_opt, events)) = decoded {
                            return Ok(project_match_analytics(
                                &init_spec,
                                &frames,
                                dbg_opt.as_deref(),
                                &events,
                                AnalyticsVisibility::PostGameFull,
                            ));
                        }
                    }
                }
            }

            let art_uri = match &entry.archive_status {
                ArchiveStatus::ArchiveComplete {
                    published_artifact_uri,
                    ..
                } => Some(published_artifact_uri.clone()),
                _ => entry.published_artifact_uri.clone(),
            };
            if let Some(uri) = art_uri {
                let zstd_bytes = archive_store
                    .read_artifact(&uri)
                    .map_err(|e| ApiError::internal(format!("read frames archive: {e}")))?;
                let dec = decode_soa_zstd_archive(&zstd_bytes)
                    .map_err(|e| ApiError::internal(format!("decode frames archive: {e}")))?;
                return Ok(project_match_analytics(
                    &init_spec,
                    &dec.frames,
                    None,
                    &dec.events,
                    AnalyticsVisibility::PostGameFull,
                ));
            }

            Err(ApiError::service_unavailable(
                "ArchiveFinalizingInProgress",
                "post-game analytics artifacts finalizing",
                Some(1),
            ))
        })
        .await
        .map_err(|e| ApiError::internal(format!("postgame analytics task panic: {e}")))??;

    Ok(Json(AnalyticsResponse {
        sim_id,
        visibility: "post_game_full",
        side: None,
        summary,
    }))
}

fn check_sim_token_binding(claims: &Claims, sim_id: &str) -> Result<(), ApiError> {
    if let Some(ref bound_sim) = claims.sim_id {
        if bound_sim != sim_id {
            return Err(ApiError::forbidden(
                "SimTokenMismatch",
                "JWT sim_id does not match target match",
            ));
        }
    }
    Ok(())
}

fn resolve_whatif_side(
    claims: &Claims,
    entry: &SimulationDirectoryEntry,
    requested: Option<CommandSide>,
) -> Result<CommandSide, ApiError> {
    match claims.role {
        Role::Home => {
            if let Some(s) = requested {
                if s != CommandSide::Home {
                    return Err(ApiError::forbidden(
                        "SidePermissionDenied",
                        "Home role may only run what-if for Home side",
                    ));
                }
            }
            if entry.kind == SimulationKind::Live
                && entry.home_participant_id != "*"
                && entry.home_participant_id != claims.sub
            {
                return Err(ApiError::forbidden(
                    "NotHomeParticipant",
                    "caller is not bound as Home coach",
                ));
            }
            Ok(CommandSide::Home)
        }
        Role::Away => {
            if let Some(s) = requested {
                if s != CommandSide::Away {
                    return Err(ApiError::forbidden(
                        "SidePermissionDenied",
                        "Away role may only run what-if for Away side",
                    ));
                }
            }
            if entry.kind == SimulationKind::Live
                && entry.away_participant_id != "*"
                && entry.away_participant_id != claims.sub
            {
                return Err(ApiError::forbidden(
                    "NotAwayParticipant",
                    "caller is not bound as Away coach",
                ));
            }
            Ok(CommandSide::Away)
        }
        Role::ServiceAdmin => match requested {
            None | Some(CommandSide::Home) => Ok(CommandSide::Home),
            Some(CommandSide::Away) => Ok(CommandSide::Away),
            Some(CommandSide::System) => Err(ApiError::bad_request(
                "InvalidWhatIfSide",
                "what-if side must be home or away",
            )),
        },
        Role::Spectator => Err(ApiError::forbidden(
            "SpectatorCannotRunWhatIf",
            "spectators cannot run counterfactual what-if simulations",
        )),
    }
}

fn validate_whatif_request(req: &WhatIfRequest) -> Result<(), ApiError> {
    if !(1..=MAX_WHATIF_SEED_VARIANTS).contains(&req.seed_variants) {
        return Err(ApiError::bad_request(
            "InvalidSeedVariants",
            format!("seed_variants must be in 1..={MAX_WHATIF_SEED_VARIANTS}"),
        ));
    }
    if req.override_commands.len() > MAX_OVERRIDE_COMMANDS {
        return Err(ApiError::bad_request(
            "TooManyOverrideCommands",
            format!("override_commands cannot exceed {MAX_OVERRIDE_COMMANDS}"),
        ));
    }
    if let Some(h) = req.horizon_ticks {
        if h < req.branch_tick {
            return Err(ApiError::bad_request(
                "InvalidHorizonTicks",
                "horizon_ticks must be >= branch_tick",
            ));
        }
    }
    Ok(())
}

fn prepare_override_commands(
    specs: &[WhatIfCommandSpec],
    side: CommandSide,
    branch_tick: u32,
    effective_branch_tick: u32,
) -> Result<Vec<PreparedOverrideCommand>, ApiError> {
    let mut out = Vec::with_capacity(specs.len());
    for (index, spec) in specs.iter().enumerate() {
        if let Some(t) = spec.apply_at_tick {
            if t < branch_tick {
                return Err(ApiError::bad_request(
                    "CommandTickBeforeBranch",
                    format!(
                        "override command {index} apply_at_tick {t} is before branch_tick {branch_tick}"
                    ),
                ));
            }
        }
        let ext = ExternalCommandRequest {
            client_request_id: 0,
            apply_at_tick: spec.apply_at_tick,
            phase: spec.phase,
            command: spec.command.clone(),
        };
        let ingress = ext.into_ingress_command(side)?;
        let raw_tick = spec.apply_at_tick.unwrap_or(branch_tick);
        let scheduled_tick = if branch_tick == 0 && raw_tick == 0 {
            effective_branch_tick
        } else {
            raw_tick
        };
        out.push(PreparedOverrideCommand {
            index,
            side,
            scheduled_tick,
            phase: ingress.phase,
            raw_phase: spec.phase.unwrap_or(0),
            payload: ingress.payload,
        });
    }
    Ok(out)
}

fn resolve_replay_uri(entry: &SimulationDirectoryEntry) -> Result<String, ApiError> {
    let uri_opt = match &entry.archive_status {
        ArchiveStatus::ArchiveComplete {
            published_replay_uri,
            ..
        } => Some(published_replay_uri.clone()),
        ArchiveStatus::ArchiveFinishedPendingBackfill { replay_uri, .. }
        | ArchiveStatus::ArchiveFinalizingRetry { replay_uri, .. } => Some(replay_uri.clone()),
        ArchiveStatus::ArchiveFailed { reason } => {
            return Err(ApiError::service_unavailable(
                "ArchiveFailed",
                format!("replay failed: {reason}"),
                None,
            ));
        }
        _ => entry.published_replay_uri.clone(),
    };
    uri_opt.ok_or_else(|| {
        ApiError::service_unavailable(
            "ReplayFinalizingInProgress",
            "replay artifact finalizing",
            Some(1),
        )
    })
}

/// Baseline context for a branch: the published checkpoint index plus the archive
/// prefix when both are available, otherwise the full replay from tick 0.
fn baseline_for_branch(
    sim_id: &str,
    store: &ArchiveStore,
    entry: &SimulationDirectoryEntry,
    manifest: ReplayManifest,
    branch_tick: u32,
    horizon_cutoff: Option<u32>,
) -> Result<BaselineReplayOutput, ApiError> {
    if whatif_index_disabled() {
        return replay_fallback(sim_id, manifest, branch_tick, horizon_cutoff);
    }
    let Some(bundle) = decode_published_debug_bundle(store, entry, &manifest.init_spec) else {
        tracing::warn!(
            sim_id,
            "no decodable debug bundle; replaying the baseline from tick 0"
        );
        return replay_fallback(sim_id, manifest, branch_tick, horizon_cutoff);
    };
    let phase_started = Instant::now();
    match load_or_build_checkpoint_index(store, entry, &manifest, bundle.raw_stream_sha256) {
        Ok(index) => {
            whatif_phase(
                sim_id,
                "checkpoint_index",
                phase_started,
                index.snapshots.len() as u64,
            );
            let phase_started = Instant::now();
            whatif_phase(
                sim_id,
                "bundle_decode",
                phase_started,
                bundle.frames.len() as u64,
            );
            let phase_started = Instant::now();
            match baseline_from_checkpoint_index(
                &index,
                &manifest,
                bundle.frames,
                bundle.debug,
                bundle.events,
                branch_tick,
                horizon_cutoff,
            ) {
                Ok(baseline) => {
                    whatif_phase(sim_id, "baseline_from_index", phase_started, 1);
                    return Ok(baseline);
                }
                Err(e) => tracing::warn!(
                    sim_id,
                    error = ?e,
                    "checkpoint index path failed; replaying the baseline from tick 0"
                ),
            }
        }
        Err(e) => {
            tracing::warn!(sim_id, error = ?e, "no trusted checkpoint index; replaying the baseline from tick 0");
            return replay_fallback(sim_id, manifest, branch_tick, horizon_cutoff);
        }
    }
    replay_fallback(sim_id, manifest, branch_tick, horizon_cutoff)
}

fn replay_fallback(
    sim_id: &str,
    manifest: ReplayManifest,
    branch_tick: u32,
    horizon_cutoff: Option<u32>,
) -> Result<BaselineReplayOutput, ApiError> {
    let phase_started = Instant::now();
    let baseline = replay_baseline_from_tick_zero(manifest, branch_tick, horizon_cutoff)?;
    whatif_phase(
        sim_id,
        "baseline_replay_from_tick_zero",
        phase_started,
        baseline.base_sink.public_frames.len() as u64,
    );
    Ok(baseline)
}

/// `(frames, debug, events, raw HRW1 digest)` from one read of the published HDBG bundle.
struct DecodedWhatIfDebugBundle {
    frames: Vec<PublicFrameV1>,
    debug: Vec<DebugOverlayFrameV1>,
    events: Vec<GameRecordEventV1>,
    raw_stream_sha256: [u8; 32],
}

fn decode_published_debug_bundle(
    store: &ArchiveStore,
    entry: &SimulationDirectoryEntry,
    init_spec: &MatchInitSpecV2,
) -> Option<DecodedWhatIfDebugBundle> {
    let dbg_uri = entry.published_debug_uri.as_deref()?;
    let raw = store.read_artifact(dbg_uri).ok()?;
    let expected = Hps1Header::from_init_spec(init_spec, StreamVisibility::AuthoritativeFull);
    let (frames, debug, events) = decode_whatif_raw_bundle(&raw, &expected)?;
    let raw_stream = raw_whatif_payload(&raw)?;
    Some(DecodedWhatIfDebugBundle {
        frames,
        debug: debug?,
        events,
        raw_stream_sha256: hoops_core::sha256_bytes(raw_stream),
    })
}

fn raw_whatif_payload(raw: &[u8]) -> Option<&[u8]> {
    if raw.starts_with(b"HRW1") {
        return Some(raw);
    }
    let hlen = u32::from_le_bytes(raw.get(..4)?.try_into().ok()?) as usize;
    raw.get(4usize.checked_add(hlen)?..)
}

fn decode_whatif_raw_bundle(
    raw: &[u8],
    expected: &Hps1Header,
) -> Option<hoops_output::DecodedRawStream> {
    let payload = if raw.starts_with(b"HRW1") {
        raw
    } else {
        let hlen = u32::from_le_bytes(raw.get(..4)?.try_into().ok()?) as usize;
        let end = 4usize.checked_add(hlen)?;
        if Hps1Header::from_bytes(raw.get(4..end)?).ok()? != *expected {
            return None;
        }
        raw.get(end..)?
    };
    decode_raw_stream(
        payload,
        expected.roster_count,
        expected.play_dict.len() as u16,
        expected.def_dict.len() as u16,
    )
    .ok()
}

/// Baseline from the checkpoint index: restore the nearest anchor, catch up at most one
/// interval with the recorded commands, and take frames, debug frames, events, hash
/// records and scores from the published archive instead of replaying the prefix.
#[allow(clippy::too_many_arguments)]
fn baseline_from_checkpoint_index(
    index: &CheckpointIndex,
    manifest: &ReplayManifest,
    mut frames: Vec<PublicFrameV1>,
    mut debug: Vec<DebugOverlayFrameV1>,
    mut events: Vec<GameRecordEventV1>,
    branch_tick: u32,
    horizon_cutoff: Option<u32>,
) -> Result<BaselineReplayOutput, ApiError> {
    let init_spec = &manifest.init_spec;
    let cmds = &manifest.applied_commands;
    let effective_branch = branch_tick.max(1);
    let horizon_tick = horizon_cutoff.unwrap_or(u32::MAX);
    let internal = |msg: &str| ApiError::internal(msg);

    if frames.len() != index.frame_count as usize
        || debug.len() != frames.len()
        || frames
            .iter()
            .zip(&debug)
            .enumerate()
            .any(|(tick, (p, d))| p.tick as usize != tick || d.tick != p.tick)
    {
        return Err(internal("archive frame range disagrees with the index"));
    }
    let n = frames.partition_point(|f| f.tick <= horizon_tick);
    let m = debug.partition_point(|d| d.tick <= horizon_tick);
    let k = events.partition_point(|e| e.tick <= horizon_tick);
    frames.truncate(n);
    debug.truncate(m);
    events.truncate(k);
    if frames.last().is_none_or(|f| f.tick + 1 < effective_branch) {
        return Err(internal("archive ends before the branch tick"));
    }

    let (eng, _ci) = restore_engine_at_tick(manifest, index, effective_branch)?;
    let branch_snapshot = Box::new(eng.capture_checkpoint_snapshot());
    let branch_prefix_frames = frames.partition_point(|f| f.tick < effective_branch);
    let branch_prefix_debug = debug.partition_point(|d| d.tick < effective_branch);
    let branch_prefix_events = events.partition_point(|e| e.tick < effective_branch);
    let branch_prefix_hashes = index
        .hash_records
        .partition_point(|r| r.0 < effective_branch);
    let branch_cmd_split_idx = cmds.partition_point(|c| c.resolved_tick < effective_branch);

    let baseline_analytics = project_match_analytics(
        init_spec,
        &frames,
        Some(&debug),
        &events,
        AnalyticsVisibility::PostGameFull,
    );
    Ok(BaselineReplayOutput {
        init_spec: init_spec.clone(),
        applied_commands: cmds.clone(),
        base_sink: VecSimSink {
            public_frames: frames,
            debug_frames: debug,
            events,
            hashes: index.hash_records.clone(),
            ..VecSimSink::default()
        },
        branch_snapshot,
        branch_prefix_frames,
        branch_prefix_debug,
        branch_prefix_events,
        branch_prefix_hashes,
        branch_cmd_split_idx,
        baseline_score: index.score_after(horizon_tick),
        baseline_analytics,
    })
}

fn replay_baseline_from_tick_zero(
    manifest: ReplayManifest,
    branch_tick: u32,
    horizon_cutoff: Option<u32>,
) -> Result<BaselineReplayOutput, ApiError> {
    let init_spec = manifest.init_spec;
    let applied_commands = manifest.applied_commands;
    let mut base_sink = VecSimSink::default();
    let mut eng = Box::new(
        SimulationEngine::new(&init_spec, &mut base_sink)
            .map_err(|e| ApiError::internal(format!("baseline engine init: {e:?}")))?,
    );

    let mut ci = 0usize;
    let mut branch_snapshot: Option<Box<EngineCheckpointSnapshotV2>> = None;
    let mut branch_prefix_frames = 0usize;
    let mut branch_prefix_debug = 0usize;
    let mut branch_prefix_events = 0usize;
    let mut branch_prefix_hashes = 0usize;
    let mut branch_cmd_split_idx = 0usize;

    if branch_tick == 0 {
        branch_snapshot = Some(Box::new(eng.capture_checkpoint_snapshot()));
        branch_prefix_frames = base_sink.public_frames.len();
        branch_prefix_debug = base_sink.debug_frames.len();
        branch_prefix_events = base_sink.events.len();
        branch_prefix_hashes = base_sink.hashes.len();
        branch_cmd_split_idx = 0;
    }

    let mut guard = 0usize;
    while !matches!(eng.state.cursor, EngineCursor::GameFinished) && guard < 220_000 {
        if branch_snapshot.is_none() && eng.state.sim_tick >= branch_tick {
            branch_snapshot = Some(Box::new(eng.capture_checkpoint_snapshot()));
            branch_prefix_frames = base_sink.public_frames.len();
            branch_prefix_debug = base_sink.debug_frames.len();
            branch_prefix_events = base_sink.events.len();
            branch_prefix_hashes = base_sink.hashes.len();
            branch_cmd_split_idx = ci;
        }
        if let Some(h) = horizon_cutoff {
            if eng.state.sim_tick > h && branch_snapshot.is_some() {
                break;
            }
        }
        guard += 1;

        while ci < applied_commands.len()
            && applied_commands[ci].resolved_tick == eng.state.sim_tick
            && applied_commands[ci].resolved_phase == CommandPhase::PreTick
        {
            eng.replay_anchored_command(applied_commands[ci], &mut base_sink)
                .map_err(|e| ApiError::internal(format!("replay baseline pretick cmd: {e:?}")))?;
            ci += 1;
        }
        let mut st = eng.step(&mut base_sink);
        while let StepStatus::AwaitingPostWhistle { .. } = st {
            while ci < applied_commands.len()
                && applied_commands[ci].resolved_tick == eng.state.sim_tick
                && applied_commands[ci].resolved_phase == CommandPhase::PostWhistle
            {
                eng.replay_anchored_command(applied_commands[ci], &mut base_sink)
                    .map_err(|e| {
                        ApiError::internal(format!("replay baseline postwhistle cmd: {e:?}"))
                    })?;
                ci += 1;
            }
            st = eng.step(&mut base_sink);
        }
        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }

    let branch_snapshot = branch_snapshot.unwrap_or_else(|| {
        branch_prefix_frames = base_sink.public_frames.len();
        branch_prefix_debug = base_sink.debug_frames.len();
        branch_prefix_events = base_sink.events.len();
        branch_prefix_hashes = base_sink.hashes.len();
        branch_cmd_split_idx = ci;
        Box::new(eng.capture_checkpoint_snapshot())
    });

    let baseline_score = extract_engine_scores(&eng);
    let baseline_analytics = project_match_analytics(
        &init_spec,
        &base_sink.public_frames,
        Some(&base_sink.debug_frames),
        &base_sink.events,
        AnalyticsVisibility::PostGameFull,
    );

    Ok(BaselineReplayOutput {
        init_spec,
        applied_commands,
        base_sink,
        branch_snapshot,
        branch_prefix_frames,
        branch_prefix_debug,
        branch_prefix_events,
        branch_prefix_hashes,
        branch_cmd_split_idx,
        baseline_score,
        baseline_analytics,
    })
}

#[allow(clippy::too_many_arguments)]
fn execute_single_variant(
    sim_id: &str,
    baseline: &BaselineReplayOutput,
    post_branch_cmds: &[AnchoredCommand],
    side: CommandSide,
    variant_index: u8,
    variant_seed: u64,
    horizon_cutoff: Option<u32>,
    retain_side_history: bool,
    prepared_overrides: &[PreparedOverrideCommand],
    keep_artifacts: bool,
) -> Result<VariantRunOutput, ApiError> {
    let mut variant_spec = baseline.init_spec.clone();
    variant_spec.seed = variant_seed;
    if !keep_artifacts {
        variant_spec.state_hash_mode = hoops_core::StateHashMode::Disabled;
    }

    let (paired_baseline_score, paired_baseline_analytics) = if variant_index == 0 {
        (baseline.baseline_score, None)
    } else {
        let paired_hist: Vec<AnchoredCommand> = post_branch_cmds
            .iter()
            .filter(|c| matches!(c.payload, CommandPayload::Player(_)))
            .copied()
            .collect();
        let phase_started = Instant::now();
        let paired_res = run_from_branch_checkpoint(
            &variant_spec,
            baseline.branch_snapshot.clone(),
            &paired_hist,
            &[],
            horizon_cutoff,
        )?;
        whatif_phase(
            sim_id,
            "paired_run",
            phase_started,
            paired_res.sink.public_frames.len() as u64,
        );
        let phase_started = Instant::now();
        let (pf, df, ev) = stitch_prefix_and_suffix(baseline, &paired_res.sink);
        let analytics = project_match_analytics(
            &variant_spec,
            &pf,
            Some(&df),
            &ev,
            AnalyticsVisibility::PostGameFull,
        );
        whatif_phase(sim_id, "paired_analytics", phase_started, pf.len() as u64);
        (
            [paired_res.score_home, paired_res.score_away],
            Some(analytics),
        )
    };
    let phase_started = Instant::now();

    let cf_hist: Vec<AnchoredCommand> = post_branch_cmds
        .iter()
        .filter(|c| {
            matches!(c.payload, CommandPayload::Player(_))
                && (retain_side_history || c.side == side.opponent())
        })
        .copied()
        .collect();

    let cf_res = run_from_branch_checkpoint(
        &variant_spec,
        baseline.branch_snapshot.clone(),
        &cf_hist,
        prepared_overrides,
        horizon_cutoff,
    )?;

    whatif_phase(
        sim_id,
        "cf_run",
        phase_started,
        cf_res.sink.public_frames.len() as u64,
    );
    let phase_started = Instant::now();
    let (full_frames, full_debug, full_events) = stitch_prefix_and_suffix(baseline, &cf_res.sink);
    let cf_analytics = project_match_analytics(
        &variant_spec,
        &full_frames,
        Some(&full_debug),
        &full_events,
        AnalyticsVisibility::PostGameFull,
    );
    whatif_phase(
        sim_id,
        "cf_analytics",
        phase_started,
        full_frames.len() as u64,
    );

    let baseline_ref = paired_baseline_analytics
        .as_ref()
        .unwrap_or(&baseline.baseline_analytics);
    let causal_delta = compute_whatif_causal_delta(side, baseline_ref, &cf_analytics);

    let (
        persisted_frames,
        persisted_debug_frames,
        persisted_events,
        persisted_hashes,
        persisted_commands,
    ) = if keep_artifacts {
        let mut hashes = baseline.base_sink.hashes[..baseline.branch_prefix_hashes].to_vec();
        hashes.extend_from_slice(&cf_res.sink.hashes);
        let mut cmds = baseline.applied_commands[..baseline.branch_cmd_split_idx].to_vec();
        cmds.extend_from_slice(&cf_res.applied_commands);
        (
            Some(full_frames),
            Some(full_debug),
            Some(full_events),
            Some(hashes),
            Some(cmds),
        )
    } else {
        (None, None, None, None, None)
    };

    Ok(VariantRunOutput {
        variant_index,
        seed: variant_seed,
        final_tick: cf_res.final_tick,
        final_state_hash: cf_res.final_state_hash,
        final_rolling_hash: cf_res.final_rolling_hash,
        cursor_finished: cf_res.cursor_finished,
        score_home: cf_res.score_home,
        score_away: cf_res.score_away,
        margin_from_side: margin_for_side(side, cf_res.score_home, cf_res.score_away),
        baseline_paired_score: paired_baseline_score,
        baseline_paired_margin_from_side: margin_for_side(
            side,
            paired_baseline_score[0],
            paired_baseline_score[1],
        ),
        causal_delta,
        command_outcomes: cf_res.command_outcomes,
        persisted_frames,
        persisted_debug_frames,
        persisted_events,
        persisted_hashes,
        persisted_commands,
    })
}

fn stitch_prefix_and_suffix(
    baseline: &BaselineReplayOutput,
    suffix: &VecSimSink,
) -> (
    Vec<PublicFrameV1>,
    Vec<DebugOverlayFrameV1>,
    Vec<GameRecordEventV1>,
) {
    let mut full_frames =
        Vec::with_capacity(baseline.branch_prefix_frames + suffix.public_frames.len());
    full_frames
        .extend_from_slice(&baseline.base_sink.public_frames[..baseline.branch_prefix_frames]);
    full_frames.extend_from_slice(&suffix.public_frames);

    let mut full_debug =
        Vec::with_capacity(baseline.branch_prefix_debug + suffix.debug_frames.len());
    full_debug.extend_from_slice(&baseline.base_sink.debug_frames[..baseline.branch_prefix_debug]);
    full_debug.extend_from_slice(&suffix.debug_frames);

    let mut full_events = Vec::with_capacity(baseline.branch_prefix_events + suffix.events.len());
    full_events.extend_from_slice(&baseline.base_sink.events[..baseline.branch_prefix_events]);
    full_events.extend_from_slice(&suffix.events);

    (full_frames, full_debug, full_events)
}

fn run_from_branch_checkpoint(
    spec: &MatchInitSpecV2,
    snapshot: Box<EngineCheckpointSnapshotV2>,
    historical_cmds: &[AnchoredCommand],
    overrides: &[PreparedOverrideCommand],
    horizon_cutoff: Option<u32>,
) -> Result<SimulationRunResult, ApiError> {
    let mut sink = VecSimSink::default();
    let mut eng = Box::new(
        SimulationEngine::from_checkpoint_snapshot(spec, *snapshot, &mut sink)
            .map_err(|e| ApiError::internal(format!("branch checkpoint init: {e:?}")))?,
    );

    let mut next_client_req_id = [
        eng.state.highest_client_request_id[0].saturating_add(1),
        eng.state.highest_client_request_id[1].saturating_add(1),
    ];
    let mut applied_commands = Vec::new();
    let mut hist_idx = 0usize;
    let mut override_outcomes: Vec<Option<WhatIfCommandOutcome>> = vec![None; overrides.len()];

    let max_steps = MAX_WHATIF_HORIZON_TICKS as usize;
    let mut steps = 0usize;
    let cutoff = horizon_cutoff.unwrap_or(MAX_WHATIF_HORIZON_TICKS);

    while !matches!(eng.state.cursor, EngineCursor::GameFinished) && steps < max_steps {
        if horizon_cutoff.is_some() && eng.state.sim_tick > cutoff {
            break;
        }
        steps += 1;
        let cur_tick = eng.state.sim_tick;

        while hist_idx < historical_cmds.len() && historical_cmds[hist_idx].resolved_tick < cur_tick
        {
            hist_idx += 1;
        }
        while hist_idx < historical_cmds.len()
            && historical_cmds[hist_idx].resolved_tick == cur_tick
            && historical_cmds[hist_idx].resolved_phase == CommandPhase::PreTick
        {
            try_enqueue_historical_cmd(
                &mut eng,
                historical_cmds[hist_idx],
                &mut next_client_req_id,
                &mut sink,
                &mut applied_commands,
            );
            hist_idx += 1;
        }

        for ov in overrides {
            if ov.scheduled_tick == cur_tick
                && ov.phase == CommandPhase::PreTick
                && override_outcomes[ov.index].is_none()
            {
                let outcome = enqueue_override_cmd(
                    &mut eng,
                    ov,
                    &mut next_client_req_id,
                    &mut sink,
                    &mut applied_commands,
                );
                override_outcomes[ov.index] = Some(outcome);
            }
        }

        let mut st = eng.step(&mut sink);
        while let StepStatus::AwaitingPostWhistle {
            ruling_id,
            window_state,
            ..
        } = st
        {
            while hist_idx < historical_cmds.len()
                && historical_cmds[hist_idx].resolved_tick == eng.state.sim_tick
                && historical_cmds[hist_idx].resolved_phase == CommandPhase::PostWhistle
            {
                try_enqueue_historical_cmd(
                    &mut eng,
                    historical_cmds[hist_idx],
                    &mut next_client_req_id,
                    &mut sink,
                    &mut applied_commands,
                );
                hist_idx += 1;
            }

            for ov in overrides {
                if ov.scheduled_tick == eng.state.sim_tick
                    && ov.phase == CommandPhase::PostWhistle
                    && override_outcomes[ov.index].is_none()
                {
                    let outcome = enqueue_override_cmd(
                        &mut eng,
                        ov,
                        &mut next_client_req_id,
                        &mut sink,
                        &mut applied_commands,
                    );
                    override_outcomes[ov.index] = Some(outcome);
                }
            }

            if let Some(ruling) = eng.state.active_pending_ruling.as_ref() {
                let sys_payload = match window_state {
                    ChallengeWindowState::PendingRefereeGrant { .. } => {
                        SystemCommand::ConfirmChallengeGrant {
                            ruling_id,
                            request_seq: ruling.request_seq,
                        }
                    }
                    _ => SystemCommand::CloseChallengeWindow {
                        ruling_id,
                        window_epoch: ruling.window_epoch,
                    },
                };
                let cmd = IngressCommand {
                    client_request_id: eng.state.next_ingress_seq,
                    apply_at_tick: None,
                    phase: CommandPhase::PostWhistle,
                    side: CommandSide::System,
                    payload: CommandPayload::System(sys_payload),
                };
                if let Ok(anchored) = eng.enqueue_command(cmd, &mut sink) {
                    applied_commands.push(anchored);
                }
            }
            st = eng.step(&mut sink);
        }

        if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
            break;
        }
    }

    let command_outcomes: Vec<WhatIfCommandOutcome> = overrides
        .iter()
        .map(|ov| {
            override_outcomes[ov.index].clone().unwrap_or_else(|| {
                let reason = if ov.phase == CommandPhase::PostWhistle
                    && eng.state.sim_tick > ov.scheduled_tick
                {
                    "InvalidPhase".to_owned()
                } else {
                    "MatchEndedOrHorizonReached".to_owned()
                };
                WhatIfCommandOutcome {
                    index: ov.index,
                    apply_at_tick: ov.scheduled_tick,
                    phase: ov.raw_phase,
                    accepted: false,
                    rejected_reason: Some(reason),
                    anchored_tick: None,
                    ingress_seq: None,
                }
            })
        })
        .collect();

    let [score_home, score_away] = extract_engine_scores(&eng);
    let final_tick = sink
        .public_frames
        .last()
        .map_or(eng.state.sim_tick, |f| f.tick);
    let (final_state_hash, _, final_rolling_hash) = eng.last_hashes;
    let cursor_finished = matches!(eng.state.cursor, EngineCursor::GameFinished);

    Ok(SimulationRunResult {
        sink,
        applied_commands,
        score_home,
        score_away,
        final_tick,
        final_state_hash,
        final_rolling_hash,
        cursor_finished,
        command_outcomes,
    })
}

fn try_enqueue_historical_cmd(
    eng: &mut SimulationEngine,
    orig: AnchoredCommand,
    next_client_req_id: &mut [u64; 2],
    sink: &mut VecSimSink,
    applied_commands: &mut Vec<AnchoredCommand>,
) {
    let Some(team_idx) = orig.side.team_index() else {
        return;
    };
    let cid = next_client_req_id[team_idx];
    next_client_req_id[team_idx] = next_client_req_id[team_idx].saturating_add(1);
    let ingress = IngressCommand {
        client_request_id: cid,
        apply_at_tick: None,
        phase: orig.resolved_phase,
        side: orig.side,
        payload: orig.payload,
    };
    if let Ok(anchored) = eng.enqueue_command(ingress, sink) {
        applied_commands.push(anchored);
    }
}

fn enqueue_override_cmd(
    eng: &mut SimulationEngine,
    ov: &PreparedOverrideCommand,
    next_client_req_id: &mut [u64; 2],
    sink: &mut VecSimSink,
    applied_commands: &mut Vec<AnchoredCommand>,
) -> WhatIfCommandOutcome {
    let team = ov.side.team_index().unwrap();
    let client_request_id = next_client_req_id[team];
    next_client_req_id[team] = client_request_id.saturating_add(1);
    let mut outcome = WhatIfCommandOutcome {
        index: ov.index,
        apply_at_tick: ov.scheduled_tick,
        phase: ov.raw_phase,
        accepted: false,
        rejected_reason: None,
        anchored_tick: None,
        ingress_seq: None,
    };
    match eng.enqueue_command(
        IngressCommand {
            client_request_id,
            apply_at_tick: None,
            phase: ov.phase,
            side: ov.side,
            payload: ov.payload,
        },
        sink,
    ) {
        Ok(anchored) => {
            applied_commands.push(anchored);
            outcome.accepted = true;
            outcome.anchored_tick = Some(anchored.resolved_tick);
            outcome.ingress_seq = Some(anchored.ingress_seq);
        }
        Err(error) => outcome.rejected_reason = Some(format!("{error:?}")),
    }
    outcome
}

fn extract_engine_scores(engine: &SimulationEngine) -> [u16; 2] {
    engine
        .state
        .team_states
        .each_ref()
        .map(|team| team.score_on_court)
}

fn margin_for_side(side: CommandSide, home: u16, away: u16) -> i16 {
    let margin = if side == CommandSide::Away {
        i32::from(away) - i32::from(home)
    } else {
        i32::from(home) - i32::from(away)
    };
    margin.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
}

fn derive_crn_seed(seed: u64, branch_tick: u32, variant_index: u8) -> u64 {
    let mut bytes = [0; 13];
    bytes[..8].copy_from_slice(&seed.to_le_bytes());
    bytes[8..12].copy_from_slice(&branch_tick.to_le_bytes());
    bytes[12] = variant_index;
    u64::from_le_bytes(sha256_bytes(&bytes)[..8].try_into().unwrap())
}

#[allow(clippy::too_many_arguments)]
fn build_whatif_response(
    sim_id: String,
    branch_tick: u32,
    side: CommandSide,
    seed_variants: u8,
    baseline_score: [u16; 2],
    baseline_margin_from_side: i16,
    outputs: Vec<VariantRunOutput>,
    counterfactual_sim_id: Option<String>,
) -> WhatIfResponse {
    let primary_causal_delta = outputs[0].causal_delta.clone();
    let command_outcomes = outputs[0].command_outcomes.clone();
    let n = f64::from(seed_variants);
    let mut margins: Vec<_> = outputs
        .iter()
        .map(|o| f64::from(o.margin_from_side))
        .collect();
    let whatif_mean_margin_from_side = margins.iter().sum::<f64>() / n;
    let mut bootstrap_means = [0.0; 512];
    let bootstrap_seed = outputs[0].seed;
    for (sample, mean) in bootstrap_means.iter_mut().enumerate() {
        for draw in 0..seed_variants {
            let seed = derive_crn_seed(bootstrap_seed, sample as u32, draw);
            *mean += margins[(seed % u64::from(seed_variants)) as usize] / n;
        }
    }
    bootstrap_means.sort_unstable_by(f64::total_cmp);
    let margin_ci95 = [bootstrap_means[12], bootstrap_means[499]];
    let whatif_win_rate = margins.drain(..).filter(|&margin| margin > 0.0).count() as f64 / n;
    let mut causal_delta = WhatIfCausalDelta::default();
    let variants = outputs
        .into_iter()
        .map(|o| {
            let d = &o.causal_delta;
            causal_delta.delta_margin_from_side += d.delta_margin_from_side / n;
            causal_delta.delta_ortg += d.delta_ortg / n;
            causal_delta.delta_drtg += d.delta_drtg / n;
            causal_delta.delta_efg_pct += d.delta_efg_pct / n;
            causal_delta.delta_tpa_share += d.delta_tpa_share / n;
            causal_delta.delta_tov_pct += d.delta_tov_pct / n;
            causal_delta.delta_orb_pct += d.delta_orb_pct / n;
            causal_delta.delta_crowding_ratio += d.delta_crowding_ratio / n;
            WhatIfVariantSummary {
                variant_index: o.variant_index,
                seed: o.seed,
                final_tick: o.final_tick,
                score_home: o.score_home,
                score_away: o.score_away,
                margin_from_side: o.margin_from_side,
                baseline_paired_score: o.baseline_paired_score,
                baseline_paired_margin_from_side: o.baseline_paired_margin_from_side,
                won: o.margin_from_side > 0,
                causal_delta: o.causal_delta,
            }
        })
        .collect();
    let baseline_won = f64::from(u8::from(baseline_margin_from_side > 0));
    let delta_net_rtg = causal_delta.delta_ortg - causal_delta.delta_drtg;
    let delta_win_probability = whatif_win_rate - baseline_won;
    WhatIfResponse {
        sim_id,
        branch_tick,
        side,
        seed_variants,
        baseline_score,
        baseline_margin_from_side,
        whatif_mean_margin_from_side,
        margin_ci95,
        whatif_win_rate,
        delta_net_rtg,
        delta_win_probability,
        causal_delta,
        primary_causal_delta,
        command_outcomes,
        variants,
        counterfactual_sim_id,
    }
}

fn persist_variant_zero_artifacts(
    sim_id: &str,
    owner_sub: &str,
    original: &SimulationDirectoryEntry,
    init_spec: &MatchInitSpecV2,
    variant: &mut VariantRunOutput,
    store: &ArchiveStore,
) -> Result<BatchResultRecord, ApiError> {
    if !variant.cursor_finished {
        return Err(ApiError::bad_request(
            "CounterfactualNotFinished",
            "replay persistence requires a completed simulation",
        ));
    }
    let frames = variant.persisted_frames.take().unwrap();
    let debug = variant.persisted_debug_frames.take().unwrap();
    let events = variant.persisted_events.take().unwrap();
    let mut boxscore = LiveBoxScoreState::from_init_spec(init_spec);
    let mut event_idx = 0;
    for frame in &frames {
        boxscore.on_frame(frame);
        while event_idx < events.len() && events[event_idx].tick <= frame.tick {
            boxscore.apply_event(&events[event_idx]);
            event_idx += 1;
        }
    }
    let final_frame = frames
        .last()
        .ok_or_else(|| ApiError::internal("empty counterfactual projection"))?;
    let header_pub = Hps1Header::from_init_spec(init_spec, StreamVisibility::PublicOnly);
    let header_auth = Hps1Header::from_init_spec(init_spec, StreamVisibility::AuthoritativeFull);
    let archive = encode_soa_zstd_archive(&header_pub, &frames, &events, 3)
        .map_err(|e| ApiError::internal(format!("encode counterfactual archive: {e}")))?;
    let debug_bundle = decode_raw_bundle_for_browser(&header_auth, &frames, Some(&debug), &events);
    let replay = HReplayContainer {
        manifest: ReplayManifest {
            init_spec: init_spec.clone(),
            applied_commands: variant.persisted_commands.take().unwrap(),
            verification: Some(ReplayVerificationV1 {
                state_hash_checkpoints: variant
                    .persisted_hashes
                    .take()
                    .unwrap()
                    .into_iter()
                    .filter(|row| row.0 % 100 == 0)
                    .map(|row| (row.0, row.1))
                    .collect(),
                final_tick: variant.final_tick,
                final_state_hash: variant.final_state_hash,
            }),
        },
        hash_trace: None,
    }
    .to_bytes();
    if replay.len() > hoops_output::MAX_HREPLAY_MANIFEST_BYTES {
        return Err(ApiError::insufficient_storage(
            "ReplayTooLarge",
            "counterfactual replay exceeds 2 MiB",
        ));
    }
    let archive_uri = format!("{sim_id}/epoch_1_gen_0.hframes.zst");
    let replay_uri = format!("{sim_id}/epoch_1.hreplay");
    let debug_uri = format!("{sim_id}/epoch_1_gen_0.hdbg.bundle");
    for (uri, bytes) in [
        (&archive_uri, &archive),
        (&replay_uri, &replay),
        (&debug_uri, &debug_bundle),
    ] {
        store
            .write_atomic_artifact(uri, bytes)
            .map_err(|e| ApiError::insufficient_storage("ArtifactWriteFailed", e.to_string()))?;
    }
    let mut pbp_context = PbpZhContext::default();
    let events = events
        .into_iter()
        .map(|event| {
            let narration = pbp_context.render(&header_pub, &event);
            (event, narration)
        })
        .collect();
    store
        .insert_published_entry(SimulationDirectoryEntry {
            sim_id: sim_id.to_owned(),
            kind: SimulationKind::BatchFullTrace,
            owner_user_id: owner_sub.to_owned(),
            home_participant_id: owner_sub.to_owned(),
            away_participant_id: owner_sub.to_owned(),
            rule_id: original.rule_id.clone(),
            home_team_id: original.home_team_id.clone(),
            away_team_id: original.away_team_id.clone(),
            pace_multiplier: 1,
            playback_paused: false,
            lease_epoch: 1,
            owner_node_id: original.owner_node_id.clone(),
            lifecycle: MatchLifecycleState::Finished,
            abort_reason: None,
            archive_status: ArchiveStatus::ArchiveComplete {
                published_artifact_uri: archive_uri.clone(),
                published_replay_uri: replay_uri.clone(),
            },
            published_artifact_uri: Some(archive_uri),
            published_replay_uri: Some(replay_uri),
            published_debug_uri: Some(debug_uri),
            score_home: final_frame.score_home,
            score_away: final_frame.score_away,
            quarter: final_frame.quarter,
            game_clock_ds: final_frame.game_clock_ds,
            game_phase: final_frame.game_phase,
            last_tick: final_frame.tick,
            created_wall_ms: now_wall_ms(),
        })
        .map_err(|e| {
            ApiError::service_unavailable(
                "ArchivePublicationFailed",
                format!("publish counterfactual: {e}"),
                None,
            )
        })?;
    Ok(BatchResultRecord {
        sim_id: sim_id.to_owned(),
        mode: BatchMode::FullTrace,
        header_pub: Some(header_pub),
        header_auth: Some(header_auth),
        boxscore,
        events,
        chain_events: Vec::new(),
        final_rolling_hash: hex::encode(variant.final_rolling_hash),
        total_ticks: frames.len() as u32,
        _quota_guard_bytes: WHATIF_PERSIST_RESERVE_BYTES,
    })
}

pub const MAX_DIAGNOSE_WINDOW_TICKS: u32 = 60;

#[derive(Debug, Clone, Deserialize)]
pub struct DiagnoseQuery {
    pub tick: u32,
    pub slot: u8,
    #[serde(default)]
    pub window: Option<u32>,
    #[serde(default)]
    pub token: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseStage1Perception {
    pub ball_holder_slot: u8,
    pub ball_holder_roster_idx: u8,
    pub ball_pos_m: [f64; 2],
    pub player_pos_m: [f64; 2],
    pub speed_m_s: f64,
    pub yaw_rad: f64,
    pub dist_to_rim_m: f64,
    pub openness_m: f64,
    pub nearest_def_roster_idx: u8,
    pub nearest_def_dist_m: f64,
    pub second_def_dist_m: f64,
    pub shot_clock_ds: Option<u16>,
    pub game_clock_ds: u16,
    pub quarter: u8,
    pub rim_corridor_protectors: u8,
    pub paint_rim_protectors: u8,
    pub nearest_rim_protector_dist_m: Option<f64>,
    pub defender_hip_lag_rad: f64,
    pub pre_catch_scanned: bool,
    pub drive_delta_t_ms: i16,
    pub contest_at_release_cm: u16,
    pub shot_window_clear: bool,
    pub defender_closeout_overshoot: bool,
    pub advantage_pass_target_open_cm: u16,
    pub extra_pass_window: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseStage2Situation {
    pub role: String,
    pub shell_role: Option<String>,
    pub play_concept: String,
    pub active_play_id: String,
    pub play_phase_idx: u8,
    pub play_status: String,
    pub observed_pnr_coverage: String,
    pub pnr_screen_angle_quality: f64,
    pub pnr_roller_advantage_cm: i16,
    pub help_pull_count: u8,
    pub clutch_hierarchy_active: bool,
    pub in_backcourt_phase: bool,
    pub on_ball_advantage: f32,
    pub rim_protection_index: f32,
    pub help_rotation_gap: f32,
    pub clock_urgency: f32,
    pub def_set_index: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseStage3Affordances {
    pub mode: String,
    pub legal_count: usize,
    pub top_candidates: Vec<DiagnosticCandidateScore>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseStage4Decision {
    pub chosen_action: Option<String>,
    pub window_state: String,
    pub source: String,
    pub active_intent: String,
    pub cooldown_remaining_ticks: u32,
    pub cadence_ticks: u8,
    pub next_eval_tick: u32,
    pub commit_ticks: u16,
    pub elapsed_ticks: u16,
    pub feet_set_ticks: u16,
    pub action_state: String,
    pub hold_active: bool,
    pub switch_iso_active: bool,
    pub transition_reason: String,
    pub pump_fake_active: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseStage5Execution {
    pub applied_action: Option<String>,
    pub veto_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseTickRecord {
    pub tick: u32,
    pub possession_id: u32,
    pub team_side: u8,
    pub player_slot: u8,
    pub player_roster_idx: u8,
    pub player_name: String,
    pub stage1_perception: DiagnoseStage1Perception,
    pub stage2_situation: DiagnoseStage2Situation,
    pub stage3_affordances: DiagnoseStage3Affordances,
    pub stage4_decision: DiagnoseStage4Decision,
    pub stage5_execution: DiagnoseStage5Execution,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnoseResponse {
    pub sim_id: String,
    pub tick: u32,
    pub slot: u8,
    pub window: u32,
    pub from_tick: u32,
    pub to_tick: u32,
    pub records: Vec<DiagnoseTickRecord>,
}

fn map_diagnostic_record(rec: DecisionDiagnosticRecord) -> DiagnoseTickRecord {
    DiagnoseTickRecord {
        tick: rec.tick,
        possession_id: rec.possession_id,
        team_side: rec.team_side,
        player_slot: rec.player_slot,
        player_roster_idx: rec.player_roster_idx,
        player_name: rec.player_name,
        stage1_perception: DiagnoseStage1Perception {
            ball_holder_slot: rec.perception.ball_holder_slot,
            ball_holder_roster_idx: rec.perception.ball_holder_roster_idx,
            ball_pos_m: rec.perception.ball_pos_m,
            player_pos_m: rec.perception.player_pos_m,
            speed_m_s: rec.perception.handler_speed_m_s,
            yaw_rad: rec.perception.handler_yaw_rad,
            dist_to_rim_m: rec.perception.dist_to_rim_m,
            openness_m: rec.perception.openness_m,
            nearest_def_roster_idx: rec.perception.nearest_def_roster_idx,
            nearest_def_dist_m: rec.perception.nearest_def_dist_m,
            second_def_dist_m: rec.perception.second_def_dist_m,
            shot_clock_ds: rec.perception.shot_clock_ds,
            game_clock_ds: rec.perception.game_clock_ds,
            quarter: rec.perception.quarter,
            rim_corridor_protectors: rec.perception.rim_corridor_protectors,
            paint_rim_protectors: rec.perception.paint_rim_protectors,
            nearest_rim_protector_dist_m: rec.perception.nearest_rim_protector_dist_m,
            defender_hip_lag_rad: rec.perception.defender_hip_lag_rad,
            pre_catch_scanned: rec.perception.pre_catch_scanned,
            drive_delta_t_ms: rec.perception.drive_delta_t_ms,
            contest_at_release_cm: rec.perception.contest_at_release_cm,
            shot_window_clear: rec.perception.shot_window_clear,
            defender_closeout_overshoot: rec.perception.defender_closeout_overshoot,
            advantage_pass_target_open_cm: rec.perception.advantage_pass_target_open_cm,
            extra_pass_window: rec.perception.extra_pass_window,
        },
        stage2_situation: DiagnoseStage2Situation {
            role: rec.role,
            shell_role: rec.perception.shell_role,
            play_concept: rec.perception.play_concept,
            active_play_id: rec.intent.active_play_id,
            play_phase_idx: rec.intent.play_phase_idx,
            play_status: rec.intent.play_status,
            observed_pnr_coverage: rec.perception.observed_pnr_coverage,
            pnr_screen_angle_quality: rec.perception.pnr_screen_angle_quality,
            pnr_roller_advantage_cm: rec.perception.pnr_roller_advantage_cm,
            help_pull_count: rec.perception.help_pull_count,
            clutch_hierarchy_active: rec.perception.clutch_hierarchy_active,
            in_backcourt_phase: rec.perception.in_backcourt_phase,
            on_ball_advantage: rec.perception.on_ball_advantage,
            rim_protection_index: rec.perception.rim_protection_index,
            help_rotation_gap: rec.perception.help_rotation_gap,
            clock_urgency: rec.perception.clock_urgency,
            def_set_index: rec.perception.def_set_index,
        },
        stage3_affordances: DiagnoseStage3Affordances {
            mode: rec.opportunity.mode,
            legal_count: rec.opportunity.legal_count,
            top_candidates: rec.opportunity.top_candidates,
        },
        stage4_decision: DiagnoseStage4Decision {
            chosen_action: rec.decision.chosen_action,
            window_state: rec.decision.window_state,
            source: rec.decision.source,
            active_intent: rec.decision.active_intent,
            cooldown_remaining_ticks: rec.decision.cooldown_remaining_ticks,
            cadence_ticks: rec.decision.cadence_ticks,
            next_eval_tick: rec.decision.next_eval_tick,
            commit_ticks: rec.decision.commit_ticks,
            elapsed_ticks: rec.decision.elapsed_ticks,
            feet_set_ticks: rec.decision.feet_set_ticks,
            action_state: rec.intent.action_state,
            hold_active: rec.intent.hold_active,
            switch_iso_active: rec.intent.switch_iso_active,
            transition_reason: rec.intent.transition_reason,
            pump_fake_active: rec.intent.pump_fake_active,
        },
        stage5_execution: DiagnoseStage5Execution {
            applied_action: rec.execution.applied_action,
            veto_reason: rec.execution.veto_reason,
        },
    }
}

pub async fn diagnose_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    Query(query): Query<DiagnoseQuery>,
    headers: HeaderMap,
) -> Result<Json<DiagnoseResponse>, ApiError> {
    let claims = state
        .auth
        .extract_from_headers_or_query(&headers, query.token.as_deref())?;
    check_sim_token_binding(&claims, &sim_id)?;

    if query.slot >= 10 {
        return Err(ApiError::bad_request(
            "InvalidDiagnoseSlot",
            format!("slot must be in 0..10, got {}", query.slot),
        ));
    }
    let window = query.window.unwrap_or(1);
    if window == 0 || window > MAX_DIAGNOSE_WINDOW_TICKS {
        return Err(ApiError::bad_request(
            "InvalidDiagnoseWindow",
            format!("window must be in 1..={MAX_DIAGNOSE_WINDOW_TICKS}, got {window}"),
        ));
    }

    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;

    if entry.kind == SimulationKind::BatchFast {
        return Err(ApiError::conflict(
            "ArtifactsDisabledInFastBatch",
            "FastBatch simulations have no replay artifacts for on-demand diagnosis",
        ));
    }
    if entry.lifecycle == MatchLifecycleState::Aborted {
        return Err(ApiError::gone(
            "MatchAborted",
            entry.abort_reason.unwrap_or_else(|| "aborted".to_owned()),
        ));
    }
    if entry.lifecycle != MatchLifecycleState::Finished && claims.role != Role::ServiceAdmin {
        return Err(ApiError::forbidden(
            "DiagnoseForbiddenBeforeMatchEnd",
            "on-demand decision diagnosis is locked until match completion for non-admin roles",
        ));
    }

    let replay_uri = resolve_replay_uri(&entry)?;
    let replay_bytes = state
        .archive_store
        .read_artifact_async(&replay_uri)
        .await
        .map_err(|e| ApiError::internal(format!("read replay: {e}")))?;
    let hreplay = HReplayContainer::from_bytes(&replay_bytes)
        .map_err(|e| ApiError::internal(format!("decode replay: {e}")))?;

    let orig_final_tick = hreplay
        .manifest
        .verification
        .as_ref()
        .map_or(entry.last_tick, |v| v.final_tick);
    if query.tick == 0 || query.tick > orig_final_tick {
        return Err(ApiError::bad_request(
            "DiagnoseTickOutOfRange",
            format!("tick {} must be within 1..={orig_final_tick}", query.tick),
        ));
    }

    let _permit = state
        .quotas
        .batch_semaphore
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| {
            ApiError::service_unavailable("BatchSemaphoreClosed", "shutting down", Some(1))
        })?;

    let archive_store = Arc::clone(&state.archive_store);
    let base_entry = entry.clone();
    let target_tick = query.tick;
    let slot = query.slot;
    let to_tick = target_tick
        .saturating_add(window.saturating_sub(1))
        .min(orig_final_tick);
    let resp_sim_id = sim_id.clone();

    let response = tokio::task::spawn_blocking(move || -> Result<DiagnoseResponse, ApiError> {
        let manifest = hreplay.manifest;
        let index =
            load_or_build_checkpoint_index_for_replay(&archive_store, &base_entry, &manifest)?;
        let (mut eng, mut ci) = restore_engine_at_tick(&manifest, &index, target_tick)?;

        let max_records = usize::try_from(window).unwrap_or(60).max(1) * 4;
        eng.enable_decision_diagnostic_filtered(
            DecisionDiagnosticConfig {
                from_tick: target_tick,
                to_tick,
                player_roster_idx: None,
                max_candidates: 8,
            },
            Some(slot),
            max_records,
        );

        let cmds = &manifest.applied_commands;
        let mut sink = NullSimSink;
        let mut guard = 0u32;
        while eng.state.sim_tick <= to_tick && guard <= window.saturating_add(2) {
            guard += 1;
            while ci < cmds.len()
                && cmds[ci].resolved_tick == eng.state.sim_tick
                && cmds[ci].resolved_phase == CommandPhase::PreTick
            {
                eng.replay_anchored_command(cmds[ci], &mut sink)
                    .map_err(|e| ApiError::internal(format!("diagnose pretick cmd: {e:?}")))?;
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
                            ApiError::internal(format!("diagnose postwhistle cmd: {e:?}"))
                        })?;
                    ci += 1;
                }
                st = eng.step(&mut sink);
            }
            if matches!(st, StepStatus::Finished { .. } | StepStatus::Aborted { .. }) {
                break;
            }
        }

        let records = eng
            .take_diagnostic_records()
            .into_iter()
            .map(map_diagnostic_record)
            .collect();

        Ok(DiagnoseResponse {
            sim_id: resp_sim_id,
            tick: target_tick,
            slot,
            window,
            from_tick: target_tick,
            to_tick,
            records,
        })
    })
    .await
    .map_err(|e| ApiError::internal(format!("diagnose task join: {e}")))??;

    Ok(Json(response))
}

#[cfg(test)]
mod baseline_differential_tests {
    use super::*;
    use crate::checkpoint_index::{build_checkpoint_index, run_full_trace_with_index};
    use hoops_core::{
        CanonicalLeBytes, PlayerCoachCommand, SimulationEngine, StateHashMode, TickHashesRecord,
        VecSimSink,
    };
    use hoops_output::CHECKPOINT_INDEX_INTERVAL;

    fn repo_root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
    }

    type Published = (
        ReplayManifest,
        CheckpointIndex,
        Vec<PublicFrameV1>,
        Vec<DebugOverlayFrameV1>,
        Vec<GameRecordEventV1>,
    );

    /// A finished FullTrace match exactly as the batch scheduler publishes it:
    /// manifest, eagerly captured index, and the debug bundle decoded back.
    fn published_match(rule: &str, seed: u64) -> Published {
        let bundle =
            hoops_config::ConfigBundle::load_from_dir(&repo_root().join("configs")).unwrap();
        let spec = bundle
            .build_match_init_spec(
                rule,
                "boston_five_out",
                "mile_high_hub",
                seed,
                StateHashMode::PerTickRolling,
            )
            .unwrap();
        let mut run = run_full_trace_with_index(&spec, 200_000).unwrap();
        assert!(run.finished, "the fixture match must finish");
        let header_auth = Hps1Header::from_init_spec(&spec, StreamVisibility::AuthoritativeFull);
        let raw = crate::live_actor::decode_raw_bundle_for_browser(
            &header_auth,
            &run.sink.public_frames,
            Some(&run.sink.debug_frames),
            &run.sink.events,
        );
        let (frames, debug, events) = decode_raw_stream(
            &raw[4 + u32::from_le_bytes(raw[0..4].try_into().unwrap()) as usize..],
            header_auth.roster_count,
            header_auth.play_dict.len() as u16,
            header_auth.def_dict.len() as u16,
        )
        .unwrap();
        let manifest = ReplayManifest {
            init_spec: spec,
            applied_commands: std::mem::take(&mut run.commands),
            verification: Some(ReplayVerificationV1 {
                state_hash_checkpoints: run
                    .sink
                    .hashes
                    .iter()
                    .filter(|&&(t, _, _, _)| t % 100 == 0)
                    .map(|&(t, sh, _, _)| (t, sh))
                    .collect(),
                final_tick: run.final_tick,
                final_state_hash: run.final_state_hash,
            }),
        };
        let raw_stream = hoops_output::encode_raw_stream(
            &run.sink.public_frames,
            Some(&run.sink.debug_frames),
            &run.sink.events,
        );
        run.builder
            .set_raw_stream_sha256(hoops_core::sha256_bytes(&raw_stream));
        let index = run.builder.finish(&manifest);
        (manifest, index, frames, debug.unwrap(), events)
    }

    fn assert_prefix<T: PartialEq + std::fmt::Debug>(a: &[T], b: &[T], label: &str, name: &str) {
        assert_eq!(a, b, "{label}: {name} prefix");
    }

    fn assert_same_baseline(old: &BaselineReplayOutput, new: &BaselineReplayOutput, label: &str) {
        assert_eq!(
            old.branch_snapshot, new.branch_snapshot,
            "{label}: snapshot"
        );
        assert_eq!(
            old.branch_cmd_split_idx, new.branch_cmd_split_idx,
            "{label}: command split"
        );
        assert_eq!(old.baseline_score, new.baseline_score, "{label}: score");
        assert_eq!(
            serde_json::to_vec(&old.baseline_analytics).unwrap(),
            serde_json::to_vec(&new.baseline_analytics).unwrap(),
            "{label}: analytics"
        );
        assert_prefix(
            &old.base_sink.public_frames[..old.branch_prefix_frames],
            &new.base_sink.public_frames[..new.branch_prefix_frames],
            label,
            "frames",
        );
        assert_prefix(
            &old.base_sink.debug_frames[..old.branch_prefix_debug],
            &new.base_sink.debug_frames[..new.branch_prefix_debug],
            label,
            "debug",
        );
        assert_prefix(
            &old.base_sink.events[..old.branch_prefix_events],
            &new.base_sink.events[..new.branch_prefix_events],
            label,
            "events",
        );
        let keep = |r: &&TickHashesRecord| r.0.is_multiple_of(100);
        let old_hashes: Vec<_> = old.base_sink.hashes[..old.branch_prefix_hashes]
            .iter()
            .filter(keep)
            .collect();
        let new_hashes: Vec<_> = new.base_sink.hashes[..new.branch_prefix_hashes]
            .iter()
            .filter(keep)
            .collect();
        assert_eq!(
            old_hashes, new_hashes,
            "{label}: persisted hash checkpoints"
        );
        let cmd_bytes = |c: &AnchoredCommand| c.to_canonical_le_bytes();
        assert_eq!(
            old.applied_commands[..old.branch_cmd_split_idx]
                .iter()
                .map(cmd_bytes)
                .collect::<Vec<_>>(),
            new.applied_commands[..new.branch_cmd_split_idx]
                .iter()
                .map(cmd_bytes)
                .collect::<Vec<_>>(),
            "{label}: prefix commands"
        );
    }

    #[test]
    fn malformed_or_wrong_spec_debug_bundle_fails_closed() {
        let bundle =
            hoops_config::ConfigBundle::load_from_dir(&repo_root().join("configs")).unwrap();
        let spec = bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "mile_high_hub",
                42,
                StateHashMode::PerTickRolling,
            )
            .unwrap();
        let mut sink = VecSimSink::default();
        let _eng = Box::new(SimulationEngine::new(&spec, &mut sink).unwrap());
        let header = Hps1Header::from_init_spec(&spec, StreamVisibility::AuthoritativeFull);
        let stream = hoops_output::encode_raw_stream(
            &sink.public_frames,
            Some(&sink.debug_frames),
            &sink.events,
        );
        let mut valid = Vec::new();
        valid.extend_from_slice(&(header.to_bytes().len() as u32).to_le_bytes());
        valid.extend_from_slice(&header.to_bytes());
        valid.extend_from_slice(&stream);
        let decoded =
            decode_whatif_raw_bundle(&valid, &header).expect("well-formed matching bundle");
        assert_eq!(decoded.0.len(), sink.public_frames.len());
        assert_eq!(decoded.1.as_ref().unwrap().len(), sink.debug_frames.len());
        assert_eq!(decoded.2, sink.events);

        let other_spec = bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "bay_motion_split",
                42,
                StateHashMode::PerTickRolling,
            )
            .unwrap();
        let wrong_header =
            Hps1Header::from_init_spec(&other_spec, StreamVisibility::AuthoritativeFull);
        let mut wrong = Vec::new();
        wrong.extend_from_slice(&(wrong_header.to_bytes().len() as u32).to_le_bytes());
        wrong.extend_from_slice(&wrong_header.to_bytes());
        wrong.extend_from_slice(&stream);
        assert!(decode_whatif_raw_bundle(&wrong, &header).is_none());
        assert!(decode_whatif_raw_bundle(&valid[..7], &header).is_none());
        let mut oversized_header = valid.clone();
        oversized_header[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_whatif_raw_bundle(&oversized_header, &header).is_none());
        assert!(decode_whatif_raw_bundle(&valid[..valid.len() - 1], &header).is_none());
    }

    /// A queued PreTick receipt resolved on an anchor tick is accepted before the
    /// step, while the legacy What-If branch is captured first. The lazy index builder
    /// must preserve that same pre-receipt anchor and ingress watermark.
    #[test]
    fn index_anchor_on_pretick_receipt_matches_legacy_branch_snapshot() {
        let (mut manifest, _, _, _, _) = published_match("fiba", 7);
        let tick = CHECKPOINT_INDEX_INTERVAL;
        let legacy = replay_baseline_from_tick_zero(manifest.clone(), tick, None).unwrap();
        let ingress = legacy.branch_snapshot.state.next_ingress_seq;
        let insertion = manifest
            .applied_commands
            .partition_point(|c| c.ingress_seq < ingress);
        for cmd in manifest.applied_commands.iter_mut().skip(insertion) {
            cmd.ingress_seq = cmd.ingress_seq.saturating_add(1);
        }
        manifest.applied_commands.insert(
            insertion,
            AnchoredCommand {
                client_request_id: 900,
                enqueued_at_tick: tick,
                enqueued_phase: CommandPhase::PreTick,
                requested_apply_at_tick: None,
                resolved_tick: tick,
                resolved_phase: CommandPhase::PreTick,
                ingress_seq: ingress,
                side: CommandSide::Home,
                payload: CommandPayload::Player(PlayerCoachCommand::ForfeitMatch),
            },
        );
        let old = replay_baseline_from_tick_zero(manifest.clone(), tick, None).unwrap();
        let index = build_checkpoint_index(&manifest, [0; 32]).unwrap();
        let snapshot = index
            .snapshots
            .iter()
            .find(|(anchor, _)| *anchor == tick)
            .map(|(_, snapshot)| snapshot)
            .expect("periodic anchor at receipt tick");
        assert_eq!(*old.branch_snapshot, *snapshot);
        assert_eq!(snapshot.state.next_ingress_seq, ingress);
        assert_eq!(old.branch_cmd_split_idx, insertion);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn scheduled_fulltrace_index_matches_lazy_index_and_fails_closed_on_wrong_bundle() {
        use crate::archive_store::ArchiveStore;
        use crate::batch_scheduler::{run_batch_simulation, BatchMode};
        use crate::checkpoint_index::checkpoint_index_uri;
        use crate::quota::ByteQuotaPool;
        use crate::quota::ServerQuotas;

        let dir = std::env::temp_dir().join(format!("hoops-hckp-scheduled-{}", Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("archives").join("whatif-index-test")).unwrap();
        let store = Arc::new(ArchiveStore::new(dir.join("archives")).unwrap());
        let quotas = Arc::new(ServerQuotas {
            batch_pool: Arc::new(ByteQuotaPool::new(512 * 1024 * 1024)),
            live_pool: Arc::new(ByteQuotaPool::new(512 * 1024 * 1024)),
            config_cache_pool: Arc::new(ByteQuotaPool::new(64 * 1024 * 1024)),
            phase_b_retain_pool: Arc::new(ByteQuotaPool::new(64 * 1024 * 1024)),
            batch_semaphore: Arc::new(tokio::sync::Semaphore::new(8)),
            ws_connections: std::sync::atomic::AtomicUsize::new(0),
        });
        let bundle =
            hoops_config::ConfigBundle::load_from_dir(&repo_root().join("configs")).unwrap();
        let spec = bundle
            .build_match_init_spec(
                "fiba",
                "boston_five_out",
                "mile_high_hub",
                7,
                StateHashMode::PerTickRolling,
            )
            .unwrap();
        let entry = SimulationDirectoryEntry {
            sim_id: "whatif-index-test".into(),
            kind: SimulationKind::BatchFullTrace,
            owner_user_id: "coach".into(),
            home_participant_id: "coach".into(),
            away_participant_id: "away".into(),
            rule_id: "fiba".into(),
            home_team_id: "boston_five_out".into(),
            away_team_id: "mile_high_hub".into(),
            pace_multiplier: 1,
            playback_paused: false,
            lease_epoch: 1,
            owner_node_id: "test".into(),
            lifecycle: MatchLifecycleState::Running,
            abort_reason: None,
            archive_status: ArchiveStatus::ArchiveLiveHealthy,
            published_artifact_uri: None,
            published_replay_uri: None,
            published_debug_uri: None,
            score_home: 0,
            score_away: 0,
            quarter: 0,
            game_clock_ds: 0,
            game_phase: 0,
            last_tick: 0,
            created_wall_ms: now_wall_ms(),
        };
        std::fs::create_dir_all(dir.join("archives").join(&entry.sim_id)).unwrap();
        store.insert_entry(entry.clone());
        let wal = crate::wal::SharedDurableWalStore::open(dir.join("wal")).unwrap();
        let sim_id = entry.sim_id.clone();
        let result = run_batch_simulation(
            sim_id.clone(),
            BatchMode::FullTrace,
            spec,
            Some(40_000),
            Arc::clone(&quotas),
            Arc::clone(&store),
        )
        .await
        .unwrap();
        assert_eq!(result.record.mode, BatchMode::FullTrace);
        let live_entry = store
            .get_entry(&sim_id)
            .unwrap_or_else(|| panic!("FullTrace archive was not published"));
        let replay_uri = live_entry.published_replay_uri.as_deref().unwrap();
        let replay =
            HReplayContainer::from_bytes(&store.read_artifact(replay_uri).unwrap()).unwrap();
        let index_uri = checkpoint_index_uri(replay_uri, &replay.manifest).unwrap();
        let hckp = dir.join("archives").join(&index_uri);
        let raw = store
            .read_artifact(live_entry.published_debug_uri.as_deref().unwrap())
            .unwrap();
        let header = Hps1Header::from_init_spec(
            &replay.manifest.init_spec,
            StreamVisibility::AuthoritativeFull,
        );
        let body_start = 4 + u32::from_le_bytes(raw.get(..4).unwrap().try_into().unwrap()) as usize;
        let decoded = decode_raw_stream(
            &raw[body_start..],
            header.roster_count,
            header.play_dict.len() as u16,
            header.def_dict.len() as u16,
        )
        .unwrap();
        let canonical =
            hoops_output::encode_raw_stream(&decoded.0, decoded.1.as_deref(), &decoded.2);
        assert!(store.read_artifact(&index_uri).is_ok());
        let scheduled = CheckpointIndex::from_bytes(&std::fs::read(&hckp).unwrap()).unwrap();
        assert!(scheduled.matches_replay(&replay.manifest));
        assert!(scheduled.matches_raw_stream(&canonical));
        assert_eq!(
            scheduled,
            build_checkpoint_index(&replay.manifest, sha256_bytes(&canonical)).unwrap()
        );

        let wrong_manifest = ReplayManifest {
            init_spec: {
                let mut s = replay.manifest.init_spec.clone();
                s.seed = s.seed.wrapping_add(1);
                s
            },
            applied_commands: replay.manifest.applied_commands.clone(),
            verification: replay.manifest.verification.clone(),
        };
        let wrong_digest = sha256_bytes(&wrong_manifest.to_canonical_le_bytes());
        assert_ne!(wrong_digest, scheduled.replay_digest);
        let mut changed_raw = canonical.clone();
        *changed_raw.last_mut().unwrap() ^= 1;
        assert!(!scheduled.matches_raw_stream(&changed_raw));

        // A valid-HCKP but different raw bundle must be refused, and the existing
        // derived index is not overwritten with an index for the mismatched bundle.
        let original_index = std::fs::read(&hckp).unwrap();
        let mut tampered = CheckpointIndex::from_bytes(&original_index).unwrap();
        tampered.raw_stream_sha256 = sha256_bytes(&changed_raw);
        std::fs::write(&hckp, tampered.to_bytes()).unwrap();
        assert!(CheckpointIndex::from_bytes(&std::fs::read(&hckp).unwrap())
            .unwrap()
            .matches_replay(&replay.manifest));
        let opened = ArchiveStore::new(dir.join("archives")).unwrap();
        let entry_after_restart = opened.get_entry(&sim_id).unwrap();
        assert!(load_or_build_checkpoint_index(
            &opened,
            &entry_after_restart,
            &replay.manifest,
            sha256_bytes(&canonical)
        )
        .is_err());
        assert_eq!(
            std::fs::read(&hckp).unwrap(),
            tampered.to_bytes(),
            "fail closed without rewriting a still-referenced sidecar"
        );

        // A structurally corrupt derived index is diagnostic only; rebuild from the
        // verified authoritative manifest+raw bundle and atomically repair that sidecar.
        std::fs::write(&hckp, b"HCKP broken").unwrap();
        let opened = ArchiveStore::new(dir.join("archives")).unwrap();
        let entry_after_restart = opened.get_entry(&sim_id).unwrap();
        let repaired = load_or_build_checkpoint_index(
            &opened,
            &entry_after_restart,
            &replay.manifest,
            sha256_bytes(&canonical),
        )
        .unwrap();
        assert_eq!(repaired, scheduled);
        assert_eq!(std::fs::read(&hckp).unwrap(), scheduled.to_bytes());

        // Keep the WAL open through the end of the test to make shutdown deterministic.
        drop(wal);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn checkpoint_index_baseline_matches_full_replay_byte_for_byte() {
        let full = !cfg!(debug_assertions);
        let cases: Vec<(&str, u64)> = if full {
            vec![("nba", 42), ("fiba", 7)]
        } else {
            vec![("fiba", 7)]
        };
        for (rule, seed) in cases {
            let (manifest, index, frames, debug, events) = published_match(rule, seed);
            // The published bundle is a lossless copy of the engine output, and the
            // lazy builder (replay from the manifest) reproduces the eager index.
            let eager_run = run_full_trace_with_index(&manifest.init_spec, 200_000).unwrap();
            assert_eq!(
                frames, eager_run.sink.public_frames,
                "{rule}: bundle frames"
            );
            assert_eq!(
                debug, eager_run.sink.debug_frames,
                "{rule}: bundle debug frames"
            );
            assert_eq!(events, eager_run.sink.events, "{rule}: bundle events");
            assert_eq!(
                build_checkpoint_index(&manifest, index.raw_stream_sha256).unwrap(),
                index,
                "{rule}: lazy index"
            );

            let final_tick = manifest.verification.as_ref().unwrap().final_tick;
            let ticks: Vec<u32> = if full {
                vec![0, 1, 599, 600, 601, 1_200, final_tick / 2, final_tick]
            } else {
                vec![1, 600, final_tick]
            };
            let horizons: Vec<Option<u32>> = if full {
                vec![None, Some(2_000), Some(final_tick)]
            } else {
                vec![None]
            };
            // Every case pairs one full replay (the old path, seconds each) with the
            // index path; cases are independent, so they run on the test threads.
            let cases: Vec<(u32, Option<u32>)> = ticks
                .iter()
                .flat_map(|b| {
                    horizons
                        .iter()
                        .map(move |h| (*b, h.map(|x| x.saturating_add(*b))))
                })
                .collect();
            let (manifest, index, frames, debug, events) =
                (&manifest, &index, &frames, &debug, &events);
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1)
                .min(4);
            let chunks: Vec<&[(u32, Option<u32>)]> =
                cases.chunks(cases.len().div_ceil(workers)).collect();
            let failures: Vec<String> = std::thread::scope(|scope| {
                let handles: Vec<_> = chunks
                    .iter()
                    .map(|chunk| {
                        scope.spawn(move || {
                            chunk
                                .iter()
                                .filter_map(|(branch_tick, horizon)| {
                                    let label = format!(
                                        "{rule}/{seed} branch {branch_tick} horizon {horizon:?}"
                                    );
                                    let old = replay_baseline_from_tick_zero(
                                        manifest.clone(),
                                        *branch_tick,
                                        *horizon,
                                    )
                                    .unwrap();
                                    match baseline_from_checkpoint_index(
                                        index,
                                        manifest,
                                        frames.clone(),
                                        debug.clone(),
                                        events.clone(),
                                        *branch_tick,
                                        *horizon,
                                    ) {
                                        Ok(new) => {
                                            assert_same_baseline(&old, &new, &label);
                                            None
                                        }
                                        Err(e) => Some(format!("{label}: {e:?}")),
                                    }
                                })
                                .collect::<Vec<String>>()
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|h| h.join().unwrap())
                    .collect()
            });
            assert!(failures.is_empty(), "{}", failures.join("\n"));
        }
    }
}
