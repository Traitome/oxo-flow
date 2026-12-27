//! `POST /api/runs` forwards the resolved `max_jobs` default (4) and the
//! `dry_run` / `samples` / `targets` filters to the spawned CLI (issue #1744).
//!
//! The request fields are one-line mappings into `RunFlags`/`RunStaging`,
//! and the argv builder is unit-tested in `executor.rs` — but only an
//! end-to-end create proves the handler actually reads the wire fields.
//! This binary points `OXO_FLOW_BIN` at a stub that records its argv and
//! exits 0, then asserts:
//!
//! 1. an omitted `max_jobs` still spawns the CLI with `-j 4` (the resolved
//!    default, not the CLI's `-j 1` fallback);
//! 2. a request with `dry_run: true`, `samples: ["s1", "s2"]`, and
//!    `targets: ["r1"]` spawns `dry-run --json` with `--samples s1,s2` and
//!    `-t r1` and no `-j`.
//!
//! One test per binary on purpose: `OXO_FLOW_BIN` and `OXO_FLOW_WORKSPACE`
//! are process-global, and tests within a binary run on parallel threads.
//! The two creates run sequentially, each after the previous run reached a
//! terminal state, so no spawn can resolve the wrong pin.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

const WORKFLOW: &str = r#"
[workflow]
name = "execution-flags-spawn"

[[rules]]
name = "hello"
input = ["in.txt"]
output = ["out.txt"]
shell = "cat {input} > {output}"
"#;

/// This binary contains exactly one test, so mutating process-global
/// environment cannot race another thread. SAFETY: `set_var` runs before any
/// other thread can read the value.
fn set_env(key: &str, value: &str) {
    unsafe { std::env::set_var(key, value) };
}

/// Write an executable stub `oxo-flow` that records its argv (one entry per
/// line) to `record` and exits 0 — the executor's happy path.
fn write_stub(stub: &std::path::Path, record: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;

    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
        record.display()
    );
    std::fs::write(stub, script).expect("write stub");
    let mut perms = std::fs::metadata(stub)
        .expect("stub metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(stub, perms).expect("chmod stub");
}

async fn post(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value)
}

/// Wait for the stub's argv record to exist, then return it line by line.
async fn recorded_argv(record: &std::path::Path) -> Vec<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if let Ok(text) = std::fs::read_to_string(record) {
            return text.lines().map(str::to_string).collect();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the spawned CLI never ran (no argv record at {})",
            record.display()
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// Wait until the run is neither queued nor running — the executor has
/// finished spawning and reaping, so the stub pin is safe to swap.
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

/// Index of the first occurrence of `needle`, or a readable failure.
fn position_of(argv: &[String], needle: &str) -> usize {
    argv.iter()
        .position(|a| a == needle)
        .unwrap_or_else(|| panic!("argv is missing {needle:?}: {argv:?}"))
}

#[tokio::test]
async fn create_run_spawns_default_max_jobs_and_forwards_filters() {
    // Arrange — isolated workspace + DB.
    let tmp = std::env::var("CARGO_TARGET_TMPDIR")
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
    let root =
        std::path::PathBuf::from(tmp).join(format!("execution-flags-spawn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create scratch root");
    set_env(
        "OXO_FLOW_WORKSPACE",
        root.join("workspace").to_str().unwrap(),
    );

    common::ensure_db().await;
    // Hermetic AI config (repo test rule): a non-existent path containing
    // `.oxo-flow`. This binary never reads or writes provider config, and
    // the single test owns the process (no env races).
    set_env(
        "OXO_FLOW_AI_CONFIG",
        root.join("hermetic/.oxo-flow/ai_config.json")
            .to_str()
            .unwrap(),
    );
    oxo_flow_web::domains::execution::handlers::set_run_rate_limit_for_tests(0);
    let app = server::build_router("personal");

    let default_stub = root.join("oxo-flow-default");
    let default_record = root.join("argv-default.txt");
    let dry_stub = root.join("oxo-flow-dry");
    let dry_record = root.join("argv-dry.txt");

    // Act 1 — an omitted `max_jobs` must spawn `-j 4` (the resolved default).
    write_stub(&default_stub, &default_record);
    set_env("OXO_FLOW_BIN", default_stub.to_str().unwrap());
    let (status, body) = post(&app, "/api/runs", json!({"toml_content": WORKFLOW})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let default_run = body["run_id"].as_str().expect("run_id").to_string();
    let argv = recorded_argv(&default_record).await;

    // Assert 1 — `-j` immediately followed by `4`, next to the standard args.
    assert_eq!(argv.first().map(String::as_str), Some("run"), "{argv:?}");
    let jobs_idx = position_of(&argv, "-j");
    assert_eq!(
        argv.get(jobs_idx + 1).map(String::as_str),
        Some("4"),
        "{argv:?}"
    );
    assert!(
        argv.iter().any(|a| a == "--workdir"),
        "the run argv must still carry the workdir: {argv:?}"
    );
    wait_terminal(&default_run).await;

    // Act 2 — preview + sample/target filters reach the spawned CLI.
    write_stub(&dry_stub, &dry_record);
    set_env("OXO_FLOW_BIN", dry_stub.to_str().unwrap());
    let (status, body) = post(
        &app,
        "/api/runs",
        json!({
            "toml_content": WORKFLOW,
            "dry_run": true,
            "samples": ["s1", "s2"],
            "targets": ["r1"],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "queued", "{body}");
    let dry_run = body["run_id"].as_str().expect("run_id").to_string();
    let argv = recorded_argv(&dry_record).await;

    // Assert 2 — the dry-run subcommand carries `--samples`/`-t` and no `-j`.
    assert_eq!(
        argv.first().map(String::as_str),
        Some("dry-run"),
        "dry_run must spawn the preview subcommand: {argv:?}"
    );
    assert_eq!(argv.get(1).map(String::as_str), Some("--json"), "{argv:?}");
    let samples_idx = position_of(&argv, "--samples");
    assert_eq!(
        argv.get(samples_idx + 1).map(String::as_str),
        Some("s1,s2"),
        "{argv:?}"
    );
    let target_idx = position_of(&argv, "-t");
    assert_eq!(
        argv.get(target_idx + 1).map(String::as_str),
        Some("r1"),
        "{argv:?}"
    );
    assert!(
        !argv.iter().any(|a| a == "-j"),
        "a dry-run argv must not carry -j: {argv:?}"
    );
    wait_terminal(&dry_run).await;
}
