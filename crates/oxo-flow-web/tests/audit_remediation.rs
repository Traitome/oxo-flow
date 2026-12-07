//! Regression tests for the audit-remediation fixes on
//! `fix/audit-remediation`: pause/resume/retry state integrity, share
//! visibility validation, and rollback parse validation.
//!
//! All tests drive the production router (`build_router("personal")`) against
//! the shared file-backed DB harness (`common::ensure_db`).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

fn app() -> axum::Router {
    server::build_router("personal")
}

async fn json_body(body: axum::body::Body) -> Value {
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn post(uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app().oneshot(req).await.unwrap();
    let status = resp.status();
    (status, json_body(resp.into_body()).await)
}

fn pool() -> &'static sqlx::SqlitePool {
    oxo_flow_web::infra::db::sqlite::pool()
}

/// Seed a run owned by the personal-mode pseudo-user.
async fn seed_run(id: &str, status: &str) {
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
         workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) \
         VALUES (?, 'default', NULL, '', NULL, ?, 'executing', NULL, NULL, NULL, NULL, ?)",
    )
    .bind(id)
    .bind(status)
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");
}

async fn run_status(id: &str) -> String {
    let row: (String,) = sqlx::query_as("SELECT status FROM runs WHERE id = ?")
        .bind(id)
        .fetch_one(pool())
        .await
        .expect("run row");
    row.0
}

/// A queued run has no process group; pausing it used to flip the row to
/// 'paused' with nothing to ever unfreeze it (stuck row + leaked quota).
#[tokio::test]
async fn pause_refuses_a_run_without_a_process_group() {
    common::ensure_db().await;
    seed_run("run-pause-queued", "queued").await;

    let (status, body) = post("/api/runs/run-pause-queued/pause", json!({})).await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "NO_PROCESS_GROUP", "{body}");
    assert_eq!(
        run_status("run-pause-queued").await,
        "queued",
        "a refused pause must not strand the row in 'paused'"
    );
}

/// A paused row whose process group is gone (the process exited, or was
/// never registered) has nothing to unfreeze: resuming it used to write
/// 'running'/'executing' unconditionally, so the UI showed a run executing
/// with no process behind it. A conflict is the honest answer, and the row
/// must stay 'paused'.
#[tokio::test]
async fn resume_refuses_a_run_without_a_process_group() {
    common::ensure_db().await;
    // No `process_control::register` for this id: the registry has no group.
    seed_run("run-resume-no-pgid", "paused").await;

    let (status, body) = post("/api/runs/run-resume-no-pgid/resume", json!({})).await;

    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "RUN_NOT_RESUMABLE", "{body}");
    assert_eq!(
        run_status("run-resume-no-pgid").await,
        "paused",
        "a refused resume must not flip the row to 'running'"
    );
}

/// `from_rule` on retry is now supported (issue #1017): the engine computes
/// the transitive-dependent closure of the named rule and invalidates their
/// checkpoint entries, so downstream rules re-execute with the new upstream
/// outputs. The spawned CLI receives `--from-rule <name>` directly. A run
/// whose pipeline_snapshot cannot be parsed into a DAG surfaces a 500
/// DAG_ERROR (the snapshot is corrupt — not a from_rule rejection).
#[tokio::test]
async fn retry_from_rule_on_corrupt_snapshot_is_a_500_not_a_silent_noop() {
    common::ensure_db().await;
    seed_run("run-retry", "failed").await;
    // The retry path requires a workdir (a run without one answers
    // NO_WORKDIR before the snapshot is ever read — there is nothing to
    // retry into). Point this row at an empty directory: the empty
    // pipeline_snapshot then fails DAG reconstruction through the same
    // corrupt-row path this test pins.
    let workdir = std::env::temp_dir().join(format!("audit-remediation-{}", std::process::id()));
    std::fs::create_dir_all(&workdir).expect("seed workdir");
    sqlx::query("UPDATE runs SET workdir = ? WHERE id = 'run-retry'")
        .bind(workdir.to_string_lossy().to_string())
        .execute(pool())
        .await
        .expect("seed workdir");

    let (status, body) = post("/api/runs/run-retry/retry", json!({"from_rule": "fastqc"})).await;

    // The seeded run's pipeline_snapshot is empty and no workflow file
    // exists in the workdir, so DAG reconstruction fails — this is a
    // corrupt-row 500, not a from_rule rejection.
    // The important invariant: from_rule must NOT be silently swallowed
    // (the old UNSUPPORTED_FIELD 400 was honest; a 200 with no effect
    // would be the silent-ignore failure mode issue #1017 was filed to fix).
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["code"], "DAG_ERROR", "{body}");
}

/// Audit F5: retry with an unknown `from_rule` used to answer 200 with a
/// `will_rerun: ["nosuch"]` plan and spawn a doomed run. It must be a
/// structured 400 before any run row is written or CLI spawned.
#[tokio::test]
async fn retry_rejects_an_unknown_from_rule_before_spawning() {
    common::ensure_db().await;
    let id = "run-retry-unknown-from-rule";
    let workdir = std::env::temp_dir().join(format!("audit-remediation-f5-{}", std::process::id()));
    std::fs::create_dir_all(&workdir).expect("seed workdir");
    let snapshot = "[workflow]\nname = \"probe\"\nversion = \"0.1.0\"\n\n\
                    [[rules]]\nname = \"hello\"\nshell = \"echo hi\"\noutput = [\"out.txt\"]\n";
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
         workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) \
         VALUES (?, 'default', NULL, ?, 'probe', 'failed', 'failed', NULL, ?, NULL, NULL, ?)",
    )
    .bind(id)
    .bind(snapshot)
    .bind(workdir.to_string_lossy().to_string())
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");

    // Scope the count to this test's workflow name: other tests in this
    // binary run concurrently and insert their own runs, so a global
    // COUNT(*) flakes (round-3 R5). `probe` is used only here.
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE workflow_name = 'probe'")
        .fetch_one(pool())
        .await
        .expect("count runs before");

    let (status, body) = post(
        &format!("/api/runs/{id}/retry"),
        json!({"from_rule": "nosuch"}),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "RULE_NOT_FOUND", "{body}");
    assert!(
        body["message"].as_str().unwrap_or("").contains("nosuch"),
        "the error must name the unknown rule: {body}"
    );

    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM runs WHERE workflow_name = 'probe'")
        .fetch_one(pool())
        .await
        .expect("count runs after");
    assert_eq!(
        after, before,
        "a rejected from_rule must not insert a ghost retry run"
    );
}

/// Resuming unfreezes a process in place — a `from_rule` origin cannot
/// change that plan either.
#[tokio::test]
async fn resume_rejects_the_unsupported_from_rule() {
    common::ensure_db().await;
    seed_run("run-resume", "paused").await;

    let (status, body) = post(
        "/api/runs/run-resume/resume",
        json!({"from_rule": "fastqc"}),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "UNSUPPORTED_FIELD", "{body}");
    assert_eq!(
        run_status("run-resume").await,
        "paused",
        "a rejected resume must not unfreeze the row"
    );
}

/// Share links are anonymous read-only pages, so only "link"/"public" are
/// real: any other visibility would be stored but never enforced.
#[tokio::test]
async fn share_rejects_a_visibility_it_cannot_enforce() {
    common::ensure_db().await;
    sqlx::query(
        "INSERT OR REPLACE INTO pipelines (id, user_id, name, version, toml_content, \
         rules_count, visibility, created_at, updated_at) \
         VALUES ('pl-share', 'default', 'p', '1.0.0', '[workflow]\nname = \"p\"', 0, \
         'private', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .execute(pool())
    .await
    .expect("seed pipeline");

    let (status, body) = post(
        "/api/pipelines/pl-share/share",
        json!({"visibility": "private"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "UNSUPPORTED_VISIBILITY", "{body}");

    let (status, body) = post(
        "/api/pipelines/pl-share/share",
        json!({"visibility": "link", "expires_in_days": 1}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["access_token"].is_string(), "{body}");
}

/// Rolling back to a revision the engine cannot parse used to keep the
/// current pipeline's stale rules_count (save/update reject such content).
#[tokio::test]
async fn rollback_rejects_an_unparsable_revision() {
    common::ensure_db().await;
    const VALID: &str = "[workflow]\nname = \"p\"\n\n[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"echo a > a.txt\"\n";
    sqlx::query(
        "INSERT OR REPLACE INTO pipelines (id, user_id, name, version, toml_content, \
         rules_count, visibility, created_at, updated_at) \
         VALUES ('pl-roll', 'default', 'p', '1.0.0', ?, 1, 'private', \
         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(VALID)
    .execute(pool())
    .await
    .expect("seed pipeline");
    sqlx::query(
        "INSERT OR REPLACE INTO pipeline_revisions (id, pipeline_id, user_id, version, \
         toml_content, created_at) VALUES ('rev-bad', 'pl-roll', 'default', '0.9.0', \
         'this is not toml', '2026-01-01T00:00:00Z')",
    )
    .execute(pool())
    .await
    .expect("seed revision");

    let (status, body) = post(
        "/api/pipelines/pl-roll/rollback",
        json!({"revision_id": "rev-bad"}),
    )
    .await;

    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "PARSE_ERROR", "{body}");
    let (rules_count, content): (i64, String) =
        sqlx::query_as("SELECT rules_count, toml_content FROM pipelines WHERE id = 'pl-roll'")
            .fetch_one(pool())
            .await
            .expect("pipeline row");
    assert_eq!(rules_count, 1, "rules_count must not go stale");
    assert_eq!(
        content, VALID,
        "a rejected rollback must not rewrite the TOML"
    );
}

/// Rolling back must restore the revision's OWN version alongside its TOML
/// (#907 M-1): writing the old TOML back under the pre-rollback version
/// recreates exactly the TOML-vs-stored-version divergence the P2-5 fix
/// removed from save/update.
#[tokio::test]
async fn rollback_restores_the_revision_version_not_the_current_one() {
    common::ensure_db().await;
    const NEWER: &str = "[workflow]\nname = \"p\"\nversion = \"2.0.0\"\n\n[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"echo a > a.txt\"\n";
    const OLDER: &str = "[workflow]\nname = \"p\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"echo a > a.txt\"\n";
    sqlx::query(
        "INSERT OR REPLACE INTO pipelines (id, user_id, name, version, toml_content, \
         rules_count, visibility, created_at, updated_at) \
         VALUES ('pl-roll-v', 'default', 'p', '2.0.0', ?, 1, 'private', \
         '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(NEWER)
    .execute(pool())
    .await
    .expect("seed pipeline");
    sqlx::query(
        "INSERT OR REPLACE INTO pipeline_revisions (id, pipeline_id, user_id, version, \
         toml_content, created_at) VALUES ('rev-old', 'pl-roll-v', 'default', '1.0.0', \
         ?, '2026-01-01T00:00:00Z')",
    )
    .bind(OLDER)
    .execute(pool())
    .await
    .expect("seed revision");

    let (status, body) = post(
        "/api/pipelines/pl-roll-v/rollback",
        json!({"revision_id": "rev-old"}),
    )
    .await;

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["version"], "1.0.0", "{body}");
    let (version, rules_count, content): (String, i64, String) = sqlx::query_as(
        "SELECT version, rules_count, toml_content FROM pipelines WHERE id = 'pl-roll-v'",
    )
    .fetch_one(pool())
    .await
    .expect("pipeline row");
    assert_eq!(
        version, "1.0.0",
        "stored version must track the restored TOML"
    );
    assert_eq!(rules_count, 1);
    assert_eq!(content, OLDER, "{content}");
}
