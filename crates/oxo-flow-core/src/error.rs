//! oxo-flow error types.
//!
//! Provides a unified error enum for all core library operations.
//! Each variant carries context-rich information to help users diagnose
//! and fix problems quickly.

use std::path::PathBuf;

/// Render the available-rule hint appended to [`OxoFlowError::RuleNotFound`].
///
/// Empty when the caller had no rule list, so the base message stays clean;
/// otherwise the first ten names (enough to orient, short enough not to bury
/// the error in a 500-rule pipeline).
fn rule_not_found_suffix(available_rules: &[String]) -> String {
    if available_rules.is_empty() {
        return String::new();
    }
    // Sorted before take(10): callers pass rule lists in graph-iteration
    // (HashMap) order, and an error hint must not wobble between runs.
    let mut names: Vec<&str> = available_rules.iter().map(String::as_str).collect();
    names.sort_unstable();
    let shown: Vec<&str> = names.into_iter().take(10).collect();
    let mut suffix = format!("; available rules: {}", shown.join(", "));
    if available_rules.len() > shown.len() {
        suffix.push_str(&format!(
            " (and {} more — use 'oxo-flow graph -f tree')",
            available_rules.len() - shown.len()
        ));
    }
    suffix
}

/// Unified error type for oxo-flow core operations.
///
/// All public API functions in `oxo-flow-core` return `Result<T, OxoFlowError>`.
/// Error variants are designed to carry enough context (rule names, file paths,
/// suggestions) for actionable error messages.
#[derive(Debug, thiserror::Error)]
pub enum OxoFlowError {
    /// Error parsing a workflow configuration file.
    #[error("config error: {message}")]
    Config { message: String },

    /// Error parsing an `.oxoflow` file.
    #[error("parse error in {path}: {message}")]
    Parse { path: PathBuf, message: String },

    /// The workflow file does not exist — reported separately from a parse
    /// error so a typo'd path is never mislabeled as a syntax problem
    /// (issue #142 persona testing).
    #[error("workflow file not found: {0}")]
    WorkflowNotFound(PathBuf),

    /// A cycle was detected in the workflow DAG.
    #[error("cycle detected in workflow DAG: {details}")]
    CycleDetected { details: String },

    /// Another live process holds the workdir lock (concurrent runs, issue #70).
    #[error("workdir is locked by another oxo-flow process: {path}")]
    WorkdirLocked { path: PathBuf },

    /// A rule references an input that no other rule produces and no source file exists.
    #[error("missing input for rule '{rule}': {path}")]
    MissingInput { rule: String, path: String },

    /// Duplicate rule names in a workflow.
    #[error("duplicate rule name: '{name}'")]
    DuplicateRule { name: String },

    /// A requested rule was not found. The available-rule list rides in the
    /// Display output (bounded) because it is the actionable half of the
    /// message; `suggestion()` repeats it for surfaces that render hints.
    #[error("rule not found: '{name}'{}", rule_not_found_suffix(available_rules))]
    RuleNotFound {
        name: String,
        available_rules: Vec<String>,
    },

    /// A target names a declared output artifact produced by more than one
    /// rule. Resolving it to "the first producer" would silently run a
    /// different subset than the user asked for, so the ambiguity is an
    /// error instead.
    #[error(
        "target '{target}' is ambiguous: the output is produced by rules {}",
        producers.join(", ")
    )]
    AmbiguousTarget {
        target: String,
        producers: Vec<String>,
    },

    /// Error executing a task.
    #[error("execution error in rule '{rule}': {message}")]
    Execution { rule: String, message: String },

    /// A required rule failed under fail-fast (`keep_going = false`) and the
    /// driver halted further dispatch (issue #1634). Carries the settled job
    /// records so the caller can persist and summarize the partial run,
    /// mirroring [`Self::Cancelled`].
    #[error("execution error in rule '{rule}': {message}")]
    RequiredFailureHalt {
        rule: String,
        message: String,
        records: Vec<crate::executor::JobRecord>,
    },

    /// A task exited with a non-zero exit code.
    #[error("rule '{rule}' failed with exit code {code}")]
    TaskFailed { rule: String, code: i32 },

    /// Environment-related error (conda, docker, singularity, etc.).
    #[error("environment error ({kind}): {message}")]
    Environment { kind: String, message: String },

    /// Error during report generation.
    #[error("report error: {message}")]
    Report { message: String },

    /// Wildcard expansion error.
    #[error("wildcard error in rule '{rule}': {message}")]
    Wildcard { rule: String, message: String },

    /// I/O error wrapper.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// TOML deserialization error. `toml::de::Error`'s own Display already
    /// reads "TOML parse error at line …/column …" — no prefix here, or the
    /// message doubles (issue #907 P3-11).
    #[error(transparent)]
    Toml(#[from] toml::de::Error),

    /// Serialization error.
    #[error("serialization error: {0}")]
    SerdeJson(#[from] serde_json::Error),

    /// Template rendering error.
    #[error("template error: {0}")]
    Template(#[from] tera::Error),

    /// Scheduler-related error.
    #[error("scheduler error: {message}")]
    Scheduler { message: String },

    /// Container packaging error.
    #[error("container error: {message}")]
    Container { message: String },

    /// Validation error with diagnostic details.
    #[error("validation error: {message}")]
    Validation {
        message: String,
        /// Rule that triggered the error, if applicable.
        rule: Option<String>,
        /// Suggested fix, if available.
        suggestion: Option<String>,
    },

    /// Checkpoint persistence error (save/load/corrupt).
    #[error("checkpoint error: {message}")]
    Checkpoint {
        message: String,
        /// Path to the checkpoint file, if applicable.
        path: Option<PathBuf>,
    },

    /// Output integrity verification failure.
    #[error("integrity error: {message}")]
    Integrity {
        message: String,
        /// Files that failed verification.
        failed_files: Vec<String>,
    },

    /// Resource group exhaustion - rule requires more of a named group
    /// (e.g. GPUs) than the workflow declares in `[resource_groups]`, or
    /// the group is not declared at all. Waiting can never satisfy this.
    #[error(
        "resource exhausted: rule '{rule}' requires {required} of resource group '{group}' (declared capacity: {available})"
    )]
    ResourceGroupExhausted {
        rule: String,
        group: String,
        required: u32,
        available: u32,
    },

    /// Resource group busy under the `wait = "fail"` policy - the rule needs
    /// the named group now, but the group is legitimately at capacity (its
    /// declared maximum is not exceeded, so this is contention, not an
    /// impossible request). Unlike [`Self::ResourceGroupExhausted`], waiting
    /// could satisfy it - the workflow simply asked to fail fast instead.
    #[error(
        "resource busy: rule '{rule}' requires {required} of resource group '{group}' which is at capacity right now ({available} free); [resource_groups.{group}] declares wait = \"fail\""
    )]
    ResourceGroupBusy {
        rule: String,
        group: String,
        required: u32,
        available: u32,
    },

    /// The run received an interrupt signal (Ctrl-C / SIGTERM / SIGHUP) and
    /// cancelled its in-flight work. Carries the interrupted job records so
    /// the caller can persist them before exiting — dropping them would lose
    /// the only truthful account of what the signal interrupted.
    #[error("{message}")]
    Cancelled {
        message: String,
        records: Vec<crate::executor::JobRecord>,
        signal_name: String,
        exit_code: i32,
    },
}

impl OxoFlowError {
    /// Returns an actionable suggestion for how to fix or investigate this error.
    ///
    /// Provides context-specific advice based on the error variant to help
    /// users quickly resolve common problems.
    pub fn suggestion(&self) -> Option<String> {
        match self {
            OxoFlowError::Config { message } => {
                if message.contains("missing") {
                    Some("check your .oxoflow file for missing required fields".to_string())
                } else if message.contains("type") {
                    Some("verify that field types match the expected format".to_string())
                } else {
                    Some("run 'oxo-flow validate' to check your configuration".to_string())
                }
            }
            OxoFlowError::Parse { path, message } => {
                let mut hint = format!("check the TOML syntax in '{}'", path.display());
                if message.contains("missing escaped value")
                    || message.contains("invalid escape")
                    || message.contains("expected")
                {
                    hint.push_str(
                        ". Hint: TOML double-quoted strings require escaping special characters like '$' and '\\'. \
                         Use triple-quoted strings (\"\"\"...\"\"\") or single-quoted strings ('...') for shell commands.",
                    );
                }
                Some(hint)
            }
            OxoFlowError::CycleDetected { .. } => Some(
                "review rule input/output patterns and depends_on fields to break the circular dependency".to_string(),
            ),
            OxoFlowError::WorkdirLocked { path } => Some(format!(
                "another oxo-flow run is active in this workdir ('{}') — wait for it to finish; \
                 the lock releases automatically when that process exits",
                path.display()
            )),
            OxoFlowError::MissingInput { rule, path } => Some(format!(
                "ensure '{}' is produced by another rule or exists as a source file. \
                 Check rule '{}' inputs for typos",
                path, rule
            )),
            OxoFlowError::DuplicateRule { name } => Some(format!(
                "rename one of the rules named '{}' to a unique name",
                name
            )),
            OxoFlowError::RuleNotFound {
                name,
                available_rules,
            } => {
                // The rule list rides in the Display output; do not repeat it
                // here. Point at the full listing when the list is empty or
                // was truncated to ten names.
                if available_rules.is_empty() {
                    Some(format!("check for typos in '{}'", name))
                } else if available_rules.len() > 10 {
                    Some("use 'oxo-flow graph -f tree' to list all rules".to_string())
                } else {
                    None
                }
            }
            OxoFlowError::AmbiguousTarget { producers, .. } => Some(format!(
                "target one of the producing rules by name instead: {}",
                producers.join(", ")
            )),
            OxoFlowError::Execution { rule, message } => {
                if message.contains("permission") {
                    Some(format!("check file permissions for rule '{}'", rule))
                } else if message.contains("not found") {
                    Some(format!(
                        "ensure the required tools are installed for rule '{}'",
                        rule
                    ))
                } else {
                    Some(format!("check stderr output and logs for rule '{}'", rule))
                }
            }
            OxoFlowError::RequiredFailureHalt { rule, .. } => {
                Some(format!("check stderr output and logs for rule '{}'", rule))
            }
            OxoFlowError::TaskFailed { rule, code } => Some(format!(
                "rule '{}' exited with code {}. Check the rule's log file or run with -v for verbose output",
                rule, code
            )),
            OxoFlowError::Environment { kind, .. } => match kind.as_str() {
                "conda" => Some(
                    "ensure conda is installed and the environment YAML is valid".to_string(),
                ),
                "docker" => Some(
                    "ensure Docker is running and the image reference is correct".to_string(),
                ),
                "singularity" => Some(
                    "ensure Singularity/Apptainer is installed and the image is accessible"
                        .to_string(),
                ),
                "pixi" => Some(
                    "ensure pixi is installed and the project manifest is valid".to_string(),
                ),
                "venv" => Some(
                    "ensure Python is installed and the requirements file exists".to_string(),
                ),
                _ => Some(format!("check your {} environment configuration", kind)),
            },
            OxoFlowError::Wildcard { rule, .. } => Some(format!(
                "check wildcard patterns in rule '{}'. Ensure input files exist for pattern discovery",
                rule
            )),
            OxoFlowError::Validation { suggestion, .. } => suggestion.clone(),
            OxoFlowError::Checkpoint { path, .. } => {
                if let Some(p) = path {
                    Some(format!(
                        "try deleting the checkpoint file '{}' and re-running",
                        p.display()
                    ))
                } else {
                    Some("delete the checkpoint file (or its directory) and re-run".to_string())
                }
            }
            OxoFlowError::Integrity { failed_files, .. } => {
                if failed_files.is_empty() {
                    Some("re-run the workflow to regenerate outputs".to_string())
                } else {
                    Some(format!(
                        "re-run the rules that produce: {}",
                        failed_files.join(", ")
                    ))
                }
            }
            OxoFlowError::ResourceGroupExhausted {
                group,
                required,
                available,
                ..
            } => Some(format!(
                "reduce the '{group}' requirement from {required} to {available} or lower, or declare a larger capacity in [resource_groups]"
            )),
            OxoFlowError::ResourceGroupBusy { group, .. } => Some(format!(
                "retry when the '{group}' group is free, raise its capacity in [resource_groups], or set [resource_groups.{group}] wait = \"queue\" to wait for a slot instead of failing"
            )),
            _ => None,
        }
    }
}

/// Convenience alias for `Result<T, OxoFlowError>`.
pub type Result<T> = std::result::Result<T, OxoFlowError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_config() {
        let err = OxoFlowError::Config {
            message: "missing field".to_string(),
        };
        assert_eq!(err.to_string(), "config error: missing field");
    }

    #[test]
    fn error_display_cycle() {
        let err = OxoFlowError::CycleDetected {
            details: "A -> B -> A".to_string(),
        };
        assert!(err.to_string().contains("cycle detected"));
    }

    #[test]
    fn error_display_task_failed() {
        let err = OxoFlowError::TaskFailed {
            rule: "bwa_align".to_string(),
            code: 1,
        };
        assert!(err.to_string().contains("exit code 1"));
    }

    #[test]
    fn error_display_scheduler() {
        let err = OxoFlowError::Scheduler {
            message: "no available slots".to_string(),
        };
        assert_eq!(err.to_string(), "scheduler error: no available slots");
    }

    #[test]
    fn error_display_container() {
        let err = OxoFlowError::Container {
            message: "build failed".to_string(),
        };
        assert_eq!(err.to_string(), "container error: build failed");
    }

    #[test]
    fn error_display_validation_with_suggestion() {
        let err = OxoFlowError::Validation {
            message: "empty rule name".to_string(),
            rule: Some("step1".to_string()),
            suggestion: Some("provide a non-empty name".to_string()),
        };
        assert!(err.to_string().contains("empty rule name"));
    }

    #[test]
    fn error_display_checkpoint() {
        let err = OxoFlowError::Checkpoint {
            message: "corrupt checkpoint file".to_string(),
            path: Some(PathBuf::from("/work/.oxo-flow/checkpoint.json")),
        };
        assert!(err.to_string().contains("checkpoint error"));
        assert!(err.to_string().contains("corrupt"));
    }

    #[test]
    fn error_display_integrity() {
        let err = OxoFlowError::Integrity {
            message: "output checksums do not match".to_string(),
            failed_files: vec!["output.bam".to_string()],
        };
        assert!(err.to_string().contains("integrity error"));
    }

    #[test]
    fn error_suggestion_config() {
        let err = OxoFlowError::Config {
            message: "missing field 'name'".to_string(),
        };
        let suggestion = err.suggestion();
        assert!(suggestion.is_some());
        assert!(suggestion.unwrap().contains("missing"));
    }

    #[test]
    fn error_suggestion_cycle() {
        let err = OxoFlowError::CycleDetected {
            details: "a → b → a".to_string(),
        };
        let suggestion = err.suggestion();
        assert!(suggestion.is_some());
        assert!(suggestion.unwrap().contains("circular dependency"));
    }

    #[test]
    fn rule_not_found_display_lists_available_rules() {
        let err = OxoFlowError::RuleNotFound {
            name: "algn".to_string(),
            available_rules: vec!["fastqc".to_string(), "align".to_string()],
        };
        let msg = err.to_string();
        assert!(msg.contains("rule not found: 'algn'"), "{msg}");
        assert!(
            // Sorted before the take(10) cap — the hint must not wobble with
            // the caller's graph-iteration order.
            msg.contains("available rules: align, fastqc"),
            "the actionable half of the error must survive Display: {msg}"
        );
        assert!(
            err.suggestion().is_none(),
            "no duplicate hint for short lists"
        );
    }

    #[test]
    fn rule_not_found_display_bounds_long_rule_lists() {
        // Deliberately unsorted input: the hint must sort internally
        // (deterministic display) and cap at ten names.
        let rules: Vec<String> = (0..25).rev().map(|i| format!("rule{i}")).collect();
        let err = OxoFlowError::RuleNotFound {
            name: "missing".to_string(),
            available_rules: rules,
        };
        let msg = err.to_string();
        assert!(msg.contains("rule0,"), "{msg}");
        assert!(
            !msg.contains("rule18"),
            "must cap at ten names (rule0..rule9): {msg}"
        );
        assert!(msg.contains("and 15 more"), "{msg}");
        assert!(
            err.suggestion()
                .is_some_and(|s| s.contains("oxo-flow graph")),
            "truncated lists must point at the full listing"
        );
    }

    #[test]
    fn rule_not_found_with_no_rules_keeps_message_clean() {
        let err = OxoFlowError::RuleNotFound {
            name: "align".to_string(),
            available_rules: Vec::new(),
        };
        assert_eq!(err.to_string(), "rule not found: 'align'");
    }

    #[test]
    fn ambiguous_target_display_names_every_producer() {
        let err = OxoFlowError::AmbiguousTarget {
            target: "out/shared.txt".to_string(),
            producers: vec!["p1".to_string(), "p2".to_string()],
        };
        let msg = err.to_string();
        assert!(msg.contains("out/shared.txt"), "{msg}");
        assert!(msg.contains("p1, p2"), "{msg}");
        assert!(
            err.suggestion()
                .is_some_and(|s| s.contains("p1, p2") && s.contains("by name")),
            "the suggestion must name the concrete rules"
        );
    }

    #[test]
    fn error_suggestion_task_failed() {
        let err = OxoFlowError::TaskFailed {
            rule: "align".to_string(),
            code: 1,
        };
        let suggestion = err.suggestion();
        assert!(suggestion.is_some());
        assert!(suggestion.unwrap().contains("verbose"));
    }

    #[test]
    fn error_suggestion_environment() {
        let err = OxoFlowError::Environment {
            kind: "conda".to_string(),
            message: "env not found".to_string(),
        };
        let suggestion = err.suggestion();
        assert!(suggestion.is_some());
        assert!(suggestion.unwrap().contains("conda"));
    }

    #[test]
    fn error_suggestion_resource_group_exhausted() {
        let err = OxoFlowError::ResourceGroupExhausted {
            rule: "gpu_job".into(),
            group: "gpu".into(),
            required: 2,
            available: 1,
        };
        let s = err.suggestion();
        assert!(s.is_some());
        let s = s.unwrap();
        assert!(s.contains("reduce") && s.contains("gpu"));
    }

    #[test]
    fn error_display_missing_input() {
        let err = OxoFlowError::MissingInput {
            rule: "align".into(),
            path: "raw/reads.fq".into(),
        };
        assert!(err.to_string().contains("missing input"));
        assert!(err.to_string().contains("align"));
    }

    #[test]
    fn error_display_duplicate_rule() {
        let err = OxoFlowError::DuplicateRule {
            name: "step1".into(),
        };
        assert!(err.to_string().contains("duplicate"));
    }

    #[test]
    fn error_display_execution() {
        let err = OxoFlowError::Execution {
            rule: "bwa".into(),
            message: "permission denied".into(),
        };
        assert!(err.to_string().contains("permission denied"));
    }

    #[test]
    fn error_display_wildcard() {
        let err = OxoFlowError::Wildcard {
            rule: "expand".into(),
            message: "no files matched pattern".into(),
        };
        assert!(err.to_string().contains("wildcard"));
        assert!(err.to_string().contains("no files matched"));
    }

    #[test]
    fn error_display_toml_is_not_double_prefixed() {
        // `toml::de::Error`'s own Display already reads "TOML parse error at
        // line …" — the transparent wrapper must not prepend another copy
        // (issue #907 P3-11).
        let err: OxoFlowError = "not valid [ toml"
            .parse::<toml::Value>()
            .expect_err("malformed input")
            .into();
        let text = err.to_string();
        assert!(
            text.starts_with("TOML parse error"),
            "toml's own Display must lead the message: {text}"
        );
        assert!(
            !text.contains("TOML parse error: TOML parse error"),
            "the prefix must not double: {text}"
        );
    }
}
