//! Pure workflow domain logic — zero HTTP dependency.
//!
//! Each function takes plain Rust types and returns `Result<T, String>`.
//! Suitable for reuse from handlers, CLI commands, or tests without
//! coupling to axum or any web framework.

use oxo_flow_core::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;

use super::types::*;

// ---------------------------------------------------------------------------
// Parse
// ---------------------------------------------------------------------------

/// Parse TOML content into a structured pipeline representation.
///
/// Returns [`ParseResponse`] with DAG information, rule summaries, and
/// workflow statistics.  Pure function, zero side effects.
pub fn parse_pipeline(
    toml_content: &str,
    _format_version: Option<&str>,
) -> Result<ParseResponse, String> {
    let config = WorkflowConfig::parse(toml_content).map_err(|e| format!("Parse error: {e}"))?;

    let operator_prefer = web_operator_prefer(&config);
    let rules: Vec<RuleSummary> = config
        .rules
        .iter()
        .map(|r| RuleSummary {
            name: r.name.clone(),
            shell: r.shell.clone(),
            inputs: r.input.iter().map(|p| p.to_string()).collect(),
            outputs: r.output.iter().map(|p| p.to_string()).collect(),
            // The EFFECTIVE environment (`env_group` → inline → `[defaults]`),
            // resolved through the same `resolve_environment` the run/dry-run
            // and DAG-status paths use — never the raw authored inline value
            // (issue #1220), and attributed under the operator preference
            // (issue #1605). An unset environment stays `None` so the editor
            // can distinguish "no environment" from "system".
            environment: config.resolve_environment(r).map(|e| {
                e.selected_backend_offline(operator_prefer.as_deref())
                    .to_string()
            }),
            threads: Some(r.effective_threads()),
        })
        .collect();

    // Config expansion matches `run` (issue #707): {config.*}-routed
    // producer/consumer pairs only match after placeholder expansion.
    let dag = WorkflowDag::from_config(&config).map_err(|e| format!("DAG build: {e}"))?;

    let stats =
        oxo_flow_core::format::workflow_stats_with_prefer(&config, operator_prefer.as_deref());

    Ok(ParseResponse {
        pipeline_id: uuid::Uuid::new_v4().to_string(),
        name: config.workflow.name.clone(),
        version: config.workflow.version.clone(),
        rules,
        dag: dag_json(&config, &dag),
        stats: WorkflowStatsResponse {
            rule_count: stats.rule_count,
            shell_rules: stats.shell_rules,
            script_rules: stats.script_rules,
            dependency_count: stats.dependency_count,
            parallel_groups: stats.parallel_groups,
            max_depth: stats.max_depth,
            environments: stats.environments,
            total_threads: stats.total_threads,
            wildcard_count: stats.wildcard_count,
            wildcard_names: stats.wildcard_names,
        },
    })
}

// ---------------------------------------------------------------------------
// Validate
// ---------------------------------------------------------------------------

/// Validate pipeline TOML content against the .oxoflow schema.
///
/// Returns structured errors with diagnostic codes and suggestions.
pub fn validate_pipeline(
    toml_content: &str,
    base_dir: Option<&std::path::Path>,
) -> Result<ValidateResponse, String> {
    // A raw TOML pass first: syntax errors carry byte spans, which we
    // convert to 1-based line numbers so the editor can point at the
    // offending line (issue #82 P2-8).
    let toml_line = toml::from_str::<toml::Value>(toml_content)
        .err()
        .and_then(|e| e.span())
        .map(|span| {
            toml_content[..span.start.min(toml_content.len())]
                .matches('\n')
                .count()
                + 1
        });
    if let Some(line) = toml_line {
        return Ok(ValidateResponse {
            valid: false,
            errors: vec![ValidationError {
                code: "PARSE_ERROR".into(),
                message: "Workflow TOML is not valid TOML syntax".into(),
                rule: None,
                suggestion: Some("Fix the syntax error at the highlighted line".into()),
                coercion_rule: None,
                line: Some(line),
            }],
            rules: 0,
            dependencies: 0,
            missing_inputs: vec![],
            warnings: vec![],
        });
    }
    let mut config = WorkflowConfig::parse(toml_content).map_err(|e| format!("Parse: {e}"))?;
    // Anchor validate_format's filesystem checks (W020 input existence and
    // `when` file checks) to the caller's base_dir — the same base the
    // missing_inputs scan below uses — instead of the server process cwd
    // (issue #1671).
    config.set_base_dir(base_dir);
    let operator_prefer = web_operator_prefer(&config);
    let mut validation = oxo_flow_core::format::validate_format(&config);
    validation
        .diagnostics
        .extend(oxo_flow_core::format::operator_preference_diagnostics(
            &config,
            operator_prefer.as_deref(),
        ));
    validation
        .diagnostics
        .extend(oxo_flow_core::format::gpu_selection_diagnostics(
            &config,
            operator_prefer.as_deref(),
        ));
    let lints = oxo_flow_core::format::lint_format(&config, None);

    // Errors vs warnings stay separate (issue #81: lints previously
    // inflated the error count — the CLI keeps lint its own command).
    let errors: Vec<ValidationError> = validation
        .diagnostics
        .iter()
        .map(|d| ValidationError {
            code: d.code.clone(),
            message: d.message.clone(),
            rule: d.rule.clone(),
            suggestion: d.suggestion.clone(),
            coercion_rule: d.coercion_rule.clone(),
            line: None,
        })
        .collect();

    // Issue #1621: inspect declared outputs that already exist under the
    // caller-supplied base_dir for absolute/`..` symlinks (W046), matching
    // CLI validate/dry-run. A fresh run's runtime-created symlink is not
    // decidable here; it is warned at rule completion and rejected with a
    // policy error at the remote transfer boundary.
    let symlink_warnings =
        oxo_flow_core::symlink_policy::output_symlink_diagnostics(&config, base_dir);

    let warnings: Vec<ValidationError> = lints
        .into_iter()
        .chain(symlink_warnings)
        .map(|d| ValidationError {
            code: d.code,
            message: d.message,
            line: None,
            rule: d.rule,
            suggestion: d.suggestion,
            coercion_rule: d.coercion_rule,
        })
        .collect();

    // CLI-parity summary fields (issue #81): rule/dependency counts and
    // the missing-input list (non-wildcard, not produced by any rule, not
    // present relative to the caller's base_dir).
    let rule_count = config.rules.len();
    let dependency_count = config
        .rules
        .iter()
        .map(|r| r.depends_on.len())
        .sum::<usize>();
    // Expansion-domain-aware producer sets: the SAME machinery the CLI
    // validate/readiness passes use (`expand_wildcards` +
    // `readiness::produced_paths_by_template`). A concrete input produced by
    // a fan-out or config-routed output template must not surface as missing;
    // per-template sets also exclude the rule's own write-back outputs from
    // directory satisfaction.
    let produced_by_template =
        oxo_flow_core::format::expanded_produced_paths_by_template_set(&config);
    let excluded_by_template = produced_by_template
        .as_ref()
        .map(oxo_flow_core::readiness::exclusive_outputs_by_producer_sets);
    let produced = produced_by_template
        .as_ref()
        .map(|by_template| {
            let mut produced = oxo_flow_core::dag::ProducedPaths::default();
            for paths in by_template.values() {
                produced.extend(paths);
            }
            produced
        })
        .unwrap_or_default();
    let mut missing_inputs: Vec<String> = Vec::new();
    // One directory/glob presence memo per validation pass (issue #1670).
    let mut presence_cache = oxo_flow_core::dag::InputPresenceCache::default();
    for rule in &config.rules {
        // A `when`-gated-off rule can never run in this configuration —
        // its inputs are not required to exist (issue #493, mirroring the
        // CLI validate pass).
        if rule.when.as_deref().is_some_and(|when| {
            !oxo_flow_core::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                when,
                &config.config,
                &std::collections::HashMap::new(),
                base_dir,
            )
        }) {
            continue;
        }
        let input_kind = oxo_flow_core::dag::InputPathKind::of_with_config(
            rule,
            &config.config_placeholder_values(),
        );
        let own_outputs = excluded_by_template
            .as_ref()
            .and_then(|by_template| by_template.get(&rule.name));
        for input in &rule.input {
            let expanded = oxo_flow_core::config::expand_config_vars_in_path(input, &config.config);
            if expanded.is_empty()
                || expanded.contains('{')
                || oxo_flow_core::dag::input_is_produced_excluding_paths(
                    &produced,
                    &expanded,
                    input_kind.clone(),
                    own_outputs,
                )
            {
                continue;
            }
            // Valid plain glob-shaped inputs follow shell-glob semantics;
            // validate does not treat their pattern text as a literal missing
            // path. Malformed globs are unresolvable and stay missing.
            let plain_glob_input = matches!(&input_kind, oxo_flow_core::dag::InputPathKind::Plain)
                && !expanded.ends_with('/')
                && oxo_flow_core::executor::checkpoint::is_glob_pattern(&expanded);
            let valid_plain_glob = plain_glob_input
                && oxo_flow_core::executor::checkpoint::is_valid_glob_pattern(&expanded);
            if valid_plain_glob {
                continue;
            }
            // base_dir comes from the caller; default to the server cwd.
            // Existence is the same check the CLI runs against the
            // workflow's directory, including patterned directory filters.
            let exists = if plain_glob_input {
                false
            } else {
                base_dir.is_some_and(|b| {
                    let path = b.join(&*expanded);
                    oxo_flow_core::dag::input_path_present_cached(
                        &input_kind,
                        &expanded,
                        &path,
                        &mut presence_cache,
                    )
                })
            };
            if !exists {
                missing_inputs.push(expanded);
            }
        }
    }

    Ok(ValidateResponse {
        valid: !validation.has_errors(),
        errors,
        rules: rule_count,
        dependencies: dependency_count,
        missing_inputs,
        warnings,
    })
}

/// The web engine binding for the shared generation agent: extracted TOML
/// must pass [`validate_pipeline`], and validation errors feed the
/// orchestrator's correction loop. Read-only. Both AI surfaces (translate
/// and chat) share this one closure so their validation contracts cannot
/// drift.
pub fn pipeline_output_validator() -> oxo_flow_ai::agent::pipeline_gen::OutputValidator {
    std::sync::Arc::new(|toml: &str| match validate_pipeline(toml, None) {
        Ok(v) if v.valid => oxo_flow_ai::agent::ValidationResult::passed(),
        Ok(v) => oxo_flow_ai::agent::ValidationResult {
            passed: false,
            errors: v.errors.iter().map(|e| e.message.clone()).collect(),
            warnings: vec![],
            summary: oxo_flow_core::plural(v.errors.len(), "validation error", "validation errors"),
        },
        Err(e) => oxo_flow_ai::agent::ValidationResult {
            passed: false,
            errors: vec![e],
            warnings: vec![],
            summary: "validation failed".into(),
        },
    })
}

/// The same deterministic E005 repair the CLI injects: mechanical class,
/// no model round spent. Pure string transform — keeps the web surfaces'
/// zero-write guarantee intact.
pub fn pipeline_output_fixer() -> oxo_flow_ai::agent::pipeline_gen::TextFixer {
    std::sync::Arc::new(oxo_flow_core::format::fix_undefined_config_keys)
}

// ---------------------------------------------------------------------------
// Prepare
// ---------------------------------------------------------------------------

/// Prepare pipeline for execution: expand wildcards, apply defaults.
pub fn prepare_pipeline(
    toml_content: &str,
    resolve_wildcards: bool,
    apply_defaults: bool,
) -> Result<PrepareResponse, String> {
    let mut config = WorkflowConfig::parse(toml_content).map_err(|e| format!("Parse: {e}"))?;

    if apply_defaults {
        config.apply_defaults();
    }

    let expanded_count = if resolve_wildcards {
        let _before = config.rules.len();
        config
            .expand_wildcards()
            .map_err(|e| format!("Wildcard: {e}"))?;
        config.rules.len()
    } else {
        config.rules.len()
    };

    // Issue #1605: honour the operator backend preference with the same
    // precedence as the CLI (`OXO_FLOW_ENV_PREFER` > `[cluster]
    // environment_prefer`); the env var is forwarded to spawned runs by the
    // web spawn allowlist, so server-side and child-side selection agree.
    let raw_env_prefer = std::env::var("OXO_FLOW_ENV_PREFER").ok();
    let cluster_prefer: &[String] = config
        .cluster
        .as_ref()
        .map(|c| c.environment_prefer.as_slice())
        .unwrap_or(&[]);
    let operator_prefer = oxo_flow_core::rule::resolve_operator_prefer_list(
        raw_env_prefer.as_deref(),
        cluster_prefer,
    )
    .map_err(|e| {
        let env_active = raw_env_prefer
            .as_deref()
            .map(|raw| !oxo_flow_core::rule::parse_prefer_list(raw).is_empty())
            .unwrap_or(false);
        let source = if env_active {
            "OXO_FLOW_ENV_PREFER"
        } else {
            "[cluster] environment_prefer"
        };
        format!("{source}: {e}")
    })?;
    let env_resolver = oxo_flow_core::environment::EnvironmentResolver::new()
        .with_operator_prefer(operator_prefer);
    // Fail closed (issue #1605): a spec that cannot select a backend is a
    // workflow defect, not a rule to silently drop from the setup list.
    // Preview only renders commands (issue #1656 review F11): do not run host
    // module probes or fail `/api/pipelines/prepare` for unresolved modules.
    let mut setup_cmds: Vec<String> = Vec::new();
    for rule in &config.rules {
        if let Some(env_spec) = config.resolve_environment(rule) {
            let cmd = env_resolver
                .setup_command_display(&env_spec)
                .map_err(|e| format!("environment setup for '{}': {e}", rule.name))?;
            setup_cmds.push(format!("{}: {}", rule.name, cmd));
        }
    }

    Ok(PrepareResponse {
        pipeline_id: uuid::Uuid::new_v4().to_string(),
        expanded_rules_count: expanded_count,
        wildcard_combinations: 0,
        environment_setup_cmds: setup_cmds,
    })
}

// ---------------------------------------------------------------------------
// Format
// ---------------------------------------------------------------------------

/// Format TOML content into the canonical .oxoflow representation.
pub fn format_workflow(toml_content: &str) -> Result<FormatResponse, String> {
    let config = WorkflowConfig::parse(toml_content).map_err(|e| format!("Parse: {e}"))?;
    let formatted = oxo_flow_core::format::format_workflow(&config);
    Ok(FormatResponse { formatted })
}

// ---------------------------------------------------------------------------
// Lint
// ---------------------------------------------------------------------------

/// Lint pipeline TOML content and return diagnostics.
pub fn lint_workflow(toml_content: &str) -> Result<ValidateResponse, String> {
    let config = WorkflowConfig::parse(toml_content).map_err(|e| format!("Parse: {e}"))?;
    let diagnostics = oxo_flow_core::format::lint_format(&config, None);
    Ok(ValidateResponse {
        valid: true,
        errors: vec![],
        warnings: diagnostics
            .into_iter()
            .map(|d| ValidationError {
                code: d.code,
                message: d.message,
                rule: d.rule,
                suggestion: d.suggestion,
                coercion_rule: d.coercion_rule,
                line: None,
            })
            .collect(),
        rules: 0,
        dependencies: 0,
        missing_inputs: vec![],
    })
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

/// Build workflow statistics from TOML content.
pub fn workflow_stats(toml_content: &str) -> Result<WorkflowStatsResponse, String> {
    let config = WorkflowConfig::parse(toml_content).map_err(|e| format!("Parse: {e}"))?;
    let operator_prefer = web_operator_prefer(&config);
    let s = oxo_flow_core::format::workflow_stats_with_prefer(&config, operator_prefer.as_deref());
    Ok(WorkflowStatsResponse {
        rule_count: s.rule_count,
        shell_rules: s.shell_rules,
        script_rules: s.script_rules,
        dependency_count: s.dependency_count,
        parallel_groups: s.parallel_groups,
        max_depth: s.max_depth,
        environments: s.environments,
        total_threads: s.total_threads,
        wildcard_count: s.wildcard_count,
        wildcard_names: s.wildcard_names,
    })
}

// ---------------------------------------------------------------------------
// Diff
// ---------------------------------------------------------------------------

/// Diff two pipeline TOML contents and return structured differences.
pub fn diff_workflows(toml_a: &str, toml_b: &str) -> Result<DiffResponse, String> {
    let ca = WorkflowConfig::parse(toml_a).map_err(|e| format!("Parse A: {e}"))?;
    let cb = WorkflowConfig::parse(toml_b).map_err(|e| format!("Parse B: {e}"))?;
    let diffs = oxo_flow_core::format::diff_workflows(&ca, &cb);
    Ok(DiffResponse {
        diffs: diffs
            .into_iter()
            .map(|d| DiffEntry {
                path: d.category.clone(),
                category: d.category,
                description: d.description,
                severity: "info".to_string(),
            })
            .collect(),
    })
}

// ---------------------------------------------------------------------------
// DAG
// ---------------------------------------------------------------------------

/// One owner for the DAG-visualisation JSON assembly (nodes/edges/colors/
/// metrics) shared by `parse_pipeline`, `build_dag`, and the CLI
/// `graph --json` path — the hand-copied duplicates are what let the two
/// surfaces drift (reuse, never retype). Public so the CLI can build the
/// identical document from an already-constructed DAG (e.g. one that
/// honours `graph --expanded`).
/// Operator backend preference for web label surfaces with the same
/// precedence as the CLI (`OXO_FLOW_ENV_PREFER` > `[cluster]
/// environment_prefer`, issue #1605). Lenient: an invalid explicit list is
/// reported by `prepare_pipeline` / the spawned CLI's preflight instead of
/// breaking label rendering.
pub(crate) fn web_operator_prefer(config: &WorkflowConfig) -> Option<Vec<String>> {
    let raw = std::env::var("OXO_FLOW_ENV_PREFER").ok();
    let cluster: &[String] = config
        .cluster
        .as_ref()
        .map(|c| c.environment_prefer.as_slice())
        .unwrap_or(&[]);
    oxo_flow_core::rule::resolve_operator_prefer_list(raw.as_deref(), cluster)
        .ok()
        .flatten()
}

pub fn dag_json(config: &WorkflowConfig, dag: &WorkflowDag) -> DagJsonResponse {
    let operator_prefer = web_operator_prefer(config);
    let nodes: Vec<DagJsonNode> = config
        .rules
        .iter()
        .map(|r| {
            // Effective environment via the shared resolver (issue #1220) so an
            // `env_group`-selected backend paints here as it does in the
            // run/dry-run/DAG-status paths.
            let resolved_env = config.resolve_environment(r);
            let env_str = resolved_env
                .as_ref()
                .map(|e| e.selected_backend_offline(operator_prefer.as_deref()))
                .unwrap_or("system");
            let color = if env_str == "conda" {
                "#3B82F6"
            } else if env_str == "docker" {
                "#8B5CF6"
            } else if env_str == "singularity" {
                "#EC4899"
            } else {
                "#6B7280"
            };
            DagJsonNode {
                id: r.name.clone(),
                label: r.name.clone(),
                color: color.to_string(),
                environment: env_str.to_string(),
                rule: serde_json::to_value(r).unwrap_or(serde_json::Value::Null),
            }
        })
        .collect();

    let edges: Vec<DagJsonEdge> = config
        .rules
        .iter()
        .flat_map(|r| {
            dag.dependencies(&r.name)
                .unwrap_or_default()
                .into_iter()
                .map(|dep| DagJsonEdge {
                    from: dep.clone(),
                    to: r.name.clone(),
                    kind: if r.depends_on.contains(&dep) {
                        "declared"
                    } else {
                        "file"
                    }
                    .to_string(),
                })
                .collect::<Vec<_>>()
        })
        .collect();

    let core_metrics = dag
        .metrics()
        .ok()
        .unwrap_or(oxo_flow_core::dag::DagMetrics {
            node_count: 0,
            edge_count: 0,
            max_depth: 0,
            max_width: 0,
            critical_path_length: 0,
            parallel_group_count: 0,
        });

    DagJsonResponse {
        nodes,
        edges,
        parallel_groups: dag.parallel_groups().unwrap_or_default(),
        critical_path: dag.critical_path().unwrap_or_default(),
        metrics: DagMetrics {
            node_count: core_metrics.node_count,
            edge_count: core_metrics.edge_count,
            max_depth: core_metrics.max_depth,
            max_width: core_metrics.max_width,
            critical_path_length: core_metrics.critical_path_length,
            parallel_group_count: core_metrics.parallel_group_count,
        },
    }
}

/// Build a DAG representation suitable for frontend visualisation.
pub fn build_dag(toml_content: &str) -> Result<DagJsonResponse, String> {
    let config = WorkflowConfig::parse(toml_content).map_err(|e| format!("Parse: {e}"))?;
    // Config expansion (issue #707) so visualised edges include
    // {config.*}-routed producer/consumer pairs.
    let dag = WorkflowDag::from_config(&config).map_err(|e| format!("DAG: {e}"))?;
    Ok(dag_json(&config, &dag))
}

// ---------------------------------------------------------------------------
// Samplesheet parsing
// ---------------------------------------------------------------------------

/// A parsed samplesheet: every detected header plus one entry per data row,
/// keyed by the standard column names (`sample`, `fastq_r1`, `fastq_r2`,
/// `condition`).
#[derive(Debug)]
pub struct ParsedSamplesheet {
    pub headers: Vec<String>,
    pub samples: Vec<std::collections::BTreeMap<String, String>>,
}

/// Parse pasted CSV/TSV samplesheet content.
///
/// The delimiter is detected from the header line: a tab makes the sheet a
/// TSV, otherwise a comma (the two documented formats — a semicolon sheet
/// is rejected, not silently split on commas). Columns are mapped by header
/// NAME, so a reordered standard sheet parses correctly; unknown columns are
/// echoed in `headers` but do not enter the entries.
///
/// Malformed input is a client error, never a silent misparse (audit F6):
/// empty content, a header without a `sample`/`sample_name` column, a
/// ragged row, an empty sample id, or a QUOTED field (RFC 4180 quoting is
/// not implemented — silently keeping `"S1"` as the sample id was the
/// round-2 D5d trap) all return `Err` with the row number.
pub fn parse_samplesheet(content: &str) -> Result<ParsedSamplesheet, String> {
    // A spreadsheet export commonly carries a UTF-8 BOM; left in place it
    // glues itself to the first header name and hides the sample column.
    let content = content.trim_start_matches('\u{feff}');
    if content.trim().is_empty() {
        return Err("samplesheet content is empty".into());
    }
    let header_line = content
        .lines()
        .next()
        .expect("a non-empty trimmed string has a first line");
    let delimiter = if header_line.contains('\t') {
        '\t'
    } else {
        ','
    };
    let delimiter_name = if delimiter == '\t' { "tab" } else { "comma" };
    let headers: Vec<String> = header_line
        .split(delimiter)
        .map(|header| header.trim().to_string())
        .collect();
    // RFC 4180 quoting is deliberately unsupported. A field that BEGINS
    // with a quote is CSV quoting syntax (rejected honestly); a quote
    // inside an unquoted field is literal data — sample ids such as
    // `S"quote` are legitimate and are TOML-escaped downstream.
    if headers.iter().any(|header| header.starts_with('"')) {
        return Err(
            "samplesheet header (row 1) begins with a quote — CSV quoted fields are not \
             supported; remove the surrounding quotes or re-export the sheet unquoted \
             (a quote inside an unquoted field is kept literally)"
                .into(),
        );
    }
    let sample_index = headers
        .iter()
        .position(|header| {
            let normalized = header.to_lowercase();
            normalized == "sample" || normalized == "sample_name"
        })
        .ok_or_else(|| {
            format!(
                "samplesheet header has no 'sample' or 'sample_name' column \
                 (detected headers: {})",
                headers.join(", ")
            )
        })?;

    let mut samples = Vec::new();
    for (index, line) in content.lines().enumerate().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split(delimiter).map(str::trim).collect();
        if fields.iter().any(|field| field.starts_with('"')) {
            return Err(format!(
                "samplesheet row {} begins with a quote — CSV quoted fields are not \
                 supported; remove the surrounding quotes or re-export the sheet unquoted \
                 (a quote inside an unquoted field is kept literally)",
                index + 1
            ));
        }
        if fields.len() != headers.len() {
            return Err(format!(
                "samplesheet row {} has {} fields but the header has {} — the \
                 delimiter may be wrong (detected {delimiter_name})",
                index + 1,
                fields.len(),
                headers.len()
            ));
        }
        if fields[sample_index].is_empty() {
            return Err(format!(
                "samplesheet row {} has an empty sample id",
                index + 1
            ));
        }
        let mut entry = std::collections::BTreeMap::new();
        for (header, value) in headers.iter().zip(&fields) {
            let key = match header.to_lowercase().as_str() {
                "sample" | "sample_name" => "sample",
                "fastq_r1" => "fastq_r1",
                "fastq_r2" => "fastq_r2",
                "condition" => "condition",
                _ => continue,
            };
            entry
                .entry(key.to_string())
                .or_insert_with(|| (*value).to_string());
        }
        samples.push(entry);
    }

    Ok(ParsedSamplesheet { headers, samples })
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

/// Container-definition export formats the API accepts, in documented
/// order. One list feeds validation, generation, and the error text.
pub const EXPORT_FORMATS: [&str; 2] = ["docker", "singularity"];

/// Resolve and validate an export format. `None` keeps the historical
/// default (`docker`); an unknown value is a client error (audit F8b —
/// `format: "bogus"` used to answer 200 with a Dockerfile).
pub fn resolve_export_format(format: Option<&str>) -> Result<&'static str, String> {
    let requested = format.unwrap_or("docker");
    EXPORT_FORMATS
        .iter()
        .copied()
        .find(|supported| *supported == requested)
        .ok_or_else(|| {
            format!(
                "unsupported export format '{requested}' — supported formats: {}",
                EXPORT_FORMATS.join(", ")
            )
        })
}

/// Export a pipeline as a Dockerfile or Singularity definition file.
pub fn export_pipeline(toml_content: &str, format: Option<&str>) -> Result<ExportResponse, String> {
    let config = WorkflowConfig::parse(toml_content).map_err(|e| format!("Parse: {e}"))?;
    let fmt = resolve_export_format(format)?;
    let pkg_config = oxo_flow_core::container::PackageConfig::default();
    let content = match fmt {
        "singularity" => oxo_flow_core::container::generate_singularity_def(&config, &pkg_config)
            .map_err(|e| format!("Singularity: {e}"))?,
        _ => oxo_flow_core::container::generate_dockerfile(&config, &pkg_config)
            .map_err(|e| format!("Docker: {e}"))?,
    };
    Ok(ExportResponse {
        format: fmt.to_string(),
        content,
    })
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

/// Search saved pipelines by keyword using simple text matching.
///
/// Queries are matched against pipeline name/TOML and template name,
/// description, and tags. Results are scored and sorted by relevance.
pub fn search_pipelines(
    query: &str,
    pipelines: &[Pipeline],
    templates: &[Template],
) -> SearchResponse {
    let q = query.to_lowercase();
    let mut results: Vec<SearchResult> = Vec::new();

    for p in pipelines {
        // The handler already applied the ownership filter; a pipeline whose
        // TOML mentions the term scores lower than a name hit (the TOML is
        // an incidental carrier — comments, sample names, tool flags).
        let score = if p.name.to_lowercase().contains(&q) {
            0.9
        } else if p.toml_content.to_lowercase().contains(&q) {
            0.4
        } else {
            continue;
        };
        results.push(SearchResult {
            id: p.id.clone(),
            name: p.name.clone(),
            source: "pipeline".into(),
            category: None,
            description: None,
            tags: None,
            match_reason: "keyword_match".into(),
            score,
        });
    }

    for t in templates {
        let score = if t.name.to_lowercase().contains(&q) {
            0.9
        } else if t.description.to_lowercase().contains(&q) {
            0.6
        } else if t.tags.iter().any(|tag| tag.to_lowercase().contains(&q)) {
            0.5
        } else {
            continue;
        };
        results.push(SearchResult {
            id: t.id.clone(),
            name: t.name.clone(),
            source: "template".into(),
            category: Some(t.category.clone()),
            description: Some(t.description.clone()),
            tags: Some(t.tags.clone()),
            match_reason: "keyword_match".into(),
            score,
        });
    }

    results.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    SearchResponse {
        query: query.to_string(),
        total: results.len(),
        results,
    }
}

// ---------------------------------------------------------------------------
// Plugin validation
// ---------------------------------------------------------------------------

/// Validate a plugin manifest and optionally verify its signature.
///
/// Checks required fields (name, version, plugin_type) and verifies the
/// HMAC signature against the provided trusted keys (if any).
pub fn validate_plugin_manifest(
    manifest: &oxo_flow_core::plugin::PluginManifest,
    trusted_keys: Option<&std::collections::HashMap<String, String>>,
) -> Result<ValidatePluginResponse, String> {
    let mut errors: Vec<String> = Vec::new();

    // Validate required fields
    if manifest.name.is_empty() {
        errors.push("Plugin name is required".into());
    }
    if manifest.version.is_empty() {
        errors.push("Plugin version is required".into());
    }
    let valid_types = ["rule", "executor", "report"];
    if !valid_types.contains(&manifest.plugin_type.as_str()) {
        errors.push(format!(
            "Invalid plugin_type '{}' — must be one of: rule, executor, report",
            manifest.plugin_type
        ));
    }

    // Verify signature if provided
    let signature_valid = if let Some(keys) = trusted_keys {
        match manifest.verify_signature(keys) {
            Ok(valid) => Some(valid),
            Err(e) => {
                errors.push(format!("Signature verification failed: {e}"));
                Some(false)
            }
        }
    } else if manifest.signature.is_some() {
        // Signature provided but no trusted keys — warn but don't fail
        None
    } else {
        None
    };

    let valid = errors.is_empty();

    Ok(ValidatePluginResponse {
        valid,
        name: Some(manifest.name.clone()),
        version: Some(manifest.version.clone()),
        plugin_type: Some(manifest.plugin_type.clone()),
        signature_valid,
        errors,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipeline(id: &str, name: &str, toml: &str) -> Pipeline {
        Pipeline {
            id: id.into(),
            user_id: "u1".into(),
            name: name.into(),
            version: "1.0.0".into(),
            toml_content: toml.into(),
            rules_count: 1,
            forked_from: None,
            visibility: "private".into(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }

    /// Issue #1656 review F11: `/api/pipelines/prepare` only renders setup
    /// commands; it must not probe the host module system or fail for
    /// unresolvable modules.
    #[test]
    fn prepare_pipeline_renders_module_setup_without_host_probe() {
        let toml = r#"
[workflow]
name = "prepare-modules"

[[rules]]
name = "align"
shell = "echo aligned"

[rules.environment]
modules = ["definitely-missing/module-9.9"]
"#;
        let resp = prepare_pipeline(toml, false, false)
            .expect("prepare must not fail on unresolvable modules");
        assert_eq!(
            resp.environment_setup_cmds,
            vec!["align: true".to_string()],
            "module setup is rendered as the no-op setup command"
        );
    }

    /// Issue #467: a concrete input whose producer declares the same path
    /// through a config-routed output template must NOT surface in
    /// `missing_inputs` (the AI translate loop treats it as a generation
    /// failure), and a genuinely missing file still must.
    #[test]
    fn validate_pipeline_missing_inputs_resolve_config_placeholders() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("ref.fa");
        std::fs::write(&real, b"ACGT").unwrap();
        let toml = format!(
            r#"
[workflow]
name = "t"

[config]
out = "{}"
reference = "{}"
prepare_reference = false

[[rules]]
name = "produce"
output = ["{{config.out}}/x.txt"]
shell = "echo x > {{config.out}}/x.txt"

[[rules]]
name = "consume"
input = ["{}/x.txt", "{{config.reference}}", "definitely-missing.txt"]
output = ["final.txt"]
shell = "cat {{config.reference}} > final.txt"

[[rules]]
name = "gated_index"
input = ["{{config.reference}}.missing-sidecar"]
output = ["sidecar.done"]
when = "config.prepare_reference"
shell = "true"
"#,
            dir.path().display(),
            real.display(),
            dir.path().display()
        );
        let resp = validate_pipeline(&toml, Some(dir.path())).unwrap();
        assert_eq!(
            resp.missing_inputs,
            vec!["definitely-missing.txt".to_string()],
            "config-routed generated and existing inputs must pass; the when-gated-off \
             rule's missing sidecar must stay silent (issue #493): {:?}",
            resp.missing_inputs
        );
    }

    /// Issue #1633: a directory input produced by an upstream rule is not
    /// missing on a fresh workdir, matching the CLI validate/readiness pass.
    #[test]
    fn validate_pipeline_accepts_produced_directory_input() {
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "t"

[[rules]]
name = "qc"
output = ["qc_dir_web_1633/a.txt", "qc_dir_web_1633/sub/b.txt"]
shell = "mkdir -p qc_dir_web_1633/sub && touch qc_dir_web_1633/a.txt qc_dir_web_1633/sub/b.txt"

[[rules]]
name = "summary"
input = ["qc_dir_web_1633/", "qc_dir_web_1633/sub/"]
output = ["summary.txt"]
shell = "cat qc_dir_web_1633/a.txt > summary.txt"
"#;
        let resp = validate_pipeline(toml, Some(dir.path())).unwrap();
        assert!(
            resp.missing_inputs.is_empty(),
            "produced directory inputs must not be reported missing: {:?}",
            resp.missing_inputs
        );

        let missing_dir = toml.replace(
            r#"input = ["qc_dir_web_1633/", "qc_dir_web_1633/sub/"]"#,
            r#"input = ["qc_absent_web_1633/"]"#,
        );
        let resp = validate_pipeline(&missing_dir, Some(dir.path())).unwrap();
        assert_eq!(
            resp.missing_inputs,
            vec!["qc_absent_web_1633/".to_string()],
            "a truly unproduced directory must still be reported"
        );

        // Self write-back outputs under the input directory do not satisfy it.
        let self_write = r#"
[workflow]
name = "t"

[[rules]]
name = "summary"
input = ["qc_self_web_1633/"]
output = ["qc_self_web_1633/report.txt"]
shell = "true"
"#;
        let resp = validate_pipeline(self_write, Some(dir.path())).unwrap();
        assert_eq!(
            resp.missing_inputs,
            vec!["qc_self_web_1633/".to_string()],
            "self write-back directory input must stay missing"
        );

        // Declared Dir filter mismatch follows the same missing path.
        let declared_dir = r#"
[workflow]
name = "t"

[[rules]]
name = "prep"
output = ["data_web_1633/a.txt"]
shell = "true"

[[rules]]
name = "analyze"
input = { path = "data_web_1633", pattern = "*.bam" }
output = ["out.txt"]
shell = "true"
"#;
        let resp = validate_pipeline(declared_dir, Some(dir.path())).unwrap();
        assert_eq!(
            resp.missing_inputs,
            vec!["data_web_1633".to_string()],
            "declared Dir filter mismatch must be reported"
        );

        // Shared output path: upstream producer and consumer both declare
        // `qc_shared_web_1633/a.txt`; the shared path satisfies the directory.
        let shared = r#"
[workflow]
name = "t"

[[rules]]
name = "prep"
output = ["qc_shared_web_1633/a.txt"]
shell = "true"

[[rules]]
name = "summary"
input = ["qc_shared_web_1633/"]
output = ["qc_shared_web_1633/a.txt"]
shell = "true"
"#;
        let resp = validate_pipeline(shared, Some(dir.path())).unwrap();
        assert!(
            resp.missing_inputs.is_empty(),
            "shared upstream output must satisfy the directory: {:?}",
            resp.missing_inputs
        );
    }

    /// Issue #1633 review minor: Web validate uses the same expansion-domain
    /// producer set as the CLI, so a fan-out template output satisfies a
    /// concrete input, and a template whose domain binds zero instances does
    /// not silently satisfy a directory input.
    #[test]
    fn validate_pipeline_uses_expanded_producer_set() {
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "t"

[[sample_groups]]
name = "cohort"
samples = ["S1"]

[[rules]]
name = "producer"
output = ["out_web_1633/{sample}.txt"]
shell = "mkdir -p out_web_1633 && touch out_web_1633/S1.txt"

[[rules]]
name = "consumer"
input = ["out_web_1633/S1.txt"]
output = ["summary.txt"]
shell = "true"
"#;
        let resp = validate_pipeline(toml, Some(dir.path())).unwrap();
        assert!(
            resp.missing_inputs.is_empty(),
            "expanded template output must satisfy the concrete input: {:?}",
            resp.missing_inputs
        );

        let zero_bind = r#"
[workflow]
name = "t"
sample_pattern = "data_web_zero_1633/{sample}.txt"

[[rules]]
name = "producer"
output = ["out_web_zero_1633/{sample}.txt"]
shell = "true"

[[rules]]
name = "consumer"
input = ["out_web_zero_1633/"]
output = ["summary.txt"]
shell = "true"
"#;
        let resp = validate_pipeline(zero_bind, Some(dir.path())).unwrap();
        assert!(
            resp.missing_inputs
                .iter()
                .any(|path| path == "out_web_zero_1633/"),
            "a template binding zero instances must not satisfy the directory input: {:?}",
            resp.missing_inputs
        );
    }

    /// Issue #1671: relative input existence in `validate_format` diagnostics
    /// resolves against the request `base_dir` — the same base the
    /// `missing_inputs` scan uses — not the server process cwd.
    #[test]
    fn validate_pipeline_resolves_relative_inputs_against_base_dir() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("plain.txt"), b"ACGT").unwrap();
        let toml = r#"
[workflow]
name = "t"

[[rules]]
name = "consume"
input = ["plain.txt", "absent.txt"]
output = ["out.txt"]
shell = "cat plain.txt > out.txt"
"#;
        let resp = validate_pipeline(toml, Some(dir.path())).unwrap();
        assert_eq!(
            resp.missing_inputs,
            vec!["absent.txt".to_string()],
            "only the truly absent relative input is missing: {:?}",
            resp.missing_inputs
        );
        let w020: Vec<_> = resp
            .errors
            .iter()
            .filter(|error| error.code == "W020")
            .collect();
        assert_eq!(
            w020.len(),
            1,
            "only the genuinely absent input should produce W020: {:?}",
            resp.errors
        );
        assert!(
            w020[0].message.contains("absent.txt"),
            "W020 must name the absent input: {}",
            w020[0].message
        );
        assert!(
            !w020.iter().any(|error| error.message.contains("plain.txt")),
            "an existing input under base_dir must not warn even when the server cwd lacks it: {:?}",
            resp.errors
        );
    }

    /// Issue #1621: `POST /api/pipelines/validate` with a `base_dir` reports
    /// an existing declared output that is an absolute/`..` symlink as W046,
    /// sharing the CLI diagnostic; without a base_dir it stays silent (no
    /// filesystem evidence to inspect).
    #[cfg(unix)]
    #[test]
    fn validate_pipeline_reports_existing_escaping_output_symlink() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("refs")).unwrap();
        std::os::unix::fs::symlink("/data/genome/ref.fa", dir.path().join("refs/reference.fa"))
            .unwrap();
        let toml = r#"
[workflow]
name = "t"

[config]
fasta = "/data/genome/ref.fa"

[[rules]]
name = "stage_ref"
output = ["refs/reference.fa"]
shell = "ln -s {config.fasta} refs/reference.fa"
"#;

        let resp = validate_pipeline(toml, Some(dir.path())).unwrap();
        assert!(resp.valid, "W046 is a warning, not a validation error");
        let w046: Vec<_> = resp.warnings.iter().filter(|w| w.code == "W046").collect();
        assert_eq!(w046.len(), 1, "one W046 warning: {:?}", resp.warnings);
        assert_eq!(w046[0].rule.as_deref(), Some("stage_ref"));
        assert!(
            w046[0].message.contains("refs/reference.fa")
                && w046[0].message.contains("/data/genome/ref.fa"),
            "warning must name output and target: {}",
            w046[0].message
        );
        assert!(
            w046[0]
                .suggestion
                .as_deref()
                .is_some_and(|s| s.contains("regular file")),
            "warning must carry remediation: {:?}",
            w046[0].suggestion
        );

        let without_base = validate_pipeline(toml, None).unwrap();
        assert!(
            without_base.warnings.iter().all(|w| w.code != "W046"),
            "no base_dir means no existing-output inspection: {:?}",
            without_base.warnings
        );
    }

    /// Issue #1621 review: an output path outside the sandboxed `base_dir`
    /// (absolute or `..` escaping) must never be `lstat`/`read_link`ed and
    /// must not disclose a host symlink target through W046.
    #[cfg(unix)]
    #[test]
    fn validate_pipeline_does_not_follow_outside_output_paths() {
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("host-target-secret-name");
        std::fs::write(&target, b"secret").unwrap();
        let probe = outside.path().join("probe-link");
        std::os::unix::fs::symlink(&target, &probe).unwrap();

        let absolute = probe.to_string_lossy().into_owned();
        let toml = format!(
            r#"
[workflow]
name = "t"

[[rules]]
name = "probe"
output = ["{absolute}", "../probe-link"]
shell = "true"
"#,
            absolute = absolute.replace('\\', "\\\\").replace('"', "\\\"")
        );
        let resp = validate_pipeline(&toml, Some(base.path())).unwrap();
        assert!(
            resp.warnings.iter().all(|w| w.code != "W046")
                && resp.errors.iter().all(|e| e.code != "W046"),
            "out-of-root outputs must not produce W046: {:?}",
            resp.warnings
        );
        let rendered = serde_json::to_string(&resp).unwrap();
        assert!(
            !rendered.contains("host-target-secret-name"),
            "response must not disclose a host symlink target: {rendered}"
        );
    }

    /// The ownership-filtered pipelines the handler already loaded must be
    /// scored — ignoring them returned empty results for a user whose saved
    /// pipeline matched the query but no template did.
    #[test]
    fn search_scores_saved_pipelines_and_templates() {
        let pipelines = vec![
            pipeline("p1", "rnaseq-qc", "[workflow]\nname = \"x\""),
            pipeline("p2", "unrelated", "mentions rnaseq in a comment"),
            pipeline("p3", "other", "nothing here"),
        ];

        let resp = search_pipelines("rnaseq", &pipelines, &[]);

        assert_eq!(resp.total, 2, "both matching pipelines must be returned");
        assert_eq!(resp.results[0].id, "p1", "name hit ranks first");
        assert_eq!(resp.results[0].source, "pipeline");
        assert!(
            resp.results[0].score > resp.results[1].score,
            "name match must outrank an incidental TOML match"
        );

        // Templates still score alongside pipelines.
        let templates = vec![Template {
            id: "t1".into(),
            name: "rnaseq-template".into(),
            category: "rna".into(),
            description: String::new(),
            tags: vec![],
            toml_content: None,
            is_system: true,
            created_by: None,
            usage_count: 0,
            created_at: String::new(),
            updated_at: String::new(),
        }];
        let resp = search_pipelines("rnaseq", &pipelines, &templates);
        assert_eq!(resp.total, 3);
        assert!(
            resp.results.iter().any(|r| r.source == "template"),
            "template hits must survive alongside pipeline hits"
        );
    }

    #[test]
    fn dag_edges_carry_kind() {
        let toml = "[workflow]\nname = \"e\"\n\n[[rules]]\nname = \"a\"\ninput = [\"x\"]\noutput = [\"a.txt\"]\nshell = \"echo a > a.txt\"\n\n[[rules]]\nname = \"b\"\ninput = [\"a.txt\", \"y.txt\"]\noutput = [\"b.txt\"]\nshell = \"cat a.txt > b.txt\"\ndepends_on = [\"c\"]\n\n[[rules]]\nname = \"c\"\ninput = [\"y.txt\"]\noutput = [\"y.out\"]\nshell = \"cat y.txt > y.out\"\n";
        let dag = build_dag(toml).unwrap();
        let file_edge = dag
            .edges
            .iter()
            .find(|e| e.from == "a" && e.to == "b")
            .expect("a→b inferred from file matching");
        assert_eq!(file_edge.kind, "file");
        let declared_edge = dag
            .edges
            .iter()
            .find(|e| e.from == "c" && e.to == "b")
            .expect("c→b declared via depends_on");
        assert_eq!(declared_edge.kind, "declared");

        // Nodes carry the complete serialized rule for canvas/inspector use.
        let node_b = dag.nodes.iter().find(|n| n.id == "b").unwrap();
        assert_eq!(node_b.environment, "system");
        assert_eq!(node_b.rule["shell"], "cat a.txt > b.txt");
        assert_eq!(node_b.rule["input"][0], "a.txt");
    }

    /// Issue #707: the web DAG must be built with config-expanded rules so
    /// {config.*}-routed producer/consumer pairs produce edges, matching
    /// what `run` executes. A config-less build silently drops the a→b edge.
    #[test]
    fn dag_edges_resolve_config_routed_paths() {
        let toml = r#"
[workflow]
name = "cfg"

[config]
dir = "results"

[[rules]]
name = "a"
output = ["{config.dir}/a.txt"]
shell = "echo a > {config.dir}/a.txt"

[[rules]]
name = "b"
input = ["{config.dir}/a.txt"]
output = ["b.done"]
shell = "cat {config.dir}/a.txt > b.done"
"#;
        let dag = build_dag(toml).unwrap();
        assert!(
            dag.edges.iter().any(|e| e.from == "a" && e.to == "b"),
            "config-routed edge a→b must be inferred: {:?}",
            dag.edges
        );
    }

    #[test]
    fn samplesheet_csv_parses_into_the_standard_columns() {
        let parsed = parse_samplesheet(
            "sample,fastq_r1,fastq_r2,condition\nS1,a_R1.fq,a_R2.fq,ctrl\nS2,b_R1.fq,b_R2.fq,treat\n",
        )
        .unwrap();
        assert_eq!(parsed.samples.len(), 2);
        assert_eq!(parsed.samples[0]["sample"], "S1");
        assert_eq!(parsed.samples[0]["fastq_r1"], "a_R1.fq");
        assert_eq!(parsed.samples[1]["condition"], "treat");
    }

    #[test]
    fn samplesheet_tsv_is_detected_and_parsed() {
        // Audit F6: TSV content split on ',' produced one column per row.
        let parsed =
            parse_samplesheet("sample\tfastq_r1\tfastq_r2\nS1\ta_R1.fastq.gz\ta_R2.fastq.gz\n")
                .unwrap();
        assert_eq!(parsed.headers, vec!["sample", "fastq_r1", "fastq_r2"]);
        assert_eq!(
            parsed.samples[0]["fastq_r1"], "a_R1.fastq.gz",
            "{:?}",
            parsed.samples[0]
        );
        assert_eq!(parsed.samples[0]["fastq_r2"], "a_R2.fastq.gz");
    }

    #[test]
    fn samplesheet_columns_are_mapped_by_header_name() {
        let parsed = parse_samplesheet("condition,sample,fastq_r1\nctrl,S1,a_R1.fq\n").unwrap();
        assert_eq!(parsed.samples[0]["sample"], "S1");
        assert_eq!(parsed.samples[0]["fastq_r1"], "a_R1.fq");
        assert_eq!(parsed.samples[0]["condition"], "ctrl");
    }

    #[test]
    fn samplesheet_malformed_input_fails_closed() {
        // Empty content.
        assert!(parse_samplesheet("   \n").is_err());
        // No sample column: a semicolon sheet must be rejected, not split on
        // commas into one bogus sample.
        let err = parse_samplesheet("sample;fastq_r1;fastq_r2\nS1;a;b\n").unwrap_err();
        assert!(err.contains("no 'sample'"), "{err}");
        // Ragged row.
        let err = parse_samplesheet("sample,fastq_r1\nS1,a\nS2\n").unwrap_err();
        assert!(err.contains("row 3"), "{err}");
        // Empty sample id.
        let err = parse_samplesheet("sample,fastq_r1\n,a\n").unwrap_err();
        assert!(err.contains("empty sample id"), "{err}");
        // RFC 4180 quoting is not implemented: a quoted header, a quoted
        // sample id, or an embedded quoted comma must be rejected instead
        // of silently kept/split (round-2 D5d).
        for content in [
            "\"sample\",fastq_r1\nS1,a\n",
            "sample,fastq_r1\n\"S1\",a\n",
            "sample,condition\nS1,\"a,b\"\n",
        ] {
            let err = parse_samplesheet(content).unwrap_err();
            assert!(err.contains("quoted fields"), "{content:?}: {err}");
        }
        // The quoted-header message names row 1, so the documented
        // "message names the row" holds for every quoted-field shape.
        let err = parse_samplesheet("\"sample\",fastq_r1\nS1,a\n").unwrap_err();
        assert!(err.contains("row 1"), "{err}");
    }

    #[test]
    fn samplesheet_interior_quotes_and_backslashes_are_literal() {
        // Only a LEADING quote is CSV quoting syntax (rejected); a quote or
        // backslash inside an unquoted field is literal data. The frontend
        // sample-sheet workbench inserts such ids into [[sample_groups]]
        // and relies on this (core-flows e2e: TOML escaping blockers).
        let parsed = parse_samplesheet(
            "sample,fastq_r1,fastq_r2\nS\"quote,a_R1.fq.gz,a_R2.fq.gz\nS\\slash,b_R1.fq.gz,b_R2.fq.gz\n",
        )
        .unwrap();
        assert_eq!(parsed.samples[0]["sample"], "S\"quote");
        assert_eq!(parsed.samples[1]["sample"], "S\\slash");
    }

    #[test]
    fn samplesheet_strips_a_utf8_bom_and_ignores_extra_columns() {
        let parsed =
            parse_samplesheet("\u{feff}sample,notes,fastq_r1\nS1,some note,a_R1.fq\n").unwrap();
        assert_eq!(parsed.samples[0]["sample"], "S1");
        assert_eq!(parsed.samples[0]["fastq_r1"], "a_R1.fq");
        assert!(!parsed.samples[0].contains_key("notes"));
    }

    #[test]
    fn export_format_vocabulary_fails_closed() {
        // Audit F8b: `format: "bogus"` used to generate a Dockerfile.
        assert_eq!(resolve_export_format(None).unwrap(), "docker");
        assert_eq!(resolve_export_format(Some("docker")).unwrap(), "docker");
        assert_eq!(
            resolve_export_format(Some("singularity")).unwrap(),
            "singularity"
        );
        let err = resolve_export_format(Some("bogus")).unwrap_err();
        assert!(err.contains("unsupported export format 'bogus'"), "{err}");
        assert!(err.contains("docker, singularity"), "{err}");
        assert!(export_pipeline("[workflow]\nname=\"x\"\n", Some("bogus")).is_err());
    }
}
