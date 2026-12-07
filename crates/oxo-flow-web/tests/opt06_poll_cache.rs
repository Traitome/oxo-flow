//! Router-level tests for the OPT-06 poll-path parse cache
//! (issue #1520): byte-identity of the checkpoint-derived `nodes` payloads
//! across polls, rewrite-visible-on-the-next-poll freshness, and the
//! never-cache-a-failed-read contract for a planted FIFO.
//!
//! All tests drive the production router (`build_router("personal")`)
//! against the shared file-backed DB harness (`common::ensure_db`), with
//! run rows seeded to point at fixture workdirs — the same shape
//! `dag_status_environment.rs` uses.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::Value;
use tower::ServiceExt;

mod common;

fn app() -> axum::Router {
    server::build_router("personal")
}

async fn get(uri: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let resp = app().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn pool() -> &'static sqlx::SqlitePool {
    oxo_flow_web::infra::db::sqlite::pool()
}

async fn seed_run(id: &str, snapshot: &str, workdir: &std::path::Path) {
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
         workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) \
         VALUES (?, 'default', NULL, ?, 'opt06-fixture', 'completed', 'finished', NULL, ?, NULL, NULL, ?)",
    )
    .bind(id)
    .bind(snapshot)
    .bind(workdir.to_string_lossy().as_ref())
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");
}

/// Three-rule snapshot the fixtures point at; the checkpoint decides which
/// rules completed.
const WORKFLOW_TOML: &str = r#"
[workflow]
name = "opt06-fixture"
version = "1.0"

[[rules]]
name = "r1"
output = ["r1.out"]
shell = "echo 1 > {output[0]}"

[[rules]]
name = "r2"
input = ["r1.out"]
output = ["r2.out"]
shell = "echo 2 > {output[0]}"

[[rules]]
name = "r3"
input = ["r2.out"]
output = ["r3.out"]
shell = "echo 3 > {output[0]}"
"#;

fn checkpoint_json(rule: &str) -> String {
    // Same byte length whichever rule name is substituted, so a rewrite
    // must invalidate through the stat identity, not through size drift.
    format!(
        r#"{{"completed_rules": ["{rule}"], "failed_rules": [], "benchmarks": {{"{rule}": {{"rule": "{rule}", "wall_time_secs": 1.0, "retries": 0}}}}}}"#
    )
}

fn nodes_canonical(payload: &Value) -> String {
    let nodes = payload
        .get("nodes")
        .expect("status payload carries nodes")
        .clone();
    serde_json::to_string(&nodes).expect("nodes serialize")
}

fn fixture_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("opt06-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".oxo-flow")).unwrap();
    dir
}

/// Deterministic mtime bump: a same-size rewrite must invalidate through
/// the nanosecond stat identity even on a coarse-timestamp filesystem.
fn bump_mtime(path: &std::path::Path) {
    let md = std::fs::metadata(path).unwrap();
    let age = md
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let next = age + std::time::Duration::from_secs(1);
    filetime::set_file_mtime(
        path,
        filetime::FileTime::from_unix_time(next.as_secs() as i64, next.subsec_nanos()),
    )
    .unwrap();
}

/// Byte-identity (OPT-06 acceptance): two polls of an unchanged checkpoint
/// return byte-identical checkpoint-derived `nodes` arrays on /status and
/// /dag-status (timeline/resources are live fields and excluded here).
#[tokio::test]
async fn nodes_are_byte_identical_across_polls() {
    common::ensure_db().await;
    let dir = fixture_dir("byte-identity");
    std::fs::write(
        dir.join(".oxo-flow").join("checkpoint.json"),
        checkpoint_json("r1"),
    )
    .unwrap();
    seed_run("opt06-byte-identity", WORKFLOW_TOML, &dir).await;

    let base = "/api/runs/opt06-byte-identity";
    let first = get(&format!("{base}/status")).await;
    assert_eq!(first.0, StatusCode::OK, "first /status: {:?}", first.1);
    let second = get(&format!("{base}/status")).await;
    assert_eq!(second.0, StatusCode::OK);
    assert_eq!(
        nodes_canonical(&first.1),
        nodes_canonical(&second.1),
        "/status nodes must be byte-identical for an unchanged checkpoint"
    );

    let dag_first = get(&format!("{base}/dag-status")).await;
    assert_eq!(
        dag_first.0,
        StatusCode::OK,
        "first /dag-status: {:?}",
        dag_first.1
    );
    let dag_second = get(&format!("{base}/dag-status")).await;
    assert_eq!(dag_second.0, StatusCode::OK);
    assert_eq!(
        nodes_canonical(&dag_first.1),
        nodes_canonical(&dag_second.1),
        "/dag-status nodes must be byte-identical for an unchanged checkpoint"
    );

    // The content is also the expected derivation: r1 success, r2/r3 pending.
    let nodes = first.1.get("nodes").unwrap().as_array().unwrap();
    let status_of = |name: &str| {
        nodes
            .iter()
            .find(|n| n.get("rule").and_then(|r| r.as_str()) == Some(name))
            .expect("node row")
            .get("status")
            .and_then(|s| s.as_str())
            .expect("status string")
            .to_string()
    };
    assert_eq!(status_of("r1"), "success");
    assert_eq!(status_of("r2"), "pending");
    assert_eq!(status_of("r3"), "pending");
}

/// Freshness (OPT-06 acceptance): a same-size checkpoint rewrite is
/// visible on the NEXT poll — the stat-identity key invalidates
/// immediately; the 1 s TTL is only a coarse-filesystem backstop.
#[tokio::test]
async fn checkpoint_rewrite_is_visible_on_the_next_poll() {
    common::ensure_db().await;
    let dir = fixture_dir("rewrite");
    let ck = dir.join(".oxo-flow").join("checkpoint.json");
    std::fs::write(&ck, checkpoint_json("r1")).unwrap();
    seed_run("opt06-rewrite", WORKFLOW_TOML, &dir).await;

    let base = "/api/runs/opt06-rewrite";
    let before = get(&format!("{base}/status")).await;
    assert_eq!(before.0, StatusCode::OK);
    let status_of = |payload: &Value, name: &str| {
        payload
            .get("nodes")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n.get("rule").and_then(|r| r.as_str()) == Some(name))
            .expect("node row")
            .get("status")
            .and_then(|s| s.as_str())
            .expect("status string")
            .to_string()
    };
    assert_eq!(status_of(&before.1, "r1"), "success");

    // Same byte size, deterministically new mtime — the engine's own
    // writes additionally swap the inode via atomic rename.
    std::fs::write(&ck, checkpoint_json("r2")).unwrap();
    assert_eq!(
        std::fs::metadata(&ck).unwrap().len() as usize,
        checkpoint_json("r1").len(),
        "fixture rewrite must be same-size"
    );
    bump_mtime(&ck);

    // /status and /dag-status reflect the rewrite.
    let after = get(&format!("{base}/status")).await;
    assert_eq!(after.0, StatusCode::OK);
    assert_eq!(
        status_of(&after.1, "r2"),
        "success",
        "rewrite visible on /status"
    );
    assert_eq!(
        status_of(&after.1, "r1"),
        "pending",
        "stale rule no longer success"
    );

    // /ai-status shares the same cached checkpoint parse: rewrite to a
    // FAILED rule and the monitor must raise the failure alert — the
    // observable proof that the monitor consumes fresh-per-rewrite state
    // (the pre-rewrite payload has an empty alerts array either way, so
    // the alert's appearance is the freshness signal).
    std::fs::write(
        &ck,
        r#"{"completed_rules": [], "failed_rules": ["r2"], "benchmarks": {}, "rule_runs": {"r2": {"exit_code": 1, "status": "failed", "stderr_tail": "awk: cannot open, oom-killer invoked"}}}"#,
    )
    .unwrap();
    bump_mtime(&ck);
    let ai = get(&format!("{base}/ai-status")).await;
    assert_eq!(ai.0, StatusCode::OK, "ai-status: {:?}", ai.1);
    let alerts =
        ai.1.get("alerts")
            .and_then(|a| a.as_array())
            .expect("ai-status carries alerts");
    assert!(
        alerts.iter().any(|a| a
            .get("alert_id")
            .and_then(|v| v.as_str())
            .is_some_and(|id| id.starts_with("failed:r2"))),
        "ai-status must reflect the rewritten checkpoint with a failure alert: {alerts:?}"
    );

    let dag = get(&format!("{base}/dag-status")).await;
    assert_eq!(dag.0, StatusCode::OK);
    let nodes = dag.1.get("nodes").unwrap().as_array().unwrap();
    let r2 = nodes
        .iter()
        .find(|n| n.get("id").and_then(|r| r.as_str()) == Some("r2"))
        .unwrap_or_else(|| {
            panic!(
                "r2 row missing from dag-status nodes: {}",
                serde_json::to_string(&dag.1).unwrap()
            )
        });
    assert_eq!(
        r2.get("status").and_then(|s| s.as_str()),
        Some("failed"),
        "dag-status reflects the failed-r2 rewrite from the shared cache layer"
    );
}

/// Failed reads are never cached (OPT-05 gate stays upstream): a planted
/// FIFO at the checkpoint path answers the structured 400 on EVERY poll —
/// never a cached success, never a hang.
#[tokio::test]
#[cfg(unix)]
async fn fifo_checkpoint_answers_structured_400_on_every_poll() {
    common::ensure_db().await;
    let dir = fixture_dir("fifo");
    let fifo = dir.join(".oxo-flow").join("checkpoint.json");
    let status = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .expect("mkfifo must exist on unix");
    assert!(status.success(), "mkfifo failed");
    seed_run("opt06-fifo", WORKFLOW_TOML, &dir).await;

    for poll in 0..3 {
        let started = std::time::Instant::now();
        let resp = get("/api/runs/opt06-fifo/status").await;
        assert_eq!(resp.0, StatusCode::BAD_REQUEST, "poll {poll}: {:?}", resp.1);
        assert_eq!(
            resp.1.get("code").and_then(|c| c.as_str()),
            Some("INVALID_CHECKPOINT"),
            "poll {poll} must carry the structured OPT-05 code"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "poll {poll} must not hang on the FIFO"
        );
    }
}

/// Audit F7: retry/apply-repair spawn a continuation into the predecessor's
/// workdir, so the first poll can read its failed checkpoint while the DB
/// row is already executing. The ACTIVE row owns the lifecycle: the
/// endpoint must not report the predecessor's terminal `failed` (it used to
/// answer `status: failed, phase: executing`). A terminal stored status is
/// still reported unchanged.
#[tokio::test]
async fn continuation_status_follows_the_active_row_not_the_stale_checkpoint() {
    common::ensure_db().await;
    let dir = fixture_dir("continuation");
    std::fs::write(
        dir.join(".oxo-flow").join("checkpoint.json"),
        r#"{"completed_rules":[],"failed_rules":["r1"],"benchmarks":{},"rule_runs":{"r1":{"exit_code":3}}}"#,
    )
    .unwrap();
    seed_run("opt06-continuation", WORKFLOW_TOML, &dir).await;

    // Window after POST /retry (queued before the spawn task flips it).
    sqlx::query("UPDATE runs SET status = 'queued', phase = 'executing' WHERE id = ?")
        .bind("opt06-continuation")
        .execute(pool())
        .await
        .expect("flip to queued");
    let queued = get("/api/runs/opt06-continuation/status").await;
    assert_eq!(queued.0, StatusCode::OK);
    assert_eq!(queued.1["status"], "queued", "{:?}", queued.1);
    assert_eq!(queued.1["phase"], "executing", "{:?}", queued.1);

    // Window while the spawned CLI is alive.
    sqlx::query("UPDATE runs SET status = 'running', phase = 'executing' WHERE id = ?")
        .bind("opt06-continuation")
        .execute(pool())
        .await
        .expect("flip to running");
    let running = get("/api/runs/opt06-continuation/status").await;
    assert_eq!(running.0, StatusCode::OK);
    assert_eq!(
        running.1["status"], "running",
        "a failed checkpoint must not surface as the continuation's terminal status: {:?}",
        running.1
    );
    assert_eq!(running.1["phase"], "executing", "{:?}", running.1);

    // The executor's terminal write is still reported (no regression).
    sqlx::query("UPDATE runs SET status = 'failed', phase = 'failed' WHERE id = ?")
        .bind("opt06-continuation")
        .execute(pool())
        .await
        .expect("flip to failed");
    let failed = get("/api/runs/opt06-continuation/status").await;
    assert_eq!(failed.0, StatusCode::OK);
    assert_eq!(failed.1["status"], "failed", "{:?}", failed.1);
    assert_eq!(failed.1["phase"], "failed", "{:?}", failed.1);
}
