//! Structural E-code validation passes for `validate_format`.

mod checkpoint;
mod environment;
mod fanout;
mod graph;
mod missing_inputs;
mod paths;
mod rules;
mod shell;
mod wildcards;

use crate::config::WorkflowConfig;
use crate::format::FORMAT_VERSION;
use crate::format::placeholders;
use crate::format::{Severity, ValidationResult};

// One expansion-domain-aware producer definition for `validate`/`lint` and
// the W020 pass (audit C2 / round-2 B1).
pub use environment::environment_backend_findings;
pub use environment::gpu_selection_diagnostics;
pub use environment::gpu_selection_findings;
pub use environment::operator_environment_findings;
pub use environment::operator_preference_diagnostics;
pub use missing_inputs::collect_missing_inputs;
pub use paths::expanded_produced_path_set;
pub use paths::expanded_produced_paths;
pub use paths::expanded_produced_paths_by_template;
pub use paths::expanded_produced_paths_by_template_set;

/// Perform deep validation of a workflow configuration.
///
/// Goes beyond basic TOML parsing to check:
/// - Required fields and valid types
/// - Rule name conventions
/// - Input/output pattern validity
/// - DAG cycle detection
/// - Resource constraint consistency
/// - Environment specification validity
/// - Wildcard consistency between inputs and outputs
///
/// E005: references to undefined config variables across a rule's shell,
/// script, input/output paths, and `when` condition.
///
/// The single source of truth shared by `validate` (E005 diagnostics) and
/// `run`/`dry-run` (hard gate before execution, issue #142 H1): a typo'd
/// config key must never silently expand to the literal placeholder text
/// and exit 0 with wrong data. `when` conditions reference keys bare
/// (`config.enabled`), the other surfaces use the `{config.key}` brace form.
pub fn validate_format(config: &WorkflowConfig) -> ValidationResult {
    let mut diagnostics = Vec::new();

    rules::check_workflow_name(config, &mut diagnostics);

    // Validate each rule
    for rule in &config.rules {
        rules::check_rule_validity(rule, &mut diagnostics);
        rules::check_runnable_command(rule, &mut diagnostics);
        wildcards::check_output_wildcards(rule, config, &mut diagnostics);
        rules::check_memory_spec(rule, &mut diagnostics);

        // E005: Undefined config variable references — shared with the
        // run/dry-run pre-execution gate (issue #142 H1), so validate and
        // run cannot drift on what counts as defined.
        diagnostics.extend(placeholders::undefined_config_refs(rule, config));

        // E024 (issue #1463 F1): a reserved engine placeholder the rule
        // declares no value for — statically decidable, and a guaranteed
        // execution-time failure (the same detector the run/dry-run
        // plan-time gate uses, so the surfaces cannot disagree).
        diagnostics.extend(placeholders::reserved_placeholder_refs(rule, config));

        environment::check_environment_shell_safety(rule, &mut diagnostics);
        environment::check_unqualified_docker_image(rule, &mut diagnostics);
    }

    // Issue #1718: workflow-level environment specs (`[env_groups]`,
    // `[defaults] environment`) expand `{config.*}` too — an undefined key
    // there is the same E005 as a rule-surface reference.
    diagnostics.extend(placeholders::undefined_config_env_refs(config));

    environment::check_environment_backend_ambiguity(config, &mut diagnostics);
    checkpoint::check_checkpoint_manifest(config, &mut diagnostics);
    checkpoint::check_checkpoint_fanout(config, &mut diagnostics);
    graph::check_rule_references(config, &mut diagnostics);
    graph::check_env_groups(config, &mut diagnostics);
    shell::check_shell_safety(config, &mut diagnostics);
    paths::check_path_safety(config, &mut diagnostics);
    graph::check_dag_and_types(config, &mut diagnostics);
    wildcards::check_wildcard_constraints(config, &mut diagnostics);
    wildcards::check_inline_wildcard_constraints(config, &mut diagnostics);
    fanout::check_fanout_domains(config, &mut diagnostics);
    fanout::check_empty_sample_groups(config, &mut diagnostics);

    let valid = !diagnostics.iter().any(|d| d.severity == Severity::Error);

    ValidationResult {
        valid,
        diagnostics,
        format_version: FORMAT_VERSION.to_string(),
    }
}
