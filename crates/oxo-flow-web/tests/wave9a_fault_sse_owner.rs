//! Issue #1797: a failed owner lookup must never degrade a user-scoped run
//! event into a userless (all-tenant) SSE event.
//!
//! `finalize_run` resolves the run owner through `resolve_broadcast_owner`
//! when the caller did not pass one. A storage error there is logged and the
//! broadcast is SKIPPED; no `SseEvent` is pushed. A missing row is likewise
//! logged and skipped. A successful lookup still emits an owner-scoped event
//! visible to the owner only.
//!
//! Dedicated binary: the process-global storage backend is a delegating
//! fault wrapper installed once ([`fault_backend::install_once`]). The shared
//! fault knob is guarded by [`KNOB_LOCK`] so tests never read each other's
//! injected failure.

use std::io::Write;
use std::sync::{Arc, Mutex};

use oxo_flow_web::executor::{finalize_run, resolve_broadcast_owner};
use oxo_flow_web::sse::{SseEvent, event_tx, event_visible_to};

// Only `db_url` is used by fault-wrapper binaries; the wrapper installs
// the backend itself, so the remaining harness helpers are unlinked.
#[allow(dead_code)]
mod common;
#[path = "common/fault_backend.rs"]
mod fault_backend;

use fault_backend::{FAULT_MESSAGE, FailMode};

/// The installed fault backend is process-global; serialize knob use.
static KNOB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Thread-local log capture (current-thread `#[tokio::test]` polls the
/// awaited future on this same thread).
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

async fn seed_user(pool: &sqlx::SqlitePool, user_id: &str) {
    sqlx::query(
        "INSERT OR IGNORE INTO users (id, username, role, auth_type, created_at) \
         VALUES (?, ?, 'user', 'local', '2026-01-01T00:00:00Z')",
    )
    .bind(user_id)
    .bind(user_id)
    .execute(pool)
    .await
    .expect("seed user");
}

async fn seed_running_run(pool: &sqlx::SqlitePool, run_id: &str, owner: &str) {
    seed_user(pool, owner).await;
    sqlx::query(
        "INSERT INTO runs (id, user_id, pipeline_snapshot, workflow_name, status, phase, pid, \
         workdir, started_at, created_at) \
         VALUES (?, ?, '', 'sse-owner-test', 'running', 'executing', NULL, ?, \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(run_id)
    .bind(owner)
    .bind(format!("/tmp/oxo-w9a-sse-{run_id}"))
    .execute(pool)
    .await
    .expect("seed running run");
}

#[tokio::test]
async fn finalize_run_skips_the_broadcast_when_the_owner_lookup_fails() {
    let _lock = KNOB_LOCK.lock().await;
    // Arrange: install the fault backend, seed a running row owned by
    // "default", then fail `get_run` so the owner lookup cannot resolve.
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_running_run(pool, "sse-owner-db-err", "default").await;
    handle.fail_get_run(FailMode::Always);

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    // Subscribe before the action so we observe exactly what finalize pushes.
    let mut events = event_tx().subscribe();
    let log_path = std::env::temp_dir().join(format!(
        "oxo-w9a-sse-owner-missing-{}.log",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&log_path);

    // Act: owner is unknown (None) and the lookup errors.
    finalize_run("sse-owner-db-err", Some(0), &log_path, None).await;

    // Assert: no event was emitted, and both log lines were captured.
    let received = events.try_recv();
    assert!(
        received.is_err(),
        "a failed owner lookup must not broadcast an event: {received:?}"
    );
    let logged = captured.text();
    assert!(
        logged.contains("DB error resolving broadcast owner"),
        "the storage error must be logged: {logged}"
    );
    assert!(
        logged.contains("owner unknown — skipping the run_completed broadcast"),
        "the skipped broadcast must be logged: {logged}"
    );

    handle.clear_all();
}

#[tokio::test]
async fn resolve_broadcast_owner_returns_none_and_warns_when_the_row_is_missing() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, _pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    let backend = oxo_flow_web::infra::db::global_backend().expect("installed backend");

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let owner = resolve_broadcast_owner(backend.as_ref(), "no-such-run-1797", None).await;

    assert!(
        owner.is_none(),
        "a missing row yields None so the caller skips the broadcast"
    );
    let logged = captured.text();
    assert!(
        logged.contains("row missing while resolving broadcast owner"),
        "a missing row must be logged as a warn: {logged}"
    );
}

#[tokio::test]
async fn resolve_broadcast_owner_is_scoped_on_the_happy_path() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    let backend = oxo_flow_web::infra::db::global_backend().expect("installed backend");
    seed_running_run(pool, "sse-owner-ok", "tenant-a").await;

    let known = resolve_broadcast_owner(backend.as_ref(), "sse-owner-ok", Some("tenant-b")).await;
    assert_eq!(
        known.as_deref(),
        Some("tenant-b"),
        "a caller-known owner is returned without a query"
    );

    let resolved = resolve_broadcast_owner(backend.as_ref(), "sse-owner-ok", None).await;
    assert_eq!(
        resolved.as_deref(),
        Some("tenant-a"),
        "the row's owner id is returned when none is known"
    );

    let missing_known =
        resolve_broadcast_owner(backend.as_ref(), "no-such-run", Some("tenant-b")).await;
    assert_eq!(
        missing_known.as_deref(),
        Some("tenant-b"),
        "a known owner never needs the row to exist"
    );
}

#[tokio::test]
async fn resolve_broadcast_owner_logs_and_returns_none_on_a_storage_error() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, _pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    handle.fail_get_run(FailMode::Always);
    let backend = oxo_flow_web::infra::db::global_backend().expect("installed backend");

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let owner = resolve_broadcast_owner(backend.as_ref(), "sse-owner-fail", None).await;

    assert!(owner.is_none(), "a storage error must not resolve an owner");
    let logged = captured.text();
    assert!(
        logged.contains(FAULT_MESSAGE),
        "the error detail is logged: {logged}"
    );
    assert!(
        logged.contains("DB error resolving broadcast owner"),
        "the lookup failure is logged: {logged}"
    );
    handle.clear_all();
}

#[tokio::test]
async fn finalize_run_happy_path_broadcasts_an_owner_scoped_event() {
    let _lock = KNOB_LOCK.lock().await;
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_running_run(pool, "sse-owner-happy", "tenant-a").await;

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let mut events = event_tx().subscribe();
    let log_path = std::env::temp_dir().join(format!(
        "oxo-w9a-sse-owner-happy-{}.log",
        std::process::id()
    ));
    std::fs::write(&log_path, "").expect("write empty log");

    finalize_run("sse-owner-happy", Some(0), &log_path, None).await;

    let ev: SseEvent = events
        .try_recv()
        .expect("a healthy finalize must broadcast the terminal event");
    assert_eq!(
        ev.user.as_deref(),
        Some("tenant-a"),
        "the event must be scoped to the run owner, never userless"
    );
    let payload: serde_json::Value = serde_json::from_str(&ev.payload).expect("event json");
    assert_eq!(payload["type"], "run_completed");
    assert_eq!(payload["data"]["run_id"], "sse-owner-happy");
    assert_eq!(payload["user"], "tenant-a");

    // A non-admin tenant must not see tenant-a's event through the SSE filter.
    let other = oxo_flow_web::domains::auth::current_user::CurrentUser {
        id: "tenant-b".into(),
        role: "user".into(),
    };
    assert!(!event_visible_to(&ev, Some(&other)));
    let owner = oxo_flow_web::domains::auth::current_user::CurrentUser {
        id: "tenant-a".into(),
        role: "user".into(),
    };
    assert!(event_visible_to(&ev, Some(&owner)));

    handle.clear_all();
}
