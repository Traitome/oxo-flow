//! Issue #1694: per-user AI configuration key isolation and the blank-key
//! contract in team mode.
//!
//! Pins:
//!
//! - a per-user key-requiring row without a usable key NEVER borrows the
//!   shared runtime credential: `provider_for` yields Noop, chat answers
//!   `503 AI_NOT_CONFIGURED`, and the shared provider observes zero calls;
//! - `GET /api/ai/config/user` derives `api_key_set`/`is_configured` from the
//!   decrypted credential, so a sealed empty key (`crypto::seal("")` under
//!   `OXO_FLOW_MASTER_KEY`) reports `false`;
//! - `PUT /api/ai/config/user` refuses a blank key for a key-requiring
//!   provider (`400 AI_KEY_REQUIRED`) unless the stored row is the same
//!   provider AND holds a usable credential;
//! - a blank-key provider switch never preserves the previous provider's
//!   ciphertext (the durable SQL enforces the same condition);
//! - keyless Ollama is usable without a key and `disabled` falls back to the
//!   shared runtime; the shared-tier GET agrees with the same usability rules;
//! - `GET /api/ai/config/user` `effective_configured` reports the provider
//!   chat actually resolves for the caller (issue #1751): a working own key
//!   is configured while the shared runtime is off, a `disabled` row is
//!   configured while the shared runtime is usable, a fail-closed keyless row
//!   stays unconfigured even with a usable shared runtime, and a no-row
//!   caller follows the shared state.
//!
//! All credentials are synthetic test values; the shared provider is the
//! scripted backend (no live AI call). One test in a dedicated binary because
//! the master key, registry, and DB are process-wide.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_ai::provider::AiProvider;
use oxo_flow_ai::scripted::{ScriptedBackend, ScriptedTurn};
use oxo_flow_web::infra::crypto;
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

const MASTER_KEY_SENTINEL: &str = "test-master-key-not-a-secret";
const ADMIN_ID: &str = "iso-admin";
const ADMIN_TOKEN: &str = "iso-admin-token";
const BOB_ID: &str = "iso-bob";
const BOB_TOKEN: &str = "iso-bob-token";

async fn seed_users() {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    let now = chrono::Utc::now().to_rfc3339();
    for (id, username, role, token) in [
        (ADMIN_ID, "iso-admin", "admin", ADMIN_TOKEN),
        (BOB_ID, "iso-bob", "user", BOB_TOKEN),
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
         VALUES (?, ?, ?, ?, ?, ?, 1, 1, 0, 3, '2026-01-01T00:00:00Z', \
                 '2026-01-01T00:00:00Z')",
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

async fn stored_row(user_id: Option<&str>) -> Option<(String, String, String, String)> {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    match user_id {
        Some(user_id) => sqlx::query_as(
            "SELECT provider, api_key, api_url, model FROM ai_provider_config WHERE user_id = ?",
        )
        .bind(user_id)
        .fetch_optional(pool)
        .await
        .expect("load user row"),
        None => sqlx::query_as(
            "SELECT provider, api_key, api_url, model FROM ai_provider_config WHERE user_id IS NULL",
        )
        .fetch_optional(pool)
        .await
        .expect("load server row"),
    }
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
async fn per_user_keyless_rows_fail_closed_and_blank_keys_never_cross_providers() {
    common::ensure_db().await;
    // SAFETY: single test in a dedicated binary; clears inherited provider /
    // credential variables and installs a synthetic master key so sealed
    // ciphertexts are non-empty text (the issue's scenario), and disables
    // rate limiting for this multi-request scenario.
    unsafe {
        for name in [
            "OXO_FLOW_AI_PROVIDER",
            "OXO_FLOW_AI_API_KEY",
            "OXO_FLOW_AI_API_URL",
            "OXO_FLOW_AI_MODEL",
            "OXO_FLOW_AI_FALLBACK",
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
        std::env::set_var("OXO_FLOW_MASTER_KEY", MASTER_KEY_SENTINEL);
        std::env::set_var("OXO_FLOW_DISABLE_RATE_LIMIT", "1");
    }
    seed_users().await;

    // Shared runtime: a scripted provider with zero queued turns, so any
    // accidental shared-key attempt is observable as a recorded call.
    let shared_backend = ScriptedBackend::new(vec![]);
    oxo_flow_ai::AI.set_provider(AiProvider::Scripted(shared_backend.clone()));

    let app = server::build_router("team");

    // ── 1. Sealed-empty keyed row reports unconfigured and fails closed ──
    seed_row(
        Some(BOB_ID),
        "openai",
        &crypto::seal(""),
        "https://bob.example/v1",
        "bob-model",
    )
    .await;
    assert!(
        stored_row(Some(BOB_ID))
            .await
            .expect("bob row")
            .1
            .starts_with("v1:"),
        "precondition: the seeded key must be non-empty sealed ciphertext"
    );

    let (status, user) = send(&app, "GET", "/api/ai/config/user", Some(BOB_TOKEN), None).await;
    assert_eq!(status, StatusCode::OK, "{user}");
    assert_eq!(user["user_config"]["provider"], "openai", "{user}");
    assert_eq!(user["user_config"]["api_key_set"], false, "{user}");
    assert_eq!(user["user_config"]["is_configured"], false, "{user}");
    assert_eq!(user["configured"], false, "{user}");
    assert_eq!(
        user["effective_configured"], false,
        "a fail-closed keyless row stays unusable even with a usable shared runtime: {user}"
    );

    let resolved = oxo_flow_web::ai_provider::provider_for(BOB_ID)
        .await
        .expect("resolve provider");
    assert!(
        !resolved.is_usable(),
        "a keyless keyed row must resolve to an unusable provider, got {}",
        resolved.name()
    );

    let (status, chat) = send(
        &app,
        "POST",
        "/api/chat/send/json",
        Some(BOB_TOKEN),
        Some(json!({ "message": "Reply with the single word OK." })),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{chat}");
    assert_eq!(chat["code"], "AI_NOT_CONFIGURED", "{chat}");

    let (status, translate) = send(
        &app,
        "POST",
        "/api/ai/translate",
        Some(BOB_TOKEN),
        Some(json!({ "intent": "isolation-probe-keyless-row" })),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{translate}");
    assert_eq!(translate["code"], "AI_NOT_CONFIGURED", "{translate}");
    assert_eq!(
        shared_backend.observed_calls().await.len(),
        0,
        "a keyless per-user row must never borrow the shared provider"
    );

    // ── 2. User PUT: blank key for a key-requiring provider is refused ──
    let before_row = stored_row(Some(BOB_ID)).await.expect("bob row");
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({
            "provider": "openai",
            "api_url": "https://bob.example/v1",
            "model": "bob-model",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{saved}");
    assert_eq!(saved["code"], "AI_KEY_REQUIRED", "{saved}");
    assert_eq!(
        stored_row(Some(BOB_ID)).await.expect("bob row"),
        before_row,
        "a refused save must not rewrite the row"
    );

    // A fresh user with no row at all is refused the same way.
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({ "provider": "deepseek", "model": "fresh-model" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{saved}");
    assert_eq!(saved["code"], "AI_KEY_REQUIRED", "{saved}");
    assert_eq!(
        stored_row(Some(BOB_ID)).await.expect("bob row").0,
        "openai",
        "refused fresh save leaves the row untouched"
    );

    // ── 3. Explicit key saves, GET reports configured, provider is isolated ──
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({
            "provider": "openai",
            "api_key": "sk-test-bob",
            "api_url": "https://bob.example/v1",
            "model": "bob-model",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["applied_to_runtime"], false, "{saved}");
    let stored = stored_row(Some(BOB_ID)).await.expect("bob row");
    assert_eq!(stored.0, "openai");
    assert!(
        stored.1.starts_with("v1:"),
        "key must be sealed under OXO_FLOW_MASTER_KEY"
    );
    assert_eq!(crypto::open(&stored.1), "sk-test-bob");
    let (_, user) = send(&app, "GET", "/api/ai/config/user", Some(BOB_TOKEN), None).await;
    assert_eq!(user["user_config"]["api_key_set"], true, "{user}");
    assert_eq!(user["user_config"]["is_configured"], true, "{user}");
    assert_eq!(user["configured"], true, "{user}");
    assert_eq!(user["effective_configured"], true, "{user}");
    let resolved = oxo_flow_web::ai_provider::provider_for(BOB_ID)
        .await
        .expect("resolve provider");
    assert_eq!(resolved.name(), "openai");
    assert_eq!(resolved.model().as_deref(), Some("bob-model"));

    // ── 3b. The main regression (#1751): a team non-admin's own working key
    // counts as configured even when the shared runtime is unconfigured ──
    // The shared runtime is disabled (the scripted backend is replaced by
    // Noop) and no server row exists: `/api/ai/config` reports
    // `is_configured: false` (masked for a non-admin), yet chat resolves
    // Bob's own row. `effective_configured` must say so while the stored-row
    // `configured` keeps its existing value.
    oxo_flow_ai::AI.disable().expect("shared runtime off");
    let (_, shared) = send(&app, "GET", "/api/ai/config", Some(BOB_TOKEN), None).await;
    assert_eq!(shared["is_configured"], false, "{shared}");
    let (_, user) = send(&app, "GET", "/api/ai/config/user", Some(BOB_TOKEN), None).await;
    assert_eq!(user["user_config"]["is_configured"], true, "{user}");
    assert_eq!(user["configured"], true, "{user}");
    assert_eq!(
        user["effective_configured"], true,
        "own key must count while the shared runtime is unconfigured: {user}"
    );
    // A no-row caller (the admin) has nothing but the disabled shared
    // runtime: both fields follow the shared state.
    let (_, admin_user) = send(&app, "GET", "/api/ai/config/user", Some(ADMIN_TOKEN), None).await;
    assert_eq!(admin_user["configured"], false, "{admin_user}");
    assert_eq!(
        admin_user["effective_configured"], false,
        "no-row caller equals the shared state: {admin_user}"
    );
    // The same resolution chat performs agrees: Bob's own row is the usable
    // provider, not the disabled shared runtime.
    let bob_resolved = oxo_flow_web::ai_provider::resolve_provider_for(BOB_ID)
        .await
        .expect("resolve provider");
    assert!(bob_resolved.provider.is_usable());
    assert_eq!(bob_resolved.provider.name(), "openai");
    // Restore the shared scripted runtime for the remaining scenarios.
    oxo_flow_ai::AI.set_provider(AiProvider::Scripted(ScriptedBackend::new(vec![])));

    // ── 4. Blank key with a DIFFERENT provider is refused ──
    let before_row = stored_row(Some(BOB_ID)).await.expect("bob row");
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({
            "provider": "claude",
            "api_url": "https://anthropic.example/v1",
            "model": "alice-claude",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{saved}");
    assert_eq!(saved["code"], "AI_KEY_REQUIRED", "{saved}");
    assert_eq!(
        stored_row(Some(BOB_ID)).await.expect("bob row"),
        before_row,
        "a blank-key provider switch must not rewrite or preserve the old key"
    );

    // ── 5. Blank key with the SAME provider keeps the stored key ──
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({
            "provider": "openai",
            "api_url": "https://bob.example/v1",
            "model": "bob-model-2",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let stored = stored_row(Some(BOB_ID)).await.expect("bob row");
    assert_eq!(stored.0, "openai");
    assert_eq!(crypto::open(&stored.1), "sk-test-bob");
    assert_eq!(stored.3, "bob-model-2");
    let resolved = oxo_flow_web::ai_provider::provider_for(BOB_ID)
        .await
        .expect("resolve provider");
    assert_eq!(resolved.model().as_deref(), Some("bob-model-2"));

    // ── 6. Keyless Ollama: no key required, row is usable and keyless ──
    // Issue #1779: a team-mode `user` must not persist a loopback api_url
    // (blind SSRF from the server's network position). The row stays as-is.
    let before_row = stored_row(Some(BOB_ID)).await.expect("bob row");
    let (status, saved) = send(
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
    assert_eq!(status, StatusCode::BAD_REQUEST, "{saved}");
    assert_eq!(saved["code"], "INVALID_AI_API_URL", "{saved}");
    assert!(
        saved["detail"]
            .as_str()
            .is_some_and(|detail| detail.contains("loopback")),
        "{saved}"
    );
    assert!(
        saved["suggestion"]
            .as_str()
            .is_some_and(|suggestion| suggestion.contains("OXO_FLOW_AI_FETCH_ALLOW")),
        "{saved}"
    );
    assert_eq!(
        stored_row(Some(BOB_ID)).await.expect("bob row"),
        before_row,
        "a screened api_url must not rewrite the stored row"
    );

    // An internal/private target is refused in team mode the same way.
    for blocked in [
        "http://169.254.169.254/latest/meta-data/",
        "http://10.0.0.5/v1",
        "http://catalog.internal/v1",
        "file:///etc/passwd",
    ] {
        let (status, saved) = send(
            &app,
            "PUT",
            "/api/ai/config/user",
            Some(BOB_TOKEN),
            Some(json!({
                "provider": "ollama",
                "api_url": blocked,
                "model": "llama-test",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{blocked}: {saved}");
        assert_eq!(saved["code"], "INVALID_AI_API_URL", "{blocked}: {saved}");
        assert_eq!(
            stored_row(Some(BOB_ID)).await.expect("bob row"),
            before_row,
            "{blocked}: a refused save must not rewrite the row"
        );
    }

    // A public hostname is accepted: keyless row, empty credential.
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({
            "provider": "ollama",
            "api_url": "http://ollama.example:11434",
            "model": "llama-test",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        stored_row(Some(BOB_ID)).await.expect("bob row"),
        (
            "ollama".to_string(),
            String::new(),
            "http://ollama.example:11434".to_string(),
            "llama-test".to_string()
        ),
        "Ollama stores no credential and clears the old provider's key"
    );
    let (_, user) = send(&app, "GET", "/api/ai/config/user", Some(BOB_TOKEN), None).await;
    assert_eq!(user["user_config"]["api_key_set"], false, "{user}");
    assert_eq!(user["user_config"]["is_configured"], true, "{user}");
    assert_eq!(user["configured"], true, "{user}");
    assert_eq!(user["effective_configured"], true, "{user}");
    let resolved = oxo_flow_web::ai_provider::provider_for(BOB_ID)
        .await
        .expect("resolve provider");
    assert_eq!(resolved.name(), "ollama");
    assert!(resolved.is_usable());

    // ── 7. Disabled row: no key, not configured, falls back to shared ──
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/user",
        Some(BOB_TOKEN),
        Some(json!({ "provider": "disabled" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(
        stored_row(Some(BOB_ID)).await.expect("bob row").1,
        "",
        "disabled clears the credential"
    );
    let (_, user) = send(&app, "GET", "/api/ai/config/user", Some(BOB_TOKEN), None).await;
    assert_eq!(user["user_config"]["api_key_set"], false, "{user}");
    assert_eq!(user["user_config"]["is_configured"], false, "{user}");
    assert_eq!(user["configured"], false, "{user}");
    assert_eq!(
        user["effective_configured"], true,
        "a disabled row falls back to the usable shared runtime: {user}"
    );
    // A no-row caller equals the shared state: the shared scripted runtime
    // is usable, so an admin with no row reports effective_configured true.
    let (_, admin_user) = send(&app, "GET", "/api/ai/config/user", Some(ADMIN_TOKEN), None).await;
    assert_eq!(admin_user["configured"], true, "{admin_user}");
    assert_eq!(admin_user["effective_configured"], true, "{admin_user}");

    // A disabled row means "use the shared runtime": the acting user's chat
    // now reaches the shared scripted provider and answers.
    let shared_answering = ScriptedBackend::new(vec![ScriptedTurn::content("OK")]);
    oxo_flow_ai::AI.set_provider(AiProvider::Scripted(shared_answering.clone()));
    let (status, chat) = send(
        &app,
        "POST",
        "/api/chat/send/json",
        Some(BOB_TOKEN),
        Some(json!({ "message": "Reply with the single word OK." })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{chat}");
    assert_eq!(chat["message"], "OK", "{chat}");
    assert_eq!(
        shared_answering.observed_calls().await.len(),
        1,
        "disabled row falls back to the shared runtime"
    );

    // ── 7b. Keyless rows discard a non-blank key sent with the request ──
    // The Settings form may still hold a key typed for a previous provider
    // when the operator switches to Ollama or disabled; the credential must
    // not be persisted at rest and `api_key_set` must stay false. A public
    // host keeps the SSRF screen (#1779) satisfied in team mode.
    for provider in ["ollama", "disabled"] {
        let (status, saved) = send(
            &app,
            "PUT",
            "/api/ai/config/user",
            Some(BOB_TOKEN),
            Some(json!({
                "provider": provider,
                "api_key": "sk-stale-for-a-previous-provider",
                "api_url": "http://ollama.example:11434",
                "model": "llama-test",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{provider}: {saved}");
        assert_eq!(
            stored_row(Some(BOB_ID)).await.expect("bob row"),
            (
                provider.to_string(),
                String::new(),
                "http://ollama.example:11434".to_string(),
                "llama-test".to_string()
            ),
            "user-tier {provider} must store an empty credential even when the request carries a key"
        );
        let (_, user) = send(&app, "GET", "/api/ai/config/user", Some(BOB_TOKEN), None).await;
        assert_eq!(
            user["user_config"]["api_key_set"], false,
            "{provider}: {user}"
        );

        let (status, saved) = send(
            &app,
            "PUT",
            "/api/ai/config/server",
            Some(ADMIN_TOKEN),
            Some(json!({
                "provider": provider,
                "api_key": "sk-stale-for-a-previous-provider",
                "api_url": "http://ollama.example:11434",
                "model": "llama-test",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{provider}: {saved}");
        assert_eq!(
            stored_row(None).await.expect("server row"),
            (
                provider.to_string(),
                String::new(),
                "http://ollama.example:11434".to_string(),
                "llama-test".to_string()
            ),
            "server-tier {provider} must store an empty credential even when the request carries a key"
        );
    }

    // The server-tier endpoint refuses the same loopback api_url in team mode
    // and leaves the stored row untouched.
    let before_server = stored_row(None).await.expect("server row");
    let (status, saved) = send(
        &app,
        "PUT",
        "/api/ai/config/server",
        Some(ADMIN_TOKEN),
        Some(json!({
            "provider": "ollama",
            "api_url": "http://127.0.0.1:11434",
            "model": "llama-test",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{saved}");
    assert_eq!(saved["code"], "INVALID_AI_API_URL", "{saved}");
    assert_eq!(
        stored_row(None).await.expect("server row"),
        before_server,
        "a screened server-tier api_url must not rewrite the stored row"
    );
    // The admin runtime-only endpoint screens too: no reconfiguration.
    let (status, saved) = send(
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
    assert_eq!(status, StatusCode::BAD_REQUEST, "{saved}");
    assert_eq!(saved["code"], "INVALID_AI_API_URL", "{saved}");
    // The server-tier loop above left a shared row behind; step 8 seeds its
    // own, so clear it first (the GET reads a single shared row).
    sqlx::query("DELETE FROM ai_provider_config WHERE user_id IS NULL")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear server rows written by 7b");

    // ── 8. Shared-tier GET: sealed empty key reports needs-reauth ──
    seed_row(
        None,
        "openai",
        &crypto::seal(""),
        "https://shared.example/v1",
        "shared-model",
    )
    .await;
    let (status, server_config) = send(
        &app,
        "GET",
        "/api/ai/config/server",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{server_config}");
    assert_eq!(server_config["configured"], false, "{server_config}");
    assert_eq!(server_config["requires_reauth"], true, "{server_config}");
    assert!(
        server_config["message"]
            .as_str()
            .is_some_and(|message| message.contains("re-enter")),
        "{server_config}"
    );

    // A shared Ollama row is configured without a key and needs no reauth.
    sqlx::query("DELETE FROM ai_provider_config WHERE user_id IS NULL")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear server row");
    seed_row(None, "ollama", "", "http://ollama.example:11434", "llama3").await;
    let (status, server_config) = send(
        &app,
        "GET",
        "/api/ai/config/server",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{server_config}");
    assert_eq!(server_config["configured"], true, "{server_config}");
    assert_eq!(server_config["requires_reauth"], false, "{server_config}");

    // A shared `disabled` row is not configured and needs no reauth.
    sqlx::query("DELETE FROM ai_provider_config WHERE user_id IS NULL")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear server row");
    seed_row(None, "disabled", "", "", "").await;
    let (status, server_config) = send(
        &app,
        "GET",
        "/api/ai/config/server",
        Some(ADMIN_TOKEN),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{server_config}");
    assert_eq!(server_config["configured"], false, "{server_config}");
    assert_eq!(server_config["requires_reauth"], false, "{server_config}");
}
