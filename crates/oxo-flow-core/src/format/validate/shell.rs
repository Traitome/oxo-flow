use crate::config::WorkflowConfig;
use crate::format::shell::shell_blocking_pattern;
use crate::format::{Diagnostic, Severity};
use regex::Regex;
use std::sync::LazyLock;

pub(super) fn check_shell_safety(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
    // E011 + W023: Shell command security checks (dangerous patterns detected at lint time)
    {
        static WARNING_PATTERNS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
            let patterns: &[(&str, &str)] = &[
                (r"\$\([^)]*\)", "command substitution via $()"),
                (r"`[^`]*`", "command substitution via backticks"),
                (
                    r"rm\s+-rf\s",
                    "recursive force removal (may be legitimate in bioinformatics)",
                ),
                (r"chmod\s+777\b", "world-writable permission change"),
                (r"\beval\s+", "eval usage"),
                (
                    r"(?:wget|curl).*?(?:\||&&).*?(?:sh|bash)",
                    "remote fetch with shell execution",
                ),
            ];
            patterns
                .iter()
                .filter_map(|(re, desc)| Regex::new(re).ok().map(|r| (r, *desc)))
                .collect()
        });

        for rule in &config.rules {
            // Collect all shell commands to check
            let mut commands: Vec<(&str, &str)> = Vec::new(); // (command, source_label)
            if let Some(ref shell) = rule.shell {
                commands.push((shell, "shell"));
            }
            if let Some(ref pre) = rule.pre_exec {
                commands.push((pre, "pre_exec"));
            }
            if let Some(ref on_ok) = rule.on_success {
                commands.push((on_ok, "on_success"));
            }
            if let Some(ref on_fail) = rule.on_failure {
                commands.push((on_fail, "on_failure"));
            }

            for (cmd, source) in &commands {
                // Blocking patterns → E011 Error
                if let Some((category, description)) = shell_blocking_pattern(cmd) {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Error,
                        message: format!(
                            "{} command in rule '{}' matches dangerous pattern [{}]: {}",
                            source, rule.name, category, description
                        ),
                        rule: Some(rule.name.clone()),
                        code: "E011".to_string(),
                        suggestion: Some(
                            "remove dangerous shell constructs or use a script file instead"
                                .to_string(),
                        ),
                        coercion_rule: None,
                    });
                }

                // Warning patterns → W023, aggregated per command source
                // (issue #375 D5): a staging-heavy bioinformatics rule
                // legitimately trips several idioms at once ($() for
                // version capture, backticks, rm -rf for staging cleanup)
                // and one diagnostic per pattern flooded the report — 70
                // W023s on a 27-rule pipeline port. One diagnostic per
                // source, listing the matched idioms, keeps the signal
                // (single-report precedent: the W021 script-edge pass).
                let mut matched: Vec<&str> = Vec::new();
                for (re, description) in WARNING_PATTERNS.iter() {
                    if re.is_match(cmd) {
                        matched.push(description);
                    }
                }
                if !matched.is_empty() {
                    diagnostics.push(Diagnostic {
                        severity: Severity::Warning,
                        message: format!(
                            "{} command in rule '{}' uses flagged shell idioms: {}",
                            source,
                            rule.name,
                            matched.join("; ")
                        ),
                        rule: Some(rule.name.clone()),
                        code: "W023".to_string(),
                        suggestion: Some(
                            "common in bioinformatics scripts; verify this is intentional"
                                .to_string(),
                        ),
                        coercion_rule: None,
                    });
                }
            }
        }
    }
}
