//! Facade for the run-command domain (issue #948 P2-5). Physical layout
//! split only: public paths are unchanged — `crate::commands::run::...` and
//! `super::run::...` resolve exactly as before.

use crate::commands::{print_banner, resolve_workflow, samples};
use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::config_impact::{ConfigChangeReport, config_value_string};
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::executor::{
    CHECKPOINT_FORMAT_VERSION, CheckpointCompat, CheckpointState, ExecutorConfig, LocalExecutor,
    WorkdirLock, output_tail_bytes_from_env,
};
use oxo_flow_core::rule::{Rule, parse_duration_secs};
use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

pub(crate) mod cluster_path;
mod completion;
pub(crate) mod counts;
pub(crate) mod cutoff;
pub mod debug;
pub mod dry_run;
mod env_knobs;
mod execute;
mod failure;
pub(crate) mod findings;
pub(crate) mod hooks;
mod host;
mod lock_gate;
mod narrate;
mod orphans;
mod overrides;
mod preflight;
mod reentry;
mod refs;
mod repair;
pub mod resume;
mod resume_cluster;
mod run_log;
mod scheduler_loop;
mod settle;
pub(crate) mod signals;
mod spawn_watchdog;
pub mod status;
mod task;

pub(crate) use completion::*;
pub(crate) use counts::*;
pub(crate) use cutoff::*;
pub use debug::debug_command;
pub use dry_run::dry_run_command;
pub(crate) use env_knobs::*;
pub(crate) use execute::*;
pub(crate) use failure::*;
pub(crate) use findings::*;
pub(crate) use hooks::*;
pub(crate) use host::*;
pub(crate) use lock_gate::*;
pub(crate) use narrate::*;
pub(crate) use orphans::*;
pub(crate) use overrides::*;
pub(crate) use preflight::*;
pub(crate) use reentry::*;
pub(crate) use refs::*;
pub(crate) use repair::*;
pub use resume::resume_command;
pub(crate) use run_log::*;
pub(crate) use scheduler_loop::*;
pub(crate) use settle::*;
pub(crate) use signals::*;
pub(crate) use spawn_watchdog::*;
pub use status::handle_status;
pub(crate) use status::*;
pub(crate) use task::*;

/// Default targets (issue #469): rules marked `target = true` are what
/// `run`/`dry-run` build when neither `-t` nor `--module` selected
/// anything — Snakemake's rule-all semantics. No marked rule → the full
/// DAG (backward compatible); an explicit `-t`/`--module` always wins.
pub(crate) fn resolve_default_targets(config: &WorkflowConfig, target: &[String]) -> Vec<String> {
    if !target.is_empty() {
        return target.to_vec();
    }
    let marked: Vec<String> = config
        .rules
        .iter()
        .filter(|r| r.target)
        .map(|r| r.name.clone())
        .collect();
    if marked.is_empty() {
        target.to_vec()
    } else {
        marked
    }
}

/// Flatten workflow config values into the `{config.key}` placeholder map
/// used for path expansion (DAG edge matching, run-time rendering, …).
pub(crate) fn config_placeholder_values(
    config: &HashMap<String, toml::Value>,
) -> HashMap<String, String> {
    oxo_flow_core::config_impact::config_placeholder_map(config)
}

/// Per-rule placeholder scope: the workflow-wide `{config.*}` values plus
/// this instance's own fan-out bindings (`[[values]]`, scatter, the
/// `[[pairs]]`/`[[sample_groups]]` combo with its metadata columns).
///
/// This is the ONE merge every per-rule rendering surface must use — the
/// executor spawns a rule with exactly this scope
/// (`execute_rule_with_bindings`), so a preview that resolves only
/// [`config_placeholder_values`] leaves render-time aliases such as
/// `{wildcard.<column>}` literal while `run` substitutes them (issue
/// #1472).
pub(crate) fn rule_placeholder_values(
    config: &WorkflowConfig,
    rule_name: &str,
    wildcard_values: &HashMap<String, String>,
) -> HashMap<String, String> {
    config.rule_placeholder_values(rule_name, wildcard_values)
}

/// One distinct scientific-preflight finding with its instance count —
/// the (code, message, suggestion) grouping from the issue #441 pilot
/// summary, extracted so run-mode surfacing reports the same shape
/// without a second hand-copied grouping loop (reuse, never retype).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GroupedScientificWarning {
    pub code: String,
    /// Rule name of the FIRST instance (per-instance rule names differ in
    /// the post-expansion config; the group is the shared finding text).
    pub rule: String,
    pub message: String,
    pub instances: usize,
}

/// Group post-expansion preflight findings by content: identical
/// (code, message, suggestion) across sample instances is ONE distinct
/// finding with M instances. Preserves first-seen order.
pub(crate) fn group_scientific_warnings(
    warnings: &[oxo_flow_core::scientific_preflight::ScientificWarning],
) -> Vec<GroupedScientificWarning> {
    let mut distinct: Vec<GroupedScientificWarning> = Vec::new();
    for w in warnings {
        match distinct
            .iter_mut()
            .find(|g| g.code == w.code && g.message == w.message)
        {
            Some(g) => g.instances += 1,
            None => distinct.push(GroupedScientificWarning {
                code: w.code.clone(),
                rule: w.rule.clone(),
                message: w.message.clone(),
                instances: 1,
            }),
        }
    }
    distinct
}

#[allow(clippy::too_many_arguments)]
/// Everything one `oxo-flow run` invocation needs, as named fields — the
/// former 27-positional-parameter signature made every call site a
/// comment-annotated guessing game. Field order here is the contract;
/// callers construct with `..`-free literals so the compiler flags any new
/// field on every call site.
pub struct RunRequest {
    pub workflow: Option<PathBuf>,
    pub jobs: usize,
    pub keep_going: bool,
    pub workdir: Option<PathBuf>,
    pub log_file: Option<PathBuf>,
    pub target: Vec<String>,
    pub module: Vec<String>,
    pub retry: u32,
    pub timeout: String,
    pub resume_failed: bool,
    pub profile: Option<String>,
    pub max_threads: u32,
    pub max_memory: u64,
    /// Issue #1486 D1: local GPU capacity (`--max-gpus`, with
    /// `OXO_FLOW_MAX_GPUS` as the env fallback). `None` = flag absent (env
    /// applies); `Some(0)` = explicit opt-out that overrides a set env;
    /// `Some(n)` = capacity n. The env is resolved inside
    /// `run_command_inner` on the LOCAL path only, so `resume` and
    /// `test --run` honor it too. The cluster path ignores both surfaces
    /// with a warning and never parses the env.
    pub max_gpus: Option<u32>,
    pub skip_env_setup: bool,
    pub skip_ref_build: bool,
    pub cache_dir: Option<PathBuf>,
    pub provenance: bool,
    pub json: bool,
    pub cli_args: Vec<String>,
    pub ai_recover: bool,
    /// Issue #1164: internal loop-guard flag. `--no-ai-recover` disables AI
    /// error recovery for this invocation entirely (both `--ai-recover` and
    /// the workflow's `[ai] enabled` auto-detect) — the verification rerun
    /// the repair loop spawns passes it so a fixed run can never start
    /// another repair cycle. Not useful interactively; kept documented so
    /// the spawn contract stays inspectable.
    pub no_ai_recover: bool,
    pub ai_max_retries: Option<u32>,
    pub samples_filter: Vec<String>,
    pub rerun: bool,
    pub no_report_snapshot: bool,
    pub max_submitted: Option<usize>,
    /// #538: `resume` forwards the user-supplied checkpoint path — without
    /// this, run_command re-derived `<workdir>`/.oxo-flow/checkpoint.json and
    /// an explicit `resume <path>` silently resumed from a DIFFERENT (or
    /// empty) checkpoint while the banner claimed otherwise.
    pub checkpoint_override: Option<PathBuf>,
    /// Issue #935 P1: proceed despite protected-tree drift (the fail-gate
    /// above exists so damaged vendor data never silently poisons a run).
    pub allow_protected_drift: bool,
    /// Issue #1017: when set, the engine computes the transitive-dependent
    /// closure of this rule in the DAG and invalidates their checkpoint
    /// entries before planning, so downstream rules re-execute with the
    /// new upstream outputs instead of silently passing the freshness
    /// gate with stale artifacts.
    pub from_rule: Option<String>,
    /// Issue #1011 P2 (`--strict-envs`): keep the historical hard-fail on a
    /// stale pixi.lock install failure instead of the graceful re-solve.
    pub strict_envs: bool,
    /// Issue #1302 (`--apply-patch <FILE>`): a reviewed, whole-workflow
    /// repair document the caller wants applied through the SAME
    /// verified-repair path the AI-decided fix uses. Surface-agnostic
    /// remediation — a human or another tool can hand the engine a patch.
    /// `None` = no reviewed patch. Mutually exclusive with `ai_recover`
    /// (enforced at the top of `run_command_inner`).
    pub apply_patch: Option<PathBuf>,
    /// Issue #1399 (`--locked`): verify `oxo-flow.lock` before any rule
    /// executes and fail closed on drift. The workflow's
    /// `[engine] locked = true` key is the persistent form; this flag wins.
    pub locked: bool,
    /// Issue #1426: strict output verification. Set by `resume` and by
    /// `run --verify-outputs`; a completed rule whose recorded output
    /// manifest fails is re-executed together with its completed downstream
    /// (the pre-plan analysis invalidates and forces the closure; the
    /// executor's own gate re-checks rules that reach it). Plain `run` keeps
    /// the historical size+mtime freshness gate.
    pub verify_outputs: bool,
    /// Issue #1426 (`resume --trust-mtime`): accept the size+mtime freshness
    /// verdict without requiring the content manifest. Only meaningful with
    /// `verify_outputs`.
    pub trust_mtime: bool,
    /// What this start records in the run lineage.
    pub lineage: crate::run_lineage::LineageRequest,
}

pub async fn run_command(request: RunRequest) -> Result<()> {
    run_command_recorded(request).await.0
}

/// [`run_command`] that also returns the recorded run and attempt id, `None`
/// when this start is not in the run lineage.
pub(crate) async fn run_command_recorded(
    request: RunRequest,
) -> (Result<()>, Option<crate::run_lineage::LineageIds>) {
    // The run-status file records the RUN's terminal outcome, not just rule
    // state (issue #1078 H2): `wait` must not read a previous clean
    // checkpoint as this run's success after a preflight failure.
    let status = crate::run_status::RunStatusHandle::new();
    let lineage = crate::run_lineage::RunLineageHandle::new(request.lineage.clone());
    // Held until both records are complete: the lineage file is only written
    // under this lock. The OS releases it if the process exits or crashes,
    // so there are no stale locks.
    let mut workdir_lock = None;
    let outcome = run_command_inner(request, &status, &lineage, &mut workdir_lock).await;
    lineage.finish(&outcome);
    status.finish(&outcome);
    drop(workdir_lock);
    (outcome, lineage.ids())
}

async fn run_command_inner(
    RunRequest {
        workflow,
        jobs,
        keep_going,
        workdir,
        log_file,
        target,
        module,
        retry,
        timeout,
        resume_failed,
        profile,
        max_threads,
        max_memory,
        max_gpus,
        skip_env_setup,
        skip_ref_build,
        cache_dir,
        provenance,
        json,
        cli_args,
        ai_recover,
        no_ai_recover,
        ai_max_retries,
        samples_filter,
        rerun,
        no_report_snapshot,
        max_submitted,
        checkpoint_override,
        allow_protected_drift,
        from_rule,
        strict_envs,
        apply_patch,
        locked,
        verify_outputs,
        trust_mtime,
        lineage: _,
    }: RunRequest,
    status: &crate::run_status::RunStatusHandle,
    lineage: &crate::run_lineage::RunLineageHandle,
    workdir_lock: &mut Option<WorkdirLock>,
) -> Result<()> {
    print_banner();

    // `--json` consumers get the summary document on every exit path — the
    // guard emits it from `Drop` when a path returns before the explicit
    // emission below (audit finding: preflight/parse aborts exited 1 with
    // zero bytes on stdout). Constructed BEFORE every argument conflict
    // check, so even the `--apply-patch`/`--ai-recover` refusal below emits
    // a document (audit C13).
    let mut json_summary = RunJsonSummary::new(json, workflow.as_deref());

    // Issue #1302: `--apply-patch` supplies a reviewed repair via the same
    // verified-repair path `--ai-recover` uses. The two are contradictory
    // authorizations (one reviewed by a human, one auto-decided by the
    // model), so fail closed rather than guess which wins.
    if apply_patch.is_some() && ai_recover {
        anyhow::bail!(
            "--apply-patch cannot be combined with --ai-recover: \
             --apply-patch applies a reviewed repair file, --ai-recover lets \
             the AI decide and apply its own fix. Pick one."
        );
    }
    // A detached background child removes the pid file its launcher wrote
    // when this run finishes; a foreground run gets an inert guard.
    let _background_pid_file = crate::background::BackgroundPidFileGuard::from_env();

    // `-j 0` is the "auto" sentinel (issue #1562): it is resolved from the
    // per-wave parallel width once the config has been expanded and the DAG
    // built, below. Every other value is honored as requested. Both paths
    // clamp to at least 1 before any consumer sees it — the scheduler submit
    // cap, the run-loop semaphore, and the executor's own semaphore (which
    // would otherwise be a zero-permit gate that hangs the first submission)
    // — so the downstream contract is unchanged.
    let mut jobs = jobs;

    // ── Plan-time preflight (preflight/) ────────────────────────────────
    // Setup, config gates, lock verification, planning, diagnostics,
    // checkpoint reconciliation, and the plan-analysis gates; each phase
    // lives in a cohesive preflight submodule and runs in the historical
    // order.
    let RunSetup {
        workflow,
        workflow_dir,
        workdir_default,
        workdir_effective,
        checkpoint_path,
        discovery_fallback,
        mut config,
        sample_discovery,
    } = resolve_run_setup(
        workflow,
        workdir.as_deref(),
        checkpoint_override,
        status,
        lineage,
        workdir_lock,
        &mut json_summary,
    )
    .await?;

    // Captured before the move: the repair loop forwards the raw override
    // tokens into its verification rerun so the child re-derives the same
    // config (issue #1164 review-R3).
    let rerun_config_args = cli_args.clone();
    // The data-inspecting advisories (issue #1471 Waves 1–2) are computed on
    // the TEMPLATE config inside `prepare_config` — before wildcard
    // expansion — and narrated with the post-expansion scientific
    // preflight below (`start_run_diagnostics`).
    let data_scientific = prepare_config(
        &mut config,
        &mut jobs,
        &workflow,
        &workflow_dir,
        workdir.as_deref(),
        &workdir_default,
        profile.as_deref(),
        &samples_filter,
        cli_args,
    )?;
    // Issue #1625: expansion warnings (W047) are part of the `--json`
    // summary from the first expansion onward, so an abort before execution
    // still carries them.
    json_summary.set_plan_warnings(config.plan_warnings.clone());

    let (lock_enforcement_active, mut verified_lock) =
        verify_lock_gate(&workflow, &config, locked, &mut json_summary)?;

    let (mut dag, target) = build_plan_with_repair(
        &mut config,
        target,
        &module,
        &workflow,
        &rerun_config_args,
        workdir.as_deref(),
        &workdir_default,
        discovery_fallback.as_deref(),
        profile.as_deref(),
        &checkpoint_path,
        &samples_filter,
        ai_recover,
        no_ai_recover,
        lock_enforcement_active,
        &mut verified_lock,
        &mut json_summary,
    )
    .await?;

    // `-j 0` auto (issue #1562): compute the per-wave parallel width from the
    // fully expanded config + DAG, bounded by the effective thread ceiling
    // (host detection capped by `[resource_budget] max_threads` and the
    // `--max-threads` request). This is the same hint `dry-run` prints, so
    // `run -j 0` executes what `dry-run` suggested.
    let mut jobs = if jobs == 0 {
        let groups = dag.parallel_groups().unwrap_or_default();
        resolve_jobs(
            0,
            &config,
            &groups,
            effective_thread_ceiling(&config, max_threads),
        )
        .max(1)
    } else {
        jobs
    };
    // Re-apply the workflow budget AFTER auto-resolution: `prepare_config`
    // could not clamp a `-j 0` sentinel, and auto must never exceed the cap
    // (issue #1562).
    clamp_jobs_to_budget(&config, &mut jobs);
    let jobs = jobs.max(1);

    let RunDiagnostics {
        run_log,
        workflow_abs,
        workflow_git_sha,
        workflow_content_hash,
        workflow_git_dirty,
        sensitive_values,
    } = start_run_diagnostics(
        &workflow,
        &config,
        &workdir_effective,
        log_file.as_deref(),
        data_scientific,
    )?;

    let ExecutionPlan {
        when_false_rules,
        target,
        from_closure,
        mut order,
    } = build_execution_plan(
        &config,
        &dag,
        target,
        from_rule.as_deref(),
        &workdir_effective,
        &run_log,
        &mut json_summary,
    )?;

    link_sources_and_gate(
        &config,
        &dag,
        &order,
        &workflow_dir,
        &workdir_effective,
        &run_log,
        &mut json_summary,
    )
    .await?;

    let checkpoint = load_run_checkpoint(
        &checkpoint_path,
        &workflow_abs,
        &dag,
        &order,
        sample_discovery.as_ref(),
        &workdir_effective,
        &run_log,
    )
    .await?;

    // Early cutoff: the evidence is captured before this invocation starts to
    // invalidate records and overwrite fingerprints.
    let mut cutoff = {
        let ck = checkpoint.lock().await;
        CutoffGate::capture(&config, &ck, &workflow_dir, rerun)
    };

    let CheckpointReconciliation {
        sensitive_keys,
        run_workdir,
        interrupted_invalidated,
    } = reconcile_checkpoint(
        &checkpoint,
        &checkpoint_path,
        &from_closure,
        &dag,
        &samples_filter,
        &config,
        &workflow_abs,
        &workflow_git_sha,
        &workflow_content_hash,
        workflow_git_dirty,
        sample_discovery.as_ref(),
        verified_lock.as_ref(),
        Some(workdir_effective.as_path()),
        &workdir_default,
        &run_log,
    )
    .await?;
    // The reconciliation always saves the checkpoint, and no rule has
    // started yet.
    lineage.note_checkpoint();

    let (mut force_rules, directly_affected) = detect_config_changes(
        &checkpoint,
        &config,
        &dag,
        &order,
        &sensitive_keys,
        &workflow_dir,
        &run_workdir,
        &from_closure,
        verified_lock.as_ref(),
        &workflow_content_hash,
        &checkpoint_path,
        rerun,
        &run_log,
    )
    .await;
    // Issue #1630: interrupted rules and their completed downstream closure
    // bypass the executor freshness gate even when their outputs exist.
    force_rules.extend(interrupted_invalidated.iter().cloned());
    if let Some(gate) = cutoff.as_mut() {
        gate.exclude(&directly_affected);
        gate.exclude(&from_closure);
        // Interrupted rules and their completed downstream are forced to
        // re-execute (run.md); the cutoff must not skip them when the
        // interrupted rule happens to write the same bytes again.
        gate.exclude(&interrupted_invalidated);
    }

    let PlanInputs {
        wildcard_values,
        workdir_actual,
        tmp_dir_resolved,
    } = prepare_plan_inputs(
        &config,
        &workflow_dir,
        Some(workdir_effective.as_path()),
        &workdir_default,
        &dag,
        &order,
        &checkpoint,
        &checkpoint_path,
        &run_log,
        &mut force_rules,
        allow_protected_drift,
    )
    .await?;

    let replay_outcome = replay_and_verify_completions(
        &mut config,
        &mut dag,
        &mut order,
        &target,
        &when_false_rules,
        workdir_actual.as_ref(),
        &checkpoint,
        wildcard_values.as_ref(),
        &checkpoint_path,
        &run_log,
        rerun,
        verify_outputs,
        trust_mtime,
        &mut force_rules,
    )
    .await?;
    let tombstone_keep = replay_outcome.tombstone_keep;
    // Strict output verification forced the failed rules and their completed
    // downstream to re-execute (run.md): a cutoff must never turn that
    // re-execution back into a skip.
    if let Some(gate) = cutoff.as_mut() {
        gate.exclude(&replay_outcome.strict_invalidated);
    }

    // Re-entry replay (and output_pattern consumer instantiation) can
    // re-expand the config and rebuild the per-instance `when` warnings
    // (issue #1625); refresh the summary with the final set.
    json_summary.set_plan_warnings(config.plan_warnings.clone());

    let RunProgress {
        progress,
        is_tty,
        timeout_secs,
    } = arm_progress_and_timeout(order.len(), &timeout)?;

    // ── Execution (execute/) ─────────────────────────────────────────────
    if dispatch_cluster_if_routed(
        profile.as_deref(),
        &config,
        &dag,
        &order,
        &checkpoint,
        &checkpoint_path,
        workdir_actual.as_ref(),
        &workflow_dir,
        skip_ref_build,
        wildcard_values.as_ref(),
        &sensitive_keys,
        &sensitive_values,
        &force_rules,
        max_submitted,
        rerun,
        resume_failed,
        keep_going,
        retry,
        timeout_secs,
        max_threads,
        max_memory,
        max_gpus,
        provenance,
        cache_dir.as_ref(),
        skip_env_setup,
        ai_recover,
        tmp_dir_resolved.as_deref(),
        verify_outputs,
        trust_mtime,
        &mut json_summary,
        &workflow,
        no_report_snapshot,
    )
    .await?
    {
        return Ok(());
    }

    let LocalExecutorSetup {
        exec_config,
        budget_limits,
        budget_caps,
        cli_threads,
    } = build_local_executor_setup(
        &config,
        jobs,
        workdir.as_deref(),
        &workdir_default,
        &workdir_effective,
        &workflow_dir,
        &sensitive_values,
        keep_going,
        retry,
        timeout_secs,
        max_threads,
        max_memory,
        max_gpus,
        rerun,
        &force_rules,
        skip_env_setup,
        cache_dir.as_ref(),
        &checkpoint,
        tmp_dir_resolved.as_deref(),
        strict_envs,
        verify_outputs,
        trust_mtime,
    )?;

    local_preflight(
        &config,
        &dag,
        &order,
        &budget_limits,
        &budget_caps,
        cli_threads,
        jobs,
        workdir_actual.as_ref(),
        &checkpoint,
        wildcard_values.as_ref(),
        &sensitive_keys,
        &checkpoint_path,
        rerun,
        resume_failed,
        &workflow_dir,
        &progress,
        &mut json_summary,
    )
    .await?;

    if let Some(gate) = cutoff.as_mut() {
        gate.set_invalidated(&force_rules);
    }

    execute_local(LocalRunContext {
        jobs,
        workflow_dir: &workflow_dir,
        config: &mut config,
        dag: &mut dag,
        order: &mut order,
        target,
        module,
        from_rule,
        profile,
        samples_filter: &samples_filter,
        checkpoint: &checkpoint,
        checkpoint_path: &checkpoint_path,
        workdir_actual: &workdir_actual,
        wildcard_values: &wildcard_values,
        sensitive_values: sensitive_values.as_slice(),
        tmp_dir_resolved: tmp_dir_resolved.as_deref(),
        tombstone_keep: &tombstone_keep,
        exec_config,
        run_log: &run_log,
        progress: &progress,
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
        apply_patch: apply_patch.as_deref(),
        workflow: &workflow,
        skip_ref_build,
        cutoff,
        rerun_config_args,
        timeout,
        retry,
        max_threads,
        max_memory,
        json_summary: &mut json_summary,
    })
    .await
}

#[cfg(test)]
mod default_target_tests {
    use super::*;

    #[test]
    fn resolve_default_targets_prefers_explicit_selection() {
        let config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"

[[rules]]
name = "a"
target = true
shell = "true"

[[rules]]
name = "b"
shell = "true"
"#,
        )
        .unwrap();

        // Explicit -t always wins.
        assert_eq!(
            resolve_default_targets(&config, &["b".to_string()]),
            vec!["b".to_string()]
        );
        // No explicit selection → the marked rule.
        assert_eq!(resolve_default_targets(&config, &[]), vec!["a".to_string()]);
        // --module already selected something → unchanged.
        assert_eq!(
            resolve_default_targets(&config, &["m_rule".to_string()]),
            vec!["m_rule".to_string()]
        );
    }

    #[test]
    fn resolve_default_targets_full_dag_without_marks() {
        let config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"

[[rules]]
name = "a"
shell = "true"
"#,
        )
        .unwrap();
        assert!(resolve_default_targets(&config, &[]).is_empty());
    }
}

#[cfg(test)]
mod scientific_preflight_tests {
    use super::*;

    fn warning(
        code: &str,
        rule: &str,
        message: &str,
    ) -> oxo_flow_core::scientific_preflight::ScientificWarning {
        oxo_flow_core::scientific_preflight::ScientificWarning {
            code: code.to_string(),
            rule: rule.to_string(),
            message: message.to_string(),
            suggestion: "fix it".to_string(),
            coercion_rule: None,
        }
    }

    #[test]
    fn identical_findings_across_sample_rules_collapse_to_one_group() {
        // Post-expansion: the same template finding appears once per sample
        // instance with a different rule name (issue #441).
        let warnings = vec![
            warning("SCI-TEST", "rule_S1", "same problem"),
            warning("SCI-TEST", "rule_S2", "same problem"),
            warning("SCI-TEST", "rule_S3", "same problem"),
        ];
        let groups = group_scientific_warnings(&warnings);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].code, "SCI-TEST");
        assert_eq!(groups[0].rule, "rule_S1");
        assert_eq!(groups[0].instances, 3);
    }

    #[test]
    fn different_messages_or_codes_stay_distinct() {
        let warnings = vec![
            warning("SCI-A", "rule_S1", "problem one"),
            warning("SCI-A", "rule_S2", "problem two"),
            warning("SCI-B", "rule_S1", "problem one"),
        ];
        let groups = group_scientific_warnings(&warnings);
        assert_eq!(groups.len(), 3);
        assert!(groups.iter().all(|g| g.instances == 1));
    }

    #[test]
    fn first_seen_order_is_preserved() {
        let warnings = vec![
            warning("SCI-B", "r1", "m1"),
            warning("SCI-A", "r2", "m2"),
            warning("SCI-B", "r3", "m1"),
        ];
        let groups = group_scientific_warnings(&warnings);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].code, "SCI-B");
        assert_eq!(groups[0].instances, 2);
        assert_eq!(groups[1].code, "SCI-A");
    }
}
