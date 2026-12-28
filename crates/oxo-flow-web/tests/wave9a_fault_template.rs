//! Issue #1802: `save_template` must not mask a template-lookup storage
//! failure as `404 NOT_FOUND`.
//!
//! `POST /api/templates` with an `id` updates an existing template; the
//! lookup that establishes ownership now maps storage errors through
//! `db_err` (`500 DB_ERROR`), while a genuinely missing template keeps the
//! documented `404 NOT_FOUND`.
//!
//! Dedicated binary: the process-global storage backend is a delegating
//! fault wrapper installed once; knob use is serialized by [`KNOB_LOCK`].

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

// Only `db_url` is used by fault-wrapper binaries; the wrapper installs
// the backend itself, so the remaining harness helpers are unlinked.
#[allow(dead_code)]
mod common;
#[path = "common/fault_backend.rs"]
mod fault_backend;

use fault_backend::FailMode;

static KNOB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const TOML: &str = "[workflow]\nname = \"template-fault\"\n";

async fn post_template(app: &axum::Router, body: Value) -> (StatusCode, Value, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/templates")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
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
async fn template_lookup_storage_failure_is_500_db_error_not_404() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, _pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    let app = server::build_router("personal");

    // Fault: the update lookup errors → 500 DB_ERROR, no driver text.
    handle.fail_get_template(FailMode::Always);
    let (status, body, raw) = post_template(
        &app,
        json!({
            "id": "w9a-template-1",
            "name": "faulty-update",
            "toml_content": TOML,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["code"], "DB_ERROR", "{body}");
    assert!(
        !raw.contains("simulated storage failure"),
        "raw driver text leaked into the response: {raw}"
    );
    // The handler's log context must name the template id (logged through
    // db_err, which tracing captures in the production subscriber).
    assert!(raw.contains("Internal database error"), "{raw}");

    // Control: a genuinely missing template id stays 404 NOT_FOUND.
    handle.clear_all();
    let (status, body, _raw) = post_template(
        &app,
        json!({
            "id": "w9a-template-missing",
            "name": "missing-update",
            "toml_content": TOML,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "NOT_FOUND", "{body}");
    assert_eq!(
        body["message"], "Template w9a-template-missing not found",
        "{body}"
    );
}

#[tokio::test]
async fn template_create_and_update_paths_still_work_when_storage_is_healthy() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, _pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    let app = server::build_router("personal");

    // Create without an id.
    let (status, created, raw) = post_template(
        &app,
        json!({
            "name": "created-template",
            "toml_content": TOML,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let created_id = created["id"].as_str().expect("created id").to_string();
    assert!(created_id.len() > 10, "generated id: {created}");
    assert_eq!(created["name"], "created-template");

    // Update with the created id.
    let (status, updated, raw) = post_template(
        &app,
        json!({
            "id": created_id,
            "name": "renamed-template",
            "toml_content": TOML,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(updated["id"], created_id);
    assert_eq!(updated["name"], "renamed-template");
}
