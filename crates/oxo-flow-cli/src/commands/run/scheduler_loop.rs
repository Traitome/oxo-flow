//! Fine-grained, event-driven scheduler execution loop.
//!
//! Replaces group barriers with immediate task dispatch upon dependency satisfaction.
//! Handles disk-pressure monitoring, lost-wakeup watchdogs, signal interception,
//! task reaping, failure aborts, and post-run completion coordination.

use super::*;
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::executor::LocalExecutor;
use oxo_flow_core::executor::TailCapture;
use oxo_flow_core::executor::checkpoint::CheckpointState;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use tokio::sync::Mutex;

/// Parameters needed to execute the event-driven scheduler loop.
pub(crate) struct SchedulerLoopContext<'a> {
    pub jobs: usize,
    pub order: &'a mut Vec<String>,
    pub config: &'a mut WorkflowConfig,
    pub dag: &'a mut WorkflowDag,
    pub tombstone_keep: &'a HashSet<String>,
    pub workdir_actual: &'a Arc<PathBuf>,
    pub tmp_dir_resolved: Option<&'a Path>,
    pub checkpoint: &'a Arc<Mutex<CheckpointState>>,
    pub checkpoint_path: &'a Path,
    pub executor: &'a Arc<LocalExecutor>,
    pub run_log: &'a SharedRunLog,
    pub progress: &'a indicatif::ProgressBar,
    pub is_tty: bool,
    pub keep_going: bool,
    pub rerun: bool,
    pub ai_recover: bool,
    /// Issue #1164 loop guard: the verification rerun the repair loop
    /// spawns passes `--no-ai-recover`, disabling recovery (and therefore
    /// any nested repair) for the child run.
    pub no_ai_recover: bool,
    pub ai_max_retries: Option<u32>,
    pub no_report_snapshot: bool,
    pub provenance: bool,
    pub sensitive_values: &'a [String],
    pub wildcard_values: &'a Arc<HashMap<String, String>>,
    pub samples_filter: &'a [String],
    pub workflow: &'a Path,
    pub json_summary: &'a mut RunJsonSummary,
    /// Parent context forwarded into the repair loop's verification rerun
    /// (issue #1164 review-R3): workdir, config overrides, provenance,
    /// concurrency, keep-going — so the child re-derives the same run.
    pub rerun_ctx: &'a crate::commands::run::repair::RerunContext,
    /// Issue #1302: the reviewed repair document path (`--apply-patch <FILE>`)
    /// forwarded to the failure-abort handler, which applies it through the
    /// same verified-repair path `--ai-recover` uses.
    pub apply_patch: Option<&'a Path>,
    /// Early-cutoff evidence; `None` unless `[engine] content_aware_cutoff`.
    pub cutoff: Option<CutoffGate>,
}

/// Record a post-completion processing failure (checkpoint re-entry,
/// output_pattern discovery): fail the rule, persist the checkpoint, and
/// attribute the failure so the run summary shows the same diagnostics the
/// log does (issue #83 WS2). Both callers previously duplicated this ~35-line
/// block and had drifted on the `required` lookup — one read the cloned
/// checkpoint rule, the other re-read config with `unwrap_or(true)`;
/// consolidating forces a single attribution semantics (config lookup,
/// defaulting to required only when the rule is unknown).
#[allow(clippy::too_many_arguments)]
async fn record_processing_failure(
    config: &WorkflowConfig,
    workdir_actual: &Path,
    checkpoint: &Arc<Mutex<CheckpointState>>,
    checkpoint_path: &Path,
    failed_rules_set: &Arc<Mutex<HashSet<String>>>,
    failures: &Arc<Mutex<Vec<(String, String)>>>,
    fail_count: &AtomicUsize,
    non_required_fail_count: &AtomicUsize,
    success_count: &AtomicUsize,
    rule: &str,
    log_message: &'static str,
    reason_prefix: &str,
    error: &anyhow::Error,
) -> oxo_flow_core::executor::JobRecord {
    tracing::error!(rule = %rule, error = %error, log_message);
    let required = config.get_rule(rule).map(|r| r.required).unwrap_or(true);
    let record = oxo_flow_core::executor::JobRecord {
        selected_backend: crate::commands::env_prefer::selected_backend_for_rule(config, rule),
        resources: None,
        signal: None,
        rule: rule.to_string(),
        status: oxo_flow_core::executor::JobStatus::Failed,
        enqueued_at: None,
        started_at: None,
        finished_at: None,
        exit_code: Some(1),
        stdout: None,
        stderr: None,
        command: None,
        retries: 0,
        skip_reason: Some(format!("{reason_prefix}: {error}")),
        max_rss_mb: None,
        cpu_seconds: None,
        caption: config
            .get_rule(rule)
            .and_then(|r| oxo_flow_core::executor::process::rule_report_caption(r, workdir_actual)),
    };
    failed_rules_set.lock().await.insert(rule.to_string());
    {
        let mut ck = checkpoint.lock().await;
        ck.record_run(&record, &TailCapture::from_env(workdir_actual));
        ck.mark_failed(rule);
        if let Err(save_err) = ck.save_to_file_async(checkpoint_path).await {
            tracing::warn!("Failed to save checkpoint: {save_err}");
        }
    }
    {
        let mut f = failures.lock().await;
        let reason = if required {
            format!("{reason_prefix}: {error}")
        } else {
            format!("{reason_prefix}: {error} (non-required)")
        };
        f.push((rule.to_string(), reason));
    }
    // The task already accounted this rule as a success before the
    // post-completion processing hook ran; demote it so the summary never
    // reports the same rule as both succeeded and failed (review finding).
    let _ = success_count.fetch_update(
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
        |n| n.checked_sub(1),
    );
    if required {
        fail_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    } else {
        non_required_fail_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    record
}

/// Precomputed skip decision for a checkpoint-completed rule (E6):
/// `Mark` skips unconditionally (existence-only evidence); `Verify` holds
/// the rule, its merged wildcard scope, and the recorded output-hash
/// submap, and defers to the shared core verifier after the checkpoint
/// lock is released.
enum PreSkipDecision {
    Mark,
    Verify(
        Box<oxo_flow_core::Rule>,
        oxo_flow_core::wildcard::WildcardValues,
        std::collections::BTreeMap<String, String>,
    ),
}

/// Mark a rule as pre-completed without re-executing it: scheduler slot,
/// synthetic success record, skip counter, narration, and progress bar.
/// Shared by the existence-only path and the checksum-verified path so
/// both emit byte-identical accounting.
///
/// Also persists a skip marker as the rule's LATEST attempt (issue #1371
/// review I4): `completed_rules` keeps it for reuse, but without the marker
/// `report --resource-ledger` would present the previous run's benchmark and
/// timestamps as this run's work.
#[allow(clippy::too_many_arguments)]
async fn mark_pre_completed(
    rule_name: &str,
    submitted: &mut HashSet<String>,
    sched: &mut oxo_flow_core::scheduler::SchedulerState,
    config: &WorkflowConfig,
    workdir: &Path,
    skipped_count: &AtomicUsize,
    is_tty: bool,
    run_log: Option<&SharedRunLog>,
    progress: &indicatif::ProgressBar,
    checkpoint: &Arc<Mutex<CheckpointState>>,
) {
    {
        let mut ck = checkpoint.lock().await;
        // Mark the latest attempt without touching the last real
        // rule_runs record. The caller saves the checkpoint once after the
        // whole pre-skip round — one fsync instead of one per rule.
        ck.record_skipped_attempt(rule_name, "outputs up-to-date");
    }
    // Issue #1621: an up-to-date reused output may be an absolute/`..`
    // symlink accepted by local verification but rejected by remote
    // result-pull extraction / Web delivery. This pre-completed path never
    // reaches the executor's own freshness gate, so warn here too.
    if let Some(rule) = config.get_rule(rule_name) {
        let mut values = config.config_placeholder_values();
        for (key, value) in config.instance_bindings(rule_name) {
            values.insert(key, value);
        }
        for diagnostic in
            oxo_flow_core::symlink_policy::rule_output_symlink_diagnostics(rule, workdir, &values)
        {
            tracing::warn!(rule = %rule_name, "{}", diagnostic);
        }
    }
    submitted.insert(rule_name.to_string());
    sched.mark_completed(oxo_flow_core::executor::JobRecord {
        selected_backend: crate::commands::env_prefer::selected_backend_for_rule(config, rule_name),
        resources: None,
        signal: None,
        rule: rule_name.to_string(),
        status: oxo_flow_core::executor::JobStatus::Success,
        enqueued_at: None,
        started_at: None,
        finished_at: None,
        exit_code: Some(0),
        stdout: None,
        stderr: None,
        command: None,
        retries: 0,
        skip_reason: None,
        max_rss_mb: None,
        cpu_seconds: None,
        caption: config
            .get_rule(rule_name)
            .and_then(|r| oxo_flow_core::executor::process::rule_report_caption(r, workdir)),
    });
    skipped_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if !is_tty {
        diagnostic_narrate(
            format_args!("  {} {} (already completed)", "⊝".dimmed(), rule_name),
            run_log,
        );
    }
    progress.inc(1);
}

pub(crate) async fn run_scheduler_loop(ctx: SchedulerLoopContext<'_>) -> anyhow::Result<()> {
    let SchedulerLoopContext {
        jobs,
        rerun_ctx,
        order,
        config,
        dag,
        tombstone_keep,
        workdir_actual,
        tmp_dir_resolved,
        checkpoint,
        checkpoint_path,
        executor,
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
        cutoff,
        json_summary,
    } = ctx;
    let cutoff = cutoff.map(Arc::new);

    let success_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fail_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let provenance_recorded = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let non_required_fail_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let skipped_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let failed_rules_set: Arc<Mutex<std::collections::HashSet<String>>> =
        Arc::new(Mutex::new(std::collections::HashSet::new()));
    let skipped_no_output: Arc<Mutex<HashMap<String, String>>> =
        Arc::new(Mutex::new(HashMap::new()));
    let failures: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let blocked: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let rule_names: Vec<String> = order.to_vec();
    let rule_name_refs: Vec<&str> = rule_names.iter().map(String::as_str).collect();
    // `[engine] dispatch_order` (issue #1089): captured once up front, like
    // `priority_map` below — both are ordering inputs over the initial
    // instance set.
    let dispatch = oxo_flow_core::scheduler::DispatchKeys::from_config(config);
    let mut sched = oxo_flow_core::scheduler::SchedulerState::new(&rule_name_refs)
        .with_dispatch(dispatch.clone());
    let mut order_set: std::collections::HashSet<String> = order.iter().cloned().collect();
    let run_started = std::time::Instant::now();
    let semaphore = Arc::new(tokio::sync::Semaphore::new(jobs.max(1)));
    let mut join_set = tokio::task::JoinSet::new();
    let mut submitted: std::collections::HashSet<String> = std::collections::HashSet::new();
    // Task id → rule name for panic attribution (issue #136 fix 2): a
    // panicked task leaves the JoinSet without its payload, so the id is
    // the only way to learn which rule died and release its scheduler slot.
    let mut task_rule: std::collections::HashMap<tokio::task::Id, String> =
        std::collections::HashMap::new();
    // Task id → abort handle (issue #872): the watchdog requeue aborts a
    // specific stuck spawn task; `JoinSet` itself cannot abort by id.
    let mut task_abort: std::collections::HashMap<tokio::task::Id, tokio::task::AbortHandle> =
        std::collections::HashMap::new();

    // Pre-process checkpoint-completed rules so they are never re-submitted.
    //
    // Checksum-opted rules (issue #1013 E6) get a freshness verdict before
    // the skip: a recorded output hash that no longer matches the file must
    // NOT be pre-skipped — the rule flows into normal scheduling, where the
    // executor's own freshness gate (process.rs) re-executes it and
    // re-records the checksum. Both sides call the same core verifier
    // (`should_skip_rule_with_checksums`), so the two gates cannot drift.
    // The verdict hashes up to 64 MiB per output (#527) and must not run
    // under the checkpoint mutex, so candidates are collected under the
    // lock and verified after release, preserving `order`.
    let mut pre_skip_decisions: Vec<(String, PreSkipDecision)> = Vec::new();
    {
        let ck = checkpoint.lock().await;
        for rule_name in order.iter() {
            // A rule still marked running (issue #685) or otherwise
            // recorded as interrupted (issue #1083/#1630) is never "already
            // completed": the previous run died with it mid-flight, its
            // outputs may be half-written, and treating it as done would
            // silently skip real work.
            if ck.is_running(rule_name) || ck.was_interrupted(rule_name) {
                continue;
            }
            // `order` is a DAG topological walk (unique entries) and
            // `order_set` is derived from it, so membership is tautological
            // here; `submitted` starts empty and only ever receives the
            // rule being processed, so neither needs re-checking.
            if !(ck.is_completed(rule_name) && !rerun) {
                continue;
            }
            // Shared with dry-run's read-only preview (issue #66).
            // Tombstoned rules count as up to date while no dependent
            // needs their outputs.
            if tombstone_keep.contains(rule_name) {
                pre_skip_decisions.push((rule_name.clone(), PreSkipDecision::Mark));
                continue;
            }
            let Some(rule) = config.get_rule(rule_name) else {
                // Unknown rule name: the historical `.unwrap_or(true)`
                // treated it as up to date.
                pre_skip_decisions.push((rule_name.clone(), PreSkipDecision::Mark));
                continue;
            };
            // Mirror the executor gate's map builder (process.rs): only
            // when EVERY expanded output has a recorded hash does the
            // checksum verdict apply; anything else keeps the exact
            // existence-only path below. The merged scope (run-level
            // wildcard values + this instance's bindings) is what the
            // executor's gate sees after execute_rule_with_bindings.
            let mut scope = (**wildcard_values).clone();
            for (key, value) in config.instance_bindings(rule_name) {
                scope.insert(key, value);
            }
            let expanded_outputs: Vec<String> = rule
                .output
                .iter()
                .map(|o| oxo_flow_core::executor::checkpoint::expand_config_in_path(o, &scope))
                .collect();
            let full_coverage = !expanded_outputs.is_empty()
                && expanded_outputs
                    .iter()
                    .all(|o| ck.checksums.contains_key(o));
            if full_coverage {
                // Submap clone (#268 item 4): only this rule's entries
                // travel to the verifier, not the whole checkpoint map.
                let submap: std::collections::BTreeMap<String, String> = expanded_outputs
                    .iter()
                    .filter_map(|o| ck.checksums.get(o).map(|v| (o.clone(), v.clone())))
                    .collect();
                pre_skip_decisions.push((
                    rule_name.clone(),
                    PreSkipDecision::Verify(Box::new(rule.clone()), scope, submap),
                ));
            } else if crate::commands::run_preview::rule_outputs_exist(
                rule,
                workdir_actual.as_ref(),
                wildcard_values,
            ) {
                pre_skip_decisions.push((rule_name.clone(), PreSkipDecision::Mark));
            }
        }
    }
    // Verdicts after the lock release (bulk hashing on the blocking pool).
    let had_pre_skip_candidates = !pre_skip_decisions.is_empty();
    for (rule_name, decision) in pre_skip_decisions {
        match decision {
            PreSkipDecision::Mark => {
                mark_pre_completed(
                    &rule_name,
                    &mut submitted,
                    &mut sched,
                    config,
                    workdir_actual.as_ref(),
                    skipped_count.as_ref(),
                    is_tty,
                    Some(run_log),
                    progress,
                    checkpoint,
                )
                .await
            }
            PreSkipDecision::Verify(rule, scope, submap) => {
                if oxo_flow_core::executor::checkpoint::should_skip_rule_with_checksums_async(
                    &rule,
                    workdir_actual.as_ref(),
                    &scope,
                    Some(&submap),
                )
                .await
                {
                    mark_pre_completed(
                        &rule_name,
                        &mut submitted,
                        &mut sched,
                        config,
                        workdir_actual.as_ref(),
                        skipped_count.as_ref(),
                        is_tty,
                        Some(run_log),
                        progress,
                        checkpoint,
                    )
                    .await;
                }
                // else: a recorded hash diverges from the file on disk —
                // decline the skip and leave the rule unsubmitted so the
                // executor's freshness gate re-executes it (issue #1013 E6).
            }
        }
    }
    // One save for every skip marker this round (instead of one per rule).
    if had_pre_skip_candidates {
        let ck = checkpoint.lock().await;
        if let Err(e) = ck.save_to_file_async(checkpoint_path).await {
            tracing::warn!("Failed to save checkpoint (pre-completed skips): {e}");
        }
    }

    // Ready-list ordering (age_ready_list below, called every dispatch
    // round): the scheduler's ready rules are filtered to this run's order
    // set minus already-submitted rules, then sorted by EFFECTIVE priority
    // — declared priority plus the rounds a rule has waited ready-but-not-
    // submitted (the aging counter of issue #123, cluster-side issue #134)
    // — descending, ties broken by the configured dispatch order (name by
    // default, sample-aware under issue #1089). Priorities are captured
    // ONCE up front: the config mutates mid-run across checkpoint re-entry
    // (issue #78 P3), and re-reading priorities per round would drift the
    // ordering.
    let priority_map: std::collections::HashMap<String, i32> = config
        .rules
        .iter()
        .map(|r| (r.name.clone(), r.priority))
        .collect();
    // Fair-dispatch aging (issue #123): every dispatch round a rule spends
    // ready-but-not-submitted adds AGING_STEP to its effective priority, so
    // high-priority rules that keep failing/re-occupying slots cannot starve
    // their lower-priority producers forever (live: auto-sra dumps at p10
    // starved behind merges at p20 sharing the limit_merge group). Aging
    // only matters under contention — with free slots everything submits
    // immediately and the relative order is unchanged.
    const AGING_STEP: i32 = 1;
    // OPT-03 (issue #1520): post-child bookkeeping runs under its own
    // bounded limiter (same width as -j) and reports child exits to the run
    // loop, which frees the scheduler's running-count slot at child exit
    // instead of at task return.
    let bookkeeping = Arc::new(tokio::sync::Semaphore::new(jobs.max(1)));
    let exited_children: std::sync::Arc<tokio::sync::Mutex<Vec<String>>> = Default::default();
    // OPT-04 (issue #1520): one content-hash memo per run — strictly this
    // run's lifetime, so hashes are never reused across runs.
    let content_memo =
        std::sync::Arc::new(oxo_flow_core::executor::content_hash_memo::ContentHashMemo::new());
    let task_ctx = Arc::new(TaskContext {
        executor: executor.clone(),
        checkpoint: checkpoint.clone(),
        workdir_actual: workdir_actual.clone(),
        task_run_log: Arc::clone(run_log),
        sensitive_values: sensitive_values.to_vec(),
        failures: failures.clone(),
        failed_rules_set: failed_rules_set.clone(),
        skipped_no_output: skipped_no_output.clone(),
        success_count: success_count.clone(),
        fail_count: fail_count.clone(),
        non_required_fail_count: non_required_fail_count.clone(),
        skipped_count: skipped_count.clone(),
        provenance_recorded: provenance_recorded.clone(),
        provenance,
        is_tty,
        semaphore: semaphore.clone(),
        bookkeeping: bookkeeping.clone(),
        exited_children: exited_children.clone(),
        webhook: config.webhook.clone(),
        content_memo,
        workflow_name: config.workflow.name.clone(),
        cutoff: cutoff.clone(),
    });

    // How each rule settled, for the early cutoff's dispatch-time decision.
    // Everything submitted so far was reused from the checkpoint.
    let mut settled: HashMap<String, UpstreamOutcome> = submitted
        .iter()
        .map(|name| (name.clone(), UpstreamOutcome::Unchanged))
        .collect();

    let mut waited_rounds: std::collections::HashMap<String, i32> = Default::default();

    // Spawn watchdog (issue #685): wall-clock time each rule was marked
    // running, used to detect rules stuck in Running without ever spawning
    // a child process (lost wakeup wedge). Entries are removed in the
    // common completion funnel below; cleanup on every terminal path.
    let mut running_since: std::collections::HashMap<String, std::time::Instant> =
        Default::default();
    // Fire counters (issue #872): the watchdog re-arms every threshold
    // interval instead of reporting once per rule per run. A rule reaching
    // `watchdog_requeue_fires` idle fires (dispatched but never forked) is
    // requeued to Pending; time spent queued in the pool never counts.
    let watchdog_requeue_fires = watchdog_requeue_fires();
    let watchdog_threshold = spawn_watchdog_threshold();
    let mut spawn_watchdog = SpawnWatchdog::new(watchdog_threshold, watchdog_requeue_fires);
    let mut watchdog_tick =
        tokio::time::interval(std::time::Duration::from_secs(SPAWN_WATCHDOG_TICK_SECS));

    // #843 disk-pressure monitor: level thresholds resolved once from the
    // validated config (None = feature off — zero monitoring overhead).
    let disk_thresholds = config.engine.as_ref().and_then(|e| e.disk_thresholds());
    let mut disk_monitor = oxo_flow_core::scheduler::DiskPressureMonitor::new(
        disk_thresholds.map_or(0, |t| t.0),
        disk_thresholds.map_or(0, |t| t.1),
    );
    let mut disk_tick = tokio::time::interval(std::time::Duration::from_secs(disk_tick_secs()));
    // Grace rounds accumulated while parked under Hold with nothing in
    // flight; disk recovery resets it.
    let mut disk_hold_rounds: u32 = 0;
    let disk_hold_abort_rounds = disk_hold_abort_rounds();

    // #1400 enforced cost budget: resolved once from the validated config.
    // When `[resource_budget] max_cost` is absent the whole gate below is
    // skipped (zero overhead) and the loop behaves exactly as before.
    let cost_budget = config
        .resource_budget
        .as_ref()
        .and_then(|b| b.max_cost.clone());
    // The most recent terminal cost outcome (review F3, issue #1837): the
    // gate recomputes the accrual every round from the checkpoint, so when
    // the run ends with every rule terminal and this holds, the run either
    // completed (or failed by its own counts) WHILE over the declared cap, or
    // ran to completion under `on_unknown = "report"` with an unknown accrual
    // — `handle_run_completion` attaches the detail (and tells the two apart
    // by `must_stop()`) so neither outcome is silent.
    let mut cost_breach: Option<oxo_flow_core::cost_budget::CostAccrual> = None;

    // OPT-03 stage 2 (issue #1520): terminal records persist through the
    // dispatch-batch save, this debounce window, and the final settle save.
    const TERMINAL_FLUSH_K: usize = 16;
    const TERMINAL_FLUSH_T: std::time::Duration = std::time::Duration::from_millis(250);
    let mut last_terminal_save = std::time::Instant::now();

    // ---- main event loop -------------------------------------------------

    // Termination signals (audit C14): SIGINT/SIGTERM/SIGHUP stop the run
    // through `terminate_on_signal` instead of killing the process outright.
    // A watch channel keeps the wait re-armable across loop iterations, the
    // way a oneshot receiver could only be awaited once.
    let (signal_tx, mut signal_rx) = tokio::sync::watch::channel(None::<InterruptSignal>);
    tokio::spawn(async move {
        if let Some(signal) = wait_for_termination_signal().await
            && signal_tx.send(Some(signal)).is_err()
        {
            // The run loop is gone but the handlers are still installed, so
            // a late signal must still end the process.
            crate::background::remove_pid_file_from_env();
            std::process::exit(signal.exit_code());
        }
    });

    loop {
        // OPT-03 (issue #1520 stage 1): free the scheduler's running-count
        // slot for every rule whose CHILD exited but whose task is still
        // bookkeeping. Status stays Running — dependents are admitted only
        // by `sched.mark_completed`, which fires after the task returned, so
        // the dispatch cap turns the slot over without changing the
        // crash-ordering contract.
        for exited in exited_children.lock().await.drain(..) {
            sched.mark_child_exited(&exited);
        }
        // OPT-03 stage 2: debounced terminal flush. Terminal records buffer
        // in memory (task paths no longer save per rule); a dispatch-batch
        // save covers them when children are about to start, and this flush
        // bounds the window to K completions / T ms when nothing dispatches
        // (a long join wait, a parked run). Losing a terminal save costs
        // re-execution on resume — the existing contract.
        let flush_owed = {
            let ck = checkpoint.lock().await;
            let dirty = ck.dirty_count();
            dirty > 0
                && (dirty >= TERMINAL_FLUSH_K || last_terminal_save.elapsed() >= TERMINAL_FLUSH_T)
        };
        if flush_owed {
            let ticket = {
                let ck = checkpoint.lock().await;
                ck.stage_save(checkpoint_path)
            };
            match ticket {
                Ok(ticket) => {
                    if let Err(e) = ticket.commit().await {
                        tracing::warn!("Failed to flush checkpoint (debounced): {e}");
                    } else {
                        last_terminal_save = std::time::Instant::now();
                    }
                }
                Err(e) => tracing::warn!("Failed to stage checkpoint flush: {e}"),
            }
        }

        // #843 disk-pressure gate — measure BEFORE any dispatch decision so
        // a floor crossing narrates once (crossing dedup inside the monitor)
        // and enforces its policy this round.
        if disk_thresholds.is_some() {
            let mut n = |args: std::fmt::Arguments<'_>| {
                diagnostic_narrate(args, Some(run_log));
            };
            let was_hold =
                disk_monitor.last_level() >= oxo_flow_core::scheduler::DiskPressureLevel::Hold;
            let level = disk_monitor.observe(workdir_actual.as_ref(), &mut n);
            let hold = level >= oxo_flow_core::scheduler::DiskPressureLevel::Hold;
            let threshold_mb = disk_thresholds.map_or(0, |t| t.0);
            let free_mb = disk_monitor.last_available_mb().unwrap_or(0);
            // Issue #1463 F5: a hold that engages while rules are in flight
            // is a structured event, not just a human line — a JSON monitor
            // must be able to tell "waiting under disk pressure" from
            // "stuck". The parked (nothing-in-flight) case emits below; do
            // not double-emit it here.
            if hold && !was_hold && sched.running_count() > 0 {
                emit_execution_event(oxo_flow_core::executor::ExecutionEvent::DispatchHeld {
                    reason: "disk_pressure".to_string(),
                    free_mb,
                    threshold_mb,
                    in_flight: sched.running_count(),
                });
            }

            // Reclaim BEFORE the Hold-park decision (review F1): a run that
            // starts below the floor — or falls through to Hold within a
            // single tick — must still get a reclaim pass before parking,
            // or the "nothing left to reclaim" abort below is untrue and
            // reclaimable intermediates are never released.
            if level >= oxo_flow_core::scheduler::DiskPressureLevel::Reclaim {
                // Completed temporary rules whose dependents are all done
                // no longer need their outputs.
                let wildcards = wildcard_values.clone();
                let candidates = {
                    let ck = checkpoint.lock().await;
                    oxo_flow_core::scheduler::reclaim_candidates(
                        &config.rules,
                        dag,
                        &ck,
                        workdir_actual.as_ref(),
                        &wildcards,
                        &config.expansion_templates,
                    )
                };
                for candidate in candidates {
                    if let Err(reclaim_err) = reclaim_rule_outputs(
                        &candidate,
                        workdir_actual.as_ref(),
                        checkpoint,
                        checkpoint_path,
                        run_log,
                    )
                    .await
                    {
                        diagnostic_narrate(
                            format_args!(
                                "  {} reclaim of '{}' failed: {reclaim_err}",
                                "!".yellow(),
                                candidate.rule
                            ),
                            Some(run_log),
                        );
                    }
                }
            }
            if hold && !sched.is_complete() && sched.running_count() == 0 && join_set.is_empty() {
                // Nothing in flight and nothing dispatchable: park for a
                // tick (external space may free up) and re-measure. After
                // disk_hold_abort_rounds consecutive parked rounds below the
                // floor, abort budget-abort style — reclaim has already fired
                // above, before the park decision; if the disk is still full,
                // no progress is possible.
                //
                // Issue #1463 F5: every parked round is a structured
                // `dispatch_held` heartbeat (bounded: one per
                // `OXO_FLOW_DISK_TICK_SECS`), so JSON monitors see the run
                // is waiting on disk rather than wedged. The first hold
                // iteration and the abort round emit too.
                emit_execution_event(oxo_flow_core::executor::ExecutionEvent::DispatchHeld {
                    reason: "disk_pressure".to_string(),
                    free_mb,
                    threshold_mb,
                    in_flight: sched.running_count(),
                });
                if disk_hold_rounds >= disk_hold_abort_rounds {
                    {
                        let ck = checkpoint.lock().await;
                        if let Err(save_err) = ck.save_to_file_async(checkpoint_path).await {
                            // The abort message below points the user at the
                            // checkpoint — under disk pressure the save is
                            // precisely what is most likely to fail, so the
                            // resume-from-stale-state case must be visible.
                            tracing::warn!(
                                "Failed to save checkpoint before disk-pressure abort: {save_err}"
                            );
                        }
                    }
                    progress.finish_and_clear();
                    json_summary.emit("failed", &RunCounts::default(), vec![]);
                    anyhow::bail!(
                        "disk pressure: {}MB free is below min_free_disk ({}MB) with no rules \
                         in flight and nothing left to reclaim — the run cannot make progress. \
                         Free space manually (delete intermediates or run `oxo-flow clean`), \
                         then resume from the checkpoint, or lower [engine] min_free_disk.",
                        oxo_flow_core::scheduler::check_available_disk_mb(workdir_actual.as_ref())
                            .unwrap_or(0),
                        disk_thresholds.map_or(0, |t| t.0),
                    );
                }
                disk_hold_rounds += 1;
                tokio::time::sleep(std::time::Duration::from_secs(disk_tick_secs())).await;
                // Park takes precedence over the deadlock check below: a
                // stalled-but-under-pressure run still terminates here via the
                // abort rounds above (bounded by disk_hold_abort_rounds ×
                // disk_tick_secs), so delaying the check cannot hang the run.
                continue;
            }
            // Any pass that is not a parked hold clears the grace counter.
            disk_hold_rounds = 0;
        }

        // #1400 enforced cost budget: accrue the declared rate table over the
        // rules that ALREADY executed (read straight from the checkpoint's
        // resource_usage via the canonical `resource_ledger` builder — reused,
        // never a hand copy) and, once the cap is reached — or the total is
        // unknowable under a `refuse` policy, or a currency mismatch was
        // reported — withhold every NEW dispatch this round. In-flight rules
        // are left alone (nothing is ever killed). Skipped entirely when
        // `[resource_budget] max_cost` is not declared.
        //
        // The accrual runs BEFORE the deadlock check below: a latched budget
        // stop outranks the deadlock diagnosis exactly as the disk park above
        // outranks it. Review F1: with the gate latched, a rule blocked on a
        // failed upstream stays Pending and never becomes `ready`, so the bare
        // deadlock check would mis-report a budget-stopped run as a malformed
        // DAG — the stranded-work abort (and the terminal-breach completion)
        // below is the correct ending for a capped run.
        let mut cost_gate_fired = false;
        let mut cost_accrual: Option<oxo_flow_core::cost_budget::CostAccrual> = None;
        if let Some(budget) = &cost_budget {
            let rules = {
                let ck = checkpoint.lock().await;
                oxo_flow_core::resource_ledger::build_resource_ledger(&ck, None, None, None).rules
            };
            let accrual = oxo_flow_core::cost_budget::accrue_cost(&rules, budget);
            if accrual.must_stop() {
                cost_gate_fired = true;
                cost_breach = Some(accrual.clone());
                cost_accrual = Some(accrual);
            } else {
                // The local gate recomputes per round (unlike the cluster
                // driver's sticky latch): a later round that no longer
                // must-stop — a retry replaced a failed rule's recorded
                // metrics, or an unknown metric resolved — must clear an
                // earlier round's marker, or a run that completed under cap
                // would report a stale breach (review finding 1). The one
                // non-stop outcome that is kept is the `on_unknown = "report"`
                // unknown residual (issue #1837): the run continues, and
                // `handle_run_completion` surfaces it in the summary and
                // console instead of leaving it to the ledger alone.
                cost_breach = accrual.reports_unknown_residual().then(|| accrual.clone());
            }
        }

        // Check deadlock before each scheduling round — deferred whenever a
        // cost stop is latched (the gate above; the disk park above the gate
        // makes the same precedence trade, bounded the same way: a latched
        // run always terminates at the stranded-work abort or the loop
        // break, never here).
        if !cost_gate_fired
            && !sched.is_complete()
            && sched.running_count() == 0
            && join_set.is_empty()
        {
            sched.check_deadlock(dag)?;
        }

        // Submit every rule whose dependencies are now satisfied — capped to
        // the free -j slots so the semaphore queue never builds, and the
        // ready list (aged by age_ready_list) decides dispatch order fairly.
        let ready = age_ready_list(
            sched.ready_rules(dag)?,
            &order_set,
            &submitted,
            &priority_map,
            &waited_rounds,
            &dispatch,
        );
        // jobs was clamped to >= 1 at run_command entry, so a raw 0 can
        // never silently suppress all submissions (issue #136 fix 1).
        // Under #843 Hold, new dispatches are withheld entirely — in-flight
        // rules continue to completion. #1400 cost gate: once the declared
        // budget is reached (or unknowable under `refuse`, or a currency
        // mismatch fired) no NEW rule is dispatched either; in-flight rules
        // still run to completion.
        let available = if cost_gate_fired
            || (disk_thresholds.is_some()
                && disk_monitor.last_level() >= oxo_flow_core::scheduler::DiskPressureLevel::Hold)
        {
            0
        } else {
            jobs.saturating_sub(sched.running_count())
        };
        let to_submit: Vec<String> = ready.iter().take(available).cloned().collect();
        for name in ready.iter().skip(available) {
            *waited_rounds.entry(name.clone()).or_insert(0) += AGING_STEP;
        }

        // #1400 cost-budget abort: the gate fired, nothing is in flight, and
        // rules remain Pending that may never be dispatched — no progress is
        // possible. Take the same abort path as the #843 disk-pressure ladder:
        // persist the checkpoint, then fail the run with a structured status.
        //
        // Review F1: "Pending" is broader than `ready` — a rule blocked on a
        // failed upstream never appears in `ready_rules` (a failed dependency
        // satisfies nothing), yet under a latched stop it is stranded exactly
        // the same. Review F3: when NO rule is Pending (the last settle pushed
        // the accrual over the cap) there is nothing left to protect — the run
        // falls through to normal completion and `handle_run_completion`
        // attaches the breach detail from `cost_breach` instead of aborting.
        if let Some(accrual) = &cost_accrual
            && sched.running_count() == 0
            && join_set.is_empty()
        {
            let stranded = sched.pending_rules();
            if !stranded.is_empty() {
                {
                    let ck = checkpoint.lock().await;
                    if let Err(save_err) = ck.save_to_file_async(checkpoint_path).await {
                        tracing::warn!(
                            "Failed to save checkpoint before cost-budget abort: {save_err}"
                        );
                    }
                }
                progress.finish_and_clear();
                let counts = RunCounts {
                    succeeded: success_count.load(std::sync::atomic::Ordering::Relaxed),
                    skipped: skipped_count.load(std::sync::atomic::Ordering::Relaxed),
                    failed: fail_count.load(std::sync::atomic::Ordering::Relaxed),
                    non_required_failed: non_required_fail_count
                        .load(std::sync::atomic::Ordering::Relaxed),
                    blocked: blocked.lock().await.len(),
                };
                json_summary.set_cost_budget(cost_budget_detail(accrual, &stranded));
                json_summary.emit("cost_budget_exceeded", &counts, vec![]);
                anyhow::bail!("{}", cost_budget_abort_message(accrual, stranded.len()));
            }
        }

        // OPT-03 (issue #1520) dispatch shape: pass 1 does the blocked-rule
        // accounting and marks the whole batch running in memory; ONE durable
        // save then covers the batch's running marks AND every terminal
        // record buffered since the last save; pass 2 spawns the children.
        // The durable write happens BEFORE any child of the batch starts
        // (issue #685 ask 3 / #1083): a crash from here on leaves an honest
        // in-flight set, and a FAILED save aborts dispatch fail-closed — a
        // warning would let children run whose in-flight marks never reached
        // disk. Because the save also persists the buffered terminal records
        // of the previous round, a steady-state round costs one whole-state
        // write instead of two (one per terminal + one per spawn mark).
        struct SpawnPlan {
            rule_name: String,
            rule: oxo_flow_core::rule::Rule,
            instance_bindings: HashMap<String, String>,
            rule_caption: Option<String>,
            when_gated_off: bool,
            cutoff: Option<CutoffCandidate>,
        }
        let mut spawn_batch: Vec<SpawnPlan> = Vec::new();
        let mut dispatch_abort_rule: Option<String> = None;
        for rule_name in &to_submit {
            let rule = config.get_rule(rule_name).cloned();
            let rule_is_optional = rule.as_ref().is_some_and(|r| r.optional.is_optional());
            // Evaluate the rule's own `when` gate BEFORE blocked-dependency
            // classification (issue #1669): preview treats `when` as dominant
            // (`SkippedByWhen`, never `BlockedOptionalDependency`), and the
            // executor evaluates the gate before running. A when-false rule
            // downstream of a skipped optional (or failed) upstream therefore
            // skips by its own condition instead of failing as blocked. The
            // shared predicate keeps preview, local run, and cluster aligned.
            let when_gated_off = rule.as_ref().is_some_and(|rule| {
                crate::commands::run_preview::when_condition_false(
                    rule,
                    config,
                    wildcard_values,
                    Some(workdir_actual.as_ref().as_path()),
                )
            });
            // Skip rules blocked by a failed — or no-output-skipped — upstream
            // dependency. Optional rules are exempt: they evaluate their own
            // inputs and skip gracefully when they're absent (issue #200). A
            // `when`-false rule is exempt too: it is submitted so the
            // executor records the condition-false skip.
            let blocked_by: Option<BlockedDependency> = if rule_is_optional || when_gated_off {
                None
            } else {
                let frs = failed_rules_set.lock().await;
                let sno = skipped_no_output.lock().await;
                dag.dependencies(rule_name)
                    .ok()
                    .and_then(|deps| classify_blocked_dependencies(&deps, &frs, &sno))
            };
            if let Some(blocked_dep) = blocked_by {
                let dep_skipped = blocked_dep.skipped_root().is_some();
                // Shared counting contract (issue #1655): failed-upstream
                // blocking always mirrors into `skipped`; a required rule
                // blocked by a skipped-optional chain mirrors into `failed`.
                let outcome = blocked_outcome(
                    blocked_rule_counts_as_required(config, rule_name),
                    if dep_skipped {
                        BlockedCause::SkippedOptional
                    } else {
                        BlockedCause::FailedUpstream
                    },
                );
                let record =
                    blocked_job_record(config, workdir_actual.as_ref(), rule_name, &blocked_dep);
                // Propagate transitively: this rule produced nothing, so its
                // own dependents are blocked the same way. A skipped chain
                // carries its root optional producer so downstream failure
                // diagnostics can name the cause (#1624).
                match &blocked_dep {
                    BlockedDependency::Skipped { root, .. } => {
                        skipped_no_output
                            .lock()
                            .await
                            .insert(rule_name.clone(), root.clone());
                    }
                    BlockedDependency::Failed { .. } => {
                        failed_rules_set.lock().await.insert(rule_name.clone());
                    }
                }
                blocked
                    .lock()
                    .await
                    .push((rule_name.clone(), blocked_dep.dep().to_string()));
                if outcome.bucket == OutcomeBucket::Failed {
                    // #1624: a planned required rule blocked because an
                    // optional producer skipped for missing inputs must not
                    // let the run report `completed`/rc=0 with a declared
                    // output missing. Count it as a required failure, list
                    // it in the failure summary with the skip chain, and
                    // persist the failed state so status/resume see it.
                    // The scheduler record stays `Skipped` so transitive
                    // dependents still become ready and are audited through
                    // the same skip chain instead of deadlocking on a
                    // Failed dependency.
                    fail_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    failures
                        .lock()
                        .await
                        .push((rule_name.clone(), blocked_dep.detail()));
                    persist_blocked_required_failure(
                        checkpoint.as_ref(),
                        workdir_actual.as_ref(),
                        rule_name,
                        &blocked_dep,
                        &record,
                    )
                    .await;
                    if !keep_going {
                        // Dispatch-time required failure honors the documented
                        // fail-fast default: stop here, suppress the rest of
                        // this batch, and abort in-flight siblings below.
                        dispatch_abort_rule = Some(rule_name.clone());
                    }
                } else {
                    // Best-effort (`required = false`) dependent, or a
                    // failed upstream: keep the existing skipped accounting.
                    skipped_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                submitted.insert(rule_name.clone());
                sched.mark_completed(record);
                if !is_tty {
                    narrate_console_line(format_args!(
                        "  {} {} (blocked by {} dependency)",
                        "⊘".yellow(),
                        rule_name,
                        if dep_skipped { "skipped" } else { "failed" }
                    ));
                }
                progress.inc(1);
                if dispatch_abort_rule.is_some() {
                    break;
                }
                continue;
            }

            submitted.insert(rule_name.clone());
            sched.mark_running(rule_name);
            let Some(rule) = rule else {
                anyhow::bail!("rule '{rule_name}' not found in workflow");
            };
            let rule_caption = oxo_flow_core::executor::process::rule_report_caption(
                &rule,
                workdir_actual.as_ref(),
            );
            let cutoff_candidate = cutoff
                .as_ref()
                .filter(|_| !when_gated_off)
                .and_then(|gate| gate.candidate(&rule, config, dag, &settled, wildcard_values));
            spawn_batch.push(SpawnPlan {
                rule_name: rule_name.clone(),
                rule,
                instance_bindings: config.instance_bindings(rule_name),
                rule_caption,
                when_gated_off,
                cutoff: cutoff_candidate,
            });
        }

        if let Some(abort_rule) = dispatch_abort_rule {
            // Fail-fast default: a required rule blocked at dispatch is a
            // failure just like a reaped failed task. Classify any already-
            // unlocked blocked dependents first (skipped-optional chains
            // propagate without dispatching), then never spawn the rest of
            // this batch; cancel in-flight siblings and report/abort through
            // the shared fail-fast path (keep_going skips this block and
            // continues scheduling, exiting non-zero at settle).
            let _ = propagate_transitive_failures(TransitiveFailureContext {
                dag,
                rule_names: &*order,
                wildcard_values: wildcard_values.as_ref(),
                submitted: &mut submitted,
                failed_rules_set: &failed_rules_set,
                skipped_no_output: &skipped_no_output,
                skipped_count: &skipped_count,
                fail_count: &fail_count,
                failures: &failures,
                checkpoint,
                blocked: &blocked,
                sched: &mut sched,
                config,
                workdir_actual: workdir_actual.as_ref(),
                is_tty,
                progress,
            })
            .await;
            progress.finish_and_clear();
            return handle_run_failure_abort(
                &abort_rule,
                oxo_flow_core::executor::JobStatus::Failed,
                AbortContext {
                    executor,
                    join_set: &mut join_set,
                    task_rule: &task_rule,
                    failed_rules_set: &failed_rules_set,
                    checkpoint,
                    checkpoint_path,
                    failures: &failures,
                    fail_count: &fail_count,
                    non_required_fail_count: &non_required_fail_count,
                    success_count: &success_count,
                    skipped_count: &skipped_count,
                    blocked: &blocked,
                    config,
                    workflow,
                    workdir_actual: workdir_actual.as_ref(),
                    tmp_dir_resolved,
                    run_log,
                    json_summary,
                    is_tty,
                    ai_recover,
                    no_ai_recover,
                    ai_max_retries,
                    rerun_ctx,
                    apply_patch,
                },
            )
            .await;
        }

        if !spawn_batch.is_empty() {
            let ticket = {
                let mut ck = checkpoint.lock().await;
                for plan in &spawn_batch {
                    ck.mark_running(&plan.rule_name);
                }
                ck.stage_save(checkpoint_path)
            };
            match ticket {
                Ok(ticket) => {
                    if let Err(e) = ticket.commit().await {
                        // Fail closed (#685/#1083): children whose running
                        // marks (and predecessors' terminal records) never
                        // reached disk must not start under a checkpoint
                        // that would claim they never ran. Abort dispatch;
                        // a resume from the last durable state re-runs
                        // everything this run has done since.
                        progress.finish_and_clear();
                        json_summary.emit(
                            "failed",
                            &RunCounts {
                                succeeded: success_count.load(std::sync::atomic::Ordering::Relaxed),
                                skipped: skipped_count.load(std::sync::atomic::Ordering::Relaxed),
                                failed: fail_count.load(std::sync::atomic::Ordering::Relaxed),
                                non_required_failed: non_required_fail_count
                                    .load(std::sync::atomic::Ordering::Relaxed),
                                blocked: blocked.lock().await.len(),
                            },
                            vec![],
                        );
                        anyhow::bail!(
                            "dispatch aborted: the running-mark save failed and in-flight \
                             state would not survive a crash ({e}); nothing new was started — \
                             fix the checkpoint write (disk full? permissions?) and resume"
                        );
                    }
                    last_terminal_save = std::time::Instant::now();
                }
                Err(e) => {
                    progress.finish_and_clear();
                    json_summary.emit("failed", &RunCounts::default(), vec![]);
                    anyhow::bail!("dispatch aborted: could not stage the running-mark save ({e})");
                }
            }
        }

        for plan in spawn_batch {
            let SpawnPlan {
                rule_name,
                rule,
                instance_bindings,
                rule_caption,
                when_gated_off,
                cutoff,
            } = plan;
            running_since.insert(rule_name.clone(), std::time::Instant::now());

            // ---- spawn task via execute_rule_task (task.rs) -----
            progress.set_message(format!("executing {}", rule_name));
            if !is_tty {
                progress_narrate(
                    format_args!("  {} {}", "Running:".bold().cyan(), rule_name),
                    run_log,
                );
            }
            emit_execution_event(oxo_flow_core::executor::ExecutionEvent::RuleStarted {
                rule: rule_name.clone(),
                command: None,
            });

            let typed_config = config.config.clone();
            let task_rule_name = rule_name.clone();
            let handle = join_set.spawn(execute_rule_task(
                TaskInvocation {
                    rule,
                    rule_caption,
                    when_gated_off,
                    cutoff,
                    instance_bindings,
                    wildcard_values: wildcard_values.clone(),
                    typed_config,
                },
                task_ctx.clone(),
            ));
            task_rule.insert(handle.id(), task_rule_name);
            task_abort.insert(handle.id(), handle);
        }

        // ---- wait for completions -----------------------------------------

        // If nothing is in-flight, only finish once no rule is still Pending.
        // A dispatch pass can mark rules blocked/skipped in memory and unlock
        // their dependents without spawning anything; breaking here would
        // drop those newly-ready rules (#1624 review, multi-hop chains).
        if join_set.is_empty() {
            if sched.pending_rules().is_empty() {
                break;
            }
            continue;
        }

        // Wait for the next rule to finish — or for a termination signal
        // (audit C14): the in-flight rules must be torn down and the
        // checkpoint persisted before the process exits, instead of the
        // default disposition killing oxo-flow outright and orphaning every
        // child (PPID 1) with a half-written checkpoint.
        let join_result = tokio::select! {
            // `biased` with join-next first: a result that is already
            // reapable is ALWAYS drained before the signal branch can be
            // taken. Without this, a signal landing in the same poll
            // cycle as a completion races it at random — the teardown
            // would then see the finished rule's id still in `task_rule`
            // and record it Failed in the checkpoint.
            biased;
            result = join_set.join_next_with_id() => Some(result),
            received = async {
                match signal_rx.changed().await {
                    Ok(()) => *signal_rx.borrow_and_update(),
                    // The watcher died before the run did; the run then
                    // keeps the signals' default dispositions.
                    Err(_) => None,
                }
            } => match received {
                Some(signal) => {
                    terminate_on_signal(
                        signal,
                        executor,
                        &mut join_set,
                        task_rule.values(),
                        checkpoint,
                        checkpoint_path,
                        json_summary,
                        config,
                        workdir_actual.as_ref(),
                        tmp_dir_resolved,
                        run_log,
                        InterruptCounts {
                            success_count: &success_count,
                            fail_count: &fail_count,
                            non_required_fail_count: &non_required_fail_count,
                            skipped_count: &skipped_count,
                            failures: &failures,
                            blocked: &blocked,
                        },
                    )
                    .await
                }
                // The watcher died before the run did; the run then keeps
                // the signals' default dispositions.
                None => None,
            },
            // Spawn watchdog (issue #685): a rule stuck in Running without
            // ever spawning a child process wedged the engine in a futex
            // wait (empty checkpoint running-set, zero completions). Every
            // SPAWN_WATCHDOG_TICK_SECS, compare the scheduler's running set
            // with the executor's live child pids: any rule running longer
            // than the threshold is re-reported each interval, with the
            // consecutive-fire count. Issue #847 splits the report: a rule
            // still queued in the resource pool is a benign wait — the
            // scheduler's own 60s blockage WARNs already narrate holders
            // and FIFO position — so it only earns a WARN here and never
            // escalates. The #685 ERROR is reserved for rules NOT queued in
            // the pool (env-setup stragglers have their own throttled WARN;
            // anything else is the genuine lost-wakeup signature). After
            // `watchdog_requeue_fires` consecutive ERROR fires the rule is
            // requeued to Pending (issue #872): both live wedge recoveries
            // needed ~9× the threshold to self-heal, so a bounded requeue
            // beats indefinite lane-freezing keep-waiting.
            _ = watchdog_tick.tick() => {
                let live_rules: std::collections::HashSet<String> = executor
                    .active_pids()
                    .into_iter()
                    .map(|(rule, _)| rule)
                    .collect();
                let queued: std::collections::HashSet<String> =
                    executor.resource_waiters().await.into_iter().collect();
                let n = |args: std::fmt::Arguments<'_>| {
                    diagnostic_narrate(args, Some(run_log));
                };
                for rule in sched.running_rules() {
                    let Some(started) = running_since.get(&rule).copied() else {
                        continue;
                    };
                    let activity = if live_rules.contains(&rule) {
                        RuleActivity::Live
                    } else if queued.contains(&rule) {
                        RuleActivity::Queued
                    } else {
                        RuleActivity::Idle
                    };
                    let running_secs = started.elapsed().as_secs();
                    let now = std::time::Instant::now();
                    let (fires, idle_secs) =
                        match spawn_watchdog.observe(&rule, activity, started, now) {
                            WatchdogVerdict::Quiet => continue,
                            WatchdogVerdict::Queued { fires } => {
                                n(format_args!(
                                    "{} rule '{rule}' has been Running for {running_secs}s while \
                                     queued in the resource pool — benign wait (watchdog fire \
                                     {fires}), the scheduler reports blockage details every 60s \
                                     (issue #847). The engine will keep waiting.",
                                    "Watchdog:".yellow().bold(),
                                ));
                                continue;
                            }
                            // Not queued and no live child: dispatched but
                            // never forked (issue #872 dispatch-state wording).
                            WatchdogVerdict::Stalled { fires, idle } => {
                                let idle_secs = idle.as_secs();
                                n(format_args!(
                                    "{} rule '{rule}' has had no child process for {idle_secs}s \
                                     (dispatched but not forked, fire {fires} of \
                                     {watchdog_requeue_fires}) — likely causes: environment \
                                     setup still in progress, or a lost scheduler wakeup (issue \
                                     #685). The engine will keep waiting; at fire \
                                     {watchdog_requeue_fires} the rule is requeued to Pending.",
                                    "Watchdog ERROR:".yellow().bold(),
                                ));
                                tracing::error!(
                                    rule = %rule,
                                    running_secs,
                                    idle_secs,
                                    fires,
                                    state = "dispatched-not-forked",
                                    "rule has had no child process for over {}s (issue #685)",
                                    watchdog_threshold.as_secs()
                                );
                                continue;
                            }
                            WatchdogVerdict::Requeue { fires, idle } => (fires, idle.as_secs()),
                        };
                    // Escalation: requeue the stuck rule (issue #872). Abort
                    // its spawn task so the submit-cap slot is freed; the
                    // reap path routes the resulting non-panic cancellation
                    // to a no-op — all cleanup happens here.
                    n(format_args!(
                        "{} rule '{rule}' has had no child process for {idle_secs}s, \
                         {fires} watchdog fires in a row — requeueing \
                         it to Pending. Its submit slot is released and the rule is \
                         re-dispatched when it next becomes ready; if it wedges again the \
                         watchdog will re-report and requeue it (issue #872).",
                        "Watchdog ERROR:".yellow().bold(),
                    ));
                    tracing::error!(
                        rule = %rule,
                        running_secs,
                        idle_secs,
                        fires,
                        state = "requeued",
                        "rule requeued to Pending after {fires} watchdog fires without a child \
                         process (issue #872)"
                    );
                    let stuck_id = task_rule
                        .iter()
                        .find_map(|(id, name)| (name == &rule).then_some(*id));
                    match stuck_id.and_then(|id| task_abort.get(&id).map(|h| (id, h))) {
                        Some((task_id, abort)) => {
                            // Tree-kill before abort: the wedged task may have
                            // spawned grand-children that kill_on_drop would
                            // orphan; they could race the re-dispatched rule's
                            // outputs. Snapshot the pid while the task is
                            // still live, then sweep after the abort — same
                            // shape as terminate_on_signal (#524) and the
                            // first-failure abort. The fresh-pid check here
                            // also closes the requeue-vs-reap race (review
                            // NIT 6): a rule reaped between snapshot and
                            // abort has no pid left to kill.
                            let stuck_pids: Vec<u32> = executor
                                .active_pids()
                                .into_iter()
                                .filter(|(name, _)| name == &rule)
                                .map(|(_, pid)| pid)
                                .collect();
                            abort.abort();
                            task_abort.remove(&task_id);
                            task_rule.remove(&task_id);
                            if !stuck_pids.is_empty() {
                                // kill_process_tree's grace poll sleeps up to
                                // 10 s — run the sweep on the blocking pool,
                                // not a runtime worker (#524).
                                let rule_name = rule.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    for pid in stuck_pids {
                                        if let Err(e) = oxo_flow_core::executor::timeout::
                                            kill_process_tree(pid)
                                        {
                                            tracing::warn!(
                                                rule = %rule_name,
                                                pid,
                                                "watchdog requeue: failed to kill stuck \
                                                 process tree: {e}"
                                            );
                                        }
                                    }
                                })
                                .await;
                            }
                        }
                        None => {
                            // No task link: the id→rule registration is the only
                            // path back to the spawn task. Without it we cannot
                            // free the submit slot, so fail the run loudly
                            // instead of silently shrinking the cap (mirrors the
                            // reap-path internal-error invariant).
                            json_summary.emit(
                                "failed",
                                &RunCounts {
                                    succeeded: success_count
                                        .load(std::sync::atomic::Ordering::Relaxed),
                                    skipped: skipped_count
                                        .load(std::sync::atomic::Ordering::Relaxed),
                                    failed: fail_count
                                        .load(std::sync::atomic::Ordering::Relaxed),
                                    non_required_failed: non_required_fail_count
                                        .load(std::sync::atomic::Ordering::Relaxed),
                                    blocked: blocked.lock().await.len(),
                                },
                                vec![],
                            );
                            return Err(anyhow::anyhow!(
                                "internal error: watchdog requeue found no task for rule '{rule}'"
                            ));
                        }
                    }
                    executor.clear_resource_waiters().await;
                    if let Some(rule_cfg) = config.get_rule(&rule) {
                        executor.release_resources(rule_cfg).await;
                    }
                    // The spawn task may still be reaped later this tick; the
                    // scheduler running-set entry it would otherwise hold is
                    // already cleared above, so dependents re-admit normally.
                    sched.reset_to_pending(&rule);
                    {
                        let mut ck = checkpoint.lock().await;
                        ck.clear_running(&rule);
                        if let Err(save_err) = ck.save_to_file_async(checkpoint_path).await {
                            tracing::warn!("Failed to save checkpoint: {save_err}");
                        }
                    }
                    running_since.remove(&rule);
                    submitted.remove(&rule);
                    spawn_watchdog.forget(&rule);
                }
                None
            }
            // #843 disk-pressure tick: while rules are in flight, re-measure
            // free space periodically so Reclaim fires even without a
            // completion boundary (e.g. a single long-running rule writing
            // hundreds of GB). Expression is None — the measured state is
            // enforced at the top of the next loop iteration.
            _ = disk_tick.tick() => {
                // F4: skip the statfs entirely while the feature is off —
                // otherwise a disabled config still pays one measurement
                // per tick for nothing.
                if disk_thresholds.is_some() {
                    let mut n = |args: std::fmt::Arguments<'_>| {
                        diagnostic_narrate(args, Some(run_log));
                    };
                    let level = disk_monitor.observe(workdir_actual.as_ref(), &mut n);
                    // Issue #1463 F5: heartbeat while a Hold lasts with
                    // rules in flight (the parked case is handled at the
                    // top of the loop, which is re-entered on every park
                    // tick).
                    if level >= oxo_flow_core::scheduler::DiskPressureLevel::Hold {
                        emit_execution_event(
                            oxo_flow_core::executor::ExecutionEvent::DispatchHeld {
                                reason: "disk_pressure".to_string(),
                                free_mb: disk_monitor.last_available_mb().unwrap_or(0),
                                threshold_mb: disk_thresholds.map_or(0, |t| t.0),
                                in_flight: sched.running_count(),
                            },
                        );
                    }
                }
                None
            }
        };
        let Some(join_result) = join_result else {
            continue;
        };
        let (completed_rule, mut status, record) = match join_result {
            // Reaped: drop the id→rule link so a later signal teardown
            // cannot record this rule Failed. (Only the panic branch
            // used to remove the entry — every success or rule-level
            // failure lingered here, so Ctrl-C marked ALL finished
            // rules Failed in the checkpoint.)
            Some(Ok((id, v))) => {
                task_rule.remove(&id);
                task_abort.remove(&id);
                v
            }
            Some(Err(e)) => {
                // Watchdog-initiated requeue (issue #872): a non-panic
                // cancellation is the abort issued by the watchdog's
                // escalation path, which already released the pool
                // reservation, requeued the rule to Pending, and cleared the
                // checkpoint running-set. All the engine-fault bookkeeping
                // below (fail_count, ck.mark_failed, failures.push) must be
                // skipped — otherwise the requeue would double-count as a
                // failure. The id→rule link is dropped here so the
                // "no recorded rule" invariant stays intact for real panics.
                // Invariant (review NIT 8): ONLY a non-panic cancellation
                // may take this early-continue. The loop is inline in
                // `run_command` and not unit-testable without a refactor,
                // so this branch is guarded by review, not by a test — a
                // regression here (dropping the `!e.is_panic()` guard, say)
                // would double-count every watchdog requeue as a rule
                // failure.
                if e.is_cancelled() && !e.is_panic() {
                    task_rule.remove(&e.id());
                    task_abort.remove(&e.id());
                    continue;
                }
                if e.is_panic() {
                    tracing::error!("Task panicked: {e}");
                }
                // A panicked task is an ENGINE fault, not a rule-level
                // best-effort failure — always counts as required (the run
                // fails), regardless of the rule's `required` flag.
                // Its pool registration (if it was waiting) must not hold
                // the FIFO line hostage — live waiters re-register.
                executor.clear_resource_waiters().await;
                fail_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                // The task left the JoinSet without its payload, so the id
                // is the only link back to the rule (issue #136 fix 2).
                // Without marking it completed the rule would stay in the
                // scheduler's running set forever, permanently shrinking
                // the submit cap — with -j 1 every remaining rule would
                // silently never run. Fall through to the common failure
                // bookkeeping instead of `continue`, so dependents are
                // blocked, the checkpoint records the engine fault, and
                // the standard abort path fails the run loudly.
                let Some(rule_name) = task_rule.remove(&e.id()) else {
                    task_abort.remove(&e.id());
                    // Internal invariant: every spawned task registers its
                    // name at spawn. Fail the run rather than leak the cap.
                    // The engine fault counts as a failure in the summary
                    // (issue #142 H6).
                    json_summary.emit(
                        "failed",
                        &RunCounts {
                            succeeded: success_count.load(std::sync::atomic::Ordering::Relaxed),
                            skipped: skipped_count.load(std::sync::atomic::Ordering::Relaxed),
                            failed: fail_count.load(std::sync::atomic::Ordering::Relaxed),
                            non_required_failed: non_required_fail_count
                                .load(std::sync::atomic::Ordering::Relaxed),
                            blocked: blocked.lock().await.len(),
                        },
                        vec![],
                    );
                    return Err(anyhow::anyhow!(
                        "internal error: task {} has no recorded rule",
                        e.id()
                    ));
                };
                {
                    let mut frs = failed_rules_set.lock().await;
                    frs.insert(rule_name.clone());
                }
                let record = oxo_flow_core::executor::JobRecord {
                    selected_backend: crate::commands::env_prefer::selected_backend_for_rule(
                        config, &rule_name,
                    ),
                    resources: None,
                    signal: None,
                    rule: rule_name.clone(),
                    status: oxo_flow_core::executor::JobStatus::Failed,
                    enqueued_at: None,
                    started_at: None,
                    finished_at: None,
                    exit_code: Some(-1),
                    stdout: None,
                    stderr: Some(oxo_flow_core::executor::process::mask_sensitive(
                        &e.to_string(),
                        sensitive_values,
                    )),
                    command: None,
                    retries: 0,
                    skip_reason: None,
                    max_rss_mb: None,
                    cpu_seconds: None,
                    caption: config.get_rule(&rule_name).and_then(|r| {
                        oxo_flow_core::executor::process::rule_report_caption(
                            r,
                            workdir_actual.as_ref(),
                        )
                    }),
                };
                let mut ck = checkpoint.lock().await;
                ck.record_run(&record, &TailCapture::from_env(workdir_actual.as_ref()));
                ck.mark_failed(&rule_name);
                if let Err(save_err) = ck.save_to_file_async(checkpoint_path).await {
                    tracing::warn!("Failed to save checkpoint: {save_err}");
                }
                let mut f = failures.lock().await;
                f.push((rule_name.clone(), format!("task panicked: {e}")));
                (
                    rule_name,
                    oxo_flow_core::executor::JobStatus::Failed,
                    record,
                )
            }
            None => break,
        };

        let up_to_date = record.skip_reason.as_deref()
            == Some(oxo_flow_core::executor::checkpoint::OUTPUTS_UP_TO_DATE_MARKER);
        sched.mark_completed(record);
        running_since.remove(&completed_rule);
        spawn_watchdog.forget(&completed_rule);
        progress.inc(1);

        // ── Checkpoint re-entry processing (issue #78 P3) ───────────────────
        // A successful checkpoint rule may declare new samples in its manifest;
        // they merge into the plan and execute in this same run.
        if status == oxo_flow_core::executor::JobStatus::Success
            && let Some(cp_rule) = config.get_rule(&completed_rule).cloned()
            && cp_rule.checkpoint
            && let Err(e) = process_reentry(
                &mut *config,
                &cp_rule,
                workdir_actual.as_ref(),
                wildcard_values,
                &mut sched,
                &mut *order,
                &mut order_set,
                &mut *dag,
                checkpoint,
            )
            .await
        {
            // Fail the checkpoint rule and propagate like any failure.
            // Build the record first so the checkpoint captures the same
            // diagnostics the report will show (issue #83 WS2).
            let record = record_processing_failure(
                &*config,
                workdir_actual.as_ref(),
                checkpoint,
                checkpoint_path,
                &failed_rules_set,
                &failures,
                &fail_count,
                &non_required_fail_count,
                &success_count,
                &completed_rule,
                "checkpoint re-entry failed",
                "re-entry manifest",
                &e,
            )
            .await;
            sched.mark_completed(record);
            // The checkpoint re-entry failure is already attributed through
            // `failures`/`fail_count`; unlike the cluster settle path
            // (settle.rs re-entry arm) it does not drive the fail-fast abort
            // gate, so `status` stays untouched here.
        }
        // Issue #1625: checkpoint re-entry can re-expand the workflow and
        // record runtime W047 warnings (including on the error path above);
        // refresh the summary before any later terminal emit.
        if status == oxo_flow_core::executor::JobStatus::Success
            && config
                .get_rule(&completed_rule)
                .is_some_and(|r| r.checkpoint)
        {
            json_summary.set_plan_warnings(config.plan_warnings.clone());
        }

        // ── Runtime-discovered output_pattern processing (issue #227 item 5) ─
        // A producer instance succeeded: scan its output_pattern domain,
        // persist it, and — once ALL of the producer's instances are
        // completed (the domain union is final) — instantiate the deferred
        // consumers and insert them into the remaining plan. A discovery
        // failure fails the producer like a re-entry failure: the run aborts
        // with attribution and the next run re-executes the producer.
        if status == oxo_flow_core::executor::JobStatus::Success
            && config
                .get_rule(&completed_rule)
                .is_some_and(|r| r.output_pattern.is_some())
            && let Err(e) = process_output_pattern_discovery(
                &mut *config,
                &completed_rule,
                workdir_actual.as_ref(),
                &mut sched,
                &mut *order,
                &mut order_set,
                &mut *dag,
                checkpoint,
                checkpoint_path,
            )
            .await
        {
            let record = record_processing_failure(
                &*config,
                workdir_actual.as_ref(),
                checkpoint,
                checkpoint_path,
                &failed_rules_set,
                &failures,
                &fail_count,
                &non_required_fail_count,
                &success_count,
                &completed_rule,
                "output_pattern discovery failed",
                "output_pattern discovery",
                &e,
            )
            .await;
            sched.mark_completed(record);
            // Discovery-scan failure is a rule failure on the cluster path
            // too (settle hook emits a synthetic FAILED record and runs the
            // required-failure cancel/keep-going contract); mirror it here.
            status = oxo_flow_core::executor::JobStatus::Failed;
        }
        // Issue #1625: runtime output_pattern consumer instantiation can
        // record W047 warnings (including on the failure path above); refresh
        // the summary so a later abort/completion (`--json`) carries them.
        if config
            .get_rule(&completed_rule)
            .is_some_and(|r| r.output_pattern.is_some())
        {
            json_summary.set_plan_warnings(config.plan_warnings.clone());
        }

        // A rule whose post-completion processing failed is in
        // `failed_rules_set` although its command succeeded.
        if !failed_rules_set.lock().await.contains(&completed_rule) {
            match status {
                oxo_flow_core::executor::JobStatus::Success => {
                    settled.insert(completed_rule.clone(), UpstreamOutcome::Executed);
                }
                oxo_flow_core::executor::JobStatus::Skipped if up_to_date => {
                    settled.insert(completed_rule.clone(), UpstreamOutcome::Unchanged);
                }
                _ => {}
            }
        }

        // Failure attribution for output_pattern producers (issue #227
        // item 5): a producer that failed leaves its deferred consumers
        // uninstantiated — name them so the failure is attributable, and
        // record them for the failure summary.
        if (status == oxo_flow_core::executor::JobStatus::Failed
            || status == oxo_flow_core::executor::JobStatus::TimedOut
            || status == oxo_flow_core::executor::JobStatus::Cancelled)
            && let Some(producer_template) = config.output_pattern_template_of(&completed_rule)
        {
            let consumers = config.pending_output_pattern_consumers_of(&producer_template);
            if !consumers.is_empty() {
                narrate_console_line(format_args!(
                    "{} {} not instantiated — output_pattern producer '{}' failed",
                    "Warning:".bold().yellow(),
                    consumers.join(", "),
                    producer_template
                ));
                let mut f = failures.lock().await;
                for c in consumers {
                    f.push((
                        c,
                        format!(
                            "not instantiated — output_pattern producer '{}' failed",
                            producer_template
                        ),
                    ));
                }
            }
        }

        // Skipped producers (issue #297 item 4): an outputs-up-to-date or
        // condition-false skip never reaches discovery, so the producer's
        // deferred consumers silently vanish from THIS run's plan. A
        // checkpointed domain from an earlier success is replayed on resume,
        // but a skip with no recorded domain leaves them uninstantiated for
        // good — name both sides so the disappearance is attributable. A
        // skip is not a failure, so unlike the block above this stays a
        // warning and does not enter the failure summary.
        if status == oxo_flow_core::executor::JobStatus::Skipped
            && let Some(producer_template) = config.output_pattern_template_of(&completed_rule)
        {
            let consumers = config.pending_output_pattern_consumers_of(&producer_template);
            if !consumers.is_empty() {
                narrate_console_line(format_args!(
                    "{} {} not instantiated — output_pattern producer '{}' was skipped",
                    "Warning:".bold().yellow(),
                    consumers.join(", "),
                    producer_template
                ));
                tracing::warn!(
                    producer = %producer_template,
                    consumers = ?consumers,
                    "skipped output_pattern producer leaves deferred consumers uninstantiated"
                );
            }
        }

        let fc = fail_count.load(std::sync::atomic::Ordering::Relaxed);
        let nrf = non_required_fail_count.load(std::sync::atomic::Ordering::Relaxed);
        // Propagate failure transitively BEFORE the fail-fast abort decision
        // (issue #1655): the cluster driver marks blocked dependents in its
        // next round even without `--keep-going`, so the local abort summary
        // must report the same blocked rules and counters. Deferring rules
        // whose dependencies are still running keeps classification
        // deterministic (a running sibling may settle first).
        let required_blocked = if fc > 0 || nrf > 0 {
            propagate_transitive_failures(TransitiveFailureContext {
                dag,
                // The LIVE order, not the loop-start snapshot: re-entry and
                // output_pattern discovery append mid-run instances, and a
                // stale snapshot hid every dynamic rule from propagation.
                // The dispatch-time `failed_rules_set` guard below stays the
                // backstop for anything still racing.
                rule_names: &*order,
                wildcard_values: wildcard_values.as_ref(),
                submitted: &mut submitted,
                failed_rules_set: &failed_rules_set,
                skipped_no_output: &skipped_no_output,
                skipped_count: &skipped_count,
                fail_count: &fail_count,
                failures: &failures,
                checkpoint,
                blocked: &blocked,
                sched: &mut sched,
                config,
                workdir_actual: workdir_actual.as_ref(),
                is_tty,
                progress,
            })
            .await
        } else {
            None
        };

        // Abort on first failure when not in keep_going mode.
        if fc > 0
            && !keep_going
            && (status == oxo_flow_core::executor::JobStatus::Failed
                || status == oxo_flow_core::executor::JobStatus::TimedOut
                || status == oxo_flow_core::executor::JobStatus::Cancelled)
        {
            progress.finish_and_clear();
            return handle_run_failure_abort(
                &completed_rule,
                status,
                AbortContext {
                    executor,
                    join_set: &mut join_set,
                    task_rule: &task_rule,
                    failed_rules_set: &failed_rules_set,
                    checkpoint,
                    checkpoint_path,
                    failures: &failures,
                    fail_count: &fail_count,
                    non_required_fail_count: &non_required_fail_count,
                    success_count: &success_count,
                    skipped_count: &skipped_count,
                    blocked: &blocked,
                    config,
                    workflow,
                    workdir_actual: workdir_actual.as_ref(),
                    tmp_dir_resolved,
                    run_log,
                    json_summary,
                    is_tty,
                    ai_recover,
                    no_ai_recover,
                    ai_max_retries,
                    rerun_ctx,
                    apply_patch,
                },
            )
            .await;
        }

        if let Some(abort_rule) = required_blocked
            && !keep_going
        {
            // A required rule blocked by a skipped-optional chain was
            // found during propagation (e.g. mixed failed-non-required +
            // skipped-optional upstreams). Honor the fail-fast default
            // exactly like a dispatch-time or reaped failure (#1624
            // review).
            progress.finish_and_clear();
            return handle_run_failure_abort(
                &abort_rule,
                oxo_flow_core::executor::JobStatus::Failed,
                AbortContext {
                    executor,
                    join_set: &mut join_set,
                    task_rule: &task_rule,
                    failed_rules_set: &failed_rules_set,
                    checkpoint,
                    checkpoint_path,
                    failures: &failures,
                    fail_count: &fail_count,
                    non_required_fail_count: &non_required_fail_count,
                    success_count: &success_count,
                    skipped_count: &skipped_count,
                    blocked: &blocked,
                    config,
                    workflow,
                    workdir_actual: workdir_actual.as_ref(),
                    tmp_dir_resolved,
                    run_log,
                    json_summary,
                    is_tty,
                    ai_recover,
                    no_ai_recover,
                    ai_max_retries,
                    rerun_ctx,
                    apply_patch,
                },
            )
            .await;
        }
    }

    settle_run(
        signal_rx,
        &success_count,
        &fail_count,
        &non_required_fail_count,
        &skipped_count,
        executor.executions_started(),
        &provenance_recorded,
        checkpoint,
        checkpoint_path,
        &failures,
        &blocked,
        progress,
        run_started,
        workflow,
        workdir_actual.as_ref(),
        tmp_dir_resolved,
        run_log,
        no_report_snapshot,
        provenance,
        config,
        order,
        wildcard_values.as_ref(),
        disk_thresholds,
        dag,
        samples_filter,
        cost_breach,
        json_summary,
    )
    .await
}
