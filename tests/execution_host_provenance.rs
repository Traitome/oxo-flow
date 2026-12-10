//! Issue #1562: the checkpoint's executing host must name the machine that
//! actually ran work. An all-skipped resume preserves the origin (or an
//! absent legacy value), and fail-fast abort attributes the host that ran
//! the failing rule.

mod common;
use common::workspace_bin;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(dir: &Path, host: &str, args: &[&str]) -> Output {
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(args)
        .current_dir(dir)
        // `process::hostname()` prefers HOSTNAME, so the child CLI records
        // the value this test controls.
        .env("HOSTNAME", host);
    cmd.output().expect("spawn oxo-flow")
}

fn checkpoint(dir: &Path) -> serde_json::Value {
    let text =
        fs::read_to_string(dir.join(".oxo-flow/checkpoint.json")).expect("checkpoint must exist");
    serde_json::from_str(&text).expect("checkpoint must be JSON")
}

fn write_checkpoint(dir: &Path, value: &serde_json::Value) {
    fs::write(
        dir.join(".oxo-flow/checkpoint.json"),
        serde_json::to_vec_pretty(value).unwrap(),
    )
    .unwrap();
}

fn stderr_of(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn all_skipped_resume_does_not_fabricate_a_host_for_a_legacy_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("host.oxoflow"),
        "[workflow]\nname = \"host\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\nshell = \"printf ok > out.txt\"\n",
    )
    .unwrap();

    let first = run(dir.path(), "host-a", &["run", "host.oxoflow"]);
    assert!(first.status.success(), "first run: {}", stderr_of(&first));
    assert_eq!(checkpoint(dir.path())["hostname"], "host-a");

    // Simulate a checkpoint written before host recording existed.
    let mut legacy = checkpoint(dir.path());
    legacy.as_object_mut().unwrap().remove("hostname");
    write_checkpoint(dir.path(), &legacy);

    let second = run(dir.path(), "host-b", &["run", "host.oxoflow"]);
    assert!(
        second.status.success(),
        "second run: {}",
        stderr_of(&second)
    );
    let after_skip = checkpoint(dir.path());
    assert!(
        after_skip.get("hostname").is_none(),
        "an all-skipped pass must not claim it executed on this host: {after_skip}"
    );

    // Removing the declared output forces real execution on a third host.
    fs::remove_file(dir.path().join("out.txt")).unwrap();
    let third = run(dir.path(), "host-c", &["run", "host.oxoflow"]);
    assert!(third.status.success(), "third run: {}", stderr_of(&third));
    assert_eq!(checkpoint(dir.path())["hostname"], "host-c");
}

#[test]
fn fail_fast_abort_attributes_the_host_that_ran_the_failing_rule() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("abort.oxoflow"),
        "[workflow]\nname = \"abort\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"r1\"\noutput = [\"a.txt\"]\nshell = \"printf ok > a.txt\"\n\n[[rules]]\nname = \"r2\"\ninput = [\"a.txt\"]\noutput = [\"b.txt\"]\nshell = \"exit 1\"\n",
    )
    .unwrap();

    let first = run(
        dir.path(),
        "host-a",
        &["run", "abort.oxoflow", "--target", "r1"],
    );
    assert!(first.status.success(), "first run: {}", stderr_of(&first));
    assert_eq!(checkpoint(dir.path())["hostname"], "host-a");

    // r1 is up to date, r2 executes and fails under the default fail-fast
    // policy. The abort must move attribution to the host that ran r2.
    let second = run(dir.path(), "host-b", &["run", "abort.oxoflow"]);
    assert!(!second.status.success(), "r2 must fail");
    assert_eq!(
        checkpoint(dir.path())["hostname"],
        "host-b",
        "fail-fast abort must attribute the host that executed the failing rule"
    );
}

#[test]
fn content_cache_restore_does_not_reattribute_the_executing_host() {
    // A cache restore returns Success without spawning a child. It must not
    // move the checkpoint's executing host to the machine that merely
    // restored the bytes (issue #1562 review).
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("cache.oxoflow"),
        "[workflow]\nname = \"cache\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\ncache_key = \"k\"\nshell = \"printf cached > out.txt\"\n",
    )
    .unwrap();

    let first = run(dir.path(), "host-a", &["run", "cache.oxoflow"]);
    assert!(first.status.success(), "first run: {}", stderr_of(&first));
    assert_eq!(checkpoint(dir.path())["hostname"], "host-a");

    // Force the freshness gate to execute, then let the content cache
    // satisfy the rule without spawning a shell.
    fs::remove_file(dir.path().join("out.txt")).unwrap();
    let second = run(dir.path(), "host-b", &["run", "cache.oxoflow"]);
    assert!(
        second.status.success(),
        "second run: {}",
        stderr_of(&second)
    );
    let second_stderr = stderr_of(&second);
    assert!(
        second_stderr.contains("restored from content cache"),
        "the second run must actually restore from cache: {second_stderr}"
    );
    assert_eq!(
        checkpoint(dir.path())["hostname"],
        "host-a",
        "a cache restore must not claim host-b executed the rule"
    );
}

#[test]
fn spawn_failure_does_not_attribute_the_executing_host() {
    // A rule whose shell cannot be spawned ran nothing on this machine, so
    // the failed run must not record host-b as the executing host.
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("spawn.oxoflow"),
        "[workflow]\nname = \"spawn\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\nshell = \"printf ok > out.txt\"\n",
    )
    .unwrap();

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "spawn.oxoflow"])
        .current_dir(dir.path())
        .env("HOSTNAME", "host-b")
        // Neither bash nor the sh fallback can resolve under this PATH.
        .env("PATH", "/nonexistent-oxo-flow-spawn-test");
    let output = cmd.output().expect("spawn oxo-flow");
    assert!(
        !output.status.success(),
        "the rule shell must fail to spawn"
    );
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("failed to spawn"),
        "expected a spawn error, got: {stderr}"
    );

    let checkpoint_path = dir.path().join(".oxo-flow/checkpoint.json");
    if checkpoint_path.exists() {
        let after = checkpoint(dir.path());
        assert!(
            after.get("hostname").is_none(),
            "a failed spawn must not attribute host-b: {after}"
        );
    }
}
