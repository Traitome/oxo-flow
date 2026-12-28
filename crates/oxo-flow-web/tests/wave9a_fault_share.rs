//! Issue #1803: the public share landing must not answer `200` with
//! `owner: null` / `recent_run: null` when its storage reads fail.
//!
//! `get_share_landing` maps both reads through `db_err` (`500 DB_ERROR`),
//! mirroring the pipeline fetch. `null` is reserved for a genuinely missing
//! row (deleted owner, no terminal run).
//!
//! Dedicated binary: the process-global storage backend is a delegating
//! fault wrapper installed once; knob use is serialized by [`KNOB_LOCK`].

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use oxo_flow_web::server;
use serde_json::Value;
use tower::ServiceExt;

// Only `db_url` is used by fault-wrapper binaries; the wrapper installs
// the backend itself, so the remaining harness helpers are unlinked.
#[allow(dead_code)]
mod common;
#[path = "common/fault_backend.rs"]
mod fault_backend;

use fault_backend::FailMode;

static KNOB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const SHARE_TOKEN: &str = "w9a-share-token";
const PIPELINE_ID: &str = "w9a-share-pipeline";
const TOML: &str = "[workflow]\nname = \"shared\"\n";

async fn seed_share(pool: &sqlx::SqlitePool) {
    sqlx::query(
        "INSERT OR REPLACE INTO pipelines (id, user_id, name, version, toml_content, \
         rules_count, visibility, created_at, updated_at) \
         VALUES (?, 'default', 'shared-pipeline', '1.0', ?, 0, 'public', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(PIPELINE_ID)
    .bind(TOML)
    .execute(pool)
    .await
    .expect("seed pipeline");
    sqlx::query(
        "INSERT OR REPLACE INTO shares (id, pipeline_id, owner_id, token, visibility, \
         created_at) VALUES ('w9a-share-row', ?, 'default', ?, 'public', \
         '2026-01-01T00:00:00Z')",
    )
    .bind(PIPELINE_ID)
    .bind(SHARE_TOKEN)
    .execute(pool)
    .await
    .expect("seed share");
}

async fn get_landing(app: &axum::Router, token: &str) -> (StatusCode, Value, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/share/{token}"))
                .body(Body::empty())
                .unwrap(),
        )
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

#[tokio::test]
async fn share_landing_recent_run_read_failure_is_500_db_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_share(pool).await;
    let app = server::build_router("personal");

    // Healthy baseline: owner resolves, no terminal run → recent_run null.
    let (status, body, _) = get_landing(&app, SHARE_TOKEN).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["owner"], "default", "{body}");
    assert_eq!(body["recent_run"], Value::Null, "{body}");
    assert_eq!(body["pipeline"]["name"], "shared-pipeline", "{body}");

    // Fault: the recent-run read errors → 500 DB_ERROR, no driver text.
    handle.fail_get_latest_terminal_run_for_pipeline(FailMode::Always);
    let (status, body, raw) = get_landing(&app, SHARE_TOKEN).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["code"], "DB_ERROR", "{body}");
    assert!(
        !raw.contains("simulated storage failure"),
        "raw driver text leaked into the response: {raw}"
    );
    handle.clear_all();
}

#[tokio::test]
async fn share_landing_owner_read_failure_is_500_db_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_share(pool).await;
    let app = server::build_router("personal");

    // Fault: the owner read errors → 500 DB_ERROR, never `owner: null`.
    handle.fail_get_user_by_id(FailMode::Always);
    let (status, body, raw) = get_landing(&app, SHARE_TOKEN).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["code"], "DB_ERROR", "{body}");
    assert!(
        !raw.contains("simulated storage failure"),
        "raw driver text leaked into the response: {raw}"
    );
    handle.clear_all();
}

#[tokio::test]
async fn share_landing_genuinely_missing_owner_is_null_when_storage_is_healthy() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_share(pool).await;
    // Owner lookup delegates but the row is absent: a deleted-account owner
    // is the documented `null` outcome (the share row's FK would normally
    // cascade, so model the gap directly through the read).
    handle.user_lookup_returns_none(true);

    let app = server::build_router("personal");
    let (status, body, raw) = get_landing(&app, SHARE_TOKEN).await;
    cleanup_after(handle).await;

    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(body["owner"], Value::Null, "{body}");
    assert_eq!(body["recent_run"], Value::Null, "{body}");
    assert_eq!(body["pipeline"]["name"], "shared-pipeline", "{body}");
}

async fn cleanup_after(handle: &fault_backend::FaultHandle) {
    handle.clear_all();
}
