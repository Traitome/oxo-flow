//! GPU declarations on the local path (issue #1486 D1).
//!
//! `resources.gpu` / `resources.gpu_spec` are mapped to cluster scheduler
//! directives, but the local scheduler has no GPU capacity: the declaration
//! is metadata there and does not serialize GPU rules. The engine must say so
//! at lint time (W044) and at local execution time instead of silently
//! dispatching GPU rules concurrently.

use std::path::Path;
use std::process::Command;

fn oxo() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_oxo-flow"));
    // The repo convention: an ambient RUST_LOG must not suppress the warnings
    // these tests assert on. An ambient GPU capacity would suppress the
    // metadata advisory (issue #1486 D1), so pin the unset default; the
    // capacity-specific test sets it explicitly.
    cmd.env_remove("RUST_LOG");
    cmd.env_remove("OXO_FLOW_MAX_GPUS");
    cmd
}

fn write_workflow(dir: &Path, resources: &str) -> std::path::PathBuf {
    let path = dir.join("wf.oxoflow");
    let body = format!(
        r#"
[workflow]
name = "gpu-local"

[[rules]]
name = "train"
output = ["model.pt"]
shell = "echo trained > model.pt"

{resources}
"#
    );
    std::fs::write(&path, body).unwrap();
    path
}

fn run(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = oxo().args(args).current_dir(dir).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

#[test]
fn local_run_warns_that_gpu_is_metadata() {
    // Arrange: one rule declaring a GPU, runnable locally.
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), "[rules.resources]\ngpu = 1\n");

    // Act
    let (code, _stdout, stderr) = run(dir.path(), &["run", "wf.oxoflow"]);

    // Assert: the run still succeeds, but the local GPU limitation is named.
    assert_eq!(code, 0, "local run must still execute:\n{stderr}");
    assert!(
        stderr.contains("GPU is metadata on the local path"),
        "the local executor must disclose that GPU is metadata locally:\n{stderr}"
    );
    assert!(
        stderr.contains("resource_groups"),
        "the warning must name the enforced local mechanism:\n{stderr}"
    );
    assert!(
        dir.path().join("model.pt").exists(),
        "the rule must still have run"
    );
}

#[test]
fn local_run_warns_for_gpu_spec_too() {
    // Arrange: the detailed spec form takes the same local path.
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        "[rules.resources.gpu_spec]\ncount = 2\nmodel = \"A100\"\n",
    );

    // Act
    let (code, _stdout, stderr) = run(dir.path(), &["run", "wf.oxoflow"]);

    // Assert
    assert_eq!(code, 0, "local run must still execute:\n{stderr}");
    assert!(
        stderr.contains("GPU is metadata on the local path"),
        "gpu_spec must trigger the same disclosure:\n{stderr}"
    );
}

#[test]
fn local_run_with_max_gpus_suppresses_the_metadata_warning() {
    // Issue #1486 D1: once a local capacity pool is enabled, GPU demand IS a
    // scheduling constraint — the "GPU is metadata" advisory would be false.
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), "[rules.resources]\ngpu = 1\n");

    let (code, _stdout, stderr) = run(dir.path(), &["run", "wf.oxoflow", "--max-gpus", "1"]);

    assert_eq!(code, 0, "the capped run must still execute:\n{stderr}");
    assert!(
        !stderr.contains("GPU is metadata on the local path"),
        "an enabled local GPU capacity must suppress the metadata advisory:\n{stderr}"
    );
    assert!(
        dir.path().join("model.pt").exists(),
        "the rule must still have run"
    );
}

#[test]
fn lint_reports_w044_for_gpu_declarations() {
    // Arrange
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), "[rules.resources]\ngpu = 1\n");

    // Act
    let (code, stdout, stderr) = run(dir.path(), &["lint", "wf.oxoflow"]);

    // Assert
    let combined = format!("{stdout}\n{stderr}");
    assert_eq!(
        code, 0,
        "lint warnings do not fail without --strict:\n{combined}"
    );
    assert!(
        combined.contains("W044"),
        "lint must flag the non-enforced GPU declaration:\n{combined}"
    );
    assert!(
        combined.contains("resource_groups"),
        "W044's hint must name the enforced local mechanism:\n{combined}"
    );
    assert!(
        combined.contains("--max-gpus"),
        "W044's hint must name the capacity-level local mechanism:\n{combined}"
    );
}

/// Issue #1486 review finding 7: W044 is advisory. A cluster-targeted GPU
/// workflow must keep `lint --strict` at exit 0; only Warnings fail strict.
#[test]
fn lint_strict_does_not_fail_on_the_gpu_advisory() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("strict.oxoflow"),
        r#"
[workflow]
name = "gpu-strict"
description = "GPU advisory strict-mode check"
author = "test"

[[rules]]
name = "train"
description = "Write a model"
output = ["model.pt"]
log = "logs/train.log"
target = true
shell = "echo trained > model.pt"

[rules.resources]
gpu = 1
"#,
    )
    .unwrap();

    let (code, stdout, stderr) = run(dir.path(), &["lint", "strict.oxoflow", "--strict"]);
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        combined.contains("W044"),
        "the advisory must still be reported:\n{combined}"
    );
    assert_eq!(
        code, 0,
        "an info-level W044 must not fail `lint --strict`:\n{combined}"
    );
}
