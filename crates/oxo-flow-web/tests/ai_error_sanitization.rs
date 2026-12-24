//! Issue #1693: web AI endpoints must answer with a sanitized attribution
//! category (provider + reason), never the raw `AiError::Display` text that
//! embeds the request URL and upstream response body.
//!
//! A local mock OpenAI server answers every request with HTTP 500 whose body
//! carries a synthetic marker, and whose endpoint URL is a loopback address.
//! The provider is installed into the personal runtime (`OXO_FLOW_AI_PROVIDER`
//! stays unset so per-user resolution reads the shared registry). Each
//! affected route must:
//!
//! - return `400` for the chat/Optimize/Explain/Interpret routes (SSE emits
//!   `event: error`), and
//! - carry `provider error (HTTP 500)` naming the provider, while the mock
//!   URL, the upstream body text, and the synthetic key never appear in the
//!   response.
//!
//! The mock server is local-only; no live AI provider is contacted. One test
//! in a dedicated binary (process-global registry and env).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use oxo_flow_ai::provider::{ProviderKind, create_provider};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

const UPSTREAM_BODY_MARKER: &str = "synthetic upstream failure";
const SYNTHETIC_KEY: &str = "sk-test-key";
const FAKE_ENDPOINT_MODEL: &str = "gpt-test";

/// Mock OpenAI server: every chat completion answers HTTP 500 with a JSON
/// error body carrying the marker. The body must be valid JSON because the
/// OpenAI client parses the non-2xx payload and surfaces its message text.
async fn start_mock_openai() -> std::net::SocketAddr {
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        post(|| async {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                json!({
                    "error": {
                        "message": UPSTREAM_BODY_MARKER,
                        "type": "server_error",
                    }
                })
                .to_string(),
            )
                .into_response()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock openai");
    let addr = listener.local_addr().expect("mock addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

async fn issue_request(app: &axum::Router, request: Request<Body>) -> (StatusCode, String) {
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        app.clone().oneshot(request),
    )
    .await
    .expect("route must answer instead of hanging")
    .expect("router must answer");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .expect("response body");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn post_json(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, String) {
    issue_request(
        app,
        Request::builder()
            .method("POST")
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request"),
    )
    .await
}

fn assert_sanitized(uri: &str, body: &str, endpoint_url: &str) {
    assert!(
        !body.contains(UPSTREAM_BODY_MARKER),
        "{uri} leaked upstream body: {body}"
    );
    assert!(
        !body.contains(endpoint_url),
        "{uri} leaked endpoint URL: {body}"
    );
    assert!(
        !body.contains("127.0.0.1"),
        "{uri} leaked loopback endpoint: {body}"
    );
    assert!(
        !body.contains(SYNTHETIC_KEY),
        "{uri} leaked the API key: {body}"
    );
    assert!(
        body.contains("provider error (HTTP 500)"),
        "{uri} must carry the sanitized attribution category: {body}"
    );
    assert!(
        body.contains("openai"),
        "{uri} must name the provider: {body}"
    );
}

async fn seed_owned_run(user_id: &str, run_id: &str) {
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_snapshot, workflow_name, \
         status, phase, pid, workdir, started_at, finished_at, created_at) \
         VALUES (?, ?, 'name = \"mock\"', 'mock', 'failed', 'completed', NULL, NULL, ?, ?, ?)",
    )
    .bind(run_id)
    .bind(user_id)
    .bind(&now)
    .bind(&now)
    .bind(&now)
    .execute(oxo_flow_web::infra::db::sqlite::pool())
    .await
    .expect("seed run");
}

#[tokio::test]
async fn ai_routes_sanitize_provider_errors_and_never_leak_url_or_body() {
    common::ensure_db().await;
    // SAFETY: single test in a dedicated binary; clears inherited ambient AI
    // credentials so the installed mock provider is the only usable backend.
    unsafe {
        for name in [
            "OXO_FLOW_AI_PROVIDER",
            "OXO_FLOW_AI_API_KEY",
            "OXO_FLOW_AI_API_URL",
            "OXO_FLOW_AI_MODEL",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "OPENAI_MODEL",
            "DEEPSEEK_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "OLLAMA_HOST",
        ] {
            std::env::remove_var(name);
        }
        // Generous per-request provider budget so the 500 response wins.
        std::env::set_var("OXO_FLOW_AI_TIMEOUT_SECS", "10");
    }
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(pool)
        .await
        .expect("clear AI config rows");
    seed_owned_run("default", "mock-run-1693").await;

    let addr = start_mock_openai().await;
    let endpoint = format!("http://{addr}/v1/chat/completions");
    let provider = create_provider(
        ProviderKind::OpenAi,
        Some(SYNTHETIC_KEY.to_string()),
        Some(endpoint.clone()),
        Some(FAKE_ENDPOINT_MODEL.to_string()),
    )
    .expect("build mock provider");
    oxo_flow_ai::AI.set_provider(provider);

    let app = server::build_router("personal");

    // ── Optimize: inline TOML, no pipeline row needed ──
    let (status, body) = post_json(
        &app,
        "/api/ai/optimize",
        json!({
            "pipeline_id": "",
            "goal": "speed up",
            "toml_content": "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\nshell = \"echo hi\"\n",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let parsed: Value = serde_json::from_str(&body).expect("optimize error JSON");
    assert_eq!(parsed["code"], "AI_OPTIMIZE_ERROR", "{parsed}");
    assert_sanitized("/api/ai/optimize", &body, &endpoint);

    // ── Explain: seeded owned run ──
    let (status, body) = post_json(
        &app,
        "/api/ai/explain",
        json!({ "run_id": "mock-run-1693", "language": "en" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let parsed: Value = serde_json::from_str(&body).expect("explain error JSON");
    assert_eq!(parsed["code"], "AI_EXPLAIN_ERROR", "{parsed}");
    assert_sanitized("/api/ai/explain", &body, &endpoint);

    // ── Interpret: seeded owned run ──
    let (status, body) = post_json(
        &app,
        "/api/ai/interpret",
        json!({ "run_id": "mock-run-1693", "result_type": "general" }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let parsed: Value = serde_json::from_str(&body).expect("interpret error JSON");
    assert_eq!(parsed["code"], "AI_INTERPRET_ERROR", "{parsed}");
    assert_sanitized("/api/ai/interpret", &body, &endpoint);

    // ── Chat JSON: conversational turn (plain-text completion) ──
    let (status, body) = post_json(
        &app,
        "/api/chat/send/json",
        json!({ "message": "Reply with the single word OK." }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let parsed: Value = serde_json::from_str(&body).expect("chat error JSON");
    assert_eq!(parsed["code"], "CHAT_ERROR", "{parsed}");
    assert_sanitized("/api/chat/send/json", &body, &endpoint);

    // ── Chat SSE: conversational turn emits the sanitized error event ──
    let (status, stream) = post_json(
        &app,
        "/api/chat/send",
        json!({ "message": "Reply with the single word OK." }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{stream}");
    assert!(
        stream.contains("event: ready"),
        "missing handshake: {stream}"
    );
    assert!(
        stream.contains("event: error"),
        "missing error event: {stream}"
    );
    assert!(
        stream.contains("CHAT_ERROR"),
        "SSE error must carry the code: {stream}"
    );
    assert_sanitized("/api/chat/send", &stream, &endpoint);
}
