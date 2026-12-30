//! Facade for the workflow-config domain (issue #206).
//! Physical layout split only: public paths are unchanged.

mod expand;
mod known_keys;
mod metadata;
mod model;
mod overrides;
mod parse;
mod references;
mod samples;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod transform_semantics_tests;

pub(crate) use expand::SplitNResolution;
pub(crate) use known_keys::TOP_LEVEL_KEYS;
pub use known_keys::{MAX_AI_MAX_RETRIES, MAX_AI_TEMPERATURE, MIN_AI_TEMPERATURE, edit_distance};
pub use metadata::{
    DEFAULT_ID_COLUMN, MetadataColumn, MetadataColumnType, MetadataCoverage, MetadataFinding,
    MetadataReport, MetadataRow, MetadataSchema, MetadataSeverity, MetadataTable, compute_digest,
    digest_for, evaluate as evaluate_metadata_contract,
};
pub use model::*;
pub(crate) use model::{
    expand_command_text_fields, expand_rule_patterns, expand_rule_shell, value_instance_suffix,
};
pub use overrides::{
    apply_config_overrides, canonicalize_override_key, parse_config_override_pairs,
    validate_config_value,
};
pub use parse::{
    ENGINE_PAIRED_CONFIG_KEYS, FileLoadOptions, PAIRED_PAIRS_COUNT_KEY, PAIRED_PAIRS_LIST_KEY,
    resolve_rule_templates,
};

use crate::error::{OxoFlowError, Result};
use crate::rule::{EnvironmentSpec, Rule};
use std::collections::HashMap;

/// The environment a rule executes in, under the documented precedence:
/// `env_groups[rule.env_group]` → the rule's inline spec → `[defaults]
/// environment`.
///
/// THE single definition of environment selection (issue #1210):
/// [`WorkflowConfig::resolve_environment`] returns it for readers
/// (`env list` / `env check`, lint W008, the software-versions report) and
/// [`WorkflowConfig::apply_defaults`] folds the same value onto every rule
/// before `run`, `dry-run`, cluster submission, and the web DAG status
/// resolve it again — so the listing and the executed backend cannot
/// disagree. A `rule.env_group` naming an undefined group falls through to
/// the inline/default spec (validate reports E010 separately).
fn effective_rule_environment(
    env_groups: &HashMap<String, EnvironmentSpec>,
    default_environment: Option<&EnvironmentSpec>,
    rule: &Rule,
    config: &HashMap<String, toml::Value>,
) -> Option<EnvironmentSpec> {
    let selected = if let Some(group_name) = rule.env_group.as_deref()
        && let Some(env) = env_groups.get(group_name)
    {
        Some(env.clone())
    } else if !rule.environment.is_empty() {
        Some(rule.environment.clone())
    } else {
        default_environment.cloned()
    };
    // Issue #1718: every environment source may carry `{config.<key>}`
    // placeholders. The raw templates stay on `env_groups` / `[defaults]
    // environment` (and on inline `rule.environment` until `apply_defaults`
    // materializes the expanded spec onto the rule once); every override and
    // profile merge happens BEFORE `apply_defaults`, so the effective spec
    // returned here — and the one a run executes — always reflects the final
    // `[config]` table.
    selected.map(|env| env.expand_config_placeholders(config))
}

/// Environment variable that overrides the execution-time placeholder gate.
pub const STRICT_PLACEHOLDERS_ENV: &str = "OXO_FLOW_STRICT_PLACEHOLDERS";

/// One concrete instance output path plus the template rule that declares
/// it (issue #1625 review). Pending-output detection and W047 producer
/// attribution use these concrete paths — never unexpanded templates whose
/// wildcard placeholders would match non-instantiated names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConcreteOutput {
    pub(crate) rule: String,
    pub(crate) path: String,
}

/// Which fan-out branch `expand_wildcards` takes for a rule (issue #1078
/// F1). Shared with lint W041 so the binding model cannot drift from the
/// engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RuleFanoutBranch {
    Pair,
    Group,
    Values,
    None,
}

/// Whether the execution-time placeholder gate is enabled (issue #1078 F2).
///
/// A rendered rule command that still carries an engine placeholder has no
/// value bound to it: the shell receives the literal brace token and the
/// tool either fails on a file named `{meta.bam_genomic}` or — worse —
/// writes one. The gate is enabled by default for every run.
///
/// Resolution order (first match wins):
///
/// 1. `OXO_FLOW_STRICT_PLACEHOLDERS` — the operator escape hatch:
///    `0`/`false`/`no`/`off` restores the historical warn-and-execute
///    behavior, `1`/`true`/`yes`/`on` forces the gate on.
/// 2. `[engine] strict_placeholders` — the workflow-level opt-out.
/// 3. Default: enabled.
///
/// An unparseable env value warns and falls through to the workflow/default
/// value: a typo must never silently disable a correctness gate.
#[must_use]
pub fn resolve_placeholder_gate(workflow_value: Option<bool>) -> bool {
    match std::env::var(STRICT_PLACEHOLDERS_ENV) {
        Ok(raw) => match parse_env_switch(&raw) {
            Some(enabled) => enabled,
            None => {
                tracing::warn!(
                    value = %raw,
                    env = STRICT_PLACEHOLDERS_ENV,
                    "value is not a boolean — using the workflow/default placeholder gate"
                );
                workflow_value.unwrap_or(true)
            }
        },
        Err(_) => workflow_value.unwrap_or(true),
    }
}

/// Parse the boolean spellings accepted by [`STRICT_PLACEHOLDERS_ENV`].
fn parse_env_switch(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" => None,
        "0" | "false" | "no" | "off" => Some(false),
        "1" | "true" | "yes" | "on" => Some(true),
        _ => None,
    }
}

/// Names a `[[values]]` table may not use: the built-in wildcard vocabulary
/// plus the executor placeholders a table would otherwise replace in every
/// rule's shell. ONE list feeds both `validate_values_tables` and the E024
/// missing-table hint (issue #1477), so the hint can never advise declaring
/// a name the validator rejects.
pub(crate) const RESERVED_VALUE_NAMES: &[&str] = &[
    "sample",
    "group",
    "pair_id",
    "experiment",
    "control",
    "tumor",
    "normal",
    "experiment_type",
    "tumor_type",
    // Executor placeholders — a value table named `input` (etc.)
    // would replace the placeholder in every rule's shell.
    "input",
    "output",
    "log",
    "threads",
    "memory",
];

impl WorkflowConfig {
    /// The directory `when` conditions with `file_exists(...)` and
    /// `input_groups` patterns resolve against — the workflow file's parent
    /// (issue #241). `None` when the config was not loaded from a file
    /// (tests, in-memory construction): callers fall back to process cwd.
    pub fn base_dir(&self) -> Option<&std::path::Path> {
        self.base_dir.as_deref()
    }

    /// Anchor relative-path resolution (`when` file checks, `input_groups`,
    /// W020 existence checks) to `base_dir`. In-memory callers such as the
    /// web validator receive the workflow content and its base directory
    /// separately, so they install it after [`WorkflowConfig::parse`]
    /// (issue #1671).
    pub fn set_base_dir(&mut self, base_dir: Option<&std::path::Path>) {
        self.base_dir = base_dir.map(std::path::Path::to_path_buf);
    }

    /// The `config.{key}` → stringified-value map template analysis
    /// resolves `{config.*}` against — the same map `run` feeds
    /// `WorkflowDag::from_rules_with_config`, so validate/lint edge
    /// inference sees exactly the edges execution would build.
    pub fn config_placeholder_values(&self) -> std::collections::HashMap<String, String> {
        crate::config_impact::config_placeholder_map(&self.config)
    }

    /// Declared `[config]` keys — the set a CLI/API override key
    /// canonicalizes onto (issue #794) and the set the undefined-config
    /// (E005) gate treats as already defined.
    #[must_use]
    pub fn declared_config_keys(&self) -> std::collections::HashSet<String> {
        self.config.keys().cloned().collect()
    }

    /// Names of `[config]` keys declared `sensitive = true` (issue #99).
    /// The single source for every snapshot builder and masking pass
    /// (issue #1399 reuse: the workflow lock must digest exactly the values
    /// the checkpoint snapshot digests).
    #[must_use]
    pub fn sensitive_config_keys(&self) -> std::collections::HashSet<String> {
        self.config_meta
            .iter()
            .filter(|(_, def)| def.sensitive)
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// Apply parsed `KEY=VALUE` config overrides onto this config, mirroring
    /// the CLI's `apply_cli_overrides` injection (issue #62): a declared key
    /// spelled with hyphens canonicalizes onto its declared spelling
    /// (issue #794); every key is inserted as a string value so
    /// `{config.<key>}` resolves. Undeclared keys are inserted literally, the
    /// same as the CLI. Shared by the CLI override phase and the web
    /// run-admission undefined-config gate (issue #1289) so both surfaces see
    /// the identical post-override config.
    pub fn apply_config_overrides(
        &mut self,
        overrides: &std::collections::HashMap<String, String>,
    ) {
        let declared = self.declared_config_keys();
        for (k, v) in overrides {
            let key = if declared.contains(k) {
                k.clone()
            } else {
                canonicalize_override_key(k, &declared).unwrap_or_else(|| k.clone())
            };
            self.config.insert(key, toml::Value::String(v.clone()));
        }
    }
    /// Validate the workflow configuration for internal consistency.
    #[must_use = "validation returns a Result that must be checked"]
    pub fn validate(&self) -> Result<()> {
        // `min_version` gate (issue #469): the workflow declares the minimum
        // engine version it needs — an older engine must refuse to load it
        // rather than mis-run newer syntax/semantics. Compares
        // major.minor.patch, tolerating two-component declarations.
        if let Some(min) = &self.workflow.min_version {
            let engine = env!("CARGO_PKG_VERSION");
            if version_less_than(engine, min) {
                return Err(OxoFlowError::Config {
                    message: format!(
                        "workflow requires oxo-flow >= {min}, but this engine is {engine} — \
                         upgrade the engine to run this workflow"
                    ),
                });
            }
        }

        // `[resource_budget]` must be executable (issue #1080 R2): an
        // unreadable or zero cap would fail every local run, so reject it
        // at load time for validate/run/dry-run/lock/cluster/web alike. CLI
        // caps are validated by the same resolver on the run path. The
        // optional `max_cost` spend cap is validated here too (issue #1771):
        // a malformed budget must be rejected by `validate`/`lock` and the
        // cluster path with the same message as `run`, not only by a CLI
        // preflight wrapper on the local run path.
        if let Some(budget) = &self.resource_budget {
            budget.effective_caps(None, None)?;
            if let Some(max_cost) = budget.max_cost.as_ref() {
                crate::cost_budget::validate_cost_budget(max_cost)?;
            }
        }

        // Check for duplicate rule names
        let mut seen = std::collections::HashSet::new();
        for rule in &self.rules {
            if !seen.insert(&rule.name) {
                return Err(OxoFlowError::DuplicateRule {
                    name: rule.name.clone(),
                });
            }
        }

        // Per-rule field validation (#523): the type-state `Rule::validate`
        // was only reachable through `WorkflowState`, which no CLI path
        // uses — so rule names, memory formats and thread counts reached
        // shell/docker/scheduler rendering unchecked. `WorkflowConfig::
        // validate` IS on the run path, so fan out to the field-format
        // subset here (the design-level checks keep their
        // expansion-stage enforcement, which names the context better).
        for rule in &self.rules {
            rule.validate_field_formats()?;
        }

        // Scheduler directive fields (issue #1794): `[cluster]` profile
        // `partition`/`account`/`extra_args` and each rule's
        // `resources.partition` are interpolated into `#SBATCH`/`#PBS`/`#$`/
        // `#BSUB` lines. Reject control characters (newline injection),
        // option-shaped values, whitespace/commas in token fields, and
        // `extra_args` entries that are not `-`-prefixed at load time —
        // the same shared validators the renderers and CLI flags use.
        if let Some(cluster) = &self.cluster {
            crate::cluster::validate_cluster_directives(
                cluster.partition.as_deref(),
                cluster.account.as_deref(),
                &cluster.extra_args,
            )
            .map_err(|message| OxoFlowError::Config { message })?;
        }
        for rule in &self.rules {
            if let Some(partition) = rule.resources.partition.as_deref() {
                crate::placement::validate_partition_name(
                    partition,
                    &format!("rule '{}'", rule.name),
                )
                .map_err(|message| OxoFlowError::Config { message })?;
            }
        }

        // [workflow.interpreter_map] values are interpreter decisions too
        // (issue #1013/#1646): reject an unsafe path at parse/validate just
        // like an explicit rule `interpreter`, so a skipped rule or a rule
        // that never reaches command preparation cannot hide it until a
        // later run. Validate in sorted key order so the first reported
        // extension is deterministic.
        let mut extensions: Vec<&String> = self.workflow.interpreter_map.keys().collect();
        extensions.sort();
        for extension in extensions {
            let interpreter = &self.workflow.interpreter_map[extension];
            crate::executor::security::validate_interpreter_path(interpreter).map_err(|e| {
                let (message, suggestion) = match &e {
                    OxoFlowError::Validation {
                        message,
                        suggestion,
                        ..
                    } => (message.clone(), suggestion.clone()),
                    _ => (e.to_string(), None),
                };
                OxoFlowError::Validation {
                    message: format!(
                        "workflow.interpreter_map for extension '{}': {message}",
                        extension
                    ),
                    rule: None,
                    suggestion,
                }
            })?;
        }

        // `protected_output` patterns must parse as globs (H-4): a
        // protection typo (`***`, mid-component `**`, invalid `[a-b]`) must
        // fail at load time, never silently degrade to "unprotected" on a
        // destroy path. `{wildcard}` chunks convert to `*` first — the same
        // conversion every matcher applies.
        for rule in &self.rules {
            for pattern in &rule.protected_output {
                if let Err(reason) = crate::protected::validate_protected_pattern(pattern) {
                    return Err(OxoFlowError::Config {
                        message: format!("rule '{}': {reason}", rule.name),
                    });
                }
            }
        }

        // A literal empty declared directory path is malformed: it must not
        // collapse into the workdir root and match every producer (issue
        // #1668 tenth review). Config-expanded empty placeholders are treated
        // as contributing no input at the DAG/plan layers instead.
        for rule in &self.rules {
            if let crate::rule::FilePatterns::Dir { path, .. } = &rule.input
                && path.is_empty()
            {
                return Err(OxoFlowError::Config {
                    message: format!("rule '{}': directory input path cannot be empty", rule.name),
                });
            }
        }

        // Ensure each rule has either shell, script, or transform
        for rule in &self.rules {
            if rule.shell.is_none()
                && rule.script.is_none()
                && rule.transform.is_none()
                && !rule.output.is_empty()
            {
                return Err(OxoFlowError::Config {
                    message: format!(
                        "rule '{}' has outputs but no shell command, script, or transform",
                        rule.name
                    ),
                });
            }
        }

        // Include interface contracts (issue #112): contract errors fail
        // fast with the wiring gap named; encapsulation gaps warn.
        let (contract_errors, contract_warnings) = self.check_include_contracts();
        if let Some(first) = contract_errors.first() {
            return Err(OxoFlowError::Config {
                message: first.clone(),
            });
        }
        for warning in &contract_warnings {
            tracing::warn!("{warning}");
        }

        // Validate [[references]] entries: builder template names must be
        // known, template builds must declare an output, names must be unique.
        crate::references::validate_reference_defs(&self.references)?;

        // Validate wildcard constraints
        for (name, pattern) in &self.wildcard_constraints {
            if let Err(e) = regex::Regex::new(pattern) {
                return Err(OxoFlowError::Config {
                    message: format!("invalid regex for wildcard constraint '{}': {}", name, e),
                });
            }
        }

        // [[values]] tables (issue #760): previously enforced only inside
        // `expand_wildcards` (execution time), so a reserved-name collision
        // passed parse/validate — the web accepted the run, spawned the
        // CLI, and failed ~13 ms later with the row already persisted.
        // One shared function, called from both validate() and expansion.
        self.validate_values_tables()?;

        self.validate_sample_group_metadata()?;

        // [workflow.metadata_schema] declaration (issue #1368): a contract
        // that cannot be honored (empty id column, duplicate column names,
        // uncompilable regex, empty enum) fails at load. DATA findings
        // (META-001 … META-012) are produced by
        // `metadata::evaluate` on the loaded table.
        if let Some(schema) = &self.workflow.metadata_schema {
            schema.validate()?;
        }

        // [engine] protected-tree paths must stay inside the run workdir
        // (issue #1764): an absolute or `..` entry would snapshot host
        // paths into the checkpoint and leak them back through the drift
        // preview, so it fails at load (validate/run/dry-run/lock/web
        // admission alike) naming the offending entry.
        if let Some(engine) = &self.engine {
            engine.validate_protected_data_trees()?;
        }

        // [engine] disk-pressure thresholds (issue #843): fail at plan time
        // on a typo'd size or an inverted threshold pair instead of
        // discovering it mid-run when the monitor first fires.
        if let Some(engine) = &self.engine {
            let parse_err = |key: &str, value: &str| OxoFlowError::Config {
                message: format!(
                    "[engine] {key} = '{value}' is not a valid size — use T/G/M/K suffixes \
                     (e.g. \"5G\", \"512M\"); a bare number means MiB"
                ),
            };
            let min = engine
                .min_free_disk
                .as_deref()
                .map(|v| {
                    crate::scheduler::parse_memory_mb(v)
                        .ok_or_else(|| parse_err("min_free_disk", v))
                })
                .transpose()?;
            let reclaim = engine
                .reclaim_free_disk
                .as_deref()
                .map(|v| {
                    crate::scheduler::parse_memory_mb(v)
                        .ok_or_else(|| parse_err("reclaim_free_disk", v))
                })
                .transpose()?;
            if let (Some(min), Some(reclaim)) = (min, reclaim)
                && reclaim < min
            {
                return Err(OxoFlowError::Config {
                    message: format!(
                        "[engine] reclaim_free_disk ({reclaim}M) must be >= min_free_disk ({min}M) — \
                         reclamation activates before the warn floor is crossed, not after"
                    ),
                });
            }
            if min.is_none() && reclaim.is_some() {
                return Err(OxoFlowError::Config {
                    message: "[engine] reclaim_free_disk requires min_free_disk to be set — \
                              the reclaim ladder aborts against the min_free_disk floor"
                        .to_string(),
                });
            }
        }

        Ok(())
    }

    /// Emit the local-execution resource-fit warnings: a rule declaring more
    /// threads/RAM than this host offers will oversubscribe or may OOM.
    ///
    /// Deliberately separate from [`Self::validate`]: validation runs while
    /// parsing, before a caller knows whether the workflow executes here or
    /// is submitted to a cluster. On a cluster the scheduler node provides
    /// the capacity — comparing against the submit host was pure noise
    /// (journey-power P7). Local `run` and `dry-run` call this explicitly;
    /// static commands (`graph`, `env`, `validate`, cluster submission) do
    /// not.
    pub fn warn_host_resource_fit(&self) {
        let system_threads = num_cpus::get() as u32;
        let system_memory_mb = {
            use sysinfo::System;
            // Only memory is needed here; `System::new_all()` would walk all
            // of /proc (every process, disk, and network interface) just to
            // read total RAM, adding ~50ms to every parse/validate/run call.
            // `System::new()` is fallible since sysinfo 0.40 — 0 means
            // unknown (init failed), and the check is skipped in that case
            // rather than warning on every rule.
            System::new()
                .map(|mut sys| {
                    sys.refresh_memory();
                    sys.total_memory() / 1024 / 1024
                })
                .unwrap_or(0)
        };
        for rule in &self.rules {
            for warning in crate::scheduler::validate_resources_against_system(
                rule,
                system_threads,
                system_memory_mb,
            ) {
                tracing::warn!("{}", warning);
            }
        }
    }

    /// Validate `[[values]]` tables: non-empty names/values, unique names,
    /// and no collisions with built-in wildcards (a rule referencing
    /// `{sample}` must not be ambiguous between group and value fan-out).
    /// Called from BOTH [`Self::validate`] (plan time — CLI and web reject
    /// at load with a 400) and `expand_wildcards` (execution time); the
    /// error text is shared so both paths are indistinguishable (issue
    /// #760).
    #[must_use = "validation returns a Result that must be checked"]
    pub fn validate_values_tables(&self) -> Result<()> {
        let mut seen_value_names: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for table in &self.values {
            if table.name.is_empty() {
                return Err(OxoFlowError::Validation {
                    message: "[[values]] table must have a non-empty name".to_string(),
                    rule: None,
                    suggestion: None,
                });
            }
            let effective_len = match &table.values_from {
                Some(from) => self.resolve_config_list(from).map(|v| v.len()).unwrap_or(0),
                None => table.values.len(),
            };
            if effective_len == 0 {
                let hint = if table.values_from.is_some() {
                    format!(
                        "values_from '{}' resolved to no values — check the config key exists and is non-empty",
                        table.values_from.as_deref().unwrap_or("")
                    )
                } else {
                    "add at least one value, or remove the table".to_string()
                };
                return Err(OxoFlowError::Validation {
                    message: format!("[[values]] table '{}' has no values: {hint}", table.name),
                    rule: None,
                    suggestion: Some(hint),
                });
            }
            if RESERVED_VALUE_NAMES.contains(&table.name.as_str()) {
                return Err(OxoFlowError::Validation {
                    message: format!(
                        "[[values]] name '{}' collides with a built-in wildcard",
                        table.name
                    ),
                    rule: None,
                    suggestion: Some(
                        "rename the table (e.g. use a tool-specific parameter name)".to_string(),
                    ),
                });
            }
            if !seen_value_names.insert(table.name.clone()) {
                return Err(OxoFlowError::Validation {
                    message: format!("duplicate [[values]] table '{}'", table.name),
                    rule: None,
                    suggestion: Some("merge the tables or rename one of them".to_string()),
                });
            }
        }
        Ok(())
    }

    /// The full pair-fanout wildcard vocabulary (#530): the fixed aliases
    /// expand.rs fans out on plus every pair metadata key. THE shared
    /// source — `expand_wildcards` (trigger check) and the E003/W024
    /// detectors all derive from this, so the exemption lists cannot drift
    /// from the engine's binding behavior.
    pub fn pair_fanout_wildcards(&self) -> Vec<String> {
        let mut wildcards: Vec<String> = [
            "experiment",
            "control",
            "tumor",
            "normal",
            "pair_id",
            "experiment_type",
            "tumor_type",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        for pair in &self.pairs {
            for key in pair.metadata.keys() {
                wildcards.push(key.clone());
            }
        }
        wildcards
    }

    /// The full group-fanout wildcard vocabulary (#530): the fixed
    /// `group`/`sample` names plus every sample-group metadata key.
    pub fn group_fanout_wildcards(&self) -> Vec<String> {
        let mut wildcards: Vec<String> =
            ["group", "sample"].iter().map(|s| s.to_string()).collect();
        for group in &self.sample_groups {
            for key in group.metadata.keys() {
                wildcards.push(key.clone());
            }
        }
        wildcards
    }

    /// Every wildcard name this workflow DECLARES a fan-out source for,
    /// whether or not the source discovered files at plan time (issue
    /// #1078 H4). `sample_pattern` / `pairs_pattern` count as declarations:
    /// linting in CI or an editor without the data mounted must not report
    /// a missing source the workflow explicitly names. Shared by lint W024
    /// and W041 so their source models cannot drift.
    #[must_use]
    pub fn declared_fanout_wildcards(&self) -> std::collections::HashSet<String> {
        let mut declared = std::collections::HashSet::new();
        let declares_sample_pattern = self.workflow.sample_pattern.is_some();
        let declares_pairs_pattern = self.workflow.pairs_pattern.is_some();
        if declares_sample_pattern
            || declares_pairs_pattern
            || !self.sample_groups.is_empty()
            || !self.pairs.is_empty()
        {
            declared.insert("sample".to_string());
        }
        if !self.sample_groups.is_empty() {
            declared.insert("group".to_string());
            for group in &self.sample_groups {
                for key in group.metadata.keys() {
                    declared.insert(key.clone());
                }
            }
        }
        if !self.pairs.is_empty() || declares_pairs_pattern {
            for wildcard in self.pair_fanout_wildcards() {
                declared.insert(wildcard);
            }
        }
        for table in &self.values {
            declared.insert(table.name.clone());
        }
        // Scatter variables are per-rule bindings: `wildcard.<scatter_var>`
        // resolves against each scattered instance's binding at plan and
        // execution time (issue #1669 review). Including them in the
        // declared vocabulary keeps W027 and the placeholder checks from
        // treating a valid scatter predicate as an unbound key.
        for rule in &self.rules {
            if let Some(scatter) = &rule.scatter {
                let variable = scatter.variable.trim();
                if !variable.is_empty() {
                    declared.insert(variable.to_string());
                }
            }
        }
        declared
    }

    /// The fan-out branch `expand_wildcards` takes for this rule, shared
    /// with lint W041 so the binding model cannot drift (issue #1078 F1).
    ///
    /// `has_pairs` / `has_groups` are the combos the engine actually has
    /// (expand passes the post-`when`-filter sets); lint passes the
    /// **declared** sources so a workflow linted without its data mounted
    /// is not reported as broken (H4). `meta_keyed` states that a
    /// `{meta.*}`-implied domain would produce distinct output paths (H5).
    pub(crate) fn rule_fanout_branch(
        &self,
        rule: &Rule,
        has_pairs: bool,
        has_groups: bool,
        meta_keyed: bool,
    ) -> RuleFanoutBranch {
        let trigger = rule.fanout_trigger_texts();
        let pair_wildcards = self.pair_fanout_wildcards();
        let group_wildcards = self.group_fanout_wildcards();
        let mentions = |wildcards: &[String]| {
            trigger.iter().any(|text| {
                wildcards.iter().any(|w| {
                    text.contains(&format!("{{{w}}}")) || text.contains(&format!("wildcard.{w}"))
                })
            })
        };
        let mentions_pair = has_pairs && mentions(&pair_wildcards);
        let mentions_group = has_groups && mentions(&group_wildcards);
        let mentions_meta = rule.output.iter().any(|text| text.contains("{meta."));
        // A scatter rule binds `{meta.*}` in its own scatter pass, one
        // instance per scatter value. Implying a group/pair domain here
        // would first clone the rule per combo and then scatter every
        // clone, duplicating outputs (issue #1078 R9).
        let meta_domain = rule.scatter.is_none()
            && !rule.singleton
            && mentions_meta
            && meta_keyed
            && !self.metadata.is_empty()
            && (has_pairs || has_groups);
        let use_pair = mentions_pair || (meta_domain && !has_groups);
        let use_group = !use_pair && (mentions_group || meta_domain);
        if use_pair {
            RuleFanoutBranch::Pair
        } else if use_group {
            RuleFanoutBranch::Group
        } else if !self.active_value_tables_for_rule(rule).is_empty() {
            RuleFanoutBranch::Values
        } else {
            RuleFanoutBranch::None
        }
    }

    /// Whether the `{meta.*}` tokens in this rule's outputs uniquely key
    /// the instance combos (issue #1078 H5). Fanning out a rule whose
    /// output path repeats a constant metadata value
    /// (`batch_{meta.batch}.tsv`) would make N instances write one file
    /// silently; the meta-implied domain is inferred only when the output
    /// tokens distinguish every combo.
    pub(crate) fn meta_outputs_keyed(
        &self,
        rule: &Rule,
        combos: &[crate::wildcard::WildcardValues],
    ) -> bool {
        let outputs: Vec<&str> = rule.output.iter().map(String::as_str).collect();
        // An active `[[values]]` dimension multiplies the instances; unless
        // its own key appears in the output, the meta-implied fan-out would
        // still bake duplicate paths (issue #1078 R8).
        for table in self.active_value_tables_for_rule(rule) {
            let keyed = outputs.iter().any(|out| {
                out.contains(&format!("{{{}}}", table.name))
                    || out.contains(&format!("{{values.{}}}", table.name))
            });
            if !keyed {
                return false;
            }
        }
        // An explicit unique instance key already distinguishes the paths.
        if outputs
            .iter()
            .any(|out| out.contains("{sample}") || out.contains("{pair_id}"))
        {
            return true;
        }
        let columns: Vec<String> = outputs
            .iter()
            .flat_map(|out| model::META_NS_RE.captures_iter(out))
            .map(|cap| cap[1].to_string())
            .collect();
        if columns.is_empty() || combos.is_empty() {
            return false;
        }
        let mut tuples: std::collections::HashSet<Vec<String>> = std::collections::HashSet::new();
        for combo in combos {
            let Some(row) = crate::wildcard::metadata_row_for(combo, &self.metadata) else {
                return false;
            };
            let tuple: Vec<String> = columns
                .iter()
                .map(|column| row.get(column).cloned().unwrap_or_default())
                .collect();
            if tuple.iter().any(String::is_empty) || !tuples.insert(tuple) {
                return false;
            }
        }
        true
    }

    /// Sample-domain tokens that stay unbound in this rule (issue #1078
    /// F1): `{sample}`, `{group}`, `{wildcard.sample}`,
    /// `{wildcard.group}`, and `{meta.*}`. Lint W041 reports each one.
    ///
    /// The binding model mirrors [`Self::rule_fanout_branch`]: a branch
    /// binds its own vocabulary, value tables merge into the pair/group
    /// branches, a scatter binds its variable, and a metadata row binds
    /// `{meta.*}` when the branch carries a sample-like combo (or a
    /// single-row table is an unambiguous constant read). `singleton`
    /// suppresses `{meta.*}` only — a `{sample}`/`{group}` survivor has no
    /// value in any one-instance rule and must stay visible (issue #1078
    /// M4).
    #[must_use]
    pub(crate) fn unbound_sample_domain_tokens(
        &self,
        rule: &Rule,
    ) -> std::collections::BTreeSet<String> {
        self.unbound_sample_domain_tokens_with(rule, true)
    }

    /// Plan-time variant of `unbound_sample_domain_tokens`
    /// (issue #1153 WF-02): a declared `sample_pattern` / `pairs_pattern`
    /// only bounds the domain when the filesystem scan actually found
    /// files. Lint (W041) must tolerate an unmounted data directory, but
    /// expansion is about to BUILD the plan, where a zero-match pattern
    /// leaves the placeholders literal — that is the empty-domain hole.
    pub fn unbound_sample_domain_tokens_at_plan(
        &self,
        rule: &Rule,
    ) -> std::collections::BTreeSet<String> {
        self.unbound_sample_domain_tokens_with(rule, false)
    }

    fn unbound_sample_domain_tokens_with(
        &self,
        rule: &Rule,
        declared_sources_bound: bool,
    ) -> std::collections::BTreeSet<String> {
        let mut unbound = std::collections::BTreeSet::new();
        // `input_groups` discovers its own domain at plan time.
        if !rule.input_groups.is_empty() {
            return unbound;
        }

        let (bound, meta_bound) = self.rule_fanout_bindings(rule, declared_sources_bound);

        for text in rule.lint_text_fields() {
            let scanned = crate::wildcard::strip_shell_comments(text);
            for stale in crate::executor::placeholder_gate::stale_placeholders(&scanned) {
                let token = stale.token.as_str();
                if token.starts_with("{meta.") {
                    if !meta_bound && !rule.singleton {
                        unbound.insert(stale.token);
                    }
                    continue;
                }
                let name = match token {
                    "{sample}" | "{wildcard.sample}" => "sample",
                    "{group}" | "{wildcard.group}" => "group",
                    // Pair domains ([[pairs]] / pairs_pattern) are the same
                    // empty-domain hole as samples (review of #1153, D3).
                    "{pair_id}" | "{wildcard.pair_id}" => "pair_id",
                    "{experiment}" | "{wildcard.experiment}" => "experiment",
                    "{control}" | "{wildcard.control}" => "control",
                    "{tumor}" | "{wildcard.tumor}" => "tumor",
                    "{normal}" | "{wildcard.normal}" => "normal",
                    "{experiment_type}" | "{wildcard.experiment_type}" => "experiment_type",
                    "{tumor_type}" | "{wildcard.tumor_type}" => "tumor_type",
                    _ => continue,
                };
                if !bound.contains(name) {
                    unbound.insert(stale.token);
                }
            }
        }
        unbound
    }

    /// The wildcard names a rule's fan-out branch actually binds, plus
    /// whether `{meta.*}` is bound for it. Single source of truth shared by
    /// W041's unbound-domain check and E024's reserved-name shadow check
    /// (issue #1463 delta review item 2), so a reserved-looking `{log}`
    /// bound by a scatter variable or a `[[sample_groups]]` metadata column
    /// is not reported as unbound.
    ///
    /// `input_groups` rules discover their own domain at plan time; callers
    /// that need the exempt behavior must check that first (W041 returns
    /// early). `declared_sources_bound` mirrors W041: lint counts a declared
    /// `sample_pattern`/`pairs_pattern` even when no data is mounted.
    pub(crate) fn rule_fanout_bindings(
        &self,
        rule: &Rule,
        declared_sources_bound: bool,
    ) -> (std::collections::HashSet<String>, bool) {
        self.rule_fanout_bindings_inner(rule, declared_sources_bound, true)
    }

    /// [`Self::rule_fanout_bindings`] with the scatter-variable insertion
    /// made optional (review of issue #1477).
    ///
    /// `include_scatter = false` models the branch a scatter rule receives
    /// BEFORE its scatter pass — with the REAL rule (its `scatter` field
    /// intact, so `rule_fanout_branch`'s meta-implied domain stays disabled
    /// exactly as in the real expansion) but without the scatter variable
    /// itself. Clearing `scatter` on a probe instead would enable a
    /// meta-implied group/pair branch the real pass never materializes.
    fn rule_fanout_bindings_inner(
        &self,
        rule: &Rule,
        declared_sources_bound: bool,
        include_scatter: bool,
    ) -> (std::collections::HashSet<String>, bool) {
        let has_pairs = !self.pairs.is_empty()
            || (declared_sources_bound && self.workflow.pairs_pattern.is_some());
        // Plan time sees the data: a `[[sample_groups]]` table whose
        // samples lists are all empty contributes no combinations, so it
        // must not count as a bound domain.
        let has_groups = if declared_sources_bound {
            !self.sample_groups.is_empty() || self.workflow.sample_pattern.is_some()
        } else {
            !crate::wildcard::wildcard_combinations_from_groups(&self.sample_groups).is_empty()
        };
        let combos: Vec<crate::wildcard::WildcardValues> = if !self.sample_groups.is_empty() {
            crate::wildcard::wildcard_combinations_from_groups(&self.sample_groups)
        } else if !self.pairs.is_empty() {
            crate::wildcard::wildcard_combinations_from_pairs(&self.pairs)
        } else {
            Vec::new()
        };
        // A declared discovery pattern with no data mounted cannot be
        // judged by lint — assume the declared source is valid (H4). At
        // plan time the scan already ran, so a zero-match pattern does not
        // bind anything.
        let meta_keyed = if combos.is_empty() {
            declared_sources_bound
                && (self.workflow.sample_pattern.is_some() || self.workflow.pairs_pattern.is_some())
        } else {
            self.meta_outputs_keyed(rule, &combos)
        };
        let branch = self.rule_fanout_branch(rule, has_pairs, has_groups, meta_keyed);

        let mut bound: std::collections::HashSet<String> = std::collections::HashSet::new();
        match branch {
            // A pair/group rule's exemption must hold for EVERY combo it
            // fans out over, not just one declared source: `[[pairs]]` and
            // `[[sample_groups]]` entries carry their OWN metadata, so a
            // column declared on only some of them is unbound on the rest
            // — the expansion does not bake it there and the execution
            // gate rejects those instances (issue #1470 review). The
            // intersection is computed from the same combo grid
            // `expand_wildcards` materializes (see
            // [`Self::common_fanout_bindings`]); `None` (invalid value
            // table/constraint, or zero surviving instances) falls back
            // to the historical declared vocabulary.
            RuleFanoutBranch::Pair => match self.common_fanout_bindings(rule, branch) {
                Some(common) => bound.extend(common),
                None => bound.extend(self.pair_fanout_wildcards()),
            },
            RuleFanoutBranch::Group => match self.common_fanout_bindings(rule, branch) {
                Some(common) => bound.extend(common),
                None => bound.extend(self.group_fanout_wildcards()),
            },
            RuleFanoutBranch::Values => {
                bound.extend(
                    self.active_value_tables_for_rule(rule)
                        .into_iter()
                        .map(|table| table.name),
                );
            }
            RuleFanoutBranch::None => {}
        }
        if matches!(branch, RuleFanoutBranch::Pair | RuleFanoutBranch::Group) {
            bound.extend(
                self.active_value_tables_for_rule(rule)
                    .into_iter()
                    .map(|table| table.name),
            );
        }
        if include_scatter && let Some(scatter) = &rule.scatter {
            bound.insert(scatter.variable.clone());
        }
        // A scatter over a metadata lookup key resolves `{meta.*}` per
        // scattered instance even though the branch above is `None`
        // (issue #1078 R9).
        let scatter_binds_meta = include_scatter
            && rule.scatter.as_ref().is_some_and(|scatter| {
                crate::wildcard::METADATA_LOOKUP_KEYS.contains(&scatter.variable.as_str())
            });
        let meta_bound = !self.metadata.is_empty()
            && (scatter_binds_meta
                || matches!(branch, RuleFanoutBranch::Pair | RuleFanoutBranch::Group)
                || self.metadata.len() == 1
                || (matches!(branch, RuleFanoutBranch::Values)
                    && self.active_value_tables_for_rule(rule).iter().any(|table| {
                        crate::wildcard::METADATA_LOOKUP_KEYS.contains(&table.name.as_str())
                    })));
        (bound, meta_bound)
    }

    /// The fan-out wildcard names bound for `rule` — the E024 shadow check's
    /// binding model.
    ///
    /// Before expansion (validate/lint scan the authored rules) the
    /// declared-source branch model predicts which names the fan-out WILL
    /// bind. Once the config has been expanded (`WorkflowConfig::expanded`),
    /// the fan-out already happened: the per-instance bindings the
    /// expansion recorded are the executor's binding truth, and re-deriving
    /// the branch model from residual instance text would over-approximate.
    /// The map rule of a group fan-out, for example, keeps the authored
    /// `transform.map` text — the fan-out never expanded that field — so a
    /// literal `{log}` there mentions the workflow-wide group vocabulary
    /// but no value was ever baked for it; the runtime gate rejects it, and
    /// the plan gate must agree (issue #1470). [`Self::instance_bindings`]
    /// is the same model the executor's substitution floor uses, covering a
    /// scatter variable, a `[[values]]` combo, and a
    /// `[[pairs]]`/`[[sample_groups]]` combo (metadata columns included,
    /// recorded in `expansion_pairs`).
    pub(crate) fn fanout_bound_names(&self, rule: &Rule) -> std::collections::HashSet<String> {
        let mut bound = if self.expanded {
            std::collections::HashSet::new()
        } else {
            self.rule_fanout_bindings(rule, true).0
        };
        bound.extend(self.instance_bindings(&rule.name).into_keys());
        bound
    }

    /// Names `{values.<name>}` can actually resolve from on this rule
    /// (reviews of issue #1477): [`Self::fanout_bound_names`] plus the
    /// sample/pairs-pattern captures, with the two spellings that model
    /// over-approximates removed:
    ///
    /// - The rule's **scatter variable**, unless a PRE-scatter fan-out
    ///   supplies the same name. The scatter pass expands text with the
    ///   wildcard-only helper (`expand_pattern`), never
    ///   `expand_values_namespace`, so a scatter variable binds the bare
    ///   `{variable}` form but NOT `{values.variable}` — the token would
    ///   survive to the execution-time gate. A pair/group metadata column,
    ///   `sample`/`group`, or `[[values]]` table with the same name IS
    ///   baked by the pre-scatter branch, so it stays bound. (Where the
    ///   namespaced token survives anyway — `benchmark`, `envvars`, … — the
    ///   per-surface rule in E024 flags it: those surfaces never receive
    ///   the namespace expansion.)
    /// - **Producer `output_pattern` wildcards** are bound only on the
    ///   producer's actual consumers — the deferral model keys on the bare
    ///   `{wildcard}` appearing in the rule's consumer fields
    ///   ([`model::consumer_scan_text`]). A rule that references only
    ///   `{values.<wildcard>}` is never deferred, so the name is unbound.
    pub(crate) fn values_namespace_bound_names(
        &self,
        rule: &Rule,
    ) -> std::collections::HashSet<String> {
        let mut bound = self.fanout_bound_names(rule);
        for pattern in [
            self.workflow.sample_pattern.as_deref(),
            self.workflow.pairs_pattern.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            bound.extend(crate::wildcard::extract_wildcards(pattern));
        }
        if let Some(template) = self.scatter_template_of(rule)
            && let Some(variable) = template
                .scatter
                .as_ref()
                .map(|scatter| scatter.variable.clone())
        {
            // A pre-scatter fan-out (pair/group metadata column,
            // `sample`/`group`, `[[values]]` table) bakes the namespaced
            // form too. Subtract the scatter variable only when that
            // pre-scatter model does NOT supply the same name — a metadata
            // column named like the scatter variable IS bound. The model
            // keeps the REAL rule (its `scatter` field intact, so a
            // meta-implied branch stays disabled exactly as in the actual
            // expansion) and skips only the scatter-variable insertion.
            let pre_scatter = self.rule_fanout_bindings_inner(template, true, false).0;
            if !pre_scatter.contains(&variable) {
                bound.remove(&variable);
            }
        }
        if !self.expanded {
            let consumer_texts = model::consumer_scan_text(rule);
            for producer in &self.rules {
                let Some(pattern) = producer.output_pattern.as_deref() else {
                    continue;
                };
                for wildcard in crate::wildcard::extract_wildcards(pattern) {
                    if consumer_texts
                        .iter()
                        .any(|text| text.contains(&format!("{{{wildcard}}}")))
                    {
                        bound.insert(wildcard);
                    }
                }
            }
        }
        bound
    }

    /// The authored template that owns `rule`'s scatter pass: the rule
    /// itself while it still carries `scatter`, otherwise the template at
    /// the end of the `expansion_templates` chain (an expanded scattered
    /// instance clears its own `scatter` field, and a pair/group-then-
    /// scatter instance points at its pre-scatter clone). Bounded hops
    /// guard against a malformed template cycle.
    fn scatter_template_of<'a>(&'a self, rule: &'a Rule) -> Option<&'a Rule> {
        if rule.scatter.is_some() {
            return Some(rule);
        }
        let mut current = rule.name.as_str();
        for _ in 0..8 {
            let template = self.template_of(current)?;
            if let Some(template_rule) = self
                .rule_templates
                .iter()
                .find(|candidate| candidate.name == template)
                && template_rule.scatter.is_some()
            {
                return Some(template_rule);
            }
            current = template;
        }
        None
    }

    /// Validate the group-level metadata vocabulary (issue #283).
    ///
    /// `reads_layout` is the documented second read dimension: sheet rows
    /// declare `pe`, `single`, or `interleaved` for short reads and `ont` /
    /// `pacbio` for long reads, so assembly/binning rules can gate on
    /// `wildcard.reads_layout`. An unrecognized value is almost always a
    /// typo that would silently close every `when` gate built on it — fail
    /// at plan time with the accepted set named. Other metadata keys stay
    /// free-form.
    fn validate_sample_group_metadata(&self) -> Result<()> {
        const READS_LAYOUT_VALUES: &[&str] = &["pe", "single", "interleaved", "ont", "pacbio"];
        for group in &self.sample_groups {
            if let Some(layout) = group.metadata.get("reads_layout") {
                let value = layout.trim();
                if !READS_LAYOUT_VALUES.contains(&value) {
                    return Err(OxoFlowError::Config {
                        message: format!(
                            "sample group '{}' has reads_layout = '{}' — accepted values: {}. \
                             Use the metadata_file table for free-form per-sample values.",
                            group.name,
                            value,
                            READS_LAYOUT_VALUES.join("|")
                        ),
                    });
                }
            }
        }
        Ok(())
    }

    /// True when `key` was injected by the engine at parse time (reference
    /// keyed-config values or reference_dir-derived paths), not written by
    /// the user. Run-time injections (samples_list / pairs_list /
    /// paired_pairs_* / samples_*) are covered by
    /// `config_impact::is_engine_injected_key`.
    pub fn is_injected_config_key(&self, key: &str) -> bool {
        self.injected_config_keys.contains(key)
    }

    /// Get a rule by name.
    ///
    /// O(1) through the `rule_index` map (issue #1520 OPT-09) with the
    /// indexed position's name re-verified: the `rules` vector is `pub`,
    /// so a mutation that bypassed `rebuild_rule_index` (or an index left
    /// empty by a hand-built/deserialized-without-parse config) degrades
    /// to the historical linear scan — it can cost time, never return a
    /// wrong rule or panic. First occurrence per name, matching the scan
    /// this replaces exactly.
    pub fn get_rule(&self, name: &str) -> Option<&Rule> {
        if self.rule_index.len() != self.rules.len() {
            // Index absent or drifted (deserialization, a pub-field
            // assignment, an in-place rename): scan, as before.
            return self.rules.iter().find(|r| r.name == name);
        }
        if let Some(&pos) = self.rule_index.get(name)
            && let Some(rule) = self.rules.get(pos)
            && rule.name == name
        {
            return Some(rule);
        }
        self.rules.iter().find(|r| r.name == name)
    }

    /// Rebuild the O(1) name → position index over `rules` from scratch.
    /// Every production mutator of the rule vector calls this (end of
    /// `parse`, end of `expand_wildcards`, the runtime
    /// `output_pattern`-consumer instantiation pass, the re-entry template
    /// restore); `pub(crate)` because the checkpoint re-entry path in
    /// `crate::reentry` swaps the vector before re-expanding. First
    /// occurrence per name wins, exactly matching `get_rule`'s historical
    /// `iter().find()` semantics (duplicate names fail at DAG build, but a
    /// config may transiently carry them between parse and DAG build).
    pub(crate) fn rebuild_rule_index(&mut self) {
        self.rule_index = self.rules.iter().enumerate().fold(
            HashMap::with_capacity(self.rules.len()),
            |mut map, (pos, rule)| {
                // First occurrence per name wins — the rule
                // `iter().find()` returned. A plain collect would keep
                // the LAST duplicate and silently change which body a
                // duplicate name resolves to between parse and the DAG
                // build's duplicate rejection.
                map.entry(rule.name.clone()).or_insert(pos);
                map
            },
        );
        // Post-condition that always holds (unlike a len equality assert,
        // which legitimate transient duplicate names between parse and the
        // DAG build's duplicate rejection would trip): every indexed
        // position is in bounds. get_rule's own len gate + name
        // re-verification remain the per-call consistency check.
        debug_assert!(
            self.rule_index.values().all(|&pos| pos < self.rules.len()),
            "rule_index rebuilt with an out-of-bounds position"
        );
    }

    /// Per-instance wildcard bindings: the union of `expansion_values`
    /// (the `[[values]]` combo, plus the scatter variable on a scattered
    /// instance) and `expansion_pairs` (the full combo of the `[[pairs]]`
    /// OR `[[sample_groups]]` branch — `pair_id`/`experiment`/`control`,
    /// `group`/`sample`, and every metadata column; carried across a
    /// subsequent scatter rename) for this instance name
    /// (runtime-discovered fan-out reconstruction, issue #227 item 5).
    ///
    /// This is the ONE model the CLI/web run loop hands the executor's
    /// substitution-floor check (issue #276) and the model the static E024
    /// shadow check reads (`fanout_bound_names`), so a samplesheet or
    /// discovered filename value and the placeholder gate can never
    /// disagree: these are exactly the values baked into the instance's
    /// shell text at expansion time rather than travelling in the
    /// `config.*` map.
    pub fn instance_bindings(&self, name: &str) -> crate::wildcard::WildcardValues {
        let mut bindings = crate::wildcard::WildcardValues::new();
        if let Some(values) = self.expansion_values.get(name) {
            bindings.extend(values.clone());
        }
        if let Some(pairs) = self.expansion_pairs.get(name) {
            bindings.extend(pairs.clone());
        }
        bindings
    }

    /// Per-rule placeholder scope: the workflow-wide `{config.*}` values plus
    /// this instance's own fan-out bindings (`[[values]]`, scatter, the
    /// `[[pairs]]`/`[[sample_groups]]` combo with its metadata columns).
    ///
    /// The single merge every per-rule surface uses — executor spawning
    /// (`execute_rule_with_bindings`), `when` evaluation, rendering, and
    /// path expansion — so the instance bindings a rule was expanded with
    /// can never drift between plan and execution. Instance bindings
    /// override a same-named entry in `wildcard_values`, matching the
    /// executor's merge order.
    #[must_use]
    pub fn rule_placeholder_values(
        &self,
        rule_name: &str,
        wildcard_values: &std::collections::HashMap<String, String>,
    ) -> std::collections::HashMap<String, String> {
        let mut scope = wildcard_values.clone();
        for (key, value) in self.instance_bindings(rule_name) {
            scope.insert(key, value);
        }
        scope
    }

    /// The output_pattern producer (template) that owns the fresh wildcard
    /// a consumer references, or `None` when the rule is not an
    /// output_pattern consumer. Works for both template names and
    /// expanded instance names.
    pub fn output_pattern_producer_of(&self, rule_name: &str) -> Option<String> {
        // Deferred consumers live in the pending set, not in `rules`.
        let rule = self.get_rule(rule_name).or_else(|| {
            self.pending_output_pattern
                .iter()
                .find(|r| r.name == rule_name)
        })?;
        // `consumer_scan_text` excludes the rule's OWN output_pattern, so a
        // pure producer (no fresh refs in its consumer fields) resolves to
        // None; a chained rule (consumer AND producer) resolves to the
        // producer it consumes.
        let refs = consumer_scan_text(rule);
        // Invert the fresh-wildcard → producer map, then take the first
        // producer whose vocabulary appears in the consumer's scan text.
        self.output_pattern_producers
            .iter()
            .find(|(wildcard, _)| {
                refs.iter()
                    .any(|text| text.contains(&format!("{{{}}}", wildcard)))
            })
            .map(|(_, producer)| producer.clone())
    }

    /// Pending (not yet runtime-instantiated) consumers of a producer —
    /// used for declaration-order diagnosis and failure attribution.
    pub fn pending_output_pattern_consumers_of(&self, producer: &str) -> Vec<String> {
        // The producer TEMPLATE may no longer be in `rules` (it was
        // replaced by its instances when it fanned out over bound
        // wildcards like `{sample}`) — its pattern lives in
        // `rule_templates`, which retains every template.
        let producer_wildcards: Vec<String> = self
            .rule_templates
            .iter()
            .find(|r| r.name == producer)
            .and_then(|r| r.output_pattern.as_deref())
            .map(crate::wildcard::extract_wildcards)
            .or_else(|| {
                self.get_rule(producer)
                    .and_then(|r| r.output_pattern.as_deref())
                    .map(crate::wildcard::extract_wildcards)
            })
            .unwrap_or_default();
        if producer_wildcards.is_empty() {
            return Vec::new();
        }
        self.pending_output_pattern
            .iter()
            .filter(|consumer| {
                // A pending consumer references the producer's fresh
                // wildcard vocabulary in one of its scanned fields.
                let refs = consumer_scan_text(consumer);
                refs.iter().any(|text| {
                    producer_wildcards
                        .iter()
                        .any(|w| text.contains(&format!("{{{w}}}")))
                })
            })
            .map(|r| r.name.clone())
            .collect()
    }

    /// Get a config value by key.
    pub fn get_config_value(&self, key: &str) -> Option<&toml::Value> {
        self.config.get(key)
    }

    /// Returns the list of all rule names.
    pub fn rule_names(&self) -> Vec<&str> {
        self.rules.iter().map(|r| r.name.as_str()).collect()
    }

    /// The template rule a fanned-out instance was expanded from, if any
    /// (issue #74 phase 3). Rules that never fan out have no entry.
    pub fn template_of(&self, instance: &str) -> Option<&str> {
        self.expansion_templates.get(instance).map(String::as_str)
    }

    /// Ready-rule tie-break policy (`[engine] dispatch_order`, issue #1089).
    /// An absent section or unset key keeps the historical name ordering.
    pub fn dispatch_order(&self) -> crate::scheduler::DispatchOrder {
        self.engine
            .as_ref()
            .and_then(|engine| engine.dispatch_order)
            .unwrap_or_default()
    }

    /// Whether the rule's `when` condition evaluates FALSE against the
    /// merged config — the plan-time gate `run` applies (typed config values
    /// win over string wildcard values; process.rs mirrors this).
    /// `wildcard.<key>` predicates resolve against the rule's per-instance
    /// scope (workflow config values overlaid with `instance_bindings`), so
    /// scatter instances are evaluated against their own binding just like
    /// the executor's runtime gate. `file_exists(...)` resolves against the
    /// workflow root (issue #241). Runtime-reader paths (`reads_count` /
    /// `wc_lines` / `file_size` / `regex_extract` / `json_value`) require a run workdir to
    /// resolve relative paths; without one they defer (matching
    /// [`Self::when_condition_false_with_workdir`] with `None`) instead of
    /// reading the process cwd. Rules with no `when` are never gated.
    pub fn when_condition_false(
        &self,
        rule: &Rule,
        wildcard_values: &std::collections::HashMap<String, String>,
    ) -> bool {
        self.when_condition_false_with_paths(rule, wildcard_values, self.base_dir(), None)
    }

    /// [`Self::when_condition_false`] with an explicit `file_exists(...)`
    /// base directory. Callers sharing the `when` verdict with another
    /// surface (sample readiness, issue #1644) pass the workflow root here
    /// when the config was loaded from a file; in-memory configs can supply a
    /// caller-chosen fallback root. Runtime-reader paths still defer when no
    /// run workdir is supplied.
    pub fn when_condition_false_with_base_dir(
        &self,
        rule: &Rule,
        wildcard_values: &std::collections::HashMap<String, String>,
        base_dir: Option<&std::path::Path>,
    ) -> bool {
        self.when_condition_false_with_paths(rule, wildcard_values, base_dir, None)
    }

    /// [`Self::when_condition_false`] with the run's workdir (issue #1669
    /// review). Relative runtime-reader paths resolve under `workdir` — the
    /// same root the executor evaluates them against — instead of the
    /// process cwd. Missing files and pending outputs still defer at plan
    /// time; `None` defers relative runtime-reader atoms rather than reading
    /// the process cwd. `file_exists(...)` keeps resolving against the
    /// workflow root.
    pub fn when_condition_false_with_workdir(
        &self,
        rule: &Rule,
        wildcard_values: &std::collections::HashMap<String, String>,
        workdir: Option<&std::path::Path>,
    ) -> bool {
        self.when_condition_false_with_paths(rule, wildcard_values, self.base_dir(), workdir)
    }

    /// [`Self::when_condition_false`] with explicit `file_exists(...)` and
    /// runtime-reader path roots.
    pub fn when_condition_false_with_paths(
        &self,
        rule: &Rule,
        wildcard_values: &std::collections::HashMap<String, String>,
        base_dir: Option<&std::path::Path>,
        workdir: Option<&std::path::Path>,
    ) -> bool {
        let Some(condition) = rule.when.as_deref() else {
            return false;
        };
        // Resolve `wildcard.<key>` predicates against this instance's merged
        // scope, not the workflow-wide config map alone (issue #1669).
        // Pair/group/values instances bake their bindings into `when`, but
        // scatter instances carry `wildcard.<scatter_var>` raw, and the
        // executor resolves it against the merged instance bindings.
        let scope = self.rule_placeholder_values(&rule.name, wildcard_values);
        let mut config_values: std::collections::HashMap<String, toml::Value> = self.config.clone();
        for (k, v) in &scope {
            if let Some(key) = k.strip_prefix("config.") {
                config_values
                    .entry(key.to_string())
                    .or_insert_with(|| toml::Value::String(v.clone()));
            }
        }
        // Pending outputs only affect runtime READERS (issue #282 review);
        // a condition with none evaluates identically without building the
        // pending set (issue #1625 review performance).
        if !crate::executor::process::condition_has_runtime_reader_atom(condition) {
            return !crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                condition,
                &config_values,
                &scope,
                base_dir,
            );
        }
        // Concrete instantiated outputs of this run are pending at plan
        // time: an existing file at one of them is a previous run's stale
        // leftover the producer will overwrite, so its value must not decide
        // the gate here (issue #282 review). Raw wildcard templates are
        // deliberately not included (issue #1625 review). The verdict is
        // deferred (true) and re-checked at execution time.
        let pending_outputs = self.pending_when_outputs();
        !crate::executor::process::evaluate_condition_with_workdir_base_dir_and_pending_outputs(
            condition,
            &config_values,
            &scope,
            workdir,
            base_dir,
            &pending_outputs,
        )
    }

    /// Concrete declared outputs of the CURRENT rule vector (instantiated
    /// rules after expansion; raw rules before expansion) with config vars
    /// resolved. Paths still carrying an unexpanded placeholder are omitted:
    /// they were never instantiated, and feeding them to the pattern matcher
    /// as templates would falsely match unrelated names (issue #1625 review).
    pub(crate) fn concrete_rule_outputs(&self) -> Vec<ConcreteOutput> {
        let mut outputs = Vec::new();
        for rule in &self.rules {
            for output in rule.output.to_vec() {
                let expanded = expand_config_vars_in_path(&output, &self.config);
                if expanded.contains('{') {
                    continue;
                }
                outputs.push(ConcreteOutput {
                    rule: rule.name.clone(),
                    path: expanded,
                });
            }
            if let Some(pattern) = &rule.output_pattern {
                let expanded = expand_config_vars_in_path(pattern, &self.config);
                if !expanded.contains('{') {
                    outputs.push(ConcreteOutput {
                        rule: rule.name.clone(),
                        path: expanded,
                    });
                }
            }
        }
        outputs
    }

    /// Concrete pending output paths for the rule-level `when` gate
    /// (`when_condition_false`): stale files at these paths are previous-run
    /// leftovers the current instantiated rule will overwrite. Wildcard
    /// templates from `rule_templates` are deliberately NOT included — they
    /// would match non-instantiated names (issue #1625 review).
    pub(crate) fn pending_when_outputs(&self) -> Vec<String> {
        self.concrete_rule_outputs()
            .into_iter()
            .map(|output| output.path)
            .collect()
    }

    /// Whether the rule's `scatter` fans out over zero values (issue #616):
    /// declared `values` win (non-empty → never empty); with no declared
    /// values, a missing `values_from` means zero instances and a
    /// resolvable list decides emptiness. An UNRESOLVABLE `values_from`
    /// (missing key, non-string/array → `None`) is NOT empty: the executor
    /// expands zero instances silently in that case, so callers keep the
    /// rule checked on purpose — a typo in `values_from` must surface
    /// instead of silently passing. One place for the predicate the
    /// executor expansion (expand.rs), validate/lint (format.rs), and the
    /// CLI input-source scans share.
    pub fn scatter_fan_out_is_empty(&self, rule: &Rule) -> bool {
        rule.scatter.as_ref().is_some_and(|scatter| {
            if !scatter.values.is_empty() {
                return false;
            }
            match scatter.values_from.as_deref() {
                None => true,
                Some(values_from) => self
                    .resolve_config_list(values_from)
                    .is_some_and(|values| values.is_empty()),
            }
        })
    }
}
/// `true` when `a` is strictly less than `b` under major.minor.patch
/// semantics. Missing components default to 0 ("0.21" == "0.21.0").
/// Non-numeric tails (`-beta1`) are ignored — engine versions here are
/// plain release triples.
fn version_less_than(a: &str, b: &str) -> bool {
    fn triple(v: &str) -> [u64; 3] {
        let mut out = [0u64; 3];
        for (i, part) in v.split('.').take(3).enumerate() {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            out[i] = digits.parse().unwrap_or(0);
        }
        out
    }
    let (a, b) = (triple(a), triple(b));
    a < b
}
