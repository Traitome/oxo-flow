//! Issue #1646: dry-run preview parity with `run` refusal gates, optional
//! missing-input classification parity with `validate`, and strict output
//! verification preview (`--verify-outputs` / `resume` default).

mod common;
use common::oxo_flow_cmd;

use assert_cmd::Command;
use std::path::Path;

fn oxo_flow() -> Command {
    oxo_flow_cmd()
}

fn json_stdout(dir: &Path, args: &[&str]) -> serde_json::Value {
    let out = oxo_flow()
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn CLI with {args:?}: {e}"));
    assert!(
        out.status.success(),
        "`oxo-flow {}` failed:\n--- stdout ---\n{}\n--- stderr ---\n{}",
        args.join(" "),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("`{} --json` is not JSON: {e}", args.join(" ")))
}

fn assert_no_run_suggestion(stderr: &str) {
    assert!(
        !stderr.contains("To execute:") && !stderr.contains("oxo-flow run "),
        "non-runnable plan must not suggest a run command: {stderr}"
    );
}

#[test]
fn dry_run_and_run_agree_on_missing_required_source() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("missing.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "missing-source"
version = "1.0.0"

[[rules]]
name = "consume"
input = ["data/raw.txt"]
output = ["out.txt"]
shell = "cat data/raw.txt > out.txt"
"#,
    )
    .unwrap();

    let run = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(!run.status.success(), "run must refuse a missing source");
    let run_stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run_stderr.contains("workflow is missing 1 required source input — no rule produces it"),
        "run wording: {run_stderr}"
    );
    assert!(
        run_stderr.contains(
            "rule 'consume': input 'data/raw.txt' does not exist and no rule produces it"
        ),
        "run must name rule and pattern: {run_stderr}"
    );

    let dry = oxo_flow()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        !dry.status.success(),
        "dry-run must refuse a missing source"
    );
    let dry_stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(
        dry_stderr.contains("workflow is missing 1 required source input — no rule produces it"),
        "dry-run must use run's missing-source wording: {dry_stderr}"
    );
    assert!(
        dry_stderr.contains(
            "rule 'consume': input 'data/raw.txt' does not exist and no rule produces it"
        ),
        "dry-run must name rule and pattern: {dry_stderr}"
    );
    assert_no_run_suggestion(&dry_stderr);

    let dry_json = oxo_flow()
        .args(["dry-run", "--json", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        !dry_json.status.success(),
        "dry-run --json must exit non-zero for a missing required source"
    );
    assert_no_run_suggestion(&String::from_utf8_lossy(&dry_json.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&dry_json.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
    assert_eq!(
        doc["missing_inputs"],
        serde_json::json!(["data/raw.txt"]),
        "{doc}"
    );
    let blocked = doc["blocked"].as_array().expect("blocked array");
    assert_eq!(blocked.len(), 1, "{doc}");
    assert_eq!(blocked[0]["code"], "MISSING_SOURCE");
    assert_eq!(blocked[0]["kind"], "missing_source");
    assert_eq!(blocked[0]["rule"], "consume");
    assert_eq!(blocked[0]["input"], "data/raw.txt");
    assert!(
        blocked[0]["message"]
            .as_str()
            .unwrap()
            .contains("does not exist and no rule produces it"),
        "{doc}"
    );
}

#[test]
fn dry_run_and_run_agree_on_e011_shell_block() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("evil.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "evil"
version = "1.0.0"

[[rules]]
name = "evil"
output = ["out.txt"]
shell = "rm -rf / && touch out.txt"
"#,
    )
    .unwrap();

    let run = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(!run.status.success(), "run must block the E011 shell");
    let run_stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run_stderr.contains("Shell command blocked") && run_stderr.contains("recursive deletion"),
        "run must report the E011 diagnostic: {run_stderr}"
    );

    let dry = oxo_flow()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        !dry.status.success(),
        "dry-run must refuse an E011-blocked plan"
    );
    let dry_stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(
        dry_stderr.contains("Shell command blocked") && dry_stderr.contains("recursive deletion"),
        "dry-run must use run's E011 diagnostic wording: {dry_stderr}"
    );
    assert!(
        dry_stderr.contains("Recursive deletions must target paths inside the run workdir"),
        "dry-run must show run's remediation hint: {dry_stderr}"
    );
    assert_no_run_suggestion(&dry_stderr);

    let dry_json = oxo_flow()
        .args(["dry-run", "--json", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        !dry_json.status.success(),
        "dry-run --json must exit non-zero for an E011 block"
    );
    assert_no_run_suggestion(&String::from_utf8_lossy(&dry_json.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&dry_json.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
    let blocked = doc["blocked"].as_array().expect("blocked array");
    assert_eq!(blocked.len(), 1, "{doc}");
    assert_eq!(blocked[0]["code"], "E011");
    assert_eq!(blocked[0]["kind"], "shell_safety");
    assert_eq!(blocked[0]["rule"], "evil");
    assert_eq!(blocked[0]["source"], "shell");
    assert!(
        blocked[0]["message"]
            .as_str()
            .unwrap()
            .contains("Shell command blocked"),
        "{doc}"
    );
    assert!(
        blocked[0]["suggestion"]
            .as_str()
            .unwrap()
            .contains("Recursive deletions must target paths inside the run workdir"),
        "{doc}"
    );
}

#[test]
fn dry_run_allows_in_workdir_absolute_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("cleanup.oxoflow");
    let out_dir = dir.path().join("results");
    std::fs::write(
        &wf,
        format!(
            r#"
[workflow]
name = "cleanup"
version = "1.0.0"

[config]
out_dir = "{}"

[[rules]]
name = "clean"
output = ["results/out.txt"]
shell = "rm -rf {{config.out_dir}}/stale && mkdir -p {{config.out_dir}} && touch {{config.out_dir}}/out.txt"
"#,
            out_dir.display()
        ),
    )
    .unwrap();

    let dry = oxo_flow()
        .args(["dry-run", "--json", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "in-workdir absolute cleanup must be runnable:\n{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(
        !stderr.contains("blocked: E011"),
        "in-workdir cleanup must not be labelled blocked: {stderr}"
    );
    let doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(true), "{doc}");
    assert_eq!(doc["blocked"], serde_json::json!([]), "{doc}");
    assert!(stderr.contains("To execute:"), "{stderr}");
}

#[test]
fn optional_missing_inputs_classification_matches_between_validate_and_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/in.txt"), "x").unwrap();
    let wf = dir.path().join("optional.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "optional-parity"
version = "1.0.0"

[[rules]]
name = "required_step"
input = ["data/in.txt"]
output = ["out.txt"]
shell = "cat data/in.txt > out.txt"

[[rules]]
name = "optional_step"
optional = true
input = ["data/absent_optional.txt"]
output = ["opt.txt"]
shell = "cat data/absent_optional.txt > opt.txt"
"#,
    )
    .unwrap();

    let validate = json_stdout(dir.path(), &["validate", "--json", "optional.oxoflow"]);
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "validate must not classify optional missing input as required: {validate}"
    );
    let expected_optional = serde_json::json!([
        {"rule": "optional_step", "missing": ["data/absent_optional.txt"]}
    ]);
    assert_eq!(
        validate["optional_skipped"], expected_optional,
        "validate optional classification: {validate}"
    );

    let dry = json_stdout(dir.path(), &["dry-run", "--json", "optional.oxoflow"]);
    assert_eq!(
        dry["missing_inputs"],
        serde_json::json!([]),
        "dry-run must not classify optional missing input as required: {dry}"
    );
    assert_eq!(
        dry["optional_skipped"], expected_optional,
        "dry-run optional classification: {dry}"
    );
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
    let plan = dry["plan"].as_array().expect("plan array");
    let optional = plan
        .iter()
        .find(|entry| entry["name"] == "optional_step")
        .expect("optional plan entry");
    assert_eq!(optional["status"], "skip", "{dry}");
    assert_eq!(optional["reason"], "optional inputs missing", "{dry}");
    let required = plan
        .iter()
        .find(|entry| entry["name"] == "required_step")
        .expect("required plan entry");
    assert_eq!(required["status"], "run", "{dry}");

    let human = oxo_flow()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(human.status.success());
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(
        stderr.contains("[skip: optional inputs missing]"),
        "human preview must classify optional skip: {stderr}"
    );
    assert!(stderr.contains("To execute:"), "{stderr}");

    let run = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run must skip the optional rule and succeed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(dir.path().join("out.txt").exists());
    assert!(!dir.path().join("opt.txt").exists());
}

#[test]
fn dry_run_verify_outputs_previews_strict_rerun_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("verify.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "verify-preview"
version = "1.0.0"

[[rules]]
name = "producer"
output = ["a.txt"]
shell = "printf 'aaaa' > a.txt"

[[rules]]
name = "consumer"
depends_on = ["producer"]
output = ["b.txt"]
shell = "printf 'bbbb' > b.txt"
"#,
    )
    .unwrap();
    let run = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "initial run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );

    // Same size, same mtime, different content — only content hashing can
    // detect it, the exact case strict verification exists for.
    let a_path = dir.path().join("a.txt");
    let mtime =
        filetime::FileTime::from_last_modification_time(&std::fs::metadata(&a_path).unwrap());
    std::fs::write(&a_path, "zzzz").unwrap();
    filetime::set_file_mtime(&a_path, mtime).unwrap();

    let plain = json_stdout(dir.path(), &["dry-run", "--json", "verify.oxoflow"]);
    assert!(
        plain.get("output_verification").is_none(),
        "without --verify-outputs the field is absent: {plain}"
    );
    for entry in plain["plan"].as_array().unwrap() {
        assert_eq!(entry["status"], "skip", "plain preview: {plain}");
    }

    let verify = json_stdout(
        dir.path(),
        &["dry-run", "--json", "--verify-outputs", "verify.oxoflow"],
    );
    assert_eq!(verify["runnable"], serde_json::json!(true), "{verify}");
    let ov = &verify["output_verification"];
    assert_eq!(ov["enabled"], serde_json::json!(true), "{verify}");
    let failures = ov["failures"].as_array().expect("failures array");
    assert_eq!(failures.len(), 1, "{verify}");
    assert_eq!(failures[0]["rule"], "producer", "{verify}");
    assert_eq!(failures[0]["path"], "a.txt", "{verify}");
    assert!(
        failures[0]["reason"]
            .as_str()
            .unwrap()
            .contains("content hash"),
        "failure must carry the concrete manifest reason: {verify}"
    );
    assert_eq!(
        ov["invalidated"],
        serde_json::json!(["consumer", "producer"]),
        "{verify}"
    );
    let plan = verify["plan"].as_array().unwrap();
    let producer = plan
        .iter()
        .find(|entry| entry["name"] == "producer")
        .unwrap();
    assert_eq!(producer["status"], "run", "{verify}");
    assert!(
        producer["reason"]
            .as_str()
            .unwrap()
            .contains("strict output verification failed"),
        "{verify}"
    );
    let consumer = plan
        .iter()
        .find(|entry| entry["name"] == "consumer")
        .unwrap();
    assert_eq!(consumer["status"], "rerun", "{verify}");
    assert_eq!(consumer["cascaded_from"], "producer", "{verify}");

    let human = oxo_flow()
        .args(["dry-run", "--verify-outputs", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(human.status.success());
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(
        stderr.contains("strict output verification would invalidate 2 rules"),
        "human preview must report the strict invalidation closure: {stderr}"
    );
    assert!(
        stderr.contains("consumer") && stderr.contains("producer"),
        "human preview must name the rerun closure: {stderr}"
    );

    // Read-only: the checkpoint was not mutated — a second preview still
    // reports the same failure, and --rerun bypasses verification.
    let again = json_stdout(
        dir.path(),
        &["dry-run", "--json", "--verify-outputs", "verify.oxoflow"],
    );
    assert_eq!(
        again["output_verification"]["failures"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "dry-run must not mutate the checkpoint: {again}"
    );
    let rerun = json_stdout(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "--verify-outputs",
            "--rerun",
            "verify.oxoflow",
        ],
    );
    assert_eq!(
        rerun["output_verification"]["enabled"],
        serde_json::json!(false),
        "{rerun}"
    );

    // The execution counterpart really re-runs (and repairs) both rules.
    let run_fix = oxo_flow()
        .args(["run", "--verify-outputs", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        run_fix.status.success(),
        "run --verify-outputs failed: {}",
        String::from_utf8_lossy(&run_fix.stderr)
    );
    assert_eq!(std::fs::read_to_string(&a_path).unwrap(), "aaaa");
}
