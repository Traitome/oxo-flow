//! Plan-time pre-flight: the run-setup/planning phases, the backend
//! pre-flight, budget validators, and disk feasibility (#948 P2-5,
//! #1490 C1). The gate functions live in this file; the multi-phase
//! orchestrators live in the cohesive submodules below.

mod checkpoint;
mod plan;
mod setup;

pub(crate) use checkpoint::*;
pub(crate) use plan::*;
pub(crate) use setup::*;

use super::config_placeholder_values;
use super::findings::{known_modules_hint, undefined_config_findings};
use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::rule::Rule;
use std::path::Path;

/// Marker phrase identifying the BioType type-admission bail (issue
/// #1265). Owned by `oxo-flow-core::types` next to the gate that produces
/// the findings, so the CLI and the web admission errors share ONE phrase
/// instead of hand-retyped copies (issue #1352 F1). The repair loop
/// recognizes this bail by the marker and routes it through the
/// verified-repair machinery; the eval harness greps the phrase too, so the
/// wording is a contract: do not reword it.
pub(crate) use oxo_flow_core::types::TYPE_ADMISSION_MARKER;

/// The shared pre-DAG gate `run` and `dry-run` both apply (issue #142 H1,
/// #112): a typo'd `{config.*}` key or an unknown `--module` must abort
/// before any file is touched, and the DAG builds with the same
/// placeholder expansion on both paths. Caller-specific `--json` failure
/// emission stays with the caller.
pub(crate) fn build_dag_and_targets(
    config: &WorkflowConfig,
    target: Vec<String>,
    module: &[String],
) -> Result<(WorkflowDag, Vec<String>)> {
    let e005 = undefined_config_findings(config);
    if !e005.is_empty() {
        anyhow::bail!(
            "workflow references undefined config variables — fix before running:\n  {}",
            e005.join("\n  ")
        );
    }

    // E026 (issue #1605): an environment declaring more than one backend
    // without an explicit `prefer` order — or a malformed `prefer` list or
    // operator-excluded backend — must fail at plan time exactly as
    // `validate` reports it, never silently pick a backend by source order.
    // The same helper gates `cluster submit` and lock paths, including the
    // host-effective GPU passthrough check.
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(config)?;
    crate::commands::env_prefer::validate_environment_selection(
        config,
        operator_prefer.as_deref(),
    )?;

    // E024 (issue #1463 F1): an engine-reserved placeholder that can never
    // be bound on its surface is a guaranteed execution-time failure. Catch
    // it at plan time like E005 so `run` and `dry-run` cannot disagree with
    // `validate`/`lint`. The documented `strict_placeholders` escape hatch
    // softens the gate for command/envvars/parameter tokens (the executor's
    // own gate is warn-only too), but a bare reserved token in an OUTPUT
    // PATH is rejected unconditionally by the output-path gate — the escape
    // hatch cannot make that run succeed, so the plan gate fails closed.
    let reserved = oxo_flow_core::format::reserved_placeholder_findings(config);
    if !reserved.is_empty() {
        let unconditional =
            oxo_flow_core::format::unconditional_reserved_placeholder_findings(config);
        let gate_on = oxo_flow_core::config::resolve_placeholder_gate(
            config.engine.as_ref().and_then(|e| e.strict_placeholders),
        );
        if !unconditional.is_empty() {
            anyhow::bail!(
                "workflow references engine-reserved placeholders that can never be executed — \
                 output paths are never placeholder-rendered, so the strict_placeholders escape \
                 hatch cannot make this run succeed; fix before running:\n  {}",
                unconditional.join("\n  ")
            );
        }
        if gate_on {
            anyhow::bail!(
                "workflow references engine-reserved placeholders with no binding — fix \
                 before running (or set [engine] strict_placeholders = false to execute \
                 with the literal tokens):\n  {}",
                reserved.join("\n  ")
            );
        }
        for finding in &reserved {
            eprintln!("  {} {finding}", "Warning:".bold().yellow());
        }
    }

    let dag = WorkflowDag::from_rules_with_config(
        &config.rules,
        &config_placeholder_values(&config.config),
    )
    .context("failed to build workflow DAG")?;

    if let Err(type_errors) = oxo_flow_core::types::validate_workflow_types(config, &dag) {
        let findings = type_errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n  ");
        anyhow::bail!("{TYPE_ADMISSION_MARKER} — fix before running:\n  {findings}");
    }

    // --module partial runs (issue #112 elasticity): each module name
    // resolves to its rules plus the host producers of its declared
    // concrete inputs; upstream DAG dependents come via the target
    // machinery below.
    let mut target = target;
    for m in module {
        match config.module_closure(m) {
            Some(names) => target.extend(names),
            None => anyhow::bail!(
                "unknown module '{m}' — known modules: {}",
                known_modules_hint(&config.module_rules)
            ),
        }
    }
    Ok((dag, target))
}

/// One consolidated backend-availability failure from the run pre-flight:
/// identical (backend, message) pairs across a cohort's instances collapse
/// into a single entry whose `count` says how many pending rules share it.
#[derive(Debug, PartialEq)]
pub(crate) struct BackendPreflightFailure {
    pub(crate) kind: String,
    pub(crate) message: String,
    pub(crate) example_rule: String,
    pub(crate) spec: String,
    pub(crate) count: usize,
}

impl std::fmt::Display for BackendPreflightFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{kind}: {message} — required by {count}, e.g. `{example_rule}` (environment: {spec})",
            kind = self.kind,
            message = self.message,
            count = oxo_flow_core::plural(self.count, "pending rule", "pending rules"),
            example_rule = self.example_rule,
            spec = self.spec,
        )?;
        // A spec defect already names its remedy in the message; appending
        // the generic install hint would contradict it. Empty hint = none.
        let hint = backend_install_hint(self);
        if !hint.is_empty() {
            write!(f, "; {hint}")?;
        }
        Ok(())
    }
}

/// Remediation hint for a preflight failure. The failure MODE decides the
/// advice (issue #848): a missing pixi MANIFEST is a workflow defect —
/// advise creating/correcting the declared file; a missing backend BINARY
/// is an environment defect — advise installing the tool.
pub(crate) fn backend_install_hint(failure: &BackendPreflightFailure) -> &'static str {
    // Manifest/environment-file "not found" modes apply only to the
    // file-backed backends; module failures can also say "not found" (for
    // example an unresolvable module name) and must reach the module hints
    // below instead of being treated as a workflow-file defect.
    if failure.message.contains("not found")
        && matches!(failure.kind.as_str(), "pixi" | "conda" | "mamba")
    {
        return match failure.kind.as_str() {
            "pixi" => {
                "create the manifest or correct the rule's `pixi` path (resolved relative to the workflow directory)"
            }
            "conda" | "mamba" => {
                "create the environment file or correct the rule's conda/mamba path (resolved relative to the workflow directory)"
            }
            _ => "",
        };
    }
    // A spec defect (e.g. a conda YAML with an empty `dependencies:` list)
    // is a workflow error, not a missing tool — installing the backend
    // cannot fix it, and the message already names the remedy
    // (journey-power P4).
    if failure.message.contains("declares no dependencies") {
        return "";
    }
    // Issue #1605: selection-level failures name the remedy themselves —
    // no install hint applies to a preference that excludes every declared
    // backend, and a multi-candidate miss needs "install one of these".
    if failure.message.starts_with("operator backend preference") {
        return "adjust OXO_FLOW_ENV_PREFER / [cluster] environment_prefer, or declare a backend the preference allows";
    }
    if failure.message.starts_with("`prefer = [") {
        return "add a backend named in `prefer` to the rule's environment, or correct `prefer`";
    }
    if failure
        .message
        .starts_with("no usable environment backend among [")
    {
        return "install at least one of the listed candidate backends or make one available on PATH";
    }
    if failure
        .message
        .starts_with("environment.modules is combined")
    {
        return "";
    }
    if failure.message.starts_with("unresolvable module(s)") {
        return "correct the declared module name(s), MODULEPATH, or rule envvars so the host module system can resolve them";
    }
    if failure.kind == "modules"
        && (failure.message.starts_with("environment modules command")
            || failure.message.contains("timed out"))
    {
        return "fix or remove the broken module command (module/modulecmd/LMOD_CMD) so its version probe succeeds, or raise OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS";
    }
    if failure
        .message
        .starts_with("environment declares multiple backends")
    {
        return "add `prefer = [\"…\"]` naming the backends in priority order, or declare a single backend";
    }
    if failure.message.contains("in prefer list") {
        return "";
    }
    match failure.kind.as_str() {
        "pixi" => "install pixi (https://pixi.sh) and ensure it is on PATH",
        "mamba" => "install mamba or micromamba and ensure it is on PATH",
        "conda" => "install conda and ensure it is on PATH",
        "docker" => "install/start Docker and ensure `docker` is on PATH",
        "singularity" => "install Singularity/Apptainer and ensure it is on PATH",
        "modules" => "ensure environment modules (modulecmd) is on PATH",
        _ => "make the environment backend available on PATH",
    }
}

/// Primary spec string for an environment, for the failure message.
pub(crate) fn primary_env_spec(
    env: &oxo_flow_core::rule::EnvironmentSpec,
    operator_prefer: Option<&[String]>,
) -> String {
    // Issue #1605: a priority/fallback spec is identified by its effective
    // candidate order under the operator preference, not by the legacy
    // first-declared backend.
    let candidates = env.candidate_backends(operator_prefer);
    if candidates.len() > 1 {
        return format!("candidates = [{}]", candidates.join(", "));
    }
    // A single selected candidate names ITS declared spec — never another
    // declared-but-excluded backend's field.
    if let Some(backend) = candidates.first() {
        return match *backend {
            "mamba" => env.mamba.clone().unwrap_or_default(),
            "conda" => env.conda.clone().unwrap_or_default(),
            "pixi" => env.pixi.clone().unwrap_or_default(),
            "docker" => env.docker.clone().unwrap_or_default(),
            "singularity" => env.singularity.clone().unwrap_or_default(),
            "venv" => env.venv.clone().unwrap_or_default(),
            "modules" => env.modules.join(","),
            "system" => "system".to_string(),
            other => other.to_string(),
        };
    }
    env.mamba
        .as_deref()
        .or(env.conda.as_deref())
        .or(env.pixi.as_deref())
        .or(env.docker.as_deref())
        .or(env.singularity.as_deref())
        .or(env.venv.as_deref())
        .map(str::to_string)
        .unwrap_or_else(|| env.modules.join(","))
}

/// Static environment spec-file issue for `rule` when — and only when — the
/// offending candidate is in contention for selection under the resolver's
/// operator preference and this host's capability (issue #1649): an
/// env_group/defaults env takes precedence, paths resolve against the
/// workflow directory, and the first host-usable candidate is the only one
/// checked (the same rule as `run`/`env check`). An unused fallback's
/// missing/invalid spec cannot fail validate/dry-run; when no candidate is
/// usable, every eligible candidate is checked so the actionable defect still
/// surfaces. Workspaces with nothing statically checkable (container-only,
/// venv/modules, inline/named/remote conda) return `None` without probing.
pub(crate) fn env_spec_issue_for_rule(
    config: &WorkflowConfig,
    rule: &oxo_flow_core::rule::Rule,
    workflow_dir: &Path,
    resolver: &oxo_flow_core::environment::EnvironmentResolver,
) -> Option<oxo_flow_core::environment::StaticSpecIssue> {
    let env = config.resolve_environment(rule)?;
    if env.is_empty() {
        return None;
    }
    let resolved = env.resolve_relative_paths(Some(workflow_dir));
    resolver.static_spec_issue(&resolved)
}

/// Stable user-facing message for a static environment spec-file issue
/// (E019, issue #1649). Preserves the established pixi wording and extends
/// the same code to conda/mamba YAML specs; non-existence defects (e.g. an
/// empty dependency list) carry the shared resolver diagnosis verbatim.
pub(crate) fn static_spec_issue_message(
    issue: &oxo_flow_core::environment::StaticSpecIssue,
) -> String {
    if issue.message.contains("not found") {
        match issue.backend {
            "pixi" => format!("pixi manifest '{}' declared by rule not found", issue.spec),
            "conda" | "mamba" => format!(
                "{} environment file '{}' declared by rule not found",
                issue.backend, issue.spec
            ),
            _ => format!(
                "environment spec '{}' declared by rule not found",
                issue.spec
            ),
        }
    } else {
        issue.message.clone()
    }
}

/// Remediation hint paired with [`static_spec_issue_message`].
pub(crate) fn static_spec_issue_suggestion(
    issue: &oxo_flow_core::environment::StaticSpecIssue,
) -> String {
    if issue.message.contains("not found") {
        return match issue.backend {
            "pixi" => "create the manifest at the resolved path or correct the rule's \
                       `pixi` path (resolved relative to the workflow directory)"
                .to_string(),
            other => format!(
                "create the environment file or correct the rule's `{other}` path \
                 (resolved relative to the workflow directory)"
            ),
        };
    }
    if issue.message.contains("declares no dependencies") {
        return "add at least one package under `dependencies:` or remove the rule's \
                environment declaration"
            .to_string();
    }
    "fix the declared environment spec at the resolved path (resolved relative to the \
     workflow directory)"
        .to_string()
}

/// True when every recorded static spec issue is a pixi-manifest issue, so
/// dry-run/validate keep the historical pixi wording for that common case.
pub(crate) fn env_spec_issues_are_pixi_only(
    issues: &[(String, oxo_flow_core::environment::StaticSpecIssue)],
) -> bool {
    issues.iter().all(|(_, issue)| issue.backend == "pixi")
}

/// Validate each unique environment spec among the pending rules once
/// (instances fan out one rule template × N samples, so the spec set is
/// tiny even for large cohorts) and collapse the failures: rules sharing
/// one broken spec merge into a single entry, and distinct specs failing
/// with the identical message (the backend-missing case) merge too, so
/// the operator fixes one root cause per line. First-failure order is
/// preserved for stable output.
/// One pending rule's environment context: rule name, resolved spec, and the
/// rule's declared `envvars` (issue #1656 — module verification must use the
/// rule shell's environment).
pub(crate) type PendingEnvironment = (
    String,
    oxo_flow_core::rule::EnvironmentSpec,
    std::collections::HashMap<String, String>,
);

pub(crate) fn backend_preflight_failures(
    pending: &[PendingEnvironment],
    resolver: &oxo_flow_core::environment::EnvironmentResolver,
) -> Vec<BackendPreflightFailure> {
    // spec+envvars cache_key → failure slot (None = validated OK)
    let mut spec_slot: std::collections::HashMap<String, Option<usize>> =
        std::collections::HashMap::new();
    // (backend kind, message) → failure slot, for merging identical root causes
    let mut msg_slot: std::collections::HashMap<(String, String), usize> =
        std::collections::HashMap::new();
    let mut out: Vec<BackendPreflightFailure> = Vec::new();
    for (rule_name, env, envvars) in pending {
        // Issue #1605 review: dedup by the FULL spec (all declared backends,
        // prefer, resolved paths), never the materialized backend cache key —
        // two system-selected specs with different eligible conda/pixi
        // fallbacks must be validated independently. Issue #1656: rule
        // envvars also change module resolution, so fold them in.
        let mut env_pairs: Vec<(&String, &String)> = envvars.iter().collect();
        env_pairs.sort();
        let key = format!(
            "{}\n{:?}",
            toml::to_string(env).unwrap_or_else(|_| format!("{env:?}")),
            env_pairs
        );
        match spec_slot.get(&key) {
            Some(Some(slot)) => {
                out[*slot].count += 1;
                continue;
            }
            Some(None) => continue, // identical spec+envvars, already validated OK
            None => {}
        }
        if let Err(err) = resolver.validate_spec_with_env(env, envvars) {
            let (kind, message) = match &err {
                oxo_flow_core::OxoFlowError::Environment { kind, message } => {
                    (kind.clone(), message.clone())
                }
                other => ("environment".to_string(), other.to_string()),
            };
            let slot = match msg_slot.get(&(kind.clone(), message.clone())) {
                Some(&slot) => {
                    out[slot].count += 1;
                    slot
                }
                None => {
                    out.push(BackendPreflightFailure {
                        kind: kind.clone(),
                        message: message.clone(),
                        example_rule: rule_name.clone(),
                        spec: primary_env_spec(env, resolver.operator_prefer()),
                        count: 1,
                    });
                    msg_slot.insert((kind, message), out.len() - 1);
                    out.len() - 1
                }
            };
            spec_slot.insert(key, Some(slot));
        } else {
            spec_slot.insert(key, None);
        }
    }
    out
}

/// Extract pending rules' environment specs (with workflow-relative paths resolved)
/// and declared envvars from a preview plan. Skipped rules are excluded because
/// this run never invokes their backend.
pub(crate) fn pending_rule_environments(
    plan: &[crate::commands::run_preview::PreviewRule],
    config: &WorkflowConfig,
    workflow_dir: &Path,
) -> Vec<PendingEnvironment> {
    plan.iter()
        .filter(|entry| !entry.status.is_skip())
        .filter_map(|entry| {
            config.get_rule(&entry.name).and_then(|rule| {
                // Issue #1210/#1605: env_group / defaults.environment take
                // the same precedence here as on the run path.
                config
                    .resolve_environment(rule)
                    .map(|env| env.resolve_relative_paths(Some(workflow_dir)))
                    .map(|env| (entry.name.clone(), env, rule.envvars.clone()))
            })
        })
        .filter(|(_, env, _)| !env.is_empty())
        .collect()
}

/// Validate backend availability before scheduling: pending rules whose backend
/// binary is missing fail fast with actionable install hints before executing any rules.
pub(crate) fn validate_pending_backends(
    pending_envs: &[PendingEnvironment],
    resolver: &oxo_flow_core::environment::EnvironmentResolver,
) -> Result<()> {
    let env_failures = backend_preflight_failures(pending_envs, resolver);
    if env_failures.is_empty() {
        return Ok(());
    }
    let detail = env_failures
        .iter()
        .map(|f| format!("  - {f}"))
        .collect::<Vec<_>>()
        .join("\n");
    let n_backends = env_failures.len();
    let backend_desc =
        oxo_flow_core::plural(n_backends, "environment backend", "environment backends");
    let verb = if n_backends == 1 { "is" } else { "are" };
    anyhow::bail!(
        "{backend_desc} required by pending rules {verb} unavailable; no rules were run:\n{detail}"
    )
}

/// Fail fast before any rule runs if any rule's declared resource request
/// can never fit an explicit `--max-memory` or `--max-threads` cap.
pub(crate) fn validate_resource_budget(
    scheduled: &[&Rule],
    max_threads: Option<u32>,
    max_memory_mb: Option<u64>,
) -> Result<()> {
    let breaches =
        oxo_flow_core::scheduler::check_budget_feasibility(scheduled, max_threads, max_memory_mb);
    if breaches.is_empty() {
        return Ok(());
    }
    let detail = breaches
        .iter()
        .map(|b| format!("  - {b}"))
        .collect::<Vec<_>>()
        .join("\n");
    anyhow::bail!(
        "resource budget too small for {}; no rules were run:\n{}",
        oxo_flow_core::plural(breaches.len(), "rule", "rules"),
        detail
    )
}

/// Validate a declared `[resource_budget].max_cost` table before any rule
/// runs (issue #1400). Delegates to the shared core validator so `run` and
/// `dry-run` reject the same malformed budgets the dispatcher would otherwise
/// have to defend against. A `None` budget is a no-op (no cost enforcement).
pub(crate) fn validate_cost_budget(
    budget: Option<&oxo_flow_core::config::ResourceBudget>,
) -> Result<()> {
    if let Some(b) = budget
        && let Some(max_cost) = b.max_cost.as_ref()
    {
        oxo_flow_core::cost_budget::validate_cost_budget(max_cost).map_err(anyhow::Error::from)?;
    }
    Ok(())
}

/// Disk pre-flight (issue #75): warn when a rule's declared `resources.disk`
/// exceeds available free space in the workdir, or when the workdir starts below
/// the configured `[engine] min_free_disk` threshold (issue #843).
///
/// Issue #1463 review F6: a dry-run may point `--workdir` at a directory
/// that does not exist yet (dry-run must never create it), and statvfs on a
/// missing path fails open — the preflight used to stay silent there while
/// `run` (which creates the directory first) warned. The measurement
/// therefore anchors at the nearest EXISTING ancestor, and the message says
/// so.
pub(crate) fn warn_disk_preflight(
    scheduled: &[&Rule],
    workdir: &Path,
    engine: Option<&oxo_flow_core::config::EngineConfig>,
) {
    let disk_warnings = oxo_flow_core::scheduler::validate_disk_requirements(scheduled, workdir);
    for warning in &disk_warnings {
        eprintln!("  {} {}", "Warning:".bold().yellow(), warning);
    }

    if engine.is_some_and(|e| e.min_free_disk.is_some()) {
        #[cfg(not(unix))]
        {
            eprintln!(
                "  {} [engine] min_free_disk is configured but free-space monitoring is not supported on this platform — the monitor will stay inactive.",
                "Warning:".bold().yellow()
            );
        }
        #[cfg(unix)]
        {
            if let Some((min_mb, _reclaim_mb)) = engine.and_then(|e| e.disk_thresholds()) {
                let measure_root = nearest_existing_ancestor(workdir);
                let measured_note = if measure_root == workdir {
                    String::new()
                } else {
                    format!(
                        " (workdir does not exist yet; measured its nearest existing ancestor {})",
                        measure_root.display()
                    )
                };
                if let Some(start_mb) =
                    oxo_flow_core::scheduler::check_available_disk_mb(measure_root)
                    && start_mb < min_mb
                {
                    eprintln!(
                        "  {} workdir starts below [engine] min_free_disk: {}MB free at {}, threshold {}MB{} — the run will hold dispatches until space is freed; with nothing in flight it aborts after the Hold grace rounds (`OXO_FLOW_DISK_HOLD_ROUNDS` × `OXO_FLOW_DISK_TICK_SECS`, default ~2 minutes).",
                        "Warning:".bold().yellow(),
                        start_mb,
                        workdir.display(),
                        min_mb,
                        measured_note
                    );
                }
                // Issue #1463 F2: a threshold above the volume's TOTAL
                // capacity can never be satisfied there — no deletion can
                // free what the volume never had. Warn explicitly (the
                // existing tests deliberately use such values to simulate a
                // full disk, so this stays a warning, never a hard error).
                if let Some(total_mb) = oxo_flow_core::scheduler::check_total_disk_mb(measure_root)
                    && min_mb > total_mb
                {
                    eprintln!(
                        "  {} [engine] min_free_disk ({}MB) exceeds the total capacity of the workdir volume at {} ({}MB){} — the threshold can never be satisfied there; lower min_free_disk or point --workdir at a larger volume. The run will park under Hold and abort after the grace rounds unless space accounting changes.",
                        "Warning:".bold().yellow(),
                        min_mb,
                        workdir.display(),
                        total_mb,
                        measured_note
                    );
                }
            }
        }
    }
}

/// Nearest existing ancestor of `path` (or `path` itself when it exists).
/// Read-only: used to measure a dry-run `--workdir` that `run` has not
/// created yet, without creating anything (issue #1463 review F6).
fn nearest_existing_ancestor(path: &Path) -> &Path {
    let mut candidate = path;
    loop {
        if candidate.exists() {
            return candidate;
        }
        match candidate.parent() {
            Some(parent) if parent != candidate => candidate = parent,
            _ => return path,
        }
    }
}

/// Warn when either the workdir or the system temp directory has less than 1 GB free
/// before any rule dispatches (issue #75).
pub(crate) fn warn_low_free_space(workdir: &Path) {
    for (label, path) in [
        ("workdir", workdir),
        ("temp dir", std::env::temp_dir().as_path()),
    ] {
        if let Some(free_kb) = super::refs::free_kilobytes(path) {
            let free_gb = free_kb as f64 / 1024.0 / 1024.0;
            if free_gb < 1.0 {
                tracing::warn!(
                    label,
                    path = %path.display(),
                    free_gb = format!("{free_gb:.1}"),
                    "less than 1 GB free disk space — the run may fail with ENOSPC mid-way"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #1463 review F6: a dry-run --workdir that does not exist yet
    /// must still be measurable via its nearest existing ancestor (and
    /// nothing may be created).
    #[test]
    fn nearest_existing_ancestor_finds_the_parent_without_creating_anything() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("not").join("created").join("yet");
        assert!(!missing.exists());
        let measured = nearest_existing_ancestor(&missing);
        assert_eq!(measured, dir.path());
        assert!(
            !dir.path().join("not").exists(),
            "the measurement helper must stay read-only"
        );
        // An existing path is its own anchor.
        assert_eq!(nearest_existing_ancestor(dir.path()), dir.path());
    }

    #[test]
    fn dag_preflight_rejects_declared_type_contract_violations() {
        let config = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "type_gate"

            [types.raw_sam]
            format = "sam"

            [types.indexed_bam]
            format = "bam"
            index = "bai"

            [[rules]]
            name = "align"
            output = ["out.sam"]
            shell = "touch out.sam"
            [rules.types]
            outputs = { default = "raw_sam" }

            [[rules]]
            name = "call"
            input = ["out.sam"]
            output = ["calls.vcf"]
            shell = "touch calls.vcf"
            [rules.types]
            inputs = { default = "indexed_bam" }
            "#,
        )
        .unwrap();

        let err = build_dag_and_targets(&config, Vec::new(), &[]).unwrap_err();
        let message = err.to_string();
        assert!(message.contains("biological type contracts"), "{message}");
        assert!(message.contains("TYPE-001"), "{message}");
        assert!(message.contains("TYPE-003"), "{message}");
    }

    /// Issue #1265: the type-admission bail carries the stable marker the
    /// repair loop keys on, so the seam can recognize it without re-deriving
    /// the gate. If the marker is reworded here the admission-repair path
    /// silently stops engaging.
    #[test]
    fn type_admission_bail_carries_the_repair_marker() {
        let config = WorkflowConfig::parse(
            r#"
            [workflow]
            name = "type_gate_marker"

            [types.raw_sam]
            format = "sam"

            [types.indexed_bam]
            format = "bam"
            index = "bai"

            [[rules]]
            name = "align"
            output = ["out.sam"]
            shell = "touch out.sam"
            [rules.types]
            outputs = { default = "raw_sam" }

            [[rules]]
            name = "call"
            input = ["out.sam"]
            output = ["calls.vcf"]
            shell = "touch calls.vcf"
            [rules.types]
            inputs = { default = "indexed_bam" }
            "#,
        )
        .unwrap();

        let err = build_dag_and_targets(&config, Vec::new(), &[]).unwrap_err();
        assert!(
            err.to_string().contains(TYPE_ADMISSION_MARKER),
            "the type-gate bail must carry the repair marker: {err}"
        );
    }

    #[test]
    fn validate_resource_budget_accepts_feasible_rules() {
        let rule = Rule {
            name: "align".to_string(),
            resources: oxo_flow_core::rule::Resources {
                threads: 4,
                memory: Some("4G".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };

        assert!(validate_resource_budget(&[&rule], Some(8), Some(8192)).is_ok());
    }

    #[test]
    fn validate_resource_budget_rejects_excessive_requirements() {
        let rule = Rule {
            name: "heavy_align".to_string(),
            resources: oxo_flow_core::rule::Resources {
                threads: 16,
                ..Default::default()
            },
            ..Default::default()
        };

        let err = validate_resource_budget(&[&rule], Some(8), None).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("resource budget too small for 1 rule"));
        assert!(msg.contains("heavy_align"));
    }

    #[test]
    fn backend_install_hint_routes_by_kind_and_message() {
        let missing_manifest = BackendPreflightFailure {
            kind: "pixi".to_string(),
            message: "manifest not found".to_string(),
            example_rule: "rule_a".to_string(),
            spec: "pixi.toml".to_string(),
            count: 1,
        };
        assert!(backend_install_hint(&missing_manifest).contains("create the manifest"));

        let missing_binary = BackendPreflightFailure {
            kind: "conda".to_string(),
            message: "conda binary unavailable".to_string(),
            example_rule: "rule_b".to_string(),
            spec: "environment.yaml".to_string(),
            count: 1,
        };
        assert!(backend_install_hint(&missing_binary).contains("install conda"));

        let empty_conda_deps = BackendPreflightFailure {
            kind: "conda".to_string(),
            message: "environment file 'empty.yaml' declares no dependencies".to_string(),
            example_rule: "rule_c".to_string(),
            spec: "empty.yaml".to_string(),
            count: 1,
        };
        assert!(
            backend_install_hint(&empty_conda_deps).is_empty(),
            "a spec defect must not be answered with an install hint"
        );
    }
    #[test]
    fn pending_rule_environments_filters_skipped_and_empty() {
        let mut config = WorkflowConfig::parse(
            r#"
[workflow]
name = "test"
"#,
        )
        .unwrap();
        let r1 = Rule {
            name: "r1".to_string(),
            environment: oxo_flow_core::rule::EnvironmentSpec {
                pixi: Some("pixi.toml".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let r2 = Rule {
            name: "r2".to_string(),
            environment: oxo_flow_core::rule::EnvironmentSpec {
                conda: Some("env.yaml".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let r3 = Rule {
            name: "r3".to_string(),
            ..Default::default()
        };

        config.rules = vec![r1, r2, r3];

        let plan = vec![
            crate::commands::run_preview::PreviewRule {
                name: "r1".to_string(),
                status: crate::commands::run_preview::RuleStatus::NeverCompleted,
            },
            crate::commands::run_preview::PreviewRule {
                name: "r2".to_string(),
                status: crate::commands::run_preview::RuleStatus::Skipped,
            },
            crate::commands::run_preview::PreviewRule {
                name: "r3".to_string(),
                status: crate::commands::run_preview::RuleStatus::NeverCompleted,
            },
        ];

        let wf_dir = Path::new("/workflows");
        let pending = pending_rule_environments(&plan, &config, wf_dir);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].0, "r1");
        assert_eq!(
            pending[0].1.pixi.as_deref(),
            Some(Path::new("/workflows/pixi.toml").to_str().unwrap())
        );
    }

    fn pixi_env(manifest: &str) -> oxo_flow_core::rule::EnvironmentSpec {
        oxo_flow_core::rule::EnvironmentSpec {
            pixi: Some(manifest.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn backend_preflight_passes_empty_and_empty_specs() {
        let resolver = oxo_flow_core::environment::EnvironmentResolver::new();
        // Nothing pending → nothing to validate.
        assert!(backend_preflight_failures(&[], &resolver).is_empty());
        // A rule with no environment declaration never invokes a backend.
        let no_env = vec![("qc".to_string(), Default::default(), Default::default())];
        assert!(backend_preflight_failures(&no_env, &resolver).is_empty());
    }

    #[test]
    fn backend_preflight_reports_missing_pixi_manifest_once_per_unique_spec() {
        // Two pending instances of one rule template share the same spec:
        // validate it once and collapse the failures, keeping the FIRST
        // pending rule in execution order as the example (deterministic).
        let resolver = oxo_flow_core::environment::EnvironmentResolver::new();
        let pending = vec![
            (
                "trim_S1".to_string(),
                pixi_env("envs/absent/pixi.toml"),
                Default::default(),
            ),
            (
                "trim_S2".to_string(),
                pixi_env("envs/absent/pixi.toml"),
                Default::default(),
            ),
        ];
        let failures = backend_preflight_failures(&pending, &resolver);
        assert_eq!(
            failures.len(),
            1,
            "identical specs must group: {failures:?}"
        );
        let f = &failures[0];
        assert_eq!(f.kind, "pixi");
        assert_eq!(f.count, 2);
        assert_eq!(f.example_rule, "trim_S1");
        assert_eq!(f.spec, "envs/absent/pixi.toml");
        let rendered = f.to_string();
        assert!(
            rendered.contains("required by 2 pending rules"),
            "the message must carry the cohort size: {rendered}"
        );
        // A single-candidate spec's sole pixi candidate is always in
        // contention, so the missing manifest is reported statically whether
        // or not the pixi binary is on PATH; the hint split itself is covered
        // without that dependency by backend_install_hint_splits_manifest_not_found…
    }

    #[test]
    fn backend_install_hint_splits_manifest_not_found_from_missing_binary() {
        // Issue #848: the failure MODE decides the advice. A missing pixi
        // MANIFEST is a workflow defect — the hint must point at the file,
        // not tell the operator to install pixi; a missing backend BINARY
        // keeps the install advice. Constructed failures keep this test
        // independent of the test sandbox's PATH.
        let make = |message: &str| BackendPreflightFailure {
            kind: "pixi".to_string(),
            message: message.to_string(),
            example_rule: "trim_S1".to_string(),
            spec: "envs/absent/pixi.toml".to_string(),
            count: 2,
        };
        let manifest = backend_install_hint(&make(
            "pixi manifest 'envs/absent/pixi.toml' not found — the rule declares it via `pixi = \"envs/absent/pixi.toml\"` (resolved relative to the workflow directory)",
        ));
        assert_eq!(
            manifest,
            "create the manifest or correct the rule's `pixi` path (resolved relative to the workflow directory)"
        );
        let binary = backend_install_hint(&make("pixi is not installed or not in PATH"));
        assert_eq!(
            binary,
            "install pixi (https://pixi.sh) and ensure it is on PATH"
        );
        // The mode discriminator keys on "not found", which only the
        // manifest message carries — the binary message must not trip it.
        assert!(!"pixi is not installed or not in PATH".contains("not found"));
    }

    #[test]
    fn backend_install_hint_distinguishes_broken_module_wrapper_from_missing() {
        // Issue #1656 review F7: a found-but-broken module wrapper gets a
        // fix-the-wrapper hint, not the install-on-PATH advice.
        let make = |message: &str| BackendPreflightFailure {
            kind: "modules".to_string(),
            message: message.to_string(),
            example_rule: "align".to_string(),
            spec: "gcc/11.2".to_string(),
            count: 1,
        };
        let broken = backend_install_hint(&make(
            "environment modules command 'modulecmd:/usr/bin/modulecmd' was found but its version probe failed (exit status 1)",
        ));
        assert!(broken.contains("broken"), "{broken}");
        assert!(broken.contains("modulecmd"), "{broken}");
        let missing = backend_install_hint(&make(
            "environment modules (modulecmd) is not installed or not in PATH",
        ));
        assert!(missing.contains("on PATH"), "{missing}");
        // A module failure whose message happens to contain "not found" must
        // still reach the module hints (not the file-mode early return).
        let unresolved = backend_install_hint(&make(
            "unresolvable module(s) for the host module system: 'samtools/9.9' (module load failed (exit status 1): Unable to locate a modulefile for 'samtools/9.9' (not found)) — check the declared module name(s), MODULEPATH, and rule envvars",
        ));
        assert!(
            unresolved.contains("module name(s)") && unresolved.contains("envvars"),
            "{unresolved}"
        );
        let timed_out = backend_install_hint(&make(
            "module verification timed out after 30.0s while loading module(s): 'gcc/11.2'",
        ));
        assert!(
            timed_out.contains("OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS"),
            "{timed_out}"
        );
    }

    #[test]
    fn backend_preflight_missing_backend_binary_still_advises_install() {
        // Issue #848: the OTHER failure mode — pixi the BINARY is absent
        // while the declared manifest exists — keeps the install advice.
        // Whether pixi is installed is host-dependent, so assert the failure
        // mode only when the resolver actually reports the missing binary (a
        // host with pixi validates the existing manifest cleanly).
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("pixi.toml");
        std::fs::write(&manifest, "[project]\nname = \"x\"\n").unwrap();
        let resolver = oxo_flow_core::environment::EnvironmentResolver::new();
        let pending = vec![(
            "trim_S1".to_string(),
            pixi_env(manifest.to_str().unwrap()),
            Default::default(),
        )];
        let failures = backend_preflight_failures(&pending, &resolver);
        if let Some(failure) = failures.first() {
            let rendered = failure.to_string();
            assert!(
                !failure.message.contains("not found"),
                "an existing manifest must not report manifest mode: {rendered}"
            );
            assert!(
                rendered.contains("install pixi"),
                "binary mode must keep the install advice: {rendered}"
            );
        }
    }
}
