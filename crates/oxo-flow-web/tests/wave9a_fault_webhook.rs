//! Issue #1807: a corrupt persisted webhook `events` JSON must fail closed
//! instead of silently defaulting to `[]` (which means "both terminal
//! events" and broadens delivery).
//!
//! `load_settings` logs `webhook config events JSON is invalid` and returns
//! `None`, so `GET /api/webhook` reports the unconfigured defaults and a
//! `PUT` enabling delivery without a new signing secret is refused with
//! `400 WEBHOOK_SECRET_REQUIRED`. A storage read error likewise degrades to
//! unconfigured with a logged warning instead of a panic/fabricated state.
//!
//! Dedicated binary: the process-global storage backend is a delegating
//! fault wrapper installed once; knob use is serialized by [`KNOB_LOCK`].

use std::io::Write;
use std::sync::{Arc, Mutex};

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

#[derive(Clone, Default)]
struct CapturedLog(Arc<Mutex<Vec<u8>>>);

impl CapturedLog {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("log lock")).to_string()
    }
}

impl Write for CapturedLog {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLog {
    type Writer = CapturedLog;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn capture_subscriber(captured: &CapturedLog) -> impl tracing::Subscriber + Send + Sync {
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(captured.clone())
        .finish()
}

async fn seed_corrupt_events_row(pool: &sqlx::SqlitePool, events: &str) {
    sqlx::query(
        "INSERT INTO webhook_config (id, url, secret, enabled, events, signature_scheme, updated_at) \
         VALUES (1, 'https://hooks.example/alive', NULL, 1, ?, 'hmac-sha256', \
                 '2026-10-25T00:00:00Z') \
         ON CONFLICT(id) DO UPDATE SET url = excluded.url, secret = excluded.secret, \
         enabled = excluded.enabled, events = excluded.events, \
         signature_scheme = excluded.signature_scheme, updated_at = excluded.updated_at",
    )
    .bind(events)
    .execute(pool)
    .await
    .expect("seed webhook row");
}

async fn clear_webhook_row(pool: &sqlx::SqlitePool) {
    sqlx::query("DELETE FROM webhook_config WHERE id = 1")
        .execute(pool)
        .await
        .expect("clear webhook row");
}

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value, String) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&bytes).to_string();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, parsed, text)
}

#[tokio::test]
async fn corrupt_events_json_fails_closed_and_blocks_enabling_without_a_secret() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_corrupt_events_row(pool, r#"["workflow_completed""#).await;

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    // load_settings must return None (fail closed) and log a warning naming
    // the parse failure — never default to `[]`.
    let settings = oxo_flow_web::domains::observability::webhook::load_settings().await;
    assert!(
        settings.is_none(),
        "corrupt events JSON must degrade the config to unconfigured"
    );
    let logged = captured.text();
    assert!(
        logged.contains("webhook config events JSON is invalid"),
        "the parse failure must be logged: {logged}"
    );

    let app = server::build_router("personal");

    // GET reports the unconfigured defaults (delivery disabled).
    let (status, body, raw) = send_json(&app, Method::GET, "/api/webhook", None).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(body["enabled"], false, "{body}");
    assert_eq!(body["url"], "", "{body}");
    assert_eq!(body["secret_set"], false, "{body}");
    assert_eq!(body["events"], json!([]), "{body}");
    assert_eq!(body["signature_scheme"], "hmac-sha256", "{body}");

    // PUT enabling without a new secret is refused because the corrupt row
    // is treated as unconfigured (its stored secret cannot be reused).
    let (status, body, raw) = send_json(
        &app,
        Method::PUT,
        "/api/webhook",
        Some(json!({
            "enabled": true,
            "url": "https://hooks.example/hook",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert_eq!(body["code"], "WEBHOOK_SECRET_REQUIRED", "{body}");

    // PUT with a fresh secret saves cleanly, replacing the corrupt events JSON.
    let (status, body, raw) = send_json(
        &app,
        Method::PUT,
        "/api/webhook",
        Some(json!({
            "enabled": true,
            "url": "https://hooks.example/hook",
            "secret": "w9a-test-secret",
            "events": ["workflow_completed"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(body["status"], "saved", "{body}");
    assert_eq!(body["enabled"], true, "{body}");
    assert_eq!(body["events"], json!(["workflow_completed"]), "{body}");

    // A subsequent GET reads the repaired row.
    let (status, body, raw) = send_json(&app, Method::GET, "/api/webhook", None).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(body["enabled"], true, "{body}");
    assert_eq!(body["url"], "https://hooks.example/hook", "{body}");
    assert_eq!(body["secret_set"], true, "{body}");
    assert_eq!(body["events"], json!(["workflow_completed"]), "{body}");

    clear_webhook_row(pool).await;
    handle.clear_all();
}

#[tokio::test]
async fn unreadable_webhook_config_logs_a_warning_and_answers_defaults() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_corrupt_events_row(pool, r#"["workflow_completed"]"#).await;
    handle.fail_get_webhook_config(FailMode::Always);

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    // The storage error is logged and read as unconfigured, never as a
    // fabricated enabled state.
    let settings = oxo_flow_web::domains::observability::webhook::load_settings().await;
    assert!(settings.is_none(), "a read failure yields no settings");
    let logged = captured.text();
    assert!(
        logged.contains("webhook config read failed"),
        "the storage error must be logged: {logged}"
    );

    let app = server::build_router("personal");
    let (status, body, raw) = send_json(&app, Method::GET, "/api/webhook", None).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert_eq!(body["enabled"], false, "{body}");
    assert_eq!(body["url"], "", "{body}");

    handle.clear_all();
    clear_webhook_row(pool).await;
}
