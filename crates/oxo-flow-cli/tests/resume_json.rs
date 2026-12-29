//! Integration tests for `resume --json` (issue #1334).
use std::path::Path;
use std::process::Command;

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

const TWO_STEP: &str = r#"
[workflow]
name = "resume-json-demo"

[[rules]]
name = "generate_data"
output = ["data/greeting.txt"]
shell = "mkdir -p data && echo hello > data/greeting.txt"

[[rules]]
name = "transform"
input = ["data/greeting.txt"]
output = ["results/uppercase.txt"]
shell = "mkdir -p results && tr a-z A-Z < data/greeting.txt > results/uppercase.txt"
"#;

/// One completed rule (`generate_data`), no failures: work remains.
fn checkpoint_with_work(workflow_abs: &str) -> String {
    let cp = serde_json::json!({
        "completed_rules": ["generate_data"],
        "failed_rules": [],
        "benchmarks": {},
        "workflow_path": workflow_abs,
    });
    serde_json::to_string(&cp).unwrap()
}

/// Nothing executed yet: the nothing-to-resume early return.
fn checkpoint_empty(workflow_abs: &str) -> String {
    let cp = serde_json::json!({
        "completed_rules": [],
        "failed_rules": [],
        "benchmarks": {},
        "workflow_path": workflow_abs,
    });
    serde_json::to_string(&cp).unwrap()
}

/// Run `oxo-flow <args..>` in `dir`; return (ok, stdout, stderr).
fn run_cli(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let out = oxo().args(args).current_dir(dir).output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

/// Nothing executed yet: `--json` still emits a complete document with a
/// status a monitor can act on, and stdout stays pure JSON.
#[test]
fn resume_json_nothing_to_resume_emits_document() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, TWO_STEP).unwrap();
    let cp = dir.path().join("cp.json");
    std::fs::write(&cp, checkpoint_empty(&wf.display().to_string())).unwrap();

    let (ok, stdout, stderr) = run_cli(dir.path(), &["resume", "cp.json", "--json"]);
    assert!(ok, "nothing-to-resume exits 0; stderr:\n{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}):\n{stdout}"));
    // Every field the document promises must be present, else this fails.
    assert_eq!(doc["command"], "resume");
    assert_eq!(doc["status"], "nothing_to_resume");
    assert_eq!(doc["completed"], 0);
    assert_eq!(doc["failed"], 0);
    assert_eq!(doc["remaining"], 2, "both rules remain unexecuted");
    assert!(doc["workflow"].as_str().unwrap().ends_with("w.oxoflow"));
    assert!(doc["checkpoint"].as_str().unwrap().ends_with("cp.json"));
    // Human narration stays on stderr; stdout is the document alone.
    assert!(
        stderr.contains("No rules have been executed"),
        "stderr:\n{stderr}"
    );
    assert!(
        !stdout.contains("Note:"),
        "prose leaked into stdout:\n{stdout}"
    );
}

/// Issue #1630: a checkpoint whose ONLY execution state is a stale
/// `running` entry (the local SIGKILL shape — completed=failed=0 and no
/// `rule_runs` record) must NOT short-circuit as `nothing_to_resume`: the
/// rule re-runs past its fresh-looking partial output, its downstream runs,
/// and `--json` reports the resume outcome.
#[test]
fn resume_json_running_only_checkpoint_reruns_not_nothing_to_resume() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, TWO_STEP).unwrap();
    // The killed producer's partially written output sits fresh on disk.
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/greeting.txt"), "partial\n").unwrap();
    let cp = dir.path().join("cp.json");
    let checkpoint = serde_json::json!({
        "completed_rules": [],
        "failed_rules": [],
        "benchmarks": {},
        "workflow_path": wf.display().to_string(),
        "running": ["generate_data"],
    });
    std::fs::write(&cp, serde_json::to_string(&checkpoint).unwrap()).unwrap();

    let (ok, stdout, stderr) = run_cli(dir.path(), &["resume", "cp.json", "--json"]);
    assert!(ok, "running-only resume must succeed; stderr:\n{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}):\n{stdout}"));
    assert_ne!(
        doc["status"], "nothing_to_resume",
        "stale running work must not short-circuit resume: {doc}"
    );
    assert_eq!(doc["status"], "completed");
    assert_eq!(doc["completed"], 0);
    assert_eq!(doc["failed"], 0);
    assert_eq!(doc["remaining"], 2);
    assert_eq!(doc["running"], 1, "the stale running rule is reported");
    assert!(
        stderr.contains("still running when the previous run died"),
        "resume banner must narrate the stale rule:\n{stderr}"
    );
    assert!(
        stderr.contains("died with it and will re-run"),
        "run load must narrate the stale rule:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("data/greeting.txt")).unwrap(),
        "hello\n",
        "the interrupted producer must re-run instead of reusing partial output"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("results/uppercase.txt")).unwrap(),
        "HELLO\n",
        "the downstream rule must consume the rebuilt producer output"
    );
}

/// Work to resume: the document reports the checkpoint's own counts and the
/// delegate run's outcome; exit code is today's (0 on success).
#[test]
fn resume_json_with_work_emits_document() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, TWO_STEP).unwrap();
    // transform consumes data/greeting.txt; pre-seed it so the one resumed
    // rule succeeds deterministically.
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/greeting.txt"), "hello\n").unwrap();
    let cp = dir.path().join("cp.json");
    std::fs::write(&cp, checkpoint_with_work(&wf.display().to_string())).unwrap();

    let (ok, stdout, stderr) = run_cli(dir.path(), &["resume", "cp.json", "--json"]);
    assert!(ok, "successful resume exits 0; stderr:\n{stderr}");
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}):\n{stdout}"));
    assert_eq!(doc["command"], "resume");
    assert_eq!(doc["status"], "completed");
    assert_eq!(doc["completed"], 1, "the one already-complete rule");
    assert_eq!(doc["failed"], 0);
    assert_eq!(doc["remaining"], 1, "the one rule this resume runs");
    assert!(
        dir.path().join("results/uppercase.txt").exists(),
        "transform ran"
    );
}

/// The non-`--json` path is unchanged: stdout stays empty (human logs live
/// on stderr), so scripts that redirected stdout see exactly what they did
/// before.
#[test]
fn resume_without_json_stdout_empty() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, TWO_STEP).unwrap();
    let cp = dir.path().join("cp.json");
    std::fs::write(&cp, checkpoint_empty(&wf.display().to_string())).unwrap();

    let (ok, stdout, stderr) = run_cli(dir.path(), &["resume", "cp.json"]);
    assert!(ok, "stderr:\n{stderr}");
    assert!(
        stdout.is_empty(),
        "stdout must stay empty without --json:\n{stdout}"
    );
    assert!(
        stderr.contains("No rules have been executed"),
        "stderr:\n{stderr}"
    );
}

/// A malformed checkpoint under `--json` fails non-zero and still emits the
/// shared structured error envelope rather than empty stdout. The code is
/// `CHECKPOINT` (issue #1844), the same code `status --json` reports.
#[test]
fn resume_json_malformed_checkpoint_error_envelope() {
    let dir = tempfile::tempdir().unwrap();
    let cp = dir.path().join("cp.json");
    std::fs::write(&cp, "{ this is not valid json").unwrap();

    let (ok, stdout, _stderr) = run_cli(dir.path(), &["resume", "cp.json", "--json"]);
    assert!(
        !ok,
        "a malformed checkpoint must exit non-zero; stdout:\n{stdout}"
    );
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}):\n{stdout}"));
    assert_eq!(doc["command"], "resume");
    assert!(
        doc["errors"].is_array(),
        "errors envelope missing:\n{stdout}"
    );
    assert_eq!(
        doc["errors"][0]["code"], "CHECKPOINT",
        "a malformed checkpoint must report CHECKPOINT, not PARSE:\n{stdout}"
    );
    assert!(
        doc["errors"][0]["message"].is_string(),
        "errors[0].message missing:\n{stdout}"
    );
}

/// Issue #1844: a missing checkpoint under `resume --json` reports
/// `CHECKPOINT` — the same `errors[0].code` that `status --json` emits for
/// the identical path — instead of `PARSE`.
#[test]
fn resume_json_missing_checkpoint_reports_checkpoint_code() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent.json");
    let missing_str = missing.to_str().unwrap();

    let (ok, stdout, _stderr) = run_cli(dir.path(), &["resume", missing_str, "--json"]);
    assert!(!ok, "a missing checkpoint must exit non-zero");
    let resume_doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("resume stdout is not JSON ({e}):\n{stdout}"));
    assert_eq!(resume_doc["command"], "resume");
    assert_eq!(
        resume_doc["errors"][0]["code"], "CHECKPOINT",
        "a missing checkpoint must report CHECKPOINT:\n{stdout}"
    );
    assert_eq!(
        resume_doc["checkpoint"], missing_str,
        "the envelope names the checkpoint path:\n{stdout}"
    );

    let (ok, status_stdout, _stderr) = run_cli(dir.path(), &["status", missing_str, "--json"]);
    assert!(!ok, "status --json must also exit non-zero");
    let status_doc: serde_json::Value = serde_json::from_str(&status_stdout)
        .unwrap_or_else(|e| panic!("status stdout is not JSON ({e}):\n{status_stdout}"));
    assert_eq!(
        resume_doc["errors"][0]["code"], status_doc["errors"][0]["code"],
        "resume and status must agree on errors[0].code for the same missing checkpoint"
    );
}

/// Issue #1844: a workflow file passed where a checkpoint belongs keeps the
/// `CHECKPOINT` code (and the workflow-file hint), not `PARSE`.
#[test]
fn resume_json_workflow_file_as_checkpoint_reports_checkpoint_code() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("w.oxoflow");
    std::fs::write(&wf, TWO_STEP).unwrap();

    let (ok, stdout, _stderr) = run_cli(dir.path(), &["resume", "w.oxoflow", "--json"]);
    assert!(!ok, "a workflow file is not a checkpoint");
    let doc: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}):\n{stdout}"));
    assert_eq!(doc["command"], "resume");
    assert_eq!(
        doc["errors"][0]["code"], "CHECKPOINT",
        "the workflow-file-as-checkpoint mistake must stay CHECKPOINT:\n{stdout}"
    );
    let message = doc["errors"][0]["message"].as_str().unwrap_or_default();
    assert!(
        message.contains("appears to be a workflow file"),
        "the message must keep the workflow-file hint:\n{stdout}"
    );
}
