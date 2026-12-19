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

        let mut cmd = Command::new(workspace_bin("oxo-flow"));
        cmd.args(["run", "wf.oxoflow", "--profile", "k8s"]);
        let out = output_for(dir.path(), &mut cmd);
        assert!(
            !out.status.success(),
            "run --profile k8s must refuse `{}`",
            case.flag_line
        );
        assert_shared_message(&String::from_utf8_lossy(&out.stderr), case);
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
