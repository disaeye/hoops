use std::path::PathBuf;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

use hoops_server::{build_router, build_state, ServerConfig};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

struct TempDirGuard(PathBuf);
impl TempDirGuard {
    fn new(label: &str) -> Self {
        let p = repo_root()
            .join("target/server-tests")
            .join(format!("{label}_{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn diagnose_endpoint_returns_five_stage_json_validates_bounds_and_enforces_lifecycle() {
    let tmp = TempDirGuard::new("diagnose_api");
    let root = repo_root();
    let cfg = ServerConfig {
        bind: "127.0.0.1:0".to_owned(),
        configs_dir: root.join("configs"),
        viewer_dir: root.join("viewer"),
        data_dir: tmp.0.clone(),
        jwt_secret: "diagnose-test-secret".to_owned(),
        allow_demo_auth: true,
        dev_reload: false,
        ..Default::default()
    };
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state);

    // 1. Acquire demo token for home coach.
    let tok_resp = app
        .clone()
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
    assert_eq!(tok_resp.status(), StatusCode::OK);
    let token = read_json(tok_resp).await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let auth_header = format!("Bearer {token}");

    // 2. Create a short FullTrace batch simulation so HCKP + HREPLAY are generated quickly.
    let create_body = json!({
        "mode": "full_trace",
        "rule_id": "nba",
        "home_team_id": "boston_five_out",
        "away_team_id": "mile_high_hub",
        "seed": 42,
        "max_ticks": 300
    });
    let create_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/simulations")
                .header(header::AUTHORIZATION, &auth_header)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(create_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(create_resp.status(), StatusCode::CREATED);
    let created_val = read_json(create_resp).await;
    let sim_id = created_val["sim_id"]
        .as_str()
        .or_else(|| created_val["directory"]["sim_id"].as_str())
        .unwrap()
        .to_owned();

    // 3. Poll until finished.
    let mut finished = false;
    for _ in 0..120 {
        let poll = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/simulations/{sim_id}"))
                    .header(header::AUTHORIZATION, &auth_header)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = read_json(poll).await;
        let lc = body["lifecycle"]
            .as_str()
            .or_else(|| body["directory"]["lifecycle"].as_str());
        if lc == Some("finished") {
            finished = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        finished,
        "FullTrace simulation should finish within timeout"
    );

    // 4. Parameter bounds checks -> 400 Bad Request.
    for bad_qs in [
        "tick=50&slot=10&window=1",
        "tick=50&slot=0&window=61",
        "tick=50&slot=0&window=0",
        "tick=0&slot=0&window=1",
    ] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/simulations/{sim_id}/diagnose?{bad_qs}"))
                    .header(header::AUTHORIZATION, &auth_header)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for query {bad_qs}"
        );
    }

    // 5. Valid 5-stage diagnose call (multi-tick window for slot 0 and slot 7).
    for slot in [0u8, 7u8] {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!(
                        "/api/v1/simulations/{sim_id}/diagnose?tick=80&slot={slot}&window=5"
                    ))
                    .header(header::AUTHORIZATION, &auth_header)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = read_json(resp).await;
        if slot == 0 {
            println!(
                "DIAGNOSE_SAMPLE={}",
                serde_json::to_string(&body["records"][0]).unwrap()
            );
        }
        assert_eq!(body["sim_id"].as_str(), Some(sim_id.as_str()));
        assert_eq!(body["slot"].as_u64(), Some(u64::from(slot)));
        assert_eq!(body["window"].as_u64(), Some(5));
        let records = body["records"].as_array().expect("records array");
        assert!(
            !records.is_empty(),
            "expected at least one 5-stage diagnostic record for slot {slot}"
        );
        let first = &records[0];
        assert_eq!(first["player_slot"].as_u64(), Some(u64::from(slot)));
        assert!(first["stage1_perception"].is_object());
        assert!(first["stage2_situation"].is_object());
        assert!(first["stage3_affordances"].is_object());
        assert!(first["stage4_decision"].is_object());
        assert!(first["stage5_execution"].is_object());
        assert!(first["stage1_perception"]["dist_to_rim_m"].is_number());
        assert!(first["stage2_situation"]["play_concept"].is_string());
        assert!(first["stage4_decision"]["window_state"].is_string());
    }

    // 6. Unfinished live simulation must return 403 for non-admin.
    let live_body = json!({
        "mode": "live",
        "rule_id": "nba",
        "home_team_id": "boston_five_out",
        "away_team_id": "mile_high_hub",
        "seed": 99
    });
    let live_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/simulations")
                .header(header::AUTHORIZATION, &auth_header)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(live_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(live_resp.status(), StatusCode::CREATED);
    let live_val = read_json(live_resp).await;
    let live_sim_id = live_val["sim_id"]
        .as_str()
        .or_else(|| live_val["directory"]["sim_id"].as_str())
        .unwrap()
        .to_owned();

    let forbidden_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v1/simulations/{live_sim_id}/diagnose?tick=1&slot=0&window=1"
                ))
                .header(header::AUTHORIZATION, &auth_header)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden_resp.status(), StatusCode::FORBIDDEN);
}
