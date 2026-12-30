use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use hoops_config::ConfigBundle;
use hoops_core::{
    decode_shot_clock_opt, CanonicalLeBytes, CommandRejectReason, CommandSide, GameRecordEventV1,
    MatchInitSpecV2, SelfCoachFrameSidecar, StateHashMode, SELF_COACH_SIDECAR_BYTES,
};
use hoops_output::{
    decode_raw_stream, decode_soa_zstd_archive_range, encode_soa_zstd_archive, ArchiveSidecars,
    HReplayContainer, Hps1Header, LiveBoxScoreState, PbpZhContext, SoaArchiveDecoded,
    StreamVisibility, TacticalPbpNarrator,
};
use serde::Deserialize;
use tokio::sync::RwLock;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;
use uuid::Uuid;

use crate::archive_store::{
    ArchiveStatus, ArchiveStore, MatchLifecycleState, SimulationDirectoryEntry, SimulationKind,
};
use crate::auth::{Claims, ExternalCoachCommand, ExternalCommandRequest, JwtAuth, Role};
use crate::batch_scheduler::{run_batch_simulation, BatchMode, BatchResultRecord};
use crate::clock::{production_clock, ServiceClock};
use crate::config::{
    ServerConfig, DEFAULT_DEV_JWT_SECRET, LIVE_POOL_ADMIT_LIMIT_BYTES, MAX_ACTIVE_LIVE_GAMES,
    MAX_RETAINED_BATCH_RESULTS, MAX_TRACKED_WAL_SIM_SLOTS, MAX_WS_CONNECTIONS,
};
use crate::error::ApiError;
use crate::live_actor::{
    decode_raw_bundle_for_browser, spawn_live_match_with_clock, LiveMatchHandle,
    LiveMatchSpawnRequest, SessionTransportEvent,
};
use crate::quota::{QuotaGuard, ServerQuotas};
use crate::wal::{now_wall_ms, SharedDurableWalStore};
use crate::ws::ws_handler;

pub struct StoredBatchEntry {
    pub record: BatchResultRecord,
    pub _guard: QuotaGuard,
    /// Insertion order for FIFO eviction at `MAX_RETAINED_BATCH_RESULTS`.
    pub inserted_seq: u64,
}

#[derive(Clone)]
pub struct AppState {
    pub config: ServerConfig,
    bundle: Arc<RwLock<Arc<ConfigSnapshot>>>,
    dev_reload_path: Option<std::path::PathBuf>,
    reload_lock: Arc<tokio::sync::Mutex<()>>,
    live_clock: Arc<dyn ServiceClock>,
    pub auth: JwtAuth,
    pub quotas: Arc<ServerQuotas>,
    pub wal: SharedDurableWalStore,
    pub archive_store: Arc<ArchiveStore>,
    pub live_handles: Arc<RwLock<BTreeMap<String, LiveMatchHandle>>>,
    pub batch_results: Arc<RwLock<BTreeMap<String, StoredBatchEntry>>>,
    pub batch_results_seq: Arc<AtomicU64>,
    pub model_store: Arc<crate::llm::ModelStore>,
    pub http_client: reqwest::Client,
}

pub struct ConfigSnapshot {
    pub bundle: ConfigBundle,
    _quota: Option<QuotaGuard>,
}

impl AppState {
    pub async fn config_snapshot(&self) -> Arc<ConfigSnapshot> {
        Arc::clone(&*self.bundle.read().await)
    }

    /// In-process test injection only; the server binary has no virtual-clock flag.
    #[cfg(any(test, feature = "test-clock"))]
    pub fn set_live_clock_for_test(&mut self, clock: Arc<dyn ServiceClock>) {
        self.live_clock = clock;
    }

    /// Called by the local signal handler; no network endpoint can request a reload.
    pub async fn reload_dev_config(&self) -> std::io::Result<()> {
        let path = self.dev_reload_path.clone().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "development config reload is disabled",
            )
        })?;
        // Serialize the complete load-and-swap operation: an older concurrent
        // reload must not replace a later one after its validation completes.
        let _reload = self.reload_lock.lock().await;
        let pool = Arc::clone(&self.quotas.config_cache_pool);
        let next = tokio::task::spawn_blocking(move || load_config_snapshot(&path, &pool, true))
            .await
            .map_err(std::io::Error::other)??;
        *self.bundle.write().await = next;
        Ok(())
    }
}

fn load_config_snapshot(
    path: &std::path::Path,
    pool: &Arc<crate::quota::ByteQuotaPool>,
    require_quota: bool,
) -> std::io::Result<Arc<ConfigSnapshot>> {
    // Resolve a versioned directory symlink once, so an atomic symlink switch
    // during parsing cannot mix files from two releases.
    let resolved = std::fs::canonicalize(path)?;
    let bundle = ConfigBundle::load_from_dir(&resolved).map_err(std::io::Error::other)?;
    let quota = pool.try_reserve(estimate_config_bundle_bytes(&bundle));
    if require_quota && quota.is_none() {
        return Err(std::io::Error::other("configuration cache quota exceeded"));
    }
    Ok(Arc::new(ConfigSnapshot {
        bundle,
        _quota: quota,
    }))
}

/// Approximate in-memory footprint of the loaded configuration bundle, measured as
/// the canonical byte length of every compiled component (rulesets, tunables, badges,
/// tactical catalog, defense gameplans and team snapshots). It
/// backs the `config_cache_used_bytes` metric and the config-cache quota reservation.
fn estimate_config_bundle_bytes(bundle: &ConfigBundle) -> usize {
    let mut total = 0usize;
    let mut add = |bytes: Vec<u8>| total += bytes.len();
    add(bundle.nba_ruleset.to_canonical_le_bytes());
    add(bundle.fiba_ruleset.to_canonical_le_bytes());
    add(bundle.tunables.to_canonical_le_bytes());
    for badge in &bundle.badges {
        add(badge.to_canonical_le_bytes());
    }
    add(bundle.tactical_catalog().to_canonical_le_bytes());
    for defense in &bundle.defenses {
        add(defense.to_canonical_le_bytes());
    }
    for team in &bundle.teams {
        add(team.to_canonical_le_bytes());
    }
    total.max(4096)
}

/// Insert a finished result into the in-memory cache for `/boxscore`, `/events` and
/// `/narrative`, evicting the oldest entries beyond `MAX_RETAINED_BATCH_RESULTS`.
/// Published matches can fall back to the archive; FastBatch has no archive.
pub(crate) async fn retain_batch_result(
    state: &AppState,
    sim_id: String,
    record: BatchResultRecord,
    guard: QuotaGuard,
) {
    let seq = state
        .batch_results_seq
        .fetch_add(1, Ordering::Relaxed)
        .max(1);
    let mut results = state.batch_results.write().await;
    results.insert(
        sim_id,
        StoredBatchEntry {
            record,
            _guard: guard,
            inserted_seq: seq,
        },
    );
    while results.len() > MAX_RETAINED_BATCH_RESULTS {
        let Some((oldest_id, _)) = results
            .iter()
            .min_by_key(|(_, entry)| entry.inserted_seq)
            .map(|(id, entry)| (id.clone(), entry.inserted_seq))
        else {
            break;
        };
        results.remove(&oldest_id);
    }
}

/// A finished Live match exits its actor right after publishing; promote its terminal
/// record into `batch_results` *before* removing the live handle so `/boxscore`, `/events`
/// and `/narrative` never observe a gap where the match is in neither map, then drop the
/// live handle (releasing the Live pool quota and the admission slot).
async fn reap_finished_live(state: &AppState, sim_id: String, record: Option<BatchResultRecord>) {
    if let Some(record) = record {
        // Published matches remain queryable through the archive if the batch
        // pool cannot afford a hot copy of the finished result.
        let approx_bytes = record.events.iter().map(|(_, s)| s.len()).sum::<usize>()
            + record.events.len() * std::mem::size_of::<hoops_core::GameRecordEventV1>()
            + 16 * 1024;
        if let Some(guard) = state.quotas.batch_pool.try_reserve(approx_bytes) {
            retain_batch_result(state, sim_id.clone(), record, guard).await;
        }
    }
    state.live_handles.write().await.remove(&sim_id);
}

pub async fn build_state(cfg: ServerConfig) -> Result<AppState, Box<dyn std::error::Error>> {
    if !cfg.is_loopback_bind() && cfg.jwt_secret == DEFAULT_DEV_JWT_SECRET {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "refusing to start on non-loopback bind with default dev JWT secret; pass --jwt-secret",
        )
        .into());
    }
    if cfg.dev_reload && (!cfg!(unix) || !cfg.is_loopback_bind()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "--dev-reload requires a Unix loopback bind",
        )
        .into());
    }
    fs::create_dir_all(&cfg.data_dir)?;
    let auth = JwtAuth::new(&cfg.jwt_secret);
    let quotas = Arc::new(ServerQuotas::default());
    let bundle = Arc::new(RwLock::new(load_config_snapshot(
        &cfg.configs_dir,
        &quotas.config_cache_pool,
        cfg.dev_reload,
    )?));
    let wal = SharedDurableWalStore::open(cfg.data_dir.join("wal"))?;
    let archive_store = Arc::new(ArchiveStore::new(cfg.data_dir.join("archives"))?);
    let model_store = Arc::new(crate::llm::ModelStore::open(&cfg.data_dir));

    let state = AppState {
        dev_reload_path: cfg.dev_reload.then(|| cfg.configs_dir.clone()),
        config: cfg,
        bundle,
        reload_lock: Arc::new(tokio::sync::Mutex::new(())),
        live_clock: production_clock(),
        auth,
        quotas,
        wal,
        archive_store,
        live_handles: Arc::new(RwLock::new(BTreeMap::new())),
        batch_results: Arc::new(RwLock::new(BTreeMap::new())),
        batch_results_seq: Arc::new(AtomicU64::new(1)),
        model_store,
        http_client: reqwest::Client::new(),
    };
    state.prune_storage().await;
    Ok(state)
}

impl AppState {
    pub async fn prune_storage(&self) {
        let active_sim_ids: std::collections::HashSet<String> = {
            let handles = self.live_handles.read().await;
            handles.keys().cloned().collect()
        };
        let archive_store = Arc::clone(&self.archive_store);
        let max_retained = self.config.max_retained_archives;
        let max_age_secs = self.config.archive_max_age_hours.saturating_mul(3600);
        let max_total_bytes = self.config.archive_max_total_mb.saturating_mul(1024 * 1024);
        let report = tokio::task::spawn_blocking(move || {
            archive_store.prune_old_archives(
                max_retained,
                max_age_secs,
                max_total_bytes,
                crate::config::ARCHIVE_ORPHAN_GRACE_SECS,
                &active_sim_ids,
            )
        })
        .await;
        match report {
            Ok(report) if !report.is_empty() => {
                if !report.removed_sim_ids.is_empty() {
                    let mut batch = self.batch_results.write().await;
                    for sim_id in &report.removed_sim_ids {
                        batch.remove(sim_id);
                    }
                }
                tracing::info!(
                    removed_archives = report.removed_sim_ids.len(),
                    removed_orphan_dirs = report.removed_orphan_dirs,
                    removed_tmp_files = report.removed_tmp_files,
                    reclaimed_mb = format!("{:.2}", report.reclaimed_bytes as f64 / (1024.0 * 1024.0)),
                    "pruned old simulation archives"
                );
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "archive prune task failed"),
        }
    }
}

pub fn build_router(state: AppState) -> Router {
    let viewer_dir = state.config.viewer_dir.clone();
    let enable_permissive_cors = state.config.demo_auth_enabled();
    let api = Router::new()
        .route("/api/v1/health", get(health_handler))
        .route("/api/v1/catalog", get(catalog_handler))
        .route("/api/v1/auth/demo-token", post(demo_token_handler))
        .route(
            "/api/v1/simulations",
            get(list_simulations_handler).post(create_simulation_handler),
        )
        .route(
            "/api/v1/simulations/{sim_id}",
            get(get_simulation_handler).delete(delete_simulation_handler),
        )
        .route("/api/v1/simulations/{sim_id}/frames", get(frames_handler))
        .route("/api/v1/simulations/{sim_id}/replay", get(replay_handler))
        .route("/api/v1/simulations/{sim_id}/events", get(events_handler))
        .route(
            "/api/v1/simulations/{sim_id}/boxscore",
            get(boxscore_handler),
        )
        .route(
            "/api/v1/simulations/{sim_id}/commands",
            post(submit_command_handler),
        )
        .route(
            "/api/v1/simulations/{sim_id}/playback",
            post(set_playback_handler),
        )
        .route(
            "/api/v1/simulations/{sim_id}/forfeit",
            post(forfeit_handler),
        )
        .route(
            "/api/v1/simulations/{sim_id}/whatif",
            post(crate::whatif::whatif_handler),
        )
        .route(
            "/api/v1/simulations/{sim_id}/diagnose",
            get(crate::whatif::diagnose_handler),
        )
        .route(
            "/api/v1/simulations/{sim_id}/narrative",
            get(narrative_handler),
        )
        .route(
            "/api/v1/simulations/{sim_id}/analytics",
            get(crate::whatif::analytics_handler),
        )
        .route(
            "/api/v1/models",
            get(list_models_handler).post(upsert_model_handler),
        )
        .route("/api/v1/models/test", post(test_model_draft_handler))
        .route(
            "/api/v1/models/{model_id}",
            put(update_model_handler).delete(delete_model_handler),
        )
        .route(
            "/api/v1/models/{model_id}/test",
            post(test_model_saved_handler),
        )
        .route(
            "/api/v1/simulations/{sim_id}/decisions",
            get(decisions_handler),
        )
        .route("/api/v1/ws/simulations/{sim_id}", get(ws_handler))
        .with_state(state);

    let static_svc = ServeDir::new(viewer_dir).append_index_html_on_directories(true);
    let static_router = Router::new()
        .fallback_service(static_svc)
        .layer(axum::middleware::map_response(|mut resp: Response| async move {
            resp.headers_mut().insert(
                axum::http::header::CACHE_CONTROL,
                axum::http::HeaderValue::from_static("no-cache"),
            );
            resp
        }));
    let router = api.fallback_service(static_router);
    if enable_permissive_cors {
        router.layer(CorsLayer::permissive())
    } else {
        router
    }
}

#[derive(Debug, Deserialize, Default)]
pub struct DemoTokenRequest {
    #[serde(default)]
    pub sub: Option<String>,
    #[serde(default)]
    pub role: Option<Role>,
    #[serde(default)]
    pub sim_id: Option<String>,
}

async fn demo_token_handler(
    State(state): State<AppState>,
    payload: Option<Json<DemoTokenRequest>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !state.config.demo_auth_enabled() {
        return Err(ApiError::forbidden(
            "DemoAuthDisabled",
            "demo token endpoint is disabled on non-loopback binds without --allow-demo-auth",
        ));
    }
    let req = payload.map(|j| j.0).unwrap_or_default();
    let role = req.role.unwrap_or(Role::Home);
    if role == Role::ServiceAdmin {
        return Err(ApiError::forbidden(
            "DemoAdminDisallowed",
            "demo token endpoint cannot mint service_admin tokens",
        ));
    }
    let sub = req.sub.unwrap_or_else(|| match role {
        Role::Home => "coach-home".to_owned(),
        Role::Away => "coach-away".to_owned(),
        Role::Spectator => "spectator-1".to_owned(),
        Role::ServiceAdmin => unreachable!(),
    });
    let token = state
        .auth
        .issue_token(sub.clone(), role, req.sim_id.clone(), 86_400)?;
    Ok(Json(serde_json::json!({
        "token": token,
        "sub": sub,
        "role": role,
        "sim_id": req.sim_id,
    })))
}

async fn health_handler(State(state): State<AppState>) -> Json<serde_json::Value> {
    let live_count = state.live_handles.read().await.len();
    let ws_count = state.quotas.ws_connections.load(Ordering::Relaxed);
    let (wal_seq, wal_batches, wal_lat_us) = state.wal.stats();
    let wal_breakdown = state.wal.latency_breakdown();
    Json(serde_json::json!({
        "ok": true,
        "bind": state.config.bind,
        "active_live_games": live_count,
        "max_live_games": MAX_ACTIVE_LIVE_GAMES,
        "active_ws_connections": ws_count,
        "max_ws_connections": MAX_WS_CONNECTIONS,
        "wal_seq": wal_seq,
        "wal_batches": wal_batches,
        "wal_last_latency_us": wal_lat_us,
        "wal_latency_breakdown": wal_breakdown,
        "pools": {
            "batch_used_bytes": state.quotas.batch_pool.used(),
            "batch_cap_bytes": state.quotas.batch_pool.cap(),
            "live_used_bytes": state.quotas.live_pool.used(),
            "live_cap_bytes": state.quotas.live_pool.cap(),
            "config_cache_used_bytes": state.quotas.config_cache_pool.used(),
            "phase_b_retain_used_bytes": state.quotas.phase_b_retain_pool.used(),
        }
    }))
}

async fn catalog_handler(State(state): State<AppState>) -> Json<serde_json::Value> {
    let snapshot = state.config_snapshot().await;
    let bundle = &snapshot.bundle;
    let rules = vec![
        serde_json::json!({
            "rule_id": "nba",
            "name": "NBA 2023-24",
            "court_length_m": bundle.nba_ruleset.court.length_m,
            "court_width_m": bundle.nba_ruleset.court.width_m,
            "quarter_sec": bundle.nba_ruleset.clocks.quarter_sec,
            "foul_out_limit": bundle.nba_ruleset.fouls.foul_out_limit,
        }),
        serde_json::json!({
            "rule_id": "fiba",
            "name": "FIBA 2024",
            "court_length_m": bundle.fiba_ruleset.court.length_m,
            "court_width_m": bundle.fiba_ruleset.court.width_m,
            "quarter_sec": bundle.fiba_ruleset.clocks.quarter_sec,
            "foul_out_limit": bundle.fiba_ruleset.fouls.foul_out_limit,
        }),
    ];

    let teams: Vec<_> = bundle
        .teams
        .iter()
        .map(|t| {
            let players: Vec<_> = t
                .players
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    serde_json::json!({
                        "rank": i,
                        "player_id": p.player_id,
                        "display_name": p.display_name,
                        "jersey_number_code": p.jersey_number_code,
                        "height_cm": p.physical.height_cm,
                        "overall_ovr": (p.attributes.0.iter().map(|&v| v as u32).sum::<u32>() / 38),
                    })
                })
                .collect();
            let halfcourt_profile = bundle.team_gameplan_for_team(t.team_id.as_str()).and_then(|gp| {
                gp.situational_profiles
                    .iter()
                    .find(|p| p.situation == hoops_core::GameSituation::RegularHalfcourt)
                    .or_else(|| gp.situational_profiles.first())
            });
            let default_spacing_id = halfcourt_profile
                .and_then(|p| bundle.spacing_names().get(usize::from(p.spacing_id)))
                .map(|s| s.as_str())
                .unwrap_or("");
            let default_read_rule_set_id = halfcourt_profile
                .and_then(|p| bundle.read_rule_set_names().get(usize::from(p.read_rule_set_id)))
                .map(|s| s.as_str())
                .unwrap_or("");
            let default_actions: Vec<_> = halfcourt_profile
                .map(|p| {
                    p.action_weights
                        .iter()
                        .filter_map(|(aid, weight)| {
                            bundle.tactical_catalog().action(*aid).map(|act| {
                                serde_json::json!({
                                    "action_id": act.name.as_str(),
                                    "weight": weight,
                                })
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            serde_json::json!({
                "team_id": t.team_id,
                "pace": t.tactics.pace,
                "full_court_press_clutch": t.tactics.full_court_press_clutch,
                "defensive_gameplan_id": bundle.defense_gameplan_id_for_team(t.team_id.as_str()).unwrap_or(""),
                "default_spacing_id": default_spacing_id,
                "default_read_rule_set_id": default_read_rule_set_id,
                "default_actions": default_actions,
                "players": players,
            })
        })
        .collect();

    let role_names = &bundle.tactical_catalog().role_names;
    let role_label = |role_id: u16| -> &str {
        role_names
            .get(usize::from(role_id))
            .map(|s| s.as_str())
            .unwrap_or("unknown")
    };

    let spacings: Vec<_> = bundle
        .tactical_catalog()
        .spacings
        .iter()
        .map(|s| {
            let name = bundle
                .spacing_names()
                .get(usize::from(s.topology_id))
                .map(|n| n.as_str())
                .unwrap_or("");
            let anchors: Vec<_> = s
                .anchors
                .iter()
                .map(|a| {
                    serde_json::json!({
                        "dist_rim_m": a.dist_rim_m,
                        "angle_rad": a.angle_rad,
                        "side_policy": a.side_policy,
                        "float_radius_m": a.float_radius_m,
                        "role": role_label(a.role_id),
                    })
                })
                .collect();
            serde_json::json!({
                "topology_id": s.topology_id,
                "spacing_id": name,
                "drift_gain": s.drift_gain,
                "lift_gain": s.lift_gain,
                "fill_behind_gain": s.fill_behind_gain,
                "anchors": anchors,
            })
        })
        .collect();

    let read_rule_sets: Vec<_> = bundle
        .tactical_catalog()
        .read_rule_sets
        .iter()
        .map(|rs| {
            let name = bundle
                .read_rule_set_names()
                .get(usize::from(rs.read_rule_set_id))
                .map(|n| n.as_str())
                .unwrap_or("");
            serde_json::json!({
                "id": rs.read_rule_set_id,
                "read_rule_set_id": name,
                "rule_count": rs.rules.len(),
            })
        })
        .collect();

    let actions: Vec<_> = bundle
        .tactical_catalog()
        .actions
        .iter()
        .map(|p| {
            let steps: Vec<_> = p
                .steps
                .iter()
                .take(usize::from(p.step_count))
                .flatten()
                .enumerate()
                .map(|(step_idx, step)| {
                    let advance_on = match step.advance_on {
                        hoops_core::tactical_ir::CompiledStepAdvanceCond::ScreenPlanted { timeout_ds } => {
                            serde_json::json!({ "kind": "screen_planted", "timeout_ds": timeout_ds })
                        }
                        hoops_core::tactical_ir::CompiledStepAdvanceCond::ScreenContact { timeout_ds } => {
                            serde_json::json!({ "kind": "screen_contact", "timeout_ds": timeout_ds })
                        }
                        hoops_core::tactical_ir::CompiledStepAdvanceCond::PassCompleted { role_id, timeout_ds } => {
                            serde_json::json!({
                                "kind": "pass_completed",
                                "role": role_label(role_id),
                                "timeout_ds": timeout_ds,
                            })
                        }
                        hoops_core::tactical_ir::CompiledStepAdvanceCond::DhoHandoff { timeout_ds } => {
                            serde_json::json!({ "kind": "dho_handoff", "timeout_ds": timeout_ds })
                        }
                        hoops_core::tactical_ir::CompiledStepAdvanceCond::TimeoutDs { ds } => {
                            serde_json::json!({ "kind": "timeout_ds", "ds": ds })
                        }
                        hoops_core::tactical_ir::CompiledStepAdvanceCond::AdvantageCreated { timeout_ds } => {
                            serde_json::json!({ "kind": "advantage_created", "timeout_ds": timeout_ds })
                        }
                    };
                    let primitives: Vec<_> = step
                        .primitives
                        .iter()
                        .take(usize::from(step.primitive_count))
                        .flatten()
                        .map(|prim| match *prim {
                            hoops_core::tactical_ir::CompiledCoopPrimitive::BallScreen {
                                handler_role,
                                screener_role,
                                side,
                                roll_bias,
                                pop_bias,
                                angle_bias_rad,
                            } => serde_json::json!({
                                "kind": "ball_screen",
                                "handler": role_label(handler_role),
                                "screener": role_label(screener_role),
                                "side": side,
                                "roll_bias": roll_bias,
                                "pop_bias": pop_bias,
                                "angle_bias_rad": angle_bias_rad,
                            }),
                            hoops_core::tactical_ir::CompiledCoopPrimitive::Dho {
                                handler_role,
                                receiver_role,
                                fake_keep,
                            } => serde_json::json!({
                                "kind": "dho",
                                "handler": role_label(handler_role),
                                "receiver": role_label(receiver_role),
                                "fake_keep": fake_keep,
                            }),
                            hoops_core::tactical_ir::CompiledCoopPrimitive::OffBallScreen {
                                screener_role,
                                beneficiary_role,
                                style,
                            } => serde_json::json!({
                                "kind": "off_ball_screen",
                                "screener": role_label(screener_role),
                                "beneficiary": role_label(beneficiary_role),
                                "style": style,
                            }),
                            hoops_core::tactical_ir::CompiledCoopPrimitive::GhostSlip {
                                actor_role,
                                beneficiary_role,
                                pop_bias,
                            } => serde_json::json!({
                                "kind": "ghost_slip",
                                "actor": role_label(actor_role),
                                "beneficiary": role_label(beneficiary_role),
                                "pop_bias": pop_bias,
                            }),
                            hoops_core::tactical_ir::CompiledCoopPrimitive::PostSeal {
                                actor_role,
                                target_role,
                            } => serde_json::json!({
                                "kind": "post_seal",
                                "actor": role_label(actor_role),
                                "target": role_label(target_role),
                            }),
                            hoops_core::tactical_ir::CompiledCoopPrimitive::InboundClear {
                                inbounder_role,
                                primary_receiver_role,
                                safety_receiver_role,
                            } => serde_json::json!({
                                "kind": "inbound_clear",
                                "inbounder": role_label(inbounder_role),
                                "primary_receiver": role_label(primary_receiver_role),
                                "safety_receiver": role_label(safety_receiver_role),
                            }),
                        })
                        .collect();
                    let default_next = (step.default_next
                        != hoops_core::tactical_ir::ACTION_STEP_TERMINAL)
                        .then_some(step.default_next);
                    let branches: Vec<_> = step
                        .branches
                        .iter()
                        .take(usize::from(step.branch_count))
                        .flatten()
                        .map(|b| {
                            serde_json::json!({
                                "when": b.when,
                                "next_step": (b.next_step != hoops_core::tactical_ir::ACTION_STEP_TERMINAL)
                                    .then_some(b.next_step),
                            })
                        })
                        .collect();
                    serde_json::json!({
                        "step_index": step_idx,
                        "advance_on": advance_on,
                        "default_next": default_next,
                        "terminal": default_next.is_none(),
                        "branches": branches,
                        "primitives": primitives,
                    })
                })
                .collect();
            serde_json::json!({
                "action_id": p.name.as_str(),
                "min_shot_clock_ds": p.min_shot_clock_ds,
                "step_count": p.step_count,
                "steps": steps,
            })
        })
        .collect();

    let defenses: Vec<_> = bundle
        .defenses
        .iter()
        .map(|d| {
            serde_json::json!({
                "gameplan_id": d.gameplan_id.as_str(),
                "base_scheme": d.base_scheme,
                "pnr_rules": d.pnr_rules.len(),
            })
        })
        .collect();

    Json(serde_json::json!({
        "rules": rules,
        "teams": teams,
        "spacings": spacings,
        "read_rule_sets": read_rule_sets,
        "actions": actions,
        "defenses": defenses,
        "badges": bundle.badges.iter().map(|b| &b.badge_id).collect::<Vec<_>>(),
    }))
}

#[derive(Debug, Deserialize)]
pub struct CreateSimulationRequest {
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default = "default_rule")]
    pub rule_id: String,
    #[serde(default = "default_home")]
    pub home_team_id: String,
    #[serde(default = "default_away")]
    pub away_team_id: String,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default = "default_pace")]
    pub pace_multiplier: u8,
    #[serde(default)]
    pub home_participant_id: Option<String>,
    #[serde(default)]
    pub away_participant_id: Option<String>,
    #[serde(default)]
    pub max_ticks: Option<u32>,
    #[serde(default)]
    pub custom_init_spec_json: Option<MatchInitSpecV2>,
    #[serde(default)]
    pub home_decision: Option<TeamDecisionBinding>,
    #[serde(default)]
    pub away_decision: Option<TeamDecisionBinding>,
    #[serde(default)]
    pub referee_decision: Option<ModelDecisionBinding>,
    #[serde(default)]
    pub home_tactics: Option<TeamTacticsOverride>,
    #[serde(default)]
    pub away_tactics: Option<TeamTacticsOverride>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct TeamTacticsOverride {
    #[serde(default)]
    pub spacing_id: Option<String>,
    #[serde(default)]
    pub read_rule_set_id: Option<String>,
    #[serde(default)]
    pub defense_gameplan_id: Option<String>,
    #[serde(default)]
    pub pace: Option<u8>,
    #[serde(default)]
    pub full_court_press_clutch: Option<bool>,
    #[serde(default)]
    pub action_weights: Option<Vec<(String, f32)>>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ModelDecisionBinding {
    #[serde(default)]
    pub model_profile_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct TeamDecisionBinding {
    #[serde(default)]
    pub model_profile_id: Option<String>,
    #[serde(default)]
    pub kinds: Vec<String>,
    #[serde(default)]
    pub player_roster_indices: Option<Vec<u8>>,
}

fn default_mode() -> String {
    "live".to_owned()
}
fn default_rule() -> String {
    "nba".to_owned()
}
fn default_home() -> String {
    "boston_five_out".to_owned()
}
fn default_away() -> String {
    "mile_high_hub".to_owned()
}
fn default_seed() -> u64 {
    42
}
fn default_pace() -> u8 {
    1
}

async fn create_simulation_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateSimulationRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let claims = state.auth.extract_from_headers_or_query(&headers, None)?;
    if claims.role == Role::Spectator {
        return Err(ApiError::forbidden(
            "SpectatorCannotCreateMatch",
            "spectators cannot create simulations",
        ));
    }

    let sim_id = format!("sim_{}", Uuid::new_v4().simple());
    let mut init_spec = if let Some(spec) = req.custom_init_spec_json {
        spec
    } else {
        let mode_hash = if req.mode == "fast_batch" {
            StateHashMode::Disabled
        } else {
            StateHashMode::PerTickRolling
        };
        state
            .config_snapshot()
            .await
            .bundle
            .build_production_match_init_spec(
                &req.rule_id,
                &req.home_team_id,
                &req.away_team_id,
                req.seed,
                mode_hash,
            )
            .map_err(|e| ApiError::bad_request("InvalidMatchConfig", e.to_string()))?
    };
    if req.home_tactics.is_some() || req.away_tactics.is_some() {
        let snapshot = state.config_snapshot().await;
        if let Some(ov) = req.home_tactics.as_ref() {
            apply_team_tactics_override(&snapshot.bundle, &mut init_spec, 0, ov)?;
        }
        if let Some(ov) = req.away_tactics.as_ref() {
            apply_team_tactics_override(&snapshot.bundle, &mut init_spec, 1, ov)?;
        }
    }
    // Keep custom_init_spec_json & tactics-override callers aligned with production physics and config hashes.
    hoops_config::ensure_production_shot_kinematics(&mut init_spec)
        .map_err(|e| ApiError::bad_request("InvalidMatchConfig", e.to_string()))?;

    match req.mode.as_str() {
        "fast_batch" | "full_trace" => {
            let batch_mode = if req.mode == "fast_batch" {
                BatchMode::FastBatch
            } else {
                init_spec.state_hash_mode = StateHashMode::PerTickRolling;
                BatchMode::FullTrace
            };
            let kind = if batch_mode == BatchMode::FastBatch {
                SimulationKind::BatchFast
            } else {
                SimulationKind::BatchFullTrace
            };

            let pf_home = req.home_team_id.clone();
            let pf_away = req.away_team_id.clone();
            let entry = SimulationDirectoryEntry {
                sim_id: sim_id.clone(),
                kind,
                owner_user_id: claims.sub.clone(),
                home_participant_id: claims.sub.clone(),
                away_participant_id: "ai".to_owned(),
                rule_id: init_spec.ruleset.rule_id.clone(),
                home_team_id: init_spec.home_team.team_id.clone(),
                away_team_id: init_spec.away_team.team_id.clone(),
                pace_multiplier: 1,
                playback_paused: false,
                lease_epoch: 1,
                owner_node_id: "node-1".to_owned(),
                lifecycle: MatchLifecycleState::Running,
                abort_reason: None,
                archive_status: ArchiveStatus::ArchiveLiveHealthy,
                published_artifact_uri: None,
                published_replay_uri: None,
                published_debug_uri: None,
                score_home: 0,
                score_away: 0,
                quarter: 1,
                game_clock_ds: init_spec.ruleset.clocks.quarter_sec * 10,
                game_phase: 0,
                last_tick: 0,
                created_wall_ms: now_wall_ms(),
            };
            state.archive_store.insert_entry(entry);

            let out = run_batch_simulation(
                sim_id.clone(),
                batch_mode,
                init_spec,
                req.max_ticks,
                state.quotas.clone(),
                state.archive_store.clone(),
            )
            .await?;

            let summary_json = serde_json::json!({
                "sim_id": sim_id,
                "mode": req.mode,
                "home_team_id": pf_home,
                "away_team_id": pf_away,
                "total_ticks": out.record.total_ticks,
                "score_home": out.record.boxscore.home.score_official,
                "score_away": out.record.boxscore.away.score_official,
                "final_rolling_hash": out.record.final_rolling_hash,
                "directory": state.archive_store.get_entry(&sim_id),
            });

            retain_batch_result(&state, sim_id, out.record, out.guard).await;
            Ok((StatusCode::CREATED, Json(summary_json)))
        }
        "live" => {
            if !matches!(req.pace_multiplier, 1 | 2 | 4 | 5) {
                return Err(ApiError::bad_request(
                    "InvalidPaceMultiplier",
                    "pace_multiplier must be one of {1, 2, 4, 5}",
                ));
            }
            if state.live_handles.read().await.len() >= MAX_ACTIVE_LIVE_GAMES
                || state.wal.active_slots_count() >= MAX_TRACKED_WAL_SIM_SLOTS
                || state.quotas.live_pool.used() > LIVE_POOL_ADMIT_LIMIT_BYTES
            {
                return Err(ApiError::too_many(
                    "LiveCapacityReached",
                    "max concurrent live games or live pool admission ceiling reached",
                    2,
                ));
            }
            init_spec.state_hash_mode = StateHashMode::PerTickRolling;

            let home_pid = req.home_participant_id.unwrap_or_else(|| "*".to_owned());
            let away_pid = req.away_participant_id.unwrap_or_else(|| "*".to_owned());

            let entry = SimulationDirectoryEntry {
                sim_id: sim_id.clone(),
                kind: SimulationKind::Live,
                owner_user_id: claims.sub.clone(),
                home_participant_id: home_pid.clone(),
                away_participant_id: away_pid.clone(),
                rule_id: init_spec.ruleset.rule_id.clone(),
                home_team_id: init_spec.home_team.team_id.clone(),
                away_team_id: init_spec.away_team.team_id.clone(),
                pace_multiplier: req.pace_multiplier,
                playback_paused: false,
                lease_epoch: 1,
                owner_node_id: "node-1".to_owned(),
                lifecycle: MatchLifecycleState::Running,
                abort_reason: None,
                archive_status: ArchiveStatus::ArchiveLiveHealthy,
                published_artifact_uri: None,
                published_replay_uri: None,
                published_debug_uri: None,
                score_home: 0,
                score_away: 0,
                quarter: 1,
                game_clock_ds: init_spec.ruleset.clocks.quarter_sec * 10,
                game_phase: 0,
                last_tick: 0,
                created_wall_ms: now_wall_ms(),
            };
            state.archive_store.insert_entry(entry);

            let decision_router = build_decision_router(
                &state,
                req.home_decision.as_ref(),
                req.away_decision.as_ref(),
                req.referee_decision.as_ref(),
            )?;
            let (handle, actor_task) = spawn_live_match_with_clock(
                LiveMatchSpawnRequest {
                    sim_id: sim_id.clone(),
                    init_spec,
                    home_participant_id: home_pid,
                    away_participant_id: away_pid,
                    pace_multiplier: req.pace_multiplier,
                    quotas: state.quotas.clone(),
                    wal: state.wal.clone(),
                    archive_store: state.archive_store.clone(),
                    decision_router,
                },
                Arc::clone(&state.live_clock),
            )
            .await?;

            let resp_entry = state.archive_store.get_entry(&sim_id);
            state
                .live_handles
                .write()
                .await
                .insert(sim_id.clone(), handle);
            // Reap the handle as soon as the actor exits (natural finish, abort or lease
            // loss) so finished matches never hold an admission slot or Live quota.
            let reap_state = state.clone();
            let reap_id = sim_id.clone();
            tokio::spawn(async move {
                let record = actor_task.await.ok().flatten();
                reap_finished_live(&reap_state, reap_id, record).await;
            });
            Ok((
                StatusCode::CREATED,
                Json(serde_json::json!({
                    "sim_id": sim_id,
                    "mode": "live",
                    "pace_multiplier": req.pace_multiplier,
                    "ws_url": format!("/api/v1/ws/simulations/{sim_id}"),
                    "directory": resp_entry,
                })),
            ))
        }
        other => Err(ApiError::bad_request(
            "InvalidSimulationMode",
            format!("unknown mode '{other}', expected live|fast_batch|full_trace"),
        )),
    }
}

async fn list_simulations_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<SimulationDirectoryEntry>>, ApiError> {
    let _claims = state.auth.extract_from_headers_or_query(&headers, None)?;
    Ok(Json(state.archive_store.list_entries()))
}

async fn get_simulation_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<SimulationDirectoryEntry>, ApiError> {
    let claims = state.auth.extract_from_headers_or_query(&headers, None)?;
    let mut entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;
    if entry.lifecycle == MatchLifecycleState::Aborted {
        return Err(ApiError::gone(
            "MatchAborted",
            entry.abort_reason.unwrap_or_else(|| "aborted".to_owned()),
        ));
    }
    // Spoiler protection for live PvP before GameOver
    if entry.kind == SimulationKind::Live
        && entry.lifecycle != MatchLifecycleState::Finished
        && claims.role != Role::ServiceAdmin
    {
        entry.published_replay_uri = None;
        entry.published_debug_uri = None;
    }
    Ok(Json(entry))
}

/// Own-side coach sidecar visibility for archive responses (ARCH §10.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidecarPolicy {
    None,
    Own(u8),
    All,
}

impl SidecarPolicy {
    fn keep(self, side: u8) -> bool {
        match self {
            SidecarPolicy::None => false,
            SidecarPolicy::Own(own) => own == side,
            SidecarPolicy::All => true,
        }
    }
}

/// `SCD1` raw sidecar bundle: magic, `u32` record count, then 45-byte records in tick order.
pub fn encode_sidecar_bundle(sidecars: &[(u8, SelfCoachFrameSidecar)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + sidecars.len() * SELF_COACH_SIDECAR_BYTES);
    out.extend_from_slice(b"SCD1");
    out.extend_from_slice(&(sidecars.len() as u32).to_le_bytes());
    for (_, sc) in sidecars {
        out.extend_from_slice(&sc.to_bytes());
    }
    out
}

#[derive(Debug, Deserialize)]
struct FramesQuery {
    #[serde(default)]
    from_tick: Option<u32>,
    #[serde(default)]
    to_tick: Option<u32>,
    #[serde(default)]
    stream: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    token: Option<String>,
}

async fn frames_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    Query(q): Query<FramesQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let claims = state
        .auth
        .extract_from_headers_or_query(&headers, q.token.as_deref())?;
    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;

    if entry.kind == SimulationKind::BatchFast {
        return Err(ApiError::conflict(
            "ArtifactsDisabledInFastBatch",
            "FastBatch simulations do not write frame or replay artifacts",
        ));
    }
    if entry.lifecycle == MatchLifecycleState::Aborted {
        return Err(ApiError::gone(
            "MatchAborted",
            entry.abort_reason.unwrap_or_else(|| "aborted".to_owned()),
        ));
    }

    let want_debug = q.stream.as_deref() == Some("debug");
    if want_debug {
        if entry.lifecycle != MatchLifecycleState::Finished {
            return Err(ApiError::forbidden(
                "DebugStreamForbiddenBeforeMatchEnd",
                "debug frame stream is locked until GameOver",
            ));
        }
        if claims.role == Role::Spectator {
            return Err(ApiError::forbidden(
                "DebugStreamForbiddenForSpectator",
                "spectators cannot access AuthoritativeFull debug stream",
            ));
        }
    }
    // Own-side coach sidecars (ARCH §10.5): post-game raw bundle, same gating as the debug
    // stream, filtered to the requester's side.
    let want_coach = q.stream.as_deref() == Some("coach");
    if want_coach {
        if entry.lifecycle != MatchLifecycleState::Finished {
            return Err(ApiError::forbidden(
                "CoachStreamForbiddenBeforeMatchEnd",
                "coach sidecar stream is locked until GameOver",
            ));
        }
        if claims.role == Role::Spectator {
            return Err(ApiError::forbidden(
                "CoachStreamForbiddenForSpectator",
                "spectators cannot access own-side coach sidecars",
            ));
        }
    }
    // Which sidecars a requester may receive from a version-2 archive.
    let sidecar_policy: SidecarPolicy = match claims.role {
        Role::Home => SidecarPolicy::Own(0),
        Role::Away => SidecarPolicy::Own(1),
        Role::ServiceAdmin => SidecarPolicy::All,
        Role::Spectator => SidecarPolicy::None,
    };

    let want_raw = q.format.as_deref() == Some("raw");

    if claims
        .sim_id
        .as_deref()
        .is_some_and(|bound| bound != sim_id)
    {
        return Err(ApiError::forbidden(
            "SimTokenMismatch",
            "JWT sim_id does not match target match",
        ));
    }
    if entry.kind == SimulationKind::Live && matches!(claims.role, Role::Home | Role::Away) {
        check_participant_side(&claims, &entry)?;
    }

    if want_debug {
        let dbg_uri = entry.published_debug_uri.as_deref().ok_or_else(|| {
            ApiError::service_unavailable(
                "ArchiveFinalizingInProgress",
                "debug stream not ready",
                Some(1),
            )
        })?;
        let raw_bytes = state
            .archive_store
            .read_artifact_async(dbg_uri)
            .await
            .map_err(|e| ApiError::internal(format!("read debug artifact: {e}")))?;

        let (hdr, payload) = if raw_bytes.starts_with(b"HRW1") {
            // Live archives have no inline HPS1 header. Use the persisted match
            // spec, not mutable server configs or the evictable result cache.
            let uri = entry
                .published_replay_uri
                .as_deref()
                .ok_or_else(|| ApiError::internal("missing replay for raw debug archive"))?;
            let replay = state
                .archive_store
                .read_artifact_async(uri)
                .await
                .map_err(|e| ApiError::internal(format!("read debug archive spec: {e}")))?;
            let spec = HReplayContainer::from_bytes(&replay)
                .map_err(|e| ApiError::internal(format!("decode debug archive spec: {e}")))?
                .manifest
                .init_spec;
            (
                Hps1Header::from_init_spec(&spec, StreamVisibility::AuthoritativeFull),
                raw_bytes.as_slice(),
            )
        } else {
            let (len, rest) = raw_bytes
                .split_at_checked(4)
                .ok_or_else(|| ApiError::internal("missing debug bundle header size"))?;
            let hlen = u32::from_le_bytes(len.try_into().unwrap()) as usize;
            let (head, payload) = rest
                .split_at_checked(hlen)
                .ok_or_else(|| ApiError::internal("truncated debug bundle header"))?;
            let hdr = Hps1Header::from_bytes(head)
                .map_err(|e| ApiError::internal(format!("decode hps1: {e}")))?;
            (hdr, payload)
        };
        let (frames, dbg_frames, events) = decode_raw_stream(
            payload,
            hdr.roster_count,
            hdr.play_dict.len() as u16,
            hdr.def_dict.len() as u16,
        )
        .map_err(|e| ApiError::internal(format!("decode raw debug stream: {e}")))?;

        let lo = q.from_tick.unwrap_or(0);
        let hi = q.to_tick.unwrap_or(u32::MAX);
        let mut f_sub = Vec::new();
        let mut d_sub = Vec::new();
        for (i, f) in frames.iter().enumerate() {
            if f.tick >= lo && f.tick <= hi {
                f_sub.push(*f);
                if let Some(ref dv) = dbg_frames {
                    d_sub.push(dv[i]);
                }
            }
        }
        if f_sub.is_empty() && !frames.is_empty() {
            return Err(ApiError::range_not_satisfiable(
                "from_tick beyond archive",
                1,
            ));
        }
        let e_sub: Vec<_> = events
            .into_iter()
            .filter(|e| e.tick >= lo && e.tick <= hi)
            .collect();
        let bytes = decode_raw_bundle_for_browser(&hdr, &f_sub, Some(&d_sub), &e_sub);
        return Ok(binary_response(
            if q.from_tick.is_some() || q.to_tick.is_some() {
                StatusCode::PARTIAL_CONTENT
            } else {
                StatusCode::OK
            },
            bytes,
        ));
    }

    match &entry.archive_status {
        ArchiveStatus::ArchiveFailed { reason } => Err(ApiError::service_unavailable(
            "ArchiveFailed",
            format!("archive failed: {reason}"),
            None,
        )),
        ArchiveStatus::ArchiveComplete {
            published_artifact_uri,
            ..
        } => {
            if !want_coach && !want_raw && q.from_tick.is_none() && q.to_tick.is_none() {
                let keep = match sidecar_policy {
                    SidecarPolicy::None => ArchiveSidecars::None,
                    SidecarPolicy::Own(0) => ArchiveSidecars::Home,
                    SidecarPolicy::Own(_) => ArchiveSidecars::Away,
                    SidecarPolicy::All => ArchiveSidecars::All,
                };
                let store = Arc::clone(&state.archive_store);
                let uri = published_artifact_uri.clone();
                let out =
                    tokio::task::spawn_blocking(move || store.read_frame_projection(&uri, keep))
                        .await
                        .map_err(|e| ApiError::internal(format!("archive projection task: {e}")))?
                        .map_err(|e| ApiError::internal(format!("project zstd archive: {e}")))?;
                return Ok(binary_response(StatusCode::OK, out));
            }
            let zstd_bytes = state
                .archive_store
                .read_artifact_async(published_artifact_uri)
                .await
                .map_err(|e| ApiError::internal(format!("read archive: {e}")))?;
            if want_coach {
                let dec = decode_soa_zstd_archive_range(
                    &zstd_bytes,
                    q.from_tick.unwrap_or(0),
                    q.to_tick.unwrap_or(u32::MAX),
                )
                .map_err(|e| ApiError::internal(format!("decode zstd archive: {e}")))?;
                let kept: Vec<(u8, SelfCoachFrameSidecar)> = dec
                    .sidecars
                    .into_iter()
                    .filter(|(side, _)| sidecar_policy.keep(*side))
                    .collect();
                return Ok(binary_response(
                    StatusCode::OK,
                    encode_sidecar_bundle(&kept),
                ));
            }
            let dec = decode_soa_zstd_archive_range(
                &zstd_bytes,
                q.from_tick.unwrap_or(0),
                q.to_tick.unwrap_or(u32::MAX),
            )
            .map_err(|e| ApiError::internal(format!("decode zstd archive: {e}")))?;
            if dec.frames.is_empty() {
                return Err(ApiError::range_not_satisfiable(
                    "requested tick range not available",
                    1,
                ));
            }
            let out_bytes = if want_raw {
                decode_raw_bundle_for_browser(&dec.header, &dec.frames, None, &dec.events)
            } else {
                encode_soa_zstd_archive(&dec.header, &dec.frames, &dec.events, 3)
                    .map_err(|e| ApiError::internal(format!("encode slice: {e}")))?
            };
            let st = if q.from_tick.is_some() || q.to_tick.is_some() {
                StatusCode::PARTIAL_CONTENT
            } else {
                StatusCode::OK
            };
            Ok(binary_response(st, out_bytes))
        }
        _ => {
            // Live match running or finalizing: assemble from actor snapshot + sealed chunks
            if let Some(handle) = state.live_handles.read().await.get(&sim_id).cloned() {
                let lo = q.from_tick.unwrap_or(0);
                let hi = q.to_tick.unwrap_or(u32::MAX);
                let range = handle.query_frame_range(lo, hi).await?;
                let mut all_f = Vec::new();
                for (start, count, c_path) in &range.sealed_chunk_paths {
                    if *start > hi || start.saturating_add(u32::from(*count).saturating_sub(1)) < lo
                    {
                        continue;
                    }
                    if let Ok(b) = state.archive_store.read_artifact_async(c_path).await {
                        if let Ok(dec) = decode_soa_zstd_archive_range(&b, lo, hi) {
                            all_f.extend(dec.frames);
                        }
                    }
                }
                all_f.extend(range.tail_frames);
                all_f.sort_by_key(|f| f.tick);
                all_f.dedup_by_key(|f| f.tick);

                let sliced_f: Vec<_> = all_f
                    .into_iter()
                    .filter(|f| f.tick >= lo && f.tick <= hi)
                    .collect();
                if sliced_f.is_empty() {
                    return Err(ApiError::range_not_satisfiable(
                        "requested tick range not yet simulated",
                        1,
                    ));
                }
                let bytes = if want_raw {
                    decode_raw_bundle_for_browser(&range.header_pub, &sliced_f, None, &range.events)
                } else {
                    encode_soa_zstd_archive(&range.header_pub, &sliced_f, &range.events, 3)
                        .map_err(|e| ApiError::internal(format!("encode zstd: {e}")))?
                };
                return Ok(binary_response(StatusCode::PARTIAL_CONTENT, bytes));
            }
            Err(ApiError::service_unavailable(
                "ArchiveFinalizingInProgress",
                "frames finalizing",
                Some(1),
            ))
        }
    }
}

async fn replay_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    Query(q): Query<FramesQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let claims = state
        .auth
        .extract_from_headers_or_query(&headers, q.token.as_deref())?;
    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;

    if entry.kind == SimulationKind::BatchFast {
        return Err(ApiError::conflict(
            "ArtifactsDisabledInFastBatch",
            "FastBatch simulations have no .hreplay artifact",
        ));
    }
    if entry.lifecycle == MatchLifecycleState::Aborted {
        return Err(ApiError::gone(
            "MatchAborted",
            entry.abort_reason.unwrap_or_else(|| "aborted".to_owned()),
        ));
    }
    if entry.kind == SimulationKind::Live
        && entry.lifecycle != MatchLifecycleState::Finished
        && claims.role != Role::ServiceAdmin
    {
        return Err(ApiError::forbidden(
            "MatchNotFinished",
            "PvP replay is locked until GameOver",
        ));
    }

    let replay_uri = match &entry.archive_status {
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
        _ => None,
    };

    let Some(uri) = replay_uri else {
        return Err(ApiError::service_unavailable(
            "ReplayFinalizingInProgress",
            "replay artifact finalizing",
            Some(1),
        ));
    };
    let bytes = state
        .archive_store
        .read_artifact_async(&uri)
        .await
        .map_err(|e| ApiError::internal(format!("read replay: {e}")))?;
    Ok(binary_response(StatusCode::OK, bytes))
}

fn published_frames_uri(entry: &SimulationDirectoryEntry) -> Option<&str> {
    match &entry.archive_status {
        ArchiveStatus::ArchiveComplete {
            published_artifact_uri,
            ..
        } if entry.lifecycle == MatchLifecycleState::Finished => Some(published_artifact_uri),
        _ => None,
    }
}

async fn use_finished_frames<T: Send + 'static>(
    state: &AppState,
    uri: &str,
    project: impl FnOnce(SoaArchiveDecoded) -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    let store = Arc::clone(&state.archive_store);
    let uri = uri.to_owned();
    tokio::task::spawn_blocking(move || {
        let bytes = store
            .read_artifact(&uri)
            .map_err(|e| ApiError::internal(format!("read published frames: {e}")))?;
        let decoded = decode_soa_zstd_archive_range(&bytes, 0, u32::MAX)
            .map_err(|e| ApiError::internal(format!("decode published frames: {e}")))?;
        if decoded.header.stream_visibility != StreamVisibility::PublicOnly {
            return Err(ApiError::internal("expected a public archive header"));
        }
        project(decoded)
    })
    .await
    .map_err(|e| ApiError::internal(format!("finished archive query task: {e}")))?
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    #[serde(default)]
    after_event_seq: u64,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    token: Option<String>,
}

async fn events_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    Query(q): Query<EventsQuery>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _claims = state
        .auth
        .extract_from_headers_or_query(&headers, q.token.as_deref())?;
    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;
    if entry.kind == SimulationKind::BatchFast {
        return Err(ApiError::conflict(
            "ArtifactsDisabledInFastBatch",
            "FastBatch simulations do not retain event logs",
        ));
    }

    let mut query_err = None;
    let live_handle = { state.live_handles.read().await.get(&sim_id).cloned() };
    // Live poll hot view: only the events after the watermark are cloned by the actor.
    let live_view = if let Some(handle) = live_handle {
        match handle.query_live_view(q.after_event_seq, q.limit).await {
            Ok(view) => Some((view.events, view.chain_events)),
            Err(err) => {
                query_err = Some(err);
                None
            }
        }
    } else {
        None
    };
    let mut chain_events: Vec<hoops_core::engine::l3_cognition::ChainTransitionEvent> = Vec::new();
    let items: Vec<(GameRecordEventV1, String)> = if let Some((items, ce)) = live_view {
        chain_events = ce;
        items
    } else if let Some((events, ce)) = {
        let results = state.batch_results.read().await;
        results
            .get(&sim_id)
            .map(|b| (b.record.events.clone(), b.record.chain_events.clone()))
    } {
        chain_events = ce;
        events
    } else if let Some(uri) = published_frames_uri(&entry) {
        use_finished_frames(&state, uri, |decoded| {
            let mut context = PbpZhContext::default();
            Ok(decoded
                .events
                .into_iter()
                .map(|ev| {
                    let text = context.render(&decoded.header, &ev);
                    (ev, text)
                })
                .collect())
        })
        .await?
    } else if let Some(err) = query_err {
        return Err(err);
    } else {
        Vec::new()
    };

    let start = items.partition_point(|(ev, _)| ev.event_seq <= q.after_event_seq);
    let start = q.limit.map_or(start, |limit| {
        start.max(items.len().saturating_sub(limit.min(1_000)))
    });
    let filtered: Vec<_> = items
        .into_iter()
        .skip(start)
        .map(|(ev, pbp_zh)| {
            serde_json::json!({
                "event_seq": ev.event_seq,
                "tick": ev.tick,
                "quarter": ev.quarter,
                "game_clock_ds": ev.game_clock_ds,
                "shot_clock_ds": ev.shot_clock_ds,
                "event": ev,
                "pbp_zh": pbp_zh,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({
        "sim_id": sim_id,
        "events": filtered,
        "chain_events": chain_events,
    })))
}

#[derive(Debug, Deserialize)]
struct NarrativeQuery {
    #[serde(default)]
    from_tick: u32,
    #[serde(default)]
    to_tick: Option<u32>,
    #[serde(default)]
    token: Option<String>,
}

/// Post-game narrative (ARCH §10.5): 30 ds context segments with dead-ball text, derived from
/// the event log only. Locked until GameOver for live PvP, like the replay endpoint.
async fn narrative_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    Query(q): Query<NarrativeQuery>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let claims = state
        .auth
        .extract_from_headers_or_query(&headers, q.token.as_deref())?;
    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;
    if entry.kind == SimulationKind::BatchFast {
        return Err(ApiError::conflict(
            "ArtifactsDisabledInFastBatch",
            "FastBatch simulations do not retain event logs",
        ));
    }
    if entry.kind == SimulationKind::Live
        && entry.lifecycle != MatchLifecycleState::Finished
        && claims.role != Role::ServiceAdmin
    {
        return Err(ApiError::forbidden(
            "MatchNotFinished",
            "narrative is locked until GameOver",
        ));
    }
    let mut query_err = None;
    let live_handle = { state.live_handles.read().await.get(&sim_id).cloned() };
    let live_narrative = if let Some(handle) = live_handle {
        match handle.query_state().await {
            Ok(snap) => Some((
                snap.header_pub,
                snap.events.into_iter().map(|(ev, _)| ev).collect(),
            )),
            Err(err) => {
                query_err = Some(err);
                None
            }
        }
    } else {
        None
    };
    let (header, events): (Hps1Header, Vec<GameRecordEventV1>) = if let Some(pair) = live_narrative
    {
        pair
    } else if let Some(pair) = {
        let results = state.batch_results.read().await;
        results.get(&sim_id).map(|b| {
            let header = b.record.header_pub.clone().ok_or_else(|| {
                ApiError::not_found("SimulationNotFound", format!("no header for {sim_id}"))
            })?;
            Ok::<_, ApiError>((
                header,
                b.record.events.iter().map(|(ev, _)| ev.clone()).collect(),
            ))
        })
    } {
        pair?
    } else if let Some(uri) = published_frames_uri(&entry) {
        use_finished_frames(&state, uri, |decoded| Ok((decoded.header, decoded.events))).await?
    } else if let Some(err) = query_err {
        return Err(err);
    } else {
        return Err(ApiError::not_found(
            "SimulationNotFound",
            format!("unknown simulation {sim_id}"),
        ));
    };
    let to_tick = q.to_tick.unwrap_or(u32::MAX);
    let segments: Vec<_> = TacticalPbpNarrator::narrate(&header, &events)
        .into_iter()
        .filter(|seg| seg.end_tick >= q.from_tick && seg.start_tick <= to_tick)
        .collect();
    Ok(Json(serde_json::json!({
        "sim_id": sim_id,
        "from_tick": q.from_tick,
        "to_tick": to_tick,
        "segments": segments,
    })))
}

async fn boxscore_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<LiveBoxScoreState>, ApiError> {
    let _claims = state.auth.extract_from_headers_or_query(&headers, None)?;
    let mut query_err = None;
    let live_handle = { state.live_handles.read().await.get(&sim_id).cloned() };
    // Live poll hot view: the boxscore alone, not the full actor snapshot.
    if let Some(handle) = live_handle {
        match handle.query_live_view(u64::MAX, None).await {
            Ok(view) => return Ok(Json(view.boxscore)),
            Err(err) => query_err = Some(err),
        }
    }
    if let Some(b) = state.batch_results.read().await.get(&sim_id) {
        return Ok(Json(b.record.boxscore.clone()));
    }
    if let Some(entry) = state.archive_store.get_entry(&sim_id) {
        if let Some(uri) = published_frames_uri(&entry) {
            let replay_uri = entry
                .published_replay_uri
                .clone()
                .ok_or_else(|| ApiError::internal("missing replay for finished boxscore"))?;
            let store = Arc::clone(&state.archive_store);
            return use_finished_frames(&state, uri, move |decoded| {
                let bytes = store
                    .read_artifact(&replay_uri)
                    .map_err(|e| ApiError::internal(format!("read finished boxscore spec: {e}")))?;
                let spec = HReplayContainer::from_bytes(&bytes)
                    .map_err(|e| ApiError::internal(format!("decode finished boxscore spec: {e}")))?
                    .manifest
                    .init_spec;
                let mut boxscore = LiveBoxScoreState::from_init_spec(&spec);
                let mut events = decoded.events.iter().peekable();
                for frame in &decoded.frames {
                    boxscore.on_frame(frame);
                    while events.peek().is_some_and(|event| event.tick <= frame.tick) {
                        boxscore.apply_event(events.next().unwrap());
                    }
                }
                for event in events {
                    boxscore.apply_event(event);
                }
                Ok(Json(boxscore))
            })
            .await;
        }
    }
    if let Some(err) = query_err {
        return Err(err);
    }
    Err(ApiError::not_found(
        "SimulationNotFound",
        format!("unknown simulation {sim_id}"),
    ))
}

async fn submit_command_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ExternalCommandRequest>,
) -> Result<(StatusCode, Json<SessionTransportEvent>), ApiError> {
    let claims = state.auth.extract_from_headers_or_query(&headers, None)?;
    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;
    if entry.kind != SimulationKind::Live {
        return Err(ApiError::forbidden(
            "CommandsOnlyInLiveMode",
            "Batch simulations do not accept runtime coach commands",
        ));
    }
    let side = check_participant_side(&claims, &entry)?;
    let handle = state
        .live_handles
        .read()
        .await
        .get(&sim_id)
        .cloned()
        .ok_or_else(|| ApiError::gone("MatchActorStopped", "live match actor not running"))?;

    let ingress = req.into_ingress_command(side)?;
    let reply = handle.submit_command(ingress).await?;
    let status = match &reply {
        SessionTransportEvent::CommandAccepted { .. } => StatusCode::OK,
        SessionTransportEvent::IngressCommandRejected { reason_code, .. } => {
            if *reason_code == CommandRejectReason::MatchAlreadyEnded as u16
                || *reason_code == CommandRejectReason::IdempotencyPayloadMismatch as u16
            {
                StatusCode::CONFLICT
            } else {
                StatusCode::BAD_REQUEST
            }
        }
        _ => StatusCode::OK,
    };
    Ok((status, Json(reply)))
}

#[derive(Debug, Deserialize)]
struct PlaybackRequest {
    paused: bool,
}

async fn set_playback_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<PlaybackRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let claims = state.auth.extract_from_headers_or_query(&headers, None)?;
    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;
    check_participant_side(&claims, &entry)?;
    if claims.sub != entry.owner_user_id {
        return Err(ApiError::forbidden(
            "NotSimulationOwner",
            "only the match owner may pause or resume live simulation",
        ));
    }
    if entry.kind != SimulationKind::Live || entry.lifecycle != MatchLifecycleState::Running {
        return Err(ApiError::conflict(
            "LivePlaybackUnavailable",
            "playback control requires a running live simulation",
        ));
    }
    let handle = state
        .live_handles
        .read()
        .await
        .get(&sim_id)
        .cloned()
        .ok_or_else(|| ApiError::gone("MatchActorStopped", "simulation actor has terminated"))?;
    let (paused, tick) = handle.set_playback_paused(req.paused).await?;
    Ok(Json(serde_json::json!({"paused": paused, "tick": tick})))
}

#[derive(Debug, Deserialize)]
struct ForfeitRequest {
    client_request_id: u64,
}

async fn forfeit_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<ForfeitRequest>,
) -> Result<Json<SessionTransportEvent>, ApiError> {
    let claims = state.auth.extract_from_headers_or_query(&headers, None)?;
    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;
    if entry.kind != SimulationKind::Live {
        return Err(ApiError::forbidden(
            "ForfeitOnlyForLivePvp",
            "forfeit is only valid for Live PvP matches",
        ));
    }
    let side = check_participant_side(&claims, &entry)?;
    if entry.lifecycle == MatchLifecycleState::Finished {
        // Still pass through actor so AlreadyAccepted idempotency returns cleanly, else 409
    }
    let handle = state
        .live_handles
        .read()
        .await
        .get(&sim_id)
        .cloned()
        .ok_or_else(|| ApiError::conflict("MatchAlreadyEnded", "match already ended"))?;

    let ext = ExternalCommandRequest {
        client_request_id: req.client_request_id,
        apply_at_tick: None,
        phase: Some(0),
        command: ExternalCoachCommand::ForfeitMatch,
    };
    let ingress = ext.into_ingress_command(side)?;
    let reply = handle.forfeit(ingress).await?;
    match &reply {
        SessionTransportEvent::CommandAccepted { .. } => Ok(Json(reply)),
        SessionTransportEvent::IngressCommandRejected {
            reason_code,
            reason,
            ..
        } => {
            if *reason_code == CommandRejectReason::MatchAlreadyEnded as u16
                || *reason_code == CommandRejectReason::IdempotencyPayloadMismatch as u16
            {
                Err(ApiError::conflict(
                    "MatchAlreadyEndedOrMismatch",
                    reason.clone(),
                ))
            } else {
                Err(ApiError::bad_request("ForfeitRejected", reason.clone()))
            }
        }
        _ => Ok(Json(reply)),
    }
}

async fn delete_simulation_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let claims = state.auth.extract_from_headers_or_query(&headers, None)?;
    let entry = state
        .archive_store
        .get_entry(&sim_id)
        .ok_or_else(|| ApiError::not_found("SimulationNotFound", format!("unknown {sim_id}")))?;

    if entry.kind == SimulationKind::Live && claims.role != Role::ServiceAdmin {
        return Err(ApiError::forbidden(
            "UseForfeitForLivePvp",
            "Live PvP participants cannot delete the match; use POST /forfeit instead",
        ));
    }

    if entry.lifecycle != MatchLifecycleState::Running && claims.role != Role::ServiceAdmin {
        return Err(ApiError::conflict(
            "SimulationAlreadyTerminated",
            "cannot cancel an already finished simulation",
        ));
    }

    if claims.role != Role::ServiceAdmin && claims.sub != entry.owner_user_id {
        return Err(ApiError::forbidden(
            "NotSimulationOwner",
            "only the Batch initiator or ServiceAdmin may delete",
        ));
    }

    if let Some(handle) = state.live_handles.write().await.remove(&sim_id) {
        let _ = handle
            .ctrl_tx
            .send(crate::live_actor::ActorControlMsg::FenceLoseLease)
            .await;
    }
    state.batch_results.write().await.remove(&sim_id);

    Ok(Json(serde_json::json!({
        "deleted": true,
        "sim_id": sim_id,
    })))
}

fn check_participant_side(
    claims: &Claims,
    entry: &SimulationDirectoryEntry,
) -> Result<CommandSide, ApiError> {
    if let Some(ref b) = claims.sim_id {
        if b != &entry.sim_id {
            return Err(ApiError::forbidden(
                "SimTokenMismatch",
                "JWT sim_id does not match target match",
            ));
        }
    }
    match claims.role {
        Role::Home => {
            if entry.home_participant_id == "*" || entry.home_participant_id == claims.sub {
                Ok(CommandSide::Home)
            } else {
                Err(ApiError::forbidden(
                    "NotHomeParticipant",
                    "caller is not bound as Home coach",
                ))
            }
        }
        Role::Away => {
            if entry.away_participant_id == "*" || entry.away_participant_id == claims.sub {
                Ok(CommandSide::Away)
            } else {
                Err(ApiError::forbidden(
                    "NotAwayParticipant",
                    "caller is not bound as Away coach",
                ))
            }
        }
        _ => Err(ApiError::forbidden(
            "RoleNotParticipant",
            "only Home/Away match participants may execute this action",
        )),
    }
}

fn binary_response(status: StatusCode, bytes: impl Into<Body>) -> Response {
    let mut resp = Response::new(bytes.into());
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    resp
}

pub fn _unused_helpers_routes(sc: u16, spec: &MatchInitSpecV2) -> bool {
    decode_shot_clock_opt(sc).is_ok() && !spec.to_canonical_le_bytes().is_empty()
}

fn build_decision_router(
    state: &AppState,
    home: Option<&TeamDecisionBinding>,
    away: Option<&TeamDecisionBinding>,
    referee: Option<&ModelDecisionBinding>,
) -> Result<hoops_core::DecisionRouter, ApiError> {
    let mut router = hoops_core::DecisionRouter::default();
    let rt_handle = tokio::runtime::Handle::current();

    let resolve_provider = |profile_id_opt: Option<&str>| -> Result<Option<Arc<dyn hoops_core::DecisionProvider>>, ApiError> {
        let Some(profile_id) = profile_id_opt
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "code")
        else {
            return Ok(None);
        };
        let cfg = state.model_store.get(profile_id).ok_or_else(|| {
            ApiError::bad_request(
                "UnknownModelProfile",
                format!("decision model profile '{profile_id}' not found"),
            )
        })?;
        Ok(Some(crate::llm::ModelDecisionProvider::new(
            cfg,
            state.http_client.clone(),
            rt_handle.clone(),
        )))
    };

    for (side, binding_opt) in [
        (hoops_core::decision::TeamSide::Home, home),
        (hoops_core::decision::TeamSide::Away, away),
    ] {
        let Some(binding) = binding_opt else { continue };
        let Some(provider) = resolve_provider(binding.model_profile_id.as_deref())? else {
            continue;
        };
        let roster_indices = binding
            .player_roster_indices
            .as_deref()
            .filter(|v| !v.is_empty());

        if binding.kinds.is_empty() {
            if let Some(indices) = roster_indices {
                for &roster_idx in indices {
                    for kind in [
                        hoops_core::DecisionKind::OnBallDecision,
                        hoops_core::DecisionKind::OffBallDecision,
                        hoops_core::DecisionKind::DefensiveDecision,
                    ] {
                        router.set_player_provider(side, roster_idx, kind, Arc::clone(&provider));
                    }
                }
            } else {
                router.set_side_provider(side, provider);
            }
        } else {
            for k_name in &binding.kinds {
                let kind = hoops_core::DecisionKind::from_name(k_name).ok_or_else(|| {
                    ApiError::bad_request(
                        "InvalidDecisionKind",
                        format!("unknown decision kind '{k_name}'"),
                    )
                })?;
                if let Some(indices) = roster_indices {
                    for &roster_idx in indices {
                        router.set_player_provider(side, roster_idx, kind, Arc::clone(&provider));
                    }
                } else {
                    router.set_scoped_provider(side, kind, Arc::clone(&provider));
                }
            }
        }
    }

    if let Some(ref_binding) = referee {
        if let Some(provider) = resolve_provider(ref_binding.model_profile_id.as_deref())? {
            router.set_referee_provider(provider);
        }
    }

    Ok(router)
}

async fn list_models_handler(State(state): State<AppState>) -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "models": state.model_store.list_public(),
        "protocols": [
            { "id": "systemone", "label": "System One (/v1/systemone)", "default_base_url": "https://api.typesafe.ai" },
            { "id": "openai", "label": "OpenAI (/v1/chat/completions)", "default_base_url": "https://api.openai.com" },
            { "id": "openai_decisions", "label": "OpenAI Decisions (/v1/decisions)", "default_base_url": "https://api.openai.com" },
            { "id": "gemini", "label": "Google Gemini (generateContent)", "default_base_url": "https://generativelanguage.googleapis.com" },
            { "id": "anthropic", "label": "Anthropic (/v1/messages)", "default_base_url": "https://api.anthropic.com" },
            { "id": "openai_compatible", "label": "OpenAI Compatible Gateway", "default_base_url": "http://localhost:8000" }
        ],
        "decision_kinds": hoops_core::DecisionKind::ALL.iter().map(|k| k.as_str()).collect::<Vec<_>>()
    }))
}

async fn upsert_model_handler(
    State(state): State<AppState>,
    Json(payload): Json<crate::llm::ModelProfileConfig>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let saved = state
        .model_store
        .upsert(payload)
        .map_err(|e| ApiError::bad_request("InvalidModelConfig", e))?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({ "model": saved })),
    ))
}

async fn update_model_handler(
    State(state): State<AppState>,
    Path(model_id): Path<String>,
    Json(mut payload): Json<crate::llm::ModelProfileConfig>,
) -> Result<Json<serde_json::Value>, ApiError> {
    payload.id = model_id;
    let saved = state
        .model_store
        .upsert(payload)
        .map_err(|e| ApiError::bad_request("InvalidModelConfig", e))?;
    Ok(Json(serde_json::json!({ "model": saved })))
}

async fn delete_model_handler(
    State(state): State<AppState>,
    Path(model_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let deleted = state
        .model_store
        .delete(&model_id)
        .map_err(|e| ApiError::internal(format!("failed to delete model: {e}")))?;
    if !deleted {
        return Err(ApiError::not_found(
            "ModelNotFound",
            "model profile not found",
        ));
    }
    Ok(Json(serde_json::json!({ "deleted": true, "id": model_id })))
}

async fn test_model_draft_handler(
    State(state): State<AppState>,
    Json(mut payload): Json<crate::llm::ModelProfileConfig>,
) -> Json<crate::llm::ModelTestResult> {
    if payload.api_key.trim().is_empty() && !payload.id.trim().is_empty() {
        if let Some(existing) = state.model_store.get(&payload.id) {
            payload.api_key = existing.api_key;
        }
    }
    Json(crate::llm::test_model_profile(&state.http_client, &payload).await)
}

async fn test_model_saved_handler(
    State(state): State<AppState>,
    Path(model_id): Path<String>,
) -> Result<Json<crate::llm::ModelTestResult>, ApiError> {
    let cfg = state
        .model_store
        .get(&model_id)
        .ok_or_else(|| ApiError::not_found("ModelNotFound", "model profile not found"))?;
    Ok(Json(
        crate::llm::test_model_profile(&state.http_client, &cfg).await,
    ))
}

async fn decisions_handler(
    State(state): State<AppState>,
    Path(sim_id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let handles = state.live_handles.read().await;
    if let Some(handle) = handles.get(&sim_id) {
        let records = handle.decision_tape.read().unwrap().clone();
        return Ok(Json(serde_json::json!({
            "sim_id": sim_id,
            "count": records.len(),
            "decisions": records,
        })));
    }
    Ok(Json(serde_json::json!({
        "sim_id": sim_id,
        "count": 0,
        "decisions": [],
    })))
}

fn apply_team_tactics_override(
    bundle: &ConfigBundle,
    spec: &mut MatchInitSpecV2,
    side: usize,
    ov: &TeamTacticsOverride,
) -> Result<(), ApiError> {
    let team_snap = if side == 0 {
        &mut spec.home_team
    } else {
        &mut spec.away_team
    };
    if let Some(pace) = ov.pace {
        team_snap.tactics.pace = pace.clamp(10, 100);
    }
    if let Some(fcp) = ov.full_court_press_clutch {
        team_snap.tactics.full_court_press_clutch = fcp;
    }
    let Some(catalog) = spec.tactical_catalog.as_mut() else {
        return Ok(());
    };
    let Some(gameplan) = catalog.team_gameplans.get_mut(side) else {
        return Ok(());
    };
    if let Some(def_id) = ov.defense_gameplan_id.as_deref().filter(|s| !s.is_empty()) {
        let idx = spec
            .defenses
            .iter()
            .position(|d| d.gameplan_id.as_str() == def_id)
            .ok_or_else(|| {
                ApiError::bad_request(
                    "InvalidTacticsOverride",
                    format!("unknown defense_gameplan_id: {def_id}"),
                )
            })?;
        gameplan.defense_gameplan_id = idx as u16;
    }
    let resolved_spacing = if let Some(sp_id) = ov.spacing_id.as_deref().filter(|s| !s.is_empty()) {
        let idx = bundle
            .spacing_names()
            .iter()
            .position(|name| name == sp_id)
            .ok_or_else(|| {
                ApiError::bad_request(
                    "InvalidTacticsOverride",
                    format!("unknown spacing_id: {sp_id}"),
                )
            })?;
        Some(idx as u16)
    } else {
        None
    };
    let resolved_read_set = if let Some(rs_id) = ov.read_rule_set_id.as_deref().filter(|s| !s.is_empty()) {
        let idx = bundle
            .read_rule_set_names()
            .iter()
            .position(|name| name == rs_id)
            .ok_or_else(|| {
                ApiError::bad_request(
                    "InvalidTacticsOverride",
                    format!("unknown read_rule_set_id: {rs_id}"),
                )
            })?;
        Some(idx as u16)
    } else {
        None
    };
    let resolved_actions = if let Some(weights) = ov.action_weights.as_ref() {
        let mut compiled = Vec::new();
        for (action_name, weight) in weights {
            if !weight.is_finite() || *weight <= 0.0 {
                continue;
            }
            let act = catalog
                .actions
                .iter()
                .find(|a| a.name.as_str() == action_name.as_str())
                .ok_or_else(|| {
                    ApiError::bad_request(
                        "InvalidTacticsOverride",
                        format!("unknown action_id: {action_name}"),
                    )
                })?;
            compiled.push((act.action_id, *weight));
        }
        if compiled.is_empty() {
            None
        } else {
            Some(compiled)
        }
    } else {
        None
    };
    let profile_idx = gameplan
        .situational_profiles
        .iter()
        .position(|p| p.situation == hoops_core::GameSituation::RegularHalfcourt)
        .or_else(|| (!gameplan.situational_profiles.is_empty()).then_some(0));
    if let Some(profile) = profile_idx.and_then(|idx| gameplan.situational_profiles.get_mut(idx)) {
        if let Some(sp) = resolved_spacing {
            profile.spacing_id = sp;
        }
        if let Some(rs) = resolved_read_set {
            profile.read_rule_set_id = rs;
        }
        if let Some(actions) = resolved_actions {
            profile.action_weights = actions;
        }
    }
    catalog
        .validate()
        .map_err(|e| ApiError::bad_request("InvalidTacticsOverride", e.to_string()))?;
    Ok(())
}
