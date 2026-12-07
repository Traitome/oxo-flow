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

fn dry_run_json(dir: &Path) -> serde_json::Value {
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
    serde_json::from_slice(&out.stdout).expect("dry-run JSON")
}

fn plan_command(dir: &Path) -> String {
    dry_run_json(dir)
        .pointer("/plan/0/command")
        .and_then(|command| command.as_str())
        .expect("plan[0].command")
        .to_string()
}

fn plan_commands(dir: &Path) -> std::collections::BTreeMap<String, String> {
    dry_run_json(dir)
        .pointer("/plan")
        .and_then(|plan| plan.as_array())
        .expect("plan array")
        .iter()
        .map(|entry| {
            (
                entry["name"].as_str().expect("plan name").to_string(),
                entry["command"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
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

#[test]
fn transform_map_and_combine_leave_shell_parameter_groups_alone() {
    // Round-4 Q2: the transform's split-var and combine-chunk substitutions
    // ran plain `str::replace` over the authored shell text, rewriting
    // `{chr}`/`{chunks}` inside `${...}`. Mask first; bare tokens must keep
    // binding where they are not inside a group.
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        r#"
[workflow]
name = "transform-params"
version = "1.0.0"

[[rules]]
name = "split"
output = ["merged.txt"]
shell = "true"

[rules.transform.split]
by = "chr"
values = ["1", "2"]

[rules.transform]
map = "q=; echo ${q:-{chr}} > {output}; echo {chr}"

[rules.transform.combine]
shell = "q=; echo ${q:-{chunks}} > merged.txt; cat {chunks} > merged.txt; echo ${input} ${output}; echo {input}"
"#,
    );
    let commands = plan_commands(dir.path());
    assert_eq!(
        commands.get("split_1").map(String::as_str),
        Some("q=; echo ${q:-{chr}} > .oxo-flow/chunks/chr/1.txt; echo 1"),
        "the map stage keeps the group and still bakes the bare split placeholder"
    );
    assert_eq!(
        commands.get("split_2").map(String::as_str),
        Some("q=; echo ${q:-{chr}} > .oxo-flow/chunks/chr/2.txt; echo 2")
    );
    assert_eq!(
        commands.get("split_combine").map(String::as_str),
        Some(
            "q=; echo ${q:-{chunks}} > merged.txt; cat .oxo-flow/chunks/chr/1.txt \
             .oxo-flow/chunks/chr/2.txt > merged.txt; echo ${input} ${output}; echo \
             .oxo-flow/chunks/chr/1.txt .oxo-flow/chunks/chr/2.txt"
        ),
        "the combine stage keeps the group while bare chunks/input/output bind"
    );
}

#[test]
fn log_path_with_a_shell_parameter_group_neither_crashes_nor_recurses() {
    // Round-4 Q1: masking ran before the log self-reference guard, so
    // `log = "a${b}c.log"` compared the masked command with the unmasked
    // path, recursed into its own render, and stack-overflowed dry-run and
    // run (exit 134). Both must behave like main on the same workflow.
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        r#"
[workflow]
name = "log-param"
version = "1.0.0"

[[rules]]
name = "r"
shell = "echo hi > out.txt"
output = ["out.txt"]
log = "a${b}c.log"
"#,
    );
    assert_eq!(plan_command(dir.path()), "echo hi > out.txt");

    let out = oxo_flow()
        .args(["run", "pipeline.oxoflow"])
        .current_dir(dir.path())
        .output()
        .expect("spawn run");
    assert!(
        out.status.success(),
        "run failed:\n--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("out.txt")).expect("out.txt"),
        "hi\n"
    );

    // A log path legitimately equal to the command must stay literal: the
    // self-reference guard compares the ORIGINAL command, not the mask.
    let equal = tempfile::tempdir().unwrap();
    write_workflow(
        equal.path(),
        r#"
[workflow]
name = "log-param-equal"
version = "1.0.0"

[[rules]]
name = "r"
shell = "a${b}c.log"
output = ["out.txt"]
log = "a${b}c.log"
"#,
    );
    assert_eq!(plan_command(equal.path()), "a${b}c.log");
}
