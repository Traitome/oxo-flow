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
    expanded_produced_path_set(config).map(|produced| produced.paths)
}

/// Origin-tagged version of [`expanded_produced_paths`] (issue #1668):
/// ordinary outputs stay literal while glob-shaped `protected_output`
/// declarations are tagged as patterns.
pub fn expanded_produced_path_set(config: &WorkflowConfig) -> Option<crate::dag::ProducedPaths> {
    expand_for_plan(config).map(|expanded| crate::readiness::produced_path_set(&expanded))
}

/// [`expanded_produced_paths`] grouped by authored rule template name, for
/// callers that also need each rule's own outputs excluded from directory
/// satisfaction (self write-back guard). `None` under the same expansion
/// failure contract as [`expanded_produced_paths`].
pub fn expanded_produced_paths_by_template(
    config: &WorkflowConfig,
) -> Option<std::collections::HashMap<String, std::collections::HashSet<String>>> {
    expanded_produced_paths_by_template_set(config).map(|by_template| {
        by_template
            .into_iter()
            .map(|(name, produced)| (name, produced.paths))
            .collect()
    })
}

/// Origin-tagged version of [`expanded_produced_paths_by_template`]
/// (issue #1668), preserving protected shell-glob claims per rule template.
pub fn expanded_produced_paths_by_template_set(
    config: &WorkflowConfig,
) -> Option<std::collections::HashMap<String, crate::dag::ProducedPaths>> {
    expand_for_plan(config)
        .map(|expanded| crate::readiness::produced_paths_by_template_set(&expanded))
}

/// Plan-expand a workflow (`apply_defaults` + `expand_wildcards`) exactly as
/// `dry-run`/`run` do, or `None` when a declared domain cannot be expanded.
///
/// One expansion feeds both previews below: the producible-output set and the
/// concrete `expand_inputs` entries. Keeping them on the same clone is what
/// makes validate/lint agree with dry-run on what the plan actually reads.
fn expand_for_plan(config: &WorkflowConfig) -> Option<WorkflowConfig> {
    let mut expanded = config.clone();
    expanded.apply_defaults();
    if expanded.expand_wildcards().is_err() {
        return None;
    }
    Some(expanded)
}

/// Concrete `expand_inputs` entries the plan materialized into each rule's
/// input list, grouped under the declaring rule template's name.
///
/// `expand_wildcards` bakes every pattern into `Rule::input` and records the
/// candidate literals (pre-drop-filter) in `expand_inputs_baked`. The
/// intersection is what the rule will actually read: entries dropped because
/// a when-skipped producer no longer exists are absent from `input`, and
/// `{config.*}` tokens are already expanded on both sides. Without this,
/// `validate --json` reported an empty `missing_inputs` and `lint` stayed
/// silent for a `refs/{r}.fa` pattern whose concrete entry was absent, while
/// `dry-run` reported it (audit P1).
///
/// The map is keyed by template name so a fan-out instance's contributions
/// report against the rule the author wrote, and is a `BTreeMap` so the lint
/// stream is deterministic. Empty when expansion fails: lint keeps its
/// warning contract and dry-run reports the expansion error (documented in
/// `commands/validate.md`).
fn materialized_expand_inputs(
    expanded: &WorkflowConfig,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut by_rule: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for rule in &expanded.rules {
        if rule.expand_inputs_baked.is_empty() {
            continue;
        }
        let inputs: std::collections::HashSet<&str> =
            rule.input.iter().map(|path| path.as_str()).collect();
        let template = expanded
            .expansion_templates
            .get(&rule.name)
            .map(|name| name.as_str())
            .unwrap_or(rule.name.as_str());
        let entry = by_rule.entry(template.to_string()).or_default();
        for path in &rule.expand_inputs_baked {
            if inputs.contains(path.as_str()) && !entry.contains(path) {
                entry.push(path.clone());
            }
        }
    }
    by_rule
}

pub(super) fn check_path_safety(config: &WorkflowConfig, diagnostics: &mut Vec<Diagnostic>) {
    // Relative input paths resolve against the workflow file's directory (the
    // same base validate/readiness/run use, issue #1671) rather than the
    // process cwd; in-memory configs without one keep the historical cwd
    // fallback.
    let base_dir = config
        .base_dir()
        .unwrap_or_else(|| std::path::Path::new("."));
    // Plan-expand once: the producible-output set and the concrete
    // `expand_inputs` entries must come from the SAME clone dry-run/run use.
    // `None` means the domain cannot be expanded, in which case no concrete
    // input can be *proven* producible (conservative missing).
    let expanded = expand_for_plan(config);
    let produced_by_template = expanded
        .as_ref()
        .map(crate::readiness::produced_paths_by_template_set);
    let excluded_by_template = produced_by_template
        .as_ref()
        .map(crate::readiness::exclusive_outputs_by_producer_sets);
    let producible: Option<crate::dag::ProducedPaths> =
        produced_by_template.as_ref().map(|by_template| {
            let mut produced = crate::dag::ProducedPaths::default();
            for paths in by_template.values() {
                produced.extend(paths);
            }
            produced
        });
    let materialized = expanded
        .as_ref()
        .map(materialized_expand_inputs)
        .unwrap_or_default();
    // One presence cache per validate pass; rules sharing a directory input
    // (common for aggregator/gather patterns) reuse its resolution instead of
    // re-walking the tree (issue #1670).
    let mut presence_cache = crate::dag::InputPresenceCache::default();
    // E009 + W020: Path safety + input existence validation
    for rule in &config.rules {
        // A rule whose `when` is statically false under the current config
        // can never run in this configuration — its inputs existing locally
        // is irrelevant, and requiring it makes validate non-portable for
        // pipelines that reference environment-specific bundles behind
        // when gates (issue #493 regression: #478's config expansion
        // exposed gated rules' absolute inputs to E010). Same stance as
        // the scientific preflight (issue #263). The shared static probe
        // (`condition_statically_disabled`, issue #1717) resolves braced
        // `{config.<key>}` operands and keeps wildcard/`{meta.*}`/other
        // placeholder-dependent gates conservatively live, keeping the
        // check for genuinely runnable rules. Path-safety lints
        // (E009/W017/W018) below stay active: they lint the declared text,
        // not the machine state.
        let rule_gated_off = rule.when.as_deref().is_some_and(|when| {
            crate::executor::process::condition_statically_disabled(
                when,
                &config.config,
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
        // Concrete paths already covered by the declared `input` loop —
        // an expand_inputs literal that also appears there must not be
        // reported twice.
        let mut checked_inputs: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let input_kind =
            crate::dag::InputPathKind::of_with_config(rule, &config.config_placeholder_values());
        let own_outputs = excluded_by_template
            .as_ref()
            .and_then(|by_template| by_template.get(&rule.name));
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
            // Declared `FilePatterns::Dir` inputs are concrete directories
            // and take the same existence check as `qc/` list-form inputs
            // (filter-aware producer matching below).
            let expanded_input = expand_config_vars_in_path(input, &config.config);
            if expanded_input.is_empty() {
                // Empty config-optional inputs contribute nothing (issue
                // #1668 tenth review).
                continue;
            }
            checked_inputs.insert(expanded_input.clone());
            let is_dir_input = matches!(input_kind, crate::dag::InputPathKind::Dir { .. });
            // Syntactically valid plain glob-shaped inputs are shell-glob
            // patterns, not literal paths: readiness and the run missing-source
            // gate do not flag them as literal missing files (a glob matching
            // nothing is a degenerate set). Malformed globs (`ref/[abc`,
            // `ref/a**b`) are unresolvable and must be reported missing like
            // dry-run/run (issue #1668). A trailing-slash literal directory and
            // declared `FilePatterns::Dir` inputs keep their checks.
            let plain_glob_input = !is_dir_input
                && !expanded_input.ends_with('/')
                && crate::executor::checkpoint::is_glob_pattern(&expanded_input);
            let valid_plain_glob = plain_glob_input
                && crate::executor::checkpoint::is_valid_glob_pattern(&expanded_input);
            let malformed_plain_glob = plain_glob_input && !valid_plain_glob;
            let is_concrete = !expanded_input.contains('{')
                && !valid_plain_glob
                && !expanded_input.contains("..");
            let input_path = base_dir.join(&expanded_input);
            let input_present = if malformed_plain_glob {
                false
            } else {
                crate::dag::input_path_present_cached(
                    &input_kind,
                    &expanded_input,
                    &input_path,
                    &mut presence_cache,
                )
            };
            if is_concrete && !rule_gated_off && !rule_scatter_empty && !input_present {
                // A concrete input is produced only when the expanded
                // workflow actually declares that path. Expansion-domain
                // aware (`out/{sample}.txt` produces `out/A.txt` only when
                // `A` is a declared sample instance), so a scatter/values
                // domain can never hide a path it does not bind. Directory
                // inputs (`qc/`, extensionless paths, declared
                // `FilePatterns::Dir`) are satisfied by any upstream output
                // under the directory — the same matcher the DAG uses to
                // infer the dependency edge, excluding the rule's own
                // write-back outputs.
                let generated_by_upstream = producible.as_ref().is_some_and(|produced| {
                    crate::dag::input_is_produced_excluding_paths(
                        produced,
                        &expanded_input,
                        input_kind.clone(),
                        own_outputs,
                    )
                });
                if !generated_by_upstream {
                    let missing_shape = match &input_kind {
                        crate::dag::InputPathKind::Dir { filter } => MissingInputShape::Directory {
                            filter: filter.as_deref(),
                        },
                        crate::dag::InputPathKind::Plain => {
                            if !plain_glob_input
                                && (expanded_input.ends_with('/')
                                    || crate::dag::looks_like_directory(&expanded_input))
                            {
                                MissingInputShape::Directory { filter: None }
                            } else {
                                MissingInputShape::File
                            }
                        }
                    };
                    push_missing_input(
                        diagnostics,
                        &rule.name,
                        &expanded_input,
                        rule.optional.is_optional(),
                        missing_shape,
                    );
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

        // `expand_inputs` (audit P1): the pattern itself carries `{var}` so
        // the loop above skips it, but plan-time expansion materializes
        // concrete entries into the rule's input list. Check the SAME
        // concrete paths dry-run/run will read — otherwise validate/lint
        // stayed green while dry-run reported the missing reference. Gating,
        // severity, and the produced check match the declared-input loop;
        // entries also declared literally are already covered.
        if !rule_gated_off
            && !rule_scatter_empty
            && let Some(paths) = materialized.get(&rule.name)
        {
            for path in paths {
                let is_concrete = !path.contains('{')
                    && !path.contains('*')
                    && !path.contains('?')
                    && !path.contains("..");
                if !is_concrete || checked_inputs.contains(path) || base_dir.join(path).exists() {
                    continue;
                }
                let generated_by_upstream = producible.as_ref().is_some_and(|produced| {
                    crate::dag::input_is_produced_excluding_paths(
                        produced,
                        path,
                        crate::dag::InputPathKind::Plain,
                        own_outputs,
                    )
                });
                if !generated_by_upstream {
                    push_missing_input(
                        diagnostics,
                        &rule.name,
                        path,
                        rule.optional.is_optional(),
                        MissingInputShape::File,
                    );
                }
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

/// Shape of a missing concrete input for diagnostic wording.
#[derive(Clone, Copy)]
enum MissingInputShape<'a> {
    File,
    Directory { filter: Option<&'a str> },
}

/// Emit the one missing-input diagnostic shape shared by declared inputs and
/// materialized `expand_inputs` entries: optional rules warn (the executor
/// skips them), an absent absolute path is E010, and every other absent
/// relative path is W020. Patterned directory inputs report the directory
/// plus filter and the "missing or no matching entry" contract instead of
/// claiming a file is absent (issue #1668 ninth review).
fn push_missing_input(
    diagnostics: &mut Vec<Diagnostic>,
    rule_name: &str,
    path: &str,
    optional: bool,
    shape: MissingInputShape<'_>,
) {
    let is_absolute = path.starts_with('/');
    let severity = if optional || !is_absolute {
        Severity::Warning
    } else {
        Severity::Error
    };
    let (message, suggestion) = match shape {
        MissingInputShape::Directory {
            filter: Some(filter),
        } => (
            format!(
                "input directory '{path}' (pattern '{filter}') is missing or has no matching entry"
            ),
            if optional {
                "this rule is optional — missing input will cause it to be skipped at execution time"
                    .to_string()
            } else if is_absolute {
                "verify the absolute directory path and pattern; the directory must contain a matching entry before workflow execution"
                    .to_string()
            } else {
                "verify the directory path relative to the workflow directory and that it contains a matching entry for the pattern, or ensure it is generated upstream"
                    .to_string()
            },
        ),
        MissingInputShape::Directory { filter: None } => (
            format!("input directory '{path}' does not exist"),
            if optional {
                "this rule is optional — missing input will cause it to be skipped at execution time"
                    .to_string()
            } else if is_absolute {
                "verify the absolute directory path; this directory must exist before workflow execution"
                    .to_string()
            } else {
                "verify the directory path relative to the workflow directory or ensure it is generated upstream"
                    .to_string()
            },
        ),
        MissingInputShape::File => (
            format!("input file '{path}' does not exist"),
            if optional {
                "this rule is optional — missing input will cause it to be skipped at execution time"
                    .to_string()
            } else if is_absolute {
                "verify the absolute file path; this file must exist before workflow execution"
                    .to_string()
            } else {
                "verify the file path relative to the workflow directory or ensure it is generated upstream"
                    .to_string()
            },
        ),
    };
    diagnostics.push(Diagnostic {
        severity,
        message,
        rule: Some(rule_name.to_string()),
        code: if severity == Severity::Error {
            "E010".to_string()
        } else {
            "W020".to_string()
        },
        suggestion: Some(suggestion),
        coercion_rule: None,
    });
}
