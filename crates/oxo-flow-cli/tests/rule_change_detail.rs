//! Issue #1719: a config-invalidated rule reports WHICH fields changed.
//!
//! - `run` prints `rule definition changed: <rule> (<fields>)` — the existing
//!   `rule definition changed: <rule>` substring stays intact.
//! - A local singularity image is content-identified (canonical path, size,
//!   mtime): switching to a different local image reports the old → new
//!   environment summary; an in-place rebuild reports `environment`.
//! - `dry-run` shows the detail both in the human plan (`changed: …`) and as
//!   an additive JSON `detail` field on the plan entry; the pinned reason
//!   text `config changed` is unchanged.

use std::path::Path;
use std::process::Command;

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

fn run_in(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = oxo()
        .args(args)
        .current_dir(dir)
        .output()
        .expect("oxo runs");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn write(dir: &Path, name: &str, content: &str) {
    let path = dir.join(name);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, content).unwrap();
}

fn shell_workflow(b_shell: &str) -> String {
    format!(
        r#"
[workflow]
name = "rule-change-detail"
version = "1.0"

[[rules]]
name = "a"
output = ["a.txt"]
shell = "echo a > a.txt"

[[rules]]
name = "b"
depends_on = ["a"]
output = ["b.txt"]
shell = "{b_shell}"
"#
    )
}

fn singularity_workflow(image: &str) -> String {
    format!(
        r#"
[workflow]
name = "rule-change-image"
version = "1.0"

[[rules]]
name = "call"
output = ["call.txt"]
shell = "echo call > call.txt"
environment = {{ singularity = "{image}", prefer = ["system", "singularity"] }}
"#
    )
}

#[test]
fn run_reports_changed_rule_field_and_dry_run_shows_detail() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", &shell_workflow("echo b > b.txt"));

    let (code, _, stderr) = run_in(dir.path(), &["run", "w.oxoflow"]);
    assert_eq!(code, 0, "first run must succeed: {stderr}");

    // Edit b's shell: the summary names the rule AND the changed field.
    write(
        dir.path(),
        "w.oxoflow",
        &shell_workflow("echo b-changed > b.txt"),
    );
    let (code, _, stderr) = run_in(dir.path(), &["run", "w.oxoflow"]);
    assert_eq!(code, 0, "second run must succeed: {stderr}");
    assert!(
        stderr.contains("rule definition changed: b (shell)"),
        "summary must report the changed field: {stderr}"
    );
}

#[test]
fn dry_run_reports_changed_detail_in_text_and_json() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", &shell_workflow("echo b > b.txt"));
    let (code, _, stderr) = run_in(dir.path(), &["run", "w.oxoflow"]);
    assert_eq!(code, 0, "first run must succeed: {stderr}");

    // Edit b's shell; dry-run does not mutate the on-disk checkpoint.
    write(
        dir.path(),
        "w.oxoflow",
        &shell_workflow("echo b-v2 > b.txt"),
    );

    let (code, _, stderr) = run_in(dir.path(), &["dry-run", "w.oxoflow"]);
    assert_eq!(code, 0, "dry-run must succeed: {stderr}");
    assert!(
        stderr.contains("changed: shell"),
        "human plan must show the changed detail: {stderr}"
    );

    let (code, stdout, stderr) = run_in(dir.path(), &["dry-run", "w.oxoflow", "--json"]);
    assert_eq!(code, 0, "dry-run --json must succeed: {stderr}");
    let parsed: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("dry-run --json stdout is not JSON ({e}): {stdout}"));
    let plan = parsed["plan"].as_array().expect("plan array");
    let entry = plan
        .iter()
        .find(|entry| entry["name"] == "b")
        .unwrap_or_else(|| panic!("rule b missing from plan: {parsed}"));
    assert_eq!(
        entry["reason"], "config changed",
        "the pinned reason text must not change: {entry}"
    );
    assert_eq!(
        entry["detail"], "shell",
        "plan entry must carry the changed-field detail: {entry}"
    );
    let unchanged = plan
        .iter()
        .find(|entry| entry["name"] == "a")
        .unwrap_or_else(|| panic!("rule a missing from plan: {parsed}"));
    assert!(
        unchanged.get("detail").is_none(),
        "an up-to-date rule must not carry a detail field: {unchanged}"
    );
}

#[test]
fn singularity_image_switch_and_rebuild_report_environment_detail() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "images/a.sif", "IMAGE-A");
    write(dir.path(), "images/b.sif", "IMAGE-B-DIFFERENT");
    write(
        dir.path(),
        "w.oxoflow",
        &singularity_workflow("images/a.sif"),
    );

    let (code, _, stderr) = run_in(dir.path(), &["run", "w.oxoflow"]);
    assert_eq!(code, 0, "first singularity run must succeed: {stderr}");

    // Switch to a different local image: old → new environment summary.
    write(
        dir.path(),
        "w.oxoflow",
        &singularity_workflow("images/b.sif"),
    );
    let (code, _, stderr) = run_in(dir.path(), &["run", "w.oxoflow"]);
    assert_eq!(code, 0, "second singularity run must succeed: {stderr}");
    assert!(
        stderr.contains("rule definition changed: call (environment: "),
        "image switch must report the environment field detail: {stderr}"
    );
    assert!(
        stderr.contains("singularity=images/a.sif") && stderr.contains("singularity=images/b.sif"),
        "image switch must report the old → new environment summary: {stderr}"
    );

    // Rebuild the SAME image path (size changes): content identity invalidates
    // the rule even though the declared path is unchanged.
    write(dir.path(), "images/b.sif", "IMAGE-B-REBUILT-LONGER");
    let (code, _, stderr) = run_in(dir.path(), &["run", "w.oxoflow"]);
    assert_eq!(code, 0, "rebuild run must succeed: {stderr}");
    assert!(
        stderr.contains("rule definition changed: call (environment)"),
        "in-place rebuild must report the environment field: {stderr}"
    );

    // An mtime-only touch (same path, same size) still moves the recorded
    // identity (canonical path + size + mtime).
    let meta = std::fs::metadata(dir.path().join("images/b.sif")).unwrap();
    let touched = filetime::FileTime::from_last_modification_time(&meta);
    filetime::set_file_mtime(
        dir.path().join("images/b.sif"),
        filetime::FileTime::from_unix_time(touched.unix_seconds() + 60, touched.nanoseconds()),
    )
    .unwrap();
    let (code, _, stderr) = run_in(dir.path(), &["run", "w.oxoflow"]);
    assert_eq!(code, 0, "touch run must succeed: {stderr}");
    assert!(
        stderr.contains("rule definition changed: call (environment)"),
        "an mtime change on the image must invalidate: {stderr}"
    );
}
