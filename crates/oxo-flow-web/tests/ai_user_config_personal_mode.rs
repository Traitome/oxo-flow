//! Issue #1695: personal-mode per-user AI configuration must be coherent.
//!
//! With the shared runtime configured from the environment (`openai` +
//! `OPENAI_API_KEY`, no DB row), `GET /api/ai/config/user` mirrors the shared
//! configuration (`api_key_set: false`, `is_configured: true`) — the env key
//! is the shared runtime fallback, not a stored account credential. A
//! keyless `PUT /api/ai/config/user` for a key-requiring provider is refused
//! with `400 AI_KEY_REQUIRED` (the same guard as team mode), so the runtime
//! can never be left applying the env key while the account reports
//! unconfigured. Keyless Ollama is allowed; an explicit key saves and
//! applies coherently.
//!
//! Environment mutation and the registry are process-global: one test in a
//! dedicated binary. No outbound call is made (the endpoint is a loopback
//! blackhole, and no AI request is issued).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

const ENV_KEY_SENTINEL: &str = "sk-test-env-shared";

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let request_body = match body {
        Some(body) => {
            builder = builder.header("content-type", "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(builder.body(request_body).expect("request"))
        .await
        .expect("router must answer");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("response body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn stored_user_row() -> Option<(String, String, String, String)> {
    sqlx::query_as(
        "SELECT provider, api_key, api_url, model FROM ai_provider_config \
         WHERE user_id = 'default'",
    )
    .fetch_optional(oxo_flow_web::infra::db::sqlite::pool())
    .await
    .expect("load default row")
}

#[tokio::test]
async fn personal_env_shared_key_never_disguises_a_keyless_user_row() {
    common::ensure_db().await;
    let home = std::env::temp_dir().join(format!(
        "oxo-flow-personal-user-config-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&home).expect("temporary HOME");
    // SAFETY: single test in a dedicated binary; clears inherited credentials,
    // installs the env-shared OpenAI configuration under test, and disables
    // rate limiting for this multi-request scenario.
    unsafe {
        std::env::set_var("HOME", &home);
        for name in [
            "OXO_FLOW_MASTER_KEY",
            "OXO_FLOW_AI_MODEL",
            "OXO_FLOW_AI_API_URL",
            "OXO_FLOW_AI_API_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_MODEL",
            "DEEPSEEK_API_KEY",
            "OLLAMA_HOST",
            "OPENAI_MODEL",
            "OPENAI_BASE_URL",
        ] {
            std::env::remove_var(name);
        }
        std::env::set_var("OXO_FLOW_AI_PROVIDER", "openai");
        std::env::set_var("OPENAI_API_KEY", ENV_KEY_SENTINEL);
        std::env::set_var("OPENAI_BASE_URL", "http://127.0.0.1:9/v1");
        std::env::set_var("OPENAI_MODEL", "env-shared-model");
        std::env::set_var("OXO_FLOW_DISABLE_RATE_LIMIT", "1");
    }
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear AI rows");
    oxo_flow_web::init_ai_provider(None).await;
    let app = server::build_router("personal");

    // ── 1. No per-user row: GET mirrors the shared runtime honestly ──
    let (status, user) = send(&app, "GET", "/api/ai/config/user", None).await;
    assert_eq!(status, StatusCode::OK, "{user}");
    assert_eq!(user["user_config"]["provider"], "openai", "{user}");
    assert_eq!(user["user_config"]["api_key_set"], false, "{user}");
    assert_eq!(user["user_config"]["is_configured"], true, "{user}");
    assert_eq!(user["configured"], true, "{user}");
    assert_eq!(user["user_config"]["model"], "env-shared-model", "{user}");

    let (status, effective) = send(&app, "GET", "/api/ai/config/effective", None).await;
    assert_eq!(status, StatusCode::OK, "{effective}");
    assert_eq!(effective["effective"]["is_configured"], true, "{effective}");
    assert_eq!(
        effective["effective"]["model"], "env-shared-model",
        "{effective}"
    );

    // ── 2. Keyless user PUT for a key-requiring provider is refused ──
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(json!({
            "provider": "openai",
            "api_url": "http://127.0.0.1:9/v1",
            "model": "user-model-x",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{saved}");
    assert_eq!(saved["code"], "AI_KEY_REQUIRED", "{saved}");
    assert!(
        stored_user_row().await.is_none(),
        "a refused keyless save must not persist a user row"
    );
    let (_, effective) = send(&app, "GET", "/api/ai/config/effective", None).await;
    assert_eq!(
        effective["effective"]["model"], "env-shared-model",
        "the refused save must not touch the runtime: {effective}"
    );

    // ── 3. Keyless Ollama saves and applies coherently ──
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(json!({
            "provider": "ollama",
            "api_url": "http://127.0.0.1:11434",
            "model": "llama-test",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["applied_to_runtime"], true, "{saved}");
    assert_eq!(
        stored_user_row().await.expect("ollama row"),
        (
            "ollama".to_string(),
            String::new(),
            "http://127.0.0.1:11434".to_string(),
            "llama-test".to_string()
        )
    );
    let (_, user) = send(&app, "GET", "/api/ai/config/user", None).await;
    assert_eq!(user["user_config"]["provider"], "ollama", "{user}");
    assert_eq!(user["user_config"]["api_key_set"], false, "{user}");
    assert_eq!(user["user_config"]["is_configured"], true, "{user}");
    assert_eq!(user["configured"], true, "{user}");

    // ── 4. Disabled saves and reports unconfigured ──
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(json!({ "provider": "disabled" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(stored_user_row().await.expect("disabled row").1, "");
    let (_, user) = send(&app, "GET", "/api/ai/config/user", None).await;
    assert_eq!(user["user_config"]["api_key_set"], false, "{user}");
    assert_eq!(user["user_config"]["is_configured"], false, "{user}");
    assert_eq!(user["configured"], false, "{user}");

    // ── 5. Explicit key saves, applies, and reports configured ──
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(json!({
            "provider": "openai",
            "api_key": "sk-test-user-explicit",
            "api_url": "http://127.0.0.1:9/v1",
            "model": "user-explicit-model",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["applied_to_runtime"], true, "{saved}");
    assert_eq!(
        stored_user_row().await.expect("explicit row").1,
        "sk-test-user-explicit"
    );
    let (_, user) = send(&app, "GET", "/api/ai/config/user", None).await;
    assert_eq!(user["user_config"]["provider"], "openai", "{user}");
    assert_eq!(user["user_config"]["api_key_set"], true, "{user}");
    assert_eq!(user["user_config"]["is_configured"], true, "{user}");
    assert_eq!(user["configured"], true, "{user}");
    assert_eq!(
        user["user_config"]["model"], "user-explicit-model",
        "{user}"
    );
    let provider = oxo_flow_web::ai_provider::provider_for("default")
        .await
        .expect("resolve provider");
    assert_eq!(provider.name(), "openai");
    assert_eq!(provider.model().as_deref(), Some("user-explicit-model"));

    // Leave the process-global registry disabled.
    oxo_flow_ai::AI.disable().expect("reset registry");
    let _ = std::fs::remove_dir_all(&home);
}
