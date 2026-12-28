//! Issue #1800: `cancel_run` swallowing a `get_run_pid` storage error and
//! reporting a confirmed clean cancel (`unresolved_jobs: []`).
//!
//! When no in-memory process group is registered for a run, the handler
//! falls back to the persisted `runs.pid`. A storage failure on that read is
//! logged server-side and surfaced to the caller as ONE `unresolved_jobs`
//! entry with a generic reason (never the driver text). Only the
//! `Ok`-derived "no pid" case keeps the old `unresolved_jobs: []` outcome.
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

use fault_backend::{FAULT_MESSAGE, FailMode};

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

async fn insert_run_row(pool: &sqlx::SqlitePool, run_id: &str, status: &str, pid: Option<i64>) {
    sqlx::query(
        "INSERT INTO runs (id, user_id, pipeline_snapshot, workflow_name, status, phase, pid, \
         workdir, started_at, created_at) \
         VALUES (?, 'default', '', 'cancel-pid-test', ?, 'executing', ?, ?, \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(run_id)
    .bind(status)
    .bind(pid)
    .bind(format!("/tmp/oxo-w9a-cancel-pid-{run_id}"))
    .execute(pool)
    .await
    .expect("insert run row");
}

async fn post_cancel(app: &axum::Router, run_id: &str) -> (StatusCode, Value, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/runs/{run_id}/cancel"))
                .header("content-type", "application/json")
                .body(Body::from(json!({}).to_string()))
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
async fn get_run_pid_storage_failure_surfaces_one_unresolved_job() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    insert_run_row(pool, "w9a-cancel-pid-err", "running", None).await;
    // No in-memory pgid is registered for this run (simulates a server
    // restart): cancel must fall back to the persisted pid, whose read fails.
    handle.fail_get_run_pid(FailMode::Always);

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let app = server::build_router("personal");
    let (status, body, raw) = post_cancel(&app, "w9a-cancel-pid-err").await;

    assert_eq!(status, StatusCode::OK, "cancel response: {body}");
    assert_eq!(body["status"], "cancelled", "{body}");
    let unresolved = body["unresolved_jobs"]
        .as_array()
        .unwrap_or_else(|| panic!("unresolved_jobs must be an array: {body}"));
    assert_eq!(
        unresolved.len(),
        1,
        "a failed pid lookup must surface exactly one unresolved job: {body}"
    );
    assert_eq!(unresolved[0]["run_id"], "w9a-cancel-pid-err");
    assert_eq!(unresolved[0]["cluster_id"], "");
    assert_eq!(
        unresolved[0]["reason"],
        "process id lookup failed; the local process could not be signalled"
    );
    assert!(
        !raw.contains("simulated storage failure"),
        "raw driver text leaked into the response: {raw}"
    );

    let logged = captured.text();
    assert!(
        logged.contains("cancel for run w9a-cancel-pid-err: DB error reading run pid"),
        "the storage error must be logged: {logged}"
    );
    assert!(
        logged.contains(FAULT_MESSAGE),
        "the log must carry the storage error detail: {logged}"
    );
    assert!(
        !logged.contains("no live process group registered"),
        "the misleading 'no live process group' warning must not fire for a failed lookup: {logged}"
    );

    handle.clear_all();
}

#[tokio::test]
async fn healthy_missing_pid_keeps_empty_unresolved_jobs() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    insert_run_row(pool, "w9a-cancel-pid-none", "running", None).await;

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let app = server::build_router("personal");
    let (status, body, raw) = post_cancel(&app, "w9a-cancel-pid-none").await;

    assert_eq!(status, StatusCode::OK, "cancel response: {body}");
    assert_eq!(body["status"], "cancelled", "{body}");
    assert_eq!(
        body["unresolved_jobs"],
        json!([]),
        "Ok(None) pid is the benign already-finished case: {body}"
    );
    assert!(raw.contains("unresolved_jobs"));
    let logged = captured.text();
    assert!(
        logged.contains("no live process group registered"),
        "the benign case keeps its warning: {logged}"
    );
    assert!(
        !logged.contains("DB error reading run pid"),
        "no DB error is logged on the healthy path: {logged}"
    );
}

#[tokio::test]
async fn healthy_persisted_pid_outside_identity_guard_is_benign() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    // A persisted pid that is alive but is NOT an oxo-flow process (pid 1 has
    // its own command line): the identity guard rejects it and the cancel
    // must report no unresolved job — it was never a target.
    insert_run_row(pool, "w9a-cancel-pid-foreign", "running", Some(1)).await;

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let app = server::build_router("personal");
    let (status, body, _raw) = post_cancel(&app, "w9a-cancel-pid-foreign").await;

    assert_eq!(status, StatusCode::OK, "cancel response: {body}");
    assert_eq!(body["status"], "cancelled", "{body}");
    assert_eq!(
        body["unresolved_jobs"],
        json!([]),
        "a rejected non-oxo-flow pid is not an unresolved job: {body}"
    );
    let logged = captured.text();
    assert!(
        logged.contains("no live process group registered"),
        "the benign no-target warning is logged: {logged}"
    );
}
