//! Issue #1798: storage failures on the API-key / session / SSE-ticket auth
//! paths must answer `500 DB_ERROR` (or be logged and surfaced) — never a
//! misleading `401 INVALID_API_KEY` / `200 authenticated:false` / `401
//! "Ticket user no longer exists"`.
//!
//! Dedicated binary: team mode (`build_router("team")`) is process-global,
//! and the storage backend is a delegating fault wrapper installed once.
//! Request flows:
//!
//! - `/api/auth/me` is a public route, so `auth_me_in` resolves the
//!   `X-API-Key` / Bearer credential itself.
//! - `/api/pipelines` is protected: `require_auth` resolves the API key
//!   first; `GET /api/users` then calls `require_admin` → `resolve_admin`,
//!   which resolves the API key a second time.
//! - `/api/events` is public; the one-time ticket handler looks the ticket's
//!   user up in storage.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use oxo_flow_web::sse::issue_ticket;
use serde_json::Value;
use tower::ServiceExt;

// Only `db_url` is used by fault-wrapper binaries; the wrapper installs
// the backend itself, so the remaining harness helpers are unlinked.
#[allow(dead_code)]
mod common;
#[path = "common/fault_backend.rs"]
mod fault_backend;

use fault_backend::FailMode;

/// The installed fault backend is process-global; serialize knob use.
static KNOB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const ADMIN_ID: &str = "w9a-admin";
const ADMIN_KEY: &str = "oxo_w9a_admin_key_do_not_use_in_prod";
const ADMIN_TOKEN: &str = "w9a-admin-token";
const USER_ID: &str = "w9a-user";
const USER_KEY: &str = "oxo_w9a_user_key_do_not_use_in_prod";
const USER_TOKEN: &str = "w9a-user-token";

fn sha256_hex(input: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

async fn seed_identity(pool: &sqlx::SqlitePool, id: &str, role: &str, token: &str, key: &str) {
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR REPLACE INTO users (id, username, role, auth_type, created_at) \
         VALUES (?, ?, ?, 'password', ?)",
    )
    .bind(id)
    .bind(id)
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
    sqlx::query(
        "INSERT OR REPLACE INTO api_keys (id, user_id, name, key_hash, created_at, revoked) \
         VALUES (?, ?, 'w9a', ?, ?, 0)",
    )
    .bind(format!("key-{id}"))
    .bind(id)
    .bind(sha256_hex(key))
    .bind(&now)
    .execute(pool)
    .await
    .expect("seed api key");
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    header: Option<(&str, &str)>,
) -> (StatusCode, Value, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some((name, value)) = header {
        builder = builder.header(name, value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value, text)
}

fn assert_db_error(status: StatusCode, body: &Value, raw: &str, what: &str) {
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{what}: {body}");
    assert_eq!(body["code"], "DB_ERROR", "{what}: {body}");
    assert!(
        !raw.contains("simulated storage failure"),
        "{what}: raw driver text leaked into the response: {raw}"
    );
}

#[tokio::test]
async fn api_key_storage_failure_on_auth_me_is_500_db_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_identity(pool, ADMIN_ID, "admin", ADMIN_TOKEN, ADMIN_KEY).await;
    let app = server::build_router("team");

    // Healthy: the API key resolves to the admin identity.
    let (status, body, _) = send(&app, "GET", "/api/auth/me", Some(("x-api-key", ADMIN_KEY))).await;
    assert_eq!(status, StatusCode::OK, "healthy /api/auth/me: {body}");
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["username"], ADMIN_ID);
    assert_eq!(body["role"], "admin");

    // Fault: `resolve_api_key` errors → 500 DB_ERROR, never unauthenticated.
    handle.fail_resolve_api_key(FailMode::Always);
    let (status, body, raw) =
        send(&app, "GET", "/api/auth/me", Some(("x-api-key", ADMIN_KEY))).await;
    assert_db_error(
        status,
        &body,
        &raw,
        "GET /api/auth/me with failing API key store",
    );

    // Control: an unknown key (storage healthy) still answers unauthenticated
    // — `Ok(None)` is not a storage failure.
    handle.clear_all();
    let (status, body, _) = send(
        &app,
        "GET",
        "/api/auth/me",
        Some(("x-api-key", "oxo_definitely_unknown_key")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["authenticated"], false, "{body}");
}

#[tokio::test]
async fn api_key_storage_failure_in_require_auth_is_500_db_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_identity(pool, USER_ID, "user", USER_TOKEN, USER_KEY).await;
    let app = server::build_router("team");

    // Healthy: a valid non-admin key reaches the protected route (200).
    let (status, body, _) =
        send(&app, "GET", "/api/pipelines", Some(("x-api-key", USER_KEY))).await;
    assert_eq!(status, StatusCode::OK, "healthy /api/pipelines: {body}");

    // Fault: middleware can't resolve the key → 500 DB_ERROR (not 401).
    handle.fail_resolve_api_key(FailMode::Always);
    let (status, body, raw) =
        send(&app, "GET", "/api/pipelines", Some(("x-api-key", USER_KEY))).await;
    assert_db_error(
        status,
        &body,
        &raw,
        "require_auth with failing API key store",
    );

    // Control: unknown key → the documented 401 INVALID_API_KEY.
    handle.clear_all();
    let (status, body, _) = send(
        &app,
        "GET",
        "/api/pipelines",
        Some(("x-api-key", "oxo_definitely_unknown_key")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "INVALID_API_KEY", "{body}");
}

#[tokio::test]
async fn api_key_storage_failure_in_resolve_admin_is_500_db_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_identity(pool, ADMIN_ID, "admin", ADMIN_TOKEN, ADMIN_KEY).await;
    let app = server::build_router("team");

    // Healthy: admin key clears require_auth (call 1) and require_admin's
    // resolve_admin (call 2).
    let (status, body, _) = send(&app, "GET", "/api/users", Some(("x-api-key", ADMIN_KEY))).await;
    assert_eq!(status, StatusCode::OK, "healthy GET /api/users: {body}");

    // Fault from the SECOND resolve_api_key call on: require_auth succeeds,
    // resolve_admin hits the storage error → 500 DB_ERROR (never 401).
    handle.fail_resolve_api_key(FailMode::FromNth(2));
    let (status, body, raw) = send(&app, "GET", "/api/users", Some(("x-api-key", ADMIN_KEY))).await;
    assert_db_error(
        status,
        &body,
        &raw,
        "resolve_admin with failing API key store",
    );

    // Control: unknown key is still 401 INVALID_API_KEY at the middleware.
    handle.clear_all();
    let (status, body, _) = send(
        &app,
        "GET",
        "/api/users",
        Some(("x-api-key", "oxo_definitely_unknown_key")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "INVALID_API_KEY", "{body}");
}

#[tokio::test]
async fn session_lookup_failure_on_auth_me_is_500_db_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_identity(pool, ADMIN_ID, "admin", ADMIN_TOKEN, ADMIN_KEY).await;
    let app = server::build_router("team");

    // Healthy Bearer session.
    let bearer = format!("Bearer {ADMIN_TOKEN}");
    let (status, body, _) = send(
        &app,
        "GET",
        "/api/auth/me",
        Some(("authorization", &bearer)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["username"], ADMIN_ID);

    // Fault: `get_session` errors → 500 DB_ERROR (not 200 unauthenticated).
    handle.fail_get_session(FailMode::Always);
    let (status, body, raw) = send(
        &app,
        "GET",
        "/api/auth/me",
        Some(("authorization", &bearer)),
    )
    .await;
    assert_db_error(
        status,
        &body,
        &raw,
        "GET /api/auth/me Bearer with failing session store",
    );

    // Control: an unknown Bearer token is the documented unauthenticated
    // status probe (200 authenticated:false).
    handle.clear_all();
    let (status, body, _) = send(
        &app,
        "GET",
        "/api/auth/me",
        Some(("authorization", "Bearer no-such-token")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["authenticated"], false, "{body}");
}

#[tokio::test]
async fn sse_ticket_user_lookup_failure_is_500_db_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_identity(pool, USER_ID, "user", USER_TOKEN, USER_KEY).await;
    let app = server::build_router("team");

    // Fault: ticket lookup fails → 500 DB_ERROR, never 401 "user no longer
    // exists".
    handle.fail_get_user_by_id(FailMode::Always);
    let ticket = issue_ticket(USER_ID);
    let (status, body, raw) =
        send(&app, "GET", &format!("/api/events?ticket={ticket}"), None).await;
    assert_db_error(
        status,
        &body,
        &raw,
        "GET /api/events ticket with failing user store",
    );

    // Control: a ticket for a user that no longer exists → 401 INVALID_TOKEN
    // with the documented message.
    handle.clear_all();
    let ghost_ticket = issue_ticket("w9a-ghost-user");
    let (status, body, _) = send(
        &app,
        "GET",
        &format!("/api/events?ticket={ghost_ticket}"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "INVALID_TOKEN", "{body}");
    assert_eq!(body["message"], "Ticket user no longer exists", "{body}");

    // Control: no ticket at all → 401 INVALID_TOKEN mentioning the ticket.
    let (status, body, _) = send(&app, "GET", "/api/events", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "INVALID_TOKEN", "{body}");
}

#[tokio::test]
async fn bearer_session_lookup_failure_in_require_auth_is_500_db_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_identity(pool, USER_ID, "user", USER_TOKEN, USER_KEY).await;
    let app = server::build_router("team");
    let bearer = format!("Bearer {USER_TOKEN}");

    // Healthy: a live Bearer session reaches the protected route.
    let (status, body, _) = send(
        &app,
        "GET",
        "/api/pipelines",
        Some(("authorization", &bearer)),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "healthy Bearer /api/pipelines: {body}"
    );

    // Fault: the middleware cannot read the session row → 500 DB_ERROR,
    // never 401 INVALID_TOKEN.
    handle.fail_get_session(FailMode::Always);
    let (status, body, raw) = send(
        &app,
        "GET",
        "/api/pipelines",
        Some(("authorization", &bearer)),
    )
    .await;
    assert_db_error(
        status,
        &body,
        &raw,
        "require_auth Bearer with failing session store",
    );

    // Control: a genuinely unknown token (storage healthy) stays the
    // documented 401 INVALID_TOKEN.
    handle.clear_all();
    let (status, body, _) = send(
        &app,
        "GET",
        "/api/pipelines",
        Some(("authorization", "Bearer no-such-session-token")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "INVALID_TOKEN", "{body}");
}

#[tokio::test]
async fn bearer_user_lookup_failure_in_require_auth_is_500_db_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_identity(pool, USER_ID, "user", USER_TOKEN, USER_KEY).await;
    let app = server::build_router("team");
    let bearer = format!("Bearer {USER_TOKEN}");

    // Healthy: the session resolves to its user row.
    let (status, body, _) = send(
        &app,
        "GET",
        "/api/pipelines",
        Some(("authorization", &bearer)),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "healthy Bearer /api/pipelines: {body}"
    );

    // Fault: the session row is read, but the user lookup fails → 500
    // DB_ERROR, never 401 AUTH_REQUIRED.
    handle.fail_get_user_by_id(FailMode::Always);
    let (status, body, raw) = send(
        &app,
        "GET",
        "/api/pipelines",
        Some(("authorization", &bearer)),
    )
    .await;
    assert_db_error(
        status,
        &body,
        &raw,
        "require_auth Bearer with failing user store",
    );

    // Control: a session whose user row is genuinely gone stays the
    // documented 401 INVALID_TOKEN.
    handle.clear_all();
    handle.user_lookup_returns_none(true);
    let (status, body, _) = send(
        &app,
        "GET",
        "/api/pipelines",
        Some(("authorization", &bearer)),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "INVALID_TOKEN", "{body}");
    handle.clear_all();
}
