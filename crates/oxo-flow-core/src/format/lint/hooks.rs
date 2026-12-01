use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;

pub(super) fn check_hook_safety(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W020-W022: Hook command safety checks
    let dangerous_patterns = [
        ("$(", "command substitution"),
        ("`", "backtick substitution"),
        (";", "unconditional chaining"),
        ("\n", "newline injection"),
        ("rm -rf /", "dangerous deletion"),
    ];

    // W020: pre_exec safety
    if let Some(ref hook_cmd) = rule.pre_exec {
        for (pattern, desc) in &dangerous_patterns {
            if hook_cmd.contains(pattern) {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("pre_exec contains {} pattern", desc),
                    rule: Some(rule.name.clone()),
                    code: "W020".to_string(),
                    suggestion: Some(
                        "remove dangerous shell constructs from pre_exec hook".to_string(),
                    ),
                    coercion_rule: None,
                });
                break;
            }
        }
    }

    // W021: on_success safety
    if let Some(ref hook_cmd) = rule.on_success {
        for (pattern, desc) in &dangerous_patterns {
            if hook_cmd.contains(pattern) {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("on_success contains {} pattern", desc),
                    rule: Some(rule.name.clone()),
                    code: "W021".to_string(),
                    suggestion: Some(
                        "remove dangerous shell constructs from on_success hook".to_string(),
                    ),
                    coercion_rule: None,
                });
                break;
            }
        }
    }

    // W022: on_failure safety
    if let Some(ref hook_cmd) = rule.on_failure {
        for (pattern, desc) in &dangerous_patterns {
            if hook_cmd.contains(pattern) {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("on_failure contains {} pattern", desc),
                    rule: Some(rule.name.clone()),
                    code: "W022".to_string(),
                    suggestion: Some(
                        "remove dangerous shell constructs from on_failure hook".to_string(),
                    ),
                    coercion_rule: None,
                });
                break;
            }
        }
    }
}
