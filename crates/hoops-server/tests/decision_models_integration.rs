use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio::net::TcpListener;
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

async fn mock_systemone_handler(
    State(hits): State<Arc<AtomicUsize>>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    hits.fetch_add(1, Ordering::SeqCst);
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(auth, "Bearer sys1_secret_9876543210");
    assert_eq!(body["model"].as_str(), Some("jev-mock-v1"));
    assert!(body["state"].is_object());
    let criteria = body["questions"]["action"]["criteria"]
        .as_object()
        .expect("systemone questions.action.criteria must be an object");
    assert!(!criteria.is_empty());
    let chosen = criteria.keys().next().unwrap().clone();
    let mut probs = serde_json::Map::new();
    probs.insert(chosen.clone(), json!(0.91));
    Json(json!({
        "model": "jev-mock-v1",
        "answers": {
            "action": {
                "type": "choice",
                "choice": chosen,
                "confidence": 0.91,
                "probabilities": probs
            }
        },
        "usage": { "input_tokens": 120, "output_tokens": 0 }
    }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn systemone_model_crud_test_and_live_decision_binding() {
    // 1. Start local mock SystemOne server
    let hits = Arc::new(AtomicUsize::new(0));
    let mock_app = Router::new()
        .route("/v1/systemone", post(mock_systemone_handler))
        .with_state(Arc::clone(&hits));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = listener.local_addr().unwrap();
    let mock_task = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    // 2. Boot Hoops server router
    let tmp = TempDirGuard::new("sys1_models");
    let root = repo_root();
    let cfg = ServerConfig {
        bind: "127.0.0.1:0".to_owned(),
        configs_dir: root.join("configs"),
        viewer_dir: root.join("viewer"),
        data_dir: tmp.0.clone(),
        jwt_secret: "test-secret-key".to_owned(),
        allow_demo_auth: true,
        dev_reload: false,
        ..Default::default()
    };
    let state = build_state(cfg).await.unwrap();
    let app = build_router(state);

    // 3. Acquire demo token for home coach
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
        .to_string();

    // 4. Save a SystemOne model profile
    let create_payload = json!({
        "id": "sys1_jev",
        "name": "Local SystemOne Mock",
        "protocol": "systemone",
        "base_url": format!("http://{mock_addr}"),
        "api_key": "sys1_secret_9876543210",
        "model_id": "jev-mock-v1",
        "timeout_ms": 5000,
        "temperature": 0.1,
        "max_tokens": 128
    });
    let save_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/models")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(create_payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(save_resp.status(), StatusCode::CREATED);

    // 5. Verify GET /api/v1/models masks API key
    let list_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/models")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status(), StatusCode::OK);
    let list_json = read_json(list_resp).await;
    let models = list_json["models"].as_array().unwrap();
    assert_eq!(models.len(), 1);
    let masked = models[0]["api_key_masked"].as_str().unwrap();
    assert!(
        !masked.contains("secret_9876"),
        "raw api key leaked: {masked}"
    );
    assert!(
        models[0].get("api_key").is_none(),
        "raw api_key field must not be serialized"
    );

    // 6. Test the saved model via POST /api/v1/models/sys1_jev/test
    let test_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/models/sys1_jev/test")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(test_resp.status(), StatusCode::OK);
    let test_json = read_json(test_resp).await;
    assert_eq!(
        test_json["ok"].as_bool(),
        Some(true),
        "test failed: {test_json}"
    );
    assert_eq!(test_json["protocol"].as_str(), Some("systemone"));
    assert_eq!(test_json["confidence"].as_f64(), Some(0.91));
    assert!(test_json["selected_action"].as_str().is_some());
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // 7. Launch a live simulation with Home bound to SystemOne for play_call & defense_scheme
    let sim_payload = json!({
        "mode": "live",
        "rule_id": "nba",
        "home_team_id": "boston_five_out",
        "away_team_id": "mile_high_hub",
        "seed": 42,
        "pace_multiplier": 5,
        "home_decision": {
            "model_profile_id": "sys1_jev",
            "kinds": ["play_call", "defense_scheme", "game_management"]
        }
    });
    let sim_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/simulations")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::from(sim_payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sim_resp.status(), StatusCode::CREATED);
    let sim_id = read_json(sim_resp).await["directory"]["sim_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 8. Wait briefly for the live actor to step and invoke both code and SystemOne model decisions
    let mut decisions = Vec::new();
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let dec_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/api/v1/simulations/{sim_id}/decisions"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dec_resp.status(), StatusCode::OK);
        let dec_json = read_json(dec_resp).await;
        decisions = dec_json["decisions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let has_model = decisions
            .iter()
            .any(|d| d["source"]["kind"].as_str() == Some("model"));
        if has_model {
            break;
        }
    }

    let model_dec = decisions
        .iter()
        .find(|d| d["source"]["kind"].as_str() == Some("model"))
        .unwrap_or_else(|| {
            panic!("expected at least one SystemOne model decision in decision tape, got: {decisions:?}")
        });
    assert_eq!(model_dec["side"].as_str(), Some("home"));
    assert_eq!(model_dec["source"]["protocol"].as_str(), Some("systemone"));
    assert_eq!(
        model_dec["source"]["model_id"].as_str(),
        Some("jev-mock-v1")
    );
    assert_eq!(model_dec["confidence"].as_f64(), Some(0.91));

    // 9. Delete model profile and verify removal
    let del_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri("/api/v1/models/sys1_jev")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_resp.status(), StatusCode::OK);
    let list_after = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/v1/models")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        read_json(list_after).await["models"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert!(
        hits.load(Ordering::SeqCst) >= 2,
        "mock SystemOne endpoint should have been called during live simulation"
    );

    mock_task.abort();
}
