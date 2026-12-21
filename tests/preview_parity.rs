//! Parity contract test matrix for `run` vs `dry-run` (issue #77).
//!
//! The anti-drift invariant, asserted per scenario:
//!
//! > On the SAME initial state, the `dry-run` preview's will-run set must be
//! > exactly the set of rules a real `run` executes (skip likewise).
//!
//! Each scenario first predicts (`dry-run --json`, parsing
//! `checkpoint_preview.plan`), then executes (`run`) on the identical state,
//! and asserts set equality. The executed set is captured via a side-channel
//! execution log: every rule's shell appends its own name to `exec_log.txt`
//! as its first command, so the log is file-system ground truth for "this
//! rule really ran" — no reliance on checkpoint bookkeeping.
//!
//! Because the scenarios cover every invalidation source (config changes,
//! content-hash manifests, metadata manifests, legacy checkpoints, missing
//! outputs, `when` flips, profile merges, target/sample subsets), any future
//! change to `run`'s invalidation or skip semantics that forgets to update
//! the preview turns CI red immediately.

mod common;
use common::workspace_bin;

use assert_cmd::Command;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn oxo_flow() -> Command {
    Command::new(workspace_bin("oxo-flow"))
}

/// Run the CLI in `dir`, assert success, and return stdout.
fn run_ok(dir: &Path, args: &[&str]) -> String {
    let out = oxo_flow()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn CLI with {args:?}: {e}"));
    assert!(
        out.status.success(),
        "command `oxo-flow {}` failed:\n--- stdout ---\n{}\n--- stderr ---\n{}",
        args.join(" "),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Parse a `dry-run --json` output into (will-run set, will-skip set) from
/// `checkpoint_preview.plan`.
fn preview_plan(dir: &Path, dry_args: &[&str]) -> (HashSet<String>, HashSet<String>) {
    let mut args = vec!["dry-run", "--json"];
    args.extend_from_slice(dry_args);
    let stdout = run_ok(dir, &args);

    let json: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|e| panic!("dry-run --json output is not valid JSON: {e}\n{stdout}"));
    let plan = json
        .pointer("/checkpoint_preview/plan")
        .and_then(|p| p.as_array())
        .unwrap_or_else(|| panic!("checkpoint_preview.plan missing in JSON: {stdout}"));

    let mut will_run = HashSet::new();
    let mut will_skip = HashSet::new();
    for entry in plan {
        let name = entry["name"]
            .as_str()
            .unwrap_or_else(|| panic!("plan entry without name: {entry}"))
            .to_string();
        match entry["status"].as_str() {
            Some(status) if status.starts_with("run-") => {
                will_run.insert(name);
            }
            Some("skip")
            | Some("skip-when-condition")
            | Some("skip-fresh")
            | Some("skip-optional-inputs")
            | Some("skip-blocked-optional-dependency") => {
                will_skip.insert(name);
            }
            other => panic!("unknown plan status {other:?} for {name}: {entry}"),
        }
    }
    (will_run, will_skip)
}

/// Read the execution log — one executed rule name per line.
fn executed(dir: &Path) -> HashSet<String> {
    let log = dir.join(EXEC_LOG);
    match fs::read_to_string(&log) {
        Ok(contents) => contents.lines().map(str::to_string).collect(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashSet::new(),
        Err(e) => panic!("cannot read execution log {}: {e}", log.display()),
    }
}

/// The execution log file every rule appends its name to.
const EXEC_LOG: &str = "exec_log.txt";

/// The parity contract, one round:
///
/// 1. Truncate the execution log (only THIS run's executions count).
/// 2. `dry-run` with `dry_args` → predicted will-run set `W`.
/// 3. `run` with `run_args` on the identical state → executed set `S`.
/// 4. Assert `W == S` (and that no preview-skipped rule executed).
///
/// The workflow path must be the first element of both argument slices.
fn assert_parity(
    dir: &Path,
    dry_args: &[&str],
    run_args: &[&str],
    context: &str,
) -> (HashSet<String>, HashSet<String>) {
    // Dry-run first: it is strictly read-only, so the state the prediction
    // sees is byte-for-byte the state the run starts from.
    let (predicted_run, predicted_skip) = preview_plan(dir, dry_args);

    let _ = fs::remove_file(dir.join(EXEC_LOG)); // truncate before the run

    let mut args = vec!["run"];
    args.extend_from_slice(run_args);
    args.push("-j");
    args.push("2");
    run_ok(dir, &args);

    let actual = executed(dir);
    assert_eq!(
        predicted_run, actual,
        "[{context}] parity violation: dry-run predicted {predicted_run:?} \
         but run executed {actual:?}"
    );
    let wrongly_skipped: Vec<&String> = predicted_skip.intersection(&actual).collect();
    assert!(
        wrongly_skipped.is_empty(),
        "[{context}] parity violation: dry-run predicted skip for rules the run \
         executed: {wrongly_skipped:?}"
    );
    (predicted_run, predicted_skip)
}

/// Write a workflow file and return its path relative to `dir`.
fn write_workflow(dir: &Path, name: &str, toml: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, toml).unwrap();
    path
}

/// Two-step chain `step1 → step2` over `in.txt → out1.txt → out2.txt`.
/// Every rule logs itself to the execution log before doing its work.
fn chain_workflow() -> String {
    r#"[workflow]
name = "parity-chain"
version = "1.0"

[[rules]]
name = "step1"
input = ["in.txt"]
output = ["out1.txt"]
shell = "echo step1 >> exec_log.txt; cp in.txt out1.txt"

[[rules]]
name = "step2"
input = ["out1.txt"]
output = ["out2.txt"]
depends_on = ["step1"]
shell = "echo step2 >> exec_log.txt; cp out1.txt out2.txt"
"#
    .to_string()
}

/// Baseline: run the workflow once so every rule completes and the
/// checkpoint records manifests, then truncate the log.
fn baseline_run(dir: &Path, wf: &Path, args: &[&str]) {
    let mut full = vec!["run", wf.to_str().unwrap()];
    full.extend_from_slice(args);
    full.push("-j");
    full.push("2");
    run_ok(dir, &full);
    let _ = fs::remove_file(dir.join(EXEC_LOG));
}

/// The fresh workflow used by the no-checkpoint scenario: the same chain
/// plus an independent rule whose `when` condition is false from the start.
fn fresh_workflow() -> String {
    r#"[workflow]
name = "parity-fresh"
version = "1.0"

[config]
enable_gate = 0

[[rules]]
name = "step1"
input = ["in.txt"]
output = ["out1.txt"]
shell = "echo step1 >> exec_log.txt; cp in.txt out1.txt"

[[rules]]
name = "step2"
input = ["out1.txt"]
output = ["out2.txt"]
depends_on = ["step1"]
shell = "echo step2 >> exec_log.txt; cp out1.txt out2.txt"

[[rules]]
name = "gate"
input = ["out2.txt"]
output = ["gated.txt"]
depends_on = ["step2"]
when = "config.enable_gate == 1"
shell = "echo gate >> exec_log.txt; cp out2.txt gated.txt"
"#
    .to_string()
}

// ─── The scenario matrix ────────────────────────────────────────────────────

/// 1. Fresh run, no checkpoint: every non-`when`-false rule is predicted and
///    executed; the `when`-false rule is in neither set.
#[test]
fn parity_fresh_run_without_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path(), "fresh.oxoflow", &fresh_workflow());
    fs::write(dir.path().join("in.txt"), "alpha").unwrap();

    let (predicted_run, predicted_skip) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "fresh run",
    );

    assert_eq!(
        predicted_run,
        HashSet::from(["step1".to_string(), "step2".to_string()]),
        "when-false rule must be excluded from the predicted run set"
    );
    assert!(predicted_skip.contains("gate"), "gate must be skipped");
    // The gate rule produced nothing — a real run agrees it never executed.
    assert!(!dir.path().join("gated.txt").exists());
}

/// 2. Same-size input rewrite: the content-hash path (≤ 64 MiB) detects it,
///    invalidating the consumer and cascading downstream.
#[test]
fn parity_same_size_input_rewrite_content_hash() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path(), "chain.oxoflow", &chain_workflow());
    fs::write(dir.path().join("in.txt"), "data-aaaa").unwrap();
    baseline_run(dir.path(), &wf, &[]);

    // Same length, different content — size and mtime alone cannot see it.
    fs::write(dir.path().join("in.txt"), "data-bbbb").unwrap();

    let (predicted_run, _) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "same-size rewrite",
    );
    assert_eq!(
        predicted_run,
        HashSet::from(["step1".to_string(), "step2".to_string()]),
        "content change must invalidate the consumer and cascade downstream"
    );
}

/// 3. Large input (> 64 MiB, the content-hash threshold): manifests fall
///    back to size+mtime. A size change invalidates via the metadata path.
#[test]
fn parity_large_input_metadata_path() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path(), "large.oxoflow", &chain_workflow());
    // 64 MiB + 1 byte exceeds MANIFEST_HASH_MAX_BYTES — the manifest records
    // size+mtime only, exactly like the engine's large-file policy.
    fs::write(dir.path().join("in.txt"), vec![b'x'; 64 * 1024 * 1024 + 1]).unwrap();
    baseline_run(dir.path(), &wf, &[]);

    // Grow the file by one byte: same content, new size + mtime.
    let mut grown = fs::read(dir.path().join("in.txt")).unwrap();
    grown.push(b'x');
    fs::write(dir.path().join("in.txt"), grown).unwrap();

    let (predicted_run, _) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "large-input size change",
    );
    assert_eq!(
        predicted_run,
        HashSet::from(["step1".to_string(), "step2".to_string()]),
        "size change on a hashless manifest must invalidate and cascade"
    );
}

/// 4. Config key change: rules referencing the changed key invalidate, and
///    the invalidation cascades downstream.
#[test]
fn parity_config_key_change() {
    let dir = tempfile::tempdir().unwrap();
    let toml = r#"[workflow]
name = "parity-config"
version = "1.0"

[config]
threshold = 1

[[rules]]
name = "step1"
input = ["in.txt"]
output = ["out1.txt"]
shell = "echo step1 >> exec_log.txt; cp in.txt out1.txt; echo {config.threshold} >> out1.txt"

[[rules]]
name = "step2"
input = ["out1.txt"]
output = ["out2.txt"]
depends_on = ["step1"]
shell = "echo step2 >> exec_log.txt; cp out1.txt out2.txt"
"#;
    let wf = write_workflow(dir.path(), "config.oxoflow", toml);
    fs::write(dir.path().join("in.txt"), "alpha").unwrap();
    baseline_run(dir.path(), &wf, &[]);

    // Flip the config key the first rule references.
    let toml = toml.replace("threshold = 1", "threshold = 2");
    fs::write(&wf, toml).unwrap();

    let (predicted_run, _) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "config key change",
    );
    assert_eq!(
        predicted_run,
        HashSet::from(["step1".to_string(), "step2".to_string()]),
        "config change must invalidate the referencing rule and cascade"
    );
}

/// 5. Profile fill difference: the baseline ran WITH a profile that filled a
///    config key. Dropping the profile leaves `{config.extra}` undefined —
///    under the H1 gate (issue #142) BOTH dry-run and run must refuse the
///    run with the same hard error instead of executing with the literal
///    placeholder. Parity now means: identical refusal.
#[test]
fn parity_profile_fill_difference() {
    let dir = tempfile::tempdir().unwrap();
    let toml = r#"[workflow]
name = "parity-profile"
version = "1.0"

[config]
mode = "slow"

[[rules]]
name = "step1"
input = ["in.txt"]
output = ["out1.txt"]
shell = "echo step1 >> exec_log.txt; cp in.txt out1.txt; echo {config.mode}-{config.extra} >> out1.txt"
"#;
    let wf = write_workflow(dir.path(), "profile.oxoflow", toml);
    fs::create_dir_all(dir.path().join("profiles")).unwrap();
    fs::write(
        dir.path().join("profiles/batch.toml"),
        "[config]\nextra = \"X\"\n",
    )
    .unwrap();
    fs::write(dir.path().join("in.txt"), "alpha").unwrap();
    baseline_run(dir.path(), &wf, &["--profile", "batch"]);

    // No profile on either side: `{config.extra}` is undefined — the H1
    // gate refuses the run on BOTH surfaces (parity of the hard error).
    for surface in ["dry-run", "run"] {
        let out = oxo_flow()
            .arg(surface)
            .arg(wf.to_str().unwrap())
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "[{surface}] without the defining profile the run must be refused"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("extra"),
            "[{surface}] the refusal must name the undefined key: {stderr}"
        );
    }
}

/// 6. `when` condition flip: the gate rule toggles between executed and
///    skipped as the config threshold crosses its condition — in both
///    directions.
#[test]
fn parity_when_condition_flip() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = |threshold: u32| {
        format!(
            r#"[workflow]
name = "parity-when"
version = "1.0"

[config]
threshold = {threshold}

[[rules]]
name = "step1"
input = ["in.txt"]
output = ["out1.txt"]
shell = "echo step1 >> exec_log.txt; cp in.txt out1.txt"

[[rules]]
name = "gate"
input = ["out1.txt"]
output = ["gated.txt"]
depends_on = ["step1"]
when = "config.threshold >= 10"
shell = "echo gate >> exec_log.txt; cp out1.txt gated.txt"
"#
        )
    };
    let wf = write_workflow(dir.path(), "when.oxoflow", &workflow(10));
    fs::write(dir.path().join("in.txt"), "alpha").unwrap();
    baseline_run(dir.path(), &wf, &[]); // gate executes: threshold = 10

    // Flip to false: gate must be skipped, nothing else re-executes.
    fs::write(&wf, workflow(5)).unwrap();
    let (predicted_run, predicted_skip) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "when flip to false",
    );
    assert!(predicted_run.is_empty(), "nothing may re-execute");
    assert!(predicted_skip.contains("gate"), "gate must be when-skipped");

    // Flip back: gate re-executes.
    fs::write(&wf, workflow(10)).unwrap();
    let (predicted_run, _) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "when flip back to true",
    );
    assert_eq!(
        predicted_run,
        HashSet::from(["gate".to_string()]),
        "only the gate may re-execute when its condition becomes true again"
    );
}

/// 7. Output deleted: exactly the rule whose output disappeared re-executes;
///    its up-to-date upstream stays protected.
#[test]
fn parity_deleted_output() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path(), "chain.oxoflow", &chain_workflow());
    fs::write(dir.path().join("in.txt"), "alpha").unwrap();
    baseline_run(dir.path(), &wf, &[]);

    fs::remove_file(dir.path().join("out2.txt")).unwrap();

    let (predicted_run, _) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "deleted output",
    );
    assert_eq!(
        predicted_run,
        HashSet::from(["step2".to_string()]),
        "only the rule with the missing output may re-execute"
    );
}

/// 8. Legacy checkpoint (no manifest hashes): the metadata comparison path
///    keeps everything protected until an actual size/mtime change, which
///    invalidates exactly like the preview predicts.
#[test]
fn parity_legacy_checkpoint_without_manifest_hashes() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path(), "chain.oxoflow", &chain_workflow());
    fs::write(dir.path().join("in.txt"), "data-aaaa").unwrap();
    baseline_run(dir.path(), &wf, &[]);

    // Rewrite the checkpoint as a pre-content-hashing format: strip every
    // manifest entry's `hash` so only size+mtime remain.
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&checkpoint).unwrap()).unwrap();
    for entries in json["input_manifests"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        for entry in entries.as_array_mut().unwrap() {
            entry.as_object_mut().unwrap().remove("hash");
        }
    }
    fs::write(&checkpoint, serde_json::to_string_pretty(&json).unwrap()).unwrap();

    // (a) Untouched state: the hashless comparison still matches — nothing runs.
    let (predicted_run, predicted_skip) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "legacy checkpoint, untouched",
    );
    assert!(
        predicted_run.is_empty(),
        "legacy hashless manifest must stay protected: {predicted_run:?}"
    );
    assert_eq!(
        predicted_skip,
        HashSet::from(["step1".to_string(), "step2".to_string()])
    );

    // (b) Same-size rewrite: without hashes the mtime comparison catches it.
    fs::write(dir.path().join("in.txt"), "data-bbbb").unwrap();
    let (predicted_run, _) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "legacy checkpoint, same-size rewrite",
    );
    assert_eq!(
        predicted_run,
        HashSet::from(["step1".to_string(), "step2".to_string()]),
        "mtime-based comparison must invalidate and cascade"
    );
}

/// 9. `--target` subset: the execution set is the target plus its upstream
///    dependencies; an upstream invalidation re-executes exactly that set
///    while rules outside it stay protected.
#[test]
fn parity_target_subset() {
    let dir = tempfile::tempdir().unwrap();
    let toml = r#"[workflow]
name = "parity-target"
version = "1.0"

[[rules]]
name = "step1"
input = ["in.txt"]
output = ["out1.txt"]
shell = "echo step1 >> exec_log.txt; cp in.txt out1.txt"

[[rules]]
name = "step2"
input = ["out1.txt"]
output = ["out2.txt"]
depends_on = ["step1"]
shell = "echo step2 >> exec_log.txt; cp out1.txt out2.txt"

[[rules]]
name = "step3"
input = ["out2.txt"]
output = ["out3.txt"]
depends_on = ["step2"]
shell = "echo step3 >> exec_log.txt; cp out2.txt out3.txt"
"#;
    let wf = write_workflow(dir.path(), "target.oxoflow", toml);
    fs::write(dir.path().join("in.txt"), "alpha").unwrap();
    baseline_run(dir.path(), &wf, &[]);

    // Invalidate the root input, then scope both commands to step2's
    // upstream closure (step1, step2). step3 must stay protected.
    fs::write(dir.path().join("in.txt"), "beta!").unwrap();
    let (predicted_run, _) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap(), "--target", "step2"],
        &[wf.to_str().unwrap(), "--target", "step2"],
        "target subset",
    );
    assert_eq!(
        predicted_run,
        HashSet::from(["step1".to_string(), "step2".to_string()]),
        "the target's upstream closure re-executes, nothing outside it"
    );
    assert!(
        dir.path().join("out3.txt").exists(),
        "step3's output must survive the subset run untouched"
    );
}

/// 10. `--samples` subset: only the selected sample's rules (plus the
///     queue-level combine they feed) re-execute; the other sample's rules
///     stay protected.
#[test]
fn parity_samples_subset_with_queue_cascade() {
    let dir = tempfile::tempdir().unwrap();
    let toml = r#"[workflow]
name = "parity-samples"
version = "1.0"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2"]

[[rules]]
name = "trim"
input = ["data/{sample}.raw"]
output = ["mid/{sample}.txt"]
shell = "echo trim_{group}_{sample} >> exec_log.txt; cp data/{sample}.raw mid/{sample}.txt"

[[rules]]
name = "align"
input = ["mid/{sample}.txt"]
output = ["out/{sample}.txt"]
depends_on = ["trim"]
shell = "echo align_{group}_{sample} >> exec_log.txt; cp mid/{sample}.txt out/{sample}.txt"

[[rules]]
name = "combine"
input = ["out/S1.txt", "out/S2.txt"]
output = ["out/all.txt"]
depends_on = ["align"]
shell = "echo combine >> exec_log.txt; cat out/S1.txt out/S2.txt > out/all.txt"
"#;
    let wf = write_workflow(dir.path(), "samples.oxoflow", toml);
    fs::create_dir_all(dir.path().join("data")).unwrap();
    fs::write(dir.path().join("data/S1.raw"), "one").unwrap();
    fs::write(dir.path().join("data/S2.raw"), "two").unwrap();
    baseline_run(dir.path(), &wf, &[]);

    // Invalidate only S2's raw input, then scope both commands to S2.
    fs::write(dir.path().join("data/S2.raw"), "two!").unwrap();
    let (predicted_run, _) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap(), "--samples", "S2"],
        &[wf.to_str().unwrap(), "--samples", "S2"],
        "samples subset",
    );
    assert_eq!(
        predicted_run,
        HashSet::from([
            "trim_cohort_S2".to_string(),
            "align_cohort_S2".to_string(),
            "combine".to_string(),
        ]),
        "S2's rules and the queue-level combine re-execute; S1 stays protected"
    );
}

/// 11. `--rerun`: the preview classifies every up-to-date rule as forced
///     (run-forced); `run --rerun` executes exactly that set.
#[test]
fn parity_rerun_forces_completed_rules() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path(), "wf.oxoflow", &fresh_workflow());
    fs::write(dir.path().join("in.txt"), "v1\n").unwrap();
    baseline_run(dir.path(), &wf, &[]);

    let (_, _) = assert_parity(
        dir.path(),
        &["wf.oxoflow", "--rerun"],
        &["wf.oxoflow", "--rerun"],
        "rerun",
    );
    // With --rerun the completed rules must ALL re-execute (the gate rule
    // stays out — its `when` is false even under force).
    let forced = preview_plan(dir.path(), &["wf.oxoflow", "--rerun"]).0;
    assert_eq!(
        forced,
        HashSet::from(["step1".to_string(), "step2".to_string()])
    );
}

/// 12. `--arg` / trailing KEY=VALUE overrides: identical accepted forms
///     and identical invalidation on both sides. Each form runs in its own
///     directory so one form's execution cannot leak state into the other's
///     prediction.
#[test]
fn parity_arg_override_and_positional_forms_match_run() {
    // The positional (trailing KEY=VALUE) form forces command flags to
    // come BEFORE the override (issue #71), so that form drives its run
    // manually; the --arg form goes through the standard runner.
    let check_form = |override_args: &[&str], positional: bool| -> HashSet<String> {
        let dir = tempfile::tempdir().unwrap();
        let wf = write_workflow(dir.path(), "wf.oxoflow", &fresh_workflow());
        fs::write(dir.path().join("in.txt"), "v1\n").unwrap();
        baseline_run(dir.path(), &wf, &[]);

        // Flipping enable_gate makes the `when` gate true: the gate rule runs.
        let preview_args: Vec<&str> = [&["wf.oxoflow"], override_args].concat();
        let (pred, _) = preview_plan(dir.path(), &preview_args);
        let _ = fs::remove_file(dir.path().join(EXEC_LOG));
        if positional {
            let out = oxo_flow()
                .args([&["run", "-j", "2", "wf.oxoflow"], override_args].concat())
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "positional run failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        } else {
            let mut args = vec!["run"];
            args.extend_from_slice(override_args);
            args.extend_from_slice(&["-j", "2", "wf.oxoflow"]);
            let out = oxo_flow()
                .args(&args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "arg-form run failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let actual = executed(dir.path());
        assert_eq!(pred, actual, "override parity violation");
        assert!(pred.contains("gate"), "gate must run with the override");
        pred
    };
    let a = check_form(&["--arg", "enable_gate=1"], false);
    let b = check_form(&["enable_gate=1"], true);
    assert_eq!(a, b, "--arg and KEY=VALUE must agree");
}

/// 13. `--samples @sheet`: preview and run expand the sheet samples identically.
///
/// The wildcard instance is named `analyze_cli-specified_S2` (group +
/// underscore naming) while the fixture shell logs `analyze-{sample}` →
/// `analyze-S2`; both sides are normalized to the sample part before
/// comparing — the parity contract is about WHICH instances run, not the
/// underscore/hyphen spelling.
#[test]
fn parity_samples_sheet_override_expands_the_same_instances() {
    let normalize = |names: &HashSet<String>| -> HashSet<String> {
        names
            .iter()
            .map(|n| {
                n.strip_prefix("analyze")
                    .and_then(|rest| rest.trim_start_matches(['-', '_']).rsplit('_').next())
                    .unwrap_or(n.as_str())
                    .to_string()
            })
            .collect()
    };

    let dir = tempfile::tempdir().unwrap();
    let wf_toml = r#"[workflow]
name = "parity-samples"
version = "1.0"

[[rules]]
name = "prep"
output = ["catalog.txt"]
shell = "echo prep >> exec_log.txt; echo done > catalog.txt"

[[rules]]
name = "analyze"
input = ["catalog.txt"]
output = ["out/{sample}.txt"]
shell = "echo analyze-{sample} >> exec_log.txt; touch out/{sample}.txt"
"#;
    let wf = write_workflow(dir.path(), "wf.oxoflow", wf_toml);
    // Invocation-side sample selection: a workflow with NO declared samples
    // gains them from a samplesheet (the `--samples @path` override).
    fs::write(dir.path().join("s1.tsv"), "name\tsamples\ncohort\tS1\n").unwrap();
    fs::write(dir.path().join("s2.tsv"), "name\tsamples\ncohort\tS2\n").unwrap();
    baseline_run(dir.path(), &wf, &["--samples", "@s1.tsv"]);

    let (pred, _) = preview_plan(dir.path(), &["wf.oxoflow", "--samples", "@s2.tsv"]);
    let _ = fs::remove_file(dir.path().join(EXEC_LOG));
    let out = oxo_flow()
        .args(["run", "-j", "2", "wf.oxoflow", "--samples", "@s2.tsv"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "sample run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let actual = executed(dir.path());
    assert_eq!(
        normalize(&pred),
        normalize(&actual),
        "samples-sheet parity violation (pred {pred:?} vs run {actual:?})"
    );
    assert!(
        normalize(&pred).contains("S2"),
        "expected the sheet sample's instance: {pred:?}"
    );
}

/// 14. `--resume-failed`: the preview re-runs failed rules and keeps
///     completed ones skipped, exactly like the run.
///
/// NOTE: the failing rule fails again on re-run, so the run exits non-zero
/// BY DESIGN — the parity check tolerates that and compares the executed
/// set from the log instead.
#[test]
fn parity_resume_failed_reruns_only_failures() {
    let dir = tempfile::tempdir().unwrap();
    let wf_toml = r#"[workflow]
name = "parity-resume-failed"
version = "1.0"

[[rules]]
name = "ok_rule"
output = ["ok.txt"]
shell = "echo ok_rule >> exec_log.txt; echo ok > ok.txt"

[[rules]]
name = "bad_rule"
output = ["bad.txt"]
shell = "echo bad_rule >> exec_log.txt; exit 3"
"#;
    let _wf = write_workflow(dir.path(), "wf.oxoflow", wf_toml);
    // First run: ok_rule completes, bad_rule fails.
    let out = oxo_flow()
        .args(["run", "wf.oxoflow", "-j", "2"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "the failing run must fail");
    let _ = fs::remove_file(dir.path().join(EXEC_LOG));

    // Predict, then run TOLERATING the expected failure of bad_rule.
    let (pred, _) = preview_plan(dir.path(), &["wf.oxoflow", "--resume-failed"]);
    let _ = fs::remove_file(dir.path().join(EXEC_LOG));
    let out = oxo_flow()
        .args(["run", "wf.oxoflow", "--resume-failed", "-j", "2"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success(), "bad_rule must fail again");
    let actual = executed(dir.path());
    assert_eq!(pred, actual, "resume-failed parity violation");
    assert_eq!(
        pred,
        HashSet::from(["bad_rule".to_string()]),
        "only the failed rule re-runs: {pred:?}"
    );
}

/// 15. Non-terminal execution records (issue #1083 F1): a rule left with a
///     `running` record by a dead run has untrusted partial outputs on
///     disk. Both the preview and the run must treat it as never completed
///     — the on-disk output's existence/mtime is never a freshness verdict
///     for a non-terminal record (preview `Interrupted` status; executor
///     gate `interrupted_before_start`). Issue #77 parity is untouched:
///     rules with NO record at all keep the existence-based skip.
#[test]
fn parity_stale_running_record_never_trusts_partial_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(dir.path(), "chain.oxoflow", &chain_workflow());
    fs::write(dir.path().join("in.txt"), "data-aaaa").unwrap();
    baseline_run(dir.path(), &wf, &[]);

    // Simulate a dead run: step2 was in flight when the process died. Its
    // output file still sits on disk, fresh and complete-looking, but the
    // checkpoint says it never reached a terminal state — no completion
    // record, no input manifest, only the in-flight marker (issue #685
    // `running` set) plus a `running` execution record in `rule_runs`,
    // which is what `was_interrupted` reads on restart (#1083).
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&checkpoint).unwrap()).unwrap();
    json["completed_rules"]
        .as_array_mut()
        .unwrap()
        .retain(|v| v.as_str() != Some("step2"));
    if let Some(manifests) = json["input_manifests"].as_object_mut() {
        manifests.remove("step2");
    }
    json["rule_runs"]["step2"]["status"] = serde_json::json!("running");
    json["running"] = serde_json::json!(["step2"]);
    fs::write(&checkpoint, serde_json::to_string_pretty(&json).unwrap()).unwrap();

    // Parity: preview and run agree — step2 re-runs (partial outputs are
    // untrusted), step1 stays protected. The executed set must contain
    // step2 and NOT step1.
    let (predicted_run, predicted_skip) = assert_parity(
        dir.path(),
        &[wf.to_str().unwrap()],
        &[wf.to_str().unwrap()],
        "stale running record",
    );
    assert_eq!(
        predicted_run,
        HashSet::from(["step2".to_string()]),
        "a running-record rule with a fresh-looking partial output must re-run: \
         {predicted_run:?}"
    );
    assert_eq!(
        predicted_skip,
        HashSet::from(["step1".to_string()]),
        "completed rules without a running record stay protected: {predicted_skip:?}"
    );
}

/// Run the CLI in `dir` and return `(success, parsed_stdout_json, stderr)`.
/// Unlike [`run_ok`], tolerates a non-zero exit (dry-run refusals and failed
/// runs still emit their JSON document on stdout).
fn command_json(dir: &Path, args: &[&str]) -> (bool, serde_json::Value, String) {
    let out = oxo_flow()
        .args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn CLI with {args:?}: {e}"));
    let value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "`oxo-flow {}` stdout is not JSON: {e}\nstdout: {}\nstderr: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (
        out.status.success(),
        value,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The checkpoint-preview plan status for `name`, if present.
fn preview_status(doc: &serde_json::Value, name: &str) -> Option<String> {
    doc.pointer("/checkpoint_preview/plan")?
        .as_array()?
        .iter()
        .find(|entry| entry["name"] == name)?
        .get("status")?
        .as_str()
        .map(str::to_string)
}

/// Issue #1669: a `when`-false rule downstream of a skipped optional rule.
/// Preview treats `when` as dominant (`skip-when-condition`, `runnable: true`),
/// so `run` must skip it by its own gate too — never a required failure or a
/// blocked outcome — for literal, config-based, required, `required = false`,
/// optional, and transitive-chain dependents. Non-`when` and `when`-true
/// controls must still block/fail as documented.
#[test]
fn parity_when_false_downstream_of_skipped_optional() {
    // The issue's literal-condition repro, with the downstream edge the
    // original snippet omitted: `req` consumes the skipped optional
    // producer's output, so pre-fix it fails as blocked while preview shows
    // `skip-when-condition`.
    {
        let dir = tempfile::tempdir().unwrap();
        let wf = write_workflow(
            dir.path(),
            "repro.oxoflow",
            r#"[workflow]
name = "when-optional"
version = "1.0.0"

[[rules]]
name = "opt"
optional = true
input = ["missing.txt"]
output = ["opt.txt"]
shell = "echo opt >> exec_log.txt; cp missing.txt opt.txt"

[[rules]]
name = "req"
when = "false"
input = ["opt.txt"]
output = ["req.txt"]
shell = "echo req >> exec_log.txt; cp opt.txt req.txt"
"#,
        );
        let (ok, dry, stderr) =
            command_json(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert!(ok, "issue repro dry-run must be runnable: {dry}\n{stderr}");
        assert_eq!(dry["runnable"], serde_json::json!(true), "{dry}");
        assert_eq!(dry["blocked"], serde_json::json!([]), "{dry}");
        assert_eq!(
            preview_status(&dry, "req").as_deref(),
            Some("skip-when-condition"),
            "{dry}"
        );
        let _ = fs::remove_file(dir.path().join(EXEC_LOG));
        let (ok, run, stderr) = command_json(dir.path(), &["run", "--json", wf.to_str().unwrap()]);
        assert!(ok, "issue repro run must succeed: {run}\n{stderr}");
        assert_eq!(run["status"], "completed", "{run}");
        assert_eq!(run["results"]["skipped"], 2, "{run}");
        assert_eq!(run["results"]["failed"], 0, "{run}");
        assert_eq!(run["results"]["blocked"], 0, "{run}");
        assert!(executed(dir.path()).is_empty());
        assert!(!dir.path().join("req.txt").exists());
    }

    // A dependent of the skipped optional producer: literal `when = "false"`
    // (required), config-based `when = "config.enable"` (required),
    // `required = false`, optional, and a transitive chain through a
    // `required = false` blocked intermediate. All must skip by when.
    let success_cases: [(&str, &str, &str, &str, &str, u64, u64); 5] = [
        (
            "literal-required",
            "",
            r#"[[rules]]
name = "req"
when = "false"
input = ["opt.txt"]
output = ["req.txt"]
shell = "echo req >> exec_log.txt; cp opt.txt req.txt""#,
            "req",
            "req.txt",
            2,
            0,
        ),
        (
            "config-required",
            "[config]\nenable = false\n",
            r#"[[rules]]
name = "req"
when = "config.enable"
input = ["opt.txt"]
output = ["req.txt"]
shell = "echo req >> exec_log.txt; cp opt.txt req.txt""#,
            "req",
            "req.txt",
            2,
            0,
        ),
        (
            "required-false",
            "",
            r#"[[rules]]
name = "soft"
required = false
when = "false"
input = ["opt.txt"]
output = ["soft.txt"]
shell = "echo soft >> exec_log.txt; cp opt.txt soft.txt""#,
            "soft",
            "soft.txt",
            2,
            0,
        ),
        (
            "optional-downstream",
            "",
            r#"[[rules]]
name = "opt_down"
optional = true
when = "false"
input = ["opt.txt"]
output = ["opt_down.txt"]
shell = "echo opt_down >> exec_log.txt; cp opt.txt opt_down.txt""#,
            "opt_down",
            "opt_down.txt",
            2,
            0,
        ),
        (
            "transitive-through-required-false",
            "",
            r#"[[rules]]
name = "mid"
required = false
input = ["opt.txt"]
output = ["mid.txt"]
shell = "echo mid >> exec_log.txt; cp opt.txt mid.txt"

[[rules]]
name = "final"
when = "false"
input = ["mid.txt"]
output = ["final.txt"]
shell = "echo final >> exec_log.txt; cp mid.txt final.txt""#,
            "final",
            "final.txt",
            3,
            1,
        ),
    ];
    for (label, config_section, downstream, skipped_rule, output, skipped, blocked) in success_cases
    {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            r#"[workflow]
name = "when-optional-{label}"
version = "1.0.0"

{config_section}[[rules]]
name = "opt"
optional = true
input = ["missing.txt"]
output = ["opt.txt"]
shell = "echo opt >> exec_log.txt; cp missing.txt opt.txt"

{downstream}
"#
        );
        let wf = write_workflow(dir.path(), "wf.oxoflow", &toml);
        let (ok, dry, stderr) =
            command_json(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert!(ok, "[{label}] dry-run must be runnable: {dry}\n{stderr}");
        assert_eq!(dry["runnable"], serde_json::json!(true), "[{label}] {dry}");
        assert_eq!(dry["blocked"], serde_json::json!([]), "[{label}] {dry}");
        assert_eq!(
            dry["optional_skipped"],
            serde_json::json!([{"rule": "opt", "missing": ["missing.txt"]}]),
            "[{label}] {dry}"
        );
        assert_eq!(
            preview_status(&dry, skipped_rule).as_deref(),
            Some("skip-when-condition"),
            "[{label}] downstream rule must preview as when-skipped: {dry}"
        );

        let _ = fs::remove_file(dir.path().join(EXEC_LOG));
        let (ok, run, stderr) = command_json(
            dir.path(),
            &["run", "--json", wf.to_str().unwrap(), "-j", "2"],
        );
        assert!(ok, "[{label}] run must succeed: {run}\n{stderr}");
        assert_eq!(run["status"], "completed", "[{label}] {run}");
        assert_eq!(run["results"]["skipped"], skipped, "[{label}] {run}");
        assert_eq!(run["results"]["failed"], 0, "[{label}] {run}");
        assert_eq!(run["results"]["blocked"], blocked, "[{label}] {run}");
        assert!(
            executed(dir.path()).is_empty(),
            "[{label}] no rule shell may execute, got {:?}",
            executed(dir.path())
        );
        assert!(
            !dir.path().join(output).exists(),
            "[{label}] skipped downstream must not create {output}"
        );
    }

    // Controls: when-true and non-when required dependents stay blocked and
    // fail the run exactly as documented (preview non-runnable + blocked
    // entry; run exit non-zero with the skipped-upstream diagnostic).
    let blocked_controls = [
        (
            "when-true",
            "[config]\nenable = true\n",
            r#"[[rules]]
name = "req"
when = "config.enable"
input = ["opt.txt"]
output = ["req.txt"]
shell = "echo req >> exec_log.txt; cp opt.txt req.txt""#,
        ),
        (
            "non-when",
            "",
            r#"[[rules]]
name = "req"
input = ["opt.txt"]
output = ["req.txt"]
shell = "echo req >> exec_log.txt; cp opt.txt req.txt""#,
        ),
    ];
    for (label, config_section, downstream) in blocked_controls {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            r#"[workflow]
name = "when-optional-blocked-{label}"
version = "1.0.0"

{config_section}[[rules]]
name = "opt"
optional = true
input = ["missing.txt"]
output = ["opt.txt"]
shell = "echo opt >> exec_log.txt; cp missing.txt opt.txt"

{downstream}
"#
        );
        let wf = write_workflow(dir.path(), "wf.oxoflow", &toml);
        let (ok, dry, stderr) =
            command_json(dir.path(), &["dry-run", "--json", wf.to_str().unwrap()]);
        assert!(
            !ok,
            "[{label}] dry-run must refuse a blocked required consumer: {dry}\n{stderr}"
        );
        assert_eq!(dry["runnable"], serde_json::json!(false), "[{label}] {dry}");
        let blocked = dry["blocked"].as_array().expect("blocked array");
        assert_eq!(blocked.len(), 1, "[{label}] {dry}");
        assert_eq!(blocked[0]["rule"], "req", "[{label}] {dry}");
        assert_eq!(blocked[0]["optional_upstream"], "opt", "[{label}] {dry}");
        assert_eq!(
            preview_status(&dry, "req").as_deref(),
            Some("skip-blocked-optional-dependency"),
            "[{label}] {dry}"
        );

        let _ = fs::remove_file(dir.path().join(EXEC_LOG));
        let (ok, run, stderr) = command_json(
            dir.path(),
            &["run", "--json", wf.to_str().unwrap(), "-j", "2"],
        );
        assert!(
            !ok,
            "[{label}] run must fail the blocked required rule: {run}\n{stderr}"
        );
        assert_eq!(run["status"], "failed", "[{label}] {run}");
        assert_eq!(run["results"]["failed"], 1, "[{label}] {run}");
        assert_eq!(run["results"]["blocked"], 1, "[{label}] {run}");
        assert!(
            stderr.contains("req — blocked by skipped upstream dependency")
                && stderr.contains("'opt'"),
            "[{label}] diagnostic: {stderr}"
        );
        assert!(
            executed(dir.path()).is_empty(),
            "[{label}] no shell may run"
        );
        assert!(!dir.path().join("req.txt").exists(), "[{label}]");
    }
}

/// Issue #1669 propagation path: a `when`-false rule downstream of a failed
/// upstream dependency is skipped by its own gate (not marked blocked or
/// failed) under `--keep-going`, matching its preview `SkippedByWhen` status.
#[test]
fn when_false_downstream_of_failed_upstream_is_skipped_not_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let wf = write_workflow(
        dir.path(),
        "failed-upstream.oxoflow",
        r#"[workflow]
name = "when-after-failure"
version = "1.0.0"

[[rules]]
name = "boom"
output = ["boom.txt"]
shell = "echo boom >> exec_log.txt; exit 1"

[[rules]]
name = "after"
when = "false"
input = ["boom.txt"]
output = ["after.txt"]
shell = "echo after >> exec_log.txt; cp boom.txt after.txt"
"#,
    );
    let (ok, run, stderr) = command_json(
        dir.path(),
        &[
            "run",
            "--json",
            "--keep-going",
            wf.to_str().unwrap(),
            "-j",
            "2",
        ],
    );
    assert!(
        !ok,
        "the failed producer must still fail the run: {run}\n{stderr}"
    );
    assert_eq!(run["status"], "failed", "{run}");
    assert_eq!(run["results"]["failed"], 1, "{run}");
    assert_eq!(run["results"]["skipped"], 1, "{run}");
    assert_eq!(run["results"]["blocked"], 0, "{run}");
    assert!(
        !stderr.contains("after — blocked by"),
        "when-false dependent must not be reported blocked: {stderr}"
    );
    assert_eq!(
        executed(dir.path()),
        HashSet::from(["boom".to_string()]),
        "only the failing producer may execute"
    );
    assert!(!dir.path().join("after.txt").exists());
}
