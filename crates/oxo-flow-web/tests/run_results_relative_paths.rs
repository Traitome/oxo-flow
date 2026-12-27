//! Router-level tests for `/results` and report `file_tree` path shape
//! (issue #1768): both list workdir-RELATIVE paths (forward slashes, no host
//! workdir prefix) that a client can feed straight back into
//! `GET /api/runs/{id}/files?path=`.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::Value;
use tower::ServiceExt;

mod common;

fn app() -> axum::Router {
    server::build_router("personal")
}

fn pool() -> &'static sqlx::SqlitePool {
    oxo_flow_web::infra::db::sqlite::pool()
}

async fn get_raw(uri: &str) -> (StatusCode, Vec<u8>, String) {
    let req = Request::builder()
        .method("GET")
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let resp = app().oneshot(req).await.unwrap();
    let status = resp.status();
    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024)
        .await
        .unwrap()
        .to_vec();
    (status, bytes, ctype)
}

async fn get_json(uri: &str) -> (StatusCode, Value) {
    let (status, bytes, _) = get_raw(uri).await;
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn seed_run_with_workdir(id: &str, workdir: &std::path::Path) {
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
         workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) \
         VALUES (?, 'default', NULL, ?, 'results', 'completed', 'finished', NULL, ?, NULL, NULL, ?)",
    )
    .bind(id)
    .bind("[workflow]\nname = \"results\"\n")
    .bind(workdir.to_string_lossy().as_ref())
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");
}

/// `/results` and the report `file_tree` expose workdir-relative paths that
/// round-trip into `/files?path=` — no absolute host path leaks.
#[tokio::test]
async fn results_and_report_expose_workdir_relative_paths() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    let workdir = tmp.path().join("wd-results-relative");
    std::fs::create_dir_all(workdir.join("results/sample1")).unwrap();
    std::fs::write(workdir.join("top.txt"), "top bytes").unwrap();
    std::fs::write(workdir.join("results/sample1/peaks.bed"), "bed bytes").unwrap();
    std::fs::write(workdir.join("execution.log"), "log bytes").unwrap();
    std::fs::write(workdir.join("workflow.oxoflow"), "[workflow]\n").unwrap();
    seed_run_with_workdir("run-results-relative", &workdir).await;

    let workdir_prefix = workdir.to_string_lossy().to_string();

    // 1. /results: every path is relative, basename preserved, no host prefix.
    let (status, results) = get_json("/api/runs/run-results-relative/results").await;
    assert_eq!(status, StatusCode::OK, "{results}");
    let entries = results.as_array().expect("results array");
    assert!(!entries.is_empty(), "workdir listing must not be empty");
    for entry in entries {
        let path = entry["path"].as_str().expect("entry path");
        assert!(
            !path.starts_with('/'),
            "result path must not be absolute: {entry}"
        );
        assert!(
            !path.contains(&workdir_prefix),
            "result path must not carry the host workdir prefix: {entry}"
        );
        assert!(
            !path.contains('\\'),
            "result path must use forward slashes: {entry}"
        );
    }
    let bed = entries
        .iter()
        .find(|e| e["name"] == "peaks.bed")
        .expect("nested peaks.bed must be listed");
    assert_eq!(bed["path"], "results/sample1/peaks.bed");
    let dir_entry = entries
        .iter()
        .find(|e| e["name"] == "sample1")
        .expect("nested directory must be listed");
    assert_eq!(dir_entry["path"], "results/sample1");
    assert_eq!(dir_entry["is_dir"], true);
    // The /results browser lists the bookkeeping files on purpose.
    assert!(
        entries.iter().any(|e| e["path"] == "execution.log"),
        "/results still lists the run log: {entries:?}"
    );

    // 2. A listed `path` fed straight back into /files answers 200 — the
    // file bytes for a file, a zip for a directory.
    let (status, bytes, _) =
        get_raw("/api/runs/run-results-relative/files?path=results/sample1/peaks.bed").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&bytes, b"bed bytes");
    let (status, _, ctype) =
        get_raw("/api/runs/run-results-relative/files?path=results/sample1").await;
    assert_eq!(status, StatusCode::OK);
    assert!(ctype.contains("zip"), "directory path zips: {ctype}");

    // 3. Report `file_tree`: relative paths too, bookkeeping files excluded.
    let (status, report) = get_json("/api/runs/run-results-relative/report").await;
    assert_eq!(status, StatusCode::OK, "{report}");
    let tree = report["file_tree"].as_array().expect("file_tree array");
    assert!(
        !tree.is_empty(),
        "report file_tree must list real outputs: {report}"
    );
    for entry in tree {
        let path = entry["path"].as_str().expect("file_tree path");
        assert!(
            !path.starts_with('/'),
            "report file_tree path must not be absolute: {entry}"
        );
        assert!(
            !path.contains(&workdir_prefix),
            "report file_tree path must not carry the host workdir prefix: {entry}"
        );
    }
    let report_bed = tree
        .iter()
        .find(|e| e["name"] == "peaks.bed")
        .expect("report file_tree includes nested peaks.bed");
    assert_eq!(report_bed["path"], "results/sample1/peaks.bed");
    assert!(
        !tree
            .iter()
            .any(|e| e["path"] == "execution.log" || e["path"] == "workflow.oxoflow"),
        "bookkeeping files stay out of the report file_tree: {tree:?}"
    );
    assert!(
        !report.to_string().contains(&workdir_prefix),
        "the report payload must not contain the host workdir path"
    );
}
