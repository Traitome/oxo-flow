use crate::config::WorkflowConfig;
use crate::config::expand_config_vars_in_path;
use crate::format::{Diagnostic, Severity};

/// Concrete output paths the workflow can actually produce, after expanding
/// it with the same plan-time machinery `dry-run`/`run` use
/// (`apply_defaults` + `expand_wildcards`).
///
/// The single producer definition shared by `validate`/`lint` (the CLI's
/// `collect_missing_inputs`) and the W020 pass below — retyping this
/// comparison is how wildcard-produced intermediates ended up reported as
/// missing while `dry-run` called the same inputs produced (audit C2).
///
/// Matching is **expansion-domain aware**, never literal template matching:
/// the clone is expanded through every declared domain (`[[sample_groups]]`,
/// `[[pairs]]`, `scatter` `values`/`values_from`, `[[values]]`,
/// `sample_pattern`/`pairs_pattern`, and `expand_inputs` injections), and
/// [`crate::readiness::produced_paths`] yields the concrete outputs every
/// instance declares. A path is producible only when it appears in that set.
///
/// `None` means the domain cannot be expanded (for example a declared
/// `sample_pattern` that matched no files); callers must then treat the
/// input as missing. The conservative verdict is deliberate: a path that
/// cannot be proven producible must never be silently suppressed
/// (round-2 B1 — `scatter = { variable = "chr", values_from = ... }` used
/// to match `chr9` against the literal `{chr}` template).
pub fn expanded_produced_paths(
    config: &WorkflowConfig,
) -> Option<std::collections::HashSet<String>> {
    let mut expanded = config.clone();
    expanded.apply_defaults();
    if expanded.expand_wildcards().is_err() {
        return None;
    }
    Some(crate::readiness::produced_paths(&expanded))
}

pub(super) fn check_path_safety(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
    // Concrete outputs producible under the declared expansion domains.
    // Computed once per validation pass (expansion is not free for large
    // scatter/values matrices); `None` means the domain cannot be expanded,
    // in which case no concrete input can be *proven* producible.
    let producible = expanded_produced_paths(config);
    // E009 + W020: Path safety + input existence validation
    for rule in &config.rules {
        // A rule whose `when` evaluates false under the current config can
        // never run in this configuration — its inputs existing locally is
        // irrelevant, and requiring it makes validate non-portable for
        // pipelines that reference environment-specific bundles behind
        // when gates (issue #493 regression: #478's config expansion
        // exposed gated rules' absolute inputs to E010). Same stance as
        // the scientific preflight (issue #263). Conditions referencing
        // engine wildcards cannot resolve plan-time and evaluate
        // conservatively true, keeping the check for genuinely runnable
        // rules. Path-safety lints (E009/W017/W018) below stay active:
        // they lint the declared text, not the machine state.
        let rule_gated_off = rule.when.as_deref().is_some_and(|when| {
            !crate::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                when,
                &config.config,
                &std::collections::HashMap::new(),
                config.base_dir(),
            )
        });
        // A scatter rule that fans out over zero values produces zero
        // instances — it can never run, so its inputs existing locally is
        // irrelevant (issue #616, same stance as the `when` gate above).
        // Values-resolution semantics live in the shared predicate
        // (config `scatter_fan_out_is_empty`): an unresolvable
        // `values_from` is NOT empty — validate keeps the existence check
        // so a typo surfaces instead of silently passing.
        let rule_scatter_empty = config.scatter_fan_out_is_empty(rule);
        // Check for path traversal (..) in inputs
        for input in &rule.input {
            // W020: Warn about non-existent concrete input files (non-wildcard, non-generated)
            // E010: Error only for absolute paths that don't exist (unambiguous failure)
            // `{config.*}` resolves first (issue #467): a config-routed
            // input is a real path at run time and must be
            // existence-checked, and a concrete input produced under a
            // config-routed output template must not be flagged missing.
            // `{sample}`-style engine wildcards stay unexpanded and keep
            // the input skipped. The E009/W017/W018 traversal checks below
            // deliberately stay on the RAW template: expanding there would
            // flood legitimate absolute reference configs with W017 noise.
            let is_dir_pattern = matches!(&rule.input, crate::rule::FilePatterns::Dir { .. });
            let expanded_input = expand_config_vars_in_path(input, &config.config);
            let is_concrete = !expanded_input.contains('{')
                && !expanded_input.contains('*')
                && !expanded_input.contains('?')
                && !expanded_input.contains("..")
                && !is_dir_pattern;
            if is_concrete
                && !rule_gated_off
                && !rule_scatter_empty
                && !std::path::Path::new(&expanded_input).exists()
            {
                // A concrete input is produced only when the expanded
                // workflow actually declares that path. Expansion-domain
                // aware (`out/{sample}.txt` produces `out/A.txt` only when
                // `A` is a declared sample instance), so a scatter/values
                // domain can never hide a path it does not bind.
                let generated_by_upstream = producible
                    .as_ref()
                    .is_some_and(|produced| produced.contains(&expanded_input));
                if !generated_by_upstream {
                    let is_absolute = expanded_input.starts_with('/');
                    // Optional rules treat missing inputs as warnings, not errors
                    let severity = if rule.optional.is_optional() {
                        Severity::Warning
                    } else if is_absolute {
                        Severity::Error
                    } else {
                        Severity::Warning
                    };
                    diagnostics.push(Diagnostic {
                        severity,
                        message: format!("input file '{}' does not exist", expanded_input),
                        rule: Some(rule.name.clone()),
                        code: if severity == Severity::Error {
                            "E010".to_string()
                        } else {
                            "W020".to_string()
                        },
                        suggestion: Some(
                            if rule.optional.is_optional() {
                                "this rule is optional — missing input will cause it to be skipped at execution time"
                            } else if is_absolute {
                                "verify the absolute file path; this file must exist before workflow execution"
                            } else {
                                "verify the file path relative to the workflow directory or ensure it is generated upstream"
                            }
                            .to_string(),
                        ),
                        coercion_rule: None,
                    });
                }
            }
            if input.contains("..") {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "input path '{}' contains '..' which may escape the working directory",
                        input
                    ),
                    rule: Some(rule.name.clone()),
                    code: "E009".to_string(),
                    suggestion: Some(
                        "avoid using '..' in input paths; define the external directory in [config] and reference it as {{config.name}}"
                            .to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            // Check for absolute paths
            if input.starts_with('/') {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("input path '{}' is an absolute path", input),
                    rule: Some(rule.name.clone()),
                    code: "W017".to_string(),
                    suggestion: Some(
                        "use relative paths within the workflow directory".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            // Check for home directory references
            if input.starts_with('~') {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("input path '{}' references home directory", input),
                    rule: Some(rule.name.clone()),
                    code: "W018".to_string(),
                    suggestion: Some(
                        "use relative paths within the workflow directory".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
        }

        // Check for path traversal (..) in outputs
        for output in &rule.output {
            if output.contains("..") {
                diagnostics.push(Diagnostic {
                    severity: Severity::Error,
                    message: format!(
                        "output path '{}' contains '..' which may escape the working directory",
                        output
                    ),
                    rule: Some(rule.name.clone()),
                    code: "E009".to_string(),
                    suggestion: Some(
                        "avoid using '..' in output paths; keep all outputs within the workflow directory"
                            .to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            // Check for absolute paths
            if output.starts_with('/') {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("output path '{}' is an absolute path", output),
                    rule: Some(rule.name.clone()),
                    code: "W017".to_string(),
                    suggestion: Some(
                        "use relative paths within the workflow directory".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
            // Check for home directory references
            if output.starts_with('~') {
                diagnostics.push(Diagnostic {
                    severity: Severity::Warning,
                    message: format!("output path '{}' references home directory", output),
                    rule: Some(rule.name.clone()),
                    code: "W018".to_string(),
                    suggestion: Some(
                        "use relative paths within the workflow directory".to_string(),
                    ),
                    coercion_rule: None,
                });
            }
        }
    }
}
