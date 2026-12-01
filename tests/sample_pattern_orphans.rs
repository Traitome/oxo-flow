//! Issue #1486 A2 — `sample_pattern` discovery domains are persisted in the
//! checkpoint, and completed instances whose sample file vanished from disk
//! are reported instead of silently reading as up to date.
//!
//! The core probe: `sample_pattern = "data/{sample}.txt"` over a/b/c, run,
//! delete `data/b.txt`. `dry-run` and `status` must name the orphaned
//! `count_auto-discovered_b` (with its recorded output path), the JSON
//! surfaces must carry the additive `orphaned_completions` field, the
//! checkpoint must keep claiming `b` completed, and `res/b.count` must stay
//! on disk. Restoring `b` with changed content still self-heals through the
//! existing input-manifest invalidation.

mod common;
use common::oxo_flow_cmd;

use std::fs;
use std::path::{Path, PathBuf};

const WORKFLOW: &str = r#"[workflow]
name = "sample-pattern-orphans"
version = "1.0.0"
sample_pattern = "data/{sample}.txt"

[[rules]]
name = "count"
input = ["data/{sample}.txt"]
output = ["res/{sample}.count"]
shell = "cp {input} {output}"
"#;

fn write_workflow(dir: &Path, samples: &[(&str, &str)]) -> PathBuf {
    fs::create_dir_all(dir.join("data")).unwrap();
    fs::create_dir_all(dir.join("res")).unwrap();
    for (sample, content) in samples {
        fs::write(dir.join(format!("data/{sample}.txt")), content).unwrap();
    }
    let workflow = dir.join("wf.oxoflow");
    fs::write(&workflow, WORKFLOW).unwrap();
    workflow
}

fn run(dir: &Path, args: &[&str]) -> std::process::Output {
    oxo_flow_cmd()
        .args(args)
        .env("NO_COLOR", "1")
        .current_dir(dir)
        .output()
        .unwrap()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn checkpoint(dir: &Path) -> serde_json::Value {
    let text = fs::read_to_string(dir.join(".oxo-flow/checkpoint.json")).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn write_checkpoint(dir: &Path, value: &serde_json::Value) {
    fs::write(
        dir.join(".oxo-flow/checkpoint.json"),
        serde_json::to_string_pretty(value).unwrap(),
    )
    .unwrap();
}

fn orphaned_rules(document: &serde_json::Value) -> Vec<&str> {
    document["orphaned_completions"]
        .as_array()
        .map(|entries| entries.iter().filter_map(|e| e["rule"].as_str()).collect())
        .unwrap_or_default()
}

/// The exact A2 probe: persist the domain, delete a sample file, and require
/// dry-run + status (console and JSON) to name the orphaned instance while
/// the checkpoint keeps its completion claim and the stale output stays.
#[test]
fn deleted_sample_is_reported_by_dry_run_and_status() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), &[("a", "a\n"), ("b", "b\n"), ("c", "c\n")]);

    let first = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(first.status.success(), "run failed: {}", stderr(&first));
    assert!(stderr(&first).contains("3 succeeded"), "{}", stderr(&first));

    // The discovered domain is persisted with the completion records.
    let state = checkpoint(dir.path());
    assert_eq!(
        state["sample_pattern_domains"],
        serde_json::json!({
            "data/{sample}.txt": [[["sample", "a"]], [["sample", "b"]], [["sample", "c"]]]
        }),
        "the discovered sample domain must be persisted canonically"
    );

    // Delete the sample file; its output deliberately stays on disk.
    fs::remove_file(dir.path().join("data/b.txt")).unwrap();
    assert!(dir.path().join("res/b.count").exists());

    // dry-run: warning names the orphan and its recorded output; the plan
    // drops b; the JSON carries the additive field.
    let dry = run(dir.path(), &["dry-run", "wf.oxoflow", "--json"]);
    assert!(dry.status.success(), "dry-run failed: {}", stderr(&dry));
    let dry_err = stderr(&dry);
    assert!(
        dry_err.contains("Warning:")
            && dry_err.contains("count_auto-discovered_b")
            && dry_err.contains("sample 'b'")
            && dry_err.contains("res/b.count")
            && dry_err.contains("never deleted automatically"),
        "dry-run must name the orphaned instance and its recorded output: {dry_err}"
    );
    let dry_json: serde_json::Value = serde_json::from_str(&stdout(&dry)).unwrap();
    assert_eq!(
        orphaned_rules(&dry_json),
        vec!["count_auto-discovered_b"],
        "the dry-run JSON must report the orphaned instance"
    );
    assert_eq!(
        dry_json["orphaned_completions"][0],
        serde_json::json!({
            "rule": "count_auto-discovered_b",
            "sample": "b",
            "pattern": "data/{sample}.txt",
            "outputs": ["res/b.count"],
        }),
        "the additive JSON shape is stable"
    );
    let order: Vec<&str> = dry_json["execution_order"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        order.contains(&"count_auto-discovered_a")
            && order.contains(&"count_auto-discovered_c")
            && !order.contains(&"count_auto-discovered_b"),
        "the current plan must drop the vanished sample: {order:?}"
    );

    // status: same report, and the checkpoint still claims b completed.
    let status = run(
        dir.path(),
        &["status", ".oxo-flow/checkpoint.json", "--json"],
    );
    assert!(
        status.status.success(),
        "status failed: {}",
        stderr(&status)
    );
    let status_err = stderr(&status);
    assert!(
        status_err.contains("count_auto-discovered_b")
            && status_err.contains("res/b.count")
            && status_err.contains("never deleted automatically"),
        "status must name the orphaned instance: {status_err}"
    );
    let status_json: serde_json::Value = serde_json::from_str(&stdout(&status)).unwrap();
    assert_eq!(
        orphaned_rules(&status_json),
        vec!["count_auto-discovered_b"]
    );
    let completed: Vec<&str> = status_json["completed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        completed.contains(&"count_auto-discovered_b"),
        "the checkpoint still records b as completed: {completed:?}"
    );

    // Nothing was deleted by the reporting surfaces.
    assert!(dir.path().join("res/b.count").exists());
    assert_eq!(
        fs::read_to_string(dir.path().join("res/b.count")).unwrap(),
        "b\n"
    );
}

/// Restoring the sample with changed content invalidates through the input
/// manifest (the pre-existing self-healing path) and clears the report; an
/// unchanged domain emits no warning and no JSON field.
#[test]
fn restoring_changed_sample_self_heals_and_clears_the_report() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), &[("a", "a\n"), ("b", "b\n")]);
    let first = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(first.status.success(), "{}", stderr(&first));

    fs::remove_file(dir.path().join("data/b.txt")).unwrap();
    let during = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(during.status.success(), "{}", stderr(&during));
    assert!(
        stderr(&during).contains("count_auto-discovered_b"),
        "a run over the shrunk domain must report the orphan: {}",
        stderr(&during)
    );

    // The report persists across invocations (union semantics) until the
    // completion claim is resolved.
    let still = run(
        dir.path(),
        &["status", ".oxo-flow/checkpoint.json", "--json"],
    );
    let still_json: serde_json::Value = serde_json::from_str(&stdout(&still)).unwrap();
    assert_eq!(orphaned_rules(&still_json), vec!["count_auto-discovered_b"]);

    // Restore b with CHANGED content: input manifests invalidate and re-run.
    fs::write(dir.path().join("data/b.txt"), "b\nchanged\n").unwrap();
    let healed = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(healed.status.success(), "{}", stderr(&healed));
    assert!(
        stderr(&healed).contains("input changes invalidated 1 rule: count_auto-discovered_b"),
        "the restored sample must invalidate through the input manifest: {}",
        stderr(&healed)
    );
    assert!(
        stderr(&healed).contains("1 succeeded"),
        "the restored sample must re-execute: {}",
        stderr(&healed)
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("res/b.count")).unwrap(),
        "b\nchanged\n",
        "the output must follow the restored content"
    );

    // Unchanged domain: nothing reported, console or JSON.
    let clean = run(
        dir.path(),
        &["status", ".oxo-flow/checkpoint.json", "--json"],
    );
    assert!(clean.status.success(), "{}", stderr(&clean));
    assert!(
        !stderr(&clean).contains("no longer discovered"),
        "a restored domain must not warn: {}",
        stderr(&clean)
    );
    let clean_json: serde_json::Value = serde_json::from_str(&stdout(&clean)).unwrap();
    assert!(
        clean_json.get("orphaned_completions").is_none(),
        "the additive field must be absent when nothing is orphaned: {clean_json}"
    );

    let dry = run(dir.path(), &["dry-run", "wf.oxoflow", "--json"]);
    let dry_json: serde_json::Value = serde_json::from_str(&stdout(&dry)).unwrap();
    assert!(dry_json.get("orphaned_completions").is_none());
    assert!(!stderr(&dry).contains("no longer discovered"));
}

/// Pre-#1486-A2 checkpoints (no `sample_pattern_domains`) load cleanly and
/// report nothing; the next run records the domain, so a later deletion is
/// detected again. Missing output manifests degrade to an empty path list.
#[test]
fn legacy_checkpoint_without_the_field_loads_and_recovers() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), &[("a", "a\n"), ("b", "b\n")]);
    let first = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(first.status.success(), "{}", stderr(&first));

    // Simulate a checkpoint written by a pre-feature build: drop the new
    // field (serde default must load it as an empty map) and delete b.
    let mut state = checkpoint(dir.path());
    state
        .as_object_mut()
        .unwrap()
        .remove("sample_pattern_domains");
    write_checkpoint(dir.path(), &state);
    fs::remove_file(dir.path().join("data/b.txt")).unwrap();

    let legacy = run(
        dir.path(),
        &["status", ".oxo-flow/checkpoint.json", "--json"],
    );
    assert!(
        legacy.status.success(),
        "a legacy checkpoint must still load: {}",
        stderr(&legacy)
    );
    assert!(
        !stderr(&legacy).contains("no longer discovered"),
        "without a recorded domain there is nothing to compare: {}",
        stderr(&legacy)
    );
    let legacy_json: serde_json::Value = serde_json::from_str(&stdout(&legacy)).unwrap();
    assert!(legacy_json.get("orphaned_completions").is_none());
    let completed: Vec<&str> = legacy_json["completed"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(completed.contains(&"count_auto-discovered_b"));

    // The next run starts recording the domain: restore b, run (domain =
    // {a, b}), then delete b again — the orphan is reported this time.
    fs::write(dir.path().join("data/b.txt"), "b\n").unwrap();
    let record = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(record.status.success(), "{}", stderr(&record));
    let state = checkpoint(dir.path());
    assert!(
        state.get("sample_pattern_domains").is_some(),
        "a run must record the discovered domain"
    );
    fs::remove_file(dir.path().join("data/b.txt")).unwrap();
    let detected = run(
        dir.path(),
        &["status", ".oxo-flow/checkpoint.json", "--json"],
    );
    let detected_json: serde_json::Value = serde_json::from_str(&stdout(&detected)).unwrap();
    assert_eq!(
        orphaned_rules(&detected_json),
        vec!["count_auto-discovered_b"]
    );

    // A completion recorded without an output manifest still reports the
    // instance; the output path is simply unknown.
    let mut checkpoint_json = checkpoint(dir.path());
    checkpoint_json["output_manifests"]
        .as_object_mut()
        .unwrap()
        .remove("count_auto-discovered_b");
    write_checkpoint(dir.path(), &checkpoint_json);
    let without_manifest = run(
        dir.path(),
        &["status", ".oxo-flow/checkpoint.json", "--json"],
    );
    let without_manifest_json: serde_json::Value =
        serde_json::from_str(&stdout(&without_manifest)).unwrap();
    assert_eq!(
        without_manifest_json["orphaned_completions"][0]["outputs"],
        serde_json::json!([]),
        "unknown output paths stay unknown, never fabricated"
    );
    assert!(
        stderr(&without_manifest).contains("recorded output path unknown"),
        "{}",
        stderr(&without_manifest)
    );
}

/// Deleting EVERY sample file makes the workflow unplannable (a `{sample}`
/// domain must never stay unbound), but `status` must still report the
/// recorded completions instead of listing them as current work; `dry-run`
/// refuses loudly rather than claiming everything is up to date.
#[test]
fn all_sample_files_deleted_still_reports_from_the_persisted_domain() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), &[("a", "a\n"), ("b", "b\n")]);
    let first = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(first.status.success(), "{}", stderr(&first));
    fs::remove_file(dir.path().join("data/a.txt")).unwrap();
    fs::remove_file(dir.path().join("data/b.txt")).unwrap();

    let status = run(
        dir.path(),
        &["status", ".oxo-flow/checkpoint.json", "--json"],
    );
    assert!(status.status.success(), "{}", stderr(&status));
    let status_json: serde_json::Value = serde_json::from_str(&stdout(&status)).unwrap();
    assert_eq!(
        orphaned_rules(&status_json),
        vec!["count_auto-discovered_a", "count_auto-discovered_b"],
        "an empty discovery domain must report every recorded completion"
    );
    assert!(
        stderr(&status).contains("never deleted automatically"),
        "{}",
        stderr(&status)
    );

    let dry = run(dir.path(), &["dry-run", "wf.oxoflow", "--json"]);
    assert!(
        !dry.status.success(),
        "an empty {{sample}} domain must fail the preview: {}",
        stderr(&dry)
    );
    let dry_json: serde_json::Value = serde_json::from_str(&stdout(&dry)).unwrap();
    assert!(
        dry_json["errors"][0]["message"]
            .as_str()
            .is_some_and(|message| message.contains("no sample/pair domain produced any instance")),
        "the preview must name the empty domain: {}",
        stdout(&dry)
    );
}

/// A `--samples` subset run filters the plan but must not treat the filtered
/// samples as vanished: the discovery domain is captured from the disk scan,
/// before the filter, so no orphan is reported for samples still on disk.
#[test]
fn samples_subset_run_is_not_an_orphan() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), &[("a", "a\n"), ("b", "b\n"), ("c", "c\n")]);
    let first = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(first.status.success(), "{}", stderr(&first));

    let subset = run(dir.path(), &["run", "wf.oxoflow", "--samples", "a"]);
    assert!(subset.status.success(), "{}", stderr(&subset));
    assert!(
        !stderr(&subset).contains("no longer discovered"),
        "a --samples subset must not report filtered samples as orphaned: {}",
        stderr(&subset)
    );
    let status = run(
        dir.path(),
        &["status", ".oxo-flow/checkpoint.json", "--json"],
    );
    let status_json: serde_json::Value = serde_json::from_str(&stdout(&status)).unwrap();
    assert!(status_json.get("orphaned_completions").is_none());
    assert!(dir.path().join("res/b.count").exists());
    assert!(dir.path().join("res/c.count").exists());
}

/// A domain that did not change emits nothing at all (the negative control
/// for every surface).
#[test]
fn unchanged_domain_emits_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), &[("a", "a\n"), ("b", "b\n")]);
    let first = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(first.status.success(), "{}", stderr(&first));

    let status = run(
        dir.path(),
        &["status", ".oxo-flow/checkpoint.json", "--json"],
    );
    assert!(status.status.success(), "{}", stderr(&status));
    assert!(
        !stderr(&status).contains("no longer discovered") && !stderr(&status).contains("orphaned")
    );
    let status_json: serde_json::Value = serde_json::from_str(&stdout(&status)).unwrap();
    assert!(status_json.get("orphaned_completions").is_none());

    let dry = run(dir.path(), &["dry-run", "wf.oxoflow", "--json"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    assert!(!stderr(&dry).contains("no longer discovered"));
    let dry_json: serde_json::Value = serde_json::from_str(&stdout(&dry)).unwrap();
    assert!(dry_json.get("orphaned_completions").is_none());

    let run_again = run(dir.path(), &["run", "wf.oxoflow"]);
    assert!(run_again.status.success(), "{}", stderr(&run_again));
    assert!(!stderr(&run_again).contains("no longer discovered"));
}
