//! OPT-08 (issue #1520): the `[workflow.metadata_schema]` metadata contract
//! is evaluated at web run admission with the SAME core evaluator the CLI
//! uses, over the SAME 18 fixtures the CLI-side truth set
//! (`tests/metadata_contract.rs`) pins.
//!
//! Parity contract proven here, per fixture:
//!
//! - `validate --json` refuses (exit != 0) with metadata findings  ⇔  web
//!   admission answers `400 RUN_ERROR` whose `detail` carries the SAME
//!   findings `(code, severity, row, column, id)` in the SAME sorted order.
//! - `validate --json` passes (warnings included)  ⇔  web admission admits
//!   the run (`200`) — warnings never refuse, like the CLI.
//! - A fixture that fails validation for a NON-metadata reason
//!   (`empty_id.oxoflow` → PARSE) refuses on both surfaces through the
//!   pre-existing parse gate, before the contract gate is reached.
//!
//! Every refused admission leaves no trace: no `runs` row (the gate sits
//! before the quota reservation, the atomic claim, and
//! `setup_run_directory`) and no `runs/<id>/` workdir. A valid sheet
//! proceeds to a NORMAL run: the spawned CLI executes in the materialized
//! workdir and records the same `metadata_digest` the CLI `validate` man-
//! aged for the same table — admission never contradicts the digest.
//!
//! An unstaged `metadata_file` cannot reach the contract gate at all: the
//! `from_file` load fails closed with `400 RUN_ERROR` naming the file
//! (pre-existing behavior, unchanged). That is the honest resolution of the
//! "cannot be resolved at admission — skip with a warning, never guess"
//! caveat: the table admission judges is always the complete one, and
//! anything else is refused explicitly, never guessed about.
//!
//! One test per binary on purpose: `OXO_FLOW_WORKSPACE` and `OXO_FLOW_BIN`
//! are process-global, and tests within a binary run on parallel threads.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use tower::ServiceExt;

mod common;

/// The 18 independently-authored fixtures of the #1368 truth set. The data
/// file each workflow references is discovered from its `metadata_file`
/// declaration (`pair_conflict.oxoflow` is fully inline and stages nothing).
const FIXTURES: &[&str] = &[
    "clean.oxoflow",
    "clean_csv.oxoflow",
    "clean_json.oxoflow",
    "custom_id.oxoflow",
    "coverage_warn.oxoflow",
    "coverage_error.oxoflow",
    "duplicate_id.oxoflow",
    "duplicate_unique.oxoflow",
    "empty_id.oxoflow",
    "enum_violation.oxoflow",
    "extra_column.oxoflow",
    "freeform_duplicate.oxoflow",
    "missing_required_column.oxoflow",
    "missing_value.oxoflow",
    "pair_conflict.oxoflow",
    "pair_coverage.oxoflow",
    "regex_violation.oxoflow",
    "type_violation.oxoflow",
];

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/metadata")
        .canonicalize()
        .expect("fixture directory exists")
}

/// Locate the workspace CLI binary (the web crate does not depend on the
/// CLI crate, so `CARGO_BIN_EXE_oxo-flow` is unset here). Requires
/// `cargo build --workspace` first (CI does this).
fn workspace_bin(name: &str) -> PathBuf {
    let target_dir = std::env::current_exe()
        .expect("cannot find current test executable path")
        .parent()
        .expect("no parent dir for test exe")
        .parent()
        .expect("no grandparent dir for test exe")
        .to_path_buf();
    for candidate in [target_dir.join(name), target_dir.join("deps").join(name)] {
        if candidate.exists() {
            return candidate;
        }
    }
    panic!(
        "could not find binary '{name}' in target directory; run `cargo build --workspace` first"
    );
}

/// This binary contains exactly one test, so mutating process-global
/// environment cannot race another thread. SAFETY: `set_var` runs before any
/// other thread can read the value.
fn set_env(key: &str, value: &str) {
    unsafe { std::env::set_var(key, value) };
}

fn read_fixture(name: &str) -> String {
    std::fs::read_to_string(fixtures_dir().join(name))
        .unwrap_or_else(|e| panic!("read fixture {name}: {e}"))
}

/// The `metadata_file` value declared by a fixture workflow (plain
/// `key = "value"` lines; the fixtures are simple TOML).
fn declared_metadata_file(workflow_text: &str) -> Option<String> {
    for line in workflow_text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("metadata_file") {
            let value = rest.trim_start().strip_prefix('=')?.trim();
            return Some(value.trim_matches('"').to_string());
        }
    }
    None
}

async fn post(app: &axum::Router, body: Value) -> (StatusCode, Value) {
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
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("POST /api/runs body is not JSON ({e}): {bytes:?}"));
    (status, value)
}

/// Total rows in `runs`. A contract refusal that leaked a row would leave a
/// ghost `queued` entry behind a 400.
async fn run_count() -> i64 {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    sqlx::query_scalar("SELECT COUNT(*) FROM runs")
        .fetch_one(pool)
        .await
        .expect("count runs")
}

/// `(code, severity, row, column, id)` for one finding.
type FindingTuple = (String, String, Option<u64>, Option<String>, Option<String>);

/// The CLI verdict: `validate --json` on the REAL fixture file.
fn cli_validate(name: &str) -> (bool, Vec<FindingTuple>, Option<String>) {
    let output = Command::new(workspace_bin("oxo-flow"))
        .args([
            "validate",
            "--json",
            fixtures_dir().join(name).to_str().unwrap(),
        ])
        .env("NO_COLOR", "1")
        .env_remove("RUST_LOG")
        .output()
        .unwrap_or_else(|e| panic!("spawn oxo-flow validate for {name}: {e}"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let document: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("validate --json {name} stdout not JSON ({e}): {stdout}"));
    let findings = document["metadata"]
        .as_array()
        .unwrap_or_else(|| panic!("validate document has no metadata array: {document}"))
        .iter()
        .map(|finding| {
            (
                finding["code"].as_str().unwrap().to_string(),
                finding["severity"].as_str().unwrap().to_string(),
                finding["row"].as_u64(),
                finding["column"].as_str().map(str::to_string),
                finding["id"].as_str().map(str::to_string),
            )
        })
        .collect::<Vec<_>>();
    let parse_error = document["errors"]
        .as_array()
        .and_then(|errors| errors.first())
        .map(|error| error["code"].as_str().unwrap_or_default().to_string());
    (output.status.success(), findings, parse_error)
}

/// Parse one `detail` line back into its finding tuple. The wire format is
/// `severity [CODE][ row N][ column 'c'][ id 'i']: message[ — hint: …]`,
/// emitted by `service::metadata_findings_detail`.
fn parse_detail_line(line: &str) -> FindingTuple {
    let (severity, rest) = line
        .split_once(" [")
        .unwrap_or_else(|| panic!("detail line has no severity prefix: {line}"));
    let (code, rest) = rest
        .split_once(']')
        .unwrap_or_else(|| panic!("detail line has no closing code bracket: {line}"));
    let mut row = None;
    let mut column = None;
    let mut id = None;
    let mut rest = rest;
    if let Some(value) = rest.strip_prefix(" row ") {
        let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
        row = Some(digits.parse::<u64>().expect("finding row digits"));
        rest = &value[digits.len()..];
    }
    if let Some(value) = rest.strip_prefix(" column '") {
        let (name, tail) = value
            .split_once('\'')
            .unwrap_or_else(|| panic!("detail line column not quoted: {line}"));
        column = Some(name.to_string());
        rest = tail;
    }
    if let Some(value) = rest.strip_prefix(" id '") {
        let (name, tail) = value
            .split_once('\'')
            .unwrap_or_else(|| panic!("detail line id not quoted: {line}"));
        id = Some(name.to_string());
        rest = tail;
    }
    assert!(
        rest.starts_with(": "),
        "detail line location section must end at ': ': {line}"
    );
    (code.to_string(), severity.to_string(), row, column, id)
}

/// The web admission verdict for one fixture: stage the workflow and its
/// `metadata_file` data through `include_files`, exactly the way a client
/// submits a cohort workflow.
async fn web_admit(app: &axum::Router, name: &str) -> (StatusCode, Value) {
    let workflow_text = read_fixture(name);
    let mut body = json!({
        "toml_content": workflow_text,
        "dry_run": true,
    });
    if let Some(data) = declared_metadata_file(&workflow_text) {
        let mut includes = serde_json::Map::new();
        includes.insert(data.clone(), Value::String(read_fixture(&data)));
        body["include_files"] = Value::Object(includes);
    }
    post(app, body).await
}

#[tokio::test]
async fn opt08_metadata_contract_admission_parity_and_fault_injection() {
    let tmp = std::env::var("CARGO_TARGET_TMPDIR")
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
    let root = std::path::PathBuf::from(tmp).join(format!("opt08-metadata-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create scratch root");
    set_env(
        "OXO_FLOW_WORKSPACE",
        root.join("workspace").to_str().unwrap(),
    );
    // Deterministic spawn target for the control run below (the workspace
    // lookup would find the same binary; the env makes it explicit).
    let cli_bin = workspace_bin("oxo-flow");
    set_env("OXO_FLOW_BIN", cli_bin.to_str().unwrap());

    common::ensure_db().await;
    oxo_flow_web::domains::execution::handlers::set_run_rate_limit_for_tests(0);
    let app = server::build_router("personal");

    let runs_root = root.join("workspace/users/default/runs");
    let runs_dir_entries = || -> usize {
        std::fs::read_dir(&runs_root)
            .map(|entries| entries.filter_map(Result::ok).count())
            .unwrap_or(0)
    };

    // ── Parity over the full fixture matrix ─────────────────────────────
    for name in FIXTURES {
        let (cli_ok, cli_findings, cli_parse_error) = cli_validate(name);
        let before = run_count().await;
        let dirs_before = runs_dir_entries();
        let (status, body) = web_admit(&app, name).await;

        if cli_ok {
            // The CLI admits (warnings included) ⇔ web admits.
            assert_eq!(
                status,
                StatusCode::OK,
                "{name}: CLI validate passed, web admission must admit: {body}"
            );
            assert_eq!(
                run_count().await,
                before + 1,
                "{name}: an admitted run must create exactly one row"
            );
            continue;
        }

        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{name}: CLI validate refused, web admission must refuse: {body}"
        );
        assert_eq!(body["code"], "RUN_ERROR", "{name}: {body}");
        assert_eq!(
            run_count().await,
            before,
            "{name}: a refused contract must leave NO run row"
        );
        assert_eq!(
            runs_dir_entries(),
            dirs_before,
            "{name}: a refused contract must leave NO run workdir under {runs_root:?}"
        );

        if cli_findings.is_empty() {
            // Non-metadata validation failure (the PARSE fixture): both
            // surfaces refuse, through the pre-existing parse gate that runs
            // BEFORE the contract gate.
            assert_eq!(
                cli_parse_error.as_deref(),
                Some("PARSE"),
                "{name}: expected a PARSE-class CLI failure: {cli_parse_error:?}"
            );
            let message = body["message"].as_str().unwrap_or_default();
            assert!(
                message.contains("resolved workflow parse failed"),
                "{name}: the parse gate must refuse before the contract gate: {body}"
            );
            continue;
        }

        // Metadata refusal: the sorted detail carries the SAME tuples, in
        // the SAME order, element for element.
        let detail = body["detail"]
            .as_str()
            .unwrap_or_else(|| panic!("{name}: refusal carries no detail: {body}"));
        let web_findings = detail.lines().map(parse_detail_line).collect::<Vec<_>>();
        assert_eq!(
            web_findings, cli_findings,
            "{name}: web admission and CLI validate must report the same sorted findings"
        );
        // The message names the contract; the suggestion names the escape
        // hatch the fixtures' declared schemas provide.
        assert!(
            body["message"]
                .as_str()
                .unwrap_or_default()
                .starts_with("metadata contract failed:"),
            "{name}: {body}"
        );
        assert!(
            body["suggestion"]
                .as_str()
                .unwrap_or_default()
                .contains("[workflow.metadata_schema]"),
            "{name}: {body}"
        );
    }

    // ── Fault injection: an invalid sheet leaves no row and no workdir ──
    // (already asserted per refused fixture above; re-run on the canonical
    // invalid sheet against a clean baseline so the invariant stands on its
    // own, not only as a side condition of the parity loop).
    let before = run_count().await;
    let dirs_before = runs_dir_entries();
    let (status, body) = web_admit(&app, "duplicate_id.oxoflow").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "RUN_ERROR", "{body}");
    assert_eq!(run_count().await, before, "no run row may survive a 400");
    assert_eq!(
        runs_dir_entries(),
        dirs_before,
        "no run workdir may be created for a refused sheet"
    );

    // ── An unstaged metadata_file never reaches the contract gate ───────
    // The honest resolution of the "cannot be resolved at admission" caveat:
    // the from_file load fails closed BEFORE any row or workdir, naming the
    // file — admission never guesses about a table it cannot read.
    let orphan = r#"
[workflow]
name = "opt08-orphan-table"
metadata_file = "nowhere.tsv"

[workflow.metadata_schema]
id_column = "sample"

[[rules]]
name = "step"
output = ["out.txt"]
shell = "touch out.txt"
"#;
    let before = run_count().await;
    let dirs_before = runs_dir_entries();
    let (status, body) = post(&app, json!({"toml_content": orphan, "dry_run": true})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let message = body["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("resolved workflow parse failed") && message.contains("metadata"),
        "the unresolvable table must be refused by the parse gate, naming the file: {body}"
    );
    assert_eq!(run_count().await, before, "no row for an unreadable table");
    assert_eq!(
        runs_dir_entries(),
        dirs_before,
        "no workdir for an unreadable table"
    );

    // ── A metadata-free workflow admits exactly as before OPT-08 ────────
    // The gate is a no-op without metadata: no new I/O (the verdict reads
    // the already-loaded config) and no new error path (empty verdict →
    // plain admission).
    let plain = r#"
[workflow]
name = "opt08-plain"

[[rules]]
name = "hello"
output = ["out.txt"]
shell = "touch out.txt"
"#;
    let (status, body) = post(&app, json!({"toml_content": plain, "dry_run": true})).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "metadata-free admission unchanged: {body}"
    );

    // ── A valid sheet proceeds to a NORMAL run ──────────────────────────
    // Not a dry run: the spawned CLI executes in the materialized workdir,
    // the staged table reaches the engine, and the recorded digest equals
    // what `validate --json` reports for the same workflow + table —
    // admission never contradicts the digest.
    let workflow_text = read_fixture("clean.oxoflow");
    let (status, body) = post(
        &app,
        json!({
            "toml_content": workflow_text,
            "include_files": {"clean.tsv": read_fixture("clean.tsv")},
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["run_id"].as_str().expect("run id").to_string();
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    let (status_row, workdir): (String, Option<String>) =
        sqlx::query_as("SELECT status, workdir FROM runs WHERE id = ?")
            .bind(&run_id)
            .fetch_one(pool)
            .await
            .expect("run row exists");
    // The spawned run task's prologue may already have marked the row
    // `running` by the time this SELECT lands (mark_run_running fires at
    // first poll) — the only stable claim at claim time is that the row
    // exists and carries a live status, not which one.
    assert!(
        status_row == "queued" || status_row == "running",
        "the admitted run is queued or already running: {status_row}"
    );
    let workdir = PathBuf::from(workdir.expect("workdir"));
    assert!(workdir.exists(), "the admitted run gets its workdir");
    assert!(
        workdir.join("clean.tsv").exists(),
        "the staged table is materialized for the spawned CLI"
    );

    // The spawned CLI must actually run the rule (fail before this test's
    // deadline, not silently).
    let out = workdir.join("out.txt");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !out.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the admitted run never produced out.txt (run {run_id})"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }

    // The recorded digest equals the CLI validate digest for the same
    // workflow + table.
    let validated = Command::new(&cli_bin)
        .args([
            "validate",
            "--json",
            fixtures_dir().join("clean.oxoflow").to_str().unwrap(),
        ])
        .env("NO_COLOR", "1")
        .env_remove("RUST_LOG")
        .output()
        .expect("validate clean fixture");
    let document: Value = serde_json::from_slice(&validated.stdout).expect("validate JSON");
    let expected_digest = document["metadata_digest"].as_str().expect("digest");
    let checkpoint_path = workdir.join(".oxo-flow/checkpoint.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let checkpoint_text = loop {
        if let Ok(text) = std::fs::read_to_string(&checkpoint_path) {
            break text;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the run never wrote its checkpoint at {checkpoint_path:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    let checkpoint: Value = serde_json::from_str(&checkpoint_text).expect("checkpoint JSON");
    assert_eq!(
        checkpoint["metadata_digest"].as_str(),
        Some(expected_digest),
        "the run records the same digest admission evaluated"
    );
}
