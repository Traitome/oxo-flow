//! End-to-end `${...}` shell-parameter contract (round-3 R1).
//!
//! Config-time fan-out expansion runs BEFORE the executor renderer, so a
//! `${q:-{sample}}` / `${q:-{values.a}}` group must be masked in BOTH
//! passes. These tests drive the real `dry-run --json` plan and assert the
//! rendered command, not a helper in isolation.

mod common;

use assert_cmd::Command;
use std::path::Path;

fn oxo_flow() -> Command {
    common::oxo_flow_cmd()
}

fn write_workflow(dir: &Path, body: &str) {
    std::fs::write(dir.join("pipeline.oxoflow"), body).expect("write workflow");
}

fn plan_command(dir: &Path) -> String {
    let out = oxo_flow()
        .args(["dry-run", "pipeline.oxoflow", "--json"])
        .current_dir(dir)
        .output()
        .expect("spawn dry-run");
    assert!(
        out.status.success(),
        "dry-run failed:\n--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("dry-run JSON");
    json.pointer("/plan/0/command")
        .and_then(|command| command.as_str())
        .expect("plan[0].command")
        .to_string()
}

#[test]
fn sample_groups_shell_parameter_expansion_reaches_the_plan_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        r#"
[workflow]
name = "shell-params"
version = "1.0.0"

[[sample_groups]]
name = "cohort"
samples = ["S1"]

[[rules]]
name = "r"
shell = "q=; echo ${q:-{sample}} > out_{sample}.txt; echo {sample}; echo ${sample}; echo {threads}"
output = ["out_{sample}.txt"]
resources = { threads = 4, memory = "2G" }
"#,
    );
    assert_eq!(
        plan_command(dir.path()),
        "q=; echo ${q:-{sample}} > out_S1.txt; echo S1; echo ${sample}; echo 4",
        "only bare engine placeholders render; shell syntax survives config-time expansion"
    );
}

#[test]
fn values_namespace_shell_parameter_expansion_reaches_the_plan_verbatim() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        r#"
[workflow]
name = "shell-params-values"
version = "1.0.0"

[[values]]
name = "a"
values = ["x"]

[[rules]]
name = "v"
shell = "q=; echo ${q:-{values.a}} > out_{a}.txt; echo {values.a}; echo ${q:-{a}}; echo {a}"
output = ["out_{a}.txt"]
"#,
    );
    assert_eq!(
        plan_command(dir.path()),
        "q=; echo ${q:-{values.a}} > out_x.txt; echo x; echo ${q:-{a}}; echo x",
        "the values namespace is not expanded inside shell parameter syntax"
    );
}
