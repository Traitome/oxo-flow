//! Issues #1801 and #1804: a storage error on the post-CAS re-read in the
//! pause / resume / cancel handlers must NOT be encoded as a state mismatch.
//!
//! - Pause (#1801): a failing re-read after a lost CAS answers `500 DB_ERROR`
//!   and leaves the process group frozen (no SIGCONT — guessing could unfreeze
//!   a paused run or leave a terminal one frozen).
//! - Resume (#1801): a failing re-read after a lost CAS answers `500 DB_ERROR`
//!   and leaves the process group unfrozen (no SIGSTOP).
//! - Cancel (#1804): a failing re-read after a lost CAS answers `500 DB_ERROR`
//!   — never a fabricated `"terminal"` status in a `409 RUN_NOT_ACTIVE`.
//! - Healthy controls: a genuinely terminal row still answers the documented
//!   `409` (with the winning status) and the undo signal is sent.
//!
//! Dedicated binary: the process-global storage backend is a delegating
//! fault wrapper installed once, and the handler's
//! `OXO_FLOW_TEST_FINALIZE_BEFORE_CAS` seam is process-global. Every test
//! takes [`SEAM_LOCK`] for the duration of the request; the seam guard
//! restores the variable on drop.

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use oxo_flow_web::{process_control, server};
use serde_json::{Value, json};
use tower::ServiceExt;

// Only `db_url` is used by fault-wrapper binaries; the wrapper installs
// the backend itself, so the remaining harness helpers are unlinked.
#[allow(dead_code)]
mod common;
#[path = "common/fault_backend.rs"]
mod fault_backend;

use fault_backend::FAULT_MESSAGE;

/// Serializes seam-dependent tests: both the env var and the fault knob are
/// process-global.
static SEAM_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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

/// RAII guard for `OXO_FLOW_TEST_FINALIZE_BEFORE_CAS`; restores on drop.
/// The caller holds `SEAM_LOCK` for the whole request, and declares the lock
/// guard BEFORE this one so it outlives the env restoration.
struct FinalizeBeforeCasEnv;

impl Drop for FinalizeBeforeCasEnv {
    fn drop(&mut self) {
        // SAFETY: SEAM_LOCK serializes every writer/reader of this variable
        // inside this dedicated test binary.
        unsafe {
            std::env::remove_var("OXO_FLOW_TEST_FINALIZE_BEFORE_CAS");
        }
    }
}

fn set_finalize_before_cas(site: &str) -> FinalizeBeforeCasEnv {
    // SAFETY: the caller holds SEAM_LOCK for the whole request.
    unsafe {
        std::env::set_var("OXO_FLOW_TEST_FINALIZE_BEFORE_CAS", site);
    }
    FinalizeBeforeCasEnv
}

async fn insert_run_row(pool: &sqlx::SqlitePool, run_id: &str, status: &str) {
    sqlx::query(
        "INSERT INTO runs (id, user_id, pipeline_snapshot, workflow_name, status, phase, pid, \
         workdir, started_at, created_at) \
         VALUES (?, 'default', '', 'cas-reread-test', ?, 'executing', NULL, ?, \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(run_id)
    .bind(status)
    .bind(format!("/tmp/oxo-w9a-cas-{run_id}"))
    .execute(pool)
    .await
    .expect("insert run row");
}

async fn run_status(pool: &sqlx::SqlitePool, run_id: &str) -> Option<String> {
    sqlx::query_scalar("SELECT status FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(pool)
        .await
        .expect("read run status")
}

fn spawn_and_register(run_id: &str) -> Child {
    let child = Command::new("sleep")
        .arg("30")
        .process_group(0)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn sleep");
    process_control::register(run_id, child.id() as i32);
    child
}

fn cleanup_child(run_id: &str, mut child: Child) {
    let _ = process_control::signal_group(child.id() as i32, process_control::SIGKILL);
    let _ = child.wait();
    process_control::unregister(run_id);
}

fn process_is_stopped(pid: i32) -> bool {
    std::process::Command::new("ps")
        .args(["-o", "state=", "-p", &pid.to_string()])
        .output()
        .map(|out| {
            String::from_utf8_lossy(&out.stdout)
                .split_whitespace()
                .next()
                .is_some_and(|s| s.starts_with('T'))
        })
        .unwrap_or(false)
}

async fn post(app: &axum::Router, uri: &str) -> (StatusCode, Value, String) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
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

fn assert_db_error(status: StatusCode, body: &Value, raw: &str, what: &str) {
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{what}: {body}");
    assert_eq!(body["code"], "DB_ERROR", "{what}: {body}");
    assert!(
        !raw.contains("simulated storage failure"),
        "{what}: raw driver text leaked into the response: {raw}"
    );
}

/// #1801 (pause): a lost CAS whose re-read fails must answer `500 DB_ERROR`
/// and leave the already-SIGSTOPped group frozen (no SIGCONT).
#[tokio::test]
async fn pause_cas_reread_storage_error_is_500_and_does_not_unfreeze() {
    let _lock = SEAM_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    insert_run_row(pool, "w9a-pause-reread", "running").await;
    let child = spawn_and_register("w9a-pause-reread");
    let pid = child.id() as i32;

    // The seam writes a competing terminal row (cancelled) just before the
    // guarded `running -> paused` transition, so the CAS returns Ok(false).
    // The re-read then hits the CancelledRow fault: delegate, then Err once
    // the row's status is `cancelled`.
    handle.fail_get_run_for_cancelled_row();
    let _env = set_finalize_before_cas("pause");

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let app = server::build_router("personal");
    let (status, body, raw) = post(&app, "/api/runs/w9a-pause-reread/pause").await;

    let stopped_after = process_is_stopped(pid);
    let row_after = run_status(pool, "w9a-pause-reread").await;
    cleanup_child("w9a-pause-reread", child);

    assert_db_error(status, &body, &raw, "pause CAS re-read failure");
    assert!(
        stopped_after,
        "the process group must stay frozen — no SIGCONT on an unknown re-read"
    );
    assert_eq!(
        row_after.as_deref(),
        Some("cancelled"),
        "the competing terminal write is untouched"
    );
    let logged = captured.text();
    assert!(
        logged.contains(
            "pause for run w9a-pause-reread: DB error re-reading state after CAS conflict"
        ),
        "the re-read failure must be logged: {logged}"
    );
    assert!(
        logged.contains(FAULT_MESSAGE),
        "the log must carry the storage error detail: {logged}"
    );
    handle.clear_all();
}

/// #1801 (resume): a lost CAS whose re-read fails must answer `500 DB_ERROR`
/// and leave the already-SIGCONTinued group unfrozen (no SIGSTOP).
#[tokio::test]
async fn resume_cas_reread_storage_error_is_500_and_does_not_refreeze() {
    let _lock = SEAM_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    insert_run_row(pool, "w9a-resume-reread", "paused").await;
    let child = spawn_and_register("w9a-resume-reread");
    let pid = child.id() as i32;
    // Precondition: the paused process group is frozen.
    process_control::signal_group(pid, process_control::SIGSTOP).expect("pre-stop");
    let stop_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !process_is_stopped(pid) {
        assert!(
            std::time::Instant::now() < stop_deadline,
            "precondition: process never entered stopped state"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }

    handle.fail_get_run_for_cancelled_row();
    let _env = set_finalize_before_cas("resume");

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let app = server::build_router("personal");
    let (status, body, raw) = post(&app, "/api/runs/w9a-resume-reread/resume").await;

    let stopped_after = process_is_stopped(pid);
    let row_after = run_status(pool, "w9a-resume-reread").await;
    cleanup_child("w9a-resume-reread", child);

    assert_db_error(status, &body, &raw, "resume CAS re-read failure");
    assert!(
        !stopped_after,
        "the process group must stay unfrozen — no SIGSTOP on an unknown re-read"
    );
    assert_eq!(
        row_after.as_deref(),
        Some("cancelled"),
        "the competing terminal write is untouched"
    );
    let logged = captured.text();
    assert!(
        logged.contains(
            "resume for run w9a-resume-reread: DB error re-reading state after CAS conflict"
        ),
        "the re-read failure must be logged: {logged}"
    );
    assert!(
        logged.contains(FAULT_MESSAGE),
        "the log must carry the storage error detail: {logged}"
    );
    handle.clear_all();
}

/// #1804: a lost cancel CAS whose re-read fails must answer `500 DB_ERROR`,
/// never a fabricated `409 "already terminal"`.
#[tokio::test]
async fn cancel_cas_reread_storage_error_is_500_not_fabricated_terminal() {
    let _lock = SEAM_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    insert_run_row(pool, "w9a-cancel-reread", "running").await;

    handle.fail_get_run_for_cancelled_row();
    let _env = set_finalize_before_cas("cancel");

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let app = server::build_router("personal");
    let (status, body, raw) = post(&app, "/api/runs/w9a-cancel-reread/cancel").await;

    assert_db_error(status, &body, &raw, "cancel CAS re-read failure");
    assert!(
        !raw.contains("already terminal"),
        "the response must not fabricate a 'terminal' status: {raw}"
    );
    assert!(
        raw.contains("DB_ERROR"),
        "the response must be the DB_ERROR contract: {raw}"
    );
    let logged = captured.text();
    assert!(
        logged.contains(
            "cancel for run w9a-cancel-reread: DB error re-reading state after CAS conflict"
        ),
        "the re-read failure must be logged: {logged}"
    );
    assert!(
        logged.contains(FAULT_MESSAGE),
        "the log must carry the storage error detail: {logged}"
    );
    assert_eq!(
        run_status(pool, "w9a-cancel-reread").await.as_deref(),
        Some("cancelled"),
        "the competing terminal write is untouched"
    );
    handle.clear_all();
}

/// Healthy control (#1804): a lost cancel CAS against a genuinely terminal
/// row still answers the documented `409 RUN_NOT_ACTIVE` naming the winning
/// status.
#[tokio::test]
async fn cancel_cas_conflict_with_healthy_reread_names_the_winning_status() {
    let _lock = SEAM_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    insert_run_row(pool, "w9a-cancel-conflict", "running").await;

    let _env = set_finalize_before_cas("cancel");

    let app = server::build_router("personal");
    let (status, body, _raw) = post(&app, "/api/runs/w9a-cancel-conflict/cancel").await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "RUN_NOT_ACTIVE", "{body}");
    assert_eq!(
        body["message"], "Run w9a-cancel-conflict is already cancelled — cannot cancel",
        "{body}"
    );
}

/// Healthy control (#1801): a lost pause CAS against a genuinely terminal
/// row still answers `409 RUN_STATE_CHANGED` and unfreezes the process group
/// (the undo signal IS sent when the state is known).
#[tokio::test]
async fn pause_cas_conflict_with_healthy_reread_unfreezes_the_group() {
    let _lock = SEAM_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    insert_run_row(pool, "w9a-pause-conflict", "running").await;
    let child = spawn_and_register("w9a-pause-conflict");
    let pid = child.id() as i32;

    let _env = set_finalize_before_cas("pause");

    let app = server::build_router("personal");
    let (status, body, _raw) = post(&app, "/api/runs/w9a-pause-conflict/pause").await;

    let stopped_after = process_is_stopped(pid);
    cleanup_child("w9a-pause-conflict", child);

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "RUN_STATE_CHANGED", "{body}");
    assert_eq!(
        body["message"],
        "Run w9a-pause-conflict changed state concurrently (now cancelled) — it is no longer running, so it was not paused",
        "{body}"
    );
    assert!(
        !stopped_after,
        "a healthy re-read that sees a non-paused state sends SIGCONT to undo the freeze"
    );
    assert_eq!(
        run_status(pool, "w9a-pause-conflict").await.as_deref(),
        Some("cancelled")
    );
}
