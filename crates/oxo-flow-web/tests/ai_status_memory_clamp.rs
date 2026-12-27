//! Issue #1721: `GET /api/runs/{id}/ai-status` must never report a memory
//! percentage above 100% and must never promise "Auto-pausing" on a healthy
//! run.
//!
//! Regression: a 16-process run tree's RSS (shared pages counted once per
//! process) was summed and divided by the HOST's physical memory total
//! (not the cgroup-aware limit), so the Monitor showed
//! "Memory at 774.9% -- risk of OOM. Auto-pausing." while nothing was
//! paused. The endpoint now measures against the cgroup-aware system limit
//! (same ceiling the scheduler uses) and clamps the percentage through the
//! shared `memory_usage_percent` helper; the alert is advisory only.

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
         VALUES (?, 'default', NULL, ?, 'ai-status-fixture', 'running', 'executing', NULL, ?, NULL, NULL, ?)",
    )
    .bind(id)
    .bind(snapshot)
    .bind(workdir.to_string_lossy().as_ref())
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");
}

const WORKFLOW_TOML: &str = r#"
[workflow]
name = "ai-status-fixture"
version = "1.0"

[[rules]]
name = "r1"
output = ["r1.out"]
shell = "echo 1 > {output[0]}"
"#;

fn fixture_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ai-status-{}-{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".oxo-flow")).unwrap();
    dir
}

fn write_metrics(dir: &std::path::Path, memory_mb: f64) {
    std::fs::write(
        dir.join("metrics.jsonl"),
        format!("{{\"ts\":\"2026-01-01T00:00:00Z\",\"memory_mb\":{memory_mb},\"cpu_pct\":12.5,\"processes\":16}}\n"),
    )
    .unwrap();
}

/// The exact reported shape: run memory far above the limit (the old report
/// showed 774.9% from RSS vs the host's physical total). The response must
/// clamp at 100.0%, name what was measured and the limit in MB, and never
/// claim the run is auto-paused.
#[tokio::test]
async fn ai_status_clamps_over_limit_memory_and_never_claims_auto_pause() {
    common::ensure_db().await;
    let dir = fixture_dir("over");
    // metrics.jsonl carries the last sampled memory_mb (the executor's
    // process-tree sampler writes it in production).
    write_metrics(&dir, 1_000_000.0);
    seed_run("ai-status-over", WORKFLOW_TOML, &dir).await;

    let (status, payload) = get("/api/runs/ai-status-over/ai-status").await;
    assert_eq!(status, StatusCode::OK, "ai-status: {payload}");

    let limit_mb = oxo_flow_web::sys::system_memory_limit_mb();
    assert!(limit_mb > 0, "the memory limit is known on a live host");

    let alerts = payload["alerts"].as_array().expect("alerts array");
    let memory_alert = alerts
        .iter()
        .find(|a| a["alert_id"] == "resource:memory")
        .unwrap_or_else(|| panic!("over-limit memory raises a memory alert: {payload}"));
    let prediction = memory_alert["prediction"].as_str().unwrap_or_default();
    assert!(
        prediction.contains("100.0%"),
        "percentage must be clamped to 100.0%, got: {prediction}"
    );
    assert!(
        !prediction.contains("774.9"),
        "the raw over-limit percentage must never leak: {prediction}"
    );
    assert!(
        prediction.contains(&format!("{limit_mb:.0} MB")),
        "the prediction names the limit it was measured against: {prediction}"
    );
    assert!(
        prediction.contains("1000000 MB"),
        "the prediction names the measured run memory: {prediction}"
    );
    assert!(
        !prediction.to_lowercase().contains("auto-pausing"),
        "nothing pauses the run, so the alert must not claim it: {prediction}"
    );
    let suggestion = memory_alert["suggestion"].as_str().unwrap_or_default();
    let lower = suggestion.to_lowercase();
    assert!(
        !lower.contains("auto-pausing") && !lower.contains("pausing"),
        "suggestion must not promise auto-pausing: {suggestion}"
    );
    assert_eq!(
        memory_alert["auto_fixable"], false,
        "a memory alert has no automated fix: {memory_alert}"
    );
    assert_eq!(
        memory_alert["needs_approval"], false,
        "a memory alert is advisory: {memory_alert}"
    );

    let oom_risk = payload["resource_forecast"]["oom_risk"]
        .as_f64()
        .expect("oom_risk number");
    assert!(
        (0.0..=1.0).contains(&oom_risk),
        "oom_risk must stay within 0..=1, got {oom_risk}"
    );
    assert_eq!(oom_risk, 1.0, "an over-limit run is at maximum OOM risk");

    // The timeline still carries the raw sample for the chart.
    let timeline = payload["timeline"].as_array().expect("timeline array");
    assert_eq!(timeline.len(), 1);
    assert_eq!(timeline[0]["memory_mb"].as_f64(), Some(1_000_000.0));
}

/// Healthy run at 40% of the same ceiling: no memory alert, oom_risk ~0.4.
#[tokio::test]
async fn ai_status_healthy_memory_is_not_alerted() {
    common::ensure_db().await;
    let dir = fixture_dir("healthy");
    let limit_mb = oxo_flow_web::sys::system_memory_limit_mb();
    let forty_pct_mb = limit_mb as f64 * 0.4;
    write_metrics(&dir, forty_pct_mb);
    seed_run("ai-status-healthy", WORKFLOW_TOML, &dir).await;

    let (status, payload) = get("/api/runs/ai-status-healthy/ai-status").await;
    assert_eq!(status, StatusCode::OK, "ai-status: {payload}");
    let alerts = payload["alerts"].as_array().expect("alerts array");
    assert!(
        !alerts.iter().any(|a| a["alert_id"] == "resource:memory"),
        "40% of the limit must not raise a memory alert: {payload}"
    );
    let oom_risk = payload["resource_forecast"]["oom_risk"]
        .as_f64()
        .expect("oom_risk number");
    assert!(
        (oom_risk - 0.4).abs() < 1e-6,
        "healthy 40% run must report oom_risk 0.4, got {oom_risk}"
    );
    let trend = payload["resource_forecast"]["memory_trend"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(trend, "stable", "40% is not a rising memory trend");
}
