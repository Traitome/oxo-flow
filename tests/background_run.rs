//! Background-run integration tests (issue #158 idea 1).
//!
//! `run --background` / `resume --background` must return immediately with
//! exit 0 while a DETACHED child runs the workflow to completion: the pid
//! file lands in the workdir, the run log carries the version header (the
//! child's tracing tee works), the checkpoint reflects the completed rules,
//! and the child process is gone once the run finishes.
//!
//! Kept in a dedicated crate so parallel sessions can own the other
//! integration-test files independently (each integration-test crate
//! compiles and links on its own).

mod common;
use common::oxo_flow_cmd;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

// ─── helpers ───────────────────────────────────────────────────────────

/// Poll `cond` every 500ms until it returns true or `timeout` elapses.
fn wait_until(timeout: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    cond()
}

/// Wait for a detached child process to exit. A completed background run can
/// write its checkpoint just before the child finishes shutting down (and
/// before it is reaped), so a single probe right after `wait_until` races.
fn wait_until_process_gone(pid: u32, timeout: Duration) -> bool {
    wait_until(timeout, || !process_alive(pid))
}

/// Whether a process with the given pid currently exists (and is not a
/// zombie). `ps -p` on Unix; `tasklist` on Windows. A failing probe is an
/// environment error, not evidence of death — panicking keeps a flaky
/// `ps` from being misread as "the child exited".
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    let status = std::process::Command::new("ps")
        .args(["-p", &pid.to_string()])
        .status()
        .expect("spawn `ps -p`");
    status.success()
}

#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    let status = std::process::Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}")])
        .status()
        .expect("spawn `tasklist`");
    status.success()
}

/// Read and parse the background pid file.
fn read_pid_file(dir: &std::path::Path) -> u32 {
    let text = fs::read_to_string(dir.join(".oxo-flow/background.pid"))
        .expect("background.pid must be written by the foreground process");
    text.trim()
        .parse()
        .expect("background.pid must contain a numeric pid")
}

/// Whether the checkpoint records `rule` as completed.
fn checkpoint_completed(dir: &std::path::Path, rule: &str) -> bool {
    let Ok(text) = fs::read_to_string(dir.join(".oxo-flow/checkpoint.json")) else {
        return false;
    };
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(&text) else {
        return false;
    };
    doc["completed_rules"]
        .as_array()
        .map(|rules| rules.iter().any(|r| r == rule))
        .unwrap_or(false)
}

/// A workflow whose single rule sleeps briefly so the detached child is
/// provably alive right after the foreground returns, then writes out.txt.
fn trivial_workflow(dir: &std::path::Path, name: &str) -> PathBuf {
    let wf = dir.join(format!("{name}.oxoflow"));
    fs::write(
        &wf,
        format!(
            "[workflow]\nname = \"{name}\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\nshell = \"sleep 1 && echo hi > {{output}}\"\n"
        ),
    )
    .unwrap();
    wf
}

// ─── run --background (issue #158 idea 1) ──────────────────────────────

/// The foreground invocation must exit 0 almost immediately (it only spawns
/// the detached child), the pid file must name a process that is alive right
/// after the spawn, and the workflow must complete in the background — the
/// checkpoint records the rule and out.txt exists. Once complete, the child
/// process is gone.
#[test]
fn cli_run_background_returns_immediately_and_completes() {
    let dir = tempfile::tempdir().unwrap();
    let wf = trivial_workflow(dir.path(), "bg");

    let started = Instant::now();
    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--background"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let elapsed = started.elapsed();

    assert!(
        output.status.success(),
        "foreground run --background must exit 0: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "foreground must return immediately (took {elapsed:?}), not run the workflow"
    );
    assert!(
        output.stdout.is_empty(),
        "a background run must not emit the run's stdout from the foreground"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("started in background (pid"),
        "summary must announce the background pid, got: {stderr}"
    );
    assert!(
        stderr.contains("oxo-flow status"),
        "summary must name the monitoring command, got: {stderr}"
    );

    // The pid file names a live process right after the spawn (the rule
    // sleeps 1s, so the child cannot have finished yet).
    let pid = read_pid_file(dir.path());
    assert!(
        process_alive(pid),
        "child pid {pid} must be alive right after the foreground returns"
    );

    // … and the workflow completes in the background.
    assert!(
        wait_until(Duration::from_secs(60), || {
            dir.path().join("out.txt").exists() && checkpoint_completed(dir.path(), "gen")
        }),
        "workflow must complete in the background within 60s (child {pid} alive: {})",
        process_alive(pid)
    );

    // Once complete, the child process is gone. The checkpoint can land just
    // before the child finishes shutting down (and before it is reaped), so
    // poll instead of probing once (issue #1909).
    assert!(
        wait_until_process_gone(pid, Duration::from_secs(30)),
        "child pid {pid} must be gone after the background run completes"
    );
}

// ─── resume --background (issue #158 idea 1) ───────────────────────────

/// A failed run leaves the checkpoint; after the failure cause is fixed,
/// `resume <checkpoint> --background` must complete the remaining rules in
/// the background: foreground exits 0 immediately, both rules complete, and
/// the child process is gone afterwards.
#[test]
fn cli_resume_background_completes_remaining_rule() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("bgres.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"bgres\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"step1\"\noutput = [\"out1.txt\"]\nshell = \"test -f go.txt && echo ok > {output} || { echo 'step1 needs go.txt'; exit 1; }\"\n\n[[rules]]\nname = \"step2\"\noutput = [\"out2.txt\"]\nshell = \"echo done > {output}\"\ndepends_on = [\"step1\"]\n",
    )
    .unwrap();

    // First run fails at step1 (go.txt absent); step2 never runs.
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .code(1);
    assert!(
        !dir.path().join("out2.txt").exists(),
        "step2 must not run while step1 failed"
    );

    // Fix the condition, then resume in the background.
    fs::write(dir.path().join("go.txt"), "go\n").unwrap();
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    let started = Instant::now();
    let output = oxo_flow_cmd()
        .args(["resume", checkpoint.to_str().unwrap(), "--background"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let elapsed = started.elapsed();

    assert!(
        output.status.success(),
        "foreground resume --background must exit 0: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "foreground resume must return immediately (took {elapsed:?})"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("started in background (pid"),
        "resume summary must announce the background pid"
    );

    let pid = read_pid_file(dir.path());
    assert!(
        process_alive(pid),
        "child pid {pid} must be alive right after the foreground returns"
    );

    assert!(
        wait_until(Duration::from_secs(60), || {
            dir.path().join("out2.txt").exists()
                && checkpoint_completed(dir.path(), "step1")
                && checkpoint_completed(dir.path(), "step2")
        }),
        "resume must complete both rules in the background within 60s (child {pid} alive: {})",
        process_alive(pid)
    );
    assert!(
        wait_until_process_gone(pid, Duration::from_secs(30)),
        "child pid {pid} must be gone after the resumed background run completes"
    );
}

// ─── pid file + run log (child tee) ────────────────────────────────────

/// The pid file lives at `<workdir>/.oxo-flow/background.pid` while the
/// detached child runs and is removed when it exits; the run log — written by
/// the CHILD's tracing tee, not the foreground — carries the version header
/// naming the workflow.
#[test]
fn cli_run_background_pid_file_and_log() {
    let dir = tempfile::tempdir().unwrap();
    let wf = trivial_workflow(dir.path(), "bgl");

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--background"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    // The foreground names the detached child's pid (the file itself is
    // short-lived, so asserting its existence here would be racy).
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("started in background (pid"),
        "the background summary must name the child pid: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    assert!(
        wait_until(Duration::from_secs(60), || checkpoint_completed(
            dir.path(),
            "gen"
        )),
        "workflow must complete in the background within 60s"
    );

    // Pid file: removed once the child exits (the guard owns the cleanup) —
    // a stale file would make a later run read a dead/reused pid.
    let pid_path = dir.path().join(".oxo-flow/background.pid");
    assert!(
        wait_until(Duration::from_secs(10), || !pid_path.exists()),
        "background.pid must be removed after the background run completes"
    );

    // Run log: the child's tracing tee wrote the version header.
    let log = fs::read_to_string(dir.path().join(".oxo-flow/logs/oxo-flow.log"))
        .expect("the child's run log must exist");
    assert!(
        log.contains("oxo-flow run log"),
        "run log must carry the header, got: {log}"
    );
    assert!(
        log.contains("oxo-flow: v"),
        "run log must carry the version header, got: {log}"
    );
    assert!(
        log.contains("workflow_name: bgl"),
        "run log must name the workflow, got: {log}"
    );
}

// ─── --background combined with --json ─────────────────────────────────

/// `--background` + `--json` is rejected: the foreground only launches the
/// detached child, so there is no run summary to emit — the combination used
/// to exit 0 with empty stdout, which a JSON consumer reads as a malformed
/// document (audit finding).
#[test]
fn cli_run_background_rejects_json() {
    let dir = tempfile::tempdir().unwrap();
    let wf = trivial_workflow(dir.path(), "bgj");

    let output = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--background", "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();

    assert!(
        !output.status.success(),
        "--background --json must fail fast, not exit 0 with empty stdout"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--background") && stderr.contains("--json"),
        "the error must name both flags: {stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "a rejected invocation must not emit a document"
    );
    // Nothing was launched: no checkpoint appears.
    assert!(
        !checkpoint_completed(dir.path(), "gen"),
        "a rejected invocation must not start the run"
    );
}

/// Issue #1746: `resume --background` + `--json` must be rejected with the
/// same shape as `run --background`, naming `resume` — it used to detach and
/// exit 0 with zero bytes on stdout.
#[test]
fn cli_resume_background_rejects_json() {
    let dir = tempfile::tempdir().unwrap();
    let wf = trivial_workflow(dir.path(), "bgrj");
    // Produce a real checkpoint first so the invocation reaches the shared
    // dispatch guard with an existing resume target.
    oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .assert()
        .success();
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");

    let output = oxo_flow_cmd()
        .args([
            "resume",
            checkpoint.to_str().unwrap(),
            "--background",
            "--json",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();

    assert!(
        !output.status.success(),
        "resume --background --json must fail fast, not exit 0 with empty stdout"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("resume --background") && stderr.contains("--json"),
        "the error must name `resume --background` and `--json`: {stderr}"
    );
    assert!(
        output.stdout.is_empty(),
        "a rejected invocation must not emit a document"
    );
    assert!(
        !dir.path().join(".oxo-flow/background.pid").exists(),
        "a rejected invocation must not detach a child"
    );
}
