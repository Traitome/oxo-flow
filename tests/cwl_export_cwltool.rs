//! `cwltool --validate` probe for the CWL export (issue #1526 acceptance).
//!
//! The emitted document must parse under `cwltool --validate` — as an
//! OPTIONAL probe mirroring how `scripts/import-execution-equivalence.sh`
//! records an absent engine: when `cwltool` is not on PATH (a pip
//! install), the validation tests SKIP AND RECORD the reason on stderr and
//! the fixture corpus is still exercised against the exporter's own
//! refusal contract. When `cwltool` IS present, the probe runs for real
//! and a validation failure fails the test.

use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::transpile::export_cwl;

/// Locate `cwltool` on PATH, reporting the recorded skip reason when absent.
fn cwltool() -> Option<std::path::PathBuf> {
    let name = if cfg!(windows) {
        "cwltool.exe"
    } else {
        "cwltool"
    };
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        // Stat-first regular-file check so a stale PATH entry (a FIFO or
        // directory named cwltool) cannot wedge the probe.
        if let Ok(meta) = std::fs::metadata(&candidate)
            && meta.is_file()
        {
            return Some(candidate);
        }
    }
    None
}

/// The concrete DAG the exporter must emit a valid skeleton for. The
/// `notes` rule is the corpus-level pin for the required-empty-`in` step
/// shape (a commit message once claimed the fixture corpus covered it —
/// it lives HERE, where cwltool actually checks it).
const CONCRETE_TOML: &str = r#"
[workflow]
name = "probe_pipeline"
version = "0.1.0"
description = "A concrete two-stage DAG for the CWL export probe"

[[rules]]
name = "stage_one"
description = "produce the intermediate"
resources = { threads = 4, memory = "8G" }
environment = { docker = "biocontainers/samtools:1.25" }
envvars = { REF = "GRCh38" }
input = ["data/reference.fa"]
output = ["stage_one.txt"]
shell = "run1 --threads {threads} --ref $REF {input} > {output}"

[[rules]]
name = "stage_two"
depends_on = ["stage_one"]
input = ["stage_one.txt"]
output = ["results/final.txt"]
shell = "run2 {input} {output[0]}"

[[rules]]
name = "notes"
output = ["report/notes.txt"]
shell = "printf 'notes' > {output}"
"#;

fn export_concrete() -> String {
    let config = WorkflowConfig::parse(CONCRETE_TOML).expect("workflow parses");
    let dag = WorkflowDag::from_rules(&config.rules).expect("dag builds");
    export_cwl(&config, &dag, CONCRETE_TOML).expect("exports").0
}

#[test]
fn the_emitted_document_parses_under_cwltool_validate() {
    let Some(cwltool) = cwltool() else {
        // Skip-and-record (the run_comparison.sh absent-engine convention):
        // the reason lands on stderr so CI logs carry the evidence.
        eprintln!(
            "SKIPPED cwltool --validate probe: `cwltool` is not on PATH \
             (install with `pip install cwltool`); the exporter's own refusal \
             contract is still covered by the fixture corpus tests"
        );
        return;
    };

    let cwl = export_concrete();
    let dir = tempfile::tempdir().expect("tempdir");
    let document = dir.path().join("probe.cwl");
    std::fs::write(&document, &cwl).expect("document writes");

    let out = std::process::Command::new(&cwltool)
        .arg("--validate")
        .arg(&document)
        .output()
        .expect("cwltool runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "the exported document must parse under cwltool --validate\n\
         stdout:\n{stdout}\nstderr:\n{stderr}\n--- document:\n{cwl}"
    );
    eprintln!(
        "RECORDED cwltool --validate probe: {} validated the exported document \
         (Workflow skeleton + 3 CommandLineTools, incl. an input-less step)",
        cwltool.display()
    );
}

/// A self-contained two-rule DAG whose commands are POSIX builtins, so the
/// exported document can RUN end-to-end (producer redirect → consumer
/// staging) without any external tool on PATH.
const RUNNABLE_TOML: &str = r#"
[workflow]
name = "run_probe"
version = "0.1.0"

[[rules]]
name = "stage_one"
output = ["stage_one.txt"]
shell = "printf staged > {output}"

[[rules]]
name = "stage_two"
input = ["stage_one.txt"]
output = ["results/final.txt"]
shell = "cat {input} > {output}"
"#;

#[test]
fn an_exported_workflow_runs_end_to_end_under_cwltool() {
    // `cwltool --validate` cannot see the executable-shape bug class (a
    // bare `arguments` string is shell-quoted into one word and still
    // validates) — this probe RUNS the exported document and asserts the
    // produced artifact, the way a reviewer did by hand.
    let Some(cwltool) = cwltool() else {
        eprintln!(
            "SKIPPED cwltool end-to-end probe: `cwltool` is not on PATH \
             (install with `pip install cwltool`)"
        );
        return;
    };

    let config = WorkflowConfig::parse(RUNNABLE_TOML).expect("workflow parses");
    let dag = WorkflowDag::from_rules(&config.rules).expect("dag builds");
    let cwl = export_cwl(&config, &dag, RUNNABLE_TOML).expect("exports").0;
    let dir = tempfile::tempdir().expect("tempdir");
    let document = dir.path().join("runnable.cwl");
    std::fs::write(&document, &cwl).expect("document writes");
    let outdir = dir.path().join("out");

    let out = std::process::Command::new(&cwltool)
        .arg("--outdir")
        .arg(&outdir)
        .arg(&document)
        .output()
        .expect("cwltool runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    // cwltool exits 0 even on permanentFail — the verdict is the final
    // status line plus the produced artifact.
    assert!(
        stderr.contains("Final process status is success"),
        "the exported workflow must RUN end-to-end\nstdout:\n{stdout}\nstderr:\n{stderr}\n--- document:\n{cwl}"
    );
    let artifact = std::fs::read_to_string(outdir.join("final.txt"))
        .expect("the consumer's output file must exist in the outdir");
    assert_eq!(
        artifact, "staged",
        "the redirect → staging chain must carry the bytes"
    );
    eprintln!(
        "RECORDED cwltool end-to-end probe: the exported 2-step document ran under \
         {} and produced the expected artifact",
        cwltool.display()
    );
}

#[test]
fn the_emitted_document_is_byte_identical_across_runs() {
    // The probe's precondition: the same workflow exports byte-identically,
    // so a validation verdict attaches to one deterministic document.
    let config = WorkflowConfig::parse(CONCRETE_TOML).expect("workflow parses");
    let dag = WorkflowDag::from_rules(&config.rules).expect("dag builds");
    let first = export_cwl(&config, &dag, CONCRETE_TOML).expect("exports");
    let second = export_cwl(&config, &dag, CONCRETE_TOML).expect("exports");
    assert_eq!(first.0, second.0);
}
