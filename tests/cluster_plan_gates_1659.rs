//! Issue #1659: cluster-only plan gates shared across `run --profile`,
//! `cluster submit` (including `--dry-run`), and cluster-routed
//! `dry-run --profile`, plus the profile-aware `To execute:` hint.

mod common;
use common::{oxo_flow_cmd, workspace_bin};

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const PROFILE: &str = r#"
[cluster]
backend = "slurm"
partition = "compute"
"#;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mock-scheduler")
}

fn write_profile(dir: &Path, name: &str, body: &str) {
    let profiles = dir.join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(profiles.join(format!("{name}.toml")), body).unwrap();
}

fn write_workflow(dir: &Path, body: &str) -> PathBuf {
    let wf = dir.join("wf.oxoflow");
    std::fs::write(&wf, body).unwrap();
    wf
}

struct DirectiveCase {
    flag_line: &'static str,
    rule: &'static str,
    code: &'static str,
}

const CASES: [DirectiveCase; 3] = [
    DirectiveCase {
        flag_line: "scratch = true",
        rule: "sort_bam",
        code: "CLUSTER_SCRATCH",
    },
    DirectiveCase {
        flag_line: "localrule = true",
        rule: "stage_refs",
        code: "CLUSTER_LOCALRULE",
    },
    DirectiveCase {
        flag_line: "checkpoint = true\ncheckpoint_manifest = \"manifest.toml\"",
        rule: "discover",
        code: "CLUSTER_CHECKPOINT_REENTRY",
    },
];

fn single_rule_workflow(case: &DirectiveCase) -> String {
    format!(
        r#"[workflow]
name = "gate"
version = "1.0.0"

[[rules]]
name = "{}"
{}
output = ["out.txt"]
shell = "touch out.txt"
"#,
        case.rule, case.flag_line
    )
}

fn output_for(dir: &Path, cmd: &mut Command) -> Output {
    cmd.current_dir(dir)
        .env("NO_COLOR", "1")
        .env(
            "PATH",
            format!(
                "{}:{}",
                fixtures_dir().display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .output()
        .unwrap_or_else(|e| panic!("failed to spawn test command: {e}"))
}

fn assert_shared_message(stderr: &str, case: &DirectiveCase) {
    assert!(
        stderr.contains(case.flag_line.lines().next().unwrap()),
        "refusal must name the directive:\n{stderr}"
    );
    assert!(
        stderr.contains(case.rule),
        "refusal must name the offending rule:\n{stderr}"
    );
    assert!(
        stderr.contains("cannot be honored on the cluster path")
            || stderr.contains("not supported on the cluster path yet"),
        "refusal must use the shared cluster-path wording:\n{stderr}"
    );
    assert!(
        stderr.contains("oxo-flow run"),
        "refusal must point at the local path:\n{stderr}"
    );
}

fn run_profile(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.arg("run")
        .arg("wf.oxoflow")
        .arg("--profile")
        .arg("slurm");
    cmd.args(args);
    output_for(dir, &mut cmd)
}

fn dry_run_profile(dir: &Path, args: &[&str]) -> Output {
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.arg("dry-run")
        .arg("wf.oxoflow")
        .arg("--profile")
        .arg("slurm");
    cmd.args(args);
    output_for(dir, &mut cmd)
}

fn cluster_submit(dir: &Path, backend: &str, out: &str, args: &[&str]) -> Output {
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["cluster", "submit", "wf.oxoflow", "-b", backend, "-o", out]);
    cmd.args(args);
    output_for(dir, &mut cmd)
}

/// Every surface refuses each directive with the same actionable message;
/// `cluster submit` writes nothing (real and `--dry-run`) and `dry-run
/// --profile` is non-runnable/non-zero with no `To execute:` suggestion.
fn assert_directive_rejected_everywhere(case: &DirectiveCase) {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(dir.path(), &single_rule_workflow(case));
    write_profile(dir.path(), "slurm", PROFILE);

    // 1. `run --profile`
    let out = run_profile(dir.path(), &[]);
    assert!(
        !out.status.success(),
        "run --profile must refuse `{}`",
        case.flag_line
    );
    assert_shared_message(&String::from_utf8_lossy(&out.stderr), case);

    // 2. `cluster submit` — real and --dry-run refuse before writing anything.
    for (out_name, extra) in [("submit_real", &[][..]), ("submit_dry", &["--dry-run"][..])] {
        let out = cluster_submit(dir.path(), "slurm", out_name, extra);
        assert!(
            !out.status.success(),
            "cluster submit {extra:?} must refuse `{}`",
            case.flag_line
        );
        assert_shared_message(&String::from_utf8_lossy(&out.stderr), case);
        assert!(
            !dir.path().join(out_name).exists(),
            "cluster submit {extra:?} must not create its output directory before the plan gate"
        );
        assert!(
            !dir.path().join("logs").exists(),
            "cluster submit {extra:?} must not create the workflow logs/ dir before the plan gate"
        );
    }

    // 3. `dry-run --profile` (human) — non-runnable, non-zero, no suggestion.
    let out = dry_run_profile(dir.path(), &[]);
    assert!(
        !out.status.success(),
        "dry-run --profile must exit non-zero for `{}`",
        case.flag_line
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_shared_message(&stderr, case);
    assert!(
        stderr.contains("plan is not runnable"),
        "dry-run must mark the plan not runnable:\n{stderr}"
    );
    assert!(
        !stderr.contains("To execute:") && !stderr.contains("oxo-flow run "),
        "refused cluster dry-run must not suggest execution:\n{stderr}"
    );

    // 4. `dry-run --profile --json` — #1646 runnable/blocked contract.
    let out = dry_run_profile(dir.path(), &["--json"]);
    assert!(
        !out.status.success(),
        "dry-run --profile --json must exit non-zero for `{}`",
        case.flag_line
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("To execute:"),
        "JSON refusal must not suggest execution:\n{stderr}"
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "dry-run --json output is not JSON: {e}\nstdout: {}",
            String::from_utf8_lossy(&out.stdout)
        )
    });
    assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
    let blocked = doc["blocked"].as_array().expect("blocked array");
    let entry = blocked
        .iter()
        .find(|entry| entry["code"] == case.code)
        .unwrap_or_else(|| panic!("missing {} blocker in {doc}", case.code));
    assert_eq!(entry["kind"], "cluster_plan_gate", "{doc}");
    assert_eq!(
        entry["directive"],
        case.flag_line.lines().next().unwrap(),
        "{doc}"
    );
    assert_eq!(entry["rule"], case.rule, "{doc}");
    assert_eq!(entry["rules"], serde_json::json!([case.rule]), "{doc}");
    assert!(
        entry["message"].as_str().unwrap().contains("cluster path"),
        "{doc}"
    );
}

#[test]
fn scratch_rejected_by_run_profile_submit_and_cluster_dry_run() {
    assert_directive_rejected_everywhere(&CASES[0]);
}

#[test]
fn localrule_rejected_by_run_profile_submit_and_cluster_dry_run() {
    assert_directive_rejected_everywhere(&CASES[1]);
}

#[test]
fn checkpoint_reentry_rejected_by_run_profile_submit_and_cluster_dry_run() {
    assert_directive_rejected_everywhere(&CASES[2]);
}

/// Default (`sample_pattern`) discovered instances are named individually in
/// every surface's refusal message, and all offenders are sorted.
#[test]
fn discovered_instances_are_named_by_every_cluster_surface() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("data")).unwrap();
    for s in ["S1", "S2"] {
        std::fs::write(dir.path().join(format!("data/{s}.txt")), "x").unwrap();
    }
    write_workflow(
        dir.path(),
        r#"[workflow]
name = "discovered"
version = "1.0.0"
sample_pattern = "data/{sample}.txt"

[[rules]]
name = "step"
input = ["data/{sample}.txt"]
output = ["out/{sample}.txt"]
scratch = true
shell = "mkdir -p out && cp data/{sample}.txt out/{sample}.txt"
"#,
    );
    write_profile(dir.path(), "slurm", PROFILE);

    let expected = ["step_auto-discovered_S1", "step_auto-discovered_S2"];
    let out = run_profile(dir.path(), &[]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("2 rules"), "{stderr}");
    for name in expected {
        assert!(
            stderr.contains(name),
            "run --profile must name {name}:\n{stderr}"
        );
    }
    assert!(
        stderr.contains("  step_auto-discovered_S1\n  step_auto-discovered_S2"),
        "offenders must be emitted in deterministic sorted order:\n{stderr}"
    );

    let out = cluster_submit(dir.path(), "slurm", "discovered_out", &[]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("2 rules"), "{stderr}");
    for name in expected {
        assert!(
            stderr.contains(name),
            "cluster submit must name {name}:\n{stderr}"
        );
    }
    assert!(!dir.path().join("discovered_out").exists());

    let out = dry_run_profile(dir.path(), &["--json"]);
    assert!(!out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
    let entry = doc["blocked"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["code"] == "CLUSTER_SCRATCH")
        .expect("scratch blocker");
    assert_eq!(entry["rules"], serde_json::json!(expected), "{doc}");
    assert_eq!(
        entry["message"]
            .as_str()
            .unwrap()
            .matches("step_auto-discovered")
            .count(),
        2,
        "{doc}"
    );
}

/// Runtime-discovered `output_pattern` consumers are instantiated only after
/// their producer completes; the shared gate re-runs in the merge hook and
/// refuses a discovered instance carrying a cluster-only directive.
#[test]
fn runtime_discovered_instances_are_rejected_before_submission() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("sched")).unwrap();
    write_workflow(
        root,
        r#"[workflow]
name = "discovered-output-pattern"

[[sample_groups]]
name = "samples"
samples = ["S1", "S2"]

[[rules]]
name = "split"
output_pattern = "results/chunks/{sample}_{part}.txt"
shell = "mkdir -p results/chunks && echo part-A > results/chunks/{sample}_p1.txt && echo part-B > results/chunks/{sample}_p2.txt"

[[rules]]
name = "collect"
input = ["results/chunks/{sample}_{part}.txt"]
output = ["results/merged/{sample}_{part}.txt"]
scratch = true
shell = "mkdir -p results/merged && cat {input} > {output}"
"#,
    );
    write_profile(
        root,
        "slurm",
        r#"[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    );

    // dry-run --profile inspects the deferred consumer template conservatively
    // (its runtime instance names are not known yet).
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["dry-run", "wf.oxoflow", "--profile", "slurm", "--json"]);
    let out = output_for(root, &mut cmd);
    assert!(
        !out.status.success(),
        "dry-run --profile must refuse a deferred scratch consumer template"
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
    let entry = doc["blocked"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["code"] == "CLUSTER_SCRATCH")
        .expect("deferred scratch blocker");
    assert_eq!(entry["rules"], serde_json::json!(["collect"]), "{doc}");
    assert!(
        entry["message"].as_str().unwrap().contains("collect"),
        "{doc}"
    );
    assert!(!root.join("results").exists(), "dry-run stays read-only");

    // cluster submit refuses before rendering the producer scripts.
    let out = cluster_submit(root, "slurm", "deferred_out", &[]);
    assert!(
        !out.status.success(),
        "cluster submit must refuse a deferred scratch consumer template"
    );
    let submit_stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        submit_stderr.contains("`scratch = true` cannot be honored on the cluster path")
            && submit_stderr.contains("collect"),
        "cluster submit must use the shared message naming the template:\n{submit_stderr}"
    );
    assert!(!root.join("deferred_out").exists());
    assert!(!root.join("logs").exists());

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "--profile", "slurm"])
        .env("MOCK_SCHEDULER_DIR", root.join("sched"));
    let out = output_for(root, &mut cmd);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success(),
        "a discovered consumer with scratch=true must fail the run:\n{stderr}"
    );
    assert!(
        stderr.contains("`scratch = true` cannot be honored on the cluster path"),
        "the shared message must name the directive:\n{stderr}"
    );
    assert!(
        stderr.contains("4 rules"),
        "every discovered instance must be named:\n{stderr}"
    );
    for name in [
        "collect_S1_p1",
        "collect_S1_p2",
        "collect_S2_p1",
        "collect_S2_p2",
    ] {
        assert!(stderr.contains(name), "must name {name}:\n{stderr}");
    }
    assert!(
        !root.join("results/merged").exists(),
        "a refused discovered consumer must never be submitted"
    );
}

/// Persisted `output_pattern_domains` replay (issue #1659 review): after a
/// local run persists the domain and the consumer outputs are missing,
/// `dry-run --profile` must replay the same consumer instances `run
/// --profile` does and refuse the `scratch = true` consumer instead of
/// reporting runnable.
#[test]
fn persisted_output_pattern_domain_replay_blocks_cluster_dry_run_like_run_profile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_workflow(
        root,
        r#"[workflow]
name = "deferred-replay"

[[sample_groups]]
name = "samples"
samples = ["S1", "S2"]

[[rules]]
name = "split"
output_pattern = "results/chunks/{sample}_{part}.txt"
shell = "mkdir -p results/chunks && echo part-A > results/chunks/{sample}_p1.txt && echo part-B > results/chunks/{sample}_p2.txt"

[[rules]]
name = "collect"
input = ["results/chunks/{sample}_{part}.txt"]
output = ["results/merged/{sample}_{part}.txt"]
scratch = true
shell = "mkdir -p results/merged && cat {input} > {output}"
"#,
    );
    write_profile(root, "slurm", PROFILE);

    // Local run persists the output_pattern domain and completes consumers.
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "-j", "1"]);
    let local = output_for(root, &mut cmd);
    assert!(
        local.status.success(),
        "local run failed:\n{}",
        String::from_utf8_lossy(&local.stderr)
    );
    let checkpoint: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join(".oxo-flow/checkpoint.json")).unwrap())
            .unwrap();
    assert!(
        !checkpoint["output_pattern_domains"]
            .as_object()
            .unwrap()
            .is_empty(),
        "local run must persist the output_pattern domain: {checkpoint}"
    );

    // Re-run state: consumer outputs are gone, so the replayed consumer
    // instances are non-skip for both surfaces.
    std::fs::remove_dir_all(root.join("results/merged")).unwrap();

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["dry-run", "wf.oxoflow", "--profile", "slurm", "--json"]);
    let out = output_for(root, &mut cmd);
    assert!(
        !out.status.success(),
        "dry-run --profile must replay the persisted domain and refuse scratch consumers"
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
    let expected = serde_json::json!([
        "collect_S1_p1",
        "collect_S1_p2",
        "collect_S2_p1",
        "collect_S2_p2"
    ]);
    let entry = doc["blocked"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["code"] == "CLUSTER_SCRATCH")
        .expect("replayed scratch blocker");
    assert_eq!(entry["rules"], expected, "{doc}");
    let plan = doc["plan"].as_array().unwrap();
    let collect = plan
        .iter()
        .find(|entry| entry["name"] == "collect_S1_p1")
        .expect("replayed consumer instance must be in the preview plan");
    assert_ne!(collect["status"], serde_json::json!("skip"), "{doc}");
    let split = plan
        .iter()
        .find(|entry| entry["name"] == "split_samples_S1")
        .expect("completed producer must be in the preview plan");
    assert_eq!(split["status"], serde_json::json!("skip"), "{doc}");

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "--profile", "slurm"]);
    let out = output_for(root, &mut cmd);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success(),
        "run --profile must also refuse the replayed scratch consumers:\n{stderr}"
    );
    assert_shared_message(
        &stderr,
        &DirectiveCase {
            flag_line: "scratch = true",
            rule: "collect_S1_p1",
            code: "CLUSTER_SCRATCH",
        },
    );
    assert!(
        stderr.contains("4 rules")
            && stderr
                .contains("  collect_S1_p1\n  collect_S1_p2\n  collect_S2_p1\n  collect_S2_p2"),
        "run --profile must name every replayed consumer:\n{stderr}"
    );
}

/// Config-invalidated producer (issue #1659 re-review): the persisted
/// output_pattern domain belongs to the old config and must NOT replay when
/// `--arg mode=b` invalidates the producer before planning. Dry-run must not
/// revisit the stale `collect_S1_p1` instance; it refuses the deferred
/// template conservatively while `run --profile` rediscovers the consumer at
/// runtime and refuses that instance.
#[test]
fn config_invalidated_producer_does_not_replay_stale_output_pattern_domain() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("sched")).unwrap();
    write_workflow(
        root,
        r#"[workflow]
name = "repro-config"

[config]
mode = "a"

[[sample_groups]]
name = "samples"
samples = ["S1"]

[[rules]]
name = "split"
output_pattern = "results/chunks/{sample}_{part}.txt"
shell = "mkdir -p results/chunks && if [ \"{config.mode}\" = \"a\" ]; then echo part > results/chunks/{sample}_p1.txt; fi"

[[rules]]
name = "collect"
input = ["results/chunks/{sample}_{part}.txt"]
output = ["results/merged/{sample}_{part}.txt"]
scratch = true
shell = "mkdir -p results/merged && cat {input} > {output}"
"#,
    );
    write_profile(
        root,
        "slurm",
        r#"[cluster]
backend = "slurm"
partition = "compute"
poll_interval = "200ms"
"#,
    );

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "-j", "1"]);
    let local = output_for(root, &mut cmd);
    assert!(
        local.status.success(),
        "local run failed:\n{}",
        String::from_utf8_lossy(&local.stderr)
    );

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args([
        "dry-run",
        "wf.oxoflow",
        "--profile",
        "slurm",
        "--arg",
        "mode=b",
        "--json",
    ]);
    let out = output_for(root, &mut cmd);
    assert!(
        !out.status.success(),
        "dry-run must not report runnable for a config-invalidated producer"
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
    let blocked = doc["blocked"].as_array().expect("blocked array");
    let scratch = blocked
        .iter()
        .find(|entry| entry["code"] == "CLUSTER_SCRATCH")
        .expect("deferred template scratch blocker");
    assert_eq!(
        scratch["rules"],
        serde_json::json!(["collect"]),
        "stale per-instance replay must not be credited; the deferred template is named:\n{doc}"
    );
    assert!(
        !doc.to_string().contains("collect_S1_p1"),
        "stale replayed instance must not appear in the plan:\n{doc}"
    );
    assert_eq!(doc["missing_inputs"], serde_json::json!([]), "{doc}");
    let plan = doc["plan"].as_array().unwrap();
    let split = plan
        .iter()
        .find(|entry| entry["name"] == "split_samples_S1")
        .expect("producer in preview plan");
    assert_ne!(split["status"], serde_json::json!("skip"), "{doc}");

    // run --profile invalidates the producer, replays 0 domains, then
    // rediscovers the existing chunk at runtime and rejects the instance.
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "--profile", "slurm", "--arg", "mode=b"])
        .env("RUST_LOG", "info")
        .env("MOCK_SCHEDULER_DIR", root.join("sched"));
    let out = output_for(root, &mut cmd);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success(),
        "run --profile must reject the runtime-discovered scratch consumer:\n{stderr}"
    );
    assert!(
        stderr.contains("replayed runtime-discovered output_pattern domains count=0")
            && stderr.contains("collect_S1_p1")
            && stderr.contains("`scratch = true` cannot be honored on the cluster path"),
        "run --profile must replay 0 domains then name the discovered consumer:\n{stderr}"
    );
}

/// Input-invalidated producer (issue #1659 re-review): a changed producer
/// input invalidates it before replay, so its stale persisted domain is not
/// reused by dry-run and the consumer is refused as a deferred template
/// rather than a stale instance.
#[test]
fn input_invalidated_producer_does_not_replay_stale_output_pattern_domain() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("sched")).unwrap();
    std::fs::write(root.join("raw.txt"), "v1\n").unwrap();
    write_workflow(
        root,
        r#"[workflow]
name = "repro-input"

[[sample_groups]]
name = "samples"
samples = ["S1"]

[[rules]]
name = "split"
input = ["raw.txt"]
output_pattern = "results/chunks/{sample}_{part}.txt"
shell = "mkdir -p results/chunks && cat raw.txt > /dev/null && echo part > results/chunks/{sample}_p1.txt"

[[rules]]
name = "collect"
input = ["results/chunks/{sample}_{part}.txt"]
output = ["results/merged/{sample}_{part}.txt"]
scratch = true
shell = "mkdir -p results/merged && cat {input} > {output}"
"#,
    );
    write_profile(
        root,
        "slurm",
        r#"[cluster]
backend = "slurm"
partition = "compute"
poll_interval = "200ms"
"#,
    );

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "-j", "1"]);
    let local = output_for(root, &mut cmd);
    assert!(
        local.status.success(),
        "local run failed:\n{}",
        String::from_utf8_lossy(&local.stderr)
    );

    // Change the producer's recorded input manifest.
    std::fs::write(root.join("raw.txt"), "v2\n").unwrap();

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["dry-run", "wf.oxoflow", "--profile", "slurm", "--json"]);
    let out = output_for(root, &mut cmd);
    assert!(
        !out.status.success(),
        "dry-run must not report runnable for an input-invalidated producer"
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
    let scratch = doc["blocked"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["code"] == "CLUSTER_SCRATCH")
        .expect("deferred template scratch blocker");
    assert_eq!(
        scratch["rules"],
        serde_json::json!(["collect"]),
        "stale replayed instance must not be used:\n{doc}"
    );
    assert!(
        !doc.to_string().contains("collect_S1_p1"),
        "stale replayed instance must not appear in the plan:\n{doc}"
    );
    let split = doc["plan"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"] == "split_samples_S1")
        .expect("producer in preview plan");
    assert_ne!(split["status"], serde_json::json!("skip"), "{doc}");

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "--profile", "slurm"])
        .env("RUST_LOG", "info")
        .env("MOCK_SCHEDULER_DIR", root.join("sched"));
    let out = output_for(root, &mut cmd);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        !out.status.success(),
        "run --profile must reject the rediscovered scratch consumer:\n{stderr}"
    );
    assert!(
        stderr.contains("replayed runtime-discovered output_pattern domains count=0")
            && stderr.contains("collect_S1_p1")
            && stderr.contains("`scratch = true` cannot be honored on the cluster path"),
        "run --profile must replay 0 domains then reject the discovered consumer:\n{stderr}"
    );
}

/// The shared gates apply to cloud backends too (standalone submit and
/// cluster-routed `run --profile`), with the same wording.
#[test]
fn cloud_backends_refuse_the_same_directives_before_rendering() {
    for case in &CASES {
        let dir = tempfile::tempdir().unwrap();
        write_workflow(dir.path(), &single_rule_workflow(case));
        write_profile(dir.path(), "k8s", "[cluster]\nbackend = \"kubernetes\"\n");

        for backend in ["kubernetes", "aws-batch", "gcp-batch", "tencent-batch"] {
            let out = cluster_submit(dir.path(), backend, "cloud_out", &[]);
            assert!(
                !out.status.success(),
                "{backend} submit must refuse `{}`",
                case.flag_line
            );
            assert_shared_message(&String::from_utf8_lossy(&out.stderr), case);
            assert!(
                !dir.path().join("cloud_out").exists(),
                "{backend} submit must not write scripts for a refused plan"
            );
        }
        assert!(!dir.path().join("logs").exists());

        let mut cmd = Command::new(workspace_bin("oxo-flow"));
        cmd.args(["run", "wf.oxoflow", "--profile", "k8s"]);
        let out = output_for(dir.path(), &mut cmd);
        assert!(
            !out.status.success(),
            "run --profile k8s must refuse `{}`",
            case.flag_line
        );
        assert_shared_message(&String::from_utf8_lossy(&out.stderr), case);

        let mut cmd = Command::new(workspace_bin("oxo-flow"));
        cmd.args(["dry-run", "wf.oxoflow", "--profile", "k8s", "--json"]);
        let out = output_for(dir.path(), &mut cmd);
        assert!(
            !out.status.success(),
            "dry-run --profile k8s must refuse `{}`",
            case.flag_line
        );
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
        assert!(
            doc["blocked"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["code"] == case.code),
            "cloud dry-run must report {} in blocked: {doc}",
            case.code
        );
    }
}

/// Local plans still honor the directives (only cluster-routed profiles
/// refuse them), and a non-cluster profile's hint carries the actual
/// `--profile` plus the local `-j` suggestion.
#[test]
fn local_and_nonclustered_profiles_keep_the_directives() {
    for case in &CASES {
        let dir = tempfile::tempdir().unwrap();
        write_workflow(dir.path(), &single_rule_workflow(case));
        write_profile(dir.path(), "batch", "[config]\nany_key = \"x\"\n");
        std::fs::create_dir_all(dir.path().join("work")).unwrap();

        for args in [
            vec!["dry-run", "wf.oxoflow", "--json"],
            vec![
                "dry-run",
                "wf.oxoflow",
                "--profile",
                "batch",
                "--workdir",
                "work",
                "--json",
            ],
        ] {
            let mut cmd = Command::new(workspace_bin("oxo-flow"));
            cmd.args(&args);
            let out = output_for(dir.path(), &mut cmd);
            assert!(
                out.status.success(),
                "local dry-run {args:?} must accept `{}`:\n{}",
                case.flag_line,
                String::from_utf8_lossy(&out.stderr)
            );
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(doc["runnable"], serde_json::json!(true), "{doc}");
            assert_eq!(doc["blocked"], serde_json::json!([]), "{doc}");
        }

        let mut cmd = Command::new(workspace_bin("oxo-flow"));
        cmd.args([
            "dry-run",
            "wf.oxoflow",
            "--profile",
            "batch",
            "--workdir",
            "work",
        ]);
        let out = output_for(dir.path(), &mut cmd);
        assert!(out.status.success());
        let stderr = String::from_utf8_lossy(&out.stderr);
        let hint = stderr
            .lines()
            .find(|line| line.contains("To execute:"))
            .unwrap_or_else(|| panic!("missing To execute hint:\n{stderr}"));
        assert!(hint.contains("--profile batch"), "{hint}");
        assert!(hint.contains("-d work"), "{hint}");
        assert!(hint.contains(" -j "), "{hint}");
    }
}

/// A runnable cluster-routed preview suggests `run --profile <name>` (no
/// local `-j`) and carries the active workdir/selection flags.
#[test]
fn cluster_profile_hint_uses_actual_profile_and_invocation_context() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("work")).unwrap();
    write_workflow(
        dir.path(),
        r#"[workflow]
name = "hint"
version = "1.0.0"

[[rules]]
name = "step"
output = ["work/out.txt"]
shell = "mkdir -p work && touch work/out.txt"
"#,
    );
    write_profile(dir.path(), "slurm", PROFILE);

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args([
        "dry-run",
        "wf.oxoflow",
        "--profile",
        "slurm",
        "-d",
        "work",
        "-t",
        "step",
        "--cache-dir",
        "cache",
        "--skip-ref-build",
        "--rerun",
        "--verify-outputs",
    ]);
    let out = output_for(dir.path(), &mut cmd);
    assert!(
        out.status.success(),
        "cluster profile dry-run must succeed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let hint = stderr
        .lines()
        .find(|line| line.contains("To execute:"))
        .unwrap_or_else(|| panic!("missing To execute hint:\n{stderr}"));
    assert!(hint.contains("oxo-flow run wf.oxoflow"), "{hint}");
    assert!(hint.contains("--profile slurm"), "{hint}");
    assert!(hint.contains("-d work"), "{hint}");
    assert!(hint.contains("-t step"), "{hint}");
    assert!(hint.contains("--cache-dir cache"), "{hint}");
    assert!(hint.contains("--skip-ref-build"), "{hint}");
    assert!(hint.contains("--rerun"), "{hint}");
    assert!(hint.contains("--verify-outputs"), "{hint}");
    assert!(
        !hint.contains(" -j "),
        "cluster hint must not propose the local -j counter: {hint}"
    );

    // JSON contract: runnable cluster plan, no blocked entries, and the
    // `profile` field still names the active profile.
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["dry-run", "wf.oxoflow", "--profile", "slurm", "--json"]);
    let out = output_for(dir.path(), &mut cmd);
    assert!(out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(true), "{doc}");
    assert_eq!(doc["blocked"], serde_json::json!([]), "{doc}");
    assert_eq!(doc["profile"], serde_json::json!("slurm"), "{doc}");
}

/// A `when = "false"` rule declaring a cluster-only directive is
/// non-runnable on every surface: full `cluster submit`, targeted submit,
/// `run --profile`, and `dry-run --profile` all skip it instead of refusing.
#[test]
fn when_false_directive_rule_is_skipped_consistently_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("sched")).unwrap();
    write_workflow(
        root,
        r#"[workflow]
name = "when-false"
version = "1.0.0"

[config]
mode = "dna"

[[rules]]
name = "gated"
when = "config.mode == 'rna'"
scratch = true
output = ["gated.txt"]
shell = "touch gated.txt"

[[rules]]
name = "always"
output = ["always.txt"]
shell = "touch always.txt"
"#,
    );
    write_profile(
        root,
        "slurm",
        r#"[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    );

    // dry-run --profile: the gated rule is skipped, so the plan is runnable.
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["dry-run", "wf.oxoflow", "--profile", "slurm", "--json"]);
    let out = output_for(root, &mut cmd);
    assert!(
        out.status.success(),
        "dry-run --profile must treat a when-false directive rule as non-runnable:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(true), "{doc}");
    assert_eq!(doc["blocked"], serde_json::json!([]), "{doc}");

    // Full cluster submit: renders the runnable rule only, exits 0.
    let out = cluster_submit(root, "slurm", "submit_out", &[]);
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        out.status.success(),
        "full cluster submit must prune a when-false directive seed:\n{stderr}"
    );
    assert!(
        root.join("submit_out/always.sh").exists(),
        "runnable rule script missing:\n{stderr}"
    );
    assert!(
        !root.join("submit_out/gated.sh").exists(),
        "when-false rule must not get a rendered script:\n{stderr}"
    );
    assert!(
        stderr.contains("when-gated false"),
        "submit should say why the seed was removed:\n{stderr}"
    );

    // --dry-run submit behaves identically.
    let out = cluster_submit(root, "slurm", "submit_dry", &["--dry-run"]);
    assert!(
        out.status.success(),
        "cluster submit --dry-run must prune a when-false directive seed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(root.join("submit_dry/always.sh").exists());
    assert!(!root.join("submit_dry/gated.sh").exists());

    // Targeted submit naming only the gated rule exits 0 with no script.
    let out = cluster_submit(root, "slurm", "submit_target", &["-t", "gated"]);
    assert!(
        out.status.success(),
        "targeted submit of a when-false rule exits 0:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!root.join("submit_target/gated.sh").exists());

    // run --profile submits only the runnable rule and exits 0.
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "--profile", "slurm"])
        .env("MOCK_SCHEDULER_DIR", root.join("sched"));
    let out = output_for(root, &mut cmd);
    assert!(
        out.status.success(),
        "run --profile must succeed for a when-false directive rule:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(root.join("always.txt").exists());
    assert!(!root.join("gated.txt").exists());
}

/// Multiple directives/offenders are reported once, grouped in the stable
/// checkpoint → localrule → scratch order, with sorted offender names and a
/// blank line between directives; human dry-run prints a concise blocker
/// summary and the detailed refusal once (issue #1659 review NITs 4/5).
#[test]
fn multi_directive_refusal_is_sorted_separated_and_not_duplicated() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        r#"[workflow]
name = "multi"
version = "1.0.0"

[[rules]]
name = "zeta"
checkpoint = true
checkpoint_manifest = "zeta.toml"
output = ["z.txt"]
shell = "touch z.txt"

[[rules]]
name = "alpha"
checkpoint = true
checkpoint_manifest = "alpha.toml"
output = ["a.txt"]
shell = "touch a.txt"

[[rules]]
name = "beta"
localrule = true
output = ["b.txt"]
shell = "touch b.txt"

[[rules]]
name = "gamma"
scratch = true
output = ["g.txt"]
shell = "touch g.txt"
"#,
    );
    write_profile(dir.path(), "slurm", PROFILE);

    // Human dry-run: concise blocker lines + detailed refusal once at Error.
    let out = dry_run_profile(dir.path(), &[]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(stderr.contains("plan is not runnable"), "{stderr}");
    assert!(
        stderr.contains(
            "[CLUSTER_CHECKPOINT_REENTRY] 2 rules declare `checkpoint = true`: alpha, zeta"
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("[CLUSTER_LOCALRULE] rule 'beta' declares `localrule = true`"),
        "{stderr}"
    );
    assert!(
        stderr.contains("[CLUSTER_SCRATCH] rule 'gamma' declares `scratch = true`"),
        "{stderr}"
    );
    assert_eq!(
        stderr
            .matches("checkpoint re-entry is not supported")
            .count(),
        1,
        "detailed checkpoint refusal must appear once:\n{stderr}"
    );
    assert_eq!(
        stderr
            .matches("`localrule = true` cannot be honored")
            .count(),
        1,
        "detailed localrule refusal must appear once:\n{stderr}"
    );
    assert_eq!(
        stderr.matches("`scratch = true` cannot be honored").count(),
        1,
        "detailed scratch refusal must appear once:\n{stderr}"
    );
    assert!(
        stderr.contains("  alpha\n  zeta\n\n`localrule = true` cannot be honored"),
        "multi-directive messages need sorted offenders and a blank separator:\n{stderr}"
    );
    assert!(
        stderr.contains("  beta\n\n`scratch = true` cannot be honored"),
        "localrule and scratch messages need a blank separator:\n{stderr}"
    );

    // cluster submit: same grouped/sorted message, once per directive.
    let out = cluster_submit(dir.path(), "slurm", "multi_out", &[]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(
        stderr
            .matches("checkpoint re-entry is not supported")
            .count(),
        1,
        "{stderr}"
    );
    assert!(
        stderr.contains("  alpha\n  zeta\n\n`localrule = true` cannot be honored"),
        "{stderr}"
    );
    assert!(
        stderr.contains("  beta\n\n`scratch = true` cannot be honored"),
        "{stderr}"
    );
    assert!(!dir.path().join("multi_out").exists());
    assert!(!dir.path().join("logs").exists());

    // JSON: blocked entries follow directive order with sorted rules.
    let out = dry_run_profile(dir.path(), &["--json"]);
    assert!(!out.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let codes: Vec<&str> = doc["blocked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        codes,
        vec![
            "CLUSTER_CHECKPOINT_REENTRY",
            "CLUSTER_LOCALRULE",
            "CLUSTER_SCRATCH"
        ],
        "{doc}"
    );
    assert_eq!(
        doc["blocked"][0]["rules"],
        serde_json::json!(["alpha", "zeta"]),
        "{doc}"
    );
}

/// The suggested command carries non-sensitive config overrides with their
/// positional/`--arg` precedence preserved, and omits sensitive overrides.
#[test]
fn cluster_profile_hint_includes_overrides_and_redacts_sensitive() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        r#"[workflow]
name = "overrides"
version = "1.0.0"

[config]
x = "default"
y = "default"
api_token = { default = "default-secret", sensitive = true }

[[rules]]
name = "step"
output = ["out.txt"]
shell = "echo {config.x} > out.txt"
"#,
    );
    write_profile(dir.path(), "slurm", PROFILE);

    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args([
        "dry-run",
        "wf.oxoflow",
        "--profile",
        "slurm",
        "--arg",
        "api_token=1",
        "--arg",
        "x=b",
        "x=a",
        "y=10",
    ]);
    let out = output_for(dir.path(), &mut cmd);
    assert!(
        out.status.success(),
        "dry-run with overrides must succeed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("echo b > out.txt"),
        "dry-run command must show the effective --arg value:\n{stderr}"
    );
    let hint = stderr
        .lines()
        .find(|line| line.contains("To execute:"))
        .unwrap_or_else(|| panic!("missing To execute hint:\n{stderr}"));
    assert!(hint.contains("--profile slurm"), "{hint}");
    assert!(hint.contains("--arg x=b"), "{hint}");
    assert!(hint.contains(" x=a"), "{hint}");
    assert!(
        hint.find("--arg x=b").unwrap() < hint.find(" x=a").unwrap(),
        "--arg must stay a flag ahead of the trailing positional override: {hint}"
    );
    assert!(
        hint.contains("y=10"),
        "a non-sensitive override containing the sensitive value's digits must be kept: {hint}"
    );
    assert!(
        !hint.contains("api_token") && !hint.contains("api_token=1"),
        "sensitive override must be omitted from the hint: {hint}"
    );
}

/// Keep `oxo_flow_cmd` helper path exercised so this test file stays on the
/// canonical CLI spawn contract (assert_cmd with AI config redirection).
#[test]
fn canonical_helper_smoke() {
    let dir = tempfile::tempdir().unwrap();
    write_workflow(
        dir.path(),
        "[workflow]\nname = \"smoke\"\n[[rules]]\nname = \"step\"\noutput = [\"out.txt\"]\nshell = \"touch out.txt\"\n",
    );
    oxo_flow_cmd()
        .args(["dry-run", "wf.oxoflow"])
        .current_dir(dir.path())
        .env("NO_COLOR", "1")
        .assert()
        .success();
}
