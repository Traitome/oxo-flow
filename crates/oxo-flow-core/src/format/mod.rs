//! .oxoflow file format specification, validation, formatting, and linting.
// Accesses deprecated `Rule::threads` / `Rule::memory` for linting and
// canonical formatting output.
#![allow(deprecated)]
//!
//! This module provides utilities for working with .oxoflow files beyond
//! basic TOML parsing — including deep validation, best-practice linting,
//! canonical formatting, and format version management.

mod diff;
mod lint;
mod placeholders;
mod render;
mod schema;
mod secrets;
mod shell;
mod stats;
mod validate;

pub use diff::{WorkflowDiff, diff_workflows};
pub use lint::lint_format;
pub use placeholders::{
    INVALID_WHEN_GATE_HEADER, UNDEFINED_CONFIG_GATE_HEADER, VALUES_NAMESPACE_DIAGNOSTIC_MARKER,
    VALUES_NAMESPACE_SURFACE_DIAGNOSTIC_MARKER, fix_undefined_config_keys,
    is_values_namespace_placeholder_diagnostic, is_values_namespace_surface_diagnostic,
    plan_gate_error_message, reserved_placeholder_findings, reserved_placeholder_refs,
    unconditional_reserved_placeholder_findings, undefined_config_env_refs, undefined_config_refs,
};
pub use render::format_workflow;
pub use schema::{check_format_version, verify_schema};
pub use secrets::scan_for_secrets;
pub use shell::shell_blocking_pattern;
pub use stats::{WorkflowStats, workflow_stats, workflow_stats_with_prefer};
pub use validate::collect_missing_inputs;
pub use validate::environment_backend_findings;
pub use validate::expanded_produced_path_set;
pub use validate::expanded_produced_paths;
pub use validate::expanded_produced_paths_by_template;
pub use validate::expanded_produced_paths_by_template_set;
pub use validate::gpu_selection_diagnostics;
pub use validate::gpu_selection_findings;
pub use validate::operator_environment_findings;
pub use validate::operator_preference_diagnostics;
pub use validate::validate_format;

use serde::{Deserialize, Serialize};

/// Current .oxoflow format specification version.
pub const FORMAT_VERSION: &str = "1.0";

/// Severity level for validation and lint messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Severity {
    /// Informational note.
    Info,
    /// Suggestion for improvement.
    Warning,
    /// Must be fixed for the workflow to be valid.
    Error,
}

impl std::fmt::Display for Severity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Severity::Info => write!(f, "info"),
            Severity::Warning => write!(f, "warning"),
            Severity::Error => write!(f, "error"),
        }
    }
}

/// A single diagnostic message from validation or linting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Severity of the issue.
    pub severity: Severity,
    /// Human-readable message.
    pub message: String,
    /// Optional rule name this diagnostic relates to.
    pub rule: Option<String>,
    /// Diagnostic code for programmatic handling (e.g. "E001", "W001").
    pub code: String,
    /// Optional suggestion for how to fix the issue.
    #[serde(default)]
    pub suggestion: Option<String>,
    /// Optional synthesized command that mechanically converts the produced
    /// value into the expected one (BioTypes). Present only when the checker
    /// could synthesize a concrete coercion rule; `None` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coercion_rule: Option<String>,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "[{}] {}: {}", self.code, self.severity, self.message)?;
        if let Some(ref rule) = self.rule {
            write!(f, " (rule: {})", rule)?;
        }
        if let Some(ref suggestion) = self.suggestion {
            write!(f, " — hint: {}", suggestion)?;
        }
        if let Some(ref coercion) = self.coercion_rule {
            write!(f, " — coercion: {}", coercion)?;
        }
        Ok(())
    }
}

/// Result of validating a workflow file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationResult {
    /// Whether the workflow is valid (no errors).
    pub valid: bool,
    /// List of diagnostic messages.
    pub diagnostics: Vec<Diagnostic>,
    /// Format version detected.
    pub format_version: String,
}

impl ValidationResult {
    /// Returns true if there are any errors.
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    /// Returns only error diagnostics.
    pub fn errors(&self) -> Vec<&Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .collect()
    }

    /// Returns only warning diagnostics.
    pub fn warnings(&self) -> Vec<&Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .collect()
    }
}

#[cfg(test)]
mod tests;
