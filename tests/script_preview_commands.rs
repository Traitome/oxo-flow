//! Preview surfaces for `script =` rules (issue #1891): `debug` and
//! `dry-run` must show the same expanded script command the executor would
//! build — placeholders substituted, interpreter override/map applied, and
//! paths kept workdir-relative like the shell preview.

mod common;

use assert_cmd::Command;
use std::path::Path;

fn oxo_flow() -> Command {
    common::oxo_flow_cmd()
}

fn write_workflow(dir: &Path, body: &str) {
    std::fs::write(dir.join("pipeline.oxoflow"), body).expect("write workflow");
}

fn run_cli(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let out = oxo_flow()
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .expect("spawn CLI");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

const SCRIPT_WORKFLOW: &str = r#"
[workflow]
name = "script-preview"
version = "1.0.0"

[config]
sample = "SAMPLE_01"

[[rules]]
name = "count"
input = ["raw/{config.sample}.fastq"]
output = ["counts/{config.sample}.count.txt"]
script = "scripts/count.sh {input[0]} --min-quality {params.min_q} -o {output[0]}"

[rules.params]
min_q = 20
"#;

const SCRIPT_COMMAND: &str =
    "bash scripts/count.sh raw/SAMPLE_01.fastq --min-quality 20 -o counts/SAMPLE_01.count.txt";

#[test]
fn debug_and_dry_run_expand_a_script_rule_command() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("raw")).unwrap();
    std::fs::create_dir_all(dir.path().join("scripts")).unwrap();
    std::fs::write(dir.path().join("raw/SAMPLE_01.fastq"), "reads\n").unwrap();
    std::fs::write(dir.path().join("scripts/count.sh"), "#!/bin/sh\n").unwrap();
    write_workflow(dir.path(), SCRIPT_WORKFLOW);

    let (ok, _stdout, stderr) = run_cli(dir.path(), &["debug", "pipeline.oxoflow"]);
    assert!(ok, "debug failed:\n{stderr}");
    assert!(
        stderr.contains(&format!("Script (expanded): {SCRIPT_COMMAND}")),
        "debug must print the expanded script command:\n{stderr}"
    );
    assert!(
        !stderr.contains("Shell (expanded):"),
        "a script-only rule must not print a shell line:\n{stderr}"
    );
    assert!(
        !stderr.contains(&dir.path().display().to_string()),
        "preview must not invent an absolute temp path:\n{stderr}"
    );

    let (ok, _stdout, stderr) = run_cli(dir.path(), &["dry-run", "pipeline.oxoflow"]);
    assert!(ok, "dry-run failed:\n{stderr}");
    assert!(
        stderr.contains(&format!("     command: {SCRIPT_COMMAND}")),
        "dry-run must print the expanded script command in the shell position:\n{stderr}"
    );
    assert!(
        !stderr.contains(&dir.path().display().to_string()),
        "dry-run must keep the authored relative paths:\n{stderr}"
    );

    let (ok, stdout, stderr) = run_cli(dir.path(), &["dry-run", "pipeline.oxoflow", "--json"]);
    assert!(ok, "dry-run --json failed:\n{stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["plan"][0]["command"],
        serde_json::json!(SCRIPT_COMMAND),
        "dry-run --json must fill command for a script rule: {stdout}"
    );
}

#[test]
fn previews_apply_interpreter_override_and_map_to_script_rules() {
    // Bare script path with an explicit interpreter override.
    let override_dir = tempfile::tempdir().unwrap();
    write_workflow(
        override_dir.path(),
        r#"
[workflow]
name = "script-override"
version = "1.0.0"

[[rules]]
name = "run"
output = ["out.txt"]
script = "scripts/run.py {output[0]}"
interpreter = "python3.11"
"#,
    );
    let expected = "python3.11 scripts/run.py out.txt";
    let (ok, _stdout, stderr) = run_cli(override_dir.path(), &["debug", "pipeline.oxoflow"]);
    assert!(ok, "debug failed:\n{stderr}");
    assert!(
        stderr.contains(&format!("Script (expanded): {expected}")),
        "debug must honor the interpreter override:\n{stderr}"
    );
    let (ok, stdout, stderr) = run_cli(
        override_dir.path(),
        &["dry-run", "pipeline.oxoflow", "--json"],
    );
    assert!(ok, "dry-run --json failed:\n{stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["plan"][0]["command"], serde_json::json!(expected));

    // Interpreter-led declaration with an explicit override replaces the
    // declared interpreter token, keeping flags and arguments.
    let led_dir = tempfile::tempdir().unwrap();
    std::fs::write(led_dir.path().join("in.txt"), "data\n").unwrap();
    write_workflow(
        led_dir.path(),
        r#"
[workflow]
name = "script-led"
version = "1.0.0"

[[rules]]
name = "run"
input = ["in.txt"]
output = ["out.txt"]
script = "python scripts/gen.py -u {input[0]} {output[0]}"
interpreter = "python3.11"
"#,
    );
    let expected = "python3.11 scripts/gen.py -u in.txt out.txt";
    let (ok, _stdout, stderr) = run_cli(led_dir.path(), &["debug", "pipeline.oxoflow"]);
    assert!(ok, "debug failed:\n{stderr}");
    assert!(
        stderr.contains(&format!("Script (expanded): {expected}")),
        "debug must apply the override to an interpreter-led script:\n{stderr}"
    );
    let (ok, _stdout, stderr) = run_cli(led_dir.path(), &["dry-run", "pipeline.oxoflow"]);
    assert!(ok, "dry-run failed:\n{stderr}");
    assert!(
        stderr.contains(&format!("     command: {expected}")),
        "dry-run must apply the override to an interpreter-led script:\n{stderr}"
    );

    // [workflow.interpreter_map] overrides the default extension mapping.
    let map_dir = tempfile::tempdir().unwrap();
    write_workflow(
        map_dir.path(),
        r#"
[workflow]
name = "script-map"
version = "1.0.0"

[workflow.interpreter_map]
".sh" = "sh"
".custom" = "mysh"

[[rules]]
name = "mapped"
output = ["out.txt"]
script = "scripts/tool.sh {output[0]}"

[[rules]]
name = "custom"
output = ["custom.txt"]
script = "scripts/tool.custom {output[0]}"
"#,
    );
    let (ok, stdout, stderr) = run_cli(map_dir.path(), &["dry-run", "pipeline.oxoflow", "--json"]);
    assert!(ok, "dry-run --json failed:\n{stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let command_for = |name: &str| {
        document["plan"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == name)
            .and_then(|entry| entry["command"].as_str())
            .map(str::to_string)
    };
    assert_eq!(
        command_for("mapped").as_deref(),
        Some("sh scripts/tool.sh out.txt")
    );
    assert_eq!(
        command_for("custom").as_deref(),
        Some("mysh scripts/tool.custom custom.txt")
    );
}

#[test]
fn shell_preview_commands_are_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        r#"
[workflow]
name = "shell-unchanged"
version = "1.0.0"

[[rules]]
name = "step"
output = ["out.txt"]
shell = "echo hello > {output[0]}"
"#,
    );
    let (ok, _stdout, stderr) = run_cli(dir.path(), &["debug", "pipeline.oxoflow"]);
    assert!(ok, "debug failed:\n{stderr}");
    assert!(
        stderr.contains("Shell (expanded): echo hello > out.txt"),
        "shell debug output must be unchanged:\n{stderr}"
    );
    assert!(
        !stderr.contains("Script (expanded):"),
        "a shell-only rule must not print a script line:\n{stderr}"
    );
    let (ok, _stdout, stderr) = run_cli(dir.path(), &["dry-run", "pipeline.oxoflow"]);
    assert!(ok, "dry-run failed:\n{stderr}");
    assert!(
        stderr.contains("     command: echo hello > out.txt"),
        "shell dry-run output must be unchanged:\n{stderr}"
    );
    let (ok, stdout, stderr) = run_cli(dir.path(), &["dry-run", "pipeline.oxoflow", "--json"]);
    assert!(ok, "dry-run --json failed:\n{stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["plan"][0]["command"],
        serde_json::json!("echo hello > out.txt")
    );
}

#[test]
fn a_rule_with_neither_shell_nor_script_keeps_a_null_command() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        r#"
[workflow]
name = "no-command"
version = "1.0.0"

[[rules]]
name = "noop"
description = "does nothing"
"#,
    );
    let (ok, stdout, stderr) = run_cli(dir.path(), &["dry-run", "pipeline.oxoflow", "--json"]);
    assert!(ok, "dry-run --json failed:\n{stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["plan"][0]["command"],
        serde_json::Value::Null,
        "{stdout}"
    );
    let (ok, _stdout, stderr) = run_cli(dir.path(), &["debug", "pipeline.oxoflow"]);
    assert!(ok, "debug failed:\n{stderr}");
    assert!(!stderr.contains("Shell (expanded):"), "{stderr}");
    assert!(!stderr.contains("Script (expanded):"), "{stderr}");
}

#[test]
fn sensitive_values_in_script_commands_are_masked_in_human_previews() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "test-sensitive-value-for-script-preview";
    let workflow = r#"
[workflow]
name = "script-sensitive"
version = "1.0.0"

[config]
api_token = { default = "TOKEN_MARKER_VALUE", sensitive = true }

[[rules]]
name = "fetch"
output = ["out.txt"]
script = "scripts/fetch.sh --token {config.api_token} {output[0]}"
"#
    .replace("TOKEN_MARKER_VALUE", secret);
    std::fs::write(dir.path().join("pipeline.oxoflow"), workflow).unwrap();
    let (ok, _stdout, stderr) = run_cli(dir.path(), &["debug", "pipeline.oxoflow"]);
    assert!(ok, "debug failed:\n{stderr}");
    assert!(
        stderr.contains("Script (expanded): bash scripts/fetch.sh --token *** out.txt"),
        "debug must mask sensitive values in script commands:\n{stderr}"
    );
    assert!(
        !stderr.contains(secret),
        "the sensitive value must not leak:\n{stderr}"
    );
    let (ok, _stdout, stderr) = run_cli(dir.path(), &["dry-run", "pipeline.oxoflow"]);
    assert!(ok, "dry-run failed:\n{stderr}");
    assert!(
        stderr.contains("     command: bash scripts/fetch.sh --token *** out.txt"),
        "dry-run must mask sensitive values in script commands:\n{stderr}"
    );
    assert!(
        !stderr.contains(secret),
        "the sensitive value must not leak in dry-run:\n{stderr}"
    );
}

#[test]
fn shell_and_script_preview_combines_both_commands_in_execution_order() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        r#"
[workflow]
name = "both-commands"
version = "1.0.0"

[[rules]]
name = "combo"
output = ["out.txt"]
shell = "echo shell > out.txt"
script = "scripts/append.sh {output[0]}"
"#,
    );
    let expected = "echo shell > out.txt\nbash scripts/append.sh out.txt";
    let (ok, stdout, stderr) = run_cli(dir.path(), &["dry-run", "pipeline.oxoflow", "--json"]);
    assert!(ok, "dry-run --json failed:\n{stderr}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["plan"][0]["command"], serde_json::json!(expected));
    let (ok, _stdout, stderr) = run_cli(dir.path(), &["dry-run", "pipeline.oxoflow"]);
    assert!(ok, "dry-run failed:\n{stderr}");
    assert!(
        stderr.contains(&format!("     command: {expected}")),
        "dry-run must print both commands:\n{stderr}"
    );
    let (ok, _stdout, stderr) = run_cli(dir.path(), &["debug", "pipeline.oxoflow"]);
    assert!(ok, "debug failed:\n{stderr}");
    assert!(
        stderr.contains("Shell (expanded): echo shell > out.txt\n  Script (expanded): bash scripts/append.sh out.txt"),
        "debug lists shell and script lines separately:\n{stderr}"
    );
}
