#[test]
fn status_json_round_trips_control_bytes() {
    // #536: Rust's {finding} Debug escapes control bytes as \u{1}
    // (invalid JSON); serde_json emits \u0001, so the resume/status
    // readers and downstream tooling can always parse the file.
    let dir = tempfile::tempdir().unwrap();
    let job_dir = dir.path().join("job");
    let hostile = "echo \u{1} hostile \u{7}; rm -rf ~";
    write_status(&job_dir, "id\u{2}x", hostile, "completed").unwrap();
    let raw = std::fs::read_to_string(job_dir.join("status.json")).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&raw).unwrap_or_else(|e| panic!("status.json must parse: {e}\n{raw}"));
    assert_eq!(parsed["command"], hostile);
    assert_eq!(parsed["job_id"], "id\u{2}x");
}

use super::*;
use crate::backend::BackendJobStatus;
use crate::backend::ScheduledPlan;
use crate::backend::cluster::ClusterExecutor;
use crate::cluster::{ClusterBackend, ClusterJobConfig};
use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;
use crate::environment::EnvironmentResolver;
use crate::executor::JobStatus;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fixtures_dir() -> PathBuf {
    // <repo>/crates/oxo-flow-core → <repo>/tests/fixtures/mock-scheduler
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("tests/fixtures/mock-scheduler")
}

struct Fixture {
    _state: tempfile::TempDir,
    workdir: tempfile::TempDir,
    run_dir: tempfile::TempDir,
}

fn setup() -> Fixture {
    Fixture {
        _state: tempfile::tempdir().unwrap(),
        workdir: tempfile::tempdir().unwrap(),
        run_dir: tempfile::tempdir().unwrap(),
    }
}

fn cluster_config() -> ClusterJobConfig {
    ClusterJobConfig {
        backend: ClusterBackend::Slurm,
        queue: None,
        account: None,
        walltime: None,
        extra_args: vec![],
        name_scope: None,
        volume: None,
    }
}

/// A plan with declared priorities and no dependencies (all ready).
fn priority_plan(workdir: &Path, rules: &[(&str, i32)]) -> ScheduledPlan {
    let mut toml = String::from("[workflow]\nname = \"prio\"\n");
    for (name, priority) in rules {
        toml.push_str(&format!(
            "[[rules]]\nname = \"{name}\"\npriority = {priority}\n\
                 shell = \"true\"\noutput = [\"{name}.txt\"]\n"
        ));
    }
    let config: WorkflowConfig = toml::from_str(&toml).unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let resolver = EnvironmentResolver::with_cache_dir(&workdir.join(".oxo-flow/env-cache"));
    ScheduledPlan::build(&config, &dag, workdir, &resolver, &HashMap::new()).unwrap()
}

#[test]
fn aged_ready_order_sorts_by_declared_priority_then_name() {
    let workdir = setup().workdir;
    let plan = priority_plan(
        workdir.path(),
        &[("high", 20), ("low", 10), ("mid_a", 15), ("mid_b", 15)],
    );
    let waited = HashMap::new();
    let ready = plan.order.clone();
    let ordered = BackendDriver::aged_ready_order(ready, &plan, &waited);
    assert_eq!(ordered, vec!["high", "mid_a", "mid_b", "low"]);
}

#[test]
fn aged_ready_order_aged_rule_overtakes_higher_declared_priority() {
    // The cluster counterpart of the local aging guarantee (issue #134):
    // a producer passed over at the cap must eventually outrank fresh
    // high-priority rules — priority alone must never starve it forever.
    let workdir = setup().workdir;
    let plan = priority_plan(workdir.path(), &[("merge", 20), ("dump", 10)]);
    let waited = [("dump".to_string(), 15)].into_iter().collect();
    let ordered = BackendDriver::aged_ready_order(plan.order.clone(), &plan, &waited);
    assert_eq!(ordered, vec!["dump", "merge"]);
}

#[test]
fn aged_ready_order_treats_missing_priority_and_waits_as_zero() {
    let workdir = setup().workdir;
    let plan = priority_plan(workdir.path(), &[("z", 0), ("a", 0)]);
    let waited = HashMap::new();
    let ordered = BackendDriver::aged_ready_order(plan.order.clone(), &plan, &waited);
    assert_eq!(ordered, vec!["a", "z"]);
}

/// A two-sample diamond (`a → (b ∥ c) → d`) built through the real
/// expansion path, so `ScheduledPlan::build` records the fan-out keys
/// the driver uses for tie-breaking (issue #1089). `boosted` gives one
/// template `priority = 7`.
fn diamond_plan(workdir: &Path, dispatch_order: &str, boosted: Option<&str>) -> ScheduledPlan {
    let priority = |name: &str| {
        if boosted == Some(name) {
            "\npriority = 7"
        } else {
            ""
        }
    };
    let toml = format!(
        r#"
[workflow]
name = "diamond"
[engine]
dispatch_order = "{dispatch_order}"
[[sample_groups]]
name = "batch"
samples = ["S1", "S2"]
[[rules]]
name = "a"{pa}
shell = "touch out/{{sample}}/a.txt"
output = ["out/{{sample}}/a.txt"]
[[rules]]
name = "b"{pb}
input = ["out/{{sample}}/a.txt"]
shell = "touch out/{{sample}}/b.txt"
output = ["out/{{sample}}/b.txt"]
[[rules]]
name = "c"{pc}
input = ["out/{{sample}}/a.txt"]
shell = "touch out/{{sample}}/c.txt"
output = ["out/{{sample}}/c.txt"]
[[rules]]
name = "d"{pd}
input = ["out/{{sample}}/b.txt", "out/{{sample}}/c.txt"]
shell = "touch out/{{sample}}/d.txt"
output = ["out/{{sample}}/d.txt"]
"#,
        pa = priority("a"),
        pb = priority("b"),
        pc = priority("c"),
        pd = priority("d"),
    );
    let wf = workdir.join(format!("diamond_{dispatch_order}.oxoflow"));
    std::fs::write(&wf, toml).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    ScheduledPlan::build(
        &config,
        &dag,
        workdir,
        &EnvironmentResolver::new(),
        &HashMap::new(),
    )
    .unwrap()
}

#[test]
fn aged_ready_order_rule_mode_keeps_name_tie_break() {
    // Regression baseline (issue #1089): the default mode still sorts
    // equal-priority instances by name — every `a` instance first, then
    // `b`, and so on.
    let workdir = setup().workdir;
    let plan = diamond_plan(workdir.path(), "rule", None);
    let ordered = BackendDriver::aged_ready_order(plan.order.clone(), &plan, &HashMap::new());
    assert_eq!(
        ordered,
        vec![
            "a_batch_S1",
            "a_batch_S2",
            "b_batch_S1",
            "b_batch_S2",
            "c_batch_S1",
            "c_batch_S2",
            "d_batch_S1",
            "d_batch_S2",
        ]
    );
}

#[test]
fn aged_ready_order_sample_mode_groups_by_sample_then_declaration() {
    // Issue #1089: equal effective priority, ordering by the instance's
    // sample binding and then by `[[rules]]` declaration order — not by
    // name. All of sample 1's stages precede sample 2's.
    let workdir = setup().workdir;
    let plan = diamond_plan(workdir.path(), "sample", None);
    let ordered = BackendDriver::aged_ready_order(plan.order.clone(), &plan, &HashMap::new());
    assert_eq!(
        ordered,
        vec![
            "a_batch_S1",
            "b_batch_S1",
            "c_batch_S1",
            "d_batch_S1",
            "a_batch_S2",
            "b_batch_S2",
            "c_batch_S2",
            "d_batch_S2",
        ]
    );
}

#[test]
fn aged_ready_order_sample_mode_keeps_priority_primary() {
    // Issue #1089: priority still outranks the sample key. `c` holds
    // priority 7, so both `c` instances sort before every other stage;
    // the sample key only breaks the tie between c_S1 and c_S2.
    let workdir = setup().workdir;
    let plan = diamond_plan(workdir.path(), "sample", Some("c"));
    let ordered = BackendDriver::aged_ready_order(plan.order.clone(), &plan, &HashMap::new());
    assert_eq!(
        ordered,
        vec![
            "c_batch_S1",
            "c_batch_S2",
            "a_batch_S1",
            "b_batch_S1",
            "d_batch_S1",
            "a_batch_S2",
            "b_batch_S2",
            "d_batch_S2",
        ]
    );
}

/// Build a plan for a chain workflow: rule N+1 consumes rule N's output
/// (declared input → real DAG edges).
fn chain_plan(workdir: &Path, rules: &[(&str, &str, &str)]) -> ScheduledPlan {
    let mut toml = String::from("[workflow]\nname = \"chain\"\n");
    let mut prev_output: Option<&str> = None;
    for (name, shell, output) in rules {
        match prev_output {
            Some(prev) => {
                toml.push_str(&format!(
                        "[[rules]]\nname = \"{name}\"\ninput = [\"{prev}\"]\nshell = \"{shell}\"\noutput = [\"{output}\"]\n"
                    ));
            }
            None => {
                toml.push_str(&format!(
                    "[[rules]]\nname = \"{name}\"\nshell = \"{shell}\"\noutput = [\"{output}\"]\n"
                ));
            }
        }
        prev_output = Some(output);
    }
    let wf = workdir.join("wf.oxoflow");
    std::fs::write(&wf, toml).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    ScheduledPlan::build(
        &config,
        &dag,
        workdir,
        &EnvironmentResolver::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap()
}

fn driver(fx: &Fixture) -> (BackendDriver, Arc<ClusterExecutor>) {
    driver_with(fx, false)
}

fn driver_with(fx: &Fixture, keep_going: bool) -> (BackendDriver, Arc<ClusterExecutor>) {
    let state = fx._state.path();
    let executor = Arc::new(
        ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(fixtures_dir())
            .with_env("MOCK_SCHEDULER_DIR", &state.to_string_lossy()),
    );
    let d = BackendDriver::new(
        executor.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(50),
            poll_timeout: Some(std::time::Duration::from_secs(30)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going,
        },
    );
    (d, executor)
}

fn events(fx: &Fixture) -> Vec<serde_json::Value> {
    let path = fx.run_dir.path().join("events.jsonl");
    let content = std::fs::read_to_string(path).unwrap();
    content
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn driver_executes_chain_and_records_success() {
    let fx = setup();
    let (d, _) = driver(&fx);
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[
            ("a", "echo a > a.txt", "a.txt"),
            ("b", "cat a.txt && echo b > b.txt", "b.txt"),
        ],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let records = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 2);
    assert!(
        records.iter().all(|r| r.status == JobStatus::Success),
        "unexpected records: {:?}",
        records
            .iter()
            .map(|r| (r.rule.clone(), r.status, r.stderr.clone()))
            .collect::<Vec<_>>()
    );
    assert!(fx.workdir.path().join("a.txt").exists());
    assert!(fx.workdir.path().join("b.txt").exists());
    let ev = events(&fx);
    assert_eq!(ev.iter().filter(|e| e["t"] == "SUBMITTED").count(), 2);
    assert_eq!(ev.iter().filter(|e| e["t"] == "COMPLETED").count(), 2);
}

#[test]
fn driver_settle_hook_observes_each_terminal_record() {
    // Issue #1083: the cluster path folds completions into the
    // checkpoint AS JOBS SETTLE. Without this hook a driver crash loses
    // every verdict since start, and the restart has no trustworthy
    // completion record — the output-existence heuristic then decides.
    let fx = setup();
    let (d, _) = driver(&fx);
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[
            ("a", "echo a > a.txt", "a.txt"),
            ("b", "cat a.txt && echo b > b.txt", "b.txt"),
        ],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_hook = seen.clone();
    let on_settle = move |record: JobRecord| -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<()>> + Send>,
    > {
        let seen = seen_hook.clone();
        Box::pin(async move {
            seen.lock()
                .unwrap()
                .push((record.rule.clone(), record.status));
            Ok(())
        })
    };
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let records = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: Some(Box::new(on_settle)),
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 2);
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.len(),
        2,
        "every settled job must reach the fold hook: {seen:?}"
    );
    assert!(seen.iter().all(|(_, status)| *status == JobStatus::Success));
    let mut seen_rules: Vec<&str> = seen.iter().map(|(rule, _)| rule.as_str()).collect();
    seen_rules.sort_unstable();
    assert_eq!(seen_rules, ["a", "b"]);
}

#[test]
fn settle_hook_fires_for_checkpoint_hook_failure_record() {
    // Issue #1083 F2: the re-entry-manifest failure path
    // (`return_record_failure`) pushes a Failed record that never
    // reaches the normal settle site — it must still pass the settle
    // hook, or the caller's checkpoint fold misses it and a crash
    // right after loses the verdict.
    let fx = setup();
    let workdir = fx.workdir.path();
    let wf = workdir.join("wf.oxoflow");
    std::fs::write(
        &wf,
        concat!(
            "[workflow]\nname = \"cp\"\n",
            "[[rules]]\nname = \"ck\"\nshell = \"echo hi > out.txt\"\n",
            "output = [\"out.txt\"]\ncheckpoint = true\n",
            "checkpoint_manifest = \"manifest.toml\"\n"
        ),
    )
    .unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let mut plan = ScheduledPlan::build(
        &config,
        &dag,
        workdir,
        &EnvironmentResolver::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap();
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let settled: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(vec![]));
    let hook_settled = settled.clone();
    let on_settle = move |record: JobRecord| {
        let settled = hook_settled.clone();
        Box::pin(async move {
            settled.lock().unwrap().push(record.rule);
            Ok(())
        }) as std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
    };
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: Some(Box::new(|_rule: &str| {
                    Err(OxoFlowError::Config {
                        message: "manifest missing".into(),
                    })
                })),
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: Some(Box::new(on_settle)),
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].rule, "ck");
    assert_eq!(records[0].status, JobStatus::Failed);
    assert!(
        records[0]
            .skip_reason
            .as_deref()
            .unwrap_or_default()
            .starts_with("re-entry manifest:")
    );
    let settled = settled.lock().unwrap();
    assert_eq!(
        settled.as_slice(),
        &["ck".to_string()],
        "the re-entry failure record must pass the settle hook: {settled:?}"
    );
}

#[test]
fn settle_hook_does_not_fire_for_signal_interrupted_records() {
    // Interrupted records bypass the settle site (they are assembled in
    // the cancel branch and returned via Err(Cancelled)); the caller
    // keeps folding them through the Cancelled arm. Pin that contract:
    // the hook must capture nothing on this path.
    let fx = setup();
    let mut plan = chain_plan(fx.workdir.path(), &[("only", "echo ok", "out.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Running));
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None::<CancelSignal>);
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: Some(cancel_rx),
            keep_going: false,
        },
    );
    let settled: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(vec![]));
    let hook_settled = settled.clone();
    let on_settle = move |record: JobRecord| {
        let settled = hook_settled.clone();
        Box::pin(async move {
            settled.lock().unwrap().push(record.rule);
            Ok(())
        }) as std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
    };
    cancel_tx
        .send(Some(CancelSignal {
            signal_name: "SIGINT",
            signum: 2,
        }))
        .unwrap();
    let result = tokio::runtime::Runtime::new().unwrap().block_on(d.run(
        &mut plan,
        &to_run,
        DriverOptions {
            run_dir: fx.run_dir.path(),
            on_checkpoint: None,
            merge: None,
            output_pattern: None,
            sensitive_values: &[],
            on_submit: None,
            on_settle: Some(Box::new(on_settle)),
            cost_gate: None,
            when_gate: None,
        },
    ));
    match result {
        Err(OxoFlowError::Cancelled { records, .. }) => {
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].status, JobStatus::Failed);
            assert_eq!(records[0].signal, Some(2));
        }
        other => panic!("expected Cancelled error, got: {other:?}"),
    }
    let settled = settled.lock().unwrap();
    assert!(
        settled.is_empty(),
        "interrupted records must not pass the settle hook: {settled:?}"
    );
    assert_eq!(backend.state().lock().unwrap().cancelled, vec!["job-1"]);
}

/// `--keep-going` gates ONLY the required-failure decision (issue
/// #1093 F2b): an interrupt still cancels every in-flight job and ends
/// the run with `Cancelled`, exactly as without the flag.
#[test]
fn keep_going_does_not_weaken_interrupt_cancellation() {
    let fx = setup();
    let mut plan = chain_plan(fx.workdir.path(), &[("only", "echo ok", "out.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Running));
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None::<CancelSignal>);
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: Some(cancel_rx),
            keep_going: true,
        },
    );
    cancel_tx
        .send(Some(CancelSignal {
            signal_name: "SIGINT",
            signum: 2,
        }))
        .unwrap();
    let result = tokio::runtime::Runtime::new().unwrap().block_on(d.run(
        &mut plan,
        &to_run,
        DriverOptions {
            run_dir: fx.run_dir.path(),
            on_checkpoint: None,
            merge: None,
            output_pattern: None,
            sensitive_values: &[],
            on_submit: None,
            on_settle: None,
            cost_gate: None,
            when_gate: None,
        },
    ));
    match result {
        Err(OxoFlowError::Cancelled { records, .. }) => {
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].status, JobStatus::Failed);
            assert_eq!(records[0].signal, Some(2));
        }
        other => panic!("expected Cancelled error under --keep-going, got: {other:?}"),
    }
    assert_eq!(backend.state().lock().unwrap().cancelled, vec!["job-1"]);
}

#[test]
fn driver_propagates_failure_and_skips_dependents() {
    let fx = setup();
    let (d, _) = driver(&fx);
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[
            ("a", "echo a > a.txt", "a.txt"),
            ("b", "exit 3", "b.txt"),
            ("c", "echo c > c.txt", "c.txt"),
        ],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let records = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    let by_rule: std::collections::HashMap<&str, &crate::executor::JobRecord> =
        records.iter().map(|r| (r.rule.as_str(), r)).collect();
    assert_eq!(by_rule["a"].status, JobStatus::Success);
    assert_eq!(by_rule["b"].status, JobStatus::Failed);
    assert_eq!(by_rule["c"].status, JobStatus::Skipped);
    assert!(
        by_rule["c"]
            .skip_reason
            .as_deref()
            .unwrap()
            .contains("blocked by failed upstream")
    );
}

/// Regression (live audit finding): a rule blocked by a failed upstream
/// must itself block ITS dependents. The dependency gate used to treat
/// any Skipped as satisfied, so a two-levels-down rule (gather after a
/// failed prep → skipped stats) was submitted, ran against stale
/// inputs, and was recorded COMPLETED — a silent wrong scientific
/// result written into the checkpoint.
#[test]
fn driver_blocks_transitive_dependents_of_failed_rules() {
    let fx = setup();
    let (d, _) = driver(&fx);
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[
            ("prep", "exit 1", "prep.txt"),
            ("stats", "echo s > stats.txt", "stats.txt"),
            ("gather", "echo g > gather.txt", "gather.txt"),
        ],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let records = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    let by_rule: std::collections::HashMap<&str, &crate::executor::JobRecord> =
        records.iter().map(|r| (r.rule.as_str(), r)).collect();
    assert_eq!(by_rule["prep"].status, JobStatus::Failed);
    assert_eq!(by_rule["stats"].status, JobStatus::Skipped);
    assert_eq!(
        by_rule["gather"].status,
        JobStatus::Skipped,
        "gather must be blocked transitively — never submitted"
    );
    let ev = events(&fx);
    let submitted: Vec<&str> = ev
        .iter()
        .filter(|e| e["t"] == "SUBMITTED")
        .filter_map(|e| e["rule"].as_str())
        .collect();
    assert!(
        !submitted.contains(&"gather") && !submitted.contains(&"stats"),
        "blocked rules must never be submitted, got: {submitted:?}"
    );
}

/// Run two independent rules through the mock scheduler: `bad` fails
/// immediately while `slow` is still in flight. `slow` polls the
/// RELEASE marker, so the settle hook — not a timer — decides when it
/// finishes (only in the keep-going variant); the bound just stops an
/// orphaned mock job from looping after the test. Returns each settled
/// record plus whether `slow` produced its output.
fn required_failure_with_inflight_sibling(keep_going: bool) -> (Vec<JobRecord>, bool) {
    let fx = setup();
    let (d, _) = driver_with(&fx, keep_going);
    let release = fx.workdir.path().join("RELEASE");
    let slow_out = fx.workdir.path().join("slow.txt");
    let mut plan = priority_plan(fx.workdir.path(), &[("bad", 0), ("slow", 0)]);
    for (name, sr) in plan.rules.iter_mut() {
        sr.shell_cmd = if name == "bad" {
            "exit 1".to_string()
        } else {
            format!(
                "for _ in $(seq 1 600); do if [ -f '{release}' ]; then break; fi; \
                     sleep 0.05; done; echo done > '{slow_out}'",
                release = release.display(),
                slow_out = slow_out.display(),
            )
        };
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let on_settle: SettleHook<'_> = {
        let release = release.clone();
        Box::new(move |record: JobRecord| {
            let release = release.clone();
            Box::pin(async move {
                // Release the sibling the moment the required failure
                // settles — only under keep-going; on the default path
                // the sibling has already been cancelled by then.
                if keep_going && record.rule == "bad" && record.status == JobStatus::Failed {
                    std::fs::write(&release, b"").map_err(|e| OxoFlowError::Config {
                        message: format!("cannot create {}: {e}", release.display()),
                    })?;
                }
                Ok(())
            })
        })
    };
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: Some(on_settle),
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    // Let a surviving mock job leave its loop before the tempdir goes.
    std::fs::write(&release, b"").unwrap();
    let produced = slow_out.exists();
    (records, produced)
}

/// Issue #1093 F2b: `--keep-going` gates ONLY the required-failure
/// cancel decision. The failure is still recorded and the caller still
/// fails the run, but independent jobs already in flight finish.
#[test]
fn keep_going_does_not_cancel_inflight_independents() {
    let (records, slow_produced) = required_failure_with_inflight_sibling(true);
    assert!(
        slow_produced,
        "the in-flight independent must run to completion under --keep-going"
    );
    let status: HashMap<&str, JobStatus> = records
        .iter()
        .map(|r| (r.rule.as_str(), r.status))
        .collect();
    assert_eq!(status["bad"], JobStatus::Failed);
    assert_eq!(status["slow"], JobStatus::Success);
    assert!(
        !records.iter().any(|r| r.status == JobStatus::Cancelled),
        "nothing may be cancelled under --keep-going: {records:?}"
    );
}

/// The historical default is byte-for-byte unchanged: a required
/// rule's failure cancels every in-flight sibling before the run exits.
#[test]
fn required_failure_cancels_inflight_siblings_without_keep_going() {
    let (records, slow_produced) = required_failure_with_inflight_sibling(false);
    assert!(
        !slow_produced,
        "the in-flight independent must be cancelled without --keep-going"
    );
    let status: HashMap<&str, JobStatus> = records
        .iter()
        .map(|r| (r.rule.as_str(), r.status))
        .collect();
    assert_eq!(status["bad"], JobStatus::Failed);
    assert_eq!(status["slow"], JobStatus::Cancelled);
}

/// Issue #1634: with fail-fast (no `-k`), a required failure must suppress
/// the NEXT submission wave. `a` fails with scheduler exit code 7, `b`
/// depends on `a`, and independent `c` is queued behind `max_submitted = 1`.
/// Before the fix, round 2 dispatched `c` anyway.
#[test]
fn required_failure_halts_queued_independent_dispatch_without_keep_going() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("a", 30), ("b", 0), ("c", 0)]);
    plan.rules.get_mut("b").unwrap().dependencies = vec!["a".to_string()];
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Completed)
            .with_verdict("job-1", BackendJobStatus::Failed)
            .with_accounting(
                "job-1",
                TerminalRecord {
                    status: BackendJobStatus::Failed,
                    exit_code: Some(7),
                    ..TerminalRecord::default()
                },
            ),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 1,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    // The original required failure and its exit code are preserved.
    let OxoFlowError::RequiredFailureHalt {
        rule,
        message,
        records,
    } = &err
    else {
        panic!("expected OxoFlowError::RequiredFailureHalt naming the failed rule, got: {err}");
    };
    assert_eq!(rule, "a");
    assert!(
        message.contains("exit code 7"),
        "the original scheduler exit code must survive: {message}"
    );
    assert!(
        message.contains('c'),
        "the undispatched independent rule must be named: {message}"
    );
    assert!(
        !message.contains("cancelled"),
        "nothing was in flight, so no cancellation may be claimed: {message}"
    );
    assert!(
        message.contains("not run"),
        "the message must name withheld rules without overclaiming: {message}"
    );
    assert!(
        records
            .iter()
            .any(|r| r.rule == "a" && r.status == JobStatus::Failed),
        "the failed record must ride the halt error: {records:?}"
    );
    assert!(!err.to_string().contains("driver stall"), "{err}");
    let state = backend.state();
    let st = state.lock().unwrap();
    assert_eq!(
        st.submit_count, 1,
        "independent `c` must not be dispatched after the required failure"
    );
    assert!(
        st.cancelled.is_empty(),
        "nothing was in flight at failure time: {:?}",
        st.cancelled
    );
    drop(st);
    let ev = events(&fx);
    assert!(
        ev.iter().any(|e| e["t"] == "FAILED" && e["rule"] == "a"),
        "{ev:?}"
    );
    assert!(
        ev.iter().any(|e| e["t"] == "SKIPPED" && e["rule"] == "b"),
        "the dependent must be recorded blocked: {ev:?}"
    );
    assert!(
        !ev.iter().any(|e| e["rule"] == "c"),
        "`c` must never be submitted or announced: {ev:?}"
    );
    let status = std::fs::read_to_string(fx.run_dir.path().join("jobs/a/status.json")).unwrap();
    assert!(status.contains(r#""state":"FAILED""#), "{status}");
    assert!(status.contains(r#""exit_code":7"#), "{status}");
}

/// Issue #1634 in-flight path: a required failure cancels the running
/// sibling and suppresses the queued independent rule beyond the cap. The
/// run ends with the original failed rule and its exit code.
#[test]
fn required_failure_cancels_inflight_and_halts_queued_independent() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("a", 30), ("slow", 20), ("c", 0)]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Pending)
            .with_verdict("job-1", BackendJobStatus::Failed)
            .with_verdict("job-2", BackendJobStatus::Running)
            .with_accounting(
                "job-1",
                TerminalRecord {
                    status: BackendJobStatus::Failed,
                    exit_code: Some(7),
                    ..TerminalRecord::default()
                },
            )
            .cancel_settles_jobs(),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let OxoFlowError::RequiredFailureHalt { rule, message, .. } = &err else {
        panic!("expected OxoFlowError::RequiredFailureHalt naming the failed rule, got: {err}");
    };
    assert_eq!(rule, "a");
    assert!(message.contains("exit code 7"), "{message}");
    assert!(
        message.contains("cancelled 1 in-flight job(s)"),
        "the cancelled sibling must be reported as cancelled: {message}"
    );
    assert!(
        message.contains("not run"),
        "the withheld independent rule must stay distinct from the cancellation: {message}"
    );
    let state = backend.state();
    let st = state.lock().unwrap();
    assert_eq!(st.submit_count, 2, "only `a` and `slow` were submitted");
    assert_eq!(
        st.cancelled,
        vec!["job-2".to_string()],
        "the in-flight sibling is cancelled and `c` is never submitted"
    );
    drop(st);
    let ev = events(&fx);
    assert!(
        ev.iter()
            .any(|e| e["t"] == "CANCELLED" && e["rule"] == "slow"),
        "{ev:?}"
    );
    assert!(
        ev.iter()
            .any(|e| e["t"] == "SUBMITTED" && e["rule"] == "slow"),
        "{ev:?}"
    );
    assert!(
        !ev.iter().any(|e| e["rule"] == "c"),
        "queued `c` must not be dispatched after the failure: {ev:?}"
    );
}

/// Issue #1634 review: two required rules failing in the same round must
/// report the same rule and exit code on every run. `a` (priority 30) and
/// `b` (priority 20) are both submitted, both fail in the first poll with
/// distinct accounting exit codes, and `c` stays queued behind
/// `max_submitted = 2` so the halt has unrun work to report. Without a
/// deterministic settlement order the reported failure followed HashMap
/// iteration order.
#[test]
fn same_round_required_failures_report_deterministic_rule_and_exit_code() {
    for attempt in 0..25 {
        let fx = setup();
        let mut plan = priority_plan(fx.workdir.path(), &[("a", 30), ("b", 20), ("c", 0)]);
        let to_run: HashSet<String> = plan.order.iter().cloned().collect();
        let backend = Arc::new(
            MockBackend::new(true, BackendJobStatus::Failed)
                .with_verdict("job-1", BackendJobStatus::Failed)
                .with_verdict("job-2", BackendJobStatus::Failed)
                .with_accounting(
                    "job-1",
                    TerminalRecord {
                        status: BackendJobStatus::Failed,
                        exit_code: Some(5),
                        ..TerminalRecord::default()
                    },
                )
                .with_accounting(
                    "job-2",
                    TerminalRecord {
                        status: BackendJobStatus::Failed,
                        exit_code: Some(6),
                        ..TerminalRecord::default()
                    },
                ),
        );
        let d = BackendDriver::new(
            backend,
            DriverConfig {
                max_submitted: 2,
                max_array_size: 1001,
                no_arrays: true,
                poll_interval: std::time::Duration::from_millis(1),
                poll_timeout: Some(std::time::Duration::from_secs(5)),
                unknown_settle_grace: std::time::Duration::from_secs(90),
                cancel: None,
                keep_going: false,
            },
        );
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(d.run(
                &mut plan,
                &to_run,
                DriverOptions {
                    run_dir: fx.run_dir.path(),
                    on_checkpoint: None,
                    merge: None,
                    output_pattern: None,
                    sensitive_values: &[],
                    on_submit: None,
                    on_settle: None,
                    cost_gate: None,
                    when_gate: None,
                },
            ))
            .unwrap_err();
        let OxoFlowError::RequiredFailureHalt { rule, message, .. } = &err else {
            panic!("attempt {attempt}: expected RequiredFailureHalt, got: {err}");
        };
        assert_eq!(
            rule, "a",
            "attempt {attempt}: the same-round failure must report `a` deterministically"
        );
        assert!(
            message.contains("exit code 5"),
            "attempt {attempt}: `a`'s scheduler exit code must be reported: {message}"
        );
        assert!(
            !message.contains("exit code 6"),
            "attempt {attempt}: `b`'s exit code must not displace `a`'s: {message}"
        );
    }
}

/// Issue #1634 review: cancellation attribution must count only jobs the
/// driver actually cancelled because of the required failure — a job the
/// scheduler reports Cancelled on its own (preemption) is not the driver's
/// cancellation. `a` fails required, `preempt` is scheduler-cancelled in the
/// same round, `slow` is still running and cancelled by the driver, and `c`
/// stays queued behind `max_submitted = 3`.
#[test]
fn required_failure_halt_counts_only_driver_cancelled_jobs() {
    let fx = setup();
    let mut plan = priority_plan(
        fx.workdir.path(),
        &[("a", 30), ("preempt", 20), ("slow", 10), ("c", 0)],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Running)
            .with_verdict("job-1", BackendJobStatus::Failed)
            .with_verdict("job-2", BackendJobStatus::Cancelled)
            .with_verdict("job-3", BackendJobStatus::Running)
            .with_accounting(
                "job-1",
                TerminalRecord {
                    status: BackendJobStatus::Failed,
                    exit_code: Some(7),
                    ..TerminalRecord::default()
                },
            )
            .cancel_settles_jobs(),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 3,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let OxoFlowError::RequiredFailureHalt { rule, message, .. } = &err else {
        panic!("expected RequiredFailureHalt naming the failed rule, got: {err}");
    };
    assert_eq!(rule, "a");
    assert!(
        message.contains("cancelled 1 in-flight job(s)"),
        "only the driver-cancelled `slow` job may be counted, not scheduler-cancelled `preempt`: {message}"
    );
    assert!(
        !message.contains("cancelled 2 in-flight job(s)"),
        "scheduler-side cancellation must not be attributed to the failure: {message}"
    );
    let state = backend.state();
    let st = state.lock().unwrap();
    assert_eq!(
        st.cancelled,
        vec!["job-3".to_string()],
        "the driver must have cancelled only the still-running sibling"
    );
    assert_eq!(
        st.submit_count, 3,
        "only `a`, `preempt`, and `slow` were submitted"
    );
}

/// Issue #1634 re-review follow-up: a confirmed array-base cancel must
/// report the live elements it covers, not one per scheduler target. Three
/// elements are in the first array chunk; the first fails and the driver
/// cancels base `job-1` (two live siblings). The fourth sibling stays queued
/// behind `max_submitted = 3`, so the halt has unrun work to report.
#[test]
fn required_failure_halt_counts_cancelled_array_elements() {
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 4);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Running)
            .with_verdict("job-1_1", BackendJobStatus::Failed)
            .cancel_settles_elements(),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 3,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let OxoFlowError::RequiredFailureHalt { rule, message, .. } = &err else {
        panic!("expected RequiredFailureHalt naming the failed element, got: {err}");
    };
    assert_eq!(rule, "sib_01");
    assert!(
        message.contains("cancelled 2 in-flight job(s)"),
        "a confirmed array-base cancel must count the two live elements it covers: {message}"
    );
    assert!(
        !message.contains("cancelled 1 in-flight job(s)"),
        "one array-base target must not collapse several cancelled elements to one job: {message}"
    );
    let state = backend.state();
    let st = state.lock().unwrap();
    assert_eq!(
        st.cancelled,
        vec!["job-1".to_string()],
        "the array base is cancelled once"
    );
    assert_eq!(
        st.submit_count, 1,
        "the first chunk is one array submission; the queued fourth sibling never submits"
    );
}

/// Issue #1634 re-review: a `required = false` failure leaves its failed
/// rule out of the latched halt, so the non-latched fallback must (a) stay a
/// non-halt `Execution` error (never an Ok summary that can grade completed)
/// and (b) not label the optional failure as required or attribute the
/// scheduler-cancelled sibling to the driver.
#[test]
fn optional_failure_with_scheduler_cancelled_sibling_falls_back_to_execution() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("n", 30), ("x", 20), ("y", 0)]);
    plan.rules.get_mut("n").unwrap().rule.required = false;
    plan.rules.get_mut("y").unwrap().dependencies = vec!["x".to_string()];
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Pending)
            .with_verdict("job-1", BackendJobStatus::Failed)
            .with_verdict("job-2", BackendJobStatus::Cancelled),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let OxoFlowError::Execution { rule, message } = &err else {
        panic!("expected non-halt Execution error for the optional-failure fallback, got: {err}");
    };
    assert_eq!(rule, "n");
    assert!(
        message.contains("rule failed (required = false)"),
        "the optional failure must not be labeled a required-rule failure: {message}"
    );
    assert!(
        !message.contains("required rule failed"),
        "the message must not claim a required-rule failure: {message}"
    );
    assert!(
        !message.contains("cancelled"),
        "the scheduler-cancelled sibling must not be attributed to the driver: {message}"
    );
    assert!(
        message.contains("not run") && message.contains('y'),
        "the stranded dependent must be named: {message}"
    );
    let state = backend.state();
    let st = state.lock().unwrap();
    assert_eq!(st.submit_count, 2, "only `n` and `x` were submitted");
    assert!(
        st.cancelled.is_empty(),
        "no failure-triggered cancellation may be claimed: {:?}",
        st.cancelled
    );
}

/// Issue #1634 (`-k` control): keep-going preserves the historical
/// behavior — the required failure is recorded, its dependent stays
/// blocked, and the next ready independent rule still dispatches.
#[test]
fn keep_going_required_failure_keeps_dispatching_queued_independent() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("a", 30), ("b", 0), ("c", 0)]);
    plan.rules.get_mut("b").unwrap().dependencies = vec!["a".to_string()];
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Completed)
            .with_verdict("job-1", BackendJobStatus::Failed)
            .with_accounting(
                "job-1",
                TerminalRecord {
                    status: BackendJobStatus::Failed,
                    exit_code: Some(7),
                    ..TerminalRecord::default()
                },
            ),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 1,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: true,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .expect("--keep-going drains the remaining independent rule");
    let state = backend.state();
    let st = state.lock().unwrap();
    assert_eq!(st.submit_count, 2, "`c` must still be submitted under -k");
    assert!(st.cancelled.is_empty());
    drop(st);
    let by_rule: HashMap<&str, &JobRecord> = records.iter().map(|r| (r.rule.as_str(), r)).collect();
    assert_eq!(by_rule["a"].status, JobStatus::Failed);
    assert_eq!(by_rule["a"].exit_code, Some(7));
    assert_eq!(by_rule["b"].status, JobStatus::Skipped);
    assert_eq!(by_rule["c"].status, JobStatus::Success);
}

/// Issue #1634: a `required = false` failure never latches the halt —
/// independent ready rules still dispatch and the run returns its records.
#[test]
fn non_required_failure_does_not_halt_independent_dispatch() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("a", 30), ("b", 0), ("c", 0)]);
    plan.rules.get_mut("a").unwrap().rule.required = false;
    plan.rules.get_mut("b").unwrap().dependencies = vec!["a".to_string()];
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Completed)
            .with_verdict("job-1", BackendJobStatus::Failed)
            .with_accounting(
                "job-1",
                TerminalRecord {
                    status: BackendJobStatus::Failed,
                    exit_code: Some(7),
                    ..TerminalRecord::default()
                },
            ),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 1,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .expect("a non-required failure must not halt the run");
    let state = backend.state();
    let st = state.lock().unwrap();
    assert_eq!(st.submit_count, 2, "`c` must still be submitted");
    drop(st);
    let by_rule: HashMap<&str, &JobRecord> = records.iter().map(|r| (r.rule.as_str(), r)).collect();
    assert_eq!(by_rule["a"].status, JobStatus::Failed);
    assert_eq!(by_rule["b"].status, JobStatus::Skipped);
    assert_eq!(by_rule["c"].status, JobStatus::Success);
}

/// Issue #1595 (PR #1596 review): when every element of an array settles
/// known-terminal in the same round, the failed element's own array base
/// has nothing left to cancel. The driver pre-removed all settled ids
/// from `inflight` before settlement, and the own-base fallback must NOT
/// unconditionally scancel it — `scancel` on an already-finished array
/// base errors and logs a spurious cancel failure.
#[test]
fn required_failure_does_not_cancel_finished_own_array_base() {
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    // The array submits as base `job-1`; both elements are polled as
    // `job-1_1` / `job-1_2`. Element 2 fails while element 1 completes,
    // and both settle in the same round, so `inflight` is empty by the
    // time the failed element's cancel decision runs.
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Pending)
            .with_verdict("job-1_1", BackendJobStatus::Completed)
            .with_verdict("job-1_2", BackendJobStatus::Failed),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    let status = backend.state();
    let st = status.lock().unwrap();
    assert!(
        st.cancelled.is_empty(),
        "every element settled known-terminal — nothing is live to cancel: {records:?}"
    );
}

/// Issue #1595: an array element that blind-settles (Unknown for
/// UNKNOWN_SETTLE_ROUNDS) may still be live in the scheduler. When a
/// required blind element fails, its own array base MUST be cancelled
/// despite every element leaving `inflight` in the same round — and two
/// elements blind-settling together scancel the base only once.
#[test]
fn required_failure_cancels_blind_settled_own_array_base_once() {
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend =
        Arc::new(MockBackend::new(true, BackendJobStatus::Unknown).cancel_settles_elements());
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: None,
            unknown_settle_grace: std::time::Duration::from_millis(0),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .expect("the blind-settlement guard must end the run");
    assert_eq!(records.len(), 2);
    let status = backend.state();
    let st = status.lock().unwrap();
    assert_eq!(
        st.cancelled,
        vec!["job-1".to_string()],
        "a blind-settled array element may still be live: its base is cancelled exactly once"
    );
}

/// Issue #1595: when one element fails while a sibling element of the
/// same array is still in flight, the array base is cancelled once. Two
/// elements of the array failing in the same round must not scancel the
/// same base twice (the second cancel is deduped within the round).
#[test]
fn required_failure_cancels_own_array_base_once_with_live_sibling() {
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 3);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Pending)
            .with_verdict("job-1_1", BackendJobStatus::Failed)
            .with_verdict("job-1_2", BackendJobStatus::Failed)
            .cancel_settles_elements(),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .expect("cancelled sibling settles and ends the run");
    assert_eq!(records.len(), 3);
    let status = backend.state();
    let st = status.lock().unwrap();
    assert_eq!(
        st.cancelled,
        vec!["job-1".to_string()],
        "the base with a live sibling is cancelled once, not once per failed element"
    );
}

/// Issue #1577: when a required rule fails and the driver cancels its
/// in-flight siblings, every cancelled job must reach a terminal
/// `status.json` state (`CANCELLED`, never the submit-time `PENDING`), and
/// the surfaced run error must name the original failed rule rather than
/// the generic "driver stall". A dependent of the cancelled sibling can
/// never run (`deps_ok` rejects `Cancelled`), which is exactly what used to
/// strand the round with nothing in flight and trigger the stall guard.
#[test]
fn cancelled_sibling_is_terminal_and_error_names_the_failed_rule() {
    let fx = setup();
    let mut plan = priority_plan(
        fx.workdir.path(),
        &[("root", 10), ("other", 0), ("child", 0)],
    );
    // `child` depends on the sibling that the mock will report cancelled.
    plan.rules.get_mut("child").unwrap().dependencies = vec!["other".to_string()];
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    // Highest-priority ready rule is submitted first (job-1) → pin it
    // FAILED; the sibling (job-2) is still running, so the driver must
    // cancel it (the mock flips it to CANCELLED when scancel lands).
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Running)
            .with_verdict("job-1", BackendJobStatus::Failed)
            .cancel_settles_jobs(),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    // Part B: the terminal error names the failed rule and the stranded
    // pending rule — never the generic stall.
    let OxoFlowError::RequiredFailureHalt { rule, message, .. } = &err else {
        panic!("expected OxoFlowError::RequiredFailureHalt naming the failed rule, got: {err}");
    };
    assert_eq!(rule, "root");
    assert!(
        message.contains("child"),
        "the stranded pending rule must be named: {message}"
    );
    assert!(
        message.contains("cancelled 1 in-flight job(s)"),
        "the cancelled sibling must be reported as cancelled: {message}"
    );
    assert!(
        !err.to_string().contains("driver stall"),
        "the fallback must not surface a bare stall: {err}"
    );
    // Part A: the cancelled sibling reached a terminal CANCELLED state.
    let status = std::fs::read_to_string(fx.run_dir.path().join("jobs/other/status.json")).unwrap();
    assert!(
        status.contains(r#""state":"CANCELLED""#),
        "cancelled sibling must record CANCELLED: {status}"
    );
    assert!(
        !status.contains("PENDING"),
        "cancelled sibling must not stay PENDING: {status}"
    );
    // The matching terminal event is present.
    let events = std::fs::read_to_string(fx.run_dir.path().join("events.jsonl")).unwrap();
    assert!(
        events.contains(r#""t":"CANCELLED""#),
        "a CANCELLED terminal event must be emitted: {events}"
    );
}

#[test]
fn driver_respects_max_submitted() {
    let fx = setup();
    let (d, _) = driver(&fx);
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[
            ("a", "echo a > a.txt", "a.txt"),
            ("b", "cat a.txt && echo b > b.txt", "b.txt"),
            ("c", "cat b.txt && echo c > c.txt", "c.txt"),
        ],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    // max_submitted = 2: at any event index, in-flight count never exceeds 2.
    let mut inflight = 0i32;
    let mut max_seen = 0i32;
    for e in events(&fx) {
        match e["t"].as_str().unwrap() {
            "SUBMITTED" => inflight += 1,
            "COMPLETED" | "FAILED" | "CANCELLED" => inflight -= 1,
            _ => {}
        }
        max_seen = max_seen.max(inflight);
    }
    assert!(max_seen <= 2, "max in-flight observed: {max_seen}");
    assert!(max_seen >= 1);
}

/// A dependency the caller left out of `to_run` is already complete, not
/// pending. Before this, `deps_ok` waited for it to appear in `done`, so
/// every partial re-run — resume after a failure, an edit to a downstream
/// rule — submitted nothing and died with "driver stall".
#[test]
fn driver_runs_a_rule_whose_dependency_is_outside_to_run() {
    let fx = setup();
    let (d, _) = driver(&fx);
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[
            ("a", "echo a > a.txt", "a.txt"),
            ("b", "cat a.txt && echo b > b.txt", "b.txt"),
        ],
    );
    // `a` ran in an earlier run: its output is on disk and the caller's
    // invalidation analysis kept it out of this run's work set.
    std::fs::write(fx.workdir.path().join("a.txt"), "a\n").unwrap();
    let to_run: HashSet<String> = ["b".to_string()].into_iter().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let records = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .expect("a fresh dependency must not stall the driver");
    assert_eq!(
        records.len(),
        1,
        "only `b` belongs to this run: {records:?}"
    );
    assert_eq!(records[0].rule, "b");
    assert_eq!(records[0].status, JobStatus::Success);
    assert!(fx.workdir.path().join("b.txt").exists());
}

#[test]
fn driver_errors_when_submit_binary_is_missing() {
    let fx = setup();
    // Resolve scheduler commands from an empty directory so the test is
    // environment-independent: on hosts with a real SLURM install,
    // `sbatch` in PATH would submit successfully and fail the unwrap
    // below. The empty dir makes `run_cmd` resolve `<dir>/sbatch`,
    // which never exists.
    let empty_bin_dir = tempfile::tempdir().unwrap();
    let executor = Arc::new(
        ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(empty_bin_dir.path().to_path_buf()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(50),
            poll_timeout: None,
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let mut plan = chain_plan(fx.workdir.path(), &[("a", "true", "a.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let err = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let msg = err.to_string().to_lowercase();
    assert!(msg.contains("sbatch"), "unexpected error: {msg}");
}

#[test]
fn driver_skips_rules_without_shell() {
    let fx = setup();
    let (d, _) = driver(&fx);
    // input-only rule: valid config, but not schedulable
    let mut toml =
        String::from("[workflow]\nname = \"w\"\n[[rules]]\nname = \"noop\"\ninput = [\"x.txt\"]\n");
    toml.push_str(
        "[[rules]]\nname = \"real\"\nshell = \"echo ok > ok.txt\"\noutput = [\"ok.txt\"]\n",
    );
    let wf = fx.workdir.path().join("wf.oxoflow");
    std::fs::write(&wf, toml).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let mut plan = ScheduledPlan::build(
        &config,
        &dag,
        fx.workdir.path(),
        &EnvironmentResolver::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap();
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let records = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    let noop = records.iter().find(|r| r.rule == "noop").unwrap();
    assert_eq!(noop.status, JobStatus::Skipped);
    assert_eq!(
        noop.skip_reason.as_deref(),
        Some("no shell or script defined")
    );
}

#[test]
fn scatter_instances_submit_as_one_array_with_identical_records() {
    // Issue #74 phase 3: same-template instances group into ONE array
    // submission (chunked at max_array_size), element-wise tracking
    // maps back to per-instance JobRecords, and index.json records the
    // array-index → instance mapping.
    let fx = setup();
    let (d, _) = driver(&fx);
    // Two instances of one template via [[values]] + a dependent rule.
    let wf_toml = r#"
[workflow]
name = "arr"
version = "1.0.0"

[[values]]
name = "assembler"
values = ["spades", "megahit"]

[[rules]]
name = "asm"
output = ["out/{assembler}.txt"]
shell = "echo asm > out/{assembler}.txt"

[[rules]]
name = "merge"
input = ["out/spades.txt", "out/megahit.txt"]
output = ["merged.txt"]
shell = "cat {input} > merged.txt"
"#;
    let wf = fx.workdir.path().join("arr.oxoflow");
    std::fs::write(&wf, wf_toml).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let mut plan = ScheduledPlan::build(
        &config,
        &dag,
        fx.workdir.path(),
        &EnvironmentResolver::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap();
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let records = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
            },
        ))
        .unwrap();

    // Both instances + the dependent rule completed.
    let names: std::collections::BTreeSet<String> =
        records.iter().map(|r| r.rule.clone()).collect();
    assert_eq!(
        names,
        [
            "asm_assembler_megahit".to_string(),
            "asm_assembler_spades".to_string(),
            "merge".to_string()
        ]
        .into_iter()
        .collect(),
        "per-instance records must match the per-job path: {names:?}"
    );
    assert!(
        records.iter().all(|r| r.status == JobStatus::Success),
        "unexpected records: {:?}",
        records
            .iter()
            .map(|r| (r.rule.clone(), r.status, r.stderr.clone()))
            .collect::<Vec<_>>()
    );

    // ONE array submission: the events file records two element ids
    // sharing a base.
    let ev = events(&fx);
    let submitted: Vec<serde_json::Value> = ev
        .iter()
        .filter(|e| e["t"] == "SUBMITTED")
        .cloned()
        .collect();
    let element_ids: Vec<String> = submitted
        .iter()
        .filter(|e| e["rule"].as_str().is_some_and(|r| r.starts_with("asm_")))
        .map(|e| e["job"].as_str().unwrap_or("").to_string())
        .collect();
    assert_eq!(element_ids.len(), 2, "both instances submitted: {ev:?}");
    let base = element_ids[0].split('_').next().unwrap_or("");
    assert!(
        element_ids
            .iter()
            .all(|id| id.starts_with(base) && id != base),
        "both ids must be array elements of one base: {element_ids:?}"
    );

    // index.json maps the array index back to instance names.
    let index: std::collections::HashMap<String, Vec<String>> = serde_json::from_str(
        &std::fs::read_to_string(fx.run_dir.path().join("index.json")).unwrap(),
    )
    .unwrap();
    let mapped = index.get(base).expect("array base must be indexed");
    assert_eq!(mapped.len(), 2);
    assert!(mapped.contains(&"asm_assembler_spades".to_string()));
    assert!(mapped.contains(&"asm_assembler_megahit".to_string()));
}

#[test]
fn driver_errors_when_index_json_is_not_writable() {
    // The array→instance map is what status/resume read back: a write
    // failure must fail the run, not be swallowed by a `let _ =`
    // (issue #136 tier-2 audit — a corrupt/missing mapping silently
    // misleads status about which instance a job id belonged to).
    let fx = setup();
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    // A directory in place of the file makes the write fail.
    std::fs::create_dir(fx.run_dir.path().join("index.json")).unwrap();
    // Two instances of one template → one array submission (the only
    // path that writes index.json).
    let wf_toml = r#"
[workflow]
name = "arr"
version = "1.0.0"

[[values]]
name = "assembler"
values = ["spades", "megahit"]

[[rules]]
name = "asm"
output = ["out/{assembler}.txt"]
shell = "echo asm > out/{assembler}.txt"
"#;
    let wf = fx.workdir.path().join("arr.oxoflow");
    std::fs::write(&wf, wf_toml).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let mut plan = ScheduledPlan::build(
        &config,
        &dag,
        fx.workdir.path(),
        &EnvironmentResolver::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap();
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let err = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    assert!(
        format!("{err}").contains("index.json"),
        "the error must name the index.json write: {err}"
    );
    // Issue #1156 / CL-01: the accepted array base id must ride in the
    // terminal error together with its (confirmed) cancellation.
    assert!(
        format!("{err}").contains("job-1"),
        "the error must name the accepted array base id: {err}"
    );
    assert!(
        format!("{err}").contains("cancelled"),
        "the error must report the accepted array as cancelled: {err}"
    );
    let state = backend.state();
    let state = state.lock().unwrap();
    assert_eq!(
        state.cancelled,
        vec!["job-1"],
        "a post-submit index write failure must cancel the accepted array"
    );
}

#[test]
fn post_submit_artifact_write_failures_cancel_accepted_jobs() {
    for artifact in ["job.id", "status.json"] {
        let fx = setup();
        let mut plan = chain_plan(fx.workdir.path(), &[("only", "echo ok", "out.txt")]);
        let to_run: HashSet<String> = plan.order.iter().cloned().collect();
        let job_dir = fx.run_dir.path().join("jobs/only");
        std::fs::create_dir_all(job_dir.join(artifact)).unwrap();
        let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
        let d = BackendDriver::new(
            backend.clone(),
            DriverConfig {
                max_submitted: 2,
                max_array_size: 1001,
                no_arrays: true,
                poll_interval: std::time::Duration::from_millis(1),
                poll_timeout: Some(std::time::Duration::from_secs(5)),
                unknown_settle_grace: std::time::Duration::from_secs(90),
                cancel: None,
                keep_going: false,
            },
        );
        let err = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(d.run(
                &mut plan,
                &to_run,
                DriverOptions {
                    run_dir: fx.run_dir.path(),
                    on_checkpoint: None,
                    merge: None,
                    output_pattern: None,
                    sensitive_values: &[],
                    on_submit: None,
                    on_settle: None,
                    cost_gate: None,
                    when_gate: None,
                },
            ))
            .unwrap_err();
        assert!(
            err.to_string().contains(artifact),
            "error must name failed artifact {artifact}: {err}"
        );
        // Issue #1156 / CL-01: the terminal error must name the accepted
        // scheduler job and its cancel outcome — never just the local
        // file, which leaves the user with no scheduler handle to check.
        assert!(
            err.to_string().contains("job-1"),
            "error must name the accepted scheduler job id: {err}"
        );
        assert!(
            err.to_string().contains("cancelled"),
            "error must report the accepted job as cancelled: {err}"
        );
        let state = backend.state();
        let state = state.lock().unwrap();
        assert_eq!(
            state.cancelled,
            vec!["job-1"],
            "{artifact} write failure must cancel the accepted job"
        );
    }
}

#[test]
fn cluster_job_record_command_masks_sensitive_values() {
    // Review follow-up of #99 B1: the cluster driver recorded the fully
    // expanded shell command (with {config.*} secrets baked in) into
    // JobRecord.command, which flows into the checkpoint/report/web —
    // bypassing the local executor's capture-boundary masking.
    let fx = setup();
    let (d, _) = driver(&fx);
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[("echo_secret", "echo token-is-s3cr3t-token-42", "out.txt")],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let records = runtime
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &["s3cr3t-token-42".to_string()],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    let rec = records
        .iter()
        .find(|r| r.rule == "echo_secret")
        .expect("rule must produce a record");
    let command = rec.command.as_deref().unwrap_or("");
    assert!(
        !command.contains("s3cr3t-token-42"),
        "cluster JobRecord.command must mask sensitive values: {command}"
    );
    assert!(command.contains("***"), "masked marker expected: {command}");
    let status =
        std::fs::read_to_string(fx.run_dir.path().join("jobs/echo_secret/status.json")).unwrap();
    assert!(
        !status.contains("s3cr3t-token-42"),
        "status.json must mask sensitive values: {status}"
    );
    assert!(status.contains("***"), "masked status marker expected");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in ["job.sh", "status.json"] {
            let mode = std::fs::metadata(fx.run_dir.path().join("jobs/echo_secret").join(path))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode & 0o077, 0, "{path} must not be group/world readable");
        }
    }
}

#[test]
fn poll_failure_after_submission_cancels_accepted_jobs() {
    let fx = setup();
    let mut plan = chain_plan(fx.workdir.path(), &[("only", "echo ok", "out.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    backend.fail_polling();
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    assert!(err.to_string().contains("injected poll failure"));
    let state = backend.state();
    let state = state.lock().unwrap();
    assert_eq!(state.submit_count, 1);
    assert_eq!(state.cancelled, vec!["job-1"]);
}

// ─── issue #1156 / ledger CL-01: post-submit orphan windows ─────────────

/// The array path has its own registration window: accepted elements are
/// registered first, then the chunk `job.id`, `index.json`, and each
/// element's `job.id`/`status.json` are written. A failure in that
/// window must cancel the accepted array by its BASE id and name it in
/// the terminal error.
#[test]
fn array_element_status_write_failure_cancels_accepted_array() {
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    // A directory in place of sib_01's status.json fails that write
    // AFTER the chunk job.id and index.json writes succeeded.
    std::fs::create_dir_all(fx.run_dir.path().join("jobs/sib_01/status.json")).unwrap();
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("status.json"),
        "must name the failed write: {text}"
    );
    assert!(
        text.contains("job-1"),
        "must name the accepted array base id: {text}"
    );
    assert!(
        text.contains("cancelled"),
        "must report the accepted array as cancelled: {text}"
    );
    let state = backend.state();
    let state = state.lock().unwrap();
    assert_eq!(state.submit_count, 1);
    assert_eq!(
        state.cancelled,
        vec!["job-1"],
        "array elements cancel through their base id, once"
    );
}

/// When the cleanup itself fails, the run must fail loudly with the
/// unresolved scheduler job id — the error may never claim a cancellation
/// that did not happen (issue #1156 / CL-01).
#[test]
fn cancel_failure_after_post_submit_write_error_reports_unresolved_job() {
    let fx = setup();
    let mut plan = chain_plan(fx.workdir.path(), &[("only", "echo ok", "out.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    // Fail the job.id write AFTER sbatch accepted the job.
    std::fs::create_dir_all(fx.run_dir.path().join("jobs/only/job.id")).unwrap();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    backend.fail_cancelling();
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("job.id"),
        "must name the failed write: {text}"
    );
    assert!(
        text.contains("job-1"),
        "must name the unresolved scheduler job: {text}"
    );
    assert!(
        text.contains("may still be running"),
        "a failed cancel must say the job may still be running: {text}"
    );
    assert!(
        text.contains("injected cancel failure"),
        "the scheduler's cancel error must not be swallowed: {text}"
    );
    assert!(
        !text.contains("accepted scheduler job(s) cancelled"),
        "a failed cancel must never be reported as a cancellation: {text}"
    );
    let state = backend.state();
    let state = state.lock().unwrap();
    assert_eq!(
        state.cancelled,
        vec!["job-1"],
        "the cancel attempt against the accepted id must be recorded"
    );
}

/// The array registration window's failed-cleanup counterpart: the
/// unresolved BASE id must be named and the run must not claim
/// cancellation.
#[test]
fn cancel_failure_after_array_index_write_reports_unresolved_base() {
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    std::fs::create_dir(fx.run_dir.path().join("index.json")).unwrap();
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Completed));
    backend.fail_cancelling();
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("index.json"),
        "must name the failed write: {text}"
    );
    assert!(
        text.contains("job-1"),
        "must name the unresolved array base: {text}"
    );
    assert!(
        text.contains("may still be running"),
        "a failed cancel must say the array may still be running: {text}"
    );
    assert!(
        text.contains("injected cancel failure"),
        "the scheduler's cancel error must not be swallowed: {text}"
    );
    assert!(
        !text.contains("accepted scheduler job(s) cancelled"),
        "a failed cancel must never be reported as a cancellation: {text}"
    );
    let state = backend.state();
    let state = state.lock().unwrap();
    assert_eq!(
        state.cancelled,
        vec!["job-1"],
        "the cancel attempt targets the accepted base id"
    );
}

/// `cancel_inflight` is best-effort across the whole set and reports
/// exactly the unresolved scheduler ids — array elements once, by base.
#[test]
fn cancel_inflight_reports_unresolved_jobs_only() {
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Running));
    backend.fail_cancelling();
    let d = BackendDriver::new(backend.clone(), DriverConfig::default());
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.cancel_inflight(&[
            ("job-1".to_string(), "solo".to_string(), None),
            (
                "arr_1".to_string(),
                "sib_01".to_string(),
                Some("arr".into()),
            ),
            (
                "arr_2".to_string(),
                "sib_02".to_string(),
                Some("arr".into()),
            ),
        ]))
        .unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("may still be running"),
        "the error must say the unresolved jobs may still run: {text}"
    );
    assert!(text.contains("job-1"), "must list the plain job id: {text}");
    assert!(text.contains("arr"), "must list the array base id: {text}");
    let st = backend.state();
    let st = st.lock().unwrap();
    assert_eq!(
        st.cancelled,
        vec!["job-1", "arr"],
        "every target is attempted, once, even after an earlier failure"
    );
}

// ─── issue #136 H-items ────────────────────────────────────────────────

/// Minimal in-test backend: submit returns synthetic ids, poll returns a
/// configured verdict for every probed id, and every call is recorded
/// for assertions (used by the H3/H4/H5/H6 tests below).
struct MockBackend {
    inner: Arc<std::sync::Mutex<MockState>>,
    direct: bool,
    /// Model an image-rendering backend (issue #1388): the per-index
    /// command files must then carry the wrapper-free
    /// `ScheduledRule::container_image` command.
    image_rendering: bool,
}
#[derive(Default)]
struct MockState {
    submit_count: usize,
    poll_args: Vec<Vec<String>>,
    cancelled: Vec<String>,
    verdict: Option<BackendJobStatus>,
    /// Per-id overrides for `verdict` — lets a test pin genuinely
    /// different outcomes for array elements of one submission (ledger
    /// RB-06: per-element outcomes must stay independent).
    verdicts: HashMap<String, BackendJobStatus>,
    /// Element count of every array submission, in submit order.
    array_sizes: Vec<usize>,
    /// Per-id accounting records `terminal_status` answers with. An id
    /// absent here yields `None`, exactly like a real store that never
    /// saw the job (accounting stores report the ARRAY BASE, so a test
    /// keyed by base models PBS/LSF/SGE).
    accounting: HashMap<String, TerminalRecord>,
    poll_error: bool,
    /// Every `cancel` call errors (the attempt is still recorded).
    cancel_error: bool,
    /// Model the scheduler cancelling an array: `cancel(base)` flips every
    /// non-terminal per-element verdict under `{base}_` to `Cancelled`.
    cancel_settles_elements: bool,
    /// Model a plain-job cancellation: `cancel(job_id)` flips that job's
    /// pending/running verdict to `Cancelled` (issue #1634 test).
    cancel_settles_jobs: bool,
}
impl MockBackend {
    fn new(direct: bool, verdict: BackendJobStatus) -> Self {
        Self {
            inner: Arc::new(std::sync::Mutex::new(MockState {
                verdict: Some(verdict),
                ..Default::default()
            })),
            direct,
            image_rendering: false,
        }
    }
    /// Model the Kubernetes image-rendering mode (issue #1388).
    fn rendering_images(mut self) -> Self {
        self.image_rendering = true;
        self
    }
    fn state(&self) -> Arc<std::sync::Mutex<MockState>> {
        self.inner.clone()
    }
    /// Pin a distinct verdict for one scheduler id (array elements).
    fn with_verdict(self, id: &str, verdict: BackendJobStatus) -> Self {
        self.inner
            .lock()
            .unwrap()
            .verdicts
            .insert(id.to_string(), verdict);
        self
    }
    fn fail_polling(&self) {
        self.inner.lock().unwrap().poll_error = true;
    }
    /// Pin the accounting record `terminal_status` answers for one id.
    /// The driver consults this store for the ARRAY BASE on every
    /// backend that does not poll elements directly.
    fn with_accounting(self, id: &str, rec: TerminalRecord) -> Self {
        self.inner
            .lock()
            .unwrap()
            .accounting
            .insert(id.to_string(), rec);
        self
    }
    /// Make the scheduler reject every cancellation, modelling a cancel
    /// that cannot be confirmed.
    fn fail_cancelling(&self) {
        self.inner.lock().unwrap().cancel_error = true;
    }
    /// Make `cancel(base)` settle every non-terminal element under
    /// `{base}_` as `Cancelled`, modelling an array cancel that actually
    /// reaches the queue (the default mock keeps polling its fixed
    /// verdicts after a cancel).
    fn cancel_settles_elements(self) -> Self {
        self.inner.lock().unwrap().cancel_settles_elements = true;
        self
    }
    /// Model a plain-job cancel that reaches the queue: a running or pending
    /// job settles as `Cancelled` on the next poll.
    fn cancel_settles_jobs(self) -> Self {
        self.inner.lock().unwrap().cancel_settles_jobs = true;
        self
    }
}
#[async_trait::async_trait]
impl ExecutorBackend for MockBackend {
    fn name(&self) -> &'static str {
        "mock"
    }
    fn render_script(&self, _rule: &ScheduledRule) -> Result<String> {
        Ok("exit 0".to_string())
    }
    fn render_array_script(
        &self,
        _rule: &crate::rule::Rule,
        _cmd_dir: &str,
        count: usize,
        _sensitive_refs: &[String],
        _workdir: Option<&str>,
        _selected_backend: Option<&str>,
    ) -> Result<String> {
        self.inner.lock().unwrap().array_sizes.push(count);
        Ok("exit 0".to_string())
    }
    async fn submit(&self, _script_path: &Path) -> Result<String> {
        let mut st = self.inner.lock().unwrap();
        st.submit_count += 1;
        Ok(format!("job-{}", st.submit_count))
    }
    async fn poll(&self, job_ids: &[String]) -> Result<HashMap<String, BackendJobStatus>> {
        let mut st = self.inner.lock().unwrap();
        st.poll_args.push(job_ids.to_vec());
        if st.poll_error {
            return Err(OxoFlowError::Config {
                message: "injected poll failure".to_string(),
            });
        }
        Ok(job_ids
            .iter()
            .map(|id| {
                let cancelled_array = st.cancel_settles_elements
                    && id.rsplit_once('_').is_some_and(|(base, index)| {
                        !index.is_empty()
                            && index.bytes().all(|b| b.is_ascii_digit())
                            && st.cancelled.iter().any(|c| c == base)
                    });
                if cancelled_array {
                    return (id.clone(), BackendJobStatus::Cancelled);
                }
                let verdict = st
                    .verdicts
                    .get(id)
                    .copied()
                    .or(st.verdict)
                    .expect("the mock must be configured with a verdict");
                (id.clone(), verdict)
            })
            .collect())
    }
    async fn cancel(&self, job_id: &str) -> Result<()> {
        let mut st = self.inner.lock().unwrap();
        st.cancelled.push(job_id.to_string());
        if st.cancel_settles_jobs {
            let current = st.verdicts.get(job_id).copied().or(st.verdict);
            if matches!(
                current,
                Some(BackendJobStatus::Pending | BackendJobStatus::Running)
            ) {
                st.verdicts
                    .insert(job_id.to_string(), BackendJobStatus::Cancelled);
            }
        }
        if st.cancel_settles_elements {
            let prefix = format!("{job_id}_");
            for (id, verdict) in st.verdicts.iter_mut() {
                if id.starts_with(&prefix)
                    && matches!(
                        verdict,
                        BackendJobStatus::Pending | BackendJobStatus::Running
                    )
                {
                    *verdict = BackendJobStatus::Cancelled;
                }
            }
        }
        if st.cancel_error {
            return Err(OxoFlowError::Config {
                message: format!("injected cancel failure for {job_id}"),
            });
        }
        Ok(())
    }
    async fn logs(&self, _job_id: &str) -> Result<String> {
        Ok(String::new())
    }
    async fn terminal_status(&self, job_id: &str) -> Option<TerminalRecord> {
        self.inner.lock().unwrap().accounting.get(job_id).cloned()
    }
    fn polls_elements_directly(&self) -> bool {
        self.direct
    }
    fn renders_container_image(&self, _rule: &crate::backend::ScheduledRule) -> bool {
        self.image_rendering
    }
}

/// A plan of `n` siblings sharing one template (array-eligible).
fn sibling_plan(workdir: &Path, n: usize) -> ScheduledPlan {
    let names: Vec<String> = (1..=n).map(|i| format!("sib_{i:02}")).collect();
    let rules: Vec<(&str, i32)> = names.iter().map(|n| (n.as_str(), 0)).collect();
    let mut plan = priority_plan(workdir, &rules);
    for (name, sr) in plan.rules.iter_mut() {
        sr.template = "sib".to_string();
        sr.dependencies.clear();
        // Distinct commands so chunk-isolation assertions can tell
        // the files apart.
        sr.shell_cmd = format!("echo {name}");
    }
    plan
}

#[test]
fn multi_chunk_arrays_use_per_chunk_dirs_without_overwrite() {
    // H3: two chunks of the same template must not share cmd files.
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 4);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let executor = Arc::new(
        ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(fixtures_dir())
            .with_env("MOCK_SCHEDULER_DIR", &fx._state.path().to_string_lossy()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 8,
            max_array_size: 2, // 4 siblings → 2 chunks
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(20),
            poll_timeout: Some(std::time::Duration::from_secs(30)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 4, "all siblings settle");
    let tpl_dir = fx.run_dir.path().join("jobs/sib");
    for chunk in ["chunk-1", "chunk-2"] {
        for i in 1..=2 {
            let cmd = tpl_dir.join(chunk).join(format!("cmd.{i}.sh"));
            assert!(cmd.exists(), "{} must exist", cmd.display());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let private_paths = ["chunk-1", "chunk-2"]
            .into_iter()
            .flat_map(|chunk| {
                [
                    tpl_dir.join(chunk).join("job.sh"),
                    tpl_dir.join(chunk).join("cmd.1.sh"),
                    tpl_dir.join(chunk).join("job.id"),
                ]
            })
            .chain((1..=4).map(|i| fx.run_dir.path().join(format!("jobs/sib_{i:02}/job.sh"))))
            .chain((1..=4).map(|i| fx.run_dir.path().join(format!("jobs/sib_{i:02}/job.id"))))
            .chain((1..=4).map(|i| {
                fx.run_dir
                    .path()
                    .join(format!("jobs/sib_{i:02}/status.json"))
            }));
        for path in private_paths {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode & 0o077,
                0,
                "{} must not be group/world readable",
                path.display()
            );
        }
    }
    let c1 = std::fs::read_to_string(tpl_dir.join("chunk-1/cmd.1.sh")).unwrap();
    let c2 = std::fs::read_to_string(tpl_dir.join("chunk-2/cmd.1.sh")).unwrap();
    assert_ne!(
        c1, c2,
        "sibling chunks must not overwrite each other's cmd files"
    );
}

/// Issue #1388: on an image-rendering backend the per-index array command
/// files carry the WRAPPER-FREE command — the pod image IS the
/// environment, so a folded `docker run` would try to start a container
/// runtime inside the job container. The wrapped `shell_cmd` must not
/// leak into the files.
#[test]
fn array_command_files_carry_the_wrapper_free_command_on_an_image_backend() {
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    for (name, sr) in plan.rules.iter_mut() {
        sr.shell_cmd = format!("echo wrapped-{name}");
        sr.container_image = Some(crate::backend::ContainerImageRender {
            kind: "docker",
            spec: "busybox:1.36".to_string(),
            command: format!("echo image-{name}"),
        });
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Completed).rendering_images());
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 2, "both siblings settle");
    for i in [1, 2] {
        let cmd = std::fs::read_to_string(
            fx.run_dir
                .path()
                .join("jobs/sib/chunk-1")
                .join(format!("cmd.{i}.sh")),
        )
        .unwrap();
        assert!(
            cmd.contains("echo image-"),
            "the wrapper-free command must be written: {cmd}"
        );
        assert!(
            !cmd.contains("wrapped-"),
            "the local-wrapper text must never reach an image-rendered pod: {cmd}"
        );
    }
    // The status/report record must name what was SUBMITTED, not the
    // wrapper the pod does not run (issue #1388).
    for instance in ["sib_01", "sib_02"] {
        let status = std::fs::read_to_string(
            fx.run_dir
                .path()
                .join(format!("jobs/{instance}/status.json")),
        )
        .unwrap();
        assert!(
            status.contains("echo image-"),
            "{instance} status must record the submitted command: {status}"
        );
        assert!(
            !status.contains("wrapped-"),
            "{instance} status must not record the unused wrapper: {status}"
        );
    }
}

#[test]
fn non_element_backends_poll_by_base_and_expand_to_elements() {
    // H4: a PBS/LSF/SGE-style backend sees BASE ids in poll and every
    // element still settles. The expansion is an aggregate, not an
    // independently observed per-element outcome, so each element record
    // names its provenance and carries no fabricated accounting
    // (issue #1132 / ledger RB-06).
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    // The accounting store knows the ARRAY BASE (PBS/LSF/SGE record the
    // array as one allocation). Its exit/memory/CPU belong to whichever
    // element the scheduler reported, but `elapsed_secs` IS how long each
    // element ran — the fixture pins all four so the test proves the
    // duration survives while the per-process numbers are withheld
    // (issue #1132 F2).
    let base_acct = TerminalRecord {
        resources: Some(ResourceUsage {
            io_read_bytes: Some(123),
            io_write_bytes: Some(456),
            scheduler_wait_secs: Some(9),
            nodes: Some(2),
            cores: Some(16),
            source: Some(ResourceSource {
                backend: "pbs".to_string(),
                tool: "qstat -x".to_string(),
                version: None,
                note: None,
                raw_fields: BTreeMap::new(),
            }),
            ..ResourceUsage::default()
        }),
        status: BackendJobStatus::Completed,
        exit_code: Some(0),
        elapsed_secs: Some(7),
        max_rss_mb: Some(512),
        cpu_seconds: Some(70),
    };
    let backend = Arc::new(
        MockBackend::new(false, BackendJobStatus::Completed).with_accounting("job-1", base_acct),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 2);
    // The aggregate success is expanded, but each element record says
    // where the verdict came from and never claims an observed exit code.
    for rec in &records {
        assert_eq!(rec.status, JobStatus::Success);
        assert_eq!(
            rec.exit_code, None,
            "a base-level verdict must not fabricate an element exit code: {rec:?}"
        );
        let reason = rec.skip_reason.as_deref().unwrap_or_default();
        assert!(
            reason.contains("array base job-1") && reason.contains("per-element outcome"),
            "the record must name the aggregate verdict's provenance: {rec:?}"
        );
        // The aggregate's process-level numbers are not this element's,
        // so they stay withheld (RB-06) ...
        assert_eq!(
            rec.max_rss_mb, None,
            "the aggregate's memory must not be presented as the element's: {rec:?}"
        );
        assert_eq!(
            rec.cpu_seconds, None,
            "the aggregate's CPU must not be presented as the element's: {rec:?}"
        );
        // The aggregate's I/O, wait, and allocation are withheld the
        // same way, and the source note names the aggregate so the
        // ledger can explain why they are unknown.
        let resources = rec.resources.as_ref().expect("source is kept");
        assert_eq!(resources.io_read_bytes, None, "{rec:?}");
        assert_eq!(resources.io_write_bytes, None, "{rec:?}");
        assert_eq!(resources.scheduler_wait_secs, None, "{rec:?}");
        assert_eq!(resources.nodes, None, "{rec:?}");
        assert_eq!(resources.cores, None, "{rec:?}");
        assert!(
            resources
                .source
                .as_ref()
                .and_then(|s| s.note.as_deref())
                .unwrap_or_default()
                .contains("aggregate"),
            "the source must name the aggregate: {rec:?}"
        );
        // ... but its DURATION is the shared array allocation's, which
        // IS how long this element ran. Before the F2 fix the base-only
        // path discarded the whole record, so `started_at` fell back to
        // `submitted_at` and the recorded window absorbed queue wait.
        let started = rec.started_at.expect("started_at is always set");
        let finished = rec.finished_at.expect("finished_at is always set");
        let ran = (finished - started).num_seconds();
        assert_eq!(
            ran, 7,
            "wall time must come from the store's run duration, not submit-to-settle: {rec:?}"
        );
    }
    let st = backend.state();
    let st = st.lock().unwrap();
    assert!(!st.poll_args.is_empty());
    for args in &st.poll_args {
        for id in args {
            assert!(
                !id.contains('_'),
                "non-element backends must be polled by base id, got {id}"
            );
        }
    }
}

/// Ledger RB-06: a Completed verdict without an accounting record proves
/// the job finished, but the exit code is unknown — it must never be
/// reported as 0. Fail-first: before the fix the success branch
/// hard-coded `Some(...unwrap_or(0))`.
#[test]
fn completed_job_without_accounting_reports_unknown_exit_code() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("solo", 0)]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    // terminal_status keeps the trait default (None): the scheduler
    // poller said Completed, the accounting store knows nothing.
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 1,
            max_array_size: 0,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, JobStatus::Success);
    assert_eq!(
        records[0].exit_code, None,
        "missing accounting is unknown, not exit code 0"
    );
    // The ledger's source still names the backend and says explicitly
    // that nothing was reported — an accounting-less backend (every
    // cloud backend in this adapter) must not look like a measured zero.
    let usage = records[0]
        .resources
        .as_ref()
        .expect("the driver always attaches a resource source");
    assert_eq!(usage.max_rss_bytes, None);
    let source = usage.source.as_ref().expect("source is attached");
    assert_eq!(source.backend, "mock");
    assert_eq!(source.tool, "none");
    assert!(
        source
            .note
            .as_deref()
            .unwrap_or_default()
            .contains("unknown, not zero"),
        "{source:?}"
    );
}

/// Issue #1786: a polled `Completed` is reconciled against the accounting
/// record — a Failed/Cancelled accounting verdict wins, and a Completed
/// record carrying a non-zero exit code fails closed to Failed. Every other
/// polled state passes through unchanged.
#[test]
fn reconcile_verdict_table() {
    use super::settle::reconcile_verdict;
    let rec = |status, exit_code| TerminalRecord {
        status,
        exit_code,
        ..TerminalRecord::default()
    };
    // Completed + Failed → Failed (e.g. SGE deletion state with exit_status 137).
    assert_eq!(
        reconcile_verdict(
            BackendJobStatus::Completed,
            Some(&rec(BackendJobStatus::Failed, Some(137)))
        ),
        BackendJobStatus::Failed
    );
    // Completed + Failed without an exit code still fails.
    assert_eq!(
        reconcile_verdict(
            BackendJobStatus::Completed,
            Some(&rec(BackendJobStatus::Failed, None))
        ),
        BackendJobStatus::Failed
    );
    // Completed + Cancelled → Cancelled.
    assert_eq!(
        reconcile_verdict(
            BackendJobStatus::Completed,
            Some(&rec(BackendJobStatus::Cancelled, None))
        ),
        BackendJobStatus::Cancelled
    );
    // Completed + Completed(exit 0) → Completed.
    assert_eq!(
        reconcile_verdict(
            BackendJobStatus::Completed,
            Some(&rec(BackendJobStatus::Completed, Some(0)))
        ),
        BackendJobStatus::Completed
    );
    // Completed + Completed(no exit code) → Completed (unknown is not 0, but
    // it is not evidence against the queue's completion either).
    assert_eq!(
        reconcile_verdict(
            BackendJobStatus::Completed,
            Some(&rec(BackendJobStatus::Completed, None))
        ),
        BackendJobStatus::Completed
    );
    // Completed + Completed(exit 7) → Failed: never Success with a non-zero code.
    assert_eq!(
        reconcile_verdict(
            BackendJobStatus::Completed,
            Some(&rec(BackendJobStatus::Completed, Some(7)))
        ),
        BackendJobStatus::Failed
    );
    // Completed + Unknown accounting status → Completed.
    assert_eq!(
        reconcile_verdict(
            BackendJobStatus::Completed,
            Some(&rec(BackendJobStatus::Unknown, None))
        ),
        BackendJobStatus::Completed
    );
    // Completed + no accounting record → Completed.
    assert_eq!(
        reconcile_verdict(BackendJobStatus::Completed, None),
        BackendJobStatus::Completed
    );
    // Every other polled state is unchanged, whatever the accounting says.
    for polled in [
        BackendJobStatus::Failed,
        BackendJobStatus::Cancelled,
        BackendJobStatus::Pending,
        BackendJobStatus::Running,
        BackendJobStatus::Unknown,
    ] {
        assert_eq!(
            reconcile_verdict(polled, Some(&rec(BackendJobStatus::Completed, Some(0)))),
            polled,
            "polled {polled:?} must pass through unchanged"
        );
        assert_eq!(
            reconcile_verdict(polled, Some(&rec(BackendJobStatus::Failed, Some(9)))),
            polled,
            "polled {polled:?} must pass through unchanged"
        );
    }
}

/// Issue #1786: a job the poller reports `Completed` whose accounting record
/// says `Failed` with exit code 137 must settle `Failed` (never `Success`),
/// with the status file saying FAILED and the exit code preserved.
#[test]
fn polled_completed_reconciled_to_failed_by_accounting_status() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("solo", 0)]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Completed).with_accounting(
            "job-1",
            TerminalRecord {
                status: BackendJobStatus::Failed,
                exit_code: Some(137),
                ..TerminalRecord::default()
            },
        ),
    );
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 1,
            max_array_size: 0,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    let rec = records
        .iter()
        .find(|r| r.rule == "solo")
        .expect("the solo record must be settled");
    assert_eq!(rec.status, JobStatus::Failed, "{rec:?}");
    assert_eq!(rec.exit_code, Some(137), "{rec:?}");
    assert!(
        rec.skip_reason
            .as_deref()
            .unwrap_or_default()
            .contains("accounting verdict failed"),
        "the skip_reason must name the accounting verdict: {rec:?}"
    );
    let status = std::fs::read_to_string(fx.run_dir.path().join("jobs/solo/status.json")).unwrap();
    assert!(status.contains(r#""state":"FAILED""#), "{status}");
    assert!(status.contains(r#""exit_code":137"#), "{status}");
    let ev = events(&fx);
    assert!(
        ev.iter().any(|e| e["t"] == "FAILED" && e["rule"] == "solo"),
        "{ev:?}"
    );
    assert!(
        !ev.iter()
            .any(|e| e["t"] == "COMPLETED" && e["rule"] == "solo"),
        "a reconciled failure must never emit a success event: {ev:?}"
    );
}

/// Issue #1786: `Completed` + `Completed(exit 7)` is an inconsistent store
/// (a job that exited 7 is not a success) — fail closed to Failed and name
/// the conflict instead of recording Success with a non-zero exit code.
#[test]
fn polled_completed_with_nonzero_accounting_exit_fails_closed() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("solo", 0)]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Completed).with_accounting(
            "job-1",
            TerminalRecord {
                status: BackendJobStatus::Completed,
                exit_code: Some(7),
                ..TerminalRecord::default()
            },
        ),
    );
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 1,
            max_array_size: 0,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    let rec = records
        .iter()
        .find(|r| r.rule == "solo")
        .expect("the solo record must be settled");
    assert_eq!(rec.status, JobStatus::Failed, "{rec:?}");
    assert_eq!(rec.exit_code, Some(7), "{rec:?}");
    assert!(
        rec.skip_reason
            .as_deref()
            .unwrap_or_default()
            .contains("conflicts with polled completed"),
        "the skip_reason must name the accounting conflict: {rec:?}"
    );
}

#[test]
fn terminal_resources_carry_scheduler_cpu_and_source() {
    // Review I5/I6 + re-review N2: the resource bundle is built for
    // EVERY terminal status (Completed/Failed/Cancelled), so a
    // scheduler-measured CPU is never lost on a rule without a
    // benchmark record.
    for status in [
        BackendJobStatus::Completed,
        BackendJobStatus::Failed,
        BackendJobStatus::Cancelled,
    ] {
        let record = TerminalRecord {
            status,
            cpu_seconds: Some(70),
            max_rss_mb: Some(512),
            resources: Some(ResourceUsage {
                io_read_bytes: Some(123),
                source: Some(ResourceSource {
                    backend: "slurm".to_string(),
                    tool: "sacct".to_string(),
                    version: None,
                    note: None,
                    raw_fields: BTreeMap::from([("TotalCPU".to_string(), "00:01:10".to_string())]),
                }),
                ..ResourceUsage::default()
            }),
            ..TerminalRecord::default()
        };
        let usage = terminal_resources("slurm", Some(&record)).expect("source is attached");
        assert_eq!(usage.cpu_seconds, Some(70.0), "{status:?}");
        assert_eq!(usage.max_rss_bytes, Some(512 * 1024 * 1024), "{status:?}");
        assert_eq!(usage.io_read_bytes, Some(123), "{status:?}");
        let source = usage.source.expect("source kept");
        assert_eq!(source.tool, "sacct");
        assert_eq!(
            source.raw_fields.get("TotalCPU").map(String::as_str),
            Some("00:01:10")
        );
    }
}

/// Ledger RB-06: when a backend polls elements directly (SLURM, and the
/// cloud array backends), each element settles on its own verdict — one
/// element's failure must not be copied onto its successful siblings.
#[test]
fn direct_backend_settles_array_elements_independently() {
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    // The array submits as base `job-1`; the driver polls the element
    // ids `job-1_1` and `job-1_2`.
    let backend = Arc::new(
        MockBackend::new(true, BackendJobStatus::Running)
            .with_verdict("job-1_1", BackendJobStatus::Completed)
            .with_verdict("job-1_2", BackendJobStatus::Failed),
    );
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: true,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 2, "both elements settle: {records:?}");
    let success = records
        .iter()
        .find(|r| r.rule == "sib_01")
        .expect("sib_01 record");
    let failure = records
        .iter()
        .find(|r| r.rule == "sib_02")
        .expect("sib_02 record");
    assert_eq!(
        success.status,
        JobStatus::Success,
        "a successful element must not inherit a sibling's failure: {records:?}"
    );
    assert_eq!(failure.status, JobStatus::Failed);
    // One verdict per element was requested from the backend, never a
    // base-id expansion.
    let st = backend.state();
    let st = st.lock().unwrap();
    assert!(
        st.poll_args
            .iter()
            .any(|args| args.contains(&"job-1_1".to_string())
                && args.contains(&"job-1_2".to_string())),
        "elements must be polled by their own ids: {:?}",
        st.poll_args
    );
}

/// Ledger RB-06 end-to-end: the real `ClusterExecutor` in Kubernetes
/// mode submits one Indexed Job and settles each element from its own
/// completion index. Before this change the executor was a base-only
/// backend for the driver: the whole array inherited one verdict.
#[cfg(unix)]
#[test]
fn kubernetes_indexed_array_settles_elements_independently() {
    use std::os::unix::fs::PermissionsExt;
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let bin = tempfile::tempdir().unwrap();
    let kubectl = bin.path().join("kubectl");
    std::fs::write(
        &kubectl,
        "#!/bin/bash\n\
             if [ \"$1\" = get ]; then\n\
             echo '1|1|2|0|1|'\n\
             else\n\
             echo 'job.batch/arr-job created'\n\
             fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let executor = Arc::new(
        ClusterExecutor::new(
            ClusterBackend::Kubernetes,
            ClusterJobConfig {
                backend: ClusterBackend::Kubernetes,
                queue: None,
                account: None,
                walltime: None,
                extra_args: Vec::new(),
                name_scope: None,
                volume: None,
            },
        )
        .with_scheduler_dir(bin.path().to_path_buf()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: true,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 2, "both elements settle: {records:?}");
    let completed = records.iter().find(|r| r.rule == "sib_01").unwrap();
    let failed = records.iter().find(|r| r.rule == "sib_02").unwrap();
    assert_eq!(
        completed.status,
        JobStatus::Success,
        "completion index 0 succeeded and must not inherit the sibling's failure: {records:?}"
    );
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(
        completed.exit_code, None,
        "no accounting store: the exit code is unknown, not 0"
    );
    assert_eq!(failed.exit_code, None);
}

/// Issue #1637 re-review: the array command-file rewrite must map BOTH the
/// authored lexical workdir guard and a canonical symlink body path onto the
/// shared-volume mount, with component boundaries.
#[cfg(unix)]
#[test]
fn kubernetes_array_command_files_rewrite_mixed_symlink_workdir_spellings() {
    use std::os::unix::fs::PermissionsExt;
    let fx = setup();
    let real = fx.workdir.path().join("real");
    let proj = real.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let link = fx.workdir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let authored = link.join("proj");
    let canonical = std::fs::canonicalize(&proj).unwrap();
    let run_dir = authored.join(".oxo-flow/runs/test");
    std::fs::create_dir_all(&run_dir).unwrap();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    for sr in plan.rules.values_mut() {
        sr.workdir = authored.clone();
        sr.shell_cmd = format!(
            "cd '{}' && cat {}/data.fa > out.txt",
            authored.display(),
            canonical.display()
        );
        sr.unwrapped_shell_cmd = sr.shell_cmd.clone();
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let bin = tempfile::tempdir().unwrap();
    let kubectl = bin.path().join("kubectl");
    std::fs::write(
        &kubectl,
        "#!/bin/bash\n\
             if [ \"$1\" = get ]; then\n\
             echo '1|1|2|0|1|'\n\
             else\n\
             echo 'job.batch/arr-job created'\n\
             fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o755)).unwrap();
    let executor = Arc::new(
        ClusterExecutor::new(
            ClusterBackend::Kubernetes,
            ClusterJobConfig {
                backend: ClusterBackend::Kubernetes,
                queue: None,
                account: None,
                walltime: None,
                extra_args: Vec::new(),
                name_scope: None,
                volume: Some(crate::config::ClusterVolume {
                    kind: "pvc".into(),
                    claim_name: Some("work".into()),
                    volume_root: Some(link.display().to_string()),
                    ..Default::default()
                }),
            },
        )
        .with_scheduler_dir(bin.path().to_path_buf()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: true,
        },
    );
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: &run_dir,
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    for index in [1, 2] {
        let cmd = std::fs::read_to_string(run_dir.join(format!("jobs/sib/chunk-1/cmd.{index}.sh")))
            .unwrap();
        assert_eq!(
            cmd, "cd '/oxoflow/proj' && cat /oxoflow/proj/data.fa > out.txt",
            "cmd.{index}.sh must map both symlink spellings"
        );
    }
}

/// Issue #1787: a cloud batch array with `[cluster.volume]` must rewrite each
/// per-index command file's folded `cd '<submit-host workdir>'` onto the
/// shared-volume mount, exactly as Kubernetes does — `map_workdir_to_pod`
/// used to answer `None` for every non-Kubernetes backend, so every cloud
/// array element died on `cd` before its first tool.
#[test]
fn cloud_array_command_files_rewrite_workdir_onto_the_volume_mount() {
    use std::os::unix::fs::PermissionsExt;
    let fx = setup();
    let proj = fx.workdir.path().join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let run_dir = proj.join(".oxo-flow/runs/test");
    std::fs::create_dir_all(&run_dir).unwrap();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    for sr in plan.rules.values_mut() {
        sr.workdir = proj.clone();
        sr.shell_cmd = format!("cd '{}' && echo hi > out.txt", proj.display());
        sr.unwrapped_shell_cmd = sr.shell_cmd.clone();
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let bin = tempfile::tempdir().unwrap();
    // `aws batch submit-job` prints the bare id; `describe-jobs` prints one
    // `id|SUCCEEDED` row so the array settles Completed.
    let aws = bin.path().join("aws");
    std::fs::write(
        &aws,
        "#!/bin/bash\n\
             if [ \"$2\" = submit-job ]; then\n\
             echo 'job-arr-1'\n\
             else\n\
             echo 'job-arr-1:0|SUCCEEDED'\n\
             echo 'job-arr-1:1|SUCCEEDED'\n\
             fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&aws, std::fs::Permissions::from_mode(0o755)).unwrap();
    let executor = Arc::new(
        ClusterExecutor::new(
            ClusterBackend::AwsBatch,
            ClusterJobConfig {
                backend: ClusterBackend::AwsBatch,
                queue: Some("q".into()),
                account: Some("jd".into()),
                walltime: None,
                extra_args: Vec::new(),
                name_scope: None,
                volume: Some(crate::config::ClusterVolume {
                    kind: "hostpath".into(),
                    host_path: Some(fx.workdir.path().display().to_string()),
                    mount_root: Some("/oxoflow".into()),
                    ..Default::default()
                }),
            },
        )
        .with_scheduler_dir(bin.path().to_path_buf()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: true,
        },
    );
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: &run_dir,
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    for index in [1, 2] {
        let cmd = std::fs::read_to_string(run_dir.join(format!("jobs/sib/chunk-1/cmd.{index}.sh")))
            .unwrap();
        assert_eq!(
            cmd, "cd '/oxoflow/proj' && echo hi > out.txt",
            "cmd.{index}.sh must fold the cloud array command onto the mount"
        );
    }
    let spec = std::fs::read_to_string(run_dir.join("jobs/sib/chunk-1/job.sh")).unwrap();
    assert!(
        spec.contains("/oxoflow/proj/.oxo-flow/runs/test/jobs/sib/chunk-1"),
        "cloud array dispatch must read cmd files from the mount:\n{spec}"
    );
}

#[test]
fn blind_unknown_jobs_settle_as_failed_instead_of_polling_forever() {
    // Issue #244: on a cluster without slurmdbd the live queue empties,
    // the accounting store knows nothing, and settlement polled
    // forever. After UNKNOWN_SETTLE_ROUNDS blind rounds the driver
    // settles the job as Failed with exit code unavailable.
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("solo", 0)]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Unknown));
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 1,
            max_array_size: 0,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: None, // NO timeout: only the guard ends this
            unknown_settle_grace: std::time::Duration::from_millis(0),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .expect("the blind-settlement guard must end the run");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, JobStatus::Failed);
    assert_eq!(records[0].exit_code, None, "exit code is unknown, not 0");
}

#[test]
fn cancel_inflight_cancels_array_elements_by_base_id() {
    // H4: qdel/bkill must receive the array base id, not {base}_{index}.
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Running));
    let d = BackendDriver::new(backend.clone(), DriverConfig::default());
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.cancel_inflight(&[
            (
                "arr_1".to_string(),
                "sib_01".to_string(),
                Some("arr".to_string()),
            ),
            (
                "arr_2".to_string(),
                "sib_02".to_string(),
                Some("arr".to_string()),
            ),
            ("plain-9".to_string(), "solo".to_string(), None),
        ]))
        .unwrap();
    let st = backend.state();
    let st = st.lock().unwrap();
    assert_eq!(st.cancelled, vec!["arr".to_string(), "plain-9".to_string()]);
}

#[test]
fn max_submitted_binds_per_submission_not_per_rule() {
    // H5: a multi-chunk batch must not overshoot the cap mid-rule.
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 4); // 2 chunks at size 2
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Running));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 1,
            max_array_size: 2,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: Some(std::time::Duration::from_millis(300)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    assert!(err.to_string().contains("poll timeout"));
    let st = backend.state();
    let st = st.lock().unwrap();
    assert_eq!(
        st.submit_count, 1,
        "the cap binds per submission: only chunk-1 may submit"
    );
}

/// One `(rule, job_id, array_base)` submit-hook observation.
type SubmitObservation = (String, String, Option<String>);

#[test]
fn on_submit_hook_records_every_accepted_job() {
    // H6: submit-time checkpoint recording sees each accepted job.
    // Issue #1427: an array element also carries its base id, the handle
    // a scheduler that reports arrays only by base polls/cancels.
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let seen: Arc<std::sync::Mutex<Vec<SubmitObservation>>> =
        Arc::new(std::sync::Mutex::new(vec![]));
    let hook_seen = seen.clone();
    let on_submit =
        move |rule: String,
              job: String,
              array_base: Option<String>,
              _placement: Option<crate::placement::PlacementDecision>| {
            let seen = hook_seen.clone();
            Box::pin(async move {
                seen.lock().unwrap().push((rule, job, array_base));
                Ok(())
            })
                as std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
        };
    let executor = Arc::new(
        ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(fixtures_dir())
            .with_env("MOCK_SCHEDULER_DIR", &fx._state.path().to_string_lossy()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(20),
            poll_timeout: Some(std::time::Duration::from_secs(30)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: Some(Box::new(on_submit)),
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.len(),
        2,
        "every accepted job must hit the hook: {seen:?}"
    );
    for (rule, job, base) in seen.iter() {
        assert!(!job.is_empty(), "the hook must carry the element id");
        assert_eq!(
            base.as_deref(),
            job.rsplit_once('_').map(|(b, _)| b),
            "an array element's hook record must carry its base id ({rule})"
        );
    }
}

// ─── cluster-path audit findings ───────────────────────────────────────

#[test]
fn same_dependencies_ignores_order() {
    // The dependency list is assembled from DAG edges + depends_on, so
    // two instances of one template can carry the same producers in a
    // different order — and must still group.
    let a = vec!["prep".to_string(), "qc".to_string()];
    let b = vec!["qc".to_string(), "prep".to_string()];
    assert!(same_dependencies(&a, &b));
    assert!(!same_dependencies(&a, &["prep".to_string()]));
    assert!(!same_dependencies(
        &a,
        &["prep".to_string(), "other".to_string()]
    ));
}

#[test]
fn array_elements_count_against_the_in_flight_cap() {
    // G8: a single array could blow past max_submitted — 900 elements
    // under a cap of 50 all left the door in one submission. The chunk
    // is now cut to the slots that actually remain.
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 6);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Running));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 3,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_millis(300)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    assert!(err.to_string().contains("poll timeout"));
    let st = backend.state();
    let st = st.lock().unwrap();
    assert_eq!(
        st.array_sizes,
        vec![3],
        "the array must be trimmed to the remaining in-flight quota"
    );
    let submitted = events(&fx).iter().filter(|e| e["t"] == "SUBMITTED").count();
    assert_eq!(submitted, 3, "never more jobs in flight than the cap");
}

#[test]
fn second_level_fanout_still_groups_into_one_array() {
    // G7: instances whose dependency LISTS differ only in order were
    // never grouped, so every array below the top level submitted one
    // job per sample.
    let fx = setup();
    let mut plan = sibling_plan(fx.workdir.path(), 2);
    // Same producers, different discovery order.
    for (name, deps) in [
        ("sib_01", vec!["prep", "qc"]),
        ("sib_02", vec!["qc", "prep"]),
    ] {
        plan.rules.get_mut(name).unwrap().dependencies =
            deps.into_iter().map(String::from).collect();
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Running));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_millis(200)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let st = backend.state();
    let st = st.lock().unwrap();
    assert_eq!(st.array_sizes, vec![2], "equal dependency SETS group");
}

/// Run the driver until the mock backend has been polled `min_polls` times,
/// then cancel it and return the terminal error. The PENDING heartbeat
/// cadence is a fixed number of poll rounds, not a wall-clock budget, so
/// driving to a round count keeps the test independent of runner load
/// (issue #1909).
fn run_until_polled_then_cancel(
    backend: &Arc<MockBackend>,
    mut plan: ScheduledPlan,
    to_run: HashSet<String>,
    run_dir: PathBuf,
    driver: BackendDriver,
    cancel_tx: tokio::sync::watch::Sender<Option<CancelSignal>>,
    min_polls: u32,
) -> OxoFlowError {
    let state = backend.state();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(async move {
            // `d.run` borrows a non-Send watch guard across an await, so it
            // cannot be `tokio::spawn`ed; drive it and the poll watcher in
            // one task with `select!`.
            let mut run = std::pin::pin!(driver.run(
                &mut plan,
                &to_run,
                DriverOptions {
                    run_dir: &run_dir,
                    on_checkpoint: None,
                    merge: None,
                    output_pattern: None,
                    sensitive_values: &[],
                    on_submit: None,
                    on_settle: None,
                    cost_gate: None,
                    when_gate: None,
                },
            ));
            let polled = async {
                let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
                loop {
                    let polls = state.lock().unwrap().poll_args.len();
                    if polls >= min_polls as usize {
                        break;
                    }
                    assert!(
                        tokio::time::Instant::now() < deadline,
                        "driver polled {polls} times in 30s, wanted {min_polls}"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                }
            };
            tokio::select! {
                result = run.as_mut() => match result {
                    Ok(_) => panic!("driver finished before the cancel signal was sent"),
                    Err(e) => panic!("driver failed before the cancel signal was sent: {e}"),
                },
                () = polled => {}
            }
            cancel_tx
                .send(Some(CancelSignal {
                    signal_name: "SIGTERM",
                    signum: 15,
                }))
                .unwrap();
            tokio::time::timeout(std::time::Duration::from_secs(30), run.as_mut())
                .await
                .expect("driver must stop after the cancel signal")
                .unwrap_err()
        })
}

#[test]
fn pending_jobs_report_a_heartbeat() {
    // G4: a job parked in PENDING was completely silent — a full
    // partition was indistinguishable from a hung driver.
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 1);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Pending));
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None::<CancelSignal>);
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 1,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(1),
            // No wall-clock deadline: the heartbeat fires after a fixed
            // number of poll rounds, which a loaded runner can stretch
            // past any wall-clock budget (issue #1909).
            poll_timeout: None,
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: Some(cancel_rx),
            keep_going: false,
        },
    );
    let err = run_until_polled_then_cancel(
        &backend,
        plan.clone(),
        to_run.clone(),
        fx.run_dir.path().to_path_buf(),
        d,
        cancel_tx,
        super::PENDING_HEARTBEAT_ROUNDS + 1,
    );
    assert!(
        matches!(err, OxoFlowError::Cancelled { .. }),
        "expected a cancelled run, got: {err}"
    );
    let waiting = events(&fx)
        .iter()
        .filter(|e| e["t"] == "WAITING")
        .cloned()
        .collect::<Vec<_>>();
    assert!(
        !waiting.is_empty(),
        "a parked job must produce WAITING heartbeats"
    );
    assert!(
        waiting.iter().all(|e| e["rule"] == "sib_01"
            && e["reason"]
                .as_str()
                .is_some_and(|r| r.starts_with("pending for "))),
        "heartbeats name the rule and the wait: {waiting:?}"
    );
    // Running jobs stay silent: a job that is working needs no nudge.
    let running = Arc::new(MockBackend::new(true, BackendJobStatus::Running));
    let fx2 = setup();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None::<CancelSignal>);
    let d = BackendDriver::new(
        running.clone(),
        DriverConfig {
            max_submitted: 1,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: None,
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: Some(cancel_rx),
            keep_going: false,
        },
    );
    let err = run_until_polled_then_cancel(
        &running,
        plan,
        to_run,
        fx2.run_dir.path().to_path_buf(),
        d,
        cancel_tx,
        super::PENDING_HEARTBEAT_ROUNDS + 1,
    );
    assert!(
        matches!(err, OxoFlowError::Cancelled { .. }),
        "expected a cancelled run, got: {err}"
    );
    assert!(
        !events(&fx2).iter().any(|e| e["t"] == "WAITING"),
        "a RUNNING job must not emit WAITING heartbeats"
    );
}

#[test]
fn array_job_is_named_after_the_template() {
    // P7-12: the array presented itself under whichever instance sorted
    // first, so squeue/sacct reported a job named after one arbitrary
    // sample.
    let fx = setup();
    let wf_toml = r#"
[workflow]
name = "arr"
version = "1.0.0"

[[values]]
name = "assembler"
values = ["spades", "megahit"]

[[rules]]
name = "asm"
output = ["out/{assembler}.txt"]
shell = "echo asm > out/{assembler}.txt"
"#;
    let wf = fx.workdir.path().join("arr.oxoflow");
    std::fs::write(&wf, wf_toml).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let mut plan = ScheduledPlan::build(
        &config,
        &dag,
        fx.workdir.path(),
        &EnvironmentResolver::new(),
        &std::collections::HashMap::new(),
    )
    .unwrap();
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let executor = Arc::new(
        ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(fixtures_dir())
            .with_env("MOCK_SCHEDULER_DIR", &fx._state.path().to_string_lossy()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: Some(std::time::Duration::from_secs(30)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    let job_sh =
        std::fs::read_to_string(fx.run_dir.path().join("jobs/asm/chunk-1/job.sh")).unwrap();
    assert!(
        job_sh.contains("#SBATCH --job-name=asm\n"),
        "the array must be named after the template: {job_sh}"
    );
    assert!(
        !job_sh.contains("--job-name=asm_assembler"),
        "no instance name may leak into the array job name: {job_sh}"
    );
}

/// A cancel signal mid-flight cancels every in-flight job (BASE ids for
/// arrays) and returns a [`OxoFlowError::Cancelled`] carrying the
/// interrupted records instead of an unreachable success value.
#[test]
fn cancel_signal_cancels_inflight_and_returns_cancelled_error() {
    let fx = setup();
    let mut plan = chain_plan(fx.workdir.path(), &[("only", "echo ok", "out.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Running));
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None::<super::CancelSignal>);
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: Some(cancel_rx),
            keep_going: false,
        },
    );
    cancel_tx
        .send(Some(super::CancelSignal {
            signal_name: "SIGINT",
            signum: 2,
        }))
        .unwrap();
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    let OxoFlowError::Cancelled {
        message,
        records,
        signal_name,
        exit_code,
    } = &err
    else {
        panic!("expected OxoFlowError::Cancelled, got: {err}");
    };
    assert_eq!(signal_name, "SIGINT");
    assert_eq!(*exit_code, 130);
    assert!(message.contains("interrupted by SIGINT"));
    assert_eq!(records.len(), 1);
    let rec = &records[0];
    assert_eq!(rec.rule, "only");
    assert_eq!(rec.status, JobStatus::Failed);
    assert_eq!(rec.signal, Some(2));
    assert_eq!(rec.skip_reason.as_deref(), Some("interrupted by SIGINT"));
    assert_eq!(rec.exit_code, None);
    assert!(rec.enqueued_at.is_some());
    assert!(rec.started_at.is_some());
    assert!(rec.finished_at.is_some());
    // The in-flight job was actually cancelled at the scheduler.
    let state = backend.state();
    let state = state.lock().unwrap();
    assert_eq!(state.submit_count, 1);
    assert_eq!(state.cancelled, vec!["job-1"]);
    // status.json + events.jsonl record the interruption.
    let status = std::fs::read_to_string(fx.run_dir.path().join("jobs/only/status.json")).unwrap();
    assert!(status.contains(r#""state":"FAILED""#));
    let events = std::fs::read_to_string(fx.run_dir.path().join("events.jsonl")).unwrap();
    assert!(events.contains(r#""t":"FAILED""#));
    assert!(events.contains("interrupted by SIGINT"));
}

/// With no signal wired the cancel check is inert: the driver runs to
/// completion as before.
#[test]
fn cancel_channel_absent_runs_to_completion() {
    let fx = setup();
    let mut plan = chain_plan(fx.workdir.path(), &[("only", "echo ok", "out.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, JobStatus::Success);
    assert!(backend.state().lock().unwrap().cancelled.is_empty());
}

// ─── issue #1120 / RB-12: HPC secret injection via a private env file ──

/// Recursively walk `dir` and return the first file whose raw bytes
/// contain `marker` (issue #1258). Reads every file as BYTES so binary
/// artifacts — checkpoints, scheduler wire files, archives — are covered
/// too, not only the text scripts a hand-written `!contains` check would
/// reach. Symlinks are not followed; the walk is iterative so a deep tree
/// cannot overflow the stack.
fn find_marker_in_tree(dir: &Path, marker: &str) -> Option<PathBuf> {
    let needle = marker.as_bytes();
    if needle.is_empty() {
        return None;
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(path) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                for entry in entries.flatten() {
                    stack.push(entry.path());
                }
            }
        } else if meta.is_file()
            && let Ok(bytes) = std::fs::read(&path)
            && bytes.windows(needle.len()).any(|w| w == needle)
        {
            return Some(path);
        }
    }
    None
}

/// Assert `marker` is recoverable from nowhere under `dir`, naming the
/// offending path when it is. The single scanner the RB-12 recoverability
/// tests (issue #1258) funnel through — a walk of the WHOLE run directory
/// catches artifacts a per-file assertion would miss.
fn assert_marker_absent(dir: &Path, marker: &str, what: &str) {
    if let Some(hit) = find_marker_in_tree(dir, marker) {
        panic!(
            "{what}: marker `{marker}` is recoverable from {}",
            hit.display()
        );
    }
}

/// A single-rule HPC plan whose command embeds a `sensitive = true`
/// value, routed before the wrapper (the production ordering).
fn secret_plan(workdir: &Path, sentinel: &str, shell: &str, output: &str) -> ScheduledPlan {
    let wf_toml =
        String::from("[workflow]\nname = \"secrets\"\n[[rules]]\nname = \"leak_probe\"\n")
            + &format!("shell = \"{shell}\"\noutput = [\"{output}\"]\n");
    let wf = workdir.join("secrets.oxoflow");
    std::fs::write(&wf, wf_toml).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    ScheduledPlan::build_with_sensitive(
        &config,
        &dag,
        workdir,
        &EnvironmentResolver::new(),
        &HashMap::from([("config.api_token".to_string(), sentinel.to_string())]),
        &[sentinel.to_string()],
    )
    .unwrap()
}

/// Sentinel regression (ledger RB-12): an HPC job's scheduler-visible
/// script carries only the `OXO_FLOW_SENSITIVE_0` reference plus the
/// path of a `0o600` env file the shell sources. The value reaches the
/// command (proved by the output), and the env file is removed when the
/// driver observes the job terminal.
#[test]
fn hpc_secret_never_reaches_the_script_and_is_removed_on_settle() {
    let sentinel = "SENTINEL_SECRET_VALUE_A1H";
    let fx = setup();
    let (d, _) = driver(&fx);
    let mut plan = secret_plan(
        fx.workdir.path(),
        sentinel,
        "mkdir -p out && printf '%s' '{config.api_token}' > out/token.txt",
        "out/token.txt",
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[sentinel.to_string()],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, JobStatus::Success);

    // The value reached the command through the env file.
    let token = std::fs::read_to_string(fx.workdir.path().join("out/token.txt")).unwrap();
    assert_eq!(
        token, sentinel,
        "the routed variable must expand to the value"
    );

    // The driver's script carries the reference and the env-file path,
    // never the value.
    let job_dir = fx.run_dir.path().join("jobs/leak_probe");
    let script = std::fs::read_to_string(job_dir.join("job.sh")).unwrap();
    assert!(
        !script.contains(sentinel),
        "sentinel leaked into the HPC job script: {script}"
    );
    assert!(
        script.contains("${OXO_FLOW_SENSITIVE_0}"),
        "the script must carry the routed reference: {script}"
    );
    assert!(
        script.contains("secrets.env"),
        "the script must source the private env file: {script}"
    );

    // The scheduler's own copy of the script is equally clean.
    let sched_script = std::fs::read_to_string(fx._state.path().join("jobs/1/job.sh")).unwrap();
    assert!(
        !sched_script.contains(sentinel),
        "sentinel leaked into the scheduler's script copy: {sched_script}"
    );

    // The env file is gone once the job is terminal.
    assert!(
        !job_dir
            .join(crate::backend::SENSITIVE_ENV_FILE_NAME)
            .exists(),
        "the secret env file must not outlive the job"
    );

    // Records and status never carry the value either.
    let status = std::fs::read_to_string(job_dir.join("status.json")).unwrap();
    assert!(
        !status.contains(sentinel),
        "sentinel leaked into status.json"
    );
    let events = std::fs::read_to_string(fx.run_dir.path().join("events.jsonl")).unwrap();
    assert!(
        !events.contains(sentinel),
        "sentinel leaked into events.jsonl"
    );
}

/// Cancellation path (ledger RB-12): the env file is swept when the run
/// ends, and neither the script nor the scheduler's copy carries the
/// value.
#[test]
fn cancelled_hpc_job_leaves_no_recoverable_secret() {
    let sentinel = "SENTINEL_CANCELLED_VALUE_K7";
    let fx = setup();
    let mut plan = secret_plan(
        fx.workdir.path(),
        sentinel,
        "mkdir -p out && test -n '{config.api_token}' && touch out/started && sleep 30",
        "out/started",
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None::<CancelSignal>);
    let executor = Arc::new(
        ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(fixtures_dir())
            .with_env("MOCK_SCHEDULER_DIR", &fx._state.path().to_string_lossy()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: Some(std::time::Duration::from_secs(30)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: Some(cancel_rx),
            keep_going: false,
        },
    );
    // Give the driver time to submit and start the job, then interrupt.
    let signaller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        cancel_tx
            .send(Some(CancelSignal {
                signal_name: "SIGINT",
                signum: 2,
            }))
            .unwrap();
    });
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[sentinel.to_string()],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    signaller.join().unwrap();
    assert!(
        matches!(err, OxoFlowError::Cancelled { .. }),
        "expected an interrupt, got: {err}"
    );

    let job_dir = fx.run_dir.path().join("jobs/leak_probe");
    let script = std::fs::read_to_string(job_dir.join("job.sh")).unwrap();
    assert!(
        !script.contains(sentinel),
        "sentinel leaked into job.sh: {script}"
    );
    assert!(
        !job_dir
            .join(crate::backend::SENSITIVE_ENV_FILE_NAME)
            .exists(),
        "the secret env file must be swept on the cancel path"
    );
    let sched = std::fs::read_to_string(fx._state.path().join("jobs/1/job.sh")).unwrap();
    assert!(
        !sched.contains(sentinel),
        "sentinel leaked into the scheduler's script copy: {sched}"
    );
    let status = std::fs::read_to_string(job_dir.join("status.json")).unwrap();
    assert!(
        !status.contains(sentinel),
        "sentinel leaked into status.json"
    );
}

/// Restart path (ledger RB-12): a run directory left behind by a killed
/// driver may hold an env file; the next driver sweeps it before any
/// submission, so a resume never leaves a recoverable value.
#[test]
fn driver_startup_sweeps_stale_secret_env_files() {
    let fx = setup();
    let stale_dir = fx.run_dir.path().join("jobs/stale_rule");
    std::fs::create_dir_all(&stale_dir).unwrap();
    let stale = stale_dir.join(crate::backend::SENSITIVE_ENV_FILE_NAME);
    std::fs::write(&stale, "export OXO_FLOW_SENSITIVE_0='stale-secret'\n").unwrap();

    let (d, _) = driver(&fx);
    let mut plan = chain_plan(fx.workdir.path(), &[("only", "echo ok", "ok.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert!(
        !stale.exists(),
        "a stale secret env file must be removed by the startup sweep"
    );
}

/// Array path (ledger RB-12): one env file per chunk, sourced by every
/// per-index command file, removed once the whole array settles.
#[test]
fn hpc_array_chunk_secret_env_file_is_sourced_and_removed() {
    let sentinel = "SENTINEL_ARRAY_VALUE_P2";
    let fx = setup();
    let (d, _) = driver(&fx);
    let wf_toml = r#"
[workflow]
name = "secret-array"
[[values]]
name = "assembler"
values = ["spades", "megahit"]
[[rules]]
name = "asm"
output = ["out/{assembler}.txt"]
shell = "mkdir -p out && printf '%s' '{config.api_token}' > out/{assembler}.txt"
"#;
    let wf = fx.workdir.path().join("arr.oxoflow");
    std::fs::write(&wf, wf_toml).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let mut plan = ScheduledPlan::build_with_sensitive(
        &config,
        &dag,
        fx.workdir.path(),
        &EnvironmentResolver::new(),
        &HashMap::from([("config.api_token".to_string(), sentinel.to_string())]),
        &[sentinel.to_string()],
    )
    .unwrap();
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[sentinel.to_string()],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 2);
    assert!(records.iter().all(|r| r.status == JobStatus::Success));

    // Both elements received the value through the shared env file.
    for assembler in ["spades", "megahit"] {
        let out = std::fs::read_to_string(fx.workdir.path().join(format!("out/{assembler}.txt")))
            .unwrap();
        assert_eq!(out, sentinel);
    }

    let chunk_dir = fx.run_dir.path().join("jobs/asm/chunk-1");
    let job_sh = std::fs::read_to_string(chunk_dir.join("job.sh")).unwrap();
    assert!(
        !job_sh.contains(sentinel),
        "sentinel leaked into the array script"
    );
    for index in [1, 2] {
        let cmd = std::fs::read_to_string(chunk_dir.join(format!("cmd.{index}.sh"))).unwrap();
        assert!(
            !cmd.contains(sentinel),
            "sentinel leaked into cmd.{index}.sh: {cmd}"
        );
        assert!(
            cmd.contains("secrets.env"),
            "the per-index command must source the private env file: {cmd}"
        );
        assert!(
            cmd.contains("${OXO_FLOW_SENSITIVE_0}"),
            "the per-index command must carry the routed reference: {cmd}"
        );
    }
    assert!(
        !chunk_dir
            .join(crate::backend::SENSITIVE_ENV_FILE_NAME)
            .exists(),
        "the array's env file must be removed once every element settled"
    );
    let sched = std::fs::read_to_string(fx._state.path().join("jobs/1_1/job.sh")).unwrap();
    assert!(
        !sched.contains(sentinel),
        "sentinel leaked into the scheduler's array script copy: {sched}"
    );
}

/// Issue #1582: each array element's `{log}` parent is expanded from its own
/// wildcard values and created before the element's command runs.
#[test]
fn hpc_array_per_index_creates_nested_log_parent_for_each_wildcard_value() {
    let fx = setup();
    let (d, _) = driver(&fx);
    let wf_toml = r#"
[workflow]
name = "log-array"
[[values]]
name = "assembler"
values = ["spades", "megahit"]
[[rules]]
name = "asm"
output = ["out/{assembler}.txt"]
log = "logs/tools/{assembler}/run.log"
shell = "printf ok > out/{assembler}.txt 2> {log}"
"#;
    let wf = fx.workdir.path().join("arrlog.oxoflow");
    std::fs::write(&wf, wf_toml).unwrap();
    let mut config = WorkflowConfig::from_file(&wf).unwrap();
    config.apply_defaults();
    config.expand_wildcards().unwrap();
    let dag = WorkflowDag::from_rules(&config.rules).unwrap();
    let mut plan = ScheduledPlan::build_with_sensitive(
        &config,
        &dag,
        fx.workdir.path(),
        &EnvironmentResolver::new(),
        &HashMap::new(),
        &[],
    )
    .unwrap();
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                output_pattern: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 2);
    let chunk_dir = fx.run_dir.path().join("jobs/asm/chunk-1");
    let mut commands = Vec::new();
    for index in [1, 2] {
        let cmd = std::fs::read_to_string(chunk_dir.join(format!("cmd.{index}.sh"))).unwrap();
        assert_eq!(
            cmd.matches("mkdir -p 'logs/tools/").count(),
            1,
            "cmd.{index}.sh must create the log parent exactly once: {cmd}"
        );
        commands.push(cmd);
    }
    let joined = commands.join("\n");
    for assembler in ["spades", "megahit"] {
        assert!(
            joined.contains(&format!("mkdir -p 'logs/tools/{assembler}'")),
            "array element {assembler} must create its own nested log parent: {joined}"
        );
    }
}

/// Artifact inspection (ledger RB-12, issue #1258): after a normal HPC
/// run, the sentinel is recoverable from NOWHERE in the run directory or
/// the scheduler's own state directory — checked by recursively reading
/// every file as bytes, so a stray copy in any artifact (job script,
/// status, events, checkpoint, scheduler wire file) fails the test with
/// the offending path named. This is the exit-evidence bullet RB-12 was
/// still missing: "artifact inspection ... prove no secret is recoverable",
/// not a per-file `!contains` on the files the author happened to think of.
#[test]
fn inspected_run_tree_holds_no_recoverable_secret() {
    let sentinel = "SENTINEL_INSPECTED_VALUE_N5W";
    let fx = setup();
    let (d, _) = driver(&fx);
    let mut plan = secret_plan(
        fx.workdir.path(),
        sentinel,
        "mkdir -p out && printf '%s' '{config.api_token}' > out/token.txt",
        "out/token.txt",
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[sentinel.to_string()],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, JobStatus::Success);

    // The route is still real: the value reached the command.
    let token = std::fs::read_to_string(fx.workdir.path().join("out/token.txt")).unwrap();
    assert_eq!(token, sentinel);

    // Whole-tree inspection, not a chosen-file list.
    assert_marker_absent(fx.run_dir.path(), sentinel, "run directory after success");
    assert_marker_absent(fx._state.path(), sentinel, "mock scheduler state");

    // The container-wrapper and cloud-adapter renderers are covered by
    // this same value-absence contract in `crate::backend::mod.rs`
    // (`build_with_sensitive_routes_before_the_container_wrapper` and the
    // cloud-body tests): the wrapper forwards the reference by NAME only.
    // The one deliberate exception is a literal docker bind-mount whose
    // SOURCE PATH contains the value (issue #1177) — a bind mount cannot
    // be expressed without the runtime seeing the path; that is the
    // documented docker-only caveat, not a regression. Those are unit
    // renderer tests; the live end-to-end campaign is CL-05 / #1158.
}

/// Restart path (ledger RB-12, issue #1258): a run directory left behind
/// by a killed driver holds a populated env file AND a checkpoint; the
/// next driver sweeps the stale secret before any submission, and the
/// whole tree is value-free afterwards.
#[test]
fn restarted_run_tree_sweeps_seeded_secret_and_checkpoint() {
    let stale_secret = "SENTINEL_STALE_VALUE_R8Q";
    let fresh_secret = "SENTINEL_FRESH_VALUE_T2K";
    let fx = setup();

    // Simulate the crashed predecessor: a populated env file (the ONLY
    // artifact the route ever puts the value into) plus the checkpoint it
    // left behind, under the same run directory the new driver reuses.
    // The checkpoint is seeded with ordinary state — the real checkpoint
    // never carries the routed value, and this test must not manufacture a
    // leak the engine cannot produce.
    // The predecessor dir uses a rule name the fresh plan does NOT touch.
    // If both shared `jobs/leak_probe/`, the fresh run would overwrite this
    // very path and its own settle would remove it, so the test would pass
    // even with the startup sweep deleted — proving nothing.
    let stale_dir = fx.run_dir.path().join("jobs/stale_leak_probe");
    std::fs::create_dir_all(&stale_dir).unwrap();
    std::fs::write(
        stale_dir.join(crate::backend::SENSITIVE_ENV_FILE_NAME),
        format!("export OXO_FLOW_SENSITIVE_0='{stale_secret}'\n"),
    )
    .unwrap();
    std::fs::write(
        fx.run_dir.path().join("checkpoint.json"),
        "{\"rules\":{\"leak_probe\":{\"status\":\"Running\"}}}\n",
    )
    .unwrap();

    // The restart re-runs the rule with a fresh sentinel; the driver's
    // startup sweep must remove the predecessor's env file first.
    let (d, _) = driver(&fx);
    let mut plan = secret_plan(
        fx.workdir.path(),
        fresh_secret,
        "mkdir -p out && printf '%s' '{config.api_token}' > out/token.txt",
        "out/token.txt",
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();

    // Observe the tree MID-RUN. A post-run assertion cannot tell the
    // startup sweep (driver.rs:365) from the end-of-run backstop
    // (driver.rs:367): both walk `jobs/` and remove `secrets.env`, and
    // both finish before `run()` returns, so either one alone would
    // satisfy it. The submit hook fires after the startup sweep and while
    // the run is still live — a stale file still present at submit proves
    // the startup sweep failed.
    let stale_probe = stale_dir.join(crate::backend::SENSITIVE_ENV_FILE_NAME);
    let seen_at_submit: Arc<std::sync::Mutex<Option<bool>>> = Arc::new(std::sync::Mutex::new(None));
    let probe_slot = seen_at_submit.clone();
    let on_submit =
        move |_rule: String,
              _job: String,
              _base: Option<String>,
              _placement: Option<crate::placement::PlacementDecision>| {
            let path = stale_probe.clone();
            let slot = probe_slot.clone();
            Box::pin(async move {
                *slot.lock().unwrap() = Some(path.exists());
                Ok(())
            })
                as std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
        };

    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[fresh_secret.to_string()],
                on_submit: Some(Box::new(on_submit)),
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, JobStatus::Success);

    // Neither the predecessor's stale value nor the new value survives
    // anywhere in the reused tree. The sweep removes only `secrets.env`
    // files; the seeded checkpoint is never deleted, but it is value-free
    // by construction, so the whole-tree walk finds nothing.
    assert_marker_absent(fx.run_dir.path(), stale_secret, "restarted run tree");
    assert_marker_absent(fx.run_dir.path(), fresh_secret, "restarted run tree");

    // The load-bearing assertion: the predecessor's env file was already
    // gone when the new job was submitted — the startup sweep removed it,
    // not the end-of-run backstop.
    assert_eq!(
        *seen_at_submit.lock().unwrap(),
        Some(false),
        "the predecessor's env file must already be gone at submission time"
    );
    assert!(
        !stale_dir
            .join(crate::backend::SENSITIVE_ENV_FILE_NAME)
            .exists(),
        "the predecessor's env file must be swept before resubmission"
    );
}

/// Cancellation path, whole-tree form (ledger RB-12, issue #1258):
/// interrupt a live job and prove the value is recoverable from nowhere
/// — not only the script and env file the narrower cancel test checks.
#[test]
fn cancelled_run_tree_holds_no_recoverable_secret() {
    let sentinel = "SENTINEL_CANCEL_TREE_VALUE_B4M";
    let fx = setup();
    let mut plan = secret_plan(
        fx.workdir.path(),
        sentinel,
        "mkdir -p out && test -n '{config.api_token}' && touch out/started && sleep 30",
        "out/started",
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None::<CancelSignal>);
    let executor = Arc::new(
        ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(fixtures_dir())
            .with_env("MOCK_SCHEDULER_DIR", &fx._state.path().to_string_lossy()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(10),
            poll_timeout: Some(std::time::Duration::from_secs(30)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: Some(cancel_rx),
            keep_going: false,
        },
    );
    let signaller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        cancel_tx
            .send(Some(CancelSignal {
                signal_name: "SIGINT",
                signum: 2,
            }))
            .unwrap();
    });
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[sentinel.to_string()],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    signaller.join().unwrap();
    assert!(
        matches!(err, OxoFlowError::Cancelled { .. }),
        "expected an interrupt, got: {err}"
    );

    assert_marker_absent(fx.run_dir.path(), sentinel, "cancelled run tree");
    assert_marker_absent(
        fx._state.path(),
        sentinel,
        "mock scheduler state after cancel",
    );
}

/// Issue #1581 review (finding 3): the driver output_pattern hook's success
/// path merges the discovered instances and schedules them in a later round.
#[test]
fn output_pattern_hook_success_merges_and_submits_new_instances() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let fx = setup();
    let mut plan = chain_plan(fx.workdir.path(), &[("split", "echo ok", "split.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let output_pattern: OutputPatternHook<'_> = Box::new(move |rule: String| {
        Box::pin(async move {
            if rule == "split" {
                Ok(vec!["consumer_1".to_string()])
            } else {
                Ok(Vec::new())
            }
        })
    });
    let merge_calls = Arc::new(AtomicUsize::new(0));
    let merge_counter = merge_calls.clone();
    let merge: PlanMerge<'_> = Box::new(move |plan: &mut ScheduledPlan, new_names: &[String]| {
        merge_counter.fetch_add(1, Ordering::SeqCst);
        let template = plan
            .rules
            .get("split")
            .cloned()
            .ok_or_else(|| OxoFlowError::Config {
                message: "split missing from plan".into(),
            })?;
        for name in new_names {
            let mut sr = template.clone();
            sr.rule.name = name.clone();
            sr.template = name.clone();
            sr.dependencies = Vec::new();
            plan.order.push(name.clone());
            plan.rules.insert(name.clone(), sr);
        }
        Ok(())
    });
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: Some(merge),
                output_pattern: Some(output_pattern),
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert_eq!(merge_calls.load(Ordering::SeqCst), 1);
    let status: HashMap<&str, JobStatus> = records
        .iter()
        .map(|r| (r.rule.as_str(), r.status))
        .collect();
    assert_eq!(status["split"], JobStatus::Success);
    assert_eq!(status["consumer_1"], JobStatus::Success);
    assert_eq!(backend.state().lock().unwrap().submit_count, 2);
}

/// Issue #1581 review (finding 3): discovered instances with no merge hook
/// configured are a terminal error (never silent drops).
#[test]
fn output_pattern_hook_missing_merge_is_an_error() {
    let fx = setup();
    let mut plan = chain_plan(fx.workdir.path(), &[("split", "echo ok", "split.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let output_pattern: OutputPatternHook<'_> = Box::new(move |rule: String| {
        Box::pin(async move {
            if rule == "split" {
                Ok(vec!["consumer_1".to_string()])
            } else {
                Ok(Vec::new())
            }
        })
    });
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: Some(output_pattern),
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    assert!(
        err.to_string().contains(
            "output_pattern discovery produced new instances but no merge hook is configured"
        ),
        "unexpected error: {err}"
    );
    assert_eq!(backend.state().lock().unwrap().submit_count, 1);
}

/// Issue #1581 review (finding 3): a zero-discovery/hook `Ok(vec![])` result
/// leaves the producer successful and never invokes merge.
#[test]
fn output_pattern_hook_no_new_instances_keeps_rule_success() {
    let fx = setup();
    let mut plan = chain_plan(fx.workdir.path(), &[("split", "echo ok", "split.txt")]);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(1),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let output_pattern: OutputPatternHook<'_> =
        Box::new(move |_rule: String| Box::pin(async move { Ok(Vec::new()) }));
    let merge_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let merge_flag = merge_called.clone();
    let merge: PlanMerge<'_> = Box::new(move |_plan: &mut ScheduledPlan, _names: &[String]| {
        merge_flag.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    });
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: Some(merge),
                output_pattern: Some(output_pattern),
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    assert!(!merge_called.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].status, JobStatus::Success);
}

/// Issue #1581 review (finding 1): a required producer whose output_pattern
/// discovery hook fails is a rule failure — it records a synthetic Failed
/// record carrying the discovery error, and (without --keep-going) cancels
/// in-flight siblings exactly like the normal Failed arm.
fn output_pattern_hook_error_with_inflight_sibling(keep_going: bool) -> (Vec<JobRecord>, bool) {
    let fx = setup();
    let (d, _) = driver_with(&fx, keep_going);
    let release = fx.workdir.path().join("RELEASE");
    let slow_out = fx.workdir.path().join("slow.txt");
    let mut plan = priority_plan(fx.workdir.path(), &[("bad", 0), ("slow", 0)]);
    for (name, sr) in plan.rules.iter_mut() {
        sr.shell_cmd = if name == "bad" {
            "true".to_string()
        } else {
            format!(
                "for _ in $(seq 1 600); do if [ -f '{release}' ]; then break; fi; \
                     sleep 0.05; done; echo done > '{slow_out}'",
                release = release.display(),
                slow_out = slow_out.display(),
            )
        };
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let output_pattern: OutputPatternHook<'_> = Box::new(move |rule: String| {
        Box::pin(async move {
            if rule == "bad" {
                Err(OxoFlowError::Config {
                    message: "injected discovery scan failure".into(),
                })
            } else {
                Ok(Vec::new())
            }
        })
    });
    let on_settle: SettleHook<'_> = {
        let release = release.clone();
        Box::new(move |record: JobRecord| {
            let release = release.clone();
            Box::pin(async move {
                if keep_going && record.rule == "bad" && record.status == JobStatus::Failed {
                    std::fs::write(&release, b"").map_err(|e| OxoFlowError::Config {
                        message: format!("cannot create {}: {e}", release.display()),
                    })?;
                }
                Ok(())
            })
        })
    };
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: Some(output_pattern),
                sensitive_values: &[],
                on_submit: None,
                on_settle: Some(on_settle),
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap();
    std::fs::write(&release, b"").unwrap();
    let produced = slow_out.exists();
    (records, produced)
}

#[test]
fn output_pattern_hook_error_records_failed_and_cancels_siblings() {
    let (records, slow_produced) = output_pattern_hook_error_with_inflight_sibling(false);
    assert!(
        !slow_produced,
        "the in-flight sibling must be cancelled when discovery fails without --keep-going"
    );
    let bad = records
        .iter()
        .find(|r| r.rule == "bad")
        .expect("bad record");
    assert_eq!(bad.status, JobStatus::Failed);
    assert_eq!(bad.exit_code, Some(1));
    assert!(
        bad.skip_reason
            .as_deref()
            .unwrap_or_default()
            .starts_with("output_pattern discovery: ")
    );
    assert!(
        bad.skip_reason
            .as_deref()
            .unwrap_or_default()
            .contains("injected discovery scan failure")
    );
    let status: HashMap<&str, JobStatus> = records
        .iter()
        .map(|r| (r.rule.as_str(), r.status))
        .collect();
    assert_eq!(status["slow"], JobStatus::Cancelled);
}

#[test]
fn output_pattern_hook_error_with_keep_going_lets_sibling_finish() {
    let (records, slow_produced) = output_pattern_hook_error_with_inflight_sibling(true);
    assert!(
        slow_produced,
        "the in-flight independent must run to completion under --keep-going"
    );
    let status: HashMap<&str, JobStatus> = records
        .iter()
        .map(|r| (r.rule.as_str(), r.status))
        .collect();
    assert_eq!(status["bad"], JobStatus::Failed);
    assert_eq!(status["slow"], JobStatus::Success);
    assert!(
        !records.iter().any(|r| r.status == JobStatus::Cancelled),
        "nothing may be cancelled under --keep-going: {records:?}"
    );
}

#[test]
fn poll_timeout_records_failed_rules_and_fires_settle_hook_once() {
    // Issue #1599 re-review finding 3: a poll timeout cancels every
    // in-flight job. Those rules are terminal failures: the driver must
    // record each as Failed and hand it to the settle hook (which drives
    // the rule-level on_failure lifecycle hook) exactly once.
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Running));
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_millis(200)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let settled: Arc<std::sync::Mutex<Vec<(String, JobStatus)>>> =
        Arc::new(std::sync::Mutex::new(vec![]));
    let hook_settled = settled.clone();
    let on_settle = move |record: JobRecord| -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<()>> + Send>,
    > {
        let settled = hook_settled.clone();
        Box::pin(async move {
            settled
                .lock()
                .unwrap()
                .push((record.rule.clone(), record.status));
            Ok(())
        })
    };
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: Some(Box::new(on_settle)),
                cost_gate: None,
                when_gate: None,
            },
        ))
        .unwrap_err();
    assert!(err.to_string().contains("poll timeout"));
    let settled = settled.lock().unwrap();
    let mut rules: Vec<&str> = settled.iter().map(|(r, _)| r.as_str()).collect();
    rules.sort_unstable();
    assert_eq!(
        rules,
        ["sib_01", "sib_02"],
        "each timed-out in-flight rule settles exactly once: {settled:?}"
    );
    assert!(
        settled.iter().all(|(_, s)| *s == JobStatus::Failed),
        "timed-out rules must settle as Failed: {settled:?}"
    );
    let failed_events: Vec<_> = events(&fx)
        .into_iter()
        .filter(|e| e["t"] == "FAILED")
        .collect();
    assert_eq!(
        failed_events.len(),
        2,
        "each timed-out rule must emit a FAILED event: {failed_events:?}"
    );
    assert!(
        failed_events
            .iter()
            .all(|e| e["reason"] == "poll timeout exceeded")
    );
}

/// Dispatch-time `when` gate (issue #1627): a runtime-false ready rule is
/// recorded Skipped without a scheduler submission, its dependent still
/// runs (a when-false skip is not a failure and releases dependents), and
/// the gate-only round counts as progress so the run does not trip the
/// stall guard.
#[test]
fn when_gate_skips_without_submitting_and_releases_dependents() {
    let fx = setup();
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[
            ("producer", "printf go > flag.txt", "flag.txt"),
            ("off", "echo off > off.txt", "off.txt"),
            ("after", "echo after > after.txt", "after.txt"),
        ],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let (d, _) = driver(&fx);
    let settled: Arc<std::sync::Mutex<Vec<(String, JobStatus)>>> =
        Arc::new(std::sync::Mutex::new(vec![]));
    let settled_hook = settled.clone();
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: Some(Box::new(move |record: JobRecord| {
                    let settled = settled_hook.clone();
                    Box::pin(async move {
                        settled
                            .lock()
                            .unwrap()
                            .push((record.rule.clone(), record.status));
                        Ok(())
                    })
                })),
                cost_gate: None,
                when_gate: Some(Box::new(|sr: &crate::backend::ScheduledRule| {
                    let skip = sr.rule.name == "off";
                    Box::pin(async move {
                        if skip {
                            WhenGateDecision::Skip("condition evaluated to false".to_string())
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap();
    let statuses: HashMap<String, JobStatus> =
        records.iter().map(|r| (r.rule.clone(), r.status)).collect();
    assert_eq!(statuses.get("producer"), Some(&JobStatus::Success));
    assert_eq!(statuses.get("off"), Some(&JobStatus::Skipped));
    assert_eq!(statuses.get("after"), Some(&JobStatus::Success));
    let off_record = records.iter().find(|r| r.rule == "off").unwrap();
    assert_eq!(
        off_record.skip_reason.as_deref(),
        Some("condition evaluated to false")
    );
    let ev = events(&fx);
    assert!(
        !ev.iter()
            .any(|e| e["t"] == "SUBMITTED" && e["rule"] == "off"),
        "a when-false rule must never be submitted: {ev:?}"
    );
    assert!(
        ev.iter().any(|e| e["t"] == "SKIPPED" && e["rule"] == "off"),
        "the skip must reach events.jsonl: {ev:?}"
    );
    let settled = settled.lock().unwrap();
    assert!(
        settled
            .iter()
            .any(|(rule, status)| rule == "off" && *status == JobStatus::Skipped),
        "the settle hook must observe the when-skip: {settled:?}"
    );
}

/// Array grouping must respect per-instance runtime `when` gates: a
/// gated-off sibling is filtered out before the array is formed, so it is
/// never submitted as an element of its live sibling's job (issue #1627).
#[test]
fn when_gate_filters_a_skipped_sibling_out_of_an_array() {
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 2);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    // max_submitted = 1 submits one sibling per wave, so the gated-off
    // sibling is decided only when it becomes the next rule to claim a slot.
    let executor = Arc::new(
        ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(fixtures_dir())
            .with_env("MOCK_SCHEDULER_DIR", &fx._state.path().to_string_lossy()),
    );
    let d = BackendDriver::new(
        executor,
        DriverConfig {
            max_submitted: 1,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(50),
            poll_timeout: Some(std::time::Duration::from_secs(30)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: Some(Box::new(|sr: &crate::backend::ScheduledRule| {
                    let skip = sr.rule.name == "sib_02";
                    Box::pin(async move {
                        if skip {
                            WhenGateDecision::Skip("condition evaluated to false".to_string())
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap();
    let statuses: HashMap<String, JobStatus> =
        records.iter().map(|r| (r.rule.clone(), r.status)).collect();
    assert_eq!(statuses.get("sib_01"), Some(&JobStatus::Success));
    assert_eq!(statuses.get("sib_02"), Some(&JobStatus::Skipped));
    let ev = events(&fx);
    let submitted: Vec<&str> = ev
        .iter()
        .filter(|e| e["t"] == "SUBMITTED")
        .filter_map(|e| e["rule"].as_str())
        .collect();
    assert_eq!(
        submitted,
        vec!["sib_01"],
        "only the gate-true sibling may be submitted: {ev:?}"
    );
}

/// Regression (issue #1627 review MUST-FIX 1): sibling gate evaluation is
/// bounded by the slots the wave can actually fill — a large scatter under a
/// small `max_submitted` must not evaluate every sibling or record a skip
/// for a sibling that was never about to claim a slot.
#[test]
fn when_gate_evaluations_are_bounded_by_the_dispatch_quota() {
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 20);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    // The tail of the plan's own order is far beyond the two-slot wave; a
    // sibling there must never be evaluated or skipped in this round.
    let tail = plan
        .order
        .iter()
        .rev()
        .find(|name| name.as_str() != "sib_01")
        .cloned()
        .expect("a 20-sibling plan has a non-first tail");
    let calls: Arc<std::sync::Mutex<HashMap<String, usize>>> =
        Arc::new(std::sync::Mutex::new(HashMap::new()));
    let calls_hook = calls.clone();
    let backend = Arc::new(MockBackend::new(false, BackendJobStatus::Running));
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_millis(150)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: Some(Box::new({
                    let tail = tail.clone();
                    move |sr: &crate::backend::ScheduledRule| {
                        let name = sr.rule.name.clone();
                        let calls = calls_hook.clone();
                        let skip = name == tail;
                        Box::pin(async move {
                            *calls.lock().unwrap().entry(name).or_insert(0) += 1;
                            if skip {
                                WhenGateDecision::Skip("condition evaluated to false".to_string())
                            } else {
                                WhenGateDecision::Run
                            }
                        })
                    }
                })),
            },
        ))
        .unwrap_err();
    assert!(err.to_string().contains("poll timeout"), "{err}");
    let calls = calls.lock().unwrap();
    let total: usize = calls.values().sum();
    assert!(
        total <= 2,
        "sibling gates must be bounded by the 2 available slots, got {total}: {calls:?}"
    );
    assert!(
        calls.contains_key("sib_01"),
        "the first dispatched slot was gated: {calls:?}"
    );
    assert!(
        !calls.contains_key(&tail),
        "an unconsidered tail sibling must not be gated: {calls:?}"
    );
    let ev = events(&fx);
    assert!(
        !ev.iter()
            .any(|e| e["t"] == "SKIPPED" && e["rule"].as_str() == Some(tail.as_str())),
        "the unconsidered tail must not be recorded Skipped: {ev:?}"
    );
    assert_eq!(
        ev.iter().filter(|e| e["t"] == "SUBMITTED").count(),
        2,
        "only the available slots submit: {ev:?}"
    );
}

/// Regression (issue #1627 review MUST-FIX 1): a passed gate is decided
/// once when the rule is admitted to a batch, so across multiple capped waves
/// every sibling is gated exactly once (never re-evaluated per round).
#[test]
fn when_gate_decides_each_rule_once_across_waves() {
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 10);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let calls: Arc<std::sync::Mutex<HashMap<String, usize>>> =
        Arc::new(std::sync::Mutex::new(HashMap::new()));
    let calls_hook = calls.clone();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 3,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: Some(Box::new(move |sr: &crate::backend::ScheduledRule| {
                    let name = sr.rule.name.clone();
                    let calls = calls_hook.clone();
                    Box::pin(async move {
                        *calls.lock().unwrap().entry(name).or_insert(0) += 1;
                        WhenGateDecision::Run
                    })
                })),
            },
        ))
        .unwrap();
    assert_eq!(records.len(), 10);
    assert!(records.iter().all(|r| r.status == JobStatus::Success));
    let calls = calls.lock().unwrap();
    assert_eq!(
        calls.len(),
        10,
        "every sibling is gated exactly once: {calls:?}"
    );
    assert!(
        calls.values().all(|&count| count == 1),
        "a passed gate must not be re-evaluated on later waves: {calls:?}"
    );
}

/// Regression (issue #1627 review tests): a gated-off sibling inside a
/// multi-element array wave is skipped and the next sibling tops up the
/// array — `max_submitted > 1`, so the sibling scan, not the single-slot
/// selection path, decides the gate.
#[test]
fn when_gate_skips_a_sibling_inside_a_multi_slot_array_wave() {
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 4);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: Some(Box::new(|sr: &crate::backend::ScheduledRule| {
                    let skip = sr.rule.name == "sib_03";
                    Box::pin(async move {
                        if skip {
                            WhenGateDecision::Skip("condition evaluated to false".to_string())
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap();
    let statuses: HashMap<String, JobStatus> =
        records.iter().map(|r| (r.rule.clone(), r.status)).collect();
    assert_eq!(statuses.get("sib_01"), Some(&JobStatus::Success));
    assert_eq!(statuses.get("sib_02"), Some(&JobStatus::Success));
    assert_eq!(statuses.get("sib_03"), Some(&JobStatus::Skipped));
    assert_eq!(statuses.get("sib_04"), Some(&JobStatus::Success));
    let st = backend.state();
    assert_eq!(
        st.lock().unwrap().array_sizes,
        vec![3],
        "the three gate-true siblings form one array (top-up after the skip)"
    );
    let ev = events(&fx);
    let mut submitted: Vec<&str> = ev
        .iter()
        .filter(|e| e["t"] == "SUBMITTED")
        .filter_map(|e| e["rule"].as_str())
        .collect();
    submitted.sort();
    assert_eq!(submitted, vec!["sib_01", "sib_02", "sib_04"], "{ev:?}");
    assert!(
        ev.iter()
            .any(|e| e["t"] == "SKIPPED" && e["rule"] == "sib_03"),
        "the skipped sibling must be recorded: {ev:?}"
    );
}

/// Regression (issue #1627 review SHOULD-FIX 2): a panicked `when`
/// evaluator is a rule Failure with exit code -1 and no when-false reason —
/// dependents stay blocked instead of being released by a plain Skipped.
/// `keep_going = true` lets the driver's dependent-propagation round complete
/// so the blocked dependent record is observable; the fail-fast default is
/// covered by `when_gate_required_failure_halts_wave_before_independent_rules`.
#[test]
fn when_gate_evaluator_failure_is_failed_and_blocks_dependents() {
    let fx = setup();
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[
            ("a", "echo a > a.txt", "a.txt"),
            ("b", "echo b > b.txt", "b.txt"),
            ("c", "echo c > c.txt", "c.txt"),
        ],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let settled: Arc<std::sync::Mutex<Vec<(String, JobStatus)>>> =
        Arc::new(std::sync::Mutex::new(vec![]));
    let settled_hook = settled.clone();
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: true,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: Some(Box::new(move |record: JobRecord| {
                    let settled = settled_hook.clone();
                    Box::pin(async move {
                        settled
                            .lock()
                            .unwrap()
                            .push((record.rule.clone(), record.status));
                        Ok(())
                    })
                })),
                cost_gate: None,
                when_gate: Some(Box::new(|sr: &crate::backend::ScheduledRule| {
                    let fail = sr.rule.name == "b";
                    Box::pin(async move {
                        if fail {
                            WhenGateDecision::Failed {
                                exit_code: Some(-1),
                                stderr: "when-condition evaluation task panicked: injected"
                                    .to_string(),
                            }
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap();
    let by_rule: HashMap<&str, &JobRecord> = records.iter().map(|r| (r.rule.as_str(), r)).collect();
    assert_eq!(by_rule["a"].status, JobStatus::Success);
    let b = by_rule["b"];
    assert_eq!(b.status, JobStatus::Failed, "a panic is a failure: {b:?}");
    assert_eq!(b.exit_code, Some(-1));
    assert_eq!(b.skip_reason, None);
    assert!(
        b.stderr
            .as_deref()
            .is_some_and(|s| s.contains("when-condition evaluation task panicked")),
        "{:?}",
        b.stderr
    );
    assert_eq!(by_rule["c"].status, JobStatus::Skipped);
    assert!(
        by_rule["c"]
            .skip_reason
            .as_deref()
            .is_some_and(|r| r.contains("blocked by failed upstream")),
        "dependents must stay blocked: {:?}",
        by_rule["c"].skip_reason
    );
    let ev = events(&fx);
    assert!(
        ev.iter().any(|e| e["t"] == "FAILED" && e["rule"] == "b"),
        "the evaluator failure must reach events.jsonl: {ev:?}"
    );
    assert!(
        !ev.iter().any(|e| e["t"] == "SUBMITTED" && e["rule"] == "b"),
        "a failed gate must never submit: {ev:?}"
    );
    assert!(
        settled
            .lock()
            .unwrap()
            .iter()
            .any(|(rule, status)| rule == "b" && *status == JobStatus::Failed),
        "the settle hook must observe the gate failure"
    );
}

/// Regression (issue #1627 review SHOULD-FIX 2): a non-required cancelled
/// `when` evaluator records `Cancelled` with its reason and does not release
/// its dependents (required fail-fast cancellation is covered separately).
#[test]
fn when_gate_cancelled_decision_records_cancelled_and_blocks_dependents() {
    let fx = setup();
    let mut plan = chain_plan(
        fx.workdir.path(),
        &[
            ("a", "echo a > a.txt", "a.txt"),
            ("b", "echo b > b.txt", "b.txt"),
        ],
    );
    plan.rules.get_mut("a").unwrap().rule.required = false;
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: Some(Box::new(|sr: &crate::backend::ScheduledRule| {
                    let cancel = sr.rule.name == "a";
                    Box::pin(async move {
                        if cancel {
                            WhenGateDecision::Cancelled(
                                "when-condition evaluation interrupted by run abort".to_string(),
                            )
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap();
    let by_rule: HashMap<&str, &JobRecord> = records.iter().map(|r| (r.rule.as_str(), r)).collect();
    let a = by_rule["a"];
    assert_eq!(a.status, JobStatus::Cancelled);
    assert_eq!(
        a.skip_reason.as_deref(),
        Some("when-condition evaluation interrupted by run abort")
    );
    assert_eq!(by_rule["b"].status, JobStatus::Skipped);
    assert!(
        by_rule["b"]
            .skip_reason
            .as_deref()
            .is_some_and(|r| r.contains("blocked by failed upstream")),
        "cancelled gate must not release dependents: {:?}",
        by_rule["b"].skip_reason
    );
    let ev = events(&fx);
    assert!(
        !ev.iter().any(|e| e["t"] == "SUBMITTED"),
        "no rule may be submitted: {ev:?}"
    );
}

/// Regression (issue #1627 review MUST-FIX 2): a required gate failure
/// cancels the in-flight wave BEFORE the settle hook runs, so checkpoint or
/// user-hook latency can never delay scheduler cancellation.
#[test]
fn when_gate_required_failure_cancels_inflight_before_settle_hook() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("slow", 10), ("bad", 0)]);
    for (name, sr) in plan.rules.iter_mut() {
        sr.shell_cmd = format!("echo {name}");
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Cancelled));
    let observed: Arc<std::sync::Mutex<Option<Vec<String>>>> =
        Arc::new(std::sync::Mutex::new(None));
    let observed_hook = observed.clone();
    let backend_hook = backend.clone();
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 2,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: Some(Box::new(move |record: JobRecord| {
                    let observed = observed_hook.clone();
                    let backend = backend_hook.clone();
                    Box::pin(async move {
                        if record.rule == "bad" {
                            let cancelled = backend.state().lock().unwrap().cancelled.clone();
                            *observed.lock().unwrap() = Some(cancelled);
                        }
                        Ok(())
                    })
                })),
                cost_gate: None,
                when_gate: Some(Box::new(|sr: &crate::backend::ScheduledRule| {
                    let fail = sr.rule.name == "bad";
                    Box::pin(async move {
                        if fail {
                            WhenGateDecision::Failed {
                                exit_code: Some(-1),
                                stderr: "when-condition evaluation task panicked: injected"
                                    .to_string(),
                            }
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap();
    let statuses: HashMap<&str, JobStatus> = records
        .iter()
        .map(|r| (r.rule.as_str(), r.status))
        .collect();
    assert_eq!(statuses.get("slow"), Some(&JobStatus::Cancelled));
    assert_eq!(statuses.get("bad"), Some(&JobStatus::Failed));
    assert_eq!(
        observed.lock().unwrap().as_deref(),
        Some(["job-1".to_string()].as_slice()),
        "the in-flight job must already be cancelled when the settle hook runs"
    );
    assert_eq!(backend.state().lock().unwrap().cancelled, vec!["job-1"]);
}

/// Regression (issue #1627 / #1634 integration): a required gate failure
/// latches #1634's `RequiredFailure` and reports the confirmed in-flight
/// cancellation count plus the queued rules in its terminal halt message.
#[test]
fn when_gate_required_failure_halt_reports_confirmed_cancellations() {
    let fx = setup();
    let mut plan = priority_plan(
        fx.workdir.path(),
        &[("slow", 10), ("bad", 0), ("queued", 0)],
    );
    for (name, sr) in plan.rules.iter_mut() {
        sr.shell_cmd = format!("echo {name}");
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Cancelled));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 3,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: Some(Box::new(|sr: &crate::backend::ScheduledRule| {
                    let fail = sr.rule.name == "bad";
                    Box::pin(async move {
                        if fail {
                            WhenGateDecision::Failed {
                                exit_code: Some(-1),
                                stderr: "when-condition evaluation task panicked: injected"
                                    .to_string(),
                            }
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap_err();
    let OxoFlowError::RequiredFailureHalt {
        rule,
        message,
        records,
    } = &err
    else {
        panic!("expected RequiredFailureHalt, got: {err}");
    };
    assert_eq!(rule, "bad");
    assert!(
        message.contains("with exit code -1"),
        "the gate failure exit code must be attributed: {message}"
    );
    assert!(
        message.contains("cancelled 1 in-flight job(s)"),
        "confirmed cancellation must be counted: {message}"
    );
    assert!(
        message.contains("queued"),
        "the stranded independent rule must be named: {message}"
    );
    assert_eq!(backend.state().lock().unwrap().cancelled, vec!["job-1"]);
    let statuses: HashMap<&str, JobStatus> = records
        .iter()
        .map(|r| (r.rule.as_str(), r.status))
        .collect();
    assert_eq!(statuses.get("slow"), Some(&JobStatus::Cancelled));
    assert_eq!(statuses.get("bad"), Some(&JobStatus::Failed));
    assert!(!statuses.contains_key("queued"));
    let ev = events(&fx);
    assert!(
        !ev.iter()
            .any(|e| e["t"] == "SUBMITTED" && e["rule"] == "queued"),
        "the queued rule must never be submitted: {ev:?}"
    );
}

/// Regression (issue #1627 review MUST-FIX 2): a required gate failure with
/// `keep_going = false` halts the wave before independent ready rules are
/// gated or submitted, and ends with the same fail-fast error a settled
/// required failure produces.
#[test]
fn when_gate_required_failure_halts_wave_before_independent_rules() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("a", 10), ("b", 0), ("c", 0)]);
    for (name, sr) in plan.rules.iter_mut() {
        sr.shell_cmd = format!("echo {name}");
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let calls: Arc<std::sync::Mutex<HashMap<String, usize>>> =
        Arc::new(std::sync::Mutex::new(HashMap::new()));
    let calls_hook = calls.clone();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 3,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: Some(Box::new(move |sr: &crate::backend::ScheduledRule| {
                    let name = sr.rule.name.clone();
                    let calls = calls_hook.clone();
                    Box::pin(async move {
                        *calls.lock().unwrap().entry(name.clone()).or_insert(0) += 1;
                        if name == "a" {
                            WhenGateDecision::Failed {
                                exit_code: Some(-1),
                                stderr: "when-condition evaluation task panicked: injected"
                                    .to_string(),
                            }
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap_err();
    let OxoFlowError::RequiredFailureHalt { rule, message, .. } = &err else {
        panic!("expected the required-failure halt error, got: {err}");
    };
    assert_eq!(rule, "a");
    assert!(
        message.contains('b') && message.contains('c'),
        "independent stranded rules must be named: {message}"
    );
    assert_eq!(
        backend.state().lock().unwrap().submit_count,
        0,
        "no independent rule may be submitted after the gate failure"
    );
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 1, "only a was gated: {calls:?}");
        assert_eq!(calls.get("a"), Some(&1));
    }
    let ev = events(&fx);
    assert!(
        ev.iter().any(|e| e["t"] == "FAILED" && e["rule"] == "a"),
        "the gate failure must be recorded: {ev:?}"
    );
    assert!(
        !ev.iter().any(|e| e["t"] == "SUBMITTED"),
        "no rule may be submitted: {ev:?}"
    );
}

/// Regression (issue #1627 review MUST-FIX 2): a required gate failure on an
/// array sibling halts the batch, so the already-gated passing siblings never
/// become a submitted array.
#[test]
fn when_gate_required_sibling_failure_stops_array_submission() {
    let fx = setup();
    let plan = sibling_plan(fx.workdir.path(), 4);
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let candidates: Vec<String> = plan
        .order
        .iter()
        .filter(|name| name.as_str() != "sib_01")
        .cloned()
        .collect();
    assert!(candidates.len() >= 2);
    let fail_name = candidates[1].clone();
    let fail_name_hook = fail_name.clone();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 4,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: Some(Box::new(move |sr: &crate::backend::ScheduledRule| {
                    let fail = sr.rule.name == fail_name_hook;
                    Box::pin(async move {
                        if fail {
                            WhenGateDecision::Failed {
                                exit_code: Some(-1),
                                stderr: "when-condition evaluation task panicked: injected"
                                    .to_string(),
                            }
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap_err();
    let OxoFlowError::RequiredFailureHalt { rule, .. } = &err else {
        panic!("expected the required-failure halt error, got: {err}");
    };
    assert_eq!(rule, &fail_name);
    let st = backend.state();
    let st = st.lock().unwrap();
    assert_eq!(st.submit_count, 0, "the array must not be submitted");
    assert!(
        st.array_sizes.is_empty(),
        "no array script may be rendered: {:?}",
        st.array_sizes
    );
    let ev = events(&fx);
    assert!(
        !ev.iter().any(|e| e["t"] == "SUBMITTED"),
        "no array element may be submitted: {ev:?}"
    );
}

/// Regression (issue #1627 review MUST-FIX 2 / SHOULD-FIX 3): a required
/// cancelled gate is fail-fast too — it cancels/halts dispatch and ends with
/// an attributable required-failure error instead of a silent success.
#[test]
fn when_gate_required_cancellation_halts_and_names_the_rule() {
    let fx = setup();
    let mut plan = priority_plan(fx.workdir.path(), &[("a", 10), ("b", 0), ("c", 0)]);
    for (name, sr) in plan.rules.iter_mut() {
        sr.shell_cmd = format!("echo {name}");
    }
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Completed));
    let d = BackendDriver::new(
        backend.clone(),
        DriverConfig {
            max_submitted: 3,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(10)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let err = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: None,
                cost_gate: None,
                when_gate: Some(Box::new(|sr: &crate::backend::ScheduledRule| {
                    let cancel = sr.rule.name == "a";
                    Box::pin(async move {
                        if cancel {
                            WhenGateDecision::Cancelled(
                                "when-condition evaluation interrupted by run abort".to_string(),
                            )
                        } else {
                            WhenGateDecision::Run
                        }
                    })
                })),
            },
        ))
        .unwrap_err();
    let OxoFlowError::RequiredFailureHalt { rule, message, .. } = &err else {
        panic!("expected the required-failure halt error, got: {err}");
    };
    assert_eq!(rule, "a");
    assert!(
        message.contains('b') && message.contains('c'),
        "independent stranded rules must be named: {message}"
    );
    assert_eq!(backend.state().lock().unwrap().submit_count, 0);
    let ev = events(&fx);
    assert!(
        ev.iter().any(|e| e["t"] == "CANCELLED" && e["rule"] == "a"),
        "the cancellation must be recorded: {ev:?}"
    );
    assert!(
        !ev.iter().any(|e| e["t"] == "SUBMITTED"),
        "no rule may be submitted: {ev:?}"
    );
}

/// Issue #1655 review regression: a failure settling in the same round the
/// cost gate latched must still propagate its blocked dependent before
/// finish_round decides the terminal outcome (the next round never starts).
#[test]
fn cost_halt_propagates_blocked_dependent_settled_same_round() {
    let fx = setup();
    let plan = chain_plan(
        fx.workdir.path(),
        &[
            ("bad", "exit 1", "bad.txt"),
            ("dep", "echo dep > dep.txt", "dep.txt"),
        ],
    );
    let to_run: HashSet<String> = plan.order.iter().cloned().collect();
    let backend = Arc::new(MockBackend::new(true, BackendJobStatus::Running));
    let state = backend.state();
    let calls = Arc::new(std::sync::Mutex::new(0usize));
    let gate_calls = calls.clone();
    let seen: Arc<std::sync::Mutex<Vec<(String, JobStatus)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_hook = seen.clone();
    let d = BackendDriver::new(
        backend,
        DriverConfig {
            max_submitted: 2,
            max_array_size: 0,
            no_arrays: true,
            poll_interval: std::time::Duration::from_millis(5),
            poll_timeout: Some(std::time::Duration::from_secs(5)),
            unknown_settle_grace: std::time::Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        },
    );
    let records = tokio::runtime::Runtime::new()
        .unwrap()
        .block_on(d.run(
            &mut plan.clone(),
            &to_run,
            DriverOptions {
                run_dir: fx.run_dir.path(),
                on_checkpoint: None,
                merge: None,
                output_pattern: None,
                sensitive_values: &[],
                on_submit: None,
                on_settle: Some(Box::new(move |rec: JobRecord| {
                    let seen = seen_hook.clone();
                    Box::pin(async move {
                        seen.lock().unwrap().push((rec.rule.clone(), rec.status));
                        Ok(())
                    })
                })),
                cost_gate: Some(Box::new(move || {
                    let state = state.clone();
                    let calls = gate_calls.clone();
                    Box::pin(async move {
                        let n = {
                            let mut c = calls.lock().unwrap();
                            *c += 1;
                            *c
                        };
                        if n == 2 {
                            // The in-flight job fails in the same round the
                            // budget stop latches (before poll_and_settle).
                            state
                                .lock()
                                .unwrap()
                                .verdicts
                                .insert("job-1".to_string(), BackendJobStatus::Failed);
                            return Some("cost budget exceeded".to_string());
                        }
                        None
                    })
                })),
                when_gate: None,
            },
        ))
        .unwrap();
    // With the dependent propagated before finish_round, every rule is
    // terminal (the #1400 F2/F3 terminal-breach shape: records returned,
    // nothing stranded). Without propagation finish_round would instead
    // return the cost-stop Config error with the dependent still pending.
    let by_rule: std::collections::HashMap<&str, JobStatus> = records
        .iter()
        .map(|r| (r.rule.as_str(), r.status))
        .collect();
    assert_eq!(by_rule.get("bad"), Some(&JobStatus::Failed));
    assert_eq!(by_rule.get("dep"), Some(&JobStatus::Skipped));
    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.iter()
            .filter(|(rule, status)| rule == "bad" && *status == JobStatus::Failed)
            .count(),
        1,
        "failed job must settle once: {seen:?}"
    );
    assert_eq!(
        seen.iter()
            .filter(|(rule, status)| rule == "dep" && *status == JobStatus::Skipped)
            .count(),
        1,
        "blocked dependent must be propagated in the same round: {seen:?}"
    );
}
