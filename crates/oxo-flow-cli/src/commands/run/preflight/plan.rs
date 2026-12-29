//! Plan-time analysis gates applied to the (possibly replayed) execution
//! plan: input manifests, protected-data drift, checkpoint re-entry and
//! output_pattern replay, strict output verification, tombstone cascade-up,
//! and progress/timeout arming (issue #1490 C1).
//!
//! Pure relocation from `run_command_inner`: each block keeps its original
//! order, messages, and failure semantics.

use super::super::*;

/// The run-level inputs derived just before the replay/verification gates.
pub(crate) struct PlanInputs {
    pub wildcard_values: Arc<HashMap<String, String>>,
    pub workdir_actual: Arc<PathBuf>,
    pub tmp_dir_resolved: Option<PathBuf>,
}

/// Expand the placeholder map, resolve `[engine] tmp_dir`, run the input
/// manifest phase, and enforce the protected-tree drift gate.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn prepare_plan_inputs(
    config: &WorkflowConfig,
    workflow_dir: &Path,
    workdir: Option<&Path>,
    workdir_default: &Path,
    dag: &WorkflowDag,
    order: &[String],
    checkpoint: &Arc<Mutex<CheckpointState>>,
    checkpoint_path: &Path,
    run_log: &SharedRunLog,
    force_rules: &mut HashSet<String>,
    allow_protected_drift: bool,
) -> Result<PlanInputs> {
    // All config values (including CLI --arg overrides) become {config.key} in templates.
    let wildcard_values: Arc<HashMap<String, String>> =
        Arc::new(config_placeholder_values(&config.config));
    let workdir_actual = Arc::new(workdir.unwrap_or(workdir_default).to_path_buf());

    // `[engine] tmp_dir` resolved once here so both the executor config and
    // the workflow-level terminal hooks route scratch identically (issue #907).
    let tmp_dir_resolved = tmp_dir_resolved(
        config.engine.as_ref().and_then(|e| e.tmp_dir.clone()),
        workflow_dir,
    )?;
    // ── Pre-flight disk check (issue #75) ─────────────────────────────────
    warn_low_free_space(workdir_actual.as_path());

    // ── Input manifest comparison (issue #72) ──────────────────────────────
    // The rationale and the narration live on the shared phase
    // (findings::apply_input_manifest_phase); the fail-gate below reads the
    // returned protected-drift evidence.
    let input_manifest = {
        let mut ck = checkpoint.lock().await;
        apply_input_manifest_phase(
            &mut ck,
            config,
            dag,
            order,
            workdir_actual.as_ref(),
            &wildcard_values,
            checkpoint_path,
            Some(run_log),
        )
    };
    force_rules.extend(input_manifest.force_rules.iter().cloned());
    let protected_drift_lines = input_manifest.protected_drift_lines;
    let protected_drift = input_manifest.protected_drift;

    // ── Protected-tree drift gate (issue #935 P1): fail the run ──────────
    // Detection may not proceed silently: damaged protected data invalidates
    // the premise of every downstream rule. The flag is an explicit operator
    // decision, not a default.
    if protected_drift && !allow_protected_drift {
        let detail = protected_drift_lines.join("\n  ");
        return Err(anyhow::anyhow!(
            "protected data tree drift detected ({} file(s) changed since baseline):\n  {}\n\nRefusing to run against changed protected data. Restore the files or pass --allow-protected-drift to proceed anyway.",
            protected_drift_lines.len(),
            detail
        ));
    }

    Ok(PlanInputs {
        wildcard_values,
        workdir_actual,
        tmp_dir_resolved,
    })
}

/// What [`replay_and_verify_completions`] leaves for the scheduler and the
/// early-cutoff gate.
pub(crate) struct ReplayCompletionOutcome {
    /// Tombstone-aware skip set the scheduler consumes.
    pub tombstone_keep: HashSet<String>,
    /// Rules forced to re-execute by strict output verification (the failed
    /// rules and their completed downstream). The early-cutoff gate must
    /// never skip them again.
    pub strict_invalidated: HashSet<String>,
}

/// Apply the replay gates and the post-replay invalidation analyses to the
/// plan, returning the tombstone-aware skip set the scheduler consumes and
/// the strict-verification invalidation closure.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn replay_and_verify_completions(
    config: &mut WorkflowConfig,
    dag: &mut WorkflowDag,
    order: &mut Vec<String>,
    target: &[String],
    when_false_rules: &HashSet<String>,
    workdir: &Path,
    checkpoint: &Arc<Mutex<CheckpointState>>,
    wildcard_values: &HashMap<String, String>,
    checkpoint_path: &Path,
    run_log: &SharedRunLog,
    rerun: bool,
    verify_outputs: bool,
    trust_mtime: bool,
    force_rules: &mut HashSet<String>,
) -> Result<ReplayCompletionOutcome> {
    // Tombstone-aware skip (temporary rules): a tombstoned rule whose
    // outputs are deleted stays SKIPPED while no dependent needs them; when
    // a dependent will run, the cascade-up below removes it from completed
    // so it re-executes first. Mirrored by the dry-run preview. This
    // PRE-replay view is used only to decide whether a recorded re-entry may
    // replay; it is recomputed after the replay for the strict analysis and
    // the scheduler.
    let tombstone_keep: std::collections::HashSet<String> = {
        let ck = checkpoint.lock().await;
        crate::commands::run_preview::tombstone_keep_set(&ck, dag)
    };

    // ── Checkpoint re-entry replay (issue #78 P3) ────────────────────────
    // MUST run before the strict/seeding analyses below: replay rebuilds
    // config/dag/order, and a replayed instance that the checkpoint records
    // as completed would otherwise escape strict output verification and be
    // silently reused through the historical existence path (review HIGH-1).
    {
        let ck = checkpoint.lock().await;
        if !ck.reentries.is_empty() {
            let valid: std::collections::HashSet<String> = config
                .rules
                .iter()
                .filter(|rule| {
                    ck.is_completed(&rule.name)
                        && !rerun
                        && (tombstone_keep.contains(&rule.name)
                            || crate::commands::run_preview::rule_outputs_exist(
                                rule,
                                workdir,
                                wildcard_values,
                            ))
                })
                .map(|r| r.name.clone())
                .collect();
            replay_checkpoint_reentries(
                &mut ReplayPlan {
                    config,
                    dag,
                    order,
                    target,
                    when_false_rules,
                    workdir,
                    run_log: Some(run_log),
                },
                &ck.reentries,
                &valid,
                ReplayPlanOrdering::ExecutionOrder,
                "run",
                false,
            )?;
        }
    }

    // ── Runtime-discovered output_pattern replay (issue #227 item 5) ──────
    // Also before the strict/seeding analyses: the replayed consumer
    // instances are checkpoint-completed and must be verified like any
    // other completed rule (review HIGH-1).
    {
        let ck = checkpoint.lock().await;
        replay_output_pattern_domains(
            &mut ReplayPlan {
                config,
                dag,
                order,
                target,
                when_false_rules,
                workdir,
                run_log: Some(run_log),
            },
            &ck,
            rerun,
            ReplayPlanOrdering::ExecutionOrder,
            force_rules,
        )?;
    }

    // Recompute the tombstone-aware skip set on the REPLAYED plan: replay can
    // add rule instances and dependencies, so the pre-replay set may be stale
    // for the strict analysis and the scheduler (review HIGH-1/LOW-1).
    let tombstone_keep: std::collections::HashSet<String> = {
        let ck = checkpoint.lock().await;
        crate::commands::run_preview::tombstone_keep_set(&ck, dag)
    };

    // ── Strict output verification (issue #1426) ─────────────────────────
    // A checkpoint-completed rule whose recorded output manifest does not
    // verify re-executes — and so must its completed downstream, or a
    // dependent pre-skipped on its own intact output would silently keep
    // results derived from the damaged artifact (review MEDIUM-3). Seed the
    // same downstream invalidation `--from-rule` and input changes use, and
    // force the closure past the executor's freshness gate. Runs AFTER the
    // re-entry/output_pattern replay (final plan) and BEFORE the tombstone
    // cascade-up below, so a rule that will run because of this invalidation
    // is visible to cascade-up and its deleted-by-design upstream producers
    // regenerate instead of being pre-skipped (review HIGH-2).
    let mut strict_invalidated: HashSet<String> = HashSet::new();
    if verify_outputs && !trust_mtime && !rerun {
        let failed = manifest_failure_seeds(
            checkpoint,
            config,
            order,
            workdir,
            wildcard_values,
            &tombstone_keep,
        )
        .await;
        if !failed.is_empty() {
            let seeds: HashSet<String> = failed.iter().cloned().collect();
            let closure = {
                let mut ck = checkpoint.lock().await;
                let closure =
                    crate::commands::run_preview::invalidate_with_downstream(&mut ck, dag, &seeds);
                // Persist before scheduling (same discipline as the
                // --from-rule and input-change invalidations): a crash
                // before the first rule settles must not resurrect the
                // stale completion records.
                if let Err(e) = ck.save_to_file(checkpoint_path) {
                    tracing::warn!(error = %e, "failed to persist strict output invalidation");
                }
                closure
            };
            force_rules.extend(closure.iter().cloned());
            strict_invalidated = closure.iter().cloned().collect();
            diagnostic_narrate(
                format_args!(
                    "  {} strict output verification invalidated {} (including completed downstream): {} — they will re-execute",
                    "↻".yellow(),
                    oxo_flow_core::plural(closure.len(), "rule", "rules"),
                    closure.join(", ")
                ),
                Some(run_log),
            );
        }
    }

    // Lazy regeneration (temporary rules): any rule that will execute may
    // consume the tombstoned outputs of completed producers — cascade up so
    // those producers re-execute first. Mirrored by the dry-run preview.
    // Runs AFTER strict invalidation so rules forced by it count as will-run
    // seeds (review HIGH-2).
    if !rerun {
        let will_run_seeds: std::collections::HashSet<String> = {
            let ck = checkpoint.lock().await;
            order
                .iter()
                .filter(|name| {
                    crate::commands::run_preview::will_run_seed(
                        name,
                        &ck.completed_rules,
                        &tombstone_keep,
                        config,
                        wildcard_values,
                        workdir,
                        Some(workdir),
                    )
                })
                .cloned()
                .collect()
        };
        let upstream = {
            let mut ck = checkpoint.lock().await;
            crate::commands::run_preview::cascade_up_tombstoned(&mut ck, dag, &will_run_seeds)
        };
        if !upstream.is_empty() {
            force_rules.extend(upstream.iter().cloned());
            diagnostic_narrate(
                format_args!(
                    "  {} temporary outputs needed again — re-running {}: {}",
                    "↻".yellow(),
                    oxo_flow_core::plural(upstream.len(), "producer rule", "producer rules"),
                    upstream.join(", ")
                ),
                Some(run_log),
            );
        }
    }

    Ok(ReplayCompletionOutcome {
        tombstone_keep,
        strict_invalidated,
    })
}

/// One completed rule queued for strict output verification: its expanded
/// rule, the merged fan-out/config scope, and the recorded manifest (if any).
struct ManifestCandidate {
    name: String,
    rule: Rule,
    scope: HashMap<String, String>,
    manifest: Option<oxo_flow_core::executor::checkpoint::OutputManifest>,
}

/// A completed rule whose recorded output manifest failed strict verification
/// (issue #1426/#1646), with the concrete failure evidence.
pub(crate) struct ManifestVerificationFailure {
    pub rule: String,
    pub failure: oxo_flow_core::executor::checkpoint::ManifestFailure,
}

/// Candidate completed rules for strict output verification. Exemptions:
/// tombstoned rules (outputs deleted by design), when-false rules (the gate
/// is re-judged and dominates), and rules not in this run's execution set.
fn manifest_candidates(
    ck: &CheckpointState,
    config: &WorkflowConfig,
    order: &[String],
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    tombstone_keep: &HashSet<String>,
) -> Vec<ManifestCandidate> {
    order
        .iter()
        .filter_map(|name| {
            if !ck.completed_rules.contains(name) || tombstone_keep.contains(name) {
                return None;
            }
            let rule = config.get_rule(name)?.clone();
            if crate::commands::run_preview::when_condition_false(
                &rule,
                config,
                wildcard_values,
                Some(workdir),
            ) {
                return None;
            }
            let mut scope = wildcard_values.clone();
            for (key, value) in config.instance_bindings(name) {
                scope.insert(key, value);
            }
            Some(ManifestCandidate {
                name: name.clone(),
                rule,
                scope,
                manifest: ck.output_manifests.get(name).cloned(),
            })
        })
        .collect()
}

/// Verify each candidate's recorded output manifest on the blocking pool and
/// return every failure with its evidence (no logging, no mutation — shared
/// by `run`'s invalidation gate and dry-run's read-only preview).
async fn verify_manifest_candidates(
    candidates: Vec<ManifestCandidate>,
    workdir: &Path,
) -> Vec<ManifestVerificationFailure> {
    let mut failed = Vec::new();
    for candidate in candidates {
        if let Err(failure) = oxo_flow_core::executor::checkpoint::verify_output_manifest_async(
            candidate.rule,
            workdir.to_path_buf(),
            candidate.scope,
            candidate.manifest,
        )
        .await
        {
            failed.push(ManifestVerificationFailure {
                rule: candidate.name,
                failure,
            });
        }
    }
    failed
}

/// Read-only strict output verification over a checkpoint state (shared by
/// `run` and `dry-run --verify-outputs`; never mutates checkpoint or disk).
pub(crate) async fn verify_completed_output_manifests(
    ck: &CheckpointState,
    config: &WorkflowConfig,
    order: &[String],
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    tombstone_keep: &HashSet<String>,
) -> Vec<ManifestVerificationFailure> {
    let candidates =
        manifest_candidates(ck, config, order, workdir, wildcard_values, tombstone_keep);
    verify_manifest_candidates(candidates, workdir).await
}

/// Checkpoint-completed rules whose recorded output manifest does not verify
/// (issue #1426).
///
/// Only rules that are actually part of this run are considered; tombstoned
/// rules (outputs deleted by design) and when-false rules (the gate is
/// re-judged and dominates) are exempt. Verification hashes outputs on the
/// blocking pool — one pass, before scheduling, so the downstream cascading
/// below can use the result.
async fn manifest_failure_seeds(
    checkpoint: &Arc<Mutex<CheckpointState>>,
    config: &WorkflowConfig,
    order: &[String],
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    tombstone_keep: &HashSet<String>,
) -> Vec<String> {
    let candidates: Vec<ManifestCandidate> = {
        let ck = checkpoint.lock().await;
        manifest_candidates(&ck, config, order, workdir, wildcard_values, tombstone_keep)
    };
    let failures = verify_manifest_candidates(candidates, workdir).await;
    for failure in &failures {
        tracing::warn!(
            rule = %failure.rule,
            path = failure.failure.path().unwrap_or("<rule>"),
            reason = %failure.failure.describe(),
            "strict output verification failed — re-executing the rule and its completed downstream"
        );
    }
    failures.into_iter().map(|failure| failure.rule).collect()
}

/// The progress bar plus the resolved timeout the execution paths consume.
pub(crate) struct RunProgress {
    pub progress: indicatif::ProgressBar,
    pub is_tty: bool,
    pub timeout_secs: u64,
}

/// Arm the progress bar (hidden off-TTY) and parse `--timeout`.
pub(crate) fn arm_progress_and_timeout(order_len: usize, timeout: &str) -> Result<RunProgress> {
    // indicatif's stderr draw target auto-hides when stderr is not a terminal,
    // which makes every per-rule progress message silently disappear under pipes,
    // redirects, nohup, CI, or schedulers. When that happens, fall back to plain
    // eprintln lines so the run is never silent.
    let is_tty = std::io::IsTerminal::is_terminal(&std::io::stderr());
    // Background runs redirect stderr onto the run log (issue #194 A3):
    // the bar's redraw sequences would land in the file as ANSI garbage.
    let stderr_redirected = std::env::var_os("OXO_FLOW_STDERR_ALREADY_REDIRECTED").is_some();

    let progress = indicatif::ProgressBar::new(order_len as u64);
    progress.set_style(
        indicatif::ProgressStyle::default_bar()
            .template(
                "{spinner:.green} [{elapsed_precise}] [{bar:40.cyan/blue}] {pos}/{len} ETA:{eta} ({msg})",
            )?
            .progress_chars("#>-"),
    );
    if !is_tty || stderr_redirected {
        // Draw into the void instead of stderr: no bar output, but every
        // set_message/set_position call stays valid (message lines are
        // printed separately via progress_narrate when !is_tty).
        progress.set_draw_target(indicatif::ProgressDrawTarget::hidden());
    }

    let timeout_secs: u64 = if timeout == "0" {
        0
    } else if let Ok(n) = timeout.parse::<u64>() {
        n
    } else {
        // A typo'd --timeout must fail fast: silently disabling the timeout
        // turns "kill the job after 30m" into "let it run forever", which is
        // the opposite of what the flag promises (audit finding).
        parse_duration_secs(timeout).ok_or_else(|| {
            anyhow::anyhow!(
                "invalid --timeout value '{timeout}'.\n  \
                 Expected seconds (e.g. 3600) or a duration like 1h / 30m / 2d."
            )
        })?
    };

    Ok(RunProgress {
        progress,
        is_tty,
        timeout_secs,
    })
}
