//! Issue #1648: `oxo-flow env list <workflow>` fails closed on E026-invalid
//! environment specifications instead of printing `✓ rule [backend]` with a
//! statically selected backend. Text and `--json` paths agree on the verdict
//! and use the shared E026 findings (`run`/`dry-run`/lock parity, including
//! `[[references]]` and operator preference exclusions).

use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

fn write(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    fs::write(&path, body).unwrap();
    path.to_string_lossy().into_owned()
}

fn run(args: &[&str], dir: &Path, envs: &[(&str, &str)]) -> Output {
    let mut command = oxo();
    command
        .args(args)
        .current_dir(dir)
        .env_remove("OXO_FLOW_ENV_PREFER");
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn assert_text_e026(out: &Output, expected: &[&str]) {
    assert!(
        !out.status.success(),
        "env list must fail closed; stderr: {}",
        stderr(out)
    );
    let err = stderr(out);
    assert!(err.contains("E026"), "stderr must carry E026: {err}");
    for needle in expected {
        assert!(
            err.contains(needle),
            "stderr must contain {needle:?}: {err}"
        );
    }
    assert!(
        !err.contains('✓'),
        "invalid specs must not print a healthy checkmark row: {err}"
    );
    assert!(
        stdout(out).is_empty(),
        "text mode leaves stdout empty: {}",
        stdout(out)
    );
}

fn assert_json_e026(out: &Output, workflow: &str, expected: &[&str]) {
    assert!(
        !out.status.success(),
        "env list --json must fail closed; stderr: {}",
        stderr(out)
    );
    let raw = stdout(out);
    let doc: Value = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("stdout must be one JSON document ({e}): {raw}"));
    assert_eq!(doc["command"], "env list", "{doc}");
    assert_eq!(doc["workflow"], workflow, "{doc}");
    let errors = doc["errors"]
        .as_array()
        .unwrap_or_else(|| panic!("failure envelope carries `errors`: {doc}"));
    assert!(!errors.is_empty(), "failure envelope is non-empty: {doc}");
    assert!(
        errors.iter().all(|error| error["code"] == "E026"),
        "every E026 finding carries code E026: {doc}"
    );
    let messages = errors
        .iter()
        .filter_map(|error| error["message"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    for needle in expected {
        assert!(
            messages.contains(needle),
            "error message must contain {needle:?}: {messages}"
        );
    }
    assert!(
        !raw.contains('✓') && doc.get("rules").is_none(),
        "no healthy listing is emitted for an invalid spec: {doc}"
    );
}

fn single_rule_workflow(environment: &str) -> String {
    format!(
        "[workflow]\nname = \"env-list-e026\"\nversion = \"1.0\"\n\n[[rules]]\nname = \"align\"\nenvironment = {{ {environment} }}\noutput = [\"align.txt\"]\nshell = \"echo aligned > align.txt\"\n"
    )
}

const VALID_PREFER_WF: &str = r#"
[workflow]
name = "valid-prefer"
version = "1.0"

[[rules]]
name = "align"
environment = { conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04", prefer = ["docker", "conda"] }
output = ["align.txt"]
shell = "echo aligned > align.txt"
"#;

#[test]
fn multi_backend_without_prefer_fails_closed_in_text_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write(
        dir.path(),
        "ambiguous.oxoflow",
        &single_rule_workflow(r#"conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04""#),
    );

    let text = run(&["env", "list", &wf], dir.path(), &[]);
    assert_text_e026(&text, &["multiple backends", "prefer", "align"]);

    let json = run(&["env", "list", &wf, "--json"], dir.path(), &[]);
    assert_json_e026(&json, &wf, &["multiple backends", "prefer", "align"]);
}

/// Issue #1842: the E026 remediation phrase appears exactly once in every
/// renderer (`env list` human + JSON, `dry-run` gate, `validate --json`).
#[test]
fn e026_remediation_phrase_is_rendered_once() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write(
        dir.path(),
        "ambiguous.oxoflow",
        &single_rule_workflow(r#"conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04""#),
    );
    let remedy = "add `prefer = [\"conda\", \"docker\"]` naming the backends in priority order, or declare a single backend";

    let text = run(&["env", "list", &wf], dir.path(), &[]);
    let err = stderr(&text);
    assert_eq!(
        err.matches(remedy).count(),
        1,
        "human env list must render the remediation once: {err}"
    );

    let json = run(&["env", "list", &wf, "--json"], dir.path(), &[]);
    let doc: Value = serde_json::from_str(&stdout(&json)).unwrap();
    let message = doc["errors"][0]["message"].as_str().unwrap_or_default();
    assert_eq!(
        message.matches(remedy).count(),
        1,
        "JSON env list must render the remediation once: {message}"
    );

    let dry = run(&["dry-run", &wf], dir.path(), &[]);
    let err = stderr(&dry);
    assert_eq!(
        err.matches(remedy).count(),
        1,
        "dry-run E026 gate must render the remediation once: {err}"
    );

    // `validate` keeps its split shape: message without the suggestion, and
    // the suggestion once in the `hint` field.
    let validate = run(&["validate", "--json", &wf], dir.path(), &[]);
    let v: Value = serde_json::from_str(&stdout(&validate)).unwrap();
    let e026 = v["errors"]
        .as_array()
        .and_then(|errors| errors.iter().find(|e| e["code"] == "E026"))
        .expect("validate --json reports E026");
    assert_eq!(
        e026["message"]
            .as_str()
            .unwrap_or_default()
            .matches(remedy)
            .count(),
        0,
        "validate message must not embed the suggestion: {e026}"
    );
    assert_eq!(
        e026["suggestion"]
            .as_str()
            .unwrap_or_default()
            .matches(remedy)
            .count(),
        1,
        "validate suggestion must carry the suggestion once: {e026}"
    );
}

#[test]
fn invalid_prefer_forms_fail_closed_in_text_and_json() {
    let cases = [
        (
            "unknown",
            r#"conda = "bioconda::samtools=1.21", prefer = ["conda", "bogus"]"#,
            "unknown environment backend",
        ),
        (
            "duplicate",
            r#"conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04", prefer = ["conda", "conda"]"#,
            "duplicate environment backend",
        ),
        (
            "empty-selection",
            r#"conda = "bioconda::samtools=1.21", prefer = ["docker"]"#,
            "names no backend this rule declares",
        ),
    ];
    for (label, environment, expected) in cases {
        let dir = tempfile::tempdir().unwrap();
        let wf = write(
            dir.path(),
            "invalid-prefer.oxoflow",
            &single_rule_workflow(environment),
        );

        let text = run(&["env", "list", &wf], dir.path(), &[]);
        assert!(
            !text.status.success(),
            "{label}: env list must fail closed; stderr: {}",
            stderr(&text)
        );
        assert!(
            stderr(&text).contains(expected),
            "{label}: stderr must contain {expected:?}: {}",
            stderr(&text)
        );
        assert!(!stderr(&text).contains('✓'), "{label}: {}", stderr(&text));

        let json = run(&["env", "list", &wf, "--json"], dir.path(), &[]);
        assert_json_e026(&json, &wf, &[expected]);
    }
}

#[test]
fn modules_combined_with_another_backend_fails_closed_in_text_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write(
        dir.path(),
        "modules.oxoflow",
        &single_rule_workflow(r#"conda = "bioconda::samtools=1.21", modules = ["gcc/11.2"]"#),
    );

    let text = run(&["env", "list", &wf], dir.path(), &[]);
    assert_text_e026(&text, &["environment.modules is combined"]);

    let json = run(&["env", "list", &wf, "--json"], dir.path(), &[]);
    assert_json_e026(&json, &wf, &["environment.modules is combined"]);
}

#[test]
fn operator_preference_exclusion_fails_closed_in_text_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write(dir.path(), "prefer.oxoflow", VALID_PREFER_WF);
    let excluded = [("OXO_FLOW_ENV_PREFER", "venv")];

    let text = run(&["env", "list", &wf], dir.path(), &excluded);
    assert_text_e026(&text, &["operator backend preference", "venv"]);

    let json = run(&["env", "list", &wf, "--json"], dir.path(), &excluded);
    assert_json_e026(&json, &wf, &["operator backend preference", "venv"]);
}

#[test]
fn cluster_environment_prefer_exclusion_fails_closed_in_text_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write(
        dir.path(),
        "cluster-prefer.oxoflow",
        r#"
[workflow]
name = "cluster-prefer"
version = "1.0"

[cluster]
environment_prefer = ["venv"]

[[rules]]
name = "align"
environment = { conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04", prefer = ["docker", "conda"] }
output = ["align.txt"]
shell = "echo aligned > align.txt"
"#,
    );

    let text = run(&["env", "list", &wf], dir.path(), &[]);
    assert_text_e026(&text, &["operator backend preference", "venv"]);

    let json = run(&["env", "list", &wf, "--json"], dir.path(), &[]);
    assert_json_e026(&json, &wf, &["operator backend preference", "venv"]);
}

#[test]
fn invalid_reference_environment_fails_closed_in_text_and_json() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write(
        dir.path(),
        "reference-env.oxoflow",
        r#"
[workflow]
name = "reference-env"
version = "1.0"

[[rules]]
name = "align"
output = ["align.txt"]
shell = "echo aligned > align.txt"

[[references]]
name = "genome"
output = "refs/genome.idx"
build = "samtools faidx refs/genome.fa"

[references.environment]
conda = "bioconda::samtools=1.21"
docker = "ubuntu:22.04"
"#,
    );

    let text = run(&["env", "list", &wf], dir.path(), &[]);
    assert_text_e026(&text, &["reference genome", "multiple backends", "prefer"]);

    let json = run(&["env", "list", &wf, "--json"], dir.path(), &[]);
    assert_json_e026(
        &json,
        &wf,
        &["reference genome", "multiple backends", "prefer"],
    );
}

#[test]
fn valid_single_backend_and_explicit_prefer_controls_still_list() {
    let dir = tempfile::tempdir().unwrap();

    // Single backend: static selection is `conda` (no host probe).
    let single = write(
        dir.path(),
        "single.oxoflow",
        &single_rule_workflow(r#"conda = "bioconda::samtools=1.21""#),
    );
    let text = run(&["env", "list", &single], dir.path(), &[]);
    assert!(text.status.success(), "{}", stderr(&text));
    assert!(
        stderr(&text).contains("✓ align [conda]"),
        "{}",
        stderr(&text)
    );
    let json = run(&["env", "list", &single, "--json"], dir.path(), &[]);
    assert!(json.status.success(), "{}", stderr(&json));
    let doc: Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(doc["rules"][0]["name"], "align", "{doc}");
    assert_eq!(doc["rules"][0]["backend"], "conda", "{doc}");
    assert!(doc["rules"][0].get("ok").is_none(), "{doc}");
    assert!(doc["rules"][0].get("error").is_none(), "{doc}");

    // Explicit prefer: the first preferred candidate is the listed backend.
    let prefer = write(dir.path(), "prefer.oxoflow", VALID_PREFER_WF);
    let text = run(&["env", "list", &prefer], dir.path(), &[]);
    assert!(text.status.success(), "{}", stderr(&text));
    assert!(
        stderr(&text).contains("✓ align [docker]"),
        "{}",
        stderr(&text)
    );
    let json = run(&["env", "list", &prefer, "--json"], dir.path(), &[]);
    assert!(json.status.success(), "{}", stderr(&json));
    let doc: Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(doc["rules"][0]["backend"], "docker", "{doc}");

    // An operator preference that selects an eligible candidate stays valid.
    let json = run(
        &["env", "list", &prefer, "--json"],
        dir.path(),
        &[("OXO_FLOW_ENV_PREFER", "conda")],
    );
    assert!(json.status.success(), "{}", stderr(&json));
    let doc: Value = serde_json::from_str(&stdout(&json)).unwrap();
    assert_eq!(doc["rules"][0]["backend"], "conda", "{doc}");
}
