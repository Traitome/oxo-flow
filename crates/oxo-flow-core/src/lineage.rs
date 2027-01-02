//! Run lineage: a lasting id for a run and for each of its attempts.
//!
//! A *run* is the result lineage of ONE checkpoint: the checkpoint and the
//! outputs it describes. Every start that works on this checkpoint (`run`,
//! `resume`, a retry) is an *attempt* of that run. The record is the sidecar
//! `<checkpoint>.lineage.jsonl`, one JSON object per line.
//!
//! The file is append-only and never rewritten, so a binary that does not
//! know a later event or field cannot drop it. The price is that a crash may
//! cut the last line: the next writer ends such a line first, and the reader
//! names an unreadable line by file and number and goes on.
//!
//! A new run begins when the checkpoint is missing, except when the recorded
//! run never had one: no rule can have started then, and a planned run keeps
//! its id over a failed first start. The `checkpoint_written` event is what
//! tells the two apart. A file check alone could not, because a deleted
//! checkpoint and one that was never written look the same afterwards.
//!
//! The record lives in a directory that rules can write to. It is
//! self-declared evidence, not authentication.
//!
//! This module is in the core crate because the web server, which cannot
//! depend on the CLI, has to read the same file.

use serde::{Deserialize, Serialize};
use std::io::{Error, ErrorKind, Read as _, Result, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

/// Version of the line format. New fields and new events do not change it.
pub const LINEAGE_SCHEMA_VERSION: u32 = 1;

/// Longest accepted run or attempt id, in bytes.
pub const LINEAGE_ID_MAX_BYTES: usize = 128;

/// Largest lineage file that is read. An attempt takes well under 1 KiB, so
/// a larger file is not a lineage record.
pub const LINEAGE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// `<checkpoint>.lineage.jsonl`: one record per checkpoint, so variant
/// checkpoints that share a workdir are separate runs.
#[must_use]
pub fn lineage_path(checkpoint: &Path) -> PathBuf {
    let mut name = checkpoint
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".lineage.jsonl");
    checkpoint.with_file_name(name)
}

/// Check a run or attempt id. Ids are opaque: only emptiness, length, and
/// control characters are judged.
pub fn validate_id(id: &str) -> std::result::Result<(), String> {
    if id.is_empty() {
        return Err("an id must not be empty".to_string());
    }
    if id.len() > LINEAGE_ID_MAX_BYTES {
        return Err(format!(
            "an id must be at most {LINEAGE_ID_MAX_BYTES} bytes long, got {}",
            id.len()
        ));
    }
    if id.chars().any(char::is_control) {
        return Err("an id must not contain control characters".to_string());
    }
    Ok(())
}

/// One line of the lineage file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum LineageEvent {
    /// A run begins.
    Run {
        run_id: String,
        at: String,
        /// The checkpoint is older than this record, so earlier attempts
        /// are unknown.
        #[serde(default)]
        predates_lineage: bool,
    },
    /// A process started to work on the run.
    AttemptStarted {
        run_id: String,
        attempt_id: String,
        at: String,
        /// The command that started it (`run`, `resume`, `test`).
        command: String,
        oxo_flow_version: String,
        /// Content digest (`sha256:<hex>`) of the main workflow file, absent
        /// when it could not be read.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workflow_sha256: Option<String>,
    },
    /// The run has a checkpoint from here on. Once per run.
    CheckpointWritten {
        run_id: String,
        attempt_id: String,
        at: String,
    },
    /// The attempt returned. A killed process leaves no such line.
    AttemptEnded {
        run_id: String,
        attempt_id: String,
        at: String,
        /// `succeeded` or `failed`; kept as text so that a later value does
        /// not make the line unreadable.
        outcome: String,
    },
    /// An event of a later version.
    #[serde(other)]
    Unknown,
}

#[derive(Serialize)]
struct LineageLine<'a> {
    schema_version: u32,
    #[serde(flatten)]
    event: &'a LineageEvent,
}

/// One recorded attempt. `started_at` and `command` are missing when the
/// line of the start could not be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineageAttempt {
    pub attempt_id: String,
    pub command: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    /// `None`: no end is recorded, so the attempt is running or was killed.
    pub outcome: Option<String>,
}

/// One recorded run with its attempts, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineageRun {
    pub run_id: String,
    pub predates_lineage: bool,
    /// Whether an attempt of this run ever got as far as a checkpoint.
    pub has_checkpoint: bool,
    pub attempts: Vec<LineageAttempt>,
}

/// Everything a lineage file says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lineage {
    /// Oldest first; the last one is the current run.
    pub runs: Vec<LineageRun>,
    /// One message per unreadable line, with file and line number.
    pub unreadable: Vec<String>,
}

/// What a start has to record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineageStart {
    pub run_id: String,
    pub attempt_id: String,
    /// The start begins a new run, so a `run` line comes first.
    pub new_run: bool,
    pub predates_lineage: bool,
    /// The run already has its `checkpoint_written` line (or predates it).
    pub has_checkpoint: bool,
}

impl Lineage {
    /// Read the record beside `checkpoint`. A missing file is an empty
    /// record. Refuses a symlink, anything that is not a regular file, and a
    /// file over [`LINEAGE_MAX_BYTES`].
    pub fn read(checkpoint: &Path) -> Result<Self> {
        Self::read_with_cap(checkpoint, LINEAGE_MAX_BYTES)
    }

    fn read_with_cap(checkpoint: &Path, max_bytes: u64) -> Result<Self> {
        let path = lineage_path(checkpoint);
        refuse_symlink(&path)?;
        let file = match crate::result::open_read_nofollow(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(error) => return Err(in_file(&path, &error)),
        };
        refuse_special_file(&path, &file)?;
        let mut bytes = Vec::new();
        file.take(max_bytes.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|error| in_file(&path, &error))?;
        if bytes.len() as u64 > max_bytes {
            return Err(Error::other(format!(
                "{} is larger than {max_bytes} bytes and was not read",
                path.display()
            )));
        }
        Ok(Self::parse(&path, &bytes))
    }

    fn parse(path: &Path, bytes: &[u8]) -> Self {
        let mut lineage = Self::default();
        for (index, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
            if line.trim_ascii().is_empty() {
                continue;
            }
            let event = serde_json::from_slice::<LineageEvent>(line)
                .map_err(|error| error.to_string())
                .and_then(|event| event.check_ids().map(|()| event));
            match event {
                Ok(event) => lineage.apply(event),
                Err(error) => lineage.unreadable.push(format!(
                    "{}:{}: unreadable lineage line: {error}",
                    path.display(),
                    index + 1
                )),
            }
        }
        lineage
    }

    fn apply(&mut self, event: LineageEvent) {
        match event {
            LineageEvent::Run {
                run_id,
                predates_lineage,
                ..
            } => {
                let run = self.run_mut(run_id);
                run.predates_lineage = predates_lineage;
                run.has_checkpoint |= predates_lineage;
            }
            LineageEvent::AttemptStarted {
                run_id,
                attempt_id,
                at,
                command,
                ..
            } => {
                let attempt = self.run_mut(run_id).attempt_mut(attempt_id);
                attempt.started_at = Some(at);
                attempt.command = Some(command);
            }
            LineageEvent::CheckpointWritten { run_id, .. } => {
                self.run_mut(run_id).has_checkpoint = true;
            }
            LineageEvent::AttemptEnded {
                run_id,
                attempt_id,
                at,
                outcome,
            } => {
                let attempt = self.run_mut(run_id).attempt_mut(attempt_id);
                attempt.ended_at = Some(at);
                attempt.outcome = Some(outcome);
            }
            LineageEvent::Unknown => {}
        }
    }

    /// The run with this id, created when its `run` line was unreadable.
    fn run_mut(&mut self, run_id: String) -> &mut LineageRun {
        let index = match self.runs.iter().rposition(|run| run.run_id == run_id) {
            Some(index) => index,
            None => {
                self.runs.push(LineageRun {
                    run_id,
                    ..LineageRun::default()
                });
                self.runs.len() - 1
            }
        };
        &mut self.runs[index]
    }

    /// The run the checkpoint belongs to.
    #[must_use]
    pub fn current(&self) -> Option<&LineageRun> {
        self.runs.last()
    }

    /// Decide whether a start continues the recorded run or begins a new
    /// one, and refuse a given id that contradicts the record. Ids that are
    /// not given are new UUIDs (v4).
    pub fn plan_start(
        &self,
        checkpoint_exists: bool,
        run_id: Option<&str>,
        attempt_id: Option<&str>,
    ) -> std::result::Result<LineageStart, String> {
        for id in run_id.iter().chain(attempt_id.iter()) {
            validate_id(id)?;
        }
        let new_id = || uuid::Uuid::new_v4().to_string();
        let continued = self
            .current()
            .filter(|run| checkpoint_exists || !run.has_checkpoint);
        let Some(run) = continued else {
            if let Some(id) = run_id
                && self.runs.iter().any(|run| run.run_id == id)
            {
                return Err(format!(
                    "run id '{id}' belongs to an earlier run whose checkpoint is gone; \
                     a new run needs a new id"
                ));
            }
            return Ok(LineageStart {
                run_id: run_id.map_or_else(new_id, str::to_string),
                attempt_id: attempt_id.map_or_else(new_id, str::to_string),
                new_run: true,
                predates_lineage: checkpoint_exists,
                has_checkpoint: checkpoint_exists,
            });
        };
        if let Some(id) = run_id
            && id != run.run_id
        {
            return Err(format!(
                "run id '{id}' conflicts with the recorded run '{}'; omit --run-id to \
                 continue that run, or start a new one with another --checkpoint",
                run.run_id
            ));
        }
        if let Some(id) = attempt_id
            && run.attempts.iter().any(|attempt| attempt.attempt_id == id)
        {
            return Err(format!(
                "attempt id '{id}' is already used in run '{}'; every start needs its own",
                run.run_id
            ));
        }
        Ok(LineageStart {
            run_id: run.run_id.clone(),
            attempt_id: attempt_id.map_or_else(new_id, str::to_string),
            new_run: false,
            predates_lineage: run.predates_lineage,
            has_checkpoint: run.has_checkpoint,
        })
    }
}

impl LineageRun {
    fn attempt_mut(&mut self, attempt_id: String) -> &mut LineageAttempt {
        let index = match self
            .attempts
            .iter()
            .rposition(|attempt| attempt.attempt_id == attempt_id)
        {
            Some(index) => index,
            None => {
                self.attempts.push(LineageAttempt {
                    attempt_id,
                    ..LineageAttempt::default()
                });
                self.attempts.len() - 1
            }
        };
        &mut self.attempts[index]
    }
}

impl LineageEvent {
    /// Ids are printed and passed on, so a line with an id that no writer
    /// accepts counts as unreadable.
    fn check_ids(&self) -> std::result::Result<(), String> {
        match self {
            Self::Run { run_id, .. } => validate_id(run_id),
            Self::AttemptStarted {
                run_id, attempt_id, ..
            }
            | Self::CheckpointWritten {
                run_id, attempt_id, ..
            }
            | Self::AttemptEnded {
                run_id, attempt_id, ..
            } => validate_id(run_id).and_then(|()| validate_id(attempt_id)),
            Self::Unknown => Ok(()),
        }
    }
}

/// Add one line to the record beside `checkpoint` and sync it. The caller
/// holds the workdir lock. The line goes out in one write call; when the
/// file does not end in a newline (a writer was killed, or the disk was
/// full), that newline comes first. A symlink is not followed.
pub fn append_event(checkpoint: &Path, event: &LineageEvent) -> Result<()> {
    let path = lineage_path(checkpoint);
    append_line(&path, event).map_err(|error| in_file(&path, &error))
}

fn append_line(path: &Path, event: &LineageEvent) -> Result<()> {
    std::fs::create_dir_all(crate::parent_dir(path))?;
    refuse_symlink(path)?;
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    let mut file = options.open(path)?;
    refuse_special_file(path, &file)?;

    let mut bytes = Vec::new();
    let is_new = file.metadata()?.len() == 0;
    if !is_new {
        let mut last = [0_u8];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            bytes.push(b'\n');
        }
    }
    serde_json::to_writer(
        &mut bytes,
        &LineageLine {
            schema_version: LINEAGE_SCHEMA_VERSION,
            event,
        },
    )?;
    bytes.push(b'\n');
    file.write_all(&bytes)?;
    file.sync_all()?;
    if is_new {
        crate::atomic_file::sync_parent_dir(path)?;
    }
    Ok(())
}

/// `O_NOFOLLOW` already refuses a symlink on unix; this names the reason and
/// covers the other platforms.
fn refuse_symlink(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Error::other(format!(
            "{} is a symlink, which is not followed",
            path.display()
        ))),
        _ => Ok(()),
    }
}

fn refuse_special_file(path: &Path, file: &std::fs::File) -> Result<()> {
    if file.metadata()?.is_file() {
        return Ok(());
    }
    Err(Error::other(format!(
        "{} is not a regular file",
        path.display()
    )))
}

/// Name the file in an I/O error, once.
fn in_file(path: &Path, error: &Error) -> Error {
    let message = error.to_string();
    let name = path.display().to_string();
    if message.starts_with(&name) {
        return Error::new(error.kind(), message);
    }
    Error::new(error.kind(), format!("{name}: {message}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AT: &str = "2027-01-02T03:04:05Z";

    fn run(run_id: &str, predates_lineage: bool) -> LineageEvent {
        LineageEvent::Run {
            run_id: run_id.to_string(),
            at: AT.to_string(),
            predates_lineage,
        }
    }

    fn started(run_id: &str, attempt_id: &str) -> LineageEvent {
        LineageEvent::AttemptStarted {
            run_id: run_id.to_string(),
            attempt_id: attempt_id.to_string(),
            at: AT.to_string(),
            command: "run".to_string(),
            oxo_flow_version: "1.2.3".to_string(),
            workflow_sha256: None,
        }
    }

    fn with_checkpoint(run_id: &str, attempt_id: &str) -> LineageEvent {
        LineageEvent::CheckpointWritten {
            run_id: run_id.to_string(),
            attempt_id: attempt_id.to_string(),
            at: AT.to_string(),
        }
    }

    fn ended(run_id: &str, attempt_id: &str, outcome: &str) -> LineageEvent {
        LineageEvent::AttemptEnded {
            run_id: run_id.to_string(),
            attempt_id: attempt_id.to_string(),
            at: AT.to_string(),
            outcome: outcome.to_string(),
        }
    }

    /// A checkpoint path in a fresh directory with these events recorded.
    fn recorded(events: &[LineageEvent]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("checkpoint.json");
        for event in events {
            append_event(&checkpoint, event).unwrap();
        }
        (dir, checkpoint)
    }

    fn text(checkpoint: &Path) -> String {
        std::fs::read_to_string(lineage_path(checkpoint)).unwrap()
    }

    #[test]
    fn a_line_carries_the_documented_fields() {
        let (_dir, checkpoint) = recorded(&[run("r1", false), ended("r1", "a1", "succeeded")]);
        assert_eq!(
            text(&checkpoint),
            "{\"schema_version\":1,\"event\":\"run\",\"run_id\":\"r1\",\
             \"at\":\"2027-01-02T03:04:05Z\",\"predates_lineage\":false}\n\
             {\"schema_version\":1,\"event\":\"attempt_ended\",\"run_id\":\"r1\",\
             \"attempt_id\":\"a1\",\"at\":\"2027-01-02T03:04:05Z\",\"outcome\":\"succeeded\"}\n"
        );
    }

    #[test]
    fn variant_checkpoints_have_their_own_record() {
        assert_eq!(
            lineage_path(Path::new("/w/.oxo-flow/checkpoint.json")),
            Path::new("/w/.oxo-flow/checkpoint.json.lineage.jsonl")
        );
        assert_ne!(
            lineage_path(Path::new("smoke.json")),
            lineage_path(Path::new("full.json"))
        );
    }

    #[test]
    fn a_missing_file_is_an_empty_record() {
        let dir = tempfile::tempdir().unwrap();
        let lineage = Lineage::read(&dir.path().join("checkpoint.json")).unwrap();
        assert_eq!(lineage, Lineage::default());
    }

    #[test]
    fn attempts_are_paired_with_their_end() {
        let (_dir, checkpoint) = recorded(&[
            run("r1", false),
            started("r1", "a1"),
            with_checkpoint("r1", "a1"),
            ended("r1", "a1", "failed"),
            started("r1", "a2"),
        ]);
        let lineage = Lineage::read(&checkpoint).unwrap();
        let current = lineage.current().unwrap();
        assert!(current.has_checkpoint);
        assert_eq!(current.attempts.len(), 2);
        assert_eq!(current.attempts[0].outcome.as_deref(), Some("failed"));
        assert_eq!(current.attempts[1].attempt_id, "a2");
        assert_eq!(current.attempts[1].outcome, None);
        assert!(lineage.unreadable.is_empty());
    }

    #[test]
    fn a_cut_last_line_is_ended_by_the_next_writer() {
        let (_dir, checkpoint) = recorded(&[run("r1", false), started("r1", "a1")]);
        let path = lineage_path(&checkpoint);
        let mut cut = text(&checkpoint);
        cut.push_str("{\"schema_version\":1,\"event\":\"attempt_en");
        std::fs::write(&path, &cut).unwrap();

        append_event(&checkpoint, &started("r1", "a2")).unwrap();

        assert!(text(&checkpoint).starts_with(&format!("{cut}\n")));
        let lineage = Lineage::read(&checkpoint).unwrap();
        assert_eq!(lineage.current().unwrap().attempts.len(), 2);
        assert_eq!(lineage.unreadable.len(), 1);
        assert!(
            lineage.unreadable[0].starts_with(&format!("{}:3: ", path.display())),
            "{:?}",
            lineage.unreadable
        );
    }

    #[test]
    fn a_complete_last_line_without_newline_still_counts() {
        let (_dir, checkpoint) = recorded(&[run("r1", false), started("r1", "a1")]);
        let whole = text(&checkpoint);
        std::fs::write(lineage_path(&checkpoint), whole.trim_end()).unwrap();
        append_event(&checkpoint, &ended("r1", "a1", "succeeded")).unwrap();
        let lineage = Lineage::read(&checkpoint).unwrap();
        assert!(lineage.unreadable.is_empty());
        assert_eq!(
            lineage.current().unwrap().attempts[0].outcome.as_deref(),
            Some("succeeded")
        );
    }

    #[test]
    fn a_broken_line_in_the_middle_is_named_and_passed_over() {
        let (_dir, checkpoint) = recorded(&[run("r1", false), started("r1", "a1")]);
        let mut bytes = std::fs::read(lineage_path(&checkpoint)).unwrap();
        bytes.extend_from_slice(b"\xff\xfe not json\n\n{\"event\":\"run\"}\n");
        std::fs::write(lineage_path(&checkpoint), bytes).unwrap();
        append_event(&checkpoint, &ended("r1", "a1", "succeeded")).unwrap();

        let lineage = Lineage::read(&checkpoint).unwrap();
        let name = lineage_path(&checkpoint).display().to_string();
        assert_eq!(lineage.unreadable.len(), 2, "{:?}", lineage.unreadable);
        assert!(lineage.unreadable[0].starts_with(&format!("{name}:3: ")));
        assert!(lineage.unreadable[1].starts_with(&format!("{name}:5: ")));
        assert_eq!(
            lineage.current().unwrap().attempts[0].outcome.as_deref(),
            Some("succeeded")
        );
    }

    #[test]
    fn an_unreadable_run_line_does_not_lose_the_run() {
        let (_dir, checkpoint) = recorded(&[started("r1", "a1")]);
        let whole = text(&checkpoint);
        std::fs::write(lineage_path(&checkpoint), format!("{{broken\n{whole}")).unwrap();
        let lineage = Lineage::read(&checkpoint).unwrap();
        assert_eq!(lineage.current().unwrap().run_id, "r1");
    }

    #[test]
    fn unknown_events_and_fields_are_ignored_and_survive() {
        let (_dir, checkpoint) = recorded(&[run("r1", false)]);
        let later = "{\"schema_version\":1,\"event\":\"link\",\"run_id\":\"r0\",\"kind\":\"used\"}\n\
             {\"schema_version\":1,\"event\":\"attempt_started\",\"run_id\":\"r1\",\
             \"attempt_id\":\"a1\",\"at\":\"x\",\"command\":\"run\",\
             \"oxo_flow_version\":\"9\",\"task\":{\"id\":7}}\n";
        let before = format!("{}{later}", text(&checkpoint));
        std::fs::write(lineage_path(&checkpoint), &before).unwrap();
        append_event(&checkpoint, &ended("r1", "a1", "paused")).unwrap();

        assert!(text(&checkpoint).starts_with(&before));
        let lineage = Lineage::read(&checkpoint).unwrap();
        assert!(lineage.unreadable.is_empty(), "{:?}", lineage.unreadable);
        assert_eq!(lineage.runs.len(), 1, "a link names a run, it is no run");
        assert_eq!(
            lineage.current().unwrap().attempts[0].outcome.as_deref(),
            Some("paused")
        );
    }

    #[test]
    fn an_id_with_control_characters_makes_a_line_unreadable() {
        let (_dir, checkpoint) = recorded(&[run("r\u{1b}[2J", false)]);
        let lineage = Lineage::read(&checkpoint).unwrap();
        assert!(lineage.runs.is_empty());
        assert_eq!(lineage.unreadable.len(), 1);
    }

    #[test]
    fn a_file_over_the_cap_is_refused() {
        let (_dir, checkpoint) = recorded(&[run("r1", false)]);
        let size = std::fs::metadata(lineage_path(&checkpoint)).unwrap().len();
        assert!(Lineage::read_with_cap(&checkpoint, size).is_ok());
        let error = Lineage::read_with_cap(&checkpoint, size - 1).unwrap_err();
        assert!(error.to_string().contains("larger than"), "{error}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_neither_read_nor_written() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("checkpoint.json");
        let target = dir.path().join("target");
        std::fs::write(&target, "").unwrap();
        std::os::unix::fs::symlink(&target, lineage_path(&checkpoint)).unwrap();
        for error in [
            Lineage::read(&checkpoint).unwrap_err(),
            append_event(&checkpoint, &run("r1", false)).unwrap_err(),
        ] {
            assert!(error.to_string().contains("symlink"), "{error}");
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "");
    }

    #[test]
    fn a_directory_in_its_place_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let checkpoint = dir.path().join("checkpoint.json");
        std::fs::create_dir(lineage_path(&checkpoint)).unwrap();
        assert!(Lineage::read(&checkpoint).is_err());
        assert!(append_event(&checkpoint, &run("r1", false)).is_err());
    }

    #[test]
    fn ids_are_opaque_but_bounded() {
        for id in ["x", "task 7/é", "0190-uuid", &"a".repeat(128)] {
            assert_eq!(validate_id(id), Ok(()), "{id}");
        }
        for id in ["", "a\nb", "\u{7f}", &"a".repeat(129), &"é".repeat(65)] {
            assert!(validate_id(id).is_err(), "{id:?}");
        }
    }

    fn lineage(events: &[LineageEvent]) -> Lineage {
        let mut lineage = Lineage::default();
        for event in events {
            lineage.apply(event.clone());
        }
        lineage
    }

    #[test]
    fn the_first_start_begins_a_run() {
        let start = Lineage::default().plan_start(false, None, None).unwrap();
        assert!(start.new_run && !start.predates_lineage && !start.has_checkpoint);
        assert!(uuid::Uuid::parse_str(&start.run_id).is_ok());
        assert!(uuid::Uuid::parse_str(&start.attempt_id).is_ok());
        assert_ne!(start.run_id, start.attempt_id);
    }

    #[test]
    fn an_old_checkpoint_gets_a_run_that_predates_lineage() {
        let start = Lineage::default()
            .plan_start(true, Some("r1"), Some("a1"))
            .unwrap();
        assert!(start.new_run && start.predates_lineage && start.has_checkpoint);
        assert_eq!(
            (start.run_id.as_str(), start.attempt_id.as_str()),
            ("r1", "a1")
        );
    }

    #[test]
    fn a_checkpoint_continues_its_run() {
        let record = lineage(&[run("r1", false), started("r1", "a1")]);
        for given in [None, Some("r1")] {
            let start = record.plan_start(true, given, None).unwrap();
            assert!(!start.new_run);
            assert_eq!(start.run_id, "r1");
        }
    }

    #[test]
    fn a_run_without_any_checkpoint_goes_on() {
        // Planned only, failed early, and killed early: no attempt got as far
        // as a checkpoint, so the missing file is no deleted one.
        for events in [
            vec![run("r1", false)],
            vec![
                run("r1", false),
                started("r1", "a1"),
                ended("r1", "a1", "failed"),
            ],
            vec![run("r1", false), started("r1", "a1")],
        ] {
            let start = lineage(&events).plan_start(false, None, None).unwrap();
            assert!(!start.new_run, "{events:?}");
            assert_eq!(start.run_id, "r1");
        }
    }

    #[test]
    fn a_deleted_checkpoint_begins_a_new_run() {
        for events in [
            vec![
                run("r1", false),
                started("r1", "a1"),
                with_checkpoint("r1", "a1"),
                ended("r1", "a1", "succeeded"),
            ],
            // Killed after the checkpoint was written.
            vec![
                run("r1", false),
                started("r1", "a1"),
                with_checkpoint("r1", "a1"),
            ],
            vec![run("r1", true), started("r1", "a1")],
        ] {
            let record = lineage(&events);
            let start = record.plan_start(false, None, None).unwrap();
            assert!(start.new_run && !start.predates_lineage, "{events:?}");
            assert_ne!(start.run_id, "r1");
            let error = record.plan_start(false, Some("r1"), None).unwrap_err();
            assert!(error.contains("earlier run"), "{error}");
        }
    }

    #[test]
    fn conflicting_ids_are_refused() {
        let record = lineage(&[run("r1", false), started("r1", "a1")]);
        for checkpoint_exists in [true, false] {
            let error = record
                .plan_start(checkpoint_exists, Some("r2"), None)
                .unwrap_err();
            assert!(error.contains("'r2'") && error.contains("'r1'"), "{error}");
            let error = record
                .plan_start(checkpoint_exists, None, Some("a1"))
                .unwrap_err();
            assert!(error.contains("already used"), "{error}");
        }
        assert!(record.plan_start(true, Some(""), None).is_err());
    }

    #[test]
    fn an_attempt_id_may_return_in_another_run() {
        let record = lineage(&[
            run("r1", false),
            started("r1", "a1"),
            with_checkpoint("r1", "a1"),
        ]);
        let start = record.plan_start(false, Some("r2"), Some("a1")).unwrap();
        assert!(start.new_run);
    }
}
