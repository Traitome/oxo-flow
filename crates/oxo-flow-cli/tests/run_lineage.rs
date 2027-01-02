//! The run lineage at the command line: which starts are recorded, when a
//! run goes on and when a new one begins, and what `run`, `resume` and
//! `status` report. The file format itself is tested in
//! `oxo_flow_core::lineage`.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const GOOD: &str = r#"
[workflow]
name = "lineage"

[[rules]]
name = "make"
output = ["out.txt"]
shell = "echo hi > out.txt"
"#;

const FAILING: &str = r#"
[workflow]
name = "lineage"

[[rules]]
name = "make"
output = ["out.txt"]
shell = "exit 1"
"#;

/// The rule says that it runs, and then goes on until it is killed.
const SLOW: &str = r#"
[workflow]
name = "lineage"

[[rules]]
name = "make"
output = ["out.txt"]
shell = "touch started && sleep 60"
"#;

struct Workdir(tempfile::TempDir);

impl Workdir {
    fn new(workflow: &str) -> Self {
        let workdir = Self(tempfile::tempdir().unwrap());
        workdir.workflow(workflow);
        workdir
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn workflow(&self, text: &str) {
        std::fs::write(self.path().join("w.oxoflow"), text).unwrap();
    }

    fn checkpoint(&self) -> PathBuf {
        self.path().join(".oxo-flow/checkpoint.json")
    }

    fn record(&self) -> PathBuf {
        self.path().join(".oxo-flow/checkpoint.json.lineage.jsonl")
    }

    fn lines(&self) -> Vec<Value> {
        events(&self.record())
    }

    fn command(&self, args: &[&str]) -> Command {
        command(self.path(), args)
    }

    fn cli(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Run a `--json` command that is expected to succeed.
    fn json(&self, args: &[&str]) -> Value {
        let output = self.cli(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        document(&output)
    }
}

fn command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_oxo-flow"));
    command
        .args(args)
        .current_dir(dir)
        .env("OXO_FLOW_AI_PROVIDER", "disabled");
    command
}

fn document(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn events(record: &Path) -> Vec<Value> {
    std::fs::read_to_string(record)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn names(events: &[Value]) -> Vec<&str> {
    events
        .iter()
        .map(|event| event["event"].as_str().unwrap())
        .collect()
}

fn states(status: &Value) -> Vec<&str> {
    status["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|attempt| attempt["state"].as_str().unwrap())
        .collect()
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn run_resume_and_status_report_the_same_run() {
    let dir = Workdir::new(GOOD);
    let run = dir.json(&["run", "w.oxoflow", "--json"]);
    let resume = dir.json(&["resume", ".oxo-flow/checkpoint.json", "--json"]);
    let status = dir.json(&["status", "--json"]);

    assert!(run["run_id"].is_string(), "{run}");
    assert_eq!(resume["run_id"], run["run_id"]);
    assert_ne!(resume["attempt_id"], run["attempt_id"]);
    assert_eq!(status["run_id"], run["run_id"]);
    assert_eq!(status["attempt_id"], resume["attempt_id"]);
    assert_eq!(states(&status), ["succeeded", "succeeded"]);
    assert_eq!(status["attempts"][1]["command"], "resume");
    assert!(status.get("predates_lineage").is_none(), "{status}");

    let lines = dir.lines();
    assert_eq!(
        names(&lines),
        [
            "run",
            "attempt_started",
            "checkpoint_written",
            "attempt_ended",
            "attempt_started",
            "attempt_ended"
        ]
    );
    assert!(lines.iter().all(|line| line["schema_version"] == 1));
    let checkpoint: Value =
        serde_json::from_slice(&std::fs::read(dir.checkpoint()).unwrap()).unwrap();
    assert_eq!(
        lines[1]["workflow_sha256"],
        checkpoint["workflow_content_hash"]
    );
    let text = stderr(&dir.cli(&["status"]));
    assert!(text.contains(run["run_id"].as_str().unwrap()), "{text}");
}

#[test]
fn a_start_that_fails_early_is_an_attempt_and_its_repetition_another() {
    let dir = Workdir::new("[workflow\n");
    let failed = dir.cli(&["run", "w.oxoflow", "--json", "--run-id", "planned"]);
    assert!(!failed.status.success());
    assert_eq!(document(&failed)["run_id"], "planned");
    assert!(!dir.checkpoint().exists());

    // There is no checkpoint to show, but the attempt is on record.
    let status = dir.cli(&["status", "--json"]);
    assert!(!status.status.success());
    let status = document(&status);
    assert_eq!(status["errors"][0]["code"], "CHECKPOINT");
    assert_eq!(status["run_id"], "planned");
    assert_eq!(states(&status), ["failed"]);
    let text = stderr(&dir.cli(&["status"]));
    assert!(text.contains("planned"), "{text}");

    dir.workflow(GOOD);
    dir.json(&["run", "w.oxoflow", "--json"]);
    let status = dir.json(&["status", "--json"]);
    assert_eq!(status["run_id"], "planned");
    assert_eq!(states(&status), ["failed", "succeeded"]);
}

#[test]
fn a_failed_rule_ends_the_attempt_as_failed_and_an_edited_workflow_keeps_the_run() {
    let dir = Workdir::new(FAILING);
    assert!(!dir.cli(&["run", "w.oxoflow"]).status.success());
    dir.workflow(GOOD);
    assert!(dir.cli(&["run", "w.oxoflow"]).status.success());
    let status = dir.json(&["status", "--json"]);
    assert_eq!(states(&status), ["failed", "succeeded"]);
    let hashes: Vec<Value> = dir
        .lines()
        .iter()
        .filter(|line| line["event"] == "attempt_started")
        .map(|line| line["workflow_sha256"].clone())
        .collect();
    assert_ne!(hashes[0], hashes[1]);
}

#[test]
fn variant_checkpoints_are_separate_runs() {
    let dir = Workdir::new(GOOD);
    let full = dir.json(&["run", "w.oxoflow", "--json"]);
    let smoke = dir.json(&["run", "w.oxoflow", "--json", "--checkpoint", "smoke.json"]);
    assert_ne!(full["run_id"], smoke["run_id"]);
    assert!(dir.path().join("smoke.json.lineage.jsonl").exists());
    let status = dir.json(&["status", "smoke.json", "--json"]);
    assert_eq!(status["run_id"], smoke["run_id"]);
    assert_eq!(states(&status), ["succeeded"]);
}

#[test]
fn a_deleted_checkpoint_begins_a_new_run_and_keeps_the_old_lines() {
    let dir = Workdir::new(GOOD);
    let first = dir.json(&["run", "w.oxoflow", "--json"]);
    let before = std::fs::read_to_string(dir.record()).unwrap();
    std::fs::remove_file(dir.checkpoint()).unwrap();
    let second = dir.json(&["run", "w.oxoflow", "--json"]);
    assert_ne!(first["run_id"], second["run_id"]);
    assert!(
        std::fs::read_to_string(dir.record())
            .unwrap()
            .starts_with(&before)
    );
    let status = dir.json(&["status", "--json"]);
    assert_eq!(status["run_id"], second["run_id"]);
    assert_eq!(states(&status), ["succeeded"]);
}

#[test]
fn an_old_checkpoint_has_no_run_id_until_its_next_attempt() {
    let dir = Workdir::new(GOOD);
    assert!(dir.cli(&["run", "w.oxoflow"]).status.success());
    std::fs::remove_file(dir.record()).unwrap();

    let status = dir.json(&["status", "--json"]);
    assert!(status["run_id"].is_null() && status["attempt_id"].is_null());
    assert!(status.as_object().unwrap().contains_key("run_id"));
    let text = stderr(&dir.cli(&["status"]));
    assert!(text.contains("no run id was recorded"), "{text}");
    assert!(!dir.record().exists(), "status must not write");

    dir.json(&["resume", ".oxo-flow/checkpoint.json", "--json"]);
    assert_eq!(dir.lines()[0]["predates_lineage"], true);
    let status = dir.json(&["status", "--json"]);
    assert_eq!(status["predates_lineage"], true);
    assert_eq!(states(&status), ["succeeded"]);
}

#[test]
fn broken_lines_are_named_and_do_not_stop_anything() {
    let dir = Workdir::new(GOOD);
    let run = dir.json(&["run", "w.oxoflow", "--json"]);
    let mut text = std::fs::read_to_string(dir.record()).unwrap();
    text = text.replacen('\n', "\nnot json\n", 1);
    text.push_str("{\"schema_version\":1,\"event\":\"note\",\"text\":\"from a later version\"}\n");
    text.push_str("{\"schema_version\":1,\"ev");
    std::fs::write(dir.record(), &text).unwrap();

    let again = dir.cli(&["run", "w.oxoflow", "--json"]);
    assert_eq!(document(&again)["run_id"], run["run_id"]);
    let after = std::fs::read_to_string(dir.record()).unwrap();
    assert!(after.starts_with(&format!("{text}\n")), "{after}");

    let status = dir.cli(&["status", "--json"]);
    let document = document(&status);
    assert_eq!(states(&document), ["succeeded", "succeeded"]);
    let warnings = document["lineage_warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    for (warning, line) in warnings.iter().zip(["jsonl:2:", "jsonl:7:"]) {
        let warning = warning.as_str().unwrap();
        assert!(warning.contains(line), "{warning}");
        assert!(stderr(&status).contains(warning), "{status:?}");
    }
}

#[test]
fn ids_that_contradict_the_record_are_refused_before_any_rule() {
    let dir = Workdir::new(GOOD);
    let given = ["--run-id", "r1", "--attempt-id", "a1"];
    let run = dir.json(&[&["run", "w.oxoflow", "--json"][..], &given].concat());
    assert_eq!(
        (&run["run_id"], &run["attempt_id"]),
        (&"r1".into(), &"a1".into())
    );
    std::fs::remove_file(dir.path().join("out.txt")).unwrap();
    let before = std::fs::read_to_string(dir.record()).unwrap();

    for start in [
        &["run", "w.oxoflow"][..],
        &["resume", ".oxo-flow/checkpoint.json"],
        &["run", "w.oxoflow", "--background"],
        &["resume", ".oxo-flow/checkpoint.json", "--background"],
    ] {
        for (ids, message) in [
            (["--run-id", "r2"], "conflicts with the recorded run 'r1'"),
            (["--attempt-id", "a1"], "already used in run 'r1'"),
        ] {
            let output = dir.cli(&[start, &ids[..]].concat());
            assert_eq!(output.status.code(), Some(1), "{start:?} {ids:?}");
            assert!(stderr(&output).contains(message), "{}", stderr(&output));
        }
    }
    assert!(!dir.path().join("out.txt").exists(), "no rule may run");
    assert_eq!(std::fs::read_to_string(dir.record()).unwrap(), before);

    let next = ["--run-id", "r1", "--attempt-id", "a2"];
    let resume = ["resume", ".oxo-flow/checkpoint.json", "--json"];
    let resume = dir.json(&[&resume[..], &next].concat());
    assert_eq!(resume["attempt_id"], "a2");
}

#[test]
fn malformed_ids_are_a_usage_error() {
    let dir = Workdir::new(GOOD);
    let long = "a".repeat(129);
    for id in ["", "a\tb", &long] {
        for flag in ["--run-id", "--attempt-id"] {
            let output = dir.cli(&["run", "w.oxoflow", flag, id]);
            assert_eq!(output.status.code(), Some(2), "{flag} {id:?}");
        }
    }
    assert!(!dir.path().join(".oxo-flow").exists());
}

#[test]
fn dry_runs_and_nothing_to_resume_are_no_attempts() {
    let dir = Workdir::new(GOOD);
    assert!(dir.cli(&["dry-run", "w.oxoflow"]).status.success());
    assert!(!dir.record().exists());

    std::fs::create_dir_all(dir.path().join(".oxo-flow")).unwrap();
    let empty = serde_json::json!({
        "completed_rules": [], "failed_rules": [], "benchmarks": {},
        "workflow_path": dir.path().join("w.oxoflow"),
    });
    std::fs::write(dir.checkpoint(), empty.to_string()).unwrap();
    let resume = dir.json(&["resume", ".oxo-flow/checkpoint.json", "--json"]);
    assert_eq!(resume["status"], "nothing_to_resume");
    assert!(resume.get("run_id").is_none(), "{resume}");
    assert!(!dir.record().exists());
}

#[cfg(unix)]
#[test]
fn a_symlink_is_not_followed() {
    let dir = Workdir::new(GOOD);
    let target = dir.path().join("target");
    std::fs::write(&target, "").unwrap();
    std::fs::create_dir(dir.path().join(".oxo-flow")).unwrap();
    std::os::unix::fs::symlink(&target, dir.record()).unwrap();

    let refused = dir.cli(&["run", "w.oxoflow", "--run-id", "r1"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(stderr(&refused).contains("symlink"), "{refused:?}");
    assert!(!dir.path().join("out.txt").exists());

    let run = dir.cli(&["run", "w.oxoflow", "--json"]);
    assert!(run.status.success(), "{run:?}");
    assert!(document(&run).get("run_id").is_none());
    assert!(stderr(&run).contains("symlink"), "{run:?}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "");

    let status = dir.cli(&["status"]);
    assert!(stderr(&status).contains("could not be read"), "{status:?}");
}

#[test]
fn the_verification_rerun_belongs_to_the_attempt_of_its_parent() {
    let dir = Workdir::new(FAILING);
    std::fs::write(dir.path().join("fixed.oxoflow"), GOOD).unwrap();
    let run = dir.cli(&[
        "run",
        "w.oxoflow",
        "--json",
        "--apply-patch",
        "fixed.oxoflow",
    ]);
    assert!(run.status.success(), "{run:?}");
    assert!(
        dir.path().join("out.txt").exists(),
        "the rerun ran the rule"
    );
    assert_eq!(
        names(&dir.lines()),
        [
            "run",
            "attempt_started",
            "checkpoint_written",
            "attempt_ended"
        ]
    );
    assert_eq!(states(&dir.json(&["status", "--json"])), ["succeeded"]);
}

#[test]
fn a_background_run_is_one_attempt_with_the_given_ids() {
    let dir = Workdir::new(GOOD);
    let args = ["run", "w.oxoflow", "--background", "--run-id", "r1"];
    let launch = dir.cli(&[&args[..], &["--attempt-id", "a1"]].concat());
    assert!(launch.status.success(), "{launch:?}");
    wait_until("the end of the background run", || {
        std::fs::read_to_string(dir.record()).is_ok_and(|text| text.contains("attempt_ended"))
    });
    let lines = dir.lines();
    assert_eq!(lines[0]["run_id"], "r1");
    assert_eq!(
        names(&lines),
        [
            "run",
            "attempt_started",
            "checkpoint_written",
            "attempt_ended"
        ]
    );
    assert_eq!(lines[3]["attempt_id"], "a1");
}

#[cfg(unix)]
#[test]
fn a_killed_process_leaves_an_interrupted_attempt() {
    for signal in ["-KILL", "-TERM"] {
        let dir = Workdir::new(SLOW);
        let mut child = dir
            .command(&["run", "w.oxoflow"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        wait_until("the start of the rule", || {
            dir.path().join("started").exists()
        });
        let running = dir.json(&["status", "--json"]);
        assert_eq!(states(&running), ["running"]);

        let killed = Command::new("kill")
            .args([signal, &child.id().to_string()])
            .status()
            .unwrap();
        assert!(killed.success());
        child.wait().unwrap();
        assert_eq!(
            states(&dir.json(&["status", "--json"])),
            ["interrupted"],
            "{signal}"
        );

        // The checkpoint is there, so the next start goes on with the run.
        dir.workflow(GOOD);
        let next = dir.json(&["run", "w.oxoflow", "--json"]);
        assert_eq!(next["run_id"], running["run_id"]);
        let status = dir.json(&["status", "--json"]);
        assert_eq!(states(&status), ["interrupted", "succeeded"]);
    }
}

#[cfg(unix)]
#[test]
fn a_checkpoint_deleted_after_a_kill_still_begins_a_new_run() {
    let dir = Workdir::new(SLOW);
    let mut child = dir
        .command(&["run", "w.oxoflow"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    wait_until("the start of the rule", || {
        dir.path().join("started").exists()
    });
    child.kill().unwrap();
    child.wait().unwrap();
    std::fs::remove_file(dir.checkpoint()).unwrap();
    dir.workflow(GOOD);
    let next = dir.json(&["run", "w.oxoflow", "--json"]);
    assert_ne!(next["run_id"], dir.lines()[0]["run_id"]);
}

#[test]
fn a_copied_folder_keeps_the_run_id() {
    let dir = Workdir::new(GOOD);
    let run = dir.json(&["run", "w.oxoflow", "--json"]);
    let copy = tempfile::tempdir().unwrap();
    std::fs::create_dir(copy.path().join(".oxo-flow")).unwrap();
    for name in [
        "w.oxoflow",
        "out.txt",
        ".oxo-flow/checkpoint.json",
        ".oxo-flow/checkpoint.json.lineage.jsonl",
    ] {
        std::fs::copy(dir.path().join(name), copy.path().join(name)).unwrap();
    }
    for args in [&["status", "--json"][..], &["run", "w.oxoflow", "--json"]] {
        let output = command(copy.path(), args).output().unwrap();
        assert_eq!(document(&output)["run_id"], run["run_id"], "{args:?}");
    }
    assert_eq!(dir.lines().len(), 4, "the original is not written to");
}
