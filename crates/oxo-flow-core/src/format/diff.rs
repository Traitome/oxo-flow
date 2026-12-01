use crate::config::WorkflowConfig;
use serde::{Deserialize, Serialize};

/// A single difference between two workflow configurations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowDiff {
    /// Category of the change.
    pub category: String,
    /// Human-readable description of the difference.
    pub description: String,
}

/// Compare two workflow configurations and return a list of differences.
///
/// This is useful for reviewing changes between workflow versions or
/// comparing variants of a pipeline.
#[must_use]
pub fn diff_workflows(a: &WorkflowConfig, b: &WorkflowConfig) -> Vec<WorkflowDiff> {
    let mut diffs = Vec::new();

    // Compare metadata
    if a.workflow.name != b.workflow.name {
        diffs.push(WorkflowDiff {
            category: "workflow".to_string(),
            description: format!(
                "name changed: \"{}\" → \"{}\"",
                a.workflow.name, b.workflow.name
            ),
        });
    }
    if a.workflow.version != b.workflow.version {
        diffs.push(WorkflowDiff {
            category: "workflow".to_string(),
            description: format!(
                "version changed: \"{}\" → \"{}\"",
                a.workflow.version, b.workflow.version
            ),
        });
    }
    if a.workflow.description != b.workflow.description {
        diffs.push(WorkflowDiff {
            category: "workflow".to_string(),
            description: format!(
                "description changed: {:?} → {:?}",
                a.workflow.description, b.workflow.description
            ),
        });
    }

    // Compare rules
    let a_names: std::collections::HashSet<&str> =
        a.rules.iter().map(|r| r.name.as_str()).collect();
    let b_names: std::collections::HashSet<&str> =
        b.rules.iter().map(|r| r.name.as_str()).collect();

    // HashSet iteration order is process-random: collect and sort so two
    // diff runs on the same pair of workflows print identical output.
    let mut removed: Vec<&str> = a_names.difference(&b_names).copied().collect();
    removed.sort_unstable();
    for name in removed {
        diffs.push(WorkflowDiff {
            category: "rules".to_string(),
            description: format!("rule removed: \"{}\"", name),
        });
    }
    let mut added: Vec<&str> = b_names.difference(&a_names).copied().collect();
    added.sort_unstable();
    for name in added {
        diffs.push(WorkflowDiff {
            category: "rules".to_string(),
            description: format!("rule added: \"{}\"", name),
        });
    }

    // Compare common rules
    for a_rule in &a.rules {
        if let Some(b_rule) = b.rules.iter().find(|r| r.name == a_rule.name) {
            let rule_name = &a_rule.name;
            if a_rule.input != b_rule.input {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": input changed", rule_name),
                });
            }
            if a_rule.output != b_rule.output {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": output changed", rule_name),
                });
            }
            if a_rule.shell != b_rule.shell {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": shell command changed", rule_name),
                });
            }
            if a_rule.script != b_rule.script {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": script changed", rule_name),
                });
            }
            if a_rule.effective_threads() != b_rule.effective_threads() {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!(
                        "rule \"{}\": threads changed: {} → {}",
                        rule_name,
                        a_rule.effective_threads(),
                        b_rule.effective_threads()
                    ),
                });
            }
            if a_rule.effective_memory() != b_rule.effective_memory() {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!(
                        "rule \"{}\": memory changed: {:?} → {:?}",
                        rule_name,
                        a_rule.effective_memory(),
                        b_rule.effective_memory()
                    ),
                });
            }
            if a_rule.environment != b_rule.environment {
                diffs.push(WorkflowDiff {
                    category: "rules".to_string(),
                    description: format!("rule \"{}\": environment changed", rule_name),
                });
            }
        }
    }

    // Compare config variables
    for (key, val) in &a.config {
        match b.config.get(key) {
            Option::None => {
                diffs.push(WorkflowDiff {
                    category: "config".to_string(),
                    description: format!("config variable removed: \"{}\"", key),
                });
            }
            Some(bval) if val != bval => {
                diffs.push(WorkflowDiff {
                    category: "config".to_string(),
                    description: format!("config variable changed: \"{}\"", key),
                });
            }
            _ => {}
        }
    }
    for key in b.config.keys() {
        if !a.config.contains_key(key) {
            diffs.push(WorkflowDiff {
                category: "config".to_string(),
                description: format!("config variable added: \"{}\"", key),
            });
        }
    }

    // Compare defaults (threads/memory/environment) — silently ignoring
    // these changes hides meaningful workflow modifications.
    if a.defaults.threads != b.defaults.threads {
        diffs.push(WorkflowDiff {
            category: "defaults".to_string(),
            description: format!(
                "defaults threads changed: {:?} → {:?}",
                a.defaults.threads, b.defaults.threads
            ),
        });
    }
    if a.defaults.memory != b.defaults.memory {
        diffs.push(WorkflowDiff {
            category: "defaults".to_string(),
            description: format!(
                "defaults memory changed: {:?} → {:?}",
                a.defaults.memory, b.defaults.memory
            ),
        });
    }
    if a.defaults.environment != b.defaults.environment {
        diffs.push(WorkflowDiff {
            category: "defaults".to_string(),
            description: "defaults environment changed".to_string(),
        });
    }

    // Compare pairs by keyed membership — a swapped experiment/control or a
    // replaced pair with the same count is still a meaningful change, which
    // a count-only comparison would hide.
    fn keyed_pairs(wf: &WorkflowConfig) -> Vec<(String, String, Option<String>, Option<String>)> {
        let mut out: Vec<_> = wf
            .pairs
            .iter()
            .map(|p| {
                (
                    p.pair_id.clone(),
                    p.experiment.clone(),
                    p.control.clone(),
                    p.experiment_type.clone(),
                )
            })
            .collect();
        out.sort();
        out
    }
    let a_pairs = keyed_pairs(a);
    let b_pairs = keyed_pairs(b);
    if a_pairs != b_pairs {
        diffs.push(WorkflowDiff {
            category: "pairs".to_string(),
            description: format!("pairs changed: {:?} → {:?}", a_pairs, b_pairs),
        });
    }

    // Sample groups compared by full (sorted) membership, not just counts.
    fn keyed_groups(wf: &WorkflowConfig) -> Vec<(String, Vec<String>)> {
        let mut out: Vec<_> = wf
            .sample_groups
            .iter()
            .map(|g| {
                let mut samples = g.samples.clone();
                samples.sort();
                (g.name.clone(), samples)
            })
            .collect();
        out.sort();
        out
    }
    let a_groups = keyed_groups(a);
    let b_groups = keyed_groups(b);
    if a_groups != b_groups {
        diffs.push(WorkflowDiff {
            category: "sample_groups".to_string(),
            description: format!("sample groups changed: {:?} → {:?}", a_groups, b_groups),
        });
    }

    diffs
}
