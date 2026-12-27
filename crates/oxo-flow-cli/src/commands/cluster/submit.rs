//! `cluster submit`: render one job script per rule instance and (unless
//! `--dry-run`) a submit wrapper. Split out of the former match arm
//! (issue #1490).

use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::backend::ExecutorBackend;
use oxo_flow_core::backend::SingularitySifOptions;
use oxo_flow_core::cluster::ClusterBackend;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use std::path::{Path, PathBuf};

use super::*;

/// Whether any rule in the rendered plan depends on another rule in that
/// same plan (issue #1652). A flat/single-rule plan has no edges and keeps
/// the historical submit hint; any edge makes the flat scheduler glob
/// command dependency-unsafe.
pub(super) fn plan_has_dependencies(dag: &WorkflowDag, order: &[String]) -> bool {
    let planned: std::collections::BTreeSet<&str> = order.iter().map(String::as_str).collect();
    order.iter().any(|name| {
        dag.dependencies(name)
            .is_ok_and(|deps| deps.iter().any(|dep| planned.contains(dep.as_str())))
    })
}

/// Cloud wrappers do not wire scheduler dependencies: their generated
/// `submit.sh` submits every manifest immediately (in plan order) without
/// dependency links (issue #1652 review). One helper so every hint and
/// doc-facing warning uses the same honest wording.
pub(super) fn cloud_wrapper_warning(backend: &ClusterBackend) -> String {
    format!(
        "the generated submit.sh for {backend} does not wire job dependencies — it submits \
         all jobs immediately (in plan order) without dependency links"
    )
}

/// Next-step guidance lines printed after `cluster submit` writes the
/// per-rule scripts/manifests (issue #1652).
///
/// Flat plans keep the historical lines verbatim. A plan with dependency
/// edges never presents the flat scheduler glob/manifest loop as an
/// unqualified next step when no `submit.sh` was written: it labels the
/// manual command as ignoring dependency ordering and points at
/// `--with-dependencies` (HPC schedulers) or `run --profile` (cloud
/// backends, whose generated `submit.sh` does not wire job dependencies).
/// Dry runs lead with the wrapper-generation or `run --profile` instruction
/// and only offer the flat command as a labelled manual fallback.
pub(super) fn submit_next_step_lines(
    backend: &ClusterBackend,
    dir: &str,
    selector: Option<&str>,
    has_dependencies: bool,
    dry_run: bool,
    with_dependencies: bool,
) -> Vec<String> {
    let flat = oxo_flow_core::cluster::submit_invocation_hint(backend, dir, selector);
    let wrapper = Path::new(dir).join("submit.sh");
    let wrapper_cmd = format!("bash {}", wrapper.display());
    let manual_label = "  Manual submit (ignores dependencies):";

    if !has_dependencies {
        return if with_dependencies && !dry_run {
            vec![
                format!("  Submit with: {wrapper_cmd}"),
                format!("  Or manually: {flat}"),
            ]
        } else if dry_run {
            vec![
                "  DRY-RUN: review the scripts, then submit with:".to_string(),
                format!("    {flat}"),
            ]
        } else {
            vec![format!("  Submit with: {flat}")]
        };
    }

    let cloud_warning = cloud_wrapper_warning(backend);

    if with_dependencies && !dry_run {
        let mut lines = vec![format!("  Submit with: {wrapper_cmd}")];
        if !backend.is_hpc_scheduler() {
            lines.push(format!(
                "  Warning: {cloud_warning}. For dependency-ordered execution use \
                 `oxo-flow run --profile <NAME>`."
            ));
        }
        lines.push(format!(
            "  Or manually (ignores dependency ordering): {flat}"
        ));
        return lines;
    }

    if dry_run {
        let mut lines = vec![
            "  DRY-RUN: this plan has rule dependencies; the manual command below ignores \
             dependency ordering."
                .to_string(),
        ];
        if backend.is_hpc_scheduler() {
            if with_dependencies {
                lines.push(
                    "  Recommended: submit.sh is omitted in --dry-run; re-run without \
                     --dry-run (keeping --with-dependencies), then submit with:"
                        .to_string(),
                );
            } else {
                lines.push(
                    "  Recommended: re-run without --dry-run and with --with-dependencies \
                     to generate a dependency-aware submit.sh, then submit with:"
                        .to_string(),
                );
            }
            lines.push(format!("    {wrapper_cmd}"));
        } else {
            let detail = if with_dependencies {
                "submit.sh is omitted in --dry-run — re-run without --dry-run \
                 (keeping --with-dependencies) to write it"
            } else {
                "to write submit.sh instead, re-run without --dry-run and with \
                 --with-dependencies"
            };
            lines.push(format!(
                "  Recommended: use `oxo-flow run --profile <NAME>` for dependency-ordered \
                 execution; {detail}. Note: {cloud_warning}."
            ));
        }
        lines.push(manual_label.to_string());
        lines.push(format!("    {flat}"));
        return lines;
    }

    let mut lines = vec![
        "  Warning: this plan has rule dependencies; the manual command below ignores \
         dependency ordering."
            .to_string(),
    ];
    if backend.is_hpc_scheduler() {
        lines.push(
            "  Recommended: re-run with --with-dependencies to generate a dependency-aware \
             submit.sh, then submit with:"
                .to_string(),
        );
        lines.push(format!("    {wrapper_cmd}"));
    } else {
        lines.push(format!(
            "  Recommended: use `oxo-flow run --profile <NAME>` for dependency-ordered \
             execution. Re-running with --with-dependencies only writes submit.sh; \
             {cloud_warning}."
        ));
    }
    lines.push(manual_label.to_string());
    lines.push(format!("    {flat}"));
    lines
}

#[allow(clippy::too_many_arguments)] // forwards every `cluster submit` CLI field once
pub(super) fn submit_command(
    workflow: PathBuf,
    backend: Option<String>,
    queue: Option<String>,
    account: Option<String>,
    walltime: Option<String>,
    extra_args: Vec<String>,
    singularity_sifs: Vec<String>,
    output: PathBuf,
    target: Vec<String>,
    module: Vec<String>,
    dry_run: bool,
    with_dependencies: bool,
) -> Result<()> {
    // The backend is validated before any workflow is read: a typo
    // must not cost a parse, let alone reach a queue.
    let cluster_backend = resolve_backend(backend.as_deref())?;

    // The scripts run in the workflow's own directory: that is where their
    // `logs/` directory is created below, and a relative `cd` would
    // otherwise make the job run in whatever directory the submitter
    // happened to use (audit finding). Resolved before parsing so the
    // duplicate-owner collision warning (issue #1678) and the `when`
    // runtime-reader workdir both use it.
    let cluster_workdir = workflow
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut config = WorkflowConfig::from_file_with_discovery_fallback_and_workdir(
        &workflow,
        None,
        Some(cluster_workdir.as_path()),
    )
    .with_context(|| format!("failed to parse {}", workflow.display()))?;

    // Expand wildcards before the DAG is built, exactly as `run`
    // does (issue #74 phase 1). Without this a scatter rule stays a
    // single template and the generated script submits a literal
    // `{sample}` to the scheduler.
    config.apply_defaults();
    config.when_workdir = Some(cluster_workdir.clone());
    config
        .expand_wildcards()
        .context("failed to expand wildcard rules")?;

    // Same config-aware DAG construction `run` uses (audit finding:
    // the plain constructor left `{config.x}` unexpanded, so edges
    // between a producer's declared output and a consumer's concrete
    // input were lost and the generated scripts had no dependencies).
    // One map serves the whole command (DAG edges, when-gating, and
    // script rendering below) — computing it once keeps the three
    // consumers in sync by construction.
    let wildcard_values = crate::commands::run::config_placeholder_values(&config.config);
    let dag = WorkflowDag::from_config(&config).context("failed to build workflow DAG")?;

    // --module partial runs (issue #112 elasticity) — the same
    // resolution `run` and `dry-run` use: each module name resolves
    // to its rules plus the host producers of its declared concrete
    // inputs, unioned into --target for the ordering machinery below.
    let mut target = target;
    for m in &module {
        match config.module_closure(m) {
            Some(names) => target.extend(names),
            None => {
                let known: Vec<&String> = config.module_rules.keys().collect();
                return Err(anyhow::anyhow!(
                    "unknown module '{m}' — known modules: {}",
                    if known.is_empty() {
                        "(none — no [[include]] modules)".to_string()
                    } else {
                        known
                            .iter()
                            .map(|k| k.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    }
                ));
            }
        }
    }

    // Targeted cluster runs close over the INSTANTIATED DAG
    // (issue #247): when-gated instances never enter the set. Compute the
    // false-`when` seed set for BOTH full and targeted runs (issue #1659
    // review): a full-run order keeps the direct seeds so a live executor
    // can count their skip once, but standalone `cluster submit` has no
    // executor — it must prune them exactly as `run --profile` / `dry-run`
    // do, or a `when = "false"` rule carrying `scratch`/`localrule`/
    // `checkpoint` would be rejected while the runnable surfaces accept it.
    let when_false_rules = crate::commands::run_preview::when_false_rules(
        &config,
        &wildcard_values,
        Some(&cluster_workdir),
    );
    let order = if target.is_empty() {
        // When-aware closure (#882/#883), same as the `run` command:
        // raw `execution_order` would send consumers of when-gated
        // producers to the cluster and fail them on absent files.
        let (filtered, pruned) = dag
            .execution_order_for_targets_skipping_with_source_check(
                &[],
                &when_false_rules,
                // Pre-built inputs (atacseq bwa_mem finding): the
                // generated scripts run in the workflow's own
                // directory, so existence anchors there.
                &|path| {
                    let p = Path::new(path);
                    if p.is_absolute() {
                        p.exists()
                    } else {
                        workflow.parent().unwrap_or(Path::new(".")).join(p).exists()
                    }
                },
            )
            .with_context(|| "failed to compute full-run execution order")?;
        for rule_name in &pruned {
            eprintln!(
                "{} rule '{rule_name}' is unreachable — its upstream is when-gated false; removed from the full-run execution set",
                "Note:".yellow()
            );
        }
        let mut when_skipped = Vec::new();
        let filtered: Vec<String> = filtered
            .into_iter()
            .filter(|name| {
                if when_false_rules.contains(name) {
                    when_skipped.push(name.clone());
                    false
                } else {
                    true
                }
            })
            .collect();
        for rule_name in when_skipped {
            eprintln!(
                "{} rule '{rule_name}' is when-gated false — it never runs; removed from the full-run execution set",
                "Note:".yellow()
            );
        }
        filtered
    } else {
        let target_refs: Vec<&str> = target.iter().map(String::as_str).collect();
        let (filtered, skipped_targets) = dag
            .execution_order_for_targets_skipping_with_source_check(
                &target_refs,
                &when_false_rules,
                // Pre-built inputs (atacseq bwa_mem finding): the
                // generated scripts run in the workflow's own
                // directory, so existence anchors there.
                &|path| {
                    let p = Path::new(path);
                    if p.is_absolute() {
                        p.exists()
                    } else {
                        workflow.parent().unwrap_or(Path::new(".")).join(p).exists()
                    }
                },
            )
            .with_context(|| "failed to resolve target rules")?;
        for skipped in &skipped_targets {
            eprintln!(
                "{} target '{skipped}' is when-gated false — it never runs; removed from the execution set (its upstream was pruned too)",
                "Note:".yellow()
            );
        }
        filtered
    };

    // Issue #1659: the cluster-only plan gates apply to `cluster submit`
    // (both a real submit and `--dry-run`) exactly as they do to `run
    // --profile` — refuse `checkpoint = true`, `localrule = true`, and
    // `scratch = true` with the shared actionable message BEFORE creating
    // the output directory or rendering any job script / wrapper. `order`
    // already holds the wildcard-expanded instance names, so defaulted and
    // discovered sample instances are named individually. Deferred
    // `output_pattern` consumer templates whose producer is in the plan are
    // inspected conservatively too (their runtime instance names are not
    // known yet; the template name is reported).
    let order_refs: Vec<&str> = order.iter().map(String::as_str).collect();
    let mut plan_gate_rules: Vec<(&str, &oxo_flow_core::rule::Rule)> = order_refs
        .iter()
        .filter_map(|name| config.get_rule(name).map(|rule| (*name, rule)))
        .collect();
    plan_gate_rules.extend(
        crate::commands::cluster_plan_gates::deferred_output_pattern_consumer_candidates(
            &config,
            &order_refs,
        ),
    );
    crate::commands::cluster_plan_gates::reject_all(plan_gate_rules)?;

    // Issue #1663: `[cluster.placement]` selects a partition/node per
    // submission at submit time, which static `cluster submit` scripts
    // cannot express; validate first (so invalid keys/values and non-HPC
    // backends report their actionable error) and then fail closed rather
    // than silently emitting scripts that ignore the policy.
    if let Some(placement) = config
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.placement.as_ref())
    {
        oxo_flow_core::placement::validate_placement(placement, cluster_backend)
            .map_err(|message| anyhow::anyhow!("{message}"))?;
        return Err(anyhow::anyhow!(
            "[cluster.placement] is resolved per submission at submit time and cannot be \
             baked into the static scripts rendered by `cluster submit` — use \
             `oxo-flow run --profile <NAME>` for dynamic placement, or remove \
             [cluster.placement]"
        ));
    }

    // Issue #1787: a workflow's `[cluster.volume]` is carried into the job
    // config for the backends that render it (Kubernetes and the cloud batch
    // backends), and fails closed for an HPC scheduler that would silently
    // ignore it. The same shared validator guards `run --profile`.
    let volume = config
        .cluster
        .as_ref()
        .and_then(|cluster| cluster.volume.clone());
    oxo_flow_core::cluster::validate_volume_for_backend(volume.as_ref(), cluster_backend)
        .map_err(|message| anyhow::anyhow!("{message}"))?;

    // Issue #1794: `--queue`, `--account` and `--extra-arg` are interpolated
    // into scheduler directives (`#SBATCH`/`#PBS`/`#$`/`#BSUB`) — reject
    // control characters, option-shaped values and non-flag extra args
    // before any script is rendered (the renderers validate again at the
    // choke point).
    oxo_flow_core::cluster::validate_cluster_directives(
        queue.as_deref(),
        account.as_deref(),
        &extra_args,
    )
    .map_err(|message| anyhow::anyhow!("{message}"))?;

    let cluster_config = oxo_flow_core::cluster::ClusterJobConfig {
        backend: cluster_backend,
        queue: queue.clone(),
        account: account.clone(),
        walltime: walltime.clone(),
        extra_args: extra_args.clone(),
        // Scope Job names to this submission directory so re-rendering
        // into the same directory stays idempotent while a different
        // directory never collides (issue #1158).
        name_scope: Some(output.to_string_lossy().into_owned()),
        volume,
    };

    // A dry run writes the very scripts a real submit would: an HPC
    // user asks for one to read the #SBATCH headers before the queue
    // sees them. Nothing is submitted — the wrapper is left out and
    // the summary says so (the old dry run generated nothing at all,
    // so there was nothing to review).
    std::fs::create_dir_all(&output)?;

    // The rendered scripts declare `#SBATCH --output=logs/<rule>.out`
    // and slurmd opens that file at job launch — before the script
    // body's `mkdir -p logs` runs. Create the directory now (issue #74
    // phase-1 note 2).
    if let Some(wf_dir) = workflow.parent() {
        std::fs::create_dir_all(wf_dir.join("logs"))?;
    }

    if dry_run {
        eprintln!(
            "{} (dry-run) generating {} job scripts for {} rule instances — \
             nothing is submitted, and submit.sh is omitted",
            "Cluster:".bold().yellow(),
            cluster_backend,
            order.len()
        );
    } else {
        eprintln!(
            "{} Generating {} job scripts for {} rule instances — \
             `cluster submit` never submits; hand the scripts to the scheduler yourself",
            "Cluster:".bold().cyan(),
            cluster_backend,
            order.len()
        );
    }

    // Environment resolver and submit-host SIF cache share the local
    // executor's default cache directory (issue #136 tier-2 audit; #1600).
    let sif_cache_dir = crate::commands::run_cluster::cluster_env_cache_dir(None, &cluster_workdir);
    // Issue #1605: operator backend preference applies to the generated job
    // scripts as well, and the same plan-time gates as `run`/`dry-run` apply
    // — an ambiguous/operator-excluded spec or a host-effective selection that
    // would silently drop `gpus` must fail before any script is rendered.
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(&config)?;
    crate::commands::env_prefer::validate_environment_selection(
        &config,
        operator_prefer.as_deref(),
    )?;
    let env_resolver =
        oxo_flow_core::environment::EnvironmentResolver::with_cache_dir(&sif_cache_dir)
            .with_operator_prefer(operator_prefer);

    // Operator URI→SIF map from the workflow's own optional `[cluster]`
    // block plus repeatable `--singularity-sif URI=PATH` CLI overrides
    // (issue #1600), validated once before any rule is rendered.
    let mut cli_mapping = std::collections::BTreeMap::new();
    for value in singularity_sifs {
        let Some((uri, path)) = value.split_once('=') else {
            return Err(anyhow::anyhow!(
                "invalid --singularity-sif '{value}': expected URI=PATH \
                 (e.g. docker://quay.io/biocontainers/bwa:0.7.17=/shared/sifs/bwa.sif)"
            ));
        };
        if uri.is_empty() || path.is_empty() || !uri.contains("://") {
            return Err(anyhow::anyhow!(
                "invalid --singularity-sif '{value}': expected URI=PATH \
                 (e.g. docker://quay.io/biocontainers/bwa:0.7.17=/shared/sifs/bwa.sif)"
            ));
        }
        cli_mapping.insert(uri.to_string(), path.to_string());
    }
    let mut sif_mapping = config
        .cluster
        .as_ref()
        .map(|cluster| cluster.singularity_sifs.clone())
        .unwrap_or_default();
    sif_mapping.extend(cli_mapping);
    crate::commands::run_cluster::validate_singularity_sifs(&sif_mapping, cluster_backend)?;

    // issue #1013 C2: the run driver exports the run's scratch
    // directory into every job shell; this standalone path must
    // honor `[engine] tmp_dir` / OXO_FLOW_TMPDIR the same way or
    // the two paths silently disagree (tx-ubuntu user-sim finding).
    // Resolved once here — the mkdir fail-fast matches the run path.
    let tmp_dir = crate::commands::run::tmp_dir_resolved(
        config.engine.as_ref().and_then(|e| e.tmp_dir.clone()),
        &cluster_workdir,
    )?;

    // Sensitive config values (issue #1120, audit RB-12): every
    // backend renders a job artifact from each rule's expanded
    // command, so `cluster submit` routes the same
    // `OXO_FLOW_SENSITIVE_<n>` references the live run path does —
    // before the environment wrapper is built, so docker/singularity
    // forward by name. One binding table for the whole command keeps
    // the names consistent across every rule. HPC scripts then source
    // a private (0o600) env file beside the script; cloud bodies
    // carry the reference into their own secret channel.
    let sensitive_bindings = oxo_flow_core::executor::process::sensitive_bindings(
        &crate::commands::run::findings::sensitive_values_of(&config),
    );
    // Script-based schedulers copy the script into scheduler-visible
    // storage, so the value can only travel in the sidecar env file.
    let hpc_scripts = cluster_backend.is_hpc_scheduler();
    let mut secret_env_files: Vec<std::path::PathBuf> = Vec::new();
    let executor = oxo_flow_core::backend::cluster::ClusterExecutor::new(
        cluster_backend,
        cluster_config.clone(),
    )
    .with_secret_refs(oxo_flow_core::backend::secret_refs_from_env());

    // Workflow-level terminal hooks (on_complete/on_error) are owned by
    // the CLI run loop, which `cluster submit` never enters, so they
    // would be silently dropped (issue #1340). Reject before rendering
    // any script. The hook fields come from the shared
    // `WorkflowMeta::lifecycle_hooks` definition.
    for (field, hook) in config.workflow.lifecycle_hooks() {
        if hook.is_some() {
            return Err(anyhow::anyhow!(
                "workflow-level lifecycle hook `{field}` is not supported by \
                 `cluster submit` — the CLI run loop that fires it is not entered on the \
                 cluster path, so the hook would be silently dropped; remove it or run \
                 the workflow on the local path (`oxo-flow run`) instead"
            ));
        }
    }

    // Per-submission pre_exec marker token (issue #1599 re-review finding
    // 2): standalone `cluster submit` uses its own namespace so its markers
    // can never collide with a `run --profile` submission or a later run.
    let pre_exec_token = oxo_flow_core::executor::process::new_pre_exec_token("submit");
    // One memo for the whole script-generation pass: a cached SIF shared by
    // several rule instances is hashed once and collisions fail closed across
    // every rule rendered by this submission (issue #1600 delta review).
    let mut sif_memo = oxo_flow_core::environment::SingularitySifMemo::default();
    for rule_name in &order {
        let rule = config
            .get_rule(rule_name)
            .ok_or_else(|| anyhow::anyhow!("rule '{}' not found in workflow", rule_name))?;
        // Merge this instance's own fan-out bindings exactly as the live
        // `run --profile` path does (issue #1599 re-review finding 4), so
        // instance-scoped placeholders resolve identically on both paths.
        let rendering_values =
            crate::commands::run::rule_placeholder_values(&config, rule_name, &wildcard_values);

        // Cluster-only directives (`localrule`, `scratch`, `checkpoint`) are
        // refused up front by the shared plan gates (issue #1659) before any
        // output directory or script is written.

        // `pre_exec` is rendered into the job script itself (issue
        // #1599) via `build_execution_command_with_pre_exec` below, so
        // it runs on the compute node before the rule shell with a
        // fail-fast guard. `on_success` / `on_failure` still fire on
        // the submit host after the job settles — `cluster submit`
        // only renders scripts and has no settle loop, so a declared
        // on_success/on_failure would be silently dropped (issue
        // #1340). Refuse to render a script, naming the rule and the
        // hook field, rather than no-op it. The hook fields come from
        // the shared `Rule::lifecycle_hooks` definition (reuse, never
        // retype).
        for (field, hook) in rule.lifecycle_hooks() {
            if field != "pre_exec" && hook.is_some() {
                return Err(anyhow::anyhow!(
                    "lifecycle hook `{field}` on rule '{rule_name}' is not supported by \
                     `cluster submit` — the settle loop that fires it is not entered on \
                     the cluster-submit path, so the hook would be silently dropped on \
                     the scheduler; remove it or run the workflow with `run --profile` \
                     or on the local path (`oxo-flow run`) instead"
                ));
            }
        }

        let shell_cmd =
            match oxo_flow_core::executor::process::build_execution_command_with_pre_exec(
                rule,
                &rendering_values,
                &config.workflow.interpreter_map,
                oxo_flow_core::scheduler::detect_system_limits(),
                rule_name,
                &pre_exec_token,
            ) {
                Ok(Some(cmd)) => cmd,
                Ok(None) => {
                    eprintln!(
                        "  {} {} — no shell command or script, skipping",
                        "⊘".yellow(),
                        rule_name
                    );
                    continue;
                }
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("rule '{rule_name}' command construction failed")
                    });
                }
            };

        // Parity with `run --profile` (issue #1599 re-review finding 4):
        // the configured shell prelude goes inside the environment wrapper
        // (same ordering as `build_rule`), so submit-rendered scripts carry
        // the same fail-fast semantics as the live cluster path.
        let shell_cmd = config.defaults.apply_shell_prelude(&shell_cmd);

        // Same unbound-placeholder gate the cluster run applies before
        // submitting (issue #1599 re-review finding 4): an unresolved brace
        // token in the body or rendered pre_exec would ship literally to the
        // scheduler. Mirrors `reject_unbound_placeholders` (same strip +
        // evaluate helpers).
        {
            let enabled = oxo_flow_core::config::resolve_placeholder_gate(
                config
                    .engine
                    .as_ref()
                    .and_then(|engine| engine.strict_placeholders),
            );
            let scanned_body = oxo_flow_core::wildcard::strip_shell_comments(&shell_cmd);
            let limits = oxo_flow_core::scheduler::detect_system_limits();
            let scanned_pre = rule
                .pre_exec
                .as_deref()
                .map(|pre| {
                    let rendered = oxo_flow_core::executor::process::render_shell_command(
                        pre,
                        rule,
                        &rendering_values,
                        limits,
                    );
                    oxo_flow_core::wildcard::strip_shell_comments(&rendered)
                })
                .unwrap_or_default();
            let outcome = oxo_flow_core::executor::placeholder_gate::evaluate(
                [scanned_body.as_str(), scanned_pre.as_str()],
                enabled,
            );
            if !outcome.fatal.is_empty() {
                return Err(anyhow::anyhow!(
                    "rule '{rule_name}' has unresolved placeholder(s) in its rendered command: {} — \
                     the remote job would receive the literal brace token; fix the value source or \
                     run the workflow with `run --profile` / `oxo-flow run`",
                    outcome.tokens(&outcome.fatal)
                ));
            }
        }

        // Replace sensitive literals with their shared references
        // BEFORE the environment wrapper is built, so the wrapper
        // itself (and the manifest it feeds) never sees the value.
        let shell_cmd = if sensitive_bindings.is_empty() {
            shell_cmd
        } else {
            oxo_flow_core::executor::process::route_sensitive_values_with_bindings(
                &shell_cmd,
                &sensitive_bindings,
            )
            .0
        };
        // Issue #1603: the bare rendered rule shell (post-routing, with the
        // same scratch exports) beside the environment wrapper below.
        let unwrapped_with_tmp = match tmp_dir.as_deref() {
            Some(tmp) => oxo_flow_core::backend::with_tmp_dir_exports(&shell_cmd, tmp),
            None => shell_cmd.clone(),
        };
        // Same shell-safety gate the local executor runs before spawning
        // (issue #1599 review finding), on the post-routing unwrapped shell —
        // matching run_cluster's `unwrapped_shell_cmd` (scratch exports
        // included). Running after routing keeps secret literals out of gate
        // errors and stops a secret-shaped token from false-rejecting. The
        // unwrapped shell already embeds the rendered pre_exec, so one check
        // covers both (issue #1603 review).
        oxo_flow_core::executor::validate_shell_safety_in_workdir(
            &unwrapped_with_tmp,
            &cluster_workdir,
        )
        .map_err(|e| anyhow::anyhow!("rule {rule_name} rendered command rejected: {e}"))?;

        // Render through the ExecutorBackend trait (issue #78): the
        // command stays a thin render layer over the same directive
        // generator the live submit path uses.
        let wrapped_cmd = env_resolver
            .wrap_command_with_env(
                &shell_cmd,
                &rule.environment,
                &rule.envvars,
                Some(&rule.resources),
                &cluster_workdir,
            )
            .map_err(|e| anyhow::anyhow!("environment wrapping failed: {}", e))?;
        let mut wrapped_cmd = match tmp_dir.as_deref() {
            Some(tmp) => oxo_flow_core::backend::with_tmp_dir_exports(&wrapped_cmd, tmp),
            None => wrapped_cmd,
        };
        // HPC: the value rides a private env file beside the script,
        // which the job shell sources before the wrapped command. The
        // script itself carries only the reference. A dry run renders
        // the very script a submit would but never writes the secret
        // file (a preview must not persist values).
        if hpc_scripts {
            let refs = oxo_flow_core::executor::process::sensitive_env_refs(&wrapped_cmd);
            if !refs.is_empty() {
                let env_path = output.join(format!("{rule_name}.secrets.env"));
                if !dry_run {
                    oxo_flow_core::backend::write_sensitive_env_file(
                        &env_path,
                        &sensitive_bindings,
                        &refs,
                        env_resolver
                            .selected_backend_or_offline_with_env(&rule.environment, &rule.envvars),
                    )
                    .map_err(|e| anyhow::anyhow!("cannot write {}: {e}", env_path.display()))?;
                    secret_env_files.push(env_path.clone());
                }
                wrapped_cmd = format!(
                    "{} && {}",
                    oxo_flow_core::backend::source_sensitive_env_file(&env_path),
                    wrapped_cmd
                );
            }
        }
        let mut scheduled = oxo_flow_core::backend::ScheduledRule {
            rule: rule.clone(),
            // The standalone `cluster submit` command has no
            // expansion templates to consult — an instance maps to
            // itself.
            template: rule_name.clone(),
            // Issue #1388: pair the rendered environment with the
            // wrapper-free command, so `cluster submit -b kubernetes`
            // renders an image-renderable environment exactly like
            // `run --profile` does. The scratch exports ride both
            // forms.
            container_image: oxo_flow_core::backend::container_image_render_with_resolver(
                rule,
                &unwrapped_with_tmp,
                &env_resolver,
            ),
            // Issue #1605: record the backend the resolver selected for the
            // instance (operator preference + host capability), so the
            // checkpoint/report attributes the job to the backend that
            // actually wrapped its command.
            selected_backend: (!rule.environment.is_empty()).then(|| {
                env_resolver
                    .selected_backend_or_offline_with_env(&rule.environment, &rule.envvars)
                    .to_string()
            }),
            shell_cmd: wrapped_cmd,
            // Issue #1603: the bare rendered rule shell, used by the
            // shell-safety gate instead of the escaped wrapper.
            unwrapped_shell_cmd: unwrapped_with_tmp,
            workdir: cluster_workdir.clone(),
            dependencies: dag.dependencies(rule_name).unwrap_or_default(),
            wildcard_values: wildcard_values.clone(),
        };
        // Issue #1600: HPC jobs share the submit host's filesystem, so
        // singularity pull URIs resolve to local SIF paths here (pulled or
        // mapped) and the wrapper is rewritten before the script is rendered.
        if hpc_scripts {
            let resolution = oxo_flow_core::backend::resolve_rule_singularity_sif(
                &mut scheduled,
                &env_resolver,
                SingularitySifOptions {
                    cache_dir: &sif_cache_dir,
                    mapping: &sif_mapping,
                    dry_run,
                    allow_pull: true,
                },
                &mut sif_memo,
            )?;
            if dry_run
                && let Some(res) = &resolution
                && let Some(uri) = &res.pull_uri
                && !res.pulled
            {
                eprintln!(
                    "  {} dry-run: would pull singularity image {uri} to {}",
                    "Note:".yellow(),
                    res.path.display()
                );
            }
        }
        let script = executor.render_script(&scheduled)?;

        let ext = oxo_flow_core::cluster::job_file_extension(&cluster_backend);
        let script_path = output.join(format!("{rule_name}.{ext}"));
        std::fs::write(&script_path, &script)?;
        eprintln!("  {} {}", "✓".green(), script_path.display());
    }

    // The sidecar files hold the routed values until the operator
    // removes them: this path has no driver to notice job completion.
    // The `run --profile` path deletes its own copy as each job
    // settles (issue #1120 / RB-12).
    if !secret_env_files.is_empty() {
        eprintln!(
            "\n{} {} secret env file(s) written with mode 0600: {}",
            "Warning:".bold().yellow(),
            secret_env_files.len(),
            secret_env_files
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        );
        eprintln!(
            "  The job shells source them; remove them after the run finishes \
             (nothing deletes them automatically on this path)."
        );
    }

    // Generate submit wrapper if requested
    let has_dependencies = plan_has_dependencies(&dag, &order);
    let output_dir = output.display().to_string();
    if with_dependencies && !dry_run {
        let submit_script = generate_submit_wrapper(
            &cluster_backend,
            &order,
            &dag,
            &output,
            cluster_config.queue.as_deref(),
        )?;
        let submit_path = output.join("submit.sh");
        std::fs::write(&submit_path, submit_script)?;
        let wrapper_label = if cluster_backend.is_hpc_scheduler() {
            "dependency-aware submit script"
        } else {
            "submit script; no scheduler dependency links"
        };
        eprintln!(
            "  {} {} ({wrapper_label})",
            "✓".green(),
            submit_path.display()
        );

        eprintln!(
            "\n{} {} scripts written to {}",
            "Done:".bold(),
            order.len() + 1,
            output.display()
        );
    } else {
        eprintln!(
            "\n{} {} scripts written to {}",
            "Done:".bold(),
            order.len(),
            output.display()
        );
    }
    for line in submit_next_step_lines(
        &cluster_backend,
        &output_dir,
        cluster_config.queue.as_deref(),
        has_dependencies,
        dry_run,
        with_dependencies,
    ) {
        eprintln!("{line}");
    }
    Ok(())
}
