//! Capacity-level local GPU concurrency pool (issue #1486 D1) — CLI contract.
//!
//! `--max-gpus N` / `OXO_FLOW_MAX_GPUS=N` admits at most N GPU units across
//! concurrently running rules; `0` keeps the historical metadata-only
//! behavior, and an explicit `--max-gpus 0` overrides a set env (the
//! documented opt-out). A malformed env value is a hard error on the LOCAL
//! path (a typo never silently disables the cap); a cluster profile ignores
//! both surfaces with a warning without parsing the value.
//!
//! Overlap is detected with START/END **marker files**, not wall-clock
//! assertions: each GPU rule refuses to start when a peer's marker exists,
//! creates its own, waits long enough for a concurrently dispatched peer to
//! create its marker, then requires that exactly one marker exists. Under a
//! capacity of 1 the run can only succeed if the pool serialized the rules.

use std::path::{Path, PathBuf};
use std::process::Command;

/// One GPU rule's shell: marker-overlap detector + declared output.
///
/// `own` is the marker this rule creates; every `peer` marker is checked
/// before and after the settle window. Exit 41 = a peer was already running
/// at start; exit 42 = more than one marker existed during the window.
fn gpu_shell(own: &str, peers: &[&str], output: &str) -> String {
    let peer_check = peers
        .iter()
        .map(|peer| format!("if [ -e {peer} ]; then exit 41; fi; "))
        .collect::<String>();
    let all_markers = peers
        .iter()
        .copied()
        .chain(std::iter::once(own))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "set -eu; {peer_check}: > {own}; sleep 0.15; \
         count=$(ls {all_markers} 2>/dev/null | wc -l); \
         if [ \"$count\" -ne 1 ]; then exit 42; fi; \
         rm -f {own}; echo done > {output}"
    )
}

/// Two GPU rules (one `resources.gpu`, one `gpu_spec.count`-only) plus a
/// CPU-only rule that the GPU cap must not block.
fn gpu_workflow() -> String {
    let gpu_a = gpu_shell("running_gpu_a", &["running_gpu_b"], "gpu_a.txt");
    let gpu_b = gpu_shell("running_gpu_b", &["running_gpu_a"], "gpu_b.txt");
    format!(
        r#"
[workflow]
name = "gpu-capacity"

[[rules]]
name = "gpu_a"
output = ["gpu_a.txt"]
shell = '{gpu_a}'

[rules.resources]
gpu = 1

[[rules]]
name = "gpu_b"
output = ["gpu_b.txt"]
shell = '{gpu_b}'

[rules.resources.gpu_spec]
count = 1

[[rules]]
name = "cpu_only"
output = ["cpu_only.txt"]
shell = "echo cpu > cpu_only.txt"
"#
    )
}

/// A rendezvous workflow: every GPU rule creates its marker and waits
/// (bounded at ~5 s) until ALL peer markers exist, then succeeds. Under
/// `-j >= rules` with enforcement OFF they all run concurrently and finish
/// almost immediately; a cap that wrongly blocks any of them makes the first
/// rule exhaust the deadline and fail. This is the positive-concurrency
/// fixture for "0 = unset, not a capacity of zero".
fn barrier_workflow(rules: usize) -> String {
    let markers: Vec<String> = (0..rules)
        .map(|index| format!("barrier_gpu_{index}"))
        .collect();
    let mut blocks = Vec::new();
    for index in 0..rules {
        let peers: Vec<String> = markers
            .iter()
            .enumerate()
            .filter(|(peer, _)| *peer != index)
            .map(|(_, marker)| format!("[ ! -e {marker} ]"))
            .collect();
        let wait_condition = peers.join(" || ");
        let shell = format!(
            "set -eu; : > {own}; i=0; while {wait_condition}; do \
             i=$((i+1)); [ \"$i\" -ge 100 ] && exit 44; sleep 0.05; done; \
             echo done > barrier_{index}.txt",
            own = markers[index]
        );
        blocks.push(format!(
            "[[rules]]\nname = \"gpu_{index}\"\noutput = [\"barrier_{index}.txt\"]\n\
             shell = '{shell}'\n\n[rules.resources]\ngpu = 1\n"
        ));
    }
    format!(
        "[workflow]\nname = \"gpu-barrier\"\n\n{}",
        blocks.join("\n")
    )
}

fn oxo() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_oxo-flow"));
    // Hermetic: never inherit an operator's cap, log filter, or AI config.
    cmd.env_remove("OXO_FLOW_MAX_GPUS")
        .env_remove("RUST_LOG")
        .env("NO_COLOR", "1");
    cmd
}

fn run_in(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = oxo();
    cmd.args(args).current_dir(dir);
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output().expect("spawn oxo-flow")
}

fn write_workflow(dir: &Path) -> PathBuf {
    let path = dir.join("wf.oxoflow");
    std::fs::write(&path, gpu_workflow()).unwrap();
    path
}

fn assert_outputs(dir: &Path) {
    for file in ["gpu_a.txt", "gpu_b.txt", "cpu_only.txt"] {
        assert!(
            dir.join(file).exists(),
            "{file} was not produced — a GPU rule failed its overlap check"
        );
    }
}

#[test]
fn max_gpus_one_serializes_gpu_rules_and_leaves_cpu_rules_free() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path());
    let out = run_in(
        dir.path(),
        &[
            "run",
            "wf.oxoflow",
            "-j",
            "3",
            "--max-gpus",
            "1",
            "--no-report-snapshot",
        ],
        &[],
    );
    assert!(
        out.status.success(),
        "a capacity-1 run must serialize the GPU rules:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_outputs(dir.path());
}

#[test]
fn env_max_gpus_is_honored_when_the_flag_is_absent() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path());
    let out = run_in(
        dir.path(),
        &["run", "wf.oxoflow", "-j", "3", "--no-report-snapshot"],
        &[("OXO_FLOW_MAX_GPUS", "1")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "OXO_FLOW_MAX_GPUS=1 must enforce the same capacity as --max-gpus 1:\n{stderr}"
    );
    assert!(
        !stderr.contains("GPU is metadata on the local path"),
        "the env-enabled pool must suppress the metadata advisory:\n{stderr}"
    );
    assert_outputs(dir.path());
}

#[test]
fn explicit_zero_flag_overrides_a_set_env() {
    // env=1 + `--max-gpus 0` → OFF. The three-rule rendezvous is the proof:
    // with a capacity of 1 the first rule would wait for peers that can never
    // start and exit 44; with enforcement off all three run concurrently.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("wf.oxoflow"), barrier_workflow(3)).unwrap();
    let out = run_in(
        dir.path(),
        &[
            "run",
            "wf.oxoflow",
            "-j",
            "4",
            "--max-gpus",
            "0",
            "--no-report-snapshot",
        ],
        &[("OXO_FLOW_MAX_GPUS", "1")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "an explicit --max-gpus 0 must override OXO_FLOW_MAX_GPUS=1 so the \
         rules run concurrently:\n{stderr}"
    );
    assert!(
        stderr.contains("GPU is metadata on the local path"),
        "forcing the cap off must restore the metadata advisory:\n{stderr}"
    );
}

#[test]
fn flag_two_wins_over_env_one() {
    // flag 2 + env 1 → 2. The two-rule rendezvous deadlocks (then fails at
    // the deadline) under a capacity of 1, so success proves the flag won.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("wf.oxoflow"), barrier_workflow(2)).unwrap();
    let out = run_in(
        dir.path(),
        &[
            "run",
            "wf.oxoflow",
            "-j",
            "2",
            "--max-gpus",
            "2",
            "--no-report-snapshot",
        ],
        &[("OXO_FLOW_MAX_GPUS", "1")],
    );
    assert!(
        out.status.success(),
        "--max-gpus 2 must win over OXO_FLOW_MAX_GPUS=1 (capacity 1 would \
         deadlock the rendezvous):\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn cli_flag_wins_over_a_malformed_env_value() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path());
    // The CLI explicitly chose a capacity; the env typo must not even be
    // read (and must certainly not fail the run).
    let out = run_in(
        dir.path(),
        &[
            "run",
            "wf.oxoflow",
            "-j",
            "3",
            "--max-gpus",
            "1",
            "--no-report-snapshot",
        ],
        &[("OXO_FLOW_MAX_GPUS", "not-a-number")],
    );
    assert!(
        out.status.success(),
        "--max-gpus must win over OXO_FLOW_MAX_GPUS:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_outputs(dir.path());
}

#[test]
fn malformed_env_max_gpus_is_a_hard_error_before_any_rule_runs() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path());
    for bad in ["two", "-1"] {
        let out = run_in(
            dir.path(),
            &["run", "wf.oxoflow", "--no-report-snapshot"],
            &[("OXO_FLOW_MAX_GPUS", bad)],
        );
        assert!(
            !out.status.success(),
            "OXO_FLOW_MAX_GPUS={bad:?} must fail closed"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("OXO_FLOW_MAX_GPUS"),
            "the error must name the variable: {stderr}"
        );
        assert!(
            stderr.contains("non-negative integer"),
            "the error must state the accepted shape: {stderr}"
        );
        assert!(
            !dir.path().join("gpu_a.txt").exists(),
            "no rule may run after a malformed capacity"
        );
    }
}

#[test]
fn malformed_flag_is_a_usage_error() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path());
    // The flag parses as a u32, so clap rejects a non-number or a negative
    // value before any engine work — the same fail-closed posture as the env.
    for bad in ["abc", "-1"] {
        let out = run_in(dir.path(), &["run", "wf.oxoflow", "--max-gpus", bad], &[]);
        assert!(!out.status.success(), "--max-gpus {bad:?} must be rejected");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("--max-gpus"),
            "the error must name the flag: {stderr}"
        );
    }
}

/// `0` means enforcement OFF, not "a capacity of zero": under `-j 4` the
/// three-rule rendezvous only completes when all three GPU rules are admitted
/// concurrently. A zero-capacity interpretation would serialize them and the
/// first would exit 44 at its deadline.
fn assert_zero_is_unset(args: &[&str], envs: &[(&str, &str)]) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("wf.oxoflow"), barrier_workflow(3)).unwrap();
    let out = run_in(dir.path(), args, envs);
    assert!(
        out.status.success(),
        "zero capacity must mean unset (all three GPU rules ran concurrently):\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn zero_means_unset_not_a_zero_capacity() {
    assert_zero_is_unset(
        &[
            "run",
            "wf.oxoflow",
            "-j",
            "4",
            "--max-gpus",
            "0",
            "--no-report-snapshot",
        ],
        &[],
    );
    assert_zero_is_unset(
        &["run", "wf.oxoflow", "-j", "4", "--no-report-snapshot"],
        &[("OXO_FLOW_MAX_GPUS", "0")],
    );
}
