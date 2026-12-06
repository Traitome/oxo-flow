//! Integration tests for `export-cwl` (issue #1526): the CWL v1.2 export
//! surface. The command must emit one deterministic `$graph` document (a
//! Workflow skeleton + one CommandLineTool per rule), refuse unmappable
//! constructs with a non-zero exit and a named construct, and support the
//! `--json` machine-readable export document — the `export-dsl --json`
//! precedent.

use std::process::Command;

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

/// A concrete two-rule DAG: producer → consumer, no fan-out constructs.
const CONCRETE_TOML: &str = r#"
[workflow]
name = "concrete_pipeline"
version = "0.1.0"
description = "A concrete two-stage DAG"

[[rules]]
name = "stage_one"
resources = { threads = 4, memory = "8G" }
environment = { docker = "biocontainers/samtools:1.25" }
input = ["data/reference.fa"]
output = ["stage_one.txt"]
shell = "run1 --threads {threads} {input} > {output}"

[[rules]]
name = "stage_two"
depends_on = ["stage_one"]
input = ["stage_one.txt"]
output = ["results/final.txt"]
shell = "run2 {input} {output[0]}"
"#;

/// A rule with a `log` directive — no CWL counterpart, refused by name.
const LOG_TOML: &str = r#"
[workflow]
name = "logged_pipeline"
version = "0.1.0"

[[rules]]
name = "a"
log = "logs/a.txt"
output = ["a.txt"]
shell = "touch {output}"
"#;

fn write_fixture(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, body).expect("fixture writes");
    path
}

#[test]
fn export_cwl_emits_a_valid_document_and_is_deterministic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let workflow = write_fixture(dir.path(), "concrete.oxoflow", CONCRETE_TOML);

    let out = oxo().arg("export-cwl").arg(&workflow).output().unwrap();
    assert!(
        out.status.success(),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let first = String::from_utf8(out.stdout).unwrap();

    // The skeleton: workflow node first, fragment run references, the
    // producer → consumer link, and the sink output.
    assert!(first.contains("cwlVersion: v1.2"), "{first}");
    assert!(first.contains("$graph:"), "{first}");
    assert!(first.contains("- class: Workflow"), "{first}");
    assert!(first.contains("run: '#stage_two'"), "{first}");
    assert!(first.contains("in0: stage_one/out0"), "{first}");
    assert!(first.contains("outputSource: stage_two/out0"), "{first}");
    // Mapped directives.
    assert!(first.contains("DockerRequirement"), "{first}");
    assert!(first.contains("coresMin: 4"), "{first}");
    assert!(first.contains("ramMin: 8192"), "{first}");

    // Determinism at the CLI level: a second run is byte-identical.
    let out = oxo().arg("export-cwl").arg(&workflow).output().unwrap();
    let second = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        first, second,
        "two exports of the same workflow must be byte-identical"
    );
}

#[test]
fn export_cwl_writes_and_never_clobbers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let workflow = write_fixture(dir.path(), "concrete.oxoflow", CONCRETE_TOML);
    let out_path = dir.path().join("out.cwl");

    let status = oxo()
        .arg("export-cwl")
        .arg(&workflow)
        .arg("-o")
        .arg(&out_path)
        .status()
        .unwrap();
    assert!(status.success());
    let written = std::fs::read_to_string(&out_path).unwrap();
    assert!(written.contains("cwlVersion: v1.2"));

    // A second `-o` to the same path refuses (generators never clobber).
    let out = oxo()
        .arg("export-cwl")
        .arg(&workflow)
        .arg("-o")
        .arg(&out_path)
        .output()
        .unwrap();
    assert!(!out.status.success(), "overwriting must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("refusing to overwrite"), "{stderr}");
}

#[test]
fn export_cwl_refuses_unmappable_constructs_naming_them() {
    let dir = tempfile::tempdir().expect("tempdir");
    let workflow = write_fixture(dir.path(), "logged.oxoflow", LOG_TOML);

    let out = oxo().arg("export-cwl").arg(&workflow).output().unwrap();
    assert!(
        !out.status.success(),
        "a `log` directive must fail the export"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("'log'"), "{stderr}");
    assert!(
        stderr.contains("line 8:"),
        "the refusal carries the source line: {stderr}"
    );
    assert!(stderr.contains("refuses to drop it silently"), "{stderr}");
    // Nothing was written to stdout on refusal.
    assert!(String::from_utf8_lossy(&out.stdout).is_empty());
}

#[test]
fn export_cwl_json_emits_one_machine_readable_document() {
    let dir = tempfile::tempdir().expect("tempdir");
    let workflow = write_fixture(dir.path(), "concrete.oxoflow", CONCRETE_TOML);

    let out = oxo()
        .arg("export-cwl")
        .arg(&workflow)
        .arg("--json")
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let document: serde_json::Value = serde_json::from_str(&stdout).expect("one JSON document");
    assert_eq!(document["tool"], "oxo-flow export-cwl");
    assert_eq!(document["format"], "cwl");
    assert_eq!(document["accepted"], true);
    assert_eq!(document["warnings"].as_array().map(Vec::len), Some(0));
    assert!(
        document["cwl"]
            .as_str()
            .unwrap()
            .contains("cwlVersion: v1.2")
    );

    // A refusal under --json exits non-zero; stdout stays a single JSON
    // document is NOT required for failures (the error goes to stderr).
    let logged = write_fixture(dir.path(), "logged.oxoflow", LOG_TOML);
    let out = oxo()
        .arg("export-cwl")
        .arg(&logged)
        .arg("--json")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("'log'"));
}
