//! Checkpoint-aware run preview for `dry-run` (issue #66).
//!
//! Predicts what an actual `run` would do with the same checkpoint:
//! which rules re-execute (selected/invalidated/missing outputs), which
//! cascade downstream, and which stay protected by the checkpoint.
//!
//! The classification reuses the exact same detection machinery `run`
//! uses (config-impact fingerprints, input manifests, DAG downstream
//! closure) but operates on a CLONED checkpoint — the preview is strictly
//! read-only and never mutates the on-disk state.

use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::executor::checkpoint::CheckpointState;
use oxo_flow_core::rule::Rule;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Why a rule will execute (or not) in the predicted run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleStatus {
    /// No completed checkpoint entry — it has never run.
    NeverCompleted,
    /// Config change or rule-definition edit invalidated it (issue #62).
    ConfigInvalidated,
    /// Its input files changed since completion (issue #72).
    InputInvalidated,
    /// Declared outputs no longer exist.
    OutputsMissing,
    /// Was completed, but sits downstream of a rule that will execute.
    Cascaded { from: String },
    /// Checkpoint hit — will be skipped.
    Skipped,
    /// Its `when` condition evaluates to false — `run` skips it regardless
    /// of invalidation state, so the preview does too.
    SkippedByWhen,
    /// Was completed, but a dependent's inputs are missing — it re-executes
    /// first to regenerate them (cascade-up after tombstoned temporaries).
    CascadedUpstream { from: String },
    /// `--rerun` forced re-execution: every up-to-date check is bypassed
    /// (the preview mirrors `run --rerun`'s execution set).
    Forced,
    /// No checkpoint entry, but the executor's freshness gate would skip
    /// it anyway (outputs exist and are newer than inputs — e.g. leftovers
    /// from a run whose checkpoint was never written after a crash or a
    /// failed exit).
    SkippedFresh,
    /// Interrupted mid-flight: the checkpoint carries a `running`/`pending`
    /// execution record (issue #1083), a persisted spawn-time `running`
    /// marker, or its durable `interrupted_rules` form (issue #1630).
    /// Nothing proves the rule finished — its declared outputs may be
    /// partially written — so the freshness gate must not skip it.
    Interrupted,
    /// Optional rule whose absent inputs make the executor skip it
    /// (`optional_inputs_missing`, issue #1646 preview parity).
    SkippedOptional,
    /// Non-optional rule blocked by a genuinely skipped optional upstream
    /// chain (#1624): the executor never runs it (a required rule fails),
    /// so the preview reports it as a blocked skip (issue #1668).
    BlockedOptionalDependency { root: String },
    /// Checkpoint-completed rule whose recorded output manifest failed
    /// strict verification (`--verify-outputs` / `resume` default); the rule
    /// and its completed downstream re-execute.
    OutputVerificationFailed { reason: String },
}

impl RuleStatus {
    /// Whether this rule will be skipped rather than executed. The single
    /// definition of the will-run boundary: the preview's `will_skip` count
    /// and the cluster path's submission set both read it, so a new skip
    /// variant cannot mean "skip" in one place and "run" in the other.
    pub fn is_skip(&self) -> bool {
        matches!(
            self,
            RuleStatus::Skipped
                | RuleStatus::SkippedByWhen
                | RuleStatus::SkippedFresh
                | RuleStatus::SkippedOptional
                | RuleStatus::BlockedOptionalDependency { .. }
        )
    }

    /// Whether this status flags degraded validity — changed inputs, missing
    /// outputs, or a failed strict output verification. The stderr listing
    /// styles these loud-yellow (with the cascades) so the eye lands on *why*
    /// a rule re-runs.
    pub fn is_warning(&self) -> bool {
        matches!(
            self,
            RuleStatus::InputInvalidated
                | RuleStatus::OutputsMissing
                | RuleStatus::OutputVerificationFailed { .. }
        )
    }

    /// The three renderings every status display derives from:
    /// `(bracket_word, machine_tag, reason, cascaded_from)`.
    ///
    /// - `bracket_word` — the `[run:`/`[skip:`/`[rerun:` word the human
    ///   stderr listing prints and the JSON plan mirrors 1:1.
    /// - `machine_tag` — the checkpoint-block tag persisted for issue #66.
    ///   Carried explicitly because it does NOT decompose from the word:
    ///   cascades print as `rerun` but persist as `run-cascaded`, and
    ///   `Skipped` persists as bare `skip` while its siblings carry
    ///   suffixes.
    /// - `reason` — the human text after the colon.
    /// - `cascaded_from` — the rule this cascade originates from.
    pub fn render_parts(&self) -> (&'static str, &'static str, String, Option<String>) {
        match self {
            RuleStatus::NeverCompleted => (
                "run",
                "run-never-completed",
                "never completed".to_string(),
                None,
            ),
            RuleStatus::ConfigInvalidated => (
                "run",
                "run-config-changed",
                "config changed".to_string(),
                None,
            ),
            RuleStatus::InputInvalidated => (
                "run",
                "run-input-changed",
                "input changed".to_string(),
                None,
            ),
            RuleStatus::OutputsMissing => (
                "run",
                "run-outputs-missing",
                "outputs missing".to_string(),
                None,
            ),
            RuleStatus::Cascaded { from } => (
                "rerun",
                "run-cascaded",
                format!("downstream of {from}"),
                Some(from.clone()),
            ),
            RuleStatus::Skipped => ("skip", "skip", "up to date".to_string(), None),
            RuleStatus::SkippedByWhen => (
                "skip",
                "skip-when-condition",
                "when condition false".to_string(),
                None,
            ),
            RuleStatus::CascadedUpstream { from } => (
                "rerun",
                "run-cascaded-upstream",
                format!("upstream of {from}"),
                Some(from.clone()),
            ),
            RuleStatus::Forced => ("run", "run-forced", "forced (--rerun)".to_string(), None),
            RuleStatus::SkippedFresh => {
                ("skip", "skip-fresh", "outputs up-to-date".to_string(), None)
            }
            RuleStatus::Interrupted => (
                "run",
                "run-interrupted",
                "interrupted mid-run — outputs may be partial".to_string(),
                None,
            ),
            RuleStatus::SkippedOptional => (
                "skip",
                "skip-optional-inputs",
                "optional inputs missing".to_string(),
                None,
            ),
            RuleStatus::BlockedOptionalDependency { root } => (
                "skip",
                "skip-blocked-optional-dependency",
                format!("blocked by skipped optional upstream '{root}'"),
                None,
            ),
            RuleStatus::OutputVerificationFailed { reason } => (
                "run",
                "run-output-verification-failed",
                reason.clone(),
                None,
            ),
        }
    }
}

/// One rule in the predicted plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewRule {
    pub name: String,
    pub status: RuleStatus,
    /// Detail of the config change that invalidated this rule (issue #1719):
    /// e.g. `shell`, `params, shell`, or `environment: a.sif → b.sif`.
    /// `Some` only for `RuleStatus::ConfigInvalidated` entries.
    pub detail: Option<String>,
    /// Direct upstream rules this rule's execution depends on under
    /// `[engine] content_aware_cutoff`: it MAY be skipped if their outputs
    /// come out unchanged. Never a promise; empty when no cutoff is possible.
    pub cutoff_upstreams: Vec<String>,
}

/// Whether a predicted rule status leaves the rule's declared outputs
/// available to later rules in topological order (issue #1667).
///
/// Will-run statuses, up-to-date/preserved checkpoint skips and fresh skips
/// with existing outputs provide their outputs; `when`-skipped,
/// optional-skipped and tombstone skips do not.
fn status_provides_planned_outputs(status: &RuleStatus, tombstone_keep: bool) -> bool {
    match status {
        RuleStatus::SkippedByWhen
        | RuleStatus::SkippedOptional
        | RuleStatus::BlockedOptionalDependency { .. } => false,
        RuleStatus::Skipped => !tombstone_keep,
        RuleStatus::SkippedFresh => true,
        _ => true,
    }
}

/// A non-optional rule blocked by a skipped-optional dependency chain: the
/// lexicographically smallest direct skipped upstream dependency and the root
/// optional producer at the start of the chain (matching `run`'s
/// `classify_blocked_dependencies`). A `when`-false rule is skipped by its
/// own gate before blocked-dependency classification (so it is never a
/// blocked dependency), and a checkpoint-preserved/tombstone `Skipped` rule
/// is pre-skipped and never submitted or blocked.
fn blocked_skipped_dependency(
    name: &str,
    rule: Option<&Rule>,
    status: &RuleStatus,
    dag: &WorkflowDag,
    skipped_chain: &std::collections::BTreeMap<String, String>,
) -> Option<(String, String)> {
    if !rule.is_some_and(|rule| !rule.optional.is_optional()) {
        return None;
    }
    if matches!(status, RuleStatus::SkippedByWhen | RuleStatus::Skipped) {
        return None;
    }
    let dep = dag
        .dependencies(name)
        .unwrap_or_default()
        .into_iter()
        .filter(|dep| skipped_chain.contains_key(dep))
        .min()?;
    let root = skipped_chain
        .get(&dep)
        .cloned()
        .unwrap_or_else(|| dep.clone());
    Some((dep, root))
}

/// A required non-optional rule blocked by a genuinely skipped optional
/// upstream chain (issues #1624/#1667). Dry-run treats this as a plan blocker
/// because `run` fails the same rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalDependencyBlock {
    /// Required non-optional rule that would be blocked.
    pub rule: String,
    /// Direct upstream dependency whose output is missing.
    pub dependency: String,
    /// Root optional rule skipped for missing inputs.
    pub optional_upstream: String,
    /// Missing concrete inputs of the root optional rule (sorted, deduped).
    pub missing: Vec<String>,
}

impl OptionalDependencyBlock {
    /// Clear message naming the skipped optional upstream and the blocked
    /// required consumer.
    #[must_use]
    pub fn message(&self) -> String {
        let missing = if self.missing.is_empty() {
            String::new()
        } else {
            format!(" (missing: {})", self.missing.join(", "))
        };
        if self.dependency == self.optional_upstream {
            format!(
                "required rule '{}' depends on skipped optional rule '{}'{} — run would fail with the rule blocked by the skipped upstream dependency",
                self.rule, self.optional_upstream, missing
            )
        } else {
            format!(
                "required rule '{}' depends on '{}', blocked by skipped optional rule '{}'{} — run would fail with the rule blocked by the skipped upstream dependency",
                self.rule, self.dependency, self.optional_upstream, missing
            )
        }
    }

    /// Actionable remediation shared by the human and JSON surfaces.
    #[must_use]
    pub fn suggestion(&self) -> &'static str {
        "provide the optional rule's missing input(s), add fallback input to an optional = \"any\" rule, make the dependent optional or required = false, or gate it with a when condition"
    }
}

/// Required non-optional rules blocked by a genuinely skipped optional
/// upstream chain, in plan order (issue #1667 / #1624).
///
/// Mirrors `run`'s blocked propagation: a rule classified `SkippedOptional`
/// produced no outputs, so a non-optional rule depending on it (directly or
/// transitively through a blocked intermediate, including a `required = false`
/// one) is blocked; a required blocked rule fails the run. Optional rules
/// evaluate their own inputs and are never blocked, and a `required = false`
/// non-optional rule stays best-effort. A `when`-false rule skips by its own
/// gate before blocked-dependency classification (so it is never a blocker),
/// and a checkpoint-preserved/tombstone `Skipped` rule is pre-skipped and
/// never submitted or blocked.
#[must_use]
pub fn optional_dependency_blocks(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    preview: &RunPreview,
) -> Vec<OptionalDependencyBlock> {
    let status_by_name: HashMap<&str, &RuleStatus> = preview
        .plan
        .iter()
        .map(|entry| (entry.name.as_str(), &entry.status))
        .collect();
    // Rule name → root optional producer for every rule whose outputs will be
    // missing because of a skipped-optional chain.
    let mut skipped_chain: std::collections::BTreeMap<String, String> = preview
        .plan
        .iter()
        .filter(|entry| entry.status == RuleStatus::SkippedOptional)
        .map(|entry| (entry.name.clone(), entry.name.clone()))
        .collect();
    let mut blocks: Vec<OptionalDependencyBlock> = Vec::new();
    for name in order {
        if skipped_chain.contains_key(name) {
            continue;
        }
        let Some(rule) = config.get_rule(name) else {
            continue;
        };
        if rule.optional.is_optional() {
            continue;
        }
        if let Some(status) = status_by_name.get(name.as_str())
            && (**status == RuleStatus::Skipped || **status == RuleStatus::SkippedByWhen)
        {
            continue;
        }
        let deps = dag.dependencies(name).unwrap_or_default();
        let Some(dep) = deps
            .iter()
            .filter(|dep| skipped_chain.contains_key(dep.as_str()))
            .min()
            .cloned()
        else {
            continue;
        };
        let root = skipped_chain
            .get(&dep)
            .cloned()
            .unwrap_or_else(|| dep.clone());
        if rule.required {
            let missing = preview
                .optional_skips
                .iter()
                .find(|status| status.rule == root)
                .map(|status| status.missing.clone())
                .unwrap_or_default();
            blocks.push(OptionalDependencyBlock {
                rule: name.clone(),
                dependency: dep,
                optional_upstream: root.clone(),
                missing,
            });
        }
        skipped_chain.insert(name.clone(), root);
    }
    blocks
}

/// The predicted execution plan for one dry-run invocation.
#[derive(Debug, Clone)]
pub struct RunPreview {
    /// Checkpoint the prediction was computed from (may not exist on disk).
    pub checkpoint_path: std::path::PathBuf,
    /// File modification time — the "last run" proxy the checkpoint format
    /// itself does not record.
    pub checkpoint_modified: Option<std::time::SystemTime>,
    /// Completed entries in the checkpoint before this run.
    pub completed_total: usize,
    /// Rules in the execution set that will execute (any non-Skipped status).
    pub plan: Vec<PreviewRule>,
    /// Rules in the execution set that will be skipped.
    pub will_skip: usize,
    /// Completed rules OUTSIDE this execution set — work this run preserves.
    pub protected_outside: usize,
    /// Cascade chains (seed → … → queue-level rule) for the display.
    pub cascade_chains: Vec<Vec<String>>,
    /// Checkpoint clone after the same pre-strict invalidation phases `run`
    /// applies (interrupted, config-change, input-manifest): the state
    /// strict output verification must judge (issue #1646 review).
    pub(crate) post_invalidation_checkpoint: CheckpointState,
    /// Optional rules classified as `SkippedOptional`, with their missing
    /// concrete inputs (issue #1667: computed in topological order with
    /// planned-producer awareness, the same classification `dry-run --json`
    /// reports as `optional_skipped`). Empty when `optional_skip_gate` is off.
    pub optional_skips: Vec<oxo_flow_core::readiness::OptionalSkipStatus>,
}

/// The executor's freshness gate for a rule with no checkpoint entry:
/// all outputs exist and (when inputs exist) every output is newer than
/// every input. `run` skips such rules as "outputs up-to-date" even
/// without a completion record; the preview mirrors it.
///
/// Delegates to the executor's own gate (`checkpoint::should_skip_rule`,
/// the same function process.rs evaluates) so the two cannot drift: a path
/// that still contains `{` — an undeclared wildcard like `{sample}` or an
/// unexpanded config ref — is NOT fresh on the run side (the executor
/// executes the rule), so the preview must not classify it as "will skip:
/// outputs up-to-date" (issue #142 H3: dry-run said skip while `run`
/// actually wrote a literal `out_{sample}.txt`).
fn rule_outputs_exist_fresh(
    rule: &oxo_flow_core::rule::Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    checksums: Option<&std::collections::BTreeMap<String, String>>,
) -> bool {
    oxo_flow_core::executor::checkpoint::should_skip_rule_with_checksums(
        rule,
        workdir,
        wildcard_values,
        checksums,
    )
}

/// Storage resolver for manifest snapshots and remote staging: local by
/// default; cloud backends register when the CLI crate opts into the
/// `s3-storage` / `gcs-storage` features (issue #78 P2 / #80 — remote
/// inputs then get etag-aware invalidation and local staging end to end).
/// Shared by run and dry-run so their snapshot semantics cannot drift.
pub fn storage_resolver() -> oxo_flow_core::storage::StorageResolver {
    // `mut` is only used when a cloud-storage feature is enabled.
    #[allow(unused_mut)]
    let mut resolver = oxo_flow_core::storage::StorageResolver::with_local();
    #[cfg(feature = "s3-storage")]
    resolver.add_backend(
        oxo_flow_core::storage::StorageScheme::S3,
        std::sync::Arc::new(oxo_flow_core::storage::s3::S3Storage::new()),
    );
    #[cfg(feature = "gcs-storage")]
    resolver.add_backend(
        oxo_flow_core::storage::StorageScheme::Gcs,
        std::sync::Arc::new(oxo_flow_core::storage::gcs::GcsStorage),
    );
    #[cfg(feature = "azure-storage")]
    resolver.add_backend(
        oxo_flow_core::storage::StorageScheme::Azure,
        std::sync::Arc::new(oxo_flow_core::storage::azure::AzureBlobStorage),
    );
    resolver
}

/// One rule whose recorded output manifest failed strict verification, as
/// previewed by dry-run (`--verify-outputs`). Mirrors run's
/// `ManifestFailure::describe()` evidence — never a fabricated verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrictVerificationFailure {
    pub rule: String,
    pub path: Option<String>,
    pub reason: String,
}

/// Read-only preview of strict output verification (`run --verify-outputs`
/// / `resume` default). `failures` are the completed rules whose recorded
/// manifest failed; `invalidated` is the sorted completion-rerun closure
/// within the previewed execution set (failed rules plus completed downstream
/// that would re-run now; never-completed and out-of-target rules excluded).
#[derive(Debug, Clone, Default)]
pub struct StrictVerificationPreview {
    pub failures: Vec<StrictVerificationFailure>,
    pub invalidated: Vec<String>,
}

/// Preview-layer switches shared by dry-run and other callers. Defaults keep
/// every existing caller byte-identical (no optional gate, no strict
/// invalidation).
#[derive(Debug, Default, Clone, Copy)]
pub struct PreviewOptions<'a> {
    /// Classify optional rules with absent inputs as `SkippedOptional`
    /// (local executor semantics; `run --profile` does not run that gate).
    pub optional_skip_gate: bool,
    /// Precomputed strict output verification preview.
    pub strict_verification: Option<&'a StrictVerificationPreview>,
    /// Run workdir for relative runtime-reader paths in `when` (issue #1669
    /// review). `None` falls back to the preview's `workdir` argument; dry-run
    /// passes its normalized `executor_workdir` explicitly.
    pub when_workdir: Option<&'a Path>,
    /// Name the rules a content-aware cutoff may skip (local runs with
    /// `[engine] content_aware_cutoff`).
    pub content_cutoff: bool,
}

/// How the preview expects a rule to settle for the early cutoff, using the
/// runtime's `UpstreamOutcome` vocabulary: a will-run rule executes, a plain
/// checkpoint or freshness skip leaves it unchanged, and every other skip
/// (condition-false, optional, blocked) leaves it unsettled — which rules a
/// cutoff out at runtime too.
fn preview_upstream_outcome(entry: &PreviewRule) -> Option<crate::commands::run::UpstreamOutcome> {
    use crate::commands::run::UpstreamOutcome;
    if !entry.status.is_skip() {
        Some(UpstreamOutcome::Executed)
    } else if matches!(entry.status, RuleStatus::Skipped | RuleStatus::SkippedFresh) {
        Some(UpstreamOutcome::Unchanged)
    } else {
        None
    }
}

/// The executing upstream rules that would allow a cutoff of `entry`, or
/// `None` when none is possible. Mirrors
/// [`crate::commands::run::CutoffGate::candidate`]'s gates and
/// [`crate::commands::run::CutoffGate::is_proven_unchanged`]'s data-flow rule:
/// every direct dependency must settle (executed or unchanged), every
/// executing upstream's expanded outputs must feed one of this rule's
/// resolved inputs ([`crate::commands::run::every_upstream_is_an_input`]), and
/// all declared inputs must be tracked. A `depends_on`-only upstream may have
/// changed state the engine cannot see, so it never earns an annotation.
fn cutoff_upstreams_for_rule(
    entry: &PreviewRule,
    outcomes: &HashMap<String, Option<crate::commands::run::UpstreamOutcome>>,
    ck: &CheckpointState,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Option<Vec<String>> {
    use crate::commands::run::{UpstreamOutcome, expanded_dependency_outputs};
    let rule = config.get_rule(&entry.name)?;
    if !crate::commands::run::has_cutoff_evidence(ck, rule) {
        return None;
    }
    let mut executed_outputs: Vec<Vec<String>> = Vec::new();
    let mut executing_upstreams: Vec<String> = Vec::new();
    for dependency in dag.dependencies(&entry.name).ok()? {
        match outcomes.get(&dependency).copied().flatten()? {
            UpstreamOutcome::Executed => {
                executed_outputs.push(expanded_dependency_outputs(
                    config,
                    &dependency,
                    wildcard_values,
                )?);
                executing_upstreams.push(dependency);
            }
            UpstreamOutcome::Unchanged => {}
        }
    }
    if executing_upstreams.is_empty() {
        return None;
    }
    // The same input snapshot the run takes before executing a rule; no
    // snapshot or no tracked inputs proves nothing, so say nothing.
    let current = oxo_flow_core::executor::checkpoint::snapshot_input_manifest(
        rule,
        workdir,
        wildcard_values,
        &storage_resolver(),
        None,
    )
    .ok()??;
    if !oxo_flow_core::executor::checkpoint::all_declared_inputs_tracked(
        rule,
        workdir,
        wildcard_values,
    ) || !crate::commands::run::every_upstream_is_an_input(&executed_outputs, &current, workdir)
    {
        return None;
    }
    executing_upstreams.sort();
    Some(executing_upstreams)
}

/// Fill [`PreviewRule::cutoff_upstreams`]: rules that would run only because
/// an upstream rule runs, and whose checkpoint evidence would allow a cutoff.
/// Whether the upstream output stays the same is unknown until it has run.
fn annotate_possible_cutoffs(
    plan: &mut [PreviewRule],
    ck: &CheckpointState,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    own_cause: &HashSet<&String>,
) {
    let outcomes: HashMap<String, _> = plan
        .iter()
        .map(|entry| (entry.name.clone(), preview_upstream_outcome(entry)))
        .collect();
    let untracked = crate::commands::run::rules_with_untracked_config(config);
    for entry in plan.iter_mut() {
        let downstream_only = matches!(
            entry.status,
            RuleStatus::Cascaded { .. } | RuleStatus::ConfigInvalidated
        ) && !own_cause.contains(&entry.name)
            && !untracked.contains(&entry.name);
        if !downstream_only {
            continue;
        }
        if let Some(upstreams) =
            cutoff_upstreams_for_rule(entry, &outcomes, ck, config, dag, workdir, wildcard_values)
        {
            entry.cutoff_upstreams = upstreams;
        }
    }
}

/// Tombstone-aware skip set: tombstoned rules whose dependents are all still
/// completed stay skipped. Delegates to the core definition shared with
/// validate's checkpoint-aware optional scan (issue #1667). Shared by `run`'s
/// plan gates and the dry-run strict-verification preview so both exempt the
/// same rules.
pub(crate) fn tombstone_keep_set(ck: &CheckpointState, dag: &WorkflowDag) -> HashSet<String> {
    oxo_flow_core::readiness::tombstone_keep_set(ck, dag)
}

/// Compute the read-only preview for an execution set.
///
/// Mirrors `run`'s preprocessing exactly: config-impact detection first,
/// then input-manifest comparison, then DAG downstream closure. All
/// mutations happen on a clone of `ck`.
#[allow(clippy::too_many_arguments)]
pub fn preview_run_plan(
    ck: &CheckpointState,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    sensitive_keys: &HashSet<String>,
    interpreter_map: &HashMap<String, String>,
    checkpoint_path: &Path,
    rerun: bool,
    resume_failed: bool,
) -> RunPreview {
    preview_run_plan_with(
        ck,
        config,
        dag,
        order,
        workdir,
        wildcard_values,
        sensitive_keys,
        interpreter_map,
        checkpoint_path,
        rerun,
        resume_failed,
        PreviewOptions::default(),
    )
}

/// [`preview_run_plan`] with explicit optional-skip / strict-verification
/// preview switches.
#[allow(clippy::too_many_arguments)]
pub fn preview_run_plan_with(
    ck: &CheckpointState,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    sensitive_keys: &HashSet<String>,
    interpreter_map: &HashMap<String, String>,
    checkpoint_path: &Path,
    rerun: bool,
    resume_failed: bool,
    options: PreviewOptions<'_>,
) -> RunPreview {
    let when_workdir = options.when_workdir.or(Some(workdir));
    let completed_original: std::collections::BTreeSet<String> = ck.completed_rules.clone();
    let mut clone = ck.clone();
    // `--resume-failed` re-executes failed rules: `run` clears the failed
    // set from its in-memory checkpoint before scheduling; the preview
    // mirrors that on its clone (failed rules classify as NeverCompleted).
    if resume_failed {
        clone.failed_rules.clear();
    }

    // `--rerun` bypasses every up-to-date check on the run side (the whole
    // invalidation block is skipped); the preview mirrors that: no
    // invalidation machinery, every rule in the execution set is forced —
    // except `when`-false rules, which dominate even forced re-runs.
    if rerun {
        let mut plan = Vec::with_capacity(order.len());
        let mut will_skip = 0usize;
        let mut optional_scan = oxo_flow_core::readiness::OptionalSkipScanner::with_workdir(
            config,
            workdir,
            when_workdir,
        );
        let mut optional_skips: Vec<oxo_flow_core::readiness::OptionalSkipStatus> = Vec::new();
        let mut skipped_chain: std::collections::BTreeMap<String, String> =
            std::collections::BTreeMap::new();
        for name in order {
            let rule = config.get_rule(name);
            let status = if rule.is_some_and(|rule| {
                when_condition_false(rule, config, wildcard_values, when_workdir)
            }) {
                RuleStatus::SkippedByWhen
            } else {
                // The executor evaluates the optional-input gate before
                // freshness even under `--rerun` (issue #1646), after the
                // rule's planned producers have run; plan-time
                // classification credits earlier forced rules' outputs
                // (issue #1667).
                let optional_missing = if options.optional_skip_gate {
                    rule.and_then(|rule| optional_scan.missing_for(rule))
                } else {
                    None
                };
                if let Some(missing) = optional_missing {
                    let unique: std::collections::BTreeSet<String> = missing.into_iter().collect();
                    optional_skips.push(oxo_flow_core::readiness::OptionalSkipStatus {
                        rule: name.clone(),
                        missing: unique.into_iter().collect(),
                    });
                    RuleStatus::SkippedOptional
                } else {
                    RuleStatus::Forced
                }
            };
            let mut status = status;
            let mut provides_outputs = !status.is_skip();
            if status == RuleStatus::SkippedOptional {
                skipped_chain.insert(name.clone(), name.clone());
            }
            // Non-optional rules downstream of a skipped optional chain are
            // blocked by the executor and provide no outputs (#1624), even
            // under `--rerun`; represent them as blocked skips.
            if provides_outputs
                && let Some((_dep, root)) =
                    blocked_skipped_dependency(name, rule, &status, dag, &skipped_chain)
            {
                skipped_chain.insert(name.clone(), root.clone());
                status = RuleStatus::BlockedOptionalDependency { root };
                provides_outputs = false;
            }
            if status.is_skip() {
                will_skip += 1;
            }
            if provides_outputs {
                optional_scan.record_rule(name);
            }
            plan.push(PreviewRule {
                name: name.clone(),
                status,
                detail: None,
                cutoff_upstreams: Vec::new(),
            });
        }
        return RunPreview {
            checkpoint_path: checkpoint_path.to_path_buf(),
            checkpoint_modified: std::fs::metadata(checkpoint_path)
                .and_then(|m| m.modified())
                .ok(),
            completed_total: completed_original.len(),
            plan,
            will_skip,
            protected_outside: completed_original
                .iter()
                .filter(|name| !order.contains(name))
                .count(),
            cascade_chains: Vec::new(),
            post_invalidation_checkpoint: clone,
            optional_skips,
        };
    }

    // 0. Interrupted rules (issue #1630): a rule in the persisted spawn-time
    //    `running` set, the durable `interrupted_rules`/`rerun_required`
    //    evidence, or a non-terminal `rule_runs` record (issue #1083) may have
    //    left partial outputs on disk. It is untrusted: never skipped as
    //    fresh, and its completed DAG downstream is invalidated with it — the
    //    same cascade `run` applies when reconciling the checkpoint. Runs
    //    before config / manifest detection so those analyses observe the
    //    same post-invalidation completion set `run` does.
    //
    //    Direct when-false rules and the dependents the source-aware plan
    //    actually prunes are excluded: reconcile resolves their transient
    //    markers into the durable rerun veto without seeding downstream
    //    invalidation (they will not run in this config). Dependents that
    //    remain in the order (pre-built input file exists) are NOT excluded —
    //    they stay seeds and cascade into completed downstream (issue #1630
    //    re-review parity with reconcile).
    let (_, when_skipped) = when_skipped_rules(config, dag, wildcard_values, workdir, when_workdir);
    let interrupted_seeds: HashSet<String> = ck
        .stale_interrupted_rule_names()
        .into_iter()
        .filter(|name| !when_skipped.contains(name))
        .collect();
    let mut interrupted_invalidated: HashSet<String> = HashSet::new();
    if !interrupted_seeds.is_empty() {
        interrupted_invalidated = invalidate_with_downstream(&mut clone, dag, &interrupted_seeds)
            .into_iter()
            .collect();
    }

    // 1. Config-impact invalidation (issue #62) — on the clone only.
    // `file_exists(...)` in `when` resolves against the workflow root
    // (issue #241) — same root as run and plan-time expansion.
    // Issue #1605: the operator backend preference participates in rule
    // fingerprints, so switching backend invalidates completed work.
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer_lenient(config);
    let config_report = oxo_flow_core::config_impact::detect_config_changes_with_replay_and_prefer(
        &mut clone,
        &config.rules,
        dag,
        &config.config,
        sensitive_keys,
        interpreter_map,
        config.defaults.shell_prelude.as_deref(),
        config.base_dir(),
        Some(workdir),
        Some(config),
        operator_prefer.as_deref(),
    );
    let config_invalidated: HashSet<String> = config_report.invalidated.iter().cloned().collect();
    // Issue #1719: per-rule detail of a fingerprint mismatch (which fields
    // changed, and the old → new environment), attached to the plan entries
    // the dry-run surfaces render for `ConfigInvalidated` rules.
    let config_change_details: HashMap<String, String> = config_report
        .fingerprint_change_details
        .iter()
        .filter_map(|change| {
            oxo_flow_core::config_impact::rule_change_detail(change)
                .map(|detail| (change.rule.clone(), detail))
        })
        .collect();
    // Issue #142 M1: rules whose fingerprint differed only in the
    // sample-derived input list stay completed — warn (mirrors run), and
    // the input-manifest check below re-verifies set + content, so a
    // genuine input edit still invalidates.
    for name in &config_report.sample_selection_exempt {
        eprintln!(
            "  {} rule '{}' skipped: its definition only changed with the --samples selection, not a real edit — its outputs still cover the previous run's full sample set",
            "⚠".yellow(),
            name
        );
    }

    // 2. Input-manifest invalidation (issue #72) — on the clone only.
    //    Missing inputs (typically tombstoned temporaries) cascade UP: the
    //    completed producers re-execute first, exactly like run. The diff
    //    lines and symlink notices are run-only presentation (issue #926
    //    P0); the dry-run preview keeps the bare per-rule summary.
    let (
        manifest_invalidated,
        missing_inputs,
        _baselined,
        sample_selection_driven,
        _input_diffs,
        _symlink_notices,
    ) = detect_input_manifest_invalidations(
        &mut clone,
        config,
        dag,
        order,
        workdir,
        wildcard_values,
    );
    // Issue #142 M1: rules whose ONLY input change is the engine-injected
    // sample-list stay skipped — warn (mirrors run), never invalidate.
    for name in sample_selection_driven.iter() {
        eprintln!(
            "  {} rule '{}' skipped: its inputs only reflect the --samples selection, not a real change — its outputs still cover the previous run's full sample set",
            "⚠".yellow(),
            name
        );
    }
    // Genuinely missing inputs cascade UP: every completed producer of the
    // missing files re-executes first (exactly like run).
    let mut upstream_set: HashSet<String> = cascade_up(&mut clone, dag, &missing_inputs)
        .into_iter()
        .collect();

    // 3. DAG downstream closure of the manifest mismatches — the same
    //    cascade `run` applies.
    let seeds: HashSet<String> = manifest_invalidated.iter().cloned().collect();
    invalidate_with_downstream(&mut clone, dag, &seeds);

    // 3b. Tombstone-aware skip: a tombstoned rule stays skipped while every
    //     dependent remains completed (mirrors run's skip loop).
    let tombstone_keep: HashSet<String> = tombstone_keep_set(&clone, dag);
    // Snapshot the state run's strict verification judges: the checkpoint
    // after reconcile/config/input invalidation, before strict removal and
    // tombstone cascade-up (issue #1646 review MUST-FIX 4).
    let post_invalidation_checkpoint = clone.clone();

    // 3b-strict. Preview of strict output verification (`run --verify-outputs`
    // / `resume` default, issue #1426/#1646): the precomputed failure closure
    // is treated exactly like `run`'s post-replay invalidation — remove the
    // completed credit so classification and the tombstone cascade-up below
    // see the will-run set the executor forces.
    let strict_seeds: HashSet<String> = options
        .strict_verification
        .map(|strict| strict.failures.iter().map(|f| f.rule.clone()).collect())
        .unwrap_or_default();
    let strict_invalidated: HashSet<String> = options
        .strict_verification
        .map(|strict| strict.invalidated.iter().cloned().collect())
        .unwrap_or_default();
    for name in strict_invalidated.iter().chain(strict_seeds.iter()) {
        clone.completed_rules.remove(name);
    }

    // 3c. Rules that WILL execute (never completed, invalidated, cascaded,
    //     or completed with outputs missing) may depend on tombstoned
    //     producers whose outputs were deleted by design — those producers
    //     must regenerate first, like run's lazy cascade-up.
    let will_run_seeds: HashSet<String> = order
        .iter()
        .filter(|name| {
            will_run_seed(
                name,
                &clone.completed_rules,
                &tombstone_keep,
                config,
                wildcard_values,
                workdir,
                when_workdir,
            )
        })
        .cloned()
        .collect();
    upstream_set.extend(cascade_up_tombstoned(&mut clone, dag, &will_run_seeds));

    // 4. Classify every rule in the execution set.
    let mut seeds_for_cascade: HashSet<String> = config_invalidated
        .union(&manifest_invalidated)
        .cloned()
        .collect();
    seeds_for_cascade.extend(interrupted_seeds.iter().cloned());
    seeds_for_cascade.extend(strict_seeds.iter().cloned());
    let order_set: HashSet<&str> = order.iter().map(String::as_str).collect();
    let mut plan = Vec::with_capacity(order.len());
    let mut will_skip = 0usize;
    let mut optional_scan =
        oxo_flow_core::readiness::OptionalSkipScanner::with_workdir(config, workdir, when_workdir);
    let mut optional_skips: Vec<oxo_flow_core::readiness::OptionalSkipStatus> = Vec::new();
    let mut skipped_chain: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for name in order {
        let rule = config.get_rule(name);
        let status = if rule
            .is_some_and(|rule| when_condition_false(rule, config, wildcard_values, when_workdir))
        {
            // Evaluated exactly like run does (typed config values win over
            // string wildcard values); a false condition dominates every
            // other consideration — even forced re-runs.
            RuleStatus::SkippedByWhen
        } else if !when_skipped.contains(name)
            && (ck.was_interrupted(name) || interrupted_seeds.contains(name))
        {
            // Issue #1083/#1630: a `running`/`pending` execution record, a
            // persisted spawn-time `running` marker, or its durable
            // `interrupted_rules` form means the rule's fate is unknown. A
            // partially written output must never be read as completion, so
            // the freshness gate is bypassed — whether or not an older
            // completion record survived from an earlier run.
            RuleStatus::Interrupted
        } else if let Some(failure) = options
            .strict_verification
            .and_then(|strict| strict.failures.iter().find(|failure| failure.rule == *name))
        {
            RuleStatus::OutputVerificationFailed {
                reason: format!("strict output verification failed: {}", failure.reason),
            }
        } else if strict_invalidated.contains(name) && completed_original.contains(name) {
            RuleStatus::Cascaded {
                from: nearest_seed(name, dag, &strict_seeds),
            }
        } else if !completed_original.contains(name) {
            // A rule absent from the checkpoint can still be config-
            // invalidated — `run` puts it in force_rules, which bypasses
            // the executor freshness gate, so config invalidation wins here.
            if config_invalidated.contains(name) {
                RuleStatus::ConfigInvalidated
            } else if interrupted_invalidated.contains(name) {
                // Downstream of an interrupted rule that will re-run: never
                // skip it on a fresh-looking output derived from stale data.
                RuleStatus::Cascaded {
                    from: nearest_seed(name, dag, &seeds_for_cascade),
                }
            } else if config.get_rule(name).is_some_and(|rule| {
                rule_outputs_exist_fresh(rule, workdir, wildcard_values, Some(&ck.checksums))
            }) {
                // `run` applies the executor freshness gate to rules with
                // no checkpoint entry: up-to-date outputs skip even without
                // a completion record (issue #77 parity — crash leftovers).
                RuleStatus::SkippedFresh
            } else {
                RuleStatus::NeverCompleted
            }
        } else if config_invalidated.contains(name) {
            RuleStatus::ConfigInvalidated
        } else if manifest_invalidated.contains(name) {
            RuleStatus::InputInvalidated
        } else if tombstone_keep.contains(name)
            && !upstream_set.contains(name)
            && !interrupted_invalidated.contains(name)
        {
            // Outputs were deleted by design; nothing downstream needs them.
            RuleStatus::Skipped
        } else if upstream_set.contains(name) {
            // A completed producer whose outputs a dependent needs again —
            // it re-executes before that dependent. Attribute the nearest
            // dependent that triggered the regeneration.
            let upstream_seeds: HashSet<String> =
                missing_inputs.union(&will_run_seeds).cloned().collect();
            RuleStatus::CascadedUpstream {
                from: dependent_seed(name, dag, &upstream_seeds),
            }
        } else if let Some(rule) = config.get_rule(name)
            && !rule_outputs_exist(rule, workdir, wildcard_values)
        {
            RuleStatus::OutputsMissing
        } else if !clone.completed_rules.contains(name) {
            // Was completed at the start but the closure removed it — a
            // cascaded invalidation. Attribute the nearest seed.
            RuleStatus::Cascaded {
                from: nearest_seed(name, dag, &seeds_for_cascade),
            }
        } else {
            RuleStatus::Skipped
        };
        // Optional skip gate (local executor semantics): the executor
        // evaluates `optional_inputs_missing` BEFORE freshness and before
        // any would-run state (process.rs), so it overrides `SkippedFresh`
        // too (issue #1667 finding 3); `when`-false and checkpoint/tombstone
        // `Skipped` still dominate. Inputs covered by an earlier planned
        // rule that will provide them are satisfiable; evaluate in
        // topological order accumulating those outputs.
        let optional_gate_applies = options.optional_skip_gate
            && !matches!(status, RuleStatus::SkippedByWhen | RuleStatus::Skipped);
        let optional_missing = if optional_gate_applies {
            rule.and_then(|rule| optional_scan.missing_for(rule))
        } else {
            None
        };
        let mut status = if let Some(missing) = optional_missing {
            let unique: std::collections::BTreeSet<String> = missing.into_iter().collect();
            optional_skips.push(oxo_flow_core::readiness::OptionalSkipStatus {
                rule: name.clone(),
                missing: unique.into_iter().collect(),
            });
            RuleStatus::SkippedOptional
        } else {
            status
        };
        let mut provides_outputs =
            status_provides_planned_outputs(&status, tombstone_keep.contains(name));
        if status == RuleStatus::SkippedOptional {
            skipped_chain.insert(name.clone(), name.clone());
        }
        // #1624 propagation: a non-optional rule blocked by a skipped
        // optional chain never executes and provides no outputs, so it must
        // not satisfy downstream optional inputs; the plan reports it as a
        // blocked skip instead of `run`.
        if provides_outputs
            && let Some((_dep, root)) =
                blocked_skipped_dependency(name, rule, &status, dag, &skipped_chain)
        {
            skipped_chain.insert(name.clone(), root.clone());
            status = RuleStatus::BlockedOptionalDependency { root };
            provides_outputs = false;
        }
        if status.is_skip() {
            will_skip += 1;
        }
        if provides_outputs {
            if matches!(status, RuleStatus::Skipped | RuleStatus::SkippedFresh) {
                optional_scan.record_existing_rule(name);
            } else {
                optional_scan.record_rule(name);
            }
        }
        let detail = if status == RuleStatus::ConfigInvalidated {
            config_change_details.get(name).cloned()
        } else {
            None
        };
        plan.push(PreviewRule {
            name: name.clone(),
            status,
            detail,
            cutoff_upstreams: Vec::new(),
        });
    }
    if options.content_cutoff {
        // `own_cause`: rules whose re-execution is forced for a reason of
        // their own — changed definition/config, interrupted (and its
        // completed downstream), or strict output verification failure (and
        // its completed downstream). `run` excludes the same sets from its
        // cutoff gate, so these must never be announced as cut-off candidates.
        let own_cause: HashSet<&String> = config_report
            .directly_affected
            .iter()
            .chain(&config_report.sample_selection_exempt)
            .chain(interrupted_invalidated.iter())
            .chain(interrupted_seeds.iter())
            .chain(strict_invalidated.iter())
            .chain(strict_seeds.iter())
            .collect();
        annotate_possible_cutoffs(
            &mut plan,
            ck,
            config,
            dag,
            workdir,
            wildcard_values,
            &own_cause,
        );
    }

    // 5. Cascade chains for display: from each seed that was previously
    //    completed, walk dependents within the execution set.
    let mut cascade_chains: Vec<Vec<String>> = Vec::new();
    for seed in seeds_for_cascade.iter() {
        if !completed_original.contains(seed) {
            continue; // never completed — nothing was "infected"
        }
        let chain = cascade_chain(seed, dag, order_set.clone());
        if chain.len() > 1 {
            cascade_chains.push(chain);
        }
    }
    cascade_chains.sort_by(|a, b| a.first().cmp(&b.first()));

    let protected_outside = completed_original
        .iter()
        .filter(|name| !order_set.contains(name.as_str()))
        .count();

    RunPreview {
        checkpoint_path: checkpoint_path.to_path_buf(),
        checkpoint_modified: std::fs::metadata(checkpoint_path)
            .and_then(|m| m.modified())
            .ok(),
        completed_total: completed_original.len(),
        plan,
        will_skip,
        protected_outside,
        cascade_chains,
        post_invalidation_checkpoint,
        optional_skips,
    }
}

/// Walk dependents of `seed` (in execution-set order) that were completed —
/// the displayed infection chain.
fn cascade_chain(seed: &str, dag: &WorkflowDag, order_set: HashSet<&str>) -> Vec<String> {
    let mut chain = vec![seed.to_string()];
    let mut frontier = vec![seed.to_string()];
    let mut visited: HashSet<String> = frontier.iter().cloned().collect();
    while let Some(name) = frontier.pop() {
        let Ok(dependents) = dag.dependents(&name) else {
            continue;
        };
        let mut next: Vec<String> = dependents
            .into_iter()
            .filter(|d| order_set.contains(d.as_str()))
            .filter(|d| visited.insert(d.clone()))
            .collect();
        next.sort();
        chain.extend(next.iter().cloned());
        frontier.extend(next);
    }
    chain
}

/// The (sorted-first) missing-input rule that depends on `name` — the
/// "from" attribution for cascade-up.
fn dependent_seed(name: &str, dag: &WorkflowDag, seeds: &HashSet<String>) -> String {
    let mut sorted: Vec<&String> = seeds.iter().collect();
    sorted.sort();
    for seed in sorted {
        if let Ok(dependencies) = dag.dependencies(seed)
            && dependencies.iter().any(|d| d == name)
        {
            return seed.clone();
        }
    }
    "<unknown>".to_string()
}

/// Nearest invalidation seed that reaches `rule` through dependents.
fn nearest_seed(rule: &str, dag: &WorkflowDag, seeds: &HashSet<String>) -> String {
    if seeds.contains(rule) {
        return rule.to_string();
    }
    // BFS upstream along dependencies: prefer the first seed in
    // lexicographic order for deterministic output.
    let mut sorted_seeds: Vec<&String> = seeds.iter().collect();
    sorted_seeds.sort();
    for seed in sorted_seeds {
        if let Some(path) = dag_path_exists(seed, rule, dag) {
            let _ = path;
            return seed.clone();
        }
    }
    "<unknown>".to_string()
}

/// Whether `from` can reach `to` via dependency edges (BFS).
fn dag_path_exists(from: &str, to: &str, dag: &WorkflowDag) -> Option<usize> {
    let mut frontier = vec![(from.to_string(), 0)];
    let mut visited: HashSet<String> = frontier.iter().map(|(n, _)| n.clone()).collect();
    while let Some((name, depth)) = frontier.pop() {
        if name == to {
            return Some(depth);
        }
        let Ok(dependents) = dag.dependents(&name) else {
            continue;
        };
        for dependent in dependents {
            if visited.insert(dependent.clone()) {
                frontier.push((dependent, depth + 1));
            }
        }
    }
    None
}

/// The "will execute" seed predicate shared by run's lazy cascade-up and
/// the dry-run preview's tombstone cascade: a rule re-executes when it
/// never completed, or when it completed but is not a kept tombstone, is
/// not when-gated off, and its outputs are gone. One implementation — the
/// hand mirror in run/mod.rs was the next mirror to drift.
pub(crate) fn will_run_seed(
    name: &str,
    completed_rules: &std::collections::BTreeSet<String>,
    tombstone_keep: &std::collections::HashSet<String>,
    config: &WorkflowConfig,
    wildcard_values: &HashMap<String, String>,
    workdir: &Path,
    when_workdir: Option<&Path>,
) -> bool {
    if !completed_rules.contains(name) {
        return true;
    }
    !tombstone_keep.contains(name)
        && !config
            .get_rule(name)
            .is_some_and(|rule| when_condition_false(rule, config, wildcard_values, when_workdir))
        && config
            .get_rule(name)
            .is_some_and(|rule| !rule_outputs_exist(rule, workdir, wildcard_values))
}

/// Whether every declared output of the rule exists (the same check `run`
/// performs before re-submitting a completed rule). Delegates to the shared
/// core helper so the reclaim gate in `oxo-flow-core` cannot drift from the
/// replay gate here.
pub fn rule_outputs_exist(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> bool {
    oxo_flow_core::executor::checkpoint::rule_outputs_exist(rule, workdir, wildcard_values)
}

/// Everything `detect_input_manifest_invalidations` reports:
/// `(mismatched, missing_inputs, baselined, sample_selection_driven,
/// input_diffs, symlink_notices)` — the fields mirror the doc comment of
/// the detect function.
pub type ManifestInvalidations = (
    HashSet<String>,
    HashSet<String>,
    usize,
    HashSet<String>,
    HashMap<String, Vec<String>>,
    Vec<String>,
);

/// Compare completed rules' input manifests against the current file set.
///
/// Returns (content-mismatched rule names, rules whose inputs are MISSING,
/// number of legacy-baseline adoptions, rules whose only mismatch is the
/// engine-injected sample-selection change, per-rule input diffs, first-seen
/// symlink notices). The
/// missing set drives cascade-up: the completed producers of those inputs
/// must re-execute first. The sample-selection set stays completed — its
/// mismatch does not invalidate (issue #142 M1, documented run.md contract)
/// and is surfaced as a warning by the caller. The diff map (issue #926
/// P0) holds one `ManifestChange::describe` line per changed file for
/// every invalidated rule, so the run/preview output can say WHAT changed
/// (size collapse → `(TRUNCATED)`, symlink churn → `[symlink]`) instead of
/// only THAT it changed; sample-selection mismatches carry no diffs (the
/// engine-injected sample list can be hundreds of lines of noise). The
/// notice list (issue #926 P0 item 3) carries one deduplicated, sorted
/// `input <path> is a symlink → <target>` line per first-seen symlinked
/// input across ALL completed rules — display-only facts, so a notice can
/// appear while the manifests still match; the caller prints them.
///
/// Mutates `ck` by recording baselines for legacy checkpoints — exactly
/// like `run` does; pass a clone for a read-only preview.
pub fn detect_input_manifest_invalidations(
    ck: &mut CheckpointState,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> ManifestInvalidations {
    let mut mismatched: HashSet<String> = HashSet::new();
    let mut missing_inputs: HashSet<String> = HashSet::new();
    let mut baselined = 0usize;
    let mut sample_selection_driven: HashSet<String> = HashSet::new();
    let mut input_diffs: HashMap<String, Vec<String>> = HashMap::new();
    // First-seen symlink notices (issue #926 P0): "input X is a symlink →
    // <target>", deduped (a BTreeSet both dedupes and orders), collected
    // from every rule's current manifest regardless of invalidation.
    let mut symlink_notices: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for name in order {
        if !ck.completed_rules.contains(name) {
            continue;
        }
        // A rule whose recorded when-verdict is false was gated off — its
        // inputs are absent by design and snapshotting only re-flags them
        // (issue #757 part 3; #690/#747 reconcile the rule itself).
        if ck.when_verdicts.get(name) == Some(&false) {
            continue;
        }
        let Some(rule) = config.get_rule(name) else {
            continue;
        };
        match oxo_flow_core::executor::checkpoint::snapshot_input_manifest(
            rule,
            workdir,
            wildcard_values,
            &storage_resolver(),
            // Preview estimates recompute every time; no run memo exists here.
            None,
        ) {
            Ok(Some(current)) => {
                // First-seen symlink notice (issue #926 P0 item 3): the
                // recorded facts are display-only (never compared by
                // entry_matches), so say once per run what resolves through
                // a symlink — the write-through-symlink hazard the issue
                // documents lives exactly here.
                for entry in &current {
                    if entry.is_symlink
                        && let Some(target) = &entry.link_target
                    {
                        symlink_notices
                            .insert(format!("input {} is a symlink → {}", entry.path, target));
                    }
                }
                match ck.input_manifests.get(name) {
                    Some(recorded)
                        if oxo_flow_core::executor::checkpoint::manifests_match(
                            recorded, &current,
                        ) => {}
                    Some(recorded) => {
                        // The file set changed — but if the change is exactly
                        // the engine's injected sample list (expand_inputs over
                        // config.samples_list / samples_<group> / pairs_list),
                        // toggling --samples must stay cheap (run.md contract):
                        // the rule stays completed, its outputs keep reflecting
                        // the previous run's sample set. Anything else — a
                        // genuine file edit, a user-touched set — invalidates
                        // as before (issue #142 M1).
                        if manifest_mismatch_is_sample_selection(rule, recorded, &current, config) {
                            sample_selection_driven.insert(name.clone());
                        } else {
                            // Carry WHAT changed (issue #926 P0): per-entry
                            // old→new facts, sorted by path for deterministic
                            // output.
                            let diffs = oxo_flow_core::executor::checkpoint::manifest_changes(
                                recorded, &current,
                            )
                            .into_iter()
                            .map(|c| c.describe())
                            .collect::<Vec<_>>();
                            input_diffs.insert(name.clone(), diffs);
                            mismatched.insert(name.clone());
                        }
                    }
                    None => {
                        // Legacy baseline: adopt the current set.
                        ck.record_input_manifest(name, current);
                        baselined += 1;
                    }
                }
            }
            Ok(None) => {}
            Err(_) => {
                // Inputs cannot be resolved — files are missing. If every
                // unresolvable input is absent by design, nothing needs to
                // happen: the rule stays completed. Genuinely missing inputs
                // invalidate the rule and cascade up to the producers.
                let missing = oxo_flow_core::executor::checkpoint::missing_input_patterns(
                    rule,
                    workdir,
                    wildcard_values,
                );
                let input_kind =
                    oxo_flow_core::dag::InputPathKind::of_with_config(rule, wildcard_values);
                let explained_by_absent_design = !missing.is_empty()
                    && missing.iter().all(|pattern| {
                        let producers = dag.producers_for_input(
                            pattern,
                            input_kind.clone(),
                            Some(name.as_str()),
                        );
                        if producers.is_empty() {
                            // No producer in the DAG at all: the pattern's
                            // producer rule was never instantiated (input_groups
                            // matched no files, or the endedness filter dropped
                            // the branch — issue #633). For an optional rule
                            // (`optional = true`/`"any"`) that is absent by
                            // design, same as a tombstone — the runtime skip
                            // semantics already governed the original run. For
                            // a required rule it is a genuinely missing
                            // external input (e.g. a deleted raw file) and must
                            // invalidate: silence would serve stale results.
                            rule.optional.is_optional()
                        } else {
                            // Every producer for the input (all writers under a
                            // directory) must be absent by design: either a
                            // completed tombstone whose outputs were deleted after
                            // dependents finished, or a producer whose recorded
                            // when-verdict is false (skipped in this configuration,
                            // issue #757 part 2 — the same reconciliation
                            // #690/#747 apply to the rule itself). A live producer
                            // means the missing input is genuinely unexpected.
                            producers.iter().all(|producer| {
                                (ck.tombstones.contains_key(*producer)
                                    && ck.completed_rules.contains(*producer))
                                    || ck.when_verdicts.get(*producer) == Some(&false)
                            })
                        }
                    });
                if !explained_by_absent_design {
                    mismatched.insert(name.clone());
                    missing_inputs.insert(name.clone());
                }
            }
        }
    }
    (
        mismatched,
        missing_inputs,
        baselined,
        sample_selection_driven,
        input_diffs,
        symlink_notices.into_iter().collect::<Vec<_>>(),
    )
}

/// Everything `detect_protected_tree_drift` reports: `(drift_lines,
/// baselined, warnings)` — one `ManifestChange::describe` line per drifted
/// file across all protected trees, the number of first-observation baseline
/// adoptions, and per-tree warnings (unreadable tree, deferred adoption).
pub type ProtectedTreeDrift = (Vec<String>, usize, Vec<String>);

/// Diff every `[engine] protected_data_trees` entry against its recorded
/// baseline manifest (issue #935 P1).
///
/// Trees are workdir-relative config values; the baseline lives in the
/// checkpoint (`protected_tree_baselines`, keyed by the normalized
/// workdir-relative tree path). First observation adopts the current tree
/// content as the baseline (exactly like legacy input-manifest adoption);
/// every later observation diffs size/mtime/hash per file and reports one
/// `ManifestChange::describe` line per change — a vendor FASTQ truncated to
/// 0 B shows up as `raw/X.fastq.gz: 22.7 GiB @… → 0 B @… (TRUNCATED)`.
///
/// Behavior per tree state:
/// - absent tree (`Ok(None)` from the snapshot): deferred adoption — no
///   baseline is recorded, so populating the tree later is not flagged as
///   wholesale drift;
/// - unreadable tree (`Err`): a warning line (the walk can fail mid-flight
///   on a permission/error) — drift detection must never crash a run;
/// - first observation: baseline adopted, counted in `baselined`;
/// - matching baseline: nothing reported;
/// - mismatch: one drift line per changed/removed/added file, sorted by
///   path (`manifest_changes` already sorts).
///
/// Mutates `ck` by recording new baselines — pass a clone for a read-only
/// preview (same contract as [`detect_input_manifest_invalidations`]).
pub fn detect_protected_tree_drift(
    ck: &mut CheckpointState,
    config: &WorkflowConfig,
    workdir: &Path,
) -> ProtectedTreeDrift {
    let mut drift_lines: Vec<String> = Vec::new();
    let mut baselined = 0usize;
    let mut warnings: Vec<String> = Vec::new();
    // BTreeSet: deterministic order across runs regardless of the config
    // value order (persisted artifacts are order-independent).
    let trees: std::collections::BTreeSet<&String> = config
        .engine
        .as_ref()
        .map(|e| e.protected_data_trees())
        .unwrap_or(&[])
        .iter()
        .collect();
    for tree in trees {
        // Normalize the key: workdir-relative (leading `./` and trailing `/`
        // stripped) so `raw/`, `./raw/`, and `raw` share one baseline. The
        // shared core validator (issue #1764) rejects absolute / `..`
        // entries; belt and braces here skips them with a warning instead
        // of walking them (config validation should have caught them).
        let rel = oxo_flow_core::config::normalize_protected_tree_entry(tree);
        if rel.is_empty() {
            warnings.push("protected_data_trees: empty path value ignored".to_string());
            continue;
        }
        let abs = match oxo_flow_core::config::resolve_protected_tree_path(workdir, tree) {
            Ok(path) => path,
            Err(reason) => {
                warnings.push(format!("protected_data_trees: {reason} — skipped"));
                continue;
            }
        };
        match oxo_flow_core::executor::checkpoint::snapshot_protected_tree(&abs, workdir) {
            Ok(Some(current)) => match ck.protected_tree_baselines.get(&rel) {
                Some(recorded)
                    if oxo_flow_core::executor::checkpoint::manifests_match(recorded, &current) =>
                {
                    // Baseline still matches — nothing to report.
                }
                Some(recorded) => {
                    for change in
                        oxo_flow_core::executor::checkpoint::manifest_changes(recorded, &current)
                    {
                        drift_lines.push(change.describe());
                    }
                }
                None => {
                    // First observation: adopt the current content.
                    ck.record_protected_tree_baseline(&rel, current);
                    baselined += 1;
                }
            },
            Ok(None) => {
                // Tree does not exist yet: defer adoption (an empty baseline
                // would flag the tree's eventual population as drift).
            }
            Err(e) => {
                warnings.push(format!("protected tree {rel}/ not readable: {e}"));
            }
        }
    }
    (drift_lines, baselined, warnings)
}

/// Whether a recorded-vs-current input-manifest mismatch is caused solely by
/// the engine's injected sample-list values changing between runs (issue
/// #142 M1).
///
/// The documented contract (run.md): `samples_list` / `samples_<group>` /
/// `pairs_list` / `paired_pairs_list` are engine-injected and never trigger
/// invalidation, so
/// toggling `--samples` stays cheap. Config-impact detection already
/// excludes those keys; the input-manifest path must too — a gather rule
/// whose input list is baked from `expand_inputs` over `config.samples_list`
/// would otherwise re-run on every subset run and overwrite cohort outputs
/// with a subset table.
///
/// Three conditions, ALL verified — the exclusion is never broad:
/// 1. Some `expand_inputs` pattern of the rule resolves against an
///    engine-injected config key; any other input source keeps normal
///    (invalidate) behavior.
/// 2. Re-expanding under the CURRENT config reproduces the CURRENT manifest
///    path set exactly — the file set is fully determined by the injected
///    value; a user-added/removed/touched file set would not reproduce.
/// 3. Every path present in BOTH manifests is content-identical — a real
///    edit to a file the rule consumes still invalidates.
fn manifest_mismatch_is_sample_selection(
    rule: &Rule,
    recorded: &[oxo_flow_core::executor::checkpoint::InputManifestEntry],
    current: &[oxo_flow_core::executor::checkpoint::InputManifestEntry],
    config: &WorkflowConfig,
) -> bool {
    let Some(expected) = engine_expanded_inputs_from_injected(rule, config) else {
        return false;
    };
    // (2) The current manifest must be exactly the engine-derived set.
    let expected_paths: HashSet<&str> = expected.iter().map(String::as_str).collect();
    let current_paths: HashSet<&str> = current.iter().map(|e| e.path.as_str()).collect();
    if current_paths != expected_paths {
        return false;
    }
    // (3) Overlapping entries must be identical (size/hash-aware — the
    // `PartialEq` on entries covers remote etags too).
    let current_by_path: HashMap<&str, &oxo_flow_core::executor::checkpoint::InputManifestEntry> =
        current.iter().map(|e| (e.path.as_str(), e)).collect();
    recorded
        .iter()
        .filter(|r| current_by_path.contains_key(r.path.as_str()))
        .all(|r| current_by_path[r.path.as_str()] == r)
}

/// The input paths a rule's `expand_inputs` patterns bake to under the
/// CURRENT config — the same resolution `expand_wildcards` applies at run
/// start (config.rs: `resolve_config_list` + `cartesian_expand`, literal
/// lists, and per-instance `[[values]]` bindings).
///
/// Returns None when no `expand_inputs` pattern resolves against an
/// engine-injected config key (`samples_list` / `samples_<group>` /
/// `pairs_list` / `paired_pairs_list`) — the only rules whose manifest
/// mismatch can be a pure
/// sample-selection change. `[[values]]` per-instance bindings are not
/// re-applied here: a pattern depending on them fails the path-set
/// reproduction check (condition 2) and falls back to normal invalidation —
/// conservative by construction.
fn engine_expanded_inputs_from_injected(
    rule: &Rule,
    config: &WorkflowConfig,
) -> Option<Vec<String>> {
    let mut touched_injected = false;
    let mut expanded: Vec<String> = Vec::new();
    for exp in &rule.expand_inputs {
        let mut variables: HashMap<String, Vec<String>> = HashMap::new();
        for (var_name, var_ref) in &exp.variables {
            let referenced = var_ref.strip_prefix("config.").unwrap_or(var_ref);
            if oxo_flow_core::config_impact::is_engine_injected_key(referenced) {
                touched_injected = true;
            }
            if let Some(vals) = config.resolve_config_list(var_ref) {
                variables.insert(var_name.clone(), vals);
            } else if var_ref.starts_with('[') && var_ref.ends_with(']') {
                let inner = &var_ref[1..var_ref.len() - 1];
                let vals = inner
                    .split(',')
                    .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                variables.insert(var_name.clone(), vals);
            } else {
                variables.insert(var_name.clone(), vec![var_ref.clone()]);
            }
        }
        match oxo_flow_core::wildcard::cartesian_expand(&exp.pattern, &variables) {
            Ok(paths) => expanded.extend(paths),
            Err(error) => {
                // The preview comparison is best-effort: an expansion past
                // the shared combination cap falls back to normal
                // invalidation (conservative by construction, same as the
                // per-instance-bindings gap below).
                tracing::warn!("expand_inputs preview skipped: {error}");
                return None;
            }
        }
    }
    touched_injected.then_some(expanded)
}

/// Remove the completed UPSTREAM dependencies of `seeds` from the completed
/// set (cascade-up): a rule whose inputs are missing needs its producers to
/// re-execute first. Returns every affected producer, sorted.
pub(crate) fn cascade_up(
    ck: &mut CheckpointState,
    dag: &WorkflowDag,
    seeds: &HashSet<String>,
) -> Vec<String> {
    let mut upstream: HashSet<String> = HashSet::new();
    for seed in seeds {
        if let Ok(dependencies) = dag.dependencies(seed) {
            for dep in dependencies {
                if ck.completed_rules.contains(&dep) {
                    upstream.insert(dep);
                }
            }
        }
    }
    for name in &upstream {
        ck.completed_rules.remove(name);
    }
    let mut names: Vec<String> = upstream.into_iter().collect();
    names.sort();
    names
}

/// Remove completed TOMBSTONED producers needed by `seeds` (rules that will
/// execute) from the completed set — lazy regeneration: a temporary rule's
/// outputs were deleted by design, so any rule about to consume them needs
/// its producer to re-execute first. Walks transitively so a chain of
/// tombstoned producers regenerates from the deepest one. Returns every
/// affected producer, sorted.
pub(crate) fn cascade_up_tombstoned(
    ck: &mut CheckpointState,
    dag: &WorkflowDag,
    seeds: &HashSet<String>,
) -> Vec<String> {
    let mut upstream: HashSet<String> = HashSet::new();
    let mut frontier: Vec<String> = seeds.iter().cloned().collect();
    while let Some(name) = frontier.pop() {
        let Ok(dependencies) = dag.dependencies(&name) else {
            continue;
        };
        for dep in dependencies {
            if ck.tombstones.contains_key(&dep)
                && ck.completed_rules.contains(&dep)
                && upstream.insert(dep.clone())
            {
                frontier.push(dep);
            }
        }
    }
    for name in &upstream {
        ck.completed_rules.remove(name);
    }
    let mut names: Vec<String> = upstream.into_iter().collect();
    names.sort();
    names
}

/// Remove `seeds` and their DAG downstream from the completed set, returning
/// every affected name (the same cascade `run` applies, issue #72).
pub(crate) fn invalidate_with_downstream(
    ck: &mut CheckpointState,
    dag: &WorkflowDag,
    seeds: &HashSet<String>,
) -> Vec<String> {
    let mut invalidated: HashSet<String> = seeds.clone();
    let mut frontier: Vec<String> = seeds.iter().cloned().collect();
    while let Some(name) = frontier.pop() {
        if let Ok(dependents) = dag.dependents(&name) {
            for dependent in dependents {
                if invalidated.insert(dependent.clone()) {
                    frontier.push(dependent);
                }
            }
        }
    }
    for name in &invalidated {
        ck.completed_rules.remove(name);
    }
    let mut names: Vec<String> = invalidated.into_iter().collect();
    names.sort();
    names
}

/// Whether the rule's `when` condition evaluates to false against the
/// merged config — the same inputs `run` evaluates it with (typed config
/// values win over string wildcard values; `wildcard.<key>` predicates
/// resolve against the rule's per-instance scope; process.rs mirrors this).
/// `file_exists(...)` resolves against the workflow root (issue #241).
pub(crate) fn when_condition_false(
    rule: &Rule,
    config: &WorkflowConfig,
    wildcard_values: &HashMap<String, String>,
    workdir: Option<&Path>,
) -> bool {
    config.when_condition_false_with_workdir(rule, wildcard_values, workdir)
}

/// Every rule whose template `when` evaluates false under the merged
/// config — the seed set both `run` and `dry-run` prune their plans with
/// (#882/#883, issue #247). `workdir` is the run workdir used for relative
/// runtime-reader `when` paths (issue #1669 review).
pub(crate) fn when_false_rules(
    config: &WorkflowConfig,
    wildcard_values: &HashMap<String, String>,
    workdir: Option<&Path>,
) -> std::collections::HashSet<String> {
    config
        .rules
        .iter()
        .filter(|rule| when_condition_false(rule, config, wildcard_values, workdir))
        .map(|rule| rule.name.clone())
        .collect()
}

/// `(direct, when_skipped)`: rules whose own `when` gate evaluates false
/// under `config`, plus the dependents the SOURCE-AWARE execution-order
/// predicate actually prunes (absent from the plan). Unlike a pure DAG
/// closure, a dependent whose hard input file already exists in `workdir`
/// is NOT pruned and stays in the order — so it must remain an interrupted
/// rerun seed and cascade into its completed downstream (issue #1630
/// re-review). Shared by reconcile and preview so plans cannot drift.
pub(crate) fn when_skipped_rules(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    wildcard_values: &HashMap<String, String>,
    workdir: &Path,
    when_workdir: Option<&Path>,
) -> (HashSet<String>, HashSet<String>) {
    let direct = when_false_rules(config, wildcard_values, when_workdir);
    // The DAG-level full-order predicate is the same source-aware one
    // `run`/`dry-run` use (`run_workdir_check`); its second element is the
    // set of newly-pruned dependents (the direct seeds stay in order).
    let newly_pruned: HashSet<String> = dag
        .execution_order_for_targets_skipping_with_source_check(&[], &direct, &|path| {
            crate::commands::run::run_workdir_check(Some(workdir), path)
        })
        .map(|(_, pruned)| pruned.into_iter().collect())
        // Fail safe on an unexpected DAG error: only direct seeds are
        // skipped; dependents stay active seeds rather than trusting stale
        // outputs.
        .unwrap_or_default();
    let mut skipped = direct.clone();
    skipped.extend(newly_pruned);
    (direct, skipped)
}

/// The profile names available in `<workflow-dir>/profiles/` — `<NAME>`
/// from every `<NAME>.toml` / `<NAME>.oxoflow` file, sorted and deduped.
fn available_profiles(workflow_dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(workflow_dir.join("profiles")) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            for ext in [".toml", ".oxoflow"] {
                if let Some(stripped) = name.strip_suffix(ext) {
                    return Some(stripped.to_string());
                }
            }
            None
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Whether a profile name is a single path component.
///
/// Profile files live directly under `<workflow-dir>/profiles/`. A name with
/// a path separator, a drive/stream colon, or `.`/`..` traversal would let a
/// `--profile` value read a file outside that directory — `run` always
/// joined the name, but `resume` now takes the profile from a checkpoint and
/// exposes the same lookup, so the boundary is enforced in one place.
///
/// Only the path SHAPE is restricted: any non-empty component that is not a
/// traversal is accepted, so a legitimate `profiles/测试.toml` (or one with a
/// space) stays reachable instead of being listed as available yet reported
/// "not found".
fn is_valid_profile_name(profile_name: &str) -> bool {
    !profile_name.is_empty()
        && profile_name != "."
        && profile_name != ".."
        && !profile_name.contains(['/', '\\', ':'])
}

/// Resolve a profile name to its file under `<workflow_dir>/profiles/`
/// (`.toml` before `.oxoflow`) — the single lookup both `merge_profile` and
/// `resume`'s cluster re-attach use, so "is this profile available?" can
/// never be answered differently by the two paths (issue #1427).
pub(crate) fn profile_file(workflow_dir: &Path, profile_name: &str) -> Option<std::path::PathBuf> {
    if !is_valid_profile_name(profile_name) {
        return None;
    }
    [
        workflow_dir
            .join("profiles")
            .join(format!("{profile_name}.toml")),
        workflow_dir
            .join("profiles")
            .join(format!("{profile_name}.oxoflow")),
    ]
    .into_iter()
    .find(|p| p.exists())
}

/// The one "profile not found" diagnostic `run`/`resume` share: names the
/// missing profile and lists what IS available, so a typo (or a profile file
/// deleted after the original run) is actionable from the message alone.
pub(crate) fn profile_not_found(workflow_dir: &Path, profile_name: &str) -> anyhow::Error {
    let available = available_profiles(workflow_dir);
    let hint = if available.is_empty() {
        "the profiles/ directory does not exist or contains no .toml/.oxoflow profile files"
            .to_string()
    } else {
        format!("available profiles: {}", available.join(", "))
    };
    anyhow::anyhow!(
        "profile '{}' not found in profiles/ directory ({hint})",
        profile_name
    )
}

/// Merge a profile's `[config]` table into the workflow config — the same
/// semantics `run` applies. Profile values only FILL IN keys the workflow
/// does not set (`or_insert`); profile lookup is workflow-dir-only:
/// `<workflow-dir>/profiles/<NAME>.toml`, then `.oxoflow`; a missing
/// profile is a HARD error naming every available profile (issue #142 H4 —
/// a typo'd `--profile` previously warned and ran with the wrong config).
pub(crate) fn merge_profile(
    config: &mut WorkflowConfig,
    profile_name: &str,
    workflow_dir: &Path,
) -> Result<()> {
    use colored::Colorize;

    merge_profile_silent(config, profile_name, workflow_dir)?;
    eprintln!(
        "{} Applied config values from profile '{}'",
        "Profile:".bold().cyan(),
        profile_name
    );
    Ok(())
}

/// [`merge_profile`] without the narration line — callers that will re-merge
/// the same profile through another surface (`resume` delegates to `run`,
/// which prints once) use this so the operator sees one "Profile: Applied…"
/// line, not two.
pub(crate) fn merge_profile_silent(
    config: &mut WorkflowConfig,
    profile_name: &str,
    workflow_dir: &Path,
) -> Result<()> {
    let Some(path) = profile_file(workflow_dir, profile_name) else {
        return Err(profile_not_found(workflow_dir, profile_name));
    };
    let profile_content = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read profile {}", path.display()))?;
    // NOTE: `toml::Value::from_str` in toml 1.x parses a SINGLE inline
    // value, not a document — `[config]` would fail with "unexpected
    // content". Parse the document explicitly (this also fixes the
    // pre-existing run --profile bug the shared extraction surfaced).
    let profile_toml: toml::Value = toml::from_str(&profile_content)
        .with_context(|| format!("failed to parse profile {}", path.display()))?;
    // The core merge honors `[workflow] profile_mode = "fill" | "override"`
    // (default fill = the legacy or_insert behavior; override replaces
    // workflow values — the "cluster profile switches threads/memory" case).
    config
        .merge_profile(&profile_toml)
        .map_err(|e| anyhow::anyhow!("profile '{}' merge failed: {e}", profile_name))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxo_flow_core::config::WorkflowConfig;
    use oxo_flow_core::executor::checkpoint::{RuleRunRecord, snapshot_input_manifest};

    /// Issue #241: a `when` with a relative `file_exists(...)` gate must
    /// resolve against the workflow root — the process cwd is irrelevant.
    /// Regression scenario from the snparcher port: launching from a
    /// different directory silently flipped every gated rule.
    #[test]
    fn when_file_exists_resolves_against_workflow_root_not_cwd() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("panel.bed"), b"chr1\t1\t100").unwrap();
        let wf_path = dir.path().join("wf.oxoflow");
        std::fs::write(
            &wf_path,
            r#"
[workflow]
name = "t"
version = "1.0"

[[rules]]
name = "gen"
input = []
output = ["out.txt"]
when = 'file_exists("panel.bed")'
shell = "echo hi > {output[0]}"
"#,
        )
        .unwrap();

        // Load via from_file (like run does): base_dir = workflow parent.
        let config = WorkflowConfig::from_file(&wf_path).unwrap();
        let rule = &config.rules[0];
        let wildcard_values = HashMap::new();

        // Gate is true regardless of process cwd (this test process's cwd is
        // the repo root, which has no panel.bed).
        assert!(
            !when_condition_false(rule, &config, &wildcard_values, Some(dir.path())),
            "gate must resolve panel.bed against the workflow root, not cwd"
        );

        // And from a genuinely different cwd, same verdict. The cwd dance
        // takes the crate-shared CWD_LOCK (commands/mod.rs — issue #982
        // P1-1): parallel tests that resolve relative paths against the
        // process cwd must not run while the cwd is elsewhere. RestoreCwd
        // restores even on panic, so a failure here can't cascade into
        // every sibling failing on a deleted-cwd path.
        let _cwd = crate::commands::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let elsewhere = tempfile::tempdir().unwrap();
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(elsewhere.path()).unwrap();
        let _restore = crate::commands::RestoreCwd(prev);
        let verdict = when_condition_false(rule, &config, &wildcard_values, Some(dir.path()));
        drop(_restore);
        drop(_cwd);
        assert!(!verdict, "changing the process cwd must not flip the gate");
    }

    /// Fixture: two samples, trim → align per sample, one queue-level combine.
    /// All input/output files exist so snapshots resolve.
    fn fixture(
        dir: &std::path::Path,
    ) -> (
        WorkflowConfig,
        WorkflowDag,
        Vec<String>,
        HashMap<String, String>,
    ) {
        let toml = r#"
[workflow]
name = "t"
version = "1.0"

[config]
ref = "ref.fa"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2"]

[[rules]]
name = "trim"
input = ["raw/{sample}.fq"]
output = ["trimmed/{sample}.fq"]
shell = "cp {input[0]} {output[0]}"

[[rules]]
name = "align"
input = ["trimmed/{sample}.fq"]
output = ["aligned/{sample}.bam"]
depends_on = ["trim"]
shell = "cp {input[0]} {output[0]}"

[[rules]]
name = "combine"
input = ["aligned/*.bam"]
output = ["combined.bam"]
depends_on = ["align"]
shell = "cat {input[0]} > {output[0]} && echo {config.ref}"
"#;
        // Files the rules read and write.
        for f in [
            "raw/S1.fq",
            "raw/S2.fq",
            "trimmed/S1.fq",
            "trimmed/S2.fq",
            "aligned/S1.bam",
            "aligned/S2.bam",
            "combined.bam",
        ] {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "data1").unwrap();
        }

        let mut config = WorkflowConfig::parse(toml).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let wildcard_values = crate::commands::run::config_placeholder_values(&config.config);
        (config, dag, order, wildcard_values)
    }

    fn completed_checkpoint(
        config: &WorkflowConfig,
        order: &[String],
        dir: &std::path::Path,
        wildcard_values: &HashMap<String, String>,
    ) -> CheckpointState {
        let mut ck = CheckpointState::new();
        for name in order {
            ck.completed_rules.insert(name.clone());
            if let Some(rule) = config.get_rule(name)
                && let Ok(Some(manifest)) =
                    snapshot_input_manifest(rule, dir, wildcard_values, &storage_resolver(), None)
            {
                ck.record_input_manifest(name, manifest);
            }
        }
        ck
    }

    fn sensitive() -> HashSet<String> {
        HashSet::new()
    }

    fn run_preview(
        ck: &CheckpointState,
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        order: &[String],
        dir: &std::path::Path,
        wildcard_values: &HashMap<String, String>,
    ) -> RunPreview {
        preview_run_plan(
            ck,
            config,
            dag,
            order,
            dir,
            wildcard_values,
            &sensitive(),
            &config.workflow.interpreter_map,
            &dir.join(".oxo-flow/checkpoint.json"),
            false,
            false,
        )
    }

    fn status_of<'a>(preview: &'a RunPreview, name: &str) -> &'a RuleStatus {
        &preview
            .plan
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("{name} missing from plan"))
            .status
    }

    fn fixture_with_when(
        threshold: &str,
    ) -> (
        WorkflowConfig,
        WorkflowDag,
        Vec<String>,
        HashMap<String, String>,
    ) {
        let toml = format!(
            r#"
[workflow]
name = "t"
version = "1.0"

[config]
threshold = {threshold}

[[rules]]
name = "fast"
input = ["in.txt"]
output = ["out.txt"]
when = "config.threshold >= 10"
shell = "cp in.txt out.txt"
"#
        );
        let mut config = WorkflowConfig::parse(&toml).unwrap();
        config.apply_defaults();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let wildcard_values = config.config_placeholder_values();
        (config, dag, order, wildcard_values)
    }

    #[test]
    fn missing_input_cascades_up_to_completed_producer() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);

        // Delete the trim output: align's manifest snapshot now errors.
        std::fs::remove_file(dir.path().join("trimmed/S1.fq")).unwrap();

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "trim_cohort_S1"),
            &RuleStatus::CascadedUpstream {
                from: "align_cohort_S1".to_string()
            },
            "the completed producer re-executes first"
        );
        assert_eq!(
            status_of(&preview, "align_cohort_S1"),
            &RuleStatus::InputInvalidated
        );
    }

    #[test]
    fn tombstoned_rule_stays_skipped_while_dependents_complete() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let mut ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);
        // Simulate a past tombstone: trim_S1's outputs deleted, recorded.
        ck.tombstones.insert(
            "trim_cohort_S1".to_string(),
            vec!["trimmed/S1.fq".to_string()],
        );
        std::fs::remove_file(dir.path().join("trimmed/S1.fq")).unwrap();

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "trim_cohort_S1"),
            &RuleStatus::Skipped,
            "nothing downstream needs the output — stay skipped"
        );
        assert_eq!(status_of(&preview, "align_cohort_S1"), &RuleStatus::Skipped);
    }

    #[test]
    fn directory_input_absent_by_design_settles_for_tombstone_and_when_skipped_producer() {
        // Issue #1633 review: checkpoint reconciliation must use the shared
        // directory-aware producer lookup. A missing directory input whose
        // upstream producer was tombstoned or when-skipped is absent by
        // design and the completed consumer stays settled; a live producer
        // means genuine invalidation.
        let toml = r#"
[workflow]
name = "dirrec"
version = "1.0"

[[rules]]
name = "prep"
output = ["qc/a.txt"]
shell = "mkdir -p qc && echo x > qc/a.txt"

[[rules]]
name = "summary"
input = ["qc/"]
output = ["summary.txt"]
shell = "cat qc/a.txt > summary.txt"
"#;
        for mode in ["tombstone", "when_skipped", "live"] {
            let dir = tempfile::tempdir().unwrap();
            for f in ["qc/a.txt", "summary.txt"] {
                let p = dir.path().join(f);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, "data").unwrap();
            }
            let mut config = WorkflowConfig::parse(toml).unwrap();
            config.apply_defaults();
            config.expand_wildcards().unwrap();
            let dag = WorkflowDag::from_rules(&config.rules).unwrap();
            let order = dag.execution_order().unwrap();
            let wildcard_values = crate::commands::run::config_placeholder_values(&config.config);
            let mut ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);
            assert!(
                ck.input_manifests.contains_key("summary"),
                "fixture precondition: summary recorded its directory manifest"
            );
            match mode {
                "tombstone" => {
                    ck.tombstones
                        .insert("prep".to_string(), vec!["qc/a.txt".to_string()]);
                }
                "when_skipped" => {
                    ck.when_verdicts.insert("prep".to_string(), false);
                }
                _ => {}
            }
            std::fs::remove_dir_all(dir.path().join("qc")).unwrap();

            let (mismatched, missing_inputs, _, _, _, _) = detect_input_manifest_invalidations(
                &mut ck,
                &config,
                &dag,
                &order,
                dir.path(),
                &wildcard_values,
            );
            if mode == "live" {
                assert!(
                    mismatched.contains("summary") && missing_inputs.contains("summary"),
                    "a live producer leaves the missing directory a genuine invalidation"
                );
            } else {
                assert!(
                    !mismatched.contains("summary"),
                    "mode {mode}: absent-by-design directory must not invalidate its consumer"
                );
                assert!(
                    !missing_inputs.contains("summary"),
                    "mode {mode}: absent-by-design directory must not cascade-up"
                );
            }
        }
    }

    #[test]
    fn tombstoned_producer_regenerates_when_dependent_will_rerun() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let mut ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);
        ck.tombstones.insert(
            "trim_cohort_S1".to_string(),
            vec!["trimmed/S1.fq".to_string()],
        );
        std::fs::remove_file(dir.path().join("trimmed/S1.fq")).unwrap();
        // align_S1's OWN outputs vanished → it will re-run and needs the
        // tombstoned producer's outputs again.
        std::fs::remove_file(dir.path().join("aligned/S1.bam")).unwrap();

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "trim_cohort_S1"),
            &RuleStatus::CascadedUpstream {
                from: "align_cohort_S1".to_string()
            },
            "the tombstoned producer regenerates before its dependent"
        );
        assert_eq!(
            status_of(&preview, "align_cohort_S1"),
            &RuleStatus::OutputsMissing
        );
    }

    #[test]
    fn when_false_dominates_every_other_consideration() {
        let (config, dag, order, wildcard_values) = fixture_with_when("5");
        let ck = CheckpointState::new();
        let preview = run_preview(
            &ck,
            &config,
            &dag,
            &order,
            std::path::Path::new("."),
            &wildcard_values,
        );
        assert_eq!(
            status_of(&preview, "fast"),
            &RuleStatus::SkippedByWhen,
            "a false when condition skips the rule even though it never completed"
        );
        assert_eq!(preview.will_skip, 1);
    }

    #[test]
    fn when_true_classifies_normally() {
        let (config, dag, order, wildcard_values) = fixture_with_when("10");
        let ck = CheckpointState::new();
        let preview = run_preview(
            &ck,
            &config,
            &dag,
            &order,
            std::path::Path::new("."),
            &wildcard_values,
        );
        assert_eq!(status_of(&preview, "fast"), &RuleStatus::NeverCompleted);
        assert_eq!(preview.will_skip, 0);
    }

    #[test]
    fn merge_profile_fills_missing_keys_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::write(
            dir.path().join("profiles/batch.toml"),
            r#"[config]
threshold = 20
mode = "fast"
"#,
        )
        .unwrap();
        let mut config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
version = "1.0"

[config]
threshold = 5
"#,
        )
        .unwrap();
        merge_profile(&mut config, "batch", dir.path()).unwrap();
        assert_eq!(
            config.config["threshold"].as_integer(),
            Some(5),
            "existing keys are never overwritten"
        );
        assert_eq!(
            config.config["mode"].as_str(),
            Some("fast"),
            "missing keys are filled in"
        );
    }

    #[test]
    fn profile_names_cannot_escape_the_profiles_directory() {
        // Issue #1427 review (minor): `resume --profile ../x` must not read
        // outside `<workflow>/profiles/` — but a legitimate non-ASCII or
        // space-bearing single component must stay reachable (and must not be
        // listed as "available" while being reported "not found").
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::write(dir.path().join("profiles/batch.toml"), "[config]\n").unwrap();
        std::fs::write(dir.path().join("profiles/测试.toml"), "[config]\n").unwrap();
        std::fs::write(dir.path().join("profiles/my profile.toml"), "[config]\n").unwrap();
        std::fs::write(dir.path().join("evil.toml"), "[config]\n").unwrap();

        for good in ["batch", "测试", "my profile"] {
            assert!(
                profile_file(dir.path(), good).is_some(),
                "profile name {good:?} must resolve"
            );
        }
        for bad in ["../evil", "a/b", "a\\b", "..", ".", "", "C:evil"] {
            assert!(
                profile_file(dir.path(), bad).is_none(),
                "profile name {bad:?} must be rejected"
            );
        }
        let mut config =
            WorkflowConfig::parse("[workflow]\nname = \"t\"\nversion = \"1.0\"\n").unwrap();
        let error = merge_profile(&mut config, "../evil", dir.path())
            .unwrap_err()
            .to_string();
        assert!(error.contains("not found"), "{error}");
        // The non-ASCII profile actually merges (its name is not a typo).
        let mut config =
            WorkflowConfig::parse("[workflow]\nname = \"t\"\nversion = \"1.0\"\n").unwrap();
        merge_profile(&mut config, "测试", dir.path()).unwrap();
    }

    #[test]
    fn merge_profile_missing_profile_is_hard_error_with_available_list() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("profiles")).unwrap();
        std::fs::write(
            dir.path().join("profiles/batch.toml"),
            "[config]\nthreads = 4\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("profiles/dev.oxoflow"), "[config]\n").unwrap();
        let mut config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
version = "1.0"
"#,
        )
        .unwrap();
        let err = merge_profile(&mut config, "nope", dir.path()).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("nope"), "error should name the profile: {msg}");
        assert!(
            msg.contains("batch") && msg.contains("dev"),
            "error should list available profiles: {msg}"
        );
        // No profile dir at all still errors (with a different hint).
        let bare = tempfile::tempdir().unwrap();
        let mut config2 = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
version = "1.0"
"#,
        )
        .unwrap();
        let err2 = merge_profile(&mut config2, "nope", bare.path()).unwrap_err();
        assert!(format!("{err2:#}").contains("no .toml/.oxoflow profile files"));
    }

    /// Deterministic freshness for the `fixture()` workdir: the fixture
    /// writes inputs and outputs back to back, and on filesystems with
    /// coarse timestamp granularity (server /tmp is XFS: ~1ms ticks
    /// collapse back-to-back writes to the same mtime) the strict `>`
    /// comparison in `file_is_newer` ties and the freshness gate flips (CI
    /// flake class: trim_cohort_S1 / align_cohort_S2 stayed
    /// NeverCompleted). Age each dependency TIER so every out-vs-in
    /// comparison is strict regardless of tick granularity: raw/* (trim's
    /// inputs) oldest, trimmed/* (trim's output AND align's input) newer,
    /// and the pre-created aligned/* + combined.bam keep their creation
    /// mtimes — newest of all.
    fn age_fixture_tiers(dir: &std::path::Path) {
        let older_raw = std::time::SystemTime::now() - std::time::Duration::from_secs(20);
        let older_trim = std::time::SystemTime::now() - std::time::Duration::from_secs(10);
        for (f, t) in [
            ("raw/S1.fq", older_raw),
            ("raw/S2.fq", older_raw),
            ("trimmed/S1.fq", older_trim),
            ("trimmed/S2.fq", older_trim),
        ] {
            let path = dir.join(f);
            let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
            file.set_times(std::fs::FileTimes::new().set_modified(t))
                .unwrap();
        }
    }

    #[test]
    fn empty_checkpoint_with_fresh_outputs_skips_everything() {
        // The fixture pre-creates every declared output. With no checkpoint,
        // `run` skips through the executor freshness gate — the preview
        // mirrors that (SkippedFresh). The one exception mirrors the
        // executor exactly: `combine` reads a GLOB input, and
        // `file_is_newer` cannot stat a glob pattern, so the executor does
        // NOT skip it either — it stays NeverCompleted.
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        age_fixture_tiers(dir.path());
        let ck = CheckpointState::new();
        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(preview.plan.len(), 5);
        for rule in &preview.plan {
            let expected = if rule.name == "combine" {
                RuleStatus::NeverCompleted
            } else {
                RuleStatus::SkippedFresh
            };
            assert_eq!(rule.status, expected, "wrong status for {}", rule.name);
        }
        assert_eq!(preview.will_skip, 4);
        assert_eq!(preview.protected_outside, 0);
        assert!(preview.cascade_chains.is_empty());
    }

    #[test]
    fn interrupted_submission_is_not_skipped_as_fresh() {
        // Issue #1083: a cluster job killed mid-write leaves its declared
        // output on disk (partially written) and a `running` execution
        // record in the checkpoint. Output existence must not be read as
        // completion — the restart has to re-queue the rule.
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        age_fixture_tiers(dir.path());
        assert!(
            dir.path().join("trimmed/S1.fq").exists(),
            "the fixture pre-creates the output the killed job left behind"
        );

        let mut ck = CheckpointState::new();
        ck.rule_runs.insert(
            "trim_cohort_S1".to_string(),
            RuleRunRecord {
                exit_code: None,
                started_at: None,
                finished_at: None,
                command: None,
                stderr_tail: None,
                stdout_tail: None,
                caption: None,
                status: Some("running".to_string()),
                skip_reason: None,
                signal: None,
                ..Default::default()
            },
        );

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "trim_cohort_S1"),
            &RuleStatus::Interrupted,
            "a submitted-but-unsettled rule must never classify as fresh"
        );
        assert!(!RuleStatus::Interrupted.is_skip());

        // Control: the same on-disk state without an execution record keeps
        // the historical crash-leftover behavior (issue #77 parity).
        let preview = run_preview(
            &CheckpointState::new(),
            &config,
            &dag,
            &order,
            dir.path(),
            &wildcard_values,
        );
        assert_eq!(
            status_of(&preview, "trim_cohort_S1"),
            &RuleStatus::SkippedFresh
        );
    }

    #[test]
    fn running_set_only_interrupts_rule_and_cascades_downstream() {
        // Issue #1630: the local scheduler persists only the spawn-time
        // `running` set — the real SIGKILL checkpoint has NO `rule_runs`
        // entry. The interrupted rule must classify as Interrupted (never
        // SkippedFresh from its partially written output) and its downstream
        // must not be skipped on fresh-looking outputs either.
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        age_fixture_tiers(dir.path());
        assert!(dir.path().join("trimmed/S1.fq").exists());

        let mut ck = CheckpointState::new();
        ck.mark_running("trim_cohort_S1");
        assert!(ck.rule_runs.is_empty(), "real local crash has no rule_runs");

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "trim_cohort_S1"),
            &RuleStatus::Interrupted,
            "running-only rule must not be skipped as fresh"
        );
        assert_eq!(
            status_of(&preview, "align_cohort_S1"),
            &RuleStatus::Cascaded {
                from: "trim_cohort_S1".to_string()
            },
            "downstream of an interrupted rule must re-run, not skip fresh"
        );
        // The other sample's trim instance is untouched by the cascade.
        // (align_cohort_S2 still cascades because the fixture's template
        // `depends_on = ["trim"]` expands to every trim instance.)
        assert_eq!(
            status_of(&preview, "trim_cohort_S2"),
            &RuleStatus::SkippedFresh
        );
        assert_eq!(
            status_of(&preview, "align_cohort_S2"),
            &RuleStatus::Cascaded {
                from: "trim_cohort_S1".to_string()
            }
        );
        assert!(!RuleStatus::Interrupted.is_skip());

        // Loading clears `running` into the durable marker; the same
        // classification must hold on the loaded state.
        let mut loaded = ck;
        assert_eq!(
            loaded.take_stale_running_markers(),
            vec!["trim_cohort_S1".to_string()]
        );
        let preview = run_preview(&loaded, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "trim_cohort_S1"),
            &RuleStatus::Interrupted
        );
        assert_eq!(
            status_of(&preview, "align_cohort_S1"),
            &RuleStatus::Cascaded {
                from: "trim_cohort_S1".to_string()
            }
        );
    }

    #[test]
    fn completed_rule_marked_running_is_interrupted_and_cascades() {
        // Issue #1630: an interrupted re-run can leave an older completion
        // record behind (e.g. `--rerun` killed mid-rule). The completion
        // credit must not survive: the rule is Interrupted and its completed
        // downstream cascades.
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        age_fixture_tiers(dir.path());
        let mut ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);
        ck.mark_running("trim_cohort_S1");

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "trim_cohort_S1"),
            &RuleStatus::Interrupted
        );
        assert_eq!(
            status_of(&preview, "align_cohort_S1"),
            &RuleStatus::Cascaded {
                from: "trim_cohort_S1".to_string()
            }
        );
        // The other sample's trim instance stays completed and skipped;
        // align_cohort_S2 cascades because the fixture's template
        // `depends_on = ["trim"]` expands to every trim instance.
        assert_eq!(status_of(&preview, "trim_cohort_S2"), &RuleStatus::Skipped);
        assert_eq!(
            status_of(&preview, "align_cohort_S2"),
            &RuleStatus::Cascaded {
                from: "trim_cohort_S1".to_string()
            }
        );
    }

    #[test]
    fn when_blocked_rerun_required_rule_does_not_cascade_downstream() {
        // Issue #1630 re-review parity: a rerun_required rule whose `when`
        // gate is false (and the dependents the source-aware plan actually
        // prunes) must NOT cascade invalidation into preserved completed
        // downstream — reconcile excludes the same when_skipped set, so
        // preview/status must agree.
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(
            &wf,
            r#"
[workflow]
name = "gate-parity"
version = "1.0"

[[rules]]
name = "a"
when = "file_exists('gate.txt')"
output = ["a.txt"]
shell = "echo a > {output}"

[[rules]]
name = "b"
input = ["a.txt"]
output = ["b.txt"]
shell = "cp {input[0]} {output}"
"#,
        )
        .unwrap();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "a\n").unwrap();
        let mut config = WorkflowConfig::from_file(&wf).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let wildcard_values = crate::commands::run::config_placeholder_values(&config.config);

        let mut ck = CheckpointState::new();
        ck.mark_completed_quiet("a");
        ck.mark_completed_quiet("b");
        ck.rerun_required.insert("a".into());

        // Gate closed: a is SkippedByWhen; b's completion stays intact (not
        // cascaded/interrupted) — matching reconcile + actual run.
        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "a"),
            &RuleStatus::SkippedByWhen,
            "direct when-false stays SkippedByWhen"
        );
        assert_eq!(
            status_of(&preview, "b"),
            &RuleStatus::Skipped,
            "when-pruned downstream must keep its completion, not cascade"
        );

        // Gate open: the rerun_required seed is active and cascades as usual.
        std::fs::write(dir.path().join("gate.txt"), "open\n").unwrap();
        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(status_of(&preview, "a"), &RuleStatus::Interrupted);
        assert_eq!(
            status_of(&preview, "b"),
            &RuleStatus::Cascaded {
                from: "a".to_string()
            }
        );
    }

    #[test]
    fn empty_checkpoint_without_outputs_runs_everything() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        // Remove every declared output: nothing is fresh any more.
        for rule in &config.rules {
            for output in rule.output.iter() {
                let p = dir.path().join(output);
                let _ = std::fs::remove_file(&p);
            }
        }
        let ck = CheckpointState::new();
        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(preview.plan.len(), 5);
        assert!(
            preview
                .plan
                .iter()
                .all(|r| r.status == RuleStatus::NeverCompleted)
        );
        assert_eq!(preview.will_skip, 0);
    }

    #[test]
    fn up_to_date_workflow_skips_everything() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);
        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert!(preview.plan.iter().all(|r| r.status == RuleStatus::Skipped));
        assert_eq!(preview.will_skip, 5);
        assert_eq!(preview.completed_total, 5);
        assert!(preview.cascade_chains.is_empty());
    }

    #[test]
    fn changed_input_invalidates_rule_and_cascades_downstream() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);

        // S1's raw data is re-downloaded: different size + mtime.
        std::fs::write(dir.path().join("raw/S1.fq"), "completely new content").unwrap();

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "trim_cohort_S1"),
            &RuleStatus::InputInvalidated
        );
        // The engine rewrites `depends_on = ["trim"]` to EVERY expanded trim
        // (both samples) — align rules for S2 also sit downstream of
        // trim_cohort_S1. The preview surfaces this conservative coupling:
        // one sample's data change infects the whole queue.
        assert_eq!(
            status_of(&preview, "align_cohort_S1"),
            &RuleStatus::Cascaded {
                from: "trim_cohort_S1".to_string()
            }
        );
        assert_eq!(
            status_of(&preview, "align_cohort_S2"),
            &RuleStatus::Cascaded {
                from: "trim_cohort_S1".to_string()
            }
        );
        assert_eq!(
            status_of(&preview, "combine"),
            &RuleStatus::Cascaded {
                from: "trim_cohort_S1".to_string()
            }
        );
        // Only S2's trim itself stays protected.
        assert_eq!(status_of(&preview, "trim_cohort_S2"), &RuleStatus::Skipped);
        assert_eq!(preview.will_skip, 1);
        // The infection chain is surfaced for display.
        assert!(preview.cascade_chains.iter().any(|c| c
            == &vec![
                "trim_cohort_S1".to_string(),
                "align_cohort_S1".to_string(),
                "align_cohort_S2".to_string(),
                "combine".to_string()
            ]));
    }

    #[test]
    fn missing_output_marks_rerun_but_leaves_manifest_intact() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);

        // The queue output was deleted; its inputs are untouched.
        std::fs::remove_file(dir.path().join("combined.bam")).unwrap();

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(status_of(&preview, "combine"), &RuleStatus::OutputsMissing);
        assert_eq!(status_of(&preview, "trim_cohort_S1"), &RuleStatus::Skipped);
    }

    #[test]
    fn target_subset_counts_protected_outside() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);

        // Target only S1's trim: 1 in the set, 4 completed outside it.
        let targets = ["trim_cohort_S1".to_string()];
        let subset: Vec<String> = dag
            .execution_order_for_targets(&targets.iter().map(String::as_str).collect::<Vec<_>>())
            .unwrap();
        let preview = run_preview(&ck, &config, &dag, &subset, dir.path(), &wildcard_values);
        assert_eq!(preview.plan.len(), 1);
        assert_eq!(preview.protected_outside, 4);
        assert_eq!(preview.will_skip, 1);
    }

    #[test]
    fn config_change_invalidates_referencing_rules() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let mut ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);

        // Bootstrap a config snapshot (legacy path records the baseline),
        // then change a key the queue rule references in its shell.
        oxo_flow_core::config_impact::detect_config_changes(
            &mut ck,
            &config.rules,
            &dag,
            &config.config,
            &sensitive(),
            &config.workflow.interpreter_map,
            config.defaults.shell_prelude.as_deref(),
            config.base_dir(),
        );

        let mut changed_config = config.clone();
        changed_config
            .config
            .insert("ref".to_string(), toml::Value::String("other.fa".into()));

        let mut changed_wildcards = wildcard_values.clone();
        changed_wildcards.insert("config.ref".to_string(), "other.fa".into());

        let preview = run_preview(
            &ck,
            &changed_config,
            &dag,
            &order,
            dir.path(),
            &changed_wildcards,
        );
        assert_eq!(
            status_of(&preview, "combine"),
            &RuleStatus::ConfigInvalidated
        );
        assert_eq!(status_of(&preview, "trim_cohort_S1"), &RuleStatus::Skipped);
    }

    #[test]
    fn legacy_checkpoint_adopts_baseline_without_invalidating() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let mut ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);
        // Legacy: completed but no manifests, no snapshots.
        ck.input_manifests.clear();
        ck.config_snapshot.clear();
        ck.rule_fingerprints.clear();

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert!(preview.plan.iter().all(|r| r.status == RuleStatus::Skipped));
    }

    // ─── Issue #142 H3a: undeclared wildcard parity ────────────────────

    /// A rule whose output contains an undeclared `{sample}` is NEVER fresh:
    /// the brace path cannot exist as itself (the executor runs the rule and
    /// writes the literal name), so the preview must say `NeverCompleted` —
    /// never `SkippedFresh` — matching `should_skip_rule` exactly.
    #[test]
    fn undeclared_wildcard_output_is_never_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
version = "1.0"

[[rules]]
name = "gen"
output = ["out_{sample}.txt"]
shell = "echo hi > {output}"
"#,
        )
        .unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let wildcard_values = HashMap::new();
        let ck = CheckpointState::new();

        // Pre-create the LITERAL brace-named file — even then the rule must
        // not classify as fresh, exactly like the executor treats it.
        std::fs::write(dir.path().join("out_{sample}.txt"), "hi").unwrap();

        let preview = run_preview(&ck, &config, &dag, &order, dir.path(), &wildcard_values);
        assert_eq!(
            status_of(&preview, "gen"),
            &RuleStatus::NeverCompleted,
            "an undeclared-wildcard output must never count as up-to-date"
        );
        assert!(
            !preview
                .plan
                .iter()
                .any(|r| r.status == RuleStatus::SkippedFresh)
        );
    }

    // ─── Issue #142 M1: sample-selection manifest exclusion ────────────

    fn manifest_entry(
        path: &str,
        size: u64,
    ) -> oxo_flow_core::executor::checkpoint::InputManifestEntry {
        oxo_flow_core::executor::checkpoint::InputManifestEntry {
            path: path.to_string(),
            size,
            mtime_nanos: 1000,
            hash: Some("sha256:abc".to_string()),
            remote: None,
            is_symlink: false,
            link_target: None,
        }
    }

    fn gather_config(samples_list: &str) -> WorkflowConfig {
        let toml = format!(
            r#"
[workflow]
name = "t"
version = "1.0"

[config]
samples_list = "{samples_list}"

[[rules]]
name = "gather"
output = ["counts.txt"]
expand_inputs = [{{ pattern = "per/{{sample}}.txt", variables = {{ sample = "config.samples_list" }} }}]
shell = "cat {{input}} > {{output}}"
"#
        );
        let mut config = WorkflowConfig::parse(&toml).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        config
    }

    #[test]
    fn engine_expanded_inputs_from_injected_lists_injected_rules() {
        let config = gather_config("S1,S2,S3");
        let gather = config.get_rule("gather").unwrap();
        let expanded =
            engine_expanded_inputs_from_injected(gather, &config).expect("injected expansion");
        assert_eq!(expanded, vec!["per/S1.txt", "per/S2.txt", "per/S3.txt"]);
    }

    #[test]
    fn engine_expanded_inputs_from_injected_is_none_without_injected_keys() {
        let mut config = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
version = "1.0"

[config]
ref = "ref.fa"

[[rules]]
name = "gather"
output = ["counts.txt"]
expand_inputs = [{ pattern = "raw/{sample}.txt", variables = { sample = "config.ref" } }]
shell = "cat {input} > {output}"
"#,
        )
        .unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let gather = config.get_rule("gather").unwrap();
        assert!(
            engine_expanded_inputs_from_injected(gather, &config).is_none(),
            "a config.key that is NOT engine-injected must not qualify"
        );
        // No expand_inputs at all — also none.
        let mut plain = WorkflowConfig::parse(
            r#"
[workflow]
name = "t"
version = "1.0"

[[rules]]
name = "gen"
output = ["out.txt"]
shell = "echo hi > {output}"
"#,
        )
        .unwrap();
        plain.apply_defaults();
        plain.expand_wildcards().unwrap();
        assert!(
            engine_expanded_inputs_from_injected(plain.get_rule("gen").unwrap(), &plain).is_none()
        );
    }

    /// The true case: the recorded cohort-wide manifest vs the subset
    /// manifest, under the subset config — identical overlap, set
    /// reproduced by re-expansion → sample-selection-driven.
    #[test]
    fn manifest_mismatch_is_sample_selection_on_pure_subset_change() {
        let config = gather_config("S2");
        let gather = config.get_rule("gather").unwrap();
        let recorded = vec![
            manifest_entry("per/S1.txt", 10),
            manifest_entry("per/S2.txt", 20),
            manifest_entry("per/S3.txt", 30),
        ];
        let current = vec![manifest_entry("per/S2.txt", 20)];
        assert!(
            manifest_mismatch_is_sample_selection(gather, &recorded, &current, &config),
            "a pure samples_list subset change must classify as selection-driven"
        );
    }

    /// A content edit to a file the rule consumes still invalidates: the
    /// overlapping entry differs (condition 3).
    #[test]
    fn manifest_mismatch_with_edited_file_is_not_sample_selection() {
        let config = gather_config("S2");
        let gather = config.get_rule("gather").unwrap();
        let recorded = vec![
            manifest_entry("per/S1.txt", 10),
            manifest_entry("per/S2.txt", 20),
            manifest_entry("per/S3.txt", 30),
        ];
        let mut current = vec![manifest_entry("per/S2.txt", 20)];
        current[0].size = 99; // the file the rule consumes was edited
        assert!(
            !manifest_mismatch_is_sample_selection(gather, &recorded, &current, &config),
            "an edited consumed file must invalidate, never exempt"
        );
    }

    /// A file set the injected value does not reproduce is not exempt: a
    /// user-added input file means a real (non-selection) change.
    #[test]
    fn manifest_mismatch_with_foreign_file_is_not_sample_selection() {
        let config = gather_config("S2");
        let gather = config.get_rule("gather").unwrap();
        let recorded = vec![
            manifest_entry("per/S1.txt", 10),
            manifest_entry("per/S2.txt", 20),
            manifest_entry("per/S3.txt", 30),
        ];
        let current = vec![
            manifest_entry("per/S2.txt", 20),
            manifest_entry("per/S4.txt", 40), // S4 not in samples_list
        ];
        assert!(
            !manifest_mismatch_is_sample_selection(gather, &recorded, &current, &config),
            "a set the injected value cannot produce must invalidate"
        );
    }

    /// Issue #926 P0: a truncated input (size collapse to 0 — the
    /// write-through-symlink incident) carries a `(TRUNCATED)` diff line for
    /// the invalidated rule; a deleted input reports the producer for
    /// cascade-up, not a diff.
    #[test]
    fn detect_reports_truncated_and_removed_input_diffs() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let mut ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);

        // The incident shape: raw/S1.fq collapses to 0 bytes, raw/S2.fq
        // disappears entirely.
        std::fs::write(dir.path().join("raw/S1.fq"), b"").unwrap();
        std::fs::remove_file(dir.path().join("raw/S2.fq")).unwrap();

        let (mismatched, missing_inputs, _baselined, sample_selection, input_diffs, _notices) =
            detect_input_manifest_invalidations(
                &mut ck,
                &config,
                &dag,
                &order,
                dir.path(),
                &wildcard_values,
            );
        assert!(
            mismatched.contains("trim_cohort_S1"),
            "truncated input invalidates its consumer"
        );
        assert!(
            mismatched.contains("trim_cohort_S2"),
            "deleted input invalidates its consumer"
        );
        let diffs = input_diffs.get("trim_cohort_S1").expect("S1 diff lines");
        assert!(
            diffs.iter().any(|l| l.contains("(TRUNCATED)")),
            "size collapse to 0 must be labeled TRUNCATED, got {diffs:?}"
        );
        assert!(sample_selection.is_empty(), "a real edit is not selection");
        // raw/S2.fq is an external source with NO producer rule at all — the
        // Err(_) arm fires, which reports missing_inputs for cascade-up but
        // carries no diff map (the file set cannot be diffed; the producer
        // run's own missing-input warning covers it).
        assert!(
            missing_inputs.contains("trim_cohort_S2"),
            "an external source file with no producer reports missing"
        );
    }

    /// Issue #926 P0 item 3: first-seen symlink notices — collected for
    /// every symlinked input regardless of invalidation, deduped, sorted.
    #[cfg(unix)]
    #[test]
    fn detect_collects_first_seen_symlink_notices() {
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, wildcard_values) = fixture(dir.path());
        let mut ck = completed_checkpoint(&config, &order, dir.path(), &wildcard_values);

        // Nothing changed: manifests match, but the notice still surfaces —
        // display-only facts, exactly the incident #926 describes.
        let (_, _, _, _, _, notices) = detect_input_manifest_invalidations(
            &mut ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &wildcard_values,
        );
        assert!(notices.is_empty(), "regular files produce no notice");

        // Point raw/S2.fq at a same-content copy via a symlink.
        std::fs::copy(
            dir.path().join("raw/S2.fq"),
            dir.path().join("raw/S2.orig.fq"),
        )
        .unwrap();
        std::fs::remove_file(dir.path().join("raw/S2.fq")).unwrap();
        std::os::unix::fs::symlink(
            dir.path().join("raw/S2.orig.fq"),
            dir.path().join("raw/S2.fq"),
        )
        .unwrap();

        let (mismatched, _, _, _, _, notices) = detect_input_manifest_invalidations(
            &mut ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &wildcard_values,
        );
        assert!(
            !mismatched.contains("trim_cohort_S2"),
            "a same-content symlink swap must not invalidate (facts are display-only)"
        );
        assert_eq!(
            notices,
            vec![format!(
                "input raw/S2.fq is a symlink → {}",
                dir.path().join("raw/S2.orig.fq").display()
            )],
            "exactly one first-seen notice, with the lexical target"
        );

        // Running detection again (same state) keeps the single notice —
        // "once per run", not once per process lifetime.
        let (_, _, _, _, _, notices2) = detect_input_manifest_invalidations(
            &mut ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &wildcard_values,
        );
        assert_eq!(notices, notices2, "notice is per-run, not per-baseline");
    }

    // ── Protected-tree drift (issue #935 P1) ───────────────────────────────

    /// Minimal single-rule fixture on a `raw/` tree: the rule reads a file
    /// from the protected tree, so the config carries `[engine]
    /// protected_data_trees = ["raw/"]` and the drift detector has a tree to
    /// snapshot. Returns the config plus a checkpoint whose rule is completed.
    fn protected_fixture(
        dir: &std::path::Path,
        tree_toml: &str,
    ) -> (WorkflowConfig, CheckpointState, HashMap<String, String>) {
        let toml = format!(
            r#"
[workflow]
name = "t"
version = "1.0"

[config]
ref = "ref.fa"

[engine]
protected_data_trees = [{tree_toml}]

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2"]

[[rules]]
name = "trim"
input = ["raw/{{sample}}.fq"]
output = ["trimmed/{{sample}}.fq"]
shell = "cp {{input[0]}} {{output[0]}}"
"#
        );
        for f in ["raw/S1.fq", "raw/S2.fq", "trimmed/S1.fq", "trimmed/S2.fq"] {
            let p = dir.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "data1").unwrap();
        }
        let mut config = WorkflowConfig::parse(&toml).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let wildcard_values = crate::commands::run::config_placeholder_values(&config.config);
        // No DAG/order needed for the drift detector itself — mark the rule
        // completed directly.
        let mut ck = CheckpointState::new();
        ck.completed_rules.insert("trim".to_string());
        (config, ck, wildcard_values)
    }

    #[test]
    fn protected_tree_first_observation_adopts_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let (config, mut ck, _) = protected_fixture(dir.path(), "\"raw/\"");

        let (drift, baselined, warnings) =
            detect_protected_tree_drift(&mut ck, &config, dir.path());
        assert!(drift.is_empty(), "first observation is not drift");
        assert!(warnings.is_empty());
        assert_eq!(baselined, 1, "raw/ adopted on first observation");
        assert!(
            ck.protected_tree_baselines.contains_key("raw"),
            "baseline keyed by the normalized tree path"
        );

        // Second detection on the same state: clean, no new adoption.
        let (drift, baselined, _) = detect_protected_tree_drift(&mut ck, &config, dir.path());
        assert!(drift.is_empty());
        assert_eq!(baselined, 0, "only the first observation adopts");
    }

    #[test]
    fn protected_tree_removal_and_truncation_are_drift() {
        let dir = tempfile::tempdir().unwrap();
        let (config, mut ck, _) = protected_fixture(dir.path(), "\"raw/\"");
        let (_, baselined, _) = detect_protected_tree_drift(&mut ck, &config, dir.path());
        assert_eq!(baselined, 1);

        // Remove one vendor file and truncate the other.
        std::fs::remove_file(dir.path().join("raw/S2.fq")).unwrap();
        std::fs::write(dir.path().join("raw/S1.fq"), "").unwrap();

        let (drift, _, _) = detect_protected_tree_drift(&mut ck, &config, dir.path());
        assert_eq!(drift.len(), 2, "one describe() line per drifted file");
        assert!(
            drift
                .iter()
                .any(|l| l.contains("S1.fq") && l.contains("(TRUNCATED)")),
            "size collapse to 0 B must be labeled (TRUNCATED), got: {drift:?}"
        );
        assert!(
            drift
                .iter()
                .any(|l| l.contains("S2.fq") && l.contains("removed")),
            "removed file must be reported, got: {drift:?}"
        );
    }

    #[test]
    fn protected_tree_content_drift_and_allow_flag_semantics() {
        let dir = tempfile::tempdir().unwrap();
        let (config, mut ck, _) = protected_fixture(dir.path(), "\"./raw/\"");
        let (_, baselined, _) = detect_protected_tree_drift(&mut ck, &config, dir.path());
        assert_eq!(baselined, 1, "`./raw/` normalizes to the `raw` key");

        // Content drift at a different size (hash moves, size moves, mtime
        // moves) — still detected, just not labeled (TRUNCATED).
        std::fs::write(dir.path().join("raw/S1.fq"), "corrupted!").unwrap();

        let (drift, _, _) = detect_protected_tree_drift(&mut ck, &config, dir.path());
        assert_eq!(drift.len(), 1, "one line for the one edited file");
        assert!(
            drift[0].contains("S1.fq") && drift[0].contains("sha256:"),
            "content drift must carry the sha256 label, got: {}",
            drift[0]
        );
        // The allow flag is a run-side decision on these lines — the detector
        // itself always reports. (The run fail-gate is exercised on tx-ubuntu;
        // here we assert the lines the gate consumes are non-empty.)
        assert!(!drift.is_empty(), "gate input must be non-empty on drift");
    }

    #[test]
    fn protected_tree_absent_then_populated_is_not_drift() {
        let dir = tempfile::tempdir().unwrap();
        let (config, mut ck, _) = protected_fixture(dir.path(), "\"raw/\"");
        // Remove the whole tree before the first observation.
        std::fs::remove_dir_all(dir.path().join("raw")).unwrap();

        let (drift, baselined, _) = detect_protected_tree_drift(&mut ck, &config, dir.path());
        assert!(drift.is_empty());
        assert_eq!(baselined, 0, "absent tree defers adoption");

        // Populating the tree later is NOT wholesale drift.
        std::fs::create_dir_all(dir.path().join("raw")).unwrap();
        std::fs::write(dir.path().join("raw/S1.fq"), "data1").unwrap();
        let (drift, baselined, _) = detect_protected_tree_drift(&mut ck, &config, dir.path());
        assert!(drift.is_empty(), "deferred adoption: got {drift:?}");
        assert_eq!(baselined, 1, "baseline adopted on the later observation");
    }

    #[test]
    fn protected_tree_dry_run_detection_is_memory_only() {
        let dir = tempfile::tempdir().unwrap();
        let (config, mut ck, _) = protected_fixture(dir.path(), "\"raw/\"");

        // Simulate the dry-run contract: detection on the in-memory state,
        // nothing persisted to disk.
        let (drift, baselined, _) = detect_protected_tree_drift(&mut ck, &config, dir.path());
        assert!(drift.is_empty());
        assert_eq!(baselined, 1);

        let ck_path = dir.path().join(".oxo-flow/checkpoint.json");
        assert!(
            !ck_path.exists(),
            "dry-run detection must not persist the baseline"
        );
        // The in-memory state still carries it — a subsequent real run
        // adopts and persists on its own schedule.
        assert!(ck.protected_tree_baselines.contains_key("raw"));
    }

    /// Issue #1764: an escaping `protected_data_trees` entry (pre-checkpoint
    /// legacy config or symlinked tree) is skipped with a warning — no
    /// baseline is recorded and the outside path is never walked.
    #[test]
    fn protected_tree_escaping_entry_is_skipped_with_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let workdir = tmp.path().join("wd");
        std::fs::create_dir_all(&workdir).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "data").unwrap();

        let (mut config, mut ck, _) = protected_fixture(&workdir, "\"raw/\"");
        config
            .engine
            .as_mut()
            .expect("engine section")
            .protected_data_trees = Some(vec!["../outside".to_string(), "raw/".to_string()]);

        let (drift, baselined, warnings) = detect_protected_tree_drift(&mut ck, &config, &workdir);
        assert!(drift.is_empty(), "no drift from an escaping entry");
        assert_eq!(baselined, 1, "only the valid raw/ tree is baselined");
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("protected_data_trees") && w.contains("../outside")),
            "the escaping entry must be warned about: {warnings:?}"
        );
        let keys: Vec<&str> = ck
            .protected_tree_baselines
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, vec!["raw"], "only the in-workdir tree is baselined");
    }

    #[cfg(unix)]
    #[test]
    fn protected_tree_symlink_escape_is_skipped_with_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let workdir = tmp.path().join("wd");
        std::fs::create_dir_all(&workdir).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "data").unwrap();

        let (config, mut ck, _) = protected_fixture(&workdir, "\"raw/\"");
        // Replace the real raw/ tree with a symlink escaping the workdir.
        std::fs::remove_dir_all(workdir.join("raw")).unwrap();
        std::os::unix::fs::symlink(&outside, workdir.join("raw")).unwrap();

        let (drift, baselined, warnings) = detect_protected_tree_drift(&mut ck, &config, &workdir);
        assert!(drift.is_empty());
        assert_eq!(baselined, 0, "an escaping symlink tree is never baselined");
        assert!(
            warnings.iter().any(|w| w.contains("outside the workdir")),
            "the symlink escape must be warned about: {warnings:?}"
        );
        assert!(ck.protected_tree_baselines.is_empty());
    }

    #[cfg(feature = "azure-storage")]
    #[test]
    fn resolver_with_azure_feature_registers_az_scheme() {
        // `az://` URIs parse to the Azure scheme…
        let path = oxo_flow_core::storage::StoragePath::parse("az://container/blob");
        assert_eq!(path.scheme, oxo_flow_core::storage::StorageScheme::Azure);

        // …and the azure-storage feature registers a backend for it.
        let resolver = storage_resolver();
        let backend = resolver
            .get_backend(&path.scheme)
            .expect("az:// must resolve when the azure-storage feature is enabled");
        assert_eq!(backend.name(), "azure");
    }
}
