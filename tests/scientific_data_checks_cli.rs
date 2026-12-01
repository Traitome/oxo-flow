//! Issue #1471 Wave 1 CLI contract for the data-inspecting scientific
//! prechecks: `validate` and `dry-run` surface the advisory findings and do
//! not change the exit code, while absent/malformed evidence stays silent.
//!
//! The synthetic fixture tree is shared with the core integration test
//! (`crates/oxo-flow-core/tests/fixtures/sci_data`).

mod common;

use std::path::{Path, PathBuf};

use tempfile::TempDir;

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/oxo-flow-core/tests/fixtures/sci_data")
}

fn copy_tree(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).expect("create fixture dir");
    for entry in std::fs::read_dir(src).expect("read fixture dir") {
        let entry = entry.expect("fixture entry");
        let target = dst.join(entry.file_name());
        if entry.file_type().expect("fixture type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy fixture file");
        }
    }
}

fn workspace_with(toml: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    copy_tree(&fixture_root(), &dir.path().join("sci_data"));
    let workflow = dir.path().join("workflow.oxoflow");
    std::fs::write(&workflow, toml).expect("write workflow");
    (dir, workflow)
}

const POSITIVE: &str = r#"
[workflow]
name = "sci-data-cli"
version = "1.0"

[[rules]]
name = "call_variants"
input = ["sci_data/ref_naming_mismatch/sample.bam"]
output = ["out.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/ref_naming_mismatch/ref.fa -I sci_data/ref_naming_mismatch/sample.bam -O out.vcf"

[[rules]]
name = "load_counts"
input = ["sci_data/counts_int_bad/matrix.mtx"]
output = ["out.txt"]
shell = "python analyze.py sci_data/counts_int_bad/matrix.mtx"

[[rules]]
name = "star_align"
output = ["aln.bam"]
shell = "STAR --genomeDir sci_data/db_load_bad/star_index --readFilesIn reads.fq --outFileNamePrefix aln"

[rules.resources]
memory = "1M"
"#;

const UNKNOWN: &str = r#"
[workflow]
name = "sci-data-cli-unknown"
version = "1.0"

[[rules]]
name = "missing_fai_and_malformed_bam"
input = ["sci_data/malformed/sample.bam"]
output = ["out.vcf"]
shell = "gatk HaplotypeCaller -R sci_data/absent/ref.fa -I sci_data/malformed/sample.bam -O out.vcf"

[[rules]]
name = "malformed_matrix"
input = ["sci_data/malformed/matrix.mtx"]
output = ["out.txt"]
shell = "python analyze.py sci_data/malformed/matrix.mtx"

[[rules]]
name = "star_without_memory"
output = ["aln.bam"]
shell = "STAR --genomeDir sci_data/db_load_bad/star_index --readFilesIn reads.fq"
"#;

fn combined(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn run(args: &[&str], workflow: &Path) -> std::process::Output {
    common::oxo_flow_cmd()
        .args(args)
        .arg(workflow)
        .output()
        .expect("run oxo-flow")
}

#[test]
fn validate_surfaces_advisory_data_findings_and_keeps_exit_zero() {
    let (_dir, workflow) = workspace_with(POSITIVE);

    let output = run(&["validate"], &workflow);
    let text = combined(&output);
    assert!(
        output.status.success(),
        "validate must stay exit 0 for advisory findings: {text}"
    );
    for code in ["SCI-REF-NAMING", "SCI-COUNTS-INT", "SCI-DB-LOAD"] {
        assert!(text.contains(code), "validate must surface {code}: {text}");
    }
    assert!(
        text.contains("warning"),
        "data findings are warnings, never errors: {text}"
    );

    // JSON surface carries the same advisories in `warnings`.
    let json_output = run(&["validate", "--json"], &workflow);
    assert!(json_output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&json_output.stdout).expect("validate --json is JSON");
    let codes: Vec<&str> = value["warnings"]
        .as_array()
        .expect("warnings array")
        .iter()
        .filter_map(|w| w["code"].as_str())
        .collect();
    for code in ["SCI-REF-NAMING", "SCI-COUNTS-INT", "SCI-DB-LOAD"] {
        assert!(
            codes.contains(&code),
            "validate --json warnings must include {code}: {codes:?}"
        );
    }
}

#[test]
fn dry_run_surfaces_advisory_data_findings_and_keeps_exit_zero() {
    let (_dir, workflow) = workspace_with(POSITIVE);

    let output = run(&["dry-run"], &workflow);
    let text = combined(&output);
    assert!(
        output.status.success(),
        "dry-run must stay exit 0 for advisory findings: {text}"
    );
    for code in ["SCI-REF-NAMING", "SCI-COUNTS-INT", "SCI-DB-LOAD"] {
        assert!(text.contains(code), "dry-run must surface {code}: {text}");
    }
}

#[test]
fn absent_or_malformed_evidence_yields_no_finding_and_exit_zero() {
    let (_dir, workflow) = workspace_with(UNKNOWN);

    for args in [&["validate"][..], &["dry-run"][..]] {
        let output = run(args, &workflow);
        let text = combined(&output);
        assert!(
            output.status.success(),
            "{} on unknown evidence must stay exit 0: {text}",
            args[0]
        );
        for code in ["SCI-REF-NAMING", "SCI-COUNTS-INT", "SCI-DB-LOAD"] {
            assert!(
                !text.contains(code),
                "{} must not fabricate {code} from absent/malformed evidence: {text}",
                args[0]
            );
        }
    }
}
