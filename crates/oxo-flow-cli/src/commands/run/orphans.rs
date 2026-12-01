//! Orphaned `sample_pattern` completion reporting (issue #1486 A2).
//!
//! The `sample_pattern` discovery domain is re-derived from disk on every
//! plan. When a sample file disappears, its instance drops out of the plan
//! while the checkpoint keeps claiming it completed and its output stays on
//! disk — `dry-run`/`status` used to report nothing, so a stale artifact
//! read as up to date. The checkpoint now persists the discovered domain
//! (`CheckpointState::sample_pattern_domains`); this module compares it with
//! the CURRENT discovery plus the current plan and names every orphaned
//! instance. Outputs are reported, never deleted: restoring the sample file
//! re-admits it, and a changed input invalidates + re-executes the rule
//! through the existing input-manifest machinery (self-healing).

use super::*;
use oxo_flow_core::config::AUTO_DISCOVERED_GROUP_NAME;
use oxo_flow_core::wildcard::WildcardValues;

/// The workflow's declared `sample_pattern` plus the samples the parser
/// discovered from it on this invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SamplePatternDiscovery {
    /// The declared pattern exactly as written in `[workflow]` — the key the
    /// persisted domain is recorded under, so a workflow edit that changes
    /// the pattern is never mistaken for a vanished sample.
    pub pattern: String,
    /// Discovered sample values, sorted and deduped. Empty when the scan
    /// matched no files (the engine logs that separately).
    pub samples: Vec<String>,
}

impl SamplePatternDiscovery {
    /// Canonical `{"sample": …}` combos for the persisted domain form, the
    /// same shape `output_pattern_domains` records.
    pub(crate) fn combos(&self) -> Vec<WildcardValues> {
        self.samples
            .iter()
            .map(|sample| {
                let mut combo = WildcardValues::new();
                combo.insert("sample".to_string(), sample.clone());
                combo
            })
            .collect()
    }
}

/// One checkpoint completion record whose sample vanished from the current
/// `sample_pattern` discovery domain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OrphanedCompletion {
    /// The completed instance name (`{rule}_auto-discovered_{sample}`).
    pub rule: String,
    pub sample: String,
    /// The declared `sample_pattern` the sample was discovered by.
    pub pattern: String,
    /// Recorded declared-output paths from the checkpoint's output manifest;
    /// empty for checkpoints written before manifests existed.
    pub outputs: Vec<String>,
}

/// The current `sample_pattern` discovery domain, or `None` when the
/// workflow declares no `sample_pattern`. Must be called on the config
/// BEFORE `--samples` filtering/pruning mutates `sample_groups` — the
/// discovery domain describes the disk scan, not this invocation's subset.
pub(crate) fn sample_pattern_discovery(config: &WorkflowConfig) -> Option<SamplePatternDiscovery> {
    let pattern = config.workflow.sample_pattern.clone()?;
    let mut samples: Vec<String> = config
        .sample_groups
        .iter()
        .find(|group| group.name == AUTO_DISCOVERED_GROUP_NAME)
        .map(|group| group.samples.clone())
        .unwrap_or_default();
    samples.sort_unstable();
    samples.dedup();
    Some(SamplePatternDiscovery { pattern, samples })
}

/// The full-plan membership test for a built DAG: does this instance still
/// execute? `None` when the DAG cannot be topologically ordered (it was
/// cycle-checked at construction, so this is unreachable in practice) —
/// callers then skip the orphan report rather than label preserved work
/// orphaned on an unknown plan.
pub(crate) fn full_plan_membership(dag: &WorkflowDag) -> Option<impl Fn(&str) -> bool + '_> {
    match dag.execution_order() {
        Ok(order) => {
            let instances: std::collections::HashSet<String> = order.into_iter().collect();
            Some(move |name: &str| instances.contains(name))
        }
        Err(error) => {
            tracing::warn!(
                error = %error,
                "cannot enumerate the full plan for orphaned-completion detection"
            );
            None
        }
    }
}

/// Completed instances the current plan no longer contains because their
/// discovered sample is gone from the `sample_pattern` domain (issue #1486
/// A2). `in_current_plan` is the caller's full-plan membership test — a
/// completed instance still planned (e.g. re-admitted through another
/// fan-out source) is not orphaned, and a targeted/`--samples` subset run
/// must not report rules the full plan preserves.
///
/// Deterministic order: samples sorted, then completed instance names
/// (`completed_rules` is a `BTreeSet`).
pub(crate) fn find_orphaned_completions(
    state: &CheckpointState,
    discovery: Option<&SamplePatternDiscovery>,
    in_current_plan: impl Fn(&str) -> bool,
) -> Vec<OrphanedCompletion> {
    let Some(discovery) = discovery else {
        return Vec::new();
    };
    let Some(stored) = state.sample_pattern_domains.get(&discovery.pattern) else {
        return Vec::new();
    };
    let current: std::collections::BTreeSet<&str> =
        discovery.samples.iter().map(String::as_str).collect();
    let mut orphans = Vec::new();
    let mut vanished: Vec<&str> = stored
        .iter()
        .filter_map(|combo| combo.get("sample").map(String::as_str))
        .filter(|sample| !current.contains(sample))
        .collect();
    vanished.sort_unstable();
    vanished.dedup();
    for sample in vanished {
        // Discovery fan-out names its instances `{rule}_{group}_{sample}`,
        // and the group name is engine-reserved (a user-declared group with
        // it is rejected), so the suffix identifies the sample. Suffix
        // matching also covers rules that additionally fan out over
        // `[[values]]` (`{rule}_{value}…_auto-discovered_{sample}`).
        //
        // The name heuristic is deliberate and double-guarded: a candidate
        // must still be CLAIMED by the checkpoint as completed (failed and
        // never-run instances are never reported) and must be ABSENT from
        // the full current plan (a live instance is never mislabeled), so
        // every report is a genuine completed-to-orphaned transition.
        let suffix = format!("_{AUTO_DISCOVERED_GROUP_NAME}_{sample}");
        for rule in &state.completed_rules {
            if !rule.ends_with(&suffix) || in_current_plan(rule) {
                continue;
            }
            let outputs = state
                .output_manifests
                .get(rule)
                .map(|manifest| manifest.iter().map(|entry| entry.path.clone()).collect())
                .unwrap_or_default();
            orphans.push(OrphanedCompletion {
                rule: rule.clone(),
                sample: sample.to_string(),
                pattern: discovery.pattern.clone(),
                outputs,
            });
        }
    }
    orphans
}

/// Narrate orphaned completions on the console (and the run log when one is
/// attached). Deliberately explicit that nothing was deleted: the report is
/// informational, and the stale output stays for the user to inspect.
pub(crate) fn narrate_orphaned_completions(
    orphans: &[OrphanedCompletion],
    run_log: Option<&SharedRunLog>,
) {
    if orphans.is_empty() {
        return;
    }
    let pattern = &orphans[0].pattern;
    diagnostic_narrate(
        format_args!(
            "{} {} completed with sample_pattern '{}' whose sample file is no longer \
             discovered — the checkpoint still claims {} as complete, but {} not in the \
             current plan; recorded outputs are left on disk (never deleted automatically):",
            "Warning:".bold().yellow(),
            oxo_flow_core::plural(orphans.len(), "instance", "instances"),
            pattern,
            if orphans.len() == 1 { "it" } else { "them" },
            if orphans.len() == 1 {
                "it is"
            } else {
                "they are"
            },
        ),
        run_log,
    );
    for orphan in orphans {
        let outputs = if orphan.outputs.is_empty() {
            "recorded output path unknown".to_string()
        } else {
            format!("recorded output: {}", orphan.outputs.join(", "))
        };
        diagnostic_narrate(
            format_args!(
                "  {} {} — sample '{}' is gone from the discovery domain ({})",
                "⚠".yellow(),
                orphan.rule,
                orphan.sample,
                outputs
            ),
            run_log,
        );
    }
    diagnostic_narrate(
        format_args!(
            "  hint: restore the sample file to re-admit it (a changed input re-executes the \
             rule); if the sample is retired, remove the stale output and completion record"
        ),
        run_log,
    );
}

/// The stable, additive JSON form used by `status --json` / `dry-run --json`:
/// one object per orphaned instance, key order pinned by construction.
pub(crate) fn orphaned_completions_json(orphans: &[OrphanedCompletion]) -> serde_json::Value {
    serde_json::Value::Array(
        orphans
            .iter()
            .map(|orphan| {
                serde_json::json!({
                    "rule": orphan.rule,
                    "sample": orphan.sample,
                    "pattern": orphan.pattern,
                    "outputs": orphan.outputs,
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxo_flow_core::executor::checkpoint::{CheckpointState, OutputManifestEntry};

    fn discovery(pattern: &str, samples: &[&str]) -> SamplePatternDiscovery {
        SamplePatternDiscovery {
            pattern: pattern.to_string(),
            samples: samples.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn completed(state: &mut CheckpointState, rule: &str, outputs: &[&str]) {
        state.completed_rules.insert(rule.to_string());
        state.output_manifests.insert(
            rule.to_string(),
            outputs
                .iter()
                .map(|path| OutputManifestEntry {
                    path: path.to_string(),
                    size: 1,
                    sha256: None,
                })
                .collect(),
        );
    }

    #[test]
    fn vanished_sample_is_reported_with_recorded_outputs() {
        let mut state = CheckpointState::new();
        state.record_sample_pattern_domain(
            "data/{sample}.txt",
            discovery("data/{sample}.txt", &["a", "b", "c"]).combos(),
        );
        completed(&mut state, "count_auto-discovered_a", &["res/a.count"]);
        completed(&mut state, "count_auto-discovered_b", &["res/b.count"]);
        completed(&mut state, "count_auto-discovered_c", &["res/c.count"]);

        let orphans = find_orphaned_completions(
            &state,
            Some(&discovery("data/{sample}.txt", &["a", "c"])),
            |_| false,
        );
        assert_eq!(orphans.len(), 1);
        assert_eq!(orphans[0].rule, "count_auto-discovered_b");
        assert_eq!(orphans[0].sample, "b");
        assert_eq!(orphans[0].pattern, "data/{sample}.txt");
        assert_eq!(orphans[0].outputs, vec!["res/b.count".to_string()]);
    }

    #[test]
    fn unchanged_domain_or_pattern_emits_nothing() {
        let mut state = CheckpointState::new();
        state.record_sample_pattern_domain(
            "data/{sample}.txt",
            discovery("data/{sample}.txt", &["a", "b"]).combos(),
        );
        completed(&mut state, "count_auto-discovered_a", &["res/a.count"]);
        completed(&mut state, "count_auto-discovered_b", &["res/b.count"]);
        // Restored domain: nothing vanished.
        assert!(
            find_orphaned_completions(
                &state,
                Some(&discovery("data/{sample}.txt", &["a", "b"])),
                |_| false
            )
            .is_empty()
        );
        // A different declared pattern is a workflow edit, not a vanished sample.
        assert!(
            find_orphaned_completions(
                &state,
                Some(&discovery("other/{sample}.txt", &["a"])),
                |_| false
            )
            .is_empty()
        );
        // No sample_pattern declared at all.
        assert!(find_orphaned_completions(&state, None, |_| false).is_empty());
        // No recorded domain (legacy checkpoint).
        let legacy = CheckpointState::new();
        assert!(
            find_orphaned_completions(&legacy, Some(&discovery("data/{sample}.txt", &[])), |_| {
                false
            })
            .is_empty()
        );
    }

    #[test]
    fn rule_still_in_plan_is_not_orphaned() {
        let mut state = CheckpointState::new();
        state.record_sample_pattern_domain(
            "data/{sample}.txt",
            discovery("data/{sample}.txt", &["a", "b"]).combos(),
        );
        completed(&mut state, "count_auto-discovered_b", &["res/b.count"]);
        // The instance is somehow still planned (another fan-out source
        // spelled the same name) — it is not orphaned.
        assert!(
            find_orphaned_completions(
                &state,
                Some(&discovery("data/{sample}.txt", &["a"])),
                |rule| rule == "count_auto-discovered_b"
            )
            .is_empty()
        );
    }

    #[test]
    fn json_shape_is_stable_and_key_ordered() {
        let orphans = vec![OrphanedCompletion {
            rule: "count_auto-discovered_b".to_string(),
            sample: "b".to_string(),
            pattern: "data/{sample}.txt".to_string(),
            outputs: vec!["res/b.count".to_string()],
        }];
        assert_eq!(
            orphaned_completions_json(&orphans),
            serde_json::json!([{
                "rule": "count_auto-discovered_b",
                "sample": "b",
                "pattern": "data/{sample}.txt",
                "outputs": ["res/b.count"],
            }])
        );
        assert_eq!(
            orphaned_completions_json(&[]),
            serde_json::Value::Array(Vec::new())
        );
    }
}
