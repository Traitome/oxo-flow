//! Cluster-only plan gates shared by every cluster-routed surface (issue
//! #1659): `run --profile`, `cluster submit` (including `--dry-run`), and
//! `dry-run --profile` when the profile routes to a cluster.
//!
//! The three directives below are implemented on the local executor only.
//! Every cluster-routed path must refuse a plan carrying them with the SAME
//! actionable message instead of silently ignoring or dishonoring the
//! directive. One definition here keeps the surfaces from drifting.

use anyhow::Result;
use oxo_flow_core::rule::Rule;

/// A directive the local executor honors but no cluster path can.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClusterPlanDirective {
    /// `checkpoint = true`: runtime re-entry is local-executor-only; the
    /// cluster driver would silently skip dynamically discovered instances.
    CheckpointReentry,
    /// `localrule = true`: a rule pinned to this machine cannot be submitted;
    /// skipping it would unblock dependents whose outputs never materialize.
    LocalRule,
    /// `scratch = true`: per-instance scratch isolation does not exist on the
    /// cluster path, so fixed-filename tools would collide in the shared
    /// workdir.
    Scratch,
}

impl ClusterPlanDirective {
    /// Stable evaluation order: checkpoint re-entry, localrule, scratch —
    /// the historical `run --profile` gate order.
    pub(crate) const ALL: [Self; 3] = [Self::CheckpointReentry, Self::LocalRule, Self::Scratch];

    /// Stable machine code for the `blocked` entry (dry-run `--json`).
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::CheckpointReentry => "CLUSTER_CHECKPOINT_REENTRY",
            Self::LocalRule => "CLUSTER_LOCALRULE",
            Self::Scratch => "CLUSTER_SCRATCH",
        }
    }

    /// Stable machine kind shared by all cluster plan-gate blockers.
    pub(crate) fn kind(self) -> &'static str {
        "cluster_plan_gate"
    }

    /// The directive text an operator would edit in the workflow.
    pub(crate) fn directive(self) -> &'static str {
        match self {
            Self::CheckpointReentry => "checkpoint = true",
            Self::LocalRule => "localrule = true",
            Self::Scratch => "scratch = true",
        }
    }

    /// Whether `rule` declares this directive.
    pub(crate) fn declared_on(self, rule: &Rule) -> bool {
        match self {
            Self::CheckpointReentry => rule.checkpoint,
            Self::LocalRule => rule.localrule,
            Self::Scratch => rule.scratch,
        }
    }

    /// The actionable refusal message, naming every offender in sorted order.
    /// Identical text is used by every surface (error for `run --profile`
    /// and `cluster submit`; error + `blocked[].message` for `dry-run`).
    pub(crate) fn message(self, offenders: &[String]) -> String {
        let rules = oxo_flow_core::plural(offenders.len(), "rule", "rules");
        let list = offenders.join("\n  ");
        match self {
            Self::CheckpointReentry => format!(
                "checkpoint re-entry is not supported on the cluster path yet — {rules} would \
                 silently skip the dynamically discovered instances; remove `checkpoint = true` \
                 or run these on the local path (`oxo-flow run`) instead:\n  {list}"
            ),
            Self::LocalRule => format!(
                "`localrule = true` cannot be honored on the cluster path — {rules} would \
                 be submitted to the scheduler anyway; remove `localrule = true` or run \
                 the workflow on the local path (`oxo-flow run`) instead:\n  {list}"
            ),
            Self::Scratch => format!(
                "`scratch = true` cannot be honored on the cluster path — {rules} would \
                 run directly in the shared workdir, where fixed-filename outputs \
                 collide across concurrent instances; remove `scratch = true` or run \
                 the workflow on the local path (`oxo-flow run`) instead:\n  {list}"
            ),
        }
    }

    /// The refusal for this directive, or `Ok(())` when no candidate carries
    /// it. Offenders are sorted, so messages are deterministic regardless of
    /// the caller's iteration order (`HashSet` / `HashMap`). Production
    /// surfaces call [`reject_all`]; the single-directive helper backs the
    /// focused per-gate unit tests.
    #[cfg(test)]
    pub(crate) fn reject<'a, I>(self, rules: I) -> Result<()>
    where
        I: IntoIterator<Item = (&'a str, &'a Rule)>,
    {
        let offenders = self.offenders(rules);
        if offenders.is_empty() {
            Ok(())
        } else {
            Err(anyhow::anyhow!("{}", self.message(&offenders)))
        }
    }

    /// Names of candidate rules declaring this directive, sorted and
    /// deduplicated.
    pub(crate) fn offenders<'a, I>(self, rules: I) -> Vec<String>
    where
        I: IntoIterator<Item = (&'a str, &'a Rule)>,
    {
        let mut offenders: Vec<String> = rules
            .into_iter()
            .filter(|(_, rule)| self.declared_on(rule))
            .map(|(name, _)| name.to_string())
            .collect();
        offenders.sort();
        offenders.dedup();
        offenders
    }
}

/// One refused cluster plan gate: the directive and every planned instance
/// that declares it (sorted). Shared by the error surface and dry-run's
/// structured `blocked` array.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClusterPlanGateFinding {
    pub directive: ClusterPlanDirective,
    pub offenders: Vec<String>,
}

impl ClusterPlanGateFinding {
    pub(crate) fn code(&self) -> &'static str {
        self.directive.code()
    }

    pub(crate) fn message(&self) -> String {
        self.directive.message(&self.offenders)
    }

    /// Structured entry for dry-run's `blocked` array (issue #1646 contract).
    /// `rule` is present when exactly one instance declares the directive;
    /// `rules` always lists every offender in sorted order.
    pub(crate) fn to_json(&self) -> serde_json::Value {
        let mut value = serde_json::json!({
            "code": self.code(),
            "kind": self.directive.kind(),
            "directive": self.directive.directive(),
            "rules": self.offenders,
            "message": self.message(),
        });
        if let [only] = self.offenders.as_slice() {
            value["rule"] = serde_json::json!(only);
        }
        value
    }
}

/// All cluster plan-gate findings for `rules`, in the stable directive order
/// (checkpoint re-entry, localrule, scratch). Candidate names must already be
/// the expanded/discovered instances the surface would submit or preview.
pub(crate) fn findings<'a, I>(rules: I) -> Vec<ClusterPlanGateFinding>
where
    I: IntoIterator<Item = (&'a str, &'a Rule)>,
{
    let rules: Vec<(&'a str, &'a Rule)> = rules.into_iter().collect();
    ClusterPlanDirective::ALL
        .iter()
        .filter_map(|directive| {
            let offenders = directive.offenders(rules.iter().copied());
            if offenders.is_empty() {
                None
            } else {
                Some(ClusterPlanGateFinding {
                    directive: *directive,
                    offenders,
                })
            }
        })
        .collect()
}

/// Refuse a cluster-routed plan carrying any unsupported directive, naming
/// every offender across all three gates (same order and wording as the
/// historical per-gate calls).
pub(crate) fn reject_all<'a, I>(rules: I) -> Result<()>
where
    I: IntoIterator<Item = (&'a str, &'a Rule)>,
{
    let findings = findings(rules);
    if findings.is_empty() {
        return Ok(());
    }
    let messages: Vec<String> = findings
        .iter()
        .map(ClusterPlanGateFinding::message)
        .collect();
    Err(anyhow::anyhow!("{}", messages.join("\n\n")))
}

/// Stable machine code for `[cluster.placement]` plan-time blockers.
pub(crate) const CLUSTER_PLACEMENT_CODE: &str = "CLUSTER_PLACEMENT";

/// A cluster-level `[cluster.placement]` blocker (issue #1663): invalid
/// placement values, a missing/unknown backend, or a non-HPC backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClusterPlacementGateFinding {
    pub message: String,
}

impl ClusterPlacementGateFinding {
    /// Stable machine code (`CLUSTER_PLACEMENT`).
    pub(crate) fn code(&self) -> &'static str {
        CLUSTER_PLACEMENT_CODE
    }

    /// Shared kind with the per-rule cluster plan gates (#1659).
    pub(crate) fn kind(&self) -> &'static str {
        "cluster_plan_gate"
    }

    /// Structured entry for dry-run's `blocked` array (issue #1646).
    pub(crate) fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "code": self.code(),
            "kind": self.kind(),
            "directive": "[cluster.placement]",
            "rules": [],
            "message": self.message,
        })
    }
}

/// Validate a cluster-routed profile's `[cluster.placement]` for the
/// cluster-level plan gate (issue #1663). Returns no finding when placement
/// is absent or valid.
pub(crate) fn placement_findings(
    cluster: Option<&oxo_flow_core::config::ClusterProfile>,
) -> Vec<ClusterPlacementGateFinding> {
    let Some(cluster) = cluster else {
        return Vec::new();
    };
    let Some(placement) = cluster.placement.as_ref() else {
        return Vec::new();
    };
    let Some(backend_name) = cluster.backend.as_deref() else {
        return vec![ClusterPlacementGateFinding {
            message: "[cluster.placement] requires [cluster] backend — set backend = \
                      \"slurm\" (or pbs/sge/lsf) for this cluster-routed profile"
                .to_string(),
        }];
    };
    let backend = match backend_name.parse::<oxo_flow_core::cluster::ClusterBackend>() {
        Ok(backend) => backend,
        Err(_) => {
            return vec![ClusterPlacementGateFinding {
                message: format!(
                    "unknown cluster backend '{backend_name}' — expected {}",
                    oxo_flow_core::cluster::SUPPORTED_BACKENDS_HINT
                ),
            }];
        }
    };
    match oxo_flow_core::placement::validate_placement(placement, backend) {
        Ok(_) => Vec::new(),
        Err(message) => vec![ClusterPlacementGateFinding { message }],
    }
}

/// Deferred `output_pattern` consumer TEMPLATES transitively reachable from
/// a planned producer template (issue #1659 review): these consumers are not
/// in `config.rules` or the preview plan until runtime discovery instantiates
/// them, so plan-time surfaces must inspect the templates conservatively.
/// Only templates attributed to a planned producer (or to a pending consumer
/// already reached) are returned — a consumer whose producer is outside this
/// target/run is never instantiated. `planned_rule_names` are the planned
/// instance names; fan-out instances map back to their template through
/// `expansion_templates`.
pub(crate) fn deferred_output_pattern_consumer_candidates<'a>(
    config: &'a oxo_flow_core::config::WorkflowConfig,
    planned_rule_names: &[&str],
) -> Vec<(&'a str, &'a Rule)> {
    if config.pending_output_pattern.is_empty() {
        return Vec::new();
    }
    let mut reachable_templates: std::collections::BTreeSet<String> = planned_rule_names
        .iter()
        .map(|name| authored_template_name(config, name))
        .collect();
    let mut reached: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    loop {
        let mut grew = false;
        for rule in &config.pending_output_pattern {
            if reached.contains(&rule.name) {
                continue;
            }
            let reachable = config
                .output_pattern_producer_of(&rule.name)
                .is_some_and(|producer| reachable_templates.contains(&producer));
            if reachable {
                reached.insert(rule.name.clone());
                reachable_templates.insert(authored_template_name(config, &rule.name));
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    config
        .pending_output_pattern
        .iter()
        .filter(|rule| reached.contains(&rule.name))
        .map(|rule| (rule.name.as_str(), rule))
        .collect()
}

/// Walk an expanded instance name to its AUTHORED template through any
/// number of `expansion_templates` hops (e.g. sample-group instance →
/// scatter instance → authored rule, mirroring `scatter_template_of`).
/// Producer attribution uses the authored template name, so one hop is not
/// enough when a producer is expanded in more than one stage.
fn authored_template_name(config: &oxo_flow_core::config::WorkflowConfig, name: &str) -> String {
    let mut current = name.to_string();
    for _ in 0..8 {
        let Some(parent) = config.expansion_templates.get(&current) else {
            break;
        };
        if parent == &current {
            break;
        }
        current = parent.clone();
    }
    current
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(localrule: bool, scratch: bool, checkpoint: bool) -> Rule {
        let mut rule = Rule {
            name: "probe".to_string(),
            shell: Some("true".to_string()),
            ..Default::default()
        };
        rule.localrule = localrule;
        rule.scratch = scratch;
        rule.checkpoint = checkpoint;
        rule
    }

    #[test]
    fn messages_name_every_offender_in_sorted_order() {
        let z = rule(false, true, false);
        let a = rule(false, true, false);
        let rules = [("zeta", &z), ("alpha", &a)];
        let msg = ClusterPlanDirective::Scratch
            .reject(rules)
            .unwrap_err()
            .to_string();
        assert!(msg.contains("2 rules"), "{msg}");
        assert!(msg.contains("  alpha\n  zeta"), "{msg}");
        assert!(!msg.contains("  zeta\n  alpha"), "{msg}");
    }

    #[test]
    fn findings_are_grouped_by_directive_in_stable_order() {
        let both = rule(true, false, true);
        let scratch = rule(false, true, false);
        let got = findings([("r_both", &both), ("r_scratch", &scratch)]);
        let directives: Vec<&str> = got.iter().map(|f| f.directive.directive()).collect();
        assert_eq!(
            directives,
            vec!["checkpoint = true", "localrule = true", "scratch = true"]
        );
        assert_eq!(got[0].offenders, vec!["r_both"]);
        assert_eq!(got[1].offenders, vec!["r_both"]);
        assert_eq!(got[2].offenders, vec!["r_scratch"]);
    }

    #[test]
    fn reject_all_joins_every_gate_message() {
        let both = rule(true, false, true);
        let err = reject_all([("r", &both)]).unwrap_err().to_string();
        assert!(
            err.contains("checkpoint re-entry is not supported"),
            "{err}"
        );
        assert!(
            err.contains("`localrule = true` cannot be honored"),
            "{err}"
        );
        assert!(err.contains("r"), "{err}");
    }

    #[test]
    fn clean_rules_pass_every_gate() {
        let clean = rule(false, false, false);
        assert!(reject_all([("clean", &clean)]).is_ok());
        assert!(findings([("clean", &clean)]).is_empty());
    }

    #[test]
    fn deferred_consumer_walks_multi_hop_expansion_chain_to_authored_producer() {
        // Group fan-out (`split_cohort_S1` → `split`) followed by scatter
        // (`split_cohort_S1_L1` → `split_cohort_S1`): the producer map is
        // keyed by the authored template `split`, so a one-hop lookup would
        // miss the planned instance.
        let mut config = oxo_flow_core::config::WorkflowConfig::parse(
            r#"[workflow]
name = "chain"
[[rules]]
name = "collect"
input = ["chunks/{part}.txt"]
output = ["merged/{part}.txt"]
scratch = true
shell = "true"
"#,
        )
        .expect("parse minimal workflow");
        let collect = config.get_rule("collect").expect("collect rule").clone();
        config.pending_output_pattern.push(collect);
        config
            .output_pattern_producers
            .insert("part".to_string(), "split".to_string());
        config
            .expansion_templates
            .insert("split_cohort_S1".to_string(), "split".to_string());
        config.expansion_templates.insert(
            "split_cohort_S1_L1".to_string(),
            "split_cohort_S1".to_string(),
        );

        let got = deferred_output_pattern_consumer_candidates(&config, &["split_cohort_S1_L1"]);
        assert_eq!(
            got.iter().map(|(name, _)| *name).collect::<Vec<_>>(),
            vec!["collect"]
        );
        assert!(
            deferred_output_pattern_consumer_candidates(&config, &["unrelated_instance"])
                .is_empty(),
            "a producer outside the planned chain must not pull the consumer in"
        );
    }
}
