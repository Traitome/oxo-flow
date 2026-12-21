use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::commands::print_banner;

use oxo_flow_core::plural;

/// Print one human line per metadata-contract finding (issue #1368). The
/// same findings feed the `--json` `metadata` array, so neither surface
/// duplicates the other.
pub(crate) fn print_metadata_findings(findings: &[oxo_flow_core::config::MetadataFinding]) {
    for finding in findings {
        let label = match finding.severity {
            oxo_flow_core::config::MetadataSeverity::Error => "error".red().bold(),
            oxo_flow_core::config::MetadataSeverity::Warning => "warning".yellow().bold(),
        };
        eprintln!("  {} [{}]: {}", label, finding.code, finding.message);
        if let Some(ref suggestion) = finding.suggestion {
            eprintln!("    hint: {}", suggestion);
        }
    }
}

/// Serialize metadata-contract findings for the `metadata` JSON array.
pub(crate) fn metadata_findings_json(
    findings: &[oxo_flow_core::config::MetadataFinding],
) -> Vec<serde_json::Value> {
    findings
        .iter()
        .map(|finding| {
            serde_json::to_value(finding).unwrap_or_else(|e| {
                // The struct is plain data; a serialization failure is a
                // bug, but the JSON surface must never lose the finding.
                serde_json::json!({
                    "code": finding.code,
                    "severity": finding.severity.to_string(),
                    "message": format!("{} (serialization error: {e})", finding.message),
                })
            })
        })
        .collect()
}

/// Build the JSON object for a diagnostic, applying the SAME field policy as
/// the serde `Diagnostic` — `coercion_rule` is emitted ONLY when `Some`, so a
/// rule-less workflow's `--json` output stays byte-stable against the
/// pre-BioTypes shape (issue #1322). Repeated `json!` maps had retyped the
/// policy and leaked `"coercion_rule": null` on every finding. `include_severity`
/// keeps the historical per-surface shape (validate omits it, lint carries it).
fn diagnostic_json_value(
    d: &oxo_flow_core::format::Diagnostic,
    include_severity: bool,
) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    if include_severity {
        map.insert(
            "severity".into(),
            serde_json::Value::from(format!("{:?}", d.severity).to_lowercase()),
        );
    }
    map.insert("code".into(), serde_json::Value::from(d.code.clone()));
    map.insert("message".into(), serde_json::Value::from(d.message.clone()));
    map.insert(
        "rule".into(),
        serde_json::to_value(&d.rule).unwrap_or(serde_json::Value::Null),
    );
    map.insert(
        "suggestion".into(),
        serde_json::to_value(&d.suggestion).unwrap_or(serde_json::Value::Null),
    );
    if let Some(ref cr) = d.coercion_rule {
        map.insert("coercion_rule".into(), serde_json::Value::from(cr.clone()));
    }
    serde_json::Value::Object(map)
}

/// Validate a workflow.
///
/// `skip_script_existence` is for the `test` command's composed validation
/// step when `--deep` is active: the deep check owns script-file existence
/// there (D001, which also scans plain interpreter invocations in `shell`
/// and honors `--workdir`), and the plan-time E025 gate would otherwise
/// preempt that richer surface before step 4 runs. `skip_env_spec_existence`
/// mirrors that for environment definition files: `--deep` reports a missing
/// conda/mamba YAML or pixi manifest as warning D002, so the preliminary
/// validate step leaves it to the deep check instead of failing E019. Plain
/// `validate` and `test` without `--deep` keep both hard gates.
pub async fn validate_command(
    workflow: PathBuf,
    as_include: bool,
    json: bool,
    ai: bool,
    skip_script_existence: bool,
    skip_env_spec_existence: bool,
) -> Result<()> {
    // AI: auto-detect from workflow [ai] or explicit --ai flag. Suppressed
    // under --json (#539): the narrative is human-only, and the paid call's
    // output is useless to a JSON consumer.
    if !json
        && let Some(provider) = crate::commands::ai_template::try_resolve_ai(Some(&workflow), ai)
    {
        crate::commands::ai_check::analyze_workflow(&workflow, &provider, "validate", "").await?;
        println!();
    }

    let config_res = WorkflowConfig::from_file(&workflow);
    match config_res {
        Ok(cfg) => {
            // Metadata contract (issue #1368): evaluated on the loaded config
            // for the real surface. `--as-include` skips it — a fragment does
            // not own the parent workflow's cohort table.
            let metadata_report = if as_include {
                oxo_flow_core::config::MetadataReport::default()
            } else {
                cfg.metadata_contract_report()
            };
            // Issue #1605: the static environment-backend summary per rule
            // reports the `prefer` / operator-preference-selected backend an
            // operator can expect; the static spec-file preflight below uses a
            // lazily built host-aware resolver (issue #1649) so an unused
            // fallback does not fail validation and environment-free or
            // container-only workflows never probe backend availability.
            let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(&cfg)?;
            let env_selections: Vec<(String, String, Vec<String>)> = cfg
                .rules
                .iter()
                .filter_map(|rule| {
                    let env = cfg.resolve_environment(rule)?;
                    if env.is_empty() {
                        return None;
                    }
                    let backend = env
                        .selected_backend_offline(operator_prefer.as_deref())
                        .to_string();
                    let candidates = env
                        .candidate_backends(operator_prefer.as_deref())
                        .into_iter()
                        .map(str::to_string)
                        .collect();
                    Some((rule.name.clone(), backend, candidates))
                })
                .collect();
            let environments_json: Vec<serde_json::Value> = env_selections
                .iter()
                .map(|(rule, backend, candidates)| {
                    serde_json::json!({
                        "rule": rule,
                        "backend": backend,
                        "candidates": candidates,
                    })
                })
                .collect();
            if cfg.rules.is_empty() {
                if json {
                    let mut output = serde_json::json!({
                        "command": "validate",
                        "workflow": workflow.display().to_string(),
                        "valid": !metadata_report.has_errors(),
                        "rules": 0,
                        "dependencies": 0,
                        "errors": [],
                        "warnings": [],
                        "missing_inputs": [],
                        "optional_skipped": [],
                        "metadata": metadata_findings_json(&metadata_report.findings),
                        "metadata_digest": &cfg.metadata_digest,
                    });
                    // Issue #1400: the declared `[resource_budget] max_cost`
                    // cap, at plan time — inserted ONLY when declared, so a
                    // workflow without `max_cost` keeps its exact prior bytes.
                    // No rule has executed, so the run-time accrual is
                    // unestimable (accrued null, estimate_available false) —
                    // never a fabricated estimate.
                    if let Some(budget) = cfg
                        .resource_budget
                        .as_ref()
                        .and_then(|b| b.max_cost.as_ref())
                    {
                        output["budget"] =
                            oxo_flow_core::cost_budget::plan_time_budget_json(budget);
                    }
                    println!("{}", serde_json::to_string_pretty(&output)?);
                } else {
                    eprintln!("{} {} — 0 rules", "✓".green().bold(), workflow.display());
                    eprintln!(
                        "  {} Workflow has no rules. Add [[rules]] sections to define pipeline steps.",
                        "⚠ Warning:".yellow().bold()
                    );
                    print_metadata_findings(&metadata_report.findings);
                    if metadata_report.has_errors() {
                        eprintln!(
                            "{} {} — {}",
                            "✗".red().bold(),
                            workflow.display(),
                            plural(
                                metadata_report.error_count,
                                "metadata contract error",
                                "metadata contract errors"
                            )
                        );
                    }
                }
                if metadata_report.has_errors() {
                    anyhow::bail!(
                        "metadata contract failed: {}",
                        plural(metadata_report.error_count, "error", "errors")
                    );
                }
                return Ok(());
            }

            // Run semantic validation (E001-E008)
            let mut validation = oxo_flow_core::format::validate_format(&cfg);
            // Issue #1605: an operator preference excluding every backend a
            // rule declares fails validation like any other E026 defect.
            validation
                .diagnostics
                .extend(oxo_flow_core::format::operator_preference_diagnostics(
                    &cfg,
                    operator_prefer.as_deref(),
                ));
            validation
                .diagnostics
                .extend(oxo_flow_core::format::gpu_selection_diagnostics(
                    &cfg,
                    operator_prefer.as_deref(),
                ));
            // W024-class warnings (#973 F6): `lint` already flags wildcards
            // with no declared source, but `validate` — the first gate in the
            // documented validate → dry-run → run path — stayed silent and
            // waved the workflow through with exit 0. Surface W024 here too
            // (warnings keep exit 0; only errors fail), so a green validate
            // no longer hides a workflow that cannot run. W034 joins the same
            // runnability class (issue #1463 F1): an out-of-range `{input[N]}`/
            // `{output[N]}` or an unknown named key renders as literal brace
            // text and the execution-time gate fails the rule. Scoped to these
            // runnability codes and SCI-AGG-RACE — the full best-practice
            // sweep remains `lint`/`dry-run`'s job and re-printing it here
            // drowned every validate in style noise.
            let lint_diags = if !as_include {
                oxo_flow_core::format::lint_format(&cfg, None)
            } else {
                Vec::new()
            };
            let mut warnings: Vec<oxo_flow_core::format::Diagnostic> = lint_diags
                .iter()
                .filter(|d| d.code == "W024" || d.code == "W034")
                .cloned()
                .collect();
            // SCI-AGG-RACE (issue #1040 P3-2): an aggregation rule whose
            // fan-out instances all write the same output path is statically
            // detectable, and dry-run already reports it — but validate, the
            // first gate in the documented validate → dry-run → run path,
            // stayed silent. Share the exact detector dry-run calls (never a
            // reimplementation) and keep only this runnability code: the
            // remaining scientific checks are best-practice guidance, not a
            // "this workflow cannot run" signal. `--as-include` skips it for
            // the same reason it skips the fan-out domain assumptions (a
            // fragment does not declare the parent's sample/values domains).
            if !as_include {
                warnings.extend(
                    oxo_flow_core::scientific_preflight::analyze_scientific_constraints(&cfg)
                        .into_iter()
                        .filter(|w| w.code == "SCI-AGG-RACE")
                        .map(|w| oxo_flow_core::format::Diagnostic {
                            severity: oxo_flow_core::format::Severity::Warning,
                            message: w.message,
                            rule: Some(w.rule),
                            code: w.code,
                            suggestion: Some(w.suggestion),
                            coercion_rule: None,
                        }),
                );
                // Data-inspecting advisories (issue #1471 Waves 1–2): read-only,
                // bounded local evidence (`.fai` / BAM `@SQ` / VCF `##contig`
                // headers, `.mtx` values, tool DB sizes). These are advisory
                // by construction — they are warnings with exit 0, never
                // contract-feedback blocking findings. Missing or malformed
                // evidence yields no finding, so a fixture-less CI checkout
                // keeps today's byte-identical validate output. `--as-include`
                // skips them: a fragment's relative evidence paths anchor to
                // the fragment file, not the eventual host workflow.
                warnings.extend(
                    oxo_flow_core::scientific_data_checks::analyze_data_inspection_constraints(
                        &cfg,
                    )
                    .into_iter()
                    .map(|w| oxo_flow_core::format::Diagnostic {
                        severity: oxo_flow_core::format::Severity::Warning,
                        message: w.message,
                        rule: Some(w.rule),
                        code: w.code,
                        suggestion: Some(w.suggestion),
                        coercion_rule: None,
                    }),
                );
            }
            let mut error_count = 0usize;
            let mut errors_json: Vec<serde_json::Value> = Vec::new();

            for d in &validation.diagnostics {
                if d.severity == oxo_flow_core::format::Severity::Error {
                    // --as-include skips input-existence checks (E010, W020) since
                    // sub-workflow fragments may reference files not yet present.
                    // The PARENT-DEPENDENT unbound-`{values.<name>}` E024 (issue
                    // #1477) is skipped for the same family of reasons: a fragment
                    // may reference a `[[values]]` table or fan-out binding declared
                    // by the host workflow, so its standalone absence is not a
                    // fragment defect (SCI-AGG-RACE is skipped above for the same
                    // reason). The OTHER values-namespace sub-class — a reference on
                    // a surface that never receives the namespaced expansion
                    // (envvars/params/benchmark) — is NOT skipped: no host
                    // declaration can bind it. The reserved-placeholder E024s stay in
                    // force for the same reason.
                    if as_include
                        && (d.code == "E010"
                            || d.code == "W020"
                            || oxo_flow_core::format::is_values_namespace_placeholder_diagnostic(d))
                    {
                        continue;
                    }
                    error_count += 1;
                    if json {
                        errors_json.push(diagnostic_json_value(d, false));
                    } else {
                        eprintln!("  {} [{}]: {}", "error".red().bold(), d.code, d.message);
                        if let Some(ref rule) = d.rule {
                            eprintln!("    rule: {}", rule);
                        }
                        if let Some(ref suggestion) = d.suggestion {
                            eprintln!("    hint: {}", suggestion);
                        }
                        if let Some(ref coercion) = d.coercion_rule {
                            eprintln!("    coercion: {}", coercion);
                        }
                    }
                } else if d.code == "W042" {
                    // Validate's contract is runnability, not style: surface
                    // only the format-pass warnings that bear on whether the
                    // workflow can run (W042: an empty sample group that
                    // `--samples` may supply at run time). The full
                    // best-practice sweep stays `lint`'s job.
                    warnings.push(d.clone());
                }
            }

            // Metadata contract findings (issue #1368): error findings join
            // the error count and fail validation; warnings are reported but
            // keep exit 0. Human output prints exactly one line per finding,
            // and the JSON surface carries the same list in `metadata` — the
            // two never duplicate each other.
            if !json {
                print_metadata_findings(&metadata_report.findings);
            }
            error_count += metadata_report.error_count;

            // Check for missing input files (skip for --as-include).
            // Relative paths resolve against the workflow file's directory —
            // the same base the executor uses at run time (issue #68).
            let workflow_dir = oxo_flow_core::parent_dir(&workflow);
            // Issue #1621: a declared output that already exists under the
            // workflow directory as an absolute/`..` symlink is accepted by
            // local/Slurm verification but fails transferred-archive
            // extraction and Web delivery. Surface the shared W046 warning
            // here (existing outputs only; fresh run-time symlinks cannot be
            // known before the rule executes). `--as-include` skips it like
            // the other filesystem-existence checks.
            if !as_include {
                warnings.extend(oxo_flow_core::symlink_policy::output_symlink_diagnostics(
                    &cfg,
                    Some(workflow_dir),
                ));
            }
            let missing_inputs = if !as_include {
                collect_missing_inputs(&cfg, workflow_dir)
            } else {
                Vec::new()
            };
            let optional_skipped = if !as_include {
                collect_optional_skipped(&cfg, &workflow, workflow_dir)
            } else {
                Vec::new()
            };
            // Declared environment spec files for the candidate(s) in
            // contention are env inputs the executor needs before the first
            // rule runs (issues #848, #1649) — fail here with the same
            // severity as missing static inputs. Under `test --deep` the
            // static preflight is skipped so D002 keeps reporting environment
            // definitions as warnings.
            let missing_env_specs = if !as_include && !skip_env_spec_existence {
                collect_static_env_spec_issues(&cfg, workflow_dir, operator_prefer.as_deref())
            } else {
                Vec::new()
            };
            for (rule, issue) in &missing_env_specs {
                error_count += 1;
                let message = crate::commands::run::static_spec_issue_message(issue);
                let suggestion = crate::commands::run::static_spec_issue_suggestion(issue);
                if json {
                    errors_json.push(serde_json::json!({
                        "code": "E019",
                        "message": message,
                        "rule": rule,
                        "suggestion": suggestion,
                    }));
                } else {
                    // Describe the finding, then offer the repair on a hint
                    // line — the shape every other diagnostic uses (the
                    // suggestion used to occupy the message slot).
                    eprintln!("  {} [E019]: {message}", "error".red().bold());
                    eprintln!("    rule: {rule}");
                    eprintln!("    hint: {suggestion}");
                }
            }

            // Declared `script =` files are execution inputs in the same
            // sense (issue #1486 E2): a missing one fails the rule at run
            // time with an interpreter error, so validate fails it here with
            // the severity E019 uses for a missing pixi manifest. The
            // candidate model is shared with lint W045 and `test --deep`
            // D001, so the three surfaces cannot disagree.
            let missing_scripts = if !as_include && !skip_script_existence {
                oxo_flow_core::deep_check::missing_script_files(&cfg, workflow_dir)
            } else {
                Vec::new()
            };
            for (rule, script) in &missing_scripts {
                error_count += 1;
                let suggestion = "create the script file at the resolved path or correct \
                                  the rule's `script` path (resolved relative to the \
                                  workflow directory)";
                if json {
                    errors_json.push(serde_json::json!({
                        "code": "E025",
                        "message": format!("script file '{script}' declared by rule not found"),
                        "rule": rule,
                        "suggestion": suggestion,
                    }));
                } else {
                    eprintln!(
                        "  {} [E025]: script file '{script}' declared by rule not found",
                        "error".red().bold()
                    );
                    eprintln!("    rule: {rule}");
                    eprintln!("    hint: {suggestion}");
                }
            }

            // Validate DAG construction (skip for --as-include)
            let (rules, dependencies) = if as_include {
                (cfg.rules.len(), 0)
            } else {
                match WorkflowDag::from_config(&cfg) {
                    Ok(dag) => (dag.node_count(), dag.edge_count()),
                    Err(e) => {
                        if json {
                            let warnings_json: Vec<serde_json::Value> = warnings
                                .iter()
                                .map(|d| diagnostic_json_value(d, false))
                                .collect();
                            let mut output = serde_json::json!({
                                "command": "validate",
                                "workflow": workflow.display().to_string(),
                                "valid": false,
                                "rules": cfg.rules.len(),
                                "dependencies": 0,
                                "errors": [{"code": "DAG", "message": e.to_string()}],
                                "warnings": warnings_json,
                                "missing_inputs": [],
                                "optional_skipped": optional_skipped_json(&optional_skipped),
                                "metadata": metadata_findings_json(&metadata_report.findings),
                                "metadata_digest": &cfg.metadata_digest,
                                "environments": environments_json,
                            });
                            // Issue #1400: inserted ONLY when `max_cost` is
                            // declared, so workflows without it keep their
                            // exact prior bytes.
                            if let Some(budget) = cfg
                                .resource_budget
                                .as_ref()
                                .and_then(|b| b.max_cost.as_ref())
                            {
                                output["budget"] =
                                    oxo_flow_core::cost_budget::plan_time_budget_json(budget);
                            }
                            println!("{}", serde_json::to_string_pretty(&output)?);
                        } else {
                            eprintln!(
                                "{} {} — DAG error: {}",
                                "✗".red().bold(),
                                workflow.display(),
                                e
                            );
                        }
                        // Bail (not process::exit) — same contract as the
                        // parse-failure path below: `test --json` composes
                        // steps into ONE aggregate document, and an inner
                        // exit bypassed emit_test_json entirely (audit #666).
                        anyhow::bail!("workflow DAG construction failed");
                    }
                }
            };

            if json {
                let warnings_json: Vec<serde_json::Value> = warnings
                    .iter()
                    .map(|d| diagnostic_json_value(d, false))
                    .collect();
                let mut output = serde_json::json!({
                    "command": "validate",
                    "workflow": workflow.display().to_string(),
                    "valid": error_count == 0,
                    "rules": rules,
                    "dependencies": dependencies,
                    "errors": errors_json,
                    "warnings": warnings_json,
                    "missing_inputs": missing_inputs,
                    "optional_skipped": optional_skipped_json(&optional_skipped),
                    "metadata": metadata_findings_json(&metadata_report.findings),
                    "metadata_digest": &cfg.metadata_digest,
                    "environments": environments_json,
                });
                // Issue #1400: inserted ONLY when `max_cost` is declared, so
                // workflows without it keep their exact prior bytes.
                if let Some(budget) = cfg
                    .resource_budget
                    .as_ref()
                    .and_then(|b| b.max_cost.as_ref())
                {
                    output["budget"] = oxo_flow_core::cost_budget::plan_time_budget_json(budget);
                }
                println!("{}", serde_json::to_string_pretty(&output)?);
            } else {
                if error_count == 0 {
                    eprintln!(
                        "{} {} — {}, {}",
                        "✓".green().bold(),
                        workflow.display(),
                        plural(rules, "rule", "rules"),
                        plural(dependencies, "dependency", "dependencies")
                    );
                } else {
                    eprintln!(
                        "{} {} — {}",
                        "✗".red().bold(),
                        workflow.display(),
                        plural(error_count, "validation error", "validation errors")
                    );
                }

                // Issue #1605: show the backend each rule would select on
                // the static selection (prefer order / operator preference);
                // multi-candidate rules print their full priority order.
                if !env_selections.is_empty() {
                    let mut counts: std::collections::BTreeMap<&str, usize> =
                        std::collections::BTreeMap::new();
                    for (_, backend, _) in &env_selections {
                        *counts.entry(backend.as_str()).or_default() += 1;
                    }
                    let summary = counts
                        .iter()
                        .map(|(backend, count)| format!("{backend}={count}"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    eprintln!("  environments: {summary}");
                    for (rule, backend, candidates) in &env_selections {
                        if candidates.len() > 1 {
                            eprintln!(
                                "    {rule}: {backend} (candidates: {})",
                                candidates.join(", ")
                            );
                        }
                    }
                }

                for d in &warnings {
                    eprintln!(
                        "  {} [{}]: {}{}",
                        "warning".yellow().bold(),
                        d.code,
                        d.message,
                        d.rule
                            .as_ref()
                            .map(|r| format!(" (rule: {r})"))
                            .unwrap_or_default()
                    );
                    if let Some(ref suggestion) = d.suggestion {
                        eprintln!("    hint: {}", suggestion);
                    }
                }

                // Issue #1400: report the declared cost cap at plan time with an
                // explicit UNESTIMABLE marker — validate never fabricates a
                // number for work that has not run.
                if let Some(cost) = cfg
                    .resource_budget
                    .as_ref()
                    .and_then(|b| b.max_cost.as_ref())
                {
                    eprintln!(
                        "  cost cap from [resource_budget]: max_cost = {} {} (accrual unestimable at plan time)",
                        cost.amount, cost.currency,
                    );
                }

                if !missing_inputs.is_empty() {
                    eprintln!(
                        "\n  {} The following input files do not exist:",
                        "⚠ Warning:".yellow().bold()
                    );
                    for input in missing_inputs {
                        eprintln!("    - {}", input);
                    }
                }
                if !optional_skipped.is_empty() {
                    eprintln!(
                        "\n  {} Optional rule(s) with missing inputs (skipped at execution):",
                        "ℹ Note:".cyan()
                    );
                    for status in &optional_skipped {
                        eprintln!(
                            "    - {} (missing: {})",
                            status.rule,
                            status.missing.join(", ")
                        );
                    }
                }
            }

            // Exit with error if validation failed. Returning Err (not
            // process::exit) lets `test --json` compose steps into ONE
            // aggregate document — an inner exit bypassed emit_test_json
            // entirely on exactly the failure paths the command exists to
            // report (audit #666). The top-level dispatcher still exits 1.
            if error_count > 0 {
                anyhow::bail!(
                    "validation failed: {} in {}",
                    plural(error_count, "error", "errors"),
                    workflow.display()
                );
            }
        }
        Err(e) => {
            if json {
                let output = serde_json::json!({
                    "command": "validate",
                    "workflow": workflow.display().to_string(),
                    "valid": false,
                    "rules": 0,
                    "dependencies": 0,
                    "errors": [{"code": "PARSE", "message": e.to_string()}],
                    "warnings": [],
                    "missing_inputs": [],
                    "optional_skipped": [],
                    "metadata": [],
                    "metadata_digest": serde_json::Value::Null,
                });
                println!("{}", serde_json::to_string_pretty(&output)?);
            } else {
                eprintln!("{} {} — {}", "✗".red().bold(), workflow.display(), e);
            }
            // The full parse error was already printed above (or embedded in
            // the JSON document); a bare context keeps the bail from
            // duplicating the message.
            anyhow::bail!("workflow parse failed");
        }
    }
    Ok(())
}

pub async fn lint_command(workflow: PathBuf, strict: bool, json: bool, ai: bool) -> Result<()> {
    print_banner();

    // AI: auto-detect from workflow [ai] or explicit --ai flag. Suppressed
    // under --json (#539): same contract as validate.
    if !json
        && let Some(provider) = crate::commands::ai_template::try_resolve_ai(Some(&workflow), ai)
    {
        crate::commands::ai_check::analyze_workflow(&workflow, &provider, "lint", "").await?;
        println!();
    }
    let config = match WorkflowConfig::from_file(&workflow) {
        Ok(config) => config,
        Err(e) => {
            // The JSON surface stays machine-readable on a parse failure too
            // (audit P4-6): it used to emit nothing on stdout, so a caller
            // could not tell a broken workflow from a crashed run — the same
            // case `validate --json` already reports as code=PARSE.
            if json {
                let output = serde_json::json!({
                    "command": "lint",
                    "workflow": workflow.display().to_string(),
                    "strict": strict,
                    "diagnostics": [{
                        "severity": "error",
                        "code": "PARSE",
                        "message": e.to_string(),
                        "rule": serde_json::Value::Null,
                        "suggestion": serde_json::Value::Null,
                    }],
                    "error_count": 1,
                    "warning_count": 0,
                    "info_count": 0,
                    "passed": false,
                });
                println!("{}", serde_json::to_string_pretty(&output)?);
            } else {
                // Issue #1463 F6: the parse-failure path exited 1 but
                // printed no `Summary:` line, so every CI parser that reads
                // the summary got an empty value exactly when lint failed.
                // Keep the output contract stable: a parse error is 1 error.
                eprintln!(
                    "\n{} {}, {}, {}",
                    "Summary:".bold(),
                    plural(1, "error", "errors"),
                    plural(0, "warning", "warnings"),
                    plural(0, "info", "info")
                );
            }
            return Err(e).with_context(|| format!("failed to parse {}", workflow.display()));
        }
    };

    let validation = oxo_flow_core::format::validate_format(&config);
    let lint_diags = oxo_flow_core::format::lint_format(&config, workflow.parent());

    // Read the raw file content: secret scanning and the schema pass both
    // need it. verify_schema (S001–S006) is wired here because the parsed
    // config cannot retain unknown top-level keys — this is the only place
    // S006 "unknown section" warnings can ever reach a user (issue #470).
    // S001–S005 are unreachable post-parse; their checks stay in
    // verify_schema as the schema-check contract.
    let raw_content = match std::fs::read_to_string(&workflow) {
        Ok(content) => Some(content),
        Err(e) => {
            // The schema pass (S001–S006) and secret scanning both run on
            // the raw text; silently skipping them would degrade `lint`
            // output without explanation.
            tracing::warn!(
                "Could not re-read {} for schema/secret checks: {e}",
                workflow.display()
            );
            None
        }
    };
    let schema_diags = raw_content
        .as_deref()
        .map(oxo_flow_core::format::verify_schema)
        .map(|v| v.diagnostics)
        .unwrap_or_default();
    let secret_diags = raw_content
        .as_deref()
        .map(oxo_flow_core::format::scan_for_secrets)
        .unwrap_or_default();

    let mut error_count = 0usize;
    let mut warning_count = 0usize;
    let mut info_count = 0usize;

    for d in validation
        .diagnostics
        .iter()
        .chain(lint_diags.iter())
        .chain(schema_diags.iter())
        .chain(secret_diags.iter())
    {
        let prefix = match d.severity {
            oxo_flow_core::format::Severity::Error => {
                error_count += 1;
                "error".red().bold().to_string()
            }
            oxo_flow_core::format::Severity::Warning => {
                warning_count += 1;
                "warning".yellow().bold().to_string()
            }
            oxo_flow_core::format::Severity::Info => {
                info_count += 1;
                "info".blue().to_string()
            }
        };
        eprint!("  {} [{}]: {}", prefix, d.code, d.message);
        if let Some(ref rule) = d.rule {
            eprint!(" (rule: {})", rule);
        }
        eprintln!();
        // The fix hint is part of the human output too, not just --json —
        // the JSON-only placement silently dropped every suggestion from
        // the text report (issue #142 M11). Same style as validate.
        if let Some(ref suggestion) = d.suggestion {
            eprintln!("    hint: {}", suggestion);
        }
        if let Some(ref coercion) = d.coercion_rule {
            eprintln!("    coercion: {}", coercion);
        }
    }

    eprintln!(
        "\n{} {}, {}, {}",
        "Summary:".bold(),
        plural(error_count, "error", "errors"),
        plural(warning_count, "warning", "warnings"),
        plural(info_count, "info", "info")
    );

    // JSON output mode
    if json {
        let diagnostics: Vec<serde_json::Value> = validation
            .diagnostics
            .iter()
            .chain(lint_diags.iter())
            .chain(schema_diags.iter())
            .chain(secret_diags.iter())
            .map(|d| diagnostic_json_value(d, true))
            .collect();

        let output = serde_json::json!({
            "command": "lint",
            "workflow": workflow.display().to_string(),
            "strict": strict,
            "diagnostics": diagnostics,
            "error_count": error_count,
            "warning_count": warning_count,
            "info_count": info_count,
            "passed": error_count == 0 && (!strict || warning_count == 0),
        });
        println!("{}", serde_json::to_string_pretty(&output)?);
        if error_count > 0 || (strict && warning_count > 0) {
            // Return Err instead of process::exit so `test --json` can
            // compose this step into its aggregate document (audit #666).
            anyhow::bail!(
                "lint failed: {}, {}",
                plural(error_count, "error", "errors"),
                plural(warning_count, "warning", "warnings")
            );
        }
        return Ok(());
    }

    if error_count > 0 || (strict && warning_count > 0) {
        anyhow::bail!(
            "lint failed: {}, {}",
            plural(error_count, "error", "errors"),
            plural(warning_count, "warning", "warnings")
        );
    }
    Ok(())
}

/// Run the deep checks, print the human report to stderr, and build the JSON
/// document.
pub fn run_deep_check(
    workflow: &Path,
    workdir: Option<&Path>,
) -> Result<(
    oxo_flow_core::deep_check::DeepCheckReport,
    serde_json::Value,
)> {
    let config = WorkflowConfig::from_file(workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;
    // Judge existence from the same base the executor runs rules from:
    // `--workdir`, or the workflow file's directory (issue #68 semantics).
    // `script =` paths are the exception the executor anchors differently:
    // relative scripts anchor to the workflow directory whenever the run
    // workdir differs (issue #1486 review), so D001 gets that base
    // separately — `run --workdir wd` and `test --deep --workdir wd` must
    // agree on whether the script exists.
    let base_dir = workdir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| oxo_flow_core::parent_dir(workflow).to_path_buf());
    let script_base = oxo_flow_core::parent_dir(workflow);
    let report =
        oxo_flow_core::deep_check::compute_deep_check_with_bases(&config, &base_dir, script_base);

    print_deep_console(&report);

    let diagnostics: Vec<serde_json::Value> = report
        .findings
        .iter()
        .map(|f| {
            serde_json::json!({
                "severity": format!("{:?}", f.severity).to_lowercase(),
                "code": f.code,
                "message": f.message,
                "rule": f.rule,
                "suggestion": f.suggestion,
                "path": f.path,
            })
        })
        .collect();
    let document = serde_json::json!({
        "command": "deep-check",
        "workflow": workflow.display().to_string(),
        "diagnostics": diagnostics,
        "error_count": report.error_count,
        "warning_count": report.warning_count,
        "passed": report.passed,
    });
    Ok((report, document))
}

/// Print the human-readable deep-check report to stderr, grouped by category
/// with a green summary line per clean category (lint precedent: human
/// output goes to stderr even in `--json` mode).
fn print_deep_console(report: &oxo_flow_core::deep_check::DeepCheckReport) {
    let finding_lines = |code: &str| {
        for f in report.findings.iter().filter(|f| f.code == code) {
            let icon = if f.severity == oxo_flow_core::format::Severity::Error {
                "✗".red().bold()
            } else {
                "⚠".yellow().bold()
            };
            let rule_suffix = f
                .rule
                .as_deref()
                .map(|rule| format!(" (rule: {rule})"))
                .unwrap_or_default();
            eprintln!("    {} {}{} [{}]", icon, f.message, rule_suffix, f.code);
            if let Some(hint) = &f.suggestion {
                eprintln!("      hint: {}", hint.dimmed());
            }
        }
    };

    // Categories with nothing checked and no findings are omitted entirely.
    let has = |code: &str| report.findings.iter().any(|f| f.code == code);

    if report.scripts_checked > 0 || has("D001") {
        eprintln!("{}", "  Scripts:".bold());
        if report.scripts_checked > 0 && !has("D001") {
            eprintln!(
                "    {} {} script reference(s) found",
                "✓".green().bold(),
                report.scripts_checked
            );
        }
        finding_lines("D001");
    }

    if report.envs_checked > 0 || has("D002") {
        eprintln!("{}", "  Environments:".bold());
        if report.envs_checked > 0 && !has("D002") {
            eprintln!(
                "    {} {} environment definition(s) found",
                "✓".green().bold(),
                report.envs_checked
            );
        }
        finding_lines("D002");
    }

    if report.commands_probed > 0 || has("D003") {
        eprintln!("{}", "  Binaries:".bold());
        if report.commands_probed > 0 && !has("D003") {
            eprintln!(
                "    {} {} command(s) found in PATH",
                "✓".green().bold(),
                report.commands_probed
            );
        }
        finding_lines("D003");
    }

    if report.references_checked > 0 || has("D004") {
        eprintln!("{}", "  References:".bold());
        if report.references_checked > 0 && !has("D004") {
            eprintln!(
                "    {} {} found",
                "✓".green().bold(),
                plural(
                    report.references_checked,
                    "reference path",
                    "reference paths"
                )
            );
        }
        finding_lines("D004");
    }

    if report.biological_headers_checked > 0 || has("D005") {
        eprintln!("{}", "  Biological Headers:".bold());
        if report.biological_headers_checked > 0 && !has("D005") {
            eprintln!(
                "    {} {} biological header(s) verified",
                "✓".green().bold(),
                report.biological_headers_checked
            );
        }
        finding_lines("D005");
    }

    if report.reference_checksums_checked > 0 || has("D006") {
        eprintln!("{}", "  Reference DB Checksums:".bold());
        if report.reference_checksums_checked > 0 && !has("D006") {
            eprintln!(
                "    {} {} reference-db checksum(s) verified",
                "✓".green().bold(),
                report.reference_checksums_checked
            );
        }
        finding_lines("D006");
    }

    eprintln!(
        "\n{} {}, {}",
        "Deep check summary:".bold(),
        plural(report.error_count, "error", "errors"),
        plural(report.warning_count, "warning", "warnings")
    );
}

pub fn format_command(workflow: PathBuf, output: Option<PathBuf>, check: bool) -> Result<()> {
    let config = WorkflowConfig::from_file(&workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;

    let formatted = oxo_flow_core::format::format_workflow(&config);

    if check {
        let original = std::fs::read_to_string(&workflow)?;
        if original.trim() == formatted.trim() {
            eprintln!(
                "{} {} is already formatted",
                "✓".green().bold(),
                workflow.display()
            );
        } else {
            eprintln!(
                "{} {} needs formatting",
                "✗".red().bold(),
                workflow.display()
            );
            std::process::exit(1);
        }
    } else {
        match output {
            Some(path) => {
                std::fs::write(&path, &formatted)?;
                eprintln!("Formatted workflow written to {}", path.display());
            }
            // In-place rewrite (rustfmt/black convention): formatting the
            // file where it stands makes `format` converge with
            // `format --check` — printing to stdout forced every caller into
            // shell redirects and left the file untouched.
            None => {
                std::fs::write(&workflow, &formatted)?;
                eprintln!("Formatted workflow written to {}", workflow.display());
            }
        }
    }
    Ok(())
}

pub fn touch_command(
    workflow: PathBuf,
    rules: Vec<String>,
    workdir: Option<PathBuf>,
    cli_args: Vec<String>,
) -> Result<()> {
    print_banner();
    let mut config = WorkflowConfig::from_file(&workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;

    // Config overrides first: rules may branch on {config.*} before the
    // engine ever expands wildcards (issue #432). Parsing/validation reuses
    // the exact `run`/`dry-run` machinery so `touch` and `run` agree on
    // what an override means.
    let declared_config_keys: std::collections::HashSet<String> =
        config.config_meta.keys().cloned().collect();
    let cli_arg_values = super::run::parse_cli_overrides(cli_args, &declared_config_keys, "touch")?;
    super::run::apply_cli_overrides(&mut config, &cli_arg_values)?;
    super::run::warn_unknown_override_keys(&cli_arg_values, &declared_config_keys, &workflow);

    config.apply_defaults();
    // Expand wildcards so output patterns are concrete paths
    if let Err(e) = config.expand_wildcards() {
        eprintln!("  {} Could not expand wildcards: {}", "Note:".yellow(), e);
        eprintln!(
            "  {} Wildcard patterns in outputs will be skipped.",
            "Info:".dimmed()
        );
    }

    // Outputs may embed {config.*} references (e.g. "{config.out_dir}/x.bam")
    // — resolve them against the overridden config so `touch` and `run`
    // agree on where the files live.
    let config_values: HashMap<String, String> =
        super::run::config_placeholder_values(&config.config);

    // A typo'd rule name must not exit 0 with "0 file(s) touched" — scripts
    // would read that as success (audit #276 P4-5). The command fails at the
    // end when this list is non-empty, after touching whatever it did match.
    let unknown_rules: Vec<&String> = rules
        .iter()
        .filter(|name| !config.rules.iter().any(|rule| &rule.name == *name))
        .collect();
    let rules_to_touch: Vec<&oxo_flow_core::rule::Rule> = if rules.is_empty() {
        config.rules.iter().collect()
    } else {
        let matched: Vec<&oxo_flow_core::rule::Rule> = config
            .rules
            .iter()
            .filter(|r| rules.contains(&r.name))
            .collect();
        for name in &unknown_rules {
            eprintln!(
                "  {} rule '{name}' not found in workflow — no files touched for it",
                "⚠".yellow()
            );
        }
        if !unknown_rules.is_empty() {
            let expanded_hint = if config.rules.len() != config.rule_templates.len() {
                " (run `oxo-flow dry-run <workflow>` to list expanded rule names)"
            } else {
                ""
            };
            eprintln!(
                "  {} known rules: {}{expanded_hint}",
                "Info:".dimmed(),
                config
                    .rules
                    .iter()
                    .map(|r| r.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        matched
    };

    let mut touched = 0usize;
    let mut failed_touched = 0usize;
    let mut skipped = 0usize;
    let mut skipped_patterns: Vec<(String, String)> = Vec::new(); // (rule_name, pattern)

    // Outputs live next to the workflow file (--workdir overrides) — the
    // same path-resolution convention every other workflow command uses.
    // The old current_dir() default touched files in the caller's cwd
    // when the workflow lived elsewhere (CLI alignment audit 2026-08-14).
    let base_dir = workdir
        .clone()
        .unwrap_or_else(|| workflow.parent().map(Path::to_path_buf).unwrap_or_default());

    for rule in &rules_to_touch {
        for output in &rule.output {
            let output =
                oxo_flow_core::executor::checkpoint::expand_config_in_path(output, &config_values);
            let has_wildcard = output.contains('{') && output.contains('}');
            if has_wildcard {
                skipped += 1;
                skipped_patterns.push((rule.name.clone(), output.clone()));
                continue;
            }

            // Path safety: reject path traversal and absolute paths
            if output.contains("..") || output.starts_with('/') || output.starts_with('~') {
                eprintln!("  {} {} (rejected: unsafe path)", "✗".red().bold(), output);
                continue;
            }

            let path = base_dir.join(&output);
            if path.exists() {
                // Update modification time
                match filetime::set_file_mtime(&path, filetime::FileTime::now()) {
                    Ok(()) => {
                        touched += 1;
                        eprintln!("  {} {}", "✓".green(), output);
                    }
                    Err(e) => {
                        eprintln!("  {} {} ({})", "✗".red(), output, e);
                        failed_touched += 1;
                    }
                }
            } else {
                // Create empty file to mark as "done"
                if let Some(parent) = path.parent()
                    && let Err(e) = std::fs::create_dir_all(parent)
                {
                    eprintln!(
                        "  {} {} (cannot create directory: {})",
                        "✗".red(),
                        output,
                        e
                    );
                    failed_touched += 1;
                    continue;
                }
                match std::fs::write(&path, "") {
                    Ok(()) => {
                        touched += 1;
                        eprintln!("  {} {} (created)", "✓".green(), output);
                    }
                    Err(e) => {
                        eprintln!("  {} {} (failed: {})", "✗".red(), output, e);
                        failed_touched += 1;
                    }
                }
            }
        }
    }

    eprintln!(
        "\n{} {}, {} skipped",
        "Done:".bold(),
        plural(touched, "file", "files"),
        plural(skipped, "wildcard pattern", "wildcard patterns")
    );

    if !skipped_patterns.is_empty() {
        eprintln!();
        for (rule_name, pattern) in &skipped_patterns {
            eprintln!(
                "  {} {} → {} (wildcard pattern — not expanded)",
                "Skipped:".yellow(),
                rule_name,
                pattern.dimmed()
            );
        }
        eprintln!();
        eprintln!(
            "  {} To touch expanded rules, use specific rule names after wildcard expansion.",
            "Tip:".bold().cyan()
        );
        eprintln!(
            "  {} Run 'oxo-flow dry-run {}' to see expanded rule names, then use:",
            "   ".dimmed(),
            workflow.display()
        );
        eprintln!(
            "  {}   oxo-flow touch {} --rule <expanded_name>",
            "   ".dimmed(),
            workflow.display()
        );
    }

    // Requesting a rule that does not exist is a usage error, not a no-op:
    // exit non-zero so scripts (and the audit that found this) can tell the
    // difference between "touched" and "nothing matched".
    if !unknown_rules.is_empty() {
        anyhow::bail!(
            "{} not found in '{}' — nothing was touched for them.\n  \
             Run `oxo-flow dry-run {}` to list the expanded rule names.",
            plural(
                unknown_rules.len(),
                "requested rule name",
                "requested rule names"
            ),
            workflow.display(),
            workflow.display()
        );
    }

    // Per-file I/O failures are usage failures too (#540 semantics):
    // exiting 0 while every touch failed made calling pipelines record
    // "outputs marked up-to-date" when nothing was marked (audit #668).
    if failed_touched > 0 {
        anyhow::bail!(
            "touch: {} failed to mark in {}",
            plural(failed_touched, "output path", "output paths"),
            workflow.display()
        );
    }

    Ok(())
}

/// Sample-domain placeholders that can never bind without a declared domain.
const SAMPLE_PLACEHOLDERS: &[&str] = &[
    "{sample}",
    "{group}",
    "{pair_id}",
    "{experiment}",
    "{control}",
    "{tumor}",
    "{normal}",
    "{log}",
];

/// Inputs that resolve to no file and no producer — the CLI validate /
/// doctor missing-input pass (issue #467).
///
/// `{config.*}` placeholders expand against the parsed config before the
/// concrete checks so a config-routed input is existence-checked against
/// its real path, and a concrete input whose producer declares the same
/// path through a config-routed output template is recognized as
/// generated instead of "missing". Engine wildcards (`{sample}`, …) keep
/// their raw-token handling: they need a declared sample domain to ever
/// bind (issue #324 F-3), and without one the run fails mid-flight with
/// a literal brace token — validate must flag that here.
fn collect_missing_inputs(cfg: &WorkflowConfig, workflow_dir: &std::path::Path) -> Vec<String> {
    // Sample placeholders need a declared sample domain to resolve at
    // run time: without any of sample_groups / pairs / sample_pattern the
    // wildcard can never bind.
    let sample_domain_declared = !cfg.sample_groups.is_empty()
        || !cfg.pairs.is_empty()
        || cfg.workflow.sample_pattern.is_some();
    let expand = |path: &str| oxo_flow_core::config::expand_config_vars_in_path(path, &cfg.config);
    let config_values = cfg.config_placeholder_values();
    // Expansion-domain-aware producer sets: the SAME machinery dry-run/run
    // use (`expand_wildcards` + `readiness::produced_paths_by_template`).
    // Computed once; a domain that cannot be expanded yields `None`, so a
    // path that cannot be proven producible is reported missing (never
    // suppressed). Per-template sets let the rule's own write-back outputs
    // be excluded from directory satisfaction.
    let produced_by_template = oxo_flow_core::format::expanded_produced_paths_by_template_set(cfg);
    let excluded_by_template = produced_by_template
        .as_ref()
        .map(oxo_flow_core::readiness::exclusive_outputs_by_producer_sets);
    let producible: Option<oxo_flow_core::dag::ProducedPaths> =
        produced_by_template.as_ref().map(|by_template| {
            let mut produced = oxo_flow_core::dag::ProducedPaths::default();
            for paths in by_template.values() {
                produced.extend(paths);
            }
            produced
        });
    let mut missing = Vec::new();
    // Reuse one directory/glob presence result across rules sharing an input
    // (issue #1670).
    let mut presence_cache = oxo_flow_core::dag::InputPresenceCache::default();
    for rule in &cfg.rules {
        // A `when`-gated-off rule can never run in this configuration —
        // its inputs are not required to exist (issue #493, same stance as
        // the validate-side E010/W020 gate).
        if rule.when.as_deref().is_some_and(|when| {
            !oxo_flow_core::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                when,
                &cfg.config,
                &std::collections::HashMap::new(),
                Some(workflow_dir),
            )
        }) {
            continue;
        }
        // Same stance for a scatter rule with zero fan-out (issue #616):
        // declared `values` win; an unresolvable `values_from` keeps the
        // rule checked so the typo surfaces instead of passing silently.
        if cfg.scatter_fan_out_is_empty(rule) {
            continue;
        }
        // Optional rules with absent inputs are skipped by the executor, not
        // required missing sources (issue #1646): readiness already excludes
        // them, and both validate --json and dry-run --json classify them
        // under `optional_skipped` instead of `missing_inputs`.
        if rule.optional.is_optional() {
            continue;
        }
        let input_kind = oxo_flow_core::dag::InputPathKind::of_with_config(rule, &config_values);
        let own_outputs = excluded_by_template
            .as_ref()
            .and_then(|by_template| by_template.get(&rule.name));
        for input in &rule.input {
            let expanded = expand(input);
            if expanded.is_empty() {
                continue;
            }
            if expanded.contains('{') {
                if !sample_domain_declared
                    && SAMPLE_PLACEHOLDERS.iter().any(|ph| input.contains(ph))
                {
                    // Wildcard input with no sample domain to bind it.
                    missing.push(format!(
                        "{input} (no sample groups/pairs/sample_pattern declared)"
                    ));
                }
                continue;
            }
            // Syntactically valid plain glob-shaped inputs are shell-glob
            // patterns, not literal paths: a matching file is present and a
            // zero-match glob is a degenerate set, so validate does not flag
            // the literal pattern text as missing. Malformed globs are
            // unresolvable and must be reported missing like dry-run/run.
            let plain_glob_input = matches!(&input_kind, oxo_flow_core::dag::InputPathKind::Plain)
                && !expanded.ends_with('/')
                && oxo_flow_core::executor::checkpoint::is_glob_pattern(&expanded);
            let valid_plain_glob = plain_glob_input
                && oxo_flow_core::executor::checkpoint::is_valid_glob_pattern(&expanded);
            if valid_plain_glob {
                continue;
            }
            let input_path = workflow_dir.join(&expanded);
            let input_present = if plain_glob_input {
                false
            } else {
                oxo_flow_core::dag::input_path_present_cached(
                    &input_kind,
                    &expanded,
                    &input_path,
                    &mut presence_cache,
                )
            };
            if !input_present {
                // Produced only when the EXPANDED workflow declares this
                // path (the same set dry-run treats as produced), so a
                // scatter/values/sample domain cannot hide an unbound path
                // behind a literal template. Directory inputs are satisfied
                // by any upstream produced output under the directory —
                // shared with DAG edge inference, readiness, and lint W020,
                // excluding the rule's own write-back outputs.
                let is_generated = producible.as_ref().is_some_and(|produced| {
                    oxo_flow_core::dag::input_is_produced_excluding_paths(
                        produced,
                        &expanded,
                        input_kind.clone(),
                        own_outputs,
                    )
                });
                if !is_generated {
                    missing.push(expanded);
                }
            }
        }
    }
    // A wildcard input with a DECLARED sample domain — or any rule whose
    // `expand_inputs` patterns only materialize through plan expansion — must
    // be bound before it can be existence-checked. Bind it through the SAME
    // expansion and readiness pass dry-run/run use (`expand_wildcards` +
    // `readiness::compute_readiness`) and report the concrete unproducible
    // paths — otherwise validate stays green while dry-run reports the very
    // same inputs (audit P1: `refs/{r}.fa` from `expand_inputs`). Missing
    // inputs remain warnings here, matching the documented validate
    // contract.
    if sample_domain_declared || cfg.rules.iter().any(|rule| !rule.expand_inputs.is_empty()) {
        for path in collect_bound_wildcard_missing_inputs(cfg, workflow_dir) {
            if !missing.contains(&path) {
                missing.push(path);
            }
        }
    }
    // Two rules may reference the same missing file (or one rule may list an
    // input twice): dedupe preserving first-occurrence order, matching
    // dry-run's deduped `missing_inputs` JSON field so the machine surfaces
    // agree (dry-run builds its list through a BTreeSet instead).
    let mut seen = std::collections::HashSet::new();
    missing.retain(|path| seen.insert(path.clone()));
    missing
}

/// Optional rules whose absent inputs make the executor skip them
/// (`optional = true` / `optional = "any"`), classified with the shared
/// producer-aware core predicate on the same expanded config dry-run
/// evaluates (issue #1667: an input declared as an earlier planned rule's
/// output is satisfiable and does not mark the rule skipped). Reported under
/// `optional_skipped` in `validate --json` so the missing-input classification
/// agrees with `dry-run --json`.
fn collect_optional_skipped(
    cfg: &WorkflowConfig,
    workflow: &std::path::Path,
    workflow_dir: &std::path::Path,
) -> Vec<oxo_flow_core::readiness::OptionalSkipStatus> {
    let mut expanded = cfg.clone();
    expanded.apply_defaults();
    // Same conservative expansion as `collect_bound_wildcard_missing_inputs`:
    // an unexpandable domain leaves the authored rules in place.
    let scan = if expanded.expand_wildcards().is_ok() {
        expanded
    } else {
        cfg.clone()
    };
    // Same default checkpoint location dry-run/run use, read silently and
    // read-only for tombstone/preserved-output awareness (issue #1667).
    let checkpoint = load_validate_checkpoint(workflow, workflow_dir);
    oxo_flow_core::readiness::optional_skip_statuses_with_planned_producers_and_state(
        &scan,
        workflow_dir,
        checkpoint.as_ref(),
    )
}

/// Read the default checkpoint without warnings or side effects for
/// validate's optional-skip classification; missing, corrupt, newer-format or
/// foreign-workflow checkpoints degrade to `None`.
fn load_validate_checkpoint(
    workflow: &std::path::Path,
    workflow_dir: &std::path::Path,
) -> Option<oxo_flow_core::executor::checkpoint::CheckpointState> {
    let path = oxo_flow_core::executor::checkpoint::CheckpointState::default_path(workflow_dir);
    if !path.exists() {
        return None;
    }
    let ck = oxo_flow_core::executor::checkpoint::CheckpointState::load_from_file(&path).ok()?;
    if ck.compat() != oxo_flow_core::executor::checkpoint::CheckpointCompat::Compatible {
        return None;
    }
    // Foreign-workflow checkpoints degrade silently (validate is a read-only
    // static check; dry-run/run narrate the note themselves).
    if ck.foreign_workflow(workflow) == Some(true) {
        return None;
    }
    Some(ck)
}

fn optional_skipped_json(
    statuses: &[oxo_flow_core::readiness::OptionalSkipStatus],
) -> Vec<serde_json::Value> {
    statuses
        .iter()
        .map(|status| {
            serde_json::json!({
                "rule": status.rule,
                "missing": status.missing,
            })
        })
        .collect()
}

/// Concrete input paths that stay missing after binding every wildcard
/// against the declared sample domain and materializing every `expand_inputs`
/// pattern.
///
/// Delegates to the shared engine primitives — `expand_wildcards` (the
/// executor's own expansion) and `readiness::compute_readiness` (the pass
/// dry-run prints) — so validate cannot drift from the surfaces that gate
/// execution. An expansion failure adds nothing here: the diagnostics that
/// explain it are emitted by the expansion path itself.
fn collect_bound_wildcard_missing_inputs(
    cfg: &WorkflowConfig,
    workflow_dir: &std::path::Path,
) -> Vec<String> {
    let mut expanded = cfg.clone();
    expanded.apply_defaults();
    // Issue #1153 WF-02: expansion now FAILS CLOSED when a declared sample
    // domain binds zero instances (e.g. `sample_pattern` matched no files).
    // That error belongs to dry-run/run; validate keeps its documented
    // warning contract and still names the concrete unproducible inputs.
    let expand_ok = expanded.expand_wildcards().is_ok();
    let mut missing = Vec::new();
    if expand_ok {
        let report = oxo_flow_core::readiness::compute_readiness(&expanded, workflow_dir);
        for status in &report.waiting {
            for path in &status.missing {
                if !missing.contains(path) {
                    missing.push(path.clone());
                }
            }
        }
        for path in &report.missing_global {
            if !missing.contains(path) {
                missing.push(path.clone());
            }
        }
    }
    // A declared domain that binds NO value (e.g. `sample_pattern` matched no
    // files) leaves the placeholder in the expanded rule; the run then fails
    // on its first instance with an unbound wildcard. Report the template
    // explicitly so validate is not the only green step in the chain. On an
    // expansion error the rule list is still the unexpanded template set.
    // Share the plan-time binding semantics instead of guessing from the
    // text: an expansion failure for an UNRELATED reason (e.g. a transform
    // `split.glob` matching nothing) must not manufacture a "declared sample
    // domain binds no value" finding for a workflow whose cohort is valid
    // (review of #1153, D2).
    let scan_config = if expand_ok { &expanded } else { cfg };
    let expand =
        |path: &str| oxo_flow_core::config::expand_config_vars_in_path(path, &scan_config.config);
    let mut unbound: Vec<String> = Vec::new();
    for rule in &scan_config.rules {
        // Optional rules with absent/unbound inputs are classified under
        // `optional_skipped` (or skipped at execution), never required
        // missing_inputs — matching dry-run's readiness pass.
        if rule.optional.is_optional() {
            continue;
        }
        let unbound_tokens = cfg.unbound_sample_domain_tokens_at_plan(rule);
        if unbound_tokens.is_empty() {
            continue;
        }
        for input in rule.input.iter() {
            let input = expand(input);
            if input.contains('{')
                && unbound_tokens
                    .iter()
                    .any(|token| input.contains(token.as_str()))
                && !unbound.contains(&input)
            {
                unbound.push(input);
            }
        }
    }

    for input in unbound {
        missing.push(format!("{input} (declared sample domain binds no value)"));
    }
    missing
}

/// Preflight each rule's declared environment spec file for the candidate(s)
/// in contention against the workflow directory (issues #848, #1649): a
/// missing/invalid spec previously surfaced only at run time, after validate
/// had already reported success. Returns (rule name, issue) pairs for every
/// rule whose selected (or, when none is usable, first eligible) candidate
/// has a static spec-file defect. Mirrors `collect_missing_inputs`' skip
/// closures — a when-gated-off rule and a zero-fan-out scatter rule can never
/// run, so their specs are not required. Env specs are resolved (not
/// config-expanded) exactly as the executor does at dispatch (issue #427).
///
/// The host-aware resolver is built lazily and only when a rule actually
/// declares a statically checkable spec file: environment-free, container-
/// only, venv/modules, and inline/named/remote conda workflows never probe
/// backend availability, and a single-candidate spec is checked without the
/// resolver (its sole candidate is the only contender regardless of host).
fn collect_static_env_spec_issues(
    cfg: &WorkflowConfig,
    workflow_dir: &std::path::Path,
    operator_prefer: Option<&[String]>,
) -> Vec<(String, oxo_flow_core::environment::StaticSpecIssue)> {
    let mut issues = Vec::new();
    let mut resolver: Option<oxo_flow_core::environment::EnvironmentResolver> = None;
    for rule in &cfg.rules {
        if rule.when.as_deref().is_some_and(|when| {
            !oxo_flow_core::executor::process::evaluate_condition_with_wildcards_and_base_dir(
                when,
                &cfg.config,
                &std::collections::HashMap::new(),
                Some(workflow_dir),
            )
        }) {
            continue;
        }
        if cfg.scatter_fan_out_is_empty(rule) {
            continue;
        }
        let Some(env) = cfg.resolve_environment(rule) else {
            continue;
        };
        if env.is_empty() {
            continue;
        }
        let resolved = env.resolve_relative_paths(Some(workflow_dir));
        if !oxo_flow_core::environment::has_statically_checkable_spec(&resolved, operator_prefer) {
            continue;
        }
        let eligible = resolved.candidate_backends(operator_prefer);
        let issue = if eligible.len() == 1 {
            oxo_flow_core::environment::static_spec_issue_for_candidate(&resolved, eligible[0])
        } else {
            let resolver = resolver.get_or_insert_with(|| {
                oxo_flow_core::environment::EnvironmentResolver::new()
                    .with_operator_prefer(operator_prefer.map(<[String]>::to_vec))
            });
            resolver.static_spec_issue(&resolved)
        };
        if let Some(issue) = issue {
            issues.push((rule.name.clone(), issue));
        }
    }
    issues
}

#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::prelude::PredicateBooleanExt;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn missing_inputs_resolve_config_placeholders_and_when_gates() {
        use super::collect_missing_inputs;
        // Issue #467: config-routed producers must satisfy concrete inputs
        // and config-routed inputs must be existence-checked. Issue #493:
        // a when-gated-off rule's missing inputs stay silent.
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
        let cfg = oxo_flow_core::config::WorkflowConfig::parse(&toml).unwrap();
        let missing = collect_missing_inputs(&cfg, dir.path());
        assert_eq!(
            missing,
            vec!["definitely-missing.txt".to_string()],
            "config-routed generated input and existing config-routed input must pass; \
             only the genuinely missing file may be flagged; the when-gated-off rule's \
             missing sidecar must stay silent (issue #493): {missing:?}"
        );
    }

    #[test]
    fn missing_inputs_dedupes_paths_shared_across_rules() {
        use super::collect_missing_inputs;
        // The same absent file referenced by two rules (and twice within one
        // rule) must appear once in the `validate --json` missing_inputs list —
        // the same dedup contract dry-run's JSON field already follows.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "t"

[[rules]]
name = "a"
input = ["absent.txt", "absent.txt"]
output = ["a.done"]
shell = "true"

[[rules]]
name = "b"
input = ["absent.txt"]
output = ["b.done"]
shell = "true"
"#;
        let cfg = oxo_flow_core::config::WorkflowConfig::parse(toml).unwrap();
        let missing = collect_missing_inputs(&cfg, dir.path());
        assert_eq!(
            missing,
            vec!["absent.txt".to_string()],
            "shared missing inputs must be deduped: {missing:?}"
        );
    }

    #[test]
    fn missing_inputs_accept_produced_directory_inputs() {
        use super::collect_missing_inputs;
        // Issue #1633: a directory input produced by an upstream rule is not
        // a missing external source on a fresh workdir.
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "t"

[[rules]]
name = "qc"
input = []
output = ["qc_validate_1633/a.txt", "qc_validate_1633/sub/b.txt"]
shell = "mkdir -p qc_validate_1633/sub && touch qc_validate_1633/a.txt qc_validate_1633/sub/b.txt"

[[rules]]
name = "summary"
input = ["qc_validate_1633/", "qc_validate_1633/sub/"]
output = ["summary.txt"]
shell = "cat qc_validate_1633/a.txt > summary.txt"
"#;
        let cfg = oxo_flow_core::config::WorkflowConfig::parse(toml).unwrap();
        let missing = collect_missing_inputs(&cfg, dir.path());
        assert!(
            missing.is_empty(),
            "produced directory inputs must not be reported missing: {missing:?}"
        );

        let missing_dir = toml.replace(
            r#"input = ["qc_validate_1633/", "qc_validate_1633/sub/"]"#,
            r#"input = ["qc_absent_1633/"]"#,
        );
        let cfg = oxo_flow_core::config::WorkflowConfig::parse(&missing_dir).unwrap();
        let missing = collect_missing_inputs(&cfg, dir.path());
        assert!(
            missing.iter().any(|path| path == "qc_absent_1633/"),
            "a truly unproduced directory must still be reported: {missing:?}"
        );
    }

    #[test]
    fn missing_inputs_handle_declared_dir_and_self_write_back() {
        use super::collect_missing_inputs;
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
[workflow]
name = "t"

[[rules]]
name = "prep"
input = []
output = ["data_q_1633/a.txt"]
shell = "mkdir -p data_q_1633 && touch data_q_1633/a.txt"

[[rules]]
name = "mismatch"
input = { path = "data_q_1633", pattern = "*.bam" }
output = ["mismatch.txt"]
shell = "true"

[[rules]]
name = "matching"
input = { path = "data_q_1633", pattern = "*.txt" }
output = ["matching.txt"]
shell = "true"

[[rules]]
name = "self_write"
input = ["qc_self_q_1633/"]
output = ["qc_self_q_1633/report.txt"]
shell = "true"
"#;
        let cfg = oxo_flow_core::config::WorkflowConfig::parse(toml).unwrap();
        let missing = collect_missing_inputs(&cfg, dir.path());
        assert_eq!(
            missing,
            vec!["data_q_1633".to_string(), "qc_self_q_1633/".to_string()],
            "declared Dir mismatch/absent and self write-back must be reported: {missing:?}"
        );

        let shared = r#"
[workflow]
name = "t"

[[rules]]
name = "prep"
input = []
output = ["qc_shared_q_1633/a.txt"]
shell = "true"

[[rules]]
name = "summary"
input = ["qc_shared_q_1633/"]
output = ["qc_shared_q_1633/a.txt"]
shell = "true"
"#;
        let cfg = oxo_flow_core::config::WorkflowConfig::parse(shared).unwrap();
        let missing = collect_missing_inputs(&cfg, dir.path());
        assert!(
            missing.is_empty(),
            "a path shared with an upstream producer must satisfy the directory: {missing:?}"
        );
    }

    #[test]
    fn missing_inputs_skip_empty_scatter_rules() {
        use super::collect_missing_inputs;
        // Issue #616: a scatter rule with zero fan-out can never run —
        // dry-run's missing-input audit must mirror validate and stay
        // silent, while a non-empty scatter keeps the rule checked.
        let dir = tempfile::tempdir().unwrap();
        let toml = |items: &str, reference: &str| {
            format!(
                r#"
[workflow]
name = "t"

[config]
items = {0}
reference = "{1}"

[[rules]]
name = "enrich"
input = ["{{config.reference}}"]
output = ["enrich/{{item}}.tsv"]
shell = "Rscript enrich.R"

[rules.scatter]
variable = "item"
values_from = "config.items"
"#,
                items, reference
            )
        };
        // Empty list → zero instances → silent.
        let cfg =
            oxo_flow_core::config::WorkflowConfig::parse(&toml("[]", "missing/ref.fa")).unwrap();
        let missing = collect_missing_inputs(&cfg, dir.path());
        assert!(
            missing.is_empty(),
            "an empty-scatter rule's missing inputs must stay silent: {missing:?}"
        );
        // Non-empty list → the rule can run → the missing input is flagged.
        let cfg =
            oxo_flow_core::config::WorkflowConfig::parse(&toml(r#"["item-a"]"#, "missing/ref.fa"))
                .unwrap();
        let missing = collect_missing_inputs(&cfg, dir.path());
        assert_eq!(
            missing,
            vec!["missing/ref.fa".to_string()],
            "a non-empty scatter must keep its inputs existence-checked: {missing:?}"
        );
    }

    #[test]
    fn missing_pixi_manifests_resolve_against_the_workflow_dir() {
        use super::collect_static_env_spec_issues;
        // Issue #848: a declared pixi manifest must be resolved against the
        // workflow directory — a manifest that exists only relative to the
        // process CWD must NOT satisfy the check, and an absolute spec
        // passes through unchanged.
        let dir = tempfile::tempdir().unwrap();
        let wf_dir = dir.path().join("wf");
        std::fs::create_dir_all(wf_dir.join("envs")).unwrap();
        std::fs::write(wf_dir.join("envs/pixi.toml"), "[project]\nname = \"x\"\n").unwrap();
        let toml = |pixi_spec: &str| {
            format!(
                r#"
[workflow]
name = "t"

[[rules]]
name = "r"
output = ["o.txt"]
shell = "echo x"

[rules.environment]
pixi = "{pixi_spec}"
"#
            )
        };
        // Resolved-and-present → silent.
        let cfg = oxo_flow_core::config::WorkflowConfig::parse(&toml("envs/pixi.toml")).unwrap();
        assert!(collect_static_env_spec_issues(&cfg, &wf_dir, None).is_empty());
        // Absolute spec that exists → silent (spec passes through untouched).
        let absolute = wf_dir.join("envs/pixi.toml");
        let cfg =
            oxo_flow_core::config::WorkflowConfig::parse(&toml(&absolute.display().to_string()))
                .unwrap();
        assert!(collect_static_env_spec_issues(&cfg, &wf_dir, None).is_empty());
        // Missing relative to the workflow dir → flagged with the RESOLVED
        // spec (not the raw declaration).
        let cfg = oxo_flow_core::config::WorkflowConfig::parse(&toml("envs/absent.toml")).unwrap();
        let missing = collect_static_env_spec_issues(&cfg, &wf_dir, None);
        assert_eq!(missing.len(), 1, "{missing:?}");
        assert_eq!(missing[0].0, "r");
        assert_eq!(missing[0].1.backend, "pixi");
        assert_eq!(
            missing[0].1.spec,
            wf_dir.join("envs/absent.toml").display().to_string(),
            "a missing manifest must be reported with its workflow-dir-resolved path: {missing:?}"
        );
    }

    #[test]
    fn missing_pixi_manifests_silence_gated_off_and_zero_scatter_rules() {
        use super::collect_static_env_spec_issues;
        // Same stance as collect_missing_inputs (issues #493/#616): a rule
        // that can never run in this configuration does not require its
        // manifest to exist.
        let dir = tempfile::tempdir().unwrap();
        let toml = |when: &str, items: &str| {
            format!(
                r#"
[workflow]
name = "t"

[config]
prepare = false
items = {items}

[[rules]]
name = "gated"
output = ["a.txt"]
when = "{when}"
shell = "true"

[rules.environment]
pixi = "envs/absent.toml"

[[rules]]
name = "scattered"
output = ["b.txt"]
shell = "true"

[rules.scatter]
variable = "item"
values_from = "config.items"

[rules.environment]
pixi = "envs/absent.toml"
"#
            )
        };
        // when-gated-off + empty scatter list → both silent.
        let cfg =
            oxo_flow_core::config::WorkflowConfig::parse(&toml("config.prepare", "[]")).unwrap();
        assert!(collect_static_env_spec_issues(&cfg, dir.path(), None).is_empty());
        // Non-empty scatter → the rule can run → its manifest is required.
        let cfg =
            oxo_flow_core::config::WorkflowConfig::parse(&toml("config.prepare", r#"["item-a"]"#))
                .unwrap();
        let missing = collect_static_env_spec_issues(&cfg, dir.path(), None);
        assert_eq!(
            missing.len(),
            1,
            "a non-empty scatter must keep its manifest existence-checked: {missing:?}"
        );
        assert_eq!(missing[0].0, "scattered");
        // when-gated-on → the gated rule's manifest is required too.
        let toml_on = toml("true", "[]");
        let cfg = oxo_flow_core::config::WorkflowConfig::parse(&toml_on).unwrap();
        let missing = collect_static_env_spec_issues(&cfg, dir.path(), None);
        assert!(
            missing.iter().any(|(rule, _)| rule == "gated"),
            "a when-gated-on rule's manifest must be checked: {missing:?}"
        );
    }

    #[test]
    fn test_as_include_skips_dag_validation() {
        // Create a fragment with rules that reference undefined inputs
        let fragment = r#"
[workflow]
name = "qc-fragment"

[[rules]]
name = "fastqc"
input = ["{sample}.fastq"]
output = ["{sample}_fastqc.html"]
shell = "fastqc {input}"
"#;
        let mut file = NamedTempFile::with_suffix(".oxoflow").unwrap();
        file.write_all(fragment.as_bytes()).unwrap();

        // Should pass with --as-include (skips DAG validation)
        Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("validate")
            .arg("--as-include")
            .arg(file.path())
            .assert()
            .success();
    }

    #[test]
    fn test_as_include_validates_syntax() {
        // Create an invalid fragment (missing required 'name' field)
        let fragment = r#"
[workflow]
name = "bad-fragment"

[[rules]]
# Missing required 'name' field
input = ["test.txt"]
"#;
        let mut file = NamedTempFile::with_suffix(".oxoflow").unwrap();
        file.write_all(fragment.as_bytes()).unwrap();

        // Should fail even with --as-include (syntax errors)
        Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("validate")
            .arg("--as-include")
            .arg(file.path())
            .assert()
            .failure();
    }

    #[test]
    fn validate_summary_pluralises_counts() {
        // Audit P4-1d: a single-rule workflow reported "1 rules".
        let single = r#"
[workflow]
name = "one-rule"

[[rules]]
name = "only"
output = ["o.txt"]
shell = "true"
"#;
        let mut file = NamedTempFile::with_suffix(".oxoflow").unwrap();
        file.write_all(single.as_bytes()).unwrap();

        Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("validate")
            .arg(file.path())
            .assert()
            .success()
            .stderr(
                predicates::str::contains("1 rule, 0 dependencies")
                    .and(predicates::str::contains("1 rules").not()),
            );
    }

    #[test]
    fn validate_reports_sci_agg_race() {
        // Issue #1040 P3-2: dry-run reported the aggregation-race shape, but
        // validate — the first gate in the documented path — stayed silent.
        // The check is static (no expansion needed), so validate must share
        // the dry-run detector and surface the same code as a warning
        // (exit 0), in both the human and JSON surfaces.
        let racing = r#"
[workflow]
name = "agg-race"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2"]

[[rules]]
name = "multiqc"
input = ["qc/{sample}/fastqc.html"]
output = ["report/multiqc.html"]
shell = "multiqc -f qc -o report"
"#;
        let mut file = NamedTempFile::with_suffix(".oxoflow").unwrap();
        file.write_all(racing.as_bytes()).unwrap();

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("validate")
            .arg(file.path())
            .assert()
            .success();
        let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
        assert!(
            stderr.contains("[SCI-AGG-RACE]"),
            "validate must report the aggregation race like dry-run: {stderr}"
        );
        assert!(
            stderr.contains("rule: multiqc"),
            "the warning must name the racing rule: {stderr}"
        );

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("validate")
            .arg("--json")
            .arg(file.path())
            .assert()
            .success();
        let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
        let parsed: serde_json::Value =
            serde_json::from_str(&stdout).expect("validate --json must emit JSON on stdout");
        let warnings = parsed["warnings"]
            .as_array()
            .expect("warnings must be an array");
        assert!(
            warnings
                .iter()
                .any(|w| w["code"] == "SCI-AGG-RACE" && w["rule"] == "multiqc"),
            "SCI-AGG-RACE must ride the JSON warnings array: {parsed}"
        );
    }

    #[test]
    fn validate_silent_for_keyed_fanout() {
        // The safe shape: the fan-out dimension keys the outputs, so no
        // aggregation race exists and validate's warnings stay empty.
        let keyed = r#"
[workflow]
name = "keyed"

[[sample_groups]]
name = "cohort"
samples = ["S1", "S2"]

[[rules]]
name = "fastqc"
input = ["raw/{sample}_R1.fastq.gz"]
output = ["qc/{sample}/fastqc.html"]
shell = "fastqc raw/{sample}_R1.fastq.gz -o qc/{sample}"
"#;
        let mut file = NamedTempFile::with_suffix(".oxoflow").unwrap();
        file.write_all(keyed.as_bytes()).unwrap();

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("validate")
            .arg("--json")
            .arg(file.path())
            .assert()
            .success();
        let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
        assert!(
            !stdout.contains("SCI-AGG-RACE"),
            "a keyed fan-out must not fire SCI-AGG-RACE: {stdout}"
        );
        let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(
            parsed["warnings"].as_array().map(Vec::len),
            Some(0),
            "validate must stay silent on a keyed fan-out: {parsed}"
        );
    }

    /// Issue #1621: `validate` warns W046 when a declared output already
    /// exists under the workflow directory as an absolute/`..` symlink (the
    /// local-accepted shape Web remote pulls reject), and `--as-include`
    /// skips the filesystem-based check.
    #[cfg(unix)]
    #[test]
    fn validate_reports_existing_escaping_output_symlink_w046() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("refs")).unwrap();
        std::os::unix::fs::symlink("/data/genome/ref.fa", dir.path().join("refs/reference.fa"))
            .unwrap();
        let workflow = dir.path().join("workflow.oxoflow");
        std::fs::write(
            &workflow,
            r#"
[workflow]
name = "t"

[[rules]]
name = "stage_ref"
output = ["refs/reference.fa"]
shell = "ln -s /data/genome/ref.fa refs/reference.fa"
"#,
        )
        .unwrap();

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("validate")
            .arg("--json")
            .arg(&workflow)
            .assert()
            .success();
        let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
        let parsed: serde_json::Value =
            serde_json::from_str(&stdout).expect("validate --json emits JSON");
        let warnings = parsed["warnings"].as_array().expect("warnings array");
        assert!(
            warnings
                .iter()
                .any(|w| w["code"] == "W046" && w["rule"] == "stage_ref"),
            "W046 must ride validate's warnings: {parsed}"
        );

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("validate")
            .arg(&workflow)
            .assert()
            .success();
        let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
        assert!(
            stderr.contains("[W046]") && stderr.contains("regular file"),
            "human validate output must name W046 and remediation: {stderr}"
        );

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("validate")
            .arg("--json")
            .arg("--as-include")
            .arg(&workflow)
            .assert()
            .success();
        let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
        let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(
            parsed["warnings"]
                .as_array()
                .is_some_and(|ws| ws.iter().all(|w| w["code"] != "W046")),
            "--as-include skips the existing-output inspection: {parsed}"
        );
    }

    /// Issue #1621: `dry-run` reports existing escaping output symlinks in
    /// both the human `Output symlink warnings:` block and the additive JSON
    /// `output_symlink_warnings` array.
    #[cfg(unix)]
    #[test]
    fn dry_run_reports_existing_escaping_output_symlink_w046() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("refs")).unwrap();
        std::os::unix::fs::symlink("/data/genome/ref.fa", dir.path().join("refs/reference.fa"))
            .unwrap();
        let workflow = dir.path().join("workflow.oxoflow");
        std::fs::write(
            &workflow,
            r#"
[workflow]
name = "t"

[[rules]]
name = "stage_ref"
output = ["refs/reference.fa"]
shell = "ln -s /data/genome/ref.fa refs/reference.fa"
"#,
        )
        .unwrap();

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("dry-run")
            .arg("--json")
            .arg("--workdir")
            .arg(dir.path())
            .arg(&workflow)
            .assert()
            .success();
        let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
        let parsed: serde_json::Value =
            serde_json::from_str(&stdout).expect("dry-run --json emits JSON");
        let warnings = parsed["output_symlink_warnings"]
            .as_array()
            .expect("output_symlink_warnings array");
        assert!(
            warnings.iter().any(|w| {
                w["code"] == "W046"
                    && w["rule"] == "stage_ref"
                    && w["message"].as_str().is_some_and(|m| {
                        m.contains("refs/reference.fa") && m.contains("/data/genome/ref.fa")
                    })
            }),
            "dry-run JSON must carry the W046 diagnostic: {parsed}"
        );

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("dry-run")
            .arg("--workdir")
            .arg(dir.path())
            .arg(&workflow)
            .assert()
            .success();
        let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
        assert!(
            stderr.contains("Output symlink warnings:")
                && stderr.contains("[W046]")
                && stderr.contains("regular file"),
            "dry-run human output must name W046 and remediation: {stderr}"
        );
    }

    #[test]
    fn lint_json_reports_parse_failures() {
        // Audit P4-6: `lint --json` on an unparseable workflow used to print
        // nothing on stdout, leaving the caller without a machine-readable
        // verdict; `validate --json` already reports code=PARSE here.
        let broken = "[workflow\nname = \"broken\"\n";
        let mut file = NamedTempFile::with_suffix(".oxoflow").unwrap();
        file.write_all(broken.as_bytes()).unwrap();

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .arg("lint")
            .arg("--json")
            .arg(file.path())
            .assert()
            .failure();

        let stdout = String::from_utf8_lossy(&assert.get_output().stdout).to_string();
        let parsed: serde_json::Value =
            serde_json::from_str(&stdout).expect("lint --json must emit JSON on stdout");
        assert_eq!(parsed["command"], "lint");
        assert_eq!(parsed["passed"], false);
        assert_eq!(parsed["error_count"], 1);
        assert_eq!(parsed["diagnostics"][0]["code"], "PARSE");
        assert_eq!(parsed["diagnostics"][0]["severity"], "error");
        assert!(
            !stdout.is_empty(),
            "the JSON surface must never be empty, even on a parse failure"
        );
    }

    #[test]
    fn test_touch_accepts_config_overrides() {
        // Issue #432: `touch` must accept the same KEY=VALUE override form
        // as `run`, and outputs that reference {config.*} must resolve
        // against the overridden value.
        let fragment = r#"
[workflow]
name = "touch-override"

[config]
out_dir = { default = "results", required = false }

[[rules]]
name = "step"
input = []
output = ["{config.out_dir}/done.flag"]
shell = "touch {output[0]}"
"#;
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(&wf, fragment).unwrap();

        Command::cargo_bin("oxo-flow")
            .unwrap()
            .args(["touch", wf.to_str().unwrap(), "out_dir=other"])
            .assert()
            .success();

        assert!(
            dir.path().join("other/done.flag").exists(),
            "output must resolve under the overridden out_dir"
        );
        assert!(
            !dir.path().join("results/done.flag").exists(),
            "default out_dir must NOT be touched when overridden"
        );
    }

    #[test]
    fn test_touch_unknown_flag_is_command_aware() {
        // A run-only flag must be rejected with a touch-aware message
        // (issue #430 contract shared via parse_cli_overrides).
        let fragment = r#"
[workflow]
name = "touch-flag"

[[rules]]
name = "step"
input = []
output = ["a.txt"]
shell = "touch a.txt"
"#;
        let mut file = NamedTempFile::with_suffix(".oxoflow").unwrap();
        file.write_all(fragment.as_bytes()).unwrap();

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .args(["touch", file.path().to_str().unwrap(), "--force"])
            .assert()
            .failure();

        let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
        assert!(
            stderr.contains("touch"),
            "flag error must name the touch command, got: {stderr}"
        );
    }
}
