//! `GET /api/chat/sessions` must log a warning when the storage read fails
//! (issue #1784).
//!
//! The handler's documented contract is a best-effort 200 `[]` when session
//! storage is unavailable or the read fails — so the response shape stays.
//! What was missing was observability: `unwrap_or_default()` discarded the
//! error with no log line, while the chat write path warns for the same
//! failure class. This test forces the read to fail (renaming the
//! `chat_sessions` table, the pattern `cancel_cluster_lookup_leak.rs` uses)
//! and asserts both halves: the 200 `[]` response AND the captured WARN.
//!
//! Deliberately a SEPARATE integration-test binary: it renames the shared
//! `chat_sessions` table, and every test binary gets its own pid-scoped
//! database (`tests/common/mod.rs`), so the temporary DDL cannot race other
//! tests under libtest default parallelism.

use std::io::Write;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use oxo_flow_web::server;
use tower::ServiceExt;

mod common;

/// Thread-local WARN capture: the `tracing::warn!` calls run on the tokio
/// task's thread, which stays the test thread under `#[tokio::test]`'s
/// current-thread runtime.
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

#[tokio::test]
async fn chat_sessions_list_logs_a_warning_when_storage_read_fails() {
    common::ensure_db().await;
    let pool = oxo_flow_web::infra::db::sqlite::pool();

    // Make the read fail: the handler's SELECT targets `chat_sessions`.
    sqlx::query("ALTER TABLE chat_sessions RENAME TO chat_sessions_hidden_1784")
        .execute(pool)
        .await
        .expect("rename chat_sessions table");

    let captured = CapturedLog::default();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(captured.clone())
        .finish();
    // `set_default` is thread-local and lives for the whole await: the
    // current-thread test runtime polls the handler on this same thread.
    let _guard = tracing::subscriber::set_default(subscriber);

    // Nothing between the rename and the restore may panic: capture the
    // request result, restore the table, THEN assert.
    let response = server::build_router("personal")
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/api/chat/sessions")
                .body(Body::empty())
                .unwrap(),
        )
        .await;

    sqlx::query("ALTER TABLE chat_sessions_hidden_1784 RENAME TO chat_sessions")
        .execute(pool)
        .await
        .expect("restore chat_sessions table");

    let response = response.expect("list request must reach the router");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("list response body");
    let body: serde_json::Value = serde_json::from_slice(&bytes).expect("JSON body");

    // Documented best-effort contract: still 200 with an empty list.
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, serde_json::json!([]), "{body}");

    // ...and the failure left a trace naming the user and the error.
    let log = captured.text();
    assert!(
        log.contains("listing chat sessions failed; returning an empty list"),
        "a failed session read must log a WARN, got: {log:?}"
    );
    assert!(
        log.contains("user_id=default"),
        "the warning must name the acting user: {log:?}"
    );
    assert!(
        log.contains("error="),
        "the warning must carry the storage error: {log:?}"
    );
}
