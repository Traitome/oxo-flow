use crate::format::FORMAT_VERSION;
use crate::format::{Diagnostic, Severity, ValidationResult};

/// Verify that a TOML string conforms to the .oxoflow schema.
///
/// This is a lighter-weight check than full parsing — it verifies the
/// presence of required sections and correct types without constructing
/// a full WorkflowConfig. `oxo-flow validate` runs it on the raw file
/// text: S006 (unknown top-level section, checked against the parser's
/// own E017 whitelist) is only reachable through this pass, because the
/// parsed config cannot retain unknown keys (issue #470).
pub fn verify_schema(toml_content: &str) -> ValidationResult {
    let mut diagnostics = Vec::new();

    let table: toml::Table = match toml::from_str(toml_content) {
        Ok(t) => t,
        Err(e) => {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: format!("invalid TOML syntax: {}", e),
                rule: None,
                code: "S001".to_string(),
                suggestion: None,
                coercion_rule: None,
            });
            return ValidationResult {
                valid: false,
                diagnostics,
                format_version: FORMAT_VERSION.to_string(),
            };
        }
    };

    // S002: [workflow] section is required
    if !table.contains_key("workflow") {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: "[workflow] section is required".to_string(),
            rule: None,
            code: "S002".to_string(),
            suggestion: Some("add a [workflow] section with at least a name field".to_string()),
            coercion_rule: None,
        });
    } else if let Some(wf) = table.get("workflow").and_then(|v| v.as_table()) {
        // S003: workflow.name is required
        if !wf.contains_key("name") {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: "workflow.name is required".to_string(),
                rule: None,
                code: "S003".to_string(),
                suggestion: Some(
                    "add name = \"my-workflow\" to the [workflow] section".to_string(),
                ),
                coercion_rule: None,
            });
        }
    }

    // S004: rules must be an array of tables
    if let Some(rules) = table.get("rules") {
        if !rules.is_array() {
            diagnostics.push(Diagnostic {
                severity: Severity::Error,
                message: "[[rules]] must be an array of tables".to_string(),
                rule: None,
                code: "S004".to_string(),
                suggestion: Some("use [[rules]] syntax for rule definitions".to_string()),
                coercion_rule: None,
            });
        } else if let Some(arr) = rules.as_array() {
            for (i, item) in arr.iter().enumerate() {
                if !item.is_table() {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!("rules[{}] must be a table", i),
                        rule: None,
                        code: "S004".to_string(),
                        suggestion: None,
                        coercion_rule: None,
                    });
                } else if let Some(t) = item.as_table()
                    && !t.contains_key("name")
                {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!("rules[{}].name is required", i),
                        rule: None,
                        code: "S005".to_string(),
                        suggestion: Some("add a name field to each [[rules]] entry".to_string()),
                        coercion_rule: None,
                    });
                }
            }
        }
    }

    // S006: unknown top-level keys. The list is the parser's own E017
    // whitelist (`config::known_keys::TOP_LEVEL_KEYS`) — keeping one source
    // of truth: a hand-copied lint list drifted and flagged the documented
    // `[[values]]` / `metadata` / `references` / `reference_dir` / `webhook`
    // sections as unknown while they parsed fine.
    let known_keys = crate::config::TOP_LEVEL_KEYS;
    for key in table.keys() {
        if !known_keys.contains(&key.as_str()) {
            diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                message: format!("unknown top-level section: '{}'", key),
                rule: None,
                code: "S006".to_string(),
                suggestion: Some(format!("remove or rename '{}' — it is not recognized", key)),
                coercion_rule: None,
            });
        }
    }

    // S007: Warn if format_version is present but unrecognized
    if let Some(wf) = table.get("workflow").and_then(|v| v.as_table())
        && let Some(fmt_ver) = wf.get("format_version").and_then(|v| v.as_str())
        && !check_format_version(fmt_ver)
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "format_version '{}' is newer than supported version '{}'",
                fmt_ver, FORMAT_VERSION
            ),
            rule: None,
            code: "S007".to_string(),
            suggestion: Some(format!(
                "use format_version = \"{}\" or upgrade oxo-flow",
                FORMAT_VERSION
            )),
            coercion_rule: None,
        });
    }

    let valid = !diagnostics.iter().any(|d| d.severity == Severity::Error);
    ValidationResult {
        valid,
        diagnostics,
        format_version: FORMAT_VERSION.to_string(),
    }
}

/// Check format version compatibility.
pub fn check_format_version(version: &str) -> bool {
    version == FORMAT_VERSION || version.starts_with("1.")
}
