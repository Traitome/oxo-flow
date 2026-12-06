//! Integration tests for `provenance export-crate` (issue #1526): the
//! stdout-vs-`-o` surface contract through the real binary. The metadata
//! document is the stdout payload without `-o`; `-o DIR` materializes the
//! crate directory (metadata + data files) and keeps stdout clean unless
//! `--json` asks for the summary document.

use std::process::Command;

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

/// A minimal checkpoint the typed loader accepts, recording one completed
/// rule, one input, one output and the workflow identity.
fn write_checkpoint(dir: &std::path::Path) -> std::path::PathBuf {
    let workflow = dir.join("wf.oxoflow");
    std::fs::write(&workflow, "[rules]\n").unwrap();
    let input = dir.join("in.txt");
    std::fs::write(&input, "ACGT\n").unwrap();
    let output = dir.join("out.txt");
    std::fs::write(&output, "done\n").unwrap();

    let checkpoint = serde_json::json!({
        "checkpoint_format_version": 1,
        "completed_rules": ["qc"],
        "failed_rules": [],
        "benchmarks": {},
        "workdir": dir.display().to_string(),
        "workflow_path": workflow.display().to_string(),
        "workflow_content_hash":
            "sha256:feedfacefeedfacefeedfacefeedfacefeedfacefeedfacefeedfacefeedface",
        "checksums": {
            "out.txt":
                "sha256:abababababababababababababababababababababababababababababababab"
        },
        "config_snapshot": { "threads": "4" },
        "rule_runs": {
            "qc": {
                "exit_code": 0,
                "started_at": "2026-12-01T10:00:00Z",
                "finished_at": "2026-12-01T10:01:30Z",
                "command": "cat in.txt > out.txt"
            }
        },
        "input_manifests": {
            "qc": [
                {
                    "path": "in.txt",
                    "size": 5,
                    "mtime_nanos": 0,
                    "hash":
                        "sha256:feedfacefeedfacefeedfacefeedfacefeedfacefeedfacefeedfacefeedface"
                }
            ]
        },
    });
    let path = dir.join("checkpoint.json");
    std::fs::write(&path, serde_json::to_vec_pretty(&checkpoint).unwrap()).unwrap();
    path
}

#[test]
fn stdout_mode_prints_the_metadata_document_only() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = write_checkpoint(dir.path());

    let output = oxo()
        .args(["provenance", "export-crate"])
        .arg(&checkpoint)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout must be one JSON document: {e}\n{stdout}"));
    assert_eq!(
        doc["@context"],
        serde_json::json!([
            "https://w3id.org/ro/crate/1.3/context",
            "https://w3id.org/ro/terms/workflow-run/context"
        ])
    );
    assert!(
        doc.to_string().contains("\"#run\""),
        "the run CreateAction is in the graph"
    );
}

#[test]
fn output_mode_materializes_the_crate_and_json_mode_prints_a_summary() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = write_checkpoint(dir.path());
    let crate_dir = dir.path().join("crate");

    let output = oxo()
        .args([
            "provenance",
            "export-crate",
            "--profile",
            "provenance",
            "-o",
        ])
        .arg(&crate_dir)
        .arg(&checkpoint)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // stdout is ONE summary document.
    let summary: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("summary document");
    assert_eq!(summary["command"], "provenance export-crate");
    assert_eq!(summary["profile"], "provenance");
    assert_eq!(summary["workflow_entity"], "wf.oxoflow");

    // The crate directory is materialized: metadata + workflow + data files.
    let metadata = crate_dir.join("ro-crate-metadata.json");
    assert!(metadata.is_file());
    assert!(crate_dir.join("wf.oxoflow").is_file());
    assert!(crate_dir.join("in.txt").is_file());
    assert!(crate_dir.join("out.txt").is_file());
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&metadata).unwrap()).unwrap();
    let serialized = serde_json::to_string(&doc).unwrap();
    // The provenance profile adds the per-rule step execution.
    assert!(serialized.contains("\"#action-qc\""));
    assert!(serialized.contains("\"resourceUsage\""));

    // Generators never clobber: a second export to the same crate refuses.
    let again = oxo()
        .args(["provenance", "export-crate", "-o"])
        .arg(&crate_dir)
        .arg(&checkpoint)
        .output()
        .unwrap();
    assert!(!again.status.success());
    let stderr = String::from_utf8_lossy(&again.stderr);
    assert!(stderr.contains("refusing to overwrite"), "stderr: {stderr}");
}

#[test]
fn unknown_profile_is_a_usage_error_naming_the_supported_values() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = write_checkpoint(dir.path());
    let output = oxo()
        .args(["provenance", "export-crate", "--profile", "cwl"])
        .arg(&checkpoint)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("workflow") && stderr.contains("provenance"),
        "error must name the supported profiles: {stderr}"
    );
}

#[test]
fn double_export_is_byte_identical_through_the_binary() {
    let dir = tempfile::tempdir().unwrap();
    let checkpoint = write_checkpoint(dir.path());
    let mut runs: Vec<String> = Vec::new();
    for _ in 0..2 {
        let output = oxo()
            .args(["provenance", "export-crate"])
            .arg(&checkpoint)
            .output()
            .unwrap();
        assert!(output.status.success());
        runs.push(String::from_utf8_lossy(&output.stdout).to_string());
    }
    assert_eq!(
        runs[0], runs[1],
        "same checkpoint → byte-identical metadata"
    );
}
