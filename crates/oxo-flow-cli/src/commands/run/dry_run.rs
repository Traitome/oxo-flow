//! `dry-run` preview execution: static DAG validation, profile merging,
//! checkpoint impact preview, and structured JSON output.

use super::*;
use crate::commands::{print_banner, resolve_workflow, samples};
use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::executor::checkpoint::CheckpointState;
use std::collections::HashMap;
use std::path::PathBuf;

#[allow(clippy::too_many_arguments)]
pub async fn dry_run_command(
    workflow: Option<PathBuf>,
    target: Vec<String>,
    module: Vec<String>,
    verbose: bool,
    json: bool,
    ai: bool,
    ai_max_retries: Option<u32>,
    samples_filter: Vec<String>,
    workdir: Option<PathBuf>,
    profile: Option<String>,
    skip_ref_build: bool,
    cache_dir: Option<PathBuf>,
    config_overrides: Vec<String>,
    arg_overrides: Vec<String>,
    rerun: bool,
    resume_failed: bool,
    skip_env_spec_existence: bool,
    verify_outputs: bool,
    resolve_placement: bool,
) -> Result<()> {
    // `--json` is one-document-in / one-document-out: a failure BEFORE the
    // success document is printed still gets a structured envelope (the same
    // `errors[{code,message}]` shape `validate --json` uses) instead of an
    // empty stdout. `json_written` keeps a post-document failure (declared
    // pixi manifests) from emitting a second document.
    let workflow_for_error = workflow.clone();
    let mut json_written = false;
    let result = dry_run_command_inner(
        workflow,
        target,
        module,
        verbose,
        json,
        ai,
        ai_max_retries,
        samples_filter,
        workdir,
        profile,
        skip_ref_build,
        cache_dir,
        config_overrides,
        arg_overrides,
        rerun,
        resume_failed,
        skip_env_spec_existence,
        verify_outputs,
        resolve_placement,
        &mut json_written,
    )
    .await;
    if json
        && !json_written
        && let Err(error) = &result
    {
        crate::commands::json_error::emit(
            "dry-run",
            crate::commands::json_error::code_for(error, "ERROR"),
            &format!("{error:#}"),
            serde_json::json!({
                "workflow": workflow_for_error
                    .as_ref()
                    .map(|path| path.display().to_string()),
            }),
        );
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn dry_run_command_inner(
    workflow: Option<PathBuf>,
    target: Vec<String>,
    module: Vec<String>,
    _verbose: bool,
    json: bool,
    ai: bool,
    ai_max_retries: Option<u32>,
    samples_filter: Vec<String>,
    workdir: Option<PathBuf>,
    profile: Option<String>,
    skip_ref_build: bool,
    cache_dir: Option<PathBuf>,
    config_overrides: Vec<String>,
    arg_overrides: Vec<String>,
    rerun: bool,
    resume_failed: bool,
    skip_env_spec_existence: bool,
    verify_outputs: bool,
    resolve_placement: bool,
    json_written: &mut bool,
) -> Result<()> {
    print_banner();
    let workflow = resolve_workflow(workflow)?;
    let workflow_dir = oxo_flow_core::parent_dir(&workflow).to_path_buf();
    // Explicit selection as the user invoked it — kept for the suggested run
    // command so the hint mirrors the active invocation (issue #1659).
    let requested_target = target.clone();
    // A#2 (persona campaign): auto-discovery silently picked a file when no
    // path was given — name the pick so `oxo-flow dry-run` in a multi-file
    // directory never operates on a surprise file.
    diagnostic_narrate(
        format_args!(
            "{} Using workflow file: {}",
            "Info:".bold().cyan(),
            workflow.display()
        ),
        None,
    );
    // Issue #1644: readiness (and `--samples ready`) must judge external
    // inputs against the same source view a `run` in this workdir uses.
    // Normalize the workflow directory exactly as `resolve_run_setup` does
    // and pass the effective workdir form so the #837 activation gate
    // (workdir source linking) agrees; it is `None` in single-directory
    // mode or when the workdir sits inside the workflow repo, where a run
    // would not link.
    let readiness_workflow_dir = normalize_dots(absolutize(oxo_flow_core::parent_dir(&workflow))?);
    // Path resolution base: --workdir wins, default is the workflow file's
    // directory — the same base the executor uses for run (issue #68).
    // Normalize it once (absolutize + lexical dot/`..` cleanup) exactly as
    // run's effective workdir (issue #1671), so snapshot manifest keys,
    // checkpoint lookup, and glob expansion agree for `./sub`, `sub/`,
    // `sub/.`, and absolute spellings.
    // The same value is the effective workdir `ExecutorConfig.workdir`
    // receives (issue #1646 review MUST-FIX 1): shell-safety validation and
    // command preparation judge paths from the executor's real base.
    // Issue #1679: this is also the path-resolution base for the preview
    // (checkpoint lookup/metadata, manifests, output checks), matching
    // `run`'s effective workdir instead of the raw invocation spelling —
    // a symlink followed by `..` must not resolve to a different directory.
    // The raw spelling is retained only for display fields.
    let executor_workdir = super::effective_workdir(workdir.as_deref(), &readiness_workflow_dir)?;
    let base_dir = executor_workdir.as_path();
    let linked_source_dir =
        crate::commands::workdir_sources::linked_source_dir(&readiness_workflow_dir, base_dir);
    let command_workflow_root =
        (executor_workdir != readiness_workflow_dir).then_some(readiness_workflow_dir.as_path());

    // Issue #751: same discovery fallback as run — bundle extractions live
    // under the temp dir, and --workdir may hold the data. The fallback is
    // a no-op unless the two roots differ.
    let discovery_fallback = if workflow.starts_with(std::env::temp_dir())
        && base_dir != readiness_workflow_dir.as_path()
    {
        Some(base_dir)
    } else {
        None
    };
    let mut config = WorkflowConfig::from_file_with_discovery_fallback_and_workdir(
        &workflow,
        discovery_fallback,
        Some(base_dir),
    )
    .with_context(|| format!("failed to parse {}", workflow.display()))?;
    // Issue #1669 review: expansion-time and plan-time `when` runtime-reader
    // paths resolve against the same effective workdir the executor uses
    // (also passed into parsing above for the duplicate-owner warning,
    // issue #1678).
    config.when_workdir = Some(executor_workdir.clone());

    // ── sample_pattern discovery domain (issue #1486 A2) ────────────────
    // Captured BEFORE `--samples` filtering prunes `sample_groups`: the
    // domain is the disk scan, not this preview's subset, and it is what
    // `run` persists — comparing the two surfaces the instances that
    // vanished since the last run.
    let sample_discovery = sample_pattern_discovery(&config);

    // Metadata contract (issue #1368): evaluated on the AS-AUTHORED config,
    // before --samples filtering — a filtered cohort must not turn every
    // other metadata row into an out-of-domain finding. Error findings make
    // the preview exit non-zero after the document is printed; warnings are
    // reported and the preview proceeds.
    let metadata_report = config.metadata_contract_report();

    // ── CLI config overrides (the shared phase, overrides.rs) ─────
    // Applied in run's exact order: overrides first, then
    // the --samples subset filter — so the preview config is structurally
    // identical to what `run` would execute. `config_overrides` are the
    // trailing positional forms and `arg_overrides` the `--arg` values; both
    // are merged positional-then-arg exactly as `run`'s dispatch does, and
    // kept separate for the suggested command (issue #1659 review).
    let merged_override_args: Vec<String> = config_overrides
        .iter()
        .cloned()
        .chain(arg_overrides.iter().cloned())
        .collect();
    apply_cli_override_phase(&mut config, &workflow, merged_override_args, "dry-run")?;

    // ── Filter to a sample subset (--samples first:N / names / ready) ──
    // `ready` resolves against a scratch expanded clone; the report covers
    // the full cohort so the readiness section stays informative even when
    // the listing is filtered (issue #63).
    let ready_report = if !samples_filter.is_empty() {
        samples::apply_samples_filter(
            &mut config,
            &samples_filter,
            false,
            base_dir,
            linked_source_dir,
        )?
    } else {
        None
    };

    // ── Execution profile (shared with run) ──────────────────────────────
    // The SAME merge helper `run` uses: preview and execution can never
    // drift apart on profile semantics.
    if let Some(ref profile_name) = profile {
        crate::commands::run_preview::merge_profile(&mut config, profile_name, &workflow_dir)?;
    }

    // Issue #1605: operator backend preference (OXO_FLOW_ENV_PREFER >
    // [cluster] environment_prefer), resolved after the profile merge
    // because a profile may set `cluster.environment_prefer`. The preview
    // attributes every rule to the backend the resolver selects (author
    // `prefer` order plus this host's capability), never the legacy
    // first-declared field.
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(&config)?;
    let env_resolver = oxo_flow_core::environment::EnvironmentResolver::new()
        .with_operator_prefer(operator_prefer.clone());
    // Issue #1646 review: cluster-routed profiles do not evaluate the local
    // `optional_inputs_missing` gate, so optional skip classification (and
    // E011 exemption for optional rules) applies only to local plans.
    let cluster_routed =
        cluster_path::routed_cluster_profile(profile.as_deref(), config.cluster.as_ref()).is_some();
    let optional_skip_gate = !cluster_routed;

    // Issue #1663: `--resolve-placement` is an explicit read-only probe for
    // a cluster-routed profile carrying `[cluster.placement]`; default
    // dry-run never probes or mutates scheduler state.
    if resolve_placement {
        if !cluster_routed {
            anyhow::bail!(
                "--resolve-placement requires a cluster-routed `--profile` whose `[cluster]` \
                 block routes to a scheduler — pass --profile <NAME> with a profile defining \
                 [cluster]"
            );
        }
        let has_placement = config
            .cluster
            .as_ref()
            .is_some_and(|cluster| cluster.placement.is_some());
        if !has_placement {
            anyhow::bail!(
                "--resolve-placement requires [cluster.placement] in the workflow or merged \
                 profile — declare a placement pool first, e.g. [cluster.placement] \
                 partitions = [\"cpu\", \"gpu\"]"
            );
        }
    }

    // ── [resource_budget] local caps (issue #1080 R2) ────────────────────
    // Preview the same ceilings `run` applies: the workflow budget caps
    // local execution, so the suggested -j and the summary must honor it.
    // Resolved after the profile merge because a profile may fill it in.
    let no_budget = oxo_flow_core::config::ResourceBudget::default();
    let budget_caps = config
        .resource_budget
        .as_ref()
        .unwrap_or(&no_budget)
        .effective_caps(None, None)
        .context("invalid [resource_budget]")?;
    // Preview the effective ceilings a local run would build: the host
    // detection bounded by the workflow budget (issue #1080). The command
    // rendering and the suggested -j both use these, so preview and
    // execution cannot disagree on `{effective_threads}`.
    let base_limits = oxo_flow_core::scheduler::detect_system_limits();
    let preview_limits = oxo_flow_core::scheduler::ResourceLimits {
        // Shared ceiling helper so `run -j 0` (issue #1562) resolves to the
        // same width this preview advertises.
        threads: effective_thread_ceiling(&config, 0),
        memory_mb: budget_caps
            .max_memory_mb
            .map_or(base_limits.memory_mb, |cap| base_limits.memory_mb.min(cap)),
    };

    // ── Scientific preflight (deterministic, evidence-backed) ────────────
    // Printed for every dry-run; with --ai the findings are also passed to
    // the model for a plain-language explanation. The data-inspecting
    // advisories (issue #1471 Waves 1–2) read local evidence (`.fai`/BAM/VCF
    // headers, `.mtx` values, tool DB sizes) with bounded, read-only access;
    // absent/unreadable evidence yields no finding (unknown).
    let mut scientific =
        oxo_flow_core::scientific_preflight::analyze_scientific_constraints(&config);
    scientific.extend(
        oxo_flow_core::scientific_data_checks::analyze_data_inspection_constraints(&config),
    );
    let scientific_context = if scientific.is_empty() {
        String::new()
    } else {
        let mut text = String::new();
        for w in &scientific {
            text.push_str(&format!(
                "- [{}] {}: {}\n  Fix: {}\n",
                w.code, w.rule, w.message, w.suggestion
            ));
        }
        text
    };

    // AI: auto-detect from workflow [ai] or explicit --ai flag. Suppressed
    // under --json (#539): same stdout-contract reasoning as validate/lint.
    if !json
        && let Some(provider) = crate::commands::ai_template::try_resolve_ai(Some(&workflow), ai)
    {
        // `--ai-max-retries` bounds the attempts, same contract as `run`'s
        // recovery (only a FAILED analysis call is retried).
        let attempts = ai_attempts(ai_max_retries);
        let mut result = Err(anyhow::anyhow!("AI analysis did not run"));
        for attempt in 1..=attempts {
            result = crate::commands::ai_check::analyze_workflow(
                &workflow,
                &provider,
                "dry-run",
                &scientific_context,
            )
            .await;
            if result.is_ok() || attempt == attempts {
                break;
            }
            if let Err(e) = &result {
                eprintln!("  AI analysis attempt {attempt}/{attempts} failed: {e} — retrying");
            }
        }
        result?;
        println!();
    }

    if !metadata_report.findings.is_empty() {
        eprintln!("\n{}", "Metadata contract:".bold().yellow());
        crate::commands::quality::print_metadata_findings(&metadata_report.findings);
    }

    if !scientific.is_empty() {
        eprintln!("\n{}", "Scientific preflight:".bold().yellow());
        for w in &scientific {
            eprintln!("  ⚠ [{}] {}: {}", w.code, w.rule, w.message);
            eprintln!("    {} {}", "→".bold(), w.suggestion);
            if let Some(ref coercion) = w.coercion_rule {
                eprintln!("    {} coercion: {}", "·".bold(), coercion);
            }
        }
    }

    // Audit C4: `--samples ready` with ZERO ready samples is a reportable
    // cohort state, not a wildcard-expansion error. The filter emptied the
    // declared sample domain, so `expand_wildcards` below would reject it
    // ("no sample/pair domain produced any instance") and hide the readiness
    // report behind a failure. Report the full cohort state and exit like a
    // no-op dry-run — the same state `run` reports when it aborts with the
    // waiting list (run.md, "Incremental data arrival").
    if let Some(report) = &ready_report
        && report.ready.is_empty()
        // `filter_samples` keeps the group shells with an empty `samples`
        // list rather than deleting them, so "no selection" means every
        // group is empty (and no pairs survived).
        && config
            .sample_groups
            .iter()
            .all(|group| group.samples.is_empty())
        && config.pairs.is_empty()
    {
        samples::print_readiness_section(report);
        eprintln!(
            "  {} no sample has complete entry inputs — nothing to preview; \
             retry this preview with `--samples ready` once data arrives",
            "Note:".yellow()
        );
        if json {
            let optional_skipped_zero = if optional_skip_gate {
                let mut expanded = config.clone();
                expanded.apply_defaults();
                let scan = if expanded.expand_wildcards().is_ok() {
                    expanded
                } else {
                    let mut defaults_only = config.clone();
                    defaults_only.apply_defaults();
                    defaults_only
                };
                oxo_flow_core::readiness::optional_skip_statuses_with_planned_producers_using_workdir(
                    &scan,
                    base_dir,
                    Some(executor_workdir.as_path()),
                )
            } else {
                Vec::new()
            };
            let mut output = serde_json::json!({
                "command": "dry-run",
                "schema_version": 1,
                "workflow": workflow.display().to_string(),
                "total_rules": 0,
                "execution_order": [],
                "rules": [],
                "plan": [],
                "summary": {
                    "total_threads": 0,
                    "max_threads_per_rule": 0,
                    "memory_rules": 0,
                    "would_execute": 0,
                    "will_skip": 0,
                    "total_rules": 0,
                },
                "sample_groups": [],
                "pairs": [],
                "suggested_jobs": 0,
                "samples": readiness_json(report),
                "missing_inputs": readiness_missing_inputs(Some(report)),
                // Zero-ready short-circuit: no executable plan exists yet,
                // so no run command is suggested and runnable is false.
                "runnable": false,
                "blocked": [],
                "optional_skipped": optional_skipped_json(&optional_skipped_zero),
                // Additive marker: the empty plan is the documented
                // zero-ready cohort state, not a missing plan.
                "nothing_runnable": true,
                "metadata": crate::commands::quality::metadata_findings_json(&metadata_report.findings),
                "metadata_digest": &config.metadata_digest,
            });
            if let Some(verification) = output_verification_json(verify_outputs, rerun, None) {
                output["output_verification"] = verification;
            }
            println!("{}", serde_json::to_string_pretty(&output)?);
            *json_written = true;
        }
        // A metadata-contract error is a workflow defect independent of the
        // cohort state: report it after the (human/JSON) document, exactly
        // like the normal path's post-document bail.
        if metadata_report.has_errors() {
            let hint = if config.workflow.metadata_schema.is_some() {
                "fix the metadata table or relax [workflow.metadata_schema]"
            } else {
                "fix the metadata table"
            };
            anyhow::bail!(
                "metadata contract failed: {} — {hint}",
                oxo_flow_core::plural(metadata_report.error_count, "error", "errors")
            );
        }
        return Ok(());
    }

    config.apply_defaults();

    // Issue #1656 review: module availability probes spawn host processes.
    // Prewarm each distinct effective environment's availability on the
    // blocking pool so the synchronous preview selections below hit the
    // resolver cache; cached probe errors keep the preview non-fail-closed
    // (it still renders and reports "unavailable on this host"). Availability
    // only — dry-run does not load modules. Runs after `apply_defaults` so
    // rules inheriting `[defaults] environment` are covered.
    let mut seen_probe_envs = std::collections::HashSet::new();
    for rule in &config.rules {
        if rule.environment.is_empty() {
            continue;
        }
        // HashMap iteration order is process-random; sort envvars so the
        // dedup key is deterministic (and mirrors preflight's spec key).
        let mut env_pairs: Vec<(&String, &String)> = rule.envvars.iter().collect();
        env_pairs.sort();
        let key = format!("{:?}|{:?}", rule.environment, env_pairs);
        if seen_probe_envs.insert(key) {
            let _ = env_resolver
                .prepare_module_availability_async(&rule.environment, &rule.envvars)
                .await;
        }
    }
    // Local-execution advice only: a profile that routes to a scheduler runs
    // on cluster nodes, so the submit host's capacity is irrelevant — the
    // same rule the `run` local path applies (journey-power P7). Emitted
    // before wildcard expansion so warnings stay per template rule.
    if !cluster_routed {
        config.warn_host_resource_fit();
    }
    config
        .expand_wildcards()
        .context("failed to expand wildcard rules")?;

    // Issue #1621 preflight: declared outputs that already exist under the
    // preview base as absolute/`..` symlinks pass local/Slurm verification
    // but fail transferred-archive extraction and Web delivery. Fresh
    // run-time symlinks cannot be known before the rule executes, so this
    // inspects existing outputs only; `run` repeats the check at rule
    // completion when it can decide it.
    let output_symlink_warnings =
        oxo_flow_core::symlink_policy::output_symlink_diagnostics(&config, Some(base_dir));
    if !json && !output_symlink_warnings.is_empty() {
        eprintln!("\n{}", "Output symlink warnings:".bold().yellow());
        for d in &output_symlink_warnings {
            eprintln!("  ⚠ {}", d);
        }
    }

    // ── Undefined `{config.*}` gate (issue #142 H1) — the same gate run
    // applies: preview must refuse a typo'd key exactly like execution.
    // Same gate and resolution as `run` (issue #142 H1, #112).
    let (mut dag, target) = build_dag_and_targets(&config, target, &module)?;
    // Default targets (issue #469): same seeding as `run`.
    let target = resolve_default_targets(&config, &target);
    // Targeted dry-runs close over the INSTANTIATED DAG (issue #247) —
    // the same when-gate filter `run` applies, so the preview cannot list
    // instances that would never execute.
    let dry_wildcard_values: HashMap<String, String> = config_placeholder_values(&config.config);
    let when_false_rules = crate::commands::run_preview::when_false_rules(
        &config,
        &dry_wildcard_values,
        Some(executor_workdir.as_path()),
    );

    // Compute the execution set (respects --target), then display it in
    // parallel-group order — the same grouping `run` uses for scheduling.
    // Independent rules at the same level appear adjacent, so the listing
    // reflects actual concurrency instead of an arbitrary topological order.
    let mut order = if target.is_empty() {
        parallel_display_order(&dag, &target, &when_false_rules, base_dir, None, true)?
    } else {
        execution_order_skipping_with_notes(&dag, &target, &when_false_rules, base_dir, None, true)?
    };

    // ── [resource_budget] feasibility (issue #1080 R2) ───────────────────
    // A preview must not recommend executing a plan that `run` rejects
    // before spawning anything: apply the same fast-fail gate here.
    let scheduled: Vec<&oxo_flow_core::rule::Rule> = order
        .iter()
        .filter_map(|name| config.get_rule(name))
        .collect();
    super::preflight::validate_resource_budget(
        &scheduled,
        budget_caps.max_threads,
        budget_caps.max_memory_mb,
    )?;

    // Disk feasibility pre-flight (issue #1463 F2): the preview must not
    // stay silent when `[engine] min_free_disk` makes the plan unstartable.
    // This is the SAME preflight `run` prints, measured at dry-run's base
    // directory (--workdir, or the workflow file's directory) and NAMED in
    // the message — a preview may legitimately target a different volume
    // than a later run, so the measurement point is explicit. It only warns
    // (never changes the exit code): a dry-run on a different host or a
    // later `--workdir` can legitimately face a different volume, and the
    // existing disk-pressure tests deliberately use unreachable thresholds
    // to simulate a full disk. Local-execution advice only — a profile that
    // routes to a scheduler runs on cluster nodes, whose disks the submit
    // host cannot measure (the same guard `warn_host_resource_fit` uses).
    if !cluster_routed {
        super::preflight::warn_disk_preflight(&scheduled, base_dir, config.engine.as_ref());
    }

    // All config values (including CLI --arg overrides) become {config.key} in templates.
    let wildcard_values = config_placeholder_values(&config.config);

    // ── Checkpoint-aware rerun preview (issue #66) ────────────────────────
    // Read-only: the preview classifies every rule in the execution set
    // exactly as `run` would — invalidation sources, downstream cascade,
    // and the protected remainder — without touching the checkpoint on disk.
    // Keep the invocation-relative contract for the displayed checkpoint
    // path spelling (issue #1671 review), while existence/load/metadata use
    // the normalized effective base (`checkpoint_path`, matching `run`'s
    // workdir; issue #1679).
    let checkpoint_display_path =
        CheckpointState::default_path(workdir.as_deref().unwrap_or(&workflow_dir));
    let checkpoint_path = CheckpointState::default_path(base_dir);
    // The preview is ALWAYS computed — with an empty state when no
    // checkpoint exists. `when` conditions can skip rules even on a fresh
    // run, so "every rule will execute" would be wrong without it.
    // The shared load phase (findings.rs) in its read-only form: a missing
    // file warns and plans fresh; a CORRUPT file is named as corrupt (the
    // old catch-all "no checkpoint" message mislabeled it) and the plan
    // degrades to empty — dry-run stays usable as the recovery tool while
    // run refuses to start. Nothing is persisted.
    let (mut checkpoint_state, _stale_running) = load_checkpoint_for_command_with_display(
        &checkpoint_path,
        &checkpoint_display_path,
        &workflow,
        CheckpointLoadMode::ReadOnlyPreview,
        None,
    )?;

    // ── Orphaned sample_pattern completions (issue #1486 A2) ────────────
    // A sample file deleted since the last run drops its instance from the
    // plan, but the checkpoint keeps claiming it completed and its output
    // stays on disk. Report (never delete) every such completion. The
    // membership test uses the FULL DAG — instances merely outside a
    // `--target` subset are preserved work, not orphans.
    let orphaned_completions = match full_plan_membership(&dag) {
        Some(in_current_plan) => find_orphaned_completions(
            &checkpoint_state,
            sample_discovery.as_ref(),
            in_current_plan,
        ),
        None => Vec::new(),
    };
    narrate_orphaned_completions(&orphaned_completions, None);
    let sensitive_keys = sensitive_keys_of(&config);
    // The verbose plan print must not leak sensitive values (issue #99 B1).
    let sensitive_values = sensitive_values_of(&config);
    let interpreter_map = config.workflow.interpreter_map.clone();
    // The cutoff is a local-executor decision, like the optional-input gate.
    let content_cutoff = optional_skip_gate && content_cutoff_enabled(&config);
    let preview_options = crate::commands::run_preview::PreviewOptions {
        optional_skip_gate,
        strict_verification: None,
        when_workdir: Some(executor_workdir.as_path()),
        content_cutoff,
    };
    let mut preview = crate::commands::run_preview::preview_run_plan_with(
        &checkpoint_state,
        &config,
        &dag,
        &order,
        base_dir,
        &wildcard_values,
        &sensitive_keys,
        &interpreter_map,
        &checkpoint_path,
        rerun,
        resume_failed,
        preview_options,
    );
    // Issue #1646 review MUST-FIX 4: strict verification judges the same
    // post-invalidation checkpoint `run` does (interrupted/config/input
    // phases already applied), captured from the pre-replay preview state.
    let pre_strict_checkpoint = preview.post_invalidation_checkpoint.clone();

    // ── Checkpoint re-entry replay (issue #78 P3) ────────────────────────
    // The round-0 preview determines which checkpoint rules are up-to-date
    // (Skipped); their recorded re-entries replay and the preview recomputes
    // on the re-expanded plan — the same static plan a run would execute.
    let mut plan_replayed = false;
    if !checkpoint_state.reentries.is_empty() {
        use crate::commands::run_preview::RuleStatus;
        let valid: std::collections::HashSet<String> = preview
            .plan
            .iter()
            .filter(|p| p.status == RuleStatus::Skipped)
            .map(|p| p.name.clone())
            .collect();
        let replayed = replay_checkpoint_reentries(
            &mut ReplayPlan {
                config: &mut config,
                dag: &mut dag,
                order: &mut order,
                target: &target,
                when_false_rules: &when_false_rules,
                workdir: base_dir,
                run_log: None,
            },
            &checkpoint_state.reentries,
            &valid,
            ReplayPlanOrdering::ParallelDisplay,
            "dry-run",
            true,
        )?;
        plan_replayed |= replayed > 0;
    }

    // ── Persisted output_pattern domain replay (issue #1659 review) ──────
    // `run` / `run --profile` apply config/input invalidation before
    // replaying `checkpoint.output_pattern_domains` (run/mod.rs
    // detect_config_changes/prepare_plan_inputs → preflight replay), so an
    // invalidated producer is no longer "all instances complete" and its
    // stale domain must NOT replay. Feed the post-invalidation snapshot
    // (`pre_strict_checkpoint`, captured from the initial preview after the
    // same invalidation phases) to both the replay and the post-replay
    // preview recomputation — otherwise a stale domain credits consumers the
    // producer is about to regenerate. When the replay succeeds it lists the
    // same consumer instances `run --profile` will see and the cluster gates
    // judge their non-skip status identically.
    if !pre_strict_checkpoint.output_pattern_domains.is_empty() && !rerun {
        let replayed = replay_output_pattern_domains(
            &mut ReplayPlan {
                config: &mut config,
                dag: &mut dag,
                order: &mut order,
                target: &target,
                when_false_rules: &when_false_rules,
                workdir: base_dir,
                run_log: None,
            },
            &pre_strict_checkpoint,
            rerun,
            ReplayPlanOrdering::ParallelDisplay,
            &HashSet::new(),
        )?;
        plan_replayed |= replayed > 0;
    }

    if plan_replayed {
        preview = crate::commands::run_preview::preview_run_plan_with(
            &pre_strict_checkpoint,
            &config,
            &dag,
            &order,
            base_dir,
            &wildcard_values,
            &sensitive_keys,
            &interpreter_map,
            &checkpoint_path,
            rerun,
            resume_failed,
            preview_options,
        );
    }

    // ── Strict output verification preview (issue #1426/#1646) ──────────
    // Read-only twin of `run --verify-outputs` / `resume`'s default manifest
    // verification: hash completed rules' recorded outputs with the SAME
    // shared verifier, on the post-invalidation checkpoint clone `run`
    // judges, and report the completed rules in this execution set that would
    // re-run. Nothing is written; `--rerun` bypasses the check exactly as on
    // `run`.
    let mut strict_verification: Option<crate::commands::run_preview::StrictVerificationPreview> =
        None;
    if verify_outputs && !rerun {
        let tombstone_keep =
            crate::commands::run_preview::tombstone_keep_set(&pre_strict_checkpoint, &dag);
        let failures = super::preflight::verify_completed_output_manifests(
            &pre_strict_checkpoint,
            &config,
            &order,
            base_dir,
            &wildcard_values,
            &tombstone_keep,
        )
        .await;
        if !failures.is_empty() {
            let seeds: std::collections::HashSet<String> =
                failures.iter().map(|f| f.rule.clone()).collect();
            let completed_before = pre_strict_checkpoint.completed_rules.clone();
            let order_set: std::collections::HashSet<String> = order.iter().cloned().collect();
            let post_replay_when_false = crate::commands::run_preview::when_false_rules(
                &config,
                &wildcard_values,
                Some(executor_workdir.as_path()),
            );
            let mut invalidation_state = pre_strict_checkpoint.clone();
            let all_invalidated = crate::commands::run_preview::invalidate_with_downstream(
                &mut invalidation_state,
                &dag,
                &seeds,
            );
            // Plan-accurate closure: only rules that were still completed
            // after run's pre-strict invalidation phases, are in this
            // execution set, and are not when-gated off would re-execute
            // (never-completed consumers and out-of-target rules are not
            // "invalidated reruns"; review MUST/SHOULD 6).
            let invalidated: Vec<String> = all_invalidated
                .into_iter()
                .filter(|name| {
                    completed_before.contains(name)
                        && order_set.contains(name)
                        && !post_replay_when_false.contains(name)
                })
                .collect();
            let preview_failures = failures
                .iter()
                .map(
                    |failure| crate::commands::run_preview::StrictVerificationFailure {
                        rule: failure.rule.clone(),
                        path: failure.failure.path().map(str::to_string),
                        reason: failure.failure.describe(),
                    },
                )
                .collect();
            strict_verification = Some(crate::commands::run_preview::StrictVerificationPreview {
                failures: preview_failures,
                invalidated,
            });
            preview = crate::commands::run_preview::preview_run_plan_with(
                &checkpoint_state,
                &config,
                &dag,
                &order,
                base_dir,
                &wildcard_values,
                &sensitive_keys,
                &interpreter_map,
                &checkpoint_path,
                rerun,
                resume_failed,
                crate::commands::run_preview::PreviewOptions {
                    optional_skip_gate,
                    strict_verification: strict_verification.as_ref(),
                    when_workdir: Some(executor_workdir.as_path()),
                    content_cutoff,
                },
            );
        }
    }

    // ── Cluster-only plan gates (issue #1659) ─────────────────────────────
    // A cluster-routed `--profile` plan must refuse the same local-only
    // directives `run --profile` and `cluster submit` reject, with the SAME
    // actionable message: judge every rule that would execute from this
    // preview (expanded/defaulted and re-entry-replayed instances included,
    // skips excluded — mirroring the cluster submission set) through the
    // shared predicates. Deferred `output_pattern` consumers are not in the
    // preview plan until runtime discovery; inspect their templates
    // conservatively when their producer is planned (issue #1659 review).
    // Local plans keep honoring scratch/localrule/checkpoint.
    let planned_names: Vec<&str> = if cluster_routed {
        preview
            .plan
            .iter()
            .filter(|entry| !entry.status.is_skip())
            .map(|entry| entry.name.as_str())
            .collect()
    } else {
        Vec::new()
    };
    let cluster_plan_blockers = if cluster_routed {
        let mut planned: Vec<(&str, &oxo_flow_core::rule::Rule)> = planned_names
            .iter()
            .filter_map(|name| config.get_rule(name).map(|rule| (*name, rule)))
            .collect();
        planned.extend(
            crate::commands::cluster_plan_gates::deferred_output_pattern_consumer_candidates(
                &config,
                &planned_names,
            ),
        );
        crate::commands::cluster_plan_gates::findings(planned)
    } else {
        Vec::new()
    };

    // ── Cluster placement policy (issue #1663) ────────────────────────────
    // Plan-time validation joins the cluster plan gates: invalid placement
    // values or a non-HPC backend render the plan non-runnable with code
    // `CLUSTER_PLACEMENT`. A valid policy prints its effective settings and
    // eligible pool; only the explicit `--resolve-placement` flag probes the
    // scheduler (read-only, bounded by probe_timeout) and resolves an
    // approximate static-chunk preview — default dry-run performs no probe
    // and mutates no scheduler state.
    let placement_blockers = if cluster_routed {
        crate::commands::cluster_plan_gates::placement_findings(config.cluster.as_ref())
    } else {
        Vec::new()
    };
    let validated_placement = if cluster_routed && placement_blockers.is_empty() {
        config.cluster.as_ref().and_then(|cluster| {
            let raw = cluster.placement.as_ref()?;
            let backend = cluster
                .backend
                .as_deref()?
                .parse::<oxo_flow_core::cluster::ClusterBackend>()
                .ok()?;
            oxo_flow_core::placement::validate_placement(raw, backend).ok()
        })
    } else {
        None
    };
    let mut resolved_placement: Option<Vec<(String, oxo_flow_core::placement::PlacementDecision)>> =
        None;
    if resolve_placement
        && placement_blockers.is_empty()
        && validated_placement.is_some()
        && let Some(cluster) = config.cluster.as_ref()
        && let Some(backend) = cluster
            .backend
            .as_deref()
            .and_then(|name| name.parse::<oxo_flow_core::cluster::ClusterBackend>().ok())
    {
        let job_config = oxo_flow_core::cluster::ClusterJobConfig {
            backend,
            queue: cluster.partition.clone(),
            account: cluster.account.clone(),
            walltime: cluster.walltime.clone(),
            extra_args: cluster.extra_args.clone(),
            name_scope: None,
            volume: cluster.volume.clone(),
        };
        let executor = oxo_flow_core::backend::cluster::ClusterExecutor::new(backend, job_config)
            .with_placement(cluster.placement.clone())?;
        let rules_for_resolve: Vec<oxo_flow_core::backend::cluster::PlacementResolutionInput> =
            planned_names
                .iter()
                .filter_map(|name| {
                    let rule = config.get_rule(name)?.clone();
                    let template = config.template_of(name).unwrap_or(name).to_string();
                    let dependencies = dag.dependencies(name).unwrap_or_default();
                    Some(oxo_flow_core::backend::cluster::PlacementResolutionInput {
                        name: (*name).to_string(),
                        rule,
                        template,
                        dependencies,
                        workdir: executor_workdir.clone(),
                    })
                })
                .collect();
        let driver_defaults = oxo_flow_core::backend::driver::DriverConfig::default();
        let max_array_size = cluster
            .max_array_size
            .unwrap_or(driver_defaults.max_array_size);
        let mut max_submitted = cluster
            .max_submitted
            .unwrap_or(driver_defaults.max_submitted);
        // Mirror run_cluster's `[resource_budget] max_jobs` clamp so the
        // previewed array chunk size matches the run's in-flight cap.
        if let Some(max_jobs) = config
            .resource_budget
            .as_ref()
            .and_then(|budget| budget.max_jobs)
            && max_submitted > max_jobs
        {
            max_submitted = max_jobs;
        }
        resolved_placement = Some(
            executor
                .resolve_placements(&rules_for_resolve, max_array_size, max_submitted)
                .await?,
        );
    }

    // ── Protected-tree drift (issue #935 P1) — read-only ──────────────────
    // Same detection `run` applies, on the in-memory checkpoint copy: the
    // preview never persists baselines (dry-run stays read-only), so first
    // observation is reported as "will be baselined" instead of "recorded".
    // Unlike `run`, dry-run reports but does not fail (only `run` gates).
    let (dry_protected_drift_lines, dry_protected_baselined, dry_protected_warnings) =
        crate::commands::run_preview::detect_protected_tree_drift(
            &mut checkpoint_state,
            &config,
            base_dir,
        );

    // Static environment-spec preflight (issues #848, #1649): mirror run's
    // pending_envs — every non-skip rule's env spec, resolved against the
    // workflow dir. The resolver's selection logic restricts the check to the
    // candidate(s) in contention on this host (the first host-usable one, or
    // every eligible candidate when none is usable), so an unused fallback's
    // missing manifest cannot fail the plan while the selected candidate's
    // missing/invalid spec still surfaces up front. `test --deep` skips this
    // preliminary gate so D002 keeps reporting environment definitions as
    // warnings.
    let env_manifest_issues: Vec<(String, oxo_flow_core::environment::StaticSpecIssue)> =
        if skip_env_spec_existence {
            Vec::new()
        } else {
            let mut issues = Vec::new();
            for entry in preview.plan.iter().filter(|entry| !entry.status.is_skip()) {
                let Some(rule) = config.get_rule(&entry.name) else {
                    continue;
                };
                if let Some(issue) = super::preflight::env_spec_issue_for_rule(
                    &config,
                    rule,
                    &workflow_dir,
                    &env_resolver,
                ) {
                    issues.push((entry.name.clone(), issue));
                }
            }
            issues
        };
    // Issue #1679: all preview computations above used the normalized
    // effective checkpoint path; display fields keep the invocation spelling.
    preview.checkpoint_path = checkpoint_display_path;
    {
        let p = &preview;
        if let Some(t) = p.checkpoint_modified {
            let modified = chrono::DateTime::<chrono::Local>::from(t)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            eprintln!(
                "{} {} (modified {})",
                "Checkpoint:".bold().cyan(),
                p.checkpoint_path.display(),
                modified.dimmed()
            );
        }
        // Issue #432(b): the headline must answer "what happens next", not
        // "how big is the DAG". `order.len()` is DAG size — shown, but
        // labelled as such and secondary to the run/skip/completed split.
        let will_run = p.plan.len() - p.will_skip;
        eprintln!(
            "{} would run: {} | skip: {} | completed: {} (DAG size: {})",
            "Plan:".bold().yellow(),
            will_run.to_string().green(),
            p.will_skip.to_string().dimmed(),
            p.completed_total.to_string().cyan(),
            order.len()
        );
        for chain in &p.cascade_chains {
            eprintln!("  {} {}", "rerun cascade:".yellow(), chain.join(" → "));
        }
    }
    if let Some(strict) = &strict_verification {
        for failure in &strict.failures {
            match &failure.path {
                Some(path) => eprintln!(
                    "  {} strict output verification failed for rule '{}': {} ({})",
                    "✗".red().bold(),
                    failure.rule,
                    failure.reason,
                    path
                ),
                None => eprintln!(
                    "  {} strict output verification failed for rule '{}': {}",
                    "✗".red().bold(),
                    failure.rule,
                    failure.reason
                ),
            }
        }
        eprintln!(
            "  {} strict output verification would invalidate {} (including completed downstream): {} — they would re-execute",
            "↻".yellow(),
            oxo_flow_core::plural(strict.invalidated.len(), "rule", "rules"),
            strict.invalidated.join(", ")
        );
    }

    // ── Reference auto-builds (mirrors run's --skip-ref-build semantics) ──
    // run builds references whose output is missing OR stale (source newer,
    // definition/source/config fingerprint changed) before scheduling; the
    // preview calls the SAME freshness helper (`refs.rs`) instead of
    // re-deriving an existence-only check (issue #1580 review). Paths are
    // normalized exactly as `resolve_run_setup` does for the run so the
    // freshness probes read the same files (issue #427 anchors sources to
    // the workflow dir; outputs to the run workdir).
    let reference_builds: Vec<String> = if skip_ref_build {
        Vec::new()
    } else {
        let reference_workflow_dir =
            normalize_dots(absolutize(oxo_flow_core::parent_dir(&workflow))?);
        // Issue #1679: use the same effective workdir `run` resolves its
        // outputs and reference builds against (lexical-clean absolute).
        let reference_workdir_effective =
            super::effective_workdir(workdir.as_deref(), &reference_workflow_dir)?;
        let reference_checkpoint_path = CheckpointState::default_path(&reference_workdir_effective);
        references_needing_build(
            &config,
            &reference_workdir_effective,
            &reference_workflow_dir,
            &wildcard_values,
            &reference_checkpoint_path,
        )
    };
    if !reference_builds.is_empty() {
        eprintln!(
            "{} {} would run: {}",
            "References:".bold().cyan(),
            oxo_flow_core::plural(
                reference_builds.len(),
                "reference build",
                "reference builds"
            ),
            reference_builds.join(", ")
        );
        eprintln!(
            "  {} pass --skip-ref-build to assume they are pre-built.",
            "ℹ".dimmed()
        );
    }

    // Sample readiness (issue #63). With `--samples ready` the report covers
    // the full cohort (computed pre-filter); otherwise it is computed on the
    // (possibly filtered) expanded config.
    let readiness_report = match ready_report {
        Some(report) => Some(report),
        None => Some(samples::compute_run_readiness(
            &config,
            base_dir,
            linked_source_dir,
        )),
    };
    if let Some(report) = &readiness_report {
        samples::print_readiness_section(report);
    }

    // Issue #1644: per-rule concrete input status uses the same source view
    // as readiness — workdir plus workflow-repo files the #837 linking pass
    // will actually materialize (shared skip classes, not a path-only check).
    let source_view_reference_outputs =
        crate::commands::workdir_sources::reference_outputs(&config, &wildcard_values);
    let source_view = crate::commands::workdir_sources::SourceView::new(
        &config,
        base_dir,
        linked_source_dir,
        &wildcard_values,
        &source_view_reference_outputs,
    );

    // Optional rules whose absent inputs make the executor skip them —
    // shared producer-aware classification with `validate --json` (issues
    // #1646/#1667), computed by the preview in plan order so a planned
    // producer's outputs satisfy a later optional input. Gated off for
    // cluster-routed profiles which do not evaluate that local gate.
    let optional_skipped = if optional_skip_gate {
        preview.optional_skips.clone()
    } else {
        Vec::new()
    };
    // Required non-optional rules that `run` would block (and fail) because a
    // genuinely skipped optional upstream produces no outputs (issue #1624):
    // dry-run must not call such a plan runnable (issue #1667).
    let optional_dependency_blockers = if optional_skip_gate {
        crate::commands::run_preview::optional_dependency_blocks(&config, &dag, &order, &preview)
    } else {
        Vec::new()
    };
    // Missing required source inputs (issue #1646): the same gate `run`
    // applies before scheduling, judged against the shared read-only source
    // view (repository symlinks `run` would materialize).
    let missing_sources = missing_source_records_with_view(
        &config,
        &dag,
        &order,
        base_dir,
        &workflow_dir,
        &wildcard_values,
        Some(&source_view),
    );
    // E011 shell-safety / command-preparation blockers collected while
    // printing the rule listing and rendered into the JSON `blocked` array.
    let mut shell_safety_findings: Vec<ShellSafetyFinding> = Vec::new();

    for (i, rule_name) in order.iter().enumerate() {
        let rule = config
            .get_rule(rule_name)
            .ok_or_else(|| anyhow::anyhow!("rule '{}' not found", rule_name))?;
        // Merge this instance's own fan-out bindings exactly as the
        // executor's spawn path does (`execute_rule_with_bindings`), so
        // the preview renders the command that will actually run — a
        // transform map/combine shell keeps its authored metadata tokens
        // ({log}, …) and resolves them from the carried combo
        // (issue #1470). The same helper backs the `--json` plan entries
        // and `debug`, so no preview surface can drift (issue #1472).
        let rule_scope = rule_placeholder_values(&config, rule_name, &wildcard_values);
        let status_text = preview
            .plan
            .iter()
            .find(|r| r.name == *rule_name)
            .map(|r| {
                let (word, _, reason, _) = r.status.render_parts();
                let text = format!("[{word}: {reason}]");
                // Skips stay quiet; changed inputs / missing outputs and the
                // cascades they trigger are the attention-worthy cases
                // (loud yellow); everything else runs bold.
                if word == "skip" {
                    format!("{}", text.dimmed())
                } else if word == "rerun" || r.status.is_warning() {
                    format!("{}", text.bold().yellow())
                } else {
                    format!("{}", text.bold())
                }
            })
            .unwrap_or_default();
        eprintln!("  {}. {}  {}", i + 1, rule_name.bold().cyan(), status_text);
        if let Some(detail) = preview
            .plan
            .iter()
            .find(|r| r.name == *rule_name)
            .and_then(|r| r.detail.as_deref())
        {
            eprintln!("     {}", format!("changed: {detail}").dimmed());
        }
        let cutoff_upstreams = preview
            .plan
            .iter()
            .find(|r| r.name == *rule_name)
            .map_or(&[][..], |r| r.cutoff_upstreams.as_slice());
        if !cutoff_upstreams.is_empty() {
            eprintln!(
                "     {}",
                format!(
                    "may be skipped if the output of {} stays the same",
                    cutoff_upstreams.join(", ")
                )
                .dimmed()
            );
        }

        let threads = rule.effective_threads();
        eprintln!("     threads={}", threads);

        if !rule.environment.is_empty() {
            // Issue #1605: show the backend the resolver would select, and
            // flag when no candidate is usable on this host (the preview
            // still renders; `run` is the fail-closed gate).
            let selected =
                env_resolver.selected_backend_or_offline_with_env(&rule.environment, &rule.envvars);
            let candidates = rule
                .environment
                .candidate_backends(operator_prefer.as_deref());
            let unavailable = env_resolver
                .select_backend_with_env(&rule.environment, &rule.envvars)
                .is_err();
            if candidates.len() > 1 {
                if unavailable {
                    eprintln!(
                        "     env={} (candidates: {}; unavailable on this host)",
                        selected,
                        candidates.join(", ")
                    );
                } else {
                    eprintln!(
                        "     env={} (candidates: {})",
                        selected,
                        candidates.join(", ")
                    );
                }
            } else if unavailable {
                eprintln!("     env={} (unavailable on this host)", selected);
            } else {
                eprintln!("     env={}", selected);
            }
        }

        if let Some(ref mem) = rule.effective_memory() {
            eprintln!("     memory={}", mem);
        }

        if rule.checkpoint {
            eprintln!("     checkpoint=true");
        }

        if !rule.output.is_empty() {
            let expanded_outputs: Vec<String> = rule
                .output
                .iter()
                .map(|o| oxo_flow_core::executor::checkpoint::expand_config_in_path(o, &rule_scope))
                .collect();
            eprintln!("     outputs: {:?}", expanded_outputs);
        }

        let would_execute = preview
            .plan
            .iter()
            .find(|r| r.name == *rule_name)
            .map(|r| !r.status.is_skip())
            .unwrap_or(true);
        // Validate the SAME effective command `run` executes (issue #1646
        // review MUST-FIX 3): script/interpreter build, scratch/workflow-root
        // anchoring, shell prelude, and sensitive-value routing via the
        // shared executor helper, judged against the normalized executor
        // workdir. The display line keeps the authored command masked.
        let validation_finding = if would_execute {
            match oxo_flow_core::executor::process::prepare_rule_command(
                rule,
                &rule_scope,
                &interpreter_map,
                &executor_workdir,
                command_workflow_root,
                config.defaults.shell_prelude.as_deref(),
                &sensitive_values,
                preview_limits,
            ) {
                Ok(Some(prepared)) => {
                    // Share run's pre-spawn wildcard checks: value charset +
                    // substitution floor, then rendered-command instance
                    // binding check (issue #1646 re-review).
                    let wildcard_result = oxo_flow_core::executor::validate_wildcard_injection(
                        &rule_scope,
                        &config.wildcard_constraints,
                    )
                    .and_then(|()| {
                        oxo_flow_core::executor::process::validate_instance_bindings(
                            &prepared.routed,
                            &rule_scope,
                        )
                    });
                    match wildcard_result {
                        Ok(()) => shell_safety_finding(
                            rule_name,
                            "shell",
                            &prepared.routed,
                            &executor_workdir,
                            &sensitive_values,
                        ),
                        Err(error) => Some(wildcard_validation_finding(
                            rule_name,
                            "shell",
                            &error,
                            &sensitive_values,
                        )),
                    }
                }
                Ok(None) => None,
                Err(error) => Some(command_preparation_finding(
                    rule_name,
                    "shell",
                    &error,
                    &sensitive_values,
                )),
            }
        } else {
            None
        };
        if rule.shell.is_some() || rule.script.is_some() {
            // Same shared renderer the executor uses (issue #1891): shell
            // rules stay byte-identical, script rules show the expanded,
            // interpreter-resolved command in the same position/style.
            let preview_command =
                match oxo_flow_core::executor::process::render_rule_preview_command(
                    rule,
                    &rule_scope,
                    &interpreter_map,
                    preview_limits,
                ) {
                    Ok(Some(command)) => Some(command),
                    Ok(None) => None,
                    Err(error) => Some(format!(
                        "(could not render: {})",
                        oxo_flow_core::executor::process::mask_sensitive(
                            &error.to_string(),
                            &sensitive_values
                        )
                    )),
                };
            if let Some(rendered) = preview_command {
                let expanded =
                    oxo_flow_core::executor::process::mask_sensitive(&rendered, &sensitive_values);
                if let Some(finding) = &validation_finding {
                    eprintln!(
                        "     command: {}  {}",
                        expanded,
                        format!("(blocked: {} — {})", finding.code, finding.description)
                            .red()
                            .bold()
                    );
                } else {
                    eprintln!("     command: {}", expanded);
                }
            }
        }
        if let Some(finding) = validation_finding {
            shell_safety_findings.push(finding);
        }
        if would_execute && let Some(pre_cmd) = rule.pre_exec.as_deref() {
            // Local run validates pre_exec after render but BEFORE prelude
            // and sensitive routing; cluster jobs embed pre_exec in the job
            // script AFTER prelude + routing (backend planner / submit), so a
            // cluster-routed profile validates the effective embedded form
            // (issue #1646 re-review NIT).
            let rendered_pre = oxo_flow_core::executor::process::render_pre_exec_command(
                rule,
                pre_cmd,
                &rule_scope,
                &executor_workdir,
                preview_limits,
            );
            let pre_validation_text = if cluster_routed {
                let with_prelude = oxo_flow_core::config::prepend_shell_prelude(
                    &rendered_pre,
                    config.defaults.shell_prelude.as_deref(),
                );
                let bindings =
                    oxo_flow_core::executor::process::sensitive_bindings(&sensitive_values);
                oxo_flow_core::executor::process::route_sensitive_values_with_bindings(
                    &with_prelude,
                    &bindings,
                )
                .0
            } else {
                rendered_pre.clone()
            };
            if let Some(finding) = shell_safety_finding(
                rule_name,
                "pre_exec",
                &pre_validation_text,
                &executor_workdir,
                &sensitive_values,
            ) {
                eprintln!(
                    "     pre_exec: {}  {}",
                    oxo_flow_core::executor::process::mask_sensitive(
                        &rendered_pre,
                        &sensitive_values
                    ),
                    format!("(blocked: {} — {})", finding.code, finding.description)
                        .red()
                        .bold()
                );
                shell_safety_findings.push(finding);
            }
        }

        // Show input file status for concrete (non-wildcard) external
        // paths, judged against the run's source view (issue #1644):
        // --workdir plus workflow-repo files the source-linking pass will
        // materialize, so this line agrees with the readiness report printed
        // above. DAG-produced intermediates are skipped (readiness and
        // missing_inputs do not gate them).
        let input_kind = oxo_flow_core::dag::InputPathKind::of_with_config(rule, &wildcard_values);
        let is_dir_input = matches!(input_kind, oxo_flow_core::dag::InputPathKind::Dir { .. });
        for inp in &rule.input {
            let s = inp.to_string();
            if !s.contains('{')
                && (is_dir_input || !oxo_flow_core::executor::checkpoint::is_glob_pattern(&s))
                && !s.starts_with('/')
            {
                let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                    &s,
                    &wildcard_values,
                );
                if expanded.is_empty() {
                    continue;
                }
                let concrete = !expanded.contains('{')
                    && (is_dir_input
                        || !oxo_flow_core::executor::checkpoint::is_glob_pattern(&expanded));
                if concrete
                    && dag.input_has_producer(
                        &expanded,
                        input_kind.clone(),
                        Some(rule.name.as_str()),
                    )
                {
                    continue;
                }
                let exists = if concrete {
                    source_view.input_available(rule, &expanded)
                } else {
                    base_dir.join(&s).exists()
                };
                let icon = if exists { "✓" } else { "✗" };
                eprintln!("     input {}: {}", icon, s);
            }
        }
    }

    // Fail-fast environment-spec block (issue #848, #1649): printed after the
    // rule listing so the plan context stays visible, before the JSON document.
    if !env_manifest_issues.is_empty() {
        if super::preflight::env_spec_issues_are_pixi_only(&env_manifest_issues) {
            eprintln!(
                "\n  {} {} declared by pending rules do not exist:",
                "✗".red().bold(),
                oxo_flow_core::plural(env_manifest_issues.len(), "pixi manifest", "pixi manifests")
            );
            for (rule, issue) in &env_manifest_issues {
                eprintln!(
                    "    - {rule}: {} (resolved relative to the workflow directory)",
                    issue.spec
                );
            }
            eprintln!(
                "  {} create the manifest at the resolved path or correct the rule's `pixi` path",
                "hint:".yellow().bold()
            );
        } else {
            eprintln!(
                "\n  {} {} declared by pending rules are missing or invalid:",
                "✗".red().bold(),
                oxo_flow_core::plural(
                    env_manifest_issues.len(),
                    "environment spec",
                    "environment specs"
                )
            );
            for (rule, issue) in &env_manifest_issues {
                eprintln!("    - {rule} ({}): {}", issue.backend, issue.message);
            }
            eprintln!(
                "  {} create or fix the declared environment spec at the resolved path",
                "hint:".yellow().bold()
            );
        }
    }

    // Protected-tree drift section (issue #935 P1): printed after the rule
    // listing, before the JSON document — same placement as the pixi block.
    if !dry_protected_warnings.is_empty() {
        for line in &dry_protected_warnings {
            eprintln!("  {} {}", "⚠".yellow(), line);
        }
    }
    if dry_protected_baselined > 0 {
        eprintln!(
            "  {} {} — future changes will be flagged by plan/dry-run/run",
            "Note:".bold().cyan(),
            oxo_flow_core::plural(
                dry_protected_baselined,
                "new protected tree observed (no baseline persisted by dry-run)",
                "new protected trees observed (no baseline persisted by dry-run)"
            )
        );
    }
    if !dry_protected_drift_lines.is_empty() {
        eprintln!(
            "\n  {} PROTECTED TREE DRIFT detected in {} file(s):",
            "✗".red().bold(),
            dry_protected_drift_lines.len()
        );
        for line in &dry_protected_drift_lines {
            eprintln!("    {} {}", "·".red(), line);
        }
        eprintln!(
            "  {} restore the files or pass --allow-protected-drift to run anyway",
            "hint:".yellow().bold()
        );
    }

    // Plan-time refusal blockers (issue #1646): E011 shell-safety and command
    // preparation findings render here; missing-source findings are printed
    // once by the bail error below (same wording as `run`, no duplicate text).
    // Cluster-only plan gates (issue #1659) join the same non-runnable block
    // with their shared actionable messages.
    if !shell_safety_findings.is_empty()
        || !cluster_plan_blockers.is_empty()
        || !placement_blockers.is_empty()
        || !optional_dependency_blockers.is_empty()
    {
        eprintln!("\n  {} plan is not runnable:", "✗".red().bold());
        for finding in &shell_safety_findings {
            eprintln!(
                "    [{}] rule '{}' ({}): {}",
                finding.code, finding.rule, finding.source, finding.message
            );
            if let Some(ref hint) = finding.suggestion {
                eprintln!("      {} {}", "hint:".yellow().bold(), hint);
            }
        }
        for blocker in &cluster_plan_blockers {
            // Concise summary here; the actionable shared refusal is printed
            // once by the final bail below (issue #1659 review NIT: no
            // duplicated refusal text).
            match blocker.offenders.as_slice() {
                [only] => eprintln!(
                    "    [{}] rule '{only}' declares `{}`",
                    blocker.code(),
                    blocker.directive.directive()
                ),
                many => eprintln!(
                    "    [{}] {} declare `{}`: {}",
                    blocker.code(),
                    oxo_flow_core::plural(many.len(), "rule", "rules"),
                    blocker.directive.directive(),
                    many.join(", ")
                ),
            }
        }
        for blocker in &placement_blockers {
            eprintln!(
                "    [{}] [cluster.placement] validation failed — see the error below",
                blocker.code()
            );
        }
        for blocker in &optional_dependency_blockers {
            eprintln!("    [OPTIONAL_DEPENDENCY] {}", blocker.message());
            eprintln!("      {} {}", "hint:".yellow().bold(), blocker.suggestion());
        }
    }
    let runnable = shell_safety_findings.is_empty()
        && cluster_plan_blockers.is_empty()
        && placement_blockers.is_empty()
        && optional_dependency_blockers.is_empty()
        && missing_sources.is_empty()
        && !metadata_report.has_errors()
        && env_manifest_issues.is_empty();

    // Resource summary — computed over the execution order (the same set
    // the listing prints), not the whole config, so the totals match the
    // rules actually listed (e.g. `--rule` filtered runs).
    let rules_in_order = order.iter().filter_map(|name| config.get_rule(name));
    let total_threads: u32 = rules_in_order.clone().map(|r| r.effective_threads()).sum();
    let max_threads: u32 = rules_in_order
        .clone()
        .map(|r| r.effective_threads())
        .max()
        .unwrap_or(1);
    let memory_values: Vec<&str> = rules_in_order
        .filter_map(|r| r.effective_memory())
        .collect();
    eprintln!();
    eprintln!(
        "{} {} rules, total {} threads declared, max {} threads/rule",
        "Summary:".bold(),
        order.len(),
        total_threads,
        max_threads,
    );
    if !memory_values.is_empty() {
        eprintln!(
            "         {} with memory requirements",
            oxo_flow_core::plural(memory_values.len(), "rule", "rules")
        );
    }
    if config
        .resource_budget
        .as_ref()
        .is_some_and(|budget| budget.max_threads.is_some() || budget.max_memory.is_some())
    {
        eprintln!(
            "         local caps from [resource_budget]: max_threads = {}, max_memory = {}",
            budget_caps
                .max_threads
                .map_or_else(|| "auto".to_string(), |n| n.to_string()),
            budget_caps
                .max_memory_mb
                .map_or_else(|| "auto".to_string(), |mb| format!("{mb} MB")),
        );
    }
    // Issue #1400: a declared cost cap is reported at plan time as declared,
    // with its accrual explicitly UNESTIMABLE — no rule has executed yet, so no
    // number is fabricated. The rate that will be applied is named so the plan
    // and the run-time dispatcher agree on the method.
    if let Some(cost) = config
        .resource_budget
        .as_ref()
        .and_then(|b| b.max_cost.as_ref())
    {
        let mut rates = Vec::new();
        if let Some(r) = cost.cpu_second_rate {
            rates.push(format!("cpu_second_rate = {r}"));
        }
        if let Some(r) = cost.gb_second_rate {
            rates.push(format!("gb_second_rate = {r}"));
        }
        eprintln!(
            "         cost cap from [resource_budget]: max_cost = {} {} ({})",
            cost.amount,
            cost.currency,
            rates.join(", "),
        );
        eprintln!("         cost accrual is unestimable at plan time — no rule has executed yet",);
    }
    if !config.sample_groups.is_empty() {
        eprintln!(
            "         {}, {}",
            oxo_flow_core::plural(config.sample_groups.len(), "sample group", "sample groups"),
            oxo_flow_core::plural(config.pairs.len(), "pair", "pairs")
        );
    }
    // Issue #1663: cluster-routed placement policy and eligible pool. The
    // default dry-run prints the configured policy only — no probe runs.
    if let Some(policy) = &validated_placement {
        eprintln!();
        eprintln!(
            "{} partitions = [{}], strategy = {}, match = [{}], probe = {}, probe_timeout = {}, \
             respect_rule_partition = {}, fallback = {}",
            "Placement:".bold(),
            policy.partitions.join(", "),
            policy.strategy.as_str(),
            policy.match_dims.names().join(", "),
            policy.probe.as_str(),
            policy.probe_timeout_label(),
            policy.respect_rule_partition,
            policy.fallback.as_str(),
        );
        eprintln!("         eligible pool: {}", policy.partitions.join(", "));
        if let Some(resolved) = &resolved_placement {
            eprintln!("         resolved (read-only probe, nothing submitted):");
            for (rule, decision) in resolved {
                let fallback = decision
                    .fallback_reason
                    .as_ref()
                    .map(|reason| format!(" — {reason}"))
                    .unwrap_or_default();
                eprintln!(
                    "           rule '{rule}' -> partition '{}', node '{}' (source: {}{})",
                    decision.partition, decision.node, decision.source, fallback
                );
            }
        }
    }

    // Suggest -j per parallel group (issue #361): each wave is evaluated
    // against its own heaviest rule, so a light wide wave is not starved
    // by an unrelated heavy wave elsewhere in the DAG. The engine's
    // resource pool enforces declared threads, so this is a performance
    // hint, not an oversubscription gate.
    // The same effective ceiling the preview renders (host detection
    // bounded by the workflow budget), so the suggested -j never proposes
    // more threads than a local run is allowed to use (issue #1080).
    let system_threads = preview_limits.threads;
    let groups = dag.parallel_groups().unwrap_or_default();
    let suggested_jobs = suggest_jobs_for_preview(&config, &groups, system_threads).to_string();
    // Only an executable plan gets the suggested run command (issue #1646).
    // Derived from the active invocation (issue #1659): carry the actual
    // profile/workdir/selection flags, and for a cluster-routed profile emit
    // `run --profile <name>` without the local-only `-j` counter.
    if runnable {
        // Overrides must be echoed (they change what the run executes), but
        // sensitive values are omitted so the hint never leaks them (issue
        // #1659 review).
        let filtered_positional_overrides =
            hint_positional_overrides(&config_overrides, &sensitive_keys, &sensitive_values);
        let filtered_arg_overrides =
            hint_arg_overrides(&arg_overrides, &sensitive_keys, &sensitive_values);
        let command = suggested_run_command(&RunCommandContext {
            workflow: &workflow,
            profile: profile.as_deref(),
            workdir: workdir.as_deref(),
            target: &requested_target,
            module: &module,
            samples_filter: &samples_filter,
            skip_ref_build,
            cache_dir: cache_dir.as_deref(),
            rerun,
            resume_failed,
            verify_outputs,
            suggested_jobs: &suggested_jobs,
            positional_overrides: &filtered_positional_overrides,
            arg_overrides: &filtered_arg_overrides,
            cluster_routed,
        });
        eprintln!("\n{}  {}", "To execute:".bold().cyan(), command);
    } else {
        eprintln!(
            "\n{} plan is not runnable — resolve the reported blockers before running",
            "✗".red().bold()
        );
    }

    // JSON output mode
    if json {
        let order_list = order.clone();
        let rule_list: Vec<serde_json::Value> = order
            .iter()
            .filter_map(|name| config.get_rule(name))
            .map(|r| {
                let selected =
                    env_resolver.selected_backend_or_offline_with_env(&r.environment, &r.envvars);
                let candidates = r.environment.candidate_backends(operator_prefer.as_deref());
                let mut entry = serde_json::json!({
                    "name": r.name,
                    "threads": r.effective_threads(),
                    "environment": selected,
                    "memory": r.effective_memory(),
                    "checkpoint": r.checkpoint,
                });
                // Additive (issue #1605): the full priority order, present
                // only when the spec allows more than one candidate; and the
                // preview-host availability marker when nothing is usable.
                if candidates.len() > 1 {
                    entry["environment_candidates"] = serde_json::json!(candidates);
                }
                if !r.environment.is_empty()
                    && env_resolver
                        .select_backend_with_env(&r.environment, &r.envvars)
                        .is_err()
                {
                    entry["environment_unavailable"] = serde_json::json!(true);
                }
                entry
            })
            .collect();

        // Machine-readable sample readiness (issue #63).
        let samples_block = readiness_report.as_ref().map(readiness_json);

        // Static unproducible inputs, flattened from the same readiness pass
        // the human section prints — the machine surface behind `input ✗` /
        // "Sample readiness", so a `--json` consumer sees exactly what
        // `validate --json` reports in its `missing_inputs` field.
        let missing_inputs = readiness_missing_inputs(readiness_report.as_ref());

        // Machine-readable checkpoint preview (issue #66): the predicted
        // execution plan with per-rule status + reason.
        let checkpoint_block = Some(&preview).map(|p| {
            let plan: Vec<serde_json::Value> = p
                .plan
                .iter()
                .map(|r| {
                    let (_, machine_tag, _, cascaded_from) = r.status.render_parts();
                    let mut entry = serde_json::json!({
                        "name": r.name,
                        "status": machine_tag,
                        "cascaded_from": cascaded_from,
                    });
                    // Additive (issue #1719): the changed-field detail for a
                    // config-invalidated rule, present only when known.
                    if let Some(detail) = r.detail.as_deref() {
                        entry["detail"] = serde_json::json!(detail);
                    }
                    // Additive: present only when a cutoff is possible.
                    if !r.cutoff_upstreams.is_empty() {
                        entry["may_skip_if_unchanged"] = serde_json::json!(r.cutoff_upstreams);
                    }
                    entry
                })
                .collect();
            serde_json::json!({
                "path": p.checkpoint_path.display().to_string(),
                "modified": p.checkpoint_modified.map(|t| {
                    chrono::DateTime::<chrono::Local>::from(t)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                }),
                "completed_total": p.completed_total,
                "summary": {
                    "will_run": p.plan.len() - p.will_skip,
                    "will_skip": p.will_skip,
                    "protected_outside": p.protected_outside,
                },
                "plan": plan,
                "cascade_chains": p.cascade_chains,
            })
        });

        // Stable per-rule plan (schema_version 1 — the first release to
        // ship this surface): status is the same bracket word the human
        // listing prints ([run:/[skip:/[rerun:), reason is the human
        // status text after the colon — so the JSON is a 1:1 structured
        // mirror of the stderr plan the ecosystem greps.
        let plan_entries: Vec<serde_json::Value> = order
            .iter()
            .filter_map(|name| {
                let rule = config.get_rule(name)?;
                let (status, reason, cascaded_from) = match preview
                    .plan
                    .iter()
                    .find(|r| r.name == *name)
                    .map(|r| &r.status)
                {
                    Some(status) => {
                        let (word, _, reason, cascaded_from) = status.render_parts();
                        (word, reason, cascaded_from)
                    }
                    // The preview classifies every rule in the execution
                    // set, so this branch is unreachable; keep it loud.
                    None => ("unknown", "unknown".to_string(), None),
                };
                // The same per-rule scope the human stderr listing renders
                // from (issue #1472): a transform map/combine shell's
                // carried metadata token (`{log}`, …) resolves here too, so
                // the structured mirror never prints a residual token the
                // executor would substitute.
                let rule_scope = rule_placeholder_values(&config, name, &wildcard_values);
                // Shared with the human listing and the executor (issue
                // #1891): shell/script (or both, shell first), `null` only
                // when the rule declares neither.
                let expanded_shell =
                    match oxo_flow_core::executor::process::render_rule_preview_command(
                        rule,
                        &rule_scope,
                        &interpreter_map,
                        preview_limits,
                    ) {
                        Ok(command) => command,
                        Err(error) => Some(format!(
                            "(could not render: {})",
                            oxo_flow_core::executor::process::mask_sensitive(
                                &error.to_string(),
                                &sensitive_values
                            )
                        )),
                    };
                // Declared patterns stay raw in inputs/outputs (the stable
                // contract); the expanded variants give consumers the exact
                // per-instance paths the engine will touch — the same
                // {config.x} expansion the human stderr listing shows.
                let inputs_expanded: Vec<String> = rule
                    .input
                    .to_vec()
                    .iter()
                    .map(|p| {
                        oxo_flow_core::executor::checkpoint::expand_config_in_path(p, &rule_scope)
                    })
                    .collect();
                let outputs_expanded: Vec<String> = rule
                    .output
                    .to_vec()
                    .iter()
                    .map(|p| {
                        oxo_flow_core::executor::checkpoint::expand_config_in_path(p, &rule_scope)
                    })
                    .collect();
                let selected_backend = env_resolver
                    .selected_backend_or_offline_with_env(&rule.environment, &rule.envvars);
                let env_candidates = rule
                    .environment
                    .candidate_backends(operator_prefer.as_deref());
                let mut entry = serde_json::json!({
                    "name": rule.name,
                    "status": status,
                    "reason": reason,
                    "cascaded_from": cascaded_from,
                    "threads": rule.effective_threads(),
                    "memory": rule.effective_memory(),
                    "environment": selected_backend,
                    "command": expanded_shell,
                    "inputs": serde_json::to_value(&rule.input).unwrap_or(serde_json::Value::Null),
                    "outputs": serde_json::to_value(&rule.output).unwrap_or(serde_json::Value::Null),
                    "inputs_expanded": inputs_expanded,
                    "outputs_expanded": outputs_expanded,
                });
                // Additive (issue #1605): the full priority order, present
                // only when the spec allows more than one candidate; and the
                // preview-host availability marker when nothing is usable.
                if env_candidates.len() > 1 {
                    entry["environment_candidates"] = serde_json::json!(env_candidates);
                }
                if !rule.environment.is_empty()
                    && env_resolver
                        .select_backend_with_env(&rule.environment, &rule.envvars)
                        .is_err()
                {
                    entry["environment_unavailable"] = serde_json::json!(true);
                }
                // Additive (issue #1719): the changed-field detail for a
                // config-invalidated rule, present only when known — the
                // structured twin of the human `changed:` line.
                if let Some(detail) = preview
                    .plan
                    .iter()
                    .find(|r| r.name == *name)
                    .and_then(|r| r.detail.as_deref())
                {
                    entry["detail"] = serde_json::json!(detail);
                }
                if let Some(planned) = preview
                    .plan
                    .iter()
                    .find(|r| r.name == *name && !r.cutoff_upstreams.is_empty())
                {
                    entry["may_skip_if_unchanged"] = serde_json::json!(planned.cutoff_upstreams);
                }
                Some(entry)
            })
            .collect();

        let blocked_json: Vec<serde_json::Value> = shell_safety_findings
            .iter()
            .map(|finding| {
                serde_json::json!({
                    "code": finding.code,
                    "kind": finding.kind,
                    "rule": finding.rule,
                    "source": finding.source,
                    "description": finding.description,
                    "message": finding.message,
                    "suggestion": finding.suggestion,
                })
            })
            .chain(missing_sources.iter().map(|finding| {
                serde_json::json!({
                    "code": "MISSING_SOURCE",
                    "kind": "missing_source",
                    "rule": finding.rule,
                    "input": finding.input,
                    "message": finding.describe(),
                })
            }))
            .chain(
                cluster_plan_blockers
                    .iter()
                    .map(crate::commands::cluster_plan_gates::ClusterPlanGateFinding::to_json),
            )
            .chain(
                placement_blockers
                    .iter()
                    .map(crate::commands::cluster_plan_gates::ClusterPlacementGateFinding::to_json),
            )
            .chain(optional_dependency_blockers.iter().map(|blocker| {
                serde_json::json!({
                    "code": "OPTIONAL_DEPENDENCY",
                    "kind": "optional_dependency",
                    "rule": blocker.rule,
                    "dependency": blocker.dependency,
                    "optional_upstream": blocker.optional_upstream,
                    "missing": blocker.missing,
                    "message": blocker.message(),
                    "suggestion": blocker.suggestion(),
                })
            }))
            .collect();
        let optional_skipped_json = optional_skipped_json(&optional_skipped);
        let placement_json = validated_placement.as_ref().map(|policy| {
            let mut obj = serde_json::json!({
                "policy": {
                    "partitions": policy.partitions,
                    "strategy": policy.strategy.as_str(),
                    "match": policy.match_dims.names(),
                    "probe": policy.probe.as_str(),
                    "probe_timeout": policy.probe_timeout_label(),
                    "respect_rule_partition": policy.respect_rule_partition,
                    "fallback": policy.fallback.as_str(),
                },
                "eligible_pool": policy.partitions,
            });
            if let Some(resolved) = &resolved_placement {
                obj["resolved"] = serde_json::json!(
                    resolved
                        .iter()
                        .map(|(rule, decision)| serde_json::json!({
                            "rule": rule,
                            "partition": decision.partition,
                            "node": decision.node,
                            "source": decision.source,
                            "strategy": decision.strategy,
                            "fallback_reason": decision.fallback_reason,
                        }))
                        .collect::<Vec<_>>()
                );
            }
            obj
        });

        let mut output = serde_json::json!({
            "command": "dry-run",
            "schema_version": 1,
            "workflow": workflow.display().to_string(),
            "total_rules": order.len(),
            "execution_order": order_list,
            "rules": rule_list,
            "plan": plan_entries,
            "summary": {
                "total_threads": total_threads,
                "max_threads_per_rule": max_threads,
                "memory_rules": memory_values.len(),
                "would_execute": preview.plan.len() - preview.will_skip,
                "will_skip": preview.will_skip,
                "total_rules": order.len(),
            },
            "sample_groups": config
                .sample_groups
                .iter()
                .map(|g| {
                    serde_json::json!({
                        "name": g.name,
                        "samples": g.samples,
                    })
                })
                .collect::<Vec<_>>(),
            "pairs": config
                .pairs
                .iter()
                .map(|p| {
                    serde_json::json!({
                        "pair_id": p.pair_id,
                        "experiment": p.experiment,
                        "control": p.control,
                    })
                })
                .collect::<Vec<_>>(),
            "suggested_jobs": suggested_jobs,
            "samples": samples_block,
            "missing_inputs": missing_inputs,
            "runnable": runnable,
            "blocked": blocked_json,
            "optional_skipped": optional_skipped_json,
            "checkpoint_preview": checkpoint_block,
            "reentry": {
                // Recorded re-entries (checkpoint.json) — replayed when their
                // checkpoint rule is up-to-date; revoked otherwise (issue #78 P3).
                "recorded": checkpoint_state.reentries,
                // Checkpoint rules that may add instances at runtime.
                "possible": config
                    .rules
                    .iter()
                    .filter(|r| r.checkpoint)
                    .map(|r| serde_json::json!({
                        "rule": r.name,
                        "manifest": r.checkpoint_manifest,
                    }))
                    .collect::<Vec<_>>(),
            },
            "profile": profile,
            // Issue #1663: cluster placement policy + eligible pool (and
            // would-be choices only with --resolve-placement). `null` when
            // the plan is not cluster-routed or has no [cluster.placement].
            "placement": placement_json,
            "reference_builds": reference_builds,
            // Issue #848 / #1649: static spec-file issues for the candidate
            // in contention (resolved against the workflow directory). Empty
            // unless a pending rule's selected spec is missing/invalid — the
            // command still exits non-zero in that case after the document is
            // printed.
            "env_manifest_issues": env_manifest_issues
                .iter()
                .map(|(rule, issue)| serde_json::json!({
                    "rule": rule,
                    "spec": issue.spec,
                    "backend": issue.backend,
                    "message": issue.message,
                }))
                .collect::<Vec<_>>(),
            // Issue #935 P1: protected-tree drift, read-only (dry-run never
            // persists baselines). `drifted_files` carries one describe()
            // line per changed file; `new_trees` counts first observations.
            "protected_tree_drift": {
                "drifted_files": dry_protected_drift_lines,
                "new_trees": dry_protected_baselined,
                "warnings": dry_protected_warnings,
            },
            // Issue #1368: the same stable, row-level findings validate
            // reports, plus the canonical digest of the authored contract.
            "metadata": crate::commands::quality::metadata_findings_json(&metadata_report.findings),
            "metadata_digest": &config.metadata_digest,
        });
        // Issue #1400: the declared `[resource_budget] max_cost` cap, at plan
        // time. No rule has executed, so the run-time accrual is unestimable
        // (accrued is null, estimate_available false) — never a fabricated
        // estimate. Inserted ONLY when `max_cost` is declared, so a workflow
        // without it keeps its exact prior bytes. The same JSON the report
        // surfaces.
        if let Some(budget) = config
            .resource_budget
            .as_ref()
            .and_then(|b| b.max_cost.as_ref())
        {
            output["budget"] = oxo_flow_core::cost_budget::plan_time_budget_json(budget);
        }
        // Issue #1486 A2: completed instances whose sample file vanished
        // from the sample_pattern discovery domain. Additive and present
        // only when non-empty, so an unchanged workflow keeps its exact
        // prior bytes. Outputs are reported, never deleted.
        if !orphaned_completions.is_empty() {
            output["orphaned_completions"] = orphaned_completions_json(&orphaned_completions);
        }
        // Issue #1621: existing declared-output symlink warnings, additive
        // and present only when non-empty (same exact-byte contract for
        // workflows whose outputs do not already exist).
        if !output_symlink_warnings.is_empty() {
            output["output_symlink_warnings"] = serde_json::Value::Array(
                output_symlink_warnings
                    .iter()
                    .map(|d| {
                        serde_json::json!({
                            "code": d.code,
                            "rule": d.rule,
                            "message": d.message,
                            "suggestion": d.suggestion,
                        })
                    })
                    .collect(),
            );
        }
        // Issue #1625: plan-time `when` warnings from wildcard expansion
        // (W047 — a per-instance gate dropped because a runtime file atom
        // such as `file_exists` cannot be decided until the run).
        // Additive and present only when non-empty, so an unaffected
        // workflow keeps its exact prior bytes.
        if !config.plan_warnings.is_empty() {
            output["plan_warnings"] = serde_json::to_value(&config.plan_warnings)?;
        }
        // Issue #1426/#1646: strict output verification preview, present
        // only when `--verify-outputs` was requested so workflows without
        // the flag keep their exact prior bytes.
        if let Some(verification) =
            output_verification_json(verify_outputs, rerun, strict_verification.as_ref())
        {
            output["output_verification"] = verification;
        }
        println!("{}", serde_json::to_string_pretty(&output)?);
        *json_written = true;
    }

    // Bail AFTER the JSON document so callers still get machine-readable
    // output on this failure path (same contract as `validate --json`).
    if metadata_report.has_errors() {
        let hint = if config.workflow.metadata_schema.is_some() {
            "fix the metadata table or relax [workflow.metadata_schema]"
        } else {
            "fix the metadata table"
        };
        anyhow::bail!(
            "metadata contract failed: {} — {hint}",
            oxo_flow_core::plural(metadata_report.error_count, "error", "errors")
        );
    }
    if !env_manifest_issues.is_empty() {
        if super::preflight::env_spec_issues_are_pixi_only(&env_manifest_issues) {
            anyhow::bail!(
                "{} declared by pending rules do not exist — \
                 create the manifest at the resolved path or correct the rule's \
                 `pixi` path (resolved relative to the workflow directory)",
                oxo_flow_core::plural(env_manifest_issues.len(), "pixi manifest", "pixi manifests")
            );
        }
        anyhow::bail!(
            "{} declared by pending rules are missing or invalid — \
             create or fix the declared environment spec at the resolved path \
             (resolved relative to the workflow directory)",
            oxo_flow_core::plural(
                env_manifest_issues.len(),
                "environment spec",
                "environment specs"
            )
        );
    }
    // Issue #1646: refuse the same plans `run` rejects before scheduling,
    // with the same diagnostics and remediation wording. Issue #1659: a
    // cluster-routed profile's local-only directives are a plan-time refusal
    // too, using the exact message `run --profile` / `cluster submit` raise.
    if !shell_safety_findings.is_empty()
        || !missing_sources.is_empty()
        || !cluster_plan_blockers.is_empty()
        || !placement_blockers.is_empty()
        || !optional_dependency_blockers.is_empty()
    {
        let mut parts: Vec<String> = Vec::new();
        if !shell_safety_findings.is_empty() {
            let mut lines = Vec::new();
            for finding in &shell_safety_findings {
                lines.push(format!(
                    "rule '{}' ({}): {}",
                    finding.rule, finding.source, finding.message
                ));
                if let Some(ref hint) = finding.suggestion {
                    lines.push(format!("  hint: {hint}"));
                }
            }
            parts.push(format!(
                "shell safety verification blocked {} — the plan is not runnable:\n  {}",
                oxo_flow_core::plural(shell_safety_findings.len(), "rule", "rules"),
                lines.join("\n  ")
            ));
        }
        if !cluster_plan_blockers.is_empty() {
            let messages: Vec<String> = cluster_plan_blockers
                .iter()
                .map(crate::commands::cluster_plan_gates::ClusterPlanGateFinding::message)
                .collect();
            parts.push(messages.join("\n\n"));
        }
        if !placement_blockers.is_empty() {
            let messages: Vec<String> = placement_blockers
                .iter()
                .map(|finding| finding.message.clone())
                .collect();
            parts.push(messages.join("\n\n"));
        }
        if !optional_dependency_blockers.is_empty() {
            let lines: Vec<String> = optional_dependency_blockers
                .iter()
                .map(|blocker| format!("{} (hint: {})", blocker.message(), blocker.suggestion()))
                .collect();
            parts.push(format!(
                "optional dependency blocked {} — the plan is not runnable:\n  {}",
                oxo_flow_core::plural(optional_dependency_blockers.len(), "rule", "rules"),
                lines.join("\n  ")
            ));
        }
        if !missing_sources.is_empty() {
            parts.push(missing_source_error(&missing_sources).to_string());
        }
        anyhow::bail!("{}", parts.join("\n"));
    }

    Ok(())
}

/// Active-invocation context for the suggested `run` command printed under
/// `To execute:` (issue #1659). Kept as a struct so the builder stays a pure
/// function and every preview flag can be mirrored without retyping the
/// cluster hint.
struct RunCommandContext<'a> {
    workflow: &'a std::path::Path,
    profile: Option<&'a str>,
    workdir: Option<&'a std::path::Path>,
    target: &'a [String],
    module: &'a [String],
    samples_filter: &'a [String],
    skip_ref_build: bool,
    cache_dir: Option<&'a std::path::Path>,
    rerun: bool,
    resume_failed: bool,
    verify_outputs: bool,
    suggested_jobs: &'a str,
    /// Trailing positional override tokens (KEY=VALUE / --KEY=VALUE /
    /// --KEY VALUE), already filtered of sensitive entries.
    positional_overrides: &'a [String],
    /// `--arg` override values (KEY=VALUE), already filtered of sensitive
    /// entries. Emitted before positional tokens because clap's trailing
    /// positional stops flag parsing; `run` merges positionals first and
    /// `--arg` after, so the arg value keeps winning on duplicate keys.
    arg_overrides: &'a [String],
    cluster_routed: bool,
}

/// Whether one override token (or its space-form value) names a sensitive
/// config key or embeds a sensitive value — such entries are omitted from
/// the suggested command so secrets never echo (issue #1659 review).
fn override_token_is_sensitive(
    token: &str,
    sensitive_keys: &std::collections::HashSet<String>,
    sensitive_values: &[String],
) -> bool {
    let (raw_key, value) = match token.split_once('=') {
        Some((key, value)) => (key, value),
        None => (token, token),
    };
    let key = raw_key.trim_start_matches('-');
    if !key.is_empty()
        && (sensitive_keys.contains(key)
            || oxo_flow_core::config::canonicalize_override_key(key, sensitive_keys).is_some())
    {
        return true;
    }
    // Only an EXACT sensitive value match counts (never substring: a
    // sensitive value `1` must not drop an unrelated `x=10` override).
    sensitive_values
        .iter()
        .any(|sensitive| !sensitive.is_empty() && value == sensitive)
}

/// Filter positional override tokens for the hint, preserving `--KEY VALUE`
/// pairs as a unit (a sensitive key drops its value token too).
fn hint_positional_overrides(
    tokens: &[String],
    sensitive_keys: &std::collections::HashSet<String>,
    sensitive_values: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = tokens.iter();
    while let Some(token) = iter.next() {
        if token.starts_with("--") && !token.contains('=') {
            let value = iter.next();
            if override_token_is_sensitive(token, sensitive_keys, sensitive_values)
                || value.is_some_and(|value| {
                    override_token_is_sensitive(value, sensitive_keys, sensitive_values)
                })
            {
                continue;
            }
            out.push(token.clone());
            if let Some(value) = value {
                out.push(value.clone());
            }
        } else if !override_token_is_sensitive(token, sensitive_keys, sensitive_values) {
            out.push(token.clone());
        }
    }
    out
}

/// Filter `--arg KEY=VALUE` values for the hint, dropping sensitive keys.
fn hint_arg_overrides(
    values: &[String],
    sensitive_keys: &std::collections::HashSet<String>,
    sensitive_values: &[String],
) -> Vec<String> {
    values
        .iter()
        .filter(|value| !override_token_is_sensitive(value, sensitive_keys, sensitive_values))
        .cloned()
        .collect()
}

/// Shell-quote one token only when needed, so ordinary paths keep the
/// historical unquoted `To execute:` spelling while spaces/metacharacters
/// remain copy-pasteable.
fn shell_token(value: &str) -> String {
    let safe = !value.is_empty()
        && value.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '-' | '.' | '/' | ':' | '@' | ',' | '=' | '+' | '%')
        });
    if safe {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

/// Build the `oxo-flow run …` suggestion from what the user actually asked
/// this preview to evaluate (issue #1659): the workflow, the active
/// `--profile`, an explicit `-d/--workdir`, selection filters, and run-flag
/// context. A cluster-routed profile drops the local-only `-j` counter and
/// leads with `--profile <name>` so the suggested command follows the
/// cluster path instead of the hardcoded local hint.
fn suggested_run_command(ctx: &RunCommandContext<'_>) -> String {
    let mut cmd = format!(
        "oxo-flow run {}",
        shell_token(&ctx.workflow.display().to_string())
    );
    if let Some(profile) = ctx.profile {
        cmd.push_str(&format!(" --profile {}", shell_token(profile)));
    }
    if let Some(workdir) = ctx.workdir {
        cmd.push_str(&format!(
            " -d {}",
            shell_token(&workdir.display().to_string())
        ));
    }
    for target in ctx.target {
        cmd.push_str(&format!(" -t {}", shell_token(target)));
    }
    for module in ctx.module {
        cmd.push_str(&format!(" --module {}", shell_token(module)));
    }
    for samples in ctx.samples_filter {
        cmd.push_str(&format!(" --samples {}", shell_token(samples)));
    }
    if ctx.skip_ref_build {
        cmd.push_str(" --skip-ref-build");
    }
    if let Some(cache_dir) = ctx.cache_dir {
        cmd.push_str(&format!(
            " --cache-dir {}",
            shell_token(&cache_dir.display().to_string())
        ));
    }
    if ctx.rerun {
        cmd.push_str(" --rerun");
    }
    if ctx.resume_failed {
        cmd.push_str(" --resume-failed");
    }
    if ctx.verify_outputs {
        cmd.push_str(" --verify-outputs");
    }
    if !ctx.cluster_routed {
        cmd.push_str(&format!(" -j {}", ctx.suggested_jobs));
    }
    // All flags precede the trailing positional overrides (clap stops flag
    // parsing at the first positional). `--arg` entries go first so they stay
    // flags; `run` still merges positional first then `--arg` internally, so
    // the `--arg` value wins on duplicate keys exactly as it did here.
    for value in ctx.arg_overrides {
        cmd.push_str(" --arg ");
        cmd.push_str(&shell_token(value));
    }
    for token in ctx.positional_overrides {
        cmd.push(' ');
        cmd.push_str(&shell_token(token));
    }
    cmd
}

/// The machine-readable sample-readiness block (`samples` in the dry-run
/// document). One definition shared by the normal plan document and the
/// zero-ready cohort short-circuit, so both shapes stay identical.
fn readiness_json(report: &oxo_flow_core::readiness::ReadinessReport) -> serde_json::Value {
    let ready_names: Vec<&str> = report.ready.iter().map(|s| s.name.as_str()).collect();
    let waiting: Vec<serde_json::Value> = report
        .waiting
        .iter()
        .map(|s| {
            serde_json::json!({
                "name": s.name,
                "missing": s.missing,
            })
        })
        .collect();
    serde_json::json!({
        "total": report.total,
        "ready": report.ready.len(),
        "waiting_count": report.waiting.len(),
        "ready_names": ready_names,
        "waiting": waiting,
        "missing_global": report.missing_global,
    })
}

/// Flatten the static unproducible inputs from a readiness report — the
/// `missing_inputs` field `validate --json` reports under the same name.
fn readiness_missing_inputs(
    report: Option<&oxo_flow_core::readiness::ReadinessReport>,
) -> Vec<String> {
    let mut paths = std::collections::BTreeSet::new();
    if let Some(report) = report {
        for status in &report.waiting {
            paths.extend(status.missing.iter().cloned());
        }
        paths.extend(report.missing_global.iter().cloned());
    }
    paths.into_iter().collect()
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

fn output_verification_json(
    verify_outputs: bool,
    rerun: bool,
    strict: Option<&crate::commands::run_preview::StrictVerificationPreview>,
) -> Option<serde_json::Value> {
    if !verify_outputs {
        return None;
    }
    Some(if rerun {
        serde_json::json!({
            "enabled": false,
            "reason": "--rerun bypasses strict output verification",
            "failures": [],
            "invalidated": [],
        })
    } else if let Some(strict) = strict {
        serde_json::json!({
            "enabled": true,
            "failures": strict
                .failures
                .iter()
                .map(|failure| serde_json::json!({
                    "rule": failure.rule,
                    "path": failure.path,
                    "reason": failure.reason,
                }))
                .collect::<Vec<_>>(),
            "invalidated": strict.invalidated,
        })
    } else {
        serde_json::json!({
            "enabled": true,
            "failures": [],
            "invalidated": [],
        })
    })
}

#[cfg(test)]
mod tests {

    #[test]
    fn dry_run_zero_ready_samples_reports_the_cohort_state() {
        // Audit C4: `--samples ready` with zero ready samples used to fail
        // with "failed to expand wildcard rules ... no sample/pair domain
        // produced any instance": the filter emptied the domain and the
        // expansion rejected it before the readiness report was printed.
        use assert_cmd::Command;
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        // Discovery matches both samples; the R2 entry inputs are absent, so
        // every sample is waiting.
        std::fs::write(dir.path().join("data/S1_R1.txt"), "x").unwrap();
        std::fs::write(dir.path().join("data/S2_R1.txt"), "x").unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(
            &wf,
            r#"
[workflow]
name = "zero-ready"
sample_pattern = "data/{sample}_R1.txt"

[[rules]]
name = "pair"
input = ["data/{sample}_R1.txt", "data/{sample}_R2.txt"]
output = ["out/{sample}.txt"]
shell = "mkdir -p out && cat {input} > {output}"
"#,
        )
        .unwrap();

        let human = Command::cargo_bin("oxo-flow")
            .unwrap()
            .args(["dry-run", wf.to_str().unwrap(), "--samples", "ready"])
            .env("NO_COLOR", "1")
            .assert()
            .success();
        let stderr = String::from_utf8_lossy(&human.get_output().stderr).to_string();
        assert!(
            stderr.contains("Sample readiness: 0/2 complete, 2 waiting"),
            "the cohort state must be reported, got: {stderr}"
        );
        assert!(
            stderr.contains("nothing to preview"),
            "the zero-ready no-op must be explained, got: {stderr}"
        );
        assert!(
            !stderr.contains("failed to expand wildcard rules"),
            "zero ready samples is not an expansion error: {stderr}"
        );

        let json = Command::cargo_bin("oxo-flow")
            .unwrap()
            .args([
                "dry-run",
                "--json",
                wf.to_str().unwrap(),
                "--samples",
                "ready",
            ])
            .env("NO_COLOR", "1")
            .assert()
            .success();
        let stdout = String::from_utf8_lossy(&json.get_output().stdout).to_string();
        let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(parsed["nothing_runnable"], serde_json::json!(true));
        assert_eq!(parsed["plan"], serde_json::json!([]));
        assert_eq!(parsed["samples"]["ready"], serde_json::json!(0));
        assert_eq!(parsed["samples"]["waiting_count"], serde_json::json!(2));
        assert_eq!(
            parsed["missing_inputs"],
            serde_json::json!(["data/S1_R2.txt", "data/S2_R2.txt"])
        );
    }

    // ── Issue #432: dry-run headline + status --workdir / staleness ──────

    #[test]
    fn dry_run_headline_reports_run_skip_completed_not_dag_size() {
        // The headline must answer "what happens next" (issue #432b): the
        // old `DAG: (dry-run) N rules would execute` read as "everything
        // re-runs" while the checkpoint said most rules were up to date.
        use assert_cmd::Command;
        let wf_toml = r#"
[workflow]
name = "headline"

[[rules]]
name = "step"
input = []
output = ["out.txt"]
shell = "touch out.txt"
"#;
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(&wf, wf_toml).unwrap();

        let assert = Command::cargo_bin("oxo-flow")
            .unwrap()
            .args(["dry-run", wf.to_str().unwrap()])
            .env("NO_COLOR", "1")
            .assert()
            .success();

        let stderr = String::from_utf8_lossy(&assert.get_output().stderr).to_string();
        assert!(
            stderr.contains("Plan: would run: 1 | skip: 0 | completed: 0 (DAG size: 1)"),
            "headline must lead with would-run/skip/completed, got: {stderr}"
        );
        assert!(
            !stderr.contains("rules would execute"),
            "the old misleading headline must be gone, got: {stderr}"
        );
    }

    #[test]
    fn suggested_command_reflects_profile_workdir_and_cluster_route() {
        use super::{RunCommandContext, suggested_run_command};
        use std::path::Path;
        let target = vec!["step".to_string()];
        let module = vec!["mod_a".to_string()];
        let samples = vec!["first:2".to_string()];
        let ctx = RunCommandContext {
            workflow: Path::new("wf.oxoflow"),
            profile: Some("slurm"),
            workdir: Some(Path::new("work")),
            target: &target,
            module: &module,
            samples_filter: &samples,
            skip_ref_build: true,
            cache_dir: Some(Path::new("cache")),
            rerun: true,
            resume_failed: false,
            verify_outputs: true,
            suggested_jobs: "4",
            positional_overrides: &[],
            arg_overrides: &[],
            cluster_routed: true,
        };
        let cmd = suggested_run_command(&ctx);
        assert_eq!(
            cmd,
            "oxo-flow run wf.oxoflow --profile slurm -d work -t step --module mod_a \
             --samples first:2 --skip-ref-build --cache-dir cache --rerun --verify-outputs"
        );
        assert!(!cmd.contains(" -j "), "cluster hint omits -j: {cmd}");

        let local = RunCommandContext {
            cluster_routed: false,
            profile: Some("batch"),
            ..ctx
        };
        let local_cmd = suggested_run_command(&local);
        assert!(
            local_cmd.ends_with(
                " --profile batch -d work -t step --module mod_a \
             --samples first:2 --skip-ref-build --cache-dir cache --rerun --verify-outputs -j 4"
            ),
            "{local_cmd}"
        );
    }

    #[test]
    fn suggested_command_quotes_paths_with_spaces() {
        use super::{RunCommandContext, suggested_run_command};
        use std::path::Path;
        let ctx = RunCommandContext {
            workflow: Path::new("my workflow.oxoflow"),
            profile: None,
            workdir: None,
            target: &[],
            module: &[],
            samples_filter: &[],
            skip_ref_build: false,
            cache_dir: None,
            rerun: false,
            resume_failed: false,
            verify_outputs: false,
            suggested_jobs: "1",
            positional_overrides: &[],
            arg_overrides: &[],
            cluster_routed: false,
        };
        assert_eq!(
            suggested_run_command(&ctx),
            "oxo-flow run 'my workflow.oxoflow' -j 1"
        );
    }

    #[test]
    fn suggested_command_emits_arg_then_positional_overrides_and_omits_sensitive() {
        use super::{
            RunCommandContext, hint_arg_overrides, hint_positional_overrides, suggested_run_command,
        };
        use std::collections::HashSet;
        use std::path::Path;
        let sensitive_keys: HashSet<String> = ["api_token".to_string()].into_iter().collect();
        let sensitive_values = vec!["TOPSECRET".to_string()];
        let positional = vec![
            "api_token=TOPSECRET".to_string(),
            "x=a b".to_string(),
            "--x".to_string(),
            "c".to_string(),
        ];
        let args = vec!["api_token=TOPSECRET".to_string(), "x=b".to_string()];
        let filtered_positional =
            hint_positional_overrides(&positional, &sensitive_keys, &sensitive_values);
        let filtered_args = hint_arg_overrides(&args, &sensitive_keys, &sensitive_values);
        assert_eq!(filtered_positional, vec!["x=a b", "--x", "c"]);
        assert_eq!(filtered_args, vec!["x=b"]);
        let ctx = RunCommandContext {
            workflow: Path::new("wf.oxoflow"),
            profile: Some("slurm"),
            workdir: None,
            target: &[],
            module: &[],
            samples_filter: &[],
            skip_ref_build: false,
            cache_dir: None,
            rerun: false,
            resume_failed: false,
            verify_outputs: false,
            suggested_jobs: "1",
            positional_overrides: &filtered_positional,
            arg_overrides: &filtered_args,
            cluster_routed: true,
        };
        let cmd = suggested_run_command(&ctx);
        assert_eq!(
            cmd,
            "oxo-flow run wf.oxoflow --profile slurm --arg x=b 'x=a b' --x c"
        );
        assert!(
            !cmd.contains("TOPSECRET") && !cmd.contains("api_token"),
            "{cmd}"
        );
    }

    #[test]
    fn suggested_command_does_not_drop_non_sensitive_overrides_containing_secret_substring() {
        use super::{hint_arg_overrides, hint_positional_overrides};
        use std::collections::HashSet;
        let sensitive_keys: HashSet<String> = ["api_token".to_string()].into_iter().collect();
        let sensitive_values = vec!["1".to_string()];
        let positional = vec![
            "api_token=1".to_string(),
            "x=10".to_string(),
            "--y".to_string(),
            "10".to_string(),
            "--z".to_string(),
            "1".to_string(),
        ];
        let args = vec!["api_token=1".to_string(), "x=10".to_string()];
        assert_eq!(
            hint_positional_overrides(&positional, &sensitive_keys, &sensitive_values),
            vec!["x=10", "--y", "10"]
        );
        assert_eq!(
            hint_arg_overrides(&args, &sensitive_keys, &sensitive_values),
            vec!["x=10"]
        );
    }
}
