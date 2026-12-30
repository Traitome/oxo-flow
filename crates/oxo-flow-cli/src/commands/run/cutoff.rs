//! Content-aware early cutoff (`[engine] content_aware_cutoff`).
//!
//! When an upstream rule ran again but wrote byte-identical outputs, its
//! dependents are skipped as up to date instead of running again. The
//! decision is taken at dispatch time, once a rule's producers have settled,
//! and only on proof: anything unknown means the rule runs, exactly as it
//! does without the key.

use super::*;
use oxo_flow_core::executor::checkpoint::{
    InputManifest, OUTPUTS_UP_TO_DATE_MARKER, all_declared_inputs_tracked, expand_config_in_path,
    manifests_proven_identical, verify_output_manifest_async,
};
use oxo_flow_core::executor::{JobRecord, JobStatus};

/// How a direct upstream dependency settled in this invocation. A dependency
/// that settled in any other way (failed, skipped by `when`, skipped for
/// absent optional inputs) has no entry and rules a cutoff out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UpstreamOutcome {
    /// The rule's command ran (or its outputs were restored) in this run.
    Executed,
    /// The rule was skipped as up to date, by checkpoint or by a cutoff.
    Unchanged,
}

/// Whether `[engine] content_aware_cutoff` is on for this workflow.
pub(crate) fn content_cutoff_enabled(config: &WorkflowConfig) -> bool {
    config
        .engine
        .as_ref()
        .and_then(|engine| engine.content_aware_cutoff)
        .unwrap_or(false)
}

/// Whether the checkpoint holds everything a cutoff has to compare: a
/// completion with a fingerprint, and input and output manifests in which
/// every entry carries a content hash. Shared by the run and by dry-run.
///
/// Rules whose completion has effects beyond their declared outputs keep
/// their current semantics and are never cut off: temporary and tombstoned
/// rules, re-entry checkpoints, `output_pattern` producers and chunk
/// consumers.
pub(crate) fn has_cutoff_evidence(ck: &CheckpointState, rule: &Rule) -> bool {
    let name = rule.name.as_str();
    let special = rule.output.is_empty()
        || rule.temporary
        || rule.checkpoint
        || rule.output_pattern.is_some()
        || rule.cleanup_chunks
        || ck.tombstones.contains_key(name);
    !special
        && ck.is_completed(name)
        && !ck.was_interrupted(name)
        && ck.rule_fingerprints.contains_key(name)
        && ck.input_manifests.get(name).is_some_and(|manifest| {
            !manifest.is_empty() && manifest.iter().all(|entry| entry.hash.is_some())
        })
        && ck.output_manifests.get(name).is_some_and(|manifest| {
            !manifest.is_empty() && manifest.iter().all(|entry| entry.sha256.is_some())
        })
}

/// Rules interpolating an engine-injected key (`samples_list`, …). Changes of
/// those keys are deliberately left out of config-change detection, so for
/// these rules an unchanged fingerprint does not prove an unchanged command.
pub(crate) fn rules_with_untracked_config(config: &WorkflowConfig) -> HashSet<String> {
    let groups: Vec<&str> = config
        .sample_groups
        .iter()
        .map(|group| group.name.as_str())
        .collect();
    let injected = config
        .config
        .keys()
        .map(String::as_str)
        .filter(|key| oxo_flow_core::config_impact::is_engine_injected_key_with(key, &groups));
    oxo_flow_core::config_impact::ConfigReferenceGraph::from_rules(&config.rules)
        .interpolating_rules_referencing(injected)
}

/// The run's cutoff state: what the checkpoint proved before this invocation
/// touched it, and which rules were invalidated for a reason of their own.
pub(crate) struct CutoffGate {
    /// Fingerprint each candidate completed under. Captured before config
    /// detection overwrites the stored one.
    recorded_fingerprints: HashMap<String, String>,
    /// Rules this invocation invalidated; only these can be cut off.
    invalidated: HashSet<String>,
    interpreter_map: HashMap<String, String>,
    shell_prelude: Option<String>,
    operator_prefer: Option<Vec<String>>,
    workflow_dir: PathBuf,
}

impl CutoffGate {
    /// Capture the evidence. Must run before any invalidation of this
    /// invocation. `None` when the key is off or `--rerun` asks for execution.
    pub(crate) fn capture(
        config: &WorkflowConfig,
        ck: &CheckpointState,
        workflow_dir: &Path,
        rerun: bool,
    ) -> Option<Self> {
        if rerun || !content_cutoff_enabled(config) {
            return None;
        }
        let untracked = rules_with_untracked_config(config);
        let recorded_fingerprints = config
            .rules
            .iter()
            .filter(|rule| !untracked.contains(&rule.name) && has_cutoff_evidence(ck, rule))
            .filter_map(|rule| {
                let fingerprint = ck.rule_fingerprints.get(&rule.name)?;
                Some((rule.name.clone(), fingerprint.clone()))
            })
            .collect();
        Some(Self {
            recorded_fingerprints,
            invalidated: HashSet::new(),
            interpreter_map: config.workflow.interpreter_map.clone(),
            shell_prelude: config.defaults.shell_prelude.clone(),
            operator_prefer: crate::commands::env_prefer::resolve_operator_prefer_lenient(config),
            workflow_dir: workflow_dir.to_path_buf(),
        })
    }

    /// Drop rules that must run for a reason of their own (changed definition
    /// or config, flipped `when`, `--from-rule`).
    pub(crate) fn exclude<'a>(&mut self, rules: impl IntoIterator<Item = &'a String>) {
        for rule in rules {
            self.recorded_fingerprints.remove(rule);
        }
    }

    /// Record the final set of rules this invocation invalidated.
    pub(crate) fn set_invalidated(&mut self, force_rules: &HashSet<String>) {
        self.invalidated = force_rules.clone();
    }

    /// Whether `rule` would run only because upstream rules ran again. All of
    /// its producers have settled when this is called. The returned candidate
    /// still has to be proven by [`Self::is_proven_unchanged`].
    pub(crate) fn candidate(
        &self,
        rule: &Rule,
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        settled: &HashMap<String, UpstreamOutcome>,
        wildcard_values: &HashMap<String, String>,
    ) -> Option<CutoffCandidate> {
        if !self.invalidated.contains(&rule.name) {
            return None;
        }
        let recorded_fingerprint = self.recorded_fingerprints.get(&rule.name)?.clone();
        let mut upstream_ran_again = false;
        let mut executed_outputs = Vec::new();
        for dependency in dag.dependencies(&rule.name).ok()? {
            match settled.get(&dependency)? {
                UpstreamOutcome::Executed => {
                    upstream_ran_again = true;
                    executed_outputs.push(expanded_dependency_outputs(
                        config,
                        &dependency,
                        wildcard_values,
                    )?);
                }
                UpstreamOutcome::Unchanged => {
                    upstream_ran_again |= self.invalidated.contains(&dependency);
                }
            }
        }
        upstream_ran_again.then_some(CutoffCandidate {
            recorded_fingerprint,
            executed_outputs,
        })
    }

    /// Whether everything that determines the rule's outputs is proven
    /// unchanged and the recorded outputs are intact.
    ///
    /// `current` is the input snapshot the run takes before executing any
    /// rule; `scope` is the merged scope its output manifest was recorded
    /// with.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn is_proven_unchanged(
        &self,
        candidate: &CutoffCandidate,
        rule: &Rule,
        current: Option<&InputManifest>,
        checkpoint: &Mutex<CheckpointState>,
        workdir: &Path,
        wildcard_values: &HashMap<String, String>,
        scope: &HashMap<String, String>,
        typed_config: &HashMap<String, toml::Value>,
    ) -> bool {
        let Some(current) = current else {
            return false;
        };
        let (inputs_identical, output_manifest) = {
            let ck = checkpoint.lock().await;
            let identical = ck
                .input_manifests
                .get(&rule.name)
                .is_some_and(|recorded| manifests_proven_identical(recorded, current));
            (identical, ck.output_manifests.get(&rule.name).cloned())
        };
        // An upstream rule that ran again without feeding any input (a pure
        // ordering dependency) may have changed state the engine cannot see.
        if !inputs_identical
            || !every_upstream_is_an_input(&candidate.executed_outputs, current, workdir)
            || !all_declared_inputs_tracked(rule, workdir, wildcard_values)
            || rule
                .output
                .iter()
                .any(|output| expand_config_in_path(output, scope).contains('{'))
        {
            return false;
        }
        // Recomputed now: a script or environment file may have changed since
        // planning, and re-entry can redefine a rule mid-run.
        let fingerprint = oxo_flow_core::config_impact::current_rule_fingerprint(
            rule,
            &self.interpreter_map,
            self.shell_prelude.as_deref(),
            &self.workflow_dir,
            workdir,
            typed_config,
            self.operator_prefer.as_deref(),
        );
        fingerprint == candidate.recorded_fingerprint
            && verify_output_manifest_async(
                rule.clone(),
                workdir.to_path_buf(),
                scope.clone(),
                output_manifest,
            )
            .await
            .is_ok()
    }
}

/// A rule that is about to run only because upstream rules ran again.
pub(crate) struct CutoffCandidate {
    recorded_fingerprint: String,
    /// Expanded outputs of each direct dependency that executed in this run.
    executed_outputs: Vec<Vec<String>>,
}

/// The skip record of a rule that was cut off: the same shape the executor's
/// "outputs up-to-date" skip has, so all bookkeeping treats the two alike.
pub(crate) fn cut_off_record(
    rule: &Rule,
    executor: &LocalExecutor,
    workdir: &Path,
    scope: &HashMap<String, String>,
    caption: Option<String>,
) -> JobRecord {
    // Same warning every other up-to-date path gives for a reused output that
    // a remote result pull would reject.
    for diagnostic in
        oxo_flow_core::symlink_policy::rule_output_symlink_diagnostics(rule, workdir, scope)
    {
        tracing::warn!(rule = %rule.name, "{}", diagnostic);
    }
    JobRecord {
        selected_backend: (!rule.environment.is_empty()).then(|| {
            executor
                .selected_backend_for_with_env(&rule.environment, &rule.envvars)
                .to_string()
        }),
        resources: None,
        signal: None,
        rule: rule.name.clone(),
        status: JobStatus::Skipped,
        enqueued_at: None,
        started_at: None,
        finished_at: Some(chrono::Utc::now()),
        exit_code: None,
        stdout: None,
        stderr: None,
        command: None,
        retries: 0,
        skip_reason: Some(OUTPUTS_UP_TO_DATE_MARKER.to_string()),
        max_rss_mb: None,
        cpu_seconds: None,
        caption,
    }
}

/// The expanded outputs of `dependency`, in the scope its instances run
/// under. Shared by the run's cutoff gate and the dry-run preview so both
/// reconstruct the same candidate outputs.
pub(crate) fn expanded_dependency_outputs(
    config: &WorkflowConfig,
    dependency: &str,
    wildcard_values: &HashMap<String, String>,
) -> Option<Vec<String>> {
    let scope = rule_placeholder_values(config, dependency, wildcard_values);
    let outputs = config.get_rule(dependency)?.output.to_vec();
    Some(
        outputs
            .iter()
            .map(|output| expand_config_in_path(output, &scope))
            .collect(),
    )
}

/// Whether every upstream rule that ran again feeds at least one of the
/// consumer's resolved inputs. An upstream that ran without feeding any input
/// (a pure ordering dependency) may have changed state the engine cannot see,
/// so no cutoff is allowed. Shared by runtime and preview.
pub(crate) fn every_upstream_is_an_input(
    executed_outputs: &[Vec<String>],
    inputs: &InputManifest,
    workdir: &Path,
) -> bool {
    executed_outputs
        .iter()
        .all(|outputs| feeds_an_input(outputs, inputs, workdir))
}

/// Whether any of an upstream rule's outputs (or a file below an output
/// directory) is among the consumer's resolved input files.
fn feeds_an_input(outputs: &[String], inputs: &InputManifest, workdir: &Path) -> bool {
    outputs.iter().any(|output| {
        let full = workdir.join(output);
        let relative =
            oxo_flow_core::strip_prefix_normalized(&full, workdir).unwrap_or_else(|| full.clone());
        inputs
            .iter()
            .any(|entry| Path::new(&entry.path).starts_with(&relative))
    })
}
