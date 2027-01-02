//! Subcommand dispatch for workflow quality and file maintenance:
//! `validate`, `lint`, `format`, `touch`, `clean`, and `test`.
//!
//! Also hosts the single-document `test --json` helpers, which only the
//! `test` handler uses. The arms moved verbatim out of the crate-root
//! `main` (issue #1490).

use super::Commands;
use crate::commands::clean::clean_command;
use crate::commands::quality::{format_command, lint_command, touch_command, validate_command};
use crate::commands::run::{RunRequest, dry_run_command, run_command};
use anyhow::Result;
use std::path::Path;

/// Emit the single `--json` document for `test`.
///
/// The command runs several sub-commands; each used to print its own JSON
/// document, so `test --json` produced 3-4 concatenated documents that no
/// parser accepts (audit finding). The steps now run with their JSON output
/// suppressed and this summary is the command's only document.
fn emit_test_json(
    json: bool,
    workflow: &Path,
    status: &str,
    steps: &[serde_json::Value],
    reports: &serde_json::Map<String, serde_json::Value>,
) -> anyhow::Result<()> {
    if !json {
        return Ok(());
    }
    let mut output = serde_json::json!({
        "command": "test",
        "workflow": workflow.display().to_string(),
        "status": status,
        "steps": steps,
    });
    if !reports.is_empty() {
        output["reports"] = serde_json::Value::Object(reports.clone());
    }
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}

/// One `steps[]` entry for the `test --json` document.
fn test_step_json(name: &str, passed: bool) -> serde_json::Value {
    serde_json::json!({
        "step": name,
        "status": if passed { "passed" } else { "failed" },
    })
}

pub(crate) async fn dispatch(command: Commands, global_json: bool, verbose: bool) -> Result<()> {
    match command {
        Commands::Validate {
            workflow,
            as_include,
            ai,
        } => {
            validate_command(workflow, as_include, global_json, ai, false, false).await?;
        }
        Commands::Format {
            workflow,
            output,
            check,
        } => format_command(workflow, output, check)?,
        Commands::Lint {
            workflow,
            strict,
            ai,
        } => lint_command(workflow, strict, global_json, ai).await?,
        Commands::Touch {
            workflow,
            rules,
            workdir,
            args,
            config_overrides,
        } => {
            let mut cli_args = config_overrides;
            cli_args.extend(args);
            touch_command(workflow, rules, workdir, cli_args)?
        }
        Commands::Clean {
            workflow,
            dry_run,
            force,
            orphans,
            workdir,
        } => clean_command(workflow, dry_run, force, orphans, workdir)?,
        Commands::Test {
            workflow,
            output,
            run,
            jobs,
            samples_filter,
            deep,
            workdir,
            profile,
            target,
            timeout,
            retry,
            keep_going,
        } => {
            use colored::Colorize;
            eprintln!(
                "{} Running test suite for {}\n",
                "🧪".bold(),
                workflow.display()
            );
            // `test --json` owns stdout: every step runs with its own JSON
            // output suppressed (their human output is on stderr) and this
            // handler emits ONE document describing all steps — it used to
            // print 3-4 concatenated documents (audit finding).
            let mut steps: Vec<serde_json::Value> = Vec::new();
            // Sub-documents of steps that have one (currently deep-check):
            // the aggregate stays a single document, but no detail is lost.
            let mut reports = serde_json::Map::new();
            macro_rules! step {
                ($name:literal, $call:expr) => {{
                    let result = $call;
                    steps.push(test_step_json($name, result.is_ok()));
                    if let Err(e) = result {
                        emit_test_json(global_json, &workflow, "failed", &steps, &reports)?;
                        return Err(e);
                    }
                }};
            }
            // 1. Validate. Under `--deep`, script-file existence is left to
            // step 4's D001 deep check: it also scans plain interpreter
            // invocations in `shell` and resolves against `--workdir`, and a
            // plan-time E025 here would preempt that richer, workdir-aware
            // surface before step 4 runs. Environment definition files are
            // likewise left to D002, which reports them as warnings.
            eprintln!("{} Validation...", "1.".bold());
            step!(
                "validate",
                validate_command(workflow.clone(), false, false, false, deep, deep).await
            );
            // 2. Lint
            eprintln!("{} Lint...", "2.".bold());
            step!(
                "lint",
                lint_command(workflow.clone(), false, false, false).await
            );
            // 3. Dry-run
            eprintln!("{} Dry-run...", "3.".bold());
            step!(
                "dry-run",
                dry_run_command(
                    Some(workflow.clone()),
                    target.clone(),
                    Vec::new(), // module
                    verbose,
                    false,
                    false,
                    None,
                    samples_filter.clone(),
                    workdir.clone(),
                    profile.clone(),
                    false,
                    None,
                    vec![],
                    vec![],
                    false,
                    false,
                    deep,
                    false,
                    false,
                )
                .await
            );
            // 4. Optional: deep health checks (issue #64)
            if deep {
                eprintln!("{} Deep checks...", "4.".bold());
                match crate::commands::quality::run_deep_check(&workflow, workdir.as_deref()) {
                    Ok((report, document)) => {
                        steps.push(test_step_json("deep-check", report.passed));
                        reports.insert("deep-check".to_string(), document);
                        if !report.passed {
                            // Same verdict as `deep-check`: D-errors fail.
                            emit_test_json(global_json, &workflow, "failed", &steps, &reports)?;
                            std::process::exit(1);
                        }
                    }
                    Err(e) => {
                        steps.push(test_step_json("deep-check", false));
                        emit_test_json(global_json, &workflow, "failed", &steps, &reports)?;
                        return Err(e);
                    }
                }
            }
            // 5. Optional: run with --run flag
            if run {
                eprintln!("{} Execution...", if deep { "5." } else { "4." }.bold());
                step!(
                    "run",
                    run_command(RunRequest {
                        workflow: Some(workflow.clone()),
                        jobs,
                        keep_going,
                        workdir: workdir.clone(),
                        log_file: None,
                        target: target.clone(),
                        module: Vec::new(),
                        retry,
                        timeout: timeout.clone(),
                        resume_failed: false,
                        profile: profile.clone(),
                        max_threads: 0,
                        max_memory: 0,
                        // `test` inherits the env fallback like any local run.
                        max_gpus: None,
                        skip_env_setup: false,
                        skip_ref_build: false,
                        cache_dir: None,
                        provenance: false,
                        // the single test document is emitted here
                        json: false,
                        cli_args: vec![],
                        ai_recover: false,
                        // `test` never triggers the AI repair loop: without
                        // this flag a workflow's `[ai] enabled` would
                        // auto-detect in the failure handler and enter the
                        // verified-repair rerun inside what is a validation
                        // gate.
                        no_ai_recover: true,
                        ai_max_retries: None,
                        samples_filter: samples_filter.clone(),
                        // test mode: normal up-to-date checks
                        rerun: false,
                        // test mode keeps the standard run behavior
                        no_report_snapshot: false,
                        // cluster queue cap — test keeps the profile's
                        max_submitted: None,
                        // test derives the workdir default
                        checkpoint_override: None,
                        // test honors the protection gate
                        allow_protected_drift: false,
                        // test mode runs the full upstream closure; it has
                        // no mid-chain re-run root to invalidate.
                        from_rule: None,
                        // test keeps the graceful env fallback
                        strict_envs: false,
                        // test applies no reviewed patch
                        apply_patch: None,
                        // `test` has no --locked flag; a workflow's
                        // [engine] locked key still enforces through the run
                        // path.
                        locked: false,
                        // `test` mirrors plain `run`'s size+mtime freshness
                        // gate (issue #1426) — no strict output verification.
                        verify_outputs: false,
                        trust_mtime: false,
                        lineage: crate::run_lineage::LineageRequest::new("test"),
                    })
                    .await
                );
            }
            // Optional: verify output file existence
            if let Some(output_path) = output {
                if output_path.exists() {
                    eprintln!(
                        "{} Output file exists: {}",
                        "✓".green().bold(),
                        output_path.display()
                    );
                    steps.push(serde_json::json!({
                        "step": "output",
                        "status": "passed",
                    }));
                } else {
                    eprintln!(
                        "{} Output file not found: {}",
                        "✗".red().bold(),
                        output_path.display()
                    );
                    steps.push(serde_json::json!({
                        "step": "output",
                        "status": "failed",
                    }));
                    emit_test_json(global_json, &workflow, "failed", &steps, &reports)?;
                    std::process::exit(1);
                }
            }
            emit_test_json(global_json, &workflow, "passed", &steps, &reports)?;
            eprintln!("\n{} All checks passed.", "✓".green().bold());
        }
        _ => unreachable!("outer dispatch routes only this family's commands"),
    }
    Ok(())
}
