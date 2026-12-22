//! Issue #1678: the cross-owner duplicate-output collision warning must
//! evaluate runtime-reader `when` paths against the effective run workdir
//! (`-d`), not the workflow directory, and warn once per command.

mod common;
use common::oxo_flow_cmd;

use std::fs;
use std::path::Path;
use std::process::Output;

fn run_cmd(cwd: &Path, args: &[&str]) -> Output {
    oxo_flow_cmd()
        .args(args)
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn CLI with {args:?}: {e}"))
}

const WORKFLOW: &str = r#"
[workflow]
name = "duplicate-owner-workdir-1678"
version = "1.0.0"

[[rules]]
name = "collide"
output = ["out.txt"]
when = "wildcard.group != '' && wc_lines('counts.txt') > 0"
shell = "printf ok > out.txt"

[[sample_groups]]
name = "g1"
samples = ["S1"]

[[sample_groups]]
name = "g2"
samples = ["S1"]
"#;

fn assert_warned_once(stderr: &str, context: &str) {
    assert_eq!(
        stderr.matches("colliding output path").count(),
        1,
        "{context}: expected exactly one duplicate-owner collision warning:\n{stderr}"
    );
    assert!(
        stderr.contains("sample 'S1'") && stderr.contains("out.txt"),
        "{context}: warning must name the duplicated sample and colliding path:\n{stderr}"
    );
}

#[test]
fn duplicate_owner_warning_uses_dash_d_workdir_and_emits_once() {
    let dir = tempfile::tempdir().unwrap();
    let wf_dir = dir.path().join("wf");
    let wd = dir.path().join("wd");
    let wd_empty = dir.path().join("wd_empty");
    fs::create_dir_all(&wf_dir).unwrap();
    fs::create_dir_all(&wd).unwrap();
    fs::create_dir_all(&wd_empty).unwrap();
    fs::write(wf_dir.join("wf.oxoflow"), WORKFLOW).unwrap();

    // Workflow directory decoy: empty count file closes the gate.
    fs::write(wf_dir.join("counts.txt"), b"").unwrap();
    // Selected run workdir opens the gate.
    fs::write(wd.join("counts.txt"), "a\nb\nc\n").unwrap();
    fs::write(wd_empty.join("counts.txt"), b"").unwrap();

    // dry-run with -d must read the workdir count file and warn once.
    let out = run_cmd(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "--workdir",
            wd.to_str().unwrap(),
            "wf/wf.oxoflow",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "dry-run must succeed:\n{stderr}");
    assert_warned_once(&stderr, "dry-run -d");

    // run with -d must see the collision under the workdir, and emit the
    // warning once per command (not again from the report snapshot parse).
    let out = run_cmd(
        dir.path(),
        &[
            "run",
            "--workdir",
            wd.to_str().unwrap(),
            "wf/wf.oxoflow",
            "-j",
            "1",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run -d must succeed:\n{stderr}");
    assert_warned_once(&stderr, "run -d");

    // Non--d control: populate the workflow-directory count file; the
    // default workdir is the workflow directory and must warn.
    fs::write(wf_dir.join("counts.txt"), "a\nb\nc\n").unwrap();
    let out = run_cmd(dir.path(), &["run", "wf/wf.oxoflow", "-j", "1"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "run without -d must succeed:\n{stderr}"
    );
    assert_warned_once(&stderr, "run default workdir");

    // Reverse decoy: workflow dir has data but -d points at an empty
    // workdir, so the runtime reader must read the empty workdir and stay
    // silent (no false warning from the workflow directory).
    let out = run_cmd(
        dir.path(),
        &[
            "run",
            "--workdir",
            wd_empty.to_str().unwrap(),
            "wf/wf.oxoflow",
            "-j",
            "1",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run -d empty must succeed:\n{stderr}");
    assert!(
        !stderr.contains("colliding output path"),
        "empty -d workdir must not borrow the workflow-dir count file:\n{stderr}"
    );
}
