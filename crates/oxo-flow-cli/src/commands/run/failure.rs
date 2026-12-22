//! Failure handling and abort coordination: abort on failure, sibling process cleanup,
//! demotion to cancelled, AI error recovery, and transitive dependency blocking.

use super::*;
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::executor::checkpoint::CheckpointState;
use oxo_flow_core::executor::{JobRecord, JobStatus, LocalExecutor, TailCapture};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::AtomicUsize;
use tokio::sync::Mutex;

/// Why a rule is blocked, classified from its dependency statuses. Shared by
/// dispatch-time blocking and transitive propagation so the two paths cannot
/// disagree (issue #1624 review).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BlockedDependency {
    /// Blocked by a skipped-optional chain: `dep` is the direct upstream that
    /// produced no output, `root` is the optional producer whose missing
    /// inputs started the chain.
    Skipped { dep: String, root: String },
    /// Blocked by a failed upstream dependency.
    Failed { dep: String },
}

impl BlockedDependency {
    pub(crate) fn dep(&self) -> &str {
        match self {
            Self::Skipped { dep, .. } | Self::Failed { dep } => dep,
        }
    }

    pub(crate) fn skipped_root(&self) -> Option<&str> {
        match self {
            Self::Skipped { root, .. } => Some(root),
            Self::Failed { .. } => None,
        }
    }

    pub(crate) fn skip_reason(&self) -> &'static str {
        match self {
            Self::Skipped { .. } => {
                oxo_flow_core::executor::process::SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM
            }
            Self::Failed { .. } => {
                oxo_flow_core::executor::process::SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM
            }
        }
    }

    pub(crate) fn detail(&self) -> String {
        match self {
            Self::Skipped { dep, root } => format!(
                "{} '{dep}' (optional rule '{root}' skipped: optional inputs missing)",
                oxo_flow_core::executor::process::SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM
            ),
            Self::Failed { .. } => {
                oxo_flow_core::executor::process::SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM.to_string()
            }
        }
    }
}

/// Order-independent classification of a rule's blocking dependencies.
///
/// Skipped-optional chains take precedence over failed dependencies: a
/// required rule blocked by both must fail under the #1624 contract even when
/// one upstream failed with `required = false`. Within each class the
/// lexicographically smallest dependency is chosen so the reported and
/// persisted reason cannot depend on edge insertion order.
pub(crate) fn classify_blocked_dependencies(
    deps: &[String],
    failed_rules: &HashSet<String>,
    skipped_no_output: &HashMap<String, String>,
) -> Option<BlockedDependency> {
    if let Some(dep) = deps
        .iter()
        .filter(|d| skipped_no_output.contains_key(d.as_str()))
        .min()
    {
        let root = skipped_no_output
            .get(dep.as_str())
            .cloned()
            .unwrap_or_else(|| dep.clone());
        return Some(BlockedDependency::Skipped {
            dep: dep.clone(),
            root,
        });
    }
    deps.iter()
        .filter(|d| failed_rules.contains(d.as_str()))
        .min()
        .map(|dep| BlockedDependency::Failed { dep: dep.clone() })
}

/// The lexicographically smallest failed dependency, if any. Used when an
/// optional rule also has a failed dependency (it must not be left Pending on
/// a `Failed` dependency status, which would never become ready).
fn failed_blocking_dependency(deps: &[String], failed_rules: &HashSet<String>) -> Option<String> {
    deps.iter()
        .filter(|d| failed_rules.contains(d.as_str()))
        .min()
        .cloned()
}

/// Shared constructor for terminal `Skipped` records produced by the
/// scheduler without spawning the rule (blocked dependents and when-gated
/// skip propagation). Keeps the record shape in lockstep across all
/// non-executor skip paths.
fn skip_job_record(
    config: &WorkflowConfig,
    workdir: &Path,
    rule_name: &str,
    skip_reason: &str,
    finished_at: Option<chrono::DateTime<chrono::Utc>>,
) -> JobRecord {
    JobRecord {
        selected_backend: crate::commands::env_prefer::selected_backend_for_rule(config, rule_name),
        resources: None,
        signal: None,
        rule: rule_name.to_string(),
        status: JobStatus::Skipped,
        enqueued_at: None,
        started_at: None,
        finished_at,
        exit_code: None,
        stdout: None,
        stderr: None,
        command: None,
        retries: 0,
        skip_reason: Some(skip_reason.to_string()),
        max_rss_mb: None,
        cpu_seconds: None,
        caption: config
            .get_rule(rule_name)
            .and_then(|r| oxo_flow_core::executor::process::rule_report_caption(r, workdir)),
    }
}

/// Build the scheduler's terminal `Skipped` record for a blocked rule.
pub(crate) fn blocked_job_record(
    config: &WorkflowConfig,
    workdir: &Path,
    rule_name: &str,
    blocked: &BlockedDependency,
) -> JobRecord {
    skip_job_record(config, workdir, rule_name, blocked.skip_reason(), None)
}

/// Build the terminal `Skipped` record for a rule whose `when` gate is
/// false — the same record shape the executor's execution-time gate emits
/// (`SKIP_REASON_CONDITION_FALSE`).
pub(crate) fn when_gated_skip_record(
    config: &WorkflowConfig,
    workdir: &Path,
    rule_name: &str,
) -> JobRecord {
    skip_job_record(
        config,
        workdir,
        rule_name,
        oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE,
        Some(chrono::Utc::now()),
    )
}

/// Apply the checkpoint bookkeeping for a terminal when-gate skip: persist
/// the false verdict, clear a stale failure entry, record the skip attempt,
/// and resolve unsettled running/interrupted markers — matching the local
/// executor's gate + task skip path so status/resume/ledger agree.
async fn apply_when_gated_skip(checkpoint: &Mutex<CheckpointState>, rule_name: &str) {
    let reason = oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE;
    let mut ck = checkpoint.lock().await;
    ck.when_verdicts.insert(rule_name.to_string(), false);
    ck.failed_rules.remove(rule_name);
    ck.record_skipped_attempt(rule_name, reason);
    ck.resolve_unsettled_skip(rule_name, reason);
    ck.mark_dirty();
}

/// Persist a required rule blocked by a skipped optional upstream as a failed
/// attempt so `status` and `resume` see the incomplete state.
pub(crate) async fn persist_blocked_required_failure(
    checkpoint: &Mutex<CheckpointState>,
    workdir: &Path,
    rule_name: &str,
    blocked: &BlockedDependency,
    record: &JobRecord,
) {
    let mut ck_record = record.clone();
    ck_record.status = JobStatus::Failed;
    ck_record.skip_reason = Some(blocked.detail());
    let mut ck = checkpoint.lock().await;
    ck.record_run(&ck_record, &TailCapture::from_env(workdir));
    ck.mark_failed(rule_name);
    ck.mark_dirty();
}

/// Parameters needed to clean up and report on a run failure abort.
pub(crate) struct AbortContext<'a> {
    pub executor: &'a LocalExecutor,
    pub join_set: &'a mut tokio::task::JoinSet<(String, JobStatus, JobRecord)>,
    pub task_rule: &'a HashMap<tokio::task::Id, String>,
    pub failed_rules_set: &'a Mutex<HashSet<String>>,
    pub checkpoint: &'a Mutex<CheckpointState>,
    pub checkpoint_path: &'a Path,
    pub failures: &'a Mutex<Vec<(String, String)>>,
    pub fail_count: &'a AtomicUsize,
    pub non_required_fail_count: &'a AtomicUsize,
    pub success_count: &'a AtomicUsize,
    pub skipped_count: &'a AtomicUsize,
    pub blocked: &'a Mutex<Vec<(String, String)>>,
    pub config: &'a WorkflowConfig,
    pub workflow: &'a Path,
    pub workdir_actual: &'a Path,
    pub tmp_dir_resolved: Option<&'a Path>,
    pub run_log: &'a SharedRunLog,
    pub json_summary: &'a mut RunJsonSummary,
    pub is_tty: bool,
    pub ai_recover: bool,
    /// Issue #1164 loop guard: this invocation was spawned as the repair
    /// loop's verification rerun (`--no-ai-recover`), so it must never
    /// start another one.
    pub no_ai_recover: bool,
    pub ai_max_retries: Option<u32>,
    /// Parent run context forwarded into the verification rerun (issue
    /// #1164 review-R3).
    pub rerun_ctx: &'a crate::commands::run::repair::RerunContext,
    /// Issue #1302: a reviewed repair document (`--apply-patch <FILE>`)
    /// applied through the SAME verified-repair path the AI-decided fix
    /// uses. `None` = no reviewed patch. Mutually exclusive with an explicit
    /// `--ai-recover` (enforced in `run_command_inner`) and suppressed by the
    /// `--no-ai-recover` loop guard.
    pub apply_patch: Option<&'a Path>,
}

/// Abort in-flight execution on failure (when not in keep_going mode):
/// terminates processes, demotes killed siblings, runs diagnostics and AI recovery,
/// and produces the final failure report and hooks.
pub(crate) async fn handle_run_failure_abort(
    completed_rule: &str,
    status: JobStatus,
    ctx: AbortContext<'_>,
) -> anyhow::Result<()> {
    // Attribute the host only when a rule child actually spawned. A
    // pre-spawn failure (e.g. environment resolution) did not execute work
    // here, and a cache-restored sibling must not turn an otherwise
    // non-executing pass into this host's work. Attribute before any
    // abort-path save, including the AI recovery rerun and its early
    // success return (issue #1562).
    if ctx.executor.executions_started() > 0 {
        let mut ck = ctx.checkpoint.lock().await;
        record_executing_host(&mut ck);
    }
    // Kill in-flight rule processes before cancelling their tasks —
    // `abort_all()` alone orphans the OS children, which keep
    // consuming the machine after the run exits (issue #131).
    // Clear the pool's FIFO waiter queue first so cancelled waiters
    // cannot hold the line hostage (issue #123 100% guarantee).
    ctx.executor.clear_resource_waiters().await;
    // The grace poll inside kill_process_tree sleeps up to 10 s —
    // run the sweep on the blocking pool, not a runtime worker
    // (#524; the timeout path already follows this rule). The
    // snapshot also records WHICH rules the abort actually killed:
    // the #498 demotion below keys on that evidence, not on bare
    // signal deaths — a sibling the kernel OOM-killer shot carries
    // the same signal signature and must keep its failed record
    // (#525).
    let snapshot = ctx.executor.active_pids();
    let mut abort_killed: std::collections::HashSet<String> =
        snapshot.iter().map(|(r, _)| r.clone()).collect();
    tokio::task::spawn_blocking(move || {
        for (rule_name, pid) in snapshot {
            if let Err(e) = oxo_flow_core::executor::timeout::kill_process_tree(pid) {
                tracing::warn!(
                    rule = %rule_name,
                    pid,
                    error = %e,
                    "failed to signal in-flight rule process during abort"
                );
            }
        }
    })
    .await
    .ok();
    ctx.join_set.abort_all();
    // Re-snapshot and sweep again: a retry task could wake during
    // the first sweep and spawn its next attempt; those late
    // children escape the stale first snapshot (#524).
    let late = ctx.executor.active_pids();
    abort_killed.extend(late.iter().map(|(r, _)| r.clone()));
    if !late.is_empty() {
        tokio::task::spawn_blocking(move || {
            for (rule_name, pid) in late {
                if let Err(e) = oxo_flow_core::executor::timeout::kill_process_tree(pid) {
                    tracing::warn!(
                        rule = %rule_name,
                        pid,
                        error = %e,
                        "failed to signal late-spawned rule process during abort"
                    );
                }
            }
        })
        .await
        .ok();
    }

    // The killed siblings would otherwise surface as bare
    // "✗ rule 'X' failed" with no exit code and an empty stderr
    // tail: the process-tree kill makes their shells die by signal,
    // so their command loops record exit_code None and no
    // diagnostics. Record them as honest Cancelled entries instead
    // — never in failed_rules, they are collateral cancellations,
    // not failures — and narrate them like skips.
    {
        let verb = if status == oxo_flow_core::executor::JobStatus::Cancelled {
            "cancelled"
        } else {
            "failed"
        };
        // Sorted: this vec persists into checkpoint.json JobRecords via
        // record_run below — HashMap iteration order must not leak into
        // the persisted artifact.
        let mut killed: Vec<String> = ctx
            .task_rule
            .values()
            .filter(|name| *name != completed_rule)
            .cloned()
            .collect();
        killed.sort();
        if !killed.is_empty() {
            // A rule that already finished its closure (result still
            // unreaped in the JoinSet) has written its own record —
            // never overwrite a genuine Success/Failed. BUT a failure
            // whose only evidence is a signal death with no exit code
            // IS the abort's kill, not a self-caused failure: demote
            // it out of failed_rules/metrics (issue #498). Pure
            // signal deaths with no exit code are exactly what the
            // process-tree kill produces; a rule that failed on its
            // own (exit code, or a pre-abort signal like OOM-kill
            // whose result was reaped first) keeps its record.
            let already_failed = ctx.failed_rules_set.lock().await.clone();
            let mut ck = ctx.checkpoint.lock().await;
            for rule_name in &killed {
                if ck.is_completed(rule_name) {
                    continue;
                }
                // The kill-snapshot membership is the demotion
                // evidence (#525): a signal death alone cannot
                // distinguish the abort's kill from a kernel
                // OOM-kill that merely reaped around the same time.
                // A rule that already failed on its own and was NOT
                // in the kill snapshots keeps its genuine failure
                // record untouched — never demoted, never
                // overwritten with a cancellation.
                if already_failed.contains(rule_name) && !abort_killed.contains(rule_name) {
                    continue;
                }
                if already_failed.contains(rule_name) {
                    let skip_reason = format!(
                        "run aborted before this rule finished — required rule \
'{completed_rule}' {verb}"
                    );
                    if ck.demote_failed_to_cancelled(rule_name, skip_reason) {
                        let required = ctx.config.get_rule(rule_name).is_some_and(|r| r.required);
                        if required {
                            ctx.fail_count
                                .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                        } else {
                            ctx.non_required_fail_count
                                .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        ctx.failures.lock().await.retain(|(n, _)| n != rule_name);
                        if !ctx.is_tty {
                            diagnostic_narrate(
                                format_args!(
                                    "  {} {} (run aborted — required rule '{}' {})",
                                    "⊝".dimmed(),
                                    rule_name,
                                    completed_rule,
                                    verb
                                ),
                                Some(ctx.run_log),
                            );
                        }
                    }
                    continue;
                }
                let record = oxo_flow_core::executor::JobRecord {
                    selected_backend: crate::commands::env_prefer::selected_backend_for_rule(
                        ctx.config, rule_name,
                    ),
                    resources: None,
                    signal: None,
                    rule: rule_name.clone(),
                    status: oxo_flow_core::executor::JobStatus::Cancelled,
                    enqueued_at: None,
                    started_at: None,
                    finished_at: Some(chrono::Utc::now()),
                    exit_code: None,
                    stdout: None,
                    stderr: None,
                    command: None,
                    retries: 0,
                    skip_reason: Some(format!(
                        "run aborted before this rule finished — required rule \
'{completed_rule}' {verb}"
                    )),
                    max_rss_mb: None,
                    cpu_seconds: None,
                    caption: None,
                };
                ck.record_run(&record, &TailCapture::from_env(ctx.workdir_actual));
                if !ctx.is_tty {
                    diagnostic_narrate(
                        format_args!(
                            "  {} {} (run aborted — required rule '{}' {})",
                            "⊝".dimmed(),
                            rule_name,
                            completed_rule,
                            verb
                        ),
                        Some(ctx.run_log),
                    );
                }
            }
            if let Err(e) = ck.save_to_file_async(ctx.checkpoint_path).await {
                tracing::warn!(error = %e, "failed to save checkpoint after abort");
            }
        }
    }

    // Deterministic diagnostics & repair hint
    let mut has_repair_plan = false;
    {
        let failures_guard = ctx.failures.lock().await;
        let failure = failures_guard
            .iter()
            .find(|(name, _)| name == completed_rule)
            .or_else(|| failures_guard.first());
        if let Some((rule, error)) = failure {
            let exit_code = failure_exit_code(error);
            let code_opt = if exit_code == -1 {
                None
            } else {
                Some(exit_code)
            };
            let ctx = oxo_flow_core::diagnostics::DiagnosticContext::new(rule, error, code_opt);
            let diags =
                oxo_flow_core::diagnostics::DiagnosticsEngine::global().analyze_context(&ctx);
            if let Some(d) = diags.first() {
                narrate_console_line(format_args!(
                    "  {} Root Cause: {} ({:?})",
                    "🔍".bold(),
                    d.likely_cause.yellow(),
                    d.category
                ));
                for s in &d.suggestions {
                    narrate_console_line(format_args!("     {} {}", "💡 Suggestion:".cyan(), s));
                }
                has_repair_plan = d.repair_action.is_some();
            }
        }
    }

    // AI error recovery. `--no-ai-recover` (issue #1164 loop guard)
    // disables recovery entirely — including the workflow's `[ai] enabled`
    // auto-detect — so the repair loop's verification rerun can never start
    // another repair cycle. The predicate is the SHARED `ai_recovery_enabled`
    // (issue #1352 F2): the admission-repair seam must authorize recovery
    // identically, never via a mirrored re-expression.
    let should_recover = ai_recovery_enabled(
        ctx.ai_recover,
        ctx.no_ai_recover,
        crate::commands::ai_template::should_use_ai(Some(ctx.workflow), false),
    );
    // The engine produced a bounded deterministic repair plan, but no
    // interactive key handlers exist — the old "[R] Auto-scale & resume"
    // menu promised keys that were never wired (false affordance). Point
    // at the real automated path instead, and only when the AI recovery
    // block below won't run and report on its own.
    if has_repair_plan && !should_recover {
        narrate_console_line(format_args!(
            "     {} Repair plan available — rerun or resume with `--ai-recover` for automated recovery",
            "⚡".bold()
        ));
    }
    // Issue #1302: a reviewed repair file (`--apply-patch <FILE>`) is applied
    // through the SAME verified-repair path `--ai-recover` uses — the only
    // difference is where the repair document comes from (a human/tool
    // reviewed file, not the model). Suppressed by the `--no-ai-recover` loop
    // guard so a verification rerun can never re-enter it.
    if let Some(patch_path) = ctx.apply_patch
        && !ctx.no_ai_recover
    {
        match std::fs::read_to_string(patch_path) {
            Err(e) => narrate_console_line(format_args!(
                "  Reviewed patch not applied: cannot read {} ({e})",
                patch_path.display()
            )),
            Ok(toml) => {
                if let Err(e) = oxo_flow_core::WorkflowConfig::parse(&toml) {
                    narrate_console_line(format_args!(
                        "  Reviewed patch not applied: {} failed workflow \
                         validation ({e})",
                        patch_path.display()
                    ));
                } else {
                    match apply_and_verify_repair(
                        ctx.workflow,
                        ctx.checkpoint,
                        ctx.checkpoint_path,
                        &toml,
                        REVIEWED_PATCH_SESSION_ID,
                        ctx.run_log,
                        ctx.rerun_ctx,
                        ctx.json_summary,
                        ctx.skipped_count,
                    )
                    .await
                    {
                        RepairApplyOutcome::Failed(e) => narrate_console_line(format_args!(
                            "  Failed to apply reviewed patch: {e}"
                        )),
                        RepairApplyOutcome::Verified => return Ok(()),
                        RepairApplyOutcome::AppliedNotVerified => {}
                    }
                }
            }
        }
    }
    if should_recover {
        let failures_guard = ctx.failures.lock().await;
        // Diagnose the rule that actually aborted the run — a
        // non-required failure recorded earlier must not shadow it.
        let failure = failures_guard
            .iter()
            .find(|(name, _)| name == completed_rule)
            .or_else(|| failures_guard.first());
        if let Some((rule, error)) = failure
            && let Some(provider) =
                crate::commands::ai_template::try_resolve_ai(Some(ctx.workflow), true)
        {
            // `--ai-max-retries` bounds the recovery attempts: a
            // failed diagnosis call is retried up to the flag's
            // value, a successful one is never repeated.
            let attempts = ai_attempts(ctx.ai_max_retries);
            let mut result: Result<crate::commands::ai_recover::DiagnoseResult> =
                Err(anyhow::anyhow!("AI recovery did not run"));
            for attempt in 1..=attempts {
                // Feed the real exit code when the failure record has
                // one: the banner previously always showed -1, and the
                // prompt's exit-code→category triage (137=OOM,
                // 139=segfault, 127=command not found) needs the true
                // value to classify correctly. Panics/aborts keep -1.
                let exit_code = failure_exit_code(error);
                result = crate::commands::ai_recover::diagnose_failure(
                    ctx.workflow,
                    rule,
                    exit_code,
                    error,
                    &provider,
                )
                .await;
                if result.is_ok() || attempt == attempts {
                    break;
                }
                if let Err(e) = &result {
                    narrate_console_line(format_args!(
                        "  AI diagnosis attempt {attempt}/{attempts} failed: {e} — retrying"
                    ));
                }
            }
            match result {
                Ok(diag) => {
                    if let Some(ref toml) = diag.modified_toml {
                        // Layered authorization for writing AI-generated TOML
                        // (issue #1013 O1): the resolved `[ai] auto_fix` mode
                        // decides who may write — `never` never does, `ask`
                        // (the documented default) prompts on an interactive
                        // terminal and is denied elsewhere so a headless run
                        // can never rewrite the workflow silently, and
                        // `always` applies safe fixes automatically. In every
                        // mode the model's own safety verdict still gates the
                        // write, and the generated TOML must still parse as a
                        // valid workflow before it lands.
                        let mode = crate::commands::ai_recover::resolve_auto_fix_mode(ctx.workflow);
                        let interactive = {
                            use std::io::IsTerminal as _;
                            std::io::stdin().is_terminal() && std::io::stderr().is_terminal()
                        };
                        let decision = crate::commands::ai_recover::auto_fix_decision(
                            mode,
                            diag.safe_to_auto_apply,
                        );
                        // Only an explicit `Apply` (or an interactive y/N
                        // confirmation) reaches the writer; every other
                        // outcome is narration, never a write.
                        let apply_ready = match decision {
                            crate::commands::ai_recover::AutoFixDecision::ShowOnly(reason) => {
                                narrate_console_line(format_args!(
                                    "  AI fix not auto-applied ({reason}): review the \
                                             suggestion manually."
                                ));
                                false
                            }
                            crate::commands::ai_recover::AutoFixDecision::Prompt => {
                                if !interactive {
                                    narrate_console_line(format_args!(
                                        "  AI fix not auto-applied: auto_fix = \"ask\" needs \
                                                 confirmation, but this session is not \
                                                 interactive. Review the suggestion manually or \
                                                 set [ai] auto_fix = \"always\" in the workflow \
                                                 file (or .oxo-flow/ai.toml)."
                                    ));
                                    false
                                } else {
                                    crate::commands::ai_recover::confirm_auto_fix_blocking()
                                }
                            }
                            crate::commands::ai_recover::AutoFixDecision::Apply => true,
                        };
                        if apply_ready && let Err(e) = oxo_flow_core::WorkflowConfig::parse(toml) {
                            narrate_console_line(format_args!(
                                "  AI fix not auto-applied: generated TOML failed \
                                         validation ({e}). Review the suggestion manually."
                            ));
                        } else if apply_ready {
                            // Verified-repair loop (issue #1164): apply the AI
                            // fix and run ONE bounded verification rerun via the
                            // SHARED `apply_and_verify_repair` path that
                            // `--apply-patch` (issue #1302) also uses, so the
                            // REPAIR_APPLIED / REPAIR_RERUN_* contract and the
                            // `--json` summary can never drift between the two
                            // surfaces.
                            match apply_and_verify_repair(
                                ctx.workflow,
                                ctx.checkpoint,
                                ctx.checkpoint_path,
                                toml,
                                &diag.session_id,
                                ctx.run_log,
                                ctx.rerun_ctx,
                                ctx.json_summary,
                                ctx.skipped_count,
                            )
                            .await
                            {
                                RepairApplyOutcome::Failed(e) => narrate_console_line(
                                    format_args!("  Failed to apply AI fix: {e}"),
                                ),
                                // Verified: the helper narrated the verdict and
                                // emitted the succeeded summary; the parent
                                // finishes successfully, so the plain-failure
                                // path below never runs.
                                RepairApplyOutcome::Verified => return Ok(()),
                                RepairApplyOutcome::AppliedNotVerified => {}
                            }
                        }
                    }
                }
                Err(e) => narrate_console_line(format_args!("  AI diagnosis failed: {e}")),
            }
        }
    }

    // The plain-failure abort: emit the summary BEFORE returning,
    // mirroring the keep-going path's document (issue #142 H6).
    //
    // Final checkpoint flush first (issue #1520 OPT-03 stage 2): terminal
    // records buffer in memory under the debounced-save protocol, and the
    // whole point of the fail-fast abort is that resume sees exactly which
    // rule died — the failing rule's record must reach disk before the
    // process exits this path.
    {
        let ck = ctx.checkpoint.lock().await;
        if ck.dirty_count() > 0
            && let Err(e) = ck.save_to_file(ctx.checkpoint_path)
        {
            tracing::warn!(error = %e, "failed to write the final checkpoint save on abort");
        }
    }
    let failures = ctx.failures.lock().await.clone();
    let blocked = ctx.blocked.lock().await.clone();
    narrate_failure_summary(&failures, &blocked, &ctx.config.module_rules, ctx.run_log);
    let counts = RunCounts {
        succeeded: ctx.success_count.load(std::sync::atomic::Ordering::Relaxed),
        skipped: ctx.skipped_count.load(std::sync::atomic::Ordering::Relaxed),
        failed: ctx.fail_count.load(std::sync::atomic::Ordering::Relaxed),
        non_required_failed: ctx
            .non_required_fail_count
            .load(std::sync::atomic::Ordering::Relaxed),
        blocked: blocked.len(),
    };
    // Issue #1655: the fail-fast abort prints the same counter line as the
    // completion and cluster paths so summaries stay comparable.
    progress_narrate(
        format_args!("\n{} {}", "Done:".bold(), human_counts_body(&counts)),
        ctx.run_log,
    );
    let ck = ctx.checkpoint.lock().await;
    ctx.json_summary
        .emit("failed", &counts, rule_resource_rows(&ck));
    // on_error fires on the plain-failure abort too (issue #227).
    run_terminal_hook(
        ctx.config,
        ctx.workdir_actual,
        ctx.tmp_dir_resolved,
        counts.succeeded,
        counts.failed,
        counts.skipped,
    )
    .await;
    notify_webhook(
        ctx.config,
        oxo_flow_core::webhook::WebhookEvent::WorkflowFailed,
        Some((counts.succeeded, counts.failed, counts.skipped)),
    )
    .await;
    Err(anyhow::anyhow!("workflow execution failed"))
}

/// Parameters needed to propagate failure transitively to unsubmitted dependent rules.
pub(crate) struct TransitiveFailureContext<'a> {
    pub dag: &'a WorkflowDag,
    pub rule_names: &'a [String],
    /// Workflow-wide `{config.*}` placeholder map, shared with preview and
    /// the scheduler's dispatch-time `when` gate.
    pub wildcard_values: &'a HashMap<String, String>,
    pub submitted: &'a mut HashSet<String>,
    pub failed_rules_set: &'a Mutex<HashSet<String>>,
    pub skipped_no_output: &'a Mutex<HashMap<String, String>>,
    pub skipped_count: &'a AtomicUsize,
    pub fail_count: &'a AtomicUsize,
    pub failures: &'a Mutex<Vec<(String, String)>>,
    pub checkpoint: &'a Mutex<CheckpointState>,
    pub blocked: &'a Mutex<Vec<(String, String)>>,
    pub sched: &'a mut oxo_flow_core::scheduler::SchedulerState,
    pub config: &'a WorkflowConfig,
    pub workdir_actual: &'a Path,
    pub is_tty: bool,
    pub progress: &'a indicatif::ProgressBar,
}

/// Enqueue every unsubmitted rule whose dependencies are all terminal and at
/// least one of them is blocked (failed or skipped-optional). Deferring rules
/// with a still-running dependency keeps classification deterministic: a
/// later skipped-optional dependency can still turn a mixed-dependency required
/// consumer into a #1624 failure instead of a failed-blocked skip.
#[allow(clippy::too_many_arguments)]
async fn enqueue_eligible_blocked(
    dag: &WorkflowDag,
    rule_names: &[String],
    submitted: &HashSet<String>,
    failed_rules_set: &Mutex<HashSet<String>>,
    skipped_no_output: &Mutex<HashMap<String, String>>,
    sched: &oxo_flow_core::scheduler::SchedulerState,
    queued: &mut HashSet<String>,
    queue: &mut Vec<String>,
) {
    let frs = failed_rules_set.lock().await;
    let sno = skipped_no_output.lock().await;
    for name in rule_names {
        if submitted.contains(name) || queued.contains(name) {
            continue;
        }
        let Ok(deps) = dag.dependencies(name) else {
            continue;
        };
        if deps.is_empty() {
            continue;
        }
        let all_terminal = deps.iter().all(|d| match sched.status(d) {
            None => true,
            Some(
                oxo_flow_core::executor::JobStatus::Pending
                | oxo_flow_core::executor::JobStatus::Running,
            ) => false,
            Some(_) => true,
        });
        if !all_terminal {
            continue;
        }
        if deps
            .iter()
            .any(|d| frs.contains(d.as_str()) || sno.contains_key(d.as_str()))
        {
            queued.insert(name.clone());
            queue.push(name.clone());
        }
    }
}

/// Propagate failures transitively: when continuing past failures (keep_going or non-required),
/// every unsubmitted rule blocked by a failed or skipped-optional dependency is marked. A
/// required rule blocked by a skipped-optional chain is counted as a required failure and
/// persisted as failed (issue #1624). Returns the first such required-failure rule so the
/// caller can honor fail-fast when `--keep-going` is off.
pub(crate) async fn propagate_transitive_failures(
    ctx: TransitiveFailureContext<'_>,
) -> Option<String> {
    let mut queued: HashSet<String> = HashSet::new();
    let mut queue: Vec<String> = Vec::new();
    enqueue_eligible_blocked(
        ctx.dag,
        ctx.rule_names,
        ctx.submitted,
        ctx.failed_rules_set,
        ctx.skipped_no_output,
        ctx.sched,
        &mut queued,
        &mut queue,
    )
    .await;

    let mut idx = 0;
    let mut first_required_failure: Option<String> = None;
    while idx < queue.len() {
        let name = queue[idx].clone();
        idx += 1;
        if ctx.submitted.contains(&name) {
            continue;
        }
        let deps = ctx.dag.dependencies(&name).unwrap_or_default();
        if deps.is_empty() {
            continue;
        }
        // The rule's own `when` gate dominates blocked-dependency
        // classification (issue #1669): preview reports a when-false rule as
        // `SkippedByWhen` even when an upstream failed or skipped, so the
        // propagation path must record a condition-false skip rather than a
        // blocked/failed outcome. It is not a failure and does not enter the
        // failed/skipped-no-output maps.
        let when_gated_off = ctx.config.get_rule(&name).is_some_and(|rule| {
            crate::commands::run_preview::when_condition_false(
                rule,
                ctx.config,
                ctx.wildcard_values,
                Some(ctx.workdir_actual),
            )
        });
        if when_gated_off {
            let record = when_gated_skip_record(ctx.config, ctx.workdir_actual, &name);
            ctx.submitted.insert(name.clone());
            apply_when_gated_skip(ctx.checkpoint, &name).await;
            ctx.skipped_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            ctx.sched.mark_completed(record);
            ctx.progress.inc(1);
            if !ctx.is_tty {
                narrate_console_line(format_args!(
                    "  {} {} ({})",
                    "⊝".dimmed(),
                    name,
                    oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE
                ));
            }
            enqueue_eligible_blocked(
                ctx.dag,
                ctx.rule_names,
                ctx.submitted,
                ctx.failed_rules_set,
                ctx.skipped_no_output,
                ctx.sched,
                &mut queued,
                &mut queue,
            )
            .await;
            continue;
        }
        let (blocked, failed_dep) = {
            let frs = ctx.failed_rules_set.lock().await;
            let sno = ctx.skipped_no_output.lock().await;
            (
                classify_blocked_dependencies(&deps, &frs, &sno),
                failed_blocking_dependency(&deps, &frs),
            )
        };
        let Some(blocked) = blocked else {
            continue;
        };
        let rule_is_optional = rule_optional(ctx.config, &name);
        let outcome = blocked_outcome(
            blocked_rule_counts_as_required(ctx.config, &name),
            if blocked.skipped_root().is_some() {
                BlockedCause::SkippedOptional
            } else {
                BlockedCause::FailedUpstream
            },
        );
        if rule_is_optional && blocked.skipped_root().is_some() && failed_dep.is_none() {
            // Optional dependents evaluate their own inputs when their
            // blocking chain is skip-only (matching dispatch). A mixed
            // failed+skipped dependency cannot run on the Failed status and
            // is blocked through the skipped chain below.
            continue;
        }

        ctx.submitted.insert(name.clone());
        let record = blocked_job_record(ctx.config, ctx.workdir_actual, &name, &blocked);
        match &blocked {
            BlockedDependency::Skipped { root, .. } => {
                ctx.skipped_no_output
                    .lock()
                    .await
                    .insert(name.clone(), root.clone());
                if outcome.bucket == OutcomeBucket::Failed {
                    ctx.fail_count
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    ctx.failures
                        .lock()
                        .await
                        .push((name.clone(), blocked.detail()));
                    persist_blocked_required_failure(
                        ctx.checkpoint,
                        ctx.workdir_actual,
                        &name,
                        &blocked,
                        &record,
                    )
                    .await;
                    if first_required_failure.is_none() {
                        first_required_failure = Some(name.clone());
                    }
                } else {
                    ctx.skipped_count
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
            BlockedDependency::Failed { .. } => {
                ctx.skipped_count
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                ctx.failed_rules_set.lock().await.insert(name.clone());
            }
        }
        ctx.blocked
            .lock()
            .await
            .push((name.clone(), blocked.dep().to_string()));
        ctx.sched.mark_completed(record);
        ctx.progress.inc(1);
        if !ctx.is_tty {
            narrate_console_line(format_args!(
                "  {} {} (blocked by {} dependency)",
                "⊘".yellow(),
                name,
                if blocked.skipped_root().is_some() {
                    "skipped"
                } else {
                    "failed"
                }
            ));
        }

        enqueue_eligible_blocked(
            ctx.dag,
            ctx.rule_names,
            ctx.submitted,
            ctx.failed_rules_set,
            ctx.skipped_no_output,
            ctx.sched,
            &mut queued,
            &mut queue,
        )
        .await;
    }

    first_required_failure
}
