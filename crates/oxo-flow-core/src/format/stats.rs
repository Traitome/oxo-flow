use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;
use serde::{Deserialize, Serialize};

/// Statistics about a workflow configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowStats {
    /// Total number of rules.
    pub rule_count: usize,
    /// Number of rules with shell commands.
    pub shell_rules: usize,
    /// Number of rules with script files.
    pub script_rules: usize,
    /// Number of DAG edges (dependencies).
    pub dependency_count: usize,
    /// Number of parallel groups.
    pub parallel_groups: usize,
    /// Maximum depth of the DAG.
    pub max_depth: usize,
    /// Environment types used.
    pub environments: Vec<String>,
    /// Total declared threads across all rules.
    pub total_threads: u32,
    /// Number of unique wildcards.
    pub wildcard_count: usize,
    /// Wildcard names found.
    pub wildcard_names: Vec<String>,
}

/// Compute statistics for a workflow configuration.
pub fn workflow_stats(config: &WorkflowConfig) -> WorkflowStats {
    workflow_stats_with_prefer(config, None)
}

/// [`workflow_stats`] with the operator backend preference (issue #1605):
/// `environments` lists the selected backend per `prefer`/operator order.
pub fn workflow_stats_with_prefer(
    config: &WorkflowConfig,
    operator_prefer: Option<&[String]>,
) -> WorkflowStats {
    let mut environments = Vec::new();
    let mut total_threads: u32 = 0;
    let mut wildcard_names = Vec::new();
    let mut shell_rules = 0;
    let mut script_rules = 0;

    for rule in &config.rules {
        // Effective environment (env_group / [defaults].environment), then the
        // prefer/operator-aware static selection (issue #1605 review).
        let env = config
            .resolve_environment(rule)
            .unwrap_or_else(|| rule.environment.clone());
        let kind = env.selected_backend_offline(operator_prefer);
        if kind != "system" && !environments.contains(&kind.to_string()) {
            environments.push(kind.to_string());
        }
        total_threads = total_threads.saturating_add(rule.effective_threads());

        if rule.shell.is_some() {
            shell_rules += 1;
        }
        if rule.script.is_some() {
            script_rules += 1;
        }

        for wc in rule.wildcard_names() {
            if !wildcard_names.contains(&wc) {
                wildcard_names.push(wc);
            }
        }
    }

    let (dependency_count, parallel_groups, max_depth) = match WorkflowDag::from_rules_with_config(
        &config.rules,
        &config.config_placeholder_values(),
    ) {
        Ok(dag) => {
            let groups = dag.parallel_groups().unwrap_or_default();
            // Depth = level count, the same definition `DagMetrics`
            // uses for "Depth"/"Critical path: N steps" — a
            // single-node DAG is one level deep, not zero. The two
            // disagreed by one before (dag.rs used `groups.len()`).
            (dag.edge_count(), groups.len(), groups.len())
        }
        Err(_) => (0, 0, 0),
    };

    environments.sort();
    wildcard_names.sort();

    WorkflowStats {
        rule_count: config.rules.len(),
        shell_rules,
        script_rules,
        dependency_count,
        parallel_groups,
        max_depth,
        environments,
        total_threads,
        wildcard_count: wildcard_names.len(),
        wildcard_names,
    }
}
