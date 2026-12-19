//! Issue #118: failed rules must not leave partial outputs behind, and
//! pre-existing files at declared output paths move aside recoverably
//! (`<name>.oxo-failed`) so they cannot block the scheduled re-execution
//! (issue #756).

mod common;
use common::workspace_bin;

use std::fs;
use std::process::Command;
fn oxo_flow_cmd() -> Command {
    Command::new(workspace_bin("oxo-flow"))
}

/// A failed rule's partial outputs must not make the next run treat it as
/// up-to-date. Run 1 fails after writing a partial output; run 2 (with the
/// gate enabled so the shell can succeed) must EXECUTE the rule instead of
/// skipping it, and must not keep the stale partial content.
#[test]
fn failed_rule_outputs_are_invalidated_and_rerun() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("fail-once.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"fail-once\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\nshell = \"if [ -f ok.flag ]; then echo done > {output}; else echo partial > {output}; exit 1; fi\"\n",
    )
    .unwrap();

    let run1 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!run1.status.success(), "run 1 must fail");
    assert!(
        !dir.path().join("out.txt").exists(),
        "the failed run must not leave partial outputs behind"
    );

    // Let the same shell succeed from now on.
    fs::write(dir.path().join("ok.flag"), b"").unwrap();

    let run2 = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run2.status.success(),
        "run 2 must succeed: {}",
        String::from_utf8_lossy(&run2.stderr)
    );
    let stderr2 = String::from_utf8_lossy(&run2.stderr);
    assert!(
        stderr2.contains("1 succeeded"),
        "the failed rule must re-execute, not skip on stale outputs: {stderr2}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "done\n",
        "the re-executed rule must produce fresh content"
    );
}

/// A failed run moves untouched pre-existing files at declared output
/// paths aside (recoverably) instead of leaving them to block the
/// re-execution the recorded failure schedules (issue #756): the retry
/// used to die inside the script with `File exists`.
#[test]
fn failed_rule_moves_untouched_preexisting_outputs_aside() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("preserve.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"preserve\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\nshell = \"exit 1\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("out.txt"), b"user-data").unwrap();

    // --rerun forces execution past the freshness gate; the rule then
    // fails without touching the file.
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--rerun"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!run.status.success());
    assert!(
        !dir.path().join("out.txt").exists(),
        "the stale output must leave the declared path"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt.oxo-failed")).unwrap(),
        "user-data",
        "the moved-aside output stays recoverable byte-identical"
    );
}

/// A pre-existing output that a failed rule MODIFIES is moved aside as
/// `<name>.oxo-failed` (recoverable) instead of being silently destroyed —
/// and the freshness gate then re-runs the rule on the next attempt.
#[test]
fn failed_rule_moves_aside_modified_preexisting_output() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("modify.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"modify\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"gen\"\noutput = [\"out.txt\"]\nshell = \"echo corrupt > {output}; exit 1\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("out.txt"), b"user-data").unwrap();

    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--rerun"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!run.status.success());
    assert!(
        !dir.path().join("out.txt").exists(),
        "the modified pre-existing output must not sit at its declared path"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt.oxo-failed")).unwrap(),
        "corrupt\n",
        "the failed content must be preserved for recovery"
    );
}

// ── Issue #1630: stale `running`-set checkpoints (SIGKILL shape) ─────────

const STALE_RUNNING_CHAIN: &str = r#"[workflow]
name = "stale-running"
version = "1.0.0"

[[rules]]
name = "producer"
input = ["in.txt"]
output = ["a.txt"]
shell = "echo producer >> exec.log; cat in.txt > {output}"

[[rules]]
name = "consumer"
input = ["a.txt"]
output = ["b.txt"]
shell = "echo consumer >> exec.log; cat {input[0]} > {output}"
"#;

fn write_stale_running_chain(dir: &std::path::Path) -> std::path::PathBuf {
    let wf = dir.join("wf.oxoflow");
    fs::write(&wf, STALE_RUNNING_CHAIN).unwrap();
    fs::write(dir.join("in.txt"), "v1\n").unwrap();
    wf
}

fn run_chain(dir: &std::path::Path, wf: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut cmd = oxo_flow_cmd();
    cmd.args(["run", wf.to_str().unwrap()]).args(args);
    cmd.current_dir(dir).output().unwrap()
}

fn read_json(path: &std::path::Path) -> serde_json::Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn write_json(path: &std::path::Path, value: &serde_json::Value) {
    fs::write(path, serde_json::to_string_pretty(value).unwrap()).unwrap();
}

/// The real local SIGKILL shape: `running` set only — no `completed_rules`
/// entry and NO `rule_runs` record for the killed rule. The partially
/// written output (`a.txt`) sits fresh on disk. A restarted `run` must
/// re-execute the producer and its downstream consumer instead of skipping
/// the producer as "outputs up-to-date" and feeding partial data downstream.
#[test]
fn running_only_checkpoint_reruns_producer_and_downstream() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_stale_running_chain(dir.path());
    let first = run_chain(dir.path(), &wf, &[]);
    assert!(
        first.status.success(),
        "baseline run failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );

    // Simulate a crash mid-producer on a fresh run: clear every terminal
    // record (including rule_runs — the local scheduler never writes one)
    // and leave only the spawn-time running marker.
    let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
    let mut ck = read_json(&cp_path);
    ck["completed_rules"] = serde_json::json!([]);
    ck["failed_rules"] = serde_json::json!([]);
    ck["benchmarks"] = serde_json::json!({});
    ck["rule_runs"] = serde_json::json!({});
    for map in [
        "input_manifests",
        "output_manifests",
        "skipped_attempts",
        "resource_usage",
        "when_verdicts",
    ] {
        if ck.get(map).is_some() {
            ck[map] = serde_json::json!({});
        }
    }
    ck["running"] = serde_json::json!(["producer"]);
    write_json(&cp_path, &ck);

    // Reset side effects: fresh partial output for the producer, a stale
    // consumer output older than that partial, and an empty exec log.
    fs::write(dir.path().join("exec.log"), "").unwrap();
    fs::write(dir.path().join("b.txt"), "old\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(dir.path().join("a.txt"), "partial\n").unwrap();

    // Preview: producer is Interrupted (not fresh-skip); consumer cascades.
    let dry = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    let rule_status = |name: &str| -> String {
        plan["checkpoint_preview"]["plan"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing from preview plan"))["status"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        rule_status("producer"),
        "run-interrupted",
        "a running-only rule must never preview as fresh-skip: {plan}"
    );
    assert_eq!(rule_status("consumer"), "run-cascaded");

    // Execute: both rules re-run, consumer reads the rebuilt producer output.
    let second = run_chain(dir.path(), &wf, &[]);
    assert!(
        second.status.success(),
        "restart failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("exec.log")).unwrap(),
        "producer\nconsumer\n",
        "producer and downstream must both re-execute"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "v1\n",
        "producer must rebuild its partial output"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("b.txt")).unwrap(),
        "v1\n",
        "consumer must not run on the partial producer output"
    );

    // The interrupted marker and stale running mark are both resolved.
    let after = read_json(&cp_path);
    assert!(
        after
            .get("running")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "running set must be cleared after re-execution: {after}"
    );
    assert!(
        after
            .get("interrupted_rules")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "interrupted marker must clear on terminal completion: {after}"
    );
}

/// A killed `--rerun` (or any interrupted re-execution) can leave an older
/// completion record behind alongside the `running` marker. The next plain
/// `run` must invalidate the interrupted rule AND its completed downstream,
/// not pre-skip them as already complete.
#[test]
fn running_marker_on_completed_rules_invalidates_completed_downstream() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_stale_running_chain(dir.path());
    let first = run_chain(dir.path(), &wf, &[]);
    assert!(
        first.status.success(),
        "baseline run failed: {}",
        String::from_utf8_lossy(&first.stderr)
    );

    // Keep the completed records and add the in-flight marker: the shape a
    // `run --rerun` leaves when SIGKILLed mid-producer.
    let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
    let mut ck = read_json(&cp_path);
    ck["running"] = serde_json::json!(["producer"]);
    write_json(&cp_path, &ck);
    fs::write(dir.path().join("exec.log"), "").unwrap();
    fs::write(dir.path().join("b.txt"), "old\n").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(dir.path().join("a.txt"), "partial\n").unwrap();

    let second = run_chain(dir.path(), &wf, &[]);
    assert!(
        second.status.success(),
        "restart failed: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        stderr.contains("interrupted") && stderr.contains("consumer"),
        "restart must narrate the invalidated downstream closure:\n{stderr}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("exec.log")).unwrap(),
        "producer\nconsumer\n",
        "completed downstream must be invalidated and re-run with the producer"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("b.txt")).unwrap(),
        "v1\n"
    );
}

/// Issue #1630 review must-fix 2: a stale running/interrupted marker for a
/// rule skipped by a `when` gate is a terminal skip and must be cleared, not
/// persisted forever (status/wait/resume must not see a phantom running rule).
#[test]
fn stale_running_marker_cleared_when_rule_is_when_gated_off() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"when-off\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"a\"\nwhen = \"false\"\noutput = [\"a.txt\"]\n\
         shell = \"echo a > {output}\"\n",
    )
    .unwrap();
    let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
    fs::create_dir_all(cp_path.parent().unwrap()).unwrap();
    let checkpoint = serde_json::json!({
        "completed_rules": [],
        "failed_rules": [],
        "benchmarks": {},
        "workflow_path": wf.display().to_string(),
        "running": ["a"],
        "rule_runs": {
            "a": {"status": "running", "command": "echo a > a.txt", "stderr_tail": "log", "stdout_tail": ""}
        },
    });
    write_json(&cp_path, &checkpoint);

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "when-false run must succeed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let after = read_json(&cp_path);
    assert!(
        after
            .get("running")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "run must not leave the when-skipped rule running: {after}"
    );
    assert!(
        after
            .get("interrupted_rules")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "terminal when-false skip must clear the durable interrupted marker: {after}"
    );
    assert_eq!(
        after["rule_runs"]["a"]["status"], "skipped",
        "nonterminal rule_runs must be resolved to terminal skipped: {after}"
    );
    assert_eq!(
        after["rule_runs"]["a"]["skip_reason"], "condition evaluated to false",
        "resolved skip preserves the verdict reason: {after}"
    );
    assert_eq!(
        after["rule_runs"]["a"]["command"], "echo a > a.txt",
        "resolution preserves execution history: {after}"
    );
    assert_eq!(
        after["rerun_required"],
        serde_json::json!(["a"]),
        "skipped interrupted rule keeps the durable rerun veto: {after}"
    );

    let status = oxo_flow_cmd()
        .args([
            "status",
            "--workdir",
            dir.path().to_str().unwrap(),
            "--json",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(status.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        doc.get("running").is_none(),
        "status must not report the skipped rule as running: {doc}"
    );
}

/// Issue #1630 review must-fix 3: a stale running/interrupted marker for a
/// rule that no longer exists in the expanded workflow is pruned instead of
/// lingering as phantom running state, and the load narration no longer
/// promises a re-run that cannot happen.
#[test]
fn stale_marker_for_removed_rule_is_pruned() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"removed-rule\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"a\"\noutput = [\"a.txt\"]\n\
         shell = \"echo a > {output}\"\n",
    )
    .unwrap();
    let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
    fs::create_dir_all(cp_path.parent().unwrap()).unwrap();
    let checkpoint = serde_json::json!({
        "completed_rules": [],
        "failed_rules": [],
        "benchmarks": {},
        "workflow_path": wf.display().to_string(),
        "running": ["gone"],
        "interrupted_rules": ["gone2"],
        "rule_runs": {
            "gone2": {"status": "pending", "command": "echo gone2 > gone2.txt"},
            "gone3": {"status": "running", "command": "echo gone3 > gone3.txt"}
        },
    });
    write_json(&cp_path, &checkpoint);

    let out = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "run must succeed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("dropped 3 stale interrupted markers")
            && stderr.contains("gone")
            && stderr.contains("gone2")
            && stderr.contains("gone3")
            && !stderr.contains("died with it and will re-run"),
        "removed-rule markers must be pruned without a phantom re-run promise:\n{stderr}"
    );
    let after = read_json(&cp_path);
    assert!(
        after
            .get("running")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "removed rule must not remain in running: {after}"
    );
    assert!(
        after
            .get("interrupted_rules")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "removed rule's interrupted marker must be pruned: {after}"
    );
    for (rule, command) in [
        ("gone2", "echo gone2 > gone2.txt"),
        ("gone3", "echo gone3 > gone3.txt"),
    ] {
        assert_eq!(
            after["rule_runs"][rule]["status"], "skipped",
            "removed rule's nonterminal rule_runs must be resolved: {after}"
        );
        assert_eq!(
            after["rule_runs"][rule]["skip_reason"], "rule removed from the current workflow",
            "resolved skip carries the prune reason: {after}"
        );
        assert_eq!(
            after["rule_runs"][rule]["command"], command,
            "resolution preserves execution history: {after}"
        );
    }
    assert_eq!(
        after["rerun_required"],
        serde_json::json!(["gone", "gone2", "gone3"]),
        "resolved removed-rule markers keep the durable rerun veto: {after}"
    );
    assert_eq!(fs::read_to_string(dir.path().join("a.txt")).unwrap(), "a\n");

    let status = oxo_flow_cmd()
        .args([
            "status",
            "--workdir",
            dir.path().to_str().unwrap(),
            "--json",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(status.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        doc.get("running").is_none(),
        "status must not report the removed rule: {doc}"
    );
}

/// Issue #1630 re-review must-fix 1: a `--samples` pilot/subset run must NOT
/// prune interrupted markers for configured instances excluded from the
/// selection. Otherwise a crash on instance `b`, a pilot on `--samples
/// first:1`, and a full scale-up would trust `b`'s partial output as
/// up-to-date and skip its re-execution.
#[test]
fn samples_pilot_run_preserves_interrupted_marker_for_unselected_instance() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("data")).unwrap();
    fs::create_dir_all(dir.path().join("res")).unwrap();
    fs::write(dir.path().join("data/a.txt"), "A\n").unwrap();
    fs::write(dir.path().join("data/b.txt"), "B-DONE\n").unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"sample-pilot\"\nversion = \"1.0.0\"\n\
         sample_pattern = \"data/{sample}.txt\"\n\n\
         [[rules]]\nname = \"count\"\ninput = [\"data/{sample}.txt\"]\n\
         output = [\"res/{sample}.count\"]\n\
         shell = \"mkdir -p res && cat {input} > {output}\"\n",
    )
    .unwrap();

    // Crash simulator: instance b is interrupted; its partial output sits
    // fresh on disk (newer than its input).
    std::thread::sleep(std::time::Duration::from_millis(30));
    fs::write(dir.path().join("res/b.count"), "PARTIAL\n").unwrap();
    let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
    fs::create_dir_all(cp_path.parent().unwrap()).unwrap();
    let checkpoint = serde_json::json!({
        "completed_rules": [],
        "failed_rules": [],
        "benchmarks": {},
        "workflow_path": wf.display().to_string(),
        "running": ["count_auto-discovered_b"],
    });
    write_json(&cp_path, &checkpoint);

    // Pilot: only sample a should run; b's marker must survive.
    let pilot = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap(), "--samples", "first:1"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        pilot.status.success(),
        "pilot run failed: {}",
        String::from_utf8_lossy(&pilot.stderr)
    );
    let pilot_err = String::from_utf8_lossy(&pilot.stderr);
    assert!(
        !pilot_err.contains("dropped") || !pilot_err.contains("count_auto-discovered_b"),
        "pilot run must not prune the unselected instance's marker:\n{pilot_err}"
    );
    let after_pilot = read_json(&cp_path);
    let still_interrupted: Vec<&str> = after_pilot["interrupted_rules"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    assert!(
        still_interrupted.contains(&"count_auto-discovered_b"),
        "pilot run must preserve interrupted marker for unselected b: {after_pilot}"
    );

    // Full scale-up: b's partial output must not pass the freshness gate.
    let full = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        full.status.success(),
        "full run failed: {}",
        String::from_utf8_lossy(&full.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("res/b.count")).unwrap(),
        "B-DONE\n",
        "full run must re-execute the interrupted producer instead of reusing PARTIAL"
    );
    let after_full = read_json(&cp_path);
    assert!(
        after_full
            .get("interrupted_rules")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "interrupted marker clears only after the full run re-executes b: {after_full}"
    );
    let status = oxo_flow_cmd()
        .args([
            "status",
            "--workdir",
            dir.path().to_str().unwrap(),
            "--json",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(status.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        doc.get("running").is_none(),
        "status must be clean after the full run: {doc}"
    );
}

/// Issue #1630 re-review (marker lifecycle): resolving a stale interrupted
/// marker on a when-skip clears the transient running state but keeps a
/// durable rerun veto. When the gate re-enables, the partial output must
/// re-execute instead of passing the freshness gate as up-to-date.
#[test]
fn when_skipped_interrupted_rule_reruns_when_gate_re_enables() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"gate-reenable\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"a\"\nwhen = \"file_exists('gate.txt')\"\n\
         output = [\"out.txt\"]\nshell = \"echo DONE > {output}\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("out.txt"), "PARTIAL\n").unwrap();
    let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
    fs::create_dir_all(cp_path.parent().unwrap()).unwrap();
    let checkpoint = serde_json::json!({
        "completed_rules": [],
        "failed_rules": [],
        "benchmarks": {},
        "workflow_path": wf.display().to_string(),
        "running": ["a"],
    });
    write_json(&cp_path, &checkpoint);

    // Gate closed: skip is terminal, transient state cleaned, veto retained.
    let closed = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        closed.status.success(),
        "gate-closed run failed: {}",
        String::from_utf8_lossy(&closed.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "PARTIAL\n"
    );
    let after_closed = read_json(&cp_path);
    assert!(
        after_closed
            .get("interrupted_rules")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "transient interrupted state must clear on the skip: {after_closed}"
    );
    assert_eq!(
        after_closed["rerun_required"],
        serde_json::json!(["a"]),
        "untrusted outputs keep a durable rerun requirement: {after_closed}"
    );
    let status = oxo_flow_cmd()
        .args([
            "status",
            "--workdir",
            dir.path().to_str().unwrap(),
            "--json",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(status.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        doc.get("running").is_none(),
        "status must not show the skipped rule as phantom running: {doc}"
    );

    // Resume proceeds for the durable rerun-required work but must not
    // report the skipped rule as still running.
    let resume = oxo_flow_cmd()
        .args(["resume", cp_path.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        resume.status.success(),
        "resume failed: {}",
        String::from_utf8_lossy(&resume.stderr)
    );
    let rdoc: serde_json::Value = serde_json::from_slice(&resume.stdout)
        .unwrap_or_else(|e| panic!("resume stdout not JSON ({e})"));
    assert_ne!(
        rdoc["status"], "nothing_to_resume",
        "rerun-required work must not short-circuit resume: {rdoc}"
    );
    assert!(
        rdoc.get("running").is_none(),
        "resume must not report rerun-required work as still running: {rdoc}"
    );

    // Re-enable the gate: partial output must be overwritten, not trusted.
    fs::write(dir.path().join("gate.txt"), "open\n").unwrap();
    let open = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        open.status.success(),
        "gate-open run failed: {}",
        String::from_utf8_lossy(&open.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "DONE\n",
        "re-enabled rule must re-execute despite the PARTIAL output looking fresh"
    );
    let after_open = read_json(&cp_path);
    assert!(
        after_open
            .get("rerun_required")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "terminal execution clears the rerun requirement: {after_open}"
    );
}

/// Killed `--rerun` shape: completed_rules still contains the rule while the
/// interrupted marker is resolved by a when-skip; re-enabling the gate must
/// still invalidate the completion credit and re-execute, never report the
/// rule as already completed over a PARTIAL output.
#[test]
fn completed_interrupted_rule_still_reruns_when_gate_re_enables() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"gate-rerun\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"a\"\nwhen = \"file_exists('gate.txt')\"\n\
         output = [\"out.txt\"]\nshell = \"echo DONE > {output}\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("out.txt"), "PARTIAL\n").unwrap();
    let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
    fs::create_dir_all(cp_path.parent().unwrap()).unwrap();
    let checkpoint = serde_json::json!({
        "completed_rules": ["a"],
        "failed_rules": [],
        "benchmarks": {},
        "workflow_path": wf.display().to_string(),
        "running": ["a"],
    });
    write_json(&cp_path, &checkpoint);

    let closed = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        closed.status.success(),
        "gate-closed run failed: {}",
        String::from_utf8_lossy(&closed.stderr)
    );

    fs::write(dir.path().join("gate.txt"), "open\n").unwrap();
    let open = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        open.status.success(),
        "gate-open run failed: {}",
        String::from_utf8_lossy(&open.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "DONE\n",
        "killed --rerun completion credit must not skip the PARTIAL output"
    );
}

/// Removed rule whose marker was resolved into the durable rerun veto: when
/// the rule is re-added, its fresh-looking partial output must re-execute.
#[test]
fn removed_readded_interrupted_rule_reruns_partial_output() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"removed-readd\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"b\"\noutput = [\"b.txt\"]\n\
         shell = \"echo b > {output}\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("out.txt"), "PARTIAL\n").unwrap();
    let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
    fs::create_dir_all(cp_path.parent().unwrap()).unwrap();
    let checkpoint = serde_json::json!({
        "completed_rules": [],
        "failed_rules": [],
        "benchmarks": {},
        "workflow_path": wf.display().to_string(),
        "running": ["a"],
    });
    write_json(&cp_path, &checkpoint);

    // First run: rule a is absent (removed); its marker resolves to the veto.
    let removed = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        removed.status.success(),
        "removed-rule run failed: {}",
        String::from_utf8_lossy(&removed.stderr)
    );
    let after_removed = read_json(&cp_path);
    assert_eq!(
        after_removed["rerun_required"],
        serde_json::json!(["a"]),
        "removed interrupted rule keeps the durable rerun veto: {after_removed}"
    );
    let status = oxo_flow_cmd()
        .args([
            "status",
            "--workdir",
            dir.path().to_str().unwrap(),
            "--json",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(status.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        doc.get("running").is_none(),
        "status must not show the removed rule as phantom running: {doc}"
    );

    // Re-add rule a: the PARTIAL output must be overwritten, not trusted.
    fs::write(
        &wf,
        "[workflow]\nname = \"removed-readd\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"a\"\noutput = [\"out.txt\"]\n\
         shell = \"echo DONE > {output}\"\n",
    )
    .unwrap();
    let readded = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        readded.status.success(),
        "re-added run failed: {}",
        String::from_utf8_lossy(&readded.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("out.txt")).unwrap(),
        "DONE\n",
        "re-added rule must re-execute despite the PARTIAL output looking fresh"
    );
    let after_readded = read_json(&cp_path);
    assert!(
        after_readded
            .get("rerun_required")
            .is_none_or(|v| v.as_array().unwrap().is_empty()),
        "terminal execution clears the rerun requirement: {after_readded}"
    );
}

/// Issue #1630 re-review: when-pruning must follow the SAME source-aware
/// order as the run plan. With `a` when-gated, `b` interrupted, and `a.txt`
/// already on disk, `b` is NOT pruned (its hard input exists) — so it stays
/// an interrupted seed and completed `c` cascades and re-runs against the
/// rebuilt `b` output (never silently consuming the stale B-1). Both a
/// running-only crash and a killed `--rerun` are covered.
#[test]
fn source_aware_when_prune_keeps_interrupted_dependent_and_cascades() {
    for killed_rerun in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        fs::write(
            &wf,
            r#"[workflow]
name = "source-aware-gate"
version = "1.0.0"

[[rules]]
name = "a"
when = "file_exists('gate.txt')"
output = ["a.txt"]
shell = "echo a >> exec.log; echo A > {output}"

[[rules]]
name = "b"
input = ["a.txt"]
output = ["b.txt"]
shell = "echo b >> exec.log; echo B-$(cat stamp.txt) > {output}"

[[rules]]
name = "c"
input = ["b.txt"]
output = ["c.txt"]
shell = "echo c >> exec.log; cp {input[0]} {output}"
"#,
        )
        .unwrap();
        fs::write(dir.path().join("gate.txt"), "open\n").unwrap();
        fs::write(dir.path().join("stamp.txt"), "1\n").unwrap();
        let baseline = oxo_flow_cmd()
            .args(["run", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            baseline.status.success(),
            "baseline (killed_rerun={killed_rerun}) failed: {}",
            String::from_utf8_lossy(&baseline.stderr)
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "B-1\n"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("c.txt")).unwrap(),
            "B-1\n"
        );

        // Interrupt b while a.txt stays on disk; close the gate for a.
        let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
        let mut ck = read_json(&cp_path);
        ck["running"] = serde_json::json!(["b"]);
        if !ck["rule_runs"].is_object() {
            ck["rule_runs"] = serde_json::json!({});
        }
        if killed_rerun {
            ck["rule_runs"]["b"] = serde_json::json!({
                "status": "running",
                "command": "echo b >> exec.log; echo B-$(cat stamp.txt) > b.txt"
            });
        } else {
            let completed: Vec<String> = ck["completed_rules"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|name| *name != "b")
                .map(str::to_string)
                .collect();
            ck["completed_rules"] = serde_json::json!(completed);
            ck["rule_runs"].as_object_mut().unwrap().remove("b");
        }
        write_json(&cp_path, &ck);
        fs::remove_file(dir.path().join("gate.txt")).unwrap();
        fs::write(dir.path().join("stamp.txt"), "2\n").unwrap();
        fs::write(dir.path().join("exec.log"), "").unwrap();

        // Dry-run/status parity: b is Interrupted (not pruned) and c cascades.
        let dry = oxo_flow_cmd()
            .args(["dry-run", wf.to_str().unwrap(), "--json"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            dry.status.success(),
            "dry-run (killed_rerun={killed_rerun}) failed: {}",
            String::from_utf8_lossy(&dry.stderr)
        );
        let dry_doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
        let plan = dry_doc["checkpoint_preview"]["plan"].as_array().unwrap();
        let status_for = |name: &str| -> Option<String> {
            plan.iter()
                .find(|entry| entry["name"] == name)
                .and_then(|entry| entry["status"].as_str())
                .map(str::to_string)
        };
        assert_eq!(
            status_for("a").as_deref(),
            Some("skip-when-condition"),
            "direct when-false rule stays skipped (killed_rerun={killed_rerun}): {dry_doc}"
        );
        assert_eq!(
            status_for("b").as_deref(),
            Some("run-interrupted"),
            "existing a.txt keeps b in source-aware order; b must stay interrupted \
             (killed_rerun={killed_rerun}): {dry_doc}"
        );
        assert_eq!(
            status_for("c").as_deref(),
            Some("run-cascaded"),
            "completed c must cascade from interrupted b (killed_rerun={killed_rerun}): {dry_doc}"
        );

        let status = oxo_flow_cmd()
            .args([
                "status",
                "--workdir",
                dir.path().to_str().unwrap(),
                "--json",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(status.status.success());
        let status_doc: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
        assert_eq!(
            status_doc["staleness"]["c"]["status"], "cascaded",
            "status must report completed c as cascading (killed_rerun={killed_rerun}): {status_doc}"
        );
        if killed_rerun {
            assert_eq!(
                status_doc["staleness"]["b"]["status"], "interrupted",
                "status must report completed b as interrupted: {status_doc}"
            );
        }

        // Actual run: b and c both re-execute; c consumes the new B-2 output.
        let run = oxo_flow_cmd()
            .args(["run", wf.to_str().unwrap()])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "restart (killed_rerun={killed_rerun}) failed: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        let run_err = String::from_utf8_lossy(&run.stderr);
        assert!(
            !run_err.contains("cleared 1 stale interrupted marker for skipped rule(s): b"),
            "b is kept in the source-aware order and must not be cleared as skipped:\n{run_err}"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("exec.log")).unwrap(),
            "b\nc\n",
            "b and c must re-execute while completed a stays skipped (killed_rerun={killed_rerun})"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("b.txt")).unwrap(),
            "B-2\n",
            "interrupted b must rebuild its output (killed_rerun={killed_rerun})"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("c.txt")).unwrap(),
            "B-2\n",
            "downstream c must consume the rebuilt b output, never stale B-1 \
             (killed_rerun={killed_rerun})"
        );
        let after = read_json(&cp_path);
        for rule in ["a", "b", "c"] {
            assert!(
                after["completed_rules"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == rule),
                "completed {rule} after restart (killed_rerun={killed_rerun}): {after}"
            );
        }
        for key in ["running", "interrupted_rules", "rerun_required"] {
            assert!(
                after
                    .get(key)
                    .is_none_or(|v| v.as_array().is_none_or(|a| a.is_empty())),
                "{key} must be empty after re-execution (killed_rerun={killed_rerun}): {after}"
            );
        }
        let clean = oxo_flow_cmd()
            .args([
                "status",
                "--workdir",
                dir.path().to_str().unwrap(),
                "--json",
            ])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(clean.status.success());
        let clean_doc: serde_json::Value = serde_json::from_slice(&clean.stdout).unwrap();
        assert!(
            clean_doc.get("running").is_none(),
            "status must have no running rules after restart: {clean_doc}"
        );
        assert!(
            clean_doc.get("staleness").is_none(),
            "status must have no staleness after restart: {clean_doc}"
        );
    }
}

/// Issue #1630 re-review preview/status vs run parity: a when-blocked
/// `rerun_required` rule must not make preview/status claim its preserved
/// completed downstream will cascade — actual reconcile preserves b, so
/// dry-run/status must agree.
#[test]
fn when_blocked_rerun_required_preview_and_status_match_run() {
    let dir = tempfile::tempdir().unwrap();
    let wf = dir.path().join("wf.oxoflow");
    fs::write(
        &wf,
        "[workflow]\nname = \"gate-parity\"\nversion = \"1.0.0\"\n\n\
         [[rules]]\nname = \"a\"\nwhen = \"file_exists('gate.txt')\"\n\
         output = [\"a.txt\"]\nshell = \"echo A > {output}\"\n\n\
         [[rules]]\nname = \"b\"\ninput = [\"a.txt\"]\n\
         output = [\"b.txt\"]\nshell = \"cp {input[0]} {output}\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("gate.txt"), "open\n").unwrap();
    let baseline = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        baseline.status.success(),
        "baseline run failed: {}",
        String::from_utf8_lossy(&baseline.stderr)
    );

    // Killed --rerun shape: completed credit kept + running marker on a;
    // then the gate closes.
    let cp_path = dir.path().join(".oxo-flow/checkpoint.json");
    let mut ck = read_json(&cp_path);
    ck["running"] = serde_json::json!(["a"]);
    write_json(&cp_path, &ck);
    fs::remove_file(dir.path().join("gate.txt")).unwrap();

    // Actual run: both rules stay completed; only the durable veto remains.
    let run = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "gate-closed run failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let after_run = read_json(&cp_path);
    let completed: Vec<&str> = after_run["completed_rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        completed.contains(&"a") && completed.contains(&"b"),
        "reconcile must preserve completed a/b: {after_run}"
    );
    assert_eq!(
        after_run["rerun_required"],
        serde_json::json!(["a"]),
        "only the when-blocked rule keeps the rerun veto: {after_run}"
    );

    // Dry-run: a is direct when-false; b (if listed) must not be reported
    // as cascading from a.
    let dry = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    let plan = dry_doc["checkpoint_preview"]["plan"].as_array().unwrap();
    let status_for = |name: &str| -> Option<String> {
        plan.iter()
            .find(|entry| entry["name"] == name)
            .and_then(|entry| entry["status"].as_str())
            .map(str::to_string)
    };
    assert_eq!(
        status_for("a").as_deref(),
        Some("skip-when-condition"),
        "direct when-false rule stays SkippedByWhen: {dry_doc}"
    );
    if let Some(b_status) = status_for("b") {
        assert_eq!(
            b_status, "skip",
            "when-pruned downstream must keep skip status, never run-cascaded: {dry_doc}"
        );
    }

    // Status: no phantom running and no staleness cascade for b.
    let status = oxo_flow_cmd()
        .args([
            "status",
            "--workdir",
            dir.path().to_str().unwrap(),
            "--json",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(status.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        doc.get("running").is_none(),
        "status must not show rerun_required as phantom running: {doc}"
    );
    assert!(
        doc.get("staleness").is_none(),
        "preserved completed downstream must not be reported as cascading: {doc}"
    );

    // Source-missing variant: with pre-built a.txt absent too, b is genuinely
    // pruned out of run's source-aware order. Its completion must still be
    // preserved, and dry-run/status must keep agreeing.
    fs::remove_file(dir.path().join("a.txt")).unwrap();
    let dry_pruned = oxo_flow_cmd()
        .args(["dry-run", wf.to_str().unwrap(), "--json"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        dry_pruned.status.success(),
        "source-missing dry-run failed: {}",
        String::from_utf8_lossy(&dry_pruned.stderr)
    );
    let dry_pruned_doc: serde_json::Value = serde_json::from_slice(&dry_pruned.stdout).unwrap();
    let pruned_plan = dry_pruned_doc["checkpoint_preview"]["plan"]
        .as_array()
        .unwrap();
    assert!(
        pruned_plan
            .iter()
            .any(|e| e["name"] == "a" && e["status"] == "skip-when-condition"),
        "a remains the direct when-false seed: {dry_pruned_doc}"
    );
    assert!(
        pruned_plan.iter().all(|e| e["name"] != "b"),
        "b must be absent from the source-aware order when its input is missing: {dry_pruned_doc}"
    );
    let run_pruned = oxo_flow_cmd()
        .args(["run", wf.to_str().unwrap()])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        run_pruned.status.success(),
        "source-missing run failed: {}",
        String::from_utf8_lossy(&run_pruned.stderr)
    );
    let after_pruned = read_json(&cp_path);
    let completed_pruned: Vec<&str> = after_pruned["completed_rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        completed_pruned.contains(&"a") && completed_pruned.contains(&"b"),
        "source-missing when-prune must preserve completed a/b: {after_pruned}"
    );
    assert_eq!(
        after_pruned["rerun_required"],
        serde_json::json!(["a"]),
        "only the direct when-false rule keeps the durable veto: {after_pruned}"
    );
    let status_pruned = oxo_flow_cmd()
        .args([
            "status",
            "--workdir",
            dir.path().to_str().unwrap(),
            "--json",
        ])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(status_pruned.status.success());
    let pruned_status_doc: serde_json::Value =
        serde_json::from_slice(&status_pruned.stdout).unwrap();
    assert!(
        pruned_status_doc.get("running").is_none(),
        "source-missing status must not report phantom running: {pruned_status_doc}"
    );
    assert!(
        pruned_status_doc.get("staleness").is_none(),
        "source-missing status must not report staleness: {pruned_status_doc}"
    );
}
