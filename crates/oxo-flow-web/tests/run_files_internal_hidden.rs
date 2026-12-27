//! Router-level tests for `GET /api/runs/{id}/files` hidden-internal
//! handling (issue #1764): `.oxo-flow` engine state is never served — an
//! explicit path is refused with `400 INVALID_PATH` (every spelling,
//! including `./.oxo-flow/...`), and a directory zip omits the `.oxo-flow`
//! subtree at any depth.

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
         VALUES (?, 'default', NULL, 'x', 'files', 'succeeded', 'finished', NULL, ?, NULL, NULL, ?)",
    )
    .bind(id)
    .bind(workdir.to_string_lossy().as_ref())
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");
}

/// The checkpoint, resolved snapshot and rule-log sidecars under `.oxo-flow`
/// are never served through the file endpoint — neither by explicit path
/// (any spelling) nor inside a directory zip.
#[tokio::test]
async fn engine_state_dir_is_never_served() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    let workdir = tmp.path().join("wd-files-internal");
    std::fs::create_dir_all(workdir.join(".oxo-flow/rule-logs")).unwrap();
    std::fs::create_dir_all(workdir.join("results")).unwrap();
    std::fs::write(
        workdir.join(".oxo-flow/checkpoint.json"),
        "{\"secret\": \"CHECKPOINT-INTERNAL-BYTES\"}",
    )
    .unwrap();
    std::fs::write(
        workdir.join(".oxo-flow/rule-logs/align_S1.stderr"),
        "SIDECAR-INTERNAL-BYTES",
    )
    .unwrap();
    std::fs::write(workdir.join("results/out.txt"), "user output").unwrap();
    // A user output literally named checkpoint.json OUTSIDE `.oxo-flow` is
    // legitimate and stays served (the `.oxo-flow` directory is the lever).
    std::fs::write(workdir.join("results/checkpoint.json"), "user checkpoint").unwrap();
    // A nested `.oxo-flow` directory inside a user output subdirectory is
    // also skipped by the zip walker.
    std::fs::create_dir_all(workdir.join("results/.oxo-flow")).unwrap();
    std::fs::write(
        workdir.join("results/.oxo-flow/nested.json"),
        "NESTED-INTERNAL-BYTES",
    )
    .unwrap();
    seed_run_with_workdir("run-files-internal", &workdir).await;

    for bad in [
        ".oxo-flow/checkpoint.json",
        "./.oxo-flow/checkpoint.json",
        ".oxo-flow",
        "./.oxo-flow",
        ".oxo-flow/rule-logs/align_S1.stderr",
        ".//.oxo-flow/checkpoint.json",
    ] {
        let (status, body) =
            get_json(&format!("/api/runs/run-files-internal/files?path={bad}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "path={bad}: {body}");
        assert_eq!(body["code"], "INVALID_PATH", "path={bad}: {body}");
        assert!(
            !body.to_string().contains("CHECKPOINT-INTERNAL-BYTES"),
            "path={bad}: engine bytes leaked: {body}"
        );
    }

    // Root zip (path=.) never contains the `.oxo-flow` subtree or its bytes,
    // but still ships the legitimate user outputs.
    let (status, bytes, ctype) = get_raw("/api/runs/run-files-internal/files?path=.").await;
    assert_eq!(status, StatusCode::OK, "zip status");
    assert!(ctype.contains("zip"), "content-type: {ctype}");
    let lossy = String::from_utf8_lossy(&bytes);
    assert!(
        !lossy.contains("CHECKPOINT-INTERNAL-BYTES") && !lossy.contains("SIDECAR-INTERNAL-BYTES"),
        "zip must not carry engine state bytes"
    );
    assert!(
        !lossy.contains("NESTED-INTERNAL-BYTES"),
        "zip must skip a nested .oxo-flow directory"
    );
    assert!(
        !lossy.contains(".oxo-flow/"),
        "zip entry names must not include .oxo-flow/"
    );
    assert!(
        lossy.contains("results/out.txt"),
        "legitimate user outputs stay in the zip"
    );
    assert!(
        lossy.contains("results/checkpoint.json"),
        "a user output named checkpoint.json stays in the zip"
    );

    // The legitimate user output named checkpoint.json is served directly.
    let (status, bytes, _) =
        get_raw("/api/runs/run-files-internal/files?path=results/checkpoint.json").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(&bytes, b"user checkpoint");
}
