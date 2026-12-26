//! Adversarial crash / interruption matrix for checkpoint re-entry
//! (issue #1245, ROADMAP Stage 12.2).
//!
//! Each case drives the real `oxo-flow` binary through an abnormal stop and
//! then proves the RESUMED run **fails safe**: it either refuses with a clear
//! diagnostic, or re-runs the affected instance — it NEVER silently skips a
//! rule that did not actually complete.
//!
//! Covered (CI-exercisable, fast):
//!   * SIGTERM mid-run — graceful path records the in-flight rule as failed
//!     with signal evidence and flushes the checkpoint (exit 143).
//!   * SIGKILL mid-run — no flush; the checkpoint keeps the rule in `running`;
//!     the resume clears it and re-runs it (exit 137).
//!   * truncated / partially-written checkpoint — Execute refuses; the
//!     read-only preview degrades with a warning and plans everything.
//!   * unknown / older engine-version field — harmless (schema-additive):
//!     the checkpoint loads and completed rules still skip.
//!   * NEWER format version — a `checkpoint_format_version` past this
//!     engine's own: Execute refuses (`run`, `--resume-failed`, and the
//!     standalone `resume` command, the latter before its own trusting
//!     banner), the read-only preview degrades, and `status` warns
//!     (issue #1309; the one direction additive-serde cannot guard itself).
//!   * checkpoint missing a required field — treated as corrupt → refuses.
//!   * SIGKILL between a producer's child exit and its persisted terminal
//!     save (issue #1520 OPT-03 crash-ordering invariant): the dependent is
//!     never dispatched on a checkpoint that does not prove the producer
//!     finished, and the resume re-runs the producer first.
//!   * a failing dispatch-batch running-mark save aborts dispatch fail-closed
//!     (#685/#1083): no child starts under a checkpoint that cannot persist
//!     the in-flight set.
//!
//! See the `NOT_VALIDATED` list at the bottom for cases that cannot be
//! exercised in CI.

mod common;
use common::workspace_bin;

use std::path::Path;
use std::process::{Child, Command, Stdio};

fn run(dir: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(workspace_bin("oxo-flow"))
        .args(["run", "wf.oxoflow"])
        .args(extra)
        .current_dir(dir)
        .output()
        .unwrap()
}

/// Run a resume that must reach the engine, tolerating the short window in
/// which the interrupted run's forked child still holds the workdir flock
/// until it execs (CLOEXEC closes the inherited FD at exec; under load the
/// fork→exec window can outlive the parent — issue #1475). Retries only the
/// specific "workdir is locked" diagnostic, with a bounded deadline so a
/// genuinely stuck lock still fails the test.
fn run_after_lock_release(dir: &Path, extra: &[&str]) -> std::process::Output {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let out = run(dir, extra);
        let stderr = String::from_utf8_lossy(&out.stderr);
        if out.status.success() || !stderr.contains("workdir is locked") {
            return out;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "workdir lock never released: {stderr}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn cp_text(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(".oxo-flow/checkpoint.json")).unwrap()
}

fn checkpoint(dir: &Path) -> serde_json::Value {
    serde_json::from_str(&cp_text(dir)).unwrap()
}

/// Tolerant read for the polling loop: a missing/partial checkpoint file mid-run
/// is expected, so return `Null` instead of panicking.
fn checkpoint_opt(dir: &Path) -> serde_json::Value {
    std::fs::read_to_string(dir.join(".oxo-flow/checkpoint.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null)
}

/// Write a workflow: `slow` stays in flight long enough to interrupt, `quick`
/// finishes immediately. Both declare outputs so the engine validates them.
fn write_hang_workflow(dir: &Path) {
    std::fs::write(
        dir.join("wf.oxoflow"),
        "[workflow]\nname = \"crash\"\n\n\
         [[rules]]\nname = \"quick\"\noutput = [\"quick.done\"]\n\
         shell = \"echo q > quick.done\"\n\n\
         [[rules]]\nname = \"slow\"\noutput = [\"slow.done\"]\n\
         shell = \"sleep 5 && echo s > slow.done\"\n",
    )
    .unwrap();
}

/// A single fast rule — used to seed a valid checkpoint cheaply.
fn write_quick_workflow(dir: &Path) {
    std::fs::write(
        dir.join("wf.oxoflow"),
        "[workflow]\nname = \"ok\"\n\n\
         [[rules]]\nname = \"r1\"\noutput = [\"r1.done\"]\n\
         shell = \"echo x > r1.done\"\n",
    )
    .unwrap();
}

fn spawn(dir: &Path) -> Child {
    Command::new(workspace_bin("oxo-flow"))
        .args(["run", "wf.oxoflow", "-j", "2"])
        .current_dir(dir)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

fn signal(child: &Child, name: &str) {
    let ok = Command::new("kill")
        .args([name, &child.id().to_string()])
        .status()
        .is_ok_and(|s| s.success());
    assert!(ok, "failed to deliver {name}");
}

/// Poll the checkpoint until `rule` shows as running (proves the CLI is
/// mid-flight), else panic after a deadline.
fn wait_running(dir: &Path, rule: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let ck = checkpoint_opt(dir);
        let running = has(&ck, "running", rule);
        if running {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "'{rule}' never reached the running state"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn has(list: &serde_json::Value, key: &str, needle: &str) -> bool {
    list[key]
        .as_array()
        .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(needle)))
}

#[test]
fn sigterm_records_inflight_rule_failed_and_resume_reruns_it() {
    let dir = tempfile::tempdir().unwrap();
    write_hang_workflow(dir.path());

    let mut child = spawn(dir.path());
    wait_running(dir.path(), "slow");
    signal(&child, "-TERM");
    let status = child.wait().unwrap();

    // 128 + SIGTERM = 143, and the death is NOT recorded as a success.
    assert_eq!(
        status.code(),
        Some(143),
        "SIGTERM must exit 143: {status:?}"
    );
    let ck = checkpoint(dir.path());
    assert!(
        has(&ck, "failed_rules", "slow"),
        "in-flight rule must be recorded failed: {ck}"
    );
    assert!(
        !has(&ck, "completed_rules", "slow"),
        "the interrupted rule must NOT be marked completed"
    );
    assert!(
        !dir.path().join("slow.done").exists(),
        "the interrupted rule must not leave a completed output"
    );

    // `slow` is now a failed rule — `--resume-failed` must re-run it. The
    // killed run's forked child may still hold the flock until it execs.
    let out = run_after_lock_release(dir.path(), &["--resume-failed"]);
    assert!(
        out.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        dir.path().join("slow.done").exists(),
        "the affected rule must actually re-run on resume"
    );
}

#[test]
fn sigkill_leaves_running_mark_and_resume_reruns_it() {
    use std::os::unix::process::ExitStatusExt;
    let dir = tempfile::tempdir().unwrap();
    write_hang_workflow(dir.path());

    let mut child = spawn(dir.path());
    wait_running(dir.path(), "slow");
    signal(&child, "-KILL");
    let status = child.wait().unwrap();

    // Killed by SIGKILL (no exit code), no graceful flush.
    assert_eq!(status.code(), None, "SIGKILL must not yield an exit code");
    assert_eq!(status.signal(), Some(9), "must die by SIGKILL: {status:?}");

    // The rule the engine was mid-spawn on survives as `running`.
    let ck = checkpoint(dir.path());
    assert!(
        has(&ck, "running", "slow"),
        "the in-flight rule must persist in `running` (no flush): {ck}"
    );

    // Resume: the stale `running` entry is cleared and the rule re-runs —
    // it is NEVER silently treated as completed. The SIGKILL may still leave
    // a forked child holding the flock until it execs (issue #1475).
    let out = run_after_lock_release(dir.path(), &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("died with it and will re-run"),
        "resume must narrate the stale in-flight rule: {stderr}"
    );
    assert!(dir.path().join("slow.done").exists(), "slow must re-run");
}

#[test]
fn truncated_checkpoint_refuses_execute_and_degrades_preview() {
    let dir = tempfile::tempdir().unwrap();
    write_quick_workflow(dir.path());
    let out = run(dir.path(), &[]);
    assert!(out.status.success());
    // Truncate the checkpoint mid-file — the crash class the atomic rename
    // guards against, but a merged/edited file can still hit.
    let good = cp_text(dir.path());
    std::fs::write(
        dir.path().join(".oxo-flow/checkpoint.json"),
        &good[..good.len() / 3],
    )
    .unwrap();

    // Execute: fail safe — refuse, never silently re-run everything.
    let out = run(dir.path(), &[]);
    assert!(
        !out.status.success(),
        "Execute must refuse a corrupt checkpoint"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("corrupt") && stderr.contains("refusing to start"),
        "must name the corruption and refuse: {stderr}"
    );

    // Read-only preview: degrade with a warning, keep dry-run usable.
    let out = Command::new(workspace_bin("oxo-flow"))
        .args(["dry-run", "wf.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "dry-run must still succeed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("corrupt") && stderr.contains("never completed"),
        "preview must warn and plan everything: {stderr}"
    );
}

#[test]
fn unknown_and_missing_fields_are_handled_fail_safe() {
    let dir = tempfile::tempdir().unwrap();
    write_quick_workflow(dir.path());
    let out = run(dir.path(), &[]);
    assert!(out.status.success());

    // Unknown / older engine-version fields: schema-additive → harmless.
    let mut ck: serde_json::Value = checkpoint(dir.path());
    ck["engine_version"] = serde_json::json!("0.0.1-ancient");
    ck["schema_version"] = serde_json::json!(1);
    std::fs::write(
        dir.path().join(".oxo-flow/checkpoint.json"),
        serde_json::to_string_pretty(&ck).unwrap(),
    )
    .unwrap();
    let out = run(dir.path(), &[]);
    assert!(
        out.status.success(),
        "unknown fields must not break loading"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("already completed"),
        "a genuinely-completed rule must still skip"
    );

    // Missing a required field → corrupt → refuse (never silently re-run).
    ck.as_object_mut().unwrap().remove("benchmarks");
    std::fs::write(
        dir.path().join(".oxo-flow/checkpoint.json"),
        serde_json::to_string_pretty(&ck).unwrap(),
    )
    .unwrap();
    let out = run(dir.path(), &[]);
    assert!(
        !out.status.success(),
        "a missing required field must refuse"
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("refusing to start"),
        "must refuse, not silently re-run"
    );
}

#[test]
fn newer_format_version_checkpoint_refuses_execute_and_degrades_preview() {
    // Cross-version compatibility (issue #1309): a checkpoint written by a
    // NEWER engine records a `checkpoint_format_version` this build cannot
    // prove compatible. The re-entry contract forbids silently trusting its
    // completed-rule set, so Execute must refuse and the read-only preview
    // must degrade (plan everything) with a warning.
    let dir = tempfile::tempdir().unwrap();
    write_quick_workflow(dir.path());
    let out = run(dir.path(), &[]);
    assert!(out.status.success());

    // Simulate a future build: bump the marker well past this engine's.
    let mut ck = checkpoint(dir.path());
    ck["checkpoint_format_version"] = serde_json::json!(9999);
    std::fs::write(
        dir.path().join(".oxo-flow/checkpoint.json"),
        serde_json::to_string_pretty(&ck).unwrap(),
    )
    .unwrap();

    // Execute: fail safe — refuse, never silently skip on untrusted state.
    let out = run(dir.path(), &[]);
    assert!(
        !out.status.success(),
        "Execute must refuse a newer-format checkpoint"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("NEWER oxo-flow build") && stderr.contains("refusing to start"),
        "must name the newer format and refuse: {stderr}"
    );

    // Read-only preview: degrade with a warning, keep dry-run usable.
    let out = Command::new(workspace_bin("oxo-flow"))
        .args(["dry-run", "wf.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "dry-run must still succeed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("NEWER oxo-flow build") && stderr.contains("never"),
        "preview must warn and plan everything: {stderr}"
    );

    // Read-only viewer: `status` still shows the recorded state (inspection
    // is its purpose) but must not present untrusted completion state
    // silently.
    let out = Command::new(workspace_bin("oxo-flow"))
        .args(["status"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "status must stay usable");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("NEWER oxo-flow build"),
        "status must warn that the format is untrusted: {stderr}"
    );
}

#[test]
fn standalone_resume_refuses_newer_format_checkpoint_before_its_banner() {
    // The standalone `resume` command loads the checkpoint itself for its
    // banner and JSON counts — that load must carry the same fail-safe
    // format gate (issue #1309): refuse BEFORE narrating a trusting
    // "Resuming workflow / N completed" banner from state this engine
    // cannot prove compatible.
    let dir = tempfile::tempdir().unwrap();
    write_quick_workflow(dir.path());
    let out = run(dir.path(), &[]);
    assert!(out.status.success());

    let mut ck = checkpoint(dir.path());
    ck["checkpoint_format_version"] = serde_json::json!(9999);
    std::fs::write(
        dir.path().join(".oxo-flow/checkpoint.json"),
        serde_json::to_string_pretty(&ck).unwrap(),
    )
    .unwrap();

    let out = Command::new(workspace_bin("oxo-flow"))
        .args(["resume", ".oxo-flow/checkpoint.json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "standalone resume must refuse a newer-format checkpoint"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("NEWER oxo-flow build") && stderr.contains("refusing to start"),
        "must name the newer format and refuse: {stderr}"
    );
    assert!(
        !stderr.contains("Resuming workflow"),
        "the trusting banner must not narrate before the refusal: {stderr}"
    );
}

#[test]
fn resume_with_absent_version_marker_still_skips_completed_work() {
    // A checkpoint WITHOUT the marker (written by a build that predates it)
    // must not hard-break resume: the legacy format is the one every
    // existing checkpoint uses, so absence is compatible by contract —
    // and the genuinely-completed work is still skipped, nothing re-runs.
    let dir = tempfile::tempdir().unwrap();
    write_quick_workflow(dir.path());
    let out = run(dir.path(), &[]);
    assert!(out.status.success());

    // Simulate the legacy writer: strip the version marker entirely.
    let mut ck = checkpoint(dir.path());
    ck.as_object_mut()
        .unwrap()
        .remove("checkpoint_format_version");
    std::fs::write(
        dir.path().join(".oxo-flow/checkpoint.json"),
        serde_json::to_string_pretty(&ck).unwrap(),
    )
    .unwrap();

    let out = Command::new(workspace_bin("oxo-flow"))
        .args(["resume", ".oxo-flow/checkpoint.json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "a marker-less (legacy) checkpoint must still resume"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("already completed"),
        "the genuinely-completed rule must still skip on a legacy checkpoint: {stderr}"
    );
}

// NOT_VALIDATED — cases the brief lists that this CI test does not exercise,
// with the reason:
//
//   * Real power loss / kernel panic between the staged `*.tmp` write and the
//     atomic rename. The atomic-rename design (staged temp + fsync + rename +
//     parent fsync) is exercised by code inspection and the truncated-file case
//     above, but a true mid-rename power cut needs hardware fault injection, not
//     a CI-runnable test.
//   * A checkpoint written by a genuine OLDER oxo-flow whose Rust struct lacks
//     a field this build requires. Simulated here by removing `benchmarks`
//     (which proves the fail-closed path); a real cross-version binary matrix
//     is out of scope for this campaign.
//   * SIGTERM/SIGKILL arriving in the narrow window before signal handlers are
//     installed (between process exec and `run`'s select). Covered in spirit
//     by the SIGKILL case (which needs no handler) but not separately pinned.

/// A producer whose post-run bookkeeping is slow enough to open a wide
/// kill window (issue #1520 OPT-03): the declared 48 MiB **output**
/// (under the 64 MiB manifest-hash cap) forces a real sha256 pass in the
/// task's output-manifest collection after the child exits, so the
/// exit-to-persist window spans hundreds of milliseconds on any host.
///
/// The window must be opened by an OUTPUT, not an input: the per-run
/// content-hash memo (issue #1520 OPT-04) already hashed `big.bin` in the
/// pre-run input snapshot, so the post-run re-snapshot is a stat-identity
/// memo hit (measured ~8 ms window, flaking this test half the time). A
/// freshly written output is a new inode absent from the memo and is
/// hashed fresh (measured ~220 ms window).
fn write_slow_bookkeeping_workflow(dir: &Path) {
    std::fs::write(
        dir.join("wf.oxoflow"),
        "[workflow]\nname = \"window\"\n\n\
         [[rules]]\nname = \"producer\"\ninput = [\"big.bin\"]\noutput = [\"producer.done\"]\n\
         shell = \"cp big.bin producer.part && mv producer.part producer.done && echo p >> producer.done\"\n\n\
         [[rules]]\nname = \"dependent\"\ninput = [\"producer.done\"]\noutput = [\"dependent.done\"]\n\
         shell = \"cat producer.done > dependent.done\"\n",
    )
    .unwrap();
    let blob = vec![0u8; 48 * 1024 * 1024];
    std::fs::write(dir.join("big.bin"), &blob).unwrap();
}

#[test]
fn sigkill_between_producer_exit_and_terminal_save_never_trusts_dependent() {
    // OPT-03 crash-ordering invariant (issue #1520): a dependent is
    // dispatched only by a durable write that covers its producer's terminal
    // record, so killing between the producer's child exit and its persisted
    // save can never leave a trusted dependent behind. On resume the
    // producer re-runs (the checkpoint still says `running`) and the
    // dependent runs after it — the outputs are never silently accepted.
    let dir = tempfile::tempdir().unwrap();
    write_slow_bookkeeping_workflow(dir.path());

    let mut child = Command::new(workspace_bin("oxo-flow"))
        .args(["run", "wf.oxoflow", "-j", "2"])
        .current_dir(dir.path())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // Kill inside the window: producer.done exists on disk (child exited)
    // while the checkpoint still shows the producer in `running` (terminal
    // record not yet persisted).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut killed = false;
    while std::time::Instant::now() < deadline {
        let p_done = dir.path().join("producer.done").exists();
        let ck = checkpoint_opt(dir.path());
        if p_done && has(&ck, "running", "producer") && !has(&ck, "completed_rules", "producer") {
            signal(&child, "-KILL");
            killed = true;
            break;
        }
        assert!(
            !has(&ck, "completed_rules", "dependent"),
            "dependent must never be dispatched before the producer's terminal \
             record is durable: {ck}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(
        killed,
        "never caught the producer's exit-to-persist window (hashing too fast?)"
    );
    let status = child.wait().unwrap();
    assert_eq!(status.code(), None, "must die by SIGKILL: {status:?}");

    // Crash state: the producer has no durable terminal record, and the
    // dependent has nothing to trust.
    let ck = checkpoint(dir.path());
    assert!(
        !has(&ck, "completed_rules", "producer"),
        "producer without a durable terminal record must not be completed: {ck}"
    );
    assert!(
        !has(&ck, "completed_rules", "dependent"),
        "dependent must not be completed: {ck}"
    );
    assert!(
        !dir.path().join("dependent.done").exists(),
        "dependent must not have started before the producer's terminal record \
         was durable"
    );

    // Resume: the producer re-runs, THEN the dependent runs.
    let out = run_after_lock_release(dir.path(), &[]);
    assert!(
        out.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        dir.path().join("producer.done").exists(),
        "producer must re-run on resume"
    );
    assert!(
        dir.path().join("dependent.done").exists(),
        "dependent must run after the resumed producer"
    );
}

#[test]
fn failing_running_mark_save_aborts_dispatch_fail_closed() {
    // OPT-03 fail-closed contract (#685/#1083, issue #1520): the
    // dispatch-batch running-mark save is the write that makes a crash
    // honest. If it cannot persist, NO child of that batch starts — a
    // warning would let children run under a checkpoint that claims they
    // never ran.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        "[workflow]\nname = \"closed\"\n\n\
         [[rules]]\nname = \"poison\"\noutput = [\"poison.done\"]\n\
         shell = \"if [ ! -f poison.done ]; then chmod 555 .oxo-flow; fi; echo p > poison.done\"\n\n\
         [[rules]]\nname = \"dependent\"\ninput = [\"poison.done\"]\noutput = [\"dependent.done\"]\n\
         shell = \"cat poison.done > dependent.done\"\n",
    )
    .unwrap();

    // The poison rule's shell makes .oxo-flow read-only before exiting, so
    // the dependent's dispatch-batch save (which also carries the poison
    // rule's terminal record) cannot stage its file.
    let out = run(dir.path(), &[]);
    assert!(
        !out.status.success(),
        "the run must abort when the running-mark save fails"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("running-mark save failed"),
        "abort must name the failing running-mark save: {stderr}"
    );
    assert!(
        !dir.path().join("dependent.done").exists(),
        "the dependent must never start under a checkpoint that cannot persist \
         in-flight marks"
    );
    let ck = checkpoint(dir.path());
    assert!(
        !has(&ck, "completed_rules", "dependent"),
        "dependent must not be recorded completed: {ck}"
    );

    // Restore the directory. The producer's terminal was never durable, so
    // the resume re-runs it (its shell skips the chmod because poison.done
    // already exists), and the dependent finally runs.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            dir.path().join(".oxo-flow"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }
    let out = run_after_lock_release(dir.path(), &[]);
    assert!(
        out.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        dir.path().join("dependent.done").exists(),
        "the dependent must run once the checkpoint is writable again"
    );
}

/// Issue #1655: a SIGTERM interrupt with one completed rule, one non-required
/// failure, and one in-flight rule must emit the real counts in `--json` and
/// the human summary (never `RunCounts::default()` zeros), fire `on_error`
/// with the same counts, and keep exit code 143.
#[test]
fn sigterm_reports_actual_counts_in_json_and_summary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hook = root.join("hook.txt");
    std::fs::write(
        root.join("wf.oxoflow"),
        format!(
            r#"[workflow]
name = "sigterm-counts"
on_error = "echo '{{succeeded}}/{{failed}}/{{skipped}}' > {hook}"

[[rules]]
name = "quick"
output = ["quick.done"]
shell = "echo q > quick.done"

[[rules]]
name = "bad"
required = false
output = ["bad.done"]
shell = "exit 9"

[[rules]]
name = "slow"
output = ["slow.done"]
shell = "exec sleep 30"
"#,
            hook = hook.display()
        ),
    )
    .unwrap();
    let stdout_log = root.join("stdout.json");
    let stderr_log = root.join("stderr.txt");
    let mut child = Command::new(workspace_bin("oxo-flow"))
        .args(["run", "wf.oxoflow", "-j", "3", "--json"])
        .current_dir(root)
        .stdout(Stdio::from(std::fs::File::create(&stdout_log).unwrap()))
        .stderr(Stdio::from(std::fs::File::create(&stderr_log).unwrap()))
        .spawn()
        .unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        // Terminal records are buffered under the OPT-03 debounce with no
        // open dispatch round to flush them, so observe the live event log
        // rather than the checkpoint file for the pre-signal state.
        let stderr_now = std::fs::read_to_string(&stderr_log).unwrap_or_default();
        let saw_event = |event: &str, rule: &str| {
            stderr_now.lines().any(|line| {
                let Some(start) = line.find("{\"") else {
                    return false;
                };
                serde_json::from_str::<serde_json::Value>(&line[start..])
                    .is_ok_and(|v| v["event"] == event && v["rule"] == rule)
            })
        };
        if saw_event("rule_completed", "quick")
            && saw_event("rule_failed", "bad")
            && saw_event("rule_started", "slow")
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "quick/bad/slow never reached completed/failed/started: {stderr_now}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    signal(&child, "-TERM");
    let status = child.wait().unwrap();
    assert_eq!(
        status.code(),
        Some(143),
        "SIGTERM must exit 143: {status:?}"
    );

    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&stdout_log).unwrap()).unwrap();
    assert_eq!(doc["status"], "failed", "{doc}");
    assert_eq!(
        doc["results"],
        serde_json::json!({
            "succeeded": 1,
            "skipped": 0,
            "failed": 1,
            "non_required_failed": 1,
            "blocked": 0,
        }),
        "interrupt counts must include settled work plus the interrupted rule: {doc}"
    );
    let stderr = std::fs::read_to_string(&stderr_log).unwrap();
    assert!(
        stderr.contains("Failed rules:") && stderr.contains("bad") && stderr.contains("slow"),
        "the summary must list the failed and interrupted rules:\n{stderr}"
    );
    assert!(
        stderr.contains("Done: 1 succeeded, 0 skipped, 1 failed, 1 non-required failed"),
        "the human counters must match the JSON:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&hook).unwrap().trim(),
        "1/1/0",
        "on_error counters: quick succeeded, slow failed (interrupted), bad non-required"
    );
    let ck = checkpoint(root);
    assert!(
        has(&ck, "completed_rules", "quick"),
        "the completed rule must be checkpointed completed, never double-counted: {ck}"
    );
    assert!(
        has(&ck, "failed_rules", "slow") && !has(&ck, "failed_rules", "quick"),
        "only the interrupted rule belongs in failed_rules: {ck}"
    );
    assert!(
        ck["rule_runs"]["slow"]["skip_reason"]
            .as_str()
            .is_some_and(|r| r.contains("interrupted by SIGTERM")),
        "the interrupted record must carry the signal reason: {ck}"
    );
}
