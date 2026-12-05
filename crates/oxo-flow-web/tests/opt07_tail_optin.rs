//! Router-level tests for the OPT-07 tail opt-in (issue #1520).
//!
//! The polled checkpoint-derived responses (`/status`, `/dag-status`,
//! `/instances`) used to ship the per-node `stdout_tail`/`stderr_tail`
//! excerpts to every poller even though no SPA component reads them there —
//! a 1000-failed-node cohort multiplied the payload for nothing. The default
//! payload now OMITS the tails; `?include=tails` opts back into the bounded
//! excerpts, and the full recorded evidence is served per node by
//! `GET /api/runs/{id}/nodes/{rule}/tail` through the OPT-02 gated sidecar
//! reader.
//!
//! All tests drive the production router (`build_router("personal")`) against
//! the shared file-backed DB harness (`common::ensure_db`).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_core::executor::CheckpointState;
use oxo_flow_core::executor::checkpoint::RuleRunRecord;
use oxo_flow_core::executor::rule_logs::{self, SidecarStream};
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
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024)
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

/// Seed a failed run pointing at `workdir`.
async fn seed_failed_run(id: &str, workdir: &std::path::Path) {
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
         workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) \
         VALUES (?, 'default', NULL, ?, 'opt07-fixture', 'failed', 'failed', NULL, ?, NULL, NULL, ?)",
    )
    .bind(id)
    .bind(SNAPSHOT)
    .bind(workdir.to_string_lossy().as_ref())
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");
}

/// A rule whose tail is asserted on. Deliberately NOT a prefix of `ok`
/// (longest-base-name aggregation would merge them).
const FAILED_RULE: &str = "align_S1";
const OK_RULE: &str = "qc_S1";

const SNAPSHOT: &str = r#"
[workflow]
name = "opt07-tails"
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

/// An inline excerpt of exactly the documented post-OPT-02 size: at most
/// `OXO_FLOW_TAIL_EXCERPT_BYTES` (2 KiB) per stream.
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
/// sidecar holding a longer (distinct) full tail.
fn write_sidecar_checkpoint(workdir: &std::path::Path, full_len: usize) -> String {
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

    let record = RuleRunRecord {
        exit_code: Some(1),
        stderr_tail: Some(excerpt("stderr inline excerpt")),
        stdout_tail: Some(excerpt("stdout inline excerpt")),
        stderr_tail_sidecar: Some(rel),
        stderr_tail_sidecar_bytes: Some(full.len() as u64),
        ..RuleRunRecord::default()
    };
    ck.rule_runs.insert(FAILED_RULE.to_string(), record);
    ck.rule_runs.insert(
        OK_RULE.to_string(),
        RuleRunRecord {
            exit_code: Some(0),
            ..RuleRunRecord::default()
        },
    );
    ck.save_to_file(&CheckpointState::default_path(workdir))
        .unwrap();
    full
}

/// A LEGACY pre-OPT-02 checkpoint: the record's inline text IS the whole
/// recorded tail; no sidecar reference exists.
fn write_legacy_inline_checkpoint(workdir: &std::path::Path) {
    let mut ck = CheckpointState::new();
    ck.workdir = Some(workdir.to_string_lossy().to_string());
    ck.failed_rules.insert(FAILED_RULE.to_string());
    ck.rule_runs.insert(
        FAILED_RULE.to_string(),
        RuleRunRecord {
            exit_code: Some(1),
            stderr_tail: Some("legacy full inline stderr tail\n".to_string()),
            stdout_tail: Some("legacy full inline stdout tail\n".to_string()),
            ..RuleRunRecord::default()
        },
    );
    ck.save_to_file(&CheckpointState::default_path(workdir))
        .unwrap();
}

fn node_field<'a>(body: &'a Value, rule: &str, field: &str) -> Option<&'a Value> {
    body["nodes"]
        .as_array()
        .expect("nodes array")
        .iter()
        .find(|n| n["rule"] == rule || n["label"] == rule || n["id"] == rule)
        .map(|n| n.get(field))
        .expect("node present")
}

/// `with_all_rules` aggregates instance statuses onto their BASE rule
/// (`align_S1` → `align`); `/status` and `/dag-status` expose base names.
fn base_node_field<'a>(body: &'a Value, base: &str, field: &str) -> Option<&'a Value> {
    node_field(body, base, field)
}

// ---------------------------------------------------------------- status

#[tokio::test]
async fn status_omits_tails_by_default_and_ships_them_on_opt_in() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(tmp.path(), 3 * EXCERPT_BYTES);
    seed_failed_run("opt07-status", tmp.path()).await;

    let (status, body) = get("/api/runs/opt07-status/status").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(base_node_field(&body, "align", "stderr_tail").is_none());
    assert!(base_node_field(&body, "align", "stdout_tail").is_none());

    let (status, body) = get("/api/runs/opt07-status/status?include=tails").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        base_node_field(&body, "align", "stderr_tail"),
        Some(&Value::String(excerpt("stderr inline excerpt"))),
        "opt-in must ship the bounded inline excerpt, never the sidecar"
    );
    assert_eq!(
        base_node_field(&body, "align", "stdout_tail"),
        Some(&Value::String(excerpt("stdout inline excerpt")))
    );
    // The successful node never carried tails.
    assert!(base_node_field(&body, "qc", "stderr_tail").is_none());
}

// ------------------------------------------------------------ dag-status

#[tokio::test]
async fn dag_status_omits_tails_by_default_and_ships_them_on_opt_in() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(tmp.path(), 3 * EXCERPT_BYTES);
    seed_failed_run("opt07-dag", tmp.path()).await;

    let (status, body) = get("/api/runs/opt07-dag/dag-status").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(base_node_field(&body, "align", "stderr_tail").is_none());

    let (status, body) = get("/api/runs/opt07-dag/dag-status?include=tails").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        base_node_field(&body, "align", "stderr_tail"),
        Some(&Value::String(excerpt("stderr inline excerpt")))
    );
}

// ------------------------------------------------------------- instances

#[tokio::test]
async fn instances_omits_tails_by_default_and_ships_them_on_opt_in() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(tmp.path(), 3 * EXCERPT_BYTES);
    seed_failed_run("opt07-instances", tmp.path()).await;

    let (status, body) = get("/api/runs/opt07-instances/instances").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = body
        .as_array()
        .expect("instances array")
        .iter()
        .find(|r| r["instance"] == FAILED_RULE)
        .expect("failed instance present");
    assert!(row.get("stderr_tail").is_none(), "{row}");

    let (status, body) = get("/api/runs/opt07-instances/instances?include=tails").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let row = body
        .as_array()
        .expect("instances array")
        .iter()
        .find(|r| r["instance"] == FAILED_RULE)
        .expect("failed instance present");
    assert_eq!(
        row["stderr_tail"],
        Value::String(excerpt("stderr inline excerpt"))
    );
}

// ----------------------------------------------------- per-node tail route

#[tokio::test]
async fn node_tail_serves_the_sidecar_full_tail() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    let full = write_sidecar_checkpoint(tmp.path(), 3 * EXCERPT_BYTES);
    seed_failed_run("opt07-tail-sidecar", tmp.path()).await;

    let (status, body) = get("/api/runs/opt07-tail-sidecar/nodes/align_S1/tail").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["rule"], FAILED_RULE);
    assert_eq!(body["stream"], "stderr");
    assert_eq!(body["source"], "sidecar", "{body}");
    assert_eq!(body["tail"], Value::String(full), "the EXACT recorded tail");
    assert!(body.get("note").is_none(), "{body}");
    // Default stream is stderr; the stdout variant names its stream.
    let (status, body) =
        get("/api/runs/opt07-tail-sidecar/nodes/align_S1/tail?stream=stdout").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["source"], "inline",
        "no stdout sidecar was recorded: {body}"
    );
    assert_eq!(
        body["tail"],
        Value::String(excerpt("stdout inline excerpt"))
    );
}

#[tokio::test]
async fn node_tail_resolves_a_colon_bearing_instance_name() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    // A rule name carrying `:` (valid in `[rules] name`) is the exact shape
    // the sidecar encoder percent-encodes (`trim%3Afastq.stderr.tail`) to
    // keep two distinct instances from colliding on one sidecar file.
    let instance = "trim:fastq";
    let mut ck = CheckpointState::new();
    ck.workdir = Some(tmp.path().to_string_lossy().to_string());
    ck.failed_rules.insert(instance.to_string());
    let rel = rule_logs::sidecar_rel_path(instance, SidecarStream::Stderr);
    let full = "colon-bearing full tail\n".to_string();
    let path = tmp.path().join(&rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &full).unwrap();
    ck.rule_runs.insert(
        instance.to_string(),
        RuleRunRecord {
            exit_code: Some(1),
            stderr_tail: Some("colon excerpt".to_string()),
            stderr_tail_sidecar: Some(rel),
            stderr_tail_sidecar_bytes: Some(full.len() as u64),
            ..RuleRunRecord::default()
        },
    );
    ck.save_to_file(&CheckpointState::default_path(tmp.path()))
        .unwrap();
    seed_failed_run("opt07-tail-colon", tmp.path()).await;

    // The client percent-encodes `:` in the URL; the handler must receive
    // the DECODED instance name (`trim:fastq`) and resolve the sidecar.
    let (status, body) = get("/api/runs/opt07-tail-colon/nodes/trim%3Afastq/tail").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["rule"], instance, "{body}");
    assert_eq!(body["source"], "sidecar", "{body}");
    assert_eq!(body["tail"], Value::String(full));
}

#[tokio::test]
async fn node_tail_serves_the_legacy_inline_full_tail() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    write_legacy_inline_checkpoint(tmp.path());
    seed_failed_run("opt07-tail-legacy", tmp.path()).await;

    let (status, body) = get("/api/runs/opt07-tail-legacy/nodes/align_S1/tail").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "inline", "{body}");
    assert_eq!(
        body["tail"],
        Value::String("legacy full inline stderr tail\n".to_string()),
        "a pre-OPT-02 record's inline text IS the full recorded tail"
    );
    assert!(body.get("note").is_none());
}

#[tokio::test]
async fn node_tail_reports_an_untrusted_sidecar_as_excerpt_with_a_note() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(tmp.path(), 3 * EXCERPT_BYTES);
    // Truncate the sidecar behind the checkpoint's back: the recorded byte
    // length no longer matches, so the read is Unknown — never an empty
    // success, never a silent partial tail.
    let rel = rule_logs::sidecar_rel_path(FAILED_RULE, SidecarStream::Stderr);
    let path = tmp.path().join(&rel);
    let content = std::fs::read(&path).unwrap();
    std::fs::write(&path, &content[..content.len() - 16]).unwrap();
    seed_failed_run("opt07-tail-trunc", tmp.path()).await;

    let (status, body) = get("/api/runs/opt07-tail-trunc/nodes/align_S1/tail").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "excerpt", "{body}");
    assert_eq!(
        body["tail"],
        Value::String(excerpt("stderr inline excerpt")),
        "degrades to the inline excerpt, never to nothing"
    );
    let note = body["note"].as_str().expect("explicit unavailable note");
    assert!(note.contains("could not be read"), "{note}");
}

#[tokio::test]
async fn node_tail_answers_not_recorded_for_a_quiet_rule() {
    common::ensure_db().await;
    let tmp = tempfile::tempdir().unwrap();
    let mut ck = CheckpointState::new();
    ck.workdir = Some(tmp.path().to_string_lossy().to_string());
    ck.failed_rules.insert(FAILED_RULE.to_string());
    ck.rule_runs.insert(
        FAILED_RULE.to_string(),
        RuleRunRecord {
            exit_code: Some(1),
            ..RuleRunRecord::default()
        },
    );
    ck.save_to_file(&CheckpointState::default_path(tmp.path()))
        .unwrap();
    seed_failed_run("opt07-tail-quiet", tmp.path()).await;

    let (status, body) = get("/api/runs/opt07-tail-quiet/nodes/align_S1/tail").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["source"], "not_recorded", "{body}");
    assert!(
        body.get("tail").is_none(),
        "no fabricated empty text: {body}"
    );
}

#[tokio::test]
async fn node_tail_error_contract() {
    common::ensure_db().await;

    // Unknown stream value.
    let tmp = tempfile::tempdir().unwrap();
    write_sidecar_checkpoint(tmp.path(), EXCERPT_BYTES);
    seed_failed_run("opt07-tail-err", tmp.path()).await;
    let (status, body) = get("/api/runs/opt07-tail-err/nodes/align_S1/tail?stream=both").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_TAIL_STREAM", "{body}");

    // A rule the checkpoint has no execution record for.
    let (status, body) = get("/api/runs/opt07-tail-err/nodes/nonexistent_rule/tail").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "NODE_NOT_FOUND", "{body}");

    // A run without a workdir.
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
         workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) \
         VALUES ('opt07-tail-nowd', 'default', NULL, ?, 'opt07-fixture', 'failed', \
         'failed', NULL, NULL, NULL, NULL, ?)",
    )
    .bind(SNAPSHOT)
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");
    let (status, body) = get("/api/runs/opt07-tail-nowd/nodes/align_S1/tail").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "NO_WORKDIR", "{body}");

    // A run whose workdir has no checkpoint.
    let empty = tempfile::tempdir().unwrap();
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
         workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) \
         VALUES ('opt07-tail-nockpt', 'default', NULL, ?, 'opt07-fixture', 'failed', \
         'failed', NULL, ?, NULL, NULL, ?)",
    )
    .bind(SNAPSHOT)
    .bind(empty.path().to_string_lossy().as_ref())
    .bind("2026-01-01T00:00:00Z")
    .execute(pool())
    .await
    .expect("seed run");
    let (status, body) = get("/api/runs/opt07-tail-nockpt/nodes/align_S1/tail").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "NO_CHECKPOINT", "{body}");
}

// ------------------------------------------------------- size bound (OPT-07)

/// The acceptance measurement: a synthetic 1000-failed-node checkpoint with
/// full 2 KiB inline excerpts on BOTH streams must serialize into a default
/// status response of at most ~2 MB; the opt-in payload is correspondingly
/// larger. Prints both sizes so the numbers survive in test output.
#[tokio::test]
async fn thousand_failed_nodes_default_status_stays_under_2mb() {
    use oxo_flow_web::domains::execution::checkpoint_status::load_node_statuses;
    use oxo_flow_web::domains::execution::types::{NodeStatusItem, RunStatus, RunStatusResponse};

    let tmp = tempfile::tempdir().unwrap();
    let mut ck = CheckpointState::new();
    ck.workdir = Some(tmp.path().to_string_lossy().to_string());
    for i in 0..1000 {
        let rule = format!("rule_{i:04}");
        ck.failed_rules.insert(rule.clone());
        ck.rule_runs.insert(
            rule,
            RuleRunRecord {
                exit_code: Some(1),
                stderr_tail: Some(excerpt("s")),
                stdout_tail: Some(excerpt("s")),
                ..RuleRunRecord::default()
            },
        );
    }
    ck.save_to_file(&CheckpointState::default_path(tmp.path()))
        .unwrap();

    let nodes: Vec<NodeStatusItem> =
        load_node_statuses(tmp.path(), "failed").expect("checkpoint loads");
    assert_eq!(nodes.len(), 1000);
    let response = RunStatusResponse {
        status: RunStatus::Failed,
        phase: "failed".to_string(),
        nodes,
        timeline: Vec::new(),
        resources: Default::default(),
    };
    let opt_in_bytes = serde_json::to_vec(&response).unwrap().len();

    let stripped = oxo_flow_web::domains::execution::checkpoint_status::strip_tails(
        &load_node_statuses(tmp.path(), "failed").unwrap(),
    );
    let default_response = RunStatusResponse {
        status: RunStatus::Failed,
        phase: "failed".to_string(),
        nodes: stripped,
        timeline: Vec::new(),
        resources: Default::default(),
    };
    let default_bytes = serde_json::to_vec(&default_response).unwrap().len();

    eprintln!(
        "OPT-07 measured: 1000 failed nodes × 2×2 KiB excerpts — default response \
         {default_bytes} bytes, ?include=tails response {opt_in_bytes} bytes"
    );
    assert!(
        default_bytes <= 2_000_000,
        "default response must stay under ~2 MB, got {default_bytes} bytes"
    );
    assert!(
        opt_in_bytes > default_bytes * 5,
        "the opt-in payload must still carry the excerpts (got {opt_in_bytes} vs default {default_bytes})"
    );
    // The serialized default must omit the keys entirely, not serialize null.
    let default_vec = serde_json::to_vec(&default_response).unwrap();
    let doc: Value = serde_json::from_slice(&default_vec).unwrap();
    for node in doc["nodes"].as_array().unwrap() {
        assert!(node.get("stderr_tail").is_none());
        assert!(node.get("stdout_tail").is_none());
    }
}

// ------------------------------------------- classification unaffected (OPT-07)

/// The boundary strip must not weaken any classification: `diagnose_run`
/// (and therefore `/diagnostics` and the AI explain surface) keys off the
/// execution log and exit codes, never the node tails — so the stripped
/// items produce the IDENTICAL diagnosis.
#[tokio::test]
async fn diagnostics_are_identical_with_tails_stripped() {
    use oxo_flow_web::domains::execution::checkpoint_status::strip_tails;
    use oxo_flow_web::domains::execution::service::diagnose_run;
    use oxo_flow_web::domains::execution::types::NodeStatusItem;

    let items = vec![NodeStatusItem {
        rule: "align_S1".to_string(),
        status: oxo_flow_web::domains::execution::types::NodeStatus::Failed,
        started_at: None,
        duration_ms: None,
        exit_code: Some(137),
        progress_pct: None,
        stderr_tail: Some(excerpt("killed by the kernel")),
        stdout_tail: None,
    }];
    let log = "slurmstepd: error: job 42 killed due to out of memory\n";
    let with_tails = diagnose_run(&items, log, &Default::default());
    let stripped = diagnose_run(&strip_tails(&items), log, &Default::default());
    assert_eq!(
        serde_json::to_value(&with_tails).unwrap(),
        serde_json::to_value(&stripped).unwrap(),
        "stripping tails at the response boundary must not change the diagnosis"
    );
}
