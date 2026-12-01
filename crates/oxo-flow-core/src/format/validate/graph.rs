use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;
use crate::format::{Diagnostic, Severity};

pub(super) fn check_rule_references(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
    // E007: depends_on references non-existent rules
    let rule_names: std::collections::HashSet<&str> =
        config.rules.iter().map(|r| r.name.as_str()).collect();
    for rule in &config.rules {
        for dep in &rule.depends_on {
            // A self-dependency is invisible to E006: the DAG builder drops
            // self-edges (directory write-back patterns rely on that), so it
            // must be flagged directly here.
            if dep == &rule.name {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!("rule '{}' depends on itself", rule.name),
                    rule: Some(rule.name.clone()),
                    code: "E006".to_string(),
                    suggestion: Some(format!(
                        "remove '{}' from its own depends_on list",
                        rule.name
                    )),
                    coercion_rule: None,
                });
            }
            if !rule_names.contains(dep.as_str()) {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!("depends_on references non-existent rule '{}'", dep),
                    rule: Some(rule.name.clone()),
                    code: "E007".to_string(),
                    suggestion: Some(format!(
                        "ensure rule '{}' is defined in the workflow or remove it from depends_on",
                        dep
                    )),
                    coercion_rule: None,
                });
            }
        }
    }

    // E008: extends references non-existent rule
    for rule in &config.rules {
        if let Some(ref base) = rule.extends
            && !rule_names.contains(base.as_str())
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!("extends references non-existent rule '{}'", base),
                rule: Some(rule.name.clone()),
                code: "E008".to_string(),
                suggestion: Some(format!("ensure rule '{}' is defined in the workflow", base)),
                coercion_rule: None,
            });
        }
    }
}

pub(super) fn check_env_groups(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
    // E010: Check for undefined env_group references
    for rule in &config.rules {
        if let Some(ref group_name) = rule.env_group
            && !config.env_groups.contains_key(group_name)
        {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!(
                    "Rule '{}' references undefined env_group '{}'",
                    rule.name, group_name
                ),
                rule: Some(rule.name.clone()),
                code: "E010".to_string(),
                suggestion: Some(format!(
                    "Define [env_groups.{}] or remove env_group from rule",
                    group_name
                )),
                coercion_rule: None,
            });
        }
    }
}

pub(super) fn check_dag_and_types(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
    // E006: DAG cycle detection — built with the parsed config values so
    // config-routed templates infer the edges execution would (an
    // empty-config build silently missed cycles routed through
    // `{config.*}` outputs, issue #466).
    match WorkflowDag::from_rules_with_config(&config.rules, &config.config_placeholder_values()) {
        Ok(dag) => {
            if !config.types.is_empty() || config.rules.iter().any(|rule| rule.types.is_some()) {
                for td in crate::types::check_workflow_types(config, &dag) {
                    // Unverifiable edges (TYPE-008/009/010) are advisory: the
                    // contract could not be checked, not proven violated, so
                    // they surface as warnings and never fail validation.
                    let severity = if crate::types::is_advisory_type_code(&td.violation.code) {
                        Severity::Warning
                    } else {
                        Severity::Error
                    };
                    diagnostics.push(Diagnostic {
                        severity,
                        message: format!(
                            "upstream rule '{}' ({} -> {}): {}",
                            td.producer_rule,
                            td.producer_channel,
                            td.consumer_channel,
                            td.violation.message
                        ),
                        rule: Some(td.consumer_rule),
                        code: td.violation.code,
                        suggestion: td.violation.suggestion,
                        coercion_rule: td.violation.coercion_rule,
                    });
                }
            }
        }
        Err(e) => {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!("DAG error: {}", e),
                rule: None,
                code: "E006".to_string(),
                suggestion: Some("check for circular dependencies between rules".to_string()),
                coercion_rule: None,
            });
        }
    }
}
