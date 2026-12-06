//! Checkpoint re-entry (issue #78 P3): static + dynamic hybrid DAG.
//!
//! A `checkpoint = true` rule writes a TOML manifest at runtime declaring new
//! wildcard values (new samples); the engine merges them and re-expands the
//! rule templates — every round is still a static plan, so previews stay
//! deterministic and resumes reconstruct the same plan.

use crate::config::{ExperimentControlPair, SampleGroup, WorkflowConfig};
use crate::error::{OxoFlowError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

/// Hard cap on re-entry rounds: a checkpoint rule that keeps discovering new
/// values past this point is a workflow bug, not an engine feature.
pub const MAX_REENTRY_ROUNDS: u32 = 32;

/// One re-entry contribution recorded in the checkpoint: the values a
/// checkpoint rule added to the plan, so resumes can replay them
/// deterministically (and revoke them when the rule is invalidated).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReentryRecord {
    /// Global re-entry round (1-based) this record was produced in.
    pub round: u32,
    /// The checkpoint rule (instance) that produced it.
    pub rule: String,
    /// Target sample group; `None` = "auto-discovered".
    pub group: Option<String>,
    /// New wildcard values appended (dedup) to the group.
    pub samples: Vec<String>,
    /// New experiment-control pairs appended (dedup by `pair_id`) to the
    /// workflow's pair list (issue #80 item 3).
    #[serde(default)]
    pub pairs: Vec<ExperimentControlPair>,
    /// Dynamic values axes appended to the workflow (e.g. contigs, cluster_ids).
    #[serde(default)]
    pub values: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    reentry: ReentryTable,
}

#[derive(Debug, Deserialize)]
struct ReentryTable {
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    sample: Vec<String>,
    #[serde(default)]
    pairs: Vec<PairEntry>,
    #[serde(default)]
    values: BTreeMap<String, Vec<String>>,
}

/// Manifest mirror of [`ExperimentControlPair`] with the same aliases.
#[derive(Debug, Deserialize)]
struct PairEntry {
    pair_id: String,
    #[serde(alias = "tumor")]
    experiment: String,
    #[serde(default, alias = "normal")]
    control: Option<String>,
    #[serde(default, alias = "tumor_type")]
    experiment_type: Option<String>,
    #[serde(default)]
    metadata: std::collections::HashMap<String, String>,
}

/// A fully parsed re-entry manifest declaring newly discovered samples, pairs, and arbitrary `[[values]]` axes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ReentryManifest {
    pub group: Option<String>,
    pub samples: Vec<String>,
    pub pairs: Vec<ExperimentControlPair>,
    pub values: BTreeMap<String, Vec<String>>,
}

/// Parse a checkpoint re-entry manifest into a structured [`ReentryManifest`].
pub fn parse_manifest(content: &str) -> Result<ReentryManifest> {
    let m: Manifest = toml::from_str(content).map_err(|e| OxoFlowError::Config {
        message: format!("invalid re-entry manifest: {e}"),
    })?;
    let pairs = m
        .reentry
        .pairs
        .into_iter()
        .map(|p| {
            if p.pair_id.trim().is_empty() {
                return Err(OxoFlowError::Config {
                    message: "re-entry pair entry missing 'pair_id'".to_string(),
                });
            }
            if p.experiment.trim().is_empty() {
                return Err(OxoFlowError::Config {
                    message: format!(
                        "re-entry pair '{}' missing 'experiment' (alias: 'tumor')",
                        p.pair_id
                    ),
                });
            }
            Ok(ExperimentControlPair {
                pair_id: p.pair_id,
                experiment: p.experiment,
                control: p.control,
                experiment_type: p.experiment_type,
                metadata: p.metadata,
                // Re-entry pairs come from a saved manifest — the gate was
                // already applied when the manifest was written.
                when: None,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(ReentryManifest {
        group: m.reentry.group,
        samples: m.reentry.sample,
        pairs,
        values: m.reentry.values,
    })
}

/// Merge dynamic values into the workflow configuration (dedup).
fn merge_values(config: &mut WorkflowConfig, values_map: &BTreeMap<String, Vec<String>>) -> usize {
    let mut added_count = 0;
    for (name, new_vals) in values_map {
        if new_vals.is_empty() {
            continue;
        }
        if let Some(existing) = config.values.iter_mut().find(|v| &v.name == name) {
            for v in new_vals {
                if !existing.values.contains(v) {
                    existing.values.push(v.clone());
                    added_count += 1;
                }
            }
        } else {
            added_count += new_vals.len();
            config.values.push(crate::config::ValueGroup {
                name: name.clone(),
                values: new_vals.clone(),
                values_from: None,
            });
        }
    }
    added_count
}

/// Extended re-entry merge supporting dynamic `[[values]]` axes in addition to samples and pairs.
pub fn apply_reentry_ext(
    config: &mut WorkflowConfig,
    group: Option<&str>,
    samples: &[String],
    pairs: &[ExperimentControlPair],
    values: &BTreeMap<String, Vec<String>>,
) -> Result<Vec<String>> {
    let prev: HashSet<String> = config.rules.iter().map(|r| r.name.clone()).collect();
    let group_name = resolve_group_name(config, group)?;
    let mut staged = config.clone();
    let added_samples = merge_samples(&mut staged, &group_name, samples);
    let added_pairs = merge_pairs(&mut staged, pairs)?;
    let added_values = merge_values(&mut staged, values);
    if added_samples.is_empty() && added_pairs.is_empty() && added_values == 0 {
        return Ok(Vec::new());
    }
    reexpand_from_templates(&mut staged).map_err(|e| match e {
        // expand_wildcards already rejects duplicate instance names; add the
        // re-entry context so a colliding pair_id points at its discoverer.
        OxoFlowError::DuplicateRule { name } => OxoFlowError::DuplicateRule {
            name: format!(
                "{name} (E016: a re-entry pair_id or values combination collides with existing instance names)"
            ),
        },
        other => other,
    })?;
    let created = staged
        .rules
        .iter()
        .map(|r| r.name.clone())
        .filter(|n| !prev.contains(n))
        .collect();
    *config = staged;
    Ok(created)
}

/// Merge new samples into the target group and new pairs into the pair
/// list (dedup), then re-expand from the rule templates — one expansion
/// covers both kinds. Returns the names of newly created instances
/// (already in `config.rules`).
///
/// The merge is transactional: it stages on a clone and swaps it in only
/// after the pair merge AND the re-expansion succeeded. Merging in place
/// reported the rule failed (E015 pair conflict, E016 name collision) while
/// the plan already carried the merged samples — a half-merged plan the
/// caller has no way to roll back (audit finding).
pub fn apply_reentry(
    config: &mut WorkflowConfig,
    group: Option<&str>,
    samples: &[String],
    pairs: &[ExperimentControlPair],
) -> Result<Vec<String>> {
    apply_reentry_ext(config, group, samples, pairs, &BTreeMap::new())
}

/// Replay recorded re-entries whose checkpoint rule still stands, then
/// re-expand from templates. Records for invalidated rules are revoked:
/// their samples and pairs are not merged, so their instances disappear
/// from the plan until the rule re-runs and re-records.
pub fn replay_valid_reentries(
    config: &mut WorkflowConfig,
    records: &[ReentryRecord],
    valid_rules: &HashSet<String>,
) -> Result<Vec<ReentryRecord>> {
    // Staged like `apply_reentry`: a conflicting record must not leave the
    // earlier records' samples merged into a plan whose replay failed.
    let mut staged = config.clone();
    let mut replayed = Vec::new();
    for rec in records {
        if valid_rules.contains(&rec.rule) {
            let group_name = resolve_group_name(&staged, rec.group.as_deref())?;
            merge_samples(&mut staged, &group_name, &rec.samples);
            merge_pairs(&mut staged, &rec.pairs)?;
            merge_values(&mut staged, &rec.values);
            replayed.push(rec.clone());
        }
    }
    reexpand_from_templates(&mut staged)?;
    *config = staged;
    Ok(replayed)
}

/// Append new pairs (dedup by `pair_id`). A known `pair_id` with different
/// content is a conflict — silently superseding it would corrupt already-run
/// pair outputs (E015).
fn merge_pairs(
    config: &mut WorkflowConfig,
    pairs: &[ExperimentControlPair],
) -> Result<Vec<String>> {
    let mut added = Vec::new();
    for pair in pairs {
        match config.pairs.iter().find(|p| p.pair_id == pair.pair_id) {
            None => {
                config.pairs.push(pair.clone());
                added.push(pair.pair_id.clone());
            }
            Some(existing) if existing == pair => {}
            Some(_) => {
                return Err(OxoFlowError::Config {
                    message: format!(
                        "E015: re-entry pair '{}' conflicts with an existing pair of the same \
                         pair_id (same id, different content)",
                        pair.pair_id
                    ),
                });
            }
        }
    }
    Ok(added)
}

/// The target group for a re-entry: the manifest's explicit group, else the
/// workflow's first (primary) sample group, else "auto-discovered".
///
/// Only the explicit group is user-controlled input (a checkpoint manifest's
/// `[reentry] group = "..."` or a re-entry record) — a group named like the
/// engine's discovery group would reopen the #895 hole (pair-exemption
/// bypass + instance-name collisions). The fallbacks cannot collide: the
/// declaration gates (#895) already reject reserved names at parse time, and
/// the "auto-discovered" fallback is the engine's own.
fn resolve_group_name(config: &WorkflowConfig, group: Option<&str>) -> Result<String> {
    match group {
        Some(g) if g == crate::config::AUTO_DISCOVERED_GROUP_NAME => {
            Err(OxoFlowError::Validation {
                message: format!(
                    "re-entry group name '{g}' is reserved — the engine uses it for \
                 sample_pattern discovery results"
                ),
                rule: None,
                suggestion: Some(
                    "use a different group name in the re-entry manifest \
                 (e.g. a cohort- or condition-specific name)"
                        .to_string(),
                ),
            })
        }
        Some(g) => Ok(g.to_string()),
        None => Ok(config
            .sample_groups
            .first()
            .map(|g| g.name.clone())
            .unwrap_or_else(|| crate::config::AUTO_DISCOVERED_GROUP_NAME.to_string())),
    }
}

/// Re-expand from the preserved rule templates. The expansion is
/// deterministic: existing instances regenerate with identical names, so
/// only genuinely new combos produce new instances.
fn reexpand_from_templates(config: &mut WorkflowConfig) -> Result<()> {
    if config.rule_templates.is_empty() {
        return Err(OxoFlowError::Config {
            message: "re-entry requires rule templates (expand_wildcards must run first)"
                .to_string(),
        });
    }
    config.rules = config.rule_templates.clone();
    // The swap leaves the OPT-09 name index stale until `expand_wildcards`
    // re-assigns `rules` at its end; rebuild immediately so no window (and
    // no debug-mode drift) exists between the two.
    config.rebuild_rule_index();
    config.expand_wildcards()?;
    // Runtime-instantiated `output_pattern` consumers live only in
    // `config.rules` (plan-time expansion defers them to
    // `pending_output_pattern`), so rebuilding `rules` from the templates
    // dropped them. The scheduler still holds their names in
    // statuses/order, and the rebuilt DAG no longer contains them — the next
    // `ready_rules` call then aborts with `RuleNotFound`, or a dependent
    // loses its edge. `expand_wildcards` rebuilds the pending set and the
    // persisted discovery domains are still present, so re-instantiating
    // here reproduces the same instances (idempotent by design).
    config.expand_output_pattern_consumers()?;
    Ok(())
}

fn merge_samples(config: &mut WorkflowConfig, group_name: &str, samples: &[String]) -> Vec<String> {
    // A pairs-only re-entry (no samples) must not leave an empty sample
    // group behind — the group is created only when it receives one
    // (audit finding).
    if samples.is_empty() {
        return Vec::new();
    }
    let group = match config
        .sample_groups
        .iter_mut()
        .find(|g| g.name == group_name)
    {
        Some(g) => g,
        None => {
            config.sample_groups.push(SampleGroup {
                name: group_name.to_string(),
                samples: Vec::new(),
                metadata: Default::default(),
            });
            config.sample_groups.last_mut().expect("just pushed")
        }
    };
    let mut added = Vec::new();
    for s in samples {
        if !group.samples.contains(s) {
            group.samples.push(s.clone());
            added.push(s.clone());
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkflowConfig;

    fn write_wf(dir: &std::path::Path, samples: &[&str]) -> std::path::PathBuf {
        let toml = format!(
            r#"
            [workflow]
            name = "reentry-test"
            [[sample_groups]]
            name = "batch"
            samples = {samples:?}
            [[rules]]
            name = "discover"
            shell = "echo discover > discover.done"
            output = ["discover.done"]
            checkpoint = true
            checkpoint_manifest = "discover.toml"
            [[rules]]
            name = "analyze"
            input = ["discover.done"]
            output = ["out/{{sample}}.txt"]
            shell = "touch out/{{sample}}.txt"
        "#,
        );
        let path = dir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        path
    }

    fn write_pairs_wf(dir: &std::path::Path, pairs: &[(&str, &str)]) -> std::path::PathBuf {
        let pair_lines = pairs
            .iter()
            .map(|(t, n)| {
                format!(
                    "pair_id = \"CASE_{t}\"\nexperiment = \"{t}\"\ncontrol = \"{n}\"",
                    t = t,
                    n = n
                )
            })
            .collect::<Vec<_>>()
            .join("\n[[pairs]]\n");
        let toml = format!(
            r#"
            [workflow]
            name = "reentry-pairs-test"
            [[pairs]]
            {pair_lines}
            [[rules]]
            name = "discover"
            shell = "echo discover > discover.done"
            output = ["discover.done"]
            checkpoint = true
            checkpoint_manifest = "discover.toml"
            [[rules]]
            name = "call"
            input = ["discover.done"]
            output = ["out/{{pair_id}}.txt"]
            shell = "echo {{pair_id}} > out/{{pair_id}}.txt"
        "#,
        );
        let path = dir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        path
    }

    fn wf_config(dir: &std::path::Path, samples: &[&str]) -> WorkflowConfig {
        let mut config = WorkflowConfig::from_file(&write_wf(dir, samples)).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        config
    }

    fn pairs_config(dir: &std::path::Path) -> WorkflowConfig {
        let mut config = WorkflowConfig::from_file(&write_pairs_wf(dir, &[("T1", "N1")])).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        config
    }

    fn pair(pair_id: &str, experiment: &str, control: &str) -> ExperimentControlPair {
        ExperimentControlPair {
            pair_id: pair_id.into(),
            experiment: experiment.into(),
            control: Some(control.into()),
            experiment_type: None,
            metadata: Default::default(),
            when: None,
        }
    }

    fn write_output_pattern_wf(dir: &std::path::Path) -> std::path::PathBuf {
        // `{part}` has no plan-time binding source, so the producer keeps its
        // output_pattern and the consumer defers to runtime discovery.
        let toml = r#"
            [workflow]
            name = "reentry-pattern"

            [[rules]]
            name = "producer"
            shell = "mkdir -p results && touch results/{part}.txt"
            output_pattern = "results/{part}.txt"
            checkpoint = true
            checkpoint_manifest = "producer.toml"

            [[rules]]
            name = "consumer"
            input = ["results/{part}.txt"]
            output = ["out/{part}.txt"]
            shell = "touch out/{part}.txt"
        "#;
        let path = dir.join("pattern.oxoflow");
        std::fs::write(&path, toml).unwrap();
        path
    }

    #[test]
    fn apply_reentry_keeps_runtime_output_pattern_consumers() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = WorkflowConfig::from_file(&write_output_pattern_wf(dir.path())).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();

        // What `run` does once the producer's instances have completed: the
        // discovery domain is contributed, then the deferred consumer is
        // instantiated.
        let mut combo = crate::wildcard::WildcardValues::new();
        combo.insert("part".to_string(), "A".to_string());
        assert_eq!(
            config.contribute_output_pattern_domain("producer", vec![combo]),
            1
        );
        let created = config.expand_output_pattern_consumers().unwrap();
        // The producer is deferred too (its only binding source is the
        // runtime domain), so one pass instantiates both.
        assert_eq!(
            created,
            vec!["producer_A".to_string(), "consumer_A".to_string()],
            "both instances must materialize"
        );
        let consumer = "consumer_A".to_string();

        // Re-entry rebuilds `rules` from the templates. The runtime instance
        // must survive: the scheduler still holds its status, and a rebuilt
        // DAG without it aborts the run with RuleNotFound.
        apply_reentry(&mut config, None, &["S2".into()], &[]).unwrap();
        assert!(
            config.rules.iter().any(|r| r.name == consumer),
            "runtime consumer {consumer} dropped by re-entry: {:?}",
            config.rules.iter().map(|r| &r.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn apply_reentry_adds_only_new_instances() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = wf_config(dir.path(), &["S1"]);
        let before: Vec<String> = config.rules.iter().map(|r| r.name.clone()).collect();
        let new = apply_reentry(&mut config, None, &["S2".into(), "S1".into()], &[]).unwrap();
        assert_eq!(new, vec!["analyze_batch_S2".to_string()]);
        assert!(
            before
                .iter()
                .all(|n| config.rules.iter().any(|r| &r.name == n))
        );
    }

    #[test]
    fn apply_reentry_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = wf_config(dir.path(), &["S1"]);
        let _ = apply_reentry(&mut config, None, &["S2".to_string()], &[]).unwrap();
        let second = apply_reentry(&mut config, None, &["S2".to_string()], &[]).unwrap();
        assert!(second.is_empty());
    }

    #[test]
    fn apply_reentry_unknown_group_creates_group() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = wf_config(dir.path(), &["S1"]);
        let new = apply_reentry(&mut config, Some("late"), &["S9".to_string()], &[]).unwrap();
        assert_eq!(new, vec!["analyze_late_S9".to_string()]);
    }

    #[test]
    fn apply_reentry_rejects_explicit_reserved_group_but_keeps_fallback() {
        let dir = tempfile::tempdir().unwrap();

        // An explicit "auto-discovered" group (user-controlled manifest /
        // record input) reopens the #895 hole — rejected outright.
        let mut config = wf_config(dir.path(), &["S1"]);
        let err = apply_reentry(
            &mut config,
            Some(crate::config::AUTO_DISCOVERED_GROUP_NAME),
            &["S9".to_string()],
            &[],
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("reserved"),
            "unexpected error: {err}"
        );
        assert!(
            !config
                .sample_groups
                .iter()
                .any(|g| g.name == crate::config::AUTO_DISCOVERED_GROUP_NAME),
            "reserved group must not be created"
        );

        // A groups-less workflow's re-entry still lands in the engine's
        // fallback group — that name is engine-chosen, not user-smuggled.
        // (The pairs-only `call` rule fans out over {pair_id}, so no
        // instances are created; the group itself is the observable.)
        let mut config = pairs_config(dir.path());
        apply_reentry(&mut config, None, &["S2".to_string()], &[]).unwrap();
        assert!(
            config.sample_groups.iter().any(|g| {
                g.name == crate::config::AUTO_DISCOVERED_GROUP_NAME
                    && g.samples.contains(&"S2".to_string())
            }),
            "fallback group must still be created: {:?}",
            config.sample_groups
        );
    }

    #[test]
    fn replay_reentries_only_keeps_valid_records() {
        let dir = tempfile::tempdir().unwrap();
        let records = vec![ReentryRecord {
            round: 1,
            rule: "discover".to_string(),
            group: Some("batch".to_string()),
            samples: vec!["S2".to_string()],
            pairs: vec![],
            values: Default::default(),
        }];

        // Revoked: checkpoint rule invalid → no S2 instance.
        let mut config = wf_config(dir.path(), &["S1"]);
        let replayed = replay_valid_reentries(&mut config, &records, &HashSet::new()).unwrap();
        assert!(replayed.is_empty());
        assert!(!config.rules.iter().any(|r| r.name == "analyze_batch_S2"));

        // Valid: checkpoint rule stands → S2 instance present.
        let mut config = wf_config(dir.path(), &["S1"]);
        let valid: HashSet<String> = ["discover".to_string()].into_iter().collect();
        let replayed = replay_valid_reentries(&mut config, &records, &valid).unwrap();
        assert_eq!(replayed, records);
        assert!(config.rules.iter().any(|r| r.name == "analyze_batch_S2"));
    }

    #[test]
    fn parse_manifest_shapes() {
        let m1 = parse_manifest("[reentry]\nsample = [\"S4\"]\n").unwrap();
        assert_eq!(m1.group, None);
        assert_eq!(m1.samples, vec!["S4".to_string()]);
        assert!(m1.pairs.is_empty());
        assert!(m1.values.is_empty());

        let m2 = parse_manifest("[reentry]\ngroup = \"g\"\nsample = [\"S4\",\"S5\"]\n").unwrap();
        assert_eq!(m2.group.as_deref(), Some("g"));
        assert_eq!(m2.samples, vec!["S4".to_string(), "S5".to_string()]);

        let m3 = parse_manifest("[reentry]\nsample = []\n").unwrap();
        assert!(m3.samples.is_empty());
        assert!(parse_manifest("no reentry table").is_err());
        assert!(parse_manifest("[other]\nx = 1\n").is_err());
    }

    // ── pairs (issue #80 item 3) ────────────────────────────────────────

    #[test]
    fn parse_manifest_reads_pairs_entries() {
        let m = parse_manifest(
            r#"[reentry]
sample = ["S4"]
pairs = [
  { pair_id = "CASE_007", tumor = "T7", normal = "N7", tumor_type = "tumor", metadata = { assay = "wes" } },
]"#,
        )
        .unwrap();
        assert_eq!(m.group, None);
        assert_eq!(m.samples, vec!["S4".to_string()]);
        assert_eq!(m.pairs.len(), 1);
        assert_eq!(m.pairs[0].pair_id, "CASE_007");
        assert_eq!(m.pairs[0].experiment, "T7");
        assert_eq!(m.pairs[0].control.as_deref(), Some("N7"));
        assert_eq!(m.pairs[0].experiment_type.as_deref(), Some("tumor"));
        assert_eq!(
            m.pairs[0].metadata.get("assay").map(String::as_str),
            Some("wes")
        );
    }

    #[test]
    fn parse_manifest_pair_validation_errors() {
        let err = parse_manifest("[reentry]\npairs = [{ experiment = \"T1\" }]\n").unwrap_err();
        assert!(err.to_string().contains("pair_id"), "{err}");
        let err = parse_manifest("[reentry]\npairs = [{ pair_id = \"P\" }]\n").unwrap_err();
        assert!(err.to_string().contains("experiment"), "{err}");
    }

    #[test]
    fn apply_reentry_pairs_adds_only_new_instances() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = pairs_config(dir.path());
        assert!(config.rules.iter().any(|r| r.name == "call_CASE_T1"));

        let new = apply_reentry(&mut config, None, &[], &[pair("CASE_T2", "T2", "N2")]).unwrap();
        assert_eq!(new, vec!["call_CASE_T2".to_string()]);
        assert!(config.rules.iter().any(|r| r.name == "call_CASE_T1"));
    }

    #[test]
    fn apply_reentry_pairs_same_id_same_content_is_noop() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = pairs_config(dir.path());
        let new = apply_reentry(&mut config, None, &[], &[pair("CASE_T1", "T1", "N1")]).unwrap();
        assert!(new.is_empty());
    }

    #[test]
    fn apply_reentry_pairs_conflicting_pair_id_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = pairs_config(dir.path());
        let err =
            apply_reentry(&mut config, None, &[], &[pair("CASE_T1", "T1", "OTHER")]).unwrap_err();
        assert!(err.to_string().contains("E015"), "{err}");
    }

    #[test]
    fn apply_reentry_pairs_conflict_leaves_plan_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = pairs_config(dir.path());
        let rules_before: Vec<String> = config.rules.iter().map(|r| r.name.clone()).collect();
        let groups_before = config.sample_groups.clone();
        // The sample used to merge before the conflicting pair was
        // validated — the failed re-entry left a half-merged plan.
        let err = apply_reentry(
            &mut config,
            None,
            &["S2".to_string()],
            &[pair("CASE_T1", "T1", "OTHER")],
        )
        .unwrap_err();
        assert!(err.to_string().contains("E015"), "{err}");
        assert_eq!(
            config
                .rules
                .iter()
                .map(|r| r.name.clone())
                .collect::<Vec<_>>(),
            rules_before
        );
        assert_eq!(
            config.sample_groups, groups_before,
            "the failed re-entry must not half-merge samples"
        );
        assert_eq!(config.pairs.len(), 1, "the existing pair is untouched");
    }

    #[test]
    fn pairs_only_reentry_creates_no_sample_group() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = pairs_config(dir.path());
        let new = apply_reentry(&mut config, None, &[], &[pair("CASE_T2", "T2", "N2")]).unwrap();
        assert_eq!(new, vec!["call_CASE_T2".to_string()]);
        assert!(
            config.sample_groups.is_empty(),
            "a pairs-only re-entry must not leave an empty sample group: {:?}",
            config.sample_groups
        );
    }

    #[test]
    fn replay_reentries_pairs_valid_and_revoked() {
        let dir = tempfile::tempdir().unwrap();
        let records = vec![ReentryRecord {
            round: 1,
            rule: "discover".to_string(),
            group: None,
            samples: vec![],
            pairs: vec![pair("CASE_T2", "T2", "N2")],
            values: Default::default(),
        }];

        // Revoked → no new pair instance.
        let mut config = pairs_config(dir.path());
        let replayed = replay_valid_reentries(&mut config, &records, &HashSet::new()).unwrap();
        assert!(replayed.is_empty());
        assert!(!config.rules.iter().any(|r| r.name == "call_CASE_T2"));

        // Valid → pair instance present, existing ones untouched.
        let mut config = pairs_config(dir.path());
        let valid: HashSet<String> = ["discover".to_string()].into_iter().collect();
        let replayed = replay_valid_reentries(&mut config, &records, &valid).unwrap();
        assert_eq!(replayed, records);
        assert!(config.rules.iter().any(|r| r.name == "call_CASE_T2"));
        assert!(config.rules.iter().any(|r| r.name == "call_CASE_T1"));
    }

    #[test]
    fn apply_reentry_mixed_samples_and_pairs_in_one_round() {
        let dir = tempfile::tempdir().unwrap();
        // A workflow with BOTH a sample group and pairs: one re-entry adds
        // one of each in the same round.
        let toml = r#"
            [workflow]
            name = "mixed"
            [[sample_groups]]
            name = "batch"
            samples = ["S1"]
            [[pairs]]
            pair_id = "CASE_T1"
            experiment = "T1"
            control = "N1"
            [[rules]]
            name = "discover"
            shell = "echo discover > discover.done"
            output = ["discover.done"]
            checkpoint = true
            checkpoint_manifest = "discover.toml"
            [[rules]]
            name = "a"
            input = ["discover.done"]
            output = ["out/{{sample}}.txt"]
            shell = "touch out/{{sample}}.txt"
            [[rules]]
            name = "b"
            input = ["discover.done"]
            output = ["outb/{{pair_id}}.txt"]
            shell = "touch outb/{{pair_id}}.txt"
        "#;
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();

        let new = apply_reentry(
            &mut config,
            None,
            &["S2".to_string()],
            &[pair("CASE_T2", "T2", "N2")],
        )
        .unwrap();
        assert_eq!(new, vec!["a_batch_S2".to_string(), "b_CASE_T2".to_string()]);
    }

    #[test]
    fn apply_reentry_keeps_rule_index_consistent() {
        // OPT-09 (issue #1520): the template restore swaps `rules` BEFORE
        // re-expansion; the name index must stay consistent across the
        // whole re-entry so every surviving and every new instance
        // resolves through the O(1) path, never a drifted map.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
            [workflow]
            name = "idx"
            [[sample_groups]]
            name = "batch"
            samples = ["S1"]
            [[rules]]
            name = "discover"
            shell = "echo discover > discover.done"
            output = ["discover.done"]
            checkpoint = true
            checkpoint_manifest = "discover.toml"
            [[rules]]
            name = "a"
            input = ["discover.done"]
            output = ["out/{{sample}}.txt"]
            shell = "touch out/{{sample}}.txt"
        "#;
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();

        apply_reentry(&mut config, None, &["S2".to_string()], &[]).unwrap();

        assert_eq!(
            config.rule_index.len(),
            config.rules.len(),
            "re-entry must leave the OPT-09 index consistent"
        );
        for name in config.rules.iter().map(|r| r.name.clone()) {
            let resolved = config
                .get_rule(&name)
                .unwrap_or_else(|| panic!("get_rule('{name}') must resolve after re-entry"));
            assert_eq!(resolved.name, name);
        }
    }

    #[test]
    fn reentry_record_pairs_roundtrip_and_legacy_load() {
        let rec = ReentryRecord {
            round: 2,
            rule: "discover".into(),
            group: None,
            samples: vec![],
            pairs: vec![pair("CASE_T2", "T2", "N2")],
            values: Default::default(),
        };
        let json = serde_json::to_string(&rec).unwrap();
        let back: ReentryRecord = serde_json::from_str(&json).unwrap();
        assert_eq!(back, rec);

        // Legacy checkpoint JSON without the `pairs` key still loads.
        let legacy = r#"{"round":1,"rule":"discover","group":null,"samples":["S2"]}"#;
        let back: ReentryRecord = serde_json::from_str(legacy).unwrap();
        assert_eq!(back.pairs, vec![]);
        assert_eq!(back.values, BTreeMap::new());
        assert_eq!(back.samples, vec!["S2".to_string()]);
    }

    #[test]
    fn apply_reentry_dynamic_values_expansion() {
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
            [workflow]
            name = "reentry-values-test"

            [[values]]
            name = "contig"
            values = ["chr1"]

            [[rules]]
            name = "discover"
            shell = "echo"
            output = ["discover.done"]
            checkpoint = true
            checkpoint_manifest = "discover.toml"

            [[rules]]
            name = "call_contig"
            input = ["discover.done"]
            output = ["calls/{contig}.vcf"]
            shell = "echo {contig} > calls/{contig}.vcf"
        "#;
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        assert_eq!(
            config
                .rules
                .iter()
                .filter(|r| r.name.starts_with("call_contig"))
                .count(),
            1
        );

        let manifest_content = r#"
            [reentry.values]
            contig = ["chr1", "chr2", "chrX"]
        "#;
        let manifest = parse_manifest(manifest_content).unwrap();
        let new_names = apply_reentry_ext(
            &mut config,
            None,
            &manifest.samples,
            &manifest.pairs,
            &manifest.values,
        )
        .unwrap();
        assert_eq!(new_names.len(), 2);
        assert!(new_names.iter().any(|n| n.contains("chr2")));
        assert!(new_names.iter().any(|n| n.contains("chrX")));
        assert_eq!(
            config
                .rules
                .iter()
                .filter(|r| r.name.starts_with("call_contig"))
                .count(),
            3
        );
    }
}
