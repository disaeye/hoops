use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use futures_util::{SinkExt, StreamExt};
use hoops_config::ConfigBundle;
use hoops_core::{CanonicalLeBytes, MatchInitSpecV2, PlayerCoachCommand, StateHashMode};
use hoops_output::{decode_soa_zstd_archive, HReplayContainer};
use http_body_util::BodyExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message as WsMsg;
use tower::ServiceExt;

use hoops_server::archive_store::ArchiveStore;
use hoops_server::quota::ByteQuotaPool;
use hoops_server::{
    build_router, build_state, ArchiveStatus, CasOutcome, ServerConfig, SharedDurableWalStore,
};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new(label: &str) -> Self {
        let p = repo_root()
            .join("target/server-tests")
            .join(format!("{label}_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn test_config(name: &str) -> (ServerConfig, TempTestDir) {
    let tmp = TempTestDir::new(name);
    let root = repo_root();
    let cfg = ServerConfig {
        bind: "127.0.0.1:0".to_owned(),
        configs_dir: root.join("configs"),
        viewer_dir: root.join("viewer"),
        data_dir: tmp.path().to_path_buf(),
        jwt_secret: "test-secret-key".to_owned(),
        allow_demo_auth: false,
        dev_reload: false,
    };
    (cfg, tmp)
}

#[cfg(unix)]
#[tokio::test]
async fn dev_reload_is_validated_and_only_changes_future_matches() {
    let (mut cfg, tmp) = test_config("dev_reload");
    let configs = tmp.path().join("configs");
    for dir in [
        "rules",
        "tunables",
        "badges",
        "playbooks",
        "defenses",
        "teams",
    ] {
        std::fs::create_dir_all(configs.join(dir)).unwrap();
        for file in std::fs::read_dir(cfg.configs_dir.join(dir)).unwrap() {
            let file = file.unwrap();
            if file.path().extension().is_some_and(|ext| ext == "toml") {
                std::fs::copy(file.path(), configs.join(dir).join(file.file_name())).unwrap();
            }
        }
    }
    cfg.configs_dir = configs.clone();
    let normal = build_state(cfg.clone()).await.unwrap();
    assert_eq!(
        normal.reload_dev_config().await.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    let mut modified_clone = normal.clone();
    modified_clone.config.dev_reload = true;
    assert_eq!(
        modified_clone.reload_dev_config().await.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied,
        "a clone cannot enable reload on a production state"
    );
    drop(modified_clone);
    drop(normal);
    cfg.dev_reload = true;
    let mut remote = cfg.clone();
    remote.bind = "0.0.0.0:0".to_owned();
    assert!(build_state(remote).await.is_err());
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state.clone());
    let request = |method: &'static str, uri: &'static str, body: &'static str| {
        let req = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::AUTHORIZATION,
                format!(
                    "Bearer {}",
                    state
                        .auth
                        .issue_token("coach".into(), hoops_server::Role::Home, None, 3600)
                        .unwrap()
                ),
            )
            .body(Body::from(body))
            .unwrap();
        app.clone().oneshot(req)
    };
    let start = || async {
        let res = request("POST", "/api/v1/simulations", r#"{"mode":"live"}"#)
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let json: serde_json::Value =
            serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        let id = json["sim_id"].as_str().unwrap();
        state.live_handles.read().await.get(id).unwrap().clone()
    };
    let mut redirected = state.clone();
    redirected.config.configs_dir = tmp.path().join("nonexistent-override");
    redirected.reload_dev_config().await.unwrap();
    let old = start().await;
    let old_quarter = old.init_spec.ruleset.clocks.quarter_sec;
    let rules = configs.join("rules/nba.toml");
    let original = std::fs::read_to_string(&rules).unwrap();
    let updated = original.replace("quarter_sec = 720", "quarter_sec = 600");
    assert_ne!(original, updated);
    let snapshot = state.config_snapshot().await;
    let old_usage = state.quotas.config_cache_pool.used();
    let available = state.quotas.config_cache_pool.cap() - old_usage;
    let reserve = state
        .quotas
        .config_cache_pool
        .try_reserve(available)
        .unwrap();
    assert!(
        state.reload_dev_config().await.is_err(),
        "reload must respect the configuration quota"
    );
    assert!(Arc::ptr_eq(&snapshot, &state.config_snapshot().await));
    drop(reserve);
    assert_eq!(state.quotas.config_cache_pool.used(), old_usage);
    std::fs::write(&rules, "invalid = [").unwrap();
    assert!(state.reload_dev_config().await.is_err());
    assert!(Arc::ptr_eq(&snapshot, &state.config_snapshot().await));
    std::fs::write(&rules, updated).unwrap();
    state.reload_dev_config().await.unwrap();
    assert!(!Arc::ptr_eq(&snapshot, &state.config_snapshot().await));
    assert!(
        state.quotas.config_cache_pool.used() > old_usage,
        "old snapshot must remain accounted while in use"
    );
    drop(snapshot);
    assert_eq!(state.quotas.config_cache_pool.used(), old_usage);
    assert_eq!(old.init_spec.ruleset.clocks.quarter_sec, old_quarter);
    let new = start().await;
    assert_eq!(new.init_spec.ruleset.clocks.quarter_sec, 600);
    std::fs::write(&rules, original).unwrap();
    state.reload_dev_config().await.unwrap();
    assert_eq!(
        state
            .config_snapshot()
            .await
            .bundle
            .nba_ruleset
            .clocks
            .quarter_sec,
        old_quarter
    );
    assert_eq!(new.init_spec.ruleset.clocks.quarter_sec, 600);
}

async fn http_req(
    addr: SocketAddr,
    method: &str,
    path: &str,
    bearer: Option<&str>,
    json_body: Option<&str>,
) -> (u16, Vec<u8>) {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let body = json_body.unwrap_or("");
    let auth_hdr = bearer
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default();
    let ct_hdr = if json_body.is_some() {
        "Content-Type: application/json\r\n"
    } else {
        ""
    };
    let req_str = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{auth_hdr}{ct_hdr}Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req_str.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let hdr_end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let hdr_str = std::str::from_utf8(&raw[..hdr_end]).unwrap();
    let status: u16 = hdr_str
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    (status, raw[hdr_end + 4..].to_vec())
}

#[tokio::test]
async fn test_rest_catalog_fast_batch_409_full_trace_and_invalid_pace() {
    let (cfg, _tmp) = test_config("batch_rest");
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state.clone());

    // 1. Issue demo token
    let tok_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/demo-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"sub":"coach-home","role":"home"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tok_resp.status(), StatusCode::OK);
    let body = tok_resp.into_body().collect().await.unwrap().to_bytes();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let token = v["token"].as_str().unwrap().to_owned();

    // 2. Check /catalog
    let cat = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/catalog")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cat.status(), StatusCode::OK);

    // 3. Invalid pace_multiplier = 3 -> 400 InvalidPaceMultiplier
    let bad_pace = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/simulations")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"mode":"live","pace_multiplier":3}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_pace.status(), StatusCode::BAD_REQUEST);

    // 4. FastBatch -> 409 ArtifactsDisabledInFastBatch on /frames, /events, /replay
    let fast_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/simulations")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"mode":"fast_batch","max_ticks":150}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fast_resp.status(), StatusCode::CREATED);
    let fb: serde_json::Value =
        serde_json::from_slice(&fast_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let fast_id = fb["sim_id"].as_str().unwrap().to_owned();

    for ep in ["frames", "events", "replay"] {
        let r = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/v1/simulations/{fast_id}/{ep}"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::CONFLICT, "expected 409 for {ep}");
    }
    let bs_fast = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/simulations/{fast_id}/boxscore"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bs_fast.status(), StatusCode::OK);

    // 5. FullTrace -> 200 /frames (.hframes.zst), /replay (standalone verified!), /events, /boxscore
    let full_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/simulations")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"mode":"full_trace","rule_id":"fiba","home_team_id":"boston_five_out","away_team_id":"mile_high_hub","seed":77}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(full_resp.status(), StatusCode::CREATED);
    let full_json: serde_json::Value =
        serde_json::from_slice(&full_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let full_id = full_json["sim_id"].as_str().unwrap();

    let frames_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/simulations/{full_id}/frames"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(frames_resp.status(), StatusCode::OK);
    let zstd_bytes = frames_resp.into_body().collect().await.unwrap().to_bytes();
    let dec_arc = decode_soa_zstd_archive(&zstd_bytes).unwrap();
    assert!(dec_arc.frames.len() > 1_000);

    // Post-game Film-Room debug frames allowed
    let dbg_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/v1/simulations/{full_id}/frames?stream=debug&format=raw"
                ))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dbg_resp.status(), StatusCode::OK);

    // Standalone offline replay from /replay
    let rep_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/v1/simulations/{full_id}/replay"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rep_resp.status(), StatusCode::OK);
    let rep_bytes = rep_resp.into_body().collect().await.unwrap().to_bytes();
    let hreplay = HReplayContainer::from_bytes(&rep_bytes).unwrap();
    let outcome = hreplay.replay_standalone().unwrap();
    assert_eq!(
        hex::encode(outcome.final_rolling_hash),
        full_json["final_rolling_hash"].as_str().unwrap()
    );
}

async fn tier2_full_game_live_ws_binary_frames_coach_cmd_pvp_delete_403_and_forfeit_impl() {
    let (cfg, _tmp) = test_config("live_ws");
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let token_home = state
        .auth
        .issue_token(
            "coach-home".to_owned(),
            hoops_server::Role::Home,
            None,
            3600,
        )
        .unwrap();

    // Create Live simulation via HTTP
    let create_body = serde_json::json!({
        "mode": "live",
        "rule_id": "nba",
        "home_team_id": "boston_five_out",
        "away_team_id": "bay_motion_split",
        "seed": 55,
        "pace_multiplier": 5,
    })
    .to_string();
    let (st, raw_create) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token_home),
        Some(&create_body),
    )
    .await;
    assert_eq!(st, 201);
    let create_v: serde_json::Value = serde_json::from_slice(&raw_create).unwrap();
    let sim_id = create_v["sim_id"].as_str().unwrap().to_owned();

    // Pre-GameOver debug frame & replay MUST return 403 Forbidden
    let (st_dbg, _) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{sim_id}/frames?stream=debug"),
        Some(&token_home),
        None,
    )
    .await;
    assert_eq!(st_dbg, 403);
    let (st_rep, _) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{sim_id}/replay"),
        Some(&token_home),
        None,
    )
    .await;
    assert_eq!(st_rep, 403);
    let (st_whatif, _) = http_req(
        addr,
        "POST",
        &format!("/api/v1/simulations/{sim_id}/whatif"),
        Some(&token_home),
        Some(r#"{"branch_tick":0}"#),
    )
    .await;
    assert_eq!(st_whatif, 403);

    // PvP DELETE by Home participant MUST return 403 UseForfeitForLivePvp
    let (st_del, raw_del) = http_req(
        addr,
        "DELETE",
        &format!("/api/v1/simulations/{sim_id}"),
        Some(&token_home),
        None,
    )
    .await;
    assert_eq!(st_del, 403);
    let del_body: serde_json::Value = serde_json::from_slice(&raw_del).unwrap();
    assert_eq!(del_body["error"]["code"], "UseForfeitForLivePvp");

    // Connect WebSocket and verify Hps1Header + PublicFrameV1 + inbound coach command + idempotency
    let ws_url =
        format!("ws://{addr}/api/v1/ws/simulations/{sim_id}?from_tick=0&token={token_home}");
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    let mut saw_hps1 = false;
    let mut saw_frame = false;
    let mut saw_sync = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && (!saw_hps1 || !saw_frame || !saw_sync) {
        if let Ok(Some(Ok(msg))) =
            tokio::time::timeout(Duration::from_secs(2), ws_stream.next()).await
        {
            match msg {
                WsMsg::Binary(b) if !b.is_empty() => {
                    if b[0] == 0x01 {
                        saw_hps1 = true;
                    } else if b[0] == 0x02 {
                        assert_eq!(b.len(), 125);
                        saw_frame = true;
                    }
                }
                WsMsg::Text(t) if t.contains("session_sync") => {
                    saw_sync = true;
                }
                _ => {}
            }
        }
    }
    assert!(saw_hps1 && saw_frame && saw_sync);

    // Send coach command via WS + replay same client_request_id for AlreadyAccepted
    let cmd_json = r#"{"client_request_id":1,"cmd":"set_pace_and_pressure","pace":75}"#;
    ws_stream.send(WsMsg::Text(cmd_json.into())).await.unwrap();
    ws_stream.send(WsMsg::Text(cmd_json.into())).await.unwrap();

    let mut accepted_cnt = 0;
    let d2 = tokio::time::Instant::now() + Duration::from_secs(2);
    while tokio::time::Instant::now() < d2 && accepted_cnt < 2 {
        if let Ok(Some(Ok(WsMsg::Text(t)))) =
            tokio::time::timeout(Duration::from_secs(1), ws_stream.next()).await
        {
            if t.contains("command_accepted") {
                accepted_cnt += 1;
            }
        }
    }
    assert_eq!(accepted_cnt, 2);

    let pause_path = format!("/api/v1/simulations/{sim_id}/playback");
    let token_away = state
        .auth
        .issue_token(
            "coach-away".to_owned(),
            hoops_server::Role::Away,
            None,
            3600,
        )
        .unwrap();
    let (status, _) = http_req(
        addr,
        "POST",
        &pause_path,
        Some(&token_away),
        Some(r#"{"paused":true}"#),
    )
    .await;
    assert_eq!(status, 403);

    let handle = state
        .live_handles
        .read()
        .await
        .get(&sim_id)
        .unwrap()
        .clone();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if state.archive_store.get_entry(&sim_id).unwrap().last_tick > 90 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();

    let (status, paused) = http_req(
        addr,
        "POST",
        &pause_path,
        Some(&token_home),
        Some(r#"{"paused":true}"#),
    )
    .await;
    assert_eq!(status, 200);
    let paused: serde_json::Value = serde_json::from_slice(&paused).unwrap();
    assert_eq!(paused["paused"], true);
    let paused_tick = paused["tick"].as_u64().unwrap() as u32;

    let (mut replay_ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        let mut ticks = Vec::new();
        loop {
            match replay_ws.next().await.unwrap().unwrap() {
                WsMsg::Binary(frame) if frame.first() == Some(&0x02) => {
                    ticks.push(u32::from_le_bytes(frame[1..5].try_into().unwrap()));
                }
                WsMsg::Text(text) if text.contains("catch_up_complete") => break,
                WsMsg::Text(text) if text.contains("session_sync") => {
                    let sync: serde_json::Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(sync["playback_paused"], true);
                }
                WsMsg::Close(frame) => panic!("catch-up WebSocket closed: {frame:?}"),
                _ => {}
            }
        }
        assert_eq!(ticks, (0..=paused_tick).collect::<Vec<_>>());
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(350)).await;
    assert_eq!(
        handle
            .query_state()
            .await
            .unwrap()
            .tail_frames
            .last()
            .unwrap()
            .tick,
        paused_tick
    );

    let (status, resumed) = http_req(
        addr,
        "POST",
        &pause_path,
        Some(&token_home),
        Some(r#"{"paused":false}"#),
    )
    .await;
    assert_eq!(status, 200);
    let resumed: serde_json::Value = serde_json::from_slice(&resumed).unwrap();
    assert_eq!(resumed["paused"], false);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if state.archive_store.get_entry(&sim_id).unwrap().last_tick > paused_tick {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();

    // POST /forfeit cleanly ends the match and unlocks /replay
    let (st_forfeit, _) = http_req(
        addr,
        "POST",
        &format!("/api/v1/simulations/{sim_id}/forfeit"),
        Some(&token_home),
        Some(r#"{"client_request_id":2}"#),
    )
    .await;
    assert_eq!(st_forfeit, 200);

    tokio::time::sleep(Duration::from_millis(250)).await;
    let (st_rep_ok, rep_bytes) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{sim_id}/replay"),
        Some(&token_home),
        None,
    )
    .await;
    assert_eq!(st_rep_ok, 200);
    let hreplay = HReplayContainer::from_bytes(&rep_bytes).unwrap();
    assert!(matches!(
        hreplay.manifest.applied_commands.last().unwrap().payload,
        hoops_core::CommandPayload::Player(PlayerCoachCommand::ForfeitMatch)
    ));

    let entry = state.archive_store.get_entry(&sim_id).unwrap();
    let debug_uri = entry.published_debug_uri.expect("终场发布调试帧归档");
    let debug_bytes = state.archive_store.read_artifact(&debug_uri).unwrap();
    let header = hoops_output::Hps1Header::from_init_spec(
        &hreplay.manifest.init_spec,
        hoops_output::StreamVisibility::AuthoritativeFull,
    );
    let (frames, debug, events) = hoops_output::decode_raw_stream(
        &debug_bytes,
        header.roster_count,
        header.play_dict.len() as u16,
        header.def_dict.len() as u16,
    )
    .unwrap();
    assert_eq!(frames.len(), entry.last_tick as usize + 1);
    let debug = debug.unwrap();
    assert!(frames.iter().zip(debug).all(|(p, d)| p.tick == d.tick));
    assert!(matches!(
        events.last().unwrap().payload,
        hoops_core::GameRecordEventPayload::GameEnded { .. }
    ));
}

/// Advance only the actor clock, then wait for the actor to acknowledge the
/// resulting durable step/timer transition. WAL and wall-time timeouts remain real.
#[cfg(feature = "test-clock")]
async fn advance_live_actor(
    clock: &hoops_server::clock::manual::ManualClock,
    handle: &hoops_server::LiveMatchHandle,
) {
    use hoops_server::clock::ServiceClock;
    use hoops_server::wal::ServiceTimerKind;

    let (timer, tick) = handle.timer_state_for_test().await.unwrap();
    let advance = if timer.kind == ServiceTimerKind::None as u8 {
        100
    } else {
        timer.deadline_wall_ms.saturating_sub(clock.now_ms())
    };
    clock.advance_ms(advance);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (after, new_tick) = handle.timer_state_for_test().await.unwrap();
            if after != timer || new_tick != tick {
                break;
            }
            // The actor prioritizes control messages. Yield long enough for its
            // clock branch to run, without relying on real match pacing.
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("actor did not observe the clock advance");
}

/// Exercise a real actor and durable WAL against a controllable clock. This is
/// in addition to, not a replacement for, the real-time WS integration tests.
#[cfg(feature = "test-clock")]
#[tokio::test]
async fn manual_clock_preserves_deadlines_pause_and_wal_recovery() {
    use hoops_server::clock::{manual::ManualClock, ServiceClock};
    use hoops_server::wal::ServiceTimerKind;

    let (cfg, _tmp) = test_config("manual_clock");
    let mut state = build_state(cfg).await.unwrap();
    let clock = Arc::new(ManualClock::new(1_000_000));
    state.set_live_clock_for_test(clock.clone());
    let app = build_router(state.clone());
    let token = state
        .auth
        .issue_token("coach-home".into(), hoops_server::Role::Home, None, 3600)
        .unwrap();
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/simulations")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"mode":"live","rule_id":"nba","seed":3,"pace_multiplier":5}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let sim_id = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["sim_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let handle = state
        .live_handles
        .read()
        .await
        .get(&sim_id)
        .unwrap()
        .clone();

    // Find an actual service deadline, not a fabricated timer. Bound both real
    // execution time and the number of virtual steps to make hangs observable.
    let (timer, tick) = tokio::time::timeout(Duration::from_secs(15), async {
        for _ in 0..500 {
            let (timer, tick) = handle.timer_state_for_test().await.unwrap();
            if timer.kind != ServiceTimerKind::None as u8 {
                return (timer, tick);
            }
            advance_live_actor(&clock, &handle).await;
        }
        panic!("the recorded game did not reach a service timer");
    })
    .await
    .unwrap();
    assert!(timer.deadline_wall_ms > clock.now_ms());
    let (paused, paused_tick) = handle.set_playback_paused(true).await.unwrap();
    assert!(paused);
    assert_eq!(paused_tick, tick);
    let pause_advance = timer.deadline_wall_ms - clock.now_ms() + 700;
    clock.advance_ms(pause_advance);
    assert_eq!(
        handle.timer_state_for_test().await.unwrap(),
        (timer, tick),
        "paused time must not expire the timer"
    );
    let (paused, resumed_tick) = handle.set_playback_paused(false).await.unwrap();
    assert!(!paused);
    assert_eq!(resumed_tick, tick);
    let (resumed_timer, _) = handle.timer_state_for_test().await.unwrap();
    assert_eq!(resumed_timer.kind, timer.kind);
    assert_eq!(
        resumed_timer.deadline_wall_ms,
        timer.deadline_wall_ms + pause_advance
    );

    let remaining = resumed_timer.deadline_wall_ms - clock.now_ms();
    assert!(remaining > 0);
    clock.advance_ms(remaining - 1);
    assert_eq!(
        handle.timer_state_for_test().await.unwrap(),
        (resumed_timer, tick),
        "timer fired before its deadline"
    );
    clock.advance_ms(1);
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (after, next_tick) = handle.timer_state_for_test().await.unwrap();
            if after != resumed_timer || next_tick != tick {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("timer did not fire at the deadline");

    let snapshot = handle.query_state().await.unwrap();
    let last_tick = snapshot.tail_frames.last().unwrap().tick;
    let (_, _, checkpoint, recovered, tail) =
        state.wal.recover_simulation_from_wal(&sim_id).unwrap();
    let durable_tick = tail
        .iter()
        .rev()
        .find_map(|(_, _, record)| match record {
            hoops_server::wal::WalRecord::StepCommit {
                durable_completed_frame_tick,
                ..
            } => Some(*durable_completed_frame_tick),
            _ => None,
        })
        .unwrap_or(checkpoint.durable_published_frame_tick);
    assert_eq!(
        durable_tick, last_tick,
        "published frame must be durable before it is observed"
    );
    assert!(recovered.state.sim_tick >= last_tick);
}

async fn tier2_full_game_live_sealed_chunks_stream_into_final_archives_impl() {
    let (cfg, tmp) = test_config("live_chunks");
    let state = build_state(cfg).await.unwrap();
    #[cfg(feature = "test-clock")]
    let (state, clock) = {
        let mut state = state;
        let clock = Arc::new(hoops_server::clock::manual::ManualClock::new(1_000_000));
        state.set_live_clock_for_test(clock.clone());
        (state, clock)
    };
    let app = build_router(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let token_home = state
        .auth
        .issue_token(
            "coach-home".to_owned(),
            hoops_server::Role::Home,
            None,
            3600,
        )
        .unwrap();
    let create_body = serde_json::json!({
        "mode": "live",
        "rule_id": "nba",
        "home_team_id": "boston_five_out",
        "away_team_id": "mile_high_hub",
        "seed": 3,
        "pace_multiplier": 5,
    })
    .to_string();
    let (st, raw_create) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token_home),
        Some(&create_body),
    )
    .await;
    assert_eq!(st, 201);
    let sim_id = serde_json::from_slice::<serde_json::Value>(&raw_create).unwrap()["sim_id"]
        .as_str()
        .unwrap()
        .to_owned();

    // Cross 600 frames, preserving the same chunk, archive and WAL assertions.
    // Only the all-features test build injects virtual actor time; default builds
    // continue to exercise the original real-time path.
    #[cfg(feature = "test-clock")]
    {
        let handle = state
            .live_handles
            .read()
            .await
            .get(&sim_id)
            .unwrap()
            .clone();
        tokio::time::timeout(Duration::from_secs(30), async {
            while handle.timer_state_for_test().await.unwrap().1 <= 600 {
                advance_live_actor(&clock, &handle).await;
            }
        })
        .await
        .expect("manual clock must reach and seal the first 600 frames");
    }
    #[cfg(not(feature = "test-clock"))]
    tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            if state.archive_store.get_entry(&sim_id).unwrap().last_tick > 600 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let chunks_dir = tmp.path().join("archives").join(&sim_id).join("chunks");
    let chunk_files: Vec<String> = std::fs::read_dir(&chunks_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        chunk_files
            .iter()
            .any(|name| name.contains("_chunk_0_599.")),
        "{chunk_files:?}"
    );
    let first_debug_chunk = chunk_files
        .iter()
        .find(|name| name.contains("_dbg_0_599."))
        .expect("first 600-frame debug chunk should be sealed");
    let compressed_debug = std::fs::read(chunks_dir.join(first_debug_chunk)).unwrap();
    let debug_chunk = zstd::decode_all(&compressed_debug[..]).unwrap();
    assert_eq!(debug_chunk.len(), 600 * hoops_core::DEBUG_FRAME_BYTES);
    for (tick, frame) in debug_chunk
        .as_chunks::<{ hoops_core::DEBUG_FRAME_BYTES }>()
        .0
        .iter()
        .enumerate()
    {
        assert_eq!(
            u32::from_le_bytes(frame[..4].try_into().unwrap()),
            tick as u32,
            "debug chunk must cover contiguous ticks 0..599"
        );
    }
    let active_handle = state
        .live_handles
        .read()
        .await
        .get(&sim_id)
        .unwrap()
        .clone();
    let active_query = active_handle.query_state().await.unwrap();
    assert!(active_query.tail_frames.len() <= 601);
    assert!(active_query.tail_debug_frames.len() <= 601);

    let (st_forfeit, _) = http_req(
        addr,
        "POST",
        &format!("/api/v1/simulations/{sim_id}/forfeit"),
        Some(&token_home),
        Some(r#"{"client_request_id":1}"#),
    )
    .await;
    assert_eq!(st_forfeit, 200);

    let entry = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let entry = state.archive_store.get_entry(&sim_id).unwrap();
            if matches!(entry.archive_status, ArchiveStatus::ArchiveComplete { .. }) {
                break entry;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();

    let public_bytes = state
        .archive_store
        .read_artifact(entry.published_artifact_uri.as_ref().unwrap())
        .unwrap();
    let public = decode_soa_zstd_archive(&public_bytes).unwrap();
    assert_eq!(public.frames.len(), entry.last_tick as usize + 1);
    assert!(public
        .frames
        .iter()
        .enumerate()
        .all(|(i, frame)| frame.tick as usize == i));
    assert!(public.seek_index.len() >= 2, "sealed chunk + tail expected");
    assert_eq!(public.seek_index[0].start_tick, 0);
    assert_eq!(public.seek_index[0].tick_count, 600);

    let replay_bytes = state
        .archive_store
        .read_artifact(entry.published_replay_uri.as_ref().unwrap())
        .unwrap();
    let hreplay = HReplayContainer::from_bytes(&replay_bytes).unwrap();
    let header = hoops_output::Hps1Header::from_init_spec(
        &hreplay.manifest.init_spec,
        hoops_output::StreamVisibility::AuthoritativeFull,
    );
    let debug_bytes = state
        .archive_store
        .read_artifact(
            entry
                .published_debug_uri
                .as_ref()
                .expect("终场发布调试帧归档"),
        )
        .unwrap();
    let (frames, debug, events) = hoops_output::decode_raw_stream(
        &debug_bytes,
        header.roster_count,
        header.play_dict.len() as u16,
        header.def_dict.len() as u16,
    )
    .unwrap();
    assert_eq!(frames.len(), entry.last_tick as usize + 1);
    assert_eq!(public.frames, frames);
    assert_eq!(public.events, events);
    let debug = debug.unwrap();
    assert!(frames.iter().zip(debug).all(|(p, d)| p.tick == d.tick));
    assert!(matches!(
        events.last().unwrap().payload,
        hoops_core::GameRecordEventPayload::GameEnded { .. }
    ));

    // 终场之后 Actor 退出：句柄被回收（释放准入位与 Live 配额）、终态记录晋升到已完成缓存，
    // WAL slot 与会话目录随之清理；只读接口继续从晋升记录服务。
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if state.live_handles.read().await.get(&sim_id).is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("finished live match must be reaped from live_handles");
    assert_eq!(
        state.wal.active_slots_count(),
        0,
        "terminal sim must leave no WAL slot"
    );
    assert!(
        !tmp.path().join("wal").join("sims").join(&sim_id).exists(),
        "terminal sim session directory must be removed"
    );
    assert!(
        state.batch_results.read().await.get(&sim_id).is_some(),
        "finished Live must be promoted into batch_results"
    );
    let (_, health) = http_req(addr, "GET", "/api/v1/health", None, None).await;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&health).unwrap()["active_live_games"],
        0
    );
    let mut finished_responses = Vec::new();
    for path in [
        "/boxscore",
        "/events?after_event_seq=0&limit=5",
        "/narrative",
        "/frames?stream=debug&from_tick=600&to_tick=600",
    ] {
        let (st, body) = http_req(
            addr,
            "GET",
            &format!("/api/v1/simulations/{sim_id}{path}"),
            Some(&token_home),
            None,
        )
        .await;
        assert_eq!(
            st,
            if path.starts_with("/frames") {
                206
            } else {
                200
            },
            "{path}: {}",
            String::from_utf8_lossy(&body)
        );
        finished_responses.push((path, st, body));
    }
    assert!(state.batch_results.write().await.remove(&sim_id).is_some());
    for (path, status, body) in finished_responses {
        let after = http_req(
            addr,
            "GET",
            &format!("/api/v1/simulations/{sim_id}{path}"),
            Some(&token_home),
            None,
        )
        .await;
        if path == "/boxscore" {
            // The archive fallback follows batch semantics and reports the engine's
            // final court time. The hot Live record applied the forfeit's GameEnded
            // before the last frame and then counted that frame (`DEC-077`).
            let Some(hoops_core::GameRecordEventPayload::GameEnded {
                final_court_time_ds,
                ..
            }) = public.events.iter().rev().find_map(|ev| match &ev.payload {
                ended @ hoops_core::GameRecordEventPayload::GameEnded { .. } => Some(ended.clone()),
                _ => None,
            })
            else {
                unreachable!()
            };
            let mut hot: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let cold: serde_json::Value = serde_json::from_slice(&after.1).unwrap();
            for line in hot["players"].as_array_mut().unwrap() {
                line["court_time_ds"] = serde_json::json!(
                    final_court_time_ds.0[line["roster_idx"].as_u64().unwrap() as usize]
                );
            }
            assert_eq!(after.0, status);
            assert_eq!(hot, cold, "after eviction: {path}");
            continue;
        }
        assert_eq!(after, (status, body), "after eviction: {path}");
    }
}

#[tokio::test]
async fn reap_window_dead_live_handle_falls_back_to_promoted_batch_results() {
    use hoops_core::{GameRecordEventPayload, GameRecordEventV1};
    use hoops_output::{Hps1Header, LiveBoxScoreState, StreamVisibility};
    use hoops_server::archive_store::{
        MatchLifecycleState, SimulationDirectoryEntry, SimulationKind,
    };
    use hoops_server::batch_scheduler::{BatchMode, BatchResultRecord};
    use hoops_server::live_actor::LiveMatchHandle;
    use hoops_server::routes::StoredBatchEntry;

    let (cfg, _tmp) = test_config("reap_window_fallback");
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let init_spec = Arc::new(
        state
            .config_snapshot()
            .await
            .bundle
            .build_match_init_spec(
                "nba",
                "boston_five_out",
                "mile_high_hub",
                42,
                StateHashMode::Disabled,
            )
            .unwrap(),
    );
    let header_pub = Hps1Header::from_init_spec(&init_spec, StreamVisibility::PublicOnly);
    let header_auth = Hps1Header::from_init_spec(&init_spec, StreamVisibility::AuthoritativeFull);
    let sim_id = "reap-window-sim".to_owned();

    state.archive_store.insert_entry(SimulationDirectoryEntry {
        sim_id: sim_id.clone(),
        kind: SimulationKind::Live,
        owner_user_id: "coach-home".to_owned(),
        home_participant_id: "coach-home".to_owned(),
        away_participant_id: "coach-away".to_owned(),
        rule_id: "nba".to_owned(),
        home_team_id: "boston_five_out".to_owned(),
        away_team_id: "mile_high_hub".to_owned(),
        pace_multiplier: 5,
        playback_paused: false,
        lease_epoch: 1,
        owner_node_id: "node-1".to_owned(),
        lifecycle: MatchLifecycleState::Finished,
        abort_reason: None,
        archive_status: ArchiveStatus::ArchiveLiveHealthy,
        published_artifact_uri: None,
        published_replay_uri: None,
        published_debug_uri: None,
        score_home: 0,
        score_away: 0,
        quarter: 4,
        game_clock_ds: 0,
        game_phase: 9,
        last_tick: 1,
        created_wall_ms: 0,
    });

    // Simulate the mid-reap state: `batch_results` already holds the promoted record
    // while `live_handles` still holds a handle whose actor channel has already closed.
    let (ctrl_tx, ctrl_rx) = tokio::sync::mpsc::channel(1);
    drop(ctrl_rx);
    let (_sealing_tx, sealing_rx) = tokio::sync::watch::channel(Default::default());
    state.live_handles.write().await.insert(
        sim_id.clone(),
        LiveMatchHandle {
            sim_id: sim_id.clone(),
            pace_multiplier: 5,
            lease_epoch: 1,
            init_spec: Arc::clone(&init_spec),
            header_pub: header_pub.clone(),
            header_auth,
            ctrl_tx,
            sealing_rx,
            decision_tape: Arc::new(std::sync::RwLock::new(Vec::new())),
        },
    );
    let ev = GameRecordEventV1 {
        event_seq: 1,
        tick: 1,
        quarter: 1,
        game_clock_ds: 7200,
        shot_clock_ds: 240,
        payload: GameRecordEventPayload::PeriodStarted {
            quarter: 1,
            start_mode: 0,
            inbounding_side: 0xFF,
            inbound_spot: 0,
            arrow_side: 0xFF,
        },
    };
    let guard = state.quotas.batch_pool.try_reserve(16 * 1024).unwrap();
    state.batch_results.write().await.insert(
        sim_id.clone(),
        StoredBatchEntry {
            record: BatchResultRecord {
                sim_id: sim_id.clone(),
                mode: BatchMode::FullTrace,
                header_pub: Some(header_pub),
                header_auth: None,
                boxscore: LiveBoxScoreState::from_init_spec(&init_spec),
                events: vec![(ev, "第 1 节开始".to_owned())],
                final_rolling_hash: String::new(),
                total_ticks: 1,
                _quota_guard_bytes: 0,
            },
            _guard: guard,
            inserted_seq: 1,
        },
    );

    let token_home = state
        .auth
        .issue_token(
            "coach-home".to_owned(),
            hoops_server::Role::Home,
            Some(sim_id.clone()),
            3600,
        )
        .unwrap();
    for path in [
        "/boxscore",
        "/events?after_event_seq=0&limit=5",
        "/narrative",
    ] {
        let (st, body) = http_req(
            addr,
            "GET",
            &format!("/api/v1/simulations/{sim_id}{path}"),
            Some(&token_home),
            None,
        )
        .await;
        assert_eq!(st, 200, "{path}: {}", String::from_utf8_lossy(&body));
        let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if path.starts_with("/events") {
            let events = v["events"].as_array().unwrap();
            assert_eq!(events.len(), 1);
            assert_eq!(events[0]["event_seq"], 1);
            assert_eq!(events[0]["pbp_zh"], "第 1 节开始");
        } else if path == "/boxscore" {
            assert_eq!(v["home"]["score_official"], 0);
            assert_eq!(v["away"]["score_official"], 0);
        } else {
            assert_eq!(v["sim_id"], sim_id);
            assert!(v["segments"].is_array());
        }
    }
}

fn vm_hwm_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status
        .lines()
        .find(|line| line.starts_with("VmHWM:"))
        .unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// `100` 场并发 Live 内存基准，按需运行：
/// `cargo test --release -p hoops-server --test server_integration bench_live -- --ignored --nocapture`
#[tokio::test]
#[ignore = "tier3-telemetry"]
async fn bench_live_100_concurrent_memory_footprint() {
    let games: usize = std::env::var("HOOPS_LIVE_MEMORY_GAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100);
    let target_tick: u32 = std::env::var("HOOPS_LIVE_MEMORY_TARGET_TICK")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(900);
    let (cfg, tmp) = test_config("live_memory");
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let token_home = state
        .auth
        .issue_token(
            "coach-home".to_owned(),
            hoops_server::Role::Home,
            None,
            7200,
        )
        .unwrap();
    let vmhwm_before = vm_hwm_kib();

    let mut sim_ids = Vec::with_capacity(games);
    for i in 0..games {
        let body = serde_json::json!({
            "mode": "live",
            "rule_id": if i % 2 == 0 { "nba" } else { "fiba" },
            "home_team_id": "boston_five_out",
            "away_team_id": "mile_high_hub",
            "seed": 1000 + i,
            "pace_multiplier": 5,
        })
        .to_string();
        let (st, raw) = http_req(
            addr,
            "POST",
            "/api/v1/simulations",
            Some(&token_home),
            Some(&body),
        )
        .await;
        assert_eq!(st, 201, "{raw:?}");
        sim_ids.push(
            serde_json::from_slice::<serde_json::Value>(&raw).unwrap()["sim_id"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let vmhwm_created = vm_hwm_kib();

    let started = std::time::Instant::now();
    tokio::time::timeout(Duration::from_secs(900), async {
        loop {
            let pending = sim_ids
                .iter()
                .filter(|sim_id| {
                    state.archive_store.get_entry(sim_id).unwrap().last_tick < target_tick
                })
                .count();
            if pending == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await
    .unwrap();
    let steady_secs = started.elapsed().as_secs();
    let vmhwm_steady = vm_hwm_kib();

    for (i, sim_id) in sim_ids.iter().enumerate() {
        let (st, _) = http_req(
            addr,
            "POST",
            &format!("/api/v1/simulations/{sim_id}/forfeit"),
            Some(&token_home),
            Some(&format!(r#"{{"client_request_id":{}}}"#, i + 1)),
        )
        .await;
        assert_eq!(st, 200);
    }
    tokio::time::timeout(Duration::from_secs(120), async {
        loop {
            let pending = sim_ids
                .iter()
                .filter(|sim_id| {
                    !matches!(
                        state
                            .archive_store
                            .get_entry(sim_id)
                            .unwrap()
                            .archive_status,
                        ArchiveStatus::ArchiveComplete { .. }
                    )
                })
                .count();
            if pending == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .unwrap();
    let vmhwm_final = vm_hwm_kib();
    println!(
        "games={games} target_tick={target_tick} steady_secs={steady_secs} vmhwm_before_kib={vmhwm_before} vmhwm_created_kib={vmhwm_created} vmhwm_steady_kib={vmhwm_steady} vmhwm_final_kib={vmhwm_final}"
    );
    assert!(
        vmhwm_final < 512 * 1024,
        "VmHWM {} KiB >= 512 MiB",
        vmhwm_final
    );
    drop(tmp);
}

#[tokio::test]
async fn test_wal_fencing_cas_guards_and_byte_quota_pool() {
    let tmp = TempTestDir::new("wal_cas_quota");
    let wal = SharedDurableWalStore::open(tmp.path().join("wal")).unwrap();
    let store = ArchiveStore::new(tmp.path().join("arch")).unwrap();

    // ByteQuotaPool exact reservation + overflow rejection + drop release
    let pool = Arc::new(ByteQuotaPool::new(1024));
    let g1 = pool.try_reserve(600).unwrap();
    assert!(pool.try_reserve(500).is_none());
    let g2 = pool.try_reserve(424).unwrap();
    assert_eq!(pool.used(), 1024);
    drop(g1);
    drop(g2);
    assert_eq!(pool.used(), 0);

    let bundle = ConfigBundle::load_from_dir(&repo_root().join("configs")).unwrap();
    let spec: MatchInitSpecV2 = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            99,
            StateHashMode::PerTickRolling,
        )
        .unwrap();
    assert!(!spec.to_canonical_le_bytes().is_empty());

    store.insert_entry(hoops_server::SimulationDirectoryEntry {
        sim_id: "s1".to_owned(),
        kind: hoops_server::archive_store::SimulationKind::Live,
        owner_user_id: "u1".to_owned(),
        home_participant_id: "*".to_owned(),
        away_participant_id: "*".to_owned(),
        rule_id: "nba".to_owned(),
        home_team_id: "boston_five_out".to_owned(),
        away_team_id: "mile_high_hub".to_owned(),
        pace_multiplier: 1,
        playback_paused: false,
        lease_epoch: 2,
        owner_node_id: "n2".to_owned(),
        lifecycle: hoops_server::archive_store::MatchLifecycleState::Running,
        abort_reason: None,
        archive_status: ArchiveStatus::ArchiveLiveHealthy,
        published_artifact_uri: None,
        published_replay_uri: None,
        published_debug_uri: None,
        score_home: 0,
        score_away: 0,
        quarter: 1,
        game_clock_ds: 7200,
        game_phase: 0,
        last_tick: 0,
        created_wall_ms: 1,
    });

    assert!(store
        .cas_publish_complete("s1", 1, "a".into(), "r".into(), None)
        .is_err());

    assert!(store
        .cas_publish_complete(
            "s1",
            2,
            "s1/missing.hframes.zst".into(),
            "s1/missing.hreplay".into(),
            None
        )
        .is_err());
    assert!(!store.get_entry("s1").unwrap().archive_status.is_terminal());
    for uri in ["s1/epoch_2_gen_0.hframes.zst", "s1/epoch_2.hreplay"] {
        store.write_atomic_artifact(uri, b"test artifact").unwrap();
    }
    let c1 = store
        .cas_publish_complete(
            "s1",
            2,
            "s1/epoch_2_gen_0.hframes.zst".into(),
            "s1/epoch_2.hreplay".into(),
            None,
        )
        .unwrap();
    assert_eq!(c1, CasOutcome::Updated);

    let c2 = store
        .cas_publish_complete(
            "s1",
            2,
            "s1/epoch_2_gen_0.hframes.zst".into(),
            "s1/epoch_2.hreplay".into(),
            None,
        )
        .unwrap();
    assert_eq!(c2, CasOutcome::AlreadyPublishedSameUri);

    let c3 = store
        .cas_set_archive_status(
            "s1",
            2,
            ArchiveStatus::ArchiveFailed {
                reason: "late timeout".into(),
            },
        )
        .unwrap();
    assert!(matches!(c3, CasOutcome::AlreadyCompleted { .. }));

    assert!(!store.safe_delete_unpublished_candidate("s1", "s1/epoch_2.hreplay"));
    let recovered = ArchiveStore::new(store.base_dir.clone()).unwrap();
    let entry = recovered.get_entry("s1").unwrap();
    assert_eq!(entry.owner_user_id, "u1");
    assert_eq!(entry.lease_epoch, 2);
    assert_eq!(
        entry.archive_status,
        store.get_entry("s1").unwrap().archive_status
    );
    let _ = wal;
}

/// ARCH §10.5: the own-side coach sidecar is delivered only to that side's authenticated coach
/// as a 170-byte `0x03` composite (45 B sidecar + its 124 B frame); spectators get plain frames.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_live_ws_self_coach_sidecar_reaches_only_the_own_side_as_a_170b_composite() {
    use hoops_core::SelfCoachFrameSidecar;

    let (cfg, _tmp) = test_config("live_sidecar");
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let token_home = state
        .auth
        .issue_token(
            "coach-home".to_owned(),
            hoops_server::Role::Home,
            None,
            3600,
        )
        .unwrap();
    let token_away = state
        .auth
        .issue_token(
            "coach-away".to_owned(),
            hoops_server::Role::Away,
            None,
            3600,
        )
        .unwrap();
    let token_fan = state
        .auth
        .issue_token("fan".to_owned(), hoops_server::Role::Spectator, None, 3600)
        .unwrap();
    let create_body = serde_json::json!({
        "mode": "live",
        "rule_id": "nba",
        "home_team_id": "boston_five_out",
        "away_team_id": "bay_motion_split",
        "seed": 55,
        "pace_multiplier": 5,
    })
    .to_string();
    let (st, raw_create) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token_home),
        Some(&create_body),
    )
    .await;
    assert_eq!(st, 201);
    let sim_id = serde_json::from_slice::<serde_json::Value>(&raw_create).unwrap()["sim_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let url = |t: &str| format!("ws://{addr}/api/v1/ws/simulations/{sim_id}?from_tick=0&token={t}");
    let (mut ws_home, _) = tokio_tungstenite::connect_async(url(&token_home))
        .await
        .unwrap();
    let (mut ws_away, _) = tokio_tungstenite::connect_async(url(&token_away))
        .await
        .unwrap();
    let (mut ws_fan, _) = tokio_tungstenite::connect_async(url(&token_fan))
        .await
        .unwrap();

    #[derive(Debug, Default)]
    struct Seen {
        composites: usize,
        wrong_side: usize,
        plain: usize,
        bad_len: usize,
        tick_mismatch: usize,
        decided: usize,
    }
    fn note(msg: WsMsg, expect_side: Option<u8>, seen: &mut Seen) {
        let WsMsg::Binary(b) = msg else { return };
        match b.first() {
            Some(0x03) => {
                seen.composites += 1;
                if b.len() != 170 {
                    seen.bad_len += 1;
                    return;
                }
                let sc = SelfCoachFrameSidecar::decode(&b[1..46]).unwrap();
                let frame_tick = u32::from_le_bytes(b[46..50].try_into().unwrap());
                if sc.tick != frame_tick {
                    seen.tick_mismatch += 1;
                }
                if expect_side != Some(sc.side) {
                    seen.wrong_side += 1;
                }
                if sc.decision_action != 0xFF {
                    seen.decided += 1;
                }
            }
            Some(0x02) => seen.plain += 1,
            _ => {}
        }
    }
    let (mut home, mut away, mut fan) = (Seen::default(), Seen::default(), Seen::default());
    let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(m))) =
            tokio::time::timeout(Duration::from_millis(150), ws_home.next()).await
        {
            note(m, Some(0), &mut home);
        }
        if let Ok(Some(Ok(m))) =
            tokio::time::timeout(Duration::from_millis(150), ws_away.next()).await
        {
            note(m, Some(1), &mut away);
        }
        if let Ok(Some(Ok(m))) =
            tokio::time::timeout(Duration::from_millis(150), ws_fan.next()).await
        {
            note(m, None, &mut fan);
        }
    }
    for (who, s) in [("home", &home), ("away", &away)] {
        assert!(s.composites >= 1, "{who} coach saw no composite: {s:?}");
        assert_eq!(s.bad_len, 0, "{who}: {s:?}");
        assert_eq!(s.tick_mismatch, 0, "{who}: {s:?}");
        assert_eq!(
            s.wrong_side, 0,
            "{who} received another side's sidecar: {s:?}"
        );
    }
    assert!(home.decided >= 1, "the home coach sees decisions: {home:?}");
    assert_eq!(
        fan.composites, 0,
        "spectators never receive sidecars: {fan:?}"
    );
    assert!(
        fan.plain >= 1,
        "spectators still receive plain frames: {fan:?}"
    );
}

/// ARCH §10.5 narrative endpoint: locked until GameOver for live PvP, served with 30 ds
/// segments (live and dead-ball) for a finished full-trace match, with tick filtering.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_narrative_endpoint_locks_live_matches_and_serves_finished_ones() {
    let (cfg, _tmp) = test_config("narrative");
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let token = state
        .auth
        .issue_token(
            "coach-home".to_owned(),
            hoops_server::Role::Home,
            None,
            3600,
        )
        .unwrap();

    // Live match: narrative is locked until GameOver (ServiceAdmin excepted).
    let live_body = serde_json::json!({
        "mode": "live",
        "rule_id": "nba",
        "home_team_id": "boston_five_out",
        "away_team_id": "bay_motion_split",
        "seed": 55,
        "pace_multiplier": 5,
    })
    .to_string();
    let (st, raw) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token),
        Some(&live_body),
    )
    .await;
    assert_eq!(st, 201);
    let live_id = serde_json::from_slice::<serde_json::Value>(&raw).unwrap()["sim_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (st, raw) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{live_id}/narrative"),
        Some(&token),
        None,
    )
    .await;
    let raw_text = String::from_utf8_lossy(&raw).to_string();
    assert_eq!(st, 403, "{raw_text}");
    assert!(raw_text.contains("MatchNotFinished"));

    // Finished full-trace match: narrative is available and structured.
    let full_body = serde_json::json!({
        "mode": "full_trace",
        "rule_id": "fiba",
        "home_team_id": "boston_five_out",
        "away_team_id": "mile_high_hub",
        "seed": 77,
    })
    .to_string();
    let (st, raw) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token),
        Some(&full_body),
    )
    .await;
    assert_eq!(st, 201);
    let full_id = serde_json::from_slice::<serde_json::Value>(&raw).unwrap()["sim_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (st, raw) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{full_id}/narrative"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let segs = v["segments"].as_array().unwrap();
    assert!(
        segs.len() > 200,
        "a full game yields hundreds of segments: {}",
        segs.len()
    );
    let kinds: Vec<&str> = segs.iter().map(|s| s["kind"].as_str().unwrap()).collect();
    assert!(
        kinds.contains(&"Live") && kinds.contains(&"DeadBall"),
        "{kinds:?}"
    );
    for s in segs {
        assert!(s["summary"].as_str().is_some_and(|t| !t.is_empty()));
        assert!(s["event_seqs"].as_array().is_some_and(|e| !e.is_empty()));
        assert!(s["end_tick"].as_u64().unwrap() >= s["start_tick"].as_u64().unwrap());
    }
    let dead: Vec<&serde_json::Value> = segs.iter().filter(|s| s["kind"] == "DeadBall").collect();
    assert!(dead
        .iter()
        .any(|s| s["summary"].as_str().unwrap().starts_with("死球：")));
    // Indexes are sequential and tick filtering keeps only overlapping segments.
    for (i, s) in segs.iter().enumerate() {
        assert_eq!(s["index"].as_u64().unwrap(), i as u64);
    }
    let (st, raw) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{full_id}/narrative?from_tick=1000&to_tick=2000"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(st, 200);
    let v: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let part = v["segments"].as_array().unwrap();
    assert!(!part.is_empty());
    assert!(part
        .iter()
        .all(|s| s["end_tick"].as_u64().unwrap() >= 1000
            && s["start_tick"].as_u64().unwrap() <= 2000));

    // Live match: the coach sidecar stream is locked until GameOver.
    let (st, raw) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{live_id}/frames?stream=coach"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(st, 403, "{}", String::from_utf8_lossy(&raw));
    // Finished match: the Home coach gets an SCD1 bundle of own-side 45-byte records.
    let (st, raw) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{full_id}/frames?stream=coach&from_tick=0&to_tick=1200"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(&raw[..4], b"SCD1");
    let count = u32::from_le_bytes(raw[4..8].try_into().unwrap()) as usize;
    assert!(count > 0);
    assert_eq!(raw.len(), 8 + count * 45);
    for i in 0..count {
        let sc =
            hoops_core::SelfCoachFrameSidecar::decode(&raw[8 + i * 45..8 + (i + 1) * 45]).unwrap();
        assert_eq!(sc.side, 0, "a Home coach only receives home sidecars");
        assert!(sc.tick <= 1200);
    }
    // Spectators: the coach stream is forbidden and a full archive download carries no sidecars.
    let fan = state
        .auth
        .issue_token("fan".to_owned(), hoops_server::Role::Spectator, None, 3600)
        .unwrap();
    let (st, _) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{full_id}/frames?stream=coach"),
        Some(&fan),
        None,
    )
    .await;
    assert_eq!(st, 403);
    let (st, raw) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{full_id}/frames"),
        Some(&fan),
        None,
    )
    .await;
    assert_eq!(st, 200);
    let (_, seek, _) = hoops_output::parse_seek_index(&raw).unwrap();
    for e in &seek {
        let at = e.file_offset as usize + 4;
        assert_eq!(
            u16::from_le_bytes([raw[at], raw[at + 1]]),
            1,
            "spectator download is version 1"
        );
    }
    assert!(hoops_output::decode_soa_zstd_archive(&raw)
        .unwrap()
        .sidecars
        .is_empty());
    // The Home coach's own download keeps home sidecars only.
    let (st, raw) = http_req(
        addr,
        "GET",
        &format!("/api/v1/simulations/{full_id}/frames"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(st, 200);
    let sidecars = hoops_output::decode_soa_zstd_archive(&raw)
        .unwrap()
        .sidecars;
    assert!(!sidecars.is_empty() && sidecars.iter().all(|(s, _)| *s == 0));
}

#[tokio::test]
async fn published_frame_projections_survive_eviction_and_restart_without_crossing_roles() {
    use hoops_server::Role;

    async fn request(
        app: &axum::Router,
        method: &str,
        uri: &str,
        token: &str,
        body: &str,
    ) -> (StatusCode, Vec<u8>) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_owned()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        (
            status,
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
    }

    let (cfg, _tmp) = test_config("archive_projections");
    let state = build_state(cfg.clone()).await.unwrap();
    let app = build_router(state.clone());
    let token = |role, bound| {
        state
            .auth
            .issue_token("coach".to_owned(), role, bound, 3600)
            .unwrap()
    };
    let home = token(Role::Home, None);
    let away = token(Role::Away, None);
    let fan = token(Role::Spectator, None);
    let admin = token(Role::ServiceAdmin, None);
    let invalid = token(Role::Home, Some("other_match".into()));
    let (status, body) = request(
        &app,
        "POST",
        "/api/v1/simulations",
        &home,
        r#"{"mode":"full_trace","seed":42,"max_ticks":620}"#,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = body["sim_id"].as_str().unwrap();
    let path = format!("/api/v1/simulations/{id}/frames");
    let uri = state
        .archive_store
        .get_entry(id)
        .unwrap()
        .published_artifact_uri
        .unwrap();

    let mut initial = Vec::new();
    for (token, side_mask) in [(&home, 1), (&fan, 0), (&away, 2), (&admin, 3)] {
        let (status, body) = request(&app, "GET", &path, token, "").await;
        assert_eq!(status, StatusCode::OK);
        let decoded = decode_soa_zstd_archive(&body).unwrap();
        assert_eq!(
            decoded
                .sidecars
                .iter()
                .fold(0, |mask, (side, _)| mask | (1 << side)),
            side_mask
        );
        assert_eq!(
            request(&app, "GET", &path, token, "").await.1,
            body,
            "warm response changed"
        );
        initial.push(body);
    }
    assert_eq!(
        request(&app, "GET", &path, &invalid, "").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(&app, "GET", &format!("{path}?stream=coach"), &fan, "")
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let mut summaries = Vec::new();
    for suffix in ["boxscore", "events?limit=5", "narrative"] {
        let endpoint = format!("/api/v1/simulations/{id}/{suffix}");
        let response = request(&app, "GET", &endpoint, &fan, "").await;
        assert_eq!(response.0, StatusCode::OK);
        summaries.push((endpoint, response));
    }
    assert!(
        state.batch_results.write().await.remove(id).is_some(),
        "simulate hot result eviction"
    );
    assert_eq!(request(&app, "GET", &path, &fan, "").await.1, initial[1]);
    for (endpoint, expected) in &summaries {
        assert_eq!(&request(&app, "GET", endpoint, &fan, "").await, expected);
    }

    // Replacing the file at the same URI must invalidate every role's projection.
    state
        .archive_store
        .write_atomic_artifact(&uri, b"broken")
        .unwrap();
    for token in [&home, &fan, &away, &admin] {
        assert_eq!(
            request(&app, "GET", &path, token, "").await.0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
    state
        .archive_store
        .write_atomic_artifact(&uri, &initial[3])
        .unwrap();
    assert_eq!(request(&app, "GET", &path, &away, "").await.1, initial[2]);
    drop(app);
    drop(state);

    let restarted = build_state(cfg).await.unwrap();
    assert!(restarted.batch_results.read().await.is_empty());
    assert_eq!(
        restarted.archive_store.get_entry(id).unwrap().owner_user_id,
        "coach"
    );
    let app = build_router(restarted);
    for (token, expected) in [&home, &fan, &away, &admin].into_iter().zip(initial) {
        assert_eq!(
            request(&app, "GET", &path, token, "").await,
            (StatusCode::OK, expected)
        );
    }
    for (endpoint, expected) in summaries {
        assert_eq!(request(&app, "GET", &endpoint, &fan, "").await, expected);
    }
    assert_eq!(
        request(&app, "GET", &path, &invalid, "").await.0,
        StatusCode::FORBIDDEN
    );
}

/// P2.3 (HANDOFF §20): What-If CRN success path with explicit Δ fields and determinism, own
/// command replacement, the 403/409/400 negatives, live analytics visibility, the 176 MiB batch
/// high-water backpressure and the 8-permit batch semaphore.
async fn tier2_whatif_crn_deltas_negatives_analytics_visibility_and_backpressure_impl() {
    const HWM: usize = 176 * 1024 * 1024;
    let (cfg, _tmp) = test_config("whatif_p23");
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let token = state
        .auth
        .issue_token(
            "coach-home".to_owned(),
            hoops_server::Role::Home,
            None,
            3600,
        )
        .unwrap();
    let fan = state
        .auth
        .issue_token("fan".to_owned(), hoops_server::Role::Spectator, None, 3600)
        .unwrap();
    let create = |body: serde_json::Value| body.to_string();
    let (st, raw) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token),
        Some(&create(serde_json::json!({
            "mode": "full_trace", "rule_id": "fiba",
            "home_team_id": "boston_five_out", "away_team_id": "mile_high_hub", "seed": 77,
        }))),
    )
    .await;
    assert_eq!(st, 201);
    let sim_id = serde_json::from_slice::<serde_json::Value>(&raw).unwrap()["sim_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let whatif_path = format!("/api/v1/simulations/{sim_id}/whatif");

    // Success path: two CRN seed variants from a Q1 branch, no overrides.
    let req = serde_json::json!({ "branch_tick": 1000, "seed_variants": 2 });
    let (st, raw1) = http_req(
        addr,
        "POST",
        &whatif_path,
        Some(&token),
        Some(&req.to_string()),
    )
    .await;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw1));
    let v1: serde_json::Value = serde_json::from_slice(&raw1).unwrap();
    assert_eq!(v1["variants"].as_array().unwrap().len(), 2);
    assert_eq!(
        v1["baseline_margin_from_side"].as_i64().unwrap(),
        v1["baseline_score"][0].as_i64().unwrap() - v1["baseline_score"][1].as_i64().unwrap()
    );
    let d_ortg = v1["causal_delta"]["delta_ortg"].as_f64().unwrap();
    let d_drtg = v1["causal_delta"]["delta_drtg"].as_f64().unwrap();
    assert!(
        (v1["delta_net_rtg"].as_f64().unwrap() - (d_ortg - d_drtg)).abs() < 1e-9,
        "{v1}"
    );
    let baseline_won = f64::from(u8::from(
        v1["baseline_margin_from_side"].as_i64().unwrap() > 0,
    ));
    assert!(
        (v1["delta_win_probability"].as_f64().unwrap()
            - (v1["whatif_win_rate"].as_f64().unwrap() - baseline_won))
            .abs()
            < 1e-9,
        "{v1}"
    );
    assert!(
        v1["command_outcomes"].as_array().unwrap().is_empty(),
        "no overrides, no outcomes"
    );
    for variant in v1["variants"].as_array().unwrap() {
        assert!(
            variant["final_tick"].as_u64().unwrap() > 1000,
            "variants run to the final buzzer"
        );
        // CRN pairing: each variant is compared with the baseline replayed on the SAME derived
        // seed, so the causal margin delta is variant margin minus the paired baseline margin.
        let margin = variant["margin_from_side"].as_i64().unwrap();
        let paired = variant["baseline_paired_margin_from_side"]
            .as_i64()
            .unwrap();
        let delta = variant["causal_delta"]["delta_margin_from_side"]
            .as_f64()
            .unwrap();
        assert!((delta - (margin - paired) as f64).abs() < 1e-9, "{variant}");
    }
    // Determinism: the identical request replays to an identical response.
    let (_, raw2) = http_req(
        addr,
        "POST",
        &whatif_path,
        Some(&token),
        Some(&req.to_string()),
    )
    .await;
    assert_eq!(
        raw1, raw2,
        "same seed, branch and commands give the same What-If bytes"
    );
    // Each variant runs on its own derived CRN seed.
    let seeds: Vec<u64> = v1["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["seed"].as_u64().unwrap())
        .collect();
    assert_ne!(seeds[0], seeds[1]);

    // Own command replacement: a forced offensive play right after the branch is accepted.
    let override_req = serde_json::json!({
        "branch_tick": 1000,
        "seed_variants": 1,
        "override_commands": [
            { "apply_at_tick": 1100, "cmd": "set_offensive_play", "play_id": "horns_flare", "force_immediate": true }
        ],
    });
    let (st, raw) = http_req(
        addr,
        "POST",
        &whatif_path,
        Some(&token),
        Some(&override_req.to_string()),
    )
    .await;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let v2: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    let outcome = &v2["command_outcomes"][0];
    assert_eq!(outcome["accepted"], true, "{outcome}");
    assert!(
        outcome["anchored_tick"].as_u64().is_some_and(|t| t >= 1100),
        "{outcome}"
    );
    assert!(v2["variants"][0]["final_tick"].as_u64().unwrap() > 1000);

    // Negatives: spectator, fast batch, out-of-range seed variants.
    let (st, raw) = http_req(
        addr,
        "POST",
        &whatif_path,
        Some(&fan),
        Some(&req.to_string()),
    )
    .await;
    assert_eq!(st, 403, "{}", String::from_utf8_lossy(&raw));
    assert!(raw.windows(24).any(|w| w == b"SpectatorCannotRunWhatIf"));
    let (st, raw) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token),
        Some(&create(
            serde_json::json!({ "mode": "fast_batch", "max_ticks": 150 }),
        )),
    )
    .await;
    assert_eq!(st, 201);
    let fast_id = serde_json::from_slice::<serde_json::Value>(&raw).unwrap()["sim_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (st, _) = http_req(
        addr,
        "POST",
        &format!("/api/v1/simulations/{fast_id}/whatif"),
        Some(&token),
        Some(&req.to_string()),
    )
    .await;
    assert_eq!(st, 409);
    let (st, raw) = http_req(
        addr,
        "POST",
        &whatif_path,
        Some(&token),
        Some(r#"{"branch_tick":1000,"seed_variants":9}"#),
    )
    .await;
    assert_eq!(st, 400, "{}", String::from_utf8_lossy(&raw));

    // Analytics visibility: a finished match gives the coach the full post-game summary, a
    // LIVE match only own-side derived data, and spectators are refused in both cases.
    let analytics_path = format!("/api/v1/simulations/{sim_id}/analytics");
    let (st, _) = http_req(addr, "GET", &analytics_path, Some(&fan), None).await;
    assert_eq!(st, 403);
    let (st, raw) = http_req(addr, "GET", &analytics_path, Some(&token), None).await;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let a: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(a["visibility"], "post_game_full");
    assert!(!a["stints"].as_array().unwrap().is_empty());
    assert!(
        a["stints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["side"] == 1),
        "post-game shows both sides"
    );
    let (st, raw) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token),
        Some(&create(serde_json::json!({
            "mode": "live", "rule_id": "nba", "home_team_id": "boston_five_out",
            "away_team_id": "bay_motion_split", "seed": 55, "pace_multiplier": 5,
        }))),
    )
    .await;
    assert_eq!(st, 201);
    let live_id = serde_json::from_slice::<serde_json::Value>(&raw).unwrap()["sim_id"]
        .as_str()
        .unwrap()
        .to_owned();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let live_analytics = format!("/api/v1/simulations/{live_id}/analytics");
    let (st, _) = http_req(addr, "GET", &live_analytics, Some(&fan), None).await;
    assert_eq!(st, 403, "spectators cannot read live analytics");
    let (st, raw) = http_req(addr, "GET", &live_analytics, Some(&token), None).await;
    assert_eq!(st, 200, "{}", String::from_utf8_lossy(&raw));
    let a: serde_json::Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(a["visibility"], "public_live_own_side");
    assert_eq!(a["side"], "Home", "CommandSide serializes in PascalCase");
    let stints = a["stints"].as_array().unwrap();
    assert!(
        !stints.is_empty() && stints.iter().all(|s| s["side"] == 0),
        "own side only: {stints:?}"
    );
    assert!(a["turnovers"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["roster_idx"].as_u64().unwrap() < 15));
    assert_eq!(
        a["away_efficiency"]["score"], 0,
        "the opponent's efficiency is not exposed live"
    );
    assert!(
        a["matchups"].as_array().unwrap().is_empty(),
        "no opponent matchup detail live"
    );
    assert!(
        a["findings"].as_array().unwrap().is_empty(),
        "structured findings are post-game only"
    );

    // Backpressure: with the batch pool at its 176 MiB high-water mark, full traces and What-If
    // are refused with 429 BatchPoolBackpressure, and recover once the reservation is released.
    let guard = state
        .quotas
        .batch_pool
        .clone()
        .try_reserve(HWM)
        .expect("pool cap 192 MiB admits 176 MiB");
    assert!(state.quotas.batch_pool.used() >= HWM);
    let (st, raw) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token),
        Some(&create(
            serde_json::json!({ "mode": "full_trace", "rule_id": "nba", "seed": 5 }),
        )),
    )
    .await;
    assert_eq!(st, 429, "{}", String::from_utf8_lossy(&raw));
    assert!(
        String::from_utf8_lossy(&raw).contains("BatchPoolBackpressure"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    let (st, raw) = http_req(
        addr,
        "POST",
        &whatif_path,
        Some(&token),
        Some(&req.to_string()),
    )
    .await;
    assert_eq!(st, 429, "{}", String::from_utf8_lossy(&raw));
    drop(guard);
    let (st, _) = http_req(
        addr,
        "POST",
        &whatif_path,
        Some(&token),
        Some(&req.to_string()),
    )
    .await;
    assert_eq!(st, 200, "recovers after the reservation is released");

    // Semaphore: holding all 8 batch permits blocks a new full trace until one is released.
    let permits = state
        .quotas
        .batch_semaphore
        .clone()
        .acquire_many_owned(8)
        .await
        .unwrap();
    let blocked = tokio::time::timeout(
        Duration::from_millis(1500),
        http_req(
            addr,
            "POST",
            "/api/v1/simulations",
            Some(&token),
            Some(&create(
                serde_json::json!({ "mode": "fast_batch", "max_ticks": 100 }),
            )),
        ),
    )
    .await;
    assert!(blocked.is_err(), "the request waits for a batch permit");
    drop(permits);
    let (st, _) = http_req(
        addr,
        "POST",
        "/api/v1/simulations",
        Some(&token),
        Some(&create(
            serde_json::json!({ "mode": "fast_batch", "max_ticks": 100 }),
        )),
    )
    .await;
    assert_eq!(st, 201, "admitted once a permit is free");
}

mod tier2 {
    #[tokio::test]
    async fn full_game_live_ws_binary_frames_coach_cmd_pvp_delete_403_and_forfeit() {
        super::tier2_full_game_live_ws_binary_frames_coach_cmd_pvp_delete_403_and_forfeit_impl()
            .await;
    }

    #[tokio::test]
    async fn full_game_live_sealed_chunks_stream_into_final_archives() {
        super::tier2_full_game_live_sealed_chunks_stream_into_final_archives_impl().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn whatif_crn_deltas_negatives_analytics_visibility_and_backpressure() {
        super::tier2_whatif_crn_deltas_negatives_analytics_visibility_and_backpressure_impl().await;
    }
}

#[tokio::test]
async fn server_rejects_default_secret_on_non_loopback_and_blocks_demo_admin_escalation() {
    let (mut bad_cfg, _tmp1) = test_config("sec_non_loopback_default_secret");
    bad_cfg.bind = "0.0.0.0:31110".to_owned();
    bad_cfg.jwt_secret = hoops_server::config::DEFAULT_DEV_JWT_SECRET.to_owned();
    assert!(build_state(bad_cfg).await.is_err());

    // 2. Non-loopback bind with custom secret & default allow_demo_auth=false disables demo-token.
    let (mut non_loopback_cfg, _tmp2) = test_config("sec_demo_disabled");
    non_loopback_cfg.bind = "0.0.0.0:31110".to_owned();
    let non_loopback_state = build_state(non_loopback_cfg).await.unwrap();
    assert!(non_loopback_state.quotas.config_cache_pool.used() > 0);
    let non_loopback_app = build_router(non_loopback_state);
    let resp = non_loopback_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/demo-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"role":"home"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // 3. Even on loopback, demo-token must never mint ServiceAdmin tokens.
    let (loopback_cfg, _tmp3) = test_config("sec_demo_no_admin");
    let loopback_state = build_state(loopback_cfg).await.unwrap();
    assert!(loopback_state.quotas.config_cache_pool.used() > 0);
    let loopback_app = build_router(loopback_state);
    let admin_resp = loopback_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/auth/demo-token")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"role":"service_admin"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_resp.status(), StatusCode::FORBIDDEN);
}

/// The Viewer's 1 Hz live polls go through the hot view: it must return the same
/// boxscore and the same `/events` partition as the full snapshot, while cloning
/// neither the event log nor the tail frames. Timings are printed, not asserted.
#[cfg(feature = "test-clock")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn live_hot_view_matches_the_full_snapshot_without_cloning_it() {
    use hoops_server::clock::manual::ManualClock;

    let (cfg, _tmp) = test_config("hot_view");
    let mut state = build_state(cfg).await.unwrap();
    let clock = Arc::new(ManualClock::new(1_000_000));
    state.set_live_clock_for_test(clock.clone());
    let app = build_router(state.clone());
    let token = state
        .auth
        .issue_token("coach-home".into(), hoops_server::Role::Home, None, 3600)
        .unwrap();
    let response = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/simulations")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"mode":"live","rule_id":"nba","seed":42,"pace_multiplier":5}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let sim_id = serde_json::from_slice::<serde_json::Value>(&body).unwrap()["sim_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let handle = state
        .live_handles
        .read()
        .await
        .get(&sim_id)
        .unwrap()
        .clone();

    // A late-game state: at least 6,000 published ticks with their events retained.
    let tick = tokio::time::timeout(Duration::from_secs(180), async {
        loop {
            let (_, tick) = handle.timer_state_for_test().await.unwrap();
            if tick >= 6_000 {
                return tick;
            }
            advance_live_actor(&clock, &handle).await;
        }
    })
    .await
    .unwrap();

    let snapshot = handle.query_state().await.unwrap();
    assert!(snapshot.events.len() > 200, "late-game event log");
    let partition = |after: u64, limit: Option<usize>| {
        let items = &snapshot.events;
        let start = items.partition_point(|(ev, _)| ev.event_seq <= after);
        let start = limit.map_or(start, |l| {
            start.max(items.len().saturating_sub(l.min(1_000)))
        });
        items[start..].to_vec()
    };
    for (after, limit) in [
        (0, None),
        (0, Some(90)),
        ((snapshot.events.len() / 2) as u64, Some(90)),
        (u64::MAX, Some(90)),
        (u64::MAX, None),
        (3, Some(1)),
        (5, Some(5_000)),
    ] {
        let view = handle.query_live_view(after, limit).await.unwrap();
        assert_eq!(
            serde_json::to_value(&view.boxscore).unwrap(),
            serde_json::to_value(&snapshot.boxscore).unwrap(),
            "boxscore after={after} limit={limit:?}"
        );
        assert_eq!(
            serde_json::to_value(&view.events).unwrap(),
            serde_json::to_value(partition(after, limit)).unwrap(),
            "events after={after} limit={limit:?}"
        );
    }

    // Same work per call (the boxscore), interleaved; only the clone scope differs.
    const ITERS: u32 = 300;
    let mut full = Duration::ZERO;
    let mut hot = Duration::ZERO;
    for i in 0..ITERS {
        let t = std::time::Instant::now();
        let s = handle.query_state().await.unwrap();
        full += t.elapsed();
        let t = std::time::Instant::now();
        let v = handle.query_live_view(u64::MAX, Some(90)).await.unwrap();
        hot += t.elapsed();
        if i % 60 == 0 {
            assert_eq!(
                serde_json::to_value(&v.boxscore).unwrap(),
                serde_json::to_value(&s.boxscore).unwrap()
            );
        }
    }
    eprintln!(
        "tick {tick}: events {} tail_frames {} tail_debug {} | query_state {:?}/call | hot view {:?}/call",
        snapshot.events.len(),
        snapshot.tail_frames.len(),
        snapshot.tail_debug_frames.len(),
        full / ITERS,
        hot / ITERS
    );
}
