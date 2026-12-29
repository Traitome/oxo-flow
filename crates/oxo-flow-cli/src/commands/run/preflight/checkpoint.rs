//! Checkpoint loading and reconciliation: stale-aside retention, the shared
//! checkpoint load phase, orphaned-completion reporting, invalidation
//! persistence, snapshot/identity recording, and config-change impact
//! (issue #1490 C1).
//!
//! Pure relocation from `run_command_inner`: each block keeps its original
//! order, messages, and failure semantics.

use super::super::*;

/// Load the run checkpoint (failing loudly on corruption), reconcile stale
/// `running` entries into durable interrupted markers, and report orphaned
/// sample_pattern completions.
pub(crate) async fn load_run_checkpoint(
    checkpoint_path: &Path,
    workflow_abs: &Path,
    dag: &WorkflowDag,
    order: &[String],
    sample_discovery: Option<&SamplePatternDiscovery>,
    workdir: &Path,
    run_log: &SharedRunLog,
) -> Result<Arc<Mutex<CheckpointState>>> {
    // ── Load checkpoint + config-change impact analysis (issue #62) ─────
    // Detection must happen AFTER overrides/profile merges and wildcard
    // expansion (config.config is final) and BEFORE ExecutorConfig
    // construction (the invalidation set must reach the executor's
    // freshness gate, which would otherwise silently skip re-submitted
    // rules with stale outputs).
    // An explicit checkpoint path (resume) wins over the workdir-derived
    // default (#538); load AND save both use the `checkpoint_path` computed
    // at arm time above.
    // Retention for failed-output aside files (issue #194 C2): stale
    // `.oxo-failed` evidence ages out at run start instead of accumulating
    // forever. Best-effort — cleanup must never block the run.
    // The walk stats/unlinks with std::fs; off-thread like the #527
    // sibling write paths so a large or cold workdir cannot stall the
    // tokio worker at every run start (M-1).
    let stale_asides = {
        let workdir = workdir.to_path_buf();
        tokio::task::spawn_blocking(move || {
            oxo_flow_core::executor::output_invalidation::cleanup_stale_failed_asides(
                &workdir,
                oxo_flow_core::executor::output_invalidation::OXOX_FAILED_RETENTION_DAYS,
            )
        })
        .await
        .unwrap_or(0)
    };
    if stale_asides > 0 {
        tracing::info!(
            count = stale_asides,
            "removed stale .oxo-failed aside files (retention)"
        );
    }

    // Issue #432(a): a corrupt checkpoint must never degrade silently into
    // an empty state — that silently re-executes every completed rule, which
    // costs hours on real data. Fail loudly BEFORE any work is scheduled so
    // the user can back up / repair the file rather than lose the credit.
    // The shared load phase (findings.rs): corruption refuses to start
    // (issue #432(a)), adoption notes reach the run log, stale `running`
    // entries from a dead previous run are cleared and persisted (issue
    // #685) so the reuse block and resume accounting stay honest, loudly.
    let (loaded_checkpoint, stale_running) = load_checkpoint_for_command(
        checkpoint_path,
        workflow_abs,
        CheckpointLoadMode::Execute,
        Some(run_log),
    )?;
    // Only narrate stale marks for rules in this invocation's execution
    // order: markers for rules removed from the workflow, pruned by `when`,
    // or outside a `--target` subset will not re-run right now (removed /
    // when-pruned markers are cleared during reconciliation).
    let known_stale: Vec<String> = stale_running
        .iter()
        .filter(|rule| order.iter().any(|name| name == *rule))
        .cloned()
        .collect();
    if !known_stale.is_empty() {
        diagnostic_narrate(
            format_args!(
                "  {} checkpoint lists {} as running from a previous run \
                 ({}): they died with it and will re-run.",
                "!".yellow(),
                oxo_flow_core::plural(known_stale.len(), "rule", "rules"),
                known_stale.join(", ")
            ),
            Some(run_log),
        );
    }
    let checkpoint: Arc<Mutex<CheckpointState>> = Arc::new(Mutex::new(loaded_checkpoint));

    // ── Orphaned sample_pattern completions (issue #1486 A2) ────────────
    // A sample file deleted since the last run drops its instance from the
    // plan, but the checkpoint keeps claiming it completed and its output
    // stays on disk. Report (never delete) every such completion, comparing
    // the persisted discovery domain with the current scan. The membership
    // test uses the FULL DAG — instances merely outside a `--target`
    // subset are preserved work, not orphans.
    if let Some(in_current_plan) = full_plan_membership(dag) {
        let ck = checkpoint.lock().await;
        let orphaned = find_orphaned_completions(&ck, sample_discovery, in_current_plan);
        // Drop the checkpoint guard before narrating: the report reads only
        // the values copied out above.
        drop(ck);
        narrate_orphaned_completions(&orphaned, Some(run_log));
    }

    Ok(checkpoint)
}

/// The checkpoint-derived values later phases read.
pub(crate) struct CheckpointReconciliation {
    pub sensitive_keys: HashSet<String>,
    pub run_workdir: PathBuf,
    /// Interrupted rules plus their transitive downstream closure (issue
    /// #1630): every name here must bypass the executor freshness gate even
    /// when its outputs look fresh.
    pub interrupted_invalidated: Vec<String>,
}

/// Invalidate the `--from-rule` closure, interrupted-rule downstream
/// closure, draw the invocation boundary, warn on snapshot drift, and record
/// the run's identities in the checkpoint.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn reconcile_checkpoint(
    checkpoint: &Arc<Mutex<CheckpointState>>,
    checkpoint_path: &Path,
    from_closure: &[String],
    dag: &WorkflowDag,
    samples_filter: &[String],
    config: &WorkflowConfig,
    workflow_abs: &Path,
    workflow_git_sha: &Option<String>,
    workflow_content_hash: &Option<String>,
    workflow_git_dirty: Option<bool>,
    sample_discovery: Option<&SamplePatternDiscovery>,
    verified_lock: Option<&VerifiedLock>,
    workdir: Option<&Path>,
    workdir_default: &Path,
    run_log: &SharedRunLog,
) -> Result<CheckpointReconciliation> {
    // ── Issue #1017: downstream-closure invalidation for --from-rule ─────
    // When the user asks to re-run from a specific rule (`--from-rule X`),
    // every transitive dependent of X must re-execute with X's new outputs —
    // not silently pass the freshness gate with artifacts built from the
    // old X. Compute the closure in the DAG, invalidate those checkpoint
    // entries, and persist the invalidated state before any scheduling
    // decision is made. Runs BEFORE the freshness gate so checksum-verified
    // outputs (E6 machinery) also re-derive. The closure is the one resolved
    // before planning above and INCLUDES X itself: X must re-run (that is
    // the point of --from-rule), and invalidating it also keeps the
    // scheduler's completed-rule pre-skip from marking X done before it is
    // submitted.
    if !from_closure.is_empty() {
        let mut ck = checkpoint.lock().await;
        ck.invalidate_closure(from_closure);
        drop(ck);
        // Persist the invalidation so a concurrent reader or a crash
        // before the first save still sees the closure as un-done.
        checkpoint.lock().await.save_to_file(checkpoint_path)?;
        diagnostic_narrate(
            format_args!(
                "  {} --from-rule: invalidated checkpoint for {} rule(s) at and \
                 downstream of '{}' — they will re-execute.",
                "Info:".bold().cyan(),
                from_closure.len(),
                from_closure[0],
            ),
            Some(run_log),
        );
    }

    // ── Issue #1630: prune removed rules, invalidate interrupted downstream ─
    // A rule whose previous invocation died while it was in flight (the
    // persisted spawn-time `running` set converted to a durable interrupted
    // marker at load, or a non-terminal `rule_runs` record) may have left
    // partial outputs. It must re-execute — never be skipped as up-to-date —
    // and every completed downstream built from that stale output must
    // re-execute with it. Markers for rules no longer present in the current
    // expanded workflow are pruned first so they cannot linger forever as
    // phantom running/interrupted state (issue #1630 review) — EXCEPT under
    // an active `--samples` selection (`first:N` / names / `ready` / sheet),
    // which mutates `config.rules` to the pilot subset only: markers for the
    // unselected but still-configured instances must survive so a later full
    // run re-executes their partial outputs instead of trusting them as
    // up-to-date (issue #1630 re-review, pilot semantics).
    // `force_rules` carries this closure past the executor freshness gate;
    // removing the completion records keeps the scheduler pre-skip and the
    // downstream cascade honest. The execution-pass save below persists it.
    // Rules whose `when` gate is false (and the dependents the source-aware
    // plan actually prunes) are terminal skips in this configuration: their
    // stale interrupted markers must not outlive the skip (issue #1630
    // review — static when-false rules never reach the executor's skip path).
    // A dependent whose hard input file still exists is NOT pruned and stays
    // an interrupted seed, invalidating its completed downstream.
    // Same absolutized run workdir used for `when` replay and persisted on the
    // checkpoint (computed here because the source-aware when-pruning check
    // below must resolve relative inputs exactly like the run plan).
    let run_workdir = absolutize(workdir.unwrap_or(workdir_default))?;
    let (when_false_direct, when_skipped) = {
        let wildcard_values = crate::commands::run::config_placeholder_values(&config.config);
        crate::commands::run_preview::when_skipped_rules(
            config,
            dag,
            &wildcard_values,
            &run_workdir,
            Some(&run_workdir),
        )
    };
    let interrupted_invalidated = {
        let mut ck = checkpoint.lock().await;
        let known_rules: HashSet<String> = config.rules.iter().map(|r| r.name.clone()).collect();
        let stale_names = ck.transient_unsettled_rule_names();
        let removed: Vec<String> = if samples_filter.is_empty() {
            stale_names
                .iter()
                .filter(|name| !known_rules.contains(*name))
                .cloned()
                .collect()
        } else {
            // `--samples` dropped unselected instances from `config.rules`;
            // they are not removed from the workflow and must keep their
            // interrupted markers for the next full run.
            Vec::new()
        };
        let skipped_by_gate: Vec<String> = stale_names
            .iter()
            .filter(|name| known_rules.contains(*name) && when_skipped.contains(*name))
            .cloned()
            .collect();
        for name in &removed {
            ck.resolve_unsettled_skip(name, "rule removed from the current workflow");
        }
        for name in &skipped_by_gate {
            let reason = if when_false_direct.contains(name) {
                oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE
            } else {
                "pruned by an upstream when-false rule"
            };
            ck.resolve_unsettled_skip(name, reason);
        }
        let interrupted: std::collections::BTreeSet<String> = ck
            .interrupted_rule_names()
            .into_iter()
            .filter(|name| known_rules.contains(name) && !when_skipped.contains(name))
            .collect();
        if removed.is_empty() && skipped_by_gate.is_empty() && interrupted.is_empty() {
            drop(ck);
            Vec::new()
        } else {
            let completed_before = ck.completed_rules.clone();
            let seeds: HashSet<String> = interrupted.iter().cloned().collect();
            let invalidated = if seeds.is_empty() {
                Vec::new()
            } else {
                crate::commands::run_preview::invalidate_with_downstream(&mut ck, dag, &seeds)
            };
            let completed_removed: Vec<String> = invalidated
                .iter()
                .filter(|name| completed_before.contains(*name))
                .cloned()
                .collect();
            drop(ck);
            if !removed.is_empty() {
                diagnostic_narrate(
                    format_args!(
                        "  {} dropped {} for rule(s) no longer in the workflow: {}",
                        "Note:".yellow(),
                        oxo_flow_core::plural(
                            removed.len(),
                            "stale interrupted marker",
                            "stale interrupted markers"
                        ),
                        removed.join(", ")
                    ),
                    Some(run_log),
                );
            }
            if !skipped_by_gate.is_empty() {
                diagnostic_narrate(
                    format_args!(
                        "  {} cleared {} for skipped rule(s): {}",
                        "Note:".yellow(),
                        oxo_flow_core::plural(
                            skipped_by_gate.len(),
                            "stale interrupted marker",
                            "stale interrupted markers"
                        ),
                        skipped_by_gate.join(", ")
                    ),
                    Some(run_log),
                );
            }
            if !completed_removed.is_empty() {
                diagnostic_narrate(
                    format_args!(
                        "  {} interrupted {} invalidated {}: {} — they will re-execute",
                        "↻".yellow(),
                        oxo_flow_core::plural(interrupted.len(), "rule", "rules"),
                        oxo_flow_core::plural(
                            completed_removed.len(),
                            "completed rule record",
                            "completed rule records"
                        ),
                        completed_removed.join(", ")
                    ),
                    Some(run_log),
                );
            }
            invalidated
        }
    };

    // Issue #1371 review N1: a checkpoint is shared across invocations.
    // Mark preserved work as NOT executed in this invocation so a subset
    // (`--target` / `--from-rule`) run or an all-up-to-date re-run never
    // presents an earlier run's benchmark/timestamps as this one's in the
    // resource ledger. Rules this invocation really executes clear their
    // marker in `record_run`; skipped rules keep/rewrite it. Persisted
    // before scheduling so even an early abort cannot lose the boundary.
    {
        let mut ck = checkpoint.lock().await;
        ck.begin_execution_pass();
        ck.save_to_file(checkpoint_path)?;
    }

    // Sensitive keys are needed by the snapshot-drift warning below and by
    // config-change detection.
    let sensitive_keys = sensitive_keys_of(config);

    // ── Snapshot drift warning (issue #243) ──────────────────────────────
    // The rationale and the masking rule live on the shared finding
    // (findings::config_snapshot_drift).
    {
        let ck = checkpoint.lock().await;
        config_snapshot_drift(&ck, config, &sensitive_keys);
    }

    // Store workflow path and working directory in the checkpoint so
    // `resume` re-runs from the same place (issue #68). Both are made
    // absolute — a raw relative path would only resolve from the original
    // invocation directory.
    {
        let mut ck = checkpoint.lock().await;
        ck.set_workflow_path(workflow_abs);
        // Record the workflow repository's HEAD SHA for provenance
        // (issue #115 pillar 1) — best-effort, never fails the run.
        if let Some(sha) = workflow_git_sha {
            ck.set_workflow_git_sha(sha.clone());
        }
        if let Some(hash) = workflow_content_hash {
            ck.set_workflow_content_hash(hash.clone());
        }
        if let Some(dirty) = workflow_git_dirty {
            ck.set_workflow_git_dirty(dirty);
        }
        // Record the canonical metadata-contract digest (issue #1368): which
        // typed metadata table this run actually consumed. `None` for a
        // workflow with no metadata table and no schema.
        ck.set_metadata_digest(config.metadata_digest.clone());
        // Record resolved include provenance (issue #899): per repo-include,
        // the repo@ref and the checkout's HEAD SHA at parse time. Empty for
        // workflows without repo includes — a no-op in that case.
        ck.set_include_resolutions(&config.include_provenance);
        // Persist the sample_pattern discovery domain (issue #1486 A2) so a
        // later run/dry-run/status can name completions whose sample file
        // vanished from disk instead of silently planning without them.
        // Union semantics: a vanished sample stays recorded so the report
        // survives this run; restoring the file clears it naturally.
        if let Some(discovery) = sample_discovery {
            ck.record_sample_pattern_domain(&discovery.pattern, discovery.combos());
        }
        ck.set_workdir(&run_workdir);
        // Record the per-rule environment-lock identity (issue #1274, design
        // bet 4): the resolved container digest / env lock hash / explicit
        // sentinel for each rule's environment. Persisted in the checkpoint so
        // a cross-arch re-run can prove or deny environment-lock equality
        // rather than assume it. Best-effort — never fails the run. A locked
        // run reuses the identity already computed by the gate (issue #1399
        // review M8), so the bounded offline docker probe is not repeated.
        ck.set_env_lock_identity(match verified_lock {
            Some(verified) => verified.env_identity.clone(),
            None => {
                let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(config)?;
                oxo_flow_core::env_lock::compute_env_lock_identity_resolved(
                    config,
                    Some(workflow_abs),
                    operator_prefer.as_deref(),
                )
            }
        });
        // Record the verified workflow-lock digest (issue #1399). `None`
        // when no lock is in effect — the field stays absent from the
        // serialized checkpoint, so legacy bytes are unchanged. Only a state
        // that verified end-to-end reaches here (post-repair re-validation
        // clears it or fails the run).
        ck.set_lock_digest(verified_lock.map(|verified| verified.digest.clone()));
    }
    // Same absolutized run workdir, reused by the config-change replay below
    // (issue #282): runtime file functions in `when` resolve their relative
    // paths against it so threshold changes get real verdicts.

    Ok(CheckpointReconciliation {
        sensitive_keys,
        run_workdir,
        interrupted_invalidated,
    })
}

/// Detect config changes (with `when` replay), persist the invalidation,
/// print the summary, and record the override-aware resolved workflow hash.
/// Returns the rules the analysis forces to re-execute, and the subset that
/// changed itself rather than being downstream of a change (including rules
/// exempted for a `--samples` selection, whose definition did change).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn detect_config_changes(
    checkpoint: &Arc<Mutex<CheckpointState>>,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    sensitive_keys: &HashSet<String>,
    workflow_dir: &Path,
    run_workdir: &Path,
    from_closure: &[String],
    verified_lock: Option<&VerifiedLock>,
    workflow_content_hash: &Option<String>,
    checkpoint_path: &Path,
    rerun: bool,
    run_log: &SharedRunLog,
) -> (HashSet<String>, HashSet<String>) {
    // Changed config keys → only rules referencing them (plus DAG downstream)
    // are invalidated; edited rule definitions are caught by fingerprints.
    // Engine-injected keys (samples_list, samples_<group>) are excluded:
    // their --samples churn must not invalidate everything.
    let old_snapshot = {
        let ck = checkpoint.lock().await;
        ck.config_snapshot.clone()
    };
    let (change_report, force_rules, completed_in_run) = {
        let mut ck = checkpoint.lock().await;
        let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer_lenient(config);
        let report = oxo_flow_core::config_impact::detect_config_changes_with_replay_and_prefer(
            &mut ck,
            &config.rules,
            dag,
            &config.config,
            sensitive_keys,
            &config.workflow.interpreter_map,
            config.defaults.shell_prelude.as_deref(),
            Some(workflow_dir),
            Some(run_workdir),
            Some(config),
            operator_prefer.as_deref(),
        );
        let mut force_rules: std::collections::HashSet<String> =
            report.invalidated.iter().cloned().collect();
        // Issue #1017: the --from-rule closure rides force_rules too — its
        // checkpoint entries were just cleared, but stale outputs still sit
        // on disk, so without this the executor's mtime freshness gate
        // would silently mark them "outputs up-to-date" instead of
        // rebuilding (the exact reuse class force_rules exists for).
        force_rules.extend(from_closure.iter().cloned());
        let completed_in_run = order
            .iter()
            .filter(|name| ck.completed_rules.contains(*name))
            .count();
        // Eager save: the invalidation is correct regardless of whether this
        // run proceeds (budget bail, crash, a `when` condition flipping to
        // false). Persisting now makes change detection idempotent across
        // aborted runs and stabilizes the `when`-false state on disk.
        if let Err(e) = ck.save_to_file(checkpoint_path) {
            tracing::warn!(error = %e, "failed to save checkpoint after config-change detection");
        }
        (report, force_rules, completed_in_run)
    };
    print_config_change_summary(
        &change_report,
        &old_snapshot,
        config,
        sensitive_keys,
        order,
        completed_in_run,
        rerun,
        Some(run_log),
    );

    // ── Override-aware workflow fingerprint (issue #1350) ──────────────
    // `workflow_content_hash` digests the workflow's RAW bytes, so two runs
    // of the same file with different `--arg KEY=VALUE` overrides would
    // record an identical identity (the "expand before deriving" gap).
    // The resolved hash combines the raw digest with the engine's canonical
    // config snapshot — the same order-independent map
    // `detect_config_changes_with_replay` just rebuilt above from the
    // post-override, post-profile, post-expansion config. It MUST run after
    // that rebuild, and derives from the persisted snapshot itself — never
    // a second expansion. Best-effort: recorded when the raw digest is
    // available, with an eager save so even a fully-completed rerun (no
    // later checkpoint writes) persists the fingerprint.
    if let Some(raw_hash) = workflow_content_hash {
        let mut ck = checkpoint.lock().await;
        let resolved =
            oxo_flow_core::executor::checkpoint::compute_workflow_resolved_hash_with_lock(
                raw_hash,
                &ck.config_snapshot,
                config.metadata_digest.as_deref(),
                verified_lock.map(|verified| verified.digest.as_str()),
            );
        ck.set_workflow_resolved_hash(resolved);
        if let Err(e) = ck.save_to_file(checkpoint_path) {
            tracing::warn!(
                error = %e,
                "failed to save checkpoint after recording the resolved workflow hash"
            );
        }
    }

    // Issue #142 M1: rules whose fingerprint differed only in the
    // sample-derived input list are NOT invalidated — toggling --samples
    // must not re-run (and overwrite) cohort-level gather outputs. The
    // input-manifest check re-verifies set + content below, so a genuine
    // input edit still invalidates there.
    if !change_report.sample_selection_exempt.is_empty() {
        diagnostic_narrate(
            format_args!(
                "  {} skipped {} whose definition only changed with the --samples selection: {} — outputs still cover the previous run's full sample set; use --rerun to regenerate with the new selection",
                "⚠".yellow(),
                oxo_flow_core::plural(change_report.sample_selection_exempt.len(), "rule", "rules"),
                change_report.sample_selection_exempt.join(", ")
            ),
            Some(run_log),
        );
    }

    let directly_affected = change_report
        .directly_affected
        .iter()
        .chain(&change_report.sample_selection_exempt)
        .cloned()
        .collect();
    (force_rules, directly_affected)
}
