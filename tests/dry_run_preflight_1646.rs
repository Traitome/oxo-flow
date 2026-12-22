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

fn json_any(dir: &Path, args: &[&str]) -> (bool, serde_json::Value, String) {
    let out = oxo_flow()
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn CLI with {args:?}: {e}"));
    let value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "`{} --json` is not JSON: {e}\nstdout: {}\nstderr: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (
        out.status.success(),
        value,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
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

/// Issue #1667 minimal repro: on a clean tree, `dry-run`/`validate` must
/// treat an optional input produced by an earlier planned rule as satisfiable,
/// matching the run that executes all three rules.
#[test]
fn dry_run_planned_optional_producer_matches_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("main.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "minopt"
version = "1.0.0"

[[rules]]
name = "a"
output = ["out/a.txt"]
shell = "mkdir -p out; echo hi > {output[0]}"

[[rules]]
name = "b"
input = ["out/a.txt"]
output = ["out/b.txt"]
optional = "any"
shell = "cat {input[0]} > {output[0]}"

[[rules]]
name = "c"
input = ["out/b.txt"]
output = ["out/c.txt"]
shell = "cat {input[0]} > {output[0]}"
"#,
    )
    .unwrap();

    let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
    assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
    for entry in dry["plan"].as_array().expect("plan array") {
        assert_eq!(entry["status"], "run", "{dry}");
    }
    let preview = dry["checkpoint_preview"]["plan"].as_array().unwrap();
    assert!(
        preview
            .iter()
            .all(|e| e["status"] != "skip-optional-inputs"),
        "{dry}"
    );

    let rerun = json_stdout(
        dir.path(),
        &["dry-run", "--json", "--rerun", wf.to_str().unwrap()],
    );
    assert_eq!(rerun["optional_skipped"], serde_json::json!([]), "{rerun}");
    for entry in rerun["plan"].as_array().expect("plan array") {
        assert_eq!(
            entry["status"], "run",
            "--rerun must keep the planned producer: {rerun}"
        );
    }

    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"],
        serde_json::json!([]),
        "validate must not report the planned producer's consumer skipped: {validate}"
    );
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "{validate}"
    );

    let human = oxo_flow()
        .args(["dry-run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(human.status.success());
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(
        !stderr.contains("optional inputs missing") && stderr.contains("To execute:"),
        "{stderr}"
    );

    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "run must execute all three rules:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    for f in ["out/a.txt", "out/b.txt", "out/c.txt"] {
        assert!(dir.path().join(f).exists(), "missing output {f}");
    }
    let run_stderr = String::from_utf8_lossy(&executed.stderr);
    for rule in ["a", "b", "c"] {
        assert!(
            run_stderr.contains(&format!("Running: {rule}")),
            "{run_stderr}"
        );
    }
}

#[test]
fn optional_all_rule_planned_producers_and_reversed_declaration() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("all_planned.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "all-planned"
version = "1.0.0"

[[rules]]
name = "opt_all"
optional = true
input = ["out/a.txt", "out/b.txt"]
output = ["out/opt.txt"]
shell = "cat out/a.txt out/b.txt > out/opt.txt"

[[rules]]
name = "a"
output = ["out/a.txt"]
shell = "mkdir -p out; echo a > out/a.txt"

[[rules]]
name = "b"
output = ["out/b.txt"]
shell = "mkdir -p out; echo b > out/b.txt"

[[rules]]
name = "final"
input = ["out/opt.txt"]
output = ["out/final.txt"]
shell = "cp out/opt.txt out/final.txt"
"#,
    )
    .unwrap();
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"],
        serde_json::json!([]),
        "{validate}"
    );
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "{validate}"
    );
    let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
    for entry in dry["plan"].as_array().unwrap() {
        assert_eq!(entry["status"], "run", "{dry}");
    }
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "2"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "optional = true rule with all inputs produced must run:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    assert!(dir.path().join("out/opt.txt").exists());
    assert!(dir.path().join("out/final.txt").exists());
}

#[test]
fn dry_run_planned_directory_glob_and_config_producers() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("match.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "planned-match"
version = "1.0.0"

[config]
out_dir = "out"

[[rules]]
name = "prep"
output = ["qc/a.txt", "reads/S1.fq", "{config.out_dir}/cfg.txt"]
shell = "mkdir -p qc reads out && touch qc/a.txt reads/S1.fq out/cfg.txt"

[[rules]]
name = "dir_opt"
optional = true
input = ["qc/"]
output = ["dir_out.txt"]
shell = "cat qc/a.txt > dir_out.txt"

[[rules]]
name = "glob_opt"
optional = "any"
input = ["reads/*.fq"]
output = ["glob_out.txt"]
shell = "cat reads/S1.fq > glob_out.txt"

[[rules]]
name = "config_opt"
optional = true
input = ["{config.out_dir}/cfg.txt"]
output = ["cfg_out.txt"]
shell = "cp {config.out_dir}/cfg.txt cfg_out.txt"
"#,
    )
    .unwrap();
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"],
        serde_json::json!([]),
        "{validate}"
    );
    let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "2"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "directory/glob/config planned producers must satisfy optional inputs:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    for f in ["dir_out.txt", "glob_out.txt", "cfg_out.txt"] {
        assert!(dir.path().join(f).exists(), "missing output {f}");
    }
}

#[test]
fn dry_run_when_false_producer_blocks_required_consumer_like_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("when_false.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "when-false-block"
version = "1.0.0"

[config]
mode = "off"

[[rules]]
name = "a"
when = "config.mode == \"on\""
output = ["out/a.txt"]
shell = "mkdir -p out; echo a > out/a.txt"

[[rules]]
name = "b"
optional = "any"
input = ["out/a.txt"]
output = ["out/b.txt"]
shell = "cp out/a.txt out/b.txt"

[[rules]]
name = "c"
input = ["out/b.txt"]
output = ["out/c.txt"]
shell = "cp out/b.txt out/c.txt"
"#,
    )
    .unwrap();
    let (ok, dry, stderr) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(
        !ok,
        "blocked required consumer must make dry-run non-zero: {dry}"
    );
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([{"rule": "b", "missing": ["out/a.txt"]}]),
        "{dry}"
    );
    let blocked = dry["blocked"].as_array().expect("blocked array");
    assert_eq!(blocked.len(), 1, "{dry}");
    assert_eq!(blocked[0]["code"], "OPTIONAL_DEPENDENCY", "{dry}");
    assert_eq!(blocked[0]["kind"], "optional_dependency", "{dry}");
    assert_eq!(blocked[0]["rule"], "c", "{dry}");
    assert_eq!(blocked[0]["dependency"], "b", "{dry}");
    assert_eq!(blocked[0]["optional_upstream"], "b", "{dry}");
    assert_eq!(
        blocked[0]["missing"],
        serde_json::json!(["out/a.txt"]),
        "{dry}"
    );
    let message = blocked[0]["message"].as_str().unwrap();
    assert!(
        message.contains("'c'") && message.contains("'b'"),
        "{message}"
    );
    assert!(
        blocked[0]["suggestion"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(stderr.contains("OPTIONAL_DEPENDENCY") && stderr.contains("plan is not runnable"));
    assert_no_run_suggestion(&stderr);

    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        !executed.status.success(),
        "run must fail the blocked required rule"
    );
    let run_stderr = String::from_utf8_lossy(&executed.stderr);
    assert!(
        run_stderr.contains("c — blocked by skipped upstream dependency")
            && run_stderr.contains("'b'"),
        "{run_stderr}"
    );
    assert!(!dir.path().join("out/c.txt").exists());
}

#[test]
fn dry_run_skipped_optional_chain_blocks_required_consumer_matching_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("chain.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "chain-block"
version = "1.0.0"

[[rules]]
name = "opt1"
optional = "any"
input = ["data/absent.txt"]
output = ["out/opt1.txt"]
shell = "mkdir -p out; cp data/absent.txt out/opt1.txt"

[[rules]]
name = "opt2"
optional = "any"
input = ["out/opt1.txt"]
output = ["out/opt2.txt"]
shell = "cp out/opt1.txt out/opt2.txt"

[[rules]]
name = "final"
input = ["out/opt2.txt"]
output = ["out/final.txt"]
shell = "cp out/opt2.txt out/final.txt"
"#,
    )
    .unwrap();
    let (ok, dry, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(!ok, "{dry}");
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([
            {"rule": "opt1", "missing": ["data/absent.txt"]},
            {"rule": "opt2", "missing": ["out/opt1.txt"]}
        ]),
        "{dry}"
    );
    let blocked = dry["blocked"].as_array().expect("blocked array");
    assert_eq!(blocked.len(), 1, "{dry}");
    assert_eq!(blocked[0]["rule"], "final", "{dry}");
    assert_eq!(blocked[0]["dependency"], "opt2", "{dry}");
    assert_eq!(blocked[0]["optional_upstream"], "opt2", "{dry}");

    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(!executed.status.success());
    let run_stderr = String::from_utf8_lossy(&executed.stderr);
    assert!(
        run_stderr.contains("final — blocked by skipped upstream dependency")
            && run_stderr.contains("'opt2'"),
        "{run_stderr}"
    );
}

#[test]
fn dry_run_optional_and_best_effort_consumers_do_not_block_plan() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("soft.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "soft-consumers"
version = "1.0.0"

[[rules]]
name = "opt"
optional = "any"
input = ["data/absent.txt"]
output = ["out/opt.txt"]
shell = "mkdir -p out; cp data/absent.txt out/opt.txt"

[[rules]]
name = "soft_consumer"
input = ["out/opt.txt"]
output = ["out/soft.txt"]
required = false
shell = "cp out/opt.txt out/soft.txt"

[[rules]]
name = "optional_consumer"
optional = true
input = ["out/opt.txt"]
output = ["out/optc.txt"]
shell = "cp out/opt.txt out/optc.txt"
"#,
    )
    .unwrap();
    let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([
            {"rule": "opt", "missing": ["data/absent.txt"]},
            {"rule": "optional_consumer", "missing": ["out/opt.txt"]}
        ]),
        "{dry}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "best-effort and optional consumers must keep the run successful:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    assert!(!dir.path().join("out/soft.txt").exists());
    assert!(!dir.path().join("out/optc.txt").exists());
}

#[test]
fn dry_run_tombstoned_producer_resurrects_for_pending_optional_consumer() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("tomb.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "tombstone-optional"
version = "1.0.0"

[[rules]]
name = "a"
temporary = true
output = ["out/a.txt"]
protected_output = ["ref/secret.bin"]
shell = "mkdir -p out ref; echo a > out/a.txt; echo s > ref/secret.bin"

[[rules]]
name = "d"
input = ["out/a.txt"]
output = ["out/d.txt"]
shell = "mkdir -p out; cp out/a.txt out/d.txt"
"#,
    )
    .unwrap();
    let first = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "seed run failed:\n{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let checkpoint: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert!(
        checkpoint["tombstones"].get("a").is_some(),
        "precondition: temporary producer must be tombstoned: {checkpoint}"
    );
    assert!(!dir.path().join("out/a.txt").exists());
    std::fs::remove_file(dir.path().join("ref/secret.bin")).unwrap();

    let mut wf_content = std::fs::read_to_string(&wf).unwrap();
    wf_content.push_str(
        r#"
[[rules]]
name = "b"
optional = "any"
input = ["ref/secret.bin"]
output = ["out/b.txt"]
shell = "mkdir -p out; cp ref/secret.bin out/b.txt"

[[rules]]
name = "c"
input = ["out/b.txt"]
output = ["out/c.txt"]
shell = "cp out/b.txt out/c.txt"
"#,
    );
    std::fs::write(&wf, wf_content).unwrap();

    // The pending optional consumer b is now a DAG dependent of tombstoned a
    // through its protected_output claim (finding 1), so the tombstone is
    // resurrected (cascade-up) rather than left skipped: dry-run predicts the
    // same regeneration run performs.
    let (ok, dry, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(ok, "pending consumer must resurrect the tombstone: {dry}");
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
    assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
    let preview = dry["checkpoint_preview"]["plan"].as_array().unwrap();
    let a = preview.iter().find(|e| e["name"] == "a").unwrap();
    assert_ne!(a["status"], "skip", "tombstone must regenerate: {dry}");
    let blocker = dry["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "b")
        .unwrap();
    assert_eq!(blocker["status"], "run", "{dry}");
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "run must regenerate and complete:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    assert!(dir.path().join("out/c.txt").exists());
}

#[test]
fn dry_run_protected_output_orders_producer_first_in_both_name_orders() {
    // Finding 1: protected_output is a producer claim in the DAG, so the
    // producer runs first regardless of rule names or dispatch priorities.
    let templates = [("z_prep", "a_opt", "c", 10), ("a_prep", "z_opt", "zz_c", 1)];
    for (prep, opt, consumer, priority) in templates {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("main.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "protected-order"
version = "1.0.0"
[[rules]]
name = "{prep}"
priority = {priority}
output = ["out/z.txt"]
protected_output = ["ref/secret.bin"]
shell = "mkdir -p out ref; echo z > out/z.txt; echo s > ref/secret.bin"
[[rules]]
name = "{opt}"
optional = "any"
input = ["ref/secret.bin"]
output = ["out/a.txt"]
shell = "mkdir -p out; cp ref/secret.bin out/a.txt"
[[rules]]
name = "{consumer}"
input = ["out/a.txt"]
output = ["out/c.txt"]
shell = "cp out/a.txt out/c.txt"
"#
            ),
        )
        .unwrap();
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["runnable"], serde_json::json!(true), "{prep}: {dry}");
        assert_eq!(
            dry["optional_skipped"],
            serde_json::json!([]),
            "{prep}: {dry}"
        );
        assert_eq!(dry["blocked"], serde_json::json!([]), "{prep}: {dry}");
        assert_eq!(dry["execution_order"][0], prep, "{prep}: {dry}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{prep}: {validate}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "{prep}: run failed:\n{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(
            dir.path().join("out/c.txt").exists(),
            "{prep}: missing out/c.txt"
        );
    }
}

#[test]
fn dry_run_blocked_non_optional_chain_does_not_satisfy_downstream_optional() {
    // Finding 2: a required=false rule blocked by a skipped optional upstream
    // is best-effort for the run exit code, but its output is never produced,
    // so a downstream optional consumer is SkippedOptional in dry-run,
    // validate and run alike.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("soft_chain.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "soft-chain"
version = "1.0.0"
[[rules]]
name = "opt"
optional = "any"
input = ["data/absent.txt"]
output = ["out/opt.txt"]
shell = "mkdir -p out; cp data/absent.txt out/opt.txt"
[[rules]]
name = "soft"
required = false
input = ["out/opt.txt"]
output = ["out/soft.txt"]
shell = "cp out/opt.txt out/soft.txt"
[[rules]]
name = "tail_opt"
optional = "any"
input = ["out/soft.txt"]
output = ["out/tail.txt"]
shell = "cp out/soft.txt out/tail.txt"
"#,
    )
    .unwrap();
    let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([
            {"rule": "opt", "missing": ["data/absent.txt"]},
            {"rule": "tail_opt", "missing": ["out/soft.txt"]}
        ]),
        "{dry}"
    );
    let tail = dry["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "tail_opt")
        .unwrap();
    assert_eq!(tail["status"], "skip", "{dry}");
    assert_eq!(tail["reason"], "optional inputs missing", "{dry}");
    let soft = dry["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "soft")
        .unwrap();
    assert_eq!(soft["status"], "skip", "blocked rules are skips: {dry}");
    assert_eq!(
        soft["reason"], "blocked by skipped optional upstream 'opt'",
        "{dry}"
    );
    let soft_preview = dry["checkpoint_preview"]["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "soft")
        .unwrap();
    assert_eq!(
        soft_preview["status"], "skip-blocked-optional-dependency",
        "{dry}"
    );
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"], dry["optional_skipped"],
        "{validate}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(executed.status.success(), "best-effort run exits 0");
    assert!(!dir.path().join("out/soft.txt").exists());
    assert!(!dir.path().join("out/tail.txt").exists());
}

#[test]
fn dry_run_blocked_required_chain_marks_downstream_optional_skipped() {
    // Finding 2: a required intermediate blocked by a skipped optional
    // upstream produces nothing; a downstream optional rule must be
    // SkippedOptional and the required blocker remains reported.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("req_chain.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "req-chain"
version = "1.0.0"
[[rules]]
name = "opt"
optional = "any"
input = ["data/absent.txt"]
output = ["out/opt.txt"]
shell = "mkdir -p out; cp data/absent.txt out/opt.txt"
[[rules]]
name = "mid"
input = ["out/opt.txt"]
output = ["out/mid.txt"]
shell = "cp out/opt.txt out/mid.txt"
[[rules]]
name = "tail_opt"
optional = "any"
input = ["out/mid.txt"]
output = ["out/tail.txt"]
shell = "cp out/mid.txt out/tail.txt"
"#,
    )
    .unwrap();
    let (ok, dry, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(!ok, "{dry}");
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([
            {"rule": "opt", "missing": ["data/absent.txt"]},
            {"rule": "tail_opt", "missing": ["out/mid.txt"]}
        ]),
        "{dry}"
    );
    let blocked = dry["blocked"].as_array().unwrap();
    assert!(blocked.iter().any(|b| b["rule"] == "mid"), "{dry}");
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"], dry["optional_skipped"],
        "{validate}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(!executed.status.success());
    assert!(!dir.path().join("out/mid.txt").exists());
    assert!(!dir.path().join("out/tail.txt").exists());
}

#[test]
fn dry_run_required_false_chain_still_blocks_required_downstream() {
    // Finding 2: the required=false intermediate propagates the #1624 chain
    // so a required consumer is still a non-runnable blocker.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("soft_req.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "soft-req"
version = "1.0.0"
[[rules]]
name = "opt"
optional = "any"
input = ["data/absent.txt"]
output = ["out/opt.txt"]
shell = "mkdir -p out; cp data/absent.txt out/opt.txt"
[[rules]]
name = "soft"
required = false
input = ["out/opt.txt"]
output = ["out/soft.txt"]
shell = "cp out/opt.txt out/soft.txt"
[[rules]]
name = "final"
input = ["out/soft.txt"]
output = ["out/final.txt"]
shell = "cp out/soft.txt out/final.txt"
"#,
    )
    .unwrap();
    let (ok, dry, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(!ok, "{dry}");
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    let blocked = dry["blocked"].as_array().unwrap();
    assert_eq!(blocked.len(), 1, "{dry}");
    assert_eq!(blocked[0]["rule"], "final", "{dry}");
    assert_eq!(blocked[0]["dependency"], "soft", "{dry}");
    assert_eq!(blocked[0]["optional_upstream"], "opt", "{dry}");
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(!executed.status.success());
}

#[test]
fn dry_run_fresh_skipped_optional_rule_takes_optional_gate() {
    // Finding 3: the executor evaluates optional_inputs_missing before
    // freshness, so a fresh output with ancient missing optional input still
    // skips optional and blocks a required consumer.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("out")).unwrap();
    std::fs::write(dir.path().join("out/b.txt"), "fresh\n").unwrap();
    let wf = dir.path().join("fresh_opt.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "fresh-opt"
version = "1.0.0"
[[rules]]
name = "b"
optional = "any"
input = ["data/absent.txt"]
ancient = ["data/absent.txt"]
output = ["out/b.txt"]
shell = "mkdir -p out; cp data/absent.txt out/b.txt"
[[rules]]
name = "c"
input = ["out/b.txt"]
output = ["out/c.txt"]
shell = "cp out/b.txt out/c.txt"
"#,
    )
    .unwrap();
    let (ok, dry, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(!ok, "{dry}");
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([{"rule": "b", "missing": ["data/absent.txt"]}]),
        "{dry}"
    );
    let b = dry["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "b")
        .unwrap();
    assert_eq!(b["reason"], "optional inputs missing", "{dry}");
    let blocked = dry["blocked"].as_array().unwrap();
    assert_eq!(blocked.len(), 1, "{dry}");
    assert_eq!(blocked[0]["rule"], "c", "{dry}");
    assert_eq!(blocked[0]["optional_upstream"], "b", "{dry}");
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"], dry["optional_skipped"],
        "{validate}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(!executed.status.success());
    let stderr = String::from_utf8_lossy(&executed.stderr);
    assert!(
        stderr.contains("c — blocked by skipped upstream dependency"),
        "{stderr}"
    );
}

#[test]
fn validate_reads_checkpoint_state_for_tombstone_and_preserved_outputs() {
    // Finding 4: validate consults the checkpoint read-only so a deleted
    // protected output of a preserved producer (the run -t a -t d repro) and
    // a tombstoned optional rule are classified like dry-run/run.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("tombstone_parity.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "tombstone-parity"
version = "1.0.0"
[[rules]]
name = "a"
temporary = true
output = ["out/a.txt"]
protected_output = ["ref/secret.bin"]
shell = "mkdir -p out ref; echo a > out/a.txt; echo s > ref/secret.bin"
[[rules]]
name = "b"
optional = "any"
input = ["ref/secret.bin"]
output = ["out/b.txt"]
shell = "mkdir -p out; cp ref/secret.bin out/b.txt"
[[rules]]
name = "c"
input = ["out/b.txt"]
output = ["out/c.txt"]
shell = "cp out/b.txt out/c.txt"
[[rules]]
name = "d"
input = ["out/a.txt"]
output = ["out/d.txt"]
shell = "cp out/a.txt out/d.txt"
"#,
    )
    .unwrap();
    let seed = oxo_flow()
        .args(["run", "-t", "a", "-t", "d", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    std::fs::remove_file(dir.path().join("ref/secret.bin")).unwrap();
    let (ok, dry, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(!ok, "{dry}");
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([{"rule": "b", "missing": ["ref/secret.bin"]}]),
        "{dry}"
    );
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"], dry["optional_skipped"],
        "{validate}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(!executed.status.success());
}

#[test]
fn validate_tombstone_aware_optional_rule_skips_after_input_loss() {
    // Finding 4: an optional temporary rule that completed, was tombstoned
    // (all dependents complete), and later lost its input is manifest-
    // invalidated and optional-skipped by dry-run/run; validate must read the
    // checkpoint and classify it the same way instead of trusting a tombstone.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/in.txt"), "in\n").unwrap();
    let wf = dir.path().join("tomb_opt.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "tomb-opt"
version = "1.0.0"
[[rules]]
name = "a"
temporary = true
optional = "any"
input = ["data/in.txt"]
output = ["out/a.txt"]
shell = "mkdir -p out; cp data/in.txt out/a.txt"
[[rules]]
name = "d"
input = ["out/a.txt"]
output = ["out/d.txt"]
shell = "cp out/a.txt out/d.txt"
"#,
    )
    .unwrap();
    let seed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    let checkpoint: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert!(checkpoint["tombstones"].get("a").is_some(), "{checkpoint}");
    std::fs::remove_file(dir.path().join("data/in.txt")).unwrap();
    let (ok, dry, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(!ok, "{dry}");
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([{"rule": "a", "missing": ["data/in.txt"]}]),
        "{dry}"
    );
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"], dry["optional_skipped"],
        "{validate}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        !executed.status.success(),
        "{}",
        String::from_utf8_lossy(&executed.stderr)
    );
}

#[test]
fn dry_run_and_run_agree_on_dir_input_pattern_filter() {
    // Finding 5: a patterned FilePatterns::Dir optional input must match the
    // planner's filter semantics in the executor too; a producer ordered by
    // the matching directory filter runs before the consumer.
    for (produced, matching) in [("qc/a.txt", false), ("qc/a.bam", true)] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("dir_filter.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "dir-filter"
version = "1.0.0"
[[rules]]
name = "z_prep"
priority = 1
output = ["{produced}"]
shell = "mkdir -p qc && touch {produced}"
[[rules]]
name = "a_opt"
optional = true
input = {{ path = "qc", pattern = "*.bam" }}
output = ["out/opt.txt"]
shell = "mkdir -p out && echo opt > out/opt.txt"
[[rules]]
name = "zz_c"
input = ["out/opt.txt"]
output = ["out/c.txt"]
shell = "cp out/opt.txt out/c.txt"
"#
            ),
        )
        .unwrap();
        if matching {
            let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
            assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
            assert_eq!(dry["execution_order"][0], "z_prep", "{dry}");
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            assert_eq!(
                validate["optional_skipped"],
                serde_json::json!([]),
                "{validate}"
            );
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                executed.status.success(),
                "{}",
                String::from_utf8_lossy(&executed.stderr)
            );
            assert!(dir.path().join("out/c.txt").exists());
        } else {
            let (ok, dry, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert!(!ok, "{dry}");
            assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
            assert_eq!(
                dry["optional_skipped"],
                serde_json::json!([{"rule": "a_opt", "missing": ["qc"]}]),
                "{dry}"
            );
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            assert_eq!(
                validate["optional_skipped"], dry["optional_skipped"],
                "{validate}"
            );
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                !executed.status.success(),
                "run must skip a_opt and block zz_c"
            );
            assert!(!dir.path().join("out/opt.txt").exists());
            assert!(!dir.path().join("out/c.txt").exists());
        }
    }
}

#[test]
fn config_token_dir_pattern_filter_matches_all_surfaces() {
    // Finding 1 (second round): {config.*} inside FilePatterns::Dir pattern
    // is expanded for required and optional consumers alike.
    for optional in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("cfg_dir.oxoflow");
        let optional_flag = if optional { "optional = true" } else { "" };
        let consumer_tail = if optional {
            "\n[[rules]]\nname = \"zz_c\"\ninput = [\"out/used.txt\"]\noutput = [\"out/c.txt\"]\nshell = \"cp out/used.txt out/c.txt\"\n"
        } else {
            ""
        };
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "cfg-dir-filter"
version = "1.0.0"
[config]
pat = "*.bam"
[[rules]]
name = "z_prep"
output = ["qc/a.bam"]
shell = "mkdir -p qc && echo a > qc/a.bam"
[[rules]]
name = "a_use"
{optional_flag}
input = {{ path = "qc", pattern = "{{config.pat}}" }}
output = ["out/used.txt"]
shell = "mkdir -p out && echo used > out/used.txt"
{consumer_tail}
"#
            ),
        )
        .unwrap();
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            dry["runnable"],
            serde_json::json!(true),
            "optional={optional}: {dry}"
        );
        assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["execution_order"][0], "z_prep", "{dry}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "{validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{validate}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "optional={optional}: {}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(dir.path().join("out/used.txt").exists());
    }
}

#[test]
fn recursive_glob_and_metachar_dir_patterns_match_planner_and_executor() {
    // Finding 1 (second round): `**` is recursive like glob::glob, and a
    // fixed directory name containing glob metacharacters is literal.
    for (dir_name, produced, pattern) in [
        ("qc", "qc/sub/deep/a.bam", "**/*.bam"),
        ("qc[1]", "qc[1]/a.bam", "*.bam"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("glob_edges.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "glob-edges"
version = "1.0.0"
[[rules]]
name = "z_prep"
priority = 1
output = ["{produced}"]
shell = "mkdir -p '{dir_name}' && mkdir -p \"$(dirname '{produced}')\" && touch '{produced}'"
[[rules]]
name = "a_opt"
priority = 10
optional = true
input = {{ path = "{dir_name}", pattern = "{pattern}" }}
output = ["out/opt.txt"]
shell = "mkdir -p out && echo opt > out/opt.txt"
[[rules]]
name = "zz_c"
input = ["out/opt.txt"]
output = ["out/c.txt"]
shell = "cp out/opt.txt out/c.txt"
"#
            ),
        )
        .unwrap();
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            dry["runnable"],
            serde_json::json!(true),
            "{dir_name}: {dry}"
        );
        assert_eq!(
            dry["optional_skipped"],
            serde_json::json!([]),
            "{dir_name}: {dry}"
        );
        assert_eq!(dry["execution_order"][0], "z_prep", "{dir_name}: {dry}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{dir_name}: {validate}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "{dir_name}: {}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(dir.path().join("out/c.txt").exists(), "{dir_name}");
    }
}

#[test]
fn shell_glob_protected_output_is_a_producer_claim() {
    // Finding 2 (second round): protected_output = ["ref/*.secret"] orders
    // the producer before required/optional consumers and satisfies the
    // missing-source gate even when consumer priority is higher.
    for optional in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("glob_protected.oxoflow");
        let optional_flag = if optional { "optional = true" } else { "" };
        let tail = if optional {
            "\n[[rules]]\nname = \"zz_c\"\npriority = 10\ninput = [\"out/used.txt\"]\noutput = [\"out/c.txt\"]\nshell = \"cp out/used.txt out/c.txt\"\n"
        } else {
            ""
        };
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "glob-protected"
version = "1.0.0"
[[rules]]
name = "z_prep"
priority = 1
output = ["out/z.txt"]
protected_output = ["ref/*.secret"]
shell = "mkdir -p out ref; echo z > out/z.txt; echo s > ref/a.secret"
[[rules]]
name = "a_use"
priority = 10
{optional_flag}
input = ["ref/a.secret"]
output = ["out/used.txt"]
shell = "mkdir -p out && echo used > out/used.txt"
{tail}
"#
            ),
        )
        .unwrap();
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            dry["runnable"],
            serde_json::json!(true),
            "optional={optional}: {dry}"
        );
        assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["execution_order"][0], "z_prep", "{dry}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "{validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{validate}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "optional={optional}: {}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(dir.path().join("out/used.txt").exists());
    }
}

#[test]
fn validate_degrades_silently_on_foreign_checkpoint() {
    // Minor 1 (second round): a foreign-workflow checkpoint must degrade
    // validate to static classification with no narration on stderr.
    let dir = tempfile::tempdir().unwrap();
    let wf_a = dir.path().join("a.oxoflow");
    std::fs::write(
        &wf_a,
        "[workflow]\nname = \"a\"\n[[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\nshell = \"echo a > a.txt\"\n",
    )
    .unwrap();
    let seed = oxo_flow()
        .args(["run", wf_a.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    let wf_b = dir.path().join("b.oxoflow");
    std::fs::write(
        &wf_b,
        r#"
[workflow]
name = "b"
[[rules]]
name = "b_opt"
optional = "any"
input = ["data/absent.txt"]
output = ["out/b.txt"]
shell = "mkdir -p out; cp data/absent.txt out/b.txt"
"#,
    )
    .unwrap();
    let validate = oxo_flow()
        .args(["validate", "--json", wf_b.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(validate.status.success());
    let stderr = String::from_utf8_lossy(&validate.stderr);
    assert!(
        !stderr.contains("different workflow"),
        "validate must not narrate foreign checkpoint: {stderr}"
    );
    let doc: serde_json::Value = serde_json::from_slice(&validate.stdout).unwrap();
    assert_eq!(
        doc["optional_skipped"],
        serde_json::json!([{"rule": "b_opt", "missing": ["data/absent.txt"]}]),
        "{doc}"
    );
    // Dry-run keeps its own narrated note for the same foreign checkpoint.
    let dry = oxo_flow()
        .args(["dry-run", "--json", wf_b.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    assert!(
        String::from_utf8_lossy(&dry.stderr).contains("different workflow"),
        "dry-run narrates the foreign checkpoint"
    );
}

#[test]
fn preserved_optional_rule_with_ancient_missing_input_is_not_skipped_optional() {
    // Minor 2 (second round): checkpoint-preserved/tombstone Skipped dominates
    // optional missing inputs (ancient inputs are excluded from manifests), so
    // validate and dry-run both leave optional_skipped empty.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/in.txt"), "in\n").unwrap();
    let wf = dir.path().join("ancient_opt.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "ancient-opt"
version = "1.0.0"
[[rules]]
name = "b"
optional = "any"
input = ["data/in.txt"]
ancient = ["data/in.txt"]
output = ["out/b.txt"]
shell = "mkdir -p out; cp data/in.txt out/b.txt"
[[rules]]
name = "c"
input = ["out/b.txt"]
output = ["out/c.txt"]
shell = "cp out/b.txt out/c.txt"
"#,
    )
    .unwrap();
    let seed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    std::fs::remove_file(dir.path().join("data/in.txt")).unwrap();
    let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"], dry["optional_skipped"],
        "{validate}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "{}",
        String::from_utf8_lossy(&executed.stderr)
    );
}

#[test]
fn preserved_glob_protected_output_expands_to_existing_siblings() {
    // Third-round SHOULD 1: preserved shell-glob declarations expand to
    // concrete existing files, so one surviving sibling never credits a
    // deleted one.
    for delete_sibling in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("glob_preserved.oxoflow");
        std::fs::write(
            &wf,
            r#"
[workflow]
name = "glob-preserved"
version = "1.0.0"
[[rules]]
name = "a"
output = ["out/a.txt"]
protected_output = ["ref/*.secret"]
shell = "mkdir -p out ref; echo a > out/a.txt; echo a > ref/a.secret; echo b > ref/b.secret"
[[rules]]
name = "b"
optional = "any"
input = ["ref/a.secret"]
output = ["out/b.txt"]
shell = "mkdir -p out; cp ref/a.secret out/b.txt"
[[rules]]
name = "c"
input = ["out/b.txt"]
output = ["out/c.txt"]
shell = "cp out/b.txt out/c.txt"
"#,
        )
        .unwrap();
        let seed = oxo_flow()
            .args(["run", "-t", "a", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            seed.status.success(),
            "seed failed:\n{}",
            String::from_utf8_lossy(&seed.stderr)
        );
        if delete_sibling {
            std::fs::remove_file(dir.path().join("ref/a.secret")).unwrap();
        }
        let (ok, dry, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        let validate = oxo_flow()
            .args(["validate", "--json", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        let validate_doc: serde_json::Value = serde_json::from_slice(&validate.stdout).unwrap();
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        if delete_sibling {
            assert!(!ok, "deleted sibling must not be credited: {dry}");
            assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
            assert_eq!(
                dry["optional_skipped"],
                serde_json::json!([{"rule": "b", "missing": ["ref/a.secret"]}]),
                "{dry}"
            );
            assert_eq!(
                validate_doc["optional_skipped"], dry["optional_skipped"],
                "{validate_doc}"
            );
            assert!(!executed.status.success(), "blocked c must fail the run");
            assert!(!dir.path().join("out/c.txt").exists());
        } else {
            assert!(ok, "both siblings exist: {dry}");
            assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
            assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
            assert_eq!(
                validate_doc["optional_skipped"],
                serde_json::json!([]),
                "{validate_doc}"
            );
            assert!(
                executed.status.success(),
                "{}",
                String::from_utf8_lossy(&executed.stderr)
            );
            assert!(dir.path().join("out/c.txt").exists());
        }
    }
}

#[test]
fn glob_character_class_filters_and_protected_outputs_match_run() {
    // Third-round SHOULD 2: bracket classes work for Dir filters and
    // protected_output claims across required and optional consumers.
    for optional in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("class_filter.oxoflow");
        let optional_flag = if optional { "optional = true" } else { "" };
        let tail = if optional {
            "\n[[rules]]\nname = \"zz_c\"\ninput = [\"out/used.txt\"]\noutput = [\"out/c.txt\"]\nshell = \"cp out/used.txt out/c.txt\"\n"
        } else {
            ""
        };
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "class-filter"
version = "1.0.0"
[[rules]]
name = "z_prep"
output = ["qc/a.bam"]
shell = "mkdir -p qc && echo a > qc/a.bam"
[[rules]]
name = "a_use"
{optional_flag}
input = {{ path = "qc", pattern = "[ab]*.bam" }}
output = ["out/used.txt"]
shell = "mkdir -p out && echo used > out/used.txt"
{tail}
"#
            ),
        )
        .unwrap();
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            dry["runnable"],
            serde_json::json!(true),
            "optional={optional}: {dry}"
        );
        assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["execution_order"][0], "z_prep", "{dry}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "{validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{validate}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "optional={optional}: {}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(dir.path().join("out/used.txt").exists());
    }

    for optional in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("class_protected.oxoflow");
        let optional_flag = if optional { "optional = true" } else { "" };
        let tail = if optional {
            "\n[[rules]]\nname = \"zz_c\"\ninput = [\"out/used.txt\"]\noutput = [\"out/c.txt\"]\nshell = \"cp out/used.txt out/c.txt\"\n"
        } else {
            ""
        };
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "class-protected"
version = "1.0.0"
[[rules]]
name = "z_prep"
priority = 1
output = ["out/z.txt"]
protected_output = ["ref/[ab].secret"]
shell = "mkdir -p out ref; echo z > out/z.txt; echo s > ref/a.secret"
[[rules]]
name = "a_use"
priority = 10
{optional_flag}
input = ["ref/a.secret"]
output = ["out/used.txt"]
shell = "mkdir -p out && echo used > out/used.txt"
{tail}
"#
            ),
        )
        .unwrap();
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            dry["runnable"],
            serde_json::json!(true),
            "optional={optional}: {dry}"
        );
        assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["execution_order"][0], "z_prep", "{dry}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "{validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{validate}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "optional={optional}: {}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(dir.path().join("out/used.txt").exists());
    }
}

#[test]
fn literal_dir_without_pattern_refuses_missing_and_tracks_manifest() {
    // Third-round MINOR: FilePatterns::Dir without a filter still treats a
    // metacharacter directory name literally — missing dirs are refused as
    // missing sources and an existing dir's contents are tracked.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("qc1")).unwrap();
    std::fs::write(dir.path().join("qc1/dummy.txt"), "x").unwrap();
    let wf = dir.path().join("literal_dir.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "literal-dir"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "qc[1]" }
output = ["out.txt"]
shell = "mkdir -p out && echo ran > out.txt"
"#,
    )
    .unwrap();
    let (ok, dry, dry_stderr) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(!ok, "missing literal dir must refuse: {dry}");
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert_eq!(dry["missing_inputs"], serde_json::json!(["qc[1]"]), "{dry}");
    let blocked = dry["blocked"].as_array().unwrap();
    assert_eq!(blocked[0]["code"], "MISSING_SOURCE", "{dry}");
    assert_eq!(blocked[0]["input"], "qc[1]", "{dry}");
    assert!(dry_stderr.contains("input ✗: qc[1]"), "{dry_stderr}");
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!(["qc[1]"]),
        "{validate}"
    );
    let refused = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        !refused.status.success(),
        "run must refuse missing literal dir"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("no rule produces it"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(!dir.path().join("out.txt").exists());

    // Existing literal dir: manifest records its contents and an edit
    // invalidates the completed rule.
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir2.path().join("qc[1]")).unwrap();
    std::fs::write(dir2.path().join("qc[1]/a.txt"), "one\n").unwrap();
    let wf2 = dir2.path().join("literal_dir_existing.oxoflow");
    std::fs::write(
        &wf2,
        r#"
[workflow]
name = "literal-dir-existing"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "qc[1]" }
output = ["out.txt"]
shell = "cat 'qc[1]/a.txt' > out.txt"
"#,
    )
    .unwrap();
    let seed = oxo_flow()
        .args(["run", wf2.to_str().unwrap(), "-j", "1"])
        .current_dir(dir2.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    let checkpoint: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir2.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert!(
        checkpoint["input_manifests"]["u"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|e| e["path"] == "qc[1]/a.txt")),
        "literal dir contents must be manifest-tracked: {checkpoint}"
    );
    std::fs::write(dir2.path().join("qc[1]/a.txt"), "two\n").unwrap();
    let dry2 = json_stdout(dir2.path(), &["dry-run", "--json", wf2.to_str().unwrap()]);
    let plan_u = dry2["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "u")
        .unwrap();
    assert_eq!(plan_u["status"], "run", "{dry2}");
    assert_eq!(plan_u["reason"], "input changed", "{dry2}");
    let rerun = oxo_flow()
        .args(["run", wf2.to_str().unwrap(), "-j", "1"])
        .current_dir(dir2.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        rerun.status.success(),
        "{}",
        String::from_utf8_lossy(&rerun.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(dir2.path().join("out.txt")).unwrap(),
        "two\n"
    );
}

#[test]
fn literal_metachar_outputs_do_not_claim_glob_matches() {
    // Fourth-round SHOULD: ordinary `output` entries are literal file paths.
    // A producer writing `data[1].txt` (or `data?.txt`) must not satisfy a
    // consumer of `data1.txt`, in required or optional classification.
    for output_name in ["data?.txt", "data[1].txt"] {
        for optional in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let wf = dir.path().join("literal_output.oxoflow");
            let optional_flag = if optional { "optional = true" } else { "" };
            let tail = if optional {
                "\n[[rules]]\nname = \"zz_c\"\ninput = [\"out/used.txt\"]\noutput = [\"out/c.txt\"]\nshell = \"mkdir -p out; cp out/used.txt out/c.txt\"\n"
            } else {
                ""
            };
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "literal-output"
version = "1.0.0"
[[rules]]
name = "z_prep"
output = ["{output_name}"]
shell = "printf x > '{output_name}'"
[[rules]]
name = "a_use"
{optional_flag}
input = ["data1.txt"]
output = ["out/used.txt"]
shell = "mkdir -p out; cp data1.txt out/used.txt"
{tail}
"#
                ),
            )
            .unwrap();
            let (ok, dry, stderr) =
                json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert!(
                !ok,
                "optional={optional} output={output_name}: {dry}\n{stderr}"
            );
            assert_eq!(
                dry["runnable"],
                serde_json::json!(false),
                "optional={optional} output={output_name}: {dry}"
            );
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            if optional {
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(
                    dry["optional_skipped"],
                    serde_json::json!([{"rule": "a_use", "missing": ["data1.txt"]}]),
                    "{dry}"
                );
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|b| {
                        b["rule"] == "zz_c"
                            && b["code"] == "OPTIONAL_DEPENDENCY"
                            && b["optional_upstream"] == "a_use"
                    }),
                    "{dry}"
                );
                assert_eq!(
                    validate["optional_skipped"], dry["optional_skipped"],
                    "{validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    !executed.status.success(),
                    "optional={optional} output={output_name}: blocked zz_c must fail"
                );
                let run_stderr = String::from_utf8_lossy(&executed.stderr);
                assert!(
                    run_stderr.contains("zz_c — blocked by skipped upstream dependency")
                        && run_stderr.contains("a_use"),
                    "{run_stderr}"
                );
                assert!(!dir.path().join("out/used.txt").exists());
                assert!(!dir.path().join("out/c.txt").exists());
            } else {
                assert_eq!(
                    dry["missing_inputs"],
                    serde_json::json!(["data1.txt"]),
                    "{dry}"
                );
                assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|b| {
                        b["rule"] == "a_use"
                            && b["code"] == "MISSING_SOURCE"
                            && b["input"] == "data1.txt"
                    }),
                    "{dry}"
                );
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!(["data1.txt"]),
                    "{validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    !executed.status.success(),
                    "optional={optional} output={output_name}: missing source must fail"
                );
                let run_stderr = String::from_utf8_lossy(&executed.stderr);
                assert!(
                    run_stderr.contains("no rule produces it")
                        && run_stderr.contains("a_use")
                        && run_stderr.contains("data1.txt"),
                    "{run_stderr}"
                );
                assert!(!dir.path().join("out/used.txt").exists());
            }
        }
    }
}

#[test]
fn preserved_literal_metachar_output_matches_run_glob_semantics() {
    // Fifth-round SHOULD 1: a plain input containing glob metacharacters is
    // a shell-glob pattern even when the producer output name is the same
    // literal string. `data[1].txt` therefore does not match the preserved
    // literal file `data[1].txt` (matched by `data1.txt`), while the escaped
    // pattern `data[[]1].txt` matches it end-to-end.
    for escaped in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("preserved_literal.oxoflow");
        let input = if escaped {
            "data[[]1].txt"
        } else {
            "data[1].txt"
        };
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "preserved-literal"
version = "1.0.0"
[[rules]]
name = "a"
output = ["data[1].txt"]
shell = "printf x > 'data[1].txt'"
[[rules]]
name = "b"
optional = true
input = ["{input}"]
output = ["out/b.txt"]
shell = "mkdir -p out; cp 'data[1].txt' out/b.txt"
[[rules]]
name = "zz_c"
input = ["out/b.txt"]
output = ["out/c.txt"]
shell = "cp out/b.txt out/c.txt"
"#
            ),
        )
        .unwrap();
        let seed = oxo_flow()
            .args(["run", "-t", "a", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            seed.status.success(),
            "escaped={escaped} seed failed:\n{}",
            String::from_utf8_lossy(&seed.stderr)
        );
        assert!(dir.path().join("data[1].txt").exists());
        assert!(!dir.path().join("data1.txt").exists());
        let (ok, dry, stderr) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        if escaped {
            assert!(ok, "escaped input must be runnable: {dry}\n{stderr}");
            assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
            assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
            let plan_b = dry["plan"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == "b")
                .unwrap();
            assert_eq!(plan_b["status"], "run", "{dry}");
            assert_eq!(
                validate["optional_skipped"],
                serde_json::json!([]),
                "{validate}"
            );
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                executed.status.success(),
                "escaped input must run end-to-end:\n{}",
                String::from_utf8_lossy(&executed.stderr)
            );
            assert!(dir.path().join("out/c.txt").exists());
        } else {
            assert!(
                !ok,
                "unescaped glob input must not match literal file: {dry}"
            );
            assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
            assert_eq!(
                dry["optional_skipped"],
                serde_json::json!([{"rule": "b", "missing": ["data[1].txt"]}]),
                "{dry}"
            );
            let blocked = dry["blocked"].as_array().expect("blocked array");
            assert!(
                blocked.iter().any(|entry| {
                    entry["rule"] == "zz_c"
                        && entry["code"] == "OPTIONAL_DEPENDENCY"
                        && entry["optional_upstream"] == "b"
                }),
                "{dry}"
            );
            assert_eq!(
                validate["optional_skipped"], dry["optional_skipped"],
                "{validate}"
            );
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                !executed.status.success(),
                "unescaped glob input must skip b and fail blocked zz_c"
            );
            let run_stderr = String::from_utf8_lossy(&executed.stderr);
            assert!(
                run_stderr.contains("zz_c — blocked by skipped upstream dependency")
                    && run_stderr.contains("b"),
                "{run_stderr}"
            );
            assert!(!dir.path().join("out/b.txt").exists());
            assert!(!dir.path().join("out/c.txt").exists());
        }
    }
}

#[test]
fn invalid_dir_filters_match_dry_run_validate_run() {
    // Fourth-round MINOR: malformed Dir filters are unresolvable (match
    // nothing), not a match-all directory wildcard, across dry-run, validate,
    // and run.
    for filter in ["[abc", "a**b"] {
        for optional in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let wf = dir.path().join("invalid_filter.oxoflow");
            let optional_flag = if optional { "optional = true" } else { "" };
            let tail = if optional {
                "\n[[rules]]\nname = \"zz_c\"\ninput = [\"out/used.txt\"]\noutput = [\"out/c.txt\"]\nshell = \"mkdir -p out; cp out/used.txt out/c.txt\"\n"
            } else {
                ""
            };
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "invalid-filter"
version = "1.0.0"
[[rules]]
name = "z_prep"
output = ["qc/a.bam"]
shell = "mkdir -p qc && printf a > qc/a.bam"
[[rules]]
name = "a_use"
{optional_flag}
input = {{ path = "qc", pattern = "{filter}" }}
output = ["out/used.txt"]
shell = "mkdir -p out && printf used > out/used.txt"
{tail}
"#
                ),
            )
            .unwrap();
            let (ok, dry, stderr) =
                json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert!(!ok, "filter={filter} optional={optional}: {dry}\n{stderr}");
            assert_eq!(
                dry["runnable"],
                serde_json::json!(false),
                "filter={filter} optional={optional}: {dry}"
            );
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            if optional {
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(
                    dry["optional_skipped"],
                    serde_json::json!([{"rule": "a_use", "missing": ["qc"]}]),
                    "filter={filter}: {dry}"
                );
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|b| {
                        b["rule"] == "zz_c"
                            && b["code"] == "OPTIONAL_DEPENDENCY"
                            && b["optional_upstream"] == "a_use"
                    }),
                    "filter={filter}: {dry}"
                );
                assert_eq!(
                    validate["optional_skipped"], dry["optional_skipped"],
                    "filter={filter}: {validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    !executed.status.success(),
                    "filter={filter} optional={optional}: blocked zz_c must fail"
                );
                let run_stderr = String::from_utf8_lossy(&executed.stderr);
                assert!(
                    run_stderr.contains("zz_c — blocked by skipped upstream dependency")
                        && run_stderr.contains("a_use"),
                    "filter={filter}: {run_stderr}"
                );
                assert!(!dir.path().join("out/used.txt").exists());
                assert!(!dir.path().join("out/c.txt").exists());
            } else {
                assert_eq!(
                    dry["missing_inputs"],
                    serde_json::json!(["qc"]),
                    "filter={filter}: {dry}"
                );
                assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|b| {
                        b["rule"] == "a_use" && b["code"] == "MISSING_SOURCE" && b["input"] == "qc"
                    }),
                    "filter={filter}: {dry}"
                );
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!(["qc"]),
                    "filter={filter}: {validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    !executed.status.success(),
                    "filter={filter} optional={optional}: missing source must fail"
                );
                let run_stderr = String::from_utf8_lossy(&executed.stderr);
                assert!(
                    run_stderr.contains("no rule produces it")
                        && run_stderr.contains("a_use")
                        && run_stderr.contains("qc"),
                    "filter={filter}: {run_stderr}"
                );
                assert!(!dir.path().join("out/used.txt").exists());
            }
        }
    }
}

fn w020_messages(lint: &serde_json::Value) -> Vec<String> {
    lint["diagnostics"]
        .as_array()
        .expect("lint diagnostics array")
        .iter()
        .filter(|d| d["code"] == "W020")
        .filter_map(|d| d["message"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn required_patterned_dir_requires_matching_entry_across_surfaces() {
    // Fifth-round SHOULD 2: a patterned Dir input is present only when the
    // directory contains at least one matching entry; required rules agree
    // across dry-run, validate/W020, and run with or without a sample domain.
    for sample_domain in [false, true] {
        for (filename, matching) in [("a.bam", true), ("a.txt", false)] {
            let dir = tempfile::tempdir().unwrap();
            let wf = dir.path().join("required_pattern_dir.oxoflow");
            std::fs::create_dir_all(dir.path().join("qc")).unwrap();
            std::fs::write(dir.path().join("qc").join(filename), "x").unwrap();
            let sample_block = if sample_domain {
                "[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n"
            } else {
                ""
            };
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "required-pattern-dir"
version = "1.0.0"
{sample_block}
[[rules]]
name = "u"
input = {{ path = "qc", pattern = "*.bam" }}
output = ["out.txt"]
shell = "mkdir -p out && printf ran > out.txt"
"#
                ),
            )
            .unwrap();
            let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
            let w020 = w020_messages(&lint);
            if matching {
                let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    dry["runnable"],
                    serde_json::json!(true),
                    "sample={sample_domain}: {dry}"
                );
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
                let validate =
                    json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "sample={sample_domain}: {validate}"
                );
                assert!(
                    !w020.iter().any(|m| m.contains("qc")),
                    "sample={sample_domain}: matching dir must not warn: {w020:?}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "sample={sample_domain}: {}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(dir.path().join("out.txt").exists());
            } else {
                let (ok, dry, stderr) =
                    json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert!(
                    !ok,
                    "sample={sample_domain}: non-matching dir must refuse: {dry}\n{stderr}"
                );
                assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!(["qc"]), "{dry}");
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|entry| {
                        entry["rule"] == "u"
                            && entry["code"] == "MISSING_SOURCE"
                            && entry["input"] == "qc"
                    }),
                    "sample={sample_domain}: {dry}"
                );
                let validate =
                    json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!(["qc"]),
                    "sample={sample_domain}: {validate}"
                );
                assert!(
                    w020.iter().any(|m| m.contains("qc")),
                    "sample={sample_domain}: non-matching dir must warn: {w020:?}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    !executed.status.success(),
                    "sample={sample_domain}: run must refuse non-matching patterned dir"
                );
                let run_stderr = String::from_utf8_lossy(&executed.stderr);
                assert!(
                    run_stderr.contains("no rule produces it") && run_stderr.contains("qc"),
                    "sample={sample_domain}: {run_stderr}"
                );
                assert!(!dir.path().join("out.txt").exists());
            }
        }
    }
}

#[test]
fn optional_patterned_dir_requires_matching_entry_across_surfaces() {
    // Fifth-round SHOULD 2 optional parity, with and without a sample domain.
    for sample_domain in [false, true] {
        for (filename, matching) in [("a.bam", true), ("a.txt", false)] {
            let dir = tempfile::tempdir().unwrap();
            let wf = dir.path().join("optional_pattern_dir.oxoflow");
            std::fs::create_dir_all(dir.path().join("qc")).unwrap();
            std::fs::write(dir.path().join("qc").join(filename), "x").unwrap();
            let sample_block = if sample_domain {
                "[[sample_groups]]\nname = \"cohort\"\nsamples = [\"S1\"]\n"
            } else {
                ""
            };
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "optional-pattern-dir"
version = "1.0.0"
{sample_block}
[[rules]]
name = "a_opt"
optional = true
input = {{ path = "qc", pattern = "*.bam" }}
output = ["out/used.txt"]
shell = "mkdir -p out && printf used > out/used.txt"
[[rules]]
name = "zz_c"
input = ["out/used.txt"]
output = ["out/c.txt"]
shell = "cp out/used.txt out/c.txt"
"#
                ),
            )
            .unwrap();
            if matching {
                let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    dry["runnable"],
                    serde_json::json!(true),
                    "sample={sample_domain}: {dry}"
                );
                assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                let validate =
                    json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    validate["optional_skipped"],
                    serde_json::json!([]),
                    "sample={sample_domain}: {validate}"
                );
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "sample={sample_domain}: {validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "sample={sample_domain}: {}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(dir.path().join("out/c.txt").exists());
            } else {
                let (ok, dry, stderr) =
                    json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert!(
                    !ok,
                    "sample={sample_domain}: non-matching optional dir: {dry}\n{stderr}"
                );
                assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(
                    dry["optional_skipped"],
                    serde_json::json!([{"rule": "a_opt", "missing": ["qc"]}]),
                    "{dry}"
                );
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|entry| {
                        entry["rule"] == "zz_c"
                            && entry["code"] == "OPTIONAL_DEPENDENCY"
                            && entry["optional_upstream"] == "a_opt"
                    }),
                    "sample={sample_domain}: {dry}"
                );
                let validate =
                    json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    validate["optional_skipped"], dry["optional_skipped"],
                    "sample={sample_domain}: {validate}"
                );
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "sample={sample_domain}: {validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    !executed.status.success(),
                    "sample={sample_domain}: run must skip a_opt and fail zz_c"
                );
                assert!(!dir.path().join("out/used.txt").exists());
                assert!(!dir.path().join("out/c.txt").exists());
            }
        }
    }
}

#[test]
fn protected_glob_claims_overlap_dir_filters_priority_independent() {
    // Fifth-round MINOR: protected_output `ref/*.secret` matches the
    // consumer's Dir filter by pattern overlap (`a*`), not by applying the
    // filter regex to the raw producer pattern string—so ordering is a real
    // DAG edge and independent of rule priority.
    for (filter, matching) in [("a*", true), ("*.secret", true), ("*.bam", false)] {
        for (producer_prio, consumer_prio) in [(100, 10), (10, 100)] {
            let dir = tempfile::tempdir().unwrap();
            let wf = dir.path().join("protected_dir_overlap.oxoflow");
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "protected-dir-overlap"
version = "1.0.0"
[[rules]]
name = "z_prep"
priority = {producer_prio}
output = ["out/z.txt"]
protected_output = ["ref/*.secret"]
shell = "mkdir -p out ref; printf z > out/z.txt; printf s > ref/a.secret"
[[rules]]
name = "a_opt"
priority = {consumer_prio}
optional = true
input = {{ path = "ref", pattern = "{filter}" }}
output = ["out/used.txt"]
shell = "mkdir -p out && printf used > out/used.txt"
[[rules]]
name = "zz_c"
input = ["out/used.txt"]
output = ["out/c.txt"]
shell = "cp out/used.txt out/c.txt"
"#
                ),
            )
            .unwrap();
            let (ok, dry, stderr) =
                json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            if matching {
                assert!(
                    ok,
                    "filter={filter} prio=({producer_prio},{consumer_prio}): {dry}\n{stderr}"
                );
                assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
                assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["execution_order"][0], "z_prep", "{dry}");
                assert_eq!(
                    validate["optional_skipped"],
                    serde_json::json!([]),
                    "filter={filter}: {validate}"
                );
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "filter={filter}: {validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "filter={filter} prio=({producer_prio},{consumer_prio}): {}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(dir.path().join("out/c.txt").exists());
            } else {
                assert!(
                    !ok,
                    "filter={filter} prio=({producer_prio},{consumer_prio}): {dry}\n{stderr}"
                );
                assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
                assert_eq!(
                    dry["optional_skipped"],
                    serde_json::json!([{"rule": "a_opt", "missing": ["ref"]}]),
                    "filter={filter}: {dry}"
                );
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|entry| {
                        entry["rule"] == "zz_c"
                            && entry["code"] == "OPTIONAL_DEPENDENCY"
                            && entry["optional_upstream"] == "a_opt"
                    }),
                    "filter={filter}: {dry}"
                );
                assert_eq!(
                    validate["optional_skipped"], dry["optional_skipped"],
                    "filter={filter}: {validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    !executed.status.success(),
                    "filter={filter}: disjoint filter must skip a_opt and fail zz_c"
                );
                assert!(!dir.path().join("out/c.txt").exists());
            }
        }
    }
}

#[test]
fn protected_glob_claims_overlap_glob_inputs_priority_independent() {
    // Fifth-round MINOR, directed glob-input half: a protected glob pattern
    // overlaps a differently spelled consumer glob (`ref/a*.secret`,
    // `ref/[ab]*.secret`) and remains disjoint from `ref/*.bam`.
    for (input, matching) in [
        ("ref/a*.secret", true),
        ("ref/[ab]*.secret", true),
        ("ref/*.bam", false),
    ] {
        for (producer_prio, consumer_prio) in [(100, 10), (10, 100)] {
            let dir = tempfile::tempdir().unwrap();
            let wf = dir.path().join("protected_glob_overlap.oxoflow");
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "protected-glob-overlap"
version = "1.0.0"
[[rules]]
name = "z_prep"
priority = {producer_prio}
output = ["out/z.txt"]
protected_output = ["ref/*.secret"]
shell = "mkdir -p out ref; printf z > out/z.txt; printf s > ref/a.secret"
[[rules]]
name = "a_opt"
priority = {consumer_prio}
optional = true
input = ["{input}"]
output = ["out/used.txt"]
shell = "mkdir -p out && printf used > out/used.txt"
[[rules]]
name = "zz_c"
input = ["out/used.txt"]
output = ["out/c.txt"]
shell = "cp out/used.txt out/c.txt"
"#
                ),
            )
            .unwrap();
            let (ok, dry, stderr) =
                json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            if matching {
                assert!(
                    ok,
                    "input={input} prio=({producer_prio},{consumer_prio}): {dry}\n{stderr}"
                );
                assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
                assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["execution_order"][0], "z_prep", "{dry}");
                assert_eq!(
                    validate["optional_skipped"],
                    serde_json::json!([]),
                    "input={input}: {validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "input={input} prio=({producer_prio},{consumer_prio}): {}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(dir.path().join("out/c.txt").exists());
            } else {
                assert!(
                    !ok,
                    "input={input} prio=({producer_prio},{consumer_prio}): {dry}\n{stderr}"
                );
                assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
                assert_eq!(
                    dry["optional_skipped"],
                    serde_json::json!([{"rule": "a_opt", "missing": [input]}]),
                    "{dry}"
                );
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|entry| {
                        entry["rule"] == "zz_c"
                            && entry["code"] == "OPTIONAL_DEPENDENCY"
                            && entry["optional_upstream"] == "a_opt"
                    }),
                    "input={input}: {dry}"
                );
                assert_eq!(
                    validate["optional_skipped"], dry["optional_skipped"],
                    "input={input}: {validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    !executed.status.success(),
                    "input={input}: disjoint glob must skip a_opt and fail zz_c"
                );
                assert!(!dir.path().join("out/c.txt").exists());
            }
        }
    }
}

#[test]
fn matched_empty_directory_counts_present_across_surfaces() {
    // Sixth-round SHOULD 1: a filter matching a directory entry (here an
    // empty `ref/sub`) is present consistently for lint/validate/dry-run and
    // required or optional run; a filter matching no entry stays missing.
    for optional in [false, true] {
        for (filter, present) in [("sub", true), ("other", false)] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("ref/sub")).unwrap();
            let wf = dir.path().join("empty_dir_match.oxoflow");
            let optional_flag = if optional { "optional = true" } else { "" };
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "empty-dir-match"
version = "1.0.0"
[[rules]]
name = "u"
{optional_flag}
input = {{ path = "ref", pattern = "{filter}" }}
output = ["out.txt"]
shell = "mkdir -p out && printf ok > out.txt"
"#
                ),
            )
            .unwrap();
            let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
            let w020 = w020_messages(&lint);
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            if present {
                assert!(
                    !w020.iter().any(|m| m.contains("ref")),
                    "optional={optional}: matched empty dir must not warn: {w020:?}"
                );
                let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
                let plan_u = dry["plan"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["name"] == "u")
                    .unwrap();
                assert_eq!(plan_u["status"], "run", "{dry}");
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "optional={optional}: {validate}"
                );
                assert_eq!(
                    validate["optional_skipped"],
                    serde_json::json!([]),
                    "optional={optional}: {validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "optional={optional}: {}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(dir.path().join("out.txt").exists());
            } else if optional {
                assert!(
                    w020.iter().any(|m| m.contains("ref")),
                    "matched-empty control must warn on optional unmatched filter: {w020:?}"
                );
                let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(
                    dry["optional_skipped"],
                    serde_json::json!([{"rule": "u", "missing": ["ref"]}]),
                    "{dry}"
                );
                let plan_u = dry["plan"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|p| p["name"] == "u")
                    .unwrap();
                assert_eq!(plan_u["status"], "skip", "{dry}");
                assert_eq!(plan_u["reason"], "optional inputs missing", "{dry}");
                assert_eq!(
                    validate["optional_skipped"], dry["optional_skipped"],
                    "{validate}"
                );
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "{validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "optional unmatched dir must skip successfully:\n{}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(!dir.path().join("out.txt").exists());
            } else {
                assert!(
                    w020.iter().any(|m| m.contains("ref")),
                    "unmatched required dir must warn: {w020:?}"
                );
                let (ok, dry, stderr) =
                    json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert!(!ok, "unmatched required dir must refuse: {dry}\n{stderr}");
                assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!(["ref"]), "{dry}");
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|entry| {
                        entry["rule"] == "u"
                            && entry["code"] == "MISSING_SOURCE"
                            && entry["input"] == "ref"
                    }),
                    "{dry}"
                );
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!(["ref"]),
                    "{validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    !executed.status.success(),
                    "required unmatched dir must fail the run"
                );
                let run_stderr = String::from_utf8_lossy(&executed.stderr);
                assert!(
                    run_stderr.contains("no rule produces it") && run_stderr.contains("ref"),
                    "{run_stderr}"
                );
                assert!(!dir.path().join("out.txt").exists());
            }
        }
    }
}

#[test]
fn bare_recursive_glob_matches_direct_and_nested_files() {
    // Sixth-round SHOULD 2: `**` is recursive in the filesystem walk too.
    // Trailing `/**` matches direct and nested files, bare `**` matches any
    // depth, and an empty directory tree still misses.
    let cases: &[(&str, &[&str], bool)] = &[
        ("**", &["ref/a.secret"], true),
        ("**", &["ref/sub/deep/a.secret"], true),
        ("**", &["ref/a.secret", "ref/sub/deep/b.secret"], true),
        ("sub/**", &["ref/sub/a.secret"], true),
        ("sub/**", &["ref/sub/deep/a.secret"], true),
        ("**/*.secret", &["ref/a.secret", "ref/sub/b.secret"], true),
        ("**", &[], false),
        ("missing/**", &[], false),
    ];
    for (pattern, files, present) in cases {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        if pattern.starts_with("sub") {
            std::fs::create_dir_all(dir.path().join("ref/sub")).unwrap();
        }
        for file in *files {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        let wf = dir.path().join("recursive_glob.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "recursive-glob"
version = "1.0.0"
[[rules]]
name = "u"
input = {{ path = "ref", pattern = "{pattern}" }}
output = ["out.txt"]
shell = "mkdir -p out && printf ok > out.txt"
"#
            ),
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        let w020 = w020_messages(&lint);
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        if *present {
            assert!(
                !w020.iter().any(|m| m.contains("ref")),
                "pattern={pattern}: recursive glob must not warn: {w020:?}"
            );
            let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert_eq!(
                dry["runnable"],
                serde_json::json!(true),
                "pattern={pattern}: {dry}"
            );
            assert_eq!(
                dry["missing_inputs"],
                serde_json::json!([]),
                "pattern={pattern}: {dry}"
            );
            assert_eq!(
                validate["missing_inputs"],
                serde_json::json!([]),
                "pattern={pattern}: {validate}"
            );
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                executed.status.success(),
                "pattern={pattern} files={files:?}: {}",
                String::from_utf8_lossy(&executed.stderr)
            );
            assert!(dir.path().join("out.txt").exists());
        } else {
            assert!(
                w020.iter().any(|m| m.contains("ref")),
                "pattern={pattern}: zero recursive matches must warn: {w020:?}"
            );
            let (ok, dry, stderr) =
                json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert!(
                !ok,
                "pattern={pattern}: zero recursive matches must refuse: {dry}\n{stderr}"
            );
            assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
            assert_eq!(dry["missing_inputs"], serde_json::json!(["ref"]), "{dry}");
            let blocked = dry["blocked"].as_array().expect("blocked array");
            assert!(
                blocked.iter().any(|entry| {
                    entry["rule"] == "u"
                        && entry["code"] == "MISSING_SOURCE"
                        && entry["input"] == "ref"
                }),
                "pattern={pattern}: {dry}"
            );
            assert_eq!(
                validate["missing_inputs"],
                serde_json::json!(["ref"]),
                "pattern={pattern}: {validate}"
            );
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                !executed.status.success(),
                "pattern={pattern}: zero recursive matches must fail run"
            );
            assert!(!dir.path().join("out.txt").exists());
        }
    }
}

#[test]
fn bare_recursive_glob_matches_optional_run_with_protected_producer() {
    // Sixth-round SHOULD 2 repro B: a protected-output producer writing
    // `ref/a.secret` satisfies an optional `pattern = "**"` consumer in both
    // planner and executor, independent of priority.
    for (producer_prio, consumer_prio) in [(100, 10), (10, 100)] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("recursive_optional.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "recursive-optional"
version = "1.0.0"
[[rules]]
name = "z_prep"
priority = {producer_prio}
output = ["out/z.txt"]
protected_output = ["ref/*.secret"]
shell = "mkdir -p out ref; printf z > out/z.txt; printf s > ref/a.secret"
[[rules]]
name = "a_opt"
priority = {consumer_prio}
optional = true
input = {{ path = "ref", pattern = "**" }}
output = ["out/used.txt"]
shell = "mkdir -p out && printf used > out/used.txt"
[[rules]]
name = "zz_c"
input = ["out/used.txt"]
output = ["out/c.txt"]
shell = "cp out/used.txt out/c.txt"
"#
            ),
        )
        .unwrap();
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
        assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["execution_order"][0], "z_prep", "{dry}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{validate}"
        );
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "{validate}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "prio=({producer_prio},{consumer_prio}): {}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(dir.path().join("out/c.txt").exists());
    }
}

#[test]
fn plain_glob_inputs_skip_literal_missing_checks_across_validate_and_run() {
    // Sixth-round MINOR 1: glob-shaped plain inputs follow shell-glob
    // semantics in validate/W020 too. Matching and zero-match required globs
    // agree with dry-run/run (no literal-path missing); optional rules still
    // classify matching vs missing through the shared optional gate.
    for (pattern, matching_file) in [
        ("data[1].txt", "data1.txt"),
        ("data*.txt", "data1.txt"),
        ("data?.txt", "data1.txt"),
    ] {
        for matching in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            if matching {
                std::fs::write(dir.path().join(matching_file), "x").unwrap();
            }
            let wf = dir.path().join("plain_glob_required.oxoflow");
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "plain-glob-required"
version = "1.0.0"
[[rules]]
name = "u"
input = ["{pattern}"]
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
                ),
            )
            .unwrap();
            let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
            let w020 = w020_messages(&lint);
            assert!(
                !w020.iter().any(|m| m.contains(pattern)),
                "pattern={pattern} matching={matching}: W020 must not flag plain glob: {w020:?}"
            );
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            assert_eq!(
                validate["missing_inputs"],
                serde_json::json!([]),
                "pattern={pattern} matching={matching}: {validate}"
            );
            let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert_eq!(
                dry["runnable"],
                serde_json::json!(true),
                "pattern={pattern} matching={matching}: {dry}"
            );
            assert_eq!(
                dry["missing_inputs"],
                serde_json::json!([]),
                "pattern={pattern} matching={matching}: {dry}"
            );
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                executed.status.success(),
                "pattern={pattern} matching={matching}: {}",
                String::from_utf8_lossy(&executed.stderr)
            );
            assert!(dir.path().join("out.txt").exists());
        }
        for matching in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            if matching {
                std::fs::write(dir.path().join(matching_file), "x").unwrap();
            }
            let wf = dir.path().join("plain_glob_optional.oxoflow");
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "plain-glob-optional"
version = "1.0.0"
[[rules]]
name = "u"
optional = true
input = ["{pattern}"]
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
                ),
            )
            .unwrap();
            let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
            let w020 = w020_messages(&lint);
            assert!(
                !w020.iter().any(|m| m.contains(pattern)),
                "optional pattern={pattern} matching={matching}: W020 must not flag: {w020:?}"
            );
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            let expected = if matching {
                serde_json::json!([])
            } else {
                serde_json::json!([{"rule": "u", "missing": [pattern]}])
            };
            assert_eq!(
                validate["missing_inputs"],
                serde_json::json!([]),
                "optional pattern={pattern} matching={matching}: {validate}"
            );
            assert_eq!(
                validate["optional_skipped"], expected,
                "optional pattern={pattern} matching={matching}: {validate}"
            );
            assert_eq!(
                dry["optional_skipped"], expected,
                "optional pattern={pattern} matching={matching}: {dry}"
            );
            assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
            assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                executed.status.success(),
                "optional pattern={pattern} matching={matching}: {}",
                String::from_utf8_lossy(&executed.stderr)
            );
            assert_eq!(dir.path().join("out.txt").exists(), matching);
        }
    }
}

#[test]
fn recursive_glob_trailing_slash_matches_directories_across_surfaces() {
    // Seventh-round SHOULD 1: recursive patterns ending in `/` match
    // directory entries (treating them as `relative/`) across lint, validate,
    // dry-run, and run.
    let cases: &[(&str, &[&str], bool)] = &[
        ("**/", &["ref/sub/deep"], true),
        ("sub/**/", &["ref/sub/deep"], true),
        ("**/sub/", &["ref/sub"], true),
        ("**/*.secret/", &["ref/a.secret"], true),
        ("**/*.bam/", &["ref/a.secret"], false),
    ];
    for (pattern, dirs, present) in cases {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        for path in *dirs {
            std::fs::create_dir_all(dir.path().join(path)).unwrap();
        }
        let wf = dir.path().join("trailing_slash_glob.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "trailing-slash-glob"
version = "1.0.0"
[[rules]]
name = "u"
input = {{ path = "ref", pattern = "{pattern}" }}
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
            ),
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        let w020 = w020_messages(&lint);
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        if *present {
            assert!(
                !w020.iter().any(|m| m.contains("ref")),
                "pattern={pattern}: trailing slash dir must not warn: {w020:?}"
            );
            let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert_eq!(
                dry["runnable"],
                serde_json::json!(true),
                "pattern={pattern}: {dry}"
            );
            assert_eq!(
                dry["missing_inputs"],
                serde_json::json!([]),
                "pattern={pattern}: {dry}"
            );
            assert_eq!(
                validate["missing_inputs"],
                serde_json::json!([]),
                "pattern={pattern}: {validate}"
            );
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                executed.status.success(),
                "pattern={pattern}: {}",
                String::from_utf8_lossy(&executed.stderr)
            );
            assert!(dir.path().join("out.txt").exists());
        } else {
            assert!(
                w020.iter().any(|m| m.contains("ref")),
                "pattern={pattern}: non-matching trailing slash dir must warn: {w020:?}"
            );
            let (ok, dry, stderr) =
                json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert!(!ok, "pattern={pattern}: {dry}\n{stderr}");
            assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
            assert_eq!(dry["missing_inputs"], serde_json::json!(["ref"]), "{dry}");
            assert_eq!(
                validate["missing_inputs"],
                serde_json::json!(["ref"]),
                "pattern={pattern}: {validate}"
            );
            let executed = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                !executed.status.success(),
                "pattern={pattern}: must fail run"
            );
            let run_stderr = String::from_utf8_lossy(&executed.stderr);
            assert!(
                run_stderr.contains("no rule produces it") && run_stderr.contains(pattern),
                "pattern={pattern}: {run_stderr}"
            );
            assert!(!dir.path().join("out.txt").exists());
        }
    }
}

#[test]
fn recursive_walk_follows_symlinked_directories_and_breaks_cycles() {
    // Seventh-round MINOR 1: symlinked directories are traversed like the old
    // glob walk, with canonical-directory cycle detection.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("otherdir")).unwrap();
    std::fs::write(dir.path().join("otherdir/a.secret"), "secret").unwrap();
    std::fs::create_dir_all(dir.path().join("ref")).unwrap();
    std::os::unix::fs::symlink("../otherdir", dir.path().join("ref/linkdir")).unwrap();
    std::os::unix::fs::symlink("..", dir.path().join("ref/loop")).unwrap();
    std::fs::write(dir.path().join("ref/direct.secret"), "direct").unwrap();
    let wf = dir.path().join("symlink_walk.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "symlink-walk"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "ref", pattern = "**/*.secret" }
output = ["out.txt"]
shell = "printf ok > out.txt"
"#,
    )
    .unwrap();
    let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
    assert!(w020_messages(&lint).is_empty(), "{lint}");
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "{validate}"
    );
    let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    assert!(dir.path().join("out.txt").exists());

    // A symlinked directory alone must also match the recursive pattern.
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir2.path().join("otherdir")).unwrap();
    std::fs::write(dir2.path().join("otherdir/a.secret"), "x").unwrap();
    std::fs::create_dir_all(dir2.path().join("ref")).unwrap();
    std::os::unix::fs::symlink("../otherdir", dir2.path().join("ref/linkdir")).unwrap();
    let wf2 = dir2.path().join("symlink_only.oxoflow");
    std::fs::write(
        &wf2,
        r#"
[workflow]
name = "symlink-only"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "ref", pattern = "**/*.secret" }
output = ["out.txt"]
shell = "printf ok > out.txt"
"#,
    )
    .unwrap();
    let dry2 = json_stdout(dir2.path(), &["dry-run", "--json", wf2.to_str().unwrap()]);
    assert_eq!(dry2["runnable"], serde_json::json!(true), "{dry2}");
    let run2 = oxo_flow()
        .args(["run", wf2.to_str().unwrap(), "-j", "1"])
        .current_dir(dir2.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        run2.status.success(),
        "symlink-only tree must run:\n{}",
        String::from_utf8_lossy(&run2.stderr)
    );
    assert!(dir2.path().join("out.txt").exists());
}

#[test]
fn dangling_symlinks_are_excluded_consistently() {
    // Seventh-round SHOULD 2: entries whose target cannot be stat'ed are
    // excluded everywhere; mixed and dangling-only trees agree across lint,
    // validate, dry-run, and required/optional run (and unfiltered Dir scans).
    for optional in [false, true] {
        for keep_real in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("ref")).unwrap();
            if keep_real {
                std::fs::write(dir.path().join("ref/a.secret"), "a").unwrap();
            }
            std::os::unix::fs::symlink("../missing", dir.path().join("ref/broken.secret")).unwrap();
            let wf = dir.path().join("dangling_glob.oxoflow");
            let optional_flag = if optional { "optional = true" } else { "" };
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "dangling-glob"
version = "1.0.0"
[[rules]]
name = "u"
{optional_flag}
input = {{ path = "ref", pattern = "**" }}
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
                ),
            )
            .unwrap();
            let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
            let w020 = w020_messages(&lint);
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            if keep_real {
                assert!(
                    !w020.iter().any(|m| m.contains("ref")),
                    "optional={optional}: mixed tree must not warn: {w020:?}"
                );
                let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "{validate}"
                );
                assert_eq!(
                    validate["optional_skipped"],
                    serde_json::json!([]),
                    "{validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "optional={optional}: {}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(
                    !String::from_utf8_lossy(&executed.stderr)
                        .contains("cannot stat symlink target"),
                    "dangling symlink must be ignored without warning"
                );
                assert!(dir.path().join("out.txt").exists());
            } else if optional {
                assert!(
                    w020.iter().any(|m| m.contains("ref")),
                    "dangling-only optional must warn: {w020:?}"
                );
                let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(
                    dry["optional_skipped"],
                    serde_json::json!([{"rule": "u", "missing": ["ref"]}]),
                    "{dry}"
                );
                assert_eq!(
                    validate["optional_skipped"], dry["optional_skipped"],
                    "{validate}"
                );
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "{validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "dangling-only optional must skip successfully:\n{}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(
                    !String::from_utf8_lossy(&executed.stderr)
                        .contains("cannot stat symlink target"),
                    "optional skip must not warn about dangling target"
                );
                assert!(!dir.path().join("out.txt").exists());
            } else {
                assert!(
                    w020.iter().any(|m| m.contains("ref")),
                    "dangling-only required must warn: {w020:?}"
                );
                let (ok, dry, stderr) =
                    json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert!(!ok, "dangling-only required must refuse: {dry}\n{stderr}");
                assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
                assert_eq!(dry["missing_inputs"], serde_json::json!(["ref"]), "{dry}");
                let blocked = dry["blocked"].as_array().expect("blocked array");
                assert!(
                    blocked.iter().any(|entry| {
                        entry["rule"] == "u"
                            && entry["code"] == "MISSING_SOURCE"
                            && entry["input"] == "ref"
                    }),
                    "{dry}"
                );
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!(["ref"]),
                    "{validate}"
                );
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(!executed.status.success());
                let run_stderr = String::from_utf8_lossy(&executed.stderr);
                assert!(
                    run_stderr.contains("no rule produces it")
                        && run_stderr.contains("ref")
                        && run_stderr.contains("pattern '**'"),
                    "required error must mention the directory pattern: {run_stderr}"
                );
                assert!(!dir.path().join("out.txt").exists());
            }
        }
    }

    // Unfiltered Dir scans ignore dangling symlinks too; the directory itself
    // remains present (empty when only the broken link exists).
    for keep_real in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        if keep_real {
            std::fs::write(dir.path().join("ref/a.secret"), "a").unwrap();
        }
        std::os::unix::fs::symlink("../missing", dir.path().join("ref/broken.secret")).unwrap();
        let wf = dir.path().join("dangling_unfiltered.oxoflow");
        std::fs::write(
            &wf,
            r#"
[workflow]
name = "dangling-unfiltered"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "ref" }
output = ["out.txt"]
shell = "printf ok > out.txt"
"#,
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        assert!(w020_messages(&lint).is_empty(), "{lint}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "{validate}"
        );
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "keep_real={keep_real}: {}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&executed.stderr).contains("cannot stat symlink target"),
            "unfiltered Dir scan must ignore dangling symlinks without warning"
        );
        assert!(dir.path().join("out.txt").exists());
    }
}

#[test]
fn malformed_plain_globs_are_missing_across_static_and_run_surfaces() {
    // Seventh-round MINOR 2: invalid plain globs are not skipped by static
    // checks; lint, validate, dry-run, and run all report them missing.
    for pattern in ["ref/[abc", "ref/a**b"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        std::fs::write(dir.path().join("ref/a.txt"), "a").unwrap();
        let wf = dir.path().join("malformed_plain_glob.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "malformed-plain-glob"
version = "1.0.0"
[[rules]]
name = "u"
input = ["{pattern}"]
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
            ),
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        let w020 = w020_messages(&lint);
        assert!(
            w020.iter().any(|m| m.contains(pattern)),
            "pattern={pattern}: lint must warn: {w020:?}"
        );
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([pattern]),
            "pattern={pattern}: {validate}"
        );
        let (ok, dry, stderr) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert!(
            !ok,
            "pattern={pattern}: dry-run must refuse: {dry}\n{stderr}"
        );
        assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
        assert_eq!(
            dry["missing_inputs"],
            serde_json::json!([pattern]),
            "pattern={pattern}: {dry}"
        );
        let blocked = dry["blocked"].as_array().expect("blocked array");
        assert!(
            blocked.iter().any(|entry| {
                entry["rule"] == "u"
                    && entry["code"] == "MISSING_SOURCE"
                    && entry["input"] == pattern
            }),
            "pattern={pattern}: {dry}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            !executed.status.success(),
            "pattern={pattern}: malformed plain glob must fail run"
        );
        let run_stderr = String::from_utf8_lossy(&executed.stderr);
        assert!(
            run_stderr.contains("no rule produces it") && run_stderr.contains(pattern),
            "pattern={pattern}: {run_stderr}"
        );
        assert!(!dir.path().join("out.txt").exists());
    }
}

// ─── Eighth-round review: glob traversal parity (issue #1668) ─────────────

fn assert_plan_clean_and_run_succeeds(dir: &Path, wf: &Path) {
    let validate = json_stdout(dir, &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "validate: {validate}"
    );
    assert_eq!(
        validate["optional_skipped"],
        serde_json::json!([]),
        "validate: {validate}"
    );
    let dry = json_stdout(dir, &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "dry-run: {dry}");
    assert_eq!(
        dry["missing_inputs"],
        serde_json::json!([]),
        "dry-run: {dry}"
    );
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([]),
        "dry-run: {dry}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "run must succeed:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );
}

#[cfg(unix)]
#[test]
fn recursive_glob_enumerates_symlink_aliases_in_both_sort_orders() {
    // Alias sorts before the real directory: the real `b/**/*.txt` walk
    // must still reach `b/f.txt` after the alias was visited.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("a")).unwrap();
    std::fs::create_dir_all(dir.path().join("b")).unwrap();
    std::fs::write(dir.path().join("b/f.txt"), "f").unwrap();
    std::os::unix::fs::symlink("../b", dir.path().join("a/b_link")).unwrap();
    let wf = dir.path().join("alias_before.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "alias-before"
version = "1.0.0"
[[rules]]
name = "opt"
optional = true
input = ["b/**/*.txt"]
output = ["out.txt"]
shell = "cat b/f.txt > out.txt"
"#,
    )
    .unwrap();
    assert_plan_clean_and_run_succeeds(dir.path(), &wf);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "f"
    );

    // Anchored alias with the real directory sorting first: the alias root
    // must be walked, not skipped because its canonical target was seen.
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir2.path().join("b")).unwrap();
    std::fs::create_dir_all(dir2.path().join("z")).unwrap();
    std::fs::write(dir2.path().join("b/f.txt"), "alias").unwrap();
    std::os::unix::fs::symlink("../b", dir2.path().join("z/b_link")).unwrap();
    let wf2 = dir2.path().join("alias_after.oxoflow");
    std::fs::write(
        &wf2,
        r#"
[workflow]
name = "alias-after"
version = "1.0.0"
[[rules]]
name = "opt"
optional = true
input = ["z/b_link/**/*.txt"]
output = ["out.txt"]
shell = "cat z/b_link/f.txt > out.txt"
"#,
    )
    .unwrap();
    assert_plan_clean_and_run_succeeds(dir2.path(), &wf2);
    assert_eq!(
        std::fs::read_to_string(dir2.path().join("out.txt")).unwrap(),
        "alias"
    );

    // Directory filter anchored on an alias that sorts after its target.
    let dir3 = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir3.path().join("ref/otherdir")).unwrap();
    std::fs::write(dir3.path().join("ref/otherdir/a.secret"), "secret").unwrap();
    std::os::unix::fs::symlink("otherdir", dir3.path().join("ref/z_link")).unwrap();
    let wf3 = dir3.path().join("alias_dir_filter.oxoflow");
    std::fs::write(
        &wf3,
        r#"
[workflow]
name = "alias-dir-filter"
version = "1.0.0"
[[rules]]
name = "use"
input = { path = "ref", pattern = "z_link/**/*.secret" }
output = ["out.txt"]
shell = "cat ref/z_link/a.secret > out.txt"
"#,
    )
    .unwrap();
    let lint = json_stdout(dir3.path(), &["lint", "--json", wf3.to_str().unwrap()]);
    assert!(w020_messages(&lint).is_empty(), "lint: {lint}");
    assert_plan_clean_and_run_succeeds(dir3.path(), &wf3);
    assert_eq!(
        std::fs::read_to_string(dir3.path().join("out.txt")).unwrap(),
        "secret"
    );
}

#[cfg(unix)]
#[test]
fn planned_producer_parity_with_symlink_alias_matches_run() {
    // Reproduces the planned-producer variant: clean-tree dry-run credits
    // the planned `b/f.txt`, while the run-era walk must not lose the real
    // `b/**` match to an alias visited earlier.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("a")).unwrap();
    std::fs::create_dir_all(dir.path().join("b")).unwrap();
    std::os::unix::fs::symlink("../b", dir.path().join("a/b_link")).unwrap();
    let wf = dir.path().join("alias_planned.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "alias-planned"
version = "1.0.0"
[[rules]]
name = "prep"
output = ["b/f.txt"]
shell = "mkdir -p b && echo produced > b/f.txt"
[[rules]]
name = "opt"
optional = true
input = ["b/**/*.txt"]
output = ["out/opt.txt"]
shell = "mkdir -p out && cat b/f.txt > out/opt.txt"
[[rules]]
name = "req"
input = ["out/opt.txt"]
output = ["out/final.txt"]
shell = "cat out/opt.txt > out/final.txt"
"#,
    )
    .unwrap();
    assert_plan_clean_and_run_succeeds(dir.path(), &wf);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out/opt.txt")).unwrap(),
        "produced\n"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out/final.txt")).unwrap(),
        "produced\n"
    );
}

#[test]
fn invalid_glob_classes_containing_slash_are_missing_everywhere() {
    // Eighth-round SHOULD 2: `glob_with` rejects character classes split by
    // `/`; static checks, the walker, DAG matchers, and run must all agree.
    for pattern in [
        "ref/[/]",
        "ref/[a/]",
        "ref/[a/b]",
        "ref/a[/b]",
        "ref/[!a/b]",
        "ref/**/[a/b]",
    ] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        std::fs::write(dir.path().join("ref/a"), "a").unwrap();
        let wf = dir.path().join("invalid_class_plain.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "invalid-class-plain"
version = "1.0.0"
[[rules]]
name = "u"
input = ["{pattern}"]
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
            ),
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        let w020 = w020_messages(&lint);
        assert!(
            w020.iter().any(|m| m.contains(pattern)),
            "pattern={pattern}: lint must warn: {w020:?}"
        );
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([pattern]),
            "pattern={pattern}: {validate}"
        );
        let (ok, dry, stderr) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert!(
            !ok,
            "pattern={pattern}: dry-run must refuse: {dry}\n{stderr}"
        );
        assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
        assert_eq!(
            dry["missing_inputs"],
            serde_json::json!([pattern]),
            "pattern={pattern}: {dry}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            !executed.status.success(),
            "pattern={pattern}: malformed plain glob must fail run"
        );
        let run_stderr = String::from_utf8_lossy(&executed.stderr);
        assert!(
            run_stderr.contains("no rule produces it") && run_stderr.contains(pattern),
            "pattern={pattern}: {run_stderr}"
        );
        assert!(!dir.path().join("out.txt").exists());
    }

    for filter in ["[/]", "[a/b]", "**/[a/b]"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        std::fs::write(dir.path().join("ref/a"), "a").unwrap();
        let wf = dir.path().join("invalid_class_filter.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "invalid-class-filter"
version = "1.0.0"
[[rules]]
name = "u"
input = {{ path = "ref", pattern = "{filter}" }}
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
            ),
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        assert!(
            !w020_messages(&lint).is_empty(),
            "filter={filter}: lint must warn: {lint}"
        );
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!(["ref"]),
            "filter={filter}: {validate}"
        );
        let (ok, dry, stderr) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert!(!ok, "filter={filter}: dry-run must refuse: {dry}\n{stderr}");
        assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
        assert_eq!(
            dry["missing_inputs"],
            serde_json::json!(["ref"]),
            "filter={filter}: {dry}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(!executed.status.success(), "filter={filter}: run must fail");
        assert!(!dir.path().join("out.txt").exists());
    }
}

#[cfg(unix)]
#[test]
fn preserved_protected_glob_excludes_dangling_and_agrees_on_loop_aliases() {
    // Dangling protected_output symlink: preserved prep must not credit it,
    // so optional_skipped names `opt` and `ghost` and run matches dry-run.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("preserved_dangling.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "preserved-dangling"
version = "1.0.0"
[[rules]]
name = "prep"
output = ["out/marker.txt"]
protected_output = ["ref/*.secret"]
shell = "mkdir -p out ref; echo marker > out/marker.txt"
[[rules]]
name = "opt"
optional = true
input = ["ref/broken.secret"]
output = ["out/opt.txt"]
shell = "cp ref/broken.secret out/opt.txt"
[[rules]]
name = "ghost"
optional = true
input = ["ref/ghost.secret"]
output = ["out/ghost.txt"]
shell = "cp ref/ghost.secret out/ghost.txt"
[[rules]]
name = "req"
input = ["out/opt.txt"]
output = ["out/final.txt"]
shell = "cp out/opt.txt out/final.txt"
"#,
    )
    .unwrap();
    let seed = oxo_flow()
        .args(["run", "-t", "prep", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        seed.status.success(),
        "seed failed:\n{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    std::os::unix::fs::symlink("../missing", dir.path().join("ref/broken.secret")).unwrap();

    let (ok, dry, stderr) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(
        !ok,
        "blocked req must make plan non-runnable: {dry}\n{stderr}"
    );
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    let skipped = dry["optional_skipped"]
        .as_array()
        .expect("optional_skipped");
    assert_eq!(skipped.len(), 2, "both optional rules must skip: {dry}");
    for rule in ["opt", "ghost"] {
        assert!(
            skipped.iter().any(|entry| entry["rule"] == rule),
            "rule={rule}: {dry}"
        );
    }
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["optional_skipped"], dry["optional_skipped"],
        "{validate}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(!executed.status.success(), "blocked req must fail the run");
    assert!(!dir.path().join("out/opt.txt").exists());
    assert!(!dir.path().join("out/final.txt").exists());

    // Loop alias with a real secret: a pattern rooted through `ref/loop -> ..`
    // is excluded as a cycle by dry-run, validate, and run alike.
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir2.path().join("ref")).unwrap();
    std::os::unix::fs::symlink("..", dir2.path().join("ref/loop")).unwrap();
    let wf2 = dir2.path().join("preserved_loop.oxoflow");
    std::fs::write(
        &wf2,
        r#"
[workflow]
name = "preserved-loop"
version = "1.0.0"
[[rules]]
name = "prep"
output = ["out/marker.txt"]
protected_output = ["**/*.secret"]
shell = "mkdir -p out ref; echo marker > out/marker.txt; echo secret > ref/a.secret"
[[rules]]
name = "opt"
optional = true
input = ["ref/loop/**/*.secret"]
output = ["out/opt.txt"]
shell = "mkdir -p out && cp ref/loop/ref/a.secret out/opt.txt"
"#,
    )
    .unwrap();
    let seed2 = oxo_flow()
        .args(["run", "-t", "prep", wf2.to_str().unwrap(), "-j", "1"])
        .current_dir(dir2.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        seed2.status.success(),
        "seed2 failed:\n{}",
        String::from_utf8_lossy(&seed2.stderr)
    );
    let dry2 = json_stdout(dir2.path(), &["dry-run", "--json", wf2.to_str().unwrap()]);
    assert_eq!(dry2["runnable"], serde_json::json!(true), "{dry2}");
    let expected_loop_skip =
        serde_json::json!([{"rule": "opt", "missing": ["ref/loop/**/*.secret"]}]);
    assert_eq!(
        dry2["optional_skipped"], expected_loop_skip,
        "a recursive pattern rooted through a loop alias is excluded: {dry2}"
    );
    let validate2 = json_stdout(dir2.path(), &["validate", "--json", wf2.to_str().unwrap()]);
    assert_eq!(
        validate2["optional_skipped"], expected_loop_skip,
        "{validate2}"
    );
    let executed2 = oxo_flow()
        .args(["run", wf2.to_str().unwrap(), "-j", "1"])
        .current_dir(dir2.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed2.status.success(),
        "{}",
        String::from_utf8_lossy(&executed2.stderr)
    );
    assert!(
        !dir2.path().join("out/opt.txt").exists(),
        "run must skip opt exactly like dry-run/validate"
    );
}

#[cfg(unix)]
#[test]
fn relative_recursive_glob_prunes_unreadable_sibling() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub/a.txt"), "a").unwrap();
    std::fs::create_dir_all(dir.path().join("locked")).unwrap();
    std::fs::write(dir.path().join("locked/b.txt"), "b").unwrap();
    std::fs::set_permissions(
        dir.path().join("locked"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let wf = dir.path().join("pruned_glob.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "pruned-glob"
version = "1.0.0"
[[rules]]
name = "u"
input = ["sub/**/*.txt"]
output = ["out.txt"]
shell = "cat sub/a.txt > out.txt"
"#,
    )
    .unwrap();
    let result = std::panic::catch_unwind(|| {
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        assert!(w020_messages(&lint).is_empty(), "lint: {lint}");
        assert_plan_clean_and_run_succeeds(dir.path(), &wf);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            "a"
        );
    });
    let _ = std::fs::set_permissions(
        dir.path().join("locked"),
        std::fs::Permissions::from_mode(0o755),
    );
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

#[test]
fn recursive_glob_normalizes_dot_and_repeated_slashes_for_optional_rules() {
    // Eighth-round MINOR 3: `./`, repeated `/`, and `/./` match like
    // `glob::glob` in validate, dry-run, and run.
    for pattern in ["./ref/**/*.txt", "ref//**/*.txt", "ref/./**/*.txt"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        std::fs::write(dir.path().join("ref/a.txt"), "a").unwrap();
        let wf = dir.path().join("normalized_glob.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "normalized-glob"
version = "1.0.0"
[[rules]]
name = "opt"
optional = true
input = ["{pattern}"]
output = ["out.txt"]
shell = "cat ref/a.txt > out.txt"
"#
            ),
        )
        .unwrap();
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "pattern={pattern}: {validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "pattern={pattern}: {validate}"
        );
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
        assert_eq!(
            dry["optional_skipped"],
            serde_json::json!([]),
            "pattern={pattern}: {dry}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "pattern={pattern}: {}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(
            dir.path().join("out.txt").exists(),
            "pattern={pattern}: optional rule must run"
        );
    }
}

#[cfg(unix)]
#[test]
fn trailing_double_star_does_not_match_the_literal_prefix_directory() {
    // Eighth-round MINOR 1: `ref/**` requires a component after `ref/`;
    // a directory holding only a dangling symlink must not satisfy it.
    for absolute in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        std::os::unix::fs::symlink("../missing", dir.path().join("ref/broken.secret")).unwrap();
        let pattern = if absolute {
            format!("{}/ref/**", dir.path().display())
        } else {
            "ref/**".to_string()
        };
        let wf = dir.path().join("trailing_double_star.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "trailing-double-star"
version = "1.0.0"
[[rules]]
name = "opt"
optional = true
input = ["{pattern}"]
output = ["out.txt"]
shell = "printf ran > out.txt"
"#
            ),
        )
        .unwrap();
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "absolute={absolute}: {validate}"
        );
        let expected_skipped = serde_json::json!([{"rule": "opt", "missing": [pattern]}]);
        assert_eq!(
            validate["optional_skipped"], expected_skipped,
            "absolute={absolute}: {validate}"
        );
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["optional_skipped"], expected_skipped, "{dry}");
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "absolute={absolute}: optional skip must not fail run:\n{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(
            !dir.path().join("out.txt").exists(),
            "absolute={absolute}: trailing /** must not match the prefix dir"
        );
    }
}

// ─── Ninth-round review: protected spelling, dir normalization, unreadable children ──

#[test]
fn protected_output_spelling_variants_survive_failure_and_reject_slash_classes() {
    for protected in [
        "./ref/*.secret",
        "ref//*.secret",
        "ref/./*.secret",
        ".//ref/./*.secret",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("protected_spelling.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "protected-spelling"
version = "1.0.0"
[[rules]]
name = "u"
output = ["ref/a.secret"]
protected_output = ["{protected}"]
shell = "mkdir -p ref; echo partial > ref/a.secret; exit 1"
"#
            ),
        )
        .unwrap();
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            !executed.status.success(),
            "protected={protected}: failing rule must exit non-zero"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("ref/a.secret")).unwrap(),
            "partial\n",
            "protected={protected}: failure invalidation must leave the protected file in place"
        );
    }

    for bad in ["ref/[/]", "ref/[a/b]", "ref/a[/b]"] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("protected_bad.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "protected-bad"
version = "1.0.0"
[[rules]]
name = "u"
output = ["out.txt"]
protected_output = ["{bad}"]
shell = "true"
"#
            ),
        )
        .unwrap();
        let validated = oxo_flow()
            .args(["validate", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            !validated.status.success(),
            "protected={bad}: slash class must be rejected at validation"
        );
        let stderr = String::from_utf8_lossy(&validated.stderr);
        assert!(
            stderr.contains("protected_output"),
            "protected={bad}: {stderr}"
        );
    }
}

#[test]
fn directory_input_spelling_variants_match_planned_producers_across_surfaces() {
    let cases: &[(&str, &str, &str, &str)] = &[
        (".", "data/**/*.txt", "data", "data/a.txt"),
        ("./", "ref/**/*.txt", "ref", "ref/a.txt"),
        ("./ref", "**/*.txt", "ref", "ref/a.txt"),
        ("ref/.", "**/*.txt", "ref", "ref/a.txt"),
        ("ref//", "**/*.txt", "ref", "ref/a.txt"),
        ("./ref", "**/*.txt", "ref", "./ref/a.txt"),
    ];
    for (dir_path, filter, producer_parent, producer_output) in cases {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("dir_spelling.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "dir-spelling"
version = "1.0.0"
[[rules]]
name = "prep"
output = ["{producer_output}"]
shell = "mkdir -p {producer_parent} && echo produced > {producer_output}"
[[rules]]
name = "opt"
optional = true
input = {{ path = "{dir_path}", pattern = "{filter}" }}
output = ["out/opt.txt"]
shell = "mkdir -p out && cat {producer_output} > out/opt.txt"
[[rules]]
name = "req"
input = ["out/opt.txt"]
output = ["out/final.txt"]
shell = "cat out/opt.txt > out/final.txt"
"#
            ),
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        assert!(
            w020_messages(&lint).is_empty(),
            "dir={dir_path} filter={filter}: lint: {lint}"
        );
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "dir={dir_path}: {validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "dir={dir_path}: {validate}"
        );
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            dry["runnable"],
            serde_json::json!(true),
            "dir={dir_path} filter={filter}: {dry}"
        );
        assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "dir={dir_path} filter={filter}:\n{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out/opt.txt")).unwrap(),
            "produced\n",
            "dir={dir_path}: optional rule must run"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out/final.txt")).unwrap(),
            "produced\n",
            "dir={dir_path}: required downstream must run"
        );
    }
}

#[test]
fn w020_missing_patterned_directory_uses_directory_wording() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ref")).unwrap();
    std::fs::write(dir.path().join("ref/a.txt"), "a").unwrap();
    let wf = dir.path().join("w020_dir.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "w020-dir"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "ref", pattern = "**/*.bam" }
output = ["out.txt"]
shell = "printf ok > out.txt"
"#,
    )
    .unwrap();
    let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
    let diagnostics = lint["diagnostics"].as_array().expect("diagnostics");
    let w020 = diagnostics
        .iter()
        .find(|d| d["code"] == "W020")
        .expect("W020 diagnostic");
    assert_eq!(
        w020["message"],
        serde_json::json!(
            "input directory 'ref' (pattern '**/*.bam') is missing or has no matching entry"
        ),
        "{w020}"
    );
    let suggestion = w020["suggestion"].as_str().expect("suggestion");
    assert!(
        suggestion.contains("matching entry") && !suggestion.contains("verify the file path"),
        "directory W020 suggestion must describe the matching-entry contract: {w020}"
    );
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!(["ref"]),
        "{validate}"
    );
    let (ok, dry, stderr) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(!ok, "{dry}\n{stderr}");
    assert_eq!(dry["missing_inputs"], serde_json::json!(["ref"]), "{dry}");
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(!executed.status.success());
}

#[cfg(unix)]
#[test]
fn unreadable_child_subtree_does_not_abort_recursive_glob_rules() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ref/locked")).unwrap();
    std::fs::write(dir.path().join("ref/a.txt"), "a").unwrap();
    std::fs::write(dir.path().join("ref/locked/x.txt"), "x").unwrap();
    std::fs::set_permissions(
        dir.path().join("ref/locked"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let wf = dir.path().join("unreadable_child.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "unreadable-child"
version = "1.0.0"
[[sample_groups]]
name = "cohort"
samples = ["S1"]
[[rules]]
name = "req"
input = ["ref/**/*.txt"]
output = ["out/req.txt"]
shell = "mkdir -p out && cat ref/a.txt > out/req.txt"
[[rules]]
name = "opt"
optional = true
input = ["ref/**/*.txt"]
output = ["out/opt.txt"]
shell = "mkdir -p out && cat ref/a.txt > out/opt.txt"
[[rules]]
name = "sample_qc"
input = { path = "ref", pattern = "**/*.txt" }
output = ["out/{sample}.qc.txt"]
shell = "mkdir -p out && cat ref/a.txt > out/{sample}.qc.txt"
"#,
    )
    .unwrap();
    let result = std::panic::catch_unwind(|| {
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        assert!(
            w020_messages(&lint).is_empty(),
            "unreadable child must not trigger W020: {lint}"
        );
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "{validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{validate}"
        );
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
        assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
        assert_eq!(dry["samples"]["total"], 1, "{dry}");
        assert_eq!(dry["samples"]["ready"], 1, "{dry}");
        let ready_dry = json_stdout(
            dir.path(),
            &[
                "dry-run",
                wf.to_str().unwrap(),
                "--samples",
                "ready",
                "--json",
            ],
        );
        assert_eq!(ready_dry["samples"]["ready"], 1, "{ready_dry}");
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "run must succeed despite unreadable child:\n{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(dir.path().join("out/req.txt").exists());
        assert!(dir.path().join("out/opt.txt").exists());
        assert!(dir.path().join("out/S1.qc.txt").exists());
    });
    let _ = std::fs::set_permissions(
        dir.path().join("ref/locked"),
        std::fs::Permissions::from_mode(0o755),
    );
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

// ─── Tenth-round review: empty inputs, escaped parents, unfiltered Dir, W020 plain dirs ──

#[test]
fn empty_config_inputs_create_no_edges_or_cycles() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("empty_config.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "empty-config"
version = "1.0.0"
[config]
extra = ""
[[rules]]
name = "producer"
output = ["a.txt"]
shell = "echo a > a.txt"
[[rules]]
name = "consumer"
input = ["{config.extra}"]
output = ["b.txt"]
shell = "echo b > b.txt"
[[rules]]
name = "downstream"
input = ["b.txt"]
output = ["c.txt"]
shell = "cp b.txt c.txt"
"#,
    )
    .unwrap();
    let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "{validate}"
    );
    assert_eq!(
        validate["optional_skipped"],
        serde_json::json!([]),
        "{validate}"
    );
    let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
    assert!(
        !dry["execution_order"].as_array().unwrap().is_empty(),
        "{dry}"
    );
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "empty config input must not create a cycle:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    assert!(dir.path().join("a.txt").exists());
    assert!(dir.path().join("b.txt").exists());
    assert!(dir.path().join("c.txt").exists());

    // Literal empty input behaves identically.
    let dir2 = tempfile::tempdir().unwrap();
    let wf2 = dir2.path().join("empty_literal.oxoflow");
    std::fs::write(
        &wf2,
        r#"
[workflow]
name = "empty-literal"
version = "1.0.0"
[[rules]]
name = "producer"
output = ["a.txt"]
shell = "echo a > a.txt"
[[rules]]
name = "consumer"
input = [""]
output = ["b.txt"]
shell = "echo b > b.txt"
[[rules]]
name = "downstream"
input = ["b.txt"]
output = ["c.txt"]
shell = "cp b.txt c.txt"
"#,
    )
    .unwrap();
    let dry2 = json_stdout(dir2.path(), &["dry-run", "--json", wf2.to_str().unwrap()]);
    assert_eq!(dry2["runnable"], serde_json::json!(true), "{dry2}");
    let executed2 = oxo_flow()
        .args(["run", wf2.to_str().unwrap(), "-j", "1"])
        .current_dir(dir2.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed2.status.success(),
        "literal empty input must not cycle:\n{}",
        String::from_utf8_lossy(&executed2.stderr)
    );
    assert!(dir2.path().join("b.txt").exists());
    assert!(dir2.path().join("c.txt").exists());

    // Empty input must not link to a skipped optional producer.
    let dir3 = tempfile::tempdir().unwrap();
    let wf3 = dir3.path().join("empty_skipped.oxoflow");
    std::fs::write(
        &wf3,
        r#"
[workflow]
name = "empty-skipped"
version = "1.0.0"
[config]
extra = ""
[[rules]]
name = "opt"
optional = true
input = ["missing.txt"]
output = ["a.txt"]
shell = "echo a > a.txt"
[[rules]]
name = "consumer"
input = ["{config.extra}"]
output = ["b.txt"]
shell = "echo b > b.txt"
"#,
    )
    .unwrap();
    let validate3 = json_stdout(dir3.path(), &["validate", "--json", wf3.to_str().unwrap()]);
    assert_eq!(
        validate3["missing_inputs"],
        serde_json::json!([]),
        "{validate3}"
    );
    assert_eq!(
        validate3["optional_skipped"],
        serde_json::json!([{"rule": "opt", "missing": ["missing.txt"]}]),
        "{validate3}"
    );
    let dry3 = json_stdout(dir3.path(), &["dry-run", "--json", wf3.to_str().unwrap()]);
    assert_eq!(dry3["runnable"], serde_json::json!(true), "{dry3}");
    assert_eq!(
        dry3["optional_skipped"], validate3["optional_skipped"],
        "{dry3}"
    );
    let executed3 = oxo_flow()
        .args(["run", wf3.to_str().unwrap(), "-j", "1"])
        .current_dir(dir3.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed3.status.success(),
        "consumer must not be blocked by skipped optional producer:\n{}",
        String::from_utf8_lossy(&executed3.stderr)
    );
    assert!(dir3.path().join("b.txt").exists());
    assert!(!dir3.path().join("a.txt").exists());

    // A literal empty declared Dir path is rejected explicitly.
    let dir4 = tempfile::tempdir().unwrap();
    let wf4 = dir4.path().join("empty_dir.oxoflow");
    std::fs::write(
        &wf4,
        r#"
[workflow]
name = "empty-dir"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "", pattern = "**/*.txt" }
output = ["out.txt"]
shell = "echo out > out.txt"
"#,
    )
    .unwrap();
    let validated4 = oxo_flow()
        .args(["validate", wf4.to_str().unwrap()])
        .current_dir(dir4.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        !validated4.status.success(),
        "literal empty Dir path must fail validation"
    );
    let stderr4 = String::from_utf8_lossy(&validated4.stderr);
    assert!(
        stderr4.contains("directory input path cannot be empty"),
        "{stderr4}"
    );

    // A config-expanded empty Dir path contributes no input/edges either.
    let dir5 = tempfile::tempdir().unwrap();
    let wf5 = dir5.path().join("empty_dir_config.oxoflow");
    std::fs::write(
        &wf5,
        r#"
[workflow]
name = "empty-dir-config"
version = "1.0.0"
[config]
extra = ""
[[rules]]
name = "producer"
output = ["a.txt"]
shell = "echo a > a.txt"
[[rules]]
name = "dir_consumer"
input = { path = "{config.extra}", pattern = "**/*.txt" }
output = ["d.txt"]
shell = "echo d > d.txt"
"#,
    )
    .unwrap();
    let dry5 = json_stdout(dir5.path(), &["dry-run", "--json", wf5.to_str().unwrap()]);
    assert_eq!(dry5["runnable"], serde_json::json!(true), "{dry5}");
    let executed5 = oxo_flow()
        .args(["run", wf5.to_str().unwrap(), "-j", "1"])
        .current_dir(dir5.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed5.status.success(),
        "config-expanded empty Dir path must not cycle:\n{}",
        String::from_utf8_lossy(&executed5.stderr)
    );
    assert!(dir5.path().join("d.txt").exists());
}

#[test]
fn escaped_parent_glob_patterns_do_not_match_parent_files() {
    for pattern in [
        "[.][.]/**/*.txt",
        "[.]./**/*.txt",
        ".[.]/**/*.txt",
        "ref/[.][.]/**/*.txt",
    ] {
        let outer = tempfile::tempdir().unwrap();
        let base = outer.path().join("base");
        std::fs::create_dir_all(base.join("ref")).unwrap();
        std::fs::write(base.join("ref/inside.txt"), "inside").unwrap();
        std::fs::write(outer.path().join("outside.txt"), "outside").unwrap();
        let wf = base.join("escaped_parent.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "escaped-parent"
version = "1.0.0"
[[rules]]
name = "opt"
optional = true
input = ["{pattern}"]
output = ["out.txt"]
shell = "echo ran > out.txt"
"#
            ),
        )
        .unwrap();
        let validate = json_stdout(&base, &["validate", "--json", wf.to_str().unwrap()]);
        let expected = serde_json::json!([{"rule": "opt", "missing": [pattern]}]);
        assert_eq!(
            validate["optional_skipped"], expected,
            "pattern={pattern}: {validate}"
        );
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "pattern={pattern}: {validate}"
        );
        let dry = json_stdout(&base, &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
        assert_eq!(
            dry["optional_skipped"], expected,
            "pattern={pattern}: {dry}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(&base)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "pattern={pattern}: {}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(
            !base.join("out.txt").exists(),
            "pattern={pattern}: escaped parent must not satisfy the optional input"
        );
    }
}

#[cfg(unix)]
#[test]
fn unfiltered_dir_inputs_track_readable_files_with_unreadable_child() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ref/locked")).unwrap();
    std::fs::write(dir.path().join("ref/a.txt"), "one\n").unwrap();
    std::fs::write(dir.path().join("ref/locked/x.txt"), "locked\n").unwrap();
    std::fs::set_permissions(
        dir.path().join("ref/locked"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let wf = dir.path().join("unfiltered_dir.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "unfiltered-dir"
version = "1.0.0"
[[rules]]
name = "req_dir"
input = { path = "ref" }
output = ["out/req.txt"]
shell = "mkdir -p out && cat ref/a.txt > out/req.txt"
[[rules]]
name = "opt_dir"
optional = true
input = { path = "ref" }
output = ["out/opt.txt"]
shell = "mkdir -p out && cat ref/a.txt > out/opt.txt"
"#,
    )
    .unwrap();
    let result = std::panic::catch_unwind(|| {
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        assert!(w020_messages(&lint).is_empty(), "lint: {lint}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "{validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{validate}"
        );
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
        assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "unfiltered Dir run must survive unreadable child:\n{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        for out in ["out/req.txt", "out/opt.txt"] {
            assert_eq!(
                std::fs::read_to_string(dir.path().join(out)).unwrap(),
                "one\n",
                "{out}"
            );
        }
        let checkpoint: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
        )
        .unwrap();
        for rule in ["req_dir", "opt_dir"] {
            let paths: Vec<&str> = checkpoint["input_manifests"][rule]
                .as_array()
                .unwrap_or_else(|| panic!("missing input manifest for {rule}: {checkpoint}"))
                .iter()
                .filter_map(|entry| entry["path"].as_str())
                .collect();
            assert_eq!(
                paths,
                vec!["ref/a.txt"],
                "rule {rule} must track the readable file: {checkpoint}"
            );
        }
        std::fs::write(dir.path().join("ref/a.txt"), "two\n").unwrap();
        let rerun = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            rerun.status.success(),
            "rerun failed:\n{}",
            String::from_utf8_lossy(&rerun.stderr)
        );
        let stderr = String::from_utf8_lossy(&rerun.stderr);
        assert!(
            stderr.contains("input changes invalidated"),
            "readable file edits must invalidate: {stderr}"
        );
        for out in ["out/req.txt", "out/opt.txt"] {
            assert_eq!(
                std::fs::read_to_string(dir.path().join(out)).unwrap(),
                "two\n",
                "{out}"
            );
        }
    });
    let _ = std::fs::set_permissions(
        dir.path().join("ref/locked"),
        std::fs::Permissions::from_mode(0o755),
    );
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

#[test]
fn w020_plain_directory_inputs_use_directory_wording() {
    for (input, expected_message, expected_suggestion_part) in [
        (
            "plain_missing_dir/",
            "input directory 'plain_missing_dir/' does not exist",
            "directory path",
        ),
        (
            "missing_dir",
            "input directory 'missing_dir' does not exist",
            "directory path",
        ),
        (
            "missing_file.txt",
            "input file 'missing_file.txt' does not exist",
            "file path",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("w020_plain.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "w020-plain"
version = "1.0.0"
[[rules]]
name = "u"
input = ["{input}"]
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
            ),
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        let diagnostics = lint["diagnostics"].as_array().expect("diagnostics");
        let w020 = diagnostics
            .iter()
            .find(|d| d["code"] == "W020")
            .unwrap_or_else(|| panic!("missing W020 for {input}: {lint}"));
        assert_eq!(
            w020["message"],
            serde_json::json!(expected_message),
            "input={input}: {w020}"
        );
        let suggestion = w020["suggestion"].as_str().expect("suggestion");
        assert!(
            suggestion.contains(expected_suggestion_part),
            "input={input}: {w020}"
        );
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([input]),
            "input={input}: {validate}"
        );
    }
}

// ─── Eleventh-round review: unreadable Dir root, protected containment, warning dedupe, edge spelling ──

#[cfg(unix)]
#[test]
fn unreadable_unfiltered_dir_root_is_missing_across_surfaces() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ref")).unwrap();
    std::fs::write(dir.path().join("ref/a.txt"), "a").unwrap();
    std::fs::set_permissions(
        dir.path().join("ref"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let required = dir.path().join("required_root.oxoflow");
    std::fs::write(
        &required,
        r#"
[workflow]
name = "required-root"
version = "1.0.0"
[[rules]]
name = "req"
input = { path = "ref" }
output = ["out.txt"]
shell = "printf ran > out.txt"
"#,
    )
    .unwrap();
    let optional = dir.path().join("optional_root.oxoflow");
    std::fs::write(
        &optional,
        r#"
[workflow]
name = "optional-root"
version = "1.0.0"
[[rules]]
name = "opt"
optional = true
input = { path = "ref" }
output = ["opt.txt"]
shell = "printf ran > opt.txt"
"#,
    )
    .unwrap();
    let result = std::panic::catch_unwind(|| {
        let lint = json_stdout(dir.path(), &["lint", "--json", required.to_str().unwrap()]);
        assert!(
            w020_messages(&lint)
                .iter()
                .any(|message| message.contains("input directory 'ref'")),
            "unreadable Dir root must warn as a missing directory: {lint}"
        );
        let validate = json_stdout(
            dir.path(),
            &["validate", "--json", required.to_str().unwrap()],
        );
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!(["ref"]),
            "required unreadable root must be missing in validate: {validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{validate}"
        );
        let (ok, dry, stderr) = json_any(
            dir.path(),
            &["dry-run", "--json", required.to_str().unwrap()],
        );
        assert!(
            !ok,
            "required unreadable root must refuse dry-run: {dry}\n{stderr}"
        );
        assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
        assert_eq!(dry["missing_inputs"], serde_json::json!(["ref"]), "{dry}");
        let executed = oxo_flow()
            .args(["run", required.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            !executed.status.success(),
            "required unreadable root must fail run like dry-run"
        );
        assert!(!dir.path().join("out.txt").exists());

        let expected_optional = serde_json::json!([{"rule": "opt", "missing": ["ref"]}]);
        let validate_opt = json_stdout(
            dir.path(),
            &["validate", "--json", optional.to_str().unwrap()],
        );
        assert_eq!(
            validate_opt["optional_skipped"], expected_optional,
            "optional unreadable root must classify as skipped: {validate_opt}"
        );
        assert_eq!(
            validate_opt["missing_inputs"],
            serde_json::json!([]),
            "{validate_opt}"
        );
        let dry_opt = json_stdout(
            dir.path(),
            &["dry-run", "--json", optional.to_str().unwrap()],
        );
        assert_eq!(dry_opt["runnable"], serde_json::json!(true), "{dry_opt}");
        assert_eq!(dry_opt["optional_skipped"], expected_optional, "{dry_opt}");
        let executed_opt = oxo_flow()
            .args(["run", optional.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed_opt.status.success(),
            "optional skipped root must not fail run:\n{}",
            String::from_utf8_lossy(&executed_opt.stderr)
        );
        assert!(
            !dir.path().join("opt.txt").exists(),
            "optional unreadable root must be skipped, not executed with an empty manifest"
        );
    });
    let _ = std::fs::set_permissions(
        dir.path().join("ref"),
        std::fs::Permissions::from_mode(0o755),
    );
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

#[test]
fn protected_glob_parent_claims_do_not_satisfy_optional_dir_inputs() {
    let cases = [
        ("ref-relative", "ref/../*.txt", "ref", "**/*.txt", true),
        ("ref-escaped", "ref/[.][.]/*.txt", "ref", "**/*.txt", true),
        ("root-parent", "[.][.]/*.txt", ".", "**/*.txt", false),
    ];
    for (label, pattern, dir_path, filter, create_outside) in cases {
        let dir = tempfile::tempdir().unwrap();
        if dir_path != "." {
            std::fs::create_dir_all(dir.path().join(dir_path)).unwrap();
        }
        if create_outside {
            std::fs::write(dir.path().join("outside.txt"), "outside").unwrap();
        }
        let wf = dir.path().join("protected_containment.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "protected-containment"
version = "1.0.0"
[[rules]]
name = "prep"
output = ["producer.dat"]
protected_output = ["{pattern}"]
shell = "echo p > producer.dat"
[[rules]]
name = "consume"
optional = true
input = {{ path = "{dir_path}", pattern = "{filter}" }}
output = ["out.txt"]
shell = "echo c > out.txt"
"#
            ),
        )
        .unwrap();
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        let expected = serde_json::json!([{"rule": "consume", "missing": [dir_path]}]);
        assert_eq!(
            validate["optional_skipped"], expected,
            "{label}: {validate}"
        );
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["runnable"], serde_json::json!(true), "{label}: {dry}");
        assert_eq!(dry["optional_skipped"], expected, "{label}: {dry}");
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "{label}:\n{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(
            !dir.path().join("out.txt").exists(),
            "{label}: parent-escape protected claim must not satisfy consume"
        );
    }

    // Absolute directory base with parent-escape protected pattern.
    let dir = tempfile::tempdir().unwrap();
    let abs_ref = dir.path().join("absref");
    std::fs::create_dir_all(&abs_ref).unwrap();
    std::fs::write(dir.path().join("outside.txt"), "outside").unwrap();
    let pattern = format!("{}/../*.txt", abs_ref.display());
    let wf = dir.path().join("protected_abs_containment.oxoflow");
    std::fs::write(
        &wf,
        format!(
            r#"
[workflow]
name = "protected-abs-containment"
version = "1.0.0"
[[rules]]
name = "prep"
output = ["producer.dat"]
protected_output = ["{pattern}"]
shell = "echo p > producer.dat"
[[rules]]
name = "consume"
optional = true
input = {{ path = "{abs_ref}", pattern = "**/*.txt" }}
output = ["out.txt"]
shell = "echo c > out.txt"
"#,
            abs_ref = abs_ref.display()
        ),
    )
    .unwrap();
    let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    let expected =
        serde_json::json!([{"rule": "consume", "missing": [abs_ref.display().to_string()]}]);
    assert_eq!(dry["optional_skipped"], expected, "{dry}");
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    assert!(!dir.path().join("out.txt").exists());
}

#[cfg(unix)]
#[test]
fn unreadable_directory_warnings_are_not_duplicated_per_command() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ref/locked")).unwrap();
    std::fs::write(dir.path().join("ref/a.txt"), "a").unwrap();
    std::fs::write(dir.path().join("ref/locked/x.txt"), "x").unwrap();
    std::fs::set_permissions(
        dir.path().join("ref/locked"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    let wf = dir.path().join("warn_once.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "warn-once"
version = "1.0.0"
[[rules]]
name = "u"
input = ["ref/**/*.txt"]
output = ["out.txt"]
shell = "cat ref/a.txt > out.txt"
"#,
    )
    .unwrap();
    let result = std::panic::catch_unwind(|| {
        for args in [
            vec!["dry-run", wf.to_str().unwrap()],
            vec!["run", wf.to_str().unwrap(), "-j", "1"],
        ] {
            let output = oxo_flow()
                .args(&args)
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            let lines: Vec<&str> = stderr
                .lines()
                .filter(|line| line.contains("unreadable"))
                .collect();
            let unique: std::collections::HashSet<&str> = lines.iter().copied().collect();
            assert_eq!(
                lines.len(),
                1,
                "args={args:?}: expected one deduplicated unreadable warning:\n{stderr}"
            );
            assert_eq!(
                lines.len(),
                unique.len(),
                "args={args:?}: duplicate unreadable warnings:\n{stderr}"
            );
        }
    });
    let _ = std::fs::set_permissions(
        dir.path().join("ref/locked"),
        std::fs::Permissions::from_mode(0o755),
    );
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

#[test]
fn human_dry_run_hides_ignored_empty_inputs() {
    for optional_line in ["", "optional = true", "optional = \"any\""] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("empty_display.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "empty-display"
version = "1.0.0"
[[rules]]
name = "u"
{optional_line}
input = [""]
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
            ),
        )
        .unwrap();
        let human = oxo_flow()
            .args(["dry-run", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            human.status.success(),
            "optional={optional_line:?}:\n{}",
            String::from_utf8_lossy(&human.stderr)
        );
        let stderr = String::from_utf8_lossy(&human.stderr);
        assert!(
            !stderr.contains("input ✗:"),
            "optional={optional_line:?}: empty input must not render as failed:\n{stderr}"
        );
    }
}

#[test]
fn w020_trailing_dot_and_unknown_extension_classify_as_directories() {
    for (input, expected_message) in [
        (
            "missing_file.txt/.",
            "input directory 'missing_file.txt/.' does not exist",
        ),
        (
            "missing.custom",
            "input directory 'missing.custom' does not exist",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("w020_edges.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "w020-edges"
version = "1.0.0"
[[rules]]
name = "u"
input = ["{input}"]
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
            ),
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        let diagnostics = lint["diagnostics"].as_array().expect("diagnostics");
        let w020 = diagnostics
            .iter()
            .find(|d| d["code"] == "W020")
            .unwrap_or_else(|| panic!("missing W020 for {input}: {lint}"));
        assert_eq!(
            w020["message"],
            serde_json::json!(expected_message),
            "input={input}: {w020}"
        );
        let suggestion = w020["suggestion"].as_str().expect("suggestion");
        assert!(
            suggestion.contains("directory path"),
            "input={input}: {w020}"
        );
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([input]),
            "input={input}: {validate}"
        );
    }
}

// ─── Twelfth-round review: matched child roots, symlink branches, protected [.], warnings, mode 400 ──

#[cfg(unix)]
#[test]
fn nonrecursive_matched_unreadable_child_dirs_track_readable_matches() {
    use std::os::unix::fs::PermissionsExt;
    let input_exprs = [
        ("dir-slash", "{ path = \"ref\", pattern = \"*/\" }"),
        ("dir-star", "{ path = \"ref\", pattern = \"*\" }"),
        ("plain", "[\"ref/*\"]"),
    ];
    for (label, input_expr) in input_exprs {
        for (sort_tag, locked, readable) in [
            ("locked-first", "a_locked", "z_ok"),
            ("readable-first", "a_ok", "z_locked"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join(format!("ref/{locked}"))).unwrap();
            std::fs::create_dir_all(dir.path().join(format!("ref/{readable}"))).unwrap();
            std::fs::write(dir.path().join(format!("ref/{locked}/x.txt")), "locked").unwrap();
            std::fs::write(dir.path().join(format!("ref/{readable}/a.txt")), "readable").unwrap();
            std::fs::set_permissions(
                dir.path().join(format!("ref/{locked}")),
                std::fs::Permissions::from_mode(0o000),
            )
            .unwrap();
            let wf = dir.path().join("matched_child.oxoflow");
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "matched-child"
version = "1.0.0"
[[rules]]
name = "req"
input = {input_expr}
output = ["req.txt"]
shell = "printf req > req.txt"
[[rules]]
name = "opt"
optional = true
input = {input_expr}
output = ["opt.txt"]
shell = "printf opt > opt.txt"
"#
                ),
            )
            .unwrap();
            let expected = format!("ref/{readable}/a.txt");
            let expected_manifest = expected.clone();
            let result = std::panic::catch_unwind(|| {
                let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
                assert!(
                    w020_messages(&lint).is_empty(),
                    "{label}/{sort_tag}: lint: {lint}"
                );
                let validate =
                    json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "{label}/{sort_tag}: {validate}"
                );
                assert_eq!(
                    validate["optional_skipped"],
                    serde_json::json!([]),
                    "{label}/{sort_tag}: {validate}"
                );
                let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    dry["runnable"],
                    serde_json::json!(true),
                    "{label}/{sort_tag}: {dry}"
                );
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "{label}/{sort_tag}:\n{}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(dir.path().join("req.txt").exists());
                assert!(dir.path().join("opt.txt").exists());
                let stderr = String::from_utf8_lossy(&executed.stderr);
                let warnings: Vec<&str> = stderr
                    .lines()
                    .filter(|line| line.contains("skipping unreadable input subdirectory"))
                    .collect();
                let unique: std::collections::HashSet<&str> = warnings.iter().copied().collect();
                assert_eq!(
                    warnings.len(),
                    unique.len(),
                    "{label}/{sort_tag}: duplicate warnings:\n{stderr}"
                );
                assert_eq!(
                    warnings.len(),
                    1,
                    "{label}/{sort_tag}: warning count: {warnings:?}\n{stderr}"
                );
                let checkpoint: serde_json::Value = serde_json::from_slice(
                    &std::fs::read(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
                )
                .unwrap();
                for rule in ["req", "opt"] {
                    let paths: Vec<&str> = checkpoint["input_manifests"][rule]
                        .as_array()
                        .unwrap_or_else(|| {
                            panic!("{label}/{sort_tag}: missing manifest {rule}: {checkpoint}")
                        })
                        .iter()
                        .filter_map(|entry| entry["path"].as_str())
                        .collect();
                    assert_eq!(
                        paths,
                        vec![expected_manifest.as_str()],
                        "{label}/{sort_tag}: rule {rule} manifest"
                    );
                }
            });
            let _ = std::fs::set_permissions(
                dir.path().join(format!("ref/{locked}")),
                std::fs::Permissions::from_mode(0o755),
            );
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn directory_presence_matches_snapshot_symlink_branches() {
    use std::os::unix::fs::PermissionsExt;
    let input_exprs = [("plain", "[\"ref\"]"), ("dir", "{ path = \"ref\" }")];
    for mode in [0o000, 0o755] {
        for (label, input_expr) in input_exprs {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("real")).unwrap();
            std::fs::write(dir.path().join("real/a.txt"), "a").unwrap();
            std::fs::set_permissions(
                dir.path().join("real"),
                std::fs::Permissions::from_mode(mode),
            )
            .unwrap();
            std::os::unix::fs::symlink("real", dir.path().join("ref")).unwrap();
            let wf = dir.path().join("symlink_branch.oxoflow");
            std::fs::write(
                &wf,
                format!(
                    r#"
[workflow]
name = "symlink-branch"
version = "1.0.0"
[[rules]]
name = "req"
input = {input_expr}
output = ["req.txt"]
shell = "printf req > req.txt"
[[rules]]
name = "opt"
optional = true
input = {input_expr}
output = ["opt.txt"]
shell = "printf opt > opt.txt"
"#
                ),
            )
            .unwrap();
            let result = std::panic::catch_unwind(|| {
                let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
                assert!(
                    w020_messages(&lint).is_empty(),
                    "mode={mode:o} {label}: lint: {lint}"
                );
                let validate =
                    json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    validate["missing_inputs"],
                    serde_json::json!([]),
                    "mode={mode:o} {label}: {validate}"
                );
                assert_eq!(
                    validate["optional_skipped"],
                    serde_json::json!([]),
                    "mode={mode:o} {label}: {validate}"
                );
                let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
                assert_eq!(
                    dry["runnable"],
                    serde_json::json!(true),
                    "mode={mode:o} {label}: {dry}"
                );
                assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
                assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
                let executed = oxo_flow()
                    .args(["run", wf.to_str().unwrap(), "-j", "1"])
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(
                    executed.status.success(),
                    "mode={mode:o} {label}:\n{}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert!(dir.path().join("req.txt").exists());
                assert!(dir.path().join("opt.txt").exists());
                let checkpoint: serde_json::Value = serde_json::from_slice(
                    &std::fs::read(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
                )
                .unwrap();
                for rule in ["req", "opt"] {
                    let paths: Vec<&str> = checkpoint["input_manifests"][rule]
                        .as_array()
                        .unwrap_or_else(|| {
                            panic!("mode={mode:o} {label}: manifest {rule}: {checkpoint}")
                        })
                        .iter()
                        .filter_map(|entry| entry["path"].as_str())
                        .collect();
                    assert_eq!(paths, vec!["ref"], "mode={mode:o} {label}: {rule}");
                }
            });
            let _ = std::fs::set_permissions(
                dir.path().join("real"),
                std::fs::Permissions::from_mode(0o755),
            );
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
        }
    }
}

#[test]
fn declared_dir_on_file_and_plain_files_match_run_snapshot_branches() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file.txt"), "file").unwrap();
    let required = dir.path().join("dir_file_required.oxoflow");
    std::fs::write(
        &required,
        r#"
[workflow]
name = "dir-file-required"
version = "1.0.0"
[[rules]]
name = "req"
input = { path = "file.txt" }
output = ["out.txt"]
shell = "printf ran > out.txt"
"#,
    )
    .unwrap();
    let optional = dir.path().join("dir_file_optional.oxoflow");
    std::fs::write(
        &optional,
        r#"
[workflow]
name = "dir-file-optional"
version = "1.0.0"
[[rules]]
name = "opt"
optional = true
input = { path = "file.txt" }
output = ["opt.txt"]
shell = "printf ran > opt.txt"
"#,
    )
    .unwrap();
    let lint = json_stdout(dir.path(), &["lint", "--json", required.to_str().unwrap()]);
    assert!(
        w020_messages(&lint)
            .iter()
            .any(|message| message.contains("input directory 'file.txt'")),
        "Dir-on-file W020 must use directory wording: {lint}"
    );
    let validate = json_stdout(
        dir.path(),
        &["validate", "--json", required.to_str().unwrap()],
    );
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!(["file.txt"]),
        "{validate}"
    );
    let (ok, dry, stderr) = json_any(
        dir.path(),
        &["dry-run", "--json", required.to_str().unwrap()],
    );
    assert!(
        !ok,
        "Dir-on-file required must refuse dry-run: {dry}\n{stderr}"
    );
    assert_eq!(
        dry["missing_inputs"],
        serde_json::json!(["file.txt"]),
        "{dry}"
    );
    let executed = oxo_flow()
        .args(["run", required.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        !executed.status.success(),
        "Dir-on-file required must fail run"
    );

    let expected_skip = serde_json::json!([{"rule": "opt", "missing": ["file.txt"]}]);
    let validate_opt = json_stdout(
        dir.path(),
        &["validate", "--json", optional.to_str().unwrap()],
    );
    assert_eq!(
        validate_opt["optional_skipped"], expected_skip,
        "{validate_opt}"
    );
    let dry_opt = json_stdout(
        dir.path(),
        &["dry-run", "--json", optional.to_str().unwrap()],
    );
    assert_eq!(dry_opt["runnable"], serde_json::json!(true), "{dry_opt}");
    assert_eq!(dry_opt["optional_skipped"], expected_skip, "{dry_opt}");
    let executed_opt = oxo_flow()
        .args(["run", optional.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(executed_opt.status.success());
    assert!(!dir.path().join("opt.txt").exists());

    for file in ["data.txt", "plainfile"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(file), "data").unwrap();
        let wf = dir.path().join("plain_file.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "plain-file"
version = "1.0.0"
[[rules]]
name = "req"
input = ["{file}"]
output = ["req.txt"]
shell = "printf req > req.txt"
[[rules]]
name = "opt"
optional = true
input = ["{file}"]
output = ["opt.txt"]
shell = "printf opt > opt.txt"
"#
            ),
        )
        .unwrap();
        let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
        assert!(w020_messages(&lint).is_empty(), "file={file}: {lint}");
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "file={file}: {validate}"
        );
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "file={file}: {validate}"
        );
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            dry["runnable"],
            serde_json::json!(true),
            "file={file}: {dry}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "file={file}:\n{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(dir.path().join("req.txt").exists(), "file={file}");
        assert!(dir.path().join("opt.txt").exists(), "file={file}");
        let checkpoint: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
        )
        .unwrap();
        for rule in ["req", "opt"] {
            let paths: Vec<&str> = checkpoint["input_manifests"][rule]
                .as_array()
                .unwrap_or_else(|| panic!("file={file}: manifest {rule}: {checkpoint}"))
                .iter()
                .filter_map(|entry| entry["path"].as_str())
                .collect();
            assert_eq!(paths, vec![file], "file={file}: {rule}");
        }
    }
}

#[test]
fn protected_root_dot_components_match_period_slash_spellings() {
    for (label, pattern, dir_path) in [
        ("root-slash-dot", "./*.txt", "."),
        ("root-escaped-dot", "[.]/*.txt", "."),
        ("ref-slash-dot", "ref/./*.txt", "ref"),
        ("ref-escaped-dot", "ref/[.]/*.txt", "ref"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        if dir_path != "." {
            std::fs::create_dir_all(dir.path().join(dir_path)).unwrap();
        }
        let wf = dir.path().join("protected_dot.oxoflow");
        std::fs::write(
            &wf,
            format!(
                r#"
[workflow]
name = "protected-dot"
version = "1.0.0"
[[rules]]
name = "prep"
output = ["producer.dat"]
protected_output = ["{pattern}"]
shell = "printf p > producer.dat"
[[rules]]
name = "consume"
optional = true
input = {{ path = "{dir_path}", pattern = "**/*.txt" }}
output = ["out.txt"]
shell = "printf c > out.txt"
"#
            ),
        )
        .unwrap();
        let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
        assert_eq!(
            validate["optional_skipped"],
            serde_json::json!([]),
            "{label}: {validate}"
        );
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "{validate}"
        );
        let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert_eq!(dry["runnable"], serde_json::json!(true), "{label}: {dry}");
        assert_eq!(
            dry["optional_skipped"],
            serde_json::json!([]),
            "{label}: {dry}"
        );
        let executed = oxo_flow()
            .args(["run", wf.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "{label}:\n{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(
            !dir.path().join("out.txt").exists(),
            "{label}: no real .txt entry, optimistic protected claim only"
        );
    }
}

#[test]
fn optional_snapshot_absent_warning_is_deduplicated() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("present.txt"), "present").unwrap();
    let wf = dir.path().join("optional_warning.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "optional-warning"
version = "1.0.0"
[[rules]]
name = "u"
optional = "any"
input = ["missing.txt", "present.txt"]
output = ["out.txt"]
shell = "cp present.txt out.txt"
"#,
    )
    .unwrap();
    let executed = oxo_flow()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    assert!(dir.path().join("out.txt").exists());
    let stderr = String::from_utf8_lossy(&executed.stderr);
    let warnings: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("optional input absent at snapshot time"))
        .collect();
    assert_eq!(
        warnings.len(),
        1,
        "optional snapshot warning must appear once:\n{stderr}"
    );
    let checkpoint: serde_json::Value = serde_json::from_slice(
        &std::fs::read(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    let paths: Vec<&str> = checkpoint["input_manifests"]["u"]
        .as_array()
        .unwrap_or_else(|| panic!("missing manifest: {checkpoint}"))
        .iter()
        .filter_map(|entry| entry["path"].as_str())
        .collect();
    assert_eq!(paths, vec!["present.txt"], "{checkpoint}");
}

#[cfg(unix)]
#[test]
fn mode_400_listable_directory_warns_and_keeps_filtered_missing() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ref")).unwrap();
    std::fs::write(dir.path().join("ref/a.txt"), "a").unwrap();
    std::fs::set_permissions(
        dir.path().join("ref"),
        std::fs::Permissions::from_mode(0o400),
    )
    .unwrap();
    let unfiltered = dir.path().join("mode400_unfiltered.oxoflow");
    std::fs::write(
        &unfiltered,
        r#"
[workflow]
name = "mode400-unfiltered"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "ref" }
output = ["out.txt"]
shell = "printf ran > out.txt"
"#,
    )
    .unwrap();
    let filtered = dir.path().join("mode400_filtered.oxoflow");
    std::fs::write(
        &filtered,
        r#"
[workflow]
name = "mode400-filtered"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "ref", pattern = "**/*.txt" }
output = ["out.txt"]
shell = "printf ran > out.txt"
"#,
    )
    .unwrap();
    let result = std::panic::catch_unwind(|| {
        let lint = json_stdout(
            dir.path(),
            &["lint", "--json", unfiltered.to_str().unwrap()],
        );
        assert!(w020_messages(&lint).is_empty(), "unfiltered lint: {lint}");
        let validate = json_stdout(
            dir.path(),
            &["validate", "--json", unfiltered.to_str().unwrap()],
        );
        assert_eq!(
            validate["missing_inputs"],
            serde_json::json!([]),
            "listable root stays present: {validate}"
        );
        let executed = oxo_flow()
            .args(["run", unfiltered.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "mode 400 unfiltered run must succeed with skipped children:\n{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert!(dir.path().join("out.txt").exists());
        let stderr = String::from_utf8_lossy(&executed.stderr);
        let warnings: Vec<&str> = stderr
            .lines()
            .filter(|line| line.contains("unstat-able input entry"))
            .collect();
        assert_eq!(
            warnings.len(),
            1,
            "stat-inaccessible child must warn once:\n{stderr}"
        );
        let checkpoint: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            checkpoint["input_manifests"]["u"],
            serde_json::json!([]),
            "listable mode 400 root records an empty manifest: {checkpoint}"
        );

        let validate_filtered = json_stdout(
            dir.path(),
            &["validate", "--json", filtered.to_str().unwrap()],
        );
        assert_eq!(
            validate_filtered["missing_inputs"],
            serde_json::json!(["ref"]),
            "filtered mode 400 root has no stat-able matching entry: {validate_filtered}"
        );
        let (ok, dry, stderr) = json_any(
            dir.path(),
            &["dry-run", "--json", filtered.to_str().unwrap()],
        );
        assert!(
            !ok,
            "filtered mode 400 dry-run must refuse: {dry}\n{stderr}"
        );
        assert_eq!(dry["missing_inputs"], serde_json::json!(["ref"]), "{dry}");
        let executed_filtered = oxo_flow()
            .args(["run", filtered.to_str().unwrap(), "-j", "1"])
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(!executed_filtered.status.success());
    });
    let _ = std::fs::set_permissions(
        dir.path().join("ref"),
        std::fs::Permissions::from_mode(0o755),
    );
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

// ─── Thirteenth-round review: warning absolute keys and directory wording ──

#[cfg(unix)]
#[test]
fn validate_absolute_workflow_dedupes_mode_400_warnings() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ref/ok")).unwrap();
    std::fs::create_dir_all(dir.path().join("ref/sub")).unwrap();
    std::fs::write(dir.path().join("ref/ok/a.txt"), "a").unwrap();
    std::fs::write(dir.path().join("ref/sub/b.txt"), "b").unwrap();
    std::fs::set_permissions(
        dir.path().join("ref"),
        std::fs::Permissions::from_mode(0o400),
    )
    .unwrap();
    let wf = dir.path().join("mode400_validate.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "mode400-validate"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "ref", pattern = "*" }
output = ["out.txt"]
shell = "printf ok > out.txt"
"#,
    )
    .unwrap();
    let output = oxo_flow()
        .args(["validate", "--json", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let _ = std::fs::set_permissions(
        dir.path().join("ref"),
        std::fs::Permissions::from_mode(0o755),
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let warnings: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("skipping unstat-able glob entry"))
        .collect();
    let unique: std::collections::HashSet<&str> = warnings.iter().copied().collect();
    assert_eq!(
        warnings.len(),
        2,
        "absolute validate must warn once per stat-inaccessible path:\n{stderr}"
    );
    assert_eq!(
        warnings.len(),
        unique.len(),
        "warnings must be deduplicated across relative/absolute passes:\n{stderr}"
    );
    assert!(
        warnings.iter().any(|line| line.contains("ref/ok"))
            && warnings.iter().any(|line| line.contains("ref/sub")),
        "both children should be named once:\n{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn run_and_dry_run_use_directory_wording_for_unfiltered_and_file_dir() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ref")).unwrap();
    std::fs::write(dir.path().join("ref/a.txt"), "a").unwrap();
    std::fs::set_permissions(
        dir.path().join("ref"),
        std::fs::Permissions::from_mode(0o000),
    )
    .unwrap();
    std::fs::write(dir.path().join("file.txt"), "file").unwrap();
    let unreadable_wf = dir.path().join("unreadable_dir_word.oxoflow");
    std::fs::write(
        &unreadable_wf,
        r#"
[workflow]
name = "unreadable-dir-word"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "ref" }
output = ["out.txt"]
shell = "printf ok > out.txt"
"#,
    )
    .unwrap();
    let file_wf = dir.path().join("file_dir_word.oxoflow");
    std::fs::write(
        &file_wf,
        r#"
[workflow]
name = "file-dir-word"
version = "1.0.0"
[[rules]]
name = "u"
input = { path = "file.txt" }
output = ["out.txt"]
shell = "printf ok > out.txt"
"#,
    )
    .unwrap();
    let result = std::panic::catch_unwind(|| {
        for (wf, path, expected) in [
            (
                &unreadable_wf,
                "ref",
                "rule 'u': input directory 'ref' does not exist and no rule produces it",
            ),
            (
                &file_wf,
                "file.txt",
                "rule 'u': input directory 'file.txt' does not exist and no rule produces it",
            ),
        ] {
            for args in [
                vec!["dry-run", wf.to_str().unwrap()],
                vec!["run", wf.to_str().unwrap(), "-j", "1"],
            ] {
                let output = oxo_flow()
                    .args(&args)
                    .current_dir(dir.path())
                    .env("NO_COLOR", "1")
                    .output()
                    .unwrap();
                assert!(!output.status.success(), "args={args:?}");
                let stderr = String::from_utf8_lossy(&output.stderr);
                assert!(
                    stderr.contains(expected),
                    "path={path} args={args:?}: missing directory wording:\n{stderr}"
                );
            }
        }
    });
    let _ = std::fs::set_permissions(
        dir.path().join("ref"),
        std::fs::Permissions::from_mode(0o755),
    );
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

fn optional_skipped_by_rule(value: &serde_json::Value) -> Vec<serde_json::Value> {
    let mut items = value.as_array().cloned().unwrap_or_default();
    items.sort_by(|a, b| a["rule"].as_str().cmp(&b["rule"].as_str()));
    items
}

#[cfg(unix)]
#[test]
fn symlink_input_spellings_stay_distinct_across_rule_orders() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::os::unix::fs::symlink("real", dir.path().join("link")).unwrap();

    let forward: Vec<(&str, &str)> = vec![
        ("a_dir_bare", "input = { path = \"link\" }"),
        ("b_plain_slash", "input = [\"link/\"]"),
        ("c_double_slash", "input = [\"link//\"]"),
        ("d_dot_dir", "input = { path = \"link/.\" }"),
    ];
    let reverse: Vec<(&str, &str)> = forward.iter().rev().copied().collect();

    let result = std::panic::catch_unwind(|| {
        for (tag, rules, expected_missing, expected_w020) in [
            (
                "forward",
                &forward,
                serde_json::json!(["link/", "link//", "link/."]),
                vec![
                    "input directory 'link/' does not exist".to_string(),
                    "input directory 'link//' does not exist".to_string(),
                    "input directory 'link/.' does not exist".to_string(),
                ],
            ),
            (
                "reverse",
                &reverse,
                serde_json::json!(["link/.", "link//", "link/"]),
                vec![
                    "input directory 'link/.' does not exist".to_string(),
                    "input directory 'link//' does not exist".to_string(),
                    "input directory 'link/' does not exist".to_string(),
                ],
            ),
        ] {
            let mut workflow =
                String::from("[workflow]\nname = \"symlink-spelling\"\nversion = \"1.0.0\"\n\n");
            for (name, input_expr) in rules {
                workflow.push_str(&format!(
                    "[[rules]]\nname = \"{name}\"\n{input_expr}\n\
                     output = [\"out/{name}.txt\"]\n\
                     shell = \"mkdir -p out && printf ok > out/{name}.txt\"\n\n"
                ));
            }
            let wf = dir.path().join(format!("spelling_{tag}.oxoflow"));
            std::fs::write(&wf, workflow).unwrap();

            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            assert_eq!(
                validate["missing_inputs"], expected_missing,
                "{tag}: validate must not conflate link spellings: {validate}"
            );
            let lint = json_stdout(dir.path(), &["lint", "--json", wf.to_str().unwrap()]);
            assert_eq!(
                w020_messages(&lint),
                expected_w020,
                "{tag}: lint W020 must match rule order: {lint}"
            );
            let (ok, dry, stderr) =
                json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert!(!ok, "{tag}: dry-run must refuse missing sources:\n{stderr}");
            assert_eq!(
                dry["missing_inputs"],
                serde_json::json!(["link/", "link/.", "link//"]),
                "{tag}: dry-run missing list: {dry}"
            );
            let blocked: std::collections::BTreeSet<&str> = dry["blocked"]
                .as_array()
                .expect("blocked array")
                .iter()
                .filter_map(|entry| entry["rule"].as_str())
                .collect();
            assert_eq!(
                blocked,
                std::collections::BTreeSet::from(["b_plain_slash", "c_double_slash", "d_dot_dir"]),
                "{tag}: bare symlink input must not be blocked: {dry}"
            );
        }
    });
    let _ = std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755));
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

#[cfg(unix)]
#[test]
fn optional_symlink_spelling_skips_match_between_dry_run_and_run() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::os::unix::fs::symlink("real", dir.path().join("link")).unwrap();

    let forward: Vec<(&str, &str)> = vec![
        ("a_dir", "input = { path = \"link\", pattern = \"*.bam\" }"),
        ("b_slash", "input = [\"link/\"]"),
        ("c_double_slash", "input = [\"link//\"]"),
        ("d_dot_dir", "input = { path = \"link/.\" }"),
    ];
    let reverse: Vec<(&str, &str)> = forward.iter().rev().copied().collect();
    let expected = serde_json::json!([
        {"rule": "a_dir", "missing": ["link"]},
        {"rule": "b_slash", "missing": ["link/"]},
        {"rule": "c_double_slash", "missing": ["link//"]},
        {"rule": "d_dot_dir", "missing": ["link/."]}
    ]);

    let result = std::panic::catch_unwind(|| {
        for (tag, rules) in [("forward", &forward), ("reverse", &reverse)] {
            let mut workflow = String::from(
                "[workflow]\nname = \"symlink-spelling-optional\"\nversion = \"1.0.0\"\n\n",
            );
            for (name, input_expr) in rules {
                workflow.push_str(&format!(
                    "[[rules]]\nname = \"{name}\"\noptional = true\n{input_expr}\n\
                     output = [\"out/{name}.txt\"]\n\
                     shell = \"mkdir -p out && printf ok > out/{name}.txt\"\n\n"
                ));
            }
            let wf = dir.path().join(format!("optional_{tag}.oxoflow"));
            std::fs::write(&wf, workflow).unwrap();

            let dry = json_stdout(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
            assert_eq!(dry["runnable"], true, "{tag}: {dry}");
            assert_eq!(
                optional_skipped_by_rule(&dry["optional_skipped"]),
                optional_skipped_by_rule(&expected),
                "{tag}: dry-run skipped list must include every spelling: {dry}"
            );
            let validate = json_stdout(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
            assert_eq!(
                optional_skipped_by_rule(&validate["optional_skipped"]),
                optional_skipped_by_rule(&expected),
                "{tag}: validate skipped list must match dry-run: {validate}"
            );

            let out = oxo_flow()
                .args(["run", wf.to_str().unwrap(), "-j", "1"])
                .current_dir(dir.path())
                .env("NO_COLOR", "1")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{tag}: optional-only plan must succeed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            for (name, _) in rules {
                assert!(
                    !dir.path().join(format!("out/{name}.txt")).exists(),
                    "{tag}: optional rule {name} must be skipped by run"
                );
            }
            let _ = std::fs::remove_dir_all(dir.path().join(".oxo-flow"));
            let _ = std::fs::remove_dir_all(dir.path().join("out"));
        }
    });
    let _ = std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755));
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

/// Issue #1671: a `./`-prefixed workflow or `--workdir` spelling must not
/// change glob manifest keys and falsely invalidate a completed rule. The
/// checkpoint was written via `run ./sub/wf.oxoflow`; every spelling of the
/// workflow/workdir then previews the same up-to-date skip.
#[test]
fn dry_run_path_spellings_keep_checkpoint_manifest_keys_identical() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("sub");
    std::fs::create_dir_all(sub.join("data")).unwrap();
    std::fs::write(sub.join("plain.txt"), "hello\n").unwrap();
    std::fs::write(sub.join("data/a.txt"), "a\n").unwrap();
    std::fs::write(
        sub.join("wf.oxoflow"),
        r#"
[workflow]
name = "path-spellings-1671"
version = "1.0.0"

[[rules]]
name = "combine"
input = ["data/*.txt", "plain.txt"]
output = ["out.txt"]
shell = "cat data/*.txt plain.txt > out.txt"
"#,
    )
    .unwrap();

    let run = oxo_flow()
        .args(["run", "./sub/wf.oxoflow", "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run ./sub/wf.oxoflow failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let raw =
        std::fs::read_to_string(sub.join(".oxo-flow/checkpoint.json")).expect("checkpoint written");
    let checkpoint: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let manifest_paths: Vec<&str> = checkpoint["input_manifests"]["combine"]
        .as_array()
        .expect("combine input manifest")
        .iter()
        .filter_map(|entry| entry["path"].as_str())
        .collect();
    assert_eq!(
        manifest_paths,
        ["data/a.txt", "plain.txt"],
        "manifest keys must be workdir-relative: {checkpoint}"
    );

    let abs_wf = sub.join("wf.oxoflow").to_string_lossy().into_owned();
    let abs_workdir = sub.to_string_lossy().into_owned();
    let invocations: Vec<Vec<&str>> = vec![
        vec!["dry-run", "--json", "sub/wf.oxoflow"],
        vec!["dry-run", "--json", "./sub/wf.oxoflow"],
        vec!["dry-run", "--json", "sub/./wf.oxoflow"],
        vec!["dry-run", "--json", &abs_wf],
        vec!["dry-run", "--json", "--workdir", "./sub", "sub/wf.oxoflow"],
        vec!["dry-run", "--json", "--workdir", "sub/", "sub/wf.oxoflow"],
        vec!["dry-run", "--json", "--workdir", "sub/.", "sub/wf.oxoflow"],
        vec![
            "dry-run",
            "--json",
            "--workdir",
            &abs_workdir,
            "sub/wf.oxoflow",
        ],
        vec![
            "dry-run",
            "--json",
            "--workdir",
            "./sub",
            "./sub/wf.oxoflow",
        ],
    ];
    for args in invocations {
        let doc = json_stdout(dir.path(), &args);
        assert_eq!(
            doc["checkpoint_preview"]["plan"][0]["status"], "skip",
            "args={args:?}: path spelling must not invalidate the completed rule: {doc}"
        );
        assert_eq!(doc["summary"]["would_execute"], 0, "args={args:?}: {doc}");
        assert_eq!(doc["summary"]["will_skip"], 1, "args={args:?}: {doc}");
    }
}

/// Issue #1671 review: normalizing `base_dir` for snapshot keys must not
/// change the invocation-relative `checkpoint_preview.path` / warning
/// spelling contract that existed before #1671.
#[test]
fn dry_run_preserves_invocation_relative_checkpoint_path_display() {
    let dir = tempfile::tempdir().unwrap();
    let sub = dir.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    let workflow = r#"
[workflow]
name = "checkpoint-path-display-1671"
version = "1.0.0"

[[rules]]
name = "step"
output = ["out.txt"]
shell = "printf ok > out.txt"
"#;
    std::fs::write(dir.path().join("wf.oxoflow"), workflow).unwrap();
    std::fs::write(sub.join("wf.oxoflow"), workflow).unwrap();
    let abs_wf = sub.join("wf.oxoflow").to_string_lossy().into_owned();
    let abs_checkpoint = sub
        .join(".oxo-flow/checkpoint.json")
        .to_string_lossy()
        .into_owned();

    let cases: Vec<(&std::path::Path, Vec<&str>, &str)> = vec![
        (
            dir.path(),
            vec!["dry-run", "--json", "wf.oxoflow"],
            "./.oxo-flow/checkpoint.json",
        ),
        (
            sub.as_path(),
            vec!["dry-run", "--json", "wf.oxoflow"],
            "./.oxo-flow/checkpoint.json",
        ),
        (
            dir.path(),
            vec!["dry-run", "--json", "sub/wf.oxoflow"],
            "sub/.oxo-flow/checkpoint.json",
        ),
        (
            dir.path(),
            vec!["dry-run", "--json", "./sub/wf.oxoflow"],
            "./sub/.oxo-flow/checkpoint.json",
        ),
        (
            dir.path(),
            vec!["dry-run", "--json", "--workdir", "./sub", "sub/wf.oxoflow"],
            "./sub/.oxo-flow/checkpoint.json",
        ),
        (
            dir.path(),
            vec!["dry-run", "--json", "--workdir", "sub/", "sub/wf.oxoflow"],
            "sub/.oxo-flow/checkpoint.json",
        ),
        (
            dir.path(),
            vec!["dry-run", "--json", &abs_wf],
            &abs_checkpoint,
        ),
    ];
    for (cwd, args, expected) in cases {
        let out = oxo_flow()
            .args(&args)
            .current_dir(cwd)
            .env("NO_COLOR", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "args={args:?} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            doc["checkpoint_preview"]["path"], expected,
            "args={args:?}: checkpoint_preview.path must keep its invocation-relative spelling"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        let warning = format!("no checkpoint at {expected}");
        assert!(
            stderr.contains(&warning),
            "args={args:?}: expected {warning:?} in stderr: {stderr}"
        );
    }
}

/// Issue #1679: a `--workdir` spelling containing a symlink followed by
/// `..` must resolve checkpoints/metadata/outputs through the normalized
/// effective workdir (the same lexical-clean path `run` uses), while the
/// JSON `checkpoint_preview.path` keeps the invocation spelling.
#[cfg(unix)]
#[test]
fn dry_run_symlink_dotdot_workdir_reaches_run_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = root.join("repo");
    let other_real = root.join("other/real");
    let target = root.join("target");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&other_real).unwrap();
    std::fs::create_dir_all(&target).unwrap();
    std::os::unix::fs::symlink(&other_real, root.join("link")).unwrap();
    std::fs::write(
        repo.join("wf.oxoflow"),
        r#"
[workflow]
name = "symlink-dotdot-1679"
version = "1.0.0"

[[rules]]
name = "step"
output = ["out.txt"]
shell = "printf ok > out.txt"
"#,
    )
    .unwrap();

    let run = oxo_flow()
        .args([
            "run",
            "--workdir",
            "link/../target",
            "repo/wf.oxoflow",
            "-j",
            "1",
        ])
        .current_dir(root)
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let run_stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "run failed:\n{run_stderr}");
    assert!(
        !run_stderr.contains("output file were not found")
            && !run_stderr.contains("output files were not found"),
        "run must verify outputs under the same effective workdir the shell wrote:\n{run_stderr}"
    );
    assert!(
        target.join("out.txt").exists(),
        "shell must write into the lexically normalized target workdir"
    );
    assert!(
        target.join(".oxo-flow/checkpoint.json").exists(),
        "run checkpoint must live under the normalized effective workdir"
    );
    assert!(
        !root.join("other/target").exists(),
        "run sidecars/output checks must not land through the symlink+.. OS path"
    );

    let (ok, dry, dry_stderr) = json_any(
        root,
        &[
            "dry-run",
            "--json",
            "--workdir",
            "link/../target",
            "repo/wf.oxoflow",
        ],
    );
    assert!(ok, "dry-run failed:\n{dry_stderr}");
    assert!(
        !dry_stderr.contains("no checkpoint at"),
        "dry-run must find the run checkpoint through the normalized base:\n{dry_stderr}"
    );
    assert_eq!(
        dry["checkpoint_preview"]["path"], "link/../target/.oxo-flow/checkpoint.json",
        "display path keeps the invocation spelling: {dry}"
    );
    assert!(
        dry["checkpoint_preview"]["modified"].is_string(),
        "checkpoint metadata must be read from the normalized path: {dry}"
    );
    assert_eq!(
        dry["checkpoint_preview"]["plan"][0]["status"], "skip",
        "completed rule must be recognized through the run checkpoint: {dry}"
    );
    assert_eq!(dry["summary"]["would_execute"], 0, "{dry}");
}

/// Issue #1679: ordinary relative spellings keep their invocation-relative
/// checkpoint display path while lookup/metadata use the normalized path.
#[test]
fn dry_run_ordinary_workdir_spellings_keep_checkpoint_display() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("sub")).unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "ordinary-spelling-1679"
version = "1.0.0"

[[rules]]
name = "step"
output = ["out.txt"]
shell = "printf ok > out.txt"
"#,
    )
    .unwrap();

    let run = oxo_flow()
        .args(["run", "wf.oxoflow", "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "run failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let dry = json_stdout(dir.path(), &["dry-run", "--json", "wf.oxoflow"]);
    assert_eq!(
        dry["checkpoint_preview"]["path"], "./.oxo-flow/checkpoint.json",
        "default spelling display: {dry}"
    );
    assert!(
        dry["checkpoint_preview"]["modified"].is_string(),
        "default spelling metadata: {dry}"
    );
    assert_eq!(
        dry["checkpoint_preview"]["plan"][0]["status"], "skip",
        "{dry}"
    );

    let run_sub = oxo_flow()
        .args(["run", "--workdir", "./sub", "wf.oxoflow", "-j", "1"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        run_sub.status.success(),
        "run --workdir ./sub failed:\n{}",
        String::from_utf8_lossy(&run_sub.stderr)
    );
    let dry_sub = json_stdout(
        dir.path(),
        &["dry-run", "--json", "--workdir", "./sub", "wf.oxoflow"],
    );
    assert_eq!(
        dry_sub["checkpoint_preview"]["path"], "./sub/.oxo-flow/checkpoint.json",
        "workdir spelling display: {dry_sub}"
    );
    assert!(
        dry_sub["checkpoint_preview"]["modified"].is_string(),
        "workdir spelling metadata: {dry_sub}"
    );
    assert_eq!(
        dry_sub["checkpoint_preview"]["plan"][0]["status"], "skip",
        "{dry_sub}"
    );
}
