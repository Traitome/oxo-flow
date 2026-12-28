//! Issue #1834: `lint` evaluates the metadata contract (`META-*`) exactly
//! like `validate`, reports the findings in a dedicated `metadata` array of
//! its `--json` document, and `lint --json` writes nothing human to stderr
//! (no diagnostic blocks, no `Summary:` line).

use std::path::Path;
use std::process::Command;

fn oxo() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_oxo-flow"));
    cmd.env("NO_COLOR", "1");
    // Tracing INFO logs (e.g. "Loaded N metadata rows") also go to stderr —
    // pin the log level to errors so an empty-stderr assertion measures the
    // command's own human output, not the tracing layer.
    cmd.env("RUST_LOG", "error");
    cmd
}

struct Run {
    ok: bool,
    stdout: String,
    stderr: String,
}

fn run(dir: &Path, args: &[&str]) -> Run {
    let out = oxo().args(args).current_dir(dir).output().unwrap();
    Run {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

const BROKEN_WORKFLOW: &str = r#"
[workflow]
name = "meta-lint"
version = "1.0.0"
metadata_file = "meta.tsv"

[workflow.metadata_schema]
id_column = "sample"
required_columns = ["age", "batch"]
allow_extra_columns = false
coverage = "off"

[[workflow.metadata_schema.columns]]
name = "age"
type = "integer"

[[workflow.metadata_schema.columns]]
name = "batch"
enum = ["b1", "b2"]

[[rules]]
name = "step"
output = ["out.txt"]
shell = "touch out.txt"
"#;

const BROKEN_TABLE: &str =
    "sample\tage\tbatch\nS1\tnotanum\tb1\nS2\t30\tb2\nS3\t40\tb1\nS3\t41\tb1\n";

const CLEAN_WORKFLOW: &str = r#"
[workflow]
name = "meta-lint-clean"
version = "1.0.0"
metadata_file = "meta.tsv"

[workflow.metadata_schema]
id_column = "sample"
required_columns = ["age", "batch"]
allow_extra_columns = false
coverage = "off"

[[workflow.metadata_schema.columns]]
name = "age"
type = "integer"

[[workflow.metadata_schema.columns]]
name = "batch"
enum = ["b1", "b2"]

[[rules]]
name = "step"
output = ["out.txt"]
shell = "touch out.txt"
"#;

const CLEAN_TABLE: &str = "sample\tage\tbatch\nS1\t30\tb1\nS2\t40\tb2\n";

fn write_case(dir: &Path, workflow: &str, table: &str) -> String {
    std::fs::write(dir.join("meta.tsv"), table).unwrap();
    let wf = dir.join("m.oxoflow");
    std::fs::write(&wf, workflow).unwrap();
    wf.to_string_lossy().into_owned()
}

fn metadata_codes(doc: &serde_json::Value) -> Vec<String> {
    doc["metadata"]
        .as_array()
        .unwrap_or_else(|| panic!("document has no `metadata` array: {doc}"))
        .iter()
        .map(|f| f["code"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn lint_fails_metadata_contract_and_carries_metadata_in_json() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_case(dir.path(), BROKEN_WORKFLOW, BROKEN_TABLE);

    // validate --json is the reference behavior.
    let validate = run(dir.path(), &["validate", "--json", &wf]);
    assert!(!validate.ok, "validate must fail the contract");
    let vdoc: serde_json::Value = serde_json::from_str(&validate.stdout).unwrap();
    assert_eq!(vdoc["valid"], false, "{vdoc}");
    for code in ["META-003", "META-007"] {
        assert!(
            metadata_codes(&vdoc).iter().any(|c| c == code),
            "validate metadata must carry {code}: {vdoc}"
        );
    }

    // lint --json fails with the same codes and a truthful count.
    let lint = run(dir.path(), &["lint", "--json", &wf]);
    assert!(!lint.ok, "lint must fail a metadata contract error");
    let ldoc: serde_json::Value = serde_json::from_str(&lint.stdout).unwrap();
    assert_eq!(ldoc["command"], "lint", "{ldoc}");
    assert_eq!(ldoc["passed"], false, "{ldoc}");
    assert!(
        ldoc["error_count"].as_u64().unwrap() >= 2,
        "metadata errors must count into error_count: {ldoc}"
    );
    let codes = metadata_codes(&ldoc);
    for code in ["META-003", "META-007"] {
        assert!(
            codes.iter().any(|c| c == code),
            "lint metadata must carry {code}: {ldoc}"
        );
    }
    assert_eq!(
        codes,
        metadata_codes(&vdoc),
        "lint and validate must report the same metadata findings"
    );

    // --json owns stderr: no human diagnostic blocks, no Summary line
    // (the single `Error: lint failed: ...` line from anyhow's Termination
    // is the same exit-1 message `validate --json` produces).
    assert!(
        !lint.stderr.contains("Summary:"),
        "lint --json must not print the human Summary to stderr:\n{}",
        lint.stderr
    );
    assert!(
        !lint.stderr.contains("META-") && !lint.stderr.contains("hint:"),
        "lint --json must not print human metadata lines to stderr:\n{}",
        lint.stderr
    );
    assert!(
        !lint.stderr.contains("warning [W") && !lint.stderr.contains("error [E"),
        "lint --json must not print human diagnostic blocks to stderr:\n{}",
        lint.stderr
    );
}

#[test]
fn lint_human_prints_metadata_findings_and_summary() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_case(dir.path(), BROKEN_WORKFLOW, BROKEN_TABLE);

    let lint = run(dir.path(), &["lint", &wf]);
    assert!(!lint.ok, "lint human must fail the contract");
    assert!(
        lint.stderr.contains("META-003") && lint.stderr.contains("META-007"),
        "human lint must print the metadata findings:\n{}",
        lint.stderr
    );
    assert!(
        lint.stderr.contains("Summary: 2 errors"),
        "metadata errors count into the Summary line:\n{}",
        lint.stderr
    );
}

#[test]
fn clean_workflow_lint_json_has_empty_metadata_and_passes() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_case(dir.path(), CLEAN_WORKFLOW, CLEAN_TABLE);

    let lint = run(dir.path(), &["lint", "--json", &wf]);
    assert!(lint.ok, "clean workflow lint must pass:\n{}", lint.stderr);
    let doc: serde_json::Value = serde_json::from_str(&lint.stdout).unwrap();
    assert_eq!(doc["passed"], true, "{doc}");
    assert_eq!(doc["error_count"], 0, "{doc}");
    assert_eq!(doc["metadata"], serde_json::json!([]), "{doc}");
    assert!(
        lint.stderr.trim().is_empty(),
        "a passing lint --json must leave stderr empty:\n{}",
        lint.stderr
    );
}

#[test]
fn lint_json_parse_failure_carries_empty_metadata_array_and_silent_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("bad.oxoflow");
    std::fs::write(&wf, "[workflow\nname = \"broken\"\n").unwrap();

    let lint = run(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
    assert!(!lint.ok, "parse failure exits non-zero");
    let doc: serde_json::Value = serde_json::from_str(&lint.stdout).unwrap();
    assert_eq!(doc["command"], "lint", "{doc}");
    assert_eq!(doc["passed"], false, "{doc}");
    assert_eq!(doc["metadata"], serde_json::json!([]), "{doc}");
    assert!(
        !lint.stderr.contains("Summary:") && !lint.stderr.contains("[E"),
        "lint --json must not print human output on parse failure:\n{}",
        lint.stderr
    );
}
