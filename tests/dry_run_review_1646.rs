//! Review follow-ups for issue #1646: normalized workdir E011 parity,
//! faithful two-directory source view, effective-command validation,
//! post-invalidation strict verification, optional classification edge cases.

mod common;
use common::oxo_flow_cmd;

use assert_cmd::Command;
use std::path::Path;
use std::process::Output;

fn oxo_flow() -> Command {
    oxo_flow_cmd()
}

fn run(dir: &Path, args: &[&str]) -> Output {
    oxo_flow()
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn CLI with {args:?}: {e}"))
}

fn json_success(dir: &Path, args: &[&str]) -> serde_json::Value {
    let out = run(dir, args);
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
    let out = run(dir, args);
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    let value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "`{} --json` is not JSON: {e}\nstdout: {}\nstderr: {stderr}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout)
        )
    });
    (out.status.success(), value, stderr)
}

#[test]
fn e011_relative_nonexistent_workdir_uses_normalized_executor_path() {
    let dir = tempfile::tempdir().unwrap();
    let wf_dir = dir.path().join("wf");
    std::fs::create_dir_all(&wf_dir).unwrap();
    let work = dir.path().join("work");
    let results = work.join("results");
    let wf = wf_dir.join("pipeline.oxoflow");
    std::fs::write(
        &wf,
        format!(
            r#"
[workflow]
name = "relative-workdir"
version = "1.0.0"

[config]
out_dir = "{}"

[[rules]]
name = "cleanup"
scratch = true
output = ["results/out.txt"]
shell = "rm -rf {{config.out_dir}}/stale && mkdir -p {{config.out_dir}} && touch {{config.out_dir}}/out.txt"
"#,
            results.display()
        ),
    )
    .unwrap();

    // Relative workdir with `.`/`..` segments, not created yet: raw lexical
    // containment would misjudge the absolute out_dir as outside the workdir.
    let dry = run(
        dir.path(),
        &[
            "dry-run",
            "wf/pipeline.oxoflow",
            "--workdir",
            "./work/../work",
            "--json",
        ],
    );
    assert!(
        dry.status.success(),
        "dry-run must normalize --workdir like ExecutorConfig.workdir:\n{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(true), "{doc}");
    assert_eq!(doc["blocked"], serde_json::json!([]), "{doc}");
    let stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(!stderr.contains("blocked: E011"), "{stderr}");

    let executed = run(
        dir.path(),
        &[
            "run",
            "wf/pipeline.oxoflow",
            "--workdir",
            "./work",
            "-j",
            "1",
        ],
    );
    assert!(
        executed.status.success(),
        "run must allow the same in-workdir absolute deletion:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );

    // Symlinked workdir spelling also judges the absolute out_dir inside.
    #[cfg(unix)]
    {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&work, &link).unwrap();
        let (ok, dry_link, _) = json_any(
            dir.path(),
            &[
                "dry-run",
                "--json",
                "wf/pipeline.oxoflow",
                "--workdir",
                "./link",
            ],
        );
        assert!(ok, "symlinked relative workdir must be allowed: {dry_link}");
        assert_eq!(dry_link["runnable"], serde_json::json!(true), "{dry_link}");
    }
}

#[test]
fn two_directory_source_view_matches_run_linking_for_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let work = dir.path().join("work");
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join("data/raw.txt"), "payload\n").unwrap();
    let wf = repo.join("pipeline.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "two-dir-source"
version = "1.0.0"

[[rules]]
name = "consume"
input = ["data/raw.txt"]
output = ["out.txt"]
shell = "cat data/raw.txt > out.txt"
"#,
    )
    .unwrap();

    let (_, dry, stderr) = json_any(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "repo/pipeline.oxoflow",
            "--workdir",
            "work",
        ],
    );
    assert!(
        dry["runnable"].as_bool().unwrap(),
        "dry-run should honor the repo file run links: {dry}"
    );
    assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
    assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
    assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
    assert!(
        stderr.contains("input ✓: data/raw.txt"),
        "human input status must use the source view: {stderr}"
    );
    assert!(
        !stderr.contains("input ✗: data/raw.txt"),
        "repo source must not be shown missing: {stderr}"
    );

    let executed = run(
        dir.path(),
        &[
            "run",
            "repo/pipeline.oxoflow",
            "--workdir",
            "work",
            "-j",
            "1",
        ],
    );
    assert!(
        executed.status.success(),
        "run must link and use the repo source:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(work.join("out.txt")).unwrap(),
        "payload\n"
    );
}

#[test]
fn two_directory_repo_directory_input_is_not_credited_as_linked() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("data/qc")).unwrap();
    std::fs::write(repo.join("data/qc/a.txt"), "x").unwrap();
    let wf = repo.join("pipeline.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "two-dir-dir"
version = "1.0.0"

[[rules]]
name = "consume_dir"
input = ["data/qc/"]
output = ["out.txt"]
shell = "true"
"#,
    )
    .unwrap();

    let executed = run(
        dir.path(),
        &[
            "run",
            "repo/pipeline.oxoflow",
            "--workdir",
            "work",
            "-j",
            "1",
        ],
    );
    assert!(
        !executed.status.success(),
        "run does not link directories, so the source gate must fail"
    );
    let run_stderr = String::from_utf8_lossy(&executed.stderr);
    assert!(
        run_stderr.contains("required source input") && run_stderr.contains("data/qc/"),
        "run must report the repo directory input missing: {run_stderr}"
    );

    let (ok, dry, _) = json_any(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "repo/pipeline.oxoflow",
            "--workdir",
            "work",
        ],
    );
    assert!(!ok, "dry-run must refuse like run: {dry}");
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert!(
        dry["blocked"].as_array().is_some_and(|blocked| blocked
            .iter()
            .any(|entry| entry["code"] == "MISSING_SOURCE" && entry["input"] == "data/qc/")),
        "expected MISSING_SOURCE for the repo directory: {dry}"
    );
}

#[test]
fn nested_relative_workdir_skips_linking_like_run() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join("data/raw.txt"), "x").unwrap();
    let wf = repo.join("pipeline.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "nested-workdir"
version = "1.0.0"

[[rules]]
name = "consume"
input = ["data/raw.txt"]
output = ["out.txt"]
shell = "cat data/raw.txt > out.txt"
"#,
    )
    .unwrap();

    // Workdir nested inside the repository: run skips source linking.
    let executed = run(
        dir.path(),
        &[
            "run",
            "repo/pipeline.oxoflow",
            "--workdir",
            "repo/out",
            "-j",
            "1",
        ],
    );
    assert!(
        !executed.status.success(),
        "nested workdir has no linked source, so run must fail"
    );
    let run_stderr = String::from_utf8_lossy(&executed.stderr);
    assert!(
        run_stderr.contains("required source input") && run_stderr.contains("data/raw.txt"),
        "{run_stderr}"
    );

    let (ok, dry, _) = json_any(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "repo/pipeline.oxoflow",
            "--workdir",
            "repo/out",
        ],
    );
    assert!(!ok, "dry-run must agree with run: {dry}");
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert!(
        dry["blocked"].as_array().is_some_and(|blocked| blocked
            .iter()
            .any(|entry| entry["code"] == "MISSING_SOURCE" && entry["input"] == "data/raw.txt")),
        "{dry}"
    );
}

#[test]
fn dangling_workdir_source_link_is_not_credited_and_conflict_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let work = dir.path().join("work");
    std::fs::create_dir_all(repo.join("data")).unwrap();
    std::fs::write(repo.join("data/raw.txt"), "repo").unwrap();
    let wf = repo.join("pipeline.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "dangling-source"
version = "1.0.0"

[[rules]]
name = "consume"
input = ["data/raw.txt"]
output = ["out.txt"]
shell = "cat data/raw.txt > out.txt"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(work.join("data")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("does-not-exist"), work.join("data/raw.txt"))
        .unwrap();

    let executed = run(
        dir.path(),
        &[
            "run",
            "repo/pipeline.oxoflow",
            "--workdir",
            "work",
            "-j",
            "1",
        ],
    );
    assert!(
        !executed.status.success(),
        "a dangling workdir symlink is left alone by linking, so run must fail"
    );

    let (ok, dry, _) = json_any(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "repo/pipeline.oxoflow",
            "--workdir",
            "work",
        ],
    );
    assert!(!ok, "dry-run must not credit the dangling link: {dry}");
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert_eq!(
        dry["missing_inputs"],
        serde_json::json!(["data/raw.txt"]),
        "{dry}"
    );

    // A conflicting regular workdir file is kept by linking and is present.
    std::fs::remove_file(work.join("data/raw.txt")).unwrap();
    std::fs::write(work.join("data/raw.txt"), "override").unwrap();
    let (ok, dry, _) = json_any(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "repo/pipeline.oxoflow",
            "--workdir",
            "work",
        ],
    );
    assert!(ok, "workdir override must satisfy the gate: {dry}");
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
}

#[test]
fn e011_validation_uses_effective_command_routing_and_prelude() {
    // Sensitive secret_dir outside the workdir: run routes the value into
    // the environment before shell-safety validation, so it is allowed.
    let dir = tempfile::tempdir().unwrap();
    let wf_dir = dir.path().join("wf");
    std::fs::create_dir_all(&wf_dir).unwrap();
    let secret_dir = dir.path().join("secret");
    let wf = wf_dir.join("sensitive.oxoflow");
    std::fs::write(
        &wf,
        format!(
            r#"
[workflow]
name = "sensitive-routing"
version = "1.0.0"

[config]
secret_dir = {{ default = "{}", sensitive = true }}

[[rules]]
name = "cleanup"
output = ["out.txt"]
shell = "rm -rf {{config.secret_dir}}/stale && touch out.txt"
"#,
            secret_dir.display()
        ),
    )
    .unwrap();
    let dry = json_success(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
    let executed = run(dir.path(), &["run", wf.to_str().unwrap(), "-j", "1"]);
    assert!(
        executed.status.success(),
        "run must route the sensitive value and allow it:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );

    // A shell prelude is part of run's effective validated command.
    let prelude_dir = tempfile::tempdir().unwrap();
    let wf_prelude = prelude_dir.path().join("prelude.oxoflow");
    std::fs::write(
        &wf_prelude,
        r#"
[workflow]
name = "prelude-e011"
version = "1.0.0"

[defaults]
shell_prelude = "rm -rf /"

[[rules]]
name = "body"
output = ["out.txt"]
shell = "touch out.txt"
"#,
    )
    .unwrap();
    let run_prelude = run(
        prelude_dir.path(),
        &["run", wf_prelude.to_str().unwrap(), "-j", "1"],
    );
    assert!(!run_prelude.status.success(), "run must block the prelude");
    let (ok, dry_prelude, stderr) = json_any(
        prelude_dir.path(),
        &["dry-run", "--json", wf_prelude.to_str().unwrap()],
    );
    assert!(!ok, "dry-run must refuse an E011 prelude: {dry_prelude}");
    assert_eq!(dry_prelude["runnable"], serde_json::json!(false));
    assert!(
        dry_prelude["blocked"]
            .as_array()
            .is_some_and(|blocked| blocked
                .iter()
                .any(|entry| entry["code"] == "E011" && entry["rule"] == "body")),
        "{dry_prelude}"
    );
    assert!(stderr.contains("Shell command blocked"), "{stderr}");

    // A script-only rule (no shell field) is still built and validated.
    let script_dir = tempfile::tempdir().unwrap();
    let wf_script = script_dir.path().join("script.oxoflow");
    std::fs::write(
        &wf_script,
        r#"
[workflow]
name = "script-e011"
version = "1.0.0"

[[rules]]
name = "scripted"
script = "sh -c 'rm -rf /'"
output = ["out.txt"]
"#,
    )
    .unwrap();
    let run_script = run(
        script_dir.path(),
        &["run", wf_script.to_str().unwrap(), "-j", "1"],
    );
    assert!(
        !run_script.status.success(),
        "run must block the scripted E011"
    );
    let (ok, dry_script, _) = json_any(
        script_dir.path(),
        &["dry-run", "--json", wf_script.to_str().unwrap()],
    );
    assert!(!ok, "dry-run must validate script commands: {dry_script}");
    assert_eq!(dry_script["runnable"], serde_json::json!(false));
    assert!(
        dry_script["blocked"]
            .as_array()
            .is_some_and(|blocked| blocked
                .iter()
                .any(|entry| entry["code"] == "E011" && entry["rule"] == "scripted")),
        "{dry_script}"
    );
}

#[test]
fn strict_verification_skips_config_invalidated_and_interrupted_rules() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("verify.oxoflow");
    let body = |producer_shell: &str| {
        format!(
            r#"
[workflow]
name = "verify-invalidation"
version = "1.0.0"

[[rules]]
name = "producer"
output = ["a.txt"]
shell = "{}"

[[rules]]
name = "consumer"
depends_on = ["producer"]
output = ["b.txt"]
shell = "printf 'bbbb' > b.txt"
"#,
            producer_shell
        )
    };
    std::fs::write(&wf, body("printf 'aaaa' > a.txt")).unwrap();
    let first = run(dir.path(), &["run", wf.to_str().unwrap(), "-j", "1"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );

    // Corrupt the output (same size, different content; no need to preserve
    // mtime here — plain manifest strict verification is the subject).
    std::fs::write(dir.path().join("a.txt"), "zzzz").unwrap();

    // Rule definition change invalidates producer before strict verification.
    std::fs::write(&wf, body("printf 'aaaa' > a.txt && true")).unwrap();
    let (ok, dry, _) = json_any(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "--verify-outputs",
            wf.to_str().unwrap(),
        ],
    );
    assert!(ok, "config-invalidated plan is still runnable: {dry}");
    assert_eq!(
        dry["output_verification"]["failures"],
        serde_json::json!([]),
        "config-invalidated rules must not be strict failures: {dry}"
    );
    assert_eq!(
        dry["output_verification"]["invalidated"],
        serde_json::json!([]),
        "{dry}"
    );
    let producer = dry["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "producer")
        .unwrap();
    assert_eq!(producer["status"], "run", "{dry}");
    assert_eq!(producer["reason"], "config changed", "{dry}");

    // Restore matching definition, then simulate an interrupted producer.
    let interrupted_dir = tempfile::tempdir().unwrap();
    let wf2 = interrupted_dir.path().join("verify.oxoflow");
    std::fs::write(&wf2, body("printf 'aaaa' > a.txt")).unwrap();
    let first2 = run(
        interrupted_dir.path(),
        &["run", wf2.to_str().unwrap(), "-j", "1"],
    );
    assert!(
        first2.status.success(),
        "{}",
        String::from_utf8_lossy(&first2.stderr)
    );
    std::fs::write(interrupted_dir.path().join("a.txt"), "zzzz").unwrap();
    let cp = interrupted_dir.path().join(".oxo-flow/checkpoint.json");
    let mut ck: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&cp).unwrap()).unwrap();
    ck["running"] = serde_json::json!(["producer"]);
    std::fs::write(&cp, serde_json::to_string_pretty(&ck).unwrap()).unwrap();

    let (ok, dry2, _) = json_any(
        interrupted_dir.path(),
        &[
            "dry-run",
            "--json",
            "--verify-outputs",
            wf2.to_str().unwrap(),
        ],
    );
    assert!(ok, "interrupted plan is runnable: {dry2}");
    assert_eq!(
        dry2["output_verification"]["failures"],
        serde_json::json!([]),
        "interrupted rule must not be a strict failure: {dry2}"
    );
    let producer2 = dry2["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "producer")
        .unwrap();
    assert!(
        producer2["status"].as_str().unwrap().starts_with("run"),
        "{dry2}"
    );
    assert!(
        producer2["reason"]
            .as_str()
            .unwrap()
            .contains("interrupted"),
        "{dry2}"
    );
}

#[test]
fn strict_verification_invalidated_is_scoped_to_completed_in_target() {
    // Never-completed consumer must stay "run: never completed", not an
    // invalidated rerun.
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("scope.oxoflow");
    let producer_only = r#"
[workflow]
name = "scope"
version = "1.0.0"

[[rules]]
name = "producer"
output = ["a.txt"]
shell = "printf 'aaaa' > a.txt"
"#;
    std::fs::write(&wf, producer_only).unwrap();
    assert!(
        run(dir.path(), &["run", wf.to_str().unwrap(), "-j", "1"])
            .status
            .success()
    );
    std::fs::write(dir.path().join("a.txt"), "zzzz").unwrap();
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "scope"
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
    let (ok, dry, _) = json_any(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "--verify-outputs",
            wf.to_str().unwrap(),
        ],
    );
    assert!(ok, "never-completed consumer is still executable: {dry}");
    assert_eq!(
        dry["output_verification"]["invalidated"],
        serde_json::json!(["producer"]),
        "never-completed consumer must not be listed as invalidated: {dry}"
    );
    let consumer = dry["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "consumer")
        .unwrap();
    assert_eq!(consumer["status"], "run", "{dry}");
    assert_eq!(consumer["reason"], "never completed", "{dry}");

    // -t producer: out-of-target completed consumer is not a rerun here.
    let dir2 = tempfile::tempdir().unwrap();
    let wf2 = dir2.path().join("target.oxoflow");
    std::fs::write(
        &wf2,
        r#"
[workflow]
name = "target-scope"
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
    assert!(
        run(dir2.path(), &["run", wf2.to_str().unwrap(), "-j", "1"])
            .status
            .success()
    );
    std::fs::write(dir2.path().join("a.txt"), "zzzz").unwrap();
    let (ok, target, _) = json_any(
        dir2.path(),
        &[
            "dry-run",
            "--json",
            "--verify-outputs",
            "-t",
            "producer",
            wf2.to_str().unwrap(),
        ],
    );
    assert!(ok, "target plan is runnable: {target}");
    assert_eq!(
        target["output_verification"]["invalidated"],
        serde_json::json!(["producer"]),
        "out-of-target consumer must not be reported as re-executed: {target}"
    );
    let names: Vec<&str> = target["plan"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .collect();
    assert_eq!(names, vec!["producer"], "{target}");
    let human = run(
        dir2.path(),
        &[
            "dry-run",
            "--verify-outputs",
            "-t",
            "producer",
            wf2.to_str().unwrap(),
        ],
    );
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(
        stderr.contains("strict output verification would invalidate 1 rule"),
        "{stderr}"
    );
    assert!(!stderr.contains("consumer"), "{stderr}");
}

#[test]
fn optional_remote_input_is_unknown_not_missing() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("remote.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "optional-remote"
version = "1.0.0"

[[rules]]
name = "remote_opt"
optional = true
input = ["s3://bucket/missing.fq"]
output = ["opt.txt"]
shell = "touch opt.txt"
"#,
    )
    .unwrap();
    let validate = json_success(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        validate["missing_inputs"],
        serde_json::json!([]),
        "{validate}"
    );
    assert_eq!(
        validate["optional_skipped"],
        serde_json::json!([]),
        "remote optional inputs are unknown, not locally missing: {validate}"
    );
    let dry = json_success(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(dry["missing_inputs"], serde_json::json!([]), "{dry}");
    assert_eq!(dry["optional_skipped"], serde_json::json!([]), "{dry}");
    assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
    let plan = dry["plan"].as_array().unwrap();
    assert_eq!(plan[0]["status"], "run", "{dry}");

    // optional = "any": an unknown remote input may be the one that exists,
    // so it vetoes a skip even when the other input is missing.
    let any_wf = dir.path().join("remote_any.oxoflow");
    std::fs::write(
        &any_wf,
        r#"
[workflow]
name = "optional-remote-any"
version = "1.0.0"

[[rules]]
name = "remote_any"
optional = "any"
input = ["s3://bucket/missing.fq", "data/local_missing.fq"]
output = ["any.txt"]
shell = "touch any.txt"
"#,
    )
    .unwrap();
    let validate_any = json_success(
        dir.path(),
        &["validate", "--json", any_wf.to_str().unwrap()],
    );
    assert_eq!(
        validate_any["optional_skipped"],
        serde_json::json!([]),
        "unknown remote input must veto an any-skip: {validate_any}"
    );
    let dry_any = json_success(dir.path(), &["dry-run", "--json", any_wf.to_str().unwrap()]);
    assert_eq!(
        dry_any["optional_skipped"],
        serde_json::json!([]),
        "{dry_any}"
    );
    assert_eq!(dry_any["plan"][0]["status"], "run", "{dry_any}");
}

#[test]
fn cluster_profile_disables_optional_skip_and_keeps_e011_check() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "1s"
"#,
    )
    .unwrap();
    let wf = dir.path().join("cluster.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "cluster-optional"
version = "1.0.0"

[[rules]]
name = "optional_evil"
optional = true
input = ["data/absent.txt"]
output = ["opt.txt"]
shell = "rm -rf / && touch opt.txt"
"#,
    )
    .unwrap();

    // Local preview: optional rule skips, so its E011 shell is not executed.
    let (ok, local, _) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(ok, "local optional skip keeps plan runnable: {local}");
    assert_eq!(local["runnable"], serde_json::json!(true), "{local}");
    assert_eq!(local["blocked"], serde_json::json!([]), "{local}");
    assert!(
        local["optional_skipped"]
            .as_array()
            .is_some_and(|s| s.len() == 1),
        "{local}"
    );
    assert_eq!(local["plan"][0]["status"], "skip", "{local}");
    assert_eq!(
        local["plan"][0]["reason"], "optional inputs missing",
        "{local}"
    );

    // Cluster-routed profile: the local optional gate does not apply, so the
    // optional rule is planned to run and its E011 shell blocks the plan.
    let (ok, cluster, _) = json_any(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "--profile",
            "slurm",
            wf.to_str().unwrap(),
        ],
    );
    assert!(
        !ok,
        "cluster-routed optional rule E011 must block: {cluster}"
    );
    assert_eq!(cluster["runnable"], serde_json::json!(false), "{cluster}");
    assert_eq!(
        cluster["optional_skipped"],
        serde_json::json!([]),
        "{cluster}"
    );
    assert!(
        cluster["blocked"].as_array().is_some_and(|blocked| blocked
            .iter()
            .any(|entry| entry["code"] == "E011" && entry["rule"] == "optional_evil")),
        "{cluster}"
    );
    assert_ne!(
        cluster["plan"][0]["status"], "skip",
        "cluster plan must not mark the optional rule skipped: {cluster}"
    );
}

#[test]
fn validate_empty_rule_json_carries_optional_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("empty.oxoflow");
    std::fs::write(&wf, "[workflow]\nname = \"empty\"\nversion = \"1.0.0\"\n").unwrap();
    let doc = json_success(dir.path(), &["validate", "--json", wf.to_str().unwrap()]);
    assert_eq!(doc["valid"], serde_json::json!(true), "{doc}");
    assert_eq!(doc["optional_skipped"], serde_json::json!([]), "{doc}");
}

#[cfg(unix)]
#[test]
fn e011_absolute_symlinked_ancestor_fresh_workdir_canonical_target() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&real, &alias).unwrap();
    let wf_dir = dir.path().join("wf");
    std::fs::create_dir_all(&wf_dir).unwrap();
    // Absolute workdir through the symlinked ancestor, fresh (not created);
    // target spelled canonically under the real directory.
    let raw_work = alias.join("work");
    let canonical_results = real.canonicalize().unwrap().join("work/results");
    let wf = wf_dir.join("pipeline.oxoflow");
    std::fs::write(
        &wf,
        format!(
            r#"
[workflow]
name = "symlink-ancestor"
version = "1.0.0"

[config]
out_dir = "{}"

[[rules]]
name = "cleanup"
output = ["results/out.txt"]
shell = "rm -rf {{config.out_dir}}/stale && mkdir -p {{config.out_dir}} && touch {{config.out_dir}}/out.txt"
"#,
            canonical_results.display()
        ),
    )
    .unwrap();

    let dry = run(
        dir.path(),
        &[
            "dry-run",
            "--json",
            wf.to_str().unwrap(),
            "--workdir",
            raw_work.to_str().unwrap(),
        ],
    );
    assert!(
        dry.status.success(),
        "fresh symlinked-ancestor workdir must allow canonical in-workdir target:\n{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(true), "{doc}");
    assert_eq!(doc["blocked"], serde_json::json!([]), "{doc}");

    let executed = run(
        dir.path(),
        &[
            "run",
            wf.to_str().unwrap(),
            "--workdir",
            raw_work.to_str().unwrap(),
            "-j",
            "1",
        ],
    );
    assert!(
        executed.status.success(),
        "run must allow the same symlinked-ancestor workdir:\n{}",
        String::from_utf8_lossy(&executed.stderr)
    );
}

#[test]
fn dry_run_previews_wildcard_injection_blocker() {
    // Wildcard value injection: samples=["S$(id)"] with an existing input.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/in.txt"), "x").unwrap();
    let wf = dir.path().join("inject.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "inject"
version = "1.0.0"

[[sample_groups]]
name = "cohort"
samples = ["S$(id)"]

[[rules]]
name = "run_one"
input = ["data/in.txt"]
output = ["out/{sample}.txt"]
shell = "touch {output}"
"#,
    )
    .unwrap();
    let executed = run(dir.path(), &["run", wf.to_str().unwrap(), "-j", "1"]);
    assert!(
        !executed.status.success(),
        "run must reject the injected wildcard value"
    );
    let run_stderr = String::from_utf8_lossy(&executed.stderr);
    assert!(
        run_stderr.contains("Wildcard injection detected"),
        "run wording: {run_stderr}"
    );

    let (ok, dry, stderr) = json_any(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert!(!ok, "dry-run must refuse wildcard injection: {dry}");
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert!(
        dry["blocked"]
            .as_array()
            .is_some_and(|blocked| blocked.iter().any(|entry| entry["code"]
                == "WILDCARD_INJECTION"
                && entry["kind"] == "wildcard_validation"
                && entry["rule"]
                    .as_str()
                    .is_some_and(|rule| rule.starts_with("run_one"))
                && entry["message"]
                    .as_str()
                    .unwrap()
                    .contains("Wildcard injection detected"))),
        "{dry}"
    );
    assert!(stderr.contains("Wildcard injection detected"), "{stderr}");
    assert!(!stderr.contains("To execute:"), "{stderr}");
}

#[test]
fn cluster_profile_pre_exec_uses_embedded_prequel_routing() {
    let dir = tempfile::tempdir().unwrap();
    let profiles = dir.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "1s"
"#,
    )
    .unwrap();
    let secret_dir = dir.path().join("secret");
    let wf = dir.path().join("cluster-pre.oxoflow");
    std::fs::write(
        &wf,
        format!(
            r#"
[workflow]
name = "cluster-pre-exec"
version = "1.0.0"

[config]
secret_dir = {{ default = "{}", sensitive = true }}

[[rules]]
name = "cleanup"
pre_exec = "rm -rf {{config.secret_dir}}/stale"
output = ["out.txt"]
shell = "touch out.txt"
"#,
            secret_dir.display()
        ),
    )
    .unwrap();

    let dry = json_success(
        dir.path(),
        &[
            "dry-run",
            "--json",
            "--profile",
            "slurm",
            wf.to_str().unwrap(),
        ],
    );
    assert_eq!(
        dry["runnable"],
        serde_json::json!(true),
        "cluster embedded pre_exec routes sensitive values before safety validation: {dry}"
    );
    assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
}

const INVALID_INTERPRETER_MAP_ERROR: &str = "workflow.interpreter_map for extension '.py': Interpreter path '../python' contains path traversal";

fn assert_invalid_interpreter_map_refused_on_all_surfaces(dir: &Path, wf: &Path) {
    let workflow = wf.to_str().unwrap();

    let validated = run(dir, &["validate", "--json", workflow]);
    assert!(
        !validated.status.success(),
        "validate must refuse an invalid interpreter_map"
    );
    let value: serde_json::Value = serde_json::from_slice(&validated.stdout).unwrap();
    assert_eq!(value["valid"], serde_json::json!(false), "{value}");
    assert!(
        value["errors"]
            .as_array()
            .is_some_and(|errors| errors.iter().any(|entry| entry["message"]
                .as_str()
                .is_some_and(|message| message.contains(INVALID_INTERPRETER_MAP_ERROR)))),
        "{value}"
    );

    let (ok, dry, stderr) = json_any(dir, &["dry-run", "--json", workflow]);
    assert!(!ok, "dry-run must refuse an invalid interpreter_map: {dry}");
    assert!(
        dry["errors"]
            .as_array()
            .is_some_and(|errors| errors.iter().any(|entry| entry["message"]
                .as_str()
                .is_some_and(|message| message.contains(INVALID_INTERPRETER_MAP_ERROR)))),
        "{dry}"
    );
    assert!(dry.get("runnable").is_none(), "no plan is produced: {dry}");
    assert!(stderr.contains(INVALID_INTERPRETER_MAP_ERROR), "{stderr}");
    assert!(!stderr.contains("To execute:"), "{stderr}");

    let executed = run(dir, &["run", "-j", "1", workflow]);
    assert!(
        !executed.status.success(),
        "run must refuse an invalid interpreter_map"
    );
    let run_stderr = String::from_utf8_lossy(&executed.stderr);
    assert!(
        run_stderr.contains(INVALID_INTERPRETER_MAP_ERROR),
        "run stderr: {run_stderr}"
    );
}

#[test]
fn invalid_interpreter_map_rejects_optional_skipped_rule() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(dir.path().join("scripts/run.py"), "print('hi')\n").unwrap();
    let wf = dir.path().join("optional-map.oxoflow");
    let workflow = |map: &str| {
        format!(
            r#"
[workflow]
name = "interp-map-optional"
version = "1.0.0"
{map}
[[rules]]
name = "scripted"
optional = true
input = ["data/absent.txt"]
script = "scripts/run.py"
output = ["out.txt"]
"#
        )
    };

    // Control: without the invalid map the rule is an optional-missing skip.
    std::fs::write(&wf, workflow("")).unwrap();
    let control = json_success(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        control["checkpoint_preview"]["plan"][0]["status"],
        serde_json::json!("skip-optional-inputs"),
        "the optional rule must otherwise be skipped: {control}"
    );
    assert_eq!(
        control["plan"][0]["reason"],
        serde_json::json!("optional inputs missing"),
        "{control}"
    );
    assert_eq!(
        control["optional_skipped"],
        serde_json::json!([{"rule": "scripted", "missing": ["data/absent.txt"]}]),
        "{control}"
    );

    // With an invalid map the workflow refuses to load on every surface,
    // even though the rule would have been skipped for missing inputs.
    std::fs::write(
        &wf,
        workflow("[workflow.interpreter_map]\n\".py\" = \"../python\""),
    )
    .unwrap();
    assert_invalid_interpreter_map_refused_on_all_surfaces(dir.path(), &wf);
}

#[test]
fn invalid_interpreter_map_rejects_fresh_output_skipped_rule() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(
        dir.path().join("scripts/run.py"),
        "open('ran.txt', 'w').write('ran')\n",
    )
    .unwrap();
    let input = dir.path().join("data/in.txt");
    let output = dir.path().join("out.txt");
    std::fs::write(&input, "in\n").unwrap();
    std::fs::write(&output, "out\n").unwrap();
    filetime::set_file_mtime(&input, filetime::FileTime::from_unix_time(1_600_000_000, 0)).unwrap();
    filetime::set_file_mtime(
        &output,
        filetime::FileTime::from_unix_time(1_700_000_000, 0),
    )
    .unwrap();
    let wf = dir.path().join("fresh-map.oxoflow");
    let workflow = |map: &str| {
        format!(
            r#"
[workflow]
name = "interp-map-fresh"
version = "1.0.0"
{map}
[[rules]]
name = "scripted"
input = ["data/in.txt"]
script = "scripts/run.py"
output = ["out.txt"]
"#
        )
    };

    // Control: without the invalid map the existing fresh output skips the
    // rule (dry-run predicts skip-fresh and run does not invoke the script).
    std::fs::write(&wf, workflow("")).unwrap();
    let control = json_success(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
    assert_eq!(
        control["checkpoint_preview"]["plan"][0]["status"],
        serde_json::json!("skip-fresh"),
        "the fresh-output rule must otherwise be skipped: {control}"
    );
    assert_eq!(
        control["plan"][0]["reason"],
        serde_json::json!("outputs up-to-date"),
        "{control}"
    );
    let control_run = run(dir.path(), &["run", "-j", "1", wf.to_str().unwrap()]);
    assert!(
        control_run.status.success(),
        "control run should skip the fresh rule: {}",
        String::from_utf8_lossy(&control_run.stderr)
    );
    assert!(
        !dir.path().join("ran.txt").exists(),
        "fresh output must skip the rule without running the script"
    );

    // With an invalid map the workflow refuses to load even though the rule
    // would have been skipped by the freshness gate before command prep.
    std::fs::write(
        &wf,
        workflow("[workflow.interpreter_map]\n\".py\" = \"../python\""),
    )
    .unwrap();
    assert_invalid_interpreter_map_refused_on_all_surfaces(dir.path(), &wf);
}

#[test]
fn zero_ready_samples_reports_optional_skipped() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    std::fs::write(dir.path().join("data/S1_R1.txt"), "x").unwrap();
    std::fs::write(dir.path().join("data/S2_R1.txt"), "x").unwrap();
    let wf = dir.path().join("zero-ready-optional.oxoflow");
    std::fs::write(
        &wf,
        r#"
[workflow]
name = "zero-ready-optional"
sample_pattern = "data/{sample}_R1.txt"

[[rules]]
name = "pair"
input = ["data/{sample}_R1.txt", "data/{sample}_R2.txt"]
output = ["out/{sample}.txt"]
shell = "mkdir -p out && cat {input} > {output}"

[[rules]]
name = "optional_qc"
optional = true
input = ["data/absent_optional.txt"]
output = ["qc.txt"]
shell = "touch qc.txt"
"#,
    )
    .unwrap();

    let dry = json_success(
        dir.path(),
        &[
            "dry-run",
            "--json",
            wf.to_str().unwrap(),
            "--samples",
            "ready",
        ],
    );
    assert_eq!(dry["runnable"], serde_json::json!(false), "{dry}");
    assert_eq!(dry["nothing_runnable"], serde_json::json!(true), "{dry}");
    assert_eq!(
        dry["optional_skipped"],
        serde_json::json!([{"rule": "optional_qc", "missing": ["data/absent_optional.txt"]}]),
        "zero-ready short-circuit must still classify optional skips: {dry}"
    );
}
