//! Issue #1486 A1/E2 — script-file content is part of the rule identity.
//!
//! A1: the rule fingerprint folded only the `script` PATH, so an in-place
//! body edit left a completed rule "already completed" forever. The same
//! issue's E2 asks for the plan-time companion: `validate` must reject a
//! declared script file that does not exist (lint mirrors it as W045), and
//! the workflow lock pins script content (LOCK-008).

mod common;
use common::oxo_flow_cmd;

use std::fs;
use std::path::{Path, PathBuf};

const WORKFLOW: &str = r#"[workflow]
name = "script-invalidation"
version = "1.0.0"

[[rules]]
name = "gen"
output = ["out.txt"]
script = "scripts/gen.sh"
"#;

fn write_workflow(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir.join("scripts")).unwrap();
    fs::write(dir.join("scripts/gen.sh"), "#!/bin/sh\necho V1 > out.txt\n").unwrap();
    let workflow = dir.join("wf.oxoflow");
    fs::write(&workflow, WORKFLOW).unwrap();
    workflow
}

fn run(dir: &Path, args: &[&str]) -> std::process::Output {
    oxo_flow_cmd().args(args).current_dir(dir).output().unwrap()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn checkpoint_fingerprint(dir: &Path) -> String {
    let text = fs::read_to_string(dir.join(".oxo-flow/checkpoint.json")).unwrap();
    let checkpoint: serde_json::Value = serde_json::from_str(&text).unwrap();
    checkpoint["rule_fingerprints"]["gen"]
        .as_str()
        .expect("the rule fingerprint is recorded")
        .to_string()
}

/// A1 end to end: an unchanged script keeps the completed rule skipped, and
/// an in-place body edit invalidates + re-executes it (the old output must
/// not survive).
#[test]
fn edited_script_body_invalidates_completed_rule() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path());

    let first = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(first.status.success(), "run 1 failed: {}", stderr(&first));
    assert!(stderr(&first).contains("1 succeeded"), "{}", stderr(&first));
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "V1\n"
    );
    let fingerprint_before = checkpoint_fingerprint(dir.path());

    // Unchanged script: the completed rule is reused, not re-executed.
    let second = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(second.status.success(), "run 2 failed: {}", stderr(&second));
    assert!(
        stderr(&second).contains("already completed"),
        "an unchanged script must keep the rule completed: {}",
        stderr(&second)
    );
    assert!(
        !stderr(&second).contains("1 succeeded"),
        "run 2 must not execute the rule: {}",
        stderr(&second)
    );
    assert_eq!(checkpoint_fingerprint(dir.path()), fingerprint_before);

    // In-place edit: the fingerprint must move and the rule re-execute.
    fs::write(
        dir.path().join("scripts/gen.sh"),
        "#!/bin/sh\necho V2-EDITED > out.txt\n",
    )
    .unwrap();
    let third = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(third.status.success(), "run 3 failed: {}", stderr(&third));
    assert!(
        stderr(&third).contains("rule definition changed"),
        "the script edit must be reported as a rule-definition change: {}",
        stderr(&third)
    );
    assert!(
        stderr(&third).contains("1 succeeded"),
        "the edited script must re-execute the rule: {}",
        stderr(&third)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "V2-EDITED\n",
        "the re-executed rule must produce the edited script's output"
    );
    assert_ne!(
        checkpoint_fingerprint(dir.path()),
        fingerprint_before,
        "the persisted fingerprint must follow the script content"
    );
}

/// E2: `validate` fails a missing declared script as a hard error (E025, the
/// severity the catalog gives a missing pixi manifest) and `lint` mirrors it
/// as W045; the present-script case stays clean.
#[test]
fn missing_script_is_a_plan_time_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scripts")).unwrap();
    let workflow = dir.path().join("wf.oxoflow");
    fs::write(
        &workflow,
        WORKFLOW.replace("scripts/gen.sh", "scripts/does_not_exist.sh"),
    )
    .unwrap();

    let validate = run(dir.path(), &["validate", "wf.oxoflow", "--json"]);
    assert!(
        !validate.status.success(),
        "validate must fail a missing script: {}",
        stderr(&validate)
    );
    let document: serde_json::Value = serde_json::from_str(&stdout(&validate)).unwrap();
    let errors = document["errors"].as_array().expect("errors array");
    assert!(
        errors.iter().any(|error| error["code"] == "E025"
            && error["rule"] == "gen"
            && error["message"]
                .as_str()
                .is_some_and(|message| message.contains("scripts/does_not_exist.sh"))),
        "missing script must be E025 naming rule+path: {document}"
    );

    let lint = run(dir.path(), &["lint", "wf.oxoflow", "--json"]);
    assert!(
        lint.status.success(),
        "a warning-only lint stays exit 0: {}",
        stderr(&lint)
    );
    let document: serde_json::Value = serde_json::from_str(&stdout(&lint)).unwrap();
    assert!(
        document["diagnostics"]
            .as_array()
            .is_some_and(|diagnostics| diagnostics
                .iter()
                .any(|diagnostic| { diagnostic["code"] == "W045" && diagnostic["rule"] == "gen" })),
        "lint must mirror the missing script as W045: {document}"
    );

    // `test` (no --deep) runs the plan-time gate and fails at step 1.
    let test = run(dir.path(), &["test", "wf.oxoflow"]);
    assert!(
        !test.status.success(),
        "test without --deep must fail a missing script: {}",
        stderr(&test)
    );
    assert!(
        stderr(&test).contains("E025"),
        "the composed validation step reports E025: {}",
        stderr(&test)
    );

    // `test --deep` leaves script existence to D001 (workdir-aware, and it
    // also scans shell interpreter invocations); E025 must not preempt it.
    let test_deep = run(dir.path(), &["test", "wf.oxoflow", "--deep"]);
    assert!(
        !test_deep.status.success(),
        "test --deep must fail a missing script: {}",
        stderr(&test_deep)
    );
    assert!(
        stderr(&test_deep).contains("[D001]"),
        "the deep check owns the missing-script finding: {}",
        stderr(&test_deep)
    );
    assert!(
        !stderr(&test_deep).contains("[E025]"),
        "the composed validation step must not preempt D001: {}",
        stderr(&test_deep)
    );

    // A fragment validated with --as-include may reference files supplied by
    // the parent: the existence gate is skipped, like E019/W020.
    let as_include = run(dir.path(), &["validate", "wf.oxoflow", "--as-include"]);
    assert!(
        as_include.status.success(),
        "--as-include must skip the missing-script gate: {}",
        stderr(&as_include)
    );

    // Present script: the same workflow validates clean and lint stops
    // reporting W045.
    fs::write(dir.path().join("scripts/does_not_exist.sh"), "#!/bin/sh\n").unwrap();
    let validate = run(dir.path(), &["validate", "wf.oxoflow"]);
    assert!(
        validate.status.success(),
        "a present script must validate: {}",
        stderr(&validate)
    );
    assert!(!stderr(&validate).contains("E025"), "{}", stderr(&validate));
    let lint = run(dir.path(), &["lint", "wf.oxoflow"]);
    assert!(!stderr(&lint).contains("W045"), "{}", stderr(&lint));
}

/// HIGH review: an interpreter-prefixed declaration (`bash scripts/gen.sh`)
/// executes the argument, so the fingerprint and lock must follow that file —
/// editing it re-executes the rule and fails the lock (regeneration verifies
/// clean; no permanent `unresolved` on the `bash` token).
#[test]
fn interpreter_prefixed_script_edit_invalidates_and_lock_pins() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scripts")).unwrap();
    fs::write(
        dir.path().join("scripts/gen.sh"),
        "#!/bin/sh\necho V1 > out.txt\n",
    )
    .unwrap();
    let workflow = dir.path().join("wf.oxoflow");
    fs::write(
        &workflow,
        WORKFLOW.replace("scripts/gen.sh", "bash scripts/gen.sh"),
    )
    .unwrap();

    let run1 = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(run1.status.success(), "{}", stderr(&run1));
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "V1\n"
    );
    let skipped = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(
        stderr(&skipped).contains("already completed"),
        "{}",
        stderr(&skipped)
    );

    let lock = run(dir.path(), &["lock", "wf.oxoflow"]);
    assert_eq!(
        lock.status.code(),
        Some(0),
        "lock generation must succeed: {}",
        stderr(&lock)
    );
    let lock_text = fs::read_to_string(dir.path().join("oxo-flow.lock")).unwrap();
    assert!(
        lock_text.contains("\"declared\": \"scripts/gen.sh\""),
        "the lock must pin the interpreter's script file, not the interpreter: {lock_text}"
    );
    assert!(
        !lock_text.contains("unresolved"),
        "a readable interpreter-prefixed script must never pin unresolved: {lock_text}"
    );

    fs::write(
        dir.path().join("scripts/gen.sh"),
        "#!/bin/sh\necho V2-EDITED > out.txt\n",
    )
    .unwrap();
    let drift = run(dir.path(), &["lock", "--check", "wf.oxoflow"]);
    assert_eq!(
        drift.status.code(),
        Some(2),
        "editing the resolved script must fail the check: {}",
        stderr(&drift)
    );
    assert!(stderr(&drift).contains("LOCK-008"), "{}", stderr(&drift));

    let rerun = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(rerun.status.success(), "{}", stderr(&rerun));
    assert!(
        stderr(&rerun).contains("rule definition changed"),
        "{}",
        stderr(&rerun)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "V2-EDITED\n"
    );

    // Regeneration pins the new content and checks clean.
    assert_eq!(
        run(dir.path(), &["lock", "wf.oxoflow"]).status.code(),
        Some(0)
    );
    let clean = run(dir.path(), &["lock", "--check", "wf.oxoflow"]);
    assert_eq!(clean.status.code(), Some(0), "{}", stderr(&clean));
}

/// MEDIUM review: a shell-expanded script token (`$PWD/…`) executes today;
/// it must not hard-fail `validate`/`lint`, must not receive a content tag,
/// and must be omitted (not pinned `unresolved`) in the lock so a working
/// workflow is never blocked forever.
#[test]
fn dynamic_script_path_is_not_hard_failed_or_pinned() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("scripts")).unwrap();
    fs::write(
        dir.path().join("scripts/gen.sh"),
        "#!/bin/sh\necho V1 > out.txt\n",
    )
    .unwrap();
    let workflow = dir.path().join("wf.oxoflow");
    fs::write(
        &workflow,
        WORKFLOW.replace("scripts/gen.sh", "$PWD/scripts/gen.sh"),
    )
    .unwrap();

    let validate = run(dir.path(), &["validate", "wf.oxoflow"]);
    assert!(
        validate.status.success(),
        "a dynamic script token must not be a plan-time error: {}",
        stderr(&validate)
    );
    let lint = run(dir.path(), &["lint", "wf.oxoflow"]);
    assert!(
        !stderr(&lint).contains("W045"),
        "a dynamic script token must not warn W045: {}",
        stderr(&lint)
    );

    let run1 = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(
        run1.status.success(),
        "the shell-expanded script must execute: {}",
        stderr(&run1)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "V1\n"
    );

    assert_eq!(
        run(dir.path(), &["lock", "wf.oxoflow"]).status.code(),
        Some(0)
    );
    let lock_text = fs::read_to_string(dir.path().join("oxo-flow.lock")).unwrap();
    assert!(
        !lock_text.contains("\"script\""),
        "a dynamic script path must not be pinned (and must not be unresolved): {lock_text}"
    );
    assert!(!lock_text.contains("unresolved"), "{lock_text}");
    let check = run(dir.path(), &["lock", "--check", "wf.oxoflow"]);
    assert_eq!(check.status.code(), Some(0), "{}", stderr(&check));
}

/// MEDIUM review: a version-suffixed, PATH-resolved interpreter
/// (`python3.11 scripts/gen.sh`) must resolve to the script file — editing it
/// invalidates the rule and the lock pins the script (relock clean, no
/// unresolved). A fake interpreter keeps the probe hermetic.
#[cfg(unix)]
#[test]
fn version_suffixed_interpreter_pins_the_script() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("bin")).unwrap();
    let script = dir.path().join("scripts/gen.sh");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(&script, "#!/bin/sh\necho V1 > out.txt\n").unwrap();
    let fake = dir.path().join("bin/python3.11");
    fs::write(&fake, "#!/bin/sh\nexec sh \"$@\"\n").unwrap();
    let mut mode = fs::metadata(&fake).unwrap().permissions();
    mode.set_mode(0o755);
    fs::set_permissions(&fake, mode).unwrap();
    let workflow = dir.path().join("wf.oxoflow");
    fs::write(
        &workflow,
        WORKFLOW.replace("scripts/gen.sh", "python3.11 scripts/gen.sh"),
    )
    .unwrap();

    let path = format!(
        "{}:{}",
        dir.path().join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let with_path = |args: &[&str]| {
        oxo_flow_cmd()
            .env("PATH", &path)
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap()
    };

    let run1 = with_path(&["run", "wf.oxoflow"]);
    assert!(
        run1.status.success(),
        "the version-suffixed interpreter must execute the script: {}",
        stderr(&run1)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "V1\n"
    );
    let skipped = with_path(&["run", "wf.oxoflow"]);
    assert!(
        stderr(&skipped).contains("already completed"),
        "{}",
        stderr(&skipped)
    );

    assert_eq!(with_path(&["lock", "wf.oxoflow"]).status.code(), Some(0));
    let lock_text = fs::read_to_string(dir.path().join("oxo-flow.lock")).unwrap();
    assert!(
        lock_text.contains("\"declared\": \"scripts/gen.sh\""),
        "the lock must pin the script, not the versioned interpreter: {lock_text}"
    );
    assert!(!lock_text.contains("unresolved"), "{lock_text}");

    fs::write(&script, "#!/bin/sh\necho V2-EDITED > out.txt\n").unwrap();
    let drift = with_path(&["lock", "--check", "wf.oxoflow"]);
    assert_eq!(drift.status.code(), Some(2), "{}", stderr(&drift));
    assert!(stderr(&drift).contains("LOCK-008"), "{}", stderr(&drift));

    let rerun = with_path(&["run", "wf.oxoflow"]);
    assert!(rerun.status.success(), "{}", stderr(&rerun));
    assert!(
        stderr(&rerun).contains("rule definition changed"),
        "{}",
        stderr(&rerun)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "V2-EDITED\n"
    );

    assert_eq!(with_path(&["lock", "wf.oxoflow"]).status.code(), Some(0));
    let clean = with_path(&["lock", "--check", "wf.oxoflow"]);
    assert_eq!(clean.status.code(), Some(0), "{}", stderr(&clean));
}

/// A1's CI-gate companion: the workflow lock pins the script's content, so
/// `lock --check` and `run --locked` refuse an in-place edit (LOCK-008)
/// instead of reporting the workflow unchanged.
#[test]
fn edited_script_body_is_lock_drift() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path());

    let run1 = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(run1.status.success(), "{}", stderr(&run1));

    let lock = run(dir.path(), &["lock", "wf.oxoflow"]);
    assert_eq!(
        lock.status.code(),
        Some(0),
        "lock generation must succeed: {}",
        stderr(&lock)
    );
    let lock_text = fs::read_to_string(dir.path().join("oxo-flow.lock")).unwrap();
    assert!(
        lock_text.contains("\"script\"") && lock_text.contains("content_sha256"),
        "the lock must pin the script content: {lock_text}"
    );

    let clean = run(dir.path(), &["lock", "--check", "wf.oxoflow"]);
    assert_eq!(
        clean.status.code(),
        Some(0),
        "an unchanged script checks clean: {}",
        stderr(&clean)
    );

    // In-place edit → the lock gate,
    fs::write(
        dir.path().join("scripts/gen.sh"),
        "#!/bin/sh\necho V2-EDITED > out.txt\n",
    )
    .unwrap();
    let drift = run(dir.path(), &["lock", "--check", "wf.oxoflow"]);
    assert_eq!(
        drift.status.code(),
        Some(2),
        "script drift must fail the check: {}",
        stderr(&drift)
    );
    assert!(
        stderr(&drift).contains("LOCK-008"),
        "the drift code names script content: {}",
        stderr(&drift)
    );

    // Enforcement fails closed before any rule executes; the stale output
    // survives untouched because the rule never ran.
    let locked = run(dir.path(), &["run", "--locked", "wf.oxoflow"]);
    assert!(
        !locked.status.success(),
        "run --locked must refuse the edited script: {}",
        stderr(&locked)
    );
    assert!(
        stderr(&locked).contains("LOCK-008"),
        "run --locked names LOCK-008: {}",
        stderr(&locked)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "V1\n"
    );

    // Regenerating the lock accepts the reviewed edit.
    assert_eq!(
        run(dir.path(), &["lock", "wf.oxoflow"]).status.code(),
        Some(0)
    );
    assert_eq!(
        run(dir.path(), &["lock", "--check", "wf.oxoflow"])
            .status
            .code(),
        Some(0),
        "a regenerated lock checks clean"
    );
}

/// Issue #1623: an interpreter-led declaration (`python scripts/gen.py …`)
/// ran with a separate `--workdir` used to root the WHOLE declaration, so
/// the shell tried to execute `<workflow_root>/python` and exited 127. The
/// executor must anchor only the script-path token, leaving the interpreter
/// prefix and arguments intact. A fake `python` on PATH keeps the probe
/// hermetic while exercising the real executor/shell path.
#[cfg(unix)]
#[test]
fn interpreter_led_script_runs_with_a_custom_workdir() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    let work = root.path().join("work");
    fs::create_dir_all(repo.join("scripts")).unwrap();
    fs::create_dir_all(repo.join("bin")).unwrap();
    fs::create_dir_all(&work).unwrap();

    fs::write(
        repo.join("scripts/gen.py"),
        "#!/bin/sh\necho \"ran $1\" > \"$2\"\necho \"done $1\"\n",
    )
    .unwrap();
    fs::write(
        repo.join("scripts/helper.sh"),
        "#!/bin/sh\necho \"bash ran $1\" > \"$1\"\n",
    )
    .unwrap();
    fs::write(
        repo.join("scripts/a(1).py"),
        "#!/bin/sh\necho \"quoted ran $1\" > \"$1\"\n",
    )
    .unwrap();
    let bare_r = repo.join("scripts/R");
    fs::write(&bare_r, "#!/bin/sh\necho \"native ran $1\" > \"$1\"\n").unwrap();
    let mut r_mode = fs::metadata(&bare_r).unwrap().permissions();
    r_mode.set_mode(0o755);
    fs::set_permissions(&bare_r, r_mode).unwrap();
    let fake_python = repo.join("bin/python");
    fs::write(&fake_python, "#!/bin/sh\nexec sh \"$@\"\n").unwrap();
    let mut mode = fs::metadata(&fake_python).unwrap().permissions();
    mode.set_mode(0o755);
    fs::set_permissions(&fake_python, mode).unwrap();

    let workflow = repo.join("wf.oxoflow");
    fs::write(
        &workflow,
        r#"[workflow]
name = "interpreter-led-workdir"
version = "1.0.0"

[[rules]]
name = "gen"
output = ["out.txt"]
log = "gen.log"
script = "python scripts/gen.py filter {output[0]} > {log} 2>&1"

[[rules]]
name = "helper"
output = ["helper.txt"]
script = "bash scripts/helper.sh {output[0]}"

[[rules]]
name = "quoted"
output = ["quoted.txt"]
script = "python \"scripts/a(1).py\" {output[0]}"

[[rules]]
name = "native"
output = ["native/out.txt"]
script = "scripts/R {output[0]}"
"#,
    )
    .unwrap();

    // Static validation still agrees with the interpreter-led resolver.
    let validate = oxo_flow_cmd()
        .args(["validate", "wf.oxoflow"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(
        validate.status.success(),
        "validate must accept the interpreter-led declaration: {}",
        stderr(&validate)
    );

    let path = format!(
        "{}:{}",
        repo.join("bin").display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run1 = oxo_flow_cmd()
        .env("PATH", &path)
        .args(["run", "wf.oxoflow", "--workdir", work.to_str().unwrap()])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(
        run1.status.success(),
        "interpreter-led script must run with a custom workdir: {}",
        stderr(&run1)
    );
    assert!(
        !stderr(&run1).contains("No such file or directory"),
        "the interpreter prefix must not become a path: {}",
        stderr(&run1)
    );
    assert_eq!(
        fs::read_to_string(work.join("out.txt")).unwrap(),
        "ran filter\n",
        "the script must run from the workflow-anchored path and write into the workdir"
    );
    assert_eq!(
        fs::read_to_string(work.join("gen.log")).unwrap(),
        "done filter\n",
        "arguments and {{log}} rendering must survive untouched: {}",
        stderr(&run1)
    );
    assert_eq!(
        fs::read_to_string(work.join("helper.txt")).unwrap(),
        "bash ran helper.txt\n",
        "a real shell interpreter-led declaration must run too: {}",
        stderr(&run1)
    );
    assert_eq!(
        fs::read_to_string(work.join("quoted.txt")).unwrap(),
        "quoted ran quoted.txt\n",
        "quoted literal script paths must anchor as one shell word: {}",
        stderr(&run1)
    );
    assert_eq!(
        fs::read_to_string(work.join("native/out.txt")).unwrap(),
        "native ran native/out.txt\n",
        "a bare script named like an interpreter must anchor as a script path: {}",
        stderr(&run1)
    );
}
