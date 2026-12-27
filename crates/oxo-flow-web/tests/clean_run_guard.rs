//! `POST /api/runs/{id}/clean` terminal-only + workdir-lock guard (#1766).
//!
//! `clean` deletes the workflow's declared outputs, and the web handler
//! spawns the CLI with `--force` (without it the CLI defaults to a dry-run
//! listing). Three guards run before the spawn and one backstop after it:
//!
//! 1. a non-terminal run answers `409 RUN_NOT_TERMINAL` (like retry);
//! 2. a terminal run whose workdir is held by ANOTHER live run (a retry /
//!    resume-checkpoint / apply-repair successor sharing the workdir)
//!    answers `409 RUN_NOT_TERMINAL`;
//! 3. a terminal run whose workdir is locked by a live non-web `oxo-flow`
//!    process (`WorkdirLock::is_locked`) answers `409 RUN_NOT_TERMINAL`;
//! 4. a lock refusal the spawned CLI still reports (the race window) maps
//!    to the same structured `409` instead of a 200 with a non-zero exit
//!    code; a terminal idle run answers 200.
//!
//! One test function in one binary: `OXO_FLOW_BIN` is process-global and
//! the phases swap the stub between the happy path and the lock-refusal
//! stub, so they must not run on parallel threads.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use oxo_flow_web::server;
use serde_json::Value;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tower::ServiceExt;

mod common;

/// Write an executable POSIX sh stub standing in for the engine binary:
/// records its argv (one per line) to `record`, optionally prints a refusal
/// phrase on stderr and exits `code`.
fn write_stub(stub: &Path, record: &Path, code: i32, stderr: &str) {
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nif [ -n '{stderr}' ]; then printf '%s\\n' '{stderr}' >&2; fi\nexit {code}\n",
        record.display()
    );
    std::fs::write(stub, script).expect("write stub");
    let mut perms = std::fs::metadata(stub)
        .expect("stub metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(stub, perms).expect("chmod stub");
}

async fn insert_run(run_id: &str, status: &str, workdir: &Path) {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    let now = chrono::Utc::now().to_rfc3339();
    let finished_at: Option<&str> =
        matches!(status, "completed" | "failed" | "cancelled").then_some(now.as_str());
    sqlx::query(
        "INSERT INTO runs (id, user_id, pipeline_snapshot, workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at)
         VALUES (?, 'default', '', 'clean-guard-test', ?, 'executing', NULL, ?, ?, ?, ?)",
    )
    .bind(run_id)
    .bind(status)
    .bind(workdir.to_string_lossy().to_string())
    .bind(&now)
    .bind(finished_at)
    .bind(&now)
    .execute(pool)
    .await
    .expect("insert run row");
}

async fn post_clean(run_id: &str) -> (StatusCode, Value) {
    let resp = server::build_router("personal")
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/runs/{run_id}/clean"))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .expect("build request"),
        )
        .await
        .expect("clean request must reach the router");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("clean body");
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, body)
}

fn error_code(body: &Value) -> &str {
    body["code"].as_str().unwrap_or("")
}

fn error_message(body: &Value) -> &str {
    body["message"].as_str().unwrap_or("")
}

#[tokio::test]
async fn clean_run_refuses_non_terminal_and_locked_workdirs() {
    common::ensure_db().await;
    oxo_flow_web::domains::execution::handlers::set_run_rate_limit_for_tests(0);

    let base = std::env::var("CARGO_TARGET_TMPDIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join(format!("clean-run-guard-{}", std::process::id()));
    std::fs::create_dir_all(&base).expect("create scratch base");
    let record = base.join("argv.txt");
    let stub = base.join("oxo-flow-stub");

    // Phase 1 — non-terminal run. Insert + guard before the stub is pinned:
    // the handler must answer 409 without spawning anything.
    let wd_running = base.join("wd-running");
    let wd_shared = base.join("wd-shared");
    let wd_idle = base.join("wd-idle");
    let wd_locked = base.join("wd-locked");
    for wd in [&wd_running, &wd_shared, &wd_idle, &wd_locked] {
        std::fs::create_dir_all(wd).expect("create workdir");
        std::fs::write(
            wd.join("workflow.oxoflow"),
            "[workflow]\nname = \"clean-guard\"\n",
        )
        .expect("seed workflow file");
    }
    insert_run("clean-running", "running", &wd_running).await;
    let (status, body) = post_clean("clean-running").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(error_code(&body), "RUN_NOT_TERMINAL", "{body}");
    assert!(
        error_message(&body).contains("is still running"),
        "message must name the non-terminal status: {body}"
    );
    assert!(
        !record.exists(),
        "a non-terminal run must be refused before the CLI is spawned"
    );

    // Every live status is refused: queued and paused too.
    for live in ["queued", "paused"] {
        sqlx::query("UPDATE runs SET status = ? WHERE id = 'clean-running'")
            .bind(live)
            .execute(oxo_flow_web::infra::db::sqlite::pool())
            .await
            .expect("update status");
        let (status, body) = post_clean("clean-running").await;
        assert_eq!(status, StatusCode::CONFLICT, "{live}: {body}");
        assert_eq!(error_code(&body), "RUN_NOT_TERMINAL", "{live}: {body}");
    }

    // Phase 2 — terminal predecessor + live successor sharing the workdir,
    // the retry / resume-checkpoint / apply-repair shape: the predecessor is
    // `completed`, the successor is live (the partial unique index admits
    // exactly that one live row on the workdir).
    insert_run("clean-pred", "completed", &wd_shared).await;
    insert_run("clean-succ", "running", &wd_shared).await;
    let (status, body) = post_clean("clean-pred").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(error_code(&body), "RUN_NOT_TERMINAL", "{body}");
    assert!(
        error_message(&body).contains("clean-succ"),
        "message must name the live successor: {body}"
    );
    assert!(
        !record.exists(),
        "a predecessor with a live successor must be refused before the CLI is spawned"
    );

    // Phase 3 — the workdir is locked by a live non-web process (advisory
    // flock on `.oxo-flow/lock`, held here by `WorkdirLock`).
    insert_run("clean-locked", "completed", &wd_locked).await;
    let held_lock =
        oxo_flow_core::executor::WorkdirLock::acquire(&wd_locked).expect("acquire lock");
    let (status, body) = post_clean("clean-locked").await;
    drop(held_lock);
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(error_code(&body), "RUN_NOT_TERMINAL", "{body}");
    assert!(
        error_message(&body).contains("locked by an active oxo-flow process"),
        "message must explain the workdir lock: {body}"
    );
    assert!(
        !record.exists(),
        "a locked workdir must be refused before the CLI is spawned"
    );

    // Phase 4 — terminal idle run, happy path: the stub sees the exact CLI
    // invocation (including `--force`, which the CLI needs to actually
    // delete instead of defaulting to a dry-run) and the response is 200.
    insert_run("clean-idle", "completed", &wd_idle).await;
    write_stub(&stub, &record, 0, "");
    // SAFETY: this binary contains exactly one test that sets `OXO_FLOW_BIN`;
    // nothing else in the process reads it concurrently.
    unsafe { std::env::set_var("OXO_FLOW_BIN", &stub) };
    let (status, body) = post_clean("clean-idle").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["run_id"], "clean-idle", "{body}");
    assert_eq!(body["exit_code"], 0, "{body}");
    let argv = std::fs::read_to_string(&record).expect("stub must have been invoked");
    let argv: Vec<&str> = argv.lines().collect();
    assert_eq!(argv.first(), Some(&"clean"), "{argv:?}");
    assert!(argv.contains(&"--force"), "{argv:?}");
    assert!(
        argv.contains(&wd_idle.to_string_lossy().as_ref()),
        "{argv:?}"
    );

    // Phase 5 — the backstop: the CLI still refuses because a `run`
    // acquired the lock between the pre-checks and the spawn. The handler
    // maps the refusal to the same structured 409 (never a 200 with a
    // non-zero exit code).
    let wd_race = base.join("wd-race");
    std::fs::create_dir_all(&wd_race).expect("create race workdir");
    std::fs::write(
        wd_race.join("workflow.oxoflow"),
        "[workflow]\nname = \"r\"\n",
    )
    .expect("seed race workflow");
    insert_run("clean-race", "completed", &wd_race).await;
    write_stub(
        &stub,
        &record,
        1,
        "another oxo-flow run is active in this workdir — wait for it to finish before cleaning",
    );
    let (status, body) = post_clean("clean-race").await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(error_code(&body), "RUN_NOT_TERMINAL", "{body}");
    assert!(
        error_message(&body).contains("locked by an active oxo-flow process"),
        "a CLI lock refusal must map to the structured 409: {body}"
    );
    // SAFETY: same single-test env ownership as above.
    unsafe { std::env::remove_var("OXO_FLOW_BIN") };
}
