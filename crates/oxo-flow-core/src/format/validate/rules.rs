use crate::config::WorkflowConfig;
use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;

pub(super) fn check_workflow_name(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
    // E001: Workflow name is required
    if config.workflow.name.is_empty() {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: "workflow name cannot be empty".to_string(),
            rule: None,
            code: "E001".to_string(),
            suggestion: Some("add a non-empty name to the [workflow] section".to_string()),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_rule_validity(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // E002: Rule validation
    if let Err(e) = rule.validate() {
        let (msg, sugg) = match e {
            crate::error::OxoFlowError::Validation {
                message,
                suggestion,
                ..
            } => (message, suggestion),
            _ => (e.to_string(), None),
        };
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: msg,
            rule: Some(rule.name.clone()),
            code: "E002".to_string(),
            suggestion: sugg,
            coercion_rule: None,
        });
    }
}

pub(super) fn check_runnable_command(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // E022 (issue #1040): a rule with no runnable command — the shell is
    // missing/empty/whitespace-only and no non-empty script is declared.
    // An empty `shell = ""` (what `import` used to emit when it dropped a
    // Nextflow `script:` block) passes E002 because the field is `Some`,
    // then silently skips at run time. `transform` rules are exempt: their
    // command lives in `transform.map`/`transform.combine`, and E002
    // already treats them as command-bearing.
    let has_non_empty_shell = rule
        .shell
        .as_deref()
        .is_some_and(|shell| !shell.trim().is_empty());
    let has_non_empty_script = rule
        .script
        .as_deref()
        .is_some_and(|script| !script.trim().is_empty());
    let e002_covers = !rule.output.is_empty()
        && rule.shell.is_none()
        && rule.script.is_none()
        && rule.transform.is_none();
    if !has_non_empty_shell && !has_non_empty_script && rule.transform.is_none() && !e002_covers {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "rule '{}' has no runnable command: shell is missing or empty and no script is declared",
                rule.name
            ),
            rule: Some(rule.name.clone()),
            code: "E022".to_string(),
            suggestion: Some(
                "add a non-empty shell or script — imported Nextflow processes need their `script:` block captured"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_memory_spec(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // E004: Memory format validation (check both rule.memory and rule.resources.memory)
    if let Some(ref mem) = rule.memory
        && crate::scheduler::parse_memory_mb(mem).is_none()
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: format!("invalid memory specification: '{}'", mem),
            rule: Some(rule.name.clone()),
            code: "E004".to_string(),
            suggestion: Some("use a valid format like \"8G\", \"16384M\", or \"1T\"".to_string()),
            coercion_rule: None,
        });
    }
    // Also check resources.memory
    if let Some(ref mem) = rule.resources.memory
        && crate::scheduler::parse_memory_mb(mem).is_none()
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: format!("invalid memory specification in resources: '{}'", mem),
            rule: Some(rule.name.clone()),
            code: "E004".to_string(),
            suggestion: Some("use a valid format like \"8G\", \"16384M\", or \"1T\"".to_string()),
            coercion_rule: None,
        });
    }
}
