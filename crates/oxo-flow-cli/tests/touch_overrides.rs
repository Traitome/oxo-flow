//! `touch` config-override contract and command-aware swallowed-flag
//! diagnostics (issue #1845).
//!
//! - `--arg` takes exactly one token (`KEY=VALUE` or `--KEY=VALUE`); the
//!   space-separated `--KEY VALUE` form is the positional override syntax.
//! - `touch` resolves overrides through the same phase as `run`/`dry-run`,
//!   so both plain `key = "value"` and declarative `key = { default = … }`
//!   `[config]` keys are declared keys.
//! - A command flag swallowed by the trailing overrides positional is
//!   diagnosed against the flag set of the command that was invoked: a
//!   `touch` flag reads "is a touch flag, not a config override", a global
//!   flag says it is global, and only a true run-only flag reads "is a run
//!   flag and is not supported by touch".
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

const WORKFLOW: &str = r#"
[workflow]
name = "touch-overrides"
version = "1.0"

[config]
out_dir = { default = "out", help = "output directory" }
plain = "x"

[[rules]]
name = "step"
input = []
output = ["{config.out_dir}/done.flag"]
shell = "touch {output[0]}"
"#;

/// `--arg` accepts one token per occurrence: `KEY=VALUE` and `--KEY=VALUE`.
/// The space-separated positional form `--KEY VALUE` resolves the same
/// output; `--arg KEY VALUE` (two tokens after `--arg`) is not a form the
/// flag promises — the second token fails as a bare positional.
#[test]
fn touch_arg_takes_one_token_and_space_form_is_positional() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("w.oxoflow"), WORKFLOW).unwrap();

    let (code, _stdout, stderr) =
        run_in(dir.path(), &["touch", "w.oxoflow", "--arg", "out_dir=altD"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(dir.path().join("altD/done.flag").exists(), "{stderr}");

    let (code, _stdout, stderr) = run_in(
        dir.path(),
        &["touch", "w.oxoflow", "--arg", "--out_dir=altC"],
    );
    assert_eq!(code, 0, "{stderr}");
    assert!(dir.path().join("altC/done.flag").exists(), "{stderr}");

    let (code, _stdout, stderr) = run_in(dir.path(), &["touch", "w.oxoflow", "--out_dir", "altE"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(dir.path().join("altE/done.flag").exists(), "{stderr}");

    // The help advertises one token per --arg, so `--arg KEY VALUE` fails
    // with the format error (the trailing bare token is not KEY=VALUE).
    let (code, _stdout, stderr) = run_in(
        dir.path(),
        &["touch", "w.oxoflow", "--arg", "out_dir", "altF"],
    );
    assert_ne!(
        code, 0,
        "--arg with a separate value token must fail: {stderr}"
    );
    assert!(
        stderr.contains("invalid config value format: 'altF'"),
        "expected the KEY=VALUE format error: {stderr}"
    );
    assert!(!dir.path().join("altF/done.flag").exists());
}

/// A plain `key = "value"` `[config]` entry is a declared key for `touch`
/// exactly as it is for `run`: the space form `--plain VALUE` works and
/// `--arg plain=VALUE` does not warn that the key is undeclared.
#[test]
fn touch_treats_plain_config_keys_as_declared() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("w.oxoflow"), WORKFLOW).unwrap();

    let (code, _stdout, stderr) = run_in(dir.path(), &["touch", "w.oxoflow", "--plain", "y"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        !stderr.contains("not a declared [config] key"),
        "plain [config] key is declared, not an unknown override: {stderr}"
    );

    let (code, _stdout, stderr) = run_in(dir.path(), &["touch", "w.oxoflow", "--arg", "plain=z"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        !stderr.contains("not a declared [config] key"),
        "--arg on a plain [config] key must not warn it is undeclared: {stderr}"
    );
}

/// A flag belonging to `touch` itself, placed after the overrides, must be
/// named as a touch flag with a touch-runnable ordering example — never as
/// "a run flag".
#[test]
fn touch_own_flag_after_overrides_names_touch() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("w.oxoflow"), WORKFLOW).unwrap();

    let (code, _stdout, stderr) = run_in(
        dir.path(),
        &["touch", "w.oxoflow", "plain=x", "--workdir", "/tmp"],
    );
    assert_ne!(code, 0);
    assert!(
        stderr.contains("'--workdir' is a touch flag, not a config override"),
        "{stderr}"
    );
    assert!(
        stderr.contains("must come before KEY=VALUE overrides"),
        "{stderr}"
    );
    assert!(
        stderr.contains("oxo-flow touch <workflow.oxoflow> --workdir <WORKDIR>"),
        "the example must use a real touch flag: {stderr}"
    );
    assert!(
        !stderr.contains("--target"),
        "touch has no --target: {stderr}"
    );
    assert!(!stderr.contains("run flag"), "{stderr}");

    // `--arg` is touch's own flag too.
    let (code, _stdout, stderr) = run_in(
        dir.path(),
        &["touch", "w.oxoflow", "plain=x", "--arg", "plain=y"],
    );
    assert_ne!(code, 0);
    assert!(
        stderr.contains("'--arg' is a touch flag, not a config override"),
        "{stderr}"
    );

    // `-r`/`-d` are touch's own shorts.
    let (code, _stdout, stderr) =
        run_in(dir.path(), &["touch", "w.oxoflow", "plain=x", "-r", "step"]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains("'-r' is a touch flag, not a config override"),
        "{stderr}"
    );
    assert!(stderr.contains("-r <RULES>"), "{stderr}");
}

/// A global flag after the overrides says it is global (it is accepted by
/// every command, so it is not a touch or run flag).
#[test]
fn touch_global_flag_after_overrides_says_global() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("w.oxoflow"), WORKFLOW).unwrap();

    let (code, _stdout, stderr) = run_in(dir.path(), &["touch", "w.oxoflow", "plain=x", "--quiet"]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains("'--quiet' is a global flag, not a config override"),
        "{stderr}"
    );
    assert!(
        stderr.contains("must come before KEY=VALUE overrides"),
        "{stderr}"
    );
    assert!(!stderr.contains("run flag"), "{stderr}");
}

/// Only a genuinely run-only flag (`--provenance`) gets the "run flag"
/// message under `touch`; an unknown token stays an unknown argument.
#[test]
fn touch_run_only_flag_keeps_run_flag_message_and_unknown_stays_unknown() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("w.oxoflow"), WORKFLOW).unwrap();

    let (code, _stdout, stderr) = run_in(
        dir.path(),
        &["touch", "w.oxoflow", "plain=x", "--provenance"],
    );
    assert_ne!(code, 0);
    assert!(
        stderr.contains("'--provenance' is a run flag and is not supported by touch"),
        "{stderr}"
    );
    assert!(
        stderr.contains("oxo-flow touch <workflow.oxoflow> --rule <RULES>"),
        "the ordering example must use a touch flag: {stderr}"
    );
    assert!(
        !stderr.contains("--target"),
        "touch has no --target: {stderr}"
    );

    // `--force` is not a run flag (it belongs to init/clean/template):
    // under touch it stays an unknown argument with the KEY=VALUE hint.
    let (code, _stdout, stderr) = run_in(dir.path(), &["touch", "w.oxoflow", "plain=x", "--force"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("unknown argument '--force'"), "{stderr}");
    assert!(!stderr.contains("run flag"), "{stderr}");
}

/// `dry-run` keeps its command-aware messages: a run-only flag is still
/// "not supported by dry-run", and dry-run's own flags (`--ai`,
/// `--resolve-placement`) are misordered dry-run flags — not unknown tokens.
#[test]
fn dry_run_swallowed_flag_messages_stay_command_aware() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("w.oxoflow"), WORKFLOW).unwrap();

    let (code, _stdout, stderr) =
        run_in(dir.path(), &["dry-run", "w.oxoflow", "plain=x", "-j", "2"]);
    assert_ne!(code, 0);
    assert!(stderr.contains("not supported by dry-run"), "{stderr}");

    let (code, _stdout, stderr) = run_in(dir.path(), &["dry-run", "w.oxoflow", "plain=x", "--ai"]);
    assert_ne!(code, 0);
    assert!(
        stderr.contains("'--ai' is a dry-run flag, not a config override"),
        "{stderr}"
    );
}

/// `touch --help` documents the single-token `--arg` contract.
#[test]
fn touch_help_documents_single_token_arg() {
    let dir = tempfile::tempdir().unwrap();
    let (code, stdout, stderr) = run_in(dir.path(), &["touch", "--help"]);
    assert_eq!(code, 0, "{stderr}");
    assert!(
        stdout.contains("one token per --arg"),
        "--arg help must state the single-token contract: {stdout}"
    );
    assert!(
        stdout.contains("the space-separated --KEY VALUE form is the positional override syntax"),
        "--arg help must point at the positional space form: {stdout}"
    );
    assert!(
        !stdout.contains("KEY=VALUE or --KEY VALUE"),
        "the old two-token promise must be gone: {stdout}"
    );
}
