//! Undeclared `--arg KEY=VALUE` / override warning truthfulness (issue #1835).
//!
//! The override value IS recorded in the effective config, the checkpoint
//! `config_snapshot`, and a lockfile, and it participates in drift and
//! `--locked` verification. The warning must say so instead of claiming the
//! override "changes nothing".
use std::path::Path;
use std::process::Command;

fn oxo() -> Command {
    Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
}

fn run_in(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = oxo().args(args).current_dir(dir).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

const PLAIN_WORKFLOW: &str = r#"
[workflow]
name = "override-warning"
version = "1.0"

[config]
plain = "v1"

[[rules]]
name = "a"
shell = "echo {config.plain} > a.txt"
"#;

/// The undeclared override warning says the value is recorded in the config
/// snapshot (and lockfile) and shows as drift — never "It changes nothing".
#[test]
fn undeclared_override_warning_is_truthful_and_drift_follows() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("w.oxoflow"), PLAIN_WORKFLOW).unwrap();

    let (code, _stdout, stderr) = run_in(dir.path(), &["run", "w.oxoflow", "--arg", "foo=bar"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stderr.contains("override 'foo'"),
        "the undeclared override must warn: {stderr}"
    );
    assert!(
        stderr.contains("config snapshot") && stderr.contains("drift"),
        "the warning must say the value is recorded and can show as drift: {stderr}"
    );
    assert!(
        !stderr.to_lowercase().contains("changes nothing"),
        "the warning must not claim the override changes nothing: {stderr}"
    );

    // Proof the warning is truthful: the value landed in the checkpoint's
    // config snapshot, and the next run WITHOUT the arg reports config drift
    // naming the key.
    let checkpoint = std::fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json"))
        .expect("checkpoint written");
    let doc: serde_json::Value = serde_json::from_str(&checkpoint).unwrap();
    assert_eq!(
        doc["config_snapshot"]["foo"], "bar",
        "the undeclared override is snapshotted: {doc}"
    );

    let (code, _stdout, stderr) = run_in(dir.path(), &["run", "w.oxoflow"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stderr.contains("Config drift") && stderr.contains("foo"),
        "dropping the override later shows as config drift: {stderr}"
    );
}

/// A key the workflow references as `{config.foo}` but never declares is a
/// documented escape hatch (issue #62) — it must stay silent.
#[test]
fn referenced_undeclared_override_does_not_warn() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("w.oxoflow"),
        r#"
[workflow]
name = "override-referenced"
version = "1.0"

[[rules]]
name = "a"
shell = "echo {config.foo} > a.txt"
"#,
    )
    .unwrap();

    let (code, _stdout, stderr) = run_in(dir.path(), &["run", "w.oxoflow", "--arg", "foo=bar"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        !stderr.contains("override 'foo'"),
        "a referenced key is used and must not warn: {stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt"))
            .unwrap()
            .trim(),
        "bar"
    );
}
