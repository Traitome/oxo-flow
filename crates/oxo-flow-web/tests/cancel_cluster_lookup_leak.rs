//! Audit batch C follow-up Z1(a): a cancel that cannot read its persisted
//! cluster row must not leak raw SQLx/driver text into the 200 response.
//!
//! Deliberately a SEPARATE integration-test binary: it renames the shared
//! `clusters` table, and every test binary gets its own pid-scoped database
//! (`tests/common/mod.rs`). Keeping the DDL out of
//! `process_control_integration.rs` means it cannot race that binary's
//! cluster-cancel tests under libtest default parallelism (CI runs
//! `cargo test --workspace --no-fail-fast` without `--test-threads=1`).

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use oxo_flow_web::server;
use serde_json::json;
use tower::ServiceExt;

mod common;

/// Insert a run row whose persisted `cluster_id` drives the cancel into the
/// cluster-row lookup.
async fn insert_run_row_with_cluster(run_id: &str, cluster_id: &str) {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    sqlx::query(
        "INSERT INTO runs (id, user_id, pipeline_snapshot, workflow_name, status, phase, pid, workdir, cluster_id, started_at, created_at)
         VALUES (?, 'default', '', 'cancel-leak-test', 'running', 'executing', NULL, ?, ?, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(run_id)
    .bind(format!("/tmp/cancel-leak-{run_id}"))
    .bind(cluster_id)
    .execute(pool)
    .await
    .unwrap();
}

#[tokio::test]
async fn cancel_cluster_lookup_failure_does_not_leak_driver_text() {
    common::ensure_db().await;
    let run_id = "cancel-leak-z1";
    insert_run_row_with_cluster(run_id, "ghost-cluster").await;
    // No in-memory routing fact: the PERSISTED cluster_id is what drives the
    // cancel into the cluster-row lookup.
    oxo_flow_web::domains::clusters::remote::unregister_remote(run_id);

    let pool = oxo_flow_web::infra::db::sqlite::pool();
    sqlx::query("ALTER TABLE clusters RENAME TO clusters_z1_hidden")
        .execute(pool)
        .await
        .expect("rename clusters table");

    // Nothing between the rename and the restore may panic: capture the
    // request result, restore the table, THEN assert.
    let response = server::build_router("personal")
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/runs/{run_id}/cancel"))
                .header("content-type", "application/json")
                .body(Body::from(json!({}).to_string()))
                .unwrap(),
        )
        .await;

    sqlx::query("ALTER TABLE clusters_z1_hidden RENAME TO clusters")
        .execute(pool)
        .await
        .expect("restore clusters table");

    let response = response.expect("cancel request must reach the router");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("cancel response body");
    let body: serde_json::Value = serde_json::from_slice(&bytes).expect("cancel JSON body");

    assert_eq!(status, StatusCode::OK, "{body}");
    let unresolved = body["unresolved_jobs"]
        .as_array()
        .unwrap_or_else(|| panic!("unresolved_jobs must be an array: {body}"));
    assert_eq!(unresolved.len(), 1, "{body}");
    assert_eq!(unresolved[0]["cluster_id"], "ghost-cluster");
    assert_eq!(
        unresolved[0]["reason"], "cluster resolution failed; the remote job could not be signalled",
        "{body}"
    );
    let client_text = body.to_string().to_lowercase();
    for jargon in [
        "error returned from database",
        "no such table",
        "sqlx",
        "sqlite",
        "code: 1",
    ] {
        assert!(
            !client_text.contains(jargon),
            "cancel response leaked {jargon:?}: {body}"
        );
    }
}
