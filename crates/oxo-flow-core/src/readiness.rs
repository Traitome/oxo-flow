//! Sample input readiness for incremental data arrival (issue #63).
//!
//! Sequencing centers deliver data in batches: fastq files for a cohort trickle
//! in over days. Before any rule runs, `compute_readiness` answers two
//! questions per sample:
//!
//! - which samples have **complete external inputs** and can be processed now
//!   ("ready"), and
//! - which samples are still waiting for data, and exactly which files.
//!
//! Readiness is computed on an **expanded** workflow ([`WorkflowConfig`] after
//! [`WorkflowConfig::expand_wildcards`]), so `{sample}` placeholders are already
//! concrete and `expand_inputs` injections are visible. A sample is ready when
//! every external input belonging to it exists; intermediate products are
//! excluded (producing them is the DAG's job), optional rules never block
//! readiness (the executor skips them when their inputs are absent), and rules
//! whose `when` gate is statically false under the current `[config]` never
//! block readiness either (the DAG prunes those nodes and the executor skips
//! them — their inputs would cite paths no rule will ever produce).

use crate::config::WorkflowConfig;

/// Readiness status of a single sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SampleStatus {
    /// Sample name as declared in `[[sample_groups]]` or `[[pairs]]`.
    pub name: String,
    /// Whether every external input belonging to this sample exists.
    pub ready: bool,
    /// Missing external input paths (empty when ready).
    pub missing: Vec<String>,
}

/// Per-sample readiness report for a workflow.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReadinessReport {
    /// Total number of samples examined.
    pub total: usize,
    /// Samples with complete external inputs, in workflow order.
    pub ready: Vec<SampleStatus>,
    /// Samples still waiting for data, in workflow order.
    pub waiting: Vec<SampleStatus>,
    /// Missing external inputs that belong to no specific sample (e.g. shared
    /// reference files). These block the workflow but not any one sample.
    pub missing_global: Vec<String>,
}

/// An optional rule whose absent inputs make the executor skip it
/// (`optional = true` / `optional = "any"`). Shared classification for
/// `validate --json` and `dry-run --json` (`optional_skipped`), so optional
/// missing inputs are never reported as required `missing_inputs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionalSkipStatus {
    pub rule: String,
    /// Missing concrete input paths (config-expanded, sorted, deduplicated).
    pub missing: Vec<String>,
}

/// Classify every optional rule that will be skipped for missing inputs on
/// an expanded config — the same predicate the executor evaluates before
/// spawning (`optional_inputs_missing`). Rules whose `when` gate is false or
/// whose scatter fans out to zero instances are not classified as optional
/// skips (their own gates dominate).
///
/// This is the disk-only classification; see
/// [`optional_skip_statuses_with_planned_producers`] for the plan-time
/// classification that also credits declared outputs of earlier planned rules
/// (issue #1667).
pub fn optional_skip_statuses(
    config: &WorkflowConfig,
    base_dir: &std::path::Path,
) -> Vec<OptionalSkipStatus> {
    let scan = OptionalSkipScanner::new(config, base_dir);
    config
        .rules
        .iter()
        .filter_map(|rule| {
            let missing = scan.missing_for(rule)?;
            let unique: std::collections::BTreeSet<String> = missing.into_iter().collect();
            Some(OptionalSkipStatus {
                rule: rule.name.clone(),
                missing: unique.into_iter().collect(),
            })
        })
        .collect()
}

/// Incremental optional-skip classifier that credits the declared outputs of
/// earlier rules in execution order (issue #1667).
///
/// The executor evaluates `optional_inputs_missing` when a rule runs, after
/// its upstream producers have already executed. Plan-time surfaces walk the
/// plan in topological order instead: for every rule that will provide its
/// outputs (will run, up-to-date or preserved, fresh-skipped with existing
/// outputs, …), call [`Self::record_rule`]; a later optional rule's input is
/// then satisfiable when it exists on disk OR is covered by those recorded
/// outputs through the shared DAG matcher (exact, glob, and directory inputs,
/// excluding the consumer's own write-back outputs).
pub struct OptionalSkipScanner<'a> {
    config: &'a WorkflowConfig,
    base_dir: &'a std::path::Path,
    /// Run workdir for relative runtime-reader paths in `when` (issue #1669
    /// review); `None` defers them instead of reading the process cwd.
    when_workdir: Option<&'a std::path::Path>,
    wildcard_values: std::collections::HashMap<String, String>,
    produced_by_rule: std::collections::HashMap<String, crate::dag::ProducedPaths>,
    exclusive_by_rule: std::collections::HashMap<String, std::collections::HashSet<String>>,
    planned_produced: crate::dag::ProducedPaths,
    /// Per-scanner directory/glob presence memo shared across rules (issue
    /// #1670).
    presence: std::cell::RefCell<crate::dag::InputPresenceCache>,
}

impl<'a> OptionalSkipScanner<'a> {
    /// Build the scanner for an expanded config. Recording starts empty: no
    /// planned producer has run yet. `base_dir` serves both as the input
    /// existence root and the `when` runtime-reader workdir.
    #[must_use]
    pub fn new(config: &'a WorkflowConfig, base_dir: &'a std::path::Path) -> Self {
        Self::with_workdir(config, base_dir, Some(base_dir))
    }

    /// [`Self::new`] with an explicit run workdir for relative
    /// runtime-reader paths in `when` (issue #1669 review). Dry-run passes
    /// its effective executor workdir here when the preview path base differs
    /// (for example a relative `--workdir` spelling); `None` defers relative
    /// runtime-reader atoms rather than reading the process cwd.
    #[must_use]
    pub fn with_workdir(
        config: &'a WorkflowConfig,
        base_dir: &'a std::path::Path,
        when_workdir: Option<&'a std::path::Path>,
    ) -> Self {
        let produced_by_rule = produced_paths_by_rule_set(config);
        let exclusive_by_rule = exclusive_outputs_by_producer_sets(&produced_by_rule);
        Self {
            config,
            base_dir,
            when_workdir,
            wildcard_values: config_vars(config),
            produced_by_rule,
            exclusive_by_rule,
            planned_produced: crate::dag::ProducedPaths::default(),
            presence: std::cell::RefCell::new(crate::dag::InputPresenceCache::default()),
        }
    }

    /// Missing concrete inputs that would make `rule` skip, or `None` when it
    /// is not optional, statically skipped (`when` false / empty scatter fan
    /// out), or satisfiable on disk or by earlier recorded producers.
    pub fn missing_for(&self, rule: &crate::rule::Rule) -> Option<Vec<String>> {
        if !rule.optional.is_optional() || rule.input.is_empty() {
            return None;
        }
        if self.config.when_condition_false_with_workdir(
            rule,
            &self.wildcard_values,
            self.when_workdir,
        ) {
            return None;
        }
        if self.config.scatter_fan_out_is_empty(rule) {
            return None;
        }
        crate::executor::checkpoint::optional_missing_inputs_with_planned_paths_cached(
            rule,
            self.base_dir,
            &self.wildcard_values,
            &self.planned_produced,
            self.exclusive_by_rule.get(&rule.name),
            &mut self.presence.borrow_mut(),
        )
    }

    /// Record a rule's declared outputs (including `protected_output` side
    /// effects) as available to later rules in topological order.
    pub fn record_rule(&mut self, rule_name: &str) {
        if let Some(paths) = self.produced_by_rule.get(rule_name) {
            self.planned_produced.extend(paths);
        }
    }

    /// Record only outputs that already exist on disk, expanding shell-glob
    /// declarations to their concrete matching paths. Used for
    /// preserved/up-to-date and fresh-skipped rules: a raw glob must never
    /// prove every matching path (one surviving sibling cannot credit a
    /// deleted one), and a deleted `protected_output` must not satisfy a
    /// later optional input. Ordinary outputs containing glob metacharacters
    /// stay literal filenames and are never glob-expanded.
    pub fn record_existing_rule(&mut self, rule_name: &str) {
        if let Some(paths) = self.produced_by_rule.get(rule_name) {
            for path in &paths.paths {
                let is_glob = paths.glob_patterns.contains(path);
                let existing = existing_output_paths(self.base_dir, path, is_glob);
                self.planned_produced.paths.extend(existing);
            }
        }
    }
}

fn existing_output_paths(
    base_dir: &std::path::Path,
    path: &str,
    protected_glob: bool,
) -> Vec<String> {
    if protected_glob && crate::executor::checkpoint::is_glob_pattern(path) {
        // Use the shared walker semantics so preserved-protected-output
        // expansion excludes dangling symlinks and breaks cycles exactly like
        // readiness/validate/dry-run/run (issue #1668 eighth review).
        crate::executor::checkpoint::resolve_pattern_paths(base_dir, path)
            .into_iter()
            .map(|matched| {
                crate::strip_prefix_normalized(&matched, base_dir)
                    .unwrap_or_else(|| matched.clone())
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    } else if base_dir.join(path).exists() {
        vec![path.to_string()]
    } else {
        Vec::new()
    }
}

/// Tombstoned rules whose dependents are all still completed stay skipped.
/// Shared by run's plan gates, the dry-run strict-verification preview, and
/// validate's checkpoint-aware optional scan (issue #1667).
#[must_use]
pub fn tombstone_keep_set(
    ck: &crate::executor::checkpoint::CheckpointState,
    dag: &crate::dag::WorkflowDag,
) -> std::collections::HashSet<String> {
    ck.tombstones
        .keys()
        .filter(|rule| {
            dag.dependents(rule)
                .map(|deps| deps.iter().all(|d| ck.completed_rules.contains(d)))
                .unwrap_or(true)
        })
        .cloned()
        .collect()
}

/// Producer-aware optional-skip classification over the whole workflow in
/// topological order (issue #1667).
///
/// Rules whose `when` gate is false or whose scatter fans out to zero
/// instances neither provide outputs nor skip for optional inputs. Every
/// other non-optional rule contributes its declared outputs unless it is
/// blocked by a skipped-optional dependency chain (#1624) — a blocked rule
/// provides nothing, and any downstream optional rule fed by its missing
/// output is classified `SkippedOptional`. An optional rule is classified as
/// skipped only when its inputs are absent on disk AND not produced by an
/// earlier contributing rule, and a skipped optional rule contributes no
/// outputs (so a skipped-optional chain cannot satisfy a downstream
/// consumer). Shares [`OptionalSkipScanner`] with dry-run and the run preview.
#[must_use]
pub fn optional_skip_statuses_with_planned_producers(
    config: &WorkflowConfig,
    base_dir: &std::path::Path,
) -> Vec<OptionalSkipStatus> {
    optional_skip_statuses_with_planned_producers_and_state(config, base_dir, None)
}

/// [`optional_skip_statuses_with_planned_producers`] with an explicit run
/// workdir for relative runtime-reader `when` paths (issue #1669 review).
/// `None` defers relative runtime-reader atoms instead of reading the
/// process cwd.
#[must_use]
pub fn optional_skip_statuses_with_planned_producers_using_workdir(
    config: &WorkflowConfig,
    base_dir: &std::path::Path,
    when_workdir: Option<&std::path::Path>,
) -> Vec<OptionalSkipStatus> {
    optional_skip_statuses_with_planned_producers_and_state_using_workdir(
        config,
        base_dir,
        None,
        when_workdir,
    )
}

/// [`optional_skip_statuses_with_planned_producers`] with an optional
/// read-only checkpoint view (issue #1667 finding 4): tombstoned rules whose
/// dependents are complete contribute no outputs, and checkpoint-preserved
/// completed rules only contribute outputs that still exist on disk (their
/// missing `protected_output` side effects do not satisfy consumers).
#[must_use]
pub fn optional_skip_statuses_with_planned_producers_and_state(
    config: &WorkflowConfig,
    base_dir: &std::path::Path,
    checkpoint: Option<&crate::executor::checkpoint::CheckpointState>,
) -> Vec<OptionalSkipStatus> {
    optional_skip_statuses_with_planned_producers_and_state_using_workdir(
        config,
        base_dir,
        checkpoint,
        Some(base_dir),
    )
}

/// [`optional_skip_statuses_with_planned_producers_and_state`] with an
/// explicit run workdir for relative runtime-reader `when` paths (issue
/// #1669 review).
#[must_use]
pub fn optional_skip_statuses_with_planned_producers_and_state_using_workdir(
    config: &WorkflowConfig,
    base_dir: &std::path::Path,
    checkpoint: Option<&crate::executor::checkpoint::CheckpointState>,
    when_workdir: Option<&std::path::Path>,
) -> Vec<OptionalSkipStatus> {
    let wildcard_values = config_vars(config);
    let dag = crate::dag::WorkflowDag::from_config(config).ok();
    let order = dag
        .as_ref()
        .and_then(|dag| dag.execution_order().ok())
        .unwrap_or_else(|| config.rules.iter().map(|rule| rule.name.clone()).collect());
    let tombstone_keep = match (checkpoint, &dag) {
        (Some(ck), Some(dag)) => tombstone_keep_set(ck, dag),
        _ => std::collections::HashSet::new(),
    };
    let mut scan = OptionalSkipScanner::with_workdir(config, base_dir, when_workdir);
    let mut statuses = Vec::new();
    let mut skipped_chain: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for name in order {
        let Some(rule) = config.get_rule(&name) else {
            continue;
        };
        if config.when_condition_false_with_workdir(rule, &wildcard_values, when_workdir)
            || config.scatter_fan_out_is_empty(rule)
        {
            continue;
        }
        let tombstoned = tombstone_keep.contains(&name);
        let preserved = checkpoint.is_some_and(|ck| {
            ck.completed_rules.contains(&name)
                && crate::executor::checkpoint::rule_outputs_exist(rule, base_dir, &wildcard_values)
        });
        if rule.optional.is_optional() {
            let missing = scan.missing_for(rule);
            let manifest_invalidates = || {
                missing.as_ref().is_some_and(|paths| {
                    checkpoint.is_some_and(|ck| ck.input_manifests.contains_key(&name))
                        && paths.iter().any(|path| {
                            !crate::executor::checkpoint::input_is_ancient(
                                rule,
                                path,
                                &wildcard_values,
                            )
                        })
                })
            };
            if tombstoned || preserved {
                // Checkpoint-preserved/tombstone `Skipped` dominates the
                // optional gate like the executor/run pre-skip; the
                // exception is an input-manifest invalidation (a recorded
                // non-ancient input went missing), which makes dry-run
                // resubmit the rule through the optional gate.
                if !(missing.is_some() && manifest_invalidates()) {
                    if preserved && !tombstoned {
                        scan.record_existing_rule(&name);
                    }
                    continue;
                }
            }
            match missing {
                Some(missing) => {
                    let unique: std::collections::BTreeSet<String> = missing.into_iter().collect();
                    statuses.push(OptionalSkipStatus {
                        rule: name.clone(),
                        missing: unique.into_iter().collect(),
                    });
                    skipped_chain.insert(name.clone(), name);
                }
                None => scan.record_rule(&name),
            }
            continue;
        }
        if tombstoned {
            // Tombstoned outputs were deleted by design; nothing to credit.
            continue;
        }
        if preserved {
            // Up-to-date/preserved checkpoint hit: only outputs that still
            // exist on disk are available (a deleted protected_output side
            // effect must not satisfy a consumer).
            scan.record_existing_rule(&name);
            continue;
        }
        // #1624 propagation: a non-optional rule downstream of a skipped
        // optional chain is blocked and provides no outputs (the executor
        // never runs it). A required=false blocked rule stays best-effort
        // but still propagates the chain to its dependents.
        if let Some(dag) = &dag {
            let deps = dag.dependencies(&name).unwrap_or_default();
            if let Some(dep) = deps
                .iter()
                .filter(|dep| skipped_chain.contains_key(dep.as_str()))
                .min()
            {
                let root = skipped_chain
                    .get(dep.as_str())
                    .cloned()
                    .unwrap_or_else(|| (*dep).clone());
                skipped_chain.insert(name, root);
                continue;
            }
        }
        scan.record_rule(&name);
    }
    statuses
}

/// Concrete paths the workflow's rules declare as produced, with
/// `protected_output` shell-glob claims origin-tagged separately from
/// ordinary literal `output` paths (issue #1668).
///
/// The set combines every rule's expanded `output` list (literal file paths,
/// even when a filename contains glob metacharacters) with its
/// `protected_output` side effects concretized with the instance bindings the
/// expansion pass recorded; only glob-shaped `protected_output` declarations
/// enter [`crate::dag::ProducedPaths::glob_patterns`]. Call it on an
/// **expanded** config (after `apply_defaults` + `expand_wildcards`): every
/// domain the expansion machinery understands — `[[sample_groups]]`,
/// `[[pairs]]`, `scatter` (`values` / `values_from`), `[[values]]`,
/// `sample_pattern` / `pairs_pattern`, and `expand_inputs` injections — is
/// then materialized as concrete paths, so "is this path producible?" is
/// answered conservatively: a template that matched no instance produces
/// nothing.
///
/// One definition shared by readiness (intermediates are not entry inputs)
/// and `validate`/`lint`'s producer check, so the surfaces cannot disagree
/// about whether a concrete input has a producer (audit C2 / round-2 B1).
/// Callers must test input satisfaction with
/// [`crate::dag::input_is_produced_excluding_paths`] (passing the consuming
/// rule's own outputs) or [`crate::dag::input_is_produced_paths`], not raw
/// `contains`: a directory input is satisfied by any produced path under it
/// and a protected glob claim matches concrete consumers.
///
/// `produced_paths_by_rule_set` / `produced_paths_by_template_set` expose the
/// same per-rule output sets so a rule's own write-back outputs can be
/// excluded from directory satisfaction.
pub fn produced_path_set(config: &WorkflowConfig) -> crate::dag::ProducedPaths {
    let wildcard_values = config_vars(config);
    let mut produced = crate::dag::ProducedPaths::default();
    for rule in &config.rules {
        produced.extend(&rule_produced_paths(config, rule, &wildcard_values));
    }
    produced
}

/// The declared output strings from [`produced_path_set`] as one set.
///
/// This flattened view cannot distinguish literal ordinary outputs from
/// protected shell-glob claims; matching callers should use
/// [`produced_path_set`] with [`crate::dag::input_is_produced_excluding_paths`].
pub fn produced_paths(config: &WorkflowConfig) -> std::collections::HashSet<String> {
    produced_path_set(config).paths
}

/// Concrete `protected_output` side effects one rule declares, expanded
/// with its recorded fan-out bindings and `{config.*}` values (issue #1667).
///
/// This is the single concretization shared by readiness (`produced_paths*`)
/// and `WorkflowDag::from_config`, so plan-time DAG ordering and producer
/// checks agree on which per-instance protected paths a rule provides.
/// Fan-out expansion leaves `protected_output` as raw `{wildcard}`
/// templates; concretize them with the same per-instance bindings the
/// `expand_inputs` pass resolves (`expansion_values` winning over
/// `expansion_pairs`, the `expand_pattern_variables` order). Only
/// unresolved templates (empty or still containing `{`) are omitted here;
/// shell-glob declarations (`results/*.bam`, issue #473) are retained as
/// producer claims and tagged into
/// [`crate::dag::ProducedPaths::glob_patterns`] by [`rule_produced_paths`]
/// (issue #1668), so concrete/glob/directory matching treats them as
/// patterns rather than literal paths.
fn rule_protected_paths(
    config: &WorkflowConfig,
    rule: &crate::rule::Rule,
    wildcard_values: &std::collections::HashMap<String, String>,
) -> std::collections::HashSet<String> {
    let mut bindings = std::collections::HashMap::new();
    for source in [
        config.expansion_values.get(&rule.name),
        config.expansion_pairs.get(&rule.name),
    ]
    .into_iter()
    .flatten()
    {
        for (name, value) in source {
            bindings
                .entry(name.clone())
                .or_insert_with(|| value.clone());
        }
    }
    let mut protected = std::collections::HashSet::new();
    for pattern in rule.protected_output.iter() {
        let concrete = crate::config::expand_rule_shell(pattern, &bindings);
        let concrete =
            crate::executor::checkpoint::expand_config_in_path(&concrete, wildcard_values);
        if concrete.is_empty() || concrete.contains('{') {
            continue;
        }
        // Shell-glob declarations (`ref/*.secret`) stay producer claims:
        // concrete/glob/directory matching treats them as patterns (issue
        // #1668), so they are kept in the produced set alongside concrete
        // paths.
        protected.insert(concrete);
    }
    protected
}

/// Concrete `protected_output` paths per expanded rule name, for
/// `WorkflowDag::from_config` dependency/claim registration (issue #1667).
pub fn protected_outputs_by_rule(
    config: &WorkflowConfig,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    let wildcard_values = config_vars(config);
    config
        .rules
        .iter()
        .map(|rule| {
            (
                rule.name.clone(),
                rule_protected_paths(config, rule, &wildcard_values),
            )
        })
        .collect()
}

/// Concrete outputs one rule declares (config-expanded), with glob-shaped
/// `protected_output` side effects tagged as patterns and ordinary `output`
/// paths kept literal.
fn rule_produced_paths(
    config: &WorkflowConfig,
    rule: &crate::rule::Rule,
    wildcard_values: &std::collections::HashMap<String, String>,
) -> crate::dag::ProducedPaths {
    let mut produced = crate::dag::ProducedPaths::default();
    for output in rule.output.iter() {
        produced.insert_literal(crate::executor::checkpoint::expand_config_in_path(
            output,
            wildcard_values,
        ));
    }
    // `protected_output` side effects are workflow-produced too
    // (issue #865): a rule may declare expensive secondary artifacts
    // only in `protected_output` (deliberately absent from `output`),
    // and downstream `expand_inputs` consumers legitimately read them.
    for protected in rule_protected_paths(config, rule, wildcard_values) {
        produced.insert_protected(protected);
    }
    produced
}

/// Produced path sets grouped by the expanded rule's own name (fan-out
/// instances keep their instance names), with protected glob claims tagged
/// separately. Used by readiness to exclude each rule's own write-back
/// artifacts from directory satisfaction.
pub fn produced_paths_by_rule_set(
    config: &WorkflowConfig,
) -> std::collections::HashMap<String, crate::dag::ProducedPaths> {
    let wildcard_values = config_vars(config);
    config
        .rules
        .iter()
        .map(|rule| {
            (
                rule.name.clone(),
                rule_produced_paths(config, rule, &wildcard_values),
            )
        })
        .collect()
}

/// Flattened output strings from [`produced_paths_by_rule_set`].
pub fn produced_paths_by_rule(
    config: &WorkflowConfig,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    produced_paths_by_rule_set(config)
        .into_iter()
        .map(|(name, produced)| (name, produced.paths))
        .collect()
}

/// Produced path sets grouped by authored template name: fan-out instances
/// fold back onto their source rule via `expansion_templates`, unexpanded
/// rules keep their own name, with protected glob claims tagged separately.
/// Used by `validate`/`lint`/Web validation, which walk the authored rules.
pub fn produced_paths_by_template_set(
    config: &WorkflowConfig,
) -> std::collections::HashMap<String, crate::dag::ProducedPaths> {
    let wildcard_values = config_vars(config);
    let mut by_template: std::collections::HashMap<String, crate::dag::ProducedPaths> =
        std::collections::HashMap::new();
    for rule in &config.rules {
        let template = config
            .template_of(&rule.name)
            .unwrap_or(rule.name.as_str())
            .to_string();
        by_template
            .entry(template)
            .or_default()
            .extend(&rule_produced_paths(config, rule, &wildcard_values));
    }
    by_template
}

/// Flattened output strings from [`produced_paths_by_template_set`].
pub fn produced_paths_by_template(
    config: &WorkflowConfig,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    produced_paths_by_template_set(config)
        .into_iter()
        .map(|(name, produced)| (name, produced.paths))
        .collect()
}

fn exclusive_outputs_from_paths<'a>(
    by_producer: impl Iterator<Item = (&'a str, &'a std::collections::HashSet<String>)>,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    let entries: Vec<(&str, &std::collections::HashSet<String>)> = by_producer.collect();
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (_, outputs) in &entries {
        for output in *outputs {
            *counts.entry(output.as_str()).or_insert(0) += 1;
        }
    }
    entries
        .into_iter()
        .map(|(producer, outputs)| {
            let exclusive = outputs
                .iter()
                .filter(|output| counts.get(output.as_str()) == Some(&1))
                .cloned()
                .collect();
            (producer.to_string(), exclusive)
        })
        .collect()
}

/// Filter per-producer output sets down to outputs that producer alone
/// declares.
///
/// Shared declarations (two rules/templates naming the same path) are
/// dropped from every producer's set: directory matching must still credit
/// a shared path to the *other* producer instead of excluding it because
/// the consuming rule also declares it. Callers pass these exclusive sets
/// to [`crate::dag::input_is_produced_excluding_paths`] so a rule's own
/// write-back output is ignored only when no upstream producer shares it.
pub fn exclusive_outputs_by_producer(
    by_producer: &std::collections::HashMap<String, std::collections::HashSet<String>>,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    exclusive_outputs_from_paths(
        by_producer
            .iter()
            .map(|(name, outputs)| (name.as_str(), outputs)),
    )
}

/// [`exclusive_outputs_by_producer`] over origin-tagged produced path sets.
pub fn exclusive_outputs_by_producer_sets(
    by_producer: &std::collections::HashMap<String, crate::dag::ProducedPaths>,
) -> std::collections::HashMap<String, std::collections::HashSet<String>> {
    exclusive_outputs_from_paths(
        by_producer
            .iter()
            .map(|(name, produced)| (name.as_str(), &produced.paths)),
    )
}

/// Compute per-sample readiness on an expanded workflow config.
///
/// Relative input paths resolve against `base_dir` — the directory the
/// executor runs rules from (the workflow file's directory, or `--workdir`).
/// The executor spawns shells with that working directory, so readiness must
/// judge existence from the same place or it predicts execution wrong.
pub fn compute_readiness(config: &WorkflowConfig, base_dir: &std::path::Path) -> ReadinessReport {
    let wildcard_values = config_vars(config);
    let presence_cache = std::cell::RefCell::new(crate::dag::InputPresenceCache::default());
    compute_readiness_with_probe(config, base_dir, |rule, input| {
        let dir = base_dir.join(input);
        let kind = crate::dag::InputPathKind::of_with_config(rule, &wildcard_values);
        crate::dag::input_path_present_cached(&kind, input, &dir, &mut presence_cache.borrow_mut())
    })
}

/// Compute per-sample readiness with a caller-supplied existence probe for
/// concrete external input paths.
///
/// [`compute_readiness`] is the plain `base_dir` view. Surfaces whose run
/// uses a richer source view — for example a `--workdir` run whose source
/// linking pass materializes workflow-repo files into the workdir (issue
/// #1644) — pass a probe that answers for that whole view. The probe receives
/// the consuming `rule` and its config-expanded input path so it can replay
/// the linker's rule-level skip classes (ancient, remote, baked, chunks,
/// cleanup, optional/when-stances, references outputs). `base_dir` is only a
/// fallback `when` root for in-memory configs; a file-loaded config evaluates
/// `when` against its workflow directory, matching the plan-time gate.
pub fn compute_readiness_with_probe(
    config: &WorkflowConfig,
    base_dir: &std::path::Path,
    input_exists: impl Fn(&crate::rule::Rule, &str) -> bool,
) -> ReadinessReport {
    // Sample universe: group samples in workflow order, then pair
    // experiment/control names, deduplicated. Pairs without a control side
    // contribute only the experiment name.
    let mut universe: Vec<String> = Vec::new();
    for group in &config.sample_groups {
        for sample in &group.samples {
            if !universe.contains(sample) {
                universe.push(sample.clone());
            }
        }
    }
    for pair in &config.pairs {
        for name in [
            pair.experiment.as_str(),
            pair.control.as_deref().unwrap_or(""),
        ] {
            if !name.is_empty() && !universe.iter().any(|u| u == name) {
                universe.push(name.to_string());
            }
        }
    }

    // `{config.x}` placeholders resolve against [config] values, exactly like
    // the executor does at execution time.
    let wildcard_values = config_vars(config);

    // Inputs produced by the workflow itself are not readiness gatekeepers —
    // producing them is the DAG's job. Keep per-rule sets so a rule's own
    // write-back outputs under its input directory never satisfy itself
    // (outputs shared with another producer stay excluded from exclusion).
    let produced_by_rule = produced_paths_by_rule_set(config);
    let excluded_by_rule = exclusive_outputs_by_producer_sets(&produced_by_rule);
    let mut produced = crate::dag::ProducedPaths::default();
    for paths in produced_by_rule.values() {
        produced.extend(paths);
    }

    let mut missing_by_sample: std::collections::HashMap<&str, Vec<String>> =
        std::collections::HashMap::new();
    let mut missing_global: Vec<String> = Vec::new();

    for rule in &config.rules {
        // Optional rules are skipped by the executor when their inputs are
        // absent, so they must not block readiness.
        if rule.optional.is_optional() {
            continue;
        }
        // A scatter rule with zero fan-out never instantiates (issue #616) —
        // the linker and missing-source gate skip it too.
        if config.scatter_fan_out_is_empty(rule) {
            continue;
        }
        // A rule whose `when` gate is statically false under the current
        // [config] never executes (the DAG prunes it; the executor would
        // skip it), so its inputs must not be cited as missing. Use the same
        // evaluator the linker and missing-source gate call
        // (`WorkflowConfig::when_condition_false`), which resolves
        // `file_exists(...)` against the workflow root and applies the
        // pending-output runtime-reader semantics (issue #1644). In-memory
        // configs without a workflow root keep the legacy base_dir fallback.
        let when_base_dir = config.base_dir().unwrap_or(base_dir);
        if config.when_condition_false_with_paths(
            rule,
            &wildcard_values,
            Some(when_base_dir),
            Some(base_dir),
        ) {
            continue;
        }
        let scoped: &[String] = config
            .expansion_samples
            .get(&rule.name)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        // Directory inputs (declared `FilePatterns::Dir` or a path the DAG
        // treats as a directory) are satisfied by any upstream producer
        // writing under them — the same shared matcher DAG edge inference
        // uses, excluding this rule's own write-back outputs.
        let input_kind = crate::dag::InputPathKind::of_with_config(rule, &wildcard_values);
        let is_dir_input = matches!(input_kind, crate::dag::InputPathKind::Dir { .. });
        let own_outputs = excluded_by_rule.get(&rule.name);
        for input in rule.input.iter() {
            let input = crate::executor::checkpoint::expand_config_in_path(input, &wildcard_values);
            // Skip what cannot be resolved yet (unknown config vars), valid
            // plain globs (matching/gather semantics are handled by the
            // missing-source/optional gates), and what the workflow itself
            // produces. A declared Dir path is a literal fixed directory even
            // when its name contains glob metacharacters; malformed plain
            // globs stay missing consistently with dry-run/run.
            if input.is_empty() || input.contains('{') {
                continue;
            }
            let plain_glob_input = !is_dir_input
                && !input.ends_with('/')
                && crate::executor::checkpoint::is_glob_pattern(&input);
            let valid_plain_glob =
                plain_glob_input && crate::executor::checkpoint::is_valid_glob_pattern(&input);
            if valid_plain_glob {
                continue;
            }
            let malformed_plain_glob = plain_glob_input && !valid_plain_glob;
            if !malformed_plain_glob
                && (crate::dag::input_is_produced_excluding_paths(
                    &produced,
                    &input,
                    input_kind.clone(),
                    own_outputs,
                ) || input_exists(rule, input.as_str()))
            {
                continue;
            }
            if let Some(name) = longest_matching_sample(&input, scoped) {
                missing_by_sample
                    .entry(name)
                    .or_default()
                    .push(input.to_string());
            } else {
                missing_global.push(input.to_string());
            }
        }
    }

    let mut report = ReadinessReport {
        total: universe.len(),
        ..Default::default()
    };
    for name in &universe {
        let mut missing = missing_by_sample.remove(name.as_str()).unwrap_or_default();
        missing.sort();
        missing.dedup();
        if missing.is_empty() {
            report.ready.push(SampleStatus {
                name: name.clone(),
                ready: true,
                missing: Vec::new(),
            });
        } else {
            report.waiting.push(SampleStatus {
                name: name.clone(),
                ready: false,
                missing,
            });
        }
    }
    missing_global.sort();
    missing_global.dedup();
    report.missing_global = missing_global;
    report
}

/// Map every `[config]` value to the `config.<key>` wildcard form the
/// executor resolves in paths (`{config.data_dir}` → value).
fn config_vars(config: &WorkflowConfig) -> std::collections::HashMap<String, String> {
    config.config_placeholder_values()
}

/// The longest scoped sample name mentioned in `path`.
///
/// Attribution is bounded by expansion provenance: the rule's inputs can only
/// belong to the samples the rule was expanded for. Among those, prefer the
/// longest name so `S1` never steals a path belonging to `S1_extra`.
fn longest_matching_sample<'a>(path: &str, scoped: &'a [String]) -> Option<&'a str> {
    scoped
        .iter()
        .filter(|name| !name.is_empty() && path.contains(name.as_str()))
        .max_by_key(|name| name.len())
        .map(String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkflowConfig;

    /// Parse a TOML workflow, expand it, and compute readiness against `dir`.
    /// Fixture paths are made absolute so tests are parallel-safe (no chdir).
    fn readiness_for(toml: &str, dir: &std::path::Path) -> ReadinessReport {
        let mut config = WorkflowConfig::parse(toml).expect("parse workflow");
        config.apply_defaults();
        config.expand_wildcards().expect("expand wildcards");
        compute_readiness(&config, dir)
    }

    #[test]
    fn ready_sample_all_entry_inputs_exist() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1_R1.fastq.gz"), b"x").unwrap();
        std::fs::write(data.join("S1_R2.fastq.gz"), b"x").unwrap();

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]

            [[rules]]
            name = "qc"
            input = ["{d}/data/{{sample}}_R1.fastq.gz", "{d}/data/{{sample}}_R2.fastq.gz"]
            output = ["{d}/results/qc/{{sample}}.txt"]
            shell = "cat {{{{input}}}} > {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 1);
        assert_eq!(report.ready.len(), 1);
        assert_eq!(report.ready[0].name, "S1");
        assert_eq!(report.ready[0].missing, Vec::<String>::new());
        assert!(report.waiting.is_empty());
        assert!(report.missing_global.is_empty());
    }

    #[test]
    fn waiting_sample_lists_exact_missing_entry_inputs() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1_R1.fastq.gz"), b"x").unwrap();
        std::fs::write(data.join("S1_R2.fastq.gz"), b"x").unwrap();
        std::fs::write(data.join("S2_R1.fastq.gz"), b"x").unwrap();
        // data/S2_R2.fastq.gz deliberately absent — S2 is waiting.

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]

            [[rules]]
            name = "qc"
            input = ["{d}/data/{{sample}}_R1.fastq.gz", "{d}/data/{{sample}}_R2.fastq.gz"]
            output = ["{d}/results/qc/{{sample}}.txt"]
            shell = "cat {{{{input}}}} > {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 2);
        assert_eq!(report.ready.len(), 1);
        assert_eq!(report.ready[0].name, "S1");
        assert_eq!(report.waiting.len(), 1);
        assert_eq!(report.waiting[0].name, "S2");
        assert_eq!(
            report.waiting[0].missing,
            vec![data.join("S2_R2.fastq.gz").display().to_string()]
        );
    }

    #[test]
    fn intermediate_outputs_never_block_readiness() {
        // align consumes qc's output, which does not exist yet on disk.
        // Producing it is the DAG's job — the sample must stay ready.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1_R1.fastq.gz"), b"x").unwrap();

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]

            [[rules]]
            name = "qc"
            input = ["{d}/data/{{sample}}_R1.fastq.gz"]
            output = ["{d}/results/qc/{{sample}}.txt"]
            shell = "touch {{{{output}}}}"

            [[rules]]
            name = "align"
            depends_on = ["qc"]
            input = ["{d}/results/qc/{{sample}}.txt"]
            output = ["{d}/results/align/{{sample}}.bam"]
            shell = "touch {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 1);
        assert_eq!(
            report.ready.len(),
            1,
            "intermediates must not block: {report:#?}"
        );
        assert_eq!(report.ready[0].name, "S1");
        assert!(report.waiting.is_empty());
        assert!(report.missing_global.is_empty());
    }

    #[test]
    fn optional_rules_do_not_block_readiness() {
        // A missing optional input skips the rule at execution — the sample
        // itself is still processable.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1_R1.fastq.gz"), b"x").unwrap();

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]

            [[rules]]
            name = "qc"
            input = ["{d}/data/{{sample}}_R1.fastq.gz"]
            output = ["{d}/results/qc/{{sample}}.txt"]
            shell = "touch {{{{output}}}}"

            [[rules]]
            name = "extra_qc"
            optional = true
            input = ["{d}/data/{{sample}}_R3.fastq.gz"]
            output = ["{d}/results/extra/{{sample}}.txt"]
            shell = "touch {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 1);
        assert_eq!(
            report.ready.len(),
            1,
            "optional inputs must not block: {report:#?}"
        );
        assert_eq!(report.ready[0].name, "S1");
        assert!(report.waiting.is_empty());
    }

    #[test]
    fn config_vars_in_paths_are_resolved_before_checking() {
        // `{config.data_dir}` must be expanded from [config] before the
        // existence check, mirroring how the executor resolves paths at
        // execution time.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("raw");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1_R1.fastq.gz"), b"x").unwrap();
        // S2_R1.fastq.gz absent — S2 must be waiting.

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [config]
            data_dir = "{d}/raw"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]

            [[rules]]
            name = "qc"
            input = ["{{config.data_dir}}/{{sample}}_R1.fastq.gz"]
            output = ["{d}/results/{{sample}}.txt"]
            shell = "touch {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 2);
        assert_eq!(report.ready.len(), 1);
        assert_eq!(report.ready[0].name, "S1");
        assert_eq!(report.waiting.len(), 1);
        assert_eq!(report.waiting[0].name, "S2");
        assert_eq!(
            report.waiting[0].missing,
            vec![data.join("S2_R1.fastq.gz").display().to_string()]
        );
    }

    #[test]
    fn pair_samples_reported_per_name() {
        // Pair workflows: experiment and control are the sample identifiers.
        // Each side is reported independently — the waiting side lists the
        // exact missing file.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("T1.fq"), b"x").unwrap();
        // N1.fq deliberately absent — N1 is waiting.

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[pairs]]
            pair_id = "P1"
            experiment = "T1"
            control = "N1"

            [[rules]]
            name = "align"
            input = ["{d}/data/{{experiment}}.fq", "{d}/data/{{control}}.fq"]
            output = ["{d}/results/{{experiment}}_{{control}}.bam"]
            shell = "touch {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 2, "{report:#?}");
        assert_eq!(report.ready.len(), 1);
        assert_eq!(report.ready[0].name, "T1");
        assert_eq!(report.waiting.len(), 1);
        assert_eq!(report.waiting[0].name, "N1");
        assert_eq!(
            report.waiting[0].missing,
            vec![data.join("N1.fq").display().to_string()]
        );
    }

    #[test]
    fn pair_without_control_has_no_empty_sample() {
        // A pair without a control side must not invent an empty sample name.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("T2.fq"), b"x").unwrap();

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[pairs]]
            pair_id = "P2"
            experiment = "T2"

            [[rules]]
            name = "align"
            input = ["{d}/data/{{experiment}}.fq"]
            output = ["{d}/results/{{experiment}}.bam"]
            shell = "touch {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 1, "{report:#?}");
        assert_eq!(report.ready.len(), 1);
        assert_eq!(report.ready[0].name, "T2");
        assert!(report.waiting.is_empty());
        assert!(report.missing_global.is_empty());
    }

    #[test]
    fn relative_inputs_resolve_against_base_dir_not_cwd() {
        // The executor runs shells in the workflow's directory (or
        // --workdir), not the process CWD. Readiness must judge relative
        // paths from the same place or it predicts execution wrong.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1.fq"), b"x").unwrap();

        // Relative path in the workflow; only base_dir/data/S1.fq exists.
        let toml = r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]

            [[rules]]
            name = "qc"
            input = ["data/{sample}.fq"]
            output = ["results/{sample}.txt"]
            shell = "touch {output}"
        "#;

        let report = readiness_for(toml, dir.path());
        assert_eq!(report.total, 1);
        assert_eq!(report.ready.len(), 1, "{report:#?}");
        assert!(report.waiting.is_empty());

        // Against an unrelated base dir the same workflow sees S1 waiting.
        let elsewhere = tempfile::tempdir().unwrap();
        let report = readiness_for(toml, elsewhere.path());
        assert_eq!(report.waiting.len(), 1, "{report:#?}");
        assert_eq!(report.waiting[0].name, "S1");
        assert_eq!(report.waiting[0].missing, vec!["data/S1.fq".to_string()]);
    }

    #[test]
    fn workflow_without_samples_reports_empty() {
        // A workflow with no sample sources has nothing to gate — the report
        // is empty and the CLI skips the readiness section.
        let toml = r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[rules]]
            name = "hello"
            output = ["hello.txt"]
            shell = "echo hi > hello.txt"
        "#;
        let dir = tempfile::tempdir().unwrap();
        let report = readiness_for(toml, dir.path());
        assert_eq!(report, ReadinessReport::default());
    }

    #[test]
    fn missing_path_attributed_to_longest_sample_name() {
        // With samples "S1" and "S1_extra", a missing path mentioning
        // "S1_extra" must never be blamed on "S1".
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1.fq"), b"x").unwrap();
        // S1_extra.fq absent.

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S1_extra"]

            [[rules]]
            name = "qc"
            input = ["{d}/data/{{sample}}.fq"]
            output = ["{d}/results/{{sample}}.txt"]
            shell = "touch {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 2, "{report:#?}");
        assert_eq!(report.ready.len(), 1);
        assert_eq!(report.ready[0].name, "S1");
        assert_eq!(report.waiting.len(), 1);
        assert_eq!(report.waiting[0].name, "S1_extra");
        assert_eq!(
            report.waiting[0].missing,
            vec![data.join("S1_extra.fq").display().to_string()]
        );
    }

    #[test]
    fn unresolvable_paths_never_block_readiness() {
        // A path whose config vars are not resolvable yet (e.g. injected at
        // execution time) cannot be verified — it must not mark the sample
        // waiting on a guess.
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]

            [[rules]]
            name = "qc"
            input = ["{{config.unknown_dir}}/{{sample}}.fq"]
            output = ["{d}/results/{{sample}}.txt"]
            shell = "touch {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 1);
        assert_eq!(report.ready.len(), 1, "{report:#?}");
        assert!(report.waiting.is_empty());
        assert!(report.missing_global.is_empty());
    }

    #[test]
    fn when_false_rules_do_not_block_readiness() {
        // A rule whose `when` gate is statically false under the current
        // [config] never executes (the DAG prunes it), so its expanded
        // input — a path NO rule produces under this config — must not be
        // cited as missing. Mirrors the methylseq shape: default
        // `aligner = "bismark"` keeps the bwameth-only `sort` rule off, and
        // `results/bwameth/alignments/{sample}.bam` is a phantom.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1.fq"), b"x").unwrap();

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [config]
            out_dir = "results"
            aligner = "bismark"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]

            [[rules]]
            name = "align"
            input = ["{d}/data/{{sample}}.fq"]
            output = ["{{config.out_dir}}/{{config.aligner}}/alignments/{{sample}}.bam"]
            shell = "touch {{{{output}}}}"

            [[rules]]
            name = "sort"
            depends_on = ["align"]
            when = "config.aligner == \"bwameth\" || config.aligner == \"bwamem\""
            input = ["{{config.out_dir}}/{{config.aligner}}/alignments/{{sample}}.bam"]
            output = ["{{config.out_dir}}/{{config.aligner}}/alignments/{{sample}}.sorted.bam"]
            shell = "touch {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 1);
        assert_eq!(
            report.ready.len(),
            1,
            "when-false rule inputs must not block: {report:#?}"
        );
        assert_eq!(report.ready[0].name, "S1");
        assert!(report.waiting.is_empty());
        assert!(report.missing_global.is_empty());

        // The mirrored true-config case: flipping the gate on makes the same
        // rule's input a real gatekeeper again (the align output is produced
        // by the workflow, so the sample stays ready — but the gate is live).
        let toml_on = toml.replace("aligner = \"bismark\"", "aligner = \"bwameth\"");
        let mut config = WorkflowConfig::parse(&toml_on).expect("parse workflow");
        config.apply_defaults();
        config.expand_wildcards().expect("expand wildcards");
        let report = compute_readiness(&config, dir.path());
        assert_eq!(report.ready.len(), 1, "{report:#?}");
    }

    #[test]
    fn missing_global_inputs_reported_separately() {
        // A shared reference file belongs to no sample — it is reported as
        // workflow-level and does not mark any specific sample waiting.
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1.fq"), b"x").unwrap();

        let toml = format!(
            r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]

            [[rules]]
            name = "align"
            input = ["{d}/refs/genome.fa", "{d}/data/{{sample}}.fq"]
            output = ["{d}/results/{{sample}}.bam"]
            shell = "touch {{{{output}}}}"
        "#,
            d = dir.path().display()
        );

        let report = readiness_for(&toml, dir.path());
        assert_eq!(report.total, 1);
        assert_eq!(report.ready.len(), 1, "{report:#?}");
        assert_eq!(report.ready[0].name, "S1");
        assert_eq!(
            report.missing_global,
            vec![dir.path().join("refs/genome.fa").display().to_string()]
        );
    }

    #[test]
    fn expand_inputs_side_effect_from_protected_output_not_reported_missing() {
        // Issue #865: a producer declares expensive secondary artifacts only
        // in `protected_output` (deliberately absent from `output`), and a
        // cohort consumer reads them via `expand_inputs`. On a cold workdir
        // the consumer's baked inputs are not on disk yet — but they ARE
        // workflow-produced, so they must not be cited as "workflow-level
        // inputs missing (block every sample)". Mirrors the issue's
        // msi_paired/msi_cohort shape with [[pairs]] + config.pairs_list.
        let dir = tempfile::tempdir().unwrap();

        let toml = r#"
            [workflow]
            name = "msi"
            version = "1.0.0"

            [config]
            pairs_list = "Pt01,Pt02"

            [[pairs]]
            pair_id = "Pt01"
            experiment = "Pt01_T"

            [[pairs]]
            pair_id = "Pt02"
            experiment = "Pt02_T"

            [[rules]]
            name = "msi_paired"
            input = ["{input}"]
            output = ["deliver/{pair_id}.msi.tsv"]
            protected_output = ["deliver/{pair_id}.msi.tsv", "msi/{pair_id}_all", "msi/{pair_id}_unstable"]
            shell = "touch {{output[0]}}"

            [[rules]]
            name = "msi_cohort"
            input = []
            expand_inputs = [
                { pattern = "deliver/{pair_id}.msi.tsv", variables = { pair_id = "config.pairs_list" } },
                { pattern = "msi/{pair_id}_all", variables = { pair_id = "config.pairs_list" } }
            ]
            output = ["msi_summary.tsv"]
            shell = "cat {{input}} > {{output[0]}}"
        "#
        .to_string();

        let report = readiness_for(&toml, dir.path());
        // The side-effect files (msi/Pt0x_all) are produced by msi_paired —
        // before the fix they landed in missing_global and "blocked every
        // sample" on a cold workdir.
        assert_eq!(report.missing_global, Vec::<String>::new(), "{report:#?}");
        assert_eq!(report.waiting, Vec::<SampleStatus>::new());
        assert_eq!(report.total, 2);
        assert_eq!(report.ready.len(), 2);
    }

    #[test]
    fn produced_directory_input_not_reported_missing() {
        // Issue #1633: a directory input produced by an upstream rule is not
        // an external source — the directory itself does not exist yet on a
        // fresh workdir, but every producer under it does.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
            [workflow]
            name = "dir-input"
            version = "1.0.0"

            [[rules]]
            name = "qc"
            input = []
            output = ["qc/a.txt", "qc/sub/b.txt"]
            shell = "mkdir -p qc/sub && touch qc/a.txt qc/sub/b.txt"

            [[rules]]
            name = "summary"
            input = ["qc/", "qc", "qc/sub/"]
            output = ["summary.txt"]
            shell = "cat qc/a.txt > summary.txt"
        "#;

        let report = readiness_for(toml, dir.path());
        assert_eq!(report.missing_global, Vec::<String>::new(), "{report:#?}");
        assert!(report.waiting.is_empty(), "{report:#?}");
    }

    #[test]
    fn unproduced_directory_and_other_files_still_missing() {
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
            [workflow]
            name = "dir-missing"
            version = "1.0.0"

            [[rules]]
            name = "qc"
            input = []
            output = ["qc/a.txt"]
            shell = "mkdir -p qc && touch qc/a.txt"

            [[rules]]
            name = "summary"
            input = ["qc/", "missing/", "qc/other.txt"]
            output = ["summary.txt"]
            shell = "cat qc/a.txt > summary.txt"
        "#;

        let report = readiness_for(toml, dir.path());
        assert_eq!(
            report.missing_global,
            vec!["missing/", "qc/other.txt"],
            "{report:#?}"
        );
    }

    #[test]
    fn declared_dir_input_matches_producer_through_filter() {
        let dir = tempfile::tempdir().unwrap();
        let matching = r#"
            [workflow]
            name = "dir-filter"
            version = "1.0.0"

            [[rules]]
            name = "prep"
            input = []
            output = ["data/a.txt"]
            shell = "mkdir -p data && touch data/a.txt"

            [[rules]]
            name = "analyze"
            input = { path = "data", pattern = "*.txt" }
            output = ["out.txt"]
            shell = "cat data/a.txt > out.txt"
        "#;
        let report = readiness_for(matching, dir.path());
        assert_eq!(report.missing_global, Vec::<String>::new(), "{report:#?}");

        let non_matching = matching.replace("data/a.txt", "data/a.bam");
        let report = readiness_for(&non_matching, dir.path());
        assert_eq!(report.missing_global, vec!["data"], "{report:#?}");
    }

    #[test]
    fn self_write_back_directory_input_stays_missing() {
        // Issue #1633 review: a rule reading `qc/` and writing
        // `qc/report.txt` must not satisfy its own directory input.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
            [workflow]
            name = "self-write"
            version = "1.0.0"

            [[rules]]
            name = "summary"
            input = ["qc/"]
            output = ["qc/report.txt"]
            shell = "mkdir -p qc && echo report > qc/report.txt"
        "#;
        let report = readiness_for(toml, dir.path());
        assert_eq!(report.missing_global, vec!["qc/"], "{report:#?}");

        // An upstream producer under the directory still satisfies it even
        // when the consumer also writes into that directory.
        let with_upstream = r#"
            [workflow]
            name = "self-write-upstream"
            version = "1.0.0"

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
        let report = readiness_for(with_upstream, dir.path());
        assert_eq!(report.missing_global, Vec::<String>::new(), "{report:#?}");

        // Shared output path: the upstream producer and consumer both declare
        // `qc/a.txt`; the shared path must not be excluded from directory
        // satisfaction just because the consumer also declares it.
        let shared = r#"
            [workflow]
            name = "self-write-shared"
            version = "1.0.0"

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
        let report = readiness_for(shared, dir.path());
        assert_eq!(report.missing_global, Vec::<String>::new(), "{report:#?}");
    }
    #[test]
    fn source_view_probe_counts_inputs_outside_the_workdir() {
        // Issue #1644: readiness judges external inputs through the caller's
        // source-view probe. Inputs present only in the workflow repo (which
        // a run's source-linking pass will materialize into the workdir) make
        // a sample ready; a genuinely missing input keeps it waiting.
        let repo = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let data = repo.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("S1_R1.fastq.gz"), b"x").unwrap();
        std::fs::write(data.join("S1_R2.fastq.gz"), b"x").unwrap();
        std::fs::write(data.join("S2_R1.fastq.gz"), b"x").unwrap();

        let toml = r#"
            [workflow]
            name = "t"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1", "S2"]

            [[rules]]
            name = "qc"
            input = ["data/{sample}_R1.fastq.gz", "data/{sample}_R2.fastq.gz"]
            output = ["results/{sample}.qc.txt"]
            shell = "cat {input} > {output}"
        "#;
        let mut config = WorkflowConfig::parse(toml).expect("parse workflow");
        config.apply_defaults();
        config.expand_wildcards().expect("expand wildcards");

        // Plain workdir view: nothing is on disk there yet.
        let plain = compute_readiness(&config, work.path());
        assert!(plain.ready.is_empty(), "{plain:#?}");
        assert_eq!(plain.waiting.len(), 2);

        // Run source view: workdir plus the workflow repo it will link from.
        let source_view = compute_readiness_with_probe(&config, work.path(), |_rule, input| {
            work.path().join(input).exists() || repo.path().join(input).is_file()
        });
        assert_eq!(source_view.total, 2);
        assert_eq!(source_view.ready.len(), 1, "{source_view:#?}");
        assert_eq!(source_view.ready[0].name, "S1");
        assert_eq!(source_view.waiting.len(), 1);
        assert_eq!(source_view.waiting[0].name, "S2");
        assert_eq!(
            source_view.waiting[0].missing,
            vec!["data/S2_R2.fastq.gz".to_string()]
        );
    }

    #[test]
    fn when_file_exists_uses_the_workflow_directory_as_base_dir() {
        // Issue #1644: readiness must evaluate `when` file atoms against the
        // same workflow root as the linker / plan-time gate, not the workdir.
        let repo = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let wf = repo.path().join("wf.oxoflow");
        std::fs::write(
            &wf,
            r#"
            [workflow]
            name = "when-base"
            version = "1.0.0"

            [[sample_groups]]
            name = "cohort"
            samples = ["S1"]

            [[rules]]
            name = "qc"
            when = "file_exists('flag')"
            input = ["data/{sample}.fq"]
            output = ["results/{sample}.txt"]
            shell = "cat {input} > {output}"
            "#,
        )
        .unwrap();
        let mut config = WorkflowConfig::from_file(&wf).expect("load workflow");
        config.apply_defaults();
        config.expand_wildcards().expect("expand wildcards");

        // Flag exists in the workflow repo: the rule is active, and its
        // missing workdir input must be reported (matching the linker gate).
        std::fs::write(repo.path().join("flag"), b"1").unwrap();
        let report = compute_readiness(&config, work.path());
        assert_eq!(report.ready.len(), 0, "{report:#?}");
        assert_eq!(report.waiting.len(), 1, "{report:#?}");
        assert_eq!(report.waiting[0].name, "S1");
        assert_eq!(report.waiting[0].missing, vec!["data/S1.fq".to_string()]);

        // Flag only in the workdir does not activate the rule: file_exists
        // resolves against the workflow directory.
        std::fs::remove_file(repo.path().join("flag")).unwrap();
        std::fs::write(work.path().join("flag"), b"1").unwrap();
        let report = compute_readiness(&config, work.path());
        assert_eq!(report.ready.len(), 1, "{report:#?}");
        assert_eq!(report.ready[0].name, "S1");
    }
}

#[cfg(test)]
mod planned_optional_tests {
    use super::*;
    use crate::config::WorkflowConfig;

    fn expanded(toml: &str) -> WorkflowConfig {
        let mut config = WorkflowConfig::parse(toml).expect("parse workflow");
        config.apply_defaults();
        config.expand_wildcards().expect("expand wildcards");
        config
    }

    #[test]
    fn planned_producer_satisfies_optional_inputs_on_clean_tree() {
        let dir = tempfile::tempdir().unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "planned-producer"
            version = "1.0.0"

            [[rules]]
            name = "a"
            output = ["out/a.txt"]
            shell = "mkdir -p out && echo hi > out/a.txt"

            [[rules]]
            name = "b"
            optional = "any"
            input = ["out/a.txt"]
            output = ["out/b.txt"]
            shell = "cp out/a.txt out/b.txt"

            [[rules]]
            name = "c"
            input = ["out/b.txt"]
            output = ["out/c.txt"]
            shell = "cp out/b.txt out/c.txt"
            "#,
        );
        assert!(
            optional_skip_statuses_with_planned_producers(&config, dir.path()).is_empty(),
            "outputs of planned rules satisfy later optional inputs"
        );
        // The disk-only helper keeps the pre-run absence view.
        assert_eq!(
            optional_skip_statuses(&config, dir.path()),
            vec![OptionalSkipStatus {
                rule: "b".to_string(),
                missing: vec!["out/a.txt".to_string()],
            }]
        );
    }

    #[test]
    fn planned_producer_scan_uses_topological_order_not_declaration_order() {
        // Consumer declared before producer: topology still runs `a` first,
        // so the planned producer supplies `out/a.txt`.
        let dir = tempfile::tempdir().unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "reverse-order"
            version = "1.0.0"

            [[rules]]
            name = "b"
            optional = "any"
            input = ["out/a.txt"]
            output = ["out/b.txt"]
            shell = "cp out/a.txt out/b.txt"

            [[rules]]
            name = "a"
            output = ["out/a.txt"]
            shell = "mkdir -p out && echo hi > out/a.txt"
            "#,
        );
        assert!(optional_skip_statuses_with_planned_producers(&config, dir.path()).is_empty());
    }

    #[test]
    fn skipped_optional_chain_does_not_satisfy_downstream() {
        let dir = tempfile::tempdir().unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "skip-chain"
            version = "1.0.0"

            [[rules]]
            name = "opt1"
            optional = "any"
            input = ["data/absent.txt"]
            output = ["out/opt1.txt"]
            shell = "cp data/absent.txt out/opt1.txt"

            [[rules]]
            name = "opt2"
            optional = "any"
            input = ["out/opt1.txt"]
            output = ["out/opt2.txt"]
            shell = "cp out/opt1.txt out/opt2.txt"
            "#,
        );
        assert_eq!(
            optional_skip_statuses_with_planned_producers(&config, dir.path()),
            vec![
                OptionalSkipStatus {
                    rule: "opt1".to_string(),
                    missing: vec!["data/absent.txt".to_string()],
                },
                OptionalSkipStatus {
                    rule: "opt2".to_string(),
                    missing: vec!["out/opt1.txt".to_string()],
                },
            ],
            "a skipped optional producer contributes no outputs"
        );
    }

    #[test]
    fn planned_producer_matches_directory_glob_and_config_paths() {
        let dir = tempfile::tempdir().unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "planned-match"
            version = "1.0.0"

            [config]
            out_dir = "out"

            [[rules]]
            name = "prep"
            output = ["qc/a.txt", "reads/S1.fq", "{config.out_dir}/cfg.txt"]
            shell = "mkdir -p qc reads out && touch qc/a.txt reads/S1.fq out/cfg.txt"

            [[rules]]
            name = "prep_dir"
            output = ["generated/"]
            shell = "mkdir -p generated && touch generated/keep.txt"

            [[rules]]
            name = "dir_opt"
            optional = true
            input = ["qc/"]
            output = ["dir.txt"]
            shell = "cat qc/a.txt > dir.txt"

            [[rules]]
            name = "dir_exact_opt"
            optional = true
            input = ["generated/"]
            output = ["dir_exact.txt"]
            shell = "touch dir_exact.txt"

            [[rules]]
            name = "dir_filter_opt"
            optional = true
            input = { path = "qc", pattern = "*.txt" }
            output = ["dir_filter.txt"]
            shell = "cat qc/a.txt > dir_filter.txt"

            [[rules]]
            name = "glob_opt"
            optional = "any"
            input = ["reads/*.fq"]
            output = ["glob.txt"]
            shell = "cat reads/S1.fq > glob.txt"

            [[rules]]
            name = "config_opt"
            optional = true
            input = ["{config.out_dir}/cfg.txt"]
            output = ["cfg_used.txt"]
            shell = "cp {config.out_dir}/cfg.txt cfg_used.txt"
            "#,
        );
        assert!(
            optional_skip_statuses_with_planned_producers(&config, dir.path()).is_empty(),
            "directory, glob and config-expanded inputs match planned outputs"
        );
    }

    #[test]
    fn when_false_producer_does_not_satisfy_optional_input() {
        let dir = tempfile::tempdir().unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "when-false-producer"
            version = "1.0.0"

            [config]
            mode = "off"

            [[rules]]
            name = "a"
            when = "config.mode == \"on\""
            output = ["out/a.txt"]
            shell = "mkdir -p out && echo hi > out/a.txt"

            [[rules]]
            name = "b"
            optional = "any"
            input = ["out/a.txt"]
            output = ["out/b.txt"]
            shell = "cp out/a.txt out/b.txt"
            "#,
        );
        assert_eq!(
            optional_skip_statuses_with_planned_producers(&config, dir.path()),
            vec![OptionalSkipStatus {
                rule: "b".to_string(),
                missing: vec!["out/a.txt".to_string()],
            }],
            "a when-false producer provides no outputs"
        );
    }

    #[test]
    fn all_mode_still_skips_when_one_planned_input_is_unproduced() {
        let dir = tempfile::tempdir().unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "all-mode-partial"
            version = "1.0.0"

            [[rules]]
            name = "a"
            output = ["out/a.txt"]
            shell = "mkdir -p out && echo hi > out/a.txt"

            [[rules]]
            name = "b"
            optional = true
            input = ["out/a.txt", "out/missing.txt"]
            output = ["out/b.txt"]
            shell = "cp out/a.txt out/b.txt"
            "#,
        );
        assert_eq!(
            optional_skip_statuses_with_planned_producers(&config, dir.path()),
            vec![OptionalSkipStatus {
                rule: "b".to_string(),
                missing: vec!["out/missing.txt".to_string()],
            }],
            "optional = true requires every input to exist or be planned"
        );
    }

    #[test]
    fn blocked_non_optional_chain_does_not_satisfy_downstream_optional() {
        for intermediate in ["soft", "mid"] {
            let required = if intermediate == "mid" {
                "required = true"
            } else {
                "required = false"
            };
            let dir = tempfile::tempdir().unwrap();
            let config = expanded(&format!(
                r#"
                [workflow]
                name = "blocked-chain"
                version = "1.0.0"

                [[rules]]
                name = "opt"
                optional = "any"
                input = ["data/absent.txt"]
                output = ["out/opt.txt"]
                shell = "true"

                [[rules]]
                name = "{intermediate}"
                {required}
                input = ["out/opt.txt"]
                output = ["out/{intermediate}.txt"]
                shell = "true"

                [[rules]]
                name = "tail_opt"
                optional = "any"
                input = ["out/{intermediate}.txt"]
                output = ["out/tail.txt"]
                shell = "true"
                "#
            ));
            assert_eq!(
                optional_skip_statuses_with_planned_producers(&config, dir.path()),
                vec![
                    OptionalSkipStatus {
                        rule: "opt".to_string(),
                        missing: vec!["data/absent.txt".to_string()],
                    },
                    OptionalSkipStatus {
                        rule: "tail_opt".to_string(),
                        missing: vec![format!("out/{intermediate}.txt")],
                    },
                ],
                "intermediate {intermediate}: a blocked rule provides no outputs"
            );
        }
    }

    #[test]
    fn literal_metachar_output_does_not_credit_different_optional_input() {
        let dir = tempfile::tempdir().unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "literal-metachar"
            version = "1.0.0"

            [[rules]]
            name = "prep"
            output = ["data[1].txt"]
            shell = "printf x > 'data[1].txt'"

            [[rules]]
            name = "opt"
            optional = true
            input = ["data1.txt"]
            output = ["out/opt.txt"]
            shell = "cp data1.txt out/opt.txt"
            "#,
        );
        assert_eq!(
            optional_skip_statuses_with_planned_producers(&config, dir.path()),
            vec![OptionalSkipStatus {
                rule: "opt".to_string(),
                missing: vec!["data1.txt".to_string()],
            }],
            "ordinary output with glob metacharacters is literal"
        );
    }

    #[test]
    fn preserved_literal_metachar_output_is_recorded_as_literal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("data[1].txt"), "x").unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "preserved-literal"
            version = "1.0.0"

            [[rules]]
            name = "a"
            output = ["data[1].txt"]
            shell = "true"

            [[rules]]
            name = "b_glob"
            optional = true
            input = ["data[1].txt"]
            output = ["out/b_glob.txt"]
            shell = "true"

            [[rules]]
            name = "b_escape"
            optional = true
            input = ["data[[]1].txt"]
            output = ["out/b_escape.txt"]
            shell = "true"
            "#,
        );
        let mut scan = OptionalSkipScanner::new(&config, dir.path());
        scan.record_existing_rule("a");
        // Remove the on-disk file so only the recorded planned path can
        // satisfy either consumer.
        std::fs::remove_file(dir.path().join("data[1].txt")).unwrap();
        let b_glob = config.get_rule("b_glob").expect("rule b_glob");
        assert_eq!(
            scan.missing_for(b_glob),
            Some(vec!["data[1].txt".to_string()]),
            "unescaped glob input must not match the literal output name"
        );
        let b_escape = config.get_rule("b_escape").expect("rule b_escape");
        assert_eq!(
            scan.missing_for(b_escape),
            None,
            "preserved literal output must be recorded literally for an escaped glob input"
        );
    }

    #[test]
    fn invalid_dir_filter_does_not_match_planned_outputs() {
        let dir = tempfile::tempdir().unwrap();
        for (filter, skipped) in [("[abc", true), ("a**b", true), ("*.bam", false)] {
            let config = expanded(&format!(
                r#"
                [workflow]
                name = "invalid-filter"
                version = "1.0.0"

                [[rules]]
                name = "prep"
                output = ["qc/a.bam"]
                shell = "true"

                [[rules]]
                name = "opt"
                optional = true
                input = {{ path = "qc", pattern = "{filter}" }}
                output = ["out/opt.txt"]
                shell = "true"
                "#
            ));
            let statuses = optional_skip_statuses_with_planned_producers(&config, dir.path());
            if skipped {
                assert_eq!(
                    statuses,
                    vec![OptionalSkipStatus {
                        rule: "opt".to_string(),
                        missing: vec!["qc".to_string()],
                    }],
                    "filter {filter}"
                );
            } else {
                assert!(statuses.is_empty(), "filter {filter}");
            }
        }
    }

    #[test]
    fn readiness_treats_invalid_dir_filter_as_missing() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("qc")).unwrap();
        std::fs::write(dir.path().join("qc/a.bam"), "x").unwrap();
        for (filter, missing) in [("[abc", true), ("a**b", true), ("*.bam", false)] {
            let config = expanded(&format!(
                r#"
                [workflow]
                name = "invalid-filter-readiness"
                version = "1.0.0"

                [[rules]]
                name = "consume"
                input = {{ path = "qc", pattern = "{filter}" }}
                output = ["out.txt"]
                shell = "true"
                "#
            ));
            let report = compute_readiness(&config, dir.path());
            assert_eq!(
                report.missing_global,
                if missing {
                    vec!["qc".to_string()]
                } else {
                    Vec::new()
                },
                "filter {filter}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn preserved_protected_glob_excludes_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("out")).unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        std::fs::write(dir.path().join("out/marker.txt"), "marker").unwrap();
        std::os::unix::fs::symlink("../missing", dir.path().join("ref/broken.secret")).unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "preserved-dangling"
            version = "1.0.0"

            [[rules]]
            name = "prep"
            output = ["out/marker.txt"]
            protected_output = ["ref/*.secret"]
            shell = "true"

            [[rules]]
            name = "opt"
            optional = true
            input = ["ref/broken.secret"]
            output = ["out/opt.txt"]
            shell = "true"
            "#,
        );
        let mut ck = crate::executor::checkpoint::CheckpointState::new();
        ck.completed_rules.insert("prep".to_string());
        assert!(!crate::executor::checkpoint::glob_matches_under(
            dir.path(),
            "ref/*.secret"
        ));
        assert_eq!(
            optional_skip_statuses_with_planned_producers_and_state(&config, dir.path(), Some(&ck)),
            vec![OptionalSkipStatus {
                rule: "opt".to_string(),
                missing: vec!["ref/broken.secret".to_string()],
            }],
            "a preserved protected-output glob must not credit a dangling symlink"
        );
    }

    #[cfg(unix)]
    #[test]
    fn preserved_protected_glob_and_optional_loop_input_agree() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("out")).unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        std::fs::write(dir.path().join("out/marker.txt"), "marker").unwrap();
        std::fs::write(dir.path().join("ref/a.secret"), "secret").unwrap();
        std::os::unix::fs::symlink("..", dir.path().join("ref/loop")).unwrap();
        let config = expanded(
            r#"
            [workflow]
            name = "preserved-loop"
            version = "1.0.0"

            [[rules]]
            name = "prep"
            output = ["out/marker.txt"]
            protected_output = ["**/*.secret"]
            shell = "true"

            [[rules]]
            name = "opt"
            optional = true
            input = ["ref/loop/**/*.secret"]
            output = ["out/opt.txt"]
            shell = "true"
            "#,
        );
        let mut ck = crate::executor::checkpoint::CheckpointState::new();
        ck.completed_rules.insert("prep".to_string());
        assert!(
            !crate::executor::checkpoint::glob_matches_under(dir.path(), "ref/loop/**/*.secret"),
            "a recursive pattern rooted through a loop alias must be excluded"
        );
        assert_eq!(
            optional_skip_statuses_with_planned_producers_and_state(&config, dir.path(), Some(&ck)),
            vec![OptionalSkipStatus {
                rule: "opt".to_string(),
                missing: vec!["ref/loop/**/*.secret".to_string()],
            }],
            "preserved output expansion and the disk resolver must both exclude the loop alias"
        );
    }

    #[test]
    fn readiness_and_planned_producers_normalize_directory_spellings() {
        for (dir_path, filter, output) in [
            (".", "data/**/*.txt", "data/a.txt"),
            ("./", "ref/**/*.txt", "ref/a.txt"),
            ("./ref", "**/*.txt", "ref/a.txt"),
            ("ref/.", "**/*.txt", "ref/a.txt"),
            ("ref//", "**/*.txt", "ref/a.txt"),
            ("ref", "**/*.txt", "./ref/a.txt"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let config = expanded(&format!(
                r#"
                [workflow]
                name = "normalized-dir"
                version = "1.0.0"

                [[rules]]
                name = "prep"
                output = ["{output}"]
                shell = "true"

                [[rules]]
                name = "opt"
                optional = true
                input = {{ path = "{dir_path}", pattern = "{filter}" }}
                output = ["out/opt.txt"]
                shell = "true"
                "#
            ));
            assert!(
                optional_skip_statuses_with_planned_producers(&config, dir.path()).is_empty(),
                "dir={dir_path} filter={filter} output={output}: planned producer must satisfy opt"
            );
            let report = compute_readiness(&config, dir.path());
            assert!(
                report.missing_global.is_empty(),
                "dir={dir_path} filter={filter} output={output}: readiness must credit producer: {report:#?}"
            );
        }
    }
}
