//! Execution orchestration for `run`: cluster dispatch, local executor
//! setup and preflight, and the hand-off to the scheduler loop
//! (issue #1490 C1).
//!
//! Pure relocation from `run_command_inner`: every gate keeps its original
//! order, messages, and side effects.

use super::*;
use oxo_flow_core::config::EffectiveResourceCaps;

/// Route a `run` to the cluster driver when a cluster profile is in effect.
///
/// Returns `Ok(true)` when the run was handed to the cluster path (the
/// caller must return), `Ok(false)` when the local path continues.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn dispatch_cluster_if_routed(
    profile: Option<&str>,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    checkpoint: &Arc<Mutex<CheckpointState>>,
    checkpoint_path: &Path,
    workdir_actual: &Path,
    workflow_dir: &Path,
    skip_ref_build: bool,
    wildcard_values: &HashMap<String, String>,
    sensitive_keys: &HashSet<String>,
    sensitive_values: &[String],
    force_rules: &HashSet<String>,
    max_submitted: Option<usize>,
    rerun: bool,
    resume_failed: bool,
    keep_going: bool,
    retry: u32,
    timeout_secs: u64,
    max_threads: u32,
    max_memory: u64,
    max_gpus: Option<u32>,
    provenance: bool,
    cache_dir: Option<&PathBuf>,
    skip_env_setup: bool,
    ai_recover: bool,
    tmp_dir_resolved: Option<&Path>,
    verify_outputs: bool,
    trust_mtime: bool,
    json_summary: &mut RunJsonSummary,
    workflow: &Path,
    no_report_snapshot: bool,
) -> Result<bool> {
    let Some(cluster_profile) =
        cluster_path::routed_cluster_profile(profile, config.cluster.as_ref())
    else {
        return Ok(false);
    };

    // Issue #1631: resolve a relative --workdir once on the submit host so
    // the plan's `cd` guard, the scheduler working-directory directive,
    // the run directory and the checkpoint record all name the same
    // absolute path. Same lexical helper as the plan builder: preserving
    // the authored symlink spelling keeps `[cluster.volume]` roots,
    // Kubernetes hostPath mounts, and container bind checks comparable to
    // the configured paths (issue #1637 review); the workdir may not exist
    // yet (the cluster run dir creation happens later), so resolving it must
    // never fail.
    let cluster_workdir = oxo_flow_core::backend::cluster::lexical_absolute_workdir(workdir_actual);

    // The remote wrapper accepts a fixed flag surface; warn ONLY for the
    // flags the user actually passed (a blanket banner on every cluster
    // run was noise). ClusterRunArgs deliberately does not carry these —
    // they are parsed by clap but dropped by this dispatch.
    for (passed, flag, note) in [
        (
            retry > 0,
            "--retry",
            "cluster drivers poll their own retry/backoff semantics",
        ),
        (
            timeout_secs > 0,
            "--timeout",
            "per-job walltime is set through --walltime instead",
        ),
        (
            max_threads != 0 || max_memory != 0,
            "--max-threads/--max-memory",
            "per-rule [resources] and the [cluster] profile drive scheduler limits",
        ),
        (
            max_gpus_requested(max_gpus),
            "--max-gpus/OXO_FLOW_MAX_GPUS",
            "GPU allocation is the cluster scheduler's job; the rendered GPU \
             directives are unchanged",
        ),
    ] {
        if passed {
            eprintln!(
                "  {} {flag} is not honored on the cluster path — {note}",
                "Warning:".bold().yellow()
            );
        }
    }
    // `--provenance` reaches the cluster path (issue #1093 F1): the
    // tracker counts this run's recorded checksums for the zero-result
    // warning, mirroring the local completion path.
    let cluster_provenance = crate::commands::run_cluster::ClusterProvenance::new(provenance);
    cluster_path::dispatch_cluster_run(
        cluster_profile,
        crate::commands::run_cluster::ClusterRunArgs {
            config,
            dag,
            order,
            checkpoint,
            checkpoint_path,
            workdir: &cluster_workdir,
            workflow_dir,
            skip_ref_build,
            wildcard_values,
            // The routing predicate requires a name, so this is Some
            // here; the recorded identity is what resume re-resolves
            // (issue #1427).
            profile_name: profile.unwrap_or_default(),
            sensitive_keys,
            sensitive_values,
            force_rules,
            max_submitted,
            rerun,
            resume_failed,
            // Issue #1093 F2b: `-k` is honored on the cluster path —
            // the driver gates only its required-failure cancel
            // decision on it (interrupts still cancel everything).
            keep_going,
            // The cluster path honors --cache-dir (shared env cache);
            // --skip-env-setup/--ai-recover are unsupported there and
            // warned about at submit time (issue #136 tier-2 audit).
            cache_dir: cache_dir.cloned(),
            skip_env_setup,
            ai_recover,
            provenance: &cluster_provenance,
            // [engine] tmp_dir / OXO_FLOW_TMPDIR follow the job onto
            // the cluster (issue #1013 C2) — the same resolved value
            // the local path injects into its process envs.
            tmp_dir: tmp_dir_resolved,
            // Issue #1426: `resume` verifies recorded output manifests
            // before skipping a completed rule, on the cluster path too.
            strict_output_verification: verify_outputs && !trust_mtime,
            // Issue #1581: runtime output_pattern fan-out mutates the
            // config during the cluster driver run; the shared snapshot
            // keeps settle hooks and merge seeing the expanded plan.
            shared_config: std::sync::Arc::new(std::sync::Mutex::new(config.clone())),
            discovered: std::sync::Arc::new(
                std::sync::Mutex::new(std::collections::HashSet::new()),
            ),
        },
        json_summary,
        workflow,
        no_report_snapshot,
    )
    .await?;
    Ok(true)
}

/// The executor configuration plus the effective caps the local preflight
/// and the executor share.
pub(crate) struct LocalExecutorSetup {
    pub exec_config: ExecutorConfig,
    pub budget_limits: EffectiveResourceCaps,
    pub budget_caps: EffectiveResourceCaps,
    pub cli_threads: Option<u32>,
}

/// Build the local `ExecutorConfig` and resolve the `[resource_budget]`
/// caps (issue #1080 R2, #1486 D1).
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_local_executor_setup(
    config: &WorkflowConfig,
    jobs: usize,
    workdir: Option<&Path>,
    workdir_default: &Path,
    workdir_effective: &Path,
    workflow_dir: &Path,
    sensitive_values: &[String],
    keep_going: bool,
    retry: u32,
    timeout_secs: u64,
    max_threads: u32,
    max_memory: u64,
    max_gpus: Option<u32>,
    rerun: bool,
    force_rules: &HashSet<String>,
    skip_env_setup: bool,
    cache_dir: Option<&PathBuf>,
    checkpoint: &Arc<Mutex<CheckpointState>>,
    tmp_dir_resolved: Option<&Path>,
    strict_envs: bool,
    verify_outputs: bool,
    trust_mtime: bool,
) -> Result<LocalExecutorSetup> {
    // Issue #1486 D1: the local GPU capacity is a LOCAL-only knob. The
    // cluster path above has already returned — it warns and ignores both
    // surfaces without parsing them, so a malformed env can never fail a run
    // that will not use the cap. Resolve here, on the local path only: an
    // explicit `--max-gpus` (including 0 = force off) wins over
    // `OXO_FLOW_MAX_GPUS`; a malformed env is a hard error because this run
    // WILL use it.
    let max_gpus = resolve_max_gpus(max_gpus)?;

    // ── [resource_budget] local caps (issue #1080 R2) ────────────────────
    // The workflow's budget is a versioned cap for LOCAL runs too: the
    // cluster path already enforces it at submission, but shards launched
    // with `oxo-flow run` inside an allocation must honor the same file.
    // A larger CLI request is clamped (the budget is a hard cap), a
    // tighter CLI request still wins, and a silent CLI inherits the budget.
    let budget = config.resource_budget.as_ref();
    // A workflow without a budget resolves the CLI values unchanged; the
    // shared resolver keeps that case identical to "budget present, no
    // caps" (one code path, no hand-copied precedence).
    let no_budget = oxo_flow_core::config::ResourceBudget::default();
    let budget_limits = budget
        .unwrap_or(&no_budget)
        .effective_caps(None, None)
        .context("invalid [resource_budget]")?;
    let cli_threads = (max_threads > 0).then_some(max_threads);
    let cli_memory_mb = (max_memory > 0).then_some(max_memory);
    let budget_caps = budget
        .unwrap_or(&no_budget)
        .effective_caps(cli_threads, cli_memory_mb)
        .context("invalid [resource_budget]")?;
    if let Some(cap) = budget.and_then(|b| b.max_threads) {
        match (max_threads > 0).then_some(max_threads) {
            Some(cli) if cli > cap => eprintln!(
                "  {} [resource_budget] max_threads = {} caps the requested --max-threads {} — this local run uses at most {} threads",
                "Warning:".bold().yellow(),
                cap,
                cli,
                cap
            ),
            None => eprintln!(
                "  [resource_budget] max_threads = {} caps this local run's thread pool",
                cap
            ),
            Some(_) => {}
        }
    }
    if let Some(raw) = budget.and_then(|b| b.max_memory.as_deref()) {
        let cap_mb = budget_caps.max_memory_mb.unwrap_or(0);
        match (max_memory > 0).then_some(max_memory) {
            Some(cli) if cli > cap_mb => eprintln!(
                "  {} [resource_budget] max_memory = {} ({} MB) caps the requested --max-memory {} MB — this local run uses at most {} MB",
                "Warning:".bold().yellow(),
                raw,
                cap_mb,
                cli,
                cap_mb
            ),
            None => eprintln!(
                "  [resource_budget] max_memory = {} ({} MB) caps this local run's memory pool",
                raw, cap_mb
            ),
            Some(_) => {}
        }
    }

    // Issue #1605: operator backend preference (`OXO_FLOW_ENV_PREFER` >
    // `[cluster] environment_prefer`), resolved once for the executor and
    // the backend pre-flight below.
    let environment_prefer = crate::commands::env_prefer::resolve_operator_prefer(config)?;

    let exec_config = ExecutorConfig {
        max_jobs: jobs,
        environment_prefer,
        dry_run: false,
        // Issue #427: absolutized — the executor's rule shells run with
        // cwd = workdir, and anchored {input}/{log} rendering assumes a
        // usable base. A raw relative value would only resolve from the
        // invocation directory.
        workdir: effective_workdir(workdir, workdir_default)?,
        // Issue #1675 part 2: the declared (absolute, possibly external)
        // out_dir as the sole shell-safety cleanup allowance — stale-output
        // cleanup under it outside the workdir is the documented idiom.
        declared_output_roots: oxo_flow_core::executor::declared_output_root(config)
            .into_iter()
            .collect(),
        sensitive_values: sensitive_values.to_vec(),
        shell_prelude: config.defaults.shell_prelude.clone(),
        keep_going,
        retry_count: retry,
        timeout: if timeout_secs > 0 {
            Some(std::time::Duration::from_secs(timeout_secs))
        } else {
            None
        },
        // Raw CLI ceilings stay explicit (the operator's escape hatch);
        // the workflow budget is a separate cap the executor applies with
        // min(), so a cluster-sized budget can never raise a local run's
        // ceiling above the machine (issue #1080).
        max_threads: cli_threads,
        max_memory_mb: cli_memory_mb,
        // Issue #1486 D1: capacity-level local GPU enforcement. `None` (the
        // default) preserves the historical metadata-only behavior.
        max_gpus,
        thread_cap: budget_limits.max_threads,
        memory_cap_mb: budget_limits.max_memory_mb,
        force_rerun: rerun,
        // Rules invalidated by config-change analysis bypass the executor's
        // mtime freshness gate so their stale outputs are actually rebuilt.
        force_rules: force_rules.clone(),
        resource_groups: config
            .resource_groups
            .iter()
            .map(|(k, v)| (k.clone(), v.max))
            .collect(),
        // Wait policy per group (issue #1346): previously dropped, so a
        // declared `wait = "fail"` was a silent no-op. Propagating it lets
        // the executor fail fast instead of queueing when the group is busy.
        resource_group_wait: config
            .resource_groups
            .iter()
            .map(|(k, v)| (k.clone(), v.wait))
            .collect(),
        skip_env_setup,
        cache_dir: cache_dir.cloned(),
        interpreter_map: config.workflow.interpreter_map.clone(),
        // Unconstrained wildcards fall back to the safe default charset
        // inside validate_wildcard_injection (issue #203).
        wildcard_constraints: config.wildcard_constraints.clone(),
        // `file_exists(...)` in `when` conditions resolves relative paths
        // against the workflow root (issue #241) — same as plan time.
        base_dir: Some(workflow_dir.to_path_buf()),
        // Issue #427: file-backed env specs and workflow-shipped rule
        // inputs/scripts anchor to the workflow directory whenever the
        // run workdir differs from it — rule shells run with cwd = workdir.
        // workdir_effective is a CLI value here or workflow_dir itself;
        // both sides of the comparison are absolute (workflow_dir was
        // absolutized at the top), so a relative --workdir can't fool it.
        workflow_root: if workdir_effective != workflow_dir {
            Some(workflow_dir.to_path_buf())
        } else {
            None
        },
        // Shared with the manifest snapshot resolver so staging and
        // invalidation always see the same backends (issue #80 item 2).
        storage_resolver: crate::commands::run_preview::storage_resolver(),
        // Checkpoint excerpt size, honoring OXO_FLOW_OUTPUT_TAIL_BYTES (also
        // read by the signal handler and cluster paths, which have no
        // ExecutorConfig here).
        output_tail_bytes: output_tail_bytes_from_env(),
        // The freshness gate reads recorded provenance checksums from the
        // live checkpoint (issue #194 B2).
        checkpoint: Some(checkpoint.clone()),
        // `[engine] tmp_dir` → global scratch routing (issue #907): relative
        // paths anchor to the workflow directory (same root as file-backed
        // env specs), absolute paths pass through. OXO_FLOW_TMPDIR wins when
        // set, matching the env-override pattern of OXO_FLOW_OUTPUT_TAIL_BYTES.
        // Hoisted so the workflow-level terminal hooks route their scratch
        // through the same directory.
        tmp_dir: tmp_dir_resolved.map(Path::to_path_buf),
        hardware_topology: if config
            .engine
            .as_ref()
            .and_then(|e| e.numa_aware)
            .unwrap_or(false)
            || config
                .rules
                .iter()
                .any(|r| r.resources.numa_pin || r.resources.numa_node.is_some())
        {
            Some(oxo_flow_core::hardware::HardwareTopology::discover())
        } else {
            None
        },
        storage_tiers: Some(
            oxo_flow_core::hardware::StorageTierLadder::from_engine_config(config.engine.as_ref()),
        ),
        // Issue #1011 P2: `--strict-envs` disables the stale-pixi.lock
        // graceful fallback so lock-based install failures hard-fail again.
        strict_envs,
        // Issue #1078 F2: the workflow's `[engine] strict_placeholders`
        // value (unset = the gate is on); the executor applies the
        // `OXO_FLOW_STRICT_PLACEHOLDERS` override on top.
        strict_placeholders: config
            .engine
            .as_ref()
            .and_then(|engine| engine.strict_placeholders),
        // Issue #1426: `resume` opts into content verification of completed
        // rules; `run` keeps the historical size+mtime gate.
        verify_outputs,
        trust_mtime,
    };

    Ok(LocalExecutorSetup {
        exec_config,
        budget_limits,
        budget_caps,
        cli_threads,
    })
}

/// Local plan/execution preflight that needs the resolved executor caps but
/// no executor instance: feasibility, cost-budget validation, the
/// CPU-oversubscription warning, disk feasibility, and backend availability.
/// Every failure path preserves its original `--json` emission.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn local_preflight(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    budget_limits: &EffectiveResourceCaps,
    budget_caps: &EffectiveResourceCaps,
    cli_threads: Option<u32>,
    jobs: usize,
    workdir_actual: &Path,
    checkpoint: &Arc<Mutex<CheckpointState>>,
    wildcard_values: &HashMap<String, String>,
    sensitive_keys: &HashSet<String>,
    checkpoint_path: &Path,
    rerun: bool,
    resume_failed: bool,
    workflow_dir: &Path,
    progress: &indicatif::ProgressBar,
    json_summary: &mut RunJsonSummary,
) -> Result<()> {
    // Fail fast if any rule's declared request can never fit an explicit
    // --max-memory / --max-threads cap. Otherwise the run would execute earlier
    // rules and only discover the impossible one mid-pipeline.
    let scheduled: Vec<&oxo_flow_core::rule::Rule> = order
        .iter()
        .filter_map(|name| config.get_rule(name))
        .collect();
    // The effective caps (CLI and workflow budget, tighter wins), not the
    // raw CLI fields: a workflow budget alone can make a rule infeasible.
    if let Err(e) = validate_resource_budget(
        &scheduled,
        budget_caps.max_threads,
        budget_caps.max_memory_mb,
    ) {
        progress.finish_and_clear();
        json_summary.emit("failed", &RunCounts::default(), vec![]);
        return Err(e);
    }

    // A malformed [resource_budget].max_cost (issue #1400) could never
    // trip; reject it before any rule runs.
    if let Err(e) = validate_cost_budget(config.resource_budget.as_ref()) {
        progress.finish_and_clear();
        json_summary.emit("failed", &RunCounts::default(), vec![]);
        return Err(e);
    }

    // ── CPU-oversubscription guard (issue #1080 R1) ──────────────────────
    // The memory path warns when a cgroup cap bites; CPU had no equivalent
    // signal, so `-j 8` with 8-thread rules silently occupied a 64-core
    // node (thermal/noise complaint from operations). Warn when the
    // worst-case plan demand of any scheduled parallel wave reaches 80%
    // of the detected CPUs. Demand is computed on the SCHEDULED subgraph
    // (targets/`when` filtering included) and clamped by the pool ceiling
    // the executor will build, so a budget that leaves headroom silences
    // the warning while a cap above the host still reports saturation.
    {
        let detected_cpus = oxo_flow_core::executor::process::detect_system_threads();
        let pool_threads = cli_threads
            .unwrap_or(detected_cpus)
            .min(budget_limits.max_threads.unwrap_or(u32::MAX))
            .max(1);
        let waves = scheduled_waves(dag, &scheduled);
        if let Some(demand) = oxo_flow_core::scheduler::analyze_cpu_demand_waves(
            &waves,
            jobs,
            detected_cpus,
            pool_threads,
        ) {
            tracing::warn!(
                concurrent_jobs = demand.concurrent_jobs,
                max_rule_threads = demand.max_rule_threads,
                planned_thread_demand = demand.demand,
                detected_cpus = demand.detected_cpus,
                percent = demand.percent,
                "planned thread demand {} = up to {} concurrent jobs × {} threads/rule, vs {} detected CPUs ({}%) — the run will occupy {}; pass --max-threads N or lower -j to leave headroom for the OS and co-tenants",
                demand.demand,
                demand.concurrent_jobs,
                demand.max_rule_threads,
                demand.detected_cpus,
                demand.percent,
                if demand.percent >= 100 {
                    "all cores"
                } else {
                    "most cores"
                }
            );
        }
    }

    // Disk pre-flight (issue #75) and runtime disk-pressure monitor pre-flight (#843).
    warn_disk_preflight(&scheduled, workdir_actual, config.engine.as_ref());

    // Backend availability pre-flight: a pending rule declaring an
    // environment whose backend binary is missing used to surface only
    // mid-run as the backend's own "command not found" buried in that
    // rule's stderr log (live: a missing pixi discovered hours into a
    // cohort run). Reuse the exact validator `env check` uses and fail
    // before executing anything when a pending rule's backend is unusable
    // — mirroring the budget pre-flight above. Skipped/cached rules do not
    // block: this run never invokes their backend.
    let pending_envs = {
        let ck = checkpoint.lock().await;
        let preview = crate::commands::run_preview::preview_run_plan(
            &ck,
            config,
            dag,
            order,
            workdir_actual,
            wildcard_values,
            sensitive_keys,
            &config.workflow.interpreter_map,
            checkpoint_path,
            rerun,
            resume_failed,
        );
        pending_rule_environments(&preview.plan, config, workflow_dir)
    };
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(config)?;
    let resolver = oxo_flow_core::environment::EnvironmentResolver::new()
        .with_operator_prefer(operator_prefer);
    let outcome = match tokio::task::spawn_blocking(move || {
        validate_pending_backends(&pending_envs, &resolver)
    })
    .await
    {
        Ok(result) => result,
        Err(error) => Err(anyhow::anyhow!(
            "environment backend preflight task failed: {error}"
        )),
    };
    if let Err(e) = outcome {
        progress.finish_and_clear();
        json_summary.emit("failed", &RunCounts::default(), vec![]);
        return Err(e);
    }

    Ok(())
}

/// Everything the local execution path needs after the plan-time gates have
/// passed.
pub(crate) struct LocalRunContext<'a> {
    pub jobs: usize,
    pub workflow_dir: &'a Path,
    pub config: &'a mut WorkflowConfig,
    pub dag: &'a mut WorkflowDag,
    pub order: &'a mut Vec<String>,
    pub target: Vec<String>,
    pub module: Vec<String>,
    pub from_rule: Option<String>,
    pub profile: Option<String>,
    pub samples_filter: &'a [String],
    pub checkpoint: &'a Arc<Mutex<CheckpointState>>,
    pub checkpoint_path: &'a Path,
    pub workdir_actual: &'a Arc<PathBuf>,
    pub wildcard_values: &'a Arc<HashMap<String, String>>,
    pub sensitive_values: &'a [String],
    pub tmp_dir_resolved: Option<&'a Path>,
    pub tombstone_keep: &'a HashSet<String>,
    pub exec_config: ExecutorConfig,
    pub run_log: &'a SharedRunLog,
    pub progress: &'a indicatif::ProgressBar,
    pub is_tty: bool,
    pub keep_going: bool,
    pub rerun: bool,
    pub resume_failed: bool,
    pub ai_recover: bool,
    pub no_ai_recover: bool,
    pub ai_max_retries: Option<u32>,
    pub no_report_snapshot: bool,
    pub provenance: bool,
    pub lock_enforcement_active: bool,
    pub apply_patch: Option<&'a Path>,
    pub workflow: &'a Path,
    pub skip_ref_build: bool,
    pub rerun_config_args: Vec<String>,
    pub timeout: String,
    pub retry: u32,
    pub max_threads: u32,
    pub max_memory: u64,
    pub json_summary: &'a mut RunJsonSummary,
}

/// Run the local execution path: create the executor, clear `--resume-failed`
/// state, auto-build references, and drive the event-driven scheduler loop.
pub(crate) async fn execute_local(ctx: LocalRunContext<'_>) -> Result<()> {
    let LocalRunContext {
        jobs,
        workflow_dir,
        config,
        dag,
        order,
        target,
        module,
        from_rule,
        profile,
        samples_filter,
        checkpoint,
        checkpoint_path,
        workdir_actual,
        wildcard_values,
        sensitive_values,
        tmp_dir_resolved,
        tombstone_keep,
        exec_config,
        run_log,
        progress,
        is_tty,
        keep_going,
        rerun,
        resume_failed,
        ai_recover,
        no_ai_recover,
        ai_max_retries,
        no_report_snapshot,
        provenance,
        lock_enforcement_active,
        apply_patch,
        workflow,
        skip_ref_build,
        rerun_config_args,
        timeout,
        retry,
        max_threads,
        max_memory,
        json_summary,
    } = ctx;

    // Same cache dir the executor's EnvironmentResolver uses — reference
    // builds that declare an environment share the env cache with rules.
    let env_cache_dir = exec_config
        .cache_dir
        .clone()
        .unwrap_or_else(|| workdir_actual.as_ref().join(".oxo-flow").join("env-cache"));
    let executor = Arc::new(LocalExecutor::new(exec_config));

    // When --resume-failed is set, clear failed rules from checkpoint so they re-execute.
    if resume_failed && checkpoint_path.exists() {
        let mut ck = checkpoint.lock().await;
        let failed_count = ck.failed_rules.len();
        let completed_count = ck.completed_rules.len();
        ck.failed_rules.clear();
        eprintln!(
            "{} Resuming {} completed, re-running {} failed rules",
            "Resume:".bold().cyan(),
            completed_count,
            failed_count
        );
    }

    // ── Auto-build references (indexes, data files) ──────────────────────
    // The build loop, legacy-state migration, and consumer invalidation
    // live in refs::auto_build_references.
    auto_build_references(
        config,
        dag,
        checkpoint,
        checkpoint_path,
        workdir_actual.as_ref(),
        workflow_dir,
        wildcard_values,
        sensitive_values,
        &env_cache_dir,
        json_summary,
        skip_ref_build,
        tmp_dir_resolved,
    )
    .await?;

    // Event-driven fine-grained scheduler.
    //
    // Instead of group barriers (wait for ALL rules at depth N before starting
    // ANY at depth N+1), each rule is submitted as soon as all its individual
    // dependencies complete.  SchedulerState tracks per-rule status and
    // re-evaluates readiness after every completion event.  This eliminates the
    // "tail latency" problem where a single slow rule in a parallel group delays
    // downstream rules that only depend on already-finished fast rules.
    //
    // Concurrency is still bounded by -j (tokio Semaphore).  ResourcePool
    // (threads/memory/groups) is checked per-rule inside execute_rule_with_config.
    //
    // Checkpoint re-entry and output_pattern replay already ran in
    // `run_command_inner`'s preflight phase
    // (`preflight::replay_and_verify_completions`, before the strict and
    // tombstone analyses that depend on the replayed config/dag/order —
    // review HIGH-1), so this execution path receives the final plan.

    // Parent context the repair loop forwards into its verification rerun
    // (issue #1164 review-R3): the effective workdir, the raw override
    // tokens, and the run-shaping flags the child must re-derive. The
    // plan-shaping flags ride along verbatim — the child replans from the
    // workflow file, and without them a `--samples`/`--target`-restricted
    // parent would "verify" by executing the whole remaining DAG.
    let rerun_ctx = crate::commands::run::repair::RerunContext {
        workdir: Some((**workdir_actual).clone()),
        config_args: rerun_config_args,
        provenance,
        // The verification rerun executes the PATCHED workflow; a parent
        // that enforced the lock (flag OR key) must forward enforcement so
        // the child re-verifies (and fails closed) instead of silently
        // bypassing it, even if the patch flips `[engine] locked` off
        // (review C1).
        locked: lock_enforcement_active,
        jobs: (jobs != 1).then_some(jobs),
        keep_going,
        samples: samples_filter.to_vec(),
        targets: target,
        modules: module,
        from_rule,
        profile,
        timeout: (timeout != "0").then_some(timeout),
        retry: (retry > 0).then_some(retry),
        max_threads: (max_threads > 0).then_some(max_threads),
        max_memory: (max_memory > 0).then_some(max_memory),
    };
    run_scheduler_loop(SchedulerLoopContext {
        jobs,
        rerun_ctx: &rerun_ctx,
        order,
        config,
        dag,
        tombstone_keep,
        workdir_actual,
        tmp_dir_resolved,
        checkpoint,
        checkpoint_path,
        executor: &executor,
        run_log,
        progress,
        is_tty,
        keep_going,
        rerun,
        ai_recover,
        no_ai_recover,
        ai_max_retries,
        no_report_snapshot,
        provenance,
        sensitive_values,
        wildcard_values,
        samples_filter,
        workflow,
        apply_patch,
        json_summary,
    })
    .await
}

/// The scheduled rules grouped into the DAG's parallel waves (issue #1080
/// R1). Filtering the structural groups to the execution set keeps a
/// targeted run (`-t`) from borrowing unrelated parallelism for its
/// oversubscription estimate.
fn scheduled_waves<'a>(dag: &WorkflowDag, scheduled: &[&'a Rule]) -> Vec<Vec<&'a Rule>> {
    let by_name: std::collections::HashMap<&str, &'a Rule> = scheduled
        .iter()
        .map(|rule| (rule.name.as_str(), *rule))
        .collect();
    let mut waves: Vec<Vec<&'a Rule>> = dag
        .parallel_groups()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|group| {
            let members: Vec<&'a Rule> = group
                .iter()
                .filter_map(|name| by_name.get(name.as_str()).copied())
                .collect();
            (!members.is_empty()).then_some(members)
        })
        .collect();
    if waves.is_empty() {
        waves.push(scheduled.to_vec());
    }
    waves
}
