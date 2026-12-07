//! Router-level tests for the GA4GH WES 1.1.0 surface (issue #1526,
//! stages 1-2).
//!
//! Everything drives the production router (`build_router("personal")`) over
//! the shared file-backed DB harness. Run-CREATING tests execute against a
//! stub CLI (`OXO_FLOW_BIN`) in a hermetic workspace, so a submitted run
//! walks the REAL spawn path (staging, admission, process group, finalize)
//! without depending on the engine binary; checkpoint/log fixtures are
//! seeded the same way `opt07_tail_optin.rs` seeds them.
//!
//! `OXO_FLOW_BIN` / `OXO_FLOW_WORKSPACE` are process-global, so every test
//! in this binary shares one stub and one workspace root; tests own unique
//! run ids.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_core::executor::CheckpointState;
use oxo_flow_core::executor::checkpoint::{OutputManifestEntry, RuleRunRecord};
use oxo_flow_core::executor::rule_logs::{self, SidecarStream};
use oxo_flow_web::server;
use serde_json::Value;
use std::path::{Path, PathBuf};
use tower::ServiceExt;

mod common;

// ----------------------------------------------------------------- harness

/// Hermetic workspace + stub CLI, initialized exactly once per process.
/// SAFETY: every test calls this before its first request; the `OnceLock`
/// makes the `set_var` calls happen on one thread first.
fn init_env() -> &'static Path {
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let base = std::env::var("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir());
        let root = base.join(format!("ga4gh-wes-{}", std::process::id()));
        let workspace = root.join("workspace");
        std::fs::create_dir_all(&workspace).expect("create workspace root");

        let stub = root.join("oxo-flow-stub");
        write_stub(&stub);
        unsafe {
            std::env::set_var("OXO_FLOW_WORKSPACE", &workspace);
            std::env::set_var("OXO_FLOW_BIN", &stub);
        }
        oxo_flow_web::domains::execution::handlers::set_run_rate_limit_for_tests(0);
        workspace
    })
}

/// A POSIX `/bin/sh` stub standing in for the engine binary: records the
/// `--workdir`, touches a marker file (proving execution), exits with the
/// code spelled by a `WES-EXIT-<n>` marker in the workflow, else 0.
fn write_stub(stub: &Path) {
    use std::os::unix::fs::PermissionsExt;

    let script = r#"#!/bin/sh
wd=""
prev=""
for a in "$@"; do
  if [ "$prev" = "--workdir" ]; then wd="$a"; fi
  prev="$a"
done
[ -n "$wd" ] || exit 0
touch "$wd/.wes-spawn-happened"
if grep -q "WES-EXIT-" "$wd/workflow.oxoflow" 2>/dev/null; then
  code=$(sed -n 's/.*WES-EXIT-\([0-9]*\).*/\1/p' "$wd/workflow.oxoflow" | head -1)
  exit "${code:-1}"
fi
exit 0
"#;
    std::fs::write(stub, script).expect("write stub");
    let mut perms = std::fs::metadata(stub)
        .expect("stub metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(stub, perms).expect("chmod stub");
}

fn app() -> axum::Router {
    init_env();
    server::build_router("personal")
}

async fn send(
    app: &axum::Router,
    method: &str,
    uri: &str,
    content_type: Option<&str>,
    body: Vec<u8>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(ct) = content_type {
        builder = builder.header("content-type", ct);
    }
    let resp = app
        .clone()
        .oneshot(builder.body(Body::from(body)).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    send(app, "GET", uri, None, Vec::new()).await
}

/// One multipart form part: a plain text field, or (with a filename) a file
/// attachment part the way the WES spec expects them.
struct Part {
    name: String,
    filename: Option<String>,
    body: String,
}

fn field(name: &str, body: &str) -> Part {
    Part {
        name: name.to_string(),
        filename: None,
        body: body.to_string(),
    }
}

fn attachment(filename: &str, body: &str) -> Part {
    Part {
        name: "workflow_attachment".to_string(),
        filename: Some(filename.to_string()),
        body: body.to_string(),
    }
}

/// Build a raw multipart/form-data body (no new dependencies; the boundary
/// is fixed by construction).
fn multipart_body(parts: &[Part]) -> Vec<u8> {
    const BOUNDARY: &str = "wes-test-boundary-7f3a";
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(format!("--{BOUNDARY}\r\n").as_bytes());
        match &part.filename {
            Some(filename) => body.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\n\r\n",
                    part.name, filename
                )
                .as_bytes(),
            ),
            None => body.extend_from_slice(
                format!(
                    "Content-Disposition: form-data; name=\"{}\"\r\n\r\n",
                    part.name
                )
                .as_bytes(),
            ),
        }
        body.extend_from_slice(part.body.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

const BOUNDARY_HEADER: &str = "multipart/form-data; boundary=wes-test-boundary-7f3a";

/// A minimal workflow the engine admission accepts; `WES-EXIT-<n>` markers
/// drive the stub's exit code (never reaching the engine, which the stub
/// stands in for).
fn workflow(name: &str) -> String {
    format!(
        "[workflow]\nname = \"{name}\"\nversion = \"1.0\"\n\n\
         [[rules]]\nname = \"hello\"\noutput = [\"out.txt\"]\nshell = \"echo hi > {{output}}\"\n"
    )
}

/// Submit a run through the WES surface with the standard happy-shape form.
async fn post_run(app: &axum::Router, name: &str, extra_parts: Vec<Part>) -> (StatusCode, Value) {
    let mut parts = vec![
        field("workflow_type", "OXO-FLOW"),
        field("workflow_type_version", "1"),
        field("workflow_url", "workflow.oxoflow"),
        field("workflow_params", "{}"),
        attachment("workflow.oxoflow", &workflow(name)),
    ];
    parts.extend(extra_parts);
    send(
        app,
        "POST",
        "/ga4gh/wes/v1/runs",
        Some(BOUNDARY_HEADER),
        multipart_body(&parts),
    )
    .await
}

fn pool() -> &'static sqlx::SqlitePool {
    oxo_flow_web::infra::db::sqlite::pool()
}

/// Seed a run row pointing at `workdir` with an explicit status/timestamps.
async fn seed_run(id: &str, status: &str, workdir: Option<&Path>, started_at: Option<&str>) {
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
         workflow_name, status, phase, pid, workdir, config_overrides, started_at, \
         finished_at, created_at) \
         VALUES (?, 'default', NULL, ?, 'wes-fixture', ?, 'fixture', NULL, ?, ?, ?, ?, ?)",
    )
    .bind(id)
    .bind(SNAPSHOT)
    .bind(status)
    .bind(workdir.map(|p| p.to_string_lossy().to_string()))
    .bind(r#"["greeting=hello","n=5"]"#)
    .bind(started_at)
    .bind(if status == "completed" || status == "failed" {
        Some("2026-01-01T00:10:00Z")
    } else {
        None
    })
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");
}

const SNAPSHOT: &str = r#"
[workflow]
name = "wes-fixture"
version = "1.0"

[[rules]]
name = "qc"
output = ["qc.txt"]
shell = "qc > {output}"

[[rules]]
name = "align"
input = ["qc.txt"]
output = ["aligned.bam"]
shell = "align {input} > {output}"
"#;

const FAILED_RULE: &str = "align_S1";
const OK_RULE: &str = "qc_S1";
const EXCERPT_BYTES: usize = 2048;

fn excerpt(tag: &str) -> String {
    let mut s = format!("first line of {tag}\n");
    while s.len() < EXCERPT_BYTES {
        s.push_str("samtools view: error reading record 1000000: unexpected EOF\n");
    }
    s.truncate(EXCERPT_BYTES);
    s
}

/// A checkpoint whose failed record carries inline excerpts AND a referenced
/// stderr sidecar holding a longer (distinct) full tail.
fn write_sidecar_checkpoint(workdir: &Path, full_len: usize) -> String {
    let mut ck = CheckpointState::new();
    ck.workdir = Some(workdir.to_string_lossy().to_string());
    ck.completed_rules.insert(OK_RULE.to_string());
    ck.failed_rules.insert(FAILED_RULE.to_string());

    let full = {
        let mut s = excerpt("stderr sidecar full tail");
        s.truncate(full_len);
        s.push_str("\nLAST LINE of the full recorded tail\n");
        s
    };
    let rel = rule_logs::sidecar_rel_path(FAILED_RULE, SidecarStream::Stderr);
    let path = workdir.join(&rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &full).unwrap();

    ck.rule_runs.insert(
        OK_RULE.to_string(),
        RuleRunRecord {
            exit_code: Some(0),
            status: Some("success".to_string()),
            finished_at: chrono::DateTime::from_timestamp(100, 0),
            ..RuleRunRecord::default()
        },
    );
    ck.rule_runs.insert(
        FAILED_RULE.to_string(),
        RuleRunRecord {
            exit_code: Some(1),
            status: Some("failed".to_string()),
            command: Some("align qc.txt > aligned.bam".to_string()),
            finished_at: chrono::DateTime::from_timestamp(200, 0),
            stderr_tail: Some(excerpt("stderr inline excerpt")),
            stdout_tail: Some(excerpt("stdout inline excerpt")),
            stderr_tail_sidecar: Some(rel),
            stderr_tail_sidecar_bytes: Some(full.len() as u64),
            ..RuleRunRecord::default()
        },
    );
    ck.save_to_file(&CheckpointState::default_path(workdir))
        .unwrap();
    full
}

/// A checkpoint with one rule instance per task-status class the surface
/// projects: success, failure, abort collateral (rule_runs-only cancelled),
/// a `when`-gated skip, and a live rule in the persisted in-flight set. The
/// run row status decides how the shared node-status derivation interprets
/// the ambiguous classes (seed the row as `running`).
fn write_task_checkpoint(workdir: &Path) {
    let mut ck = CheckpointState::new();
    ck.workdir = Some(workdir.to_string_lossy().to_string());

    ck.completed_rules.insert("alpha_S1".into());
    ck.rule_runs.insert(
        "alpha_S1".into(),
        RuleRunRecord {
            exit_code: Some(0),
            status: Some("success".into()),
            command: Some("alpha in > out".into()),
            started_at: chrono::DateTime::from_timestamp(10, 0),
            finished_at: chrono::DateTime::from_timestamp(11, 0),
            stdout_tail: Some("alpha stdout\n".into()),
            ..RuleRunRecord::default()
        },
    );

    ck.failed_rules.insert("beta_S1".into());
    ck.rule_runs.insert(
        "beta_S1".into(),
        RuleRunRecord {
            exit_code: Some(2),
            status: Some("failed".into()),
            stderr_tail: Some("beta stderr\n".into()),
            finished_at: chrono::DateTime::from_timestamp(20, 0),
            ..RuleRunRecord::default()
        },
    );

    // Abort collateral: a cancelled record the completed/failed sets do not
    // account for (#767) — the shared derivation surfaces it as Skipped.
    ck.rule_runs.insert(
        "delta_S1".into(),
        RuleRunRecord {
            status: Some("cancelled".into()),
            skip_reason: Some("run aborted before this rule finished".into()),
            ..RuleRunRecord::default()
        },
    );

    // A `when`-gated skip: only the verdict map records it.
    ck.rule_runs.insert(
        "epsilon_S1".into(),
        RuleRunRecord {
            status: Some("skipped".into()),
            finished_at: chrono::DateTime::from_timestamp(30, 0),
            ..RuleRunRecord::default()
        },
    );
    ck.when_verdicts.insert("epsilon_S1".into(), false);

    // Live rule: the persisted in-flight set is authoritative while the row
    // says running.
    ck.running.insert("live_S1".into());
    ck.rule_runs.insert(
        "live_S1".into(),
        RuleRunRecord {
            status: Some("running".into()),
            ..RuleRunRecord::default()
        },
    );

    ck.save_to_file(&CheckpointState::default_path(workdir))
        .unwrap();
}

/// Add recorded output manifests to an existing checkpoint (the #1426
/// evidence the `RunLog.outputs` projection reads).
fn add_output_manifest(workdir: &Path) {
    let path = CheckpointState::default_path(workdir);
    let mut ck = CheckpointState::load_from_file(&path).unwrap();
    ck.record_output_manifest(
        FAILED_RULE,
        vec![
            OutputManifestEntry {
                path: "aligned.bam".into(),
                size: 7,
                sha256: Some("sha256:aa".into()),
            },
            OutputManifestEntry {
                path: "huge.bam".into(),
                size: 1_000_000,
                sha256: None,
            },
        ],
    );
    ck.save_to_file(&path).unwrap();
}

/// The `task_logs[].id` sequence of a `TaskListResponse`.
fn task_ids(body: &Value) -> Vec<String> {
    body["task_logs"]
        .as_array()
        .unwrap_or_else(|| panic!("task_logs array: {body}"))
        .iter()
        .map(|task| task["id"].as_str().expect("task id").to_string())
        .collect()
}

/// Assert the advertised task-list URL is ABSOLUTE (the spec says "the
/// complete url") and names this run's task path; the host is deployment
/// configuration (OXO_FLOW_PUBLIC_URL / bind host+port), not the request
/// Host header.
fn assert_task_logs_url(body: &Value, run_id: &str) {
    let url = body["task_logs_url"].as_str().expect("task_logs_url");
    assert!(
        url.starts_with("http://") || url.starts_with("https://"),
        "task_logs_url must be an absolute URL: {url}"
    );
    assert!(
        url.ends_with(&format!("/ga4gh/wes/v1/runs/{run_id}/tasks")),
        "task_logs_url must name this run's task path: {url}"
    );
}

/// The `task_logs[].state` sequence of a `TaskListResponse`.
fn task_states(body: &Value) -> Vec<String> {
    body["task_logs"]
        .as_array()
        .unwrap_or_else(|| panic!("task_logs array: {body}"))
        .iter()
        .map(|task| task["state"].as_str().expect("task state").to_string())
        .collect()
}

// ------------------------------------------------------------- service-info

#[tokio::test]
async fn service_info_advertises_the_real_surface() {
    common::ensure_db().await;
    let app = app();
    // Two visible rows so system_state_counts is a real aggregate, not a
    // vacuous object.
    seed_run("wes-svc-a", "completed", None, None).await;
    seed_run("wes-svc-b", "failed", None, None).await;

    let (status, body) = get(&app, "/ga4gh/wes/v1/service-info").await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // GA4GH discovery base.
    assert_eq!(body["type"]["artifact"], "wes");
    assert_eq!(body["type"]["version"], "1.1.0");
    assert_eq!(body["name"], "oxo-flow WES");
    assert!(body["organization"]["url"].is_string());

    // Exactly the accepted submission surface.
    assert_eq!(
        body["workflow_type_versions"]["OXO-FLOW"]["workflow_type_version"],
        Value::Array(vec![Value::String("1".into())])
    );
    assert_eq!(
        body["supported_wes_versions"],
        Value::Array(vec![Value::String("1.1.0".into())])
    );
    assert_eq!(
        body["supported_filesystem_protocols"],
        Value::Array(vec![Value::String("file".into())]),
        "only attachment-relative references are supported"
    );

    // Aggregate counts keyed by WES state names. Other tests in this binary
    // share the DB and add their own rows concurrently, so the assertion is
    // directional: the two seeded rows MUST be counted under their mapped
    // states, and every key must be a legal spec value.
    let legal = [
        "UNKNOWN",
        "QUEUED",
        "INITIALIZING",
        "RUNNING",
        "PAUSED",
        "COMPLETE",
        "EXECUTOR_ERROR",
        "SYSTEM_ERROR",
        "CANCELED",
        "CANCELING",
        "PREEMPTED",
    ];
    let counts = body["system_state_counts"]
        .as_object()
        .expect("counts object");
    assert!(counts["COMPLETE"].as_i64().unwrap_or(0) >= 1, "{counts:?}");
    assert!(
        counts["EXECUTOR_ERROR"].as_i64().unwrap_or(0) >= 1,
        "{counts:?}"
    );
    for key in counts.keys() {
        assert!(legal.contains(&key.as_str()), "illegal state key {key}");
    }

    // The self-description must stay honest: all eight OPERATIONS are
    // implemented, and the claim is scoped to operations — no conformance
    // suite exists, so "GA4GH-compliant" is never claimed.
    assert_eq!(body["tags"]["wes_implementation"], "8-of-8-operations");
    assert_eq!(body["tags"]["task_operations"], "implemented");
    assert_eq!(body["tags"]["conformance"], "no-official-suite");
    let description = body["description"].as_str().expect("description");
    assert!(description.contains("eight"), "{description}");
    assert!(
        !description.to_ascii_lowercase().contains("compliant"),
        "the description must not claim conformance: {description}"
    );
}

// ------------------------------------------------------------- submission

#[tokio::test]
async fn run_workflow_executes_through_the_normal_scheduler() {
    common::ensure_db().await;
    let app = app();

    let (status, body) = post_run(&app, "wes-scheduler-e2e", Vec::new()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["run_id"].as_str().expect("run_id").to_string();

    // The spawned CLI pipeline ran in the run's own workdir: the stub's
    // marker proves a process was dispatched and the wrapper recorded its
    // exit.
    let workdir: String = sqlx::query_scalar("SELECT workdir FROM runs WHERE id = ?")
        .bind(&run_id)
        .fetch_one(pool())
        .await
        .expect("row exists");
    let marker = Path::new(&workdir).join(".wes-spawn-happened");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !marker.exists() && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(marker.exists(), "the spawned CLI never executed: {workdir}");

    // Poll GetRunStatus to a terminal state; every observed state must be
    // one of the eleven legal spec values.
    let legal = [
        "UNKNOWN",
        "QUEUED",
        "INITIALIZING",
        "RUNNING",
        "PAUSED",
        "COMPLETE",
        "EXECUTOR_ERROR",
        "SYSTEM_ERROR",
        "CANCELED",
        "CANCELING",
        "PREEMPTED",
    ];
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let final_state;
    loop {
        let (status, body) = get(&app, &format!("/ga4gh/wes/v1/runs/{run_id}/status")).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let state = body["state"].as_str().expect("state").to_string();
        assert!(legal.contains(&state.as_str()), "illegal WES state {state}");
        assert_eq!(body.as_object().unwrap().len(), 2, "{body}");
        if matches!(state.as_str(), "COMPLETE" | "EXECUTOR_ERROR" | "CANCELED") {
            final_state = state;
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "run {run_id} never reached a terminal state"
        );
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    assert_eq!(final_state, "COMPLETE", "the stub exits 0");

    // GetRunLog over the completed run: COMPLETE carries exit 0 and echoes
    // the request.
    let (status, body) = get(&app, &format!("/ga4gh/wes/v1/runs/{run_id}")).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "COMPLETE");
    assert_eq!(body["run_log"]["exit_code"], 0);
    assert_eq!(body["request"]["workflow_url"], "workflow.oxoflow");
    assert_eq!(body["request"]["workflow_type"], "OXO-FLOW");
    assert_eq!(body["request"]["workflow_type_version"], "1");
}

#[tokio::test]
async fn run_workflow_maps_params_to_config_overrides_and_stages_attachments() {
    common::ensure_db().await;
    let app = app();

    let (status, body) = post_run(
        &app,
        "wes-params-mapping",
        vec![
            field(
                "workflow_params",
                r#"{"min_quality": 30, "mode": "fast", "trim": true}"#,
            ),
            attachment("envs/pixi.toml", "[env]\n# staged include\n"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["run_id"].as_str().expect("run_id").to_string();

    // The row's overrides are the params projection, and the staged workdir
    // carries the primary document AND the include attachment beside it.
    let (overrides, workdir): (String, String) =
        sqlx::query_as("SELECT config_overrides, workdir FROM runs WHERE id = ?")
            .bind(&run_id)
            .fetch_one(pool())
            .await
            .expect("row exists");
    let parsed: Vec<String> = serde_json::from_str(&overrides).expect("overrides json");
    assert_eq!(
        parsed,
        ["min_quality=30", "mode=fast", "trim=true"],
        "scalar JSON values stringify exactly as the engine override parser expects"
    );
    assert!(Path::new(&workdir).join("workflow.oxoflow").exists());
    assert!(
        Path::new(&workdir).join("envs/pixi.toml").exists(),
        "the include attachment must land beside the workflow"
    );

    // The GetRunLog request echo re-projects the overrides as a params
    // object.
    let (_, body) = get(&app, &format!("/ga4gh/wes/v1/runs/{run_id}")).await;
    assert_eq!(body["request"]["workflow_params"]["min_quality"], "30");
    assert_eq!(body["request"]["workflow_params"]["mode"], "fast");
}

#[tokio::test]
async fn cwl_wdl_and_foreign_types_are_refused_with_the_import_policy_named() {
    common::ensure_db().await;
    let app = app();

    for language in ["CWL", "WDL", "nextflow"] {
        let parts = vec![
            field("workflow_type", language),
            field("workflow_type_version", "1"),
            field("workflow_url", "workflow.oxoflow"),
            field("workflow_params", "{}"),
            attachment("workflow.oxoflow", &workflow("wes-refused")),
        ];
        let (status, body) = send(
            &app,
            "POST",
            "/ga4gh/wes/v1/runs",
            Some(BOUNDARY_HEADER),
            multipart_body(&parts),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{language}: {body}");
        assert_eq!(body["code"], "UNSUPPORTED_WORKFLOW_TYPE", "{body}");
        assert!(
            body["suggestion"]
                .as_str()
                .unwrap_or_default()
                .contains("not imported"),
            "the refusal must name the no-import policy: {body}"
        );
    }

    // A missing workflow_type answers its own code, not the refusal.
    let parts = vec![
        field("workflow_type_version", "1"),
        field("workflow_url", "workflow.oxoflow"),
        field("workflow_params", "{}"),
    ];
    let (status, body) = send(
        &app,
        "POST",
        "/ga4gh/wes/v1/runs",
        Some(BOUNDARY_HEADER),
        multipart_body(&parts),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "MISSING_WORKFLOW_TYPE", "{body}");
}

#[tokio::test]
async fn submission_reuses_the_hardened_include_path_and_request_gates() {
    common::ensure_db().await;
    let app = app();

    // A traversal attachment key hits create_run's canonicalization gate —
    // the SAME structured error the SPA surface answers.
    let (status, body) = post_run(
        &app,
        "wes-evil-include",
        vec![attachment("../escape.toml", "[env]\n")],
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_INCLUDE_PATH", "{body}");

    // External workflow URLs are refused without a fetch.
    let parts = vec![
        field("workflow_type", "OXO-FLOW"),
        field("workflow_type_version", "1"),
        field("workflow_url", "https://example.com/wf.oxoflow"),
        field("workflow_params", "{}"),
    ];
    let (status, body) = send(
        &app,
        "POST",
        "/ga4gh/wes/v1/runs",
        Some(BOUNDARY_HEADER),
        multipart_body(&parts),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "UNSUPPORTED_WORKFLOW_URL", "{body}");

    // workflow_url must name an attachment; the error lists what exists.
    let parts = vec![
        field("workflow_type", "OXO-FLOW"),
        field("workflow_type_version", "1"),
        field("workflow_url", "missing.oxoflow"),
        field("workflow_params", "{}"),
        attachment("workflow.oxoflow", &workflow("wes-unresolved")),
    ];
    let (status, body) = send(
        &app,
        "POST",
        "/ga4gh/wes/v1/runs",
        Some(BOUNDARY_HEADER),
        multipart_body(&parts),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "WORKFLOW_URL_UNRESOLVED", "{body}");
    assert!(
        body["suggestion"]
            .as_str()
            .unwrap_or_default()
            .contains("workflow.oxoflow"),
        "{body}"
    );

    // Non-scalar workflow params are refused, never flattened.
    let parts = vec![
        field("workflow_type", "OXO-FLOW"),
        field("workflow_type_version", "1"),
        field("workflow_url", "workflow.oxoflow"),
        field("workflow_params", r#"{"nest": {"a": 1}}"#),
        attachment("workflow.oxoflow", &workflow("wes-nested")),
    ];
    let (status, body) = send(
        &app,
        "POST",
        "/ga4gh/wes/v1/runs",
        Some(BOUNDARY_HEADER),
        multipart_body(&parts),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_WORKFLOW_PARAM", "{body}");

    // workflow_params is required by this mapping.
    let parts = vec![
        field("workflow_type", "OXO-FLOW"),
        field("workflow_type_version", "1"),
        field("workflow_url", "workflow.oxoflow"),
        attachment("workflow.oxoflow", &workflow("wes-noparams")),
    ];
    let (status, body) = send(
        &app,
        "POST",
        "/ga4gh/wes/v1/runs",
        Some(BOUNDARY_HEADER),
        multipart_body(&parts),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "MISSING_WORKFLOW_PARAMS", "{body}");
}

/// Concurrent double-submission: ad-hoc WES runs always admit (each executes
/// in its own freshly allocated workdir — that isolation IS the claim
/// contract for the ad-hoc shape). The pipeline-serialized "exactly one"
/// property is the SAME `claim_run_row` helper, pinned by
/// `tests/pipeline_concurrency.rs` and `tests/admission_backend_parity.rs`;
/// what this test pins is that the WES path rides that same guarded insert
/// (rows carry per-run workdirs and quota reservations, and neither submit
/// is lost or duplicated).
#[tokio::test]
async fn concurrent_double_submit_admits_two_isolated_runs() {
    common::ensure_db().await;
    let app = app();

    let (a, b) = tokio::join!(
        post_run(&app, "wes-race-a", Vec::new()),
        post_run(&app, "wes-race-b", Vec::new())
    );
    assert_eq!(a.0, StatusCode::OK, "{:?}", a.1);
    assert_eq!(b.0, StatusCode::OK, "{:?}", b.1);
    let id_a = a.1["run_id"].as_str().expect("run_id").to_string();
    let id_b = b.1["run_id"].as_str().expect("run_id").to_string();
    assert_ne!(id_a, id_b);

    let (count, distinct_workdirs): (i64, i64) =
        sqlx::query_as("SELECT COUNT(*), COUNT(DISTINCT workdir) FROM runs WHERE id IN (?, ?)")
            .bind(&id_a)
            .bind(&id_b)
            .fetch_one(pool())
            .await
            .expect("count");
    assert_eq!(count, 2, "both submissions must land exactly once");
    assert_eq!(distinct_workdirs, 2, "each run owns its workdir");
}

// ---------------------------------------------------------------- run log

#[tokio::test]
async fn get_run_log_aggregates_the_last_failing_attempt_with_sidecar_tails() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    let full = write_sidecar_checkpoint(tmp.path(), 3 * EXCERPT_BYTES);
    seed_run(
        "wes-log-sidecar",
        "failed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    let (status, body) = get(&app(), "/ga4gh/wes/v1/runs/wes-log-sidecar").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "EXECUTOR_ERROR");

    // The aggregated streams resolve through the OPT-02 gated sidecar
    // reader: the EXACT recorded full tail ships.
    assert_eq!(
        body["run_log"]["stderr"],
        Value::String(full),
        "the full sidecar tail, never the excerpt"
    );
    assert_eq!(
        body["run_log"]["stdout"],
        Value::String(excerpt("stdout inline excerpt"))
    );
    assert_eq!(body["run_log"]["exit_code"], 1);
    assert_eq!(body["run_log"]["name"], "wes-fixture");
    assert_eq!(
        body["run_log"]["cmd"],
        Value::Array(vec![Value::String("align qc.txt > aligned.bam".into())])
    );
    assert!(body.get("run_log").unwrap().get("system_logs").is_none());
    assert_eq!(body["run_log"]["start_time"], "2026-01-01T00:00:00Z");
    assert_eq!(body["run_log"]["end_time"], "2026-01-01T00:10:00Z");
}

#[tokio::test]
async fn get_run_log_degrades_an_untrusted_sidecar_with_a_system_log_note() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(tmp.path(), 3 * EXCERPT_BYTES);
    // Truncate the sidecar behind the checkpoint's back: length mismatch.
    let rel = rule_logs::sidecar_rel_path(FAILED_RULE, SidecarStream::Stderr);
    let path = tmp.path().join(&rel);
    let content = std::fs::read(&path).unwrap();
    std::fs::write(&path, &content[..content.len() - 16]).unwrap();
    seed_run(
        "wes-log-trunc",
        "failed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    let (status, body) = get(&app(), "/ga4gh/wes/v1/runs/wes-log-trunc").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Degradation is explicit: excerpt text + system_logs note — never an
    // empty success.
    assert_eq!(
        body["run_log"]["stderr"],
        Value::String(excerpt("stderr inline excerpt"))
    );
    let notes = body["run_log"]["system_logs"]
        .as_array()
        .expect("system_logs");
    assert_eq!(notes.len(), 1);
    assert!(notes[0].as_str().unwrap().contains("could not be read"));
    assert!(notes[0].as_str().unwrap().contains(FAILED_RULE));
    // stdout had no sidecar: clean inline, no note.
    assert_eq!(
        body["run_log"]["stdout"],
        Value::String(excerpt("stdout inline excerpt"))
    );
}

#[tokio::test]
async fn get_run_log_completed_run_selects_the_latest_attempt_and_exit_zero() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    let mut ck = CheckpointState::new();
    ck.workdir = Some(tmp.path().to_string_lossy().to_string());
    for (instance, finished) in [("qc_S1", 100i64), ("align_S1", 200), ("call_S1", 300)] {
        ck.completed_rules.insert(instance.to_string());
        ck.rule_runs.insert(
            instance.to_string(),
            RuleRunRecord {
                exit_code: Some(0),
                status: Some("success".to_string()),
                stdout_tail: Some(format!("{instance} output\n")),
                finished_at: chrono::DateTime::from_timestamp(finished, 0),
                ..RuleRunRecord::default()
            },
        );
    }
    ck.save_to_file(&CheckpointState::default_path(tmp.path()))
        .unwrap();
    seed_run(
        "wes-log-done",
        "completed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    let (status, body) = get(&app(), "/ga4gh/wes/v1/runs/wes-log-done").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "COMPLETE");
    assert_eq!(body["run_log"]["exit_code"], 0);
    assert_eq!(
        body["run_log"]["stdout"],
        Value::String("call_S1 output\n".to_string()),
        "the latest finished attempt is the run's output"
    );
}

#[tokio::test]
async fn get_run_log_falls_back_to_the_wrapper_exit_record_for_kill_before_record() {
    common::ensure_db().await;
    // A failed run whose workdir has NO checkpoint: the wrapper's .exit-code
    // record (mtime after started_at) is the only exit evidence.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join(".exit-code"), "3").unwrap();
    let started = (chrono::Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
    seed_run("wes-log-nockpt", "failed", Some(tmp.path()), Some(&started)).await;

    let (status, body) = get(&app(), "/ga4gh/wes/v1/runs/wes-log-nockpt").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "EXECUTOR_ERROR");
    assert_eq!(body["run_log"]["exit_code"], 3);
    assert!(body["run_log"].get("stdout").is_none());
    assert!(body["run_log"].get("stderr").is_none());
}

#[tokio::test]
async fn get_run_log_carries_no_exit_for_a_run_the_wrapper_never_recorded() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    seed_run("wes-log-noexit", "failed", Some(tmp.path()), None).await;

    let (status, body) = get(&app(), "/ga4gh/wes/v1/runs/wes-log-noexit").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "EXECUTOR_ERROR");
    // A queued row never ran: no attribution from a planted file, no exit.
    assert!(body["run_log"].get("exit_code").is_none());
}

#[tokio::test]
async fn get_run_log_missing_workdir_and_unknown_run() {
    common::ensure_db().await;
    seed_run("wes-log-nowd", "queued", None, None).await;

    let (status, body) = get(&app(), "/ga4gh/wes/v1/runs/wes-log-nowd").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "QUEUED");
    assert!(body["run_log"].get("stdout").is_none());
    assert_eq!(body["run_log"]["name"], "wes-fixture");
    // The task-list operation is applicable even before a checkpoint exists.
    assert_task_logs_url(&body, "wes-log-nowd");
    assert!(body.get("outputs").is_none(), "{body}");

    let (status, body) = get(&app(), "/ga4gh/wes/v1/runs/does-not-exist").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "NOT_FOUND", "{body}");
}

/// MINOR-3 (review): the missing-vs-corrupt checkpoint distinction carries
/// over to the WES surface — a MISSING checkpoint is a 200 with no stream
/// evidence (a run that never started), while an EXISTING but untrustworthy
/// checkpoint (garbage bytes, a FIFO, an oversized file) is the structured
/// `INVALID_CHECKPOINT` 400 on BOTH read operations, the same verdict every
/// sibling `/api/runs` endpoint gives.
#[tokio::test]
async fn corrupt_checkpoint_is_a_structured_400_on_both_wes_reads() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    let ckpt_dir = tmp.path().join(".oxo-flow");
    std::fs::create_dir_all(&ckpt_dir).unwrap();
    std::fs::write(ckpt_dir.join("checkpoint.json"), b"\x00\x01not-json-at-all").unwrap();
    seed_run(
        "wes-log-corrupt",
        "failed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    for uri in [
        "/ga4gh/wes/v1/runs/wes-log-corrupt",
        "/ga4gh/wes/v1/runs/wes-log-corrupt/status",
    ] {
        let (status, body) = get(&app(), uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {body}");
        assert_eq!(body["code"], "INVALID_CHECKPOINT", "{uri}: {body}");
    }
}

// ---------------------------------------------------------------- status

#[tokio::test]
async fn get_run_status_is_exactly_run_id_and_state() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(tmp.path(), EXCERPT_BYTES);
    seed_run(
        "wes-status-shape",
        "failed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    let (status, body) = get(&app(), "/ga4gh/wes/v1/runs/wes-status-shape/status").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys.len(), 2, "{body}");
    assert!(
        keys.contains(&"run_id") && keys.contains(&"state"),
        "{body}"
    );
    assert_eq!(body["state"], "EXECUTOR_ERROR");
}

// ------------------------------------------------------------- list runs

#[tokio::test]
async fn list_runs_maps_page_size_and_page_token_onto_the_cursor() {
    common::ensure_db().await;
    let app = app();
    for (i, status) in ["completed", "failed", "queued", "running", "cancelled"]
        .iter()
        .enumerate()
    {
        sqlx::query(
            "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
             workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) \
             VALUES (?, 'default', NULL, ?, 'wes-list', ?, 'fixture', NULL, NULL, NULL, NULL, ?)",
        )
        .bind(format!("wes-list-{i}"))
        .bind(SNAPSHOT)
        .bind(status)
        .bind(format!("2030-01-0{}T00:00:00Z", i + 1))
        .execute(pool())
        .await
        .expect("seed");
    }

    let legal = [
        "UNKNOWN",
        "QUEUED",
        "INITIALIZING",
        "RUNNING",
        "PAUSED",
        "COMPLETE",
        "EXECUTOR_ERROR",
        "SYSTEM_ERROR",
        "CANCELED",
        "CANCELING",
        "PREEMPTED",
    ];

    // Page 1.
    let (status, page1) = get(&app, "/ga4gh/wes/v1/runs?page_size=2").await;
    assert_eq!(status, StatusCode::OK, "{page1}");
    let runs = page1["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 2, "{page1}");
    // Other tests in this binary share the DB and create their own rows
    // concurrently, so the total is directional; the fixture rows carry
    // far-future timestamps (2030) and therefore sort FIRST in the
    // created_at DESC scan.
    assert!(page1["total_runs"].as_i64().expect("total") >= 5, "{page1}");
    for run in runs {
        assert!(legal.contains(&run["state"].as_str().unwrap()), "{run}");
        assert!(run["run_id"].is_string());
        // RunSummary shape: tags is present (empty) and the start/end times
        // of these fixtures are absent.
        assert!(run.get("tags").is_some(), "{run}");
    }
    assert_eq!(
        runs[0]["run_id"], "wes-list-4",
        "created_at DESC puts the newest fixture first"
    );
    assert_eq!(runs[1]["run_id"], "wes-list-3", "{page1}");
    let token1 = page1["next_page_token"]
        .as_str()
        .expect("token")
        .to_string();
    assert!(!token1.is_empty(), "more pages must remain");

    // Page 2 — the token passes back verbatim.
    let (status, page2) = get(
        &app,
        &format!("/ga4gh/wes/v1/runs?page_size=2&page_token={token1}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page2}");
    let runs2: Vec<String> = page2["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["run_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(runs2[0], "wes-list-2", "{page2}");
    assert_eq!(runs2[1], "wes-list-1", "{page2}");
    let token2 = page2["next_page_token"]
        .as_str()
        .expect("token")
        .to_string();

    // Page 3 — the last fixture, then the walk continues into other rows.
    let (status, page3) = get(
        &app,
        &format!("/ga4gh/wes/v1/runs?page_size=2&page_token={token2}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page3}");
    let runs3: Vec<String> = page3["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["run_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(runs3[0], "wes-list-0", "{page3}");

    // All five fixtures surfaced exactly once across the walk, newest first.
    let expected = [
        "wes-list-4",
        "wes-list-3",
        "wes-list-2",
        "wes-list-1",
        "wes-list-0",
    ];
    let seen: Vec<String> = [
        runs.as_slice(),
        page2["runs"].as_array().unwrap().as_slice(),
        page3["runs"].as_array().unwrap().as_slice(),
    ]
    .iter()
    .flat_map(|r| {
        r.iter()
            .map(|x| x["run_id"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    })
    .collect();
    for id in expected {
        assert!(seen.contains(&id.to_string()), "{id} missing: {seen:?}");
    }
    let mut seen_sorted = seen
        .iter()
        .filter(|id| id.starts_with("wes-list-"))
        .cloned()
        .collect::<Vec<_>>();
    seen_sorted.sort();
    seen_sorted.dedup();
    assert_eq!(
        seen_sorted.len(),
        expected.len(),
        "each fixture surfaced exactly once: {seen_sorted:?}"
    );

    // An oversized page_size clamps (to 500, not 9999); an empty token
    // starts from the top, so every fixture is on that single page (test
    // databases hold far fewer than 500 rows).
    let (status, page) = get(&app, "/ga4gh/wes/v1/runs?page_size=9999&page_token=").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let big: Vec<String> = page["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["run_id"].as_str().unwrap().to_string())
        .collect();
    assert!(big.len() >= 5, "{big:?}");
    for id in expected {
        assert!(
            big.contains(&id.to_string()),
            "{id} missing from the clamped page"
        );
    }
}

// ----------------------------------------------------------------- tasks

/// `ListTasks` pagination: stable ascending task-id order, the opaque token
/// walking every task exactly once, and the documented page-size clamp.
#[tokio::test]
async fn list_tasks_paginates_in_stable_task_id_order() {
    common::ensure_db().await;
    let app = app();
    let tmp = tempfile::tempdir().unwrap();
    write_task_checkpoint(tmp.path());
    seed_run(
        "wes-tasks-page",
        "running",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    // Page 1: the first two instances in ascending key order.
    let (status, page1) = get(&app, "/ga4gh/wes/v1/runs/wes-tasks-page/tasks?page_size=2").await;
    assert_eq!(status, StatusCode::OK, "{page1}");
    assert_eq!(task_ids(&page1), ["alpha_S1", "beta_S1"]);
    assert_eq!(task_states(&page1), ["COMPLETE", "EXECUTOR_ERROR"]);
    let token1 = page1["next_page_token"]
        .as_str()
        .expect("token")
        .to_string();
    assert!(!token1.is_empty(), "more pages must remain: {page1}");

    // Page 2: the token passes back verbatim; the same token always answers
    // the same page (stability across calls).
    let uri2 = format!("/ga4gh/wes/v1/runs/wes-tasks-page/tasks?page_size=2&page_token={token1}");
    let (status, page2) = get(&app, &uri2).await;
    assert_eq!(status, StatusCode::OK, "{page2}");
    assert_eq!(task_ids(&page2), ["delta_S1", "epsilon_S1"]);
    // Abort collateral is NOT a success: the rule was killed by the run's
    // fail-fast abort, so it reports SYSTEM_ERROR. A `when`-gated rule
    // never executed and reports UNKNOWN (WES has no SKIPPED value).
    assert_eq!(task_states(&page2), ["SYSTEM_ERROR", "UNKNOWN"]);
    let token2 = page2["next_page_token"]
        .as_str()
        .expect("token")
        .to_string();
    let (_, page2_again) = get(&app, &uri2).await;
    assert_eq!(page2, page2_again, "pagination must be stable across calls");

    // Page 3: the live rule, then the walk terminates with an empty token.
    let (status, page3) = get(
        &app,
        &format!("/ga4gh/wes/v1/runs/wes-tasks-page/tasks?page_size=2&page_token={token2}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{page3}");
    assert_eq!(task_ids(&page3), ["live_S1"]);
    assert_eq!(task_states(&page3), ["RUNNING"]);
    assert_eq!(
        page3["next_page_token"], "",
        "the last page terminates the walk: {page3}"
    );

    // The spec's TaskListResponse field is `task_logs`, never `tasks`.
    assert!(page1.get("task_logs").is_some(), "{page1}");
    assert!(page1.get("tasks").is_none(), "{page1}");

    // An oversized page size is capped (returning fewer is allowed) and
    // returns the whole small fixture in one page.
    let (status, all) = get(
        &app,
        "/ga4gh/wes/v1/runs/wes-tasks-page/tasks?page_size=9999",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{all}");
    assert_eq!(
        task_ids(&all),
        ["alpha_S1", "beta_S1", "delta_S1", "epsilon_S1", "live_S1"]
    );
    assert_eq!(all["next_page_token"], "", "{all}");
}

/// D3: a zero or negative `page_size` cannot make progress (the spec forbids
/// returning more than `page_size`) and is a structured 400, not a clamped
/// one-item page. A non-numeric value stays the query extractor's 400.
#[tokio::test]
async fn list_tasks_rejects_page_sizes_that_cannot_make_progress() {
    common::ensure_db().await;
    let app = app();
    let tmp = tempfile::tempdir().unwrap();
    write_task_checkpoint(tmp.path());
    seed_run(
        "wes-tasks-pagesize",
        "running",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    for bad in ["0", "-1", "-500"] {
        let (status, body) = get(
            &app,
            &format!("/ga4gh/wes/v1/runs/wes-tasks-pagesize/tasks?page_size={bad}"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        assert_eq!(body["code"], "INVALID_PAGE_SIZE", "{bad}: {body}");
        assert!(body["suggestion"].is_string(), "{bad}: {body}");
    }

    // Non-numeric: the shared query extractor's structured 400.
    let (status, body) = get(
        &app,
        "/ga4gh/wes/v1/runs/wes-tasks-pagesize/tasks?page_size=lots",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_QUERY", "{body}");
}

/// A malformed token is a structured 400 (never a silent first-page reset);
/// a well-formed token from outside the set is simply past the end.
#[tokio::test]
async fn list_tasks_rejects_malformed_page_tokens() {
    common::ensure_db().await;
    let app = app();
    let tmp = tempfile::tempdir().unwrap();
    write_task_checkpoint(tmp.path());
    seed_run(
        "wes-tasks-token",
        "running",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    for bad in ["garbage", "t1:zz", "t1:", "t2:61", "t1:ff"] {
        let (status, body) = get(
            &app,
            &format!("/ga4gh/wes/v1/runs/wes-tasks-token/tasks?page_token={bad}"),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
        assert_eq!(body["code"], "INVALID_PAGE_TOKEN", "{bad}: {body}");
        assert!(
            body["suggestion"].is_string(),
            "the structured envelope carries a suggestion: {body}"
        );
    }

    // Well-formed but unknown cursor: an empty page, not a reset/repeat.
    let (status, body) = get(
        &app,
        "/ga4gh/wes/v1/runs/wes-tasks-token/tasks?page_token=t1:7a7a7a",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(task_ids(&body).is_empty(), "{body}");
    assert_eq!(body["next_page_token"], "", "{body}");

    // A run that never started has no tasks — an honest empty page.
    seed_run("wes-tasks-nowd", "queued", None, None).await;
    let (status, body) = get(&app, "/ga4gh/wes/v1/runs/wes-tasks-nowd/tasks").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(task_ids(&body).is_empty(), "{body}");
    assert_eq!(body["next_page_token"], "", "{body}");
}

/// D1 regression: fail-fast abort collateral must never be reported as
/// COMPLETE. Exact reviewer shape — run row failed, `beta_S1` failed, and
/// `gamma_S1` carries the CLI's cancelled record with the abort
/// `skip_reason` but is in none of the completed/failed/when sets.
#[tokio::test]
async fn abort_collateral_tasks_are_not_reported_complete() {
    common::ensure_db().await;
    let app = app();
    let tmp = tempfile::tempdir().unwrap();
    let reason = "run aborted before this rule finished — required rule 'beta_S1' failed";

    let mut ck = CheckpointState::new();
    ck.workdir = Some(tmp.path().to_string_lossy().to_string());
    ck.failed_rules.insert("beta_S1".into());
    ck.rule_runs.insert(
        "beta_S1".into(),
        RuleRunRecord {
            status: Some("failed".into()),
            exit_code: Some(1),
            ..RuleRunRecord::default()
        },
    );
    ck.rule_runs.insert(
        "gamma_S1".into(),
        RuleRunRecord {
            status: Some("cancelled".into()),
            exit_code: None,
            skip_reason: Some(reason.into()),
            ..RuleRunRecord::default()
        },
    );
    ck.save_to_file(&CheckpointState::default_path(tmp.path()))
        .unwrap();
    seed_run(
        "wes-abort-collateral",
        "failed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    // ListTasks: the collateral task is SYSTEM_ERROR, not COMPLETE, and the
    // note carries the engine's recorded reason verbatim.
    let (status, page) = get(&app, "/ga4gh/wes/v1/runs/wes-abort-collateral/tasks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let gamma = page["task_logs"]
        .as_array()
        .expect("task_logs")
        .iter()
        .find(|task| task["id"] == "gamma_S1")
        .unwrap_or_else(|| panic!("gamma_S1 must be listed: {page}"));
    assert_eq!(
        gamma["state"], "SYSTEM_ERROR",
        "abort collateral never completed: {gamma}"
    );
    let notes = gamma["system_logs"].as_array().expect("note");
    assert!(
        notes
            .iter()
            .any(|note| note.as_str().is_some_and(|text| text.contains(reason))),
        "the note must name the recorded skip reason verbatim: {gamma}"
    );

    // GetTask agrees with the list entry.
    let (status, task) = get(
        &app,
        "/ga4gh/wes/v1/runs/wes-abort-collateral/tasks/gamma_S1",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["state"], "SYSTEM_ERROR", "{task}");
    assert!(
        task["system_logs"]
            .as_array()
            .expect("note")
            .iter()
            .any(|note| note.as_str().is_some_and(|text| text.contains(reason))),
        "{task}"
    );

    // The genuinely failed rule stays EXECUTOR_ERROR.
    let (_, task) = get(
        &app,
        "/ga4gh/wes/v1/runs/wes-abort-collateral/tasks/beta_S1",
    )
    .await;
    assert_eq!(task["state"], "EXECUTOR_ERROR", "{task}");
}

/// D2 regression: a resumed rule is in the in-flight set while its PREVIOUS
/// invocation's record survives. Presenting that record's logs/exit code as
/// the current attempt is false — state stays RUNNING and the stale
/// evidence is suppressed with an explicit note.
#[tokio::test]
async fn resumed_running_task_hides_the_preserved_attempt_evidence() {
    common::ensure_db().await;
    let app = app();
    let tmp = tempfile::tempdir().unwrap();

    let mut ck = CheckpointState::new();
    ck.workdir = Some(tmp.path().to_string_lossy().to_string());
    ck.running.insert("align_S1".into());
    ck.skipped_attempts.insert(
        "align_S1".into(),
        "preserved from an earlier invocation — not executed in this run".into(),
    );
    ck.rule_runs.insert(
        "align_S1".into(),
        RuleRunRecord {
            status: Some("failed".into()),
            exit_code: Some(7),
            command: Some("OLD ATTEMPT command".into()),
            started_at: chrono::DateTime::from_timestamp(10, 0),
            finished_at: chrono::DateTime::from_timestamp(20, 0),
            stderr_tail: Some("OLD ATTEMPT stderr".into()),
            stdout_tail: Some("OLD ATTEMPT stdout".into()),
            ..RuleRunRecord::default()
        },
    );
    ck.save_to_file(&CheckpointState::default_path(tmp.path()))
        .unwrap();
    seed_run(
        "wes-resumed-live",
        "running",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    // ListTasks reports RUNNING with the preserved evidence suppressed.
    let (status, page) = get(&app, "/ga4gh/wes/v1/runs/wes-resumed-live/tasks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let task = page["task_logs"]
        .as_array()
        .expect("task_logs")
        .iter()
        .find(|task| task["id"] == "align_S1")
        .unwrap_or_else(|| panic!("align_S1 must be listed: {page}"));
    assert_eq!(task["state"], "RUNNING", "{task}");
    for stale in [
        "cmd",
        "stdout",
        "stderr",
        "exit_code",
        "start_time",
        "end_time",
    ] {
        assert!(
            task.get(stale).is_none(),
            "preserved {stale} must not be rendered as the current attempt: {task}"
        );
    }
    let notes = task["system_logs"].as_array().expect("note");
    assert!(
        notes.iter().any(|note| note
            .as_str()
            .is_some_and(|text| text.contains("predates the current invocation"))),
        "{task}"
    );

    // GetTask agrees.
    let (status, task) = get(&app, "/ga4gh/wes/v1/runs/wes-resumed-live/tasks/align_S1").await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["state"], "RUNNING", "{task}");
    assert!(task.get("stderr").is_none(), "{task}");
    assert!(task.get("exit_code").is_none(), "{task}");
}

/// D2 residual: the checkpoint's in-flight set goes stale when the row is
/// PAUSED (process stopped, checkpoint untouched) or TERMINAL (lease reaper
/// finalized the row after a crash). Suppression must be gated on actual
/// liveness: these rows render the last recorded attempt with its exit
/// code, stderr, command, and timings, an honest state, and no "executing
/// now" claim.
#[tokio::test]
async fn stale_in_flight_records_on_paused_and_terminal_rows_render_recorded_attempts() {
    common::ensure_db().await;
    let app = app();

    for (run_id, row_status) in [
        ("wes-stale-paused", "paused"),
        ("wes-stale-terminal", "failed"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mut ck = CheckpointState::new();
        ck.workdir = Some(tmp.path().to_string_lossy().to_string());
        ck.running.insert("re_S1".into());
        ck.skipped_attempts.insert(
            "re_S1".into(),
            "preserved from an earlier invocation — not executed in this run".into(),
        );
        ck.rule_runs.insert(
            "re_S1".into(),
            RuleRunRecord {
                status: Some("failed".into()),
                exit_code: Some(4),
                command: Some("OLD ATTEMPT command".into()),
                started_at: chrono::DateTime::from_timestamp(10, 0),
                finished_at: chrono::DateTime::from_timestamp(20, 0),
                stderr_tail: Some("PREVIOUS-ATTEMPT-EVIDENCE".into()),
                ..RuleRunRecord::default()
            },
        );
        ck.save_to_file(&CheckpointState::default_path(tmp.path()))
            .unwrap();
        seed_run(
            run_id,
            row_status,
            Some(tmp.path()),
            Some("2026-01-01T00:00:00Z"),
        )
        .await;

        let assert_recorded = |task: &Value, row_status: &str| {
            assert_ne!(
                task["state"], "RUNNING",
                "a {row_status} row must not present the task as executing: {task}"
            );
            assert_eq!(
                task["state"], "EXECUTOR_ERROR",
                "the recorded failed attempt is the honest state: {task}"
            );
            assert_eq!(task["exit_code"], 4, "{task}");
            assert_eq!(
                task["stderr"],
                Value::String("PREVIOUS-ATTEMPT-EVIDENCE".into()),
                "{task}"
            );
            assert_eq!(
                task["cmd"],
                Value::Array(vec![Value::String("OLD ATTEMPT command".into())]),
                "{task}"
            );
            assert!(task["start_time"].is_string(), "{task}");
            assert!(task["end_time"].is_string(), "{task}");
            let notes: String = task["system_logs"]
                .as_array()
                .expect("neutral note")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                notes.contains("predates the current invocation"),
                "{row_status}: {notes}"
            );
            assert!(
                !notes.contains("executing now") && !notes.contains("is executing"),
                "a {row_status} row must not claim execution: {notes}"
            );
        };

        // ListTasks renders the recorded attempt.
        let (status, page) = get(&app, &format!("/ga4gh/wes/v1/runs/{run_id}/tasks")).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let listed = page["task_logs"]
            .as_array()
            .expect("task_logs")
            .iter()
            .find(|task| task["id"] == "re_S1")
            .unwrap_or_else(|| panic!("re_S1 must be listed: {page}"));
        assert_recorded(listed, row_status);

        // GetTask agrees with the list entry.
        let (status, task) = get(&app, &format!("/ga4gh/wes/v1/runs/{run_id}/tasks/re_S1")).await;
        assert_eq!(status, StatusCode::OK, "{task}");
        assert_recorded(&task, row_status);
    }
}

/// The provenance wording must mirror the liveness gate: a
/// `status:"running"` record is a CURRENT cluster submit placeholder written
/// by this invocation (the pass marker survives because `record_run` does
/// not clear it for Running/Pending records), not an attempt that predates
/// the invocation. A paused row must say so accurately.
#[tokio::test]
async fn current_submit_placeholder_on_paused_row_is_not_called_a_predating_attempt() {
    common::ensure_db().await;
    let app = app();

    for (run_id, row_status) in [
        ("wes-placeholder-paused", "paused"),
        ("wes-placeholder-terminal", "failed"),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mut ck = CheckpointState::new();
        ck.workdir = Some(tmp.path().to_string_lossy().to_string());
        ck.running.insert("rule_S1".into());
        ck.skipped_attempts
            .insert("rule_S1".into(), "preserved".into());
        ck.rule_runs.insert(
            "rule_S1".into(),
            RuleRunRecord {
                status: Some("running".into()),
                command: Some("CURRENT-SUBMIT cmd".into()),
                ..RuleRunRecord::default()
            },
        );
        ck.save_to_file(&CheckpointState::default_path(tmp.path()))
            .unwrap();
        seed_run(
            run_id,
            row_status,
            Some(tmp.path()),
            Some("2026-01-01T00:00:00Z"),
        )
        .await;

        let assert_placeholder = |task: &Value, row_status: &str| {
            assert_eq!(
                task["state"], "UNKNOWN",
                "a stale submit placeholder has no outcome to claim: {task}"
            );
            assert_eq!(
                task["cmd"],
                Value::Array(vec![Value::String("CURRENT-SUBMIT cmd".into())]),
                "the current placeholder's own record is rendered: {task}"
            );
            assert!(task.get("exit_code").is_none(), "{task}");
            let notes: String = task["system_logs"]
                .as_array()
                .expect("placeholder note")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                notes.contains("submit placeholder"),
                "{row_status}: {notes}"
            );
            assert!(
                !notes.contains("predates the current invocation"),
                "a current submit placeholder must not be called a predating attempt: {notes}"
            );
            assert!(
                !notes.contains("executing now") && !notes.contains("is executing"),
                "a {row_status} row must not claim execution: {notes}"
            );
        };

        let (status, page) = get(&app, &format!("/ga4gh/wes/v1/runs/{run_id}/tasks")).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        let listed = page["task_logs"]
            .as_array()
            .expect("task_logs")
            .iter()
            .find(|task| task["id"] == "rule_S1")
            .unwrap_or_else(|| panic!("rule_S1 must be listed: {page}"));
        assert_placeholder(listed, row_status);

        let (status, task) = get(&app, &format!("/ga4gh/wes/v1/runs/{run_id}/tasks/rule_S1")).await;
        assert_eq!(status, StatusCode::OK, "{task}");
        assert_placeholder(&task, row_status);
    }
}

/// `GetTask` returns one spec-shaped TaskLog (id/name required, Log fields,
/// the additive per-rule state) and the documented structured 404s.
#[tokio::test]
async fn get_task_returns_the_spec_shape_and_structured_404s() {
    common::ensure_db().await;
    let app = app();
    let tmp = tempfile::tempdir().unwrap();
    let full = write_sidecar_checkpoint(tmp.path(), 3 * EXCERPT_BYTES);
    seed_run(
        "wes-task-get",
        "failed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    // The failed attempt: full trusted sidecar tail, inline stdout, recorded
    // exit code and command, and the per-rule state.
    let (status, task) = get(
        &app,
        &format!("/ga4gh/wes/v1/runs/wes-task-get/tasks/{FAILED_RULE}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["id"], FAILED_RULE, "{task}");
    assert_eq!(
        task["name"], FAILED_RULE,
        "name is the instance key: {task}"
    );
    assert_eq!(task["state"], "EXECUTOR_ERROR", "{task}");
    assert_eq!(task["stderr"], Value::String(full), "{task}");
    assert_eq!(
        task["stdout"],
        Value::String(excerpt("stdout inline excerpt")),
        "{task}"
    );
    assert_eq!(task["exit_code"], 1, "{task}");
    assert_eq!(
        task["cmd"],
        Value::Array(vec![Value::String("align qc.txt > aligned.bam".into())]),
        "{task}"
    );
    // The fixture records finished_at only — start_time stays absent, never
    // fabricated.
    assert!(
        task.get("start_time").is_none(),
        "an unrecorded start must be absent: {task}"
    );
    assert!(task["end_time"].is_string(), "{task}");
    assert!(
        task.get("system_logs").is_none(),
        "a trusted sidecar needs no degradation note: {task}"
    );

    // The successful sibling maps to COMPLETE with its recorded exit 0.
    let (status, task) = get(
        &app,
        &format!("/ga4gh/wes/v1/runs/wes-task-get/tasks/{OK_RULE}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["state"], "COMPLETE", "{task}");
    assert_eq!(task["exit_code"], 0, "{task}");
    assert!(task.get("stdout").is_none(), "{task}");

    // Unknown task id → the house structured 404 (no existence oracle).
    let (status, body) = get(&app, "/ga4gh/wes/v1/runs/wes-task-get/tasks/no-such-task").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "TASK_NOT_FOUND", "{body}");

    // Unknown run → the run-level 404.
    let (status, body) = get(&app, "/ga4gh/wes/v1/runs/no-such-run/tasks/whatever").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "NOT_FOUND", "{body}");

    // A run without a workdir has no recorded task.
    seed_run("wes-task-nowd", "queued", None, None).await;
    let (status, body) = get(&app, "/ga4gh/wes/v1/runs/wes-task-nowd/tasks/anything").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "TASK_NOT_FOUND", "{body}");

    // An existing-but-untrustworthy checkpoint is the structured 400 the
    // sibling run reads answer.
    let corrupt = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(corrupt.path().join(".oxo-flow")).unwrap();
    std::fs::write(
        corrupt.path().join(".oxo-flow/checkpoint.json"),
        b"\x00\x01not-json-at-all",
    )
    .unwrap();
    seed_run("wes-task-corrupt", "failed", Some(corrupt.path()), None).await;
    let (status, body) = get(&app, "/ga4gh/wes/v1/runs/wes-task-corrupt/tasks/x").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_CHECKPOINT", "{body}");
}

/// The task log reuses the stage-1 gated reader: a truncated sidecar
/// degrades to the inline excerpt plus an explicit note — never a partial
/// success.
#[tokio::test]
async fn get_task_degrades_an_untrusted_sidecar_with_a_system_log_note() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(tmp.path(), 3 * EXCERPT_BYTES);
    let rel = rule_logs::sidecar_rel_path(FAILED_RULE, SidecarStream::Stderr);
    let path = tmp.path().join(&rel);
    let content = std::fs::read(&path).unwrap();
    std::fs::write(&path, &content[..content.len() - 16]).unwrap();
    seed_run(
        "wes-task-trunc",
        "failed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    let (status, task) = get(
        &app(),
        &format!("/ga4gh/wes/v1/runs/wes-task-trunc/tasks/{FAILED_RULE}"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(
        task["stderr"],
        Value::String(excerpt("stderr inline excerpt")),
        "{task}"
    );
    let notes = task["system_logs"].as_array().expect("system_logs");
    assert_eq!(notes.len(), 1, "{task}");
    assert!(
        notes[0].as_str().unwrap().contains("could not be read"),
        "{task}"
    );
    assert!(notes[0].as_str().unwrap().contains(FAILED_RULE), "{task}");
}

/// Task ids are checkpoint keys and may contain reserved characters; the
/// path extractor decodes the client's percent-encoding and the id round
/// trips verbatim.
#[tokio::test]
async fn get_task_decodes_a_percent_encoded_instance_id() {
    common::ensure_db().await;
    let app = app();
    let tmp = tempfile::tempdir().unwrap();
    let mut ck = CheckpointState::new();
    ck.workdir = Some(tmp.path().to_string_lossy().to_string());
    ck.completed_rules.insert("trim:fastq_S1".into());
    ck.rule_runs.insert(
        "trim:fastq_S1".into(),
        RuleRunRecord {
            exit_code: Some(0),
            status: Some("success".into()),
            ..RuleRunRecord::default()
        },
    );
    ck.save_to_file(&CheckpointState::default_path(tmp.path()))
        .unwrap();
    seed_run(
        "wes-task-encoded",
        "completed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    let (status, task) = get(
        &app,
        "/ga4gh/wes/v1/runs/wes-task-encoded/tasks/trim%3Afastq_S1",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{task}");
    assert_eq!(task["id"], "trim:fastq_S1", "{task}");
    assert_eq!(task["name"], "trim:fastq_S1", "{task}");
    assert_eq!(task["state"], "COMPLETE", "{task}");

    // The list operation reports the same raw id.
    let (status, page) = get(&app, "/ga4gh/wes/v1/runs/wes-task-encoded/tasks").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(task_ids(&page), ["trim:fastq_S1"]);
}

/// Stage-2 `RunLog` additions: `task_logs_url` always points at the task
/// list, and `outputs` is the recorded manifest projection — absent when the
/// checkpoint records none, with a missing hash staying absent.
#[tokio::test]
async fn run_log_points_to_task_list_and_projects_recorded_outputs() {
    common::ensure_db().await;
    let app = app();
    let tmp = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(tmp.path(), EXCERPT_BYTES);
    add_output_manifest(tmp.path());
    seed_run(
        "wes-log-stage2",
        "failed",
        Some(tmp.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;

    let (status, body) = get(&app, "/ga4gh/wes/v1/runs/wes-log-stage2").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_task_logs_url(&body, "wes-log-stage2");
    // The deprecated unbounded array is deliberately omitted; the URL is
    // the paginated contract.
    assert!(
        body.get("task_logs").is_none(),
        "task_logs is deprecated and omitted: {body}"
    );

    let entries = body["outputs"][FAILED_RULE]
        .as_array()
        .unwrap_or_else(|| panic!("recorded outputs: {body}"));
    assert_eq!(entries.len(), 2, "{body}");
    assert_eq!(entries[0]["path"], "aligned.bam", "{body}");
    assert_eq!(entries[0]["size"], 7, "{body}");
    assert_eq!(entries[0]["sha256"], "sha256:aa", "{body}");
    assert!(
        entries[1].get("sha256").is_none(),
        "an unrecorded hash must be absent: {}",
        entries[1]
    );

    // A checkpoint that records no manifests omits `outputs` entirely —
    // never `{}` claiming the workflow produced nothing.
    let plain = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(plain.path(), EXCERPT_BYTES);
    seed_run(
        "wes-log-nomanifest",
        "failed",
        Some(plain.path()),
        Some("2026-01-01T00:00:00Z"),
    )
    .await;
    let (status, body) = get(&app, "/ga4gh/wes/v1/runs/wes-log-nomanifest").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.get("outputs").is_none(),
        "no recorded manifests → no outputs key: {body}"
    );
    assert_task_logs_url(&body, "wes-log-nomanifest");
}

// ---------------------------------------------------------------- cancel

#[tokio::test]
async fn cancel_run_delegates_and_the_row_reflects_canceled() {
    common::ensure_db().await;
    let app = app();
    seed_run("wes-cancel", "queued", None, None).await;

    let (status, body) = send(
        &app,
        "POST",
        "/ga4gh/wes/v1/runs/wes-cancel/cancel",
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["run_id"], "wes-cancel", "{body}");
    assert_eq!(body.as_object().unwrap().len(), 1, "{body}");

    let row_status: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?")
        .bind("wes-cancel")
        .fetch_one(pool())
        .await
        .expect("row");
    assert_eq!(row_status, "cancelled");

    // Cancelling a terminal run is the SPA surface's structured 409.
    let (status, body) = send(
        &app,
        "POST",
        "/ga4gh/wes/v1/runs/wes-cancel/cancel",
        None,
        Vec::new(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "RUN_NOT_ACTIVE", "{body}");
}

// ------------------------------------------------------------------ auth

#[tokio::test]
async fn wes_routes_require_authentication_in_team_mode() {
    common::ensure_db().await;
    let app = server::build_router("team");

    for uri in [
        "/ga4gh/wes/v1/service-info",
        "/ga4gh/wes/v1/runs",
        "/ga4gh/wes/v1/runs/some-id",
        "/ga4gh/wes/v1/runs/some-id/status",
        "/ga4gh/wes/v1/runs/some-id/tasks",
        "/ga4gh/wes/v1/runs/some-id/tasks/some-task",
    ] {
        let (status, body) = get(&app, uri).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}: {body}");
        // The house structured envelope, not the spec's ErrorResponse.
        assert_eq!(body["code"], "AUTH_REQUIRED", "{uri}: {body}");
        assert!(
            body["message"].is_string() && body["suggestion"].is_string(),
            "{body}"
        );
    }

    // NIT-5 (review): the mutation paths too — including the multipart
    // submission itself, which the auth middleware must reject BEFORE any
    // body parsing or staging work happens.
    for (method, uri, content_type) in [
        ("POST", "/ga4gh/wes/v1/runs/x/cancel", None),
        ("POST", "/ga4gh/wes/v1/runs", Some(BOUNDARY_HEADER)),
    ] {
        let (status, body) = send(&app, method, uri, content_type, Vec::new()).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}: {body}");
        assert_eq!(body["code"], "AUTH_REQUIRED", "{method} {uri}: {body}");
    }
}
