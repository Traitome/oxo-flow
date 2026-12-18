//! Issue #1605: explicit environment backend priority/fallback
//! (`environment.prefer`, `[cluster] environment_prefer`, `OXO_FLOW_ENV_PREFER`),
//! E026 ambiguity validation, capability preflight, and selected-backend
//! provenance.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

fn write(dir: &Path, name: &str, body: &str) {
    fs::write(dir.join(name), body).unwrap();
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// A workflow declaring two non-equivalent backends with an explicit
/// `prefer` order (docker first, conda fallback).
const PREFER_WF: &str = r#"
[workflow]
name = "prefer"
version = "1.0"

[[rules]]
name = "align"
environment = { conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04", prefer = ["docker", "conda"] }
output = ["align.txt"]
shell = "echo aligned > align.txt"
"#;

/// Same two backends without a `prefer` order: ambiguous, E026.
const AMBIGUOUS_WF: &str = r#"
[workflow]
name = "ambiguous"
version = "1.0"

[[rules]]
name = "align"
environment = { conda = "bioconda::samtools=1.21", docker = "ubuntu:22.04" }
output = ["align.txt"]
shell = "echo aligned > align.txt"
"#;

/// A rule whose author `prefer` selects the always-available system backend:
/// deterministic execution on every host.
const SYSTEM_FALLBACK_WF: &str = r#"
[workflow]
name = "sysfallback"
version = "1.0"

[[rules]]
name = "r"
environment = { conda = "bioconda::samtools=1.21", prefer = ["system"] }
output = ["out.txt"]
shell = "echo ok > out.txt"
"#;

#[test]
fn validate_reports_selected_backend_and_candidates() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", PREFER_WF);

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], true, "{v}");
    let envs = v["environments"].as_array().expect("environments array");
    assert_eq!(envs.len(), 1, "{v}");
    assert_eq!(envs[0]["rule"], "align");
    assert_eq!(envs[0]["backend"], "docker");
    assert_eq!(
        envs[0]["candidates"],
        serde_json::json!(["docker", "conda"])
    );

    // Human output shows the selection summary and the priority order.
    let out = oxo()
        .args(["validate", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("environments: docker=1"), "{err}");
    assert!(
        err.contains("align: docker (candidates: docker, conda)"),
        "{err}"
    );
}

#[test]
fn ambiguous_multi_backend_without_prefer_fails_validate_dry_run_and_run() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", AMBIGUOUS_WF);

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "validate must reject E026");
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["valid"], false, "{v}");
    assert!(
        v["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["code"] == "E026"),
        "E026 must be reported: {v}"
    );

    // The same gate fails closed at plan time for dry-run and run — never
    // silently pick a backend by source order.
    for cmd in ["dry-run", "run"] {
        let out = oxo()
            .args([cmd, "w.oxoflow"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{cmd} must reject the ambiguous spec"
        );
        let err = stderr(&out);
        assert!(
            err.contains("ambiguous environment backend"),
            "{cmd}: {err}"
        );
        assert!(err.contains("prefer"), "{cmd}: {err}");
    }
    assert!(!dir.path().join("align.txt").exists());
}

#[test]
fn dry_run_shows_resolver_selected_backend_and_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", PREFER_WF);
    // Empty PATH: no host backend binary is discoverable, so the resolver
    // falls back to the declared priority order deterministically.
    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("PATH", empty.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment"], "docker", "{v}");
    assert_eq!(
        v["plan"][0]["environment_candidates"],
        serde_json::json!(["docker", "conda"]),
        "{v}"
    );
    assert_eq!(v["rules"][0]["environment"], "docker", "{v}");
    assert_eq!(
        v["rules"][0]["environment_candidates"],
        serde_json::json!(["docker", "conda"]),
        "{v}"
    );

    // Human listing names the selected backend and candidate order.
    let out = oxo()
        .args(["dry-run", "w.oxoflow"])
        .env("PATH", empty.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("env=docker (candidates: docker, conda)"),
        "{err}"
    );
}

#[test]
fn operator_override_reorders_and_restricts_validation_and_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", PREFER_WF);

    let out = oxo()
        .args(["validate", "--json", "w.oxoflow"])
        .env("OXO_FLOW_ENV_PREFER", "conda")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["environments"][0]["backend"], "conda", "{v}");
    assert_eq!(
        v["environments"][0]["candidates"],
        serde_json::json!(["conda"]),
        "{v}"
    );

    let out = oxo()
        .args(["dry-run", "w.oxoflow", "--json"])
        .env("OXO_FLOW_ENV_PREFER", "conda")
        .env("PATH", empty.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v: serde_json::Value = serde_json::from_str(&stdout(&out)).unwrap();
    assert_eq!(v["plan"][0]["environment"], "conda", "{v}");
    assert!(v["plan"][0].get("environment_candidates").is_none(), "{v}");

    // An invalid operator list is rejected with the variable named.
    let out = oxo()
        .args(["dry-run", "w.oxoflow"])
        .env("OXO_FLOW_ENV_PREFER", "bogus")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("OXO_FLOW_ENV_PREFER"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn run_preflight_fails_closed_when_no_candidate_is_usable() {
    let dir = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", PREFER_WF);

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("PATH", empty.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "run must fail before executing rules"
    );
    let err = stderr(&out);
    assert!(
        err.contains("no usable environment backend among [docker, conda]"),
        "{err}"
    );
    assert!(err.contains("docker: docker is not installed"), "{err}");
    assert!(err.contains("conda: conda is not installed"), "{err}");
    assert!(err.contains("no rules were run"), "{err}");
    assert!(err.contains("candidates = [docker, conda]"), "{err}");
    assert!(!dir.path().join("align.txt").exists());
}

#[test]
fn run_records_selected_backend_in_checkpoint_and_report() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", SYSTEM_FALLBACK_WF);

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(dir.path().join("out.txt").exists());

    let ck_path = dir.path().join(".oxo-flow/checkpoint.json");
    let ck: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&ck_path).unwrap()).unwrap();
    assert_eq!(ck["rule_runs"]["r"]["selected_backend"], "system", "{ck}");

    // The report's provenance section names the actually selected backend.
    let out = oxo()
        .args(["report", "w.oxoflow", "-f", "json", "-o", "-"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let report = stdout(&out);
    assert!(
        report.contains("Selected backend r"),
        "report must record the selected backend: {report}"
    );
}

#[test]
fn switching_operator_prefer_invalidates_completed_rule() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "w.oxoflow", SYSTEM_FALLBACK_WF);

    let out = oxo()
        .args(["run", "w.oxoflow"])
        .env("OXO_FLOW_ENV_PREFER", "system")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));

    let dry = |prefer: &str| -> serde_json::Value {
        let out = oxo()
            .args(["dry-run", "w.oxoflow", "--json"])
            .env("OXO_FLOW_ENV_PREFER", prefer)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        serde_json::from_str(&stdout(&out)).unwrap()
    };

    // Same preference: the completed rule is reused.
    let same = dry("system");
    assert_eq!(same["plan"][0]["status"], "skip", "{same}");

    // Different operator preference changes the resolved backend selection,
    // so the rule is invalidated like any other environment change.
    let changed = dry("system,conda");
    assert!(
        changed["plan"][0]["status"] != "skip",
        "backend switch must invalidate the completed rule: {changed}"
    );
}
