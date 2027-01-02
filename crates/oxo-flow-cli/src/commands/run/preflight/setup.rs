//! Run setup and plan construction: workflow resolution, workdir lock,
//! config load + gates, lock verification, DAG planning with the
//! admission-repair path, run-log/diagnostics startup, execution-plan
//! construction, and the source gates (issue #1490 C1).
//!
//! Pure relocation from `run_command_inner`: each block keeps its original
//! order, messages, and failure semantics.

use super::super::*;

/// Everything the rest of `run_command_inner` reads from the setup phase.
pub(crate) struct RunSetup {
    pub workflow: PathBuf,
    pub workflow_dir: PathBuf,
    pub workdir_default: PathBuf,
    pub workdir_effective: PathBuf,
    pub checkpoint_path: PathBuf,
    pub discovery_fallback: Option<PathBuf>,
    pub config: WorkflowConfig,
    pub sample_discovery: Option<SamplePatternDiscovery>,
}

/// Resolve the workflow (including repository sources), acquire the workdir
/// lock, arm the run-status file and the run lineage, parse the config, and
/// capture the sample_pattern discovery domain. The lock goes to the caller's
/// `workdir_lock` at once, so it outlives a failure in here too.
pub(crate) async fn resolve_run_setup(
    workflow_arg: Option<PathBuf>,
    workdir: Option<&Path>,
    checkpoint_override: Option<PathBuf>,
    status: &crate::run_status::RunStatusHandle,
    lineage: &crate::run_lineage::RunLineageHandle,
    workdir_lock: &mut Option<WorkdirLock>,
    json_summary: &mut RunJsonSummary,
) -> Result<RunSetup> {
    // ── Repository-URL workflows (nextflow-style `run <repo>`) ──────────
    // `oxo-flow run gh:owner/repo[@ref]` / `owner/repo[@ref]` (or a *.git
    // URL / local repo dir) checks out into <cwd>/.oxo-flow/repos/<owner>-<name>
    // (reused on later runs).
    // For run, @ref is a git branch/tag — never a Release asset (that is
    // pull's bundle namespace). Outputs/checkpoint default to the CURRENT
    // directory: data belongs outside the clone.
    let (workflow, from_repo) = match workflow_arg {
        Some(w) => {
            let text = w.to_string_lossy();
            match crate::commands::pull::classify_run_source(&text) {
                Some(crate::commands::pull::RunSource::Repo { url, git_ref }) => {
                    let cache = crate::commands::pull::repo_cache_dir(&url, git_ref.as_deref())?;
                    let wf = crate::commands::pull::checkout_repo_workflow(
                        &url,
                        git_ref.as_deref(),
                        &cache,
                    )
                    .await?;
                    (wf, true)
                }
                None => (w, false),
            }
        }
        None => (resolve_workflow(None)?, false),
    };
    json_summary.set_workflow(&workflow);
    // A#2 (persona campaign): name the workflow file once, right after
    // resolution — auto-discovery would otherwise pick a file silently when
    // no path was passed, and repo checkouts extract to a temp path the user
    // never typed. The run log is not armed yet at this point (it is created
    // further down), so this stays stderr-only for now. --quiet drops the
    // line: it is informational narration, not an error or warning.
    if !crate::commands::is_quiet() {
        diagnostic_narrate(
            format_args!(
                "{} Using workflow file: {}",
                "Info:".bold().cyan(),
                workflow.display()
            ),
            None,
        );
    }
    // Issue #427: everything downstream — base_dir, workflow_root,
    // runtime_workdir comparison in expand.rs, reference anchoring, env
    // resolution — compares against this directory. A bare `wf.oxoflow`
    // resolves its parent to ".", so workflow_root = Some(".") anchors
    // inputs to "./data/…" which still fails from the run workdir.
    // Absolutize once; relative workflow_dir only resolves from the
    // invocation cwd anyway.
    let workflow_dir = normalize_dots(absolutize(oxo_flow_core::parent_dir(&workflow))?);
    // Workdir default: the workflow's own directory, EXCEPT for repository
    // runs, where the current directory holds the user's data (the clone is
    // a read-only cache).
    let workdir_default: PathBuf = if from_repo {
        std::env::current_dir().context("cannot determine current directory")?
    } else {
        workflow_dir.clone()
    };

    // ── Workdir lock (issue #70) ────────────────────────────────────────
    // Concurrent runs on the same workdir would race on
    // .oxo-flow/checkpoint.json (last-writer-wins). The exclusive lock is
    // acquired as early as possible and held for the whole run; the OS
    // releases it automatically if this process exits or crashes, so there
    // are no stale locks.
    // Issue #427: absolutize the effective workdir once — the lock file
    // path, workflow_root comparison, and expand.rs's runtime_workdir
    // comparison all want canonical forms.
    let workdir_effective = effective_workdir(workdir, &workdir_default)?;
    // Surface the lock error's suggestion (issue #158): without it a user
    // hitting a busy workdir learns WHAT is wrong but not that the lock
    // auto-releases when the other process exits.
    //
    // Review-B1 exception (issue #1164): a verification rerun spawned by the
    // repair loop carries OXO_FLOW_REPAIR_RERUN=1 while its parent holds
    // this lock and is blocked awaiting the child — skipping acquisition is
    // the only way the child can run (see repair::workdir_lock_required).
    let lock_required = crate::commands::run::repair::workdir_lock_required();
    if lock_required {
        *workdir_lock =
            Some(
                WorkdirLock::acquire(&workdir_effective).map_err(|e| match e.suggestion() {
                    Some(s) => anyhow::anyhow!("{e}\n  hint: {s}"),
                    None => anyhow::anyhow!("{e}"),
                })?,
            );
    }
    // Arm the run-status file immediately after the lock: from here on a
    // preflight failure (protected-tree drift, bad environment spec, …) is
    // recorded as this run's failure, so `wait` never mistakes a previous
    // clean checkpoint for this run's outcome (issue #1078 H2).
    // The checkpoint path is known here (only the workdir and an explicit
    // override feed it), so arm the run-status file beside it BEFORE any
    // preflight that can fail (issue #1078 H2). The status is per
    // checkpoint: variant runs that share a workdir cannot alias each
    // other's outcome (R2).
    let checkpoint_path =
        checkpoint_override.unwrap_or_else(|| CheckpointState::default_path(&workdir_effective));
    status.arm(&checkpoint_path);
    // The attempt is recorded at the same point, and a given id that
    // contradicts the record stops the run here. The verification rerun is
    // the one start without the lock; its work belongs to the attempt of its
    // parent, so it records nothing.
    if lock_required {
        lineage.arm(&checkpoint_path, &workflow)?;
        if let Some(ids) = lineage.ids() {
            json_summary.set_lineage(ids);
        }
    }

    // Issue #751: bundle runs extract the workflow into a temp dir, so
    // relative sample_pattern/pairs_pattern scans anchor inside the
    // extraction and never see data kept under --workdir. When the workflow
    // file lives in the extraction AND the effective workdir differs from
    // it, hand the workdir to the parser as a discovery fallback. (Without
    // an explicit --workdir, main.rs passes the extraction dir itself, so
    // the two are equal and the fallback is a no-op.)
    let discovery_fallback =
        if workflow.starts_with(std::env::temp_dir()) && workdir_effective != workflow_dir {
            Some(workdir_effective.as_path())
        } else {
            None
        };
    let config = WorkflowConfig::from_file_with_discovery_fallback_and_workdir(
        &workflow,
        discovery_fallback,
        Some(workdir_effective.as_path()),
    )
    .with_context(|| format!("failed to parse {}", workflow.display()))?;

    // ── sample_pattern discovery domain (issue #1486 A2) ────────────────
    // Captured BEFORE `--samples` filtering, which prunes `sample_groups`:
    // the domain describes the disk scan, not this invocation's subset, and
    // it is what the checkpoint persists for orphaned-completion reporting.
    let sample_discovery = sample_pattern_discovery(&config);
    let discovery_fallback = discovery_fallback.map(Path::to_path_buf);

    Ok(RunSetup {
        workflow,
        workflow_dir,
        workdir_default,
        workdir_effective,
        checkpoint_path,
        discovery_fallback,
        config,
        sample_discovery,
    })
}

/// Apply the config-shaping gates: metadata contract, CLI overrides, sample
/// filter, profile merge, defaults, runtime workdir, wildcard expansion, and
/// the `[resource_budget] max_jobs` clamp.
///
/// Returns the data-inspecting scientific advisories (issue #1471 Waves 1–2),
/// computed on the TEMPLATE config before wildcard expansion: one finding
/// per rule instead of N identical per-instance advisories, and evidence
/// shared by many rules is read once. The caller appends them to the
/// post-expansion scientific preflight findings.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_config(
    config: &mut WorkflowConfig,
    jobs: &mut usize,
    workflow: &Path,
    workflow_dir: &Path,
    workdir: Option<&Path>,
    workdir_default: &Path,
    profile: Option<&str>,
    samples_filter: &[String],
    cli_args: Vec<String>,
) -> Result<Vec<oxo_flow_core::scientific_preflight::ScientificWarning>> {
    // ── Metadata contract gate (issue #1368) ─────────────────────────────
    // Evaluated on the AS-AUTHORED config, before `--samples` filtering (a
    // filtered cohort must not turn every other metadata row into an
    // out-of-domain finding). Error findings refuse the run before any RULE
    // is spawned or output written — the workdir lock/status file are
    // already in place at this point (the gate runs after config load).
    // Warnings are reported and the run proceeds. A schema-less table only
    // ever produces warnings (see `metadata::evaluate`).
    let metadata_report = config.metadata_contract_report();
    crate::commands::quality::print_metadata_findings(&metadata_report.findings);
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

    // ── Parse and merge CLI config overrides (the shared phase, overrides.rs) ─────
    // Captured before the move: the repair loop forwards the raw override
    // tokens into its verification rerun so the child re-derives the same
    // config (issue #1164 review-R3).
    apply_cli_override_phase(config, workflow, cli_args, "run")?;

    // ── Filter to a sample subset (--samples @path / first:N / names / ready) ────
    // Runs after CLI overrides so `ready` resolution sees the final config
    // values in `{config.x}` paths (issue #63).
    // Readiness must judge external inputs against the run's source view
    // (issue #1644): the workdir plus the workflow-repo files the #837
    // source-linking pass will materialize there later in the run. Share the
    // linking pass's activation gate instead of reordering linking ahead of
    // planning (which needs the filtered, expanded DAG).
    // Issue #1679: the effective workdir is lexical-clean absolute, matching
    // ExecutorConfig.workdir, so symlink+`..` spellings cannot split paths.
    let readiness_base_dir = effective_workdir(workdir, workdir_default)?;
    // Issue #1669 review: expansion-time and plan-time `when` filtering
    // resolves relative runtime-reader paths against the run workdir (or
    // the workflow root when `-d` is absent — the default executor workdir),
    // never process cwd. Set BEFORE `--samples ready` resolves, because its
    // scratch clone expands wildcards and must read the same workdir the
    // executor will use.
    let effective_when_workdir = readiness_base_dir.clone();
    config.when_workdir = Some(effective_when_workdir.clone());
    let readiness_linked_source_dir =
        crate::commands::workdir_sources::linked_source_dir(workflow_dir, &readiness_base_dir);
    if !samples_filter.is_empty()
        && let Some(readiness) = samples::apply_samples_filter(
            config,
            samples_filter,
            true,
            &readiness_base_dir,
            readiness_linked_source_dir,
        )?
    {
        samples::print_readiness_section(&readiness);
    }

    // Load profile if specified and merge config values — the SAME shared
    // helper dry-run uses, so preview and execution can never drift apart.
    // Merged BEFORE apply_defaults so a profile's `[defaults]` table
    // actually reaches the rules (apply_defaults consumes self.defaults).
    if let Some(profile_name) = profile {
        crate::commands::run_preview::merge_profile(config, profile_name, workflow_dir)?;
    }

    config.apply_defaults();
    // Data-inspecting advisories (issue #1471 Waves 1–2) run on the TEMPLATE
    // config, before wildcard expansion: one finding per rule instead of N
    // identical per-instance advisories, and evidence shared by many rules
    // is read once. Paths that still carry a fan-out placeholder are not
    // concrete files, so those rules stay unknown (documented).
    let data_scientific =
        oxo_flow_core::scientific_data_checks::analyze_data_inspection_constraints(config);
    // Host-fit warnings are local-execution advice (journey-power P7): a
    // cluster profile runs on scheduler nodes, so the submit host's capacity
    // is irrelevant. Emitted before wildcard expansion so a 100-sample
    // scatter warns once per template rule, not once per instance.
    if cluster_path::routed_cluster_profile(profile, config.cluster.as_ref()).is_none() {
        config.warn_host_resource_fit();
    }
    // Issue #427: when the run workdir differs from the workflow directory,
    // tell expansion so relative input_groups disk-scan patterns emit
    // workflow-absolute paths — rule shells run with cwd = workdir, and
    // workflow-relative `{input}` would not resolve from there. Every
    // other expand caller (preview, validate, cluster, web) leaves this
    // unset and keeps raw emission. Absolutized so the expand.rs comparison
    // `runtime_workdir != base_dir` sees canonical forms on both sides.
    if let Some(explicit_workdir) = workdir {
        config.runtime_workdir = Some(effective_workdir(Some(explicit_workdir), workdir_default)?);
    }
    config.when_workdir = Some(effective_when_workdir);
    config
        .expand_wildcards()
        .context("failed to expand wildcard rules")?;

    // ── [resource_budget] max_jobs clamp (issue #1013 E1) ───────────────
    // max_jobs caps the TOTAL concurrently running jobs for the run, so the
    // faithful semantics are a clamp of the requested `-j` concurrency, not
    // a per-rule breach error (a single rule cannot "exceed" a job count —
    // per-rule language applies only to max_memory/max_threads, which stay
    // hard errors in validate_resource_budget / check_budget). Both local
    // consumers below (ExecutorConfig.max_jobs and SchedulerLoopContext
    // .jobs) read this same variable, so one reassignment covers both.
    // Cluster-path parity lives in run_cluster.rs (max_submitted clamp).
    clamp_jobs_to_budget(config, jobs);

    Ok(data_scientific)
}

/// Verify the workflow lock (`--locked` / `[engine] locked = true`) before
/// anything executes. Returns the effective enforcement state — captured
/// once, because a later workflow rewrite must not be able to turn
/// enforcement off by flipping the key (issue #1399 review C1/I1) — and the
/// verified lock, if any.
pub(crate) fn verify_lock_gate(
    workflow: &Path,
    config: &WorkflowConfig,
    locked: bool,
    json_summary: &mut RunJsonSummary,
) -> Result<(bool, Option<VerifiedLock>)> {
    // ── Workflow lock gate (issue #1399) ────────────────────────────────
    // `--locked` / `[engine] locked = true`: verify the lock BEFORE any rule
    // executes and before the run creates outputs. Without either switch the
    // lock is never read (legacy behavior, byte-identical). The verified
    // digest + environment identities are recorded below; the digest is
    // folded into the resolved-workflow identity only when a lock is in
    // effect. Any post-gate workflow rewrite re-runs this gate
    // (`revalidate_lock_after_mutation`).
    //
    // The *effective* enforcement (flag OR the key present at gate time) is
    // captured once: a later workflow rewrite must not be able to turn
    // enforcement off by flipping the key, so every post-gate path forwards
    // this value, not just the flag (issue #1399 review C1/I1).
    let lock_enforcement_active =
        locked || config.engine.as_ref().and_then(|engine| engine.locked) == Some(true);
    let verified_lock = match enforce_workflow_lock(workflow, config, lock_enforcement_active) {
        Ok(verified) => verified,
        Err(error) => {
            json_summary.emit("failed", &RunCounts::default(), vec![]);
            return Err(error);
        }
    };
    Ok((lock_enforcement_active, verified_lock))
}

/// Build the plan DAG (undefined `{config.*}` gate + type admission) and
/// route the BioType-admission bail through the verified-repair loop
/// (issue #1265). A repaired workflow re-verifies the lock before executing
/// (issue #1399 review I1).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn build_plan_with_repair(
    config: &mut WorkflowConfig,
    target: Vec<String>,
    module: &[String],
    workflow: &Path,
    rerun_config_args: &[String],
    workdir: Option<&Path>,
    workdir_default: &Path,
    discovery_fallback: Option<&Path>,
    profile: Option<&str>,
    checkpoint_path: &Path,
    samples_filter: &[String],
    ai_recover: bool,
    no_ai_recover: bool,
    lock_enforcement_active: bool,
    verified_lock: &mut Option<VerifiedLock>,
    json_summary: &mut RunJsonSummary,
) -> Result<(WorkflowDag, Vec<String>)> {
    // ── Undefined `{config.*}` gate (issue #142 H1) ───────────────────────
    // Runs AFTER expansion so engine-generated rules are covered too, and
    // before any file is touched — a typo'd key must fail the run, never
    // produce literal-placeholder outputs with exit 0.
    // Clone the plan inputs before the match consumes `target`; the type-gate
    // repair path (issue #1265) re-derives them in-process after a patch.
    let target_for_repair = target.clone();
    let module_for_repair = module.to_vec();
    let repair_samples_base_dir = effective_workdir(workdir, workdir_default)?;
    let (dag, target) = match build_dag_and_targets(config, target, module) {
        Ok(pair) => pair,
        // Pre-execution abort: nothing ran, but the summary contract still
        // holds for --json (issue #142 H6). The BioType type-admission bail
        // is the ONE abort routed through the verified-repair loop
        // (issue #1265); every other bail fails fast byte-for-byte.
        Err(e) => match repair_admission_abort(
            workflow,
            &e,
            target_for_repair,
            module_for_repair,
            rerun_config_args.to_vec(),
            workdir,
            discovery_fallback,
            profile,
            checkpoint_path,
            samples_filter,
            &repair_samples_base_dir,
            ai_recover,
            no_ai_recover,
        )
        .await
        {
            AdmissionRepair::Cleared {
                config: repaired_config,
                dag: repaired_dag,
                target: repaired_target,
            } => {
                *config = *repaired_config;
                // The admission repair rewrote the workflow AFTER the lock
                // gate (issue #1399 review I1): re-verify before executing,
                // so an enforced lock fails closed on the patched bytes
                // instead of running a workflow the lock does not pin. With
                // enforcement off this is a no-op.
                match revalidate_lock_after_mutation(workflow, config, lock_enforcement_active) {
                    Ok(verified) => *verified_lock = verified,
                    Err(error) => {
                        json_summary.emit("failed", &RunCounts::default(), vec![]);
                        return Err(error);
                    }
                }
                (*repaired_dag, repaired_target)
            }
            AdmissionRepair::NotCleared(err) => {
                json_summary.emit("failed", &RunCounts::default(), vec![]);
                return Err(err);
            }
            AdmissionRepair::NotApplicable => {
                json_summary.emit("failed", &RunCounts::default(), vec![]);
                return Err(e);
            }
        },
    };
    Ok((dag, target))
}

/// What the rest of the run needs from the run-log + scientific-preflight
/// startup phase.
pub(crate) struct RunDiagnostics {
    pub run_log: SharedRunLog,
    pub workflow_abs: PathBuf,
    pub workflow_git_sha: Option<String>,
    pub workflow_content_hash: Option<String>,
    pub workflow_git_dirty: Option<bool>,
    pub sensitive_values: Vec<String>,
}

/// Start the run log and surface the scientific preflight (dry-run parity).
///
/// `data_scientific` carries the data-inspecting advisories computed by
/// [`prepare_config`] on the template config before expansion; they are
/// appended to the post-expansion findings so both are narrated and grouped
/// by the same path.
pub(crate) fn start_run_diagnostics(
    workflow: &Path,
    config: &WorkflowConfig,
    workdir: &Path,
    log_file: Option<&Path>,
    data_scientific: Vec<oxo_flow_core::scientific_preflight::ScientificWarning>,
) -> Result<RunDiagnostics> {
    // ── Run log + workflow provenance (issue #115 pillar 1) ────────────
    // Every run (and `resume`, which re-enters this function) archives its
    // own log under the workdir with numbered rotation; the header names
    // the exact workflow version (name, version, git HEAD) that produced
    // this record. Best-effort: a logging failure never fails the run.
    // Sensitive values must be computed BEFORE the run-log header is built:
    // the header embeds the raw command line, and `--arg KEY=secret` would
    // otherwise land in plaintext in the run log and its rotated backups
    // (issue #99 B1 / #136 fix 3). Computed once here; the executor's
    // capture masking below reuses the same list.
    let sensitive_values = sensitive_values_of(config);
    // The startup phase lives in run_log.rs (path resolution + masked
    // header + tee arming are unit-tested there).
    let RunLogStart {
        run_log,
        workflow_abs,
        workflow_git_sha,
        workflow_content_hash,
        workflow_git_dirty,
    } = start_run_log(workflow, config, workdir, log_file, &sensitive_values)?;

    // Scientific preflight (dry-run parity): the constraint analysis runs at
    // dry-run and pilot-summary time; `run` itself stayed silent, so the
    // first real signal a user got was the tool misbehaving inside the
    // shell. Surface the same findings here — advisory only (warn, never
    // abort), reported once against the POST-expansion config, so identical
    // per-sample template findings are grouped into distinct instances
    // (issue #441 grouping, shared helper with the pilot summary). The
    // data-inspecting advisories were computed pre-expansion and are
    // appended unchanged.
    let mut scientific =
        oxo_flow_core::scientific_preflight::analyze_scientific_constraints(config);
    scientific.extend(data_scientific);
    if !scientific.is_empty() {
        let distinct = group_scientific_warnings(&scientific);
        diagnostic_narrate(
            format_args!("\n{}", "Scientific preflight:".bold().yellow()),
            Some(&run_log),
        );
        for g in &distinct {
            diagnostic_narrate(
                format_args!(
                    "    ⚠ [{}] {} (×{}): {}",
                    g.code, g.rule, g.instances, g.message
                ),
                Some(&run_log),
            );
        }
        diagnostic_narrate(
            format_args!(
                "  {} ({} across sample rules) — see 'oxo-flow dry-run' for full suggestions",
                oxo_flow_core::plural(
                    distinct.len(),
                    "distinct scientific preflight finding",
                    "distinct scientific preflight findings"
                ),
                oxo_flow_core::plural(scientific.len(), "instance", "instances")
            ),
            Some(&run_log),
        );
    }

    Ok(RunDiagnostics {
        run_log,
        workflow_abs,
        workflow_git_sha,
        workflow_content_hash,
        workflow_git_dirty,
        sensitive_values,
    })
}

/// The execution plan derived from the DAG and targets.
pub(crate) struct ExecutionPlan {
    pub when_false_rules: HashSet<String>,
    pub target: Vec<String>,
    pub from_closure: Vec<String>,
    pub order: Vec<String>,
}

/// Resolve `when`-false seeds, default targets, the `--from-rule` closure,
/// and the execution order.
pub(crate) fn build_execution_plan(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    target: Vec<String>,
    from_rule: Option<&str>,
    workdir: &Path,
    run_log: &SharedRunLog,
    json_summary: &mut RunJsonSummary,
) -> Result<ExecutionPlan> {
    // When-aware planning (#882/#883): rules whose template `when` evaluates
    // false under the effective config seed the pruned set. Targeted runs
    // close over the INSTANTIATED DAG (issue #247) — instances whose `when`
    // evaluates false never enter the execution set, and the closure does
    // not expand through them. Full runs apply the same seeds so consumers
    // of when-skipped producers get pruned instead of failing at runtime.
    let wildcard_values: HashMap<String, String> = config_placeholder_values(&config.config);
    let when_false_rules =
        crate::commands::run_preview::when_false_rules(config, &wildcard_values, Some(workdir));
    // Default targets (issue #469): `target = true` rules seed the build
    // when nothing explicit was selected. Explicit -t/--module wins.
    let target = resolve_default_targets(config, &target);
    // Issue #1017: the --from-rule closure must be resolved ONCE and shared
    // by three consumers — the planner (below), the checkpoint invalidation,
    // and the executor's force_rules. Computing it here, before planning,
    // also fixes the semantics gap the first #1017 cut shipped with: the
    // target slot only ever produced an UPSTREAM closure for the from-rule,
    // so the invalidated downstream rules were never part of `order` and the
    // run printed "invalidated … will re-execute" while skipping them all.
    // The closure extends the target set (upstream(X) ∪ {X} ∪ downstream(X)
    // in the planner, because each dependent's own upstream closure pulls X
    // and its producers back in), and X itself is invalidated so the
    // scheduler's completed pre-skip cannot mark it done before it runs.
    let from_closure: Vec<String> = match from_rule {
        Some(from) => {
            let dependents = dag.transitive_dependents(from)?;
            let mut closure = Vec::with_capacity(dependents.len() + 1);
            closure.push(from.to_string());
            closure.extend(dependents);
            closure
        }
        None => Vec::new(),
    };
    let target = if !from_closure.is_empty() {
        let mut extended = target;
        extended.extend(from_closure.iter().cloned());
        extended
    } else {
        target
    };
    let order = execution_order_skipping_with_notes(
        dag,
        &target,
        &when_false_rules,
        workdir,
        Some(run_log),
        true,
    )?;
    if !target.is_empty() && order.is_empty() {
        json_summary.emit("failed", &RunCounts::default(), vec![]);
        return Err(anyhow::anyhow!(
            "all requested targets are when-gated false — nothing to run"
        ));
    }

    Ok(ExecutionPlan {
        when_false_rules,
        target,
        from_closure,
        order,
    })
}

/// Link referenced repo sources into the workdir and fail before scheduling
/// on missing external inputs; then announce the run.
pub(crate) async fn link_sources_and_gate(
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workflow_dir: &Path,
    workdir: &Path,
    run_log: &SharedRunLog,
    json_summary: &mut RunJsonSummary,
) -> Result<()> {
    // ── Workdir source linking (issue #837) ────────────────────────────
    // In the two-directory mode (shared workflow repo + separate workdir)
    // rules run with CWD = workdir, so relative paths resolve against the
    // WORKDIR copy of a repo file — which operators used to hand-sync with
    // nothing verifying the copies. The engine now materializes referenced
    // repo files in the workdir as SYMLINKS: zero duplicated content, the
    // repo stays the single source of truth. This runs BEFORE the
    // missing-source gate so a fresh workdir is satisfied by the freshly
    // created links instead of hard-failing on absent source inputs.
    let link_report = crate::commands::workdir_sources::link_workflow_sources(
        config,
        dag,
        order,
        workflow_dir,
        workdir,
        &config_placeholder_values(&config.config),
    );
    narrate_source_link_report(&link_report, Some(run_log));
    // ── Missing external source gate ───────────────────────────────────
    // A required input with no producer in the DAG is a source file — if it
    // is absent NOW the run can never succeed, so fail before scheduling
    // instead of exiting 0 with stale outputs. Generated intermediates are
    // excluded (they have producers and are owned by the manifest cascade).
    let missing_sources = missing_source_records(
        config,
        dag,
        order,
        workdir,
        workflow_dir,
        &config_placeholder_values(&config.config),
    );
    if !missing_sources.is_empty() {
        json_summary.emit("failed", &RunCounts::default(), vec![]);
        return Err(missing_source_error(&missing_sources));
    }
    emit_execution_event(oxo_flow_core::executor::ExecutionEvent::WorkflowStarted {
        workflow_name: config.workflow.name.clone(),
        total_rules: order.len(),
    });
    notify_webhook(
        config,
        oxo_flow_core::webhook::WebhookEvent::WorkflowStarted,
        None,
    )
    .await;
    if !crate::commands::is_quiet()
        && let Err(e) = write_execution_plan(&mut std::io::stderr().lock(), order, config)
    {
        tracing::trace!(error = %e, "execution plan console output dropped (stderr unavailable)");
    }

    Ok(())
}
