//! Issue #1520 OPT-10: the end-of-run temporary sweep is a measured phase.
//! A fully successful run with `temporary` `output_pattern` producers must
//! (a) emit exactly the `endofrun_sweep` execution event the bench-execution
//! harness parses (`benches/execution/suite.py`), with the whole-phase and
//! discovery-pass durations, and (b) delete + tombstone exactly the
//! producers' chunk instances — the deletion set the sweep's consumer index
//! (and, before it, the brute scan) must agree on.

mod common;
use common::workspace_bin;

use std::fs;
use std::process::Command;
fn oxo_flow_cmd() -> Command {
    Command::new(workspace_bin("oxo-flow"))
}

#[test]
fn endofrun_sweep_event_and_tombstones_on_fanout_temporary_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("tempsweep.oxoflow");
    fs::write(
        &wf,
        r#"[workflow]
name = "tempsweep"
version = "1.0.0"

[config]
parts_dir = "parts"

[[rules]]
name = "split_a"
output_pattern = "{config.parts_dir}/a/chunk_{ia}.txt"
temporary = true
shell = "mkdir -p parts/a; for i in 1 2 3; do echo a$i > parts/a/chunk_$i.txt; done"

[[rules]]
name = "gather_a"
input = ["{config.parts_dir}/a/chunk_{ia}.txt"]
output = ["merged/a_{ia}.txt"]
shell = "cat {input[0]} > {output[0]}"

[[rules]]
name = "split_b"
output_pattern = "{config.parts_dir}/b/chunk_{ib}.txt"
temporary = true
shell = "mkdir -p parts/b; for i in 1 2; do echo b$i > parts/b/chunk_$i.txt; done"

[[rules]]
name = "gather_b"
input = ["{config.parts_dir}/b/chunk_{ib}.txt"]
output = ["merged/b_{ib}.txt"]
shell = "cat {input[0]} > {output[0]}"
"#,
    )
    .unwrap();

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "-j", "1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run must succeed: {stderr}");

    // (a) the phase event: exactly one, with the documented fields.
    let events: Vec<&str> = stderr
        .lines()
        .filter(|line| line.contains("\"event\":\"endofrun_sweep\""))
        .collect();
    assert_eq!(
        events.len(),
        1,
        "exactly one endofrun_sweep event per successful run: {stderr}"
    );
    for field in [
        "\"duration_ms\":",
        "\"discovery_ms\":",
        "\"rules\":",
        "\"temporary_candidates\":2",
        "\"pattern_producers\":2",
        "\"tombstones\":2",
    ] {
        assert!(
            events[0].contains(field),
            "endofrun_sweep event must carry {field}: {}",
            events[0]
        );
    }

    // (b) the deletion set: every recorded chunk instance deleted +
    // tombstoned, every consumer output kept.
    for rel in [
        "parts/a/chunk_1.txt",
        "parts/a/chunk_2.txt",
        "parts/a/chunk_3.txt",
        "parts/b/chunk_1.txt",
        "parts/b/chunk_2.txt",
    ] {
        assert!(
            !dir.path().join(rel).exists(),
            "temporary chunk {rel} must be deleted by the sweep"
        );
    }
    for rel in ["merged/a_1.txt", "merged/a_3.txt", "merged/b_2.txt"] {
        assert!(
            dir.path().join(rel).exists(),
            "consumer output {rel} must survive the sweep"
        );
    }

    let checkpoint = fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap();
    let checkpoint: serde_json::Value = serde_json::from_str(&checkpoint).unwrap();
    let tombstones = checkpoint.get("tombstones").expect("tombstones recorded");
    let split_a = tombstones
        .get("split_a")
        .and_then(|v| v.as_array())
        .expect("split_a tombstone");
    assert_eq!(split_a.len(), 3, "all three split_a instances tombstoned");
    let split_b = tombstones
        .get("split_b")
        .and_then(|v| v.as_array())
        .expect("split_b tombstone");
    assert_eq!(split_b.len(), 2, "both split_b instances tombstoned");

    // The sweep narration names the producers (the same lines the harness
    // README quotes).
    assert!(
        stderr.contains("temporary outputs deleted for 'split_a'"),
        "sweep narration must name the producer: {stderr}"
    );
}
