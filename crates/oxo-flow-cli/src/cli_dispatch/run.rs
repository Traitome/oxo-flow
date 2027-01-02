//! Subcommand dispatch for the run family: `run`, `resume`, `dry-run`, and
//! `batch`.
//!
//! The arms moved verbatim out of the crate-root `main` (issue #1490), so
//! startup ordering and every handler call stay byte-for-byte identical.
//! `global_json` and `verbose` are the global `--json` / `--verbose` flags
//! that used to be read through `cli` in the same scope.

use super::Commands;
use crate::commands::batch::batch_command;
use crate::commands::run::{RunRequest, dry_run_command, resume_command, run_command};
use crate::run_lineage::LineageRequest;
use anyhow::Result;

pub(crate) async fn dispatch(command: Commands, global_json: bool, verbose: bool) -> Result<()> {
    match command {
        Commands::Run {
            workflow,
            jobs,
            keep_going,
            workdir,
            checkpoint,
            lineage_ids,
            log_file,
            target,
            module,
            retry,
            timeout,
            resume_failed,
            profile,
            max_threads,
            max_memory,
            max_gpus,
            skip_env_setup,
            skip_ref_build,
            cache_dir,
            provenance,
            verify_outputs,
            bundle,
            yes,
            args,
            config_overrides,
            ai_recover,
            no_ai_recover,
            ai_max_retries,
            samples_filter,
            rerun,
            no_report_snapshot,
            max_submitted,
            background,
            allow_protected_drift,
            from_rule,
            strict_envs,
            apply_patch,
            locked,
        } => {
            let lineage = LineageRequest::with_ids("run", *lineage_ids);
            // ── Background runs (issue #158) ─────────────────────────────
            // The foreground process never executes the workflow: it spawns
            // a DETACHED child that re-runs the same command without
            // --background (same argv, so --bundle/--profile/--samples/…
            // pass through verbatim), writes the child's pid, prints a
            // one-line summary on stderr, and exits 0. The child then runs
            // the normal flow — checkpoint, workdir lock, and resume
            // semantics are unchanged. Bundle confirmation still applies in
            // the child; a detached child cannot prompt, so bundle runs
            // need --yes (fail-closed, same as any non-interactive session).
            if background {
                let bg_workdir = crate::background::background_workdir_for_run(
                    workflow.as_deref(),
                    workdir.as_deref(),
                    bundle.as_deref(),
                )?;
                let log_path =
                    crate::background::resolve_log_path(&bg_workdir, log_file.as_deref());
                let args = crate::background::strip_background_flag(std::env::args_os());
                crate::background::launch_in_background(
                    &args,
                    &bg_workdir,
                    &log_path,
                    checkpoint.as_deref(),
                    &lineage,
                )?;
                std::process::exit(0);
            }
            use anyhow::Context as _;
            use colored::Colorize as _;
            #[allow(unused_imports)]
            use std::io::BufRead as _;
            let (wf, wd) = if let Some(bundle_path) = bundle {
                let (extracted_wf, extracted_dir) =
                    crate::commands::bundle::extract_and_verify_bundle(&bundle_path)?;
                // Respect explicit -d flag; otherwise use extracted dir
                let effective_wd = workdir.unwrap_or_else(|| extracted_dir.clone());

                // Confirmation gate for bundle execution (remote code safety).
                // After checksum verification, print what's about to run and
                // require explicit confirmation unless --yes is set.
                // The manifest describes the JUST-VERIFIED extracted bundle —
                // a user-supplied -d directory may hold a stale manifest.
                if !yes {
                    let manifest_path =
                        crate::commands::bundle::find_manifest_in_dir(&extracted_dir)?;
                    let manifest_json = std::fs::read_to_string(&manifest_path)
                        .context("failed to read bundle manifest")?;
                    let manifest: serde_json::Value =
                        serde_json::from_str(&manifest_json).context("failed to parse manifest")?;

                    eprintln!();
                    eprintln!("{}", "Bundle Verification Complete".bold().green());
                    eprintln!(
                        "  Workflow: {}",
                        manifest["workflow"].as_str().unwrap_or("unknown")
                    );
                    eprintln!(
                        "  Format:   {}",
                        manifest["format"].as_str().unwrap_or("unknown")
                    );
                    eprintln!(
                        "  Version:  {}",
                        manifest["oxo_flow_version"].as_str().unwrap_or("unknown")
                    );
                    if let Some(resources) = manifest.get("resources")
                        && let Some(recommendations) = resources.get("recommendations")
                    {
                        eprintln!("  Resources:");
                        if let Some(t) = recommendations["min_threads"].as_u64() {
                            eprintln!("    Min threads: {}", t.to_string().cyan());
                        }
                        if let Some(m) = recommendations["min_memory_mb"].as_u64() {
                            eprintln!(
                                "    Min memory:  {} MB ({:.1} GB)",
                                m.to_string().cyan(),
                                m as f64 / 1024.0
                            );
                        }
                        if let Some(g) = recommendations["min_gpu"].as_u64()
                            && g > 0
                        {
                            eprintln!("    Min GPU:     {}", g.to_string().cyan());
                        }
                    }
                    eprintln!("  Source:   {}", bundle_path.display());

                    let can_prompt = crate::commands::bundle::can_prompt_for_confirmation(
                        global_json,
                        std::io::IsTerminal::is_terminal(&std::io::stderr()),
                        std::io::IsTerminal::is_terminal(&std::io::stdin()),
                    );
                    if !can_prompt {
                        // The freshly extracted dir will never run — clean it
                        // up instead of leaking /tmp/oxo-bundle-*.
                        let _ = std::fs::remove_dir_all(&extracted_dir);
                        anyhow::bail!(
                            "Running a bundle requires confirmation, and this session cannot prompt for it. \
                             Use --yes to confirm in CI, scripts, or with --json.\n\
                             Bundle: {}",
                            bundle_path.display()
                        );
                    }

                    eprintln!();
                    eprint!("  {} Proceed with execution? [y/N] ", "⚠".yellow());
                    use std::io::Write as _;
                    std::io::stderr().flush().ok();
                    let mut input = String::new();
                    std::io::stdin().read_line(&mut input)?;
                    if !input.trim().eq_ignore_ascii_case("y")
                        && !input.trim().eq_ignore_ascii_case("yes")
                    {
                        let _ = std::fs::remove_dir_all(&extracted_dir);
                        anyhow::bail!("execution cancelled by user");
                    }
                }

                (Some(extracted_wf), Some(effective_wd))
            } else {
                (workflow, workdir)
            };
            // Merge direct `KEY=VALUE` / `--KEY VALUE` overrides with `--arg KEY=VALUE`
            // (backward compat). Later entries win on duplicate keys.
            let mut merged_args = config_overrides;
            merged_args.extend(args);
            run_command(RunRequest {
                workflow: wf,
                jobs,
                keep_going,
                workdir: wd,
                log_file,
                // --from-rule acts as a --target on the named rule plus a
                // downstream-closure invalidation; passing it through the
                // target slot lets the planner reuse the exact same
                // upstream-closure resolution without a mirrored copy.
                target: if let Some(ref from) = from_rule {
                    vec![from.clone()]
                } else {
                    target
                },
                from_rule,
                module,
                retry,
                timeout,
                resume_failed,
                profile,
                max_threads,
                max_memory,
                max_gpus,
                skip_env_setup,
                skip_ref_build,
                cache_dir,
                provenance,
                json: global_json,
                cli_args: merged_args,
                ai_recover,
                no_ai_recover,
                ai_max_retries,
                samples_filter,
                rerun,
                no_report_snapshot,
                max_submitted,
                // `run --checkpoint PATH` (#1078 F6) pins the checkpoint for
                // workflow variants that share a workdir; the default stays
                // derived from the workdir.
                checkpoint_override: checkpoint,
                allow_protected_drift,
                strict_envs,
                apply_patch,
                locked,
                // `run` keeps the historical size+mtime freshness gate by
                // default (issue #1426); `--verify-outputs` opts into the
                // strict check `resume` applies, and `resume` itself sets it.
                verify_outputs,
                trust_mtime: false,
                lineage,
            })
            .await?
        }
        Commands::Resume {
            checkpoint,
            lineage_ids,
            jobs,
            ai_recover,
            ai_max_retries,
            keep_going,
            timeout,
            workdir,
            no_report_snapshot,
            profile,
            abandon_jobs,
            trust_mtime,
            background,
        } => {
            let lineage = LineageRequest::with_ids("resume", *lineage_ids);
            // ── Background resume (issue #158) ───────────────────────────
            // Same detach contract as `run --background`; the workdir comes
            // from the checkpoint when --workdir is not given, exactly as
            // `resume_command` resolves it.
            if background {
                let bg_workdir = crate::background::background_workdir_for_resume(
                    &checkpoint,
                    workdir.as_deref(),
                )?;
                let log_path = crate::background::resolve_log_path(&bg_workdir, None);
                let args = crate::background::strip_background_flag(std::env::args_os());
                crate::background::launch_in_background(
                    &args,
                    &bg_workdir,
                    &log_path,
                    Some(&checkpoint),
                    &lineage,
                )?;
                std::process::exit(0);
            }
            resume_command(
                checkpoint,
                jobs,
                ai_recover,
                ai_max_retries,
                keep_going,
                timeout,
                workdir,
                no_report_snapshot,
                profile,
                abandon_jobs,
                trust_mtime,
                lineage,
                global_json,
            )
            .await?
        }
        Commands::DryRun {
            workflow,
            target,
            module,
            ai,
            ai_max_retries,
            samples_filter,
            workdir,
            profile,
            skip_ref_build,
            cache_dir,
            args,
            config_overrides,
            rerun,
            resume_failed,
            verify_outputs,
            resolve_placement,
        } => {
            // Same merge rule as `run`: trailing KEY=VALUE positionals first,
            // --arg entries after (later entries win on duplicate keys). Keep
            // the two lists separate so the suggested command can preserve
            // each form and precedence (issue #1659 review).
            dry_run_command(
                workflow,
                target,
                module,
                verbose,
                global_json,
                ai,
                ai_max_retries,
                samples_filter,
                workdir,
                profile,
                skip_ref_build,
                cache_dir,
                config_overrides,
                args,
                rerun,
                resume_failed,
                false,
                verify_outputs,
                resolve_placement,
            )
            .await?
        }
        Commands::Batch {
            template,
            items,
            jobs,
            stop_on_error,
            file,
            json_output: json,
            dry_run,
            workdir,
            environment,
            generate_workflow,
            output,
        } => {
            batch_command(
                template,
                items,
                jobs,
                stop_on_error,
                file,
                // The global --json and the legacy --json-output both drive
                // JSON output (alignment audit 2026-08-14): the global flag
                // was silently ignored here before.
                global_json || json,
                dry_run,
                workdir,
                environment,
                generate_workflow,
                output,
            )
            .await?
        }
        _ => unreachable!("outer dispatch routes only this family's commands"),
    }
    Ok(())
}
