//! Integration tests for `[citation]` <-> `CITATION.cff` (issue #1583):
//! `oxo-flow export -f cff` and `oxo-flow import --from cff` / auto-detect,
//! including `--into`, `--json`, and refusal to clobber existing outputs.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

fn write_fixture(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, body).unwrap();
    path
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("oxoflow_cff_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(args: &[&str]) -> Output {
    oxo().args(args).output().expect("oxo-flow runs")
}

const WORKFLOW_WITH_CITATION: &str = r#"# Test workflow
[workflow]
name = "demo"
version = "1.0.0"

[citation]
title = "Demo Workflow"
authors = ["Doe, Jane"]
version = "1.0.0"
license = "MIT"
keywords = ["bioinformatics", "demo"]

[[rules]]
name = "step1"
input = ["input.txt"]
output = ["output.txt"]
shell = "cp input.txt output.txt"
"#;

const CITATION_CFF: &str = r#"cff-version: 1.2.0
message: If you use this workflow, please cite it as below.
type: software
title: Demo CFF Workflow
authors:
  - family-names: Doe
    given-names: Jane
    orcid: "https://orcid.org/0000-0002-1825-0097"
    email: jane@example.org
version: 2.0.0
license: Apache-2.0
keywords:
  - genomics
  - pipeline
repository-code: "https://github.com/example/demo"
url: "https://example.org/demo"
date-released: "2026-01-15"
abstract: A demo workflow from CFF.
"#;

#[test]
fn export_cff_emits_citation_file() {
    let dir = temp_dir("export");
    let wf = write_fixture(&dir, "workflow.oxoflow", WORKFLOW_WITH_CITATION);

    let out = oxo()
        .args(["export", "-f", "cff"])
        .arg(&wf)
        .output()
        .expect("export runs");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        out.status.success(),
        "export -f cff succeeds: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("cff-version: 1.2.0"), "stdout: {stdout}");
    assert!(stdout.contains("title: Demo Workflow"), "stdout: {stdout}");
    assert!(
        stdout.contains("family-names: Doe") && stdout.contains("given-names: Jane"),
        "plain author split into structured names: {stdout}"
    );
    assert!(stdout.contains("license: MIT"), "stdout: {stdout}");
    assert!(stdout.contains("- bioinformatics"), "stdout: {stdout}");
}

#[test]
fn export_citation_cff_alias_writes_output_file() {
    let dir = temp_dir("export_alias");
    let wf = write_fixture(&dir, "workflow.oxoflow", WORKFLOW_WITH_CITATION);
    let out_path = dir.join("CITATION.cff");

    let out = oxo()
        .args(["export", "-f", "citation-cff", "-o"])
        .arg(&out_path)
        .arg(&wf)
        .output()
        .expect("export runs");
    let content = std::fs::read_to_string(&out_path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        out.status.success(),
        "export -f citation-cff succeeds: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        content.starts_with("cff-version: 1.2.0"),
        "content: {content}"
    );
}

#[test]
fn export_cff_without_citation_fails_clearly() {
    let dir = temp_dir("export_err");
    let wf = write_fixture(
        &dir,
        "workflow.oxoflow",
        "[workflow]\nname = \"demo\"\nversion = \"1.0.0\"\n",
    );

    let out = oxo()
        .args(["export", "-f", "cff"])
        .arg(&wf)
        .output()
        .expect("export runs");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!out.status.success(), "missing citation must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("citation"),
        "error names the missing [citation] table: {stderr}"
    );
}

#[test]
fn import_from_cff_auto_detects_and_renders_minimal_workflow() {
    let dir = temp_dir("import_auto");
    let src = write_fixture(&dir, "CITATION.cff", CITATION_CFF);

    let out = oxo()
        .args(["import"])
        .arg(&src)
        .output()
        .expect("import runs");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        out.status.success(),
        "import auto-detect succeeds: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("[workflow]"), "stdout: {stdout}");
    assert!(stdout.contains("[citation]"), "stdout: {stdout}");
    assert!(
        stdout.contains("title = \"Demo CFF Workflow\""),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("family_names = \"Doe\""),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("given_names = \"Jane\""),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("version = \"2.0.0\""), "stdout: {stdout}");
}

#[test]
fn import_from_cff_flag_and_output_file() {
    let dir = temp_dir("import_flag");
    let src = write_fixture(&dir, "citation-data.yaml", CITATION_CFF);
    let out_path = dir.join("workflow.oxoflow");

    let out = oxo()
        .args(["import", "--from", "cff", "-o"])
        .arg(&out_path)
        .arg(&src)
        .output()
        .expect("import runs");
    let content = std::fs::read_to_string(&out_path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        out.status.success(),
        "import --from cff succeeds: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(content.contains("[citation]"), "written file: {content}");
}

#[test]
fn import_cff_into_preserves_existing_workflow_tables() {
    let dir = temp_dir("import_into");
    let src = write_fixture(&dir, "CITATION.cff", CITATION_CFF);
    let existing = write_fixture(
        &dir,
        "existing.oxoflow",
        "[workflow]\nname = \"existing\"\nversion = \"0.9.0\"\n\n[[rules]]\nname = \"keep_me\"\ninput = [\"in.txt\"]\noutput = [\"out.txt\"]\nshell = \"cp in.txt out.txt\"\n",
    );

    let out = oxo()
        .args(["import", "--from", "cff", "--into"])
        .arg(&existing)
        .arg(&src)
        .output()
        .expect("import runs");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        out.status.success(),
        "import --into succeeds: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("name = \"existing\""), "stdout: {stdout}");
    assert!(stdout.contains("name = \"keep_me\""), "stdout: {stdout}");
    assert!(stdout.contains("[citation]"), "stdout: {stdout}");
    assert!(
        stdout.contains("title = \"Demo CFF Workflow\""),
        "stdout: {stdout}"
    );
}

#[test]
fn import_cff_json_reports_document_shape() {
    let dir = temp_dir("import_json");
    let src = write_fixture(&dir, "CITATION.cff", CITATION_CFF);

    let out = oxo()
        .args(["import", "--from", "cff", "--json"])
        .arg(&src)
        .output()
        .expect("import runs");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        out.status.success(),
        "import --json succeeds: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let doc: serde_json::Value =
        serde_json::from_str(&stdout).unwrap_or_else(|e| panic!("bad JSON: {e}\n{stdout}"));
    assert_eq!(doc["tool"], "oxo-flow import");
    assert_eq!(doc["format"], "cff");
    assert_eq!(doc["accepted"], true);
    assert_eq!(doc["warnings"].as_array().map(Vec::len), Some(0));
    assert!(
        doc["toml"]
            .as_str()
            .is_some_and(|t| t.contains("[citation]")),
        "toml field carries rendered workflow: {stdout}"
    );
}

#[test]
fn import_cff_rejects_missing_version() {
    let dir = temp_dir("import_bad_version");
    let src = write_fixture(
        &dir,
        "CITATION.cff",
        "title: No Version\nauthors:\n  - family-names: Doe\n",
    );

    let out = oxo()
        .args(["import", "--from", "cff"])
        .arg(&src)
        .output()
        .expect("import runs");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!out.status.success(), "missing cff-version must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("cff-version"),
        "error names cff-version: {stderr}"
    );
}

#[test]
fn import_cff_refuses_to_overwrite_output() {
    let dir = temp_dir("import_clobber");
    let src = write_fixture(&dir, "CITATION.cff", CITATION_CFF);
    let out_path = write_fixture(&dir, "existing.oxoflow", "keep this\n");

    let out = oxo()
        .args(["import", "--from", "cff", "-o"])
        .arg(&out_path)
        .arg(&src)
        .output()
        .expect("import runs");
    let content = std::fs::read_to_string(&out_path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(!out.status.success(), "must refuse to clobber");
    assert_eq!(content, "keep this\n", "existing file untouched");
}

#[test]
fn export_import_round_trip_is_stable() {
    let dir = temp_dir("roundtrip");
    let wf = write_fixture(&dir, "workflow.oxoflow", WORKFLOW_WITH_CITATION);
    let cff_path = dir.join("CITATION.cff");
    let merged_path = dir.join("merged.oxoflow");

    let export = oxo()
        .args(["export", "-f", "cff", "-o"])
        .arg(&cff_path)
        .arg(&wf)
        .output()
        .expect("export runs");
    assert!(
        export.status.success(),
        "export: {}",
        String::from_utf8_lossy(&export.stderr)
    );
    let first = std::fs::read_to_string(&cff_path).expect("first export written");

    let import = oxo()
        .args(["import", "--from", "cff", "--into"])
        .arg(&wf)
        .args(["-o"])
        .arg(&merged_path)
        .arg(&cff_path)
        .output()
        .expect("import runs");
    assert!(
        import.status.success(),
        "import --into: {}",
        String::from_utf8_lossy(&import.stderr)
    );

    let second_path = dir.join("second.cff");
    let second_export = oxo()
        .args(["export", "-f", "cff", "-o"])
        .arg(&second_path)
        .arg(&merged_path)
        .output()
        .expect("second export runs");
    let second = std::fs::read_to_string(&second_path).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        second_export.status.success(),
        "second export: {}",
        String::from_utf8_lossy(&second_export.stderr)
    );
    assert_eq!(
        second, first,
        "export -> import --into -> export must be byte-stable"
    );
}

#[test]
fn import_cff_warns_on_unmapped_fields_and_custom_message() {
    let dir = temp_dir("import_warnings");
    let with_drops = r#"cff-version: 1.2.0
message: Please cite the custom message.
title: Warn Workflow
authors:
  - family-names: Doe
    alias: JD
preferred-citation:
  title: Other work
"#;
    let src = write_fixture(&dir, "CITATION.cff", with_drops);

    let human = oxo()
        .args(["import", "--from", "cff"])
        .arg(&src)
        .output()
        .expect("import runs");
    let json = oxo()
        .args(["import", "--from", "cff", "--json"])
        .arg(&src)
        .output()
        .expect("import --json runs");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(human.status.success(), "warnings are not a failure");
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(
        stderr.contains("warning:")
            && stderr.contains("preferred-citation")
            && stderr.contains("alias")
            && stderr.contains("message"),
        "stderr warnings: {stderr}"
    );

    assert!(json.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&json.stdout).expect("valid JSON document");
    assert_eq!(doc["accepted"], false);
    let warnings = doc["warnings"].as_array().expect("warnings array");
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    assert!(warnings.iter().any(|w| {
        w["message"]
            .as_str()
            .is_some_and(|m| m.contains("preferred-citation"))
    }));
    assert!(
        warnings
            .iter()
            .any(|w| w["message"].as_str().is_some_and(|m| m.contains("alias")))
    );
    assert!(
        warnings
            .iter()
            .any(|w| w["message"].as_str().is_some_and(|m| m.contains("message")))
    );
}

#[test]
fn import_accepts_citation_cff_alias() {
    let dir = temp_dir("import_alias");
    let src = write_fixture(&dir, "citation-data.yaml", CITATION_CFF);

    let out = oxo()
        .args(["import", "--from", "citation-cff", "--json"])
        .arg(&src)
        .output()
        .expect("import runs");
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        out.status.success(),
        "import --from citation-cff succeeds: {}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(doc["format"], "cff");
    assert_eq!(doc["accepted"], true);
}

#[test]
fn import_help_mentions_cff_alias_and_into() {
    let out = run(&["import", "--help"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("CITATION.cff"), "help: {stdout}");
    assert!(stdout.contains("--into"), "help: {stdout}");
    assert!(stdout.contains("citation-cff"), "help: {stdout}");
}
