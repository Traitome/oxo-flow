//! Issue #1720: `POST /api/runs` charges the PEAK concurrent resource demand
//! (the DAG-aware antichain upper bound at the run's max_jobs width) clamped
//! to the machine, not the sum of every rule's threads/memory.
//!
//! Regression: a normal 3-rule chain where each rule declares 32 threads
//! (and 200 GiB) was rejected with `429 QUOTA_EXCEEDED` on a fresh personal
//! server because the old accounting added all rules up (96 threads > 64,
//! 600 GiB > 256 GiB) even though a chain runs one rule at a time.
//!
//! This binary pins `OXO_FLOW_BIN` to a stub that blocks until released so
//! the admitted run's reservation stays held while the test reads it.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::infra::quota::QuotaConfig;
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

/// Three sequential rules, each declaring 32 threads and 200 GiB. The
/// declared sum is 96 threads / 600 GiB (over the defaults 64 / 256 GiB);
/// the peak concurrent demand is one rule: 32 threads / 204800 MB.
const CHAIN_WORKFLOW: &str = r#"
[workflow]
name = "wgs-chain"
version = "1.0.0"

[[rules]]
name = "align"
threads = 32
memory = "200G"
output = ["align.bam"]
shell = "echo align > {output}"

[[rules]]
name = "sort"
threads = 32
memory = "200G"
input = ["align.bam"]
output = ["sort.bam"]
shell = "echo sort > {output}"

[[rules]]
name = "call"
threads = 32
memory = "200G"
input = ["sort.bam"]
output = ["call.vcf"]
shell = "echo call > {output}"
"#;

const PEAK_THREADS: u32 = 32;
const PEAK_MEMORY_MB: u64 = 200 * 1024;

/// Charge expected from the peak demand clamped to this machine (same
/// formula as `quota_demand_for_config`).
fn expected_charge() -> (i64, i64) {
    let machine = oxo_flow_core::scheduler::detect_system_limits();
    let threads = PEAK_THREADS.min(machine.threads.max(1)).max(1) as i64;
    let memory_mb = if machine.memory_mb > 0 {
        PEAK_MEMORY_MB.min(machine.memory_mb) as i64
    } else {
        PEAK_MEMORY_MB as i64
    };
    (threads, memory_mb)
}

fn default_limits() -> QuotaConfig {
    QuotaConfig {
        max_concurrent_runs: 10,
        max_total_threads: 64,
        max_total_memory_mb: 262_144,
        max_runs_per_day: 100,
    }
}

#[tokio::test]
async fn chain_workflow_is_admitted_at_peak_demand_and_over_limit_is_429() {
    let tmp = std::env::var("CARGO_TARGET_TMPDIR")
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
    let root = std::path::PathBuf::from(tmp).join(format!("quota-peak-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create scratch root");
    let release_file = root.join("release-stub");
    let stub = root.join("oxo-flow-stub");
    write_blocking_stub(&stub, &release_file);

    // This binary's single test owns the process environment.
    // SAFETY: set before the router (and therefore any spawn) exists; no
    // other thread reads these variables.
    unsafe {
        std::env::set_var("OXO_FLOW_WORKSPACE", root.join("workspace"));
        std::env::set_var("OXO_FLOW_BIN", &stub);
        std::env::set_var(
            "OXO_FLOW_AI_CONFIG",
            root.join("hermetic/.oxo-flow/ai_config.json"),
        );
    }
    common::ensure_db().await;
    oxo_flow_web::domains::execution::handlers::set_run_rate_limit_for_tests(0);

    let backend = oxo_flow_web::infra::db::global_backend().expect("global backend");
    backend
        .save_quota_config(&default_limits())
        .await
        .expect("persist default limits");

    let app = server::build_router("personal");

    // 1) The reported workflow: accepted under the default 64-thread /
    //    256 GiB limits (the pre-fix sum of 96 threads / 600 GiB was 429).
    let (status, body) = post_run(
        &app,
        json!({
            "toml_content": CHAIN_WORKFLOW,
            "max_jobs": 4,
        }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "3-rule chain at 32 threads/rule must be admitted at peak demand: {body}"
    );
    let run_id = body["run_id"].as_str().expect("run_id").to_string();

    let (threads, memory_mb): (i64, i64) =
        sqlx::query_as("SELECT threads, memory_mb FROM quota_reservations WHERE run_id = ?")
            .bind(&run_id)
            .fetch_one(oxo_flow_web::infra::db::sqlite::pool())
            .await
            .expect("the admitted run owns a reservation row");
    let (want_threads, want_memory_mb) = expected_charge();
    assert_eq!(
        threads, want_threads,
        "reservation charges the peak thread demand clamped to the machine, not the 96-thread sum"
    );
    assert_eq!(
        memory_mb, want_memory_mb,
        "reservation charges the peak memory demand clamped to the machine, not the 600 GiB sum"
    );

    // 2) Deterministic 429 control: set the thread limit just below the
    //    computed charge so the same workflow now breaches it.
    let breach_limits = QuotaConfig {
        max_concurrent_runs: 100,
        max_total_threads: (want_threads - 1).max(0) as u32,
        max_total_memory_mb: 1_000_000,
        max_runs_per_day: 100,
    };
    backend
        .save_quota_config(&breach_limits)
        .await
        .expect("persist breach limits");

    let (status, body) = post_run(
        &app,
        json!({
            "toml_content": CHAIN_WORKFLOW,
            "max_jobs": 4,
        }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::TOO_MANY_REQUESTS,
        "a quota below the computed peak charge must 429: {body}"
    );
    assert_eq!(body["code"], "QUOTA_EXCEEDED", "{body}");
    let message = body["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("Thread limit would be exceeded"),
        "the rejection names the breached thread limit: {body}"
    );
    assert!(
        message.contains("/api/quota"),
        "the message points at the quota endpoint: {body}"
    );
    let detail = body["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains(&format!("{want_threads} threads")) && detail.contains("peak concurrent"),
        "the detail explains what was charged: {body}"
    );
    // The detail states the width the peak was computed at and the machine
    // limits the charge was bounded by — never the old vague "clamped to
    // this machine". This request sent `max_jobs: 4`.
    let machine = oxo_flow_core::scheduler::detect_system_limits();
    assert!(
        detail.contains("width 4") && detail.contains("bounded by this machine's limits"),
        "the detail names the width and the machine-limit bound: {body}"
    );
    let expected_limits = if machine.memory_mb > 0 {
        format!(
            "{} CPUs, {} MB memory",
            machine.threads.max(1),
            machine.memory_mb
        )
    } else {
        format!("{} CPUs, memory unknown", machine.threads.max(1))
    };
    assert!(
        detail.contains(&expected_limits),
        "the detail names this machine's detected limits ({expected_limits}): {body}"
    );
    let suggestion = body["suggestion"].as_str().unwrap_or_default();
    assert!(
        suggestion.contains("PUT /api/quota") && suggestion.contains("max_jobs"),
        "the suggestion tells the user how to unblock: {body}"
    );

    // Only the admitted run left a row behind.
    let (run_count,): (i64,) = sqlx::query_as("SELECT COUNT(*) FROM runs")
        .fetch_one(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("count runs");
    assert_eq!(run_count, 1, "the rejected create inserted no run row");

    // 3) Release the first run; the terminal path frees its reservation.
    std::fs::write(&release_file, b"go").expect("release stub");
    wait_terminal(&run_id).await;
    let (remaining,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM quota_reservations WHERE run_id = ?")
            .bind(&run_id)
            .fetch_one(oxo_flow_web::infra::db::sqlite::pool())
            .await
            .expect("count reservations");
    assert_eq!(remaining, 0, "the terminal path released the reservation");
}

/// A stub `oxo-flow` that blocks until `release` exists, then exits 0 —
/// keeps the run active (and its reservation held) while the test reads it.
fn write_blocking_stub(stub: &std::path::Path, release: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = format!(
        "#!/bin/sh\nwhile [ ! -f '{}' ]; do sleep 0.02; done\nexit 0\n",
        release.display()
    );
    std::fs::write(stub, script).expect("write stub");
    let mut perms = std::fs::metadata(stub)
        .expect("stub metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(stub, perms).expect("chmod stub");
}

async fn post_run(app: &axum::Router, body: Value) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/runs")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .expect("router response");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("body bytes");
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

async fn wait_terminal(run_id: &str) {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let status: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?")
            .bind(run_id)
            .fetch_one(pool)
            .await
            .expect("run row exists");
        if status != "queued" && status != "running" {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "run {run_id} never reached a terminal state (stuck at {status})"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}
