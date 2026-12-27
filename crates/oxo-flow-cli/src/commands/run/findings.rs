//! Pre-run findings printers: sensitive-value masking, checkpoint adoption, config-change summary, source-placeholder/module hints, undefined-config and missing-source findings (#948 P2-5).

use super::*;

/// Values of `[config_meta.*] sensitive = true` keys, for runner-side
/// output masking (issue #99 B1). Shared by the local run, the verbose
/// plan print, and the cluster path.
pub(crate) fn sensitive_values_of(config: &WorkflowConfig) -> Vec<String> {
    config
        .config_meta
        .iter()
        .filter(|(_, def)| def.sensitive)
        .filter_map(|(key, _)| config.config.get(key))
        .map(oxo_flow_core::config_impact::config_value_string)
        .collect()
}

/// The NAMES of the sensitive config keys — the snapshot-drift warning and
/// config-change detection compare keys, not values (issue #99 B1).
/// Delegates to the core accessor so the workflow lock's config snapshot
/// (issue #1399) digests exactly the same keys.
pub(crate) fn sensitive_keys_of(config: &WorkflowConfig) -> std::collections::HashSet<String> {
    config.sensitive_config_keys()
}

/// Adopt a loaded checkpoint for the workflow about to run (audit B8).
///
/// A checkpoint lives at `<workdir>/.oxo-flow/checkpoint.json`, so two
/// workflows pointed at the same directory read each other's records and
/// would reuse one another's artifacts: the freshness gate only compares
/// paths, mtimes, and content hashes, never workflow identity. A checkpoint
/// recorded under a different workflow path therefore has its reuse records
/// dropped (every rule re-executes), and one that predates workflow tracking
/// keeps the historical behavior with a note.
pub(crate) fn adopt_checkpoint_for_workflow(
    ck: &mut CheckpointState,
    workflow: &Path,
    run_log: Option<&SharedRunLog>,
) {
    match ck.foreign_workflow(workflow) {
        Some(true) => {
            diagnostic_narrate(
                format_args!(
                    "  {} checkpoint belongs to a different workflow — ignoring its \
                     completed/failed records so nothing is reused (every rule re-executes)",
                    "Note:".yellow()
                ),
                run_log,
            );
            ck.invalidate_reuse_records();
        }
        Some(false) => {}
        None => {
            tracing::debug!(
                "checkpoint predates workflow-identity tracking; reuse checks stay \
                 path/mtime/fingerprint based"
            );
        }
    }
}

/// How the loading command consumes a possibly-broken checkpoint.
#[derive(Debug, Clone, Copy)]
pub(crate) enum CheckpointLoadMode {
    /// `run`: a corrupt file refuses to start (issue #432(a) — silent
    /// degradation would re-execute every completed rule, which costs
    /// hours on real data), and cleanup side effects are persisted.
    Execute,
    /// Read-only previews: never persist; a corrupt file degrades to an
    /// empty state with a warning that names the corruption — dry-run
    /// stays usable as the recovery tool, but the old catch-all "no
    /// checkpoint" message must not mislabel a corrupt file as absent.
    ReadOnlyPreview,
}

/// The fail-safe format gate (issue #1309), shared by every command that
/// loads a checkpoint: a checkpoint written by a NEWER oxo-flow build may
/// have changed the meaning of the fields this engine still parses, so its
/// completed-rule set cannot be trusted to match this engine's plan.
///
/// Under [`CheckpointLoadMode::Execute`] this returns `Err` — the caller
/// refuses to start rather than silently skipping rules recorded by a format
/// it cannot verify. Under [`CheckpointLoadMode::ReadOnlyPreview`] it prints
/// the degrade warning and hands back a fresh default state, so the preview
/// plans as if every rule had never completed and stays usable.
pub(crate) fn gate_checkpoint_format(
    ck: CheckpointState,
    checkpoint_path: &Path,
    mode: CheckpointLoadMode,
) -> anyhow::Result<CheckpointState> {
    if ck.compat() != CheckpointCompat::Newer {
        return Ok(ck);
    }
    match mode {
        CheckpointLoadMode::Execute => Err(anyhow::anyhow!(
            "checkpoint at {} was written by a NEWER oxo-flow build \
             (format v{} > this engine v{}); refusing to start because \
             its completed-rule set cannot be trusted to match this \
             engine's plan. Re-run from scratch, or use a matching build.",
            checkpoint_path.display(),
            ck.checkpoint_format_version,
            CHECKPOINT_FORMAT_VERSION,
        )),
        CheckpointLoadMode::ReadOnlyPreview => {
            eprintln!(
                "{} checkpoint at {} was written by a NEWER oxo-flow build \
                 (format v{} > v{}) — planning as if every rule never \
                 completed; its recorded state cannot be trusted",
                "⚠".yellow(),
                checkpoint_path.display(),
                ck.checkpoint_format_version,
                CHECKPOINT_FORMAT_VERSION,
            );
            Ok(CheckpointState::default())
        }
    }
}

/// The checkpoint-load phase `run` and `dry-run` share: load from `path`,
/// adopt for `workflow` (audit B8), and reconcile stale `running` entries
/// (issue #685 — the previous run died between spawn and any terminal
/// state, so no task is executing those rules now). The stale marks are
/// moved into the durable `interrupted_rules` set (issue #1630) instead of
/// only being forgotten: `running` stays honest while preview/executor
/// freshness still sees that the rule was interrupted and must re-run (its
/// partial outputs must never be skipped as up-to-date). Returns the state
/// and the names cleared so the caller can narrate them. Under
/// [`CheckpointLoadMode::Execute`] the corruption check fails loudly and the
/// cleanup is persisted; under [`CheckpointLoadMode::ReadOnlyPreview`]
/// nothing is written. `run_log` receives the adoption notes only in
/// Execute mode.
pub(crate) fn load_checkpoint_for_command(
    checkpoint_path: &Path,
    workflow: &Path,
    mode: CheckpointLoadMode,
    run_log: Option<&SharedRunLog>,
) -> anyhow::Result<(CheckpointState, Vec<String>)> {
    load_checkpoint_for_command_with_display(
        checkpoint_path,
        checkpoint_path,
        workflow,
        mode,
        run_log,
    )
}

/// [`load_checkpoint_for_command`] with a separate display path for
/// user-facing narration (issue #1679): the effective normalized path is
/// used for existence/load/persistence, while the raw invocation spelling
/// is kept for messages.
pub(crate) fn load_checkpoint_for_command_with_display(
    checkpoint_path: &Path,
    display_path: &Path,
    workflow: &Path,
    mode: CheckpointLoadMode,
    run_log: Option<&SharedRunLog>,
) -> anyhow::Result<(CheckpointState, Vec<String>)> {
    let mut state = if checkpoint_path.exists() {
        match CheckpointState::load_from_file(checkpoint_path) {
            Ok(ck) => gate_checkpoint_format(ck, checkpoint_path, mode)?,
            Err(e) => match mode {
                CheckpointLoadMode::Execute => {
                    return Err(anyhow::anyhow!(
                        "checkpoint at {} is corrupt and cannot be loaded ({}); \
                         refusing to start — every completed rule would silently re-run. \
                         Fix or remove the file, then retry.",
                        display_path.display(),
                        e
                    ));
                }
                CheckpointLoadMode::ReadOnlyPreview => {
                    eprintln!(
                        "{} checkpoint at {} is corrupt and cannot be loaded ({}) — \
                         planning as if every rule never completed; fix or remove the \
                         file for an accurate plan",
                        "⚠".yellow(),
                        display_path.display(),
                        e
                    );
                    CheckpointState::default()
                }
            },
        }
    } else {
        if matches!(mode, CheckpointLoadMode::ReadOnlyPreview) {
            eprintln!(
                "{} no checkpoint at {} — treating every rule as never completed",
                "⚠".yellow(),
                display_path.display()
            );
        }
        CheckpointState::default()
    };
    match mode {
        CheckpointLoadMode::Execute => {
            adopt_checkpoint_for_workflow(&mut state, workflow, run_log);
        }
        CheckpointLoadMode::ReadOnlyPreview => {
            adopt_checkpoint_for_workflow(&mut state, workflow, None);
        }
    }
    let stale_running = state.take_stale_running_markers();
    if !stale_running.is_empty() && matches!(mode, CheckpointLoadMode::Execute) {
        // Persist the cleanup (and the durable interrupted markers it
        // recorded) so reuse, preview, and resume accounting stay honest
        // even if this invocation dies right after.
        if let Err(e) = state.save_to_file(checkpoint_path) {
            tracing::warn!("Failed to persist cleaned checkpoint: {e}");
        }
    }
    Ok((state, stale_running))
}

/// Snapshot drift warning (issue #243) — the checkpoint records the
/// EFFECTIVE config of the original run (workflow defaults + its CLI
/// overrides). This invocation re-parsed the workflow with THIS
/// invocation's overrides — `resume` passes none, so plan-time gates
/// (pair/instance `when`, `{meta.*}` baking) re-judge on defaults and the
/// instance set can drift from the original run before any invalidation
/// machinery sees it. Invalidation covers shell interpolation and gate
/// flips; it cannot resurrect instances expansion already dropped. Warn
/// loudly, naming every key that differs — the operator decides whether
/// to re-pass the overrides. Returns the drifted keys (engine-injected
/// keys excluded; empty when the checkpoint has no completed rules to
/// drift against, so a fresh run never warns).
pub(crate) fn config_snapshot_drift(
    ck: &CheckpointState,
    config: &WorkflowConfig,
    sensitive_keys: &HashSet<String>,
) -> Vec<String> {
    let drifted: Vec<String> = ck
        .config_snapshot
        .keys()
        .filter(|key| {
            !oxo_flow_core::config_impact::is_engine_injected_key(key)
                && match config.config.get(key.as_str()) {
                    Some(value) => {
                        let new = oxo_flow_core::config_impact::snapshot_value(
                            value,
                            sensitive_keys.contains(key.as_str()),
                        );
                        &new != ck
                            .config_snapshot
                            .get(*key)
                            .expect("key is yielded by config_snapshot.keys() itself")
                    }
                    None => true,
                }
        })
        .cloned()
        .collect();
    if drifted.is_empty() || ck.completed_rules.is_empty() {
        return Vec::new();
    }
    eprintln!(
        "{} effective config differs from the original run's snapshot — \
         plan-time gated instances (pair/sample `when`, `{{meta.*}}`) may \
         drift from the recorded run. Re-pass the original overrides to \
         resume the same instance set:",
        "Config drift:".bold().yellow()
    );
    for key in &drifted {
        match config.config.get(key.as_str()) {
            Some(value) => {
                let new = oxo_flow_core::config_impact::snapshot_value(
                    value,
                    sensitive_keys.contains(key.as_str()),
                );
                let old = ck
                    .config_snapshot
                    .get(key.as_str())
                    .expect("drifted keys are collected from config_snapshot.keys()");
                let (old, new) = mask_snapshot_pair(old, &new);
                eprintln!("  {key}: {old} → {new}");
            }
            None => eprintln!("  {key}: (removed from this invocation)"),
        }
    }
    drifted
}

/// Recorded vs current snapshot values are content hashes for keys whose
/// raw values never print (issue #99 B1 family): a `sha256:` on either
/// side means the pair is masked — printing the hash of a secret is
/// still a leak.
fn mask_snapshot_pair(old: &str, new: &str) -> (String, String) {
    if old.starts_with("sha256:") || new.starts_with("sha256:") {
        ("****".to_string(), "****".to_string())
    } else {
        (old.to_string(), new.to_string())
    }
}

/// What the input-manifest phase hands back to the run loop: the rules to
/// force on the next plan and the protected-tree drift evidence the
/// fail-gate after the phase reads.
pub(crate) struct InputManifestPhase {
    pub force_rules: Vec<String>,
    pub protected_drift_lines: Vec<String>,
    pub protected_drift: bool,
}

/// The input-manifest comparison phase (issue #72): a completed rule is
/// reused only when the file set its inputs resolved to at completion time
/// (paths + size + mtime) still matches. Globs and Dir inputs detect
/// added/removed files; plain files detect edits. A mismatch invalidates
/// the rule and its DAG downstream (the same cascade as config changes);
/// legacy checkpoints (no manifest recorded) adopt the current set as a
/// one-time baseline — the same policy as the config snapshot (issue #62).
/// Detection is shared with dry-run's read-only preview (issue #66); this
/// side MUTATES the checkpoint (cascades, baselines) and narrates every
/// category, then persists both detections' side effects in one save
/// (issue #72 + #935 P1). Protected-tree drift state (issue #935 P1) is
/// returned so the fail-gate in the caller can read it.
#[allow(clippy::too_many_arguments)] // phase plumbing: detection inputs + persistence + narration target
pub(crate) fn apply_input_manifest_phase(
    ck: &mut CheckpointState,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    checkpoint_path: &Path,
    run_log: Option<&SharedRunLog>,
) -> InputManifestPhase {
    let mut force_rules: Vec<String> = Vec::new();
    let (
        mismatched,
        missing_inputs,
        baselined,
        sample_selection_driven,
        input_diffs,
        symlink_notices,
    ) = crate::commands::run_preview::detect_input_manifest_invalidations(
        ck,
        config,
        dag,
        order,
        workdir,
        wildcard_values,
    );
    // Issue #142 M1: a rule whose only input-manifest change is the
    // engine-injected sample list is NOT invalidated — toggling --samples
    // must not overwrite cohort-level gather outputs with a subset table.
    // Emit the documented warning; the detection function already proved
    // (re-expansion + content-identity) the change is sample-selection-only.
    if !sample_selection_driven.is_empty() {
        let names: Vec<&str> = sample_selection_driven.iter().map(String::as_str).collect();
        diagnostic_narrate(
            format_args!(
                "  {} skipped {} whose inputs only changed with the --samples selection: {} — outputs still cover the previous run's full sample set; use --rerun to regenerate with the new selection",
                "⚠".yellow(),
                oxo_flow_core::plural(names.len(), "rule", "rules"),
                names.join(", ")
            ),
            run_log,
        );
    }
    // Cascade-up: missing inputs (tombstoned temporaries) re-run their
    // completed producers first — the same semantics the preview shows.
    // Empty upstream means NO completed producer exists for the missing
    // inputs (e.g. a deleted external source file with no producer rule
    // at all) — re-running "0 producers" silently and exiting 0 would
    // claim success from stale outputs, so surface each affected rule's
    // missing patterns loudly instead (never "re-running 0 producer(s)").
    if !missing_inputs.is_empty() {
        let upstream = crate::commands::run_preview::cascade_up(ck, dag, &missing_inputs);
        force_rules.extend(upstream.iter().cloned());
        if upstream.is_empty() {
            let lines = missing_source_lines(&missing_inputs, config, workdir, wildcard_values);
            diagnostic_narrate(
                format_args!(
                    "  {} {} missing and cannot be regenerated in this run — affected rule{}:\n{}",
                    "⚠".yellow(),
                    oxo_flow_core::plural(
                        missing_inputs.len(),
                        "required input",
                        "required inputs"
                    ),
                    if missing_inputs.len() == 1 { ":" } else { "s:" },
                    lines.join("\n")
                ),
                run_log,
            );
        } else {
            diagnostic_narrate(
                format_args!(
                    "  {} missing intermediate inputs — re-running {}: {}",
                    "↻".yellow(),
                    oxo_flow_core::plural(upstream.len(), "producer rule", "producer rules"),
                    upstream.join(", ")
                ),
                run_log,
            );
        }
    }
    if !mismatched.is_empty() {
        let invalidated =
            crate::commands::run_preview::invalidate_with_downstream(ck, dag, &mismatched);
        force_rules.extend(invalidated.iter().cloned());
        // Issue #432(a): say WHY completed credit was lost when the
        // likely cause is a prior failed run's side effects — the issue
        // reports users reading this as "restarts lose credit" when it
        // is deterministic invalidation (shared-dir side effects shift
        // glob/dir input sets, which cascades downstream).
        let prior_failures = !ck.failed_rules.is_empty();
        diagnostic_narrate(
            format_args!(
                "  {} input changes invalidated {}: {}{}",
                "↻".yellow(),
                oxo_flow_core::plural(invalidated.len(), "rule", "rules"),
                invalidated.join(", "),
                if prior_failures {
                    " — the previous run failed after some rules wrote into shared input dirs (logs/ QC dirs); their inputs changed on disk, so affected rules re-run. This is expected invalidation, not lost credit"
                } else {
                    ""
                }
            ),
            run_log,
        );
        // Issue #926 P0: say WHAT changed — one describe() line per
        // affected file, so a size collapse to 0 B shows `(TRUNCATED)`
        // and symlink churn shows `[symlink]` instead of a bare rule
        // name. The diff map only carries invalidated seeds (not their
        // cascaded dependents, whose inputs did not change on disk).
        let mut diff_names: Vec<&String> = mismatched.iter().collect();
        diff_names.sort();
        for name in diff_names {
            if let Some(lines) = input_diffs.get(name) {
                for line in lines {
                    diagnostic_narrate(format_args!("    {} {}", "·".yellow(), line), run_log);
                }
            }
        }
    }
    // Issue #926 P0 item 3: first-seen symlink notice — regardless of
    // invalidation (a same-content rewrite through a symlink leaves the
    // manifests matching, which is exactly the incident #926 documents),
    // every first-seen symlinked input is named once per run.
    if !symlink_notices.is_empty() {
        for line in &symlink_notices {
            diagnostic_narrate(format_args!("  {} {}", "ℹ".cyan(), line), run_log);
        }
    }
    if baselined > 0 {
        diagnostic_narrate(
            format_args!(
                "  Note: checkpoint predates input tracking: recorded baseline input manifests for {} completed; future input changes will invalidate them automatically",
                oxo_flow_core::plural(baselined, "rule", "rules")
            ),
            run_log,
        );
    }
    // ── Protected-tree drift (issue #935 P1) ─────────────────────────
    // Whole-tree baselines opt-in via [engine] protected_data_trees:
    // first observation adopts, later observations diff and report one
    // describe() line per drifted file. Run FAILS on drift unless
    // --allow-protected-drift — this is the fast, loud out-of-band
    // damage detector (a truncated vendor FASTQ surfaces here within
    // minutes, not one rule at a time).
    let (protected_drift_lines, protected_baselined, protected_warnings) =
        crate::commands::run_preview::detect_protected_tree_drift(ck, config, workdir);
    let protected_drift = !protected_drift_lines.is_empty();
    for line in &protected_warnings {
        diagnostic_narrate(format_args!("  {} {}", "⚠".yellow(), line), run_log);
    }
    if protected_baselined > 0 {
        diagnostic_narrate(
            format_args!(
                "  Note: {} — future changes will be flagged by plan/dry-run/run",
                oxo_flow_core::plural(
                    protected_baselined,
                    "baseline recorded for protected tree",
                    "baselines recorded for protected trees"
                )
            ),
            run_log,
        );
    }
    if protected_drift {
        diagnostic_narrate(
            format_args!(
                "  {} PROTECTED TREE DRIFT detected in {} file(s):",
                "✗".red().bold(),
                protected_drift_lines.len()
            ),
            run_log,
        );
        for line in &protected_drift_lines {
            diagnostic_narrate(format_args!("    {} {}", "·".red(), line), run_log);
        }
    }
    // One save covers both detections (issue #72 + #935 P1): manifest
    // baselines/diffs and protected-tree baselines must both persist.
    if (!mismatched.is_empty() || baselined > 0 || protected_baselined > 0 || protected_drift)
        && let Err(e) = ck.save_to_file(checkpoint_path)
    {
        tracing::warn!(
            error = %e,
            "failed to save checkpoint after input-manifest/protected-tree detection"
        );
    }
    InputManifestPhase {
        force_rules,
        protected_drift_lines,
        protected_drift,
    }
}

pub(crate) fn print_truncated_list(label: &str, names: &[String]) -> String {
    // Truncate the list — a cohort-wide shell edit can mismatch hundreds of
    // expanded rule instances (e.g. step5 × 100 samples).
    let shown: Vec<&str> = names.iter().take(3).map(String::as_str).collect();
    let extra = names.len().saturating_sub(3);
    let suffix = if extra > 0 {
        format!(", … (+{extra} more)")
    } else {
        String::new()
    };
    format!("  {label} {}{}", shown.join(", "), suffix)
}

/// Render the `rule definition changed:` lines (issue #1719).
///
/// Each mismatch names the rule and, when the checkpoint records per-field
/// digests, the parenthesized detail (`(shell)`, `(environment: a.sif → b.sif)`,
/// `(params, shell)`). Legacy checkpoints without detail keep the bare
/// `rule definition changed: <rule>` form. Truncated to 3 rules, like every
/// other list in this summary (a cohort-wide edit can mismatch hundreds of
/// instances).
fn print_rule_definition_changes(report: &ConfigChangeReport) -> String {
    let details: std::collections::HashMap<&str, String> = report
        .fingerprint_change_details
        .iter()
        .filter_map(|change| {
            oxo_flow_core::config_impact::rule_change_detail(change)
                .map(|detail| (change.rule.as_str(), detail))
        })
        .collect();
    let shown =
        report
            .fingerprint_mismatches
            .iter()
            .take(3)
            .map(|name| match details.get(name.as_str()) {
                Some(detail) => format!("{name} ({detail})"),
                None => name.clone(),
            });
    let extra = report.fingerprint_mismatches.len().saturating_sub(3);
    let suffix = if extra > 0 {
        format!(", … (+{extra} more)")
    } else {
        String::new()
    };
    format!(
        "  rule definition changed: {}{}",
        shown.collect::<Vec<_>>().join(", "),
        suffix
    )
}

/// Print the config-change impact summary (issue #62).
///
/// Distinguishes the full invalidation set (checkpoint mutation; includes
/// rules outside this run's targets/samples) from the rules that will
/// actually re-execute in THIS run (intersection with `order`). Under
/// `--rerun` everything is forced anyway, so the summary is suppressed —
/// the snapshot/fingerprint refresh still happened silently.
#[allow(clippy::too_many_arguments)] // report + snapshot + config + log plumbing; all needed
pub(crate) fn print_config_change_summary(
    report: &ConfigChangeReport,
    old_snapshot: &std::collections::BTreeMap<String, String>,
    config: &WorkflowConfig,
    sensitive_keys: &HashSet<String>,
    order: &[String],
    completed_in_run: usize,
    rerun: bool,
    run_log: Option<&SharedRunLog>,
) {
    if rerun {
        return;
    }
    if report.is_legacy {
        // A first run takes the same bootstrap path but has no pre-tracking
        // checkpoint to announce (audit C10) — only say this when the
        // checkpoint already recorded work.
        if report.had_prior_state {
            diagnostic_narrate(
                format_args!(
                    "  {} checkpoint predates config tracking: recorded a baseline snapshot; \
                     future config changes will invalidate affected rules automatically",
                    "Note:".yellow()
                ),
                run_log,
            );
        }
        return;
    }
    if report.changed_keys.is_empty()
        && report.added_keys.is_empty()
        && report.removed_keys.is_empty()
        && report.fingerprint_mismatches.is_empty()
        && report.environment_backend_changes.is_empty()
        && report.when_flip_invalidated.is_empty()
    {
        return;
    }

    let mut lines: Vec<String> = vec!["Config change:".bold().cyan().to_string()];
    for key in &report.changed_keys {
        if sensitive_keys.contains(key) {
            lines.push(format!("  {key}: **** → ****"));
        } else {
            let old = old_snapshot.get(key).map(String::as_str).unwrap_or("?");
            let new = config
                .config
                .get(key)
                .map(config_value_string)
                .unwrap_or_else(|| "?".to_string());
            lines.push(format!("  {key}: {old} → {new}"));
        }
    }
    for key in &report.added_keys {
        lines.push(format!("  {key}: (new key)"));
    }
    for key in &report.removed_keys {
        lines.push(format!("  {key}: (removed)"));
    }
    if !report.fingerprint_mismatches.is_empty() {
        lines.push(print_rule_definition_changes(report));
    }

    if !report.environment_backend_changes.is_empty() {
        lines.push(print_truncated_list(
            "environment backend changed:",
            &report.environment_backend_changes,
        ));
    }
    if !report.when_flip_invalidated.is_empty() {
        // Truncate like fingerprint lists — flips can cascade across many
        // expanded instances.
        lines.push(print_truncated_list(
            "when-condition flipped:",
            &report.when_flip_invalidated,
        ));
    }
    if !report.when_gate_exempt.is_empty() {
        // Issue #198: gates whose truth value survived the toggle keep their
        // checkpoint entries — say so, or the reuse looks like a bug.
        lines.push(print_truncated_list(
            "when-condition unchanged, reused:",
            &report.when_gate_exempt,
        ));
    }

    let order_set: HashSet<&str> = order.iter().map(String::as_str).collect();
    let rerun_this_run = report
        .invalidated
        .iter()
        .filter(|name| order_set.contains(name.as_str()))
        .count();
    lines.push(format!(
        "  → invalidated {} ({} directly affected), re-running {}/{} this run, skipping {}",
        report.invalidated.len(),
        report.directly_affected.len(),
        rerun_this_run,
        order.len(),
        completed_in_run,
    ));
    // The summary is multi-line; narrate it as one block so the run log keeps
    // the same grouping the console shows.
    diagnostic_narrate(format_args!("{}", lines.join("\n")), run_log);
}

/// Quote a path for safe embedding in a reference build command (executed
/// via `bash -c` / `sh -c`): wrap in single quotes and escape embedded
/// quotes with the POSIX `'\''` sequence — the same idiom the environment
/// wrapper uses when embedding commands into `sh -c '...'` and the cluster
/// renderer uses for its `cd '...'`. Without the quoting, a source path
/// containing spaces or shell metacharacters would be spliced bare into the
/// command (issue #136 tier-2 audit).
pub(crate) fn quote_shell_path(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

/// Substitute the reference builder's `{source}` placeholder with the
/// expanded source path, shell-quoted so the path survives as one argument
/// (issue #136 tier-2 audit — the raw splice broke on spaces/metacharacters).
pub(crate) fn substitute_source_placeholder(build_cmd: &str, expanded_source: &str) -> String {
    build_cmd.replace("{source}", &quote_shell_path(expanded_source))
}

/// Render the "known modules" list for an unknown-module error. `run` and
/// `dry-run` share the phrasing — in particular the explicit empty-list
/// hint, so a workflow without includes cannot print a trailing "known
/// modules: " (issue #136 tier-2 audit).
pub(crate) fn known_modules_hint(
    module_rules: &std::collections::HashMap<String, Vec<String>>,
) -> String {
    if module_rules.is_empty() {
        "(none — no [[include]] modules)".to_string()
    } else {
        module_rules
            .keys()
            .map(|k| k.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Group rule names by their owning `[[include]]` module for run output
/// (issue #887). Attribution mirrors the metro export exactly: a
/// `module::rule` namespace prefix wins, then member/instance matching via
/// [`oxo_flow_core::dag::owning_module`]; rules no module claims land in the
/// main-file bucket (`None`), titled `Main workflow` by [`run_group_title`].
/// Groups keep first-appearance order over the input and the input's order
/// within each group. `None` overall = the workflow declares no modules —
/// grouping is opt-in-by-structure, so single-file output stays flat.
pub(crate) fn module_groups_for_rules<'a>(
    names: &[&'a str],
    module_rules: &'a HashMap<String, Vec<String>>,
) -> Option<Vec<(Option<&'a str>, Vec<&'a str>)>> {
    if module_rules.is_empty() {
        return None;
    }
    // Flattened (member, module) pairs — the same shape to_metro builds.
    let module_members: Vec<(&str, &str)> = module_rules
        .iter()
        .flat_map(|(module, members)| {
            members
                .iter()
                .map(move |member| (member.as_str(), module.as_str()))
        })
        .collect();
    let mut groups: Vec<(Option<&str>, Vec<&str>)> = Vec::new();
    let mut group_index: HashMap<Option<&str>, usize> = HashMap::new();
    for &name in names {
        let group = if let Some((prefix, _)) = name.split_once("::") {
            Some(prefix)
        } else {
            oxo_flow_core::dag::owning_module(name, &module_members)
        };
        let idx = *group_index.entry(group).or_insert_with(|| {
            groups.push((group, Vec::new()));
            groups.len() - 1
        });
        groups[idx].1.push(name);
    }
    Some(groups)
}

/// Display title for a run-output group: curated module names via
/// [`oxo_flow_core::stage::module_display`], `Main workflow` for the
/// main-file bucket.
pub(crate) fn run_group_title(group: Option<&str>) -> String {
    match group {
        Some(module) => oxo_flow_core::stage::module_display(module),
        None => "Main workflow".to_string(),
    }
}

/// Issue #142 H1 gate: an unknown `{config.*}` placeholder used to expand to
/// literal text while the run exited 0 — silent wrong outputs. This is the
/// same E005 detector `validate` uses, applied as a hard gate by both `run`
/// and `dry-run`, so the three surfaces can never disagree about a typo'd
/// key. Returns the human-readable findings (rule, key, fix) or empty.
pub(crate) fn undefined_config_findings(config: &WorkflowConfig) -> Vec<String> {
    // Shaping lives in core so the web admission path (issue #1289) reports
    // the exact same findings — reuse, never retype.
    oxo_flow_core::format::undefined_config_findings(config)
}

/// Fail-fast gate for EXTERNAL source inputs: a required input pattern that
/// resolves to concrete missing files AND has no producer rule in the DAG can
/// never be regenerated by this run. Previously such a run could complete
/// silently when every rule already held checkpoint credit — the manifest
/// detector flagged the missing source, but the cascade-up found no completed
/// producer (external files have none) and the run exited 0 claiming
/// success while its declared inputs no longer existed on disk.
///
/// Scoped to no-producer patterns only: generated intermediates have
/// producers and stay owned by the checkpoint cascade path, which handles
/// tombstones and recorded when-verdicts (this gate runs before the
/// checkpoint is even loaded, so it must not duplicate that logic).
/// Optional rules, when-gated-off rules, and scatter rules with zero
/// fan-out can legitimately have absent inputs and are skipped — the same
/// stances the validate/quality gates take (issues #493, #616).
///
/// Two further engine-tolerated shapes must not be flagged:
/// - `[[references]]` outputs: the reference-build machinery creates them
///   during the run (after this gate) and they are not DAG nodes;
/// - inputs living in the `sample_pattern` discovery directory: bare
///   relative inputs resolve from the shell cwd (= workdir) at execution,
///   but sample data legitimately lives where sample_pattern found it.
///
/// Returns human-readable findings, or empty when every required external
/// source is present. Test-oriented wrapper over [`missing_source_records`].
#[cfg(test)]
pub(crate) fn missing_source_findings(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workdir: &Path,
    workflow_dir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Vec<String> {
    missing_source_records(config, dag, order, workdir, workflow_dir, wildcard_values)
        .iter()
        .map(MissingSourceFinding::describe)
        .collect()
}

/// One required source input that no rule produces and that is absent now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MissingSourceFinding {
    pub rule: String,
    pub input: String,
    /// The config-expanded `FilePatterns::Dir` filter, when the missing input
    /// is a patterned directory (used only for accurate wording; the JSON
    /// `input` field remains the directory path).
    pub dir_pattern: Option<String>,
    /// Whether the missing input is directory-shaped (declared unfiltered
    /// `Dir`, Dir-on-file, or a plain trailing-slash/trailing-`/.`/extension
    /// heuristic path), used to keep `run`/`dry-run` wording aligned with
    /// W020 (issue #1668 thirteenth review).
    pub is_directory: bool,
}

impl MissingSourceFinding {
    /// The exact per-finding line `run`'s missing-source gate prints.
    pub(crate) fn describe(&self) -> String {
        if let Some(pattern) = &self.dir_pattern {
            return format!(
                "rule '{}': input directory '{}' (pattern '{}') is missing, unreadable, or has no matching entry and no rule produces it",
                self.rule, self.input, pattern
            );
        }
        if self.is_directory {
            return format!(
                "rule '{}': input directory '{}' does not exist and no rule produces it",
                self.rule, self.input
            );
        }
        format!(
            "rule '{}': input '{}' does not exist and no rule produces it",
            self.rule, self.input
        )
    }
}

/// The shared missing-source gate error `run` returns before scheduling and
/// `dry-run` refuses with after printing its document — one wording for both
/// surfaces (issue #1646).
pub(crate) fn missing_source_error(findings: &[MissingSourceFinding]) -> anyhow::Error {
    let lines: Vec<String> = findings
        .iter()
        .map(MissingSourceFinding::describe)
        .collect();
    anyhow::anyhow!(
        "workflow is missing {} required source input{} — no rule produces {}:\n  {}",
        findings.len(),
        if findings.len() == 1 { "" } else { "s" },
        if findings.len() == 1 { "it" } else { "them" },
        lines.join("\n  ")
    )
}

/// Structured missing-source findings for the configured workdir.
pub(crate) fn missing_source_records(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workdir: &Path,
    workflow_dir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Vec<MissingSourceFinding> {
    missing_source_records_with_view(
        config,
        dag,
        order,
        workdir,
        workflow_dir,
        wildcard_values,
        None,
    )
}

/// [`missing_source_records`] with dry-run's shared read-only source view
/// (issue #1644/#1646): in the two-directory mode `run` links referenced
/// workflow-repo files — regular files only, through the shared activation
/// and materialization rules — into the workdir before this gate, so a repo
/// source the linking pass would materialize is NOT a missing source.
/// Dry-run never mutates the workdir, so it consults the same
/// [`SourceView`](crate::commands::workdir_sources::SourceView) readiness
/// uses instead.
pub(crate) fn missing_source_records_with_view(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workdir: &Path,
    workflow_dir: &Path,
    wildcard_values: &HashMap<String, String>,
    source_view: Option<&crate::commands::workdir_sources::SourceView<'_>>,
) -> Vec<MissingSourceFinding> {
    // Outputs the reference-build machinery will create during this run —
    // absent from the DAG by design, so a missing one is not a dead source.
    let reference_outputs =
        crate::commands::workdir_sources::reference_outputs(config, wildcard_values);
    // Directory sample_pattern discovery scanned (parse.rs anchoring):
    // absolute patterns anchor at their own parent, relative ones at the
    // workflow file's parent. Bare relative inputs may live here instead
    // of the workdir.
    let sample_search_dir = config.workflow.sample_pattern.as_ref().and_then(|pattern| {
        let expanded =
            oxo_flow_core::executor::checkpoint::expand_config_in_path(pattern, wildcard_values);
        let path = Path::new(&expanded);
        if path.is_absolute() {
            path.parent().map(|p| p.to_path_buf())
        } else {
            // Relative pattern: parse.rs anchors it at the workflow file's
            // parent (mirror of the sample_pattern split there).
            let joined = workflow_dir.join(path);
            Some(
                joined
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| workflow_dir.to_path_buf()),
            )
        }
    });
    // Would-be outputs of fan-out instances vetoed by their `when`,
    // config-expanded at compare time: the record site (`expand_rule_patterns`,
    // #882) expands only `\w+` wildcards and `{values.*}`, so `{config.*}`
    // tokens stay raw in the set while the gate's patterns are expanded
    // (issue #915 review).
    let when_skipped: HashSet<String> = config
        .when_skipped_outputs
        .iter()
        .map(|recorded| {
            oxo_flow_core::executor::checkpoint::expand_config_in_path(recorded, wildcard_values)
        })
        .collect();
    // Each rule's own outputs, so a write-back rule (`input = ["qc/"]`,
    // `output = ["qc/report.txt"]`) is not satisfied by its own directory
    // artifacts when checking whether an upstream producer exists. Shared
    // output paths (also declared by another rule) are not excluded.
    let produced_by_rule = oxo_flow_core::readiness::produced_paths_by_rule_set(config);
    let excluded_by_rule =
        oxo_flow_core::readiness::exclusive_outputs_by_producer_sets(&produced_by_rule);
    let mut findings: Vec<MissingSourceFinding> = Vec::new();
    for name in order {
        let Some(rule) = config.get_rule(name) else {
            continue;
        };
        // A `when`-gated-off rule never runs in this configuration — its
        // inputs are not required to exist (issue #493 stance).
        if crate::commands::run_preview::when_condition_false(
            rule,
            config,
            wildcard_values,
            Some(workdir),
        ) {
            continue;
        }
        // A scatter rule with zero fan-out never instantiates (issue #616).
        if config.scatter_fan_out_is_empty(rule) {
            continue;
        }
        // Optional rules may be absent by design.
        if rule.optional.is_optional() {
            continue;
        }
        let missing = oxo_flow_core::executor::checkpoint::missing_input_patterns(
            rule,
            workdir,
            wildcard_values,
        );
        // Dry-run's shared read-only source view: a pattern the linking pass
        // would materialize (regular files only, shared activation/parent
        // rules) is not missing. Directory inputs are never linked, so a
        // repo directory remains missing exactly as it does in `run`.
        let missing: Vec<String> = missing
            .into_iter()
            .filter(|pattern| !source_view.is_some_and(|view| view.input_available(rule, pattern)))
            .collect();
        // Directory inputs (`qc/`, extensionless paths, or declared
        // `FilePatterns::Dir`) are satisfied by any upstream producer writing
        // under the directory — the same shared matcher DAG edge inference
        // uses, excluding this rule's own write-back outputs.
        let input_kind = oxo_flow_core::dag::InputPathKind::of_with_config(rule, wildcard_values);
        let own_outputs = excluded_by_rule.get(&rule.name);
        let dir_pattern = match &rule.input {
            oxo_flow_core::rule::FilePatterns::Dir {
                pattern: Some(filter),
                ..
            } => Some(oxo_flow_core::executor::checkpoint::expand_config_in_path(
                filter,
                wildcard_values,
            )),
            _ => None,
        };
        for pattern in missing {
            if reference_outputs.contains(&pattern) {
                // Built by the [[references]] machinery later in this run.
                continue;
            }
            // Only external sources gate here — a missing pattern WITH a
            // producer belongs to the manifest/cascade path below.
            if dag.input_has_producer(&pattern, input_kind.clone(), Some(rule.name.as_str())) {
                continue;
            }
            // Issue #915: a fan-out instance vetoed by its `when` never
            // instantiates, so its declared outputs have no producer here —
            // but they were recorded at expansion (#882). A missing input
            // matching one of those recorded patterns belongs to a rule
            // that will never run in this cohort, not to a dead source.
            // The same directory matching applies to a directory input whose
            // vetoed producer would have written under it (own outputs
            // excluded, like the DAG-backed check above).
            if oxo_flow_core::dag::input_is_produced_excluding(
                &when_skipped,
                &pattern,
                input_kind.clone(),
                own_outputs,
            ) {
                continue;
            }
            // A bare relative input may resolve inside the sample_pattern
            // discovery directory rather than the workdir.
            let absolute = Path::new(&pattern).is_absolute();
            if !absolute
                && sample_search_dir
                    .as_ref()
                    .is_some_and(|dir| dir.join(&pattern).exists())
            {
                continue;
            }
            let is_directory = match &input_kind {
                oxo_flow_core::dag::InputPathKind::Dir { .. } => true,
                oxo_flow_core::dag::InputPathKind::Plain => {
                    !(oxo_flow_core::executor::checkpoint::is_glob_pattern(&pattern)
                        && !pattern.ends_with('/'))
                        && oxo_flow_core::dag::looks_like_directory(&pattern)
                }
            };
            findings.push(MissingSourceFinding {
                rule: name.clone(),
                input: pattern,
                dir_pattern: dir_pattern.clone(),
                is_directory,
            });
        }
    }
    findings
}

/// One rendered command (rule shell or `pre_exec`) the executor's workdir-aware
/// shell-safety gate (`validate_shell_safety_in_workdir`) refuses with E011.
/// Shared by dry-run's refusal preview so the diagnostic and remediation text
/// are the exact error `run` reports at spawn (issue #1646).
#[derive(Debug, Clone)]
pub(crate) struct ShellSafetyFinding {
    pub code: &'static str,
    pub kind: &'static str,
    pub rule: String,
    pub source: &'static str,
    pub description: &'static str,
    pub message: String,
    pub suggestion: Option<String>,
}

/// Evaluate one rendered command against the same workdir-aware shell-safety
/// gate `run` applies. Returns `None` for a safe command.
pub(crate) fn shell_safety_finding(
    rule_name: &str,
    source: &'static str,
    rendered: &str,
    workdir: &Path,
    sensitive_values: &[String],
) -> Option<ShellSafetyFinding> {
    let error =
        oxo_flow_core::executor::validate_shell_safety_in_workdir(rendered, workdir).err()?;
    let message =
        oxo_flow_core::executor::process::mask_sensitive(&error.to_string(), sensitive_values);
    let suggestion = error
        .suggestion()
        .map(|hint| oxo_flow_core::executor::process::mask_sensitive(&hint, sensitive_values));
    let description = oxo_flow_core::format::shell_blocking_pattern(rendered)
        .map(|(_, description)| description)
        .unwrap_or("dangerous shell command");
    Some(ShellSafetyFinding {
        code: "E011",
        kind: "shell_safety",
        rule: rule_name.to_string(),
        source,
        description,
        message,
        suggestion,
    })
}

/// A command that `run` fails to prepare before spawn (for example a rejected
/// interpreter override) — previewed as a blocker so dry-run does not present
/// a plan `run` cannot execute (issue #1646 review).
pub(crate) fn command_preparation_finding(
    rule_name: &str,
    source: &'static str,
    error: &oxo_flow_core::OxoFlowError,
    sensitive_values: &[String],
) -> ShellSafetyFinding {
    ShellSafetyFinding {
        code: "COMMAND_PREP",
        kind: "command_preparation",
        rule: rule_name.to_string(),
        source,
        description: "command preparation failed",
        message: oxo_flow_core::executor::process::mask_sensitive(
            &error.to_string(),
            sensitive_values,
        ),
        suggestion: error
            .suggestion()
            .map(|hint| oxo_flow_core::executor::process::mask_sensitive(&hint, sensitive_values)),
    }
}

/// A wildcard-value/instance-binding validation failure (`$(` / backtick
/// injection) that `run` rejects before spawning — shared by dry-run preview
/// so the runnable contract matches execution (issue #1646 re-review).
pub(crate) fn wildcard_validation_finding(
    rule_name: &str,
    source: &'static str,
    error: &oxo_flow_core::OxoFlowError,
    sensitive_values: &[String],
) -> ShellSafetyFinding {
    ShellSafetyFinding {
        code: "WILDCARD_INJECTION",
        kind: "wildcard_validation",
        rule: rule_name.to_string(),
        source,
        description: "wildcard value validation failed",
        message: oxo_flow_core::executor::process::mask_sensitive(
            &error.to_string(),
            sensitive_values,
        ),
        suggestion: error
            .suggestion()
            .map(|hint| oxo_flow_core::executor::process::mask_sensitive(&hint, sensitive_values)),
    }
}

/// Per-rule listing for the loud empty-cascade warning: names each affected
/// rule and the concrete input patterns that cannot be resolved. Extracted
/// so tests can assert the message content without driving a full run.
pub(crate) fn missing_source_lines(
    missing_inputs: &HashSet<String>,
    config: &WorkflowConfig,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Vec<String> {
    let mut names: Vec<&String> = missing_inputs.iter().collect();
    names.sort();
    names
        .into_iter()
        .map(|name| {
            let patterns = config
                .get_rule(name)
                .map(|rule| {
                    oxo_flow_core::executor::checkpoint::missing_input_patterns(
                        rule,
                        workdir,
                        wildcard_values,
                    )
                })
                .unwrap_or_default();
            let listing = if patterns.is_empty() {
                "(unresolvable)".to_string()
            } else {
                patterns.join(", ")
            };
            format!("    {name} — missing: {listing}")
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxo_flow_core::dag::WorkflowDag;
    use std::collections::{HashMap, HashSet};

    fn workflow_config_with(toml_body: &str) -> WorkflowConfig {
        let toml = format!(
            r#"
[workflow]
name = "t"
version = "1.0"
{toml_body}
"#
        );
        WorkflowConfig::parse(&toml).expect("test workflow config parses")
    }

    #[test]
    fn snapshot_drift_names_changed_and_removed_keys_only() {
        // issue #243: changed and removed keys drift; untouched keys and
        // engine-injected keys (samples churn) never warn.
        let mut ck = CheckpointState::default();
        ck.completed_rules.insert("gen".to_string());
        ck.config_snapshot
            .insert("threads".to_string(), "4".to_string());
        ck.config_snapshot
            .insert("same".to_string(), "keep".to_string());
        ck.config_snapshot
            .insert("samples_list".to_string(), "old".to_string());
        ck.config_snapshot
            .insert("gone".to_string(), "x".to_string());
        let config = workflow_config_with(
            r#"
[config]
threads = "8"
same = "keep"
samples_list = "new"
"#,
        );
        let sensitive = std::collections::HashSet::new();
        let drifted = config_snapshot_drift(&ck, &config, &sensitive);
        assert_eq!(drifted, vec!["gone".to_string(), "threads".to_string()]);
    }

    #[test]
    fn snapshot_drift_stays_silent_without_completed_rules() {
        // A fresh checkpoint has nothing to drift against — a fresh run
        // with different defaults is not drift, it is the first run.
        let ck = CheckpointState::default();
        let config = workflow_config_with("[config]\nthreads = \"8\"\n");
        let sensitive = std::collections::HashSet::new();
        assert!(config_snapshot_drift(&ck, &config, &sensitive).is_empty());
    }

    #[test]
    fn snapshot_pair_hash_is_masked_on_either_side() {
        // Printing the hash of a secret is still a leak (issue #99 B1
        // family): a sha256: prefix on the recorded OR the current value
        // masks the whole pair.
        assert_eq!(
            mask_snapshot_pair("sha256:abc", "sha256:def"),
            ("****".to_string(), "****".to_string())
        );
        assert_eq!(
            mask_snapshot_pair("plain", "sha256:def"),
            ("****".to_string(), "****".to_string())
        );
        assert_eq!(
            mask_snapshot_pair("plain", "other"),
            ("plain".to_string(), "other".to_string())
        );
    }

    fn corrupt_checkpoint(dir: &std::path::Path) -> std::path::PathBuf {
        let path = dir.join(".oxo-flow");
        std::fs::create_dir_all(&path).unwrap();
        let file = path.join("checkpoint.json");
        std::fs::write(&file, "{ not json at all").unwrap();
        file
    }

    #[test]
    fn execute_mode_refuses_to_start_on_a_corrupt_checkpoint() {
        // issue #432(a): silent degradation would re-execute every
        // completed rule — run must fail loudly instead.
        let tmp = tempfile::tempdir().unwrap();
        let path = corrupt_checkpoint(tmp.path());
        let err = load_checkpoint_for_command(
            &path,
            std::path::Path::new("t.oxoflow"),
            CheckpointLoadMode::Execute,
            None,
        )
        .unwrap_err();
        assert!(format!("{err}").contains("refusing to start"), "{err}");
    }

    #[test]
    fn preview_mode_degrades_on_corruption_and_stays_read_only() {
        // Dry-run is the recovery tool: a corrupt file degrades to empty
        // state with a warning that names the corruption (not "no
        // checkpoint"), and the file on disk is left untouched.
        let tmp = tempfile::tempdir().unwrap();
        let path = corrupt_checkpoint(tmp.path());
        let before = std::fs::read_to_string(&path).unwrap();
        let (state, stale) = load_checkpoint_for_command(
            &path,
            std::path::Path::new("t.oxoflow"),
            CheckpointLoadMode::ReadOnlyPreview,
            None,
        )
        .unwrap();
        assert!(state.completed_rules.is_empty());
        assert!(stale.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn stale_running_entries_are_cleared_once_per_mode() {
        // issue #685/#1630: persisted `running` entries mean the previous run
        // died between spawn and any terminal state. Loading clears the
        // in-flight set but preserves the interruption as a durable marker so
        // preview/executor never trust partial outputs; Execute persists the
        // reconciliation, the read-only preview keeps the file untouched.
        for mode in [
            CheckpointLoadMode::Execute,
            CheckpointLoadMode::ReadOnlyPreview,
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path().join(".oxo-flow");
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("checkpoint.json");
            let mut seeded = CheckpointState::default();
            seeded.mark_running("gen");
            seeded.save_to_file(&path).unwrap();

            let (state, stale) =
                load_checkpoint_for_command(&path, std::path::Path::new("t.oxoflow"), mode, None)
                    .unwrap();
            assert_eq!(stale, vec!["gen".to_string()]);
            assert!(state.running_rules().is_empty());
            assert!(
                state.was_interrupted("gen"),
                "the cleared running mark must survive as interruption evidence"
            );

            let on_disk = CheckpointState::load_from_file(&path).unwrap();
            match mode {
                CheckpointLoadMode::Execute => {
                    assert!(on_disk.running_rules().is_empty());
                    assert!(on_disk.was_interrupted("gen"));
                }
                CheckpointLoadMode::ReadOnlyPreview => {
                    assert!(on_disk.running_rules().contains("gen"));
                }
            }
        }
    }

    fn config_with_rules(rules_toml: &str) -> oxo_flow_core::config::WorkflowConfig {
        oxo_flow_core::config::WorkflowConfig::parse(rules_toml).unwrap()
    }

    fn source_gate_fixture(
        dir: &std::path::Path,
    ) -> (
        oxo_flow_core::config::WorkflowConfig,
        WorkflowDag,
        Vec<String>,
        HashMap<String, String>,
    ) {
        let toml = r#"
[workflow]
name = "t"
version = "1.0"

[config]
threshold = 5
empty = []

[[rules]]
name = "gen"
input = []
output = ["out.txt"]
shell = "echo x > {output[0]}"

[[rules]]
name = "use"
input = ["out.txt", "ext.txt"]
output = ["final.txt"]
shell = "cat {input} > {output[0]}"

[[rules]]
name = "gated"
input = ["gated_missing.txt"]
output = ["gated.txt"]
when = "config.threshold >= 10"
shell = "true"

[[rules]]
name = "scatter_zero"
input = ["scatter_missing.txt"]
output = ["scatter.txt"]
scatter = { variable = "chunk", values_from = "config.empty" }
shell = "true"

[[rules]]
name = "opt"
input = ["optional_missing.txt"]
output = ["opt.txt"]
optional = true
shell = "true"
"#;
        let mut config = config_with_rules(toml);
        config.apply_defaults();
        let dag = WorkflowDag::from_rules_with_config(
            &config.rules,
            &config_placeholder_values(&config.config),
        )
        .unwrap();
        let order = dag.execution_order().unwrap();
        let wildcard_values = config_placeholder_values(&config.config);
        std::fs::create_dir_all(dir).unwrap();
        (config, dag, order, wildcard_values)
    }

    fn source_gate_call(
        config: &oxo_flow_core::config::WorkflowConfig,
        dag: &WorkflowDag,
        order: &[String],
        workdir: &std::path::Path,
        workflow_dir: &std::path::Path,
        wildcard_values: &HashMap<String, String>,
    ) -> Vec<String> {
        missing_source_findings(config, dag, order, workdir, workflow_dir, wildcard_values)
    }

    #[test]
    fn missing_source_gate_flags_only_unproduced_required_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = source_gate_fixture(dir.path());
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert_eq!(
            findings,
            vec!["rule 'use': input 'ext.txt' does not exist and no rule produces it".to_string()],
            "'out.txt' has a producer (gen) and belongs to the cascade path; when-false, \
             zero-fan-out scatter, and optional rules are all skipped"
        );
    }

    #[test]
    fn missing_source_gate_passes_when_sources_exist() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = source_gate_fixture(dir.path());
        std::fs::write(dir.path().join("ext.txt"), b"data").unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(findings.is_empty(), "{findings:?}");
    }

    #[test]
    fn missing_source_gate_silent_with_full_checkpoint_is_the_regressed_scenario() {
        // The reported bug: every rule completed, raw/ deleted, re-run exited
        // 0. At gate time (pre-checkpoint) the completed state is irrelevant
        // — the missing external source must be flagged regardless.
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = source_gate_fixture(dir.path());
        std::fs::write(dir.path().join("out.txt"), b"stale").unwrap();
        std::fs::write(dir.path().join("final.txt"), b"stale").unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(!findings.is_empty(), "missing ext.txt must gate the run");
    }

    #[test]
    fn missing_source_gate_skips_reference_outputs() {
        // [[references]] outputs are built by the reference machinery after
        // this gate and are not DAG nodes — a missing one must not gate.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "refgate"

[[references]]
name = "idx"
source = "genome.fa"
output = "genome.idx"
build = "cat genome.fa > genome.idx"

[[rules]]
name = "use_ref"
input = ["genome.idx"]
output = ["result.txt"]
shell = "cat {input} > {output}"
"#;
        let mut config = config_with_rules(toml);
        config.apply_defaults();
        let dag = WorkflowDag::from_rules_with_config(
            &config.rules,
            &config_placeholder_values(&config.config),
        )
        .unwrap();
        let order = dag.execution_order().unwrap();
        let wildcard_values = config_placeholder_values(&config.config);
        std::fs::write(dir.path().join("genome.fa"), b"ACGT").unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(
            findings.is_empty(),
            "reference-built output must not gate the run: {findings:?}"
        );
    }

    #[test]
    fn missing_source_gate_accepts_sample_pattern_dir_inputs() {
        // Bare relative input whose data lives in the sample_pattern
        // discovery directory (absolute pattern, sibling of the workdir) —
        // the web instance-table shape.
        let dir = tempfile::tempdir().unwrap(); // workflow dir
        let data = tempfile::tempdir().unwrap(); // sample_pattern root
        let toml = format!(
            r#"
[workflow]
name = "samplegate"
sample_pattern = "{root}/data/{{{{sample}}}}.fq"

[[rules]]
name = "qc"
input = ["{{{{sample}}}}.fq"]
output = ["qc_{{{{sample}}}}.txt"]
shell = "cat {{{{input}}}} > {{{{output}}}}"
"#,
            root = data.path().display(),
        );
        let mut config = config_with_rules(&toml);
        config.apply_defaults();
        std::fs::create_dir_all(data.path().join("data")).unwrap();
        std::fs::write(data.path().join("data").join("S1.fq"), b"read").unwrap();
        let dag = WorkflowDag::from_rules_with_config(
            &config.rules,
            &config_placeholder_values(&config.config),
        )
        .unwrap();
        let order = dag.execution_order().unwrap();
        let wildcard_values = config_placeholder_values(&config.config);
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(
            findings.is_empty(),
            "input present in the sample_pattern dir must not gate: {findings:?}"
        );
    }

    #[test]
    fn missing_source_gate_skips_input_of_when_false_shared_output_producer() {
        // Issue #915 Bug 3 (complementary when gates on one shared output):
        // in a tumor-only cohort the fanned paired instance is vetoed by its
        // `when` at expansion, so `shared.txt` has NO producer in the DAG and
        // no declaring rule survives in config.rules. The preflight gate must
        // still not flag inputs that belong to the dead side of the
        // complementary pair: expansion recorded the vetoed outputs in
        // `when_skipped_outputs` (#882), and that exemption alone resolves
        // this — mutation-detectable (deleting the clause fails the test).
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "sharedout"
version = "1.0"

[config]
mode = "tumoronly"

[[rules]]
name = "consumer"
input = ["shared.txt"]
output = ["final.txt"]
shell = "cat {input} > {output[0]}"
"#;
        let mut config = config_with_rules(toml);
        config.apply_defaults();
        // Production-faithful post-expansion state: the paired instance was
        // fully vetoed at fan-out — expansion removed it from config.rules
        // AND recorded its outputs (so no DAG producer for shared.txt).
        config.when_skipped_outputs.insert("shared.txt".to_string());
        let wildcard_values = config_placeholder_values(&config.config);
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        assert!(
            dag.producer_of("shared.txt").is_none(),
            "fixture precondition: the vetoed side must leave shared.txt producerless"
        );
        let order = dag.execution_order().unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(
            findings.is_empty(),
            "the gated-off producer's input must not gate the satisfiable consumer: {findings:?}"
        );
    }

    #[test]
    fn missing_source_gate_skips_pattern_recorded_in_when_skipped_outputs() {
        // Issue #915 (expansion half): an instance vetoed at fan-out
        // records its would-be outputs in when_skipped_outputs (#882).
        // A consumer missing such a pattern must not gate — the producer
        // never existed for this cohort by design.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "skipped"
version = "1.0"

[config]
mode = "off"

[[rules]]
name = "consumer"
input = ["morphed.txt"]
output = ["final.txt"]
shell = "cat {input} > {output[0]}"
"#;
        let mut config = config_with_rules(toml);
        config.apply_defaults();
        config
            .when_skipped_outputs
            .insert("morphed.txt".to_string());
        let wildcard_values = config_placeholder_values(&config.config);
        // The vetoed morph rule is gone from config.rules entirely (as a
        // fully-vetoed fan-out leaves nothing behind), so the DAG has no
        // producer for morphed.txt and the when_skipped_outputs exemption
        // is the only path to an empty gate.
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        assert!(
            dag.producer_of("morphed.txt").is_none(),
            "fixture precondition: the vetoed producer must leave morphed.txt producerless"
        );
        let order = dag.execution_order().unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(
            findings.is_empty(),
            "a when_skipped_outputs pattern must not gate its consumers: {findings:?}"
        );
    }

    #[test]
    fn missing_source_gate_expands_config_tokens_in_when_skipped_outputs() {
        // Issue #915 review NIT-1: the record site (#882) expands only `\w+`
        // wildcards and `{values.*}`, so a `{config.*}`-bearing vetoed output
        // stays RAW in when_skipped_outputs while the gate's patterns are
        // config-expanded. The compare-time expansion must bridge that gap.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "cfgtoken"
version = "1.0"

[config]
genome = "hg38"

[[rules]]
name = "consumer"
input = ["ref_hg38.fai"]
output = ["final.txt"]
shell = "cat {input} > {output[0]}"
"#;
        let mut config = config_with_rules(toml);
        config.apply_defaults();
        // Recorded exactly as expand_rule_patterns leaves it: raw token.
        config
            .when_skipped_outputs
            .insert("ref_{config.genome}.fai".to_string());
        let wildcard_values = config_placeholder_values(&config.config);
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        let order = dag.execution_order().unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(
            findings.is_empty(),
            "a raw {{config.*}} recorded entry must match after compare-time expansion: {findings:?}"
        );
    }

    #[test]
    fn missing_source_gate_skips_directory_matching_when_skipped_output() {
        // Issue #1633/#915: a vetoed producer's recorded output under a
        // directory input explains the missing directory by design, like
        // the exact-pattern exemption.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "skipped-dir"

[[rules]]
name = "consumer"
input = ["qc/"]
output = ["final.txt"]
shell = "true"
"#;
        let mut config = config_with_rules(toml);
        config.apply_defaults();
        config.when_skipped_outputs.insert("qc/a.txt".to_string());
        let wildcard_values = config_placeholder_values(&config.config);
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        assert!(
            dag.producer_of("qc/a.txt").is_none(),
            "fixture precondition: the vetoed producer leaves no DAG producer"
        );
        let order = dag.execution_order().unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(
            findings.is_empty(),
            "a vetoed output under the directory must not gate its consumer: {findings:?}"
        );
    }

    #[test]
    fn missing_source_gate_accepts_produced_directory_inputs() {
        // Issue #1633: a directory input produced by an upstream rule must
        // not gate the run; nested outputs and multiple producers satisfy
        // it, while a truly unproduced directory still fails.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "dir-gate"

[[rules]]
name = "qc"
input = []
output = ["qc/a.txt"]
shell = "mkdir -p qc && echo a > qc/a.txt"

[[rules]]
name = "qc_extra"
input = []
output = ["qc/sub/b.txt"]
shell = "mkdir -p qc/sub && echo b > qc/sub/b.txt"

[[rules]]
name = "summary"
input = ["qc/", "qc"]
output = ["summary.txt"]
shell = "cat qc/a.txt > summary.txt"

[[rules]]
name = "need_missing"
input = ["absent_dir/"]
output = ["need.txt"]
shell = "true"

[[rules]]
name = "need_file"
input = ["qc/other.txt"]
output = ["need_file.txt"]
shell = "true"
"#;
        let config = config_with_rules(toml);
        let wildcard_values = config_placeholder_values(&config.config);
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        let order = dag.execution_order().unwrap();
        let mut findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        findings.sort();
        assert_eq!(
            findings,
            vec![
                "rule 'need_file': input 'qc/other.txt' does not exist and no rule produces it"
                    .to_string(),
                "rule 'need_missing': input directory 'absent_dir/' does not exist and no rule produces it"
                    .to_string(),
            ],
            "produced directories pass; absent directories and unproduced files still gate"
        );
    }

    #[test]
    fn missing_source_gate_excludes_self_write_back_directory_outputs() {
        // Issue #1633 review: a rule reading `qc/` and writing
        // `qc/report.txt` must not pass the preflight gate via its own
        // output; an upstream producer under `qc/` still satisfies it.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "self-write"

[[rules]]
name = "summary"
input = ["qc/"]
output = ["qc/report.txt"]
shell = "mkdir -p qc && echo report > qc/report.txt"
"#;
        let config = config_with_rules(toml);
        let wildcard_values = config_placeholder_values(&config.config);
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        let order = dag.execution_order().unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert_eq!(
            findings,
            vec![
                "rule 'summary': input directory 'qc/' does not exist and no rule produces it"
                    .to_string()
            ],
            "self write-back must not satisfy the directory input"
        );

        let with_upstream = r#"
[workflow]
name = "self-write-upstream"

[[rules]]
name = "qc"
input = []
output = ["qc/a.txt"]
shell = "mkdir -p qc && touch qc/a.txt"

[[rules]]
name = "summary"
input = ["qc/"]
output = ["qc/report.txt"]
shell = "cat qc/a.txt > qc/report.txt"
"#;
        let config = config_with_rules(with_upstream);
        let wildcard_values = config_placeholder_values(&config.config);
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        let order = dag.execution_order().unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(
            findings.is_empty(),
            "an upstream producer still satisfies the directory: {findings:?}"
        );

        let shared = r#"
[workflow]
name = "self-write-shared"

[[rules]]
name = "prep"
input = []
output = ["qc/a.txt"]
shell = "mkdir -p qc && touch qc/a.txt"

[[rules]]
name = "summary"
input = ["qc/"]
output = ["qc/a.txt"]
shell = "touch qc/a.txt"
"#;
        let config = config_with_rules(shared);
        let wildcard_values = config_placeholder_values(&config.config);
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        let order = dag.execution_order().unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(
            findings.is_empty(),
            "a shared output declared by an upstream producer satisfies the directory: {findings:?}"
        );
    }

    #[test]
    fn missing_source_gate_accepts_declared_dir_input_with_filter() {
        let dir = tempfile::tempdir().unwrap();
        let make = |filter: &str| {
            format!(
                r#"
[workflow]
name = "declared-dir"

[[rules]]
name = "prep"
input = []
output = ["data/a.txt"]
shell = "mkdir -p data && echo a > data/a.txt"

[[rules]]
name = "consume"
input = {{ path = "data", pattern = "{filter}" }}
output = ["out.txt"]
shell = "cat data/a.txt > out.txt"
"#
            )
        };
        let config = config_with_rules(&make("*.txt"));
        let wildcard_values = config_placeholder_values(&config.config);
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        let order = dag.execution_order().unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert!(
            findings.is_empty(),
            "declared Dir input filter must match the producer output: {findings:?}"
        );

        let config = config_with_rules(&make("*.bam"));
        let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
        let order = dag.execution_order().unwrap();
        let findings = source_gate_call(
            &config,
            &dag,
            &order,
            dir.path(),
            dir.path(),
            &wildcard_values,
        );
        assert_eq!(
            findings,
            vec!["rule 'consume': input directory 'data' (pattern '*.bam') is missing, unreadable, or has no matching entry and no rule produces it".to_string()],
            "a filter matching no producer output must still gate"
        );
    }

    #[test]
    fn missing_source_gate_uses_directory_wording_for_directory_shapes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("file.txt"), b"file").unwrap();
        for (input_expr, expected) in [
            (
                "{ path = \"missing_dir\" }",
                "rule 'u': input directory 'missing_dir' does not exist and no rule produces it",
            ),
            (
                "{ path = \"file.txt\" }",
                "rule 'u': input directory 'file.txt' does not exist and no rule produces it",
            ),
            (
                "[\"plain_missing/\"]",
                "rule 'u': input directory 'plain_missing/' does not exist and no rule produces it",
            ),
            (
                "[\"missing.txt\"]",
                "rule 'u': input 'missing.txt' does not exist and no rule produces it",
            ),
        ] {
            let config = config_with_rules(&format!(
                r#"
[workflow]
name = "directory-wording"
version = "1.0.0"
[[rules]]
name = "u"
input = {input_expr}
output = ["out.txt"]
shell = "printf ok > out.txt"
"#
            ));
            let wildcard_values = config_placeholder_values(&config.config);
            let dag = WorkflowDag::from_rules_with_config(&config.rules, &wildcard_values).unwrap();
            let order = dag.execution_order().unwrap();
            let findings = source_gate_call(
                &config,
                &dag,
                &order,
                dir.path(),
                dir.path(),
                &wildcard_values,
            );
            assert_eq!(findings, vec![expected.to_string()], "input={input_expr}");
        }
    }

    #[test]
    fn missing_source_lines_lists_rule_names_and_patterns() {
        let dir = tempfile::tempdir().unwrap();
        let (config, _dag, _order, wildcard_values) = source_gate_fixture(dir.path());
        let mut missing = HashSet::new();
        missing.insert("use".to_string());
        let lines = missing_source_lines(&missing, &config, dir.path(), &wildcard_values);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("use"), "{:?}", lines[0]);
        assert!(lines[0].contains("ext.txt"), "{:?}", lines[0]);
    }

    #[test]
    fn source_placeholder_quotes_paths_with_spaces() {
        // A `{source}` path containing spaces must survive the reference
        // build as ONE shell argument (issue #136 tier-2 audit — the raw
        // splice broke on spaces/metacharacters).
        let rendered =
            substitute_source_placeholder("STAR --genomeDir {source}", "refs/genome data/hg38");
        assert_eq!(rendered, "STAR --genomeDir 'refs/genome data/hg38'");
    }

    #[test]
    fn source_placeholder_escapes_embedded_quotes() {
        // POSIX-safe: an embedded quote closes and reopens the quoting
        // (the `'\''` idiom the environment wrapper also uses).
        let rendered = substitute_source_placeholder("--in {source}", "dir/we'ird");
        assert_eq!(rendered, "--in 'dir/we'\\''ird'");
    }

    #[test]
    fn source_placeholder_without_placeholder_is_unchanged() {
        let rendered = substitute_source_placeholder("echo built", "ignored");
        assert_eq!(rendered, "echo built");
    }

    #[test]
    fn known_modules_hint_names_the_empty_case() {
        // Dry-run must print the same explicit "(none — no [[include]]
        // modules)" hint `run` does instead of a trailing empty list
        // (issue #136 tier-2 audit).
        let empty: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        assert_eq!(
            known_modules_hint(&empty),
            "(none — no [[include]] modules)"
        );
        let mut map: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        map.insert("qc".to_string(), vec!["qc".to_string()]);
        assert_eq!(known_modules_hint(&map), "qc");
    }
}
