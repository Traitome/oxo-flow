//! `oxo-flow wait`: block until a run finishes, then report its outcome
//! (issue #1078 F4).
//!
//! Scripted supervision used to be a poll-for-output-files shell loop. The
//! pair `oxo-flow run --background` + `oxo-flow wait --workdir DIR` makes
//! that native:
//!
//! - a run in progress is detected from the workdir lock (foreground runs)
//!   or from the background pid file (detached runs);
//! - completion is the moment neither is held/ alive anymore;
//! - the checkpoint's `<checkpoint>.status` file then supplies the run's own
//!   terminal outcome. It belongs to ONE checkpoint: activity from a
//!   different variant sharing the workdir cannot turn a finished run's
//!   succeeded status into a failure, and a status left `running` by a dead
//!   process is a failure;
//! - without a status file (legacy runs), the checkpoint supplies the
//!   structured verdict — failed rules, rules still marked in-flight (the
//!   process died), or success.
//!
//! Exit status: `0` success, `1` failed/incomplete, `3` timeout, `4` no run
//! found (no lock, no pid file, no checkpoint). `--json` emits one uniform
//! document on stdout for every outcome — the same fields in the same
//! order, with `null` and empty arrays where a field does not apply
//! (issue #1706).

use crate::commands::checkpoint_has_state;
use anyhow::{Context, Result};
use oxo_flow_core::executor::timeout::process_exists;
use oxo_flow_core::executor::{CheckpointState, WorkdirLock};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The run finished but at least one rule failed or stayed in-flight.
pub const EXIT_FAILED: i32 = 1;
/// The wait deadline elapsed while the run was still active.
pub const EXIT_TIMEOUT: i32 = 3;
/// No run and no checkpoint were found in the workdir.
pub const EXIT_NO_RUN: i32 = 4;

/// `wait` invocation parameters.
pub struct WaitRequest {
    pub workdir: Option<PathBuf>,
    pub checkpoint: Option<PathBuf>,
    pub timeout_secs: u64,
    pub interval_secs: u64,
    pub json: bool,
}

/// Structured completion verdict derived from a checkpoint.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct WaitSummary {
    pub failed: Vec<String>,
    pub running: Vec<String>,
    /// Rules whose failure record is stale because their `when` gate
    /// evaluated false (reported as skipped, not failed).
    pub skipped_when_false: Vec<String>,
}

impl WaitSummary {
    #[must_use]
    pub fn is_success(&self) -> bool {
        self.failed.is_empty() && self.running.is_empty()
    }
}

/// Build the completion verdict from a checkpoint.
#[must_use]
pub fn summarize(state: &CheckpointState) -> WaitSummary {
    let (failed, skipped_when_false) = crate::commands::run::status::reconcile_failed_rules(
        &state.failed_rules,
        &state.when_verdicts,
    );
    WaitSummary {
        failed: failed.into_iter().map(str::to_string).collect(),
        // Shared unsettled-execution predicate (issue #1630): the persisted
        // `running` set, durable interrupted markers, and non-terminal
        // `rule_runs` records all mean the run did not finish these rules.
        running: state.transient_unsettled_rule_names().into_iter().collect(),
        skipped_when_false: skipped_when_false.into_iter().map(str::to_string).collect(),
    }
}

/// Rule-level verdict from a checkpoint; a missing or unreadable checkpoint
/// contributes no rule names.
fn checkpoint_summary(checkpoint: &Path) -> WaitSummary {
    CheckpointState::load_from_file(checkpoint)
        .ok()
        .map(|state| summarize(&state))
        .unwrap_or_default()
}

/// The one `--json` document every `wait` outcome emits (issue #1706).
///
/// Every field is always present, so a consumer parses one shape: `status`
/// selects the outcome, `run_state`, `message`, and `timeout_seconds` are
/// `null` when they do not apply, and the rule lists are empty arrays when
/// the outcome does not report them.
#[derive(Debug, Serialize)]
struct WaitDocument {
    command: &'static str,
    status: &'static str,
    run_state: Option<&'static str>,
    checkpoint: String,
    elapsed_seconds: u64,
    timeout_seconds: Option<u64>,
    message: Option<String>,
    failed: Vec<String>,
    running: Vec<String>,
    skipped_when_false: Vec<String>,
    stale_failed: Vec<String>,
}

impl WaitDocument {
    fn new(
        status: &'static str,
        run_state: Option<&'static str>,
        checkpoint: &Path,
        elapsed: u64,
    ) -> Self {
        Self {
            command: "wait",
            status,
            run_state,
            checkpoint: checkpoint.display().to_string(),
            elapsed_seconds: elapsed,
            timeout_seconds: None,
            message: None,
            failed: Vec::new(),
            running: Vec::new(),
            skipped_when_false: Vec::new(),
            stale_failed: Vec::new(),
        }
    }

    /// Attach the rule-level verdict carried by a checkpoint summary.
    fn with_summary(mut self, summary: &WaitSummary) -> Self {
        self.failed = summary.failed.clone();
        self.running = summary.running.clone();
        self.skipped_when_false = summary.skipped_when_false.clone();
        self
    }

    /// Record the `--timeout` value that fired.
    fn with_timeout(mut self, timeout_secs: u64) -> Self {
        self.timeout_seconds = Some(timeout_secs);
        self
    }

    /// Attach failure records left in the checkpoint by an earlier run.
    fn with_stale_failed(mut self, stale_failed: Vec<String>) -> Self {
        self.stale_failed = stale_failed;
        self
    }

    /// Attach the run's recorded failure message.
    fn with_message(mut self, message: String) -> Self {
        self.message = Some(message);
        self
    }

    fn emit(&self) {
        println!(
            "{}",
            serde_json::to_string_pretty(self).expect("wait JSON document is serializable")
        );
    }
}

/// Read a pid file, tolerating whitespace and trailing newlines. Pid 0 and
/// values outside the `i32` range are rejected: `kill(0, …)` targets the
/// caller's process group and a wrapped negative pid targets every
/// process (issue #1078 M3).
#[must_use]
pub fn read_pid(path: &Path) -> Option<u32> {
    let pid = std::fs::read_to_string(path)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()?;
    (pid > 0 && pid <= i32::MAX as u32).then_some(pid)
}

/// Block until the run in `workdir` finishes, then print the verdict.
///
/// Returns normally on success and calls [`std::process::exit`] with the
/// documented status on failure, timeout, or a missing run.
pub async fn wait_command(request: WaitRequest) -> Result<()> {
    let interval = Duration::from_secs(request.interval_secs.max(1));
    let deadline = (request.timeout_secs > 0).then(|| Duration::from_secs(request.timeout_secs));
    let started = Instant::now();
    let mut checkpoint_arg = request.checkpoint.clone();
    // Resolve the run directory. With only `--checkpoint`, the checkpoint
    // itself names the workdir; before it is written, poll for it — NEVER
    // fall back to the caller's cwd, whose unrelated run status could turn
    // an active run into a false success (issue #1078 R1). An empty or
    // status-only checkpoint is not a finished run: a `failed` status is
    // reported immediately (the run failed before its first save, R11) and
    // anything else keeps polling (R12).
    let workdir = if let Some(dir) = &request.workdir {
        dir.clone()
    } else if let Some(path) = checkpoint_arg.as_ref() {
        loop {
            match CheckpointState::load_from_file(path) {
                Ok(state) => {
                    if let Some(dir) = state.workdir {
                        break PathBuf::from(dir);
                    }
                    if checkpoint_has_state(&state) {
                        tracing::warn!(
                            checkpoint = %path.display(),
                            "checkpoint records no workdir — using the current directory"
                        );
                        break std::env::current_dir()
                            .context("cannot resolve the current directory")?;
                    }
                    await_unwritten_checkpoint(path, &request, started, deadline, interval).await?;
                }
                Err(_error) if !path.exists() => {
                    await_unwritten_checkpoint(path, &request, started, deadline, interval).await?;
                }
                Err(error) => {
                    if request.json {
                        crate::commands::json_error::emit(
                            "wait",
                            "CHECKPOINT",
                            &format!("{error:#}"),
                            serde_json::json!({"checkpoint": path.display().to_string()}),
                        );
                    }
                    return Err(error).with_context(|| {
                        format!(
                            "failed to load checkpoint from '{}' — the run may have been \
                             killed before it could flush",
                            path.display()
                        )
                    });
                }
            }
        }
    } else {
        std::env::current_dir().context("cannot resolve the current directory")?
    };
    let checkpoint = checkpoint_arg
        .take()
        .unwrap_or_else(|| CheckpointState::default_path(&workdir));
    let pid_file = workdir.join(".oxo-flow").join("background.pid");
    // Whether a run was observed active (lock held / live child) or a pid
    // file was left behind. It decides the no-terminal-status verdict below;
    // it is not a field of the JSON document (#1706).
    let mut saw_activity = false;

    loop {
        let pid = read_pid(&pid_file);
        let child_alive = pid.is_some_and(process_exists);
        // The workdir lock covers foreground runs (and the window before a
        // background child writes its first checkpoint).
        let locked = WorkdirLock::is_locked(&workdir);
        if !child_alive && !locked {
            // A pid file left behind by a dead process is evidence of a run
            // that never recorded a terminal status (killed before its
            // handler installed); never fall back to an older checkpoint.
            saw_activity |= pid.is_some();
            break;
        }
        saw_activity = true;
        if let Some(limit) = deadline
            && started.elapsed() >= limit
        {
            let elapsed = started.elapsed().as_secs();
            if request.json {
                // Timeout only fires while the run is active (lock held or
                // child alive), so the run state is `running` and the rule
                // lists stay empty — no checkpoint verdict was reached.
                WaitDocument::new("timeout", Some("running"), &checkpoint, elapsed)
                    .with_timeout(request.timeout_secs)
                    .emit();
            } else {
                eprintln!(
                    "wait: timed out after {elapsed}s — the run is still active; \
                     it was NOT cancelled (checkpoint: {})",
                    checkpoint.display()
                );
            }
            std::process::exit(EXIT_TIMEOUT);
        }
        tokio::time::sleep(interval).await;
    }

    // The run-status file is the run process's own terminal outcome and it
    // belongs to THIS checkpoint. Activity from another variant sharing the
    // workdir must not disqualify it (issue #1078 R10); a status left
    // `running` is only a failure once its process is gone. The wrapper
    // writes the terminal status before it releases the lock; releases up to
    // 0.39 wrote it just after, so a still-`running` status whose process is
    // alive gets one polling interval to land before it counts as a killed
    // run (R13).
    let mut status = crate::run_status::read_status(&checkpoint);
    if let Some(current) = status.as_ref()
        && current.state == crate::run_status::RunState::Running
        && process_exists(current.pid)
    {
        tokio::time::sleep(interval).await;
        status = crate::run_status::read_status(&checkpoint).or(status);
    }
    let elapsed = started.elapsed().as_secs();
    if let Some(status) = status.as_ref() {
        match status.state {
            crate::run_status::RunState::Running => {
                if request.json {
                    WaitDocument::new("failed", Some("running"), &checkpoint, elapsed).emit();
                } else {
                    eprintln!(
                        "wait: the run process exited while its status was still 'running' — \
                         it was killed or crashed before recording a terminal outcome \
                         (checkpoint: {})",
                        checkpoint.display()
                    );
                }
                std::process::exit(EXIT_FAILED);
            }
            crate::run_status::RunState::Failed => {
                exit_status_failure(&checkpoint, status, elapsed, request.json);
            }
            crate::run_status::RunState::Succeeded => {
                // The run's own terminal status is AUTHORITATIVE: a
                // `failed_rules` entry left by an earlier run (a removed or
                // renamed rule, a `--target` subset) must not turn this
                // success into a failure (issue #1078 R4).
                let stale = if checkpoint.exists() {
                    checkpoint_summary(&checkpoint)
                } else {
                    WaitSummary::default()
                };
                if request.json {
                    // A succeeded run reports no failed/running rules; the
                    // checkpoint's own leftovers are informational only:
                    // when-false skips and earlier-run failures (#1078 R4).
                    WaitDocument::new("succeeded", Some("succeeded"), &checkpoint, elapsed)
                        .with_summary(&WaitSummary {
                            failed: Vec::new(),
                            running: Vec::new(),
                            skipped_when_false: stale.skipped_when_false,
                        })
                        .with_stale_failed(stale.failed)
                        .emit();
                } else {
                    eprintln!(
                        "wait: run finished successfully in {elapsed}s (checkpoint: {})",
                        checkpoint.display()
                    );
                    if !stale.skipped_when_false.is_empty() {
                        eprintln!(
                            "wait: {} skipped by a false when-condition: {}",
                            stale.skipped_when_false.len(),
                            stale.skipped_when_false.join(", ")
                        );
                    }
                    if !stale.failed.is_empty() {
                        eprintln!(
                            "wait: note — the checkpoint retains {} stale failure record(s) \
                             from an earlier run: {} (the current run succeeded)",
                            stale.failed.len(),
                            stale.failed.join(", ")
                        );
                    }
                }
                return Ok(());
            }
        }
    } else if saw_activity {
        // We watched a run end but it never recorded a terminal status:
        // killed, crashed, or it failed before arming. Never success.
        if request.json {
            WaitDocument::new("failed", Some("unknown"), &checkpoint, elapsed).emit();
        } else {
            eprintln!(
                "wait: the run ended without recording a terminal status (killed, crashed, \
                 or failed before startup) — check the run log; checkpoint: {}",
                checkpoint.display()
            );
        }
        std::process::exit(EXIT_FAILED);
    }

    if !checkpoint.exists() {
        if request.json {
            // Reached only when nothing was observed active (a live run or a
            // leftover pid file is handled above), so there is no run to wait
            // for.
            WaitDocument::new("no-run", None, &checkpoint, elapsed).emit();
        } else {
            eprintln!(
                "wait: no active run and no checkpoint at '{}' — start the run with \
                 `oxo-flow run … --background` (or from another terminal) and retry",
                checkpoint.display()
            );
        }
        std::process::exit(EXIT_NO_RUN);
    }

    let state = match CheckpointState::load_from_file(&checkpoint) {
        Ok(state) => state,
        Err(error) => {
            // `--json` is one-document-in / one-document-out: a malformed
            // checkpoint must not exit with empty stdout.
            if request.json {
                crate::commands::json_error::emit(
                    "wait",
                    "CHECKPOINT",
                    &format!("{error:#}"),
                    serde_json::json!({"checkpoint": checkpoint.display().to_string()}),
                );
            }
            return Err(error).with_context(|| {
                format!(
                    "failed to load checkpoint from '{}' — the run may have been killed \
                     before it could flush",
                    checkpoint.display()
                )
            });
        }
    };
    if !crate::commands::checkpoint_has_state(&state) && state.workdir.is_none() {
        // A zero-byte or whitespace-only file parses as an empty state;
        // calling that a success would report a run that never existed
        // (issue #1078 R12). `status` shares the predicate and wording
        // (audit C12).
        if request.json {
            WaitDocument::new("no-run", None, &checkpoint, elapsed).emit();
        } else {
            // The exact shared sentence, with no command prefix: `status`
            // emits the identical wording (round-2 B4).
            eprintln!("{}", crate::commands::empty_checkpoint_message(&checkpoint));
        }
        std::process::exit(EXIT_NO_RUN);
    }
    let summary = summarize(&state);
    let is_success = summary.is_success();
    if request.json {
        // Legacy checkpoint verdict (no status file): there is no run-state
        // record to report, so `run_state` stays null.
        let status = if is_success { "succeeded" } else { "failed" };
        WaitDocument::new(status, None, &checkpoint, elapsed)
            .with_summary(&summary)
            .emit();
    } else if is_success {
        eprintln!(
            "wait: run finished successfully in {elapsed}s (checkpoint: {})",
            checkpoint.display()
        );
        if !summary.skipped_when_false.is_empty() {
            eprintln!(
                "wait: {} skipped by a false when-condition: {}",
                summary.skipped_when_false.len(),
                summary.skipped_when_false.join(", ")
            );
        }
    } else {
        if !summary.failed.is_empty() {
            eprintln!(
                "wait: {} rule(s) failed: {}",
                summary.failed.len(),
                summary.failed.join(", ")
            );
        }
        if !summary.running.is_empty() {
            eprintln!(
                "wait: {} rule(s) were still marked running — the run process exited \
                 before completing them (killed or crashed): {}",
                summary.running.len(),
                summary.running.join(", ")
            );
        }
        if !summary.skipped_when_false.is_empty() {
            eprintln!(
                "wait: {} skipped by a false when-condition: {}",
                summary.skipped_when_false.len(),
                summary.skipped_when_false.join(", ")
            );
        }
    }
    if summary.is_success() {
        Ok(())
    } else {
        std::process::exit(EXIT_FAILED);
    }
}

/// Report a run's `failed` status (exit 1). The status message names the
/// top-level failure (a preflight refusal, for example); the checkpoint
/// names the failed RULES when the run got that far.
fn exit_status_failure(
    checkpoint: &Path,
    status: &crate::run_status::RunStatus,
    elapsed: u64,
    json: bool,
) -> ! {
    let summary = checkpoint_summary(checkpoint);
    let message = status.message.clone().unwrap_or_default();
    if json {
        WaitDocument::new("failed", Some("failed"), checkpoint, elapsed)
            .with_message(message)
            .with_summary(&summary)
            .emit();
    } else {
        eprintln!(
            "wait: the run failed: {message}\n  (checkpoint: {})",
            checkpoint.display()
        );
        if !summary.failed.is_empty() {
            eprintln!(
                "wait: {} rule(s) failed: {}",
                summary.failed.len(),
                summary.failed.join(", ")
            );
        }
    }
    std::process::exit(EXIT_FAILED);
}

/// Poll while a checkpoint has not been written yet (issue #1078 R11/R12).
///
/// The run arms `<checkpoint>.status` before any preflight, so a `failed`
/// status is already the answer even though the checkpoint never appears;
/// a `running` status whose process is gone is a killed run. Anything else
/// keeps polling, bounded by `--timeout`.
async fn await_unwritten_checkpoint(
    checkpoint: &Path,
    request: &WaitRequest,
    started: Instant,
    deadline: Option<Duration>,
    interval: Duration,
) -> Result<()> {
    if let Some(status) = crate::run_status::read_status(checkpoint) {
        match status.state {
            crate::run_status::RunState::Failed => {
                exit_status_failure(
                    checkpoint,
                    &status,
                    started.elapsed().as_secs(),
                    request.json,
                );
            }
            crate::run_status::RunState::Running if !process_exists(status.pid) => {
                // The live-checkpoint path reports the same shape: the run
                // state stays `running`, no rule list exists, and `message`
                // is reserved for a recorded `failed` status.
                let elapsed = started.elapsed().as_secs();
                if request.json {
                    WaitDocument::new("failed", Some("running"), checkpoint, elapsed).emit();
                } else {
                    eprintln!(
                        "wait: the run process exited before writing its checkpoint — \
                         it was killed or crashed before recording a terminal outcome \
                         (checkpoint: {})",
                        checkpoint.display()
                    );
                }
                std::process::exit(EXIT_FAILED);
            }
            _ => {}
        }
    }
    if let Some(limit) = deadline
        && started.elapsed() >= limit
    {
        let elapsed = started.elapsed().as_secs();
        if request.json {
            WaitDocument::new("no-run", None, checkpoint, elapsed).emit();
        } else {
            eprintln!(
                "wait: no checkpoint appeared at '{}' within {elapsed}s — \
                 pass --workdir for an immediate wait, or check that the run \
                 is using this checkpoint",
                checkpoint.display()
            );
        }
        std::process::exit(EXIT_NO_RUN);
    }
    tokio::time::sleep(interval).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn state() -> CheckpointState {
        CheckpointState::default()
    }

    #[test]
    fn empty_checkpoint_exits_with_the_documented_no_run_code() {
        // Audit C12: `wait` defines exit 4 for an empty (zero-byte)
        // checkpoint; `status` now shares the same verdict wording.
        use assert_cmd::Command;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".oxo-flow")).unwrap();
        std::fs::write(dir.path().join(".oxo-flow/checkpoint.json"), "").unwrap();
        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .args([
                "wait",
                "--workdir",
                dir.path().to_str().unwrap(),
                "--timeout",
                "1",
            ])
            .env("NO_COLOR", "1")
            .assert()
            .code(4);
        let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
        assert!(
            stderr.contains("is empty") && stderr.contains("no run has written"),
            "wait must name the empty checkpoint: {stderr}"
        );
    }

    #[test]
    fn read_pid_trims_and_parses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("background.pid");
        std::fs::write(&path, " 4321\n").unwrap();
        assert_eq!(read_pid(&path), Some(4321));
    }

    #[test]
    fn read_pid_rejects_garbage_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("background.pid");
        std::fs::write(&path, "not-a-pid").unwrap();
        assert_eq!(read_pid(&path), None);
        assert_eq!(read_pid(&dir.path().join("absent.pid")), None);
    }

    #[test]
    fn read_pid_rejects_zero_and_overflowing_pids() {
        // `kill(0, 0)` probes the caller's process group and a wrapped
        // negative pid probes every process (issue #1078 M3).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("background.pid");
        for raw in ["0", "4294967295", "2147483648"] {
            std::fs::write(&path, raw).unwrap();
            assert_eq!(read_pid(&path), None, "{raw}");
        }
        std::fs::write(&path, (i32::MAX as u32).to_string()).unwrap();
        assert_eq!(read_pid(&path), Some(i32::MAX as u32));
    }

    #[test]
    fn an_empty_checkpoint_is_not_run_state() {
        // Issue #1078 R12: a pre-created zero-byte checkpoint parses as a
        // default state; that must not summarize as success.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ck.json");
        std::fs::write(&path, "").unwrap();
        let state = CheckpointState::load_from_file(&path).unwrap();
        assert!(!checkpoint_has_state(&state));
        assert!(state.workdir.is_none());
    }

    #[test]
    fn checkpoint_state_detects_real_run_state() {
        let mut state = state();
        assert!(!checkpoint_has_state(&state));
        state.completed_rules.insert("trim".to_string());
        assert!(checkpoint_has_state(&state));
    }

    #[test]
    fn summarize_success_is_clean() {
        let summary = summarize(&state());
        assert!(summary.is_success());
        assert!(summary.failed.is_empty());
    }

    #[test]
    fn summarize_reports_failures_and_in_flight_rules() {
        let mut state = state();
        state.failed_rules = BTreeSet::from(["trim".to_string(), "align".to_string()]);
        state.running = BTreeSet::from(["call".to_string()]);
        let summary = summarize(&state);
        assert!(!summary.is_success());
        assert_eq!(summary.failed, vec!["align", "trim"]);
        assert_eq!(summary.running, vec!["call"]);
    }

    #[test]
    fn summarize_treats_when_false_records_as_skipped_not_failed() {
        let mut state = state();
        state.failed_rules = BTreeSet::from(["optional_qc".to_string()]);
        state.when_verdicts = BTreeMap::from([("optional_qc".to_string(), false)]);
        let summary = summarize(&state);
        assert!(summary.is_success());
        assert_eq!(summary.skipped_when_false, vec!["optional_qc"]);
    }

    /// Every `wait --json` outcome emits the same field set, in the same
    /// order (issue #1706).
    const DOCUMENT_FIELDS: [&str; 11] = [
        "command",
        "status",
        "run_state",
        "checkpoint",
        "elapsed_seconds",
        "timeout_seconds",
        "message",
        "failed",
        "running",
        "skipped_when_false",
        "stale_failed",
    ];

    /// Run `wait --json` against `args` and return the parsed document, the
    /// exit code, and the raw stdout.
    fn run_wait_json(dir: &Path, args: &[&str]) -> (serde_json::Value, i32, String) {
        use assert_cmd::Command;
        let output = Command::cargo_bin("oxo-flow")
            .unwrap()
            .args(["wait", "--json", "--interval", "1"])
            .args(args)
            .current_dir(dir)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap_or_else(|error| {
            panic!("wait --json must emit one JSON document ({error}): {stdout}")
        });
        (
            document,
            output.status.code().expect("wait exits with a code"),
            stdout,
        )
    }

    /// Assert the uniform document: the same field set on every outcome, and
    /// the same textual field order in the emitted JSON (the parsed value is
    /// key-sorted by serde_json, so order is checked on the raw stdout).
    fn assert_uniform_document(document: &serde_json::Value, stdout: &str) {
        let object = document.as_object().expect("wait --json is an object");
        let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
        let mut expected = DOCUMENT_FIELDS.to_vec();
        keys.sort_unstable();
        expected.sort_unstable();
        assert_eq!(
            keys, expected,
            "every wait --json outcome carries the same fields"
        );
        assert_eq!(object["command"], "wait");

        let mut previous = 0usize;
        for field in DOCUMENT_FIELDS {
            let needle = format!("\n  \"{field}\": ");
            let position = stdout[previous..]
                .find(&needle)
                .unwrap_or_else(|| panic!("field '{field}' missing or out of order: {stdout}"))
                + previous;
            previous = position + needle.len();
        }
    }

    fn write_status_file(checkpoint: &Path, state: &str, pid: u32, message: Option<&str>) {
        let mut status = serde_json::json!({
            "state": state,
            "pid": pid,
            "started_at_unix": 1,
        });
        if let Some(message) = message {
            status["message"] = serde_json::json!(message);
        }
        if state != "running" {
            status["finished_at_unix"] = serde_json::json!(2);
        }
        std::fs::write(
            crate::run_status::status_path(checkpoint),
            serde_json::to_string(&status).unwrap(),
        )
        .unwrap();
    }

    /// A pid that belonged to a process which has already exited.
    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true")
            .spawn()
            .expect("spawn true");
        let pid = child.id();
        child.wait().expect("reap true");
        pid
    }

    #[test]
    fn no_run_json_document_has_the_uniform_shape() {
        let dir = tempfile::tempdir().unwrap();
        let (document, code, stdout) =
            run_wait_json(dir.path(), &["--workdir", dir.path().to_str().unwrap()]);
        assert_eq!(code, EXIT_NO_RUN);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "no-run");
        assert!(document["run_state"].is_null());
        assert!(document["timeout_seconds"].is_null());
        assert!(document["message"].is_null());
        for field in ["failed", "running", "skipped_when_false", "stale_failed"] {
            assert_eq!(document[field], serde_json::json!([]), "{field}");
        }
    }

    #[test]
    fn empty_checkpoint_no_run_document_matches_the_uniform_shape() {
        let dir = tempfile::tempdir().unwrap();
        let workdir = dir.path().join("run");
        std::fs::create_dir_all(workdir.join(".oxo-flow")).unwrap();
        std::fs::write(workdir.join(".oxo-flow/checkpoint.json"), "").unwrap();
        let (document, code, stdout) =
            run_wait_json(dir.path(), &["--workdir", workdir.to_str().unwrap()]);
        assert_eq!(code, EXIT_NO_RUN);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "no-run");
        assert!(document["run_state"].is_null());
    }

    #[test]
    fn missing_checkpoint_timeout_document_matches_the_uniform_shape() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("never-written.json");
        let (document, code, stdout) = run_wait_json(
            dir.path(),
            &[
                "--checkpoint",
                checkpoint.to_str().unwrap(),
                "--timeout",
                "1",
            ],
        );
        assert_eq!(code, EXIT_NO_RUN);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "no-run");
        assert!(document["run_state"].is_null());
    }

    #[test]
    fn timeout_json_document_reports_the_running_state_and_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let lock = WorkdirLock::acquire(dir.path()).unwrap();
        let (document, code, stdout) = run_wait_json(
            dir.path(),
            &["--workdir", dir.path().to_str().unwrap(), "--timeout", "1"],
        );
        drop(lock);
        assert_eq!(code, EXIT_TIMEOUT);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "timeout");
        assert_eq!(document["run_state"], "running");
        assert_eq!(document["timeout_seconds"], 1);
        assert_eq!(document["failed"], serde_json::json!([]));
        assert_eq!(document["running"], serde_json::json!([]));
    }

    #[test]
    fn succeeded_status_json_document_carries_the_stale_failures_separately() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("ck.json");
        let mut state = state();
        state.completed_rules.insert("trim".to_string());
        state.failed_rules = BTreeSet::from(["old_step".to_string()]);
        state.save_to_file(&checkpoint).expect("checkpoint saves");
        write_status_file(&checkpoint, "succeeded", std::process::id(), None);

        let (document, code, stdout) = run_wait_json(
            dir.path(),
            &[
                "--workdir",
                dir.path().to_str().unwrap(),
                "--checkpoint",
                checkpoint.to_str().unwrap(),
            ],
        );
        assert_eq!(code, 0);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "succeeded");
        assert_eq!(document["run_state"], "succeeded");
        assert_eq!(document["failed"], serde_json::json!([]));
        assert_eq!(document["running"], serde_json::json!([]));
        assert_eq!(document["stale_failed"], serde_json::json!(["old_step"]));
        assert!(document["message"].is_null());
        assert!(document["timeout_seconds"].is_null());
    }

    #[test]
    fn failed_status_json_document_carries_the_message_and_rule_verdict() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("ck.json");
        let mut state = state();
        state.failed_rules = BTreeSet::from(["align".to_string()]);
        state.save_to_file(&checkpoint).expect("checkpoint saves");
        write_status_file(
            &checkpoint,
            "failed",
            std::process::id(),
            Some("protected data tree drift detected"),
        );

        let (document, code, stdout) = run_wait_json(
            dir.path(),
            &[
                "--workdir",
                dir.path().to_str().unwrap(),
                "--checkpoint",
                checkpoint.to_str().unwrap(),
            ],
        );
        assert_eq!(code, EXIT_FAILED);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "failed");
        assert_eq!(document["run_state"], "failed");
        assert_eq!(document["message"], "protected data tree drift detected");
        assert_eq!(document["failed"], serde_json::json!(["align"]));
        assert!(document["stale_failed"].as_array().unwrap().is_empty());
    }

    #[test]
    fn killed_run_status_json_document_reports_the_running_state() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("ck.json");
        let mut state = state();
        state.failed_rules = BTreeSet::from(["align".to_string()]);
        state.save_to_file(&checkpoint).expect("checkpoint saves");
        write_status_file(&checkpoint, "running", dead_pid(), None);

        let (document, code, stdout) = run_wait_json(
            dir.path(),
            &[
                "--workdir",
                dir.path().to_str().unwrap(),
                "--checkpoint",
                checkpoint.to_str().unwrap(),
            ],
        );
        assert_eq!(code, EXIT_FAILED);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "failed");
        assert_eq!(document["run_state"], "running");
        assert_eq!(document["failed"], serde_json::json!([]));
        assert!(
            document["message"].is_null(),
            "message is reserved for a recorded failed status"
        );
    }

    #[test]
    fn killed_run_without_checkpoint_json_document_reports_the_running_state() {
        // The run armed its status file but died before the first checkpoint
        // write. The document must match the killed-run shape: run_state
        // `running`, no message, and empty rule lists.
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("never-written.json");
        write_status_file(&checkpoint, "running", dead_pid(), None);

        let (document, code, stdout) = run_wait_json(
            dir.path(),
            &[
                "--checkpoint",
                checkpoint.to_str().unwrap(),
                "--timeout",
                "5",
            ],
        );
        assert_eq!(code, EXIT_FAILED);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "failed");
        assert_eq!(document["run_state"], "running");
        assert!(document["message"].is_null());
        assert!(document["timeout_seconds"].is_null());
        for field in ["failed", "running", "skipped_when_false", "stale_failed"] {
            assert_eq!(document[field], serde_json::json!([]), "{field}");
        }
    }

    #[test]
    fn leftover_pid_file_without_status_reports_unknown_run_state() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".oxo-flow")).unwrap();
        std::fs::write(
            dir.path().join(".oxo-flow/background.pid"),
            dead_pid().to_string(),
        )
        .unwrap();
        let (document, code, stdout) =
            run_wait_json(dir.path(), &["--workdir", dir.path().to_str().unwrap()]);
        assert_eq!(code, EXIT_FAILED);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "failed");
        assert_eq!(document["run_state"], "unknown");
    }

    #[test]
    fn legacy_checkpoint_json_document_omits_the_run_state() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("ck.json");
        let mut state = state();
        state.completed_rules.insert("trim".to_string());
        state.save_to_file(&checkpoint).expect("checkpoint saves");

        let (document, code, stdout) = run_wait_json(
            dir.path(),
            &[
                "--workdir",
                dir.path().to_str().unwrap(),
                "--checkpoint",
                checkpoint.to_str().unwrap(),
            ],
        );
        assert_eq!(code, 0);
        assert_uniform_document(&document, &stdout);
        assert_eq!(document["status"], "succeeded");
        assert!(document["run_state"].is_null());
    }
}
