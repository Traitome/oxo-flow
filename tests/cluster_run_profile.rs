//! `run --profile <NAME>` cluster path (issue #74 phase 2).
//!
//! The load-bearing test here is `cluster_and_local_agree_on_rerun_set`: the
//! cluster path derives its submission set from `preview_run_plan` plus the
//! run's `force_rules`, and this pins that combination to what the local
//! executor actually runs from identical state. If the two ever diverge,
//! this goes red rather than a cluster run silently skipping work.

mod common;
use common::workspace_bin;

use std::path::{Path, PathBuf};
use std::process::Command as StdCommand;
use std::process::Stdio;
use std::time::{Duration, Instant};

const WORKFLOW: &str = r#"
[workflow]
name = "cluster-profile"

[[sample_groups]]
name = "batch"
samples = ["S1", "S2"]

[[rules]]
name = "align"
input = ["data/{sample}.fq"]
output = ["aln/{sample}.bam"]
shell = "mkdir -p aln && cp data/{sample}.fq aln/{sample}.bam"

[[rules]]
name = "stats"
input = ["aln/{sample}.bam"]
output = ["stats/{sample}.txt"]
shell = "mkdir -p stats && wc -l aln/{sample}.bam > stats/{sample}.txt"
"#;

const CLUSTER_PROFILE: &str = r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "1s"
"#;

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mock-scheduler")
}

/// A workflow directory with two samples and an optional `profiles/slurm.toml`.
fn setup(dir: &Path, profile: Option<&str>) {
    std::fs::write(dir.join("wf.oxoflow"), WORKFLOW).unwrap();
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    for s in ["S1", "S2"] {
        std::fs::write(data.join(format!("{s}.fq")), format!(">{s}\nACGT\n")).unwrap();
    }
    if let Some(body) = profile {
        let profiles = dir.join("profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        std::fs::write(profiles.join("slurm.toml"), body).unwrap();
    }
    std::fs::create_dir_all(dir.join("sched")).unwrap();
}

/// `oxo-flow run` with the mock scheduler ahead of the real one on PATH and
/// optional extra child environment. Env goes to the child only — never
/// `std::env::set_var`, which would race the other tests in this binary.
fn run_with_env(dir: &Path, args: &[&str], extra_envs: &[(&str, &str)]) -> std::process::Output {
    let path = format!(
        "{}:{}",
        fixtures_dir().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut full: Vec<&str> = vec!["run", "wf.oxoflow"];
    full.extend_from_slice(args);
    let mut cmd = StdCommand::new(workspace_bin("oxo-flow"));
    cmd.args(&full)
        .current_dir(dir)
        .env("PATH", path)
        .env("MOCK_SCHEDULER_DIR", dir.join("sched"));
    for (key, value) in extra_envs {
        cmd.env(key, value);
    }
    cmd.output().unwrap()
}

fn run(dir: &Path, args: &[&str]) -> std::process::Output {
    run_with_env(dir, args, &[])
}

/// The normalized resource ledger for a run directory (issue #1371).
fn resource_ledger(dir: &Path) -> serde_json::Value {
    let out = StdCommand::new(workspace_bin("oxo-flow"))
        .args([
            "report",
            "--run",
            ".",
            "--resource-ledger",
            "-f",
            "json",
            "-o",
            "-",
        ])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "ledger failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("ledger stdout must be pure JSON")
}

/// Rules the cluster path submitted, read from the run directory's event log.
fn submitted_rules(dir: &Path) -> Vec<String> {
    let events =
        std::fs::read_to_string(dir.join(".oxo-flow/runs/latest/events.jsonl")).expect("no events");
    let mut names: Vec<String> = events
        .lines()
        .filter_map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).ok()?;
            (v["t"] == "SUBMITTED").then(|| v["rule"].as_str().unwrap().to_string())
        })
        .collect();
    names.sort();
    names
}

/// Rules the local executor actually ran, read from its per-rule success lines.
fn executed_rules(output: &std::process::Output) -> Vec<String> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut names: Vec<String> = stderr
        .lines()
        .filter_map(|l| {
            let l = l.trim();
            let rest = l.strip_prefix("✓ ")?;
            // "✓ align_batch_S1 (0.1s)". The trailing duration is what
            // separates a per-rule line from summary lines like
            // "✓ 4 output files verified (42B total)".
            let name = rest.split_whitespace().next()?;
            rest.ends_with("s)").then(|| name.to_string())
        })
        .collect();
    names.sort();
    names
}

#[test]
fn run_profile_slurm_submits_tracks_and_records() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));

    let out = run(dir.path(), &["--profile", "slurm"]);
    assert!(
        out.status.success(),
        "cluster run failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Every rule instance was submitted, and the jobs really executed.
    assert_eq!(
        submitted_rules(dir.path()),
        vec![
            "align_batch_S1",
            "align_batch_S2",
            "stats_batch_S1",
            "stats_batch_S2"
        ]
    );
    for f in ["aln/S1.bam", "aln/S2.bam", "stats/S1.txt", "stats/S2.txt"] {
        assert!(dir.path().join(f).exists(), "missing output {f}");
    }

    // The run directory is greppable and per-rule.
    let jobs = dir.path().join(".oxo-flow/runs/latest/jobs");
    for rule in ["align_batch_S1", "stats_batch_S2"] {
        assert!(
            jobs.join(rule).join("job.sh").exists(),
            "no script for {rule}"
        );
        assert!(jobs.join(rule).join("job.id").exists(), "no id for {rule}");
    }

    // Checkpoint bookkeeping matches the local path's, so a second run is a
    // no-op rather than a resubmission.
    let ck: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    let completed = ck["completed_rules"].as_array().unwrap();
    assert_eq!(completed.len(), 4, "checkpoint: {completed:?}");
    assert_eq!(ck["input_manifests"].as_object().unwrap().len(), 4);

    // Benchmarks carry what the scheduler's accounting store reported, not
    // nulls: the mock sacct answers `1234K` / `00:00:04` on the STEP row,
    // so a parser that read the allocation row alone would record neither.
    let benchmarks = ck["benchmarks"].as_object().unwrap();
    assert_eq!(benchmarks.len(), 4, "benchmarks: {benchmarks:?}");
    for (name, b) in benchmarks {
        assert_eq!(
            b["max_memory_mb"].as_u64(),
            Some(1),
            "{name} lost its peak RSS: {b}"
        );
        assert_eq!(
            b["cpu_seconds"].as_f64(),
            Some(4.0),
            "{name} lost its CPU: {b}"
        );
        // Elapsed is the RUN time sacct reported (5s), so wall time is not
        // the submit-to-settle span the driver observes.
        let wall = b["wall_time_secs"].as_f64().unwrap();
        assert!(
            (4.0..=6.0).contains(&wall),
            "{name} wall time {wall} looks like queue wait: {b}"
        );
    }

    // Report snapshot parity with the local path: the same artifacts a
    // local run leaves, so reporting pipelines cannot tell the two apart.
    let reports = dir.path().join(".oxo-flow/reports");
    let snapshots = std::fs::read_dir(&reports)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("report-"))
        .count();
    assert_eq!(snapshots, 1, "expected one report snapshot in {reports:?}");
    assert!(reports.join("index.json").exists());

    let second = run(dir.path(), &["--profile", "slurm"]);
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("nothing to submit"),
        "second run should be a no-op:\n{}",
        String::from_utf8_lossy(&second.stderr)
    );

    // Issue #1371 re-review N1: the no-op re-run preserved all four
    // completions but executed none of them. The ledger must say so instead
    // of recycling the first run's benchmarks/timestamps.
    let ledger = resource_ledger(dir.path());
    assert_eq!(
        ledger["run"]["totals"]["rules_executed"], 0,
        "an all-up-to-date cluster re-run executed nothing: {ledger}"
    );
    assert!(
        ledger["run"]["totals"].get("wall_time_secs").is_none(),
        "the preserved run's wall time must not become this invocation's total: {ledger}"
    );
    let rules = ledger["rules"].as_array().unwrap();
    assert_eq!(rules.len(), 4, "{ledger}");
    for rule in rules {
        assert_eq!(rule["status"], "skipped", "{rule}");
        assert!(rule.get("wall_time_secs").is_none(), "{rule}");
        assert!(rule.get("cpu_seconds").is_none(), "{rule}");
        assert!(rule.get("max_rss_bytes").is_none(), "{rule}");
    }
}

/// Issue #1631: a relative `--workdir` (`-d rrel1`) used to fold the raw
/// relative path into the job's `cd` guard while `#SBATCH --chdir` pinned the
/// absolute workdir. SLURM enters the absolute directory first, so the
/// relative `cd rrel1` then failed with "No such file or directory" and exited
/// non-zero. The run must work and produce the same script for relative and
/// absolute workdirs (modulo the workdir path itself).
#[test]
fn run_profile_slurm_relative_workdir_uses_absolute_chdir_and_cd_guard() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("wf.oxoflow"),
        r#"[workflow]
name = "cluster-relative-workdir"

[[rules]]
name = "write"
output = ["out.txt"]
shell = "echo hello > out.txt"
"#,
    )
    .unwrap();
    let profiles = root.join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "1s"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let rel_out = run(root, &["--profile", "slurm", "-d", "rrel1"]);
    assert!(
        rel_out.status.success(),
        "relative --workdir cluster run failed:\n{}",
        String::from_utf8_lossy(&rel_out.stderr)
    );
    let rel_dir = root.join("rrel1");
    assert_eq!(
        std::fs::read_to_string(rel_dir.join("out.txt"))
            .expect("relative workdir output")
            .trim(),
        "hello"
    );
    assert!(
        rel_dir.join(".oxo-flow/reports/index.json").exists(),
        "report snapshot must land under the resolved workdir"
    );

    let rel_script =
        std::fs::read_to_string(rel_dir.join(".oxo-flow/runs/latest/jobs/write/job.sh"))
            .expect("relative workdir job.sh");
    // Checkpoint records the resolved cluster run directory absolutely, so
    // status/report/resume consumers do not re-interpret it from another cwd.
    let ck: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(rel_dir.join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    let recorded_run_dir = ck["cluster_run"]["run_dir"]
        .as_str()
        .expect("cluster_run.run_dir recorded");
    assert!(
        Path::new(recorded_run_dir).is_absolute(),
        "cluster_run.run_dir must be absolute: {recorded_run_dir}"
    );
    assert!(
        Path::new(recorded_run_dir).is_dir(),
        "recorded run dir must exist: {recorded_run_dir}"
    );

    // Absolute `-d` control run: same workflow, different workdir.
    let abs_dir = root.join("rabs1");
    let abs_arg = abs_dir.to_string_lossy().into_owned();
    let abs_out = run(root, &["--profile", "slurm", "-d", &abs_arg]);
    assert!(
        abs_out.status.success(),
        "absolute --workdir cluster run failed:\n{}",
        String::from_utf8_lossy(&abs_out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(abs_dir.join("out.txt"))
            .expect("absolute workdir output")
            .trim(),
        "hello"
    );
    let abs_script =
        std::fs::read_to_string(abs_dir.join(".oxo-flow/runs/latest/jobs/write/job.sh"))
            .expect("absolute workdir job.sh");

    let slurm_chdir = |script: &str| -> String {
        let Some(rest) = script
            .lines()
            .find_map(|line| line.strip_prefix("#SBATCH --chdir='"))
        else {
            panic!("no --chdir directive in script:\n{script}");
        };
        let Some(path) = rest.strip_suffix('\'') else {
            panic!("unterminated --chdir directive in script:\n{script}");
        };
        path.to_string()
    };
    let cd_guard = |script: &str| -> String {
        let marker = "bash -c 'cd '\\''";
        let Some(start) = script.find(marker) else {
            panic!("no cd guard in script:\n{script}");
        };
        let rest = &script[start + marker.len()..];
        let Some(end) = rest.find("'\\'' &&") else {
            panic!("unterminated cd guard in script:\n{script}");
        };
        rest[..end].to_string()
    };

    let rel_canon = std::fs::canonicalize(&rel_dir).unwrap();
    let abs_canon = std::fs::canonicalize(&abs_dir).unwrap();
    for (label, script, canonical) in [
        ("relative", rel_script.as_str(), &rel_canon),
        ("absolute", abs_script.as_str(), &abs_canon),
    ] {
        let chdir = slurm_chdir(script);
        let guard = cd_guard(script);
        assert_eq!(
            chdir, guard,
            "{label}: scheduler --chdir and cd guard must use one spelling"
        );
        assert!(
            Path::new(&guard).is_absolute(),
            "{label}: cd guard must be absolute, not re-interpreted after --chdir: {guard}"
        );
        assert_eq!(
            std::fs::canonicalize(Path::new(&chdir)).unwrap(),
            *canonical,
            "{label}: --chdir must point at the workdir"
        );
        assert_eq!(
            std::fs::canonicalize(Path::new(&guard)).unwrap(),
            *canonical,
            "{label}: cd guard and --chdir must name the same directory"
        );
    }

    // Relative and absolute invocations differ only in the workdir path.
    let normalize = |script: &str, raw: &Path, canonical: &Path| {
        let canonical = canonical.display().to_string();
        let raw = raw.display().to_string();
        script
            .replace(canonical.as_str(), "<WORKDIR>")
            .replace(raw.as_str(), "<WORKDIR>")
    };
    assert_eq!(
        normalize(&rel_script, &rel_dir, &rel_canon),
        normalize(&abs_script, &abs_dir, &abs_canon),
        "relative and absolute --workdir must render identical job scripts"
    );
}

/// Issue #1470 review: the cluster path must render each instance with its
/// own fan-out bindings — the same merged scope `execute_rule_with_bindings`
/// and the dry-run preview use. A transform map/combine shell keeps the
/// authored `{log}` token, so without the merge the pre-submit
/// placeholder gate rejected jobs the local executor runs successfully.
#[test]
fn run_profile_renders_transform_fanout_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("raw")).unwrap();
    std::fs::write(root.join("raw/S1.txt"), "hi\n").unwrap();
    std::fs::write(
        root.join("wf.oxoflow"),
        r#"[workflow]
name = "cluster-transform"

[[sample_groups]]
name = "cohort"
samples = ["S1"]
metadata = { log = "sample-log" }

[[rules]]
name = "merge_cohort"
input = ["raw/{sample}.txt"]
output = ["merged/{sample}.txt"]
transform = { split = { by = "part", values = ["a"] }, map = "echo {log} > {output}", combine = { shell = "echo {log} > {output}" } }
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(root.join("profiles/slurm.toml"), CLUSTER_PROFILE).unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm"]);
    assert!(
        out.status.success(),
        "cluster run failed (the pre-submit gate rejected a rendered \
         command the local path executes):\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Both generated stages were submitted, and each submitted script
    // carries the metadata value — never the literal token.
    assert_eq!(
        submitted_rules(root),
        vec!["merge_cohort_cohort_S1_a", "merge_cohort_cohort_S1_combine"]
    );
    let jobs = root.join(".oxo-flow/runs/latest/jobs");
    for rule in ["merge_cohort_cohort_S1_a", "merge_cohort_cohort_S1_combine"] {
        let script = std::fs::read_to_string(jobs.join(rule).join("job.sh"))
            .unwrap_or_else(|err| panic!("no job.sh for {rule}: {err}"));
        assert!(script.contains("echo sample-log"), "{rule}: {script}");
        assert!(!script.contains("echo {log}"), "{rule}: {script}");
    }
    for file in [".oxo-flow/chunks/part/a.txt", "merged/S1.txt"] {
        let content = std::fs::read_to_string(root.join(file))
            .unwrap_or_else(|err| panic!("{file} was not produced: {err}"));
        assert_eq!(content.trim(), "sample-log", "{file}");
    }
}

/// The parity contract: from identical state, the cluster path submits
/// exactly the set the local path executes.
#[test]
fn cluster_and_local_agree_on_rerun_set() {
    let cluster_dir = tempfile::tempdir().unwrap();
    let local_dir = tempfile::tempdir().unwrap();
    setup(cluster_dir.path(), Some(CLUSTER_PROFILE));
    setup(local_dir.path(), Some(CLUSTER_PROFILE));

    // Both start from a completed run.
    assert!(
        run(cluster_dir.path(), &["--profile", "slurm"])
            .status
            .success()
    );
    assert!(run(local_dir.path(), &[]).status.success());

    // The same input changes in both. `align_batch_S2` is invalidated
    // directly; `stats_batch_S2` only through the cascade — and its outputs
    // still look fresh at planning time, which is exactly the case a
    // preview-only submission set gets wrong.
    for d in [cluster_dir.path(), local_dir.path()] {
        std::fs::write(d.join("data/S2.fq"), ">S2 CHANGED\nACGTACGT\n").unwrap();
    }

    let cluster_out = run(cluster_dir.path(), &["--profile", "slurm"]);
    assert!(cluster_out.status.success());
    let local_out = run(local_dir.path(), &[]);
    assert!(local_out.status.success());

    let submitted = submitted_rules(cluster_dir.path());
    let executed = executed_rules(&local_out);
    assert_eq!(
        submitted, executed,
        "cluster submitted {submitted:?} but local executed {executed:?}"
    );
    assert_eq!(
        submitted,
        vec!["align_batch_S2", "stats_batch_S2"],
        "expected the changed sample's chain, cascade included"
    );
}

/// Resume after a cluster failure: fix the cause, run again. The upstream is
/// fresh and stays out of the work set, so the driver has to treat it as
/// satisfied rather than wait for it — otherwise the everyday recovery path
/// submits nothing and dies with "driver stall".
#[test]
fn resume_after_failure_submits_only_the_failed_rule() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    // `gate` fails until the FLAG file exists — a stand-in for any fixable
    // cause (a missing module, a bad path, a full filesystem).
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "resume"

[[rules]]
name = "prep"
output = ["prep.txt"]
shell = "echo prepared > prep.txt"

[[rules]]
name = "gate"
input = ["prep.txt"]
output = ["gate.txt"]
shell = "test -f FLAG && cp prep.txt gate.txt"
"#,
    )
    .unwrap();

    let first = run(dir.path(), &["--profile", "slurm"]);
    assert!(!first.status.success(), "`gate` must fail on the first run");
    assert_eq!(submitted_rules(dir.path()), vec!["gate", "prep"]);

    std::fs::write(dir.path().join("FLAG"), "").unwrap();
    let second = run(dir.path(), &["--profile", "slurm"]);
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(second.status.success(), "resume failed:\n{stderr}");
    assert!(!stderr.contains("driver stall"), "{stderr}");
    assert_eq!(
        submitted_rules(dir.path()),
        vec!["gate"],
        "only the failed rule re-runs; `prep` is already complete"
    );
    assert!(dir.path().join("gate.txt").exists());
}

/// The `when` gate dominates config-drift invalidation on the cluster path
/// (issue #1576). Two mutually exclusive variants share one output; config
/// drift flips the gate from `variant_b` to `variant_a`, which retains the
/// now-gated-off `variant_b` in the run's `force_rules`. The driver must still
/// refuse to submit it, or both variants race for `out.txt` — which the local
/// executor never does. Two runs (not one) so the config-impact analysis has a
/// prior checkpoint to compare against.
#[test]
fn when_false_rule_is_not_submitted_after_config_drift() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "when-gate"

[config]
use_a = false

[[rules]]
name = "variant_a"
output = ["out.txt"]
when = "config.use_a"
shell = "echo a > out.txt"

[[rules]]
name = "variant_b"
output = ["out.txt"]
when = "!config.use_a"
shell = "echo b > out.txt"
"#,
    )
    .unwrap();
    let profiles = dir.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(profiles.join("slurm.toml"), CLUSTER_PROFILE).unwrap();
    std::fs::create_dir_all(dir.path().join("sched")).unwrap();

    let first = run(dir.path(), &["--profile", "slurm"]);
    assert!(first.status.success(), "first run failed");
    assert_eq!(
        submitted_rules(dir.path()),
        vec!["variant_b"],
        "only the live gate-true variant runs"
    );

    let second = run(dir.path(), &["--profile", "slurm", "use_a=true"]);
    assert!(second.status.success(), "second run failed");
    let submitted = submitted_rules(dir.path());
    assert!(
        submitted.contains(&"variant_a".to_string()),
        "the live when-true variant must be submitted: {submitted:?}"
    );
    assert!(
        !submitted.contains(&"variant_b".to_string()),
        "a when-false rule must never be submitted (local/cluster parity): {submitted:?}"
    );
}

/// Runtime `when` gates must be re-evaluated at cluster dispatch (issue
/// #1627). A preceding `resolve` rule writes one of two flag files; the
/// short and long twins both defer at plan time (their runtime-function
/// atoms reference files that do not exist yet) and declare the same
/// output `out.txt`. The driver must decide both gates AFTER `resolve`
/// settles and submit only the selected twin, not both racing for the
/// shared output (the local executor's semantics). The archive rule
/// depends on BOTH twins: a when-false skip releases dependents, so it
/// still runs. The plan-time-false `extra` rule stays pruned. Parameterized
/// both ways so selection is pinned in either direction.
#[test]
fn runtime_when_gate_selects_only_one_of_two_mutually_exclusive_twins() {
    for (written, selected, rejected) in [("short", "short", "long"), ("long", "long", "short")] {
        let dir = tempfile::tempdir().unwrap();
        let workflow = format!(
            r#"
[workflow]
name = "runtime-when"

[config]
run_extra = false

[[rules]]
name = "resolve"
output = ["{written}.flag"]
shell = "printf '{written}\n' > {written}.flag"

[[rules]]
name = "short"
input = ["{written}.flag"]
output = ["out.txt"]
when = "wc_lines('short.flag') > 0"
shell = "printf 'short' > out.txt"

[[rules]]
name = "long"
input = ["{written}.flag"]
output = ["out.txt"]
when = "wc_lines('long.flag') > 0"
shell = "printf 'long' > out.txt"

[[rules]]
name = "archive"
depends_on = ["short", "long"]
output = ["archive.txt"]
when = "wc_lines('short.flag') > 0 || wc_lines('long.flag') > 0"
shell = "cp out.txt archive.txt"

[[rules]]
name = "extra"
output = ["extra.txt"]
when = "config.run_extra"
shell = "echo extra > extra.txt"
"#
        );
        std::fs::write(dir.path().join("wf.oxoflow"), workflow).unwrap();
        let profiles = dir.path().join("profiles");
        std::fs::create_dir_all(&profiles).unwrap();
        std::fs::write(profiles.join("slurm.toml"), CLUSTER_PROFILE).unwrap();
        std::fs::create_dir_all(dir.path().join("sched")).unwrap();

        let out = run(dir.path(), &["--profile", "slurm"]);
        assert!(
            out.status.success(),
            "{selected} run failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let first_stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            first_stderr.contains("submitting up to"),
            "the pre-gate banner must say up to N jobs:\n{first_stderr}"
        );
        let submitted = submitted_rules(dir.path());
        let mut expected = vec![
            "archive".to_string(),
            "resolve".to_string(),
            selected.to_string(),
        ];
        expected.sort();
        assert_eq!(
            submitted, expected,
            "only the runtime-selected twin may be submitted (the rejected twin and \
             the plan-time-false rule must not be): {submitted:?}"
        );
        assert!(!dir.path().join(format!("{rejected}.flag")).exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            selected,
            "the shared output must come from the selected twin"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("archive.txt")).unwrap(),
            selected,
            "the archive downstream of both twins must see the selected twin's output"
        );
        let ck: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            ck["when_verdicts"][selected],
            serde_json::json!(true),
            "the dispatched twin must record a true runtime when verdict: {ck}"
        );
        assert_eq!(
            ck["when_verdicts"][rejected],
            serde_json::json!(false),
            "the runtime-false twin must record a false when verdict: {ck}"
        );

        // Rerun (issue #1627 review SHOULD-FIX 5): the unselected twin has
        // no completion record but its shared output exists from the
        // selected twin's run. The recorded runtime-false verdict must
        // explain that skip, so no "killed job" warning is emitted and the
        // up-to-date rerun submits nothing.
        let runs_dir = dir.path().join(".oxo-flow/runs");
        let count_run_dirs = || {
            std::fs::read_dir(&runs_dir)
                .map(|entries| {
                    entries
                        .filter_map(|e| e.ok())
                        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                        .count()
                })
                .unwrap_or(0)
        };
        let runs_before = count_run_dirs();
        let second = run(dir.path(), &["--profile", "slurm"]);
        assert!(
            second.status.success(),
            "second run failed:\n{}",
            String::from_utf8_lossy(&second.stderr)
        );
        let second_stderr = String::from_utf8_lossy(&second.stderr);
        assert!(
            !second_stderr.contains("killed job")
                && !second_stderr.contains("skipped because declared outputs exist"),
            "a runtime-false twin must not be warned as a killed-job leftover:\n{second_stderr}"
        );
        assert!(
            second_stderr.contains("everything is up to date"),
            "the rerun must submit nothing:\n{second_stderr}"
        );
        assert_eq!(
            count_run_dirs(),
            runs_before,
            "an up-to-date rerun must not create a new run directory"
        );
    }
}

/// Regression (issue #1627 review SHOULD-FIX 4): a runtime when-false skip is
/// terminal for cost-budget accounting and workflow terminal-hook counters.
/// The skipped `a_skip` rule must not appear in `pending_ready` (only the
/// genuinely stranded `c_after` rule does), and `on_error` must count it in
/// `{skipped}`.
#[test]
fn cluster_cost_budget_pending_excludes_when_skipped_and_hook_counts_it() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = r#"
[workflow]
name = "cost-when"
on_error = "echo '{succeeded}/{failed}/{skipped}' > {workdir}/error.marker"

[resource_budget]
max_cost = { amount = 0.000001, currency = "USD", cpu_second_rate = 0.001 }

[[rules]]
name = "a_skip"
output = ["off.txt"]
when = "wc_lines('flag.txt') > 0"
shell = "echo off > off.txt"

[[rules]]
name = "b_resolve"
output = ["flag.txt"]
shell = "echo x > flag.txt"

[[rules]]
name = "c_after"
depends_on = ["b_resolve"]
output = ["after.txt"]
shell = "echo after > after.txt"
"#;
    std::fs::write(dir.path().join("wf.oxoflow"), workflow).unwrap();
    let profiles = dir.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 4
poll_interval = "1s"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("sched")).unwrap();

    let out = run(dir.path(), &["--profile", "slurm", "--json"]);
    assert!(
        !out.status.success(),
        "a cost-budget halt exits non-zero:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("the --json summary must parse from stdout");
    assert_eq!(doc["status"], "cost_budget_exceeded", "{doc}");
    assert_eq!(
        doc["cost_budget"]["pending_ready"],
        serde_json::json!(["c_after"]),
        "a runtime when-false rule is terminal, not stranded pending work: {doc}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("error.marker"))
            .unwrap()
            .trim(),
        "1/1/1",
        "on_error counters: b_resolve succeeded, budget forced failed>=1, a_skip skipped"
    );
    assert_eq!(
        submitted_rules(dir.path()),
        vec!["b_resolve"],
        "the when-false rule must never be submitted"
    );
    assert!(!dir.path().join("off.txt").exists());
    assert!(!dir.path().join("after.txt").exists());
}

/// Issue #1837: the cluster path mirrors the local `on_unknown = "report"`
/// residual — a run that completed under the cap policy with an unknown
/// accrual attaches `cost_budget` (`accrued: null`, `unknown_rules`,
/// `on_unknown: "report"`, `pending_ready: []`) and prints the `Cost budget:`
/// residual line, without changing its `completed` status or exit code.
#[test]
fn cluster_cost_report_policy_residual_rides_summary_and_console() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = r#"
[workflow]
name = "cluster-cost-residual"

[resource_budget]
max_cost = { amount = 1.0, currency = "USD", cpu_second_rate = 0.001, on_unknown = "report" }

[[rules]]
name = "a"
output = ["a.txt"]
shell = "echo a > a.txt"
"#;
    std::fs::write(dir.path().join("wf.oxoflow"), workflow).unwrap();
    let profiles = dir.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 4
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("sched")).unwrap();

    // sacct reports no TotalCPU/MaxRSS: the executed rule's CPU metric is
    // unknown, so the accrual is unknown under the "report" policy.
    let out = run_with_env(
        dir.path(),
        &["--profile", "slurm", "--json"],
        &[("MOCK_SACCT_TOTALCPU", ""), ("MOCK_SACCT_MAXRSS", "")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "the report policy lets the run complete:\n{stderr}"
    );
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("the --json summary must parse from stdout");
    assert_eq!(doc["status"], "completed", "{doc}");
    let cb = doc
        .get("cost_budget")
        .and_then(|v| v.as_object())
        .unwrap_or_else(|| panic!("the residual must ride the cluster summary: {doc}"));
    assert!(
        cb["accrued"].is_null(),
        "unknown is an explicit null: {doc}"
    );
    assert_eq!(cb["on_unknown"], "report", "{doc}");
    assert_eq!(cb["limit"], serde_json::json!(1.0), "{doc}");
    assert_eq!(cb["currency"], "USD", "{doc}");
    assert_eq!(
        cb["unknown_rules"],
        serde_json::json!(["a"]),
        "the executed rule missing the configured-rate metric is named: {doc}"
    );
    assert_eq!(
        cb["pending_ready"],
        serde_json::json!([]),
        "nothing was withheld or stranded — the run completed: {doc}"
    );
    assert!(
        stderr.contains("Cost budget:") && stderr.contains("on_unknown = \"report\""),
        "the console must surface the residual:\n{stderr}"
    );
    assert!(
        stderr.contains("rule(s) a "),
        "the console must name the offending rules:\n{stderr}"
    );
    assert!(dir.path().join("a.txt").exists());
}

/// Condition 4: a profile without a `[cluster]` block keeps the local path,
/// so existing config-only profiles are unaffected.
#[test]
fn profile_without_cluster_block_stays_local() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some("[config]\nreference = \"/data/ref.fa\"\n"));

    let out = run(dir.path(), &["--profile", "slurm"]);
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("Cluster:"),
        "config-only profile must not submit to a scheduler:\n{stderr}"
    );
    assert!(!dir.path().join(".oxo-flow/runs").exists());
    assert_eq!(executed_rules(&out).len(), 4);
}

/// A workflow carrying `[cluster]` still runs locally until the user opts in
/// with `--profile` — this change must not make existing workflows submit.
#[test]
fn cluster_block_without_profile_flag_stays_local() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), None);
    let with_cluster = format!("{WORKFLOW}\n[cluster]\nbackend = \"slurm\"\n");
    std::fs::write(dir.path().join("wf.oxoflow"), with_cluster).unwrap();

    let out = run(dir.path(), &[]);
    assert!(out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("Cluster:"));
    assert!(!dir.path().join(".oxo-flow/runs").exists());
}

/// `--max-submitted` is a one-off override of the profile's queue cap.
#[test]
fn max_submitted_flag_overrides_the_profile() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE)); // profile says 2

    let out = run(dir.path(), &["--profile", "slurm", "--max-submitted", "1"]);
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("max 1 in flight"),
        "flag must beat the profile's max_submitted = 2:\n{stderr}"
    );

    // Without the flag, the profile's value stands.
    let dir2 = tempfile::tempdir().unwrap();
    setup(dir2.path(), Some(CLUSTER_PROFILE));
    let out2 = run(dir2.path(), &["--profile", "slurm"]);
    assert!(String::from_utf8_lossy(&out2.stderr).contains("max 2 in flight"));
}

#[test]
fn cluster_profile_without_backend_is_an_actionable_error() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some("[cluster]\npartition = \"compute\"\n"));

    let out = run(dir.path(), &["--profile", "slurm"]);
    assert!(!out.status.success(), "missing backend must fail the run");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("backend") && stderr.contains("slurm"),
        "error should name the missing key and a valid value:\n{stderr}"
    );
}

// ── Run-aware monitoring and crash recovery (issues #1085, #1083) ──────

/// Run any CLI command in the workflow dir with the mock scheduler on PATH.
fn oxo_flow(dir: &Path, args: &[&str]) -> std::process::Output {
    let path = format!(
        "{}:{}",
        fixtures_dir().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    StdCommand::new(workspace_bin("oxo-flow"))
        .args(args)
        .current_dir(dir)
        .env("PATH", path)
        .env("MOCK_SCHEDULER_DIR", dir.join("sched"))
        .output()
        .unwrap()
}

/// Spawn `run --profile slurm`, keeping the child handle so a test can kill
/// the driver mid-run or steer it with extra flags. `stdout_log` captures
/// the child's stdout (the `--json` summary) when given.
fn spawn_run(dir: &Path, extra_args: &[&str], stdout_log: Option<&Path>) -> std::process::Child {
    spawn_run_capturing(dir, extra_args, stdout_log, None)
}

fn spawn_run_capturing(
    dir: &Path,
    extra_args: &[&str],
    stdout_log: Option<&Path>,
    stderr_log: Option<&Path>,
) -> std::process::Child {
    let path = format!(
        "{}:{}",
        fixtures_dir().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut args = vec!["run", "wf.oxoflow", "--profile", "slurm"];
    args.extend_from_slice(extra_args);
    let mut cmd = StdCommand::new(workspace_bin("oxo-flow"));
    cmd.args(&args)
        .current_dir(dir)
        .env("PATH", path)
        .env("MOCK_SCHEDULER_DIR", dir.join("sched"))
        .stdout(match stdout_log {
            Some(path) => Stdio::from(std::fs::File::create(path).unwrap()),
            None => Stdio::null(),
        })
        .stderr(match stderr_log {
            Some(path) => Stdio::from(std::fs::File::create(path).unwrap()),
            None => Stdio::null(),
        });
    cmd.spawn().unwrap()
}

/// Deliver SIGINT to the spawned CLI — the signal a terminal Ctrl-C sends.
fn send_sigint(child: &std::process::Child) {
    let status = StdCommand::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("run kill(1)");
    assert!(status.success(), "failed to deliver SIGINT");
}

/// Deliver SIGTERM to the spawned CLI — what `docker stop`/`systemctl stop`
/// delivers.
fn send_sigterm(child: &std::process::Child) {
    let status = StdCommand::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("run kill(1)");
    assert!(status.success(), "failed to deliver SIGTERM");
}

fn wait_for(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    predicate()
}

fn rule_run_status(checkpoint: &Path, rule: &str) -> Option<String> {
    let raw = std::fs::read_to_string(checkpoint).ok()?;
    let ck: serde_json::Value = serde_json::from_str(&raw).ok()?;
    ck["rule_runs"][rule]["status"].as_str().map(str::to_string)
}

/// The log path an engine-rendered script declares, with array placeholders
/// resolved for one element — an independent oracle for the CLI's resolver.
fn declared_log_path(script: &str, element_id: &str) -> PathBuf {
    let directive = script
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("#SBATCH --output="))
        .expect("job.sh must declare a SLURM output path");
    let (base, index) = element_id.rsplit_once('_').unwrap_or((element_id, ""));
    PathBuf::from(directive.trim().replace("%A", base).replace("%a", index))
}

/// Simulated scheduler, real engine: a full `run --profile` writes the run
/// directory, and `cluster status|logs` must answer from it — including the
/// array `%A_%a` log path and id-to-instance mapping (issue #1085).
#[test]
fn cluster_status_and_logs_read_a_real_run_directory() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    let out = run(dir.path(), &["--profile", "slurm"]);
    assert!(
        out.status.success(),
        "cluster run failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // The two `align` samples are grouped into one scheduler array; each
    // per-instance script declares `%A_%a`, not the instance name.
    let instance = "align_batch_S1";
    let job_dir = dir.path().join(".oxo-flow/runs/latest/jobs").join(instance);
    let script = std::fs::read_to_string(job_dir.join("job.sh")).unwrap();
    let job_id = std::fs::read_to_string(job_dir.join("job.id"))
        .unwrap()
        .trim()
        .to_string();
    assert!(
        job_id.contains('_'),
        "expected an array element id, got {job_id}"
    );
    let log_path = declared_log_path(&script, &job_id);
    assert!(
        !log_path.to_string_lossy().contains('%'),
        "array placeholders must be resolved: {}",
        log_path.display()
    );
    std::fs::create_dir_all(dir.path().join("logs")).unwrap();
    std::fs::write(dir.path().join(&log_path), "alignment marker 93%\n").unwrap();

    // status --json: the run-aware document maps every instance.
    let status = oxo_flow(dir.path(), &["--json", "cluster", "status"]);
    assert!(
        status.status.success(),
        "status failed:\n{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert!(
        doc["run_dir"]
            .as_str()
            .unwrap()
            .contains(".oxo-flow/runs/latest"),
        "{doc}"
    );
    assert_eq!(doc["counts"]["completed"], 4, "{doc}");
    let instances = doc["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 4, "{doc}");
    assert!(
        instances
            .iter()
            .all(|i| i["state"] == "completed" && i["job_id"].is_string()),
        "every instance needs its scheduler id and terminal state: {doc}"
    );

    // logs by instance name reads the captured file first, even though the
    // directive carried array placeholders.
    let logs = oxo_flow(dir.path(), &["cluster", "logs", instance]);
    assert!(
        logs.status.success(),
        "logs failed:\n{}",
        String::from_utf8_lossy(&logs.stderr)
    );
    let stdout = String::from_utf8_lossy(&logs.stdout);
    assert!(stdout.contains("alignment marker 93%"), "{stdout}");
    assert!(String::from_utf8_lossy(&logs.stderr).contains("source: run-dir"));

    // ... and a scheduler id maps back to the same instance.
    let by_id = oxo_flow(dir.path(), &["--json", "cluster", "logs", &job_id]);
    assert!(
        by_id.status.success(),
        "logs by id failed:\n{}",
        String::from_utf8_lossy(&by_id.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&by_id.stdout).unwrap();
    assert_eq!(doc["source"], "run-dir", "{doc}");
    assert_eq!(doc["instance"], instance, "{doc}");
    assert!(
        doc["logs"].as_str().unwrap().contains("alignment marker"),
        "{doc}"
    );

    // --tail keeps only the requested trailing lines.
    std::fs::write(dir.path().join(&log_path), "first\nsecond\nthird\n").unwrap();
    let tailed = oxo_flow(dir.path(), &["cluster", "logs", instance, "--tail", "1"]);
    let stdout = String::from_utf8_lossy(&tailed.stdout);
    assert!(
        stdout.contains("third") && !stdout.contains("first"),
        "{stdout}"
    );
}

/// Simulated scheduler, real driver crash: kill the driver while its job has
/// written a partial output, then restart. The rule must be submitted again
/// (issue #1083), and the restarted run must finish it.
#[test]
fn killed_job_with_partial_output_is_requeued_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "crash"

[[rules]]
name = "stream"
output = ["out/done.txt"]
shell = "mkdir -p out && echo started > out/done.txt && { [ -f FAST ] || sleep 10; } && echo done >> out/done.txt"
"#,
    )
    .unwrap();

    let mut child = spawn_run(dir.path(), &[], None);
    let partial = dir.path().join("out/done.txt");
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    let observed = wait_for(Duration::from_secs(30), || {
        partial.exists() && rule_run_status(&checkpoint, "stream").as_deref() == Some("running")
    });
    child.kill().expect("kill the driver");
    let _ = child.wait();
    assert!(
        observed,
        "driver never recorded a running submission together with the partial output"
    );

    let partial_text = std::fs::read_to_string(&partial).unwrap();
    assert!(partial_text.contains("started"), "{partial_text}");
    assert!(
        !partial_text.contains("done"),
        "the killed job must not have finished: {partial_text}"
    );

    // Re-run with the slow path disabled: the rule must be submitted again,
    // not skipped because its partial output exists.
    std::fs::write(dir.path().join("FAST"), "").unwrap();
    let restarted = run(dir.path(), &["--profile", "slurm"]);
    assert!(
        restarted.status.success(),
        "restart failed:\n{}",
        String::from_utf8_lossy(&restarted.stderr)
    );
    let events =
        std::fs::read_to_string(dir.path().join(".oxo-flow/runs/latest/events.jsonl")).unwrap();
    assert!(
        events.lines().any(|line| {
            let v: serde_json::Value = serde_json::from_str(line).unwrap();
            v["t"] == "SUBMITTED" && v["rule"] == "stream"
        }),
        "the interrupted rule must be submitted again:\n{events}"
    );
    assert!(
        std::fs::read_to_string(&partial).unwrap().contains("done"),
        "the restarted run must complete the rule"
    );
}

/// Issue #1093 F1: `--provenance` reaches the cluster path. From identical
/// workflow and inputs, the cluster checkpoint records exactly the output
/// checksums a local run records — same keys (expanded paths), same hashes.
#[test]
fn cluster_and_local_agree_on_provenance_checksums() {
    let cluster_dir = tempfile::tempdir().unwrap();
    let local_dir = tempfile::tempdir().unwrap();
    setup(cluster_dir.path(), Some(CLUSTER_PROFILE));
    setup(local_dir.path(), Some(CLUSTER_PROFILE));

    let cluster_out = run(cluster_dir.path(), &["--profile", "slurm", "--provenance"]);
    assert!(
        cluster_out.status.success(),
        "cluster run failed:\n{}",
        String::from_utf8_lossy(&cluster_out.stderr)
    );
    let local_out = run(local_dir.path(), &["--provenance"]);
    assert!(
        local_out.status.success(),
        "local run failed:\n{}",
        String::from_utf8_lossy(&local_out.stderr)
    );

    let cluster_ck = checkpoint_checksums(cluster_dir.path());
    let local_ck = checkpoint_checksums(local_dir.path());
    assert_eq!(
        cluster_ck, local_ck,
        "cluster and local checkpoints must record identical checksums"
    );
    assert_eq!(
        cluster_ck.as_object().unwrap().len(),
        4,
        "one checksum per completed output: {cluster_ck}"
    );
    for key in ["aln/S1.bam", "aln/S2.bam", "stats/S1.txt", "stats/S2.txt"] {
        let value = cluster_ck[key].as_str().unwrap_or_default();
        assert!(
            value.starts_with("sha256:"),
            "{key} must carry the default algorithm: {value}"
        );
    }
    // The zero-checksum warning is for runs that recorded nothing; this one
    // recorded four.
    let stderr = String::from_utf8_lossy(&cluster_out.stderr);
    assert!(
        !stderr.contains("recorded 0 checksums"),
        "the warning must not fire when checksums were recorded:\n{stderr}"
    );

    // Recording checksums must not disturb the skip bookkeeping: a second
    // run from the same state is still a no-op.
    let second = run(cluster_dir.path(), &["--profile", "slurm", "--provenance"]);
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("nothing to submit"),
        "the run after recording checksums must still be a no-op:\n{}",
        String::from_utf8_lossy(&second.stderr)
    );
}

/// Without `--provenance` (and without per-rule `checksum`), the cluster
/// path must not pay hashing cost nor invent checksum entries.
#[test]
fn cluster_run_without_provenance_records_no_checksums() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));

    let out = run(dir.path(), &["--profile", "slurm"]);
    assert!(
        out.status.success(),
        "cluster run failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let checksums = checkpoint_checksums(dir.path());
    assert!(
        checksums.as_object().unwrap().is_empty(),
        "no --provenance, no per-rule checksum: {checksums}"
    );
}

/// Issue #1093 review: a run that submits nothing records nothing and must
/// say so — the local completion path warns in the same situation (issue
/// #276). Before the fix, the "nothing to submit" early return skipped the
/// warning, recreating the silent-empty failure on the most common path
/// (ask for provenance on an already up-to-date tree).
#[test]
fn up_to_date_run_with_provenance_warns_zero_checksums() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    let first = run(dir.path(), &["--profile", "slurm"]);
    assert!(
        first.status.success(),
        "first run failed:\n{}",
        String::from_utf8_lossy(&first.stderr)
    );

    let second = run(dir.path(), &["--profile", "slurm", "--provenance"]);
    assert!(
        second.status.success(),
        "second run failed:\n{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("nothing to submit"), "{stderr}");
    assert!(
        stderr.contains("recorded 0 checksums"),
        "the silent-empty case must warn:\n{stderr}"
    );
}

/// Issue #1093 F1: a rule that failed and is re-queued by the next run
/// records its checksums when it finally succeeds — dedupe and counting
/// are per-run, so an earlier process's failure never blocks a later
/// process's recording. The earlier run's checksums survive too.
#[test]
fn resumed_rule_records_provenance_checksums() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "resume-provenance"

[[rules]]
name = "prep"
output = ["prep.txt"]
shell = "echo prepared > prep.txt"

[[rules]]
name = "gate"
input = ["prep.txt"]
output = ["gate.txt"]
shell = "test -f FLAG && cp prep.txt gate.txt"
"#,
    )
    .unwrap();

    let first = run(dir.path(), &["--profile", "slurm", "--provenance"]);
    assert!(!first.status.success(), "`gate` must fail on the first run");
    // The rule that DID succeed recorded its checksum before the failure.
    let after_first = checkpoint_checksums(dir.path());
    assert!(
        after_first.get("prep.txt").is_some(),
        "the successful rule must record its checksum: {after_first}"
    );

    std::fs::write(dir.path().join("FLAG"), "").unwrap();
    let second = run(dir.path(), &["--profile", "slurm", "--provenance"]);
    assert!(
        second.status.success(),
        "resume failed:\n{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let after_second = checkpoint_checksums(dir.path());
    assert!(
        after_second.get("gate.txt").is_some(),
        "the resumed rule must record its checksum: {after_second}"
    );
    assert!(
        after_second.get("prep.txt").is_some(),
        "the earlier run's checksum must survive the resume: {after_second}"
    );
}

// ── --keep-going failure handling (issue #1093 F2b) ───────────────────

/// `bad` fails immediately while the independent `slow` job is still in
/// flight, and `after` depends on `bad`, so it must stay blocked. `slow`
/// polls for a RELEASE file: the test decides when it is allowed to finish
/// (no timer race). The iteration bound only stops an orphaned mock job
/// from looping forever after the run ends.
const IN_FLIGHT_FAILURE_WORKFLOW: &str = r#"
[workflow]
name = "cluster-keep-going"

[[rules]]
name = "bad"
output = ["bad.txt"]
shell = "exit 1"

[[rules]]
name = "after"
input = ["bad.txt"]
output = ["after.txt"]
shell = "echo after > after.txt"

[[rules]]
name = "slow"
output = ["slow.txt"]
shell = "for _ in $(seq 1 600); do if [ -f RELEASE ]; then break; fi; sleep 0.05; done; echo done > slow.txt"
"#;

fn has_event(events: &str, t: &str, rule: &str) -> bool {
    events.lines().any(|line| {
        serde_json::from_str::<serde_json::Value>(line)
            .is_ok_and(|v| v["t"] == t && v["rule"] == rule)
    })
}

/// With `-k` on the cluster path (issue #1093 F2b), a required rule's
/// failure must not cancel independent jobs already in flight: they finish,
/// dependents of the failed rule stay blocked, and the run still exits
/// non-zero because the required rule failed.
#[test]
fn keep_going_finishes_inflight_independents_then_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    std::fs::write(dir.path().join("wf.oxoflow"), IN_FLIGHT_FAILURE_WORKFLOW).unwrap();
    let events_path = dir.path().join(".oxo-flow/runs/latest/events.jsonl");

    let mut child = spawn_run(dir.path(), &["-k"], None);
    let settled = wait_for(Duration::from_secs(30), || {
        std::fs::read_to_string(&events_path).is_ok_and(|raw| has_event(&raw, "FAILED", "bad"))
    });
    assert!(settled, "the required rule never settled as failed");

    // `bad` is terminal and `slow` is still in flight — release it.
    std::fs::write(dir.path().join("RELEASE"), "").unwrap();
    let status = child.wait().unwrap();
    assert!(
        !status.success(),
        "a required failure must still fail the run"
    );
    assert!(
        dir.path().join("slow.txt").exists(),
        "the in-flight independent must finish under -k"
    );
    assert!(
        !dir.path().join("after.txt").exists(),
        "a dependent of the failed rule must not run"
    );

    let events = std::fs::read_to_string(&events_path).unwrap();
    assert!(
        has_event(&events, "COMPLETED", "slow"),
        "slow must complete:\n{events}"
    );
    assert!(
        !has_event(&events, "CANCELLED", "slow"),
        "nothing may be cancelled under -k:\n{events}"
    );
    assert!(
        !has_event(&events, "SUBMITTED", "after"),
        "blocked dependents must not be submitted:\n{events}"
    );
}

/// Without `-k` the historical contract stands (issue #1093 F2b): a
/// required rule's failure cancels every in-flight job before the run
/// exits non-zero.
#[test]
fn without_keep_going_required_failure_cancels_inflight_independents() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    std::fs::write(dir.path().join("wf.oxoflow"), IN_FLIGHT_FAILURE_WORKFLOW).unwrap();

    let out = run(dir.path(), &["--profile", "slurm"]);
    assert!(
        !out.status.success(),
        "a required failure must fail the run:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // The independent job never reached completion: it was cancelled while
    // still in flight, long before any release marker existed.
    assert!(
        !dir.path().join("slow.txt").exists(),
        "the in-flight independent must be cancelled without -k"
    );
    assert!(!dir.path().join("after.txt").exists());
    let events =
        std::fs::read_to_string(dir.path().join(".oxo-flow/runs/latest/events.jsonl")).unwrap();
    assert!(has_event(&events, "FAILED", "bad"), "{events}");
    assert!(
        !has_event(&events, "COMPLETED", "slow"),
        "slow must not complete:\n{events}"
    );
    assert!(
        !has_event(&events, "SUBMITTED", "after"),
        "blocked dependents must not be submitted:\n{events}"
    );

    // The mock scheduler's cancel is best-effort on the job process; let a
    // surviving mock job leave its loop before the tempdir disappears.
    std::fs::write(dir.path().join("RELEASE"), "").unwrap();
}

/// Issue #1577: a required failure cancels an in-flight sibling, and a
/// dependent of that cancelled sibling can never run (`deps_ok` rejects a
/// `Cancelled` dep). The cancelled job must reach a terminal `CANCELLED`
/// `status.json` (never PENDING), and the run must surface the original
/// failed rule, not the generic "driver stall" fallback.
const CANCELLED_DEPENDENT_WORKFLOW: &str = r#"
[workflow]
name = "cluster-cancelled-dependent"

[[rules]]
name = "bad"
output = ["bad.txt"]
shell = "exit 1"

[[rules]]
name = "slow"
output = ["slow.txt"]
shell = "for _ in $(seq 1 600); do if [ -f RELEASE ]; then break; fi; sleep 0.05; done; echo done > slow.txt"

[[rules]]
name = "after"
input = ["slow.txt"]
output = ["after.txt"]
shell = "echo after > after.txt"
"#;

/// Issue #1577 integration coverage: the cancelled sibling gets a terminal
/// CANCELLED state and the run reports the failed rule by name.
#[test]
fn cancelled_sibling_reaches_terminal_state_and_names_the_failed_rule() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    std::fs::write(dir.path().join("wf.oxoflow"), CANCELLED_DEPENDENT_WORKFLOW).unwrap();

    let out = run(dir.path(), &["--profile", "slurm"]);
    assert!(
        !out.status.success(),
        "a required failure must fail the run:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("driver stall"),
        "the fallback must not surface a bare stall:\n{stderr}"
    );
    assert!(
        stderr.contains("bad"),
        "the original failed rule must be named:\n{stderr}"
    );

    // The cancelled sibling reached a terminal CANCELLED state.
    let run_dir = dir.path().join(".oxo-flow/runs/latest");
    let status = std::fs::read_to_string(run_dir.join("jobs/slow/status.json")).unwrap();
    assert!(
        status.contains(r#""state":"CANCELLED""#),
        "the cancelled sibling must record CANCELLED: {status}"
    );
    assert!(
        !status.contains("PENDING"),
        "the cancelled sibling must not stay PENDING: {status}"
    );

    let events = std::fs::read_to_string(run_dir.join("events.jsonl")).unwrap();
    assert!(has_event(&events, "FAILED", "bad"), "{events}");
    assert!(
        has_event(&events, "CANCELLED", "slow"),
        "a CANCELLED terminal event must be emitted:\n{events}"
    );
    assert!(
        !has_event(&events, "SUBMITTED", "after"),
        "a dependent of the cancelled sibling must not run:\n{events}"
    );

    // Let a surviving mock job leave its loop before the tempdir disappears.
    std::fs::write(dir.path().join("RELEASE"), "").unwrap();
}

// ── Fail-fast halt on queued independent rules (issue #1634) ──────────

/// `a` is required and fails with exit 7, `b` depends on `a`, and `c` is
/// independent. `max_submitted = 1` keeps `c` queued for the next wave —
/// exactly the shape that used to dispatch `c` after the required failure.
/// Optional `webhook_url` subscribes the workflow to `workflow_failed`.
fn fail_fast_halt_workflow(webhook_url: Option<&str>) -> String {
    let webhook = webhook_url
        .map(|url| {
            format!(
                "\n[webhook]\nurl = \"{url}\"\nevents = [\"workflow_failed\"]\ntimeout_secs = 5\nmax_retries = 0\n"
            )
        })
        .unwrap_or_default();
    format!(
        r#"[workflow]
name = "cluster-fail-fast-halt"
{webhook}
[[rules]]
name = "a"
output = ["a.txt"]
shell = "exit 7"

[[rules]]
name = "b"
input = ["a.txt"]
output = ["b.txt"]
shell = "echo b > b.txt"

[[rules]]
name = "c"
output = ["c.txt"]
shell = "echo c > c.txt"
"#
    )
}

const FAIL_FAST_HALT_PROFILE: &str = r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 1
poll_interval = "200ms"
"#;

const TWO_IN_FLIGHT_PROFILE: &str = r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "100ms"
"#;

/// Issue #1634: with default fail-fast (no `-k`), the queued independent
/// `c` must not be dispatched after `a` fails; `b` is blocked and the run
/// exits with the original failure (exit code 7 preserved).
#[test]
fn required_failure_does_not_dispatch_queued_independent_rule() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(FAIL_FAST_HALT_PROFILE));
    std::fs::write(dir.path().join("wf.oxoflow"), fail_fast_halt_workflow(None)).unwrap();

    let out = run(dir.path(), &["--profile", "slurm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "a required failure must fail the run:\n{stderr}"
    );
    assert!(
        stderr.contains('a'),
        "the original failed rule must be named:\n{stderr}"
    );
    assert!(
        stderr.contains("exit code 7"),
        "the original failure exit code must survive:\n{stderr}"
    );
    assert!(
        !stderr.contains("driver stall"),
        "the original failure must not surface as a stall:\n{stderr}"
    );

    assert_eq!(
        submitted_rules(dir.path()),
        vec!["a".to_string()],
        "the queued independent rule `c` must not be dispatched after the required failure"
    );
    assert!(!dir.path().join("c.txt").exists());
    assert!(!dir.path().join("b.txt").exists());

    let run_dir = dir.path().join(".oxo-flow/runs/latest");
    let events = std::fs::read_to_string(run_dir.join("events.jsonl")).unwrap();
    assert!(has_event(&events, "SUBMITTED", "a"), "{events}");
    assert!(has_event(&events, "FAILED", "a"), "{events}");
    assert!(
        has_event(&events, "SKIPPED", "b"),
        "the dependent must be recorded blocked:\n{events}"
    );
    assert!(
        !events.lines().any(|line| {
            serde_json::from_str::<serde_json::Value>(line).is_ok_and(|v| v["rule"] == "c")
        }),
        "`c` must have no event at all:\n{events}"
    );
    let status = std::fs::read_to_string(run_dir.join("jobs/a/status.json")).unwrap();
    assert!(status.contains(r#""exit_code":7"#), "{status}");
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    assert_eq!(
        rule_run_status(&checkpoint, "a").as_deref(),
        Some("failed"),
        "the original failure must be recorded in the checkpoint"
    );
    assert_eq!(
        rule_run_status(&checkpoint, "c"),
        None,
        "the undispatched independent rule must have no checkpoint run record"
    );
}

/// Issue #1634 `-k` control: keep-going still dispatches the queued
/// independent rule while the required failure still fails the run.
#[test]
fn keep_going_dispatches_queued_independent_after_required_failure() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(FAIL_FAST_HALT_PROFILE));
    std::fs::write(dir.path().join("wf.oxoflow"), fail_fast_halt_workflow(None)).unwrap();

    let out = run(dir.path(), &["--profile", "slurm", "-k"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "a required failure must still fail the run under -k:\n{stderr}"
    );
    assert_eq!(
        submitted_rules(dir.path()),
        vec!["a".to_string(), "c".to_string()],
        "-k must keep dispatching the queued independent rule"
    );
    assert!(dir.path().join("c.txt").exists(), "`c` must run under -k");
    assert!(!dir.path().join("b.txt").exists());

    let events =
        std::fs::read_to_string(dir.path().join(".oxo-flow/runs/latest/events.jsonl")).unwrap();
    assert!(has_event(&events, "FAILED", "a"), "{events}");
    assert!(has_event(&events, "SKIPPED", "b"), "{events}");
    assert!(has_event(&events, "SUBMITTED", "c"), "{events}");
    assert!(has_event(&events, "COMPLETED", "c"), "{events}");
    assert!(
        !stderr.contains("driver stall"),
        "the original failure must not surface as a stall:\n{stderr}"
    );
}

/// Bind a one-shot local HTTP receiver for a webhook payload: returns the
/// port to configure and a channel carrying the first request body.
fn webhook_capture() -> (u16, std::sync::mpsc::Receiver<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            let header_end = loop {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break None,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break Some(pos);
                }
            };
            let Some(header_end) = header_end else {
                continue;
            };
            let headers = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
            let content_length: usize = headers
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let body_start = header_end + 4;
            while buf.len() < body_start + content_length {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&chunk[..n]),
                }
            }
            let body = buf.get(body_start..).unwrap_or(&[]);
            let _ = tx.send(String::from_utf8_lossy(body).to_string());
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            break;
        }
    });
    (port, rx)
}

/// Issue #1634 review: the fail-fast halt must still honor the cluster
/// terminal contract — `--json` reports the settled counts (never the
/// zeroed Drop fallback) and the `workflow_failed` webhook fires with the
/// same counts.
#[test]
fn required_failure_halt_reports_json_counts_and_webhook() {
    let (port, webhook_rx) = webhook_capture();
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(FAIL_FAST_HALT_PROFILE));
    let workflow = fail_fast_halt_workflow(Some(&format!("http://127.0.0.1:{port}/hook")));
    std::fs::write(dir.path().join("wf.oxoflow"), workflow).unwrap();

    let out = run(dir.path(), &["--profile", "slurm", "--json"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "a required failure must fail the run:\n{stderr}"
    );
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("--json must emit a summary document");
    assert_eq!(doc["status"], "failed", "{doc}");
    assert_eq!(doc["results"]["succeeded"], 0, "{doc}");
    assert_eq!(
        doc["results"]["failed"], 1,
        "the failed required rule must be counted, not zeroed by Drop: {doc}"
    );
    assert_eq!(
        doc["results"]["skipped"], 1,
        "the blocked dependent must still be counted skipped: {doc}"
    );
    assert_eq!(doc["results"]["non_required_failed"], 0, "{doc}");

    // Events: the failed rule, the blocked dependent, and no withheld rule.
    let run_dir = dir.path().join(".oxo-flow/runs/latest");
    let events = std::fs::read_to_string(run_dir.join("events.jsonl")).unwrap();
    assert!(has_event(&events, "FAILED", "a"), "{events}");
    assert!(has_event(&events, "SKIPPED", "b"), "{events}");
    assert!(
        !events.lines().any(|line| {
            serde_json::from_str::<serde_json::Value>(line).is_ok_and(|v| v["rule"] == "c")
        }),
        "the withheld independent rule must have no event:\n{events}"
    );

    // Webhook: `workflow_failed` fired with the settled counts.
    let body = webhook_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("the halt path must send the workflow_failed webhook");
    let payload: serde_json::Value = serde_json::from_str(&body).expect("webhook body is JSON");
    assert_eq!(payload["event"], "workflow_failed", "{payload}");
    assert_eq!(payload["data"]["failed"], 1, "{payload}");
    assert_eq!(payload["data"]["succeeded"], 0, "{payload}");
    assert_eq!(payload["data"]["skipped"], 1, "{payload}");
}

/// Issue #1634 re-review regression: the non-latched fallback must not be
/// graded as a successful run when a `required = false` failure strands a
/// dependent behind a scheduler-cancelled sibling. `n` fails optionally,
/// `x` is scheduler-preempted, and `y` depends on `x`; before the fix the
/// fallback became an Ok summary and `is_success()` ignored
/// `non_required_failed`, exiting 0 with `status: "completed"`.
#[test]
fn non_required_failure_with_preempted_sibling_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(TWO_IN_FLIGHT_PROFILE));
    let sched = dir.path().join("sched");
    // x's shell scans the scheduler job dirs for the unique marker in its
    // own copied job.sh and writes CANCELLED, simulating scheduler-side
    // preemption without any driver scancel.
    let workflow = format!(
        r#"[workflow]
name = "cluster-fallback-preemption"

[[rules]]
name = "n"
required = false
output = ["n.txt"]
shell = "exit 1"

[[rules]]
name = "x"
output = ["x.txt"]
shell = "for d in '{sched}'/jobs/*/; do if grep -q PREEMPT_MARKER \"$d/job.sh\" 2>/dev/null; then echo CANCELLED > \"$d/state\"; fi; done; sleep 0.1; exit 0"

[[rules]]
name = "y"
input = ["x.txt"]
output = ["y.txt"]
shell = "echo y > y.txt"
"#,
        sched = sched.display()
    );
    std::fs::write(dir.path().join("wf.oxoflow"), workflow).unwrap();

    let out = run(dir.path(), &["--profile", "slurm", "--json"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "a stranded dependent after an optional failure must fail the run:\n{stderr}"
    );
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("--json must emit a summary document");
    assert_eq!(
        doc["status"], "failed",
        "the fallback must not be reported as completed: {doc}"
    );
    assert_eq!(
        doc["results"],
        serde_json::json!({
            "succeeded": 0,
            "skipped": 0,
            "failed": 1,
            "non_required_failed": 1,
            "blocked": 0,
        }),
        "driver-error summaries must carry the real settled counts, not Drop zeros: {doc}"
    );
    assert!(
        stderr.contains("rule failed (required = false)"),
        "the optional failure must not be labeled a required-rule failure:\n{stderr}"
    );
    assert!(
        !stderr.contains("required rule failed"),
        "a required=false failure must not claim the required-rule label:\n{stderr}"
    );
    assert!(
        !stderr.contains("cancelled 1 in-flight job(s)"),
        "the scheduler-preempted sibling must not be attributed to the failure:\n{stderr}"
    );

    let run_dir = dir.path().join(".oxo-flow/runs/latest");
    let events = std::fs::read_to_string(run_dir.join("events.jsonl")).unwrap();
    assert!(
        has_event(&events, "CANCELLED", "x"),
        "the mock scheduler must report x cancelled:\n{events}"
    );
    assert!(
        !has_event(&events, "SUBMITTED", "y"),
        "the dependent of the cancelled sibling must never run:\n{events}"
    );
    assert!(!dir.path().join("y.txt").exists());
}

/// Issue #1634 re-review: when `scancel` exits non-zero, the halt message
/// must not claim the surviving sibling was cancelled. It reports the failed
/// cancel attempt with the unresolved scheduler id, while the settled
/// counts/events stay consistent: `slow` completes and the queued `c` never
/// dispatches.
#[test]
fn failed_scancel_is_reported_as_attempt_and_counts_stay_consistent() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(TWO_IN_FLIGHT_PROFILE));
    let bad_bin = dir.path().join("bad-bin");
    std::fs::create_dir_all(&bad_bin).unwrap();
    let bad_scancel = bad_bin.join("scancel");
    std::fs::write(&bad_scancel, "#!/bin/sh\nexit 1\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bad_scancel, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = format!(
        "{}:{}:{}",
        bad_bin.display(),
        fixtures_dir().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"[workflow]
name = "cluster-failing-scancel"

[[rules]]
name = "a"
priority = 30
output = ["a.txt"]
shell = "exit 7"

[[rules]]
name = "slow"
priority = 20
output = ["slow.txt"]
shell = "sleep 1 && echo done > slow.txt"

[[rules]]
name = "c"
priority = 0
output = ["c.txt"]
shell = "echo c > c.txt"
"#,
    )
    .unwrap();

    let out = run_with_env(
        dir.path(),
        &["--profile", "slurm", "--json"],
        &[("PATH", path.as_str())],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "a required failure must fail the run:\n{stderr}"
    );
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("--json must emit a summary document");
    assert_eq!(doc["status"], "failed", "{doc}");
    assert_eq!(doc["results"]["failed"], 1, "{doc}");
    assert_eq!(
        doc["results"]["succeeded"], 1,
        "slow completed after the failed scancel: {doc}"
    );
    assert_eq!(doc["results"]["skipped"], 0, "{doc}");

    let run_dir = dir.path().join(".oxo-flow/runs/latest");
    let events = std::fs::read_to_string(run_dir.join("events.jsonl")).unwrap();
    assert!(has_event(&events, "FAILED", "a"), "{events}");
    assert!(
        has_event(&events, "COMPLETED", "slow"),
        "slow must settle completed after scancel failed:\n{events}"
    );
    let slow_job = events
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|v| v["t"] == "SUBMITTED" && v["rule"] == "slow")
        .and_then(|v| v["job"].as_str().map(str::to_string))
        .expect("slow SUBMITTED event must carry its scheduler job id");
    assert!(
        stderr.contains("cancel attempt failed for 1 scheduler job(s)"),
        "the failed scancel must be reported as an attempt:\n{stderr}"
    );
    assert!(
        stderr.contains(&slow_job),
        "the unresolved scheduler id must be named:\n{stderr}"
    );
    assert!(
        !stderr.contains("cancelled 1 in-flight job(s)"),
        "a failed scancel must never report the job as cancelled:\n{stderr}"
    );
    assert!(!has_event(&events, "SUBMITTED", "c"), "{events}");
    assert!(!dir.path().join("c.txt").exists());
}

// ── Interrupt exit contract (issue #1093 follow-up) ────────────────────

/// One rule that stays in flight until the signal, plus a dependent that
/// must never be submitted once the interrupted rule settles as failed.
fn interrupt_workflow(required: bool, on_failure: Option<&std::path::Path>) -> String {
    let hook_line = on_failure
        .map(|p| format!("on_failure = \"echo fired >> {}\"\n", p.display()))
        .unwrap_or_default();
    format!(
        r#"
[workflow]
name = "cluster-interrupt"

[[rules]]
name = "hang"
required = {required}
output = ["hang.txt"]
{hook_line}shell = "sleep 30 && echo done > hang.txt"

[[rules]]
name = "after"
input = ["hang.txt"]
output = ["after.txt"]
shell = "echo after > after.txt"
"#
    )
}

/// SIGINT while a rule is in flight: the driver cancels it, records the
/// interruption, never reports the run as completed, and exits
/// `128 + SIGINT` = 130. This must hold whether the interrupted rule is
/// `required = true` or `required = false` — an interrupt is never a
/// successful run; a `required = false` failure *without* an interrupt
/// still exits 0.
fn interrupt_exits_130(required: bool) {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    let on_failure = dir.path().join("on_failure.txt");
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        interrupt_workflow(required, Some(&on_failure)),
    )
    .unwrap();
    let stdout_path = dir.path().join("stdout.json");
    let checkpoint = dir.path().join(".oxo-flow/checkpoint.json");
    let events_path = dir.path().join(".oxo-flow/runs/latest/events.jsonl");

    let mut child = spawn_run(dir.path(), &["--json"], Some(&stdout_path));
    let submitted = wait_for(Duration::from_secs(30), || {
        std::fs::read_to_string(&events_path).is_ok_and(|raw| has_event(&raw, "SUBMITTED", "hang"))
    });
    assert!(submitted, "the in-flight rule was never submitted");
    // The submission hook records the rule as running before the driver
    // polls again, so this proves the CLI is mid-driver (signal handlers
    // installed, job accepted) rather than racing startup.
    let running = wait_for(Duration::from_secs(30), || {
        rule_run_status(&checkpoint, "hang").as_deref() == Some("running")
    });
    assert!(running, "the rule never reached the running state");

    send_sigint(&child);
    let status = child.wait().unwrap();
    assert_eq!(
        status.code(),
        Some(130),
        "SIGINT must exit 128 + signum, got {status:?} (required = {required})"
    );

    // The interrupted verdict is persisted, and the dependent never ran.
    assert_eq!(
        rule_run_status(&checkpoint, "hang").as_deref(),
        Some("failed"),
        "the interrupted rule must stay recorded as failed (required = {required})"
    );
    let events = std::fs::read_to_string(&events_path).unwrap();
    assert!(
        events.lines().any(|line| {
            let v: serde_json::Value = serde_json::from_str(line).unwrap();
            v["t"] == "FAILED"
                && v["rule"] == "hang"
                && v["reason"]
                    .as_str()
                    .is_some_and(|r| r.contains("interrupted by SIGINT"))
        }),
        "missing the interrupted verdict:\n{events}"
    );
    assert!(
        !has_event(&events, "SUBMITTED", "after"),
        "a dependent of the interrupted rule must not be submitted:\n{events}"
    );
    assert!(!dir.path().join("after.txt").exists());

    // Issue #1599 review finding: the interrupted rule was recorded Failed
    // without passing the driver's `on_settle`, yet its rule-level
    // `on_failure` hook must still fire — exactly once, not once per poll.
    let hook_log = std::fs::read_to_string(&on_failure).unwrap_or_default();
    assert_eq!(
        hook_log.lines().count(),
        1,
        "on_failure must fire exactly once for the interrupted rule:\n{hook_log}"
    );

    // `--json` must never call an interrupted run completed — every
    // non-completed exit is `failed` (see docs/guide/src/commands/run.md).
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&stdout_path).unwrap()).unwrap();
    assert_eq!(
        doc["status"], "failed",
        "an interrupt must be reported as failed: {doc}"
    );
}

#[test]
fn sigint_exits_130_when_a_required_rule_is_in_flight() {
    interrupt_exits_130(true);
}

/// The regression that motivated the fix: a `required = false` interrupt
/// used to look like a successful run (exit 0, `status: "completed"`).
#[test]
fn sigint_exits_130_when_only_non_required_rules_are_in_flight() {
    interrupt_exits_130(false);
}

/// Issue #1486 D1: a cluster profile genuinely maps a GPU request into the
/// scheduler directive, so the local-only "GPU is metadata" advisory must not
/// fire on `run --profile` (the local executor is never involved).
#[test]
fn cluster_profile_maps_gpu_and_has_no_local_gpu_warning() {
    let dir = tempfile::tempdir().unwrap();
    setup(dir.path(), Some(CLUSTER_PROFILE));
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"
[workflow]
name = "cluster-gpu"

[[rules]]
name = "train"
output = ["model.pt"]
shell = "echo trained > model.pt"

[rules.resources]
gpu = 1
"#,
    )
    .unwrap();

    let out = run(dir.path(), &["--profile", "slurm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster run failed:\n{stderr}");

    // The submit path really carried the requirement to SLURM.
    let jobs = dir.path().join("sched/jobs");
    let gpu_directive = std::fs::read_dir(&jobs)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| {
            std::fs::read_to_string(e.path().join("job.sh"))
                .map(|script| script.contains("#SBATCH --gres=gpu:1"))
                .unwrap_or(false)
        });
    assert!(
        gpu_directive,
        "the cluster profile must map gpu = 1 to a SLURM directive: {jobs:?}"
    );

    // ...and the local-only advisory must stay silent on this path.
    assert!(
        !stderr.contains("GPU is metadata on the local path"),
        "the local GPU advisory must not fire for a cluster profile:\n{stderr}"
    );
    assert!(dir.path().join("model.pt").exists());
}

/// One `gpu = 1` rule plus a slurm profile, ready for `run --profile`.
fn setup_gpu_cluster_workflow(root: &Path) {
    std::fs::write(
        root.join("wf.oxoflow"),
        r#"[workflow]
name = "cluster-gpu"

[[rules]]
name = "train"
output = ["model.pt"]
shell = "printf 'trained\n' > model.pt"

[rules.resources]
gpu = 1
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(root.join("profiles/slurm.toml"), CLUSTER_PROFILE).unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();
}

/// Issue #1486 D1: `--max-gpus` is a LOCAL capacity. On the cluster path the
/// scheduler allocates GPUs, so the flag is ignored with a warning and the
/// rendered GPU directive is unchanged.
#[test]
fn run_profile_ignores_max_gpus_and_keeps_the_rendered_gpu_directive() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup_gpu_cluster_workflow(root);

    let out = run(root, &["--profile", "slurm", "--max-gpus", "1"]);
    assert!(
        out.status.success(),
        "the cluster run must proceed with the flag ignored:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--max-gpus/OXO_FLOW_MAX_GPUS is not honored on the cluster path"),
        "the local-only flag must be disclosed as ignored:\n{stderr}"
    );
    assert!(
        stderr.contains("GPU allocation is the cluster scheduler's job"),
        "the warning must state why it is ignored:\n{stderr}"
    );

    // The scheduler directive comes from the rule's declaration alone — the
    // local capacity never rewrites it.
    let script =
        std::fs::read_to_string(root.join(".oxo-flow/runs/latest/jobs/train/job.sh")).unwrap();
    assert!(
        script.contains("#SBATCH --gres=gpu:1"),
        "the rendered GPU directive must be unchanged:\n{script}"
    );
    assert_eq!(
        submitted_rules(root),
        vec!["train"],
        "the rule must still be submitted"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("model.pt"))
            .unwrap()
            .trim(),
        "trained"
    );
}

/// Issue #1486 D1 review: the cluster path never parses `OXO_FLOW_MAX_GPUS`,
/// so a malformed value cannot fail a `--profile` run that will not use the
/// local capacity — it warns and proceeds with the unchanged directive.
#[test]
fn run_profile_ignores_a_malformed_max_gpus_env() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup_gpu_cluster_workflow(root);

    let out = run_with_env(
        root,
        &["--profile", "slurm"],
        &[("OXO_FLOW_MAX_GPUS", "not-a-number")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a malformed local-only GPU cap must not fail a cluster run:\n{stderr}"
    );
    assert!(
        stderr.contains("--max-gpus/OXO_FLOW_MAX_GPUS is not honored on the cluster path"),
        "the ignored env must be disclosed:\n{stderr}"
    );
    let script =
        std::fs::read_to_string(root.join(".oxo-flow/runs/latest/jobs/train/job.sh")).unwrap();
    assert!(
        script.contains("#SBATCH --gres=gpu:1"),
        "the rendered GPU directive must be unchanged:\n{script}"
    );
}

/// The checkpoint's checksum map, or an empty object when the field is
/// absent.
fn checkpoint_checksums(dir: &Path) -> serde_json::Value {
    let ck: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join(".oxo-flow/checkpoint.json")).expect("no checkpoint"),
    )
    .unwrap();
    ck.get("checksums")
        .cloned()
        .unwrap_or_else(|| serde_json::json!({}))
}

// ── [[references]] auto-build on the cluster path (issue #1580) ────────

const REF_WORKFLOW: &str = r#"
[workflow]
name = "cluster-ref"

[config]
ref_dir = "refs"

[[references]]
name = "genome_idx"
source = "genome.fa"
output = "{config.ref_dir}/genome.idx"
build = "mkdir -p {config.ref_dir} && echo built-v1 > {output}"

[[rules]]
name = "use_ref"
input = ["{config.ref_dir}/genome.idx"]
output = ["result.txt"]
shell = "cat {input} > {output}"
"#;

/// Write a one-reference workflow into the prepared directory and return the
/// workflow body (tests that need to rewrite the `build` command build on it).
fn setup_reference_workflow(dir: &Path, workflow: &str) {
    setup(dir, Some(CLUSTER_PROFILE));
    std::fs::write(dir.join("wf.oxoflow"), workflow).unwrap();
    std::fs::write(dir.join("genome.fa"), b"AAAA").unwrap();
}

/// Issue #1580: `run --profile slurm` materializes `[[references]]`
/// auto-builds on the submit host before submitting any job, using the same
/// shared helper as the local executor, so the consumer rule sees the built
/// artifact when it runs on the scheduler.
#[test]
fn run_profile_builds_references_on_submit_host_before_submission() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup_reference_workflow(root, REF_WORKFLOW);

    let out = run(root, &["--profile", "slurm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster run failed:\n{stderr}");
    assert!(
        stderr.contains("Building genome_idx"),
        "the reference build must be announced on the submit host:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("refs/genome.idx")).unwrap(),
        "built-v1\n"
    );
    assert_eq!(submitted_rules(root), vec!["use_ref"]);
    assert_eq!(
        std::fs::read_to_string(root.join("result.txt")).unwrap(),
        "built-v1\n"
    );
    assert_eq!(
        rule_run_status(&root.join(".oxo-flow/checkpoint.json"), "use_ref").as_deref(),
        Some("success")
    );
}

/// `dry-run --profile slurm --json` and the cluster admission agree on the
/// `reference_builds` list: reported before the artifact exists, emptied once
/// it does, or when `--skip-ref-build` is passed.
#[test]
fn run_profile_dry_run_json_matches_reference_builds() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup_reference_workflow(root, REF_WORKFLOW);

    let preview = oxo_flow(
        root,
        &["dry-run", "wf.oxoflow", "--profile", "slurm", "--json"],
    );
    assert!(
        preview.status.success(),
        "dry-run failed:\n{}",
        String::from_utf8_lossy(&preview.stderr)
    );
    let json: serde_json::Value =
        serde_json::from_slice(&preview.stdout).expect("dry-run stdout must be JSON");
    assert_eq!(
        json["reference_builds"],
        serde_json::json!(["genome_idx"]),
        "dry-run must plan the reference build the cluster run executes"
    );

    let skipped = oxo_flow(
        root,
        &[
            "dry-run",
            "wf.oxoflow",
            "--profile",
            "slurm",
            "--skip-ref-build",
            "--json",
        ],
    );
    assert!(skipped.status.success());
    let skipped_json: serde_json::Value =
        serde_json::from_slice(&skipped.stdout).expect("dry-run stdout must be JSON");
    assert_eq!(skipped_json["reference_builds"], serde_json::json!([]));

    let out = run(root, &["--profile", "slurm"]);
    assert!(
        out.status.success(),
        "cluster run failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let after = oxo_flow(
        root,
        &["dry-run", "wf.oxoflow", "--profile", "slurm", "--json"],
    );
    let after_json: serde_json::Value =
        serde_json::from_slice(&after.stdout).expect("dry-run stdout must be JSON");
    assert_eq!(
        after_json["reference_builds"],
        serde_json::json!([]),
        "a built reference is no longer planned"
    );

    // Definition drift: the existing artifact is still there, but the build
    // command changed — the freshness helper (not an existence check) must
    // report the rebuild the cluster run would perform.
    let updated = REF_WORKFLOW.replace("built-v1", "built-v2");
    std::fs::write(root.join("wf.oxoflow"), &updated).unwrap();
    let drifted = oxo_flow(
        root,
        &["dry-run", "wf.oxoflow", "--profile", "slurm", "--json"],
    );
    assert!(
        drifted.status.success(),
        "dry-run failed:\n{}",
        String::from_utf8_lossy(&drifted.stderr)
    );
    let drifted_json: serde_json::Value =
        serde_json::from_slice(&drifted.stdout).expect("dry-run stdout must be JSON");
    assert_eq!(
        drifted_json["reference_builds"],
        serde_json::json!(["genome_idx"]),
        "dry-run must report a stale reference whose definition changed"
    );
}

/// `--skip-ref-build` is honored on the cluster path (it used to be a no-op
/// there): no build runs on the submit host.
#[test]
fn run_profile_skip_ref_build_skips_the_submit_host_build() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup_reference_workflow(root, REF_WORKFLOW);

    let out = run(root, &["--profile", "slurm", "--skip-ref-build"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("Building genome_idx"),
        "skip-ref-build must not build the reference:\n{stderr}"
    );
    assert!(
        !root.join("refs/genome.idx").exists(),
        "skip-ref-build must not create the reference artifact"
    );
    // The run must still reach submission: if `--skip-ref-build` were ignored
    // the build would run (caught above) — if it were treated as a hard stop
    // or dropped the flag, no job would be submitted. The consumer job fails
    // at runtime because the artifact is absent, which is expected; the proof
    // is the submitted event.
    assert!(
        root.join(".oxo-flow/runs/latest/events.jsonl").exists(),
        "skip-ref-build must still proceed to submission:\n{stderr}"
    );
    assert_eq!(
        submitted_rules(root),
        vec!["use_ref"],
        "skip-ref-build must still submit the consumer rule"
    );
}

/// A failed reference build aborts at submit time with the shared helper's
/// clear error, before any job is submitted to the scheduler.
#[test]
fn run_profile_reference_build_failure_aborts_before_submission() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let failing = REF_WORKFLOW.replace(
        "mkdir -p {config.ref_dir} && echo built-v1 > {output}",
        "nonexistent_refbuild_command_xyz --fail",
    );
    setup_reference_workflow(root, &failing);

    let out = run(root, &["--profile", "slurm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "the run must fail:\n{stderr}");
    assert!(
        stderr.contains("failed to build"),
        "the error must name the failed reference build:\n{stderr}"
    );
    assert!(
        !root.join(".oxo-flow/runs/latest/events.jsonl").exists(),
        "no job may be submitted when the submit-host build fails"
    );
}

/// Rebuild invalidation propagates into the cluster submission plan: after a
/// changed build definition, the consumer rule is invalidated and resubmitted
/// with the newly built reference.
#[test]
fn run_profile_reference_rebuild_invalidates_and_resubmits_consumers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup_reference_workflow(root, REF_WORKFLOW);

    let run1 = run(root, &["--profile", "slurm"]);
    assert!(
        run1.status.success(),
        "run1 failed:\n{}",
        String::from_utf8_lossy(&run1.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(root.join("result.txt")).unwrap(),
        "built-v1\n"
    );

    // Unchanged rerun: no rebuild, consumer already up to date.
    let run2 = run(root, &["--profile", "slurm"]);
    let run2_stderr = String::from_utf8_lossy(&run2.stderr);
    assert!(run2.status.success(), "run2 failed:\n{run2_stderr}");
    assert!(
        !run2_stderr.contains("Building genome_idx"),
        "an unchanged reference must not rebuild:\n{run2_stderr}"
    );

    // Changed build definition: rebuild on submit host and invalidate the
    // consumer, which must be resubmitted.
    let updated = REF_WORKFLOW.replace("built-v1", "built-v2");
    std::fs::write(root.join("wf.oxoflow"), &updated).unwrap();
    let run3 = run(root, &["--profile", "slurm"]);
    let run3_stderr = String::from_utf8_lossy(&run3.stderr);
    assert!(run3.status.success(), "run3 failed:\n{run3_stderr}");
    assert!(
        run3_stderr.contains("definition, source content, or referenced config changed"),
        "rebuild reason missing:\n{run3_stderr}"
    );
    assert!(
        run3_stderr.contains("invalidated 1 rule: use_ref"),
        "consumer invalidation missing:\n{run3_stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("refs/genome.idx")).unwrap(),
        "built-v2\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("result.txt")).unwrap(),
        "built-v2\n"
    );
    assert_eq!(
        submitted_rules(root),
        vec!["use_ref"],
        "the invalidated consumer must be part of the submission plan"
    );
}

/// Issue #1581: runtime `output_pattern` fan-out on the cluster path.
/// Two producer instances (a `{sample}` fan-out, the #1581 live shape) run,
/// their emitted files populate one union pattern domain, and the discovered
/// consumer instances are merged into the live plan and submitted in the
/// same cluster run — only after every producer instance completes.
#[test]
fn run_profile_output_pattern_submits_discovered_consumers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let workflow = r#"
[workflow]
name = "cluster-output-pattern"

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
shell = "mkdir -p results/merged && cat {input} > {output}"
"#;
    std::fs::write(root.join("wf.oxoflow"), workflow).unwrap();
    let profiles = root.join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster run failed:\n{stderr}");

    let mut submitted = submitted_rules(root);
    submitted.sort();
    assert_eq!(
        submitted,
        vec![
            "collect_S1_p1",
            "collect_S1_p2",
            "collect_S2_p1",
            "collect_S2_p2",
            "split_samples_S1",
            "split_samples_S2",
        ],
        "discovered consumer instances must be submitted:\n{stderr}"
    );
    for sample in ["S1", "S2"] {
        for part in ["p1", "p2"] {
            assert!(
                root.join(format!("results/merged/{sample}_{part}.txt"))
                    .exists(),
                "missing consumer output {sample}_{part}:\n{stderr}"
            );
        }
    }

    // Consumers were submitted only after every producer instance completed.
    let events = std::fs::read_to_string(root.join(".oxo-flow/runs/latest/events.jsonl")).unwrap();
    let lines: Vec<&str> = events.lines().collect();
    let last_split_done = lines
        .iter()
        .rposition(|l| l.contains("COMPLETED") && l.contains("split_"))
        .expect("producer completion event");
    let first_consumer = lines
        .iter()
        .position(|l| l.contains("SUBMITTED") && l.contains("collect_"))
        .expect("consumer submission event");
    assert!(
        first_consumer > last_split_done,
        "consumers must be submitted after all producer instances complete"
    );
}

/// Issue #1588: runtime-discovered `output_pattern` consumers on the cluster
/// path must receive the same `[engine] tmp_dir` exports as every rule in the
/// initial plan. The cluster job script starts from the scheduler's clean
/// environment, so the consumer's submitted `job.sh` must export
/// `TMPDIR`/`TMP`/`TEMP` pointing at the resolved scratch directory, not
/// only the producer's script.
#[test]
fn run_profile_output_pattern_discovered_consumer_gets_tmp_dir_exports() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let scratch = root.join("scratch");
    let workflow = r#"
[workflow]
name = "cluster-output-pattern-tmpdir"

[engine]
tmp_dir = "scratch"

[[rules]]
name = "split"
output_pattern = "results/chunks/{i}.txt"
shell = "mkdir -p results/chunks && for i in 1 2; do echo part-$i > results/chunks/$i.txt; done"

[[rules]]
name = "collect"
input = ["results/chunks/{i}.txt"]
output = ["results/merged/{i}.txt"]
shell = "mkdir -p results/merged && cat {input} > {output}"
"#;
    std::fs::write(root.join("wf.oxoflow"), workflow).unwrap();
    let profiles = root.join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(profiles.join("slurm.toml"), CLUSTER_PROFILE).unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster run failed:\n{stderr}");

    let mut submitted = submitted_rules(root);
    submitted.sort();
    assert_eq!(
        submitted,
        vec!["collect_1", "collect_2", "split"],
        "discovered consumer instances must be submitted:\n{stderr}"
    );

    // The resolved scratch dir is the workflow-dir-anchored `scratch`.
    let resolved = std::fs::canonicalize(&scratch).unwrap_or(scratch.clone());
    let exports = format!(
        "export TMPDIR='{p}' TMP='{p}' TEMP='{p}' && ",
        p = resolved.display()
    );
    let jobs = root.join(".oxo-flow/runs/latest/jobs");
    // The producer is a single job: its submitted script carries the command
    // inline. The two discovered consumers are grouped into one scheduler
    // array whose per-index command files carry each element's command
    // (`jobs/collect/chunk-1/cmd.{1,2}.sh`).
    let split_script = std::fs::read_to_string(jobs.join("split/job.sh")).unwrap();
    // job.sh embeds the command inside `bash -c '...'`, which escapes each
    // single quote as `'\''`; assert the exports and the resolved path count
    // rather than the literal quoted string.
    let resolved_text = resolved.to_string_lossy();
    assert!(
        split_script.contains("export TMPDIR=")
            && split_script.matches(resolved_text.as_ref()).count() >= 3,
        "producer split job.sh must export TMPDIR/TMP/TEMP:\n{split_script}"
    );
    for index in [1, 2] {
        let cmd = std::fs::read_to_string(jobs.join(format!("collect/chunk-1/cmd.{index}.sh")))
            .unwrap_or_else(|err| panic!("no collect cmd.{index}.sh: {err}"));
        assert!(
            cmd.contains(&exports),
            "discovered consumer collect cmd.{index}.sh must export TMPDIR/TMP/TEMP (issue #1588):\n{cmd}"
        );
    }
}

/// Issue #1588 defect 4: a failed output_pattern producer attributes its
/// deferred consumers under "Failed rules:" on the cluster path, matching
/// the local summary.
#[test]
fn run_profile_output_pattern_failed_producer_attributes_consumers() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let workflow = r#"
[workflow]
name = "cluster-output-pattern-fail"

[[rules]]
name = "split"
output_pattern = "results/chunks/{i}.txt"
shell = "exit 7"

[[rules]]
name = "collect"
input = ["results/chunks/{i}.txt"]
output = ["results/merged/{i}.txt"]
shell = "mkdir -p results/merged && cat {input} > {output}"
"#;
    std::fs::write(root.join("wf.oxoflow"), workflow).unwrap();
    let profiles = root.join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "producer failure must fail the run");
    assert!(
        stderr.contains("Failed rules:"),
        "summary missing:\n{stderr}"
    );
    assert!(
        stderr.contains("collect") && stderr.contains("not instantiated"),
        "deferred consumer attribution missing:\n{stderr}"
    );
    assert!(
        stderr.contains("output_pattern producer 'split' failed"),
        "producer attribution missing:\n{stderr}"
    );
    assert_eq!(
        submitted_rules(root),
        vec!["split"],
        "no consumer instance may be submitted after the producer fails"
    );
}

// ---------------------------------------------------------------------------
// Lifecycle hooks on the cluster path (issue #1599)
// ---------------------------------------------------------------------------

#[test]
fn cluster_job_runs_pre_exec_before_the_rule_body() {
    // Issue #1599: `pre_exec` is rendered into the job script ahead of the
    // rule body (after the envvar exports), so it runs on the compute node
    // as part of the job and fails the rule when it fails.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let pre_marker = root.join("pre.txt");
    let body_marker = root.join("body.txt");
    std::fs::write(
        root.join("wf.oxoflow"),
        format!(
            r#"[workflow]
name = "cluster-hooks"

[[rules]]
name = "align"
output = ["out.txt"]
pre_exec = "printf 'pre\n' > {pre}"
shell = "printf 'body\n' > {body} && printf 'done\n' > out.txt"
"#,
            pre = pre_marker.display(),
            body = body_marker.display(),
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm"]);
    assert!(
        out.status.success(),
        "a passing pre_exec must let the rule succeed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        std::fs::read_to_string(&pre_marker)
            .unwrap()
            .contains("pre")
    );
    assert!(
        std::fs::read_to_string(&body_marker)
            .unwrap()
            .contains("body")
    );
    assert!(root.join("out.txt").exists());

    let script =
        std::fs::read_to_string(root.join(".oxo-flow/runs/latest/jobs/align/job.sh")).unwrap();
    let pre_at = script
        .find(") || { __oxo_pre_rc=$?;")
        .or_else(|| script.find("__oxo_pre_rc=$?"))
        .expect("job script must carry the guarded pre_exec");
    let body_at = script
        .find(&body_marker.display().to_string())
        .expect("job script must carry the rule body");
    assert!(
        pre_at < body_at,
        "pre_exec must precede the rule body:\n{script}"
    );
}

#[test]
fn failing_pre_exec_aborts_the_cluster_job_and_fires_on_failure() {
    // Issue #1599 review finding: a pre_exec failure means the rule never
    // started, so — matching the local executor — the job is aborted before
    // the body runs and the settle-time `on_failure` hook is suppressed
    // (the per-rule marker written by the job guard tells settle why).
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let body_marker = root.join("body.txt");
    let on_failure = root.join("on_failure.txt");
    let on_success = root.join("on_success.txt");
    std::fs::write(
        root.join("wf.oxoflow"),
        format!(
            r#"[workflow]
name = "cluster-hooks"

[[rules]]
name = "align"
output = ["out.txt"]
pre_exec = "exit 3"
on_success = "touch {ok}"
on_failure = "touch {bad}"
shell = "touch {body} && printf 'done\n' > out.txt"
"#,
            ok = on_success.display(),
            bad = on_failure.display(),
            body = body_marker.display(),
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm"]);
    assert!(
        !out.status.success(),
        "a failing pre_exec must fail the run"
    );
    assert!(
        !body_marker.exists(),
        "the rule body must not run after a failed pre_exec"
    );
    assert!(!root.join("out.txt").exists());
    assert!(
        !on_failure.exists(),
        "pre_exec failure means the rule never started; on_failure must not fire:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !on_success.exists(),
        "on_success must not fire for a failed rule"
    );
    let script =
        std::fs::read_to_string(root.join(".oxo-flow/runs/latest/jobs/align/job.sh")).unwrap();
    assert!(
        script.contains("exit 3") && script.contains("__oxo_pre_rc=$?"),
        "the job script must guard pre_exec fail-fast:\n{script}"
    );
}

#[test]
fn rule_terminal_hooks_fire_for_success_and_failure_on_the_cluster_path() {
    // Issue #1599: `on_success` / `on_failure` run on the submit host when
    // the scheduler settles each rule.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let ok = root.join("good_on_success.txt");
    let bad = root.join("bad_on_failure.txt");
    let bad_ok = root.join("bad_on_success.txt");
    std::fs::write(
        root.join("wf.oxoflow"),
        format!(
            r#"[workflow]
name = "cluster-hooks"

[[rules]]
name = "good"
output = ["good.txt"]
on_success = "touch {ok}"
on_failure = "touch {good_bad}"
shell = "printf 'ok\n' > good.txt"

[[rules]]
name = "bad"
required = false
output = ["bad.txt"]
on_success = "touch {bad_ok}"
on_failure = "touch {bad}"
shell = "exit 1"
"#,
            ok = ok.display(),
            bad = bad.display(),
            bad_ok = bad_ok.display(),
            good_bad = root.join("good_on_failure.txt").display(),
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm"]);
    assert!(
        out.status.success(),
        "the non-required failure keeps the run green:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(ok.exists(), "on_success must fire for the succeeded rule");
    assert!(
        !root.join("good_on_failure.txt").exists(),
        "on_failure must not fire for a succeeded rule"
    );
    assert!(bad.exists(), "on_failure must fire for the failed rule");
    assert!(
        !bad_ok.exists(),
        "on_success must not fire for the failed rule"
    );
}

#[test]
fn workflow_terminal_hooks_fire_on_the_cluster_path() {
    // Issue #1599: `on_complete` / `on_error` run once after the cluster run
    // reaches its terminal outcome; an all-up-to-date rerun is a success and
    // fires `on_complete`.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let complete = root.join("on_complete.txt");
    let error = root.join("on_error.txt");
    std::fs::write(
        root.join("wf.oxoflow"),
        format!(
            r#"[workflow]
name = "cluster-terminal-hooks"
on_complete = "printf 'done\n' >> {ok}"
on_error = "printf 'err\n' >> {bad}"

[[rules]]
name = "align"
output = ["out.txt"]
shell = "printf 'ok\n' > out.txt"
"#,
            ok = complete.display(),
            bad = error.display(),
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm"]);
    assert!(
        out.status.success(),
        "first run must succeed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&complete).unwrap().lines().count(),
        1
    );
    assert!(!error.exists(), "on_error must not fire on a clean run");

    // Everything is up to date: nothing is submitted, but the run is still a
    // success and fires `on_complete` again.
    let out = run(root, &["--profile", "slurm"]);
    assert!(
        out.status.success(),
        "up-to-date rerun must succeed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(&complete).unwrap().lines().count(),
        2,
        "the up-to-date rerun must fire on_complete"
    );
    assert!(!error.exists());
}

#[test]
fn workflow_on_error_fires_when_a_cluster_rule_fails() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let complete = root.join("on_complete.txt");
    let error = root.join("on_error.txt");
    std::fs::write(
        root.join("wf.oxoflow"),
        format!(
            r#"[workflow]
name = "cluster-terminal-hooks"
on_complete = "touch {ok}"
on_error = "touch {bad}"

[[rules]]
name = "align"
output = ["out.txt"]
shell = "exit 1"
"#,
            ok = complete.display(),
            bad = error.display(),
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm"]);
    assert!(!out.status.success());
    assert!(
        error.exists(),
        "on_error must fire after a failed cluster run:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!complete.exists(), "on_complete must not fire on failure");
}

#[test]
fn workflow_on_error_fires_on_an_interrupted_cluster_run() {
    // An interrupted run is not a success; `on_error` fires rather than
    // `on_complete`.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let complete = root.join("on_complete.txt");
    let error = root.join("on_error.txt");
    std::fs::write(
        root.join("wf.oxoflow"),
        format!(
            r#"[workflow]
name = "cluster-interrupt-hooks"
on_complete = "touch {ok}"
on_error = "touch {bad}"

[[rules]]
name = "hang"
output = ["hang.txt"]
shell = "sleep 30 && echo done > hang.txt"
"#,
            ok = complete.display(),
            bad = error.display(),
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();
    let checkpoint = root.join(".oxo-flow/checkpoint.json");
    let events_path = root.join(".oxo-flow/runs/latest/events.jsonl");

    let mut child = spawn_run(root, &[], None);
    let submitted = wait_for(Duration::from_secs(30), || {
        std::fs::read_to_string(&events_path).is_ok_and(|raw| has_event(&raw, "SUBMITTED", "hang"))
    });
    assert!(submitted, "the in-flight rule was never submitted");
    let running = wait_for(Duration::from_secs(30), || {
        rule_run_status(&checkpoint, "hang").as_deref() == Some("running")
    });
    assert!(running, "the rule never reached the running state");
    send_sigint(&child);
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(130));
    assert!(error.exists(), "on_error must fire for an interrupted run");
    assert!(!complete.exists());
}

// ── Shared result-counting contract (issue #1655) ──────────────────────

/// Required failure `a` -> dependent `b`: local and cluster paths must emit
/// the same JSON counters and human summaries (failed `1`, skipped `1`,
/// blocked `1`; `a` under `Failed rules:` and `b` under `Blocked rules`).
#[test]
fn required_failure_blocked_dependent_counts_match_local_and_cluster() {
    const WORKFLOW: &str = r#"
[workflow]
name = "blocked-dependent"

[[rules]]
name = "a"
output = ["a.txt"]
shell = "exit 7"

[[rules]]
name = "b"
input = ["a.txt"]
output = ["b.txt"]
shell = "echo b > b.txt"
"#;
    let local_dir = tempfile::tempdir().unwrap();
    setup(local_dir.path(), None);
    std::fs::write(local_dir.path().join("wf.oxoflow"), WORKFLOW).unwrap();
    let local = run(local_dir.path(), &["--json"]);

    let cluster_dir = tempfile::tempdir().unwrap();
    setup(cluster_dir.path(), Some(CLUSTER_PROFILE));
    std::fs::write(cluster_dir.path().join("wf.oxoflow"), WORKFLOW).unwrap();
    let cluster = run(cluster_dir.path(), &["--profile", "slurm", "--json"]);

    let local_doc: serde_json::Value =
        serde_json::from_slice(&local.stdout).expect("local --json summary must parse");
    let cluster_doc: serde_json::Value =
        serde_json::from_slice(&cluster.stdout).expect("cluster --json summary must parse");
    assert!(!local.status.success() && !cluster.status.success());
    assert_eq!(local_doc["status"], "failed", "{local_doc}");
    assert_eq!(cluster_doc["status"], "failed", "{cluster_doc}");
    assert_eq!(
        local_doc["results"], cluster_doc["results"],
        "counters must match"
    );
    assert_eq!(
        local_doc["results"],
        serde_json::json!({
            "succeeded": 0,
            "skipped": 1,
            "failed": 1,
            "non_required_failed": 0,
            "blocked": 1,
        }),
        "{local_doc}"
    );

    for (label, out) in [("local", &local), ("cluster", &cluster)] {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("Failed rules:") && stderr.contains("✗ a — exit code 7"),
            "{label} must list the failed rule:\n{stderr}"
        );
        assert!(
            stderr.contains("Blocked rules (did not run):")
                && stderr.contains("⊘ b — depends on 'a'"),
            "{label} must list the blocked dependent:\n{stderr}"
        );
        assert!(
            stderr.contains("0 succeeded, 1 skipped, 1 failed"),
            "{label} summary counters must match the JSON:\n{stderr}"
        );
    }
}

/// A runtime `when`-false rule on the cluster path is a legitimate skip: its
/// dependent still runs and the emitted counters count it in `skipped` only —
/// never `blocked` or `failed` (issues #1627 / #1655).
#[test]
fn cluster_when_skipped_rule_counts_skipped_without_blocking() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = r#"
[workflow]
name = "cluster-when-skip"

[[rules]]
name = "resolve"
output = ["flag.txt"]
shell = "echo 1 > flag.txt"

[[rules]]
name = "off"
input = ["flag.txt"]
output = ["off.txt"]
when = "wc_lines('flag.txt') > 100"
shell = "echo off > off.txt"

[[rules]]
name = "after_off"
depends_on = ["off"]
output = ["after.txt"]
shell = "echo after > after.txt"
"#;
    std::fs::write(dir.path().join("wf.oxoflow"), workflow).unwrap();
    let profiles = dir.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(
        profiles.join("slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("sched")).unwrap();

    let out = run(dir.path(), &["--profile", "slurm", "--json"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "when-skip run must succeed:\n{stderr}"
    );
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("--json summary must parse");
    assert_eq!(doc["status"], "completed", "{doc}");
    assert_eq!(
        doc["results"],
        serde_json::json!({
            "succeeded": 2,
            "skipped": 1,
            "failed": 0,
            "non_required_failed": 0,
            "blocked": 0,
        }),
        "a when-skipped rule is skipped, never blocked: {doc}"
    );
    assert!(
        stderr.contains("Cluster: 2 succeeded, 1 skipped, 0 failed"),
        "human counters must match the JSON:\n{stderr}"
    );
    assert!(
        !stderr.contains("Blocked rules") && !stderr.contains("Failed rules:"),
        "a when-skipped rule must not produce failure/blocked listings:\n{stderr}"
    );
    let events =
        std::fs::read_to_string(dir.path().join(".oxo-flow/runs/latest/events.jsonl")).unwrap();
    assert!(has_event(&events, "SKIPPED", "off"), "{events}");
    assert!(
        has_event(&events, "COMPLETED", "after_off"),
        "the dependent of a when-skipped rule must still run:\n{events}"
    );
}

/// SIGTERM on the cluster path with one completed rule, one non-required
/// failure, and one in-flight rule: the terminal summary, webhook/hook
/// counters, and `on_error` hook must carry the real settled counts plus the
/// interrupted rule, never zeros (issue #1655).
#[test]
fn cluster_sigterm_reports_actual_counts_and_hook() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hook = root.join("hook.txt");
    let workflow = format!(
        r#"
[workflow]
name = "cluster-sigterm-counts"
on_error = "echo '{{succeeded}}/{{failed}}/{{skipped}}' > {hook}"

[[rules]]
name = "fast"
output = ["fast.txt"]
shell = "echo fast > fast.txt"

[[rules]]
name = "bad"
required = false
output = ["bad.txt"]
shell = "exit 9"

[[rules]]
name = "hang"
output = ["hang.txt"]
shell = "sleep 30 && echo done > hang.txt"
"#,
        hook = hook.display()
    );
    std::fs::write(root.join("wf.oxoflow"), workflow).unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 4
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();
    let stdout_log = root.join("stdout.json");
    let stderr_log = root.join("stderr.txt");
    let checkpoint = root.join(".oxo-flow/checkpoint.json");
    let events_path = root.join(".oxo-flow/runs/latest/events.jsonl");

    let mut child = spawn_run_capturing(root, &["--json"], Some(&stdout_log), Some(&stderr_log));
    let ready = wait_for(Duration::from_secs(30), || {
        std::fs::read_to_string(&events_path).is_ok_and(|raw| {
            has_event(&raw, "COMPLETED", "fast") && has_event(&raw, "FAILED", "bad")
        }) && rule_run_status(&checkpoint, "hang").as_deref() == Some("running")
    });
    assert!(
        ready,
        "expected fast completed, bad failed, hang running before SIGTERM"
    );

    send_sigterm(&child);
    let status = child.wait().unwrap();
    assert_eq!(
        status.code(),
        Some(143),
        "SIGTERM must exit 143: {status:?}"
    );

    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&stdout_log).unwrap()).unwrap();
    assert_eq!(doc["status"], "failed", "{doc}");
    assert_eq!(
        doc["results"],
        serde_json::json!({
            "succeeded": 1,
            "skipped": 0,
            "failed": 1,
            "non_required_failed": 1,
            "blocked": 0,
        }),
        "interrupt counts must include settled work plus the interrupted rule: {doc}"
    );
    let stderr = std::fs::read_to_string(&stderr_log).unwrap();
    assert!(
        stderr.contains("Failed rules:") && stderr.contains("bad") && stderr.contains("hang"),
        "interrupted summary must list the failed and interrupted rules:\n{stderr}"
    );
    assert!(
        stderr.contains("Cluster: 1 succeeded, 0 skipped, 1 failed, 1 non-required failed"),
        "human counters must match the JSON:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&hook).unwrap().trim(),
        "1/1/0",
        "on_error counters: fast succeeded, hang failed (interrupted), bad non-required"
    );
    let events = std::fs::read_to_string(&events_path).unwrap();
    assert!(
        events.lines().any(|line| {
            let v: serde_json::Value =
                serde_json::from_str(line).unwrap_or(serde_json::Value::Null);
            v["t"] == "FAILED"
                && v["rule"] == "hang"
                && v["reason"]
                    .as_str()
                    .is_some_and(|r| r.contains("interrupted by SIGTERM"))
        }),
        "the interrupted record must name the signal:\n{events}"
    );
}

/// Issue #1655 review MUST-FIX 2: records settled before an interrupt —
/// including driver-propagation blocked dependents and no-shell skips — must
/// be in the live summary even though only interrupted records are returned
/// by the `Cancelled` error.
#[test]
fn cluster_sigterm_counts_blocked_and_noshell_skips_before_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let workflow = r#"
[workflow]
name = "cluster-interrupt-blocked"

[[rules]]
name = "fast"
output = ["fast.txt"]
shell = "echo fast > fast.txt"

[[rules]]
name = "bad"
required = false
output = ["bad.txt"]
shell = "exit 9"

[[rules]]
name = "dep"
input = ["bad.txt"]
output = ["dep.txt"]
shell = "cat bad.txt > dep.txt"

[[rules]]
name = "noshell"
input = ["fast.txt"]

[[rules]]
name = "hang"
output = ["hang.txt"]
shell = "sleep 30 && echo done > hang.txt"
"#;
    std::fs::write(root.join("wf.oxoflow"), workflow).unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 5
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();
    let stdout_log = root.join("stdout.json");
    let stderr_log = root.join("stderr.txt");
    let checkpoint = root.join(".oxo-flow/checkpoint.json");
    let events_path = root.join(".oxo-flow/runs/latest/events.jsonl");

    let mut child = spawn_run_capturing(root, &["--json"], Some(&stdout_log), Some(&stderr_log));
    let ready = wait_for(Duration::from_secs(30), || {
        std::fs::read_to_string(&events_path).is_ok_and(|raw| {
            has_event(&raw, "SKIPPED", "dep")
                && has_event(&raw, "SKIPPED", "noshell")
                && has_event(&raw, "FAILED", "bad")
                && has_event(&raw, "COMPLETED", "fast")
        }) && rule_run_status(&checkpoint, "hang").as_deref() == Some("running")
    });
    assert!(
        ready,
        "expected dep/noshell skipped, bad failed, fast completed, hang running:\n{}",
        std::fs::read_to_string(&events_path).unwrap_or_default()
    );

    send_sigterm(&child);
    let status = child.wait().unwrap();
    assert_eq!(
        status.code(),
        Some(143),
        "SIGTERM must exit 143: {status:?}"
    );

    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&stdout_log).unwrap()).unwrap();
    assert_eq!(doc["status"], "failed", "{doc}");
    assert_eq!(
        doc["results"],
        serde_json::json!({
            "succeeded": 1,
            "skipped": 2,
            "failed": 1,
            "non_required_failed": 1,
            "blocked": 1,
        }),
        "settled blocked/no-shell skips must survive the interrupt summary: {doc}"
    );
    let stderr = std::fs::read_to_string(&stderr_log).unwrap();
    assert!(
        stderr.contains("Failed rules:")
            && stderr.contains("✗ bad — exit code 9 (non-required)")
            && stderr.contains("✗ hang — interrupted by SIGTERM"),
        "failure listing missing:\n{stderr}"
    );
    assert!(
        stderr.contains("Blocked rules (did not run):")
            && stderr.contains("⊘ dep — depends on 'bad'"),
        "blocked listing missing:\n{stderr}"
    );
    assert!(
        stderr.contains(
            "Cluster: 1 succeeded, 2 skipped, 1 failed, 1 non-required failed, 1 blocked"
        ),
        "human counters must match JSON:\n{stderr}"
    );
    let ck: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&checkpoint).unwrap()).unwrap();
    let failed: Vec<&str> = ck["failed_rules"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    assert!(
        failed.contains(&"bad") && failed.contains(&"hang") && !failed.contains(&"dep"),
        "blocked dependent is not a checkpoint failure: {ck}"
    );
}

/// Issue #1655 review MUST-FIX 2 / SHOULD-FIX 4: a cost-budget halt with a
/// blocked dependent settled before the halt prints the human summary and
/// emits real counts/lists (no-shell skips route through the same live
/// observer).
#[test]
fn cluster_cost_halt_counts_blocked_dependent_and_prints_summary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let hook = root.join("hook.txt");
    let workflow = format!(
        r#"
[workflow]
name = "cluster-cost-blocked"
on_error = "echo '{{succeeded}}/{{failed}}/{{skipped}}' > {hook}"

[resource_budget]
max_cost = {{ amount = 0.000001, currency = "USD", cpu_second_rate = 0.001 }}

[[rules]]
name = "fast"
priority = 30
output = ["fast.txt"]
shell = "echo fast > fast.txt"

[[rules]]
name = "bad"
priority = 20
required = false
output = ["bad.txt"]
shell = "exit 9"

[[rules]]
name = "dep"
priority = 10
input = ["bad.txt"]
output = ["dep.txt"]
shell = "cat bad.txt > dep.txt"

[[rules]]
name = "later"
priority = 1
output = ["later.txt"]
shell = "echo later > later.txt"
"#,
        hook = hook.display()
    );
    std::fs::write(root.join("wf.oxoflow"), workflow).unwrap();
    std::fs::create_dir_all(root.join("profiles")).unwrap();
    std::fs::write(
        root.join("profiles/slurm.toml"),
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 2
poll_interval = "200ms"
"#,
    )
    .unwrap();
    std::fs::create_dir_all(root.join("sched")).unwrap();

    let out = run(root, &["--profile", "slurm", "--json"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "cost-budget halt exits non-zero:\n{stderr}"
    );
    let doc: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("--json summary must parse");
    assert_eq!(doc["status"], "cost_budget_exceeded", "{doc}");
    assert_eq!(
        doc["results"],
        serde_json::json!({
            "succeeded": 1,
            "skipped": 1,
            "failed": 0,
            "non_required_failed": 1,
            "blocked": 1,
        }),
        "cost-halt summary must include settled blocked dependents: {doc}"
    );
    assert!(
        stderr.contains("Failed rules:") && stderr.contains("✗ bad — exit code 9 (non-required)"),
        "cost-halt must print the failed listing:\n{stderr}"
    );
    assert!(
        stderr.contains("Blocked rules (did not run):")
            && stderr.contains("⊘ dep — depends on 'bad'"),
        "cost-halt must print the blocked listing:\n{stderr}"
    );
    assert!(
        stderr.contains(
            "Cluster: 1 succeeded, 1 skipped, 0 failed, 1 non-required failed, 1 blocked"
        ),
        "cost-halt must print the human counters:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&hook).unwrap().trim(),
        "1/1/1",
        "on_error counters: fast succeeded, forced failed>=1, dep+blocked skipped"
    );
}

/// Issue #1655 review SHOULD-FIX 3: a fail-fast abort's collateral sibling
/// cancellation is incomplete, not failed, on both local and cluster paths —
/// same JSON counts, same failure listing, same checkpoint `failed_rules`.
#[test]
fn fail_fast_collateral_sibling_counts_match_local_and_cluster() {
    const WORKFLOW: &str = r#"
[workflow]
name = "fail-fast-sibling"

[[rules]]
name = "bad"
output = ["bad.txt"]
shell = "exit 7"

[[rules]]
name = "sib"
output = ["sib.txt"]
shell = "sleep 5 && echo sib > sib.txt"
"#;
    let local_dir = tempfile::tempdir().unwrap();
    setup(local_dir.path(), None);
    std::fs::write(local_dir.path().join("wf.oxoflow"), WORKFLOW).unwrap();
    let local = run(local_dir.path(), &["-j", "2", "--json"]);

    let cluster_dir = tempfile::tempdir().unwrap();
    setup(cluster_dir.path(), Some(CLUSTER_PROFILE));
    std::fs::write(cluster_dir.path().join("wf.oxoflow"), WORKFLOW).unwrap();
    let cluster = run(cluster_dir.path(), &["--profile", "slurm", "--json"]);

    let local_doc: serde_json::Value =
        serde_json::from_slice(&local.stdout).expect("local --json summary must parse");
    let cluster_doc: serde_json::Value =
        serde_json::from_slice(&cluster.stdout).expect("cluster --json summary must parse");
    assert!(!local.status.success() && !cluster.status.success());
    assert_eq!(local_doc["status"], "failed", "{local_doc}");
    assert_eq!(cluster_doc["status"], "failed", "{cluster_doc}");
    assert_eq!(local_doc["results"], cluster_doc["results"]);
    assert_eq!(
        local_doc["results"],
        serde_json::json!({
            "succeeded": 0,
            "skipped": 0,
            "failed": 1,
            "non_required_failed": 0,
            "blocked": 0,
        }),
        "a collateral fail-fast cancellation is incomplete, not failed: {local_doc}"
    );
    for (label, out, dir) in [
        ("local", &local, local_dir.path()),
        ("cluster", &cluster, cluster_dir.path()),
    ] {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("Failed rules:") && stderr.contains("✗ bad — exit code 7"),
            "{label} must list only the triggering failure:\n{stderr}"
        );
        assert!(
            !stderr.contains("✗ sib"),
            "{label} must not list the collateral sibling as failed:\n{stderr}"
        );
        assert!(
            stderr.contains("0 succeeded, 0 skipped, 1 failed"),
            "{label} counters mismatch:\n{stderr}"
        );
        let ck: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join(".oxo-flow/checkpoint.json")).unwrap(),
        )
        .unwrap();
        let failed: Vec<&str> = ck["failed_rules"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        assert_eq!(
            failed,
            vec!["bad"],
            "{label} checkpoint failed_rules must exclude the cancelled sibling: {ck}"
        );
        assert_eq!(
            ck["rule_runs"]["sib"]["status"], "cancelled",
            "{label} must record the sibling's cancelled run: {ck}"
        );
    }
}

/// Issue #1669 review: the cluster plan-time `when` evaluation must resolve
/// relative runtime-reader paths against the run workdir (`-d`), not the
/// process cwd. The workflow dir (cwd) holds an empty count file; the
/// selected workdir holds three lines. A cwd-resolved plan would prune the
/// rule as `skip-when-condition` and submit nothing; the correct plan submits
/// `chk_grp_S1`, runs it in the workdir, and records its input manifest.
#[test]
fn runtime_reader_when_plan_uses_cluster_workdir_not_process_cwd() {
    let root = tempfile::tempdir().unwrap();
    let wd = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("wf.oxoflow"),
        r#"[workflow]
name = "cluster-cwd-when"
version = "1.0.0"

[[sample_groups]]
name = "grp"
samples = ["S1"]

[[rules]]
name = "chk"
input = ["data/{sample}.txt"]
output = ["out/{sample}.txt"]
when = "wc_lines('counts/{sample}.txt') > 0"
shell = "mkdir -p out && cp {input[0]} {output[0]}"
"#,
    )
    .unwrap();
    let profiles = root.path().join("profiles");
    std::fs::create_dir_all(&profiles).unwrap();
    std::fs::write(profiles.join("slurm.toml"), CLUSTER_PROFILE).unwrap();
    std::fs::create_dir_all(root.path().join("sched")).unwrap();
    // Process-cwd decoy: zero lines closes the gate.
    std::fs::create_dir_all(root.path().join("counts")).unwrap();
    std::fs::write(root.path().join("counts/S1.txt"), b"").unwrap();
    std::fs::create_dir_all(root.path().join("data")).unwrap();
    std::fs::write(root.path().join("data/S1.txt"), "cwd-decoy").unwrap();
    // Selected run workdir: three lines opens the gate and holds the input.
    std::fs::create_dir_all(wd.path().join("counts")).unwrap();
    std::fs::write(wd.path().join("counts/S1.txt"), "a\nb\nc\n").unwrap();
    std::fs::create_dir_all(wd.path().join("data")).unwrap();
    std::fs::write(wd.path().join("data/S1.txt"), "workdir-data").unwrap();
    let wd_arg = wd.path().to_string_lossy().into_owned();

    // Dry-run with the profile: the rule is planned to run based on the
    // workdir count file (not the empty cwd decoy).
    let dry = StdCommand::new(workspace_bin("oxo-flow"))
        .args([
            "dry-run",
            "wf.oxoflow",
            "--profile",
            "slurm",
            "-d",
            &wd_arg,
            "--json",
        ])
        .current_dir(root.path())
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    assert!(
        dry.status.success(),
        "dry-run failed:\n{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_doc: serde_json::Value =
        serde_json::from_slice(&dry.stdout).expect("dry-run stdout must be JSON");
    let entry = dry_doc["plan"]
        .as_array()
        .and_then(|plan| plan.iter().find(|e| e["name"] == "chk_grp_S1"))
        .unwrap_or_else(|| panic!("chk_grp_S1 missing from dry-run plan: {dry_doc}"));
    assert_eq!(
        entry["status"], "run",
        "plan-time runtime reader must use the -d workdir, not process cwd: {dry_doc}"
    );

    // Cluster run: the rule is submitted, runs, and records its manifest.
    let out = run(root.path(), &["--profile", "slurm", "-d", &wd_arg]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "cluster run failed:\n{stderr}");
    assert_eq!(
        submitted_rules(wd.path()),
        vec!["chk_grp_S1".to_string()],
        "runtime when must stay true under the -d workdir and submit the rule:\n{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(wd.path().join("out/S1.txt")).unwrap(),
        "workdir-data"
    );
    let ck: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(wd.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        ck["when_verdicts"]["chk_grp_S1"],
        serde_json::json!(true),
        "{ck}"
    );
    assert!(
        ck["input_manifests"].get("chk_grp_S1").is_some(),
        "cluster run must record the executed rule's input manifest: {ck}"
    );
}

/// Issue #1786: an SGE job the queue reports as deleting (`dr`) must settle
/// from the accounting store, not from the queue word. `qacct` says
/// `exit_status 137` → the rule fails and the run exits non-zero (never
/// "1 succeeded" with `exit_code: 137` in status.json); the control (a clean
/// `exit_status 0`) succeeds.
#[test]
fn sge_deletion_state_settles_from_qacct_accounting() {
    let dir = tempfile::tempdir().unwrap();
    setup(
        dir.path(),
        Some(
            r#"[cluster]
backend = "sge"
partition = "all.q"
max_submitted = 2
poll_interval = "1s"
"#,
        ),
    );
    // `setup` writes profiles/slurm.toml; the profile name is the file stem.
    std::fs::rename(
        dir.path().join("profiles/slurm.toml"),
        dir.path().join("profiles/sge.toml"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("wf.oxoflow"),
        r#"[workflow]
name = "sge-deletion"

[[rules]]
name = "align"
output = ["out/align.txt"]
shell = "mkdir -p out && echo aligned > out/align.txt"
"#,
    )
    .unwrap();

    // qsub writes state `dr` and exit_status 137: the queue says "deleting",
    // the accounting store says the job was killed (SIGKILL → 128 + 9).
    let out = run_with_env(
        dir.path(),
        &["--profile", "sge"],
        &[("MOCK_SGE_STATE", "dr"), ("MOCK_SGE_QACCT_EXIT", "137")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "a deleting job with exit_status 137 must fail the run:\n{stderr}"
    );
    let status = std::fs::read_to_string(
        dir.path()
            .join(".oxo-flow/runs/latest/jobs/align/status.json"),
    )
    .expect("the rule's status.json must exist");
    assert!(
        status.contains(r#""state":"FAILED""#),
        "the job must not be recorded COMPLETED: {status}"
    );
    assert!(
        status.contains(r#""exit_code":137"#),
        "the accounting exit code must be preserved: {status}"
    );
    let ck: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert!(
        !ck["completed_rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "align"),
        "the failed rule must not enter completed_rules: {ck}"
    );

    // Control: the same deleting state with exit_status 0 is a success.
    let ok = tempfile::tempdir().unwrap();
    setup(
        ok.path(),
        Some(
            r#"[cluster]
backend = "sge"
partition = "all.q"
max_submitted = 2
poll_interval = "1s"
"#,
        ),
    );
    std::fs::rename(
        ok.path().join("profiles/slurm.toml"),
        ok.path().join("profiles/sge.toml"),
    )
    .unwrap();
    std::fs::write(
        ok.path().join("wf.oxoflow"),
        r#"[workflow]
name = "sge-deletion-control"

[[rules]]
name = "align"
output = ["out/align.txt"]
shell = "mkdir -p out && echo aligned > out/align.txt"
"#,
    )
    .unwrap();
    let out = run_with_env(
        ok.path(),
        &["--profile", "sge"],
        &[("MOCK_SGE_STATE", "dr"), ("MOCK_SGE_QACCT_EXIT", "0")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "a deleting job with exit_status 0 must succeed:\n{stderr}"
    );
    let status = std::fs::read_to_string(
        ok.path()
            .join(".oxo-flow/runs/latest/jobs/align/status.json"),
    )
    .expect("the rule's status.json must exist");
    assert!(
        status.contains(r#""state":"COMPLETED""#),
        "the accounting verdict decides the state: {status}"
    );
    let ck: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(ok.path().join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert!(
        ck["completed_rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == "align"),
        "the completed rule must be recorded: {ck}"
    );
}
