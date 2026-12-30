//! Issue #1888: the OpenAI Responses provider is a first-class provider on
//! every web configuration surface.
//!
//! `PUT /api/ai/config/server` and `PUT /api/ai/config/user` must accept
//! `provider: "openai-responses"`, enforce the same key-required contract as
//! the other keyed providers (a keyless save on a fresh tier is
//! `400 AI_KEY_REQUIRED`), persist the row, activate an
//! `AiProvider::OpenAiResponses` backend whose resolved endpoint speaks
//! `POST .../responses` (not `/chat/completions`), report the provider name
//! through the status endpoints, and restore it from the DB.
//!
//! Environment mutation, the AI registry, and the running mode are
//! process-global: one test in a dedicated binary. No outbound call is made
//! (the endpoint is a loopback blackhole in personal mode, and no AI request
//! is issued).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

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

async fn server_row() -> Option<(String, String, String, String)> {
    sqlx::query_as(
        "SELECT provider, api_key, api_url, model FROM ai_provider_config \
         WHERE user_id IS NULL",
    )
    .fetch_optional(oxo_flow_web::infra::db::sqlite::pool())
    .await
    .expect("load server row")
}

async fn user_row(user_id: &str) -> Option<(String, String, String, String)> {
    sqlx::query_as(
        "SELECT provider, api_key, api_url, model FROM ai_provider_config \
         WHERE user_id = ?",
    )
    .bind(user_id)
    .fetch_optional(oxo_flow_web::infra::db::sqlite::pool())
    .await
    .expect("load user row")
}

#[tokio::test]
async fn openai_responses_provider_is_accepted_persisted_activated_and_restored() {
    common::ensure_db().await;
    let home = std::env::temp_dir().join(format!(
        "oxo-flow-responses-provider-config-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&home).expect("temporary HOME");
    // SAFETY: one test in a dedicated binary; clears inherited credentials,
    // disables rate limiting for this multi-request scenario, and points HOME
    // at a scratch directory so no config write can reach the real user HOME.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("OXO_FLOW_DISABLE_RATE_LIMIT", "1");
        for name in [
            "OXO_FLOW_AI_PROVIDER",
            "OXO_FLOW_AI_MODEL",
            "OXO_FLOW_AI_API_URL",
            "OXO_FLOW_AI_API_KEY",
            "OXO_FLOW_MASTER_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_MODEL",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "OPENAI_MODEL",
            "DEEPSEEK_API_KEY",
            "DEEPSEEK_BASE_URL",
            "OLLAMA_HOST",
            "OLLAMA_MODEL",
        ] {
            std::env::remove_var(name);
        }
    }
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear AI rows");
    oxo_flow_ai::AI.disable().expect("reset the registry");

    let app = server::build_router("personal");

    // ── 1. Fresh shared tier: a keyless save is refused (same key contract) ──
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/server",
        Some(json!({
            "provider": "openai-responses",
            "api_url": "http://127.0.0.1:9/v1",
            "model": "qwen3.8-flash-next",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{saved}");
    assert_eq!(saved["code"], "AI_KEY_REQUIRED", "{saved}");
    assert!(
        server_row().await.is_none(),
        "a rejected keyless save must not persist a row"
    );

    // ── 2. Valid save with a key: accepted, persisted, and activated ─────────
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/server",
        Some(json!({
            "provider": "openai-responses",
            "api_key": "sk-responses-web-test",
            "api_url": "http://127.0.0.1:9/v1",
            "model": "qwen3.8-flash-next",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["provider"], "openai-responses", "{saved}");
    assert_eq!(saved["applied_to_runtime"], true, "{saved}");
    assert_eq!(saved["disabled_by_env"], false, "{saved}");
    assert_eq!(
        server_row().await.expect("persisted server row"),
        (
            "openai-responses".to_string(),
            "sk-responses-web-test".to_string(),
            "http://127.0.0.1:9/v1".to_string(),
            "qwen3.8-flash-next".to_string()
        )
    );

    // The runtime registry activated the Responses backend, not a Chat
    // Completions backend: name, model, and the `/responses` route.
    let active = oxo_flow_web::ai_provider::AiProviderRegistry::global().get_config();
    assert_eq!(active.provider, "openai-responses", "{active:?}");
    assert_eq!(active.model.as_deref(), Some("qwen3.8-flash-next"));
    assert_eq!(
        active.api_url.as_deref(),
        Some("http://127.0.0.1:9/v1"),
        "the status snapshot reports the configured base URL verbatim"
    );
    assert!(active.is_configured, "{active:?}");
    let provider = oxo_flow_web::ai_provider::AiProviderRegistry::global().get_provider();
    assert_eq!(provider.name(), "openai-responses");
    assert_eq!(
        provider.api_url().as_deref(),
        Some("http://127.0.0.1:9/v1/responses"),
        "the active backend resolves the /v1 base to the /responses route"
    );

    // Status endpoints report the new provider by name.
    let (status, server_cfg) = send(&app, "GET", "/api/ai/config/server", None).await;
    assert_eq!(status, StatusCode::OK, "{server_cfg}");
    assert_eq!(
        server_cfg["server_config"]["provider"], "openai-responses",
        "{server_cfg}"
    );
    assert_eq!(server_cfg["configured"], true, "{server_cfg}");
    let (status, effective) = send(&app, "GET", "/api/ai/config/effective", None).await;
    assert_eq!(status, StatusCode::OK, "{effective}");
    assert_eq!(
        effective["effective"]["provider"], "openai-responses",
        "{effective}"
    );

    // ── 3. A blank-key save for the SAME provider keeps the stored key ──────
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/server",
        Some(json!({
            "provider": "openai-responses",
            "api_url": "http://127.0.0.1:9/v1",
            "model": "qwen3.8-flash-next-nothink",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        server_row().await.expect("server row").1,
        "sk-responses-web-test",
        "a blank-key save for the same provider keeps the stored credential"
    );

    // ── 4. Startup restore from the persisted row re-activates Responses ────
    oxo_flow_ai::AI.disable().expect("reset the registry");
    oxo_flow_web::domains::ai::handlers::restore_ai_config_from_db().await;
    let restored = oxo_flow_web::ai_provider::AiProviderRegistry::global().get_config();
    assert_eq!(restored.provider, "openai-responses", "{restored:?}");
    assert_eq!(
        restored.api_url.as_deref(),
        Some("http://127.0.0.1:9/v1"),
        "the restored snapshot reports the configured base URL"
    );
    assert!(restored.is_configured, "{restored:?}");
    let restored_provider = oxo_flow_web::ai_provider::AiProviderRegistry::global().get_provider();
    assert_eq!(restored_provider.name(), "openai-responses");
    assert_eq!(
        restored_provider.api_url().as_deref(),
        Some("http://127.0.0.1:9/v1/responses")
    );

    // ── 5. Per-user save accepts the provider and resolves to it ─────────────
    // The server save above mirrored its row into the personal-mode user row;
    // clear it so the keyless refusal is exercised on a genuinely fresh row.
    sqlx::query("DELETE FROM ai_provider_config WHERE user_id = 'default'")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear the default user row");
    oxo_flow_web::ai_provider::invalidate_provider_for("default");

    let (status, refused) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(json!({
            "provider": "openai-responses",
            "api_url": "http://127.0.0.1:9/v1",
            "model": "m",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["code"], "AI_KEY_REQUIRED", "{refused}");
    assert!(
        user_row("default").await.is_none(),
        "a rejected keyless user save must not persist a row"
    );

    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(json!({
            "provider": "openai-responses",
            "api_key": "sk-responses-user-key",
            "api_url": "http://127.0.0.1:9/v1",
            "model": "qwen3.8-flash-next",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["provider"], "openai-responses", "{saved}");
    let user = user_row("default").await.expect("persisted user row");
    assert_eq!(user.0, "openai-responses");
    let resolved = oxo_flow_web::ai_provider::resolve_provider_for("default")
        .await
        .expect("resolve the per-user provider");
    assert_eq!(resolved.provider.name(), "openai-responses");
    assert_eq!(
        resolved.provider.api_url().as_deref(),
        Some("http://127.0.0.1:9/v1/responses")
    );
    assert!(resolved.allow_shared_fallback);

    // A blank-key save for the SAME provider keeps the stored user key.
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(json!({
            "provider": "openai-responses",
            "api_url": "http://127.0.0.1:9/v1",
            "model": "qwen3.8-flash-next-nothink",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        user_row("default").await.expect("user row").1,
        "sk-responses-user-key",
        "a blank-key user save for the same provider keeps the stored credential"
    );

    // Switching to another keyed provider with a blank key is still refused
    // (the Responses row's key must never be reused for another vendor).
    let (status, refused) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(json!({
            "provider": "claude",
            "api_url": "https://anthropic.example/v1",
            "model": "claude-model",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["code"], "AI_KEY_REQUIRED", "{refused}");
}
