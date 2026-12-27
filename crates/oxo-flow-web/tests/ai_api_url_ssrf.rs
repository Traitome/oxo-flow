//! Issue #1779: provider `api_url` SSRF screen.
//!
//! Team mode must reject loopback/internal `api_url` values at every config
//! save handler (`PUT /api/ai/config/user`, `PUT /api/ai/config/server`,
//! `POST /api/ai/config`), and a row seeded before the screen (or written
//! directly to the database) must fail closed at provider resolution and be
//! skipped by startup restore. An allowlisted host (`OXO_FLOW_AI_FETCH_ALLOW`)
//! passes the screen even in team mode.
//!
//! One test in a dedicated binary: env mutation, the running mode, and the
//! AI registry are process-global.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

const ADMIN_ID: &str = "ssrf-admin";
const ADMIN_TOKEN: &str = "ssrf-admin-token";
const BOB_ID: &str = "ssrf-bob";
const BOB_TOKEN: &str = "ssrf-bob-token";

async fn seed_users() {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    let now = chrono::Utc::now().to_rfc3339();
    for (id, username, role, token) in [
        (ADMIN_ID, "ssrf-admin", "admin", ADMIN_TOKEN),
        (BOB_ID, "ssrf-bob", "user", BOB_TOKEN),
    ] {
        sqlx::query(
            "INSERT OR REPLACE INTO users (id, username, role, auth_type, created_at) \
             VALUES (?, ?, ?, 'password', ?)",
        )
        .bind(id)
        .bind(username)
        .bind(role)
        .bind(&now)
        .execute(pool)
        .await
        .expect("seed user");
        sqlx::query(
            "INSERT OR REPLACE INTO sessions (token, user_id, created_at, expires_at) \
             VALUES (?, ?, ?, '2999-01-01T00:00:00Z')",
        )
        .bind(token)
        .bind(id)
        .bind(&now)
        .execute(pool)
        .await
        .expect("seed session");
    }
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(pool)
        .await
        .expect("clear AI rows");
}

async fn seed_row(
    user_id: Option<&str>,
    provider: &str,
    api_key: &str,
    api_url: &str,
    model: &str,
) {
    sqlx::query(
        "INSERT INTO ai_provider_config (id, user_id, provider, api_key, api_url, model, \
         search_enabled, monitor_enabled, auto_retry_enabled, max_correction_rounds, \
         created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, 1, 1, 0, 3, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(user_id)
    .bind(provider)
    .bind(api_key)
    .bind(api_url)
    .bind(model)
    .execute(oxo_flow_web::infra::db::sqlite::pool())
    .await
    .expect("seed AI row");
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        builder = builder.header("authorization", format!("Bearer {token}"));
    }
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

#[tokio::test]
async fn team_mode_screens_provider_api_urls_and_fails_closed_on_seeded_rows() {
    common::ensure_db().await;
    // SAFETY: single test in a dedicated binary; clears inherited provider
    // variables and disables rate limiting for this multi-request scenario.
    unsafe {
        for name in [
            "OXO_FLOW_AI_PROVIDER",
            "OXO_FLOW_AI_API_KEY",
            "OXO_FLOW_AI_API_URL",
            "OXO_FLOW_AI_MODEL",
            "OXO_FLOW_AI_FALLBACK",
            "OXO_FLOW_AI_FETCH_ALLOW",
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
        std::env::set_var("OXO_FLOW_DISABLE_RATE_LIMIT", "1");
    }
    seed_users().await;

    let app = server::build_router("team");
    assert_eq!(server::running_mode(), "team");
    oxo_flow_ai::AI
        .disable()
        .expect("shared runtime starts disabled");

    // ── 1. Defense in depth: a row seeded before the screen fails closed ──
    seed_row(
        Some(BOB_ID),
        "ollama",
        "",
        "http://127.0.0.1:11434",
        "llama-test",
    )
    .await;
    let resolved = oxo_flow_web::ai_provider::resolve_provider_for(BOB_ID)
        .await
        .expect("resolve must not error");
    assert!(
        !resolved.allow_shared_fallback,
        "a disallowed api_url must fail closed, not borrow the shared provider"
    );
    assert!(
        !resolved.provider.is_usable(),
        "a disallowed api_url must resolve to Noop, got {}",
        resolved.provider.name()
    );

    // A seeded keyed row with a metadata endpoint fails closed too.
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear AI rows");
    seed_row(
        Some(BOB_ID),
        "openai",
        "sk-test-bob",
        "http://169.254.169.254/latest/meta-data/",
        "bob-model",
    )
    .await;
    let resolved = oxo_flow_web::ai_provider::resolve_provider_for(BOB_ID)
        .await
        .expect("resolve must not error");
    assert!(
        !resolved.provider.is_usable(),
        "{}",
        resolved.provider.name()
    );
    assert!(!resolved.allow_shared_fallback);

    // ── 2. Startup restore skips a disallowed server row ──
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear AI rows");
    seed_row(None, "ollama", "", "http://127.0.0.1:11434", "llama-test").await;
    oxo_flow_ai::AI.disable().expect("reset the registry");
    oxo_flow_web::domains::ai::handlers::restore_ai_config_from_db().await;
    assert_eq!(
        oxo_flow_web::ai_provider::AiProviderRegistry::global()
            .get_config()
            .provider,
        "disabled",
        "a stored loopback api_url must not be restored in team mode"
    );

    // Positive control: a public endpoint restores.
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear AI rows");
    seed_row(
        None,
        "ollama",
        "",
        "http://ollama.example:11434",
        "llama-test",
    )
    .await;
    oxo_flow_ai::AI.disable().expect("reset the registry");
    oxo_flow_web::domains::ai::handlers::restore_ai_config_from_db().await;
    assert_eq!(
        oxo_flow_web::ai_provider::AiProviderRegistry::global()
            .get_config()
            .provider,
        "ollama",
        "a public stored endpoint restores"
    );

    // ── 3. Save handlers answer 400 INVALID_AI_API_URL (structured) ──
    let (status, body) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({
            "provider": "ollama",
            "api_url": "http://127.0.0.1:11434",
            "model": "llama-test",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_AI_API_URL", "{body}");
    assert!(
        body["suggestion"]
            .as_str()
            .is_some_and(|s| s.contains("OXO_FLOW_AI_FETCH_ALLOW")),
        "{body}"
    );

    // ── 4. Allowlisted host passes in team mode ──
    // SAFETY: single test in a dedicated binary.
    unsafe {
        std::env::set_var("OXO_FLOW_AI_FETCH_ALLOW", "ollama.internal");
    }
    let (status, body) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({
            "provider": "ollama",
            "api_url": "http://ollama.internal:11434",
            "model": "llama-test",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let resolved = oxo_flow_web::ai_provider::provider_for(BOB_ID)
        .await
        .expect("allowlisted host resolves");
    assert_eq!(resolved.name(), "ollama");
    assert!(resolved.is_usable());

    // The allowlist is exact-host: loopback stays rejected even while set.
    let (status, body) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({
            "provider": "ollama",
            "api_url": "http://127.0.0.1:11434",
            "model": "llama-test",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_AI_API_URL", "{body}");

    // ── 5. Admin runtime endpoint screens too ──
    let (status, body) = send(
        &app,
        "POST",
        "/api/ai/config",
        Some(ADMIN_TOKEN),
        Some(json!({
            "provider": "ollama",
            "api_url": "http://169.254.169.254/latest/meta-data/",
            "model": "llama-test",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_AI_API_URL", "{body}");
}
