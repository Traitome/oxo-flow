//! Issue #1663: opt-in HPC placement (`[cluster.placement]`) end-to-end on
//! the mock SLURM scheduler, plus plan-time validation, dry-run policy
//! output, `--resolve-placement`, and observability.

mod common;
use common::workspace_bin;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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

fn sched_dir(dir: &Path) -> PathBuf {
    let sched = dir.join("sched");
    std::fs::create_dir_all(&sched).unwrap();
    sched
}

fn write_exec(dir: &Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn oxo_flow(dir: &Path, args: &[&str], extra_envs: &[(&str, &str)]) -> Output {
    let path = format!(
        "{}:{}",
        fixtures_dir().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(args)
        .current_dir(dir)
        .env("NO_COLOR", "1")
        .env("PATH", path)
        .env("MOCK_SCHEDULER_DIR", sched_dir(dir));
    for (key, value) in extra_envs {
        cmd.env(key, value);
    }
    cmd.output()
        .unwrap_or_else(|e| panic!("failed to spawn oxo-flow {args:?}: {e}"))
}

fn run(dir: &Path, args: &[&str], extra_envs: &[(&str, &str)]) -> Output {
    let mut full = vec!["run", "wf.oxoflow"];
    full.extend_from_slice(args);
    oxo_flow(dir, &full, extra_envs)
}

fn dry_run(dir: &Path, args: &[&str]) -> Output {
    let mut full = vec!["dry-run", "wf.oxoflow"];
    full.extend_from_slice(args);
    oxo_flow(dir, &full, &[])
}

const MOST_FREE_PROFILE: &str = r#"
[cluster]
backend = "slurm"
partition = "cpu"
max_submitted = 4
poll_interval = "100ms"

[cluster.placement]
partitions = ["cpu", "gpu"]
strategy = "most-free"
"#;

fn placement_status(dir: &Path, instance: &str) -> serde_json::Value {
    let raw = std::fs::read_to_string(
        dir.join(".oxo-flow/runs/latest/jobs")
            .join(instance)
            .join("status.json"),
    )
    .unwrap_or_else(|e| panic!("no status.json for {instance}: {e}"));
    serde_json::from_str(&raw).unwrap_or_else(|e| panic!("invalid status.json {instance}: {e}"))
}

fn events(dir: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(dir.join(".oxo-flow/runs/latest/events.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn write_scontrol_out(dir: &Path, text: &str) {
    std::fs::write(sched_dir(dir).join("scontrol.out"), text).unwrap();
}

fn node_line(name: &str, partition: &str, cpus: u32, mem_mb: u64, free_mb: u64) -> String {
    format!(
        "NodeName={name} Arch=x86_64 CPUAlloc=0 CPUEfctv={cpus} CPUTot={cpus} Gres=(null) \
         RealMemory={mem_mb} AllocMem={} FreeMem={free_mb} State=IDLE Partitions={partition} \
         CfgTRES=cpu={cpus},mem={mem_mb}M AllocTRES=\n",
        mem_mb - free_mb
    )
}

fn node_line_with_alloc(
    name: &str,
    partition: &str,
    cpus: u32,
    allocated: u32,
    mem_mb: u64,
    free_mb: u64,
) -> String {
    format!(
        "NodeName={name} Arch=x86_64 CPUAlloc={allocated} CPUEfctv={cpus} CPUTot={cpus} \
         Gres=(null) RealMemory={mem_mb} AllocMem=0 FreeMem={free_mb} State=IDLE \
         Partitions={partition} CfgTRES=cpu={cpus},mem={mem_mb}M AllocTRES=cpu={allocated}\n"
    )
}

// ── end-to-end placement on the mock SLURM scheduler ────────────────────

#[test]
fn saturated_cpu_free_gpu_scenario_routes_small_and_large_jobs_to_gpu_node() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-e2e"

[[rules]]
name = "small_cpu"
output = ["small_cpu.txt"]
shell = "echo small > small_cpu.txt"
[rules.resources]
threads = 1
memory = "12G"

[[rules]]
name = "big_mem"
output = ["big_mem.txt"]
shell = "echo big > big_mem.txt"
[rules.resources]
threads = 1
memory = "84G"

[[rules]]
name = "gpu_job"
output = ["gpu_job.txt"]
shell = "echo gpu > gpu_job.txt"
[rules.resources]
threads = 1
memory = "12G"
gpu = 1
"#,
    );

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "cluster placement run failed:\n{stderr}"
    );

    // 12G CPU job: CPU node has 8G free → GPU node (122G free).
    // 84G job: only the GPU node has ≥84G free (DOWN GPU node excluded).
    // GPU job: only the node with GPUs.
    for instance in ["small_cpu", "big_mem", "gpu_job"] {
        let status = placement_status(root, instance);
        assert_eq!(status["state"], "COMPLETED", "{instance}: {status}");
        assert_eq!(
            status["placement"]["partition"], "gpu",
            "{instance} must land on the GPU partition: {status}"
        );
        assert_eq!(
            status["placement"]["node"], "gpu01",
            "{instance} must pin gpu01: {status}"
        );
        assert_eq!(status["placement"]["source"], "placement", "{status}");
        assert_eq!(status["placement"]["strategy"], "most-free", "{status}");
    }

    // Scheduler argv carried the placement overrides.
    let calls = std::fs::read_to_string(sched_dir(root).join("sbatch-calls.log")).unwrap();
    assert_eq!(calls.lines().count(), 3, "{calls}");
    for line in calls.lines() {
        assert!(line.contains("--partition=gpu"), "{line}");
        assert!(line.contains("--nodelist=gpu01"), "{line}");
    }

    // events.jsonl SUBMITTED lines record placement.
    let events = events(root);
    for instance in ["small_cpu", "big_mem", "gpu_job"] {
        let submitted = events
            .iter()
            .find(|e| e["t"] == "SUBMITTED" && e["rule"] == instance)
            .unwrap_or_else(|| panic!("no SUBMITTED for {instance}: {events:?}"));
        assert_eq!(submitted["placement"]["partition"], "gpu", "{submitted}");
        assert_eq!(submitted["placement"]["node"], "gpu01", "{submitted}");
        assert_eq!(submitted["placement"]["source"], "placement", "{submitted}");
        let job_id = submitted["job"].as_str().unwrap();
        let status = placement_status(root, instance);
        assert_eq!(status["job_id"], job_id, "{instance}");
    }

    // Checkpoint records placement on the rule-run record.
    let ck: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(root.join(".oxo-flow/checkpoint.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        ck["rule_runs"]["small_cpu"]["placement"]["node"], "gpu01",
        "{ck}"
    );

    // `cluster status` displays the placement (JSON + human table).
    let status_json = oxo_flow(root, &["--json", "cluster", "status"], &[]);
    assert!(
        status_json.status.success(),
        "cluster status failed: {}",
        String::from_utf8_lossy(&status_json.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&status_json.stdout).unwrap();
    let instances = doc["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 3, "{doc}");
    for instance in instances {
        assert_eq!(instance["placement"]["node"], "gpu01", "{instance}");
        assert_eq!(instance["placement"]["partition"], "gpu", "{instance}");
    }
    let human = oxo_flow(root, &["cluster", "status"], &[]);
    let human_err = String::from_utf8_lossy(&human.stderr);
    assert!(
        human_err.contains("placement") && human_err.contains("gpu/gpu01"),
        "human cluster status must show placement:\n{human_err}"
    );
}

#[test]
fn drained_node_with_more_free_memory_is_never_chosen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-drain"

[[rules]]
name = "small"
output = ["small.txt"]
shell = "echo ok > small.txt"
[rules.resources]
threads = 1
memory = "12G"
"#,
    );
    write_scontrol_out(
        root,
        &format!(
            "{}{}{}",
            node_line("cpu01", "cpu", 64, 131_072, 8_192),
            // DRAINED with a huge free-memory pool: must never win.
            "NodeName=cpu02 Arch=x86_64 CPUAlloc=0 CPUEfctv=64 CPUTot=64 Gres=(null) \
             RealMemory=131072 AllocMem=0 FreeMem=500000 State=IDLE+DRAIN Partitions=cpu \
             CfgTRES=cpu=64,mem=131072M AllocTRES= Reason=Drained\n",
            node_line("gpu01", "gpu", 128, 131_072, 120_000),
        ),
    );

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run failed:\n{stderr}");
    let status = placement_status(root, "small");
    assert_eq!(status["placement"]["node"], "gpu01", "{status}");
}

#[test]
fn partitionless_slurm_nodes_are_skipped_without_failing_the_probe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-partitionless"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 1
memory = "12G"
"#,
    );
    write_scontrol_out(
        root,
        &format!(
            "NodeName=fat07 Arch=x86_64 CPUAlloc=0 CPUTot=80 RealMemory=258000 State=IDLE\n\
             NodeName=hpc-login01 Arch=x86_64 CPUAlloc=0 CPUTot=16 RealMemory=32000 State=IDLE Partitions=\n\
             NodeName=hpc-mu01 Arch=x86_64 CPUAlloc=0 CPUTot=16 RealMemory=32000 State=IDLE Partitions=(null)\n\
             {}{}",
            node_line("cpu01", "cpu", 64, 131_072, 120_000),
            node_line("gpu01", "gpu", 64, 131_072, 120_000),
        ),
    );

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run failed:\n{stderr}");
    let calls = std::fs::read_to_string(sched_dir(root).join("scontrol-calls.log")).unwrap();
    assert_eq!(
        calls.lines().count(),
        1,
        "partitionless nodes must not fail or retry the probe: {calls}"
    );
    let status = placement_status(root, "step");
    assert_eq!(status["state"], "COMPLETED", "{status}");
    assert_eq!(status["placement"]["source"], "placement", "{status}");
    assert_eq!(status["placement"]["partition"], "cpu", "{status}");
    assert_eq!(status["placement"]["node"], "cpu01", "{status}");
}

#[test]
fn in_flight_reservations_spread_a_wave_across_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-spread"

[[rules]]
name = "r1"
output = ["r1.txt"]
shell = "echo 1 > r1.txt"
[rules.resources]
threads = 5
memory = "1G"

[[rules]]
name = "r2"
output = ["r2.txt"]
shell = "echo 2 > r2.txt"
[rules.resources]
threads = 5
memory = "1G"
"#,
    );
    write_scontrol_out(
        root,
        &format!(
            "{}{}",
            node_line("n1", "cpu", 8, 100_000, 100_000),
            node_line("n2", "gpu", 8, 100_000, 100_000),
        ),
    );
    // Most-free would pick n1 every time without the reservation; r1's
    // 5-CPU reservation leaves n1 with 3 < 5 for r2.
    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run failed:\n{stderr}");
    let r1 = placement_status(root, "r1");
    let r2 = placement_status(root, "r2");
    assert_eq!(r1["placement"]["node"], "n1", "{r1}");
    assert_eq!(r2["placement"]["node"], "n2", "{r2}");
}

#[test]
fn terminal_settlement_releases_the_in_flight_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "work"
max_submitted = 2
poll_interval = "50ms"

[cluster.placement]
partitions = ["work"]
strategy = "first-fit"
fallback = "fail"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-release"

[[rules]]
name = "first"
output = ["first.txt"]
shell = "echo 1 > first.txt"
[rules.resources]
threads = 5
memory = "1G"

[[rules]]
name = "second"
depends_on = ["first"]
input = ["first.txt"]
output = ["second.txt"]
shell = "cp first.txt second.txt"
[rules.resources]
threads = 5
memory = "1G"
"#,
    );
    write_scontrol_out(root, &node_line("n1", "work", 8, 100_000, 100_000));

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run failed:\n{stderr}");
    for instance in ["first", "second"] {
        let status = placement_status(root, instance);
        assert_eq!(
            status["placement"]["source"], "placement",
            "{instance}: {status}"
        );
        assert_eq!(status["placement"]["node"], "n1", "{instance}: {status}");
    }
}

#[test]
fn array_chunks_take_one_decision_each_and_check_resources_per_element() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    std::fs::create_dir_all(root.join("data")).unwrap();
    for s in ["S1", "S2", "S3", "S4"] {
        std::fs::write(root.join(format!("data/{s}.txt")), format!("{s}\n")).unwrap();
    }
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "work"
max_submitted = 4
max_array_size = 2
poll_interval = "100ms"

[cluster.placement]
partitions = ["work"]
strategy = "first-fit"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-array"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2", "S3", "S4"]

[[rules]]
name = "step"
input = ["data/{sample}.txt"]
output = ["out/{sample}.txt"]
shell = "mkdir -p out && cp data/{sample}.txt out/{sample}.txt"
[rules.resources]
threads = 4
memory = "1G"
"#,
    );
    write_scontrol_out(
        root,
        &format!(
            "{}{}",
            node_line("n1", "work", 8, 100_000, 100_000),
            node_line("n2", "work", 8, 100_000, 100_000),
        ),
    );

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "array run failed:\n{stderr}");

    // One probe and one submission per chunk (2 chunks of 2 elements).
    let probes = std::fs::read_to_string(sched_dir(root).join("scontrol-calls.log")).unwrap();
    assert_eq!(
        probes.lines().count(),
        2,
        "one placement decision per chunk: {probes}"
    );
    let submits = std::fs::read_to_string(sched_dir(root).join("sbatch-calls.log")).unwrap();
    assert_eq!(
        submits.lines().count(),
        2,
        "two array chunk submissions: {submits}"
    );

    // Chunk 1 (S1,S2) reserves 2×4=8 CPUs on n1; chunk 2 (S3,S4) must
    // choose n2. Elements within a chunk share the decision.
    let jobs = root.join(".oxo-flow/runs/latest/jobs");
    let mut placements: Vec<(String, String, String)> = std::fs::read_dir(&jobs)
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().join("status.json").exists())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let status = placement_status(root, &name);
            (
                name,
                status["placement"]["node"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
                status["placement"]["source"]
                    .as_str()
                    .unwrap_or("")
                    .to_string(),
            )
        })
        .collect();
    placements.sort();
    assert_eq!(placements.len(), 4, "{placements:?}");
    let mut by_node: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for (name, node, source) in placements {
        assert_eq!(source, "placement", "{name}");
        by_node.entry(node).or_default().push(name);
    }
    let n1 = by_node.get("n1").cloned().unwrap_or_default();
    let n2 = by_node.get("n2").cloned().unwrap_or_default();
    assert_eq!(n1.len(), 2, "{by_node:?}");
    assert_eq!(n2.len(), 2, "{by_node:?}");
}

#[test]
fn fallback_warns_and_never_selects_from_a_partial_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-partial"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 1
memory = "12G"
"#,
    );
    // Snapshot reports only the cpu partition: the gpu partition vanished
    // (transient partial `scontrol` output).
    write_scontrol_out(root, &node_line("cpu01", "cpu", 64, 131_072, 120_000));

    // Retry succeeds: call-1 partial, call-2 complete → real placement.
    let full = std::fs::read_to_string(fixtures_dir().join("nodes.scontrol")).unwrap();
    std::fs::write(
        sched_dir(root).join("scontrol.call-1"),
        node_line("cpu01", "cpu", 64, 131_072, 8_192),
    )
    .unwrap();
    std::fs::write(sched_dir(root).join("scontrol.call-2"), &full).unwrap();
    // No fixed scontrol.out for this phase (the bundled fixture is used
    // after call-2 is consumed only on a third call, which must not happen).
    let _ = std::fs::remove_file(sched_dir(root).join("scontrol.out"));
    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "retry run failed:\n{stderr}");
    let calls = std::fs::read_to_string(sched_dir(root).join("scontrol-calls.log")).unwrap();
    assert_eq!(
        calls.lines().count(),
        2,
        "partial snapshot must be retried once: {calls}"
    );
    let status = placement_status(root, "step");
    assert_eq!(status["placement"]["source"], "placement", "{status}");
    assert_eq!(status["placement"]["node"], "gpu01", "{status}");
}

#[test]
fn persistent_partial_snapshot_uses_profile_fallback_with_warning_event() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-partial-fallback"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 1
memory = "12G"
"#,
    );
    write_scontrol_out(root, &node_line("cpu01", "cpu", 64, 131_072, 120_000));

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "fallback run failed:\n{stderr}");
    let calls = std::fs::read_to_string(sched_dir(root).join("scontrol-calls.log")).unwrap();
    assert_eq!(calls.lines().count(), 2, "two probe attempts: {calls}");

    let status = placement_status(root, "step");
    assert_eq!(
        status["placement"]["source"], "fallback:profile-partition",
        "{status}"
    );
    assert_eq!(status["placement"]["partition"], "cpu", "{status}");
    assert_eq!(status["placement"]["node"], "scheduler", "{status}");
    assert!(
        status["placement"]["fallback_reason"]
            .as_str()
            .unwrap()
            .contains("incomplete"),
        "{status}"
    );

    // Fallback uses the rendered script's partition: no CLI override.
    let submits = std::fs::read_to_string(sched_dir(root).join("sbatch-calls.log")).unwrap();
    assert!(
        !submits.contains("--partition") && !submits.contains("--nodelist"),
        "fallback profile-partition must not pass override flags: {submits}"
    );

    let events = events(root);
    let warning = events
        .iter()
        .find(|e| e["t"] == "PLACEMENT_FALLBACK" && e["rule"] == "step")
        .unwrap_or_else(|| panic!("no PLACEMENT_FALLBACK event: {events:?}"));
    assert_eq!(
        warning["placement"]["source"], "fallback:profile-partition",
        "{warning}"
    );
    assert!(
        warning["reason"].as_str().unwrap().contains("incomplete"),
        "{warning}"
    );
}

#[test]
fn scheduler_fallback_hands_the_pool_to_the_scheduler_without_a_node_pin() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "cpu"
poll_interval = "50ms"

[cluster.placement]
partitions = ["cpu", "gpu"]
strategy = "most-free"
fallback = "scheduler"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-scheduler-fallback"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 1
memory = "12G"
"#,
    );
    write_scontrol_out(root, &node_line("cpu01", "cpu", 64, 131_072, 120_000));

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "scheduler fallback run failed:\n{stderr}"
    );

    let submits = std::fs::read_to_string(sched_dir(root).join("sbatch-calls.log")).unwrap();
    let line = submits.lines().next().expect("one submission");
    assert!(line.contains("--partition=cpu,gpu"), "{line}");
    assert!(
        !line.contains("--nodelist"),
        "no node pin in scheduler fallback: {line}"
    );

    let status = placement_status(root, "step");
    assert_eq!(
        status["placement"]["source"], "fallback:scheduler",
        "{status}"
    );
    assert_eq!(status["placement"]["partition"], "cpu,gpu", "{status}");
    assert_eq!(status["placement"]["node"], "scheduler", "{status}");
}

#[test]
fn fallback_fail_closes_without_submitting_on_partial_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "cpu"
poll_interval = "100ms"

[cluster.placement]
partitions = ["cpu", "gpu"]
strategy = "most-free"
fallback = "fail"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-fail-closed"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
"#,
    );
    write_scontrol_out(root, &node_line("cpu01", "cpu", 64, 131_072, 120_000));

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "fallback=fail must fail the run");
    assert!(
        stderr.contains("incomplete") && stderr.contains("fallback = \"fail\""),
        "error must name the incomplete snapshot and fail-closed fallback:\n{stderr}"
    );
    assert!(
        !sched_dir(root).join("sbatch-calls.log").exists(),
        "nothing may be submitted when fallback=fail triggers"
    );
}

#[test]
fn submission_error_names_the_chosen_partition_and_node() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-submit-error"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 1
memory = "12G"
"#,
    );
    std::fs::write(sched_dir(root).join("fail-submit"), "").unwrap();

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "rejected submission must fail the run"
    );
    assert!(
        stderr.contains("allocation failure"),
        "the scheduler error must be preserved:\n{stderr}"
    );
    assert!(
        stderr.contains("chosen placement: partition 'gpu', node 'gpu01'"),
        "the submission error must name the chosen partition and node:\n{stderr}"
    );
}

#[test]
fn waiting_event_includes_scheduler_pending_reason_and_placement() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "cpu"
max_submitted = 1
poll_interval = "50ms"

[cluster.placement]
partitions = ["cpu", "gpu"]
strategy = "most-free"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-waiting"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 1
memory = "12G"
"#,
    );
    // Poll-count driven shims: the job is PENDING for exactly 12 polls
    // (PENDING_HEARTBEAT_ROUNDS), so the WAITING event is deterministic
    // regardless of machine speed or parallel test load.
    let bin = root.join("wait-bin");
    write_exec(
        &bin,
        "sbatch",
        "mkdir -p \"$MOCK_SCHEDULER_DIR/jobs/1\"\necho PENDING > \"$MOCK_SCHEDULER_DIR/jobs/1/state\"\necho 0:0 > \"$MOCK_SCHEDULER_DIR/jobs/1/exit_code\"\necho 1",
    );
    write_exec(
        &bin,
        "squeue",
        "dir=\"$MOCK_SCHEDULER_DIR\"\ncount_file=\"$dir/squeue.count\"\nn=$(cat \"$count_file\" 2>/dev/null || echo 0)\nn=$((n + 1))\necho \"$n\" > \"$count_file\"\nfmt=\"%i|%t\"\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) fmt=\"$2\"; shift 2;; *) shift;; esac; done\ncase \"$fmt\" in *%r*) echo \"1|Resources\"; exit 0;; esac\nif [ \"$n\" -le 12 ]; then state=PENDING; else state=COMPLETED; echo COMPLETED > \"$dir/jobs/1/state\"; fi\nreason=Resources\n[ \"$state\" = \"PENDING\" ] || reason=None\nline=\"$fmt\"\nline=${line//%i/1}\nline=${line//%T/$state}\nline=${line//%t/$state}\nline=${line//%r/$reason}\necho \"$line\"",
    );
    let path = format!(
        "{}:{}:{}",
        bin.display(),
        fixtures_dir().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "--profile", "slurm"])
        .current_dir(root)
        .env("NO_COLOR", "1")
        .env("PATH", path)
        .env("MOCK_SCHEDULER_DIR", sched_dir(root));
    let out = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "waiting run failed:\n{stderr}");
    let events = events(root);
    let waiting = events
        .iter()
        .find(|e| e["t"] == "WAITING" && e["rule"] == "step")
        .unwrap_or_else(|| panic!("no WAITING event: {events:?}"));
    let reason = waiting["reason"].as_str().unwrap();
    assert!(
        reason.contains("pending for") && reason.contains("reason: Resources"),
        "WAITING must include the scheduler pending reason: {waiting}"
    );
    assert_eq!(waiting["placement"]["node"], "gpu01", "{waiting}");
}

#[test]
fn feature_off_waiting_has_no_reason_query_and_unchanged_text() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "cpu"
max_submitted = 1
poll_interval = "100ms"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-off-waiting"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 1
memory = "4G"
"#,
    );
    let bin = root.join("wait-off-bin");
    write_exec(
        &bin,
        "sbatch",
        "mkdir -p \"$MOCK_SCHEDULER_DIR/jobs/1\"\necho PENDING > \"$MOCK_SCHEDULER_DIR/jobs/1/state\"\necho 0:0 > \"$MOCK_SCHEDULER_DIR/jobs/1/exit_code\"\necho 1",
    );
    write_exec(
        &bin,
        "squeue",
        "dir=\"$MOCK_SCHEDULER_DIR\"\nfmt=\"%i|%t\"\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) fmt=\"$2\"; shift 2;; *) shift;; esac; done\nif [ \"${fmt#*%r}\" != \"$fmt\" ]; then echo \"$*\" >> \"$dir/reason-calls.log\"; echo \"1|Resources\"; exit 0; fi\ncount_file=\"$dir/squeue.count\"\nn=$(cat \"$count_file\" 2>/dev/null || echo 0)\nn=$((n + 1))\necho \"$n\" > \"$count_file\"\nif [ \"$n\" -le 12 ]; then state=PENDING; else state=COMPLETED; echo COMPLETED > \"$dir/jobs/1/state\"; fi\nline=\"$fmt\"\nline=${line//%i/1}\nline=${line//%T/$state}\nline=${line//%t/$state}\necho \"$line\"",
    );
    let path = format!(
        "{}:{}:{}",
        bin.display(),
        fixtures_dir().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let mut cmd = Command::new(workspace_bin("oxo-flow"));
    cmd.args(["run", "wf.oxoflow", "--profile", "slurm"])
        .current_dir(root)
        .env("NO_COLOR", "1")
        .env("PATH", path)
        .env("MOCK_SCHEDULER_DIR", sched_dir(root));
    let out = cmd.output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "feature-off waiting run failed:\n{stderr}"
    );
    assert!(
        !sched_dir(root).join("scontrol-calls.log").exists(),
        "feature-off must not probe"
    );
    assert!(
        !sched_dir(root).join("reason-calls.log").exists(),
        "feature-off WAITING must not query pending reasons"
    );
    let events = events(root);
    let waiting = events
        .iter()
        .find(|e| e["t"] == "WAITING" && e["rule"] == "step")
        .unwrap_or_else(|| panic!("no WAITING event: {events:?}"));
    let reason = waiting["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("pending for ") && reason.ends_with('s') && !reason.contains('('),
        "feature-off WAITING text must stay `pending for Ns`: {waiting}"
    );
    let seconds = &reason["pending for ".len()..reason.len() - 1];
    assert!(
        !seconds.is_empty() && seconds.chars().all(|c| c.is_ascii_digit()),
        "unexpected feature-off WAITING text: {reason}"
    );
    assert!(waiting.get("placement").is_none(), "{waiting}");
}

#[test]
fn fresh_snapshot_reflecting_reservation_does_not_double_count() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "p"
max_submitted = 2
poll_interval = "50ms"

[cluster.placement]
partitions = ["p"]
strategy = "first-fit"
fallback = "fail"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-fresh"

[[rules]]
name = "a5"
output = ["a5.txt"]
shell = "echo a > a5.txt"
[rules.resources]
threads = 5
memory = "1G"

[[rules]]
name = "b3"
output = ["b3.txt"]
shell = "echo b > b3.txt"
[rules.resources]
threads = 3
memory = "1G"
"#,
    );
    // Call 1 (a5 placement) sees CPUAlloc=0; call 2 (b3 placement, after
    // a5's submission) sees CPUAlloc=5 on the same 8-CPU node. b3 (3 CPU)
    // must fit the remaining 3 CPUs without double-counting a5's reservation.
    std::fs::write(
        sched_dir(root).join("scontrol.call-1"),
        node_line_with_alloc("n1", "p", 8, 0, 100_000, 100_000),
    )
    .unwrap();
    std::fs::write(
        sched_dir(root).join("scontrol.call-2"),
        node_line_with_alloc("n1", "p", 8, 5, 100_000, 90_000),
    )
    .unwrap();

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "fresh-snapshot placement failed:\n{stderr}"
    );
    for instance in ["a5", "b3"] {
        let status = placement_status(root, instance);
        assert_eq!(status["placement"]["node"], "n1", "{instance}: {status}");
        assert_eq!(status["placement"]["source"], "placement", "{instance}");
    }
    let probes = std::fs::read_to_string(sched_dir(root).join("scontrol-calls.log")).unwrap();
    assert_eq!(
        probes.lines().count(),
        2,
        "one probe per placement: {probes}"
    );
}

#[test]
fn feature_off_runs_no_probe_and_keeps_submission_argv_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "compute"
max_submitted = 1
poll_interval = "100ms"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-off"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 2
memory = "4G"
"#,
    );
    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "feature-off run failed:\n{stderr}");

    assert!(
        !sched_dir(root).join("scontrol-calls.log").exists(),
        "feature-off must never invoke the placement probe"
    );
    let submits = std::fs::read_to_string(sched_dir(root).join("sbatch-calls.log")).unwrap();
    let line = submits.lines().next().expect("one submission");
    assert!(line.starts_with("--parsable "), "{line}");
    assert!(
        !line.contains("--partition") && !line.contains("--nodelist"),
        "feature-off argv must be unchanged: {line}"
    );
    let script =
        std::fs::read_to_string(root.join(".oxo-flow/runs/latest/jobs/step/job.sh")).unwrap();
    assert!(script.contains("#SBATCH --partition=compute"), "{script}");
    let status = placement_status(root, "step");
    assert!(
        status.get("placement").is_none(),
        "no placement recorded when off: {status}"
    );
    let events = events(root);
    assert!(
        events.iter().all(|e| e.get("placement").is_none()),
        "no placement on events when off: {events:?}"
    );
}

// ── validation across every cluster surface ─────────────────────────────

#[test]
fn placement_on_non_hpc_backend_rejected_across_all_surfaces() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "k8s", "[cluster]\nbackend = \"kubernetes\"\n");
    write_workflow(
        root,
        r#"
[workflow]
name = "placement-k8s"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"

[cluster]
backend = "kubernetes"

[cluster.placement]
partitions = ["cpu"]
"#,
    );

    // dry-run --profile --json: blocked contract (#1646).
    let dry = dry_run(root, &["--profile", "k8s", "--json"]);
    assert!(
        !dry.status.success(),
        "dry-run must refuse placement on kubernetes"
    );
    let doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(doc["runnable"], serde_json::json!(false), "{doc}");
    let blocker = doc["blocked"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["code"] == "CLUSTER_PLACEMENT")
        .unwrap_or_else(|| panic!("no CLUSTER_PLACEMENT blocker: {doc}"));
    assert_eq!(blocker["kind"], "cluster_plan_gate", "{doc}");
    assert_eq!(blocker["directive"], "[cluster.placement]", "{doc}");
    assert!(
        blocker["message"]
            .as_str()
            .unwrap()
            .contains("only supported by HPC schedulers"),
        "{doc}"
    );
    assert!(
        !String::from_utf8_lossy(&dry.stderr).contains("To execute:"),
        "non-runnable dry-run must not suggest execution"
    );

    // dry-run --profile human.
    let dry_human = dry_run(root, &["--profile", "k8s"]);
    let stderr = String::from_utf8_lossy(&dry_human.stderr);
    assert!(!dry_human.status.success());
    assert!(stderr.contains("plan is not runnable"), "{stderr}");
    assert!(
        stderr.contains("only supported by HPC schedulers"),
        "{stderr}"
    );

    // run --profile.
    let run_out = run(root, &["--profile", "k8s"], &[]);
    let stderr = String::from_utf8_lossy(&run_out.stderr);
    assert!(
        !run_out.status.success(),
        "run --profile must refuse placement on kubernetes"
    );
    assert!(
        stderr.contains("only supported by HPC schedulers"),
        "{stderr}"
    );
    assert!(!sched_dir(root).join("sbatch-calls.log").exists());

    // cluster submit (real and --dry-run) before creating its output dir.
    for out_dir in ["out_real", "out_dry"] {
        let mut args = vec![
            "cluster",
            "submit",
            "wf.oxoflow",
            "-b",
            "kubernetes",
            "-o",
            out_dir,
        ];
        if out_dir == "out_dry" {
            args.push("--dry-run");
        }
        let submit = oxo_flow(root, &args, &[]);
        let stderr = String::from_utf8_lossy(&submit.stderr);
        assert!(
            !submit.status.success(),
            "cluster submit must refuse placement on kubernetes"
        );
        assert!(
            stderr.contains("only supported by HPC schedulers"),
            "{stderr}"
        );
        assert!(
            !root.join(out_dir).exists(),
            "output dir must not be created"
        );
    }
}

#[test]
fn invalid_placement_values_rejected_on_run_dry_run_and_submit() {
    let cases: [(&str, &str, &str); 11] = [
        (
            "random strategy",
            "strategy = \"random\"",
            "unknown strategy 'random'",
        ),
        (
            "empty partitions",
            "partitions = []",
            "non-empty `partitions`",
        ),
        (
            "duplicate partitions",
            "partitions = [\"cpu\", \"cpu\"]",
            "duplicate partition",
        ),
        (
            "whitespace partition",
            "partitions = [\"cpu gpu\"]",
            "contains whitespace",
        ),
        (
            "comma partition",
            "partitions = [\"cpu,gpu\"]",
            "contains a comma",
        ),
        (
            "option-like partition",
            "partitions = [\"-cpu\"]",
            "starts with '-'",
        ),
        (
            "empty match",
            "partitions = [\"cpu\"]\nmatch = []",
            "`match` must not be empty",
        ),
        (
            "duplicate match",
            "partitions = [\"cpu\"]\nmatch = [\"cpus\", \"cpus\"]",
            "duplicate dimension",
        ),
        (
            "unknown match",
            "partitions = [\"cpu\"]\nmatch = [\"disk\"]",
            "unknown `match` dimension",
        ),
        (
            "mismatched probe",
            "partitions = [\"cpu\"]\nprobe = \"pbsnodes\"",
            "does not match backend 'slurm'",
        ),
        (
            "bad timeout",
            "partitions = [\"cpu\"]\nprobe_timeout = \"301s\"",
            "exceeds the 300s maximum",
        ),
    ];
    for (label, placement_body, expected) in cases {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        sched_dir(root);
        write_profile(
            root,
            "slurm",
            "[cluster]\nbackend = \"slurm\"\npartition = \"cpu\"\n",
        );
        let placement_table = if placement_body.starts_with("partitions") {
            placement_body.to_string()
        } else {
            format!("partitions = [\"cpu\", \"gpu\"]\n{placement_body}")
        };
        write_workflow(
            root,
            &format!(
                r#"
[workflow]
name = "invalid-placement"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"

[cluster]
backend = "slurm"
partition = "cpu"

[cluster.placement]
{placement_table}
"#
            ),
        );

        let dry = dry_run(root, &["--profile", "slurm", "--json"]);
        assert!(!dry.status.success(), "{label}: dry-run must refuse");
        let doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
        assert_eq!(doc["runnable"], serde_json::json!(false), "{label}: {doc}");
        let blocker = doc["blocked"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["code"] == "CLUSTER_PLACEMENT")
            .unwrap_or_else(|| panic!("{label}: no CLUSTER_PLACEMENT blocker: {doc}"));
        assert!(
            blocker["message"].as_str().unwrap().contains(expected),
            "{label}: {blocker}"
        );

        let run_out = run(root, &["--profile", "slurm"], &[]);
        let stderr = String::from_utf8_lossy(&run_out.stderr);
        assert!(!run_out.status.success(), "{label}: run must refuse");
        assert!(stderr.contains(expected), "{label}: {stderr}");
        assert!(
            !sched_dir(root).join("sbatch-calls.log").exists(),
            "{label}: nothing submitted"
        );

        let submit = oxo_flow(
            root,
            &[
                "cluster",
                "submit",
                "wf.oxoflow",
                "-b",
                "slurm",
                "-o",
                "out",
            ],
            &[],
        );
        let stderr = String::from_utf8_lossy(&submit.stderr);
        assert!(
            !submit.status.success(),
            "{label}: cluster submit must refuse"
        );
        assert!(stderr.contains(expected), "{label}: {stderr}");
        assert!(!root.join("out").exists(), "{label}: no output directory");
    }
}

#[test]
fn pbs_scheduler_fallback_rejected_across_cli_surfaces() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(
        root,
        "pbs",
        "[cluster]\nbackend = \"pbs\"\npartition = \"cpu\"\n",
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "pbs-scheduler-fallback"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"

[cluster]
backend = "pbs"
partition = "cpu"

[cluster.placement]
partitions = ["cpu", "gpu"]
fallback = "scheduler"
"#,
    );
    let dry = dry_run(root, &["--profile", "pbs", "--json"]);
    assert!(
        !dry.status.success(),
        "dry-run must reject PBS scheduler fallback"
    );
    let doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    let blocker = doc["blocked"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["code"] == "CLUSTER_PLACEMENT")
        .unwrap_or_else(|| panic!("no CLUSTER_PLACEMENT blocker: {doc}"));
    assert!(
        blocker["message"]
            .as_str()
            .unwrap()
            .contains("not supported on PBS"),
        "{blocker}"
    );

    let run_out = run(root, &["--profile", "pbs"], &[]);
    let stderr = String::from_utf8_lossy(&run_out.stderr);
    assert!(!run_out.status.success());
    assert!(stderr.contains("not supported on PBS"), "{stderr}");

    let submit = oxo_flow(
        root,
        &["cluster", "submit", "wf.oxoflow", "-b", "pbs", "-o", "out"],
        &[],
    );
    let stderr = String::from_utf8_lossy(&submit.stderr);
    assert!(!submit.status.success());
    assert!(stderr.contains("not supported on PBS"), "{stderr}");
    assert!(!root.join("out").exists());
}

#[test]
fn unknown_placement_key_rejected_with_suggestion_and_anonymous_bad_timeout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", "[cluster]\nbackend = \"slurm\"\n");
    write_workflow(
        root,
        r#"
[workflow]
name = "typo-placement"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"

[cluster]
backend = "slurm"

[cluster.placement]
partitions = ["cpu"]
partitionz = "wrong"
"#,
    );
    // Unknown keys are rejected at parse time (E017) on every surface,
    // before any profile merge, output directory, or scheduler call.
    for args in [
        vec![
            "cluster",
            "submit",
            "wf.oxoflow",
            "-b",
            "slurm",
            "-o",
            "out",
        ],
        vec!["run", "wf.oxoflow", "--profile", "slurm"],
        vec!["dry-run", "wf.oxoflow", "--profile", "slurm"],
    ] {
        let out = oxo_flow(root, &args, &[]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "{args:?} must reject unknown placement key"
        );
        assert!(stderr.contains("E017"), "{args:?}: {stderr}");
        assert!(
            stderr.contains("partitionz") && stderr.contains("partitions"),
            "{args:?}: {stderr}"
        );
    }
    assert!(!root.join("out").exists());
}

#[test]
fn profile_unknown_placement_key_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "cpu"

[cluster.placement]
partitions = ["cpu"]
bogus_key = true
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "profile-typo"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
"#,
    );
    let dry = dry_run(root, &["--profile", "slurm", "--json"]);
    assert!(!dry.status.success());
    let stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(stderr.contains("bogus_key"), "{stderr}");
}

#[test]
fn cluster_submit_rejects_valid_placement_as_static_scripts_cannot_apply_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_workflow(
        root,
        r#"
[workflow]
name = "static-submit"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"

[cluster]
backend = "slurm"

[cluster.placement]
partitions = ["cpu", "gpu"]
"#,
    );
    for extra in [&[][..], &["--dry-run"][..]] {
        let mut args = vec![
            "cluster",
            "submit",
            "wf.oxoflow",
            "-b",
            "slurm",
            "-o",
            "out",
        ];
        args.extend_from_slice(extra);
        let out = oxo_flow(root, &args, &[]);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success(),
            "cluster submit {extra:?} must fail closed"
        );
        assert!(
            stderr.contains("cannot be baked into the static scripts"),
            "{stderr}"
        );
        assert!(!root.join("out").exists());
        assert!(!root.join("logs").exists());
    }
}

#[test]
fn respect_rule_partition_narrowing_and_fallback_fail_on_run_profile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "rule-partition"

[[rules]]
name = "pinned_cpu"
output = ["pinned.txt"]
shell = "echo ok > pinned.txt"
[rules.resources]
threads = 1
memory = "1G"
partition = "cpu"
"#,
    );
    // cpu01 has 100G free; gpu01 has 200G free. Most-free would choose the
    // GPU node, but respect_rule_partition=true narrows the pool to cpu.
    write_scontrol_out(
        root,
        &format!(
            "{}{}",
            node_line("cpu01", "cpu", 8, 200_000, 100_000),
            node_line("gpu01", "gpu", 128, 300_000, 200_000),
        ),
    );
    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run failed:\n{stderr}");
    let status = placement_status(root, "pinned_cpu");
    assert_eq!(status["placement"]["partition"], "cpu", "{status}");
    assert_eq!(status["placement"]["node"], "cpu01", "{status}");

    // respect_rule_partition=false: placement supersedes the rule partition.
    let dir2 = tempfile::tempdir().unwrap();
    let root2 = dir2.path();
    sched_dir(root2);
    write_profile(
        root2,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "cpu"
poll_interval = "100ms"

[cluster.placement]
partitions = ["cpu", "gpu"]
strategy = "most-free"
respect_rule_partition = false
"#,
    );
    write_workflow(
        root2,
        r#"
[workflow]
name = "rule-partition-ignored"

[[rules]]
name = "pinned_cpu"
output = ["pinned.txt"]
shell = "echo ok > pinned.txt"
[rules.resources]
threads = 1
memory = "1G"
partition = "cpu"
"#,
    );
    write_scontrol_out(
        root2,
        &format!(
            "{}{}",
            node_line("cpu01", "cpu", 8, 200_000, 100_000),
            node_line("gpu01", "gpu", 128, 300_000, 200_000),
        ),
    );
    let out = run(root2, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "run failed:\n{stderr}");
    let status = placement_status(root2, "pinned_cpu");
    assert_eq!(status["placement"]["partition"], "gpu", "{status}");
    assert_eq!(status["placement"]["node"], "gpu01", "{status}");

    // A rule partition outside the pool with respect=true yields no
    // candidate; fallback=fail closes with an actionable error.
    let dir3 = tempfile::tempdir().unwrap();
    let root3 = dir3.path();
    sched_dir(root3);
    write_profile(
        root3,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "cpu"
poll_interval = "100ms"

[cluster.placement]
partitions = ["cpu", "gpu"]
strategy = "most-free"
fallback = "fail"
"#,
    );
    write_workflow(
        root3,
        r#"
[workflow]
name = "rule-partition-outside"

[[rules]]
name = "pinned_other"
output = ["other.txt"]
shell = "echo ok > other.txt"
[rules.resources]
threads = 1
memory = "1G"
partition = "other"
"#,
    );
    let out = run(root3, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "fallback=fail must fail closed");
    assert!(
        stderr.contains("rule partition 'other' is not in the placement pool"),
        "{stderr}"
    );
    assert!(!sched_dir(root3).join("sbatch-calls.log").exists());
}

// ── dry-run policy, eligible pool, and read-only resolve ────────────────

#[test]
fn dry_run_prints_policy_and_pool_without_probing_unless_resolve_flag() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "dry-placement"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 1
memory = "12G"
"#,
    );

    // Default dry-run: policy + eligible pool, NO probe.
    let dry = dry_run(root, &["--profile", "slurm", "--json"]);
    assert!(
        dry.status.success(),
        "dry-run failed:\n{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(
        doc["placement"]["policy"]["partitions"],
        serde_json::json!(["cpu", "gpu"]),
        "{doc}"
    );
    assert_eq!(doc["placement"]["policy"]["strategy"], "most-free", "{doc}");
    assert_eq!(
        doc["placement"]["policy"]["match"],
        serde_json::json!(["memory", "cpus", "gpu"]),
        "{doc}"
    );
    assert_eq!(doc["placement"]["policy"]["probe"], "scontrol", "{doc}");
    assert_eq!(doc["placement"]["policy"]["probe_timeout"], "5s", "{doc}");
    assert_eq!(
        doc["placement"]["policy"]["respect_rule_partition"], true,
        "{doc}"
    );
    assert_eq!(
        doc["placement"]["policy"]["fallback"], "profile-partition",
        "{doc}"
    );
    assert_eq!(
        doc["placement"]["eligible_pool"],
        serde_json::json!(["cpu", "gpu"]),
        "{doc}"
    );
    assert!(doc["placement"].get("resolved").is_none(), "{doc}");
    assert!(
        !sched_dir(root).join("scontrol-calls.log").exists(),
        "default dry-run must not probe the scheduler"
    );

    let human = dry_run(root, &["--profile", "slurm"]);
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(human.status.success(), "{stderr}");
    assert!(stderr.contains("Placement:"), "{stderr}");
    assert!(stderr.contains("strategy = most-free"), "{stderr}");
    assert!(
        stderr.contains("probe_timeout = 5s"),
        "human output must format probe_timeout without double suffix: {stderr}"
    );
    assert!(!stderr.contains("5ss"), "{stderr}");
    assert!(stderr.contains("eligible pool: cpu, gpu"), "{stderr}");
    assert!(
        !sched_dir(root).join("scontrol-calls.log").exists(),
        "human default dry-run must not probe either"
    );

    // Millisecond probe_timeout formats as `500ms` (not `500mss`).
    write_profile(
        root,
        "slurm_ms",
        r#"
[cluster]
backend = "slurm"
partition = "cpu"

[cluster.placement]
partitions = ["cpu", "gpu"]
probe_timeout = "500ms"
"#,
    );
    let ms = dry_run(root, &["--profile", "slurm_ms"]);
    let ms_stderr = String::from_utf8_lossy(&ms.stderr);
    assert!(ms.status.success(), "{ms_stderr}");
    assert!(
        ms_stderr.contains("probe_timeout = 500ms"),
        "millisecond timeout formatting: {ms_stderr}"
    );
    assert!(!ms_stderr.contains("mss"), "{ms_stderr}");
}

#[test]
fn dry_run_resolve_placement_probes_read_only_and_prints_would_be_choices() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "slurm", MOST_FREE_PROFILE);
    write_workflow(
        root,
        r#"
[workflow]
name = "resolve-placement"

[[rules]]
name = "small"
output = ["small.txt"]
shell = "echo ok > small.txt"
[rules.resources]
threads = 1
memory = "12G"

[[rules]]
name = "gpu_job"
output = ["gpu.txt"]
shell = "echo ok > gpu.txt"
[rules.resources]
threads = 1
memory = "12G"
gpu = 1
"#,
    );

    let resolved = dry_run(
        root,
        &["--profile", "slurm", "--resolve-placement", "--json"],
    );
    assert!(
        resolved.status.success(),
        "--resolve-placement failed:\n{}",
        String::from_utf8_lossy(&resolved.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&resolved.stdout).unwrap();
    let entries = doc["placement"]["resolved"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{doc}");
    for entry in entries {
        assert_eq!(entry["partition"], "gpu", "{entry}");
        assert_eq!(entry["node"], "gpu01", "{entry}");
        assert_eq!(entry["source"], "placement", "{entry}");
    }
    assert!(
        sched_dir(root).join("scontrol-calls.log").exists(),
        "--resolve-placement must probe"
    );
    assert!(
        !sched_dir(root).join("sbatch-calls.log").exists()
            && !sched_dir(root).join("jobs").exists(),
        "--resolve-placement must never submit"
    );

    let human = dry_run(root, &["--profile", "slurm", "--resolve-placement"]);
    let stderr = String::from_utf8_lossy(&human.stderr);
    assert!(human.status.success(), "{stderr}");
    assert!(
        stderr.contains("resolved (read-only probe, nothing submitted)"),
        "{stderr}"
    );
    assert!(
        stderr.contains("rule 'small' -> partition 'gpu', node 'gpu01' (source: placement)"),
        "{stderr}"
    );
}

#[test]
fn resolve_placement_approximates_array_chunk_size_and_reservations() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    std::fs::create_dir_all(root.join("data")).unwrap();
    for s in ["S1", "S2", "S3", "S4"] {
        std::fs::write(root.join(format!("data/{s}.txt")), format!("{s}\n")).unwrap();
    }
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "work"
max_submitted = 4
max_array_size = 2

[cluster.placement]
partitions = ["work"]
strategy = "first-fit"
fallback = "fail"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "resolve-array"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2", "S3", "S4"]

[[rules]]
name = "step"
input = ["data/{sample}.txt"]
output = ["out/{sample}.txt"]
shell = "mkdir -p out && cp data/{sample}.txt out/{sample}.txt"
[rules.resources]
threads = 4
memory = "1G"
"#,
    );
    // 6-CPU nodes: per-element 4 CPU fits, but the approximated static
    // 2-element chunk reserves 8 and exhausts n1 for the next chunk. Ignoring
    // chunk size (elements=1) would place S1/S2 on n1 and fail S3/S4 with
    // fallback=fail. This preview does not simulate per-round quota, runtime
    // gates, or settle timing; the real run may split chunks differently.
    write_scontrol_out(
        root,
        &format!(
            "{}{}",
            node_line("n1", "work", 6, 100_000, 100_000),
            node_line("n2", "work", 6, 100_000, 100_000),
        ),
    );
    let resolved = dry_run(
        root,
        &["--profile", "slurm", "--resolve-placement", "--json"],
    );
    assert!(
        resolved.status.success(),
        "--resolve-placement failed:\n{}",
        String::from_utf8_lossy(&resolved.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&resolved.stdout).unwrap();
    let entries = doc["placement"]["resolved"].as_array().unwrap();
    assert_eq!(entries.len(), 4, "{doc}");
    let nodes: Vec<&str> = entries
        .iter()
        .map(|entry| {
            assert_eq!(entry["source"], "placement", "{entry}");
            entry["node"].as_str().unwrap_or_default()
        })
        .collect();
    assert_eq!(nodes[0], nodes[1], "chunk 1 shares one node: {nodes:?}");
    assert_eq!(nodes[2], nodes[3], "chunk 2 shares one node: {nodes:?}");
    assert_ne!(
        nodes[0], nodes[2],
        "chunk 1's 2-element reservation must move chunk 2 off n1: {nodes:?}"
    );
    let probes = std::fs::read_to_string(sched_dir(root).join("scontrol-calls.log")).unwrap();
    assert_eq!(probes.lines().count(), 1, "resolve probes once: {probes}");
}

#[test]
fn resolve_placement_preview_caps_static_batch_at_max_submitted_for_mixed_rules() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    std::fs::create_dir_all(root.join("data")).unwrap();
    for s in ["S1", "S2", "S3", "S4"] {
        std::fs::write(root.join(format!("data/{s}.txt")), format!("{s}\n")).unwrap();
    }
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "work"
max_submitted = 2
max_array_size = 10

[cluster.placement]
partitions = ["work"]
strategy = "first-fit"
fallback = "fail"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "resolve-preview-mixed"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2", "S3", "S4"]

[[rules]]
name = "step"
input = ["data/{sample}.txt"]
output = ["out/{sample}.txt"]
shell = "mkdir -p out && cp data/{sample}.txt out/{sample}.txt"
[rules.resources]
threads = 3
memory = "1G"

[[rules]]
name = "extra"
output = ["extra.txt"]
shell = "echo ok > extra.txt"
[rules.resources]
threads = 2
memory = "1G"
"#,
    );
    // 8-CPU nodes. The static preview caps the 4-element array signature
    // batch at min(max_array_size=10, max_submitted=2) = 2 elements/chunk:
    // each 2×3-CPU chunk reserves 6 CPUs, so the two chunks use n1 then n2.
    // Ignoring max_submitted would group all 4 elements into one chunk on
    // n1 and put all four on n1. The independent non-array rule is previewed
    // separately and competes for the same throwaway reservations.
    write_scontrol_out(
        root,
        &format!(
            "{}{}",
            node_line("n1", "work", 8, 100_000, 100_000),
            node_line("n2", "work", 8, 100_000, 100_000),
        ),
    );
    let resolved = dry_run(
        root,
        &["--profile", "slurm", "--resolve-placement", "--json"],
    );
    assert!(
        resolved.status.success(),
        "--resolve-placement failed:\n{}",
        String::from_utf8_lossy(&resolved.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&resolved.stdout).unwrap();
    let entries = doc["placement"]["resolved"].as_array().unwrap();
    assert_eq!(entries.len(), 5, "{doc}");
    let mut array_nodes: Vec<&str> = Vec::new();
    let mut extra_node: Option<&str> = None;
    for entry in entries {
        assert_eq!(entry["source"], "placement", "{entry}");
        let rule = entry["rule"].as_str().unwrap_or_default();
        let node = entry["node"].as_str().unwrap_or_default();
        if rule.contains("step") {
            array_nodes.push(node);
        } else if rule == "extra" {
            extra_node = Some(node);
        }
    }
    assert_eq!(array_nodes.len(), 4, "{doc}");
    assert_eq!(
        array_nodes.iter().filter(|n| **n == "n1").count(),
        2,
        "one static 2-element chunk on n1: {array_nodes:?}"
    );
    assert_eq!(
        array_nodes.iter().filter(|n| **n == "n2").count(),
        2,
        "second static chunk on n2: {array_nodes:?}"
    );
    assert_eq!(extra_node, Some("n1"), "mixed non-array rule: {doc}");
}

#[test]
fn resolve_placement_flag_requires_cluster_profile_and_policy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    write_profile(root, "local", "[config]\nreference = \"x\"\n");
    write_profile(
        root,
        "slurm_no_placement",
        "[cluster]\nbackend = \"slurm\"\npartition = \"cpu\"\n",
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "resolve-errors"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
"#,
    );
    let no_profile = dry_run(root, &["--resolve-placement"]);
    let stderr = String::from_utf8_lossy(&no_profile.stderr);
    assert!(!no_profile.status.success());
    assert!(
        stderr.contains("requires a cluster-routed `--profile`"),
        "{stderr}"
    );

    let local_profile = dry_run(root, &["--profile", "local", "--resolve-placement"]);
    let stderr = String::from_utf8_lossy(&local_profile.stderr);
    assert!(!local_profile.status.success());
    assert!(
        stderr.contains("requires a cluster-routed `--profile`"),
        "{stderr}"
    );

    let no_policy = dry_run(
        root,
        &["--profile", "slurm_no_placement", "--resolve-placement"],
    );
    let stderr = String::from_utf8_lossy(&no_policy.stderr);
    assert!(!no_policy.status.success());
    assert!(stderr.contains("requires [cluster.placement]"), "{stderr}");
}

#[test]
fn profile_merge_carries_placement_into_run_and_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    sched_dir(root);
    // Placement lives only in the profile; workflow only has [cluster].
    write_profile(
        root,
        "slurm",
        r#"
[cluster]
backend = "slurm"
partition = "cpu"
max_submitted = 2
poll_interval = "100ms"

[cluster.placement]
partitions = ["cpu", "gpu"]
strategy = "most-free"
"#,
    );
    write_workflow(
        root,
        r#"
[workflow]
name = "profile-placement"

[[rules]]
name = "step"
output = ["step.txt"]
shell = "echo ok > step.txt"
[rules.resources]
threads = 1
memory = "12G"

[cluster]
backend = "slurm"
partition = "cpu"
"#,
    );
    let dry = dry_run(root, &["--profile", "slurm", "--json"]);
    assert!(dry.status.success());
    let doc: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(doc["placement"]["policy"]["strategy"], "most-free", "{doc}");

    let out = run(root, &["--profile", "slurm"], &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "merged placement run failed:\n{stderr}"
    );
    let status = placement_status(root, "step");
    assert_eq!(status["placement"]["node"], "gpu01", "{status}");
}
