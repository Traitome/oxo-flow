//! Post-execution completion handling: workflow completion event, final counts narration,
//! report snapshot, provenance audit warnings, terminal hooks & webhooks,
//! failed & blocked rules summaries, output existence verification,
//! chunk & temporary file cleanup (tombstoning), pilot scaling projection & AI report,
//! and final JSON summary emission.

use super::*;
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::executor::checkpoint::CheckpointState;
use oxo_flow_core::wildcard;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

/// Map each deleted chunk path to the rule(s) that declare it as an output.
///
/// Transform chunks are engine-generated map-rule outputs; their paths may
/// carry `{config.*}`/fan-out placeholders on authored rules, so expand each
/// rule with the run's values plus its own instance bindings — the same
/// expansion the output manifest used when the entry was recorded.
fn chunk_owners(
    config: &WorkflowConfig,
    wildcard_values: &HashMap<String, String>,
    paths: &[String],
) -> BTreeMap<String, Vec<String>> {
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for rule in &config.rules {
        let mut scope = wildcard_values.clone();
        for (key, value) in config.instance_bindings(&rule.name) {
            scope.insert(key, value);
        }
        for output in rule.output.iter() {
            let expanded =
                oxo_flow_core::executor::checkpoint::expand_config_in_path(output, &scope);
            if paths.iter().any(|path| path == &expanded) {
                owners.entry(rule.name.clone()).or_default().push(expanded);
            }
        }
    }
    owners
}

/// Per-sweep candidate index for the end-of-run temporary sweep's
/// `output_pattern` consumer discovery (issue #1520 OPT-10; #844
/// semantics, unchanged).
///
/// The discovery it replaces re-expanded and re-scanned EVERY rule's
/// inputs for EVERY temporary producer — O(P × N × I)
/// [`expand_config_in_path`](oxo_flow_core::executor::checkpoint::expand_config_in_path)
/// calls plus a regex match each — and compiled
/// each producer's pattern from scratch. The index inverts the work:
///
/// * one pass expands every rule's inputs exactly once; `{`-bearing
///   templates drop out at build time (the matcher can never match them
///   — the same skip the brute scan applied per producer);
/// * distinct config-expanded patterns compile once (fan-out instances
///   of one template carry the same expanded pattern string);
/// * unique concrete inputs are kept sorted, so a producer binary-searches
///   the run of inputs that starts with its pattern's
///   [`literal prefix`](oxo_flow_core::wildcard::pattern_literal_prefix)
///   — everything the anchored regex could match must start there, and
///   only that run is regex-tested.
///
/// WHAT matches is exactly the brute scan's verdict: same
/// [`wildcard::pattern_to_regex`] compilation of the same config-expanded
/// pattern, same `is_match`, same producer self-exclusion. Only HOW
/// candidates are found changes. Built at sweep start, used by the sweep,
/// dropped when the sweep ends — no engine state outside the phase.
struct SweepConsumerIndex {
    /// Unique, sorted, config-expanded concrete input paths (no `{`).
    inputs: Vec<String>,
    /// Rule names consuming `inputs[i]`, parallel to `inputs` (a path
    /// declared by several rules lists all of them).
    owners: Vec<Vec<String>>,
    /// Distinct config-expanded pattern → compiled matcher. A producer
    /// whose expanded pattern is absent here (compile failed) contributes
    /// no structural consumers — the brute scan's `if let Ok(re)`
    /// fallback, preserved.
    matchers: HashMap<String, regex::Regex>,
}

impl SweepConsumerIndex {
    /// One pass over every rule's inputs plus one compile per distinct
    /// expanded `output_pattern`. `None` when no rule declares an
    /// `output_pattern`: the sweep then relies on DAG dependents alone
    /// and pays nothing (the historical common path).
    fn build(
        rules: &[oxo_flow_core::rule::Rule],
        wildcard_values: &HashMap<String, String>,
    ) -> Option<Self> {
        if !rules.iter().any(|rule| rule.output_pattern.is_some()) {
            return None;
        }
        let mut entries: Vec<(String, Vec<String>)> = Vec::new();
        let mut slot_of: HashMap<String, usize> = HashMap::new();
        for rule in rules {
            for input in rule.input.iter() {
                let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                    input,
                    wildcard_values,
                );
                if expanded.contains('{') {
                    continue;
                }
                match slot_of.get(expanded.as_str()) {
                    Some(&slot) => {
                        let owners = &mut entries[slot].1;
                        if !owners.iter().any(|owner| owner == &rule.name) {
                            owners.push(rule.name.clone());
                        }
                    }
                    None => {
                        slot_of.insert(expanded.clone(), entries.len());
                        entries.push((expanded, vec![rule.name.clone()]));
                    }
                }
            }
        }
        // Sorted unique inputs + the prefix binary search (query) are
        // what make the sweep linear in total inputs: a producer visits
        // only the contiguous run of paths carrying its literal prefix.
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let (inputs, owners): (Vec<String>, Vec<Vec<String>>) = entries.into_iter().unzip();
        let mut matchers = HashMap::new();
        for pattern in rules.iter().filter_map(|rule| rule.output_pattern.as_ref()) {
            let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                pattern,
                wildcard_values,
            );
            if matchers.contains_key(&expanded) {
                continue;
            }
            if let Ok(re) = wildcard::pattern_to_regex(&expanded) {
                matchers.insert(expanded, re);
            }
        }
        Some(Self {
            inputs,
            owners,
            matchers,
        })
    }

    /// The producer's structural consumers (issue #844): every rule
    /// owning a concrete input that the producer's config-expanded
    /// pattern matches. `None` when the expanded pattern failed to
    /// compile — the brute scan contributed nothing in that case either.
    fn pattern_consumers(
        &self,
        rule_name: &str,
        expanded_pattern: &str,
    ) -> Option<HashSet<String>> {
        let re = self.matchers.get(expanded_pattern)?;
        let prefix = oxo_flow_core::wildcard::pattern_literal_prefix(expanded_pattern);
        let start = self.inputs.partition_point(|input| input.as_str() < prefix);
        let mut consumers = HashSet::new();
        for slot in start..self.inputs.len() {
            let input = &self.inputs[slot];
            if !input.starts_with(prefix) {
                break;
            }
            if re.is_match(input) {
                for owner in &self.owners[slot] {
                    if owner != rule_name {
                        consumers.insert(owner.clone());
                    }
                }
            }
        }
        Some(consumers)
    }
}

/// Contextual state needed to finalize workflow execution and produce post-run summaries.
pub(crate) struct CompletionContext<'a> {
    pub run_started: std::time::Instant,
    pub success_count: usize,
    pub fail_count: usize,
    pub non_required_fail_count: usize,
    pub skipped_count: usize,
    /// Rule child processes actually spawned by this pass (issue #1562).
    /// Cache-restored successes count toward `success_count` but not here.
    pub executed_count: usize,
    pub checkpoint: &'a mut CheckpointState,
    pub checkpoint_path: &'a Path,
    pub failures: &'a [(String, String)],
    pub blocked: &'a [(String, String)],
    pub workflow: &'a Path,
    pub workdir_actual: &'a Path,
    pub tmp_dir_resolved: Option<&'a Path>,
    pub run_log: &'a SharedRunLog,
    pub no_report_snapshot: bool,
    pub provenance: bool,
    pub provenance_recorded: usize,
    pub config: &'a WorkflowConfig,
    pub order: &'a [String],
    pub wildcard_values: &'a HashMap<String, String>,
    pub disk_thresholds: Option<(u64, u64)>,
    pub dag: &'a WorkflowDag,
    pub samples_filter: &'a [String],
    /// Review F3 (#1400): the latched cost-budget stop, when the run reached
    /// normal completion while over the declared cap (the last settle pushed
    /// the accrual past it, leaving nothing stranded). The abort path never
    /// reaches completion; here the breach is attached to the summary — the
    /// status stays `completed`/`failed` by the run's own counts, but the
    /// `cost_budget` detail makes the cap breach impossible to miss.
    ///
    /// Issue #1837: also carries the `on_unknown = "report"` unknown-accrual
    /// residual (see [`oxo_flow_core::cost_budget::CostAccrual::reports_unknown_residual`]) — same
    /// attachment, different (non-breach) console wording, selected by
    /// [`oxo_flow_core::cost_budget::CostAccrual::must_stop`].
    pub cost_breach: Option<oxo_flow_core::cost_budget::CostAccrual>,
    pub json_summary: &'a mut RunJsonSummary,
}

/// Print the failed/blocked rules listing, grouped under module headers when
/// the workflow declares modules (issue #887). `symbol` and `detail`
/// differentiate the two shapes — `✗ <name> — <reason>` vs
/// `⊘ <name> — depends on '<dep>'` — while the module-group scaffolding and
/// the flat fallback stay identical.
pub(crate) fn list_rules_by_module(
    entries: &[(String, String)],
    module_rules: &HashMap<String, Vec<String>>,
    run_log: &SharedRunLog,
    (symbol, detail): (&str, &dyn Fn(&str) -> String),
) {
    let names: Vec<&str> = entries.iter().map(|(name, _)| name.as_str()).collect();
    // Color by symbol identity — ✗ failures print red, ⊘ blocked rules
    // print yellow — identically in the grouped and flat branches.
    let colored_symbol = if symbol == "✗" {
        symbol.red().to_string()
    } else {
        symbol.yellow().to_string()
    };
    let Some(groups) = module_groups_for_rules(&names, module_rules) else {
        for (name, detail_text) in entries {
            progress_narrate(
                format_args!(
                    "  {} {} — {}",
                    colored_symbol,
                    name.bold(),
                    detail(detail_text)
                ),
                run_log,
            );
        }
        return;
    };
    for (group, members) in &groups {
        progress_narrate(
            format_args!("  {} ({}):", run_group_title(*group).bold(), members.len()),
            run_log,
        );
        for name in members {
            if let Some((_, detail_text)) = entries.iter().find(|(n, _)| n == name) {
                progress_narrate(
                    format_args!(
                        "    {} {} — {}",
                        colored_symbol,
                        name.bold(),
                        detail(detail_text)
                    ),
                    run_log,
                );
            }
        }
    }
}

/// Print the failed and blocked rules listing shared by the keep-going
/// completion summary and the fail-fast abort summary (issue #1588 defect 4).
/// The abort path must surface the same document so failure attribution
/// entries (`not instantiated — output_pattern producer 'X' failed`) reach
/// the operator on both paths.
pub(crate) fn narrate_failure_summary(
    failures: &[(String, String)],
    blocked: &[(String, String)],
    module_rules: &HashMap<String, Vec<String>>,
    run_log: &SharedRunLog,
) {
    if !failures.is_empty() {
        progress_narrate(format_args!("\n{}", "Failed rules:".bold().red()), run_log);
        list_rules_by_module(
            failures,
            module_rules,
            run_log,
            ("✗", &|reason: &str| reason.to_string()),
        );
    }

    // Blocked rules did not run and produced no outputs. Listing them keeps the
    // fallout of a failure visible without disguising it as a genuine failure.
    if !blocked.is_empty() {
        progress_narrate(
            format_args!("\n{}", "Blocked rules (did not run):".bold().yellow()),
            run_log,
        );
        list_rules_by_module(
            blocked,
            module_rules,
            run_log,
            ("⊘", &blocked_detail_display),
        );
    }
}

/// Executes all post-loop completion tasks and returns the final workflow execution Result.
pub(crate) async fn handle_run_completion(ctx: CompletionContext<'_>) -> anyhow::Result<()> {
    emit_execution_event(oxo_flow_core::executor::ExecutionEvent::WorkflowCompleted {
        total_duration_ms: ctx.run_started.elapsed().as_millis() as u64,
        succeeded: ctx.success_count,
        failed: ctx.fail_count,
        skipped: ctx.skipped_count,
    });

    // Attribute the pass to the host that actually executed work (issue
    // #1562). An all-skipped pass preserves the checkpoint's origin host, so
    // reading/resuming a finished run elsewhere never rewrites its
    // provenance.
    if ctx.executed_count > 0 {
        record_executing_host(ctx.checkpoint);
    }

    // Final checkpoint flush (issue #1520 OPT-03 stage 2): terminal records
    // buffer in memory under the debounced-save protocol, so the run's LAST
    // durable write happens here — before the report snapshot reads the
    // state and before the process can exit. Gated on dirty so an
    // already-flushed state (e.g. the all-skipped rerun, whose pre-skip
    // round save is its last write) pays nothing.
    if ctx.checkpoint.dirty_count() > 0
        && let Err(e) = ctx.checkpoint.save_to_file(ctx.checkpoint_path)
    {
        tracing::warn!(error = %e, "failed to write the final checkpoint save");
        progress_narrate(
            format_args!(
                "  {} final checkpoint save failed: {e} (resume re-runs unrecorded rules)",
                "⚠".yellow()
            ),
            ctx.run_log,
        );
    }
    let counts = RunCounts {
        succeeded: ctx.success_count,
        skipped: ctx.skipped_count,
        failed: ctx.fail_count,
        non_required_failed: ctx.non_required_fail_count,
        blocked: ctx.blocked.len(),
    };
    progress_narrate(
        format_args!("\n{} {}", "Done:".bold(), human_counts_body(&counts)),
        ctx.run_log,
    );

    // Automatic report snapshot (issue #83 P1-14): capture the final
    // checkpoint as a JSON report plus an index.json entry. One call site
    // covers every terminal path of the run loop (and resume, which shares
    // this summary via run_command); dry-run never reaches here. Snapshot
    // errors are warnings — a reporting hiccup must never fail the run.
    if !ctx.no_report_snapshot
        && let Err(e) = crate::commands::output::snapshot_report(
            ctx.workflow,
            ctx.workdir_actual,
            ctx.checkpoint,
        )
    {
        progress_narrate(
            format_args!("  {} Report snapshot failed: {e}", "⚠".yellow()),
            ctx.run_log,
        );
    }

    // --provenance recorded nothing: say so loudly. The historical failure
    // mode was silent — the user asked for tracking, got an empty checksum
    // map, and `provenance verify` later reported "Run with --provenance"
    // after they had done exactly that (issue #276).
    if ctx.provenance && ctx.provenance_recorded == 0 {
        progress_narrate(
            format_args!(
                "  {} --provenance recorded 0 checksums — no literal outputs completed \
                 (templated or wildcard outputs are tracked per instance only after fan-out); \
                 'provenance verify' will find nothing to check",
                "⚠".yellow()
            ),
            ctx.run_log,
        );
    }

    // Workflow-level terminal hooks (issue #227 item 1): on_complete /
    // on_error fire on every terminal path of the run loop, and the
    // configured `[webhook]` endpoint receives the matching event.
    run_terminal_hook(
        ctx.config,
        ctx.workdir_actual,
        ctx.tmp_dir_resolved,
        ctx.success_count,
        ctx.fail_count,
        ctx.skipped_count,
    )
    .await;
    notify_webhook(
        ctx.config,
        if ctx.fail_count > 0 {
            oxo_flow_core::webhook::WebhookEvent::WorkflowFailed
        } else {
            oxo_flow_core::webhook::WebhookEvent::WorkflowCompleted
        },
        Some((ctx.success_count, ctx.fail_count, ctx.skipped_count)),
    )
    .await;

    // With --keep-going, execution continues past failures, so list every failed
    // rule (and why) in one place rather than making the user hunt for them.
    // Issue #887: with modules, failures and blocked rules group under the
    // same module headers as the plan listing; the flat per-line shapes are
    // unchanged (web SSE / report tooling parse these lines).
    narrate_failure_summary(
        ctx.failures,
        ctx.blocked,
        &ctx.config.module_rules,
        ctx.run_log,
    );

    // Verify output files exist for completed rules
    if ctx.success_count > 0 {
        let mut missing_outputs = Vec::new();
        let mut verified = 0usize;
        let mut total_size: u64 = 0;
        for rule_name in ctx.order {
            if ctx.checkpoint.is_completed(rule_name)
                && let Some(rule) = ctx.config.get_rule(rule_name)
            {
                for output in &rule.output {
                    if !output.contains('{') {
                        let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                            output,
                            ctx.wildcard_values,
                        );
                        let resolved = ctx.workdir_actual.join(&expanded);
                        if resolved.exists() {
                            verified += 1;
                            if let Ok(meta) = std::fs::metadata(&resolved) {
                                total_size += meta.len();
                            }
                        } else if !ctx.workdir_actual.join(output).exists() {
                            missing_outputs.push(format!("  {}: {}", rule_name, output));
                        } else {
                            // Reachable only for outputs whose resolved form
                            // differs from the workdir-relative form (e.g. a
                            // literal `{...}` template that never expanded but
                            // exists verbatim) — count it as present rather
                            // than double-report a file that is there.
                            verified += 1;
                        }
                    }
                }
            }
        }
        if verified > 0 {
            let size_str = if total_size > 1_073_741_824 {
                format!("{:.1}GB", total_size as f64 / 1_073_741_824.0)
            } else if total_size > 1_048_576 {
                format!("{:.1}MB", total_size as f64 / 1_048_576.0)
            } else {
                format!("{}B", total_size)
            };
            progress_narrate(
                format_args!(
                    "{} {} output files verified ({} total)",
                    "✓".green(),
                    verified,
                    size_str
                ),
                ctx.run_log,
            );
        }
        if !missing_outputs.is_empty() {
            progress_narrate(
                format_args!(
                    "{} {} were not found:",
                    "⚠".yellow(),
                    oxo_flow_core::plural(missing_outputs.len(), "output file", "output files")
                ),
                ctx.run_log,
            );
            for m in &missing_outputs {
                progress_narrate(format_args!("{}", m.dimmed()), ctx.run_log);
            }
        }
    }

    // Transform chunk cleanup (transform.cleanup = true): delete the chunk
    // inputs of completed combine rules once the whole run has finished
    // successfully. Deferred to here (instead of per-rule success) so that
    // a failed run keeps its chunks for debugging, and a resumed run never
    // regenerates chunks while the combine stays pre-skipped (which would
    // orphan the freshly created chunk files).
    if ctx.fail_count == 0 {
        // Not gated by the #893 disk floor below: chunk inputs are small
        // scratch files, and deleting them regardless of free space prevents
        // unbounded accumulation between runs.
        for rule in &ctx.config.rules {
            if rule.cleanup_chunks && ctx.checkpoint.is_completed(&rule.name) {
                // Migrate the chunk checksums BEFORE deleting the files
                // (issue #315 F2): a checkpoint that lists already-deleted
                // files as ordinary outputs would be an audit-trail lie —
                // verify would report them missing. If the migration
                // cannot be persisted, keep the files and skip the
                // deletion entirely.
                //
                // Checksums only exist under `--provenance`. With no
                // recorded checksum there is nothing that can lie, so the
                // deletion proceeds without a persistence round-trip
                // (issue #324 F-2) — previously the empty migration made
                // cleanup a silent no-op on every default run.
                let mut migrated: Vec<String> = Vec::new();
                let chunk_paths: Vec<String> =
                    rule.input.iter().map(|chunk| chunk.to_string()).collect();
                for chunk in &chunk_paths {
                    if let Some(sha) = ctx.checkpoint.checksums.remove(chunk) {
                        ctx.checkpoint.record_cleaned_checksum(chunk, sha);
                        migrated.push(chunk.clone());
                    }
                }
                // Issue #1426 LOW-4: the chunks about to be deleted are the
                // OUTPUTS of a different producer rule, so their manifest
                // entries must be cleared by path across every rule — a
                // stale entry would make a later strict resume report the
                // engine-managed intermediate missing and re-run its
                // producer. Persisted in the same save as the checksum
                // migration (and restored on failure).
                let manifest_rollback = ctx.checkpoint.take_output_manifest_paths(&chunk_paths);
                // The deleted chunks are also tombstoned on their owning map
                // rules, exactly like `temporary` outputs: a later run must
                // treat "deleted by design" as settled (skip while the
                // combine stays completed) and regenerate them lazily through
                // `cascade_up_tombstoned` when the combine needs them again.
                // Without this marker a strict resume would see a producer
                // with no manifest/outputs and re-run it (and, via the
                // MEDIUM-3 downstream cascade, the combine) on every run.
                let owner_tombstones = chunk_owners(ctx.config, ctx.wildcard_values, &chunk_paths);
                let mut tombstone_rollback: Vec<(String, Option<Vec<String>>)> = Vec::new();
                for owner in owner_tombstones.keys() {
                    tombstone_rollback
                        .push((owner.clone(), ctx.checkpoint.tombstones.get(owner).cloned()));
                }
                for (owner, paths) in &owner_tombstones {
                    let entry = ctx.checkpoint.tombstones.entry(owner.clone()).or_default();
                    for path in paths {
                        if !entry.contains(path) {
                            entry.push(path.clone());
                        }
                    }
                }
                if (!migrated.is_empty()
                    || !manifest_rollback.is_empty()
                    || !owner_tombstones.is_empty())
                    && let Err(e) = ctx.checkpoint.save_to_file(ctx.checkpoint_path)
                {
                    tracing::warn!(
                        error = %e,
                        "failed to persist chunk migration — keeping chunk files"
                    );
                    // Roll the in-memory state back so a later save (e.g.
                    // tombstoning) does not persist the migration without
                    // the deletion.
                    for path in &migrated {
                        if let Some(sha) = ctx.checkpoint.cleaned_checksums.remove(path) {
                            ctx.checkpoint.checksums.insert(path.clone(), sha);
                        }
                    }
                    ctx.checkpoint.restore_output_manifests(manifest_rollback);
                    for (owner, previous) in tombstone_rollback {
                        match previous {
                            Some(paths) => {
                                ctx.checkpoint.tombstones.insert(owner, paths);
                            }
                            None => {
                                ctx.checkpoint.tombstones.remove(&owner);
                            }
                        }
                    }
                    continue;
                }
                oxo_flow_core::executor::checkpoint::cleanup_transform_chunks(
                    rule,
                    ctx.workdir_actual,
                )
                .await;
            }
        }

        // Temporary rules: after a FULLY successful run, delete their
        // outputs once every dependent is complete and record a tombstone.
        // A future run regenerates them via cascade-up (missing inputs
        // re-run the completed producer). Leaf rules keep their outputs.
        // #893: when `[engine]` disk thresholds are configured, the sweep
        // only fires under the SAME free-space floor as the mid-run
        // reclaim — with disk comfortable, temporary outputs are kept so
        // dependent runs skip their producers instead of re-materializing
        // them every time. Without `[engine]`, the historical unconditional
        // sweep applies.
        let sweep_outputs = match endofrun_prune_decision(
            oxo_flow_core::scheduler::check_available_disk_mb(ctx.workdir_actual),
            ctx.disk_thresholds,
        ) {
            EndOfRunPruneDecision::Skip {
                free_mb,
                reclaim_mb,
            } => {
                diagnostic_narrate(
                    format_args!(
                        "ℹ free space {free_mb}MB ≥ reclaim_free_disk {reclaim_mb}MB — temporary outputs kept (disk pressure alone triggers re-materialization; remove the [engine] thresholds to always prune)"
                    ),
                    Some(ctx.run_log),
                );
                false
            }
            EndOfRunPruneDecision::KeepOnUnknown => {
                diagnostic_narrate(
                    format_args!(
                        "ℹ free space unavailable on this platform — temporary outputs kept as a precaution ([engine] thresholds are set)"
                    ),
                    Some(ctx.run_log),
                );
                false
            }
            EndOfRunPruneDecision::Sweep => true,
        };
        let mut new_tombstones: Vec<(String, Vec<String>)> = Vec::new();
        // OPT-10 (issue #1520): the sweep is a delimited one-shot phase —
        // time it as a whole (gate → discovery → tombstone persistence →
        // deletion) and emit one structured event so the bench-execution
        // harness can isolate the end-of-run phase from total wall time.
        let sweep_started = std::time::Instant::now();
        let mut sweep_temporary_candidates = 0usize;
        let mut sweep_pattern_producers = 0usize;
        let mut sweep_discovery = std::time::Duration::ZERO;
        let sweep_rule_count = ctx.config.rules.len();
        // OPT-10 (issue #1520): the discovery index is built ONCE per
        // sweep — one pass over every rule's inputs — instead of
        // re-expanding and re-scanning the whole workflow for every
        // `output_pattern` producer. `None` = no pattern producers; the
        // sweep runs on DAG dependents alone exactly as before.
        let sweep_index = SweepConsumerIndex::build(&ctx.config.rules, ctx.wildcard_values);
        for rule in &ctx.config.rules {
            if !sweep_outputs || !rule.temporary || !ctx.checkpoint.is_completed(&rule.name) {
                continue;
            }
            sweep_temporary_candidates += 1;
            if rule.output_pattern.is_some() {
                sweep_pattern_producers += 1;
            }
            let discovery_started = std::time::Instant::now();
            // #843: mid-run reclamation may already have tombstoned this
            // rule — re-deleting would double-unlink. Skip only while the
            // reclaimed outputs are genuinely gone; a tombstoned rule whose
            // outputs are back on disk (restored by hand) must be
            // re-deleted and its tombstone refreshed. Regeneration clears
            // the tombstone at execution time (mark_completed site).
            if ctx
                .checkpoint
                .tombstones
                .get(&rule.name)
                .is_some_and(|paths| paths.iter().all(|p| !ctx.workdir_actual.join(p).exists()))
            {
                continue;
            }
            let dependents = ctx.dag.dependents(&rule.name).unwrap_or_default();
            // Issue #844: output_pattern producers register no DAG edges by
            // design (dag.rs excludes pattern-claimed outputs from template
            // matching), so `dependents` alone misclassifies them as leaves.
            // Detect consumers structurally instead: compile the producer's
            // config-expanded output_pattern and match every other rule's
            // config-expanded input paths against it. Consumer instantiation
            // bakes instance inputs ("chunks/1.txt"), which match
            // `^chunks/(?P<i>\S+)\.txt$`; consumer TEMPLATES still carry a
            // `{` placeholder and are skipped so they cannot falsely match.
            // OPT-10: the SAME matcher (#844 semantics, byte-for-byte the
            // same verdict) runs against the per-sweep candidate index —
            // pre-expanded inputs, compiled-once patterns, prefix-narrowed
            // candidate runs — instead of re-scanning every rule here.
            let mut consumers: HashSet<String> = dependents.iter().cloned().collect();
            if let Some(pattern) = &rule.output_pattern {
                let expanded_pattern = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                    pattern,
                    ctx.wildcard_values,
                );
                if let Some(pattern_consumers) = sweep_index
                    .as_ref()
                    .and_then(|index| index.pattern_consumers(&rule.name, &expanded_pattern))
                {
                    consumers.extend(pattern_consumers);
                }
            }
            sweep_discovery += discovery_started.elapsed();
            if consumers.is_empty() {
                progress_narrate(
                    format_args!(
                        "  {} temporary rule '{}' is a leaf — outputs kept",
                        "ℹ".dimmed(),
                        rule.name
                    ),
                    ctx.run_log,
                );
                continue;
            }
            if !consumers.iter().all(|d| ctx.checkpoint.is_completed(d)) {
                let pending: Vec<&str> = consumers
                    .iter()
                    .filter(|d| !ctx.checkpoint.is_completed(d))
                    .map(String::as_str)
                    .collect();
                diagnostic_narrate(
                    format_args!(
                        "  {} temporary rule '{}' kept: dependents not complete yet ({})",
                        "!".yellow(),
                        rule.name,
                        pending.join(", ")
                    ),
                    Some(ctx.run_log),
                );
                continue;
            }
            let mut deleted = Vec::new();
            // Compile protection patterns once for every output this sweep
            // may delete (issue #1670).
            let protected_patterns =
                oxo_flow_core::executor::output_invalidation::compiled_protected_patterns(
                    rule,
                    ctx.wildcard_values,
                );
            // Output patterns that still contain `{` after config
            // expansion and resolved to no concrete instance path
            // (issue #844 diagnostic) — collected during the loop below
            // so a pattern that DID expand is never falsely reported.
            let mut skipped: Vec<String> = Vec::new();
            // Instance bindings recorded for this producer template by the
            // output_pattern discovery pass (issue #844): template → one
            // combo per completed instance. Empty for plain [[values]]/
            // [[pairs]] fan-outs (their instances run under their own names
            // and expand their outputs at plan time) and for legacy
            // checkpoints.
            let template = ctx.config.output_pattern_template_of(&rule.name);
            let domains = template
                .as_deref()
                .and_then(|t| ctx.checkpoint.output_pattern_domains.get(t))
                .cloned()
                .unwrap_or_default();
            // #844: an output_pattern producer has an EMPTY `output` list —
            // the pattern itself is the deletion target, expanded per
            // recorded instance combo in the loop below. Chain it in so the
            // same expansion logic covers both declaration styles.
            for output in rule.output.iter().chain(rule.output_pattern.iter()) {
                let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                    output,
                    ctx.wildcard_values,
                );
                if !expanded.contains('{') {
                    if protected_patterns
                        .iter()
                        .any(|pattern| pattern.matches(&expanded))
                    {
                        // #843: protected outputs are user-declared
                        // keep-forever files — the same gate reclamation
                        // applies, so the sweep must not delete what the
                        // monitor wouldn't.
                        continue;
                    }
                    deleted.push(expanded);
                    continue;
                }
                // #844: a pattern-level path still containing `{` after
                // config expansion is a wildcard output (e.g. per-sample
                // BAMs). Delete only the concrete instance paths that
                // actually ran — expand every recorded combo, never the
                // pattern itself.
                let mut resolved_any = false;
                for combo in &domains {
                    let instance = wildcard::expand_pattern(&expanded, combo)
                        .unwrap_or_else(|_| expanded.clone());
                    if instance.contains('{') {
                        continue;
                    }
                    resolved_any = true;
                    if protected_patterns
                        .iter()
                        .any(|pattern| pattern.matches(&instance))
                    {
                        continue;
                    }
                    if !deleted.contains(&instance) {
                        deleted.push(instance);
                    }
                }
                if !resolved_any {
                    // Expansion failure only — instances that resolved but
                    // matched `protected_output` are intentionally kept,
                    // not skipped.
                    if domains.is_empty() {
                        skipped.push(format!(
                            "{output} (no recorded instance bindings — legacy checkpoint or non-output_pattern fan-out; use `oxo-flow clean`)"
                        ));
                    } else {
                        skipped.push(format!(
                            "{expanded} (wildcard did not resolve against recorded combos)"
                        ));
                    }
                }
            }
            if !skipped.is_empty() {
                // Diagnostic (issue #844): a silent no-op is the worst
                // outcome — name the rule and the patterns that could not
                // be expanded to instance paths.
                diagnostic_narrate(
                    format_args!(
                        "  {} temporary wildcard outputs of '{}' left in place: instance paths could not be expanded: {}",
                        "!".yellow(),
                        rule.name,
                        skipped.join("; ")
                    ),
                    Some(ctx.run_log),
                );
            }
            if !deleted.is_empty() {
                new_tombstones.push((rule.name.clone(), deleted));
            }
        }
        if !new_tombstones.is_empty() {
            // Same audit rule as chunk cleanup (issue #315 F2): persist
            // tombstones + the cleaned migration BEFORE deleting, and skip
            // the deletion when the persistence fails.
            let mut rollback: Vec<String> = Vec::new();
            // Issue #1426: snapshot each rule's manifest so the tombstoned
            // outputs' entries can be dropped atomically with the tombstone
            // (and restored if persistence fails).
            let mut manifest_rollback: Vec<(
                String,
                Option<oxo_flow_core::executor::checkpoint::OutputManifest>,
            )> = Vec::new();
            for (rule, paths) in &new_tombstones {
                ctx.checkpoint
                    .tombstones
                    .insert(rule.clone(), paths.clone());
                for path in paths {
                    if let Some(sha) = ctx.checkpoint.checksums.remove(path) {
                        ctx.checkpoint.record_cleaned_checksum(path, sha);
                        rollback.push(path.clone());
                    }
                }
                manifest_rollback.push((
                    rule.clone(),
                    ctx.checkpoint.output_manifests.get(rule).cloned(),
                ));
                ctx.checkpoint.clear_output_manifest_paths(rule, paths);
            }
            if let Err(e) = ctx.checkpoint.save_to_file(ctx.checkpoint_path) {
                tracing::warn!(
                    error = %e,
                    "failed to persist tombstone migration — keeping temporary outputs"
                );
                for (rule, _) in &new_tombstones {
                    ctx.checkpoint.tombstones.remove(rule);
                }
                for (rule, manifest) in manifest_rollback {
                    match manifest {
                        Some(manifest) => {
                            ctx.checkpoint.output_manifests.insert(rule, manifest);
                        }
                        None => {
                            ctx.checkpoint.output_manifests.remove(&rule);
                        }
                    }
                }
                for path in &rollback {
                    if let Some(sha) = ctx.checkpoint.cleaned_checksums.remove(path) {
                        ctx.checkpoint.checksums.insert(path.clone(), sha);
                    }
                }
            } else {
                for (rule, paths) in &new_tombstones {
                    for expanded in paths {
                        let resolved = ctx.workdir_actual.join(expanded);
                        // Symlink-aware classification (review): a symlink is
                        // always unlinked as the link itself — never the
                        // bytes it points at.
                        let _ = match std::fs::symlink_metadata(&resolved) {
                            Ok(md) if md.file_type().is_symlink() => {
                                std::fs::remove_file(&resolved)
                            }
                            Ok(md) if md.is_dir() => std::fs::remove_dir_all(&resolved),
                            Ok(_) => std::fs::remove_file(&resolved),
                            Err(_) => Ok(()),
                        };
                    }
                    progress_narrate(
                        format_args!(
                            "  {} temporary outputs deleted for '{}' ({}, regenerated on demand)",
                            "⊘".dimmed(),
                            rule,
                            oxo_flow_core::plural(paths.len(), "file", "files")
                        ),
                        ctx.run_log,
                    );
                }
            }
        }
        emit_execution_event(oxo_flow_core::executor::ExecutionEvent::EndOfRunSweep {
            duration_ms: sweep_started.elapsed().as_millis() as u64,
            discovery_ms: sweep_discovery.as_millis() as u64,
            rules: sweep_rule_count,
            temporary_candidates: sweep_temporary_candidates,
            pattern_producers: sweep_pattern_producers,
            tombstones: new_tombstones.len(),
        });
    }

    // Pilot summary: after a --samples subset run, report what the pilot
    // implies for the full cohort (simple linear projection). With [ai]
    // enabled, append a plain-language interpretation.
    if !ctx.samples_filter.is_empty() {
        let pilot_count = oxo_flow_core::scientific_preflight::count_samples(ctx.config);
        // Secondary parse for the pilot projection: the run already emitted
        // the duplicate-owner warning at setup (issue #1678).
        let total_count = WorkflowConfig::from_file_without_duplicate_owner_warning(ctx.workflow)
            .map(|c| oxo_flow_core::scientific_preflight::count_samples(&c))
            .unwrap_or(pilot_count);
        let elapsed = ctx.run_started.elapsed();
        let elapsed_secs = elapsed.as_secs_f64();
        let per_sample = if pilot_count > 0 {
            elapsed_secs / pilot_count as f64
        } else {
            0.0
        };
        let projected_secs = per_sample * total_count as f64;

        progress_narrate(
            format_args!("\n{}", "Pilot summary:".bold().cyan()),
            ctx.run_log,
        );
        progress_narrate(
            format_args!(
                "  Samples: {}/{} (pilot) | Wall time: {:.1}s | Per-sample: {:.1}s | Projected full run: ~{:.0}s",
                pilot_count, total_count, elapsed_secs, per_sample, projected_secs
            ),
            ctx.run_log,
        );
        let scientific =
            oxo_flow_core::scientific_preflight::analyze_scientific_constraints(ctx.config);
        if !scientific.is_empty() {
            // Issue #441: in the run's post-expansion config each template
            // appears once per sample instance, so a 1-template finding
            // printed as "3 finding(s)" for a 3-sample pilot. Group by the
            // finding's content — identical (code, message, suggestion)
            // across instances is ONE distinct finding with M instances.
            type WarningGroup<'a> = (
                (&'a str, &'a str, &'a str),
                Vec<&'a oxo_flow_core::scientific_preflight::ScientificWarning>,
            );
            let mut distinct: Vec<WarningGroup> = Vec::new();
            for w in &scientific {
                let key = (w.code.as_str(), w.message.as_str(), w.suggestion.as_str());
                match distinct.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, group)) => group.push(w),
                    None => distinct.push((key, vec![w])),
                }
            }
            progress_narrate(
                format_args!(
                    "  {} ({} across sample rules) — see 'oxo-flow dry-run --samples ...'",
                    oxo_flow_core::plural(
                        distinct.len(),
                        "distinct scientific preflight finding",
                        "distinct scientific preflight findings"
                    ),
                    oxo_flow_core::plural(scientific.len(), "instance", "instances")
                ),
                ctx.run_log,
            );
            for (key, group) in &distinct {
                progress_narrate(
                    format_args!("    ⚠ [{}] {} (×{})", key.0, group[0].rule, group.len()),
                    ctx.run_log,
                );
            }
        }

        // AI interpretation when the workflow opts in via [ai].enabled.
        if let Some(provider) =
            crate::commands::ai_template::try_resolve_ai(Some(ctx.workflow), false)
        {
            let warnings_text = scientific
                .iter()
                .map(|w| format!("- [{}] {}: {}", w.code, w.rule, w.message))
                .collect::<Vec<_>>()
                .join("\n");
            let prompt = format!(
                "A pilot run of {} out of {} completed in {:.1}s ({} succeeded, {} failed).\n\
                 Per-sample wall time: {:.1}s; projected full run: ~{:.0}s.\n\
                 Scientific preflight findings:\n{}\n\n\
                 Write a short pilot report (3-5 sentences): whether the pilot results are\n\
                 healthy, whether scaling up is advisable, and what to fix first.",
                oxo_flow_core::plural(pilot_count, "sample", "samples"),
                total_count,
                elapsed_secs,
                ctx.success_count,
                ctx.fail_count,
                per_sample,
                projected_secs,
                if warnings_text.is_empty() {
                    "none"
                } else {
                    &warnings_text
                }
            );
            match provider
                .chat(
                    "You are a bioinformatics workflow consultant summarizing a pilot run.",
                    &prompt,
                )
                .await
            {
                Ok(response) => {
                    progress_narrate(format_args!(""), ctx.run_log);
                    progress_narrate(
                        format_args!("{}", "Pilot report (AI):".bold().green()),
                        ctx.run_log,
                    );
                    progress_narrate(format_args!("{response}"), ctx.run_log);
                }
                Err(e) => {
                    progress_narrate(format_args!("  AI pilot report failed: {e}"), ctx.run_log)
                }
            }
        }
    }

    // Review F3 (#1400): the run ended over its declared cap with every rule
    // terminal — nothing was stranded, so no abort fired. The breach must
    // never be silent: attach the structured detail (final accrual, recomputed
    // by the gate from the settled checkpoint) and say so loudly. The status
    // and exit contract stay governed by the run's own counts, mirroring the
    // cluster path's terminal-breach handling.
    //
    // Issue #1837: the same field also carries an `on_unknown = "report"`
    // unknown-accrual residual — the run was allowed to continue and its
    // final accrual is still unknown. That is not a breach (`must_stop()` is
    // false), so it gets its own wording: the unbounded residual is surfaced
    // in the summary and console instead of living only in the ledger.
    if let Some(accrual) = &ctx.cost_breach {
        ctx.json_summary
            .set_cost_budget(crate::commands::run::cost_budget_detail(accrual, &[]));
        if accrual.must_stop() {
            progress_narrate(
                format_args!(
                    "\n{} the run finished while exceeding the declared [resource_budget] \
                     max_cost cap: accrued {} against the cap of {} {} — every rule settled, \
                     so nothing was killed, but the cap was breached (see the `cost_budget` \
                     field of the --json summary).",
                    "Cost budget:".red().bold(),
                    accrual
                        .accrued
                        .map(|v| format!("{v:.6} {}", accrual.currency))
                        .unwrap_or_else(|| "unknown".to_string()),
                    accrual.limit,
                    accrual.currency
                ),
                ctx.run_log,
            );
        } else {
            progress_narrate(
                format_args!(
                    "\n{} {}",
                    "Cost budget:".yellow().bold(),
                    crate::commands::run::cost_residual_message(accrual)
                ),
                ctx.run_log,
            );
        }
    }

    // Issue #1625: runtime output_pattern instantiation can add W047
    // plan_warnings after the last scheduler-loop refresh; make the terminal
    // document reflect the final config on completion and failure alike.
    ctx.json_summary
        .set_plan_warnings(ctx.config.plan_warnings.clone());

    // JSON output mode (issue #142 H6): the summary is emitted on EVERY
    // path — completed, failed, and aborted — so `--json` consumers can
    // rely on the document regardless of how the run ended.
    ctx.json_summary.emit(
        if ctx.fail_count > 0 {
            "failed"
        } else {
            "completed"
        },
        &RunCounts {
            succeeded: ctx.success_count,
            skipped: ctx.skipped_count,
            failed: ctx.fail_count,
            non_required_failed: ctx.non_required_fail_count,
            blocked: ctx.blocked.len(),
        },
        rule_resource_rows(ctx.checkpoint),
    );

    // The verdict is independent of --keep-going (issue #133): keep-going
    // changes SCHEDULING (failures don't stop the run), never the verdict —
    // a run with required failures exits non-zero so scripts and the web
    // delegator (which classifies by exit code) see the truth.
    // `required = false` failures keep exit 0 (issue #99 B2).
    if ctx.fail_count > 0 {
        return Err(anyhow::anyhow!("workflow execution failed"));
    }

    Ok(())
}

#[cfg(test)]
mod sweep_consumer_index_tests {
    //! OPT-10 (issue #1520) differential coverage: the index-backed
    //! consumer discovery must return EXACTLY the pre-OPT-10 brute-force
    //! scan's set for every producer — the #844 matcher semantics are
    //! unchanged, only candidate discovery is indexed. The brute-force
    //! oracle below is the pre-change algorithm kept verbatim; the
    //! randomized corpus (seeded, no external rng) compares both
    //! implementations rule by rule so an index shortcut that skipped a
    //! real match would fail here.

    use super::*;
    use oxo_flow_core::rule::Rule;

    fn config_from(toml_text: &str) -> WorkflowConfig {
        let mut config: WorkflowConfig =
            toml::from_str(toml_text).expect("test workflow must parse");
        config
            .expand_wildcards()
            .expect("test workflow must expand");
        config
    }

    fn wildcard_values(config: &WorkflowConfig) -> HashMap<String, String> {
        config.config_placeholder_values()
    }

    /// The PRE-OPT-10 algorithm, verbatim as the differential oracle.
    fn brute_force_pattern_consumers(
        rules: &[Rule],
        wildcard_values: &HashMap<String, String>,
        producer: &str,
    ) -> HashSet<String> {
        let mut consumers = HashSet::new();
        let Some(rule) = rules.iter().find(|r| r.name == producer) else {
            return consumers;
        };
        let Some(pattern) = &rule.output_pattern else {
            return consumers;
        };
        let expanded_pattern =
            oxo_flow_core::executor::checkpoint::expand_config_in_path(pattern, wildcard_values);
        if let Ok(re) = wildcard::pattern_to_regex(&expanded_pattern) {
            for other in rules {
                if other.name == rule.name {
                    continue;
                }
                for input in other.input.iter() {
                    let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                        input,
                        wildcard_values,
                    );
                    if !expanded.contains('{') && re.is_match(&expanded) {
                        consumers.insert(other.name.clone());
                        break;
                    }
                }
            }
        }
        consumers
    }

    fn indexed_pattern_consumers(
        config: &WorkflowConfig,
        values: &HashMap<String, String>,
        producer: &str,
    ) -> HashSet<String> {
        let index = SweepConsumerIndex::build(&config.rules, values)
            .expect("fixture declares an output_pattern producer");
        let rule = config.get_rule(producer).expect("producer exists");
        let expanded_pattern = oxo_flow_core::executor::checkpoint::expand_config_in_path(
            rule.output_pattern.as_deref().expect("producer pattern"),
            values,
        );
        index
            .pattern_consumers(producer, &expanded_pattern)
            .expect("fixture pattern must compile")
    }

    fn assert_index_matches_brute(config: &WorkflowConfig, producer: &str) {
        let values = wildcard_values(config);
        let brute = brute_force_pattern_consumers(&config.rules, &values, producer);
        let indexed = indexed_pattern_consumers(config, &values, producer);
        assert_eq!(
            brute, indexed,
            "producer {producer}: index discovery must equal the brute scan"
        );
    }

    #[test]
    fn no_output_pattern_yields_no_index() {
        let config = config_from(
            r#"[workflow]
name = "plain"
version = "1.0.0"

[[rules]]
name = "only"
output = ["out.txt"]
shell = "echo hi > {output[0]}"
"#,
        );
        assert!(SweepConsumerIndex::build(&config.rules, &HashMap::new()).is_none());
    }

    #[test]
    fn concrete_consumer_matches_and_template_is_skipped() {
        // The docs' split/collect shape plus one concrete-input consumer:
        // the deferred template's input still carries `{` (never matches),
        // the baked instance input ("chunks/1.txt") does.
        let config = config_from(
            r#"[workflow]
name = "split-collect"
version = "1.0.0"

[[rules]]
name = "split"
output_pattern = "chunks/{i}.txt"
temporary = true
shell = "for i in 1 2 3; do echo $i > chunks/$i.txt; done"

[[rules]]
name = "collect"
input = ["chunks/{i}.txt"]
output = ["merged/{i}.txt"]
shell = "cat {input[0]} > {output[0]}"

[[rules]]
name = "checker"
input = ["chunks/1.txt"]
output = ["checked.txt"]
shell = "cat {input[0]} > {output[0]}"

[[rules]]
name = "unrelated"
input = ["other.txt"]
output = ["other.out"]
shell = "cat {input[0]} > {output[0]}"
"#,
        );
        assert_index_matches_brute(&config, "split");
        let values = wildcard_values(&config);
        let consumers = indexed_pattern_consumers(&config, &values, "split");
        assert!(
            consumers.contains("checker"),
            "concrete input chunks/1.txt must be discovered: {consumers:?}"
        );
        assert!(
            !consumers.contains("collect"),
            "template inputs must never match: {consumers:?}"
        );
        assert!(
            !consumers.contains("unrelated"),
            "non-matching inputs must not be discovered: {consumers:?}"
        );
    }

    #[test]
    fn producer_never_discovers_itself() {
        let config = config_from(
            r#"[workflow]
name = "self-loop"
version = "1.0.0"

[[rules]]
name = "self"
output_pattern = "out/{i}.txt"
input = ["out/9.txt"]
shell = "cat {input[0]} > out.done"
"#,
        );
        assert_index_matches_brute(&config, "self");
        let values = wildcard_values(&config);
        assert!(indexed_pattern_consumers(&config, &values, "self").is_empty());
    }

    #[test]
    fn shared_expanded_pattern_dedupes_compilation_not_verdict() {
        // Two producer rules declaring the SAME pattern string: the index
        // compiles it once and each producer's query excludes only
        // itself — byte-for-byte the brute scan's per-producer verdict.
        // Parsed WITHOUT expansion: live validation is one-producer-per-
        // fresh-wildcard (two authored rules cannot share `{i}`), but the
        // index must stay correct if identical expanded pattern strings
        // ever meet it (expanded instances, exotic sources).
        let config: WorkflowConfig = toml::from_str(
            r#"[workflow]
name = "twin-patterns"
version = "1.0.0"

[[rules]]
name = "alpha"
output_pattern = "shared/{i}.txt"
shell = "true"

[[rules]]
name = "beta"
output_pattern = "shared/{i}.txt"
shell = "true"

[[rules]]
name = "reader"
input = ["shared/2.txt"]
output = ["read.txt"]
shell = "cat {input[0]} > {output[0]}"
"#,
        )
        .expect("parse");
        let values = HashMap::new();
        let brute_alpha = brute_force_pattern_consumers(&config.rules, &values, "alpha");
        let brute_beta = brute_force_pattern_consumers(&config.rules, &values, "beta");
        let index = SweepConsumerIndex::build(&config.rules, &values).unwrap();
        assert_eq!(
            index.matchers.len(),
            1,
            "identical expanded patterns must compile once"
        );
        let expanded = "shared/{i}.txt";
        assert_eq!(
            index.pattern_consumers("alpha", expanded).unwrap(),
            brute_alpha
        );
        assert_eq!(
            index.pattern_consumers("beta", expanded).unwrap(),
            brute_beta
        );
        assert_eq!(
            brute_alpha,
            HashSet::from(["reader".to_string()]),
            "alpha sees the reader; producers without inputs are not consumers"
        );
        assert_eq!(brute_beta, brute_alpha, "identical pattern, same verdict");
    }

    #[test]
    fn config_placeholders_expand_in_pattern_and_inputs() {
        let config = config_from(
            r#"[workflow]
name = "config-paths"
version = "1.0.0"

[config]
parts_dir = "parts"

[[rules]]
name = "split"
output_pattern = "{config.parts_dir}/p{p}/chunk_{i}.txt"
temporary = true
shell = "true"

[[rules]]
name = "consumer"
input = ["{config.parts_dir}/pA/chunk_1.txt"]
output = ["c.txt"]
shell = "cat {input[0]} > {output[0]}"

[[rules]]
name = "elsewhere"
input = ["different/loc.txt"]
output = ["e.txt"]
shell = "cat {input[0]} > {output[0]}"
"#,
        );
        assert_index_matches_brute(&config, "split");
        let values = wildcard_values(&config);
        let consumers = indexed_pattern_consumers(&config, &values, "split");
        assert_eq!(consumers, HashSet::from(["consumer".to_string()]));
    }

    #[test]
    fn unexpanded_config_placeholder_never_matches() {
        // `{config.missing}` is literal text (not a wildcard): the
        // expanded pattern keeps it, and every input carrying it is
        // `{`-bearing, so neither implementation may match anything.
        let config = config_from(
            r#"[workflow]
name = "missing-config"
version = "1.0.0"

[[rules]]
name = "split"
output_pattern = "{config.missing}/x_{i}.txt"
temporary = true
shell = "true"

[[rules]]
name = "reader"
input = ["{config.missing}/x_1.txt"]
output = ["r.txt"]
shell = "cat {input[0]} > {output[0]}"
"#,
        );
        assert_index_matches_brute(&config, "split");
        let values = wildcard_values(&config);
        assert!(indexed_pattern_consumers(&config, &values, "split").is_empty());
    }

    #[test]
    fn nested_prefixes_match_like_the_brute_scan() {
        // `data/{a}.txt`'s `\S+` capture crosses `/`, so `data/1/2.txt`
        // matches BOTH patterns — the prefix run (`data/` shared) must
        // preserve that, not narrow it away. (Distinct fresh wildcards:
        // live validation is one producer per fresh wildcard.)
        let config = config_from(
            r#"[workflow]
name = "nested"
version = "1.0.0"

[[rules]]
name = "flat"
output_pattern = "data/{a}.txt"
temporary = true
shell = "true"

[[rules]]
name = "deep"
output_pattern = "data/{c}/{b}.txt"
temporary = true
shell = "true"

[[rules]]
name = "r1"
input = ["data/1.txt"]
output = ["r1.txt"]
shell = "true"

[[rules]]
name = "r2"
input = ["data/1/2.txt"]
output = ["r2.txt"]
shell = "true"
"#,
        );
        assert_index_matches_brute(&config, "flat");
        assert_index_matches_brute(&config, "deep");
        let values = wildcard_values(&config);
        let flat = indexed_pattern_consumers(&config, &values, "flat");
        assert!(
            flat.contains("r2"),
            "\\S+ crosses '/', so data/1/2.txt matches data/{{a}}.txt too: {flat:?}"
        );
        let deep = indexed_pattern_consumers(&config, &values, "deep");
        assert_eq!(deep, HashSet::from(["r2".to_string()]));
    }

    #[test]
    fn duplicate_inputs_and_rules_share_one_slot() {
        // Several rules declaring the same input path (and one rule
        // declaring a path twice): all owners must be discovered.
        let config = config_from(
            r#"[workflow]
name = "shared-input"
version = "1.0.0"

[[rules]]
name = "split"
output_pattern = "ch/{i}.txt"
temporary = true
shell = "true"

[[rules]]
name = "one"
input = ["ch/1.txt", "ch/1.txt"]
output = ["one.txt"]
shell = "true"

[[rules]]
name = "two"
input = ["ch/1.txt"]
output = ["two.txt"]
shell = "true"
"#,
        );
        assert_index_matches_brute(&config, "split");
        let values = wildcard_values(&config);
        let consumers = indexed_pattern_consumers(&config, &values, "split");
        assert_eq!(
            consumers,
            HashSet::from(["one".to_string(), "two".to_string()])
        );
    }

    #[test]
    fn randomized_corpus_matches_brute_force() {
        // Seeded xorshift (deterministic; no rng dependency). Pattern and
        // input alphabets exercise: shared prefixes, nested patterns,
        // `\S+`-crosses-slashes, `{`-bearing templates, duplicate inputs,
        // and config placeholders.
        let mut state: u64 = 0x2545F4914F6CDD1D;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let literals = ["data", "out", "tmp/na", "a.b", "x-y"];
        let patterns = [
            "data/{a}.txt",
            "data/{a}/{b}.txt",
            "out/{n}_chunk_{i}.txt",
            "tmp/na/{s}.fastq",
            "{config.dir}/{v}.txt",
        ];
        let mut paths: Vec<String> = Vec::new();
        for lit in literals {
            for k in 0..4 {
                paths.push(format!("{lit}/f{k}.txt"));
                paths.push(format!("{lit}/f{k}/g.txt"));
                paths.push(format!("{lit}/f{k}_chunk_2.txt"));
            }
        }
        for round in 0..40 {
            let mut rules_toml = String::new();
            let producer_count = 1 + (next() % 3) as usize;
            let rule_count = 2 + (next() % 9) as usize;
            let mut producer_names = Vec::new();
            for p in 0..producer_count {
                let pattern = patterns[(next() as usize) % patterns.len()];
                // Ensure the fresh wildcard is producer-unique per round.
                let pattern = pattern
                    .replace("{a}", &format!("{{a{round}p{p}}}"))
                    .replace("{b}", &format!("{{b{round}p{p}}}"))
                    .replace("{n}", &format!("{{n{round}p{p}}}"))
                    .replace("{i}", &format!("{{i{round}p{p}}}"))
                    .replace("{s}", &format!("{{s{round}p{p}}}"))
                    .replace("{v}", &format!("{{v{round}p{p}}}"));
                producer_names.push(format!("prod{p}"));
                rules_toml.push_str(&format!(
                    "[[rules]]\nname = \"prod{p}\"\noutput_pattern = \"{pattern}\"\nshell = \"true\"\n\n"
                ));
            }
            for r in 0..rule_count {
                let input_count = (next() % 3) as usize;
                let mut inputs = Vec::new();
                for _ in 0..input_count {
                    match next() % 10 {
                        0..=6 => {
                            let path = &paths[(next() as usize) % paths.len()];
                            inputs.push(path.clone());
                        }
                        7..=8 => {
                            // A `{`-bearing template input (never matches).
                            inputs.push(format!("tpl{{w{r}}}.txt"));
                        }
                        _ => {
                            inputs.push("{config.dir}/lit.txt".to_string());
                        }
                    }
                }
                let input_list = inputs
                    .iter()
                    .map(|i| format!("\"{i}\""))
                    .collect::<Vec<_>>()
                    .join(", ");
                let dup = if inputs.len() > 1 && next() % 3 == 0 {
                    format!(", \"{}\"", inputs[0])
                } else {
                    String::new()
                };
                rules_toml.push_str(&format!(
                    "[[rules]]\nname = \"rule{r}\"\ninput = [{input_list}{dup}]\noutput = [\"o{r}.txt\"]\nshell = \"true\"\n\n"
                ));
            }
            let toml_text = format!(
                "[workflow]\nname = \"rand\"\nversion = \"1.0.0\"\n\n[config]\ndir = \"cfg\"\n\n{rules_toml}"
            );
            let config = config_from(&toml_text);
            let values = wildcard_values(&config);
            let index = SweepConsumerIndex::build(&config.rules, &values)
                .expect("round declares producers");
            for producer in &producer_names {
                let brute = brute_force_pattern_consumers(&config.rules, &values, producer);
                let rule = config.get_rule(producer).unwrap();
                let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                    rule.output_pattern.as_deref().unwrap(),
                    &values,
                );
                let indexed = index.pattern_consumers(producer, &expanded);
                assert_eq!(
                    brute,
                    indexed.unwrap_or_default(),
                    "round {round} producer {producer}: index must equal the brute scan"
                );
            }
        }
    }
}
