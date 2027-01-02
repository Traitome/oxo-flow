//! The CLI side of the run lineage: what a start records in
//! `<checkpoint>.lineage.jsonl`, and how `status` shows it. The file format
//! and the rules for a new run or a new attempt are in
//! [`oxo_flow_core::lineage`].
//!
//! The attempt is recorded where the run-status file is armed: after the
//! workdir lock, before any preflight that can fail. `dry-run` and a `resume`
//! that finds nothing to do never get there, the `--background` launcher
//! only starts the process that does, and the verification rerun of the
//! repair loop is part of its parent's attempt. An interrupted process exits
//! without an end line, like a killed one.

use anyhow::{Context as _, Result};
use colored::Colorize as _;
use oxo_flow_core::executor::WorkdirLock;
use oxo_flow_core::executor::checkpoint::compute_file_checksum;
use oxo_flow_core::lineage::{Lineage, LineageEvent, LineageStart, append_event, validate_id};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The ids a caller can give, shared by `run` and `resume`.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct LineageIdArgs {
    #[arg(
        long,
        value_name = "ID",
        value_parser = parse_id,
        help = "Id of the run (default: the recorded one, or a new UUID for a new run). Refused when the checkpoint belongs to another run"
    )]
    run_id: Option<String>,
    #[arg(
        long,
        value_name = "ID",
        value_parser = parse_id,
        help = "Id of this start of the run (default: a new UUID). Refused when already used in this run"
    )]
    attempt_id: Option<String>,
}

fn parse_id(raw: &str) -> std::result::Result<String, String> {
    validate_id(raw).map(|()| raw.to_string())
}

/// What the caller wants recorded for this start.
#[derive(Debug, Clone)]
pub struct LineageRequest {
    /// The command that starts the run (`run`, `resume`, `test`).
    pub command: &'static str,
    pub run_id: Option<String>,
    pub attempt_id: Option<String>,
}

impl LineageRequest {
    #[must_use]
    pub fn new(command: &'static str) -> Self {
        Self::with_ids(command, LineageIdArgs::default())
    }

    #[must_use]
    pub fn with_ids(command: &'static str, ids: LineageIdArgs) -> Self {
        Self {
            command,
            run_id: ids.run_id,
            attempt_id: ids.attempt_id,
        }
    }

    fn ids_given(&self) -> bool {
        self.run_id.is_some() || self.attempt_id.is_some()
    }

    /// Read-only check of the given ids against the record, for callers
    /// that do something before the run takes the workdir lock. The start
    /// itself checks again under the lock.
    pub fn check(&self, checkpoint: &Path) -> Result<()> {
        if self.ids_given() {
            self.plan(checkpoint)?;
        }
        Ok(())
    }

    fn plan(&self, checkpoint: &Path) -> Result<LineageStart> {
        let lineage = Lineage::read(checkpoint).context("cannot read the run lineage")?;
        for line in &lineage.unreadable {
            tracing::warn!("{line}");
        }
        lineage
            .plan_start(
                checkpoint.exists(),
                self.run_id.as_deref(),
                self.attempt_id.as_deref(),
            )
            .map_err(anyhow::Error::msg)
    }
}

/// The ids of a recorded start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineageIds {
    pub run_id: String,
    pub attempt_id: String,
}

struct Recorded {
    checkpoint: PathBuf,
    ids: LineageIds,
    has_checkpoint: bool,
}

/// Handle armed by `run_command` after the workdir lock is acquired.
pub struct RunLineageHandle {
    request: LineageRequest,
    recorded: Mutex<Option<Recorded>>,
}

impl RunLineageHandle {
    #[must_use]
    pub fn new(request: LineageRequest) -> Self {
        Self {
            request,
            recorded: Mutex::new(None),
        }
    }

    /// Record the start of this attempt. When the caller gave an id, a start
    /// that cannot be recorded is an error; otherwise it is a warning.
    pub fn arm(&self, checkpoint: &Path, workflow: &Path) -> Result<()> {
        match self.record_start(checkpoint, workflow) {
            Ok(recorded) => {
                *self.lock() = Some(recorded);
                Ok(())
            }
            Err(error) if self.request.ids_given() => {
                Err(error.context("the given run or attempt id was not recorded; nothing ran"))
            }
            Err(error) => {
                tracing::warn!("this attempt is not in the run lineage: {error:#}");
                Ok(())
            }
        }
    }

    fn record_start(&self, checkpoint: &Path, workflow: &Path) -> Result<Recorded> {
        let start = self.request.plan(checkpoint)?;
        if start.new_run {
            append_event(
                checkpoint,
                &LineageEvent::Run {
                    run_id: start.run_id.clone(),
                    at: now(),
                    predates_lineage: start.predates_lineage,
                },
            )?;
        }
        append_event(
            checkpoint,
            &LineageEvent::AttemptStarted {
                run_id: start.run_id.clone(),
                attempt_id: start.attempt_id.clone(),
                at: now(),
                command: self.request.command.to_string(),
                oxo_flow_version: env!("CARGO_PKG_VERSION").to_string(),
                workflow_sha256: compute_file_checksum(workflow).ok(),
            },
        )?;
        Ok(Recorded {
            checkpoint: checkpoint.to_path_buf(),
            ids: LineageIds {
                run_id: start.run_id,
                attempt_id: start.attempt_id,
            },
            has_checkpoint: start.has_checkpoint,
        })
    }

    /// Record, once per run, that the run has a checkpoint. Called after the
    /// first save of every start, which comes before any rule, so a run
    /// killed later is known to have had one.
    pub fn note_checkpoint(&self) {
        if let Some(recorded) = self.lock().as_mut() {
            recorded.note_checkpoint();
        }
    }

    /// Record the outcome. No-op when nothing was recorded at the start.
    pub fn finish(&self, result: &Result<()>) {
        let mut guard = self.lock();
        let Some(recorded) = guard.as_mut() else {
            return;
        };
        // A start can fail after it saved the checkpoint on another path
        // than the normal one (a repair record, for example).
        recorded.note_checkpoint();
        let outcome = if result.is_ok() {
            "succeeded"
        } else {
            "failed"
        };
        recorded.append(&LineageEvent::AttemptEnded {
            run_id: recorded.ids.run_id.clone(),
            attempt_id: recorded.ids.attempt_id.clone(),
            at: now(),
            outcome: outcome.to_string(),
        });
    }

    /// The recorded ids, `None` when this start is not in the record.
    #[must_use]
    pub fn ids(&self) -> Option<LineageIds> {
        self.lock().as_ref().map(|recorded| recorded.ids.clone())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Recorded>> {
        self.recorded
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

impl Recorded {
    fn note_checkpoint(&mut self) {
        if self.has_checkpoint || !self.checkpoint.exists() {
            return;
        }
        self.has_checkpoint = self.append(&LineageEvent::CheckpointWritten {
            run_id: self.ids.run_id.clone(),
            attempt_id: self.ids.attempt_id.clone(),
            at: now(),
        });
    }

    /// Later lines never change the result of the run.
    fn append(&self, event: &LineageEvent) -> bool {
        match append_event(&self.checkpoint, event) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!("the run lineage is incomplete: {error}");
                false
            }
        }
    }
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// One attempt as `status` shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AttemptView {
    pub attempt_id: String,
    pub command: Option<String>,
    /// The recorded outcome, or `running` / `interrupted` without one.
    pub state: String,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
}

/// The recorded run of a checkpoint as `status` shows it.
#[derive(Debug, Default)]
pub struct LineageView {
    run: Option<(String, bool)>,
    attempts: Vec<AttemptView>,
    /// Why the record, or a line of it, could not be read.
    warnings: Vec<String>,
}

/// Attempts that the text output of `status` lists.
const LISTED_ATTEMPTS: usize = 5;

impl LineageView {
    /// Read the record beside `checkpoint`. `workdirs` are the directories
    /// whose lock a live run of this checkpoint may hold: an attempt without
    /// an end counts as interrupted only when none of them is locked.
    #[must_use]
    pub fn load(checkpoint: &Path, workdirs: &[PathBuf]) -> Self {
        // Probed before the record is read: a run that ends in between has
        // written its end line by then, so it is never shown as interrupted.
        let locked = workdirs.iter().any(|dir| WorkdirLock::is_locked(dir));
        let mut lineage = match Lineage::read(checkpoint) {
            Ok(lineage) => lineage,
            Err(error) => {
                return Self {
                    warnings: vec![error.to_string()],
                    ..Self::default()
                };
            }
        };
        let warnings = std::mem::take(&mut lineage.unreadable);
        let Some(run) = lineage.runs.pop() else {
            return Self {
                warnings,
                ..Self::default()
            };
        };
        let last = run.attempts.len().saturating_sub(1);
        let attempts = run
            .attempts
            .into_iter()
            .enumerate()
            .map(|(index, attempt)| AttemptView {
                attempt_id: attempt.attempt_id,
                command: attempt.command,
                // Only the last attempt can be alive: the next one started
                // under the same lock.
                state: attempt.outcome.unwrap_or_else(|| {
                    if locked && index == last {
                        "running".to_string()
                    } else {
                        "interrupted".to_string()
                    }
                }),
                started_at: attempt.started_at,
                ended_at: attempt.ended_at,
            })
            .collect();
        Self {
            run: Some((run.run_id, run.predates_lineage)),
            attempts,
            warnings,
        }
    }

    #[must_use]
    pub fn has_run(&self) -> bool {
        self.run.is_some()
    }

    /// The additive keys of the `status --json` document. `run_id` is `null`
    /// when no run id was recorded.
    #[must_use]
    pub fn to_json(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut map = serde_json::Map::new();
        let run_id = self.run.as_ref().map(|(run_id, _)| run_id);
        let attempt_id = self.attempts.last().map(|attempt| &attempt.attempt_id);
        map.insert("run_id".to_string(), serde_json::json!(run_id));
        map.insert("attempt_id".to_string(), serde_json::json!(attempt_id));
        map.insert("attempts".to_string(), serde_json::json!(self.attempts));
        if self.run.as_ref().is_some_and(|(_, predates)| *predates) {
            map.insert("predates_lineage".to_string(), serde_json::json!(true));
        }
        if !self.warnings.is_empty() {
            map.insert(
                "lineage_warnings".to_string(),
                serde_json::json!(self.warnings),
            );
        }
        map
    }

    /// Print the record on stderr, in the style of `status`.
    pub fn print(&self) {
        match &self.run {
            Some((run_id, predates)) => {
                let note = if *predates {
                    " (the checkpoint is older than this record; earlier attempts are unknown)"
                } else {
                    ""
                };
                eprintln!("  Run:       {run_id}{note}");
                eprintln!("  Attempts:  {}", self.attempts.len());
                let hidden = self.attempts.len().saturating_sub(LISTED_ATTEMPTS);
                if hidden > 0 {
                    eprintln!("    ({hidden} earlier, see --json)");
                }
                for attempt in &self.attempts[hidden..] {
                    let line = format!(
                        "{} {} ({}, started {})",
                        attempt.attempt_id,
                        attempt.state,
                        attempt.command.as_deref().unwrap_or("unknown command"),
                        attempt
                            .started_at
                            .as_deref()
                            .unwrap_or("at an unknown time"),
                    );
                    // The file is writable by rules: no terminal control.
                    eprintln!("    {}", line.replace(char::is_control, "?"));
                }
            }
            None if self.warnings.is_empty() => {
                eprintln!("  Run:       no run id was recorded for this checkpoint");
            }
            None => eprintln!("  Run:       unknown, the run lineage could not be read"),
        }
    }

    /// Name what could not be read, on stderr, with and without `--json`.
    pub fn print_warnings(&self) {
        for warning in &self.warnings {
            eprintln!("{} {warning}", "Warning:".bold().yellow());
        }
    }
}

/// The directories whose lock a live run of `checkpoint` may hold: the given
/// `--workdir`, the directory around `.oxo-flow/`, and the workdir recorded
/// in the checkpoint (which names the original in a copied folder).
#[must_use]
pub fn lock_candidates(
    checkpoint: &Path,
    given: Option<&Path>,
    recorded: Option<&str>,
) -> Vec<PathBuf> {
    let around = checkpoint
        .parent()
        .filter(|dir| dir.file_name().is_some_and(|name| name == ".oxo-flow"))
        .map(|dir| oxo_flow_core::parent_dir(dir).to_path_buf());
    given
        .map(Path::to_path_buf)
        .into_iter()
        .chain(around)
        .chain(recorded.map(PathBuf::from))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxo_flow_core::lineage::lineage_path;

    /// A workdir with its default checkpoint path; the checkpoint itself is
    /// not written.
    fn workdir() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
        (dir, checkpoint)
    }

    fn start(
        checkpoint: &Path,
        run_id: Option<&str>,
        attempt_id: Option<&str>,
    ) -> RunLineageHandle {
        RunLineageHandle::new(LineageRequest {
            command: "run",
            run_id: run_id.map(str::to_string),
            attempt_id: attempt_id.map(str::to_string),
        })
        .armed(checkpoint)
    }

    impl RunLineageHandle {
        fn armed(self, checkpoint: &Path) -> Self {
            self.arm(checkpoint, Path::new("no-such.oxoflow")).unwrap();
            self
        }

        fn run_id(&self) -> String {
            self.ids().expect("recorded").run_id
        }
    }

    fn states(checkpoint: &Path) -> Vec<String> {
        LineageView::load(checkpoint, &[])
            .attempts
            .into_iter()
            .map(|attempt| attempt.state)
            .collect()
    }

    #[test]
    fn a_failed_first_start_and_its_repetition_are_one_run() {
        let (_dir, checkpoint) = workdir();
        let first = start(&checkpoint, Some("r1"), Some("a1"));
        first.finish(&Err(anyhow::anyhow!("preflight")));
        let second = start(&checkpoint, None, None);
        std::fs::write(&checkpoint, "{}").unwrap();
        second.note_checkpoint();
        second.finish(&Ok(()));
        assert_eq!(second.run_id(), "r1");
        assert_eq!(states(&checkpoint), ["failed", "succeeded"]);
    }

    #[test]
    fn a_run_killed_before_its_checkpoint_goes_on_and_after_it_does_not() {
        let (_dir, checkpoint) = workdir();
        // Dropped without `finish`: what a killed process leaves.
        drop(start(&checkpoint, Some("r1"), None));
        let second = start(&checkpoint, None, None);
        assert_eq!(second.run_id(), "r1");
        std::fs::write(&checkpoint, "{}").unwrap();
        second.note_checkpoint();
        drop(second);
        std::fs::remove_file(&checkpoint).unwrap();
        assert_ne!(start(&checkpoint, None, None).run_id(), "r1");
    }

    #[test]
    fn a_checkpoint_saved_on_another_path_is_noted_at_the_end() {
        let (_dir, checkpoint) = workdir();
        let first = start(&checkpoint, None, None);
        std::fs::write(&checkpoint, "{}").unwrap();
        first.finish(&Err(anyhow::anyhow!("type admission")));
        std::fs::remove_file(&checkpoint).unwrap();
        assert_ne!(start(&checkpoint, None, None).run_id(), first.run_id());
    }

    #[test]
    fn the_checkpoint_is_noted_once_per_run() {
        let (_dir, checkpoint) = workdir();
        for _ in 0..3 {
            let handle = start(&checkpoint, None, None);
            std::fs::write(&checkpoint, "{}").unwrap();
            handle.note_checkpoint();
            handle.finish(&Ok(()));
        }
        let text = std::fs::read_to_string(lineage_path(&checkpoint)).unwrap();
        assert_eq!(text.matches("checkpoint_written").count(), 1, "{text}");
        assert_eq!(text.lines().count(), 1 + 3 * 2 + 1, "{text}");
    }

    #[test]
    fn a_record_that_cannot_be_written_fails_only_a_start_with_ids() {
        let (_dir, checkpoint) = workdir();
        std::fs::create_dir_all(lineage_path(&checkpoint)).unwrap();
        let without = start(&checkpoint, None, None);
        assert_eq!(without.ids(), None);
        without.finish(&Ok(()));

        let given = RunLineageHandle::new(LineageRequest {
            attempt_id: Some("a1".to_string()),
            ..LineageRequest::new("run")
        });
        let error = given.arm(&checkpoint, Path::new("w")).unwrap_err();
        assert!(format!("{error:#}").contains("nothing ran"), "{error:#}");
    }

    #[test]
    fn finish_without_arm_is_a_noop() {
        let (_dir, checkpoint) = workdir();
        RunLineageHandle::new(LineageRequest::new("run")).finish(&Ok(()));
        assert!(!lineage_path(&checkpoint).exists());
    }

    #[test]
    fn an_open_attempt_is_interrupted_only_without_a_lock() {
        let (dir, checkpoint) = workdir();
        drop(start(&checkpoint, None, None));
        drop(start(&checkpoint, None, None));
        let workdirs = lock_candidates(&checkpoint, None, None);
        assert_eq!(workdirs, [dir.path()]);
        let lock = WorkdirLock::acquire(dir.path()).unwrap();
        let view = LineageView::load(&checkpoint, &workdirs);
        assert_eq!(view.attempts[0].state, "interrupted");
        assert_eq!(view.attempts[1].state, "running");
        drop(lock);
        assert_eq!(states(&checkpoint), ["interrupted", "interrupted"]);
    }

    #[test]
    fn a_checkpoint_without_record_says_so() {
        let (_dir, checkpoint) = workdir();
        let view = LineageView::load(&checkpoint, &[]);
        assert!(!view.has_run());
        assert_eq!(
            serde_json::Value::Object(view.to_json()),
            serde_json::json!({"run_id": null, "attempt_id": null, "attempts": []})
        );
    }
}
