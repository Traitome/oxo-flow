use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use serde::Serialize;

use crate::commands::print_banner;

use crate::{ConfigAction, EnvAction};

/// One backend in the `env list` / `env check` documents.
///
/// `available` is the resolver's own verdict; `resolved_binary` is populated
/// only where the resolver can name the concrete binary it would invoke
/// (`resolved_backend_binary`, the conda family) — never fabricated for a
/// backend that resolves structurally.
#[derive(Serialize)]
struct EnvBackendJson {
    name: String,
    available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    resolved_binary: Option<String>,
}

/// One rule's resolved environment in the `env list` / `env check` documents.
///
/// `backend` is the shared resolver's `kind()` (the same value the human
/// output prints); `ok`/`error` are set only by `env check`.
#[derive(Serialize)]
struct EnvRuleJson {
    name: String,
    backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    ok: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// The `env list --json` document (issue #1336): available backends and/or the
/// resolved per-rule environments, exactly as the resolver exposes them.
/// Field order is fixed by the struct declaration (AGENTS.md order-independence
/// invariant).
#[derive(Serialize)]
struct EnvListJson {
    command: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow: Option<String>,
    backends: Vec<EnvBackendJson>,
    rules: Vec<EnvRuleJson>,
}

impl EnvListJson {
    fn emit(&self) {
        println!(
            "{}",
            serde_json::to_string_pretty(self).expect("env list JSON is serializable")
        );
    }
}

/// The `env check --json` document (issue #1336): per-rule check results (or
/// global backend availability) plus `all_ok`. `all_ok` is false exactly when
/// the non-JSON path would `exit(1)`, so a consumer can read the verdict from
/// the document as well as the exit code.
///
/// `note` (issue #1890) states the scope of the verdict in-band: `env check`
/// is a static check, and environment creation (solver resolution, downloads,
/// Anaconda Terms of Service acceptance) is verified only at run time, by the
/// first `run`. It is informational and never changes `all_ok` or the exit
/// code.
#[derive(Serialize)]
struct EnvCheckJson {
    command: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    workflow: Option<String>,
    all_ok: bool,
    note: &'static str,
    backends: Vec<EnvBackendJson>,
    rules: Vec<EnvRuleJson>,
}

/// Scope statement printed by `env check` on both the text and `--json`
/// paths (issue #1890): the check is static, so a green verdict does not
/// prove that an environment can be created (network, solver, and Anaconda
/// Terms of Service failures surface on the first `run`).
const ENV_CHECK_STATIC_NOTE: &str = "env check is a static check — it verifies backend availability \
     and declared spec files, not environment creation; creation (solver resolution, downloads, and \
     Anaconda Terms of Service acceptance) is verified only at run time, by the first run.";

impl EnvCheckJson {
    fn emit(&self) {
        println!(
            "{}",
            serde_json::to_string_pretty(self).expect("env check JSON is serializable")
        );
    }
}

/// The environment a rule will actually execute in.
///
/// `run` applies `[defaults] environment` to every rule and honors
/// `[env_groups]`; `WorkflowConfig::resolve_environment` is the shared
/// precedence resolver for both. `env list` and `env check` must answer the
/// same question, so they call that same function instead of reading
/// `rule.environment` directly (journey-power P1: defaulted rules were
/// reported as `system` while the run bootstrapped conda).
fn resolved_rule_environment(
    config: &WorkflowConfig,
    rule: &oxo_flow_core::rule::Rule,
) -> oxo_flow_core::rule::EnvironmentSpec {
    config.resolve_environment(rule).unwrap_or_default()
}

/// Resolve the global backend-availability rows used by both the JSON
/// documents and the human `env check` output (issue #1336).
fn backend_rows(resolver: &oxo_flow_core::environment::EnvironmentResolver) -> Vec<EnvBackendJson> {
    let available = resolver.available_backends();
    oxo_flow_core::environment::EnvironmentResolver::all_known_backends()
        .iter()
        .map(|backend| EnvBackendJson {
            name: (*backend).to_string(),
            available: available.contains(backend),
            resolved_binary: if available.contains(backend) {
                resolver.resolved_backend_binary(backend)
            } else {
                None
            },
        })
        .collect()
}

/// Resolve the per-rule environment rows for `env list` (json and text).
fn list_rule_rows(config: &WorkflowConfig, operator_prefer: Option<&[String]>) -> Vec<EnvRuleJson> {
    let mut seen = std::collections::HashSet::new();
    let mut rows = Vec::new();
    for rule in &config.rules {
        // Share the resolver `run` uses ([defaults] environment, [env_groups],
        // then the rule's own spec) — same resolution as the text path.
        let env = resolved_rule_environment(config, rule);
        let kind = env.selected_backend_offline(operator_prefer).to_string();
        if seen.insert(format!("{}:{kind}", rule.name)) {
            rows.push(EnvRuleJson {
                name: rule.name.clone(),
                backend: kind,
                ok: None,
                error: None,
            });
        }
    }
    rows
}

/// `env list <workflow>` (issue #1336): validate the workflow's E026
/// environment configuration with the same shared findings `run`/`dry-run`/
/// lock apply — `env_groups`, `[defaults]`, every rule's effective
/// environment, and `[[references]]`, plus operator-preference exclusions —
/// then list each rule's statically selected backend. Invalid specs fail
/// closed before any `✓` row or selected backend is printed (issue #1648).
fn list_workflow(wf_path: &std::path::Path, json: bool, json_written: &mut bool) -> Result<()> {
    let config = WorkflowConfig::from_file(wf_path)
        .with_context(|| format!("failed to parse {}", wf_path.display()))?;
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(&config)?;
    let e026_findings =
        crate::commands::env_prefer::environment_e026_findings(&config, operator_prefer.as_deref());
    if !e026_findings.is_empty() {
        if json {
            let errors = e026_findings
                .iter()
                .map(|finding| ("E026", finding.clone()))
                .collect();
            crate::commands::json_error::emit_many(
                "env list",
                errors,
                serde_json::json!({"workflow": wf_path.display().to_string()}),
            );
            *json_written = true;
        }
        anyhow::bail!(
            "workflow has an invalid or ambiguous environment backend specification — fix before listing:\n  {}",
            e026_findings.join("\n  ")
        );
    }
    let rows = list_rule_rows(&config, operator_prefer.as_deref());
    if json {
        let doc = EnvListJson {
            command: "env list",
            workflow: Some(wf_path.display().to_string()),
            backends: Vec::new(),
            rules: rows,
        };
        doc.emit();
        return Ok(());
    }
    eprintln!(
        "{} {}",
        "Environments in".bold(),
        wf_path.display().to_string().dimmed()
    );
    for row in &rows {
        eprintln!("  {} {} [{}]", "✓".green(), row.name, row.backend);
    }
    if rows.is_empty() {
        eprintln!("  (no environment specifications found — rules will use system environment)");
    }
    Ok(())
}

pub async fn env_command(action: EnvAction, json: bool) -> Result<()> {
    print_banner();
    match action {
        EnvAction::List { workflow, .. } => match workflow {
            Some(wf_path) => {
                let mut json_written = false;
                let result = list_workflow(&wf_path, json, &mut json_written);
                if json
                    && !json_written
                    && let Err(error) = &result
                {
                    crate::commands::json_error::emit(
                        "env list",
                        crate::commands::json_error::code_for(error, "ERROR"),
                        &format!("{error:#}"),
                        serde_json::json!({"workflow": wf_path.display().to_string()}),
                    );
                }
                result?;
            }
            None => {
                // Issue #1656 review: availability and resolved-binary probes
                // spawn host processes; keep them off the async worker.
                let (available, backends) = tokio::task::spawn_blocking(move || {
                    let resolver = oxo_flow_core::environment::EnvironmentResolver::new();
                    let available = resolver
                        .available_backends()
                        .into_iter()
                        .map(str::to_string)
                        .collect::<Vec<_>>();
                    let backends = available
                        .iter()
                        .map(|b| EnvBackendJson {
                            name: b.clone(),
                            available: true,
                            resolved_binary: resolver.resolved_backend_binary(b.as_str()),
                        })
                        .collect::<Vec<_>>();
                    (available, backends)
                })
                .await
                .context("backend availability probe task failed")?;
                if json {
                    let doc = EnvListJson {
                        command: "env list",
                        workflow: None,
                        backends,
                        rules: Vec::new(),
                    };
                    doc.emit();
                    return Ok(());
                }
                eprintln!("{}", "Available environment backends:".bold());
                for backend in available {
                    eprintln!("  {} {}", "✓".green(), backend);
                }
            }
        },
        EnvAction::Check { workflow, .. } => {
            match workflow {
                Some(wf_path) => {
                    // Validate each rule's declared environment in the workflow.
                    // A load failure keeps the one-document `--json` contract:
                    // missing file → NOT_FOUND, syntax error → PARSE, invalid
                    // operator preference → ERROR (shared mapping with
                    // `env list`).
                    let loaded = WorkflowConfig::from_file(&wf_path)
                        .with_context(|| format!("failed to parse {}", wf_path.display()))
                        .and_then(|config| {
                            // Issue #1605: `env check` resolves backends the way
                            // a run would, including the operator preference
                            // list.
                            let operator_prefer =
                                crate::commands::env_prefer::resolve_operator_prefer(&config)?;
                            Ok((config, operator_prefer))
                        });
                    let (config, operator_prefer) = match loaded {
                        Ok(loaded) => loaded,
                        Err(error) => {
                            if json {
                                crate::commands::json_error::emit(
                                    "env check",
                                    crate::commands::json_error::code_for(&error, "ERROR"),
                                    &format!("{error:#}"),
                                    serde_json::json!({"workflow": wf_path.display().to_string()}),
                                );
                            }
                            return Err(error);
                        }
                    };
                    let resolver = oxo_flow_core::environment::EnvironmentResolver::new()
                        .with_operator_prefer(operator_prefer.clone());

                    // A rule's `pixi = "envs/pixi.toml"` is resolved relative
                    // to the WORKFLOW (that is what the engine's error message
                    // promises), never to wherever the command happens to run.
                    let workflow_dir = wf_path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| std::path::Path::new("."));

                    let mut all_ok = true;
                    let mut rows = Vec::new();
                    for rule in &config.rules {
                        // Same resolution as `run` / `env list` (journey-power
                        // P1): checking `rule.environment` alone validated the
                        // wrong backend for rules that inherit [defaults].
                        let resolved = resolved_rule_environment(&config, rule);
                        let spec = resolved.resolve_relative_paths(Some(workflow_dir));
                        // Issue #1656: verify modules under the rule shell's
                        // envvars/passthrough policy, off the async worker.
                        let _ = resolver
                            .prepare_module_probe_async(&spec, &rule.envvars)
                            .await;
                        match resolver.validate_spec_with_env(&spec, &rule.envvars) {
                            Ok(()) => {
                                // The backend actually selected on this host
                                // (issue #1605), not the legacy first-declared
                                // one — `prefer` and the operator list reorder
                                // the candidates.
                                let selected = resolver
                                    .select_backend_with_env(&spec, &rule.envvars)
                                    .unwrap_or_else(|_| {
                                        resolved
                                            .selected_backend_offline(operator_prefer.as_deref())
                                    })
                                    .to_string();
                                rows.push(EnvRuleJson {
                                    name: rule.name.clone(),
                                    backend: selected.clone(),
                                    ok: Some(true),
                                    error: None,
                                });
                                if !json {
                                    eprintln!("  {} {} ({})", "✓".green(), rule.name, selected);
                                }
                            }
                            Err(e) => {
                                all_ok = false;
                                rows.push(EnvRuleJson {
                                    name: rule.name.clone(),
                                    backend: resolved
                                        .selected_backend_offline(operator_prefer.as_deref())
                                        .to_string(),
                                    ok: Some(false),
                                    error: Some(e.to_string()),
                                });
                                if !json {
                                    eprintln!("  {} {} — {}", "✗".red(), rule.name, e);
                                }
                            }
                        }
                    }

                    if json {
                        let doc = EnvCheckJson {
                            command: "env check",
                            workflow: Some(wf_path.display().to_string()),
                            all_ok,
                            note: ENV_CHECK_STATIC_NOTE,
                            backends: Vec::new(),
                            rules: rows,
                        };
                        doc.emit();
                    } else {
                        eprintln!("{} {}", "Note:".yellow(), ENV_CHECK_STATIC_NOTE);
                    }

                    if !all_ok {
                        std::process::exit(1);
                    }
                    return Ok(());
                }
                None => {
                    // No workflow provided: report global backend availability.
                    // Issue #1656 review: availability and resolved-binary
                    // probes run on the blocking pool, not the async worker.
                    let resolver =
                        std::sync::Arc::new(oxo_flow_core::environment::EnvironmentResolver::new());
                    let probe_resolver = std::sync::Arc::clone(&resolver);
                    let backends =
                        tokio::task::spawn_blocking(move || backend_rows(&probe_resolver))
                            .await
                            .context("backend availability probe task failed")?;
                    if json {
                        let doc = EnvCheckJson {
                            command: "env check",
                            workflow: None,
                            // Availability of the baking backends is
                            // informational, not a pass/fail gate — the text
                            // path exits 0 here even when a backend is missing.
                            all_ok: true,
                            note: ENV_CHECK_STATIC_NOTE,
                            backends,
                            rules: Vec::new(),
                        };
                        doc.emit();
                        return Ok(());
                    }
                    eprintln!("{}", "Environment backend availability:".bold());
                    for backend in
                        oxo_flow_core::environment::EnvironmentResolver::all_known_backends()
                    {
                        let row = backends
                            .iter()
                            .find(|row| row.name.as_str() == *backend && row.available);
                        if let Some(row) = row {
                            // Surface WHICH binary resolves — on boxes with
                            // several conda-family installs, "conda ✓" alone
                            // hides which one a run would pick (issue #433).
                            // `resolved_backend_binary` only annotates the
                            // conda family; other backends (docker, venv,
                            // modules, ...) resolve structurally, so a
                            // missing annotation must NOT print "not found"
                            // for a backend that IS available.
                            match row.resolved_binary.as_deref() {
                                Some(bin) if bin != *backend => {
                                    eprintln!("  {} {} (resolved: {})", "✓".green(), backend, bin);
                                }
                                _ => {
                                    eprintln!("  {} {}", "✓".green(), backend);
                                }
                            }
                        } else {
                            eprintln!("  {} {} (not found)", "✗".red(), backend);
                        }
                    }
                    eprintln!("{} {}", "Note:".yellow(), ENV_CHECK_STATIC_NOTE);
                }
            }
        }
        EnvAction::Create {
            spec,
            name,
            ai,
            backend,
        } => {
            // AI mode: SPEC is a natural-language description, not a file path.
            if ai {
                return create_env_from_ai(&spec, name, backend.as_deref().unwrap_or("conda"))
                    .await;
            }
            let name_str = name.clone().unwrap_or_else(|| {
                spec.file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string()
            });

            // Determine the backend from the spec's extension, then let an
            // explicit --backend win. The flag used to be shadowed by this
            // match, so `env create --backend pixi` always ran conda (audit
            // finding); a mismatch with the spec format warns rather than
            // silently overriding the user's choice.
            let ext = spec.extension().and_then(|e| e.to_str()).unwrap_or("");
            let ext_backend = match ext {
                "yaml" | "yml" => "conda",
                "toml" => "pixi",
                "lock" => "conda",
                _ => {
                    eprintln!(
                        "{} Unknown environment spec format: '{}'",
                        "Warning:".yellow(),
                        spec.display()
                    );
                    eprintln!(
                        "  Supported formats: .yaml/.yml (conda), .toml (pixi), .lock (conda-lock)"
                    );
                    anyhow::bail!("Unsupported environment spec format");
                }
            };
            let backend = match backend {
                Some(requested) => {
                    if !requested.eq_ignore_ascii_case(ext_backend) {
                        eprintln!(
                            "{} --backend {requested} overrides the spec format \
                             ('.{ext}' is a {ext_backend} spec)",
                            "Warning:".yellow()
                        );
                    }
                    requested
                }
                None => ext_backend.to_string(),
            };

            eprintln!(
                "{} Creating {} environment '{}' from '{}'...",
                "Info:".bold().cyan(),
                backend,
                name_str,
                spec.display()
            );

            match backend.as_str() {
                "conda" => {
                    // M-8: tool probes + `env create` block for minutes —
                    // off-thread so this async command body never parks a
                    // tokio worker.
                    let (tool, status) = {
                        let spec = spec.clone();
                        let name_str = name_str.clone();
                        tokio::task::spawn_blocking(move || {
                            // Prefer mamba for speed, fall back to conda
                            let mamba_exists = std::process::Command::new("mamba")
                                .arg("--version")
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .status()
                                .is_ok();
                            let micromamba_exists = std::process::Command::new("micromamba")
                                .arg("--version")
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null())
                                .status()
                                .is_ok();
                            let tool = if mamba_exists {
                                "mamba"
                            } else if micromamba_exists {
                                "micromamba"
                            } else {
                                "conda"
                            };
                            let status = std::process::Command::new(tool)
                                .args([
                                    "env",
                                    "create",
                                    "-f",
                                    &spec.to_string_lossy(),
                                    "-n",
                                    &name_str,
                                ])
                                .status()
                                .with_context(|| format!("failed to run {tool} env create"))?;
                            anyhow::Ok((tool.to_string(), status))
                        })
                        .await
                        .context("env create task failed")??
                    };

                    if !status.success() {
                        anyhow::bail!(
                            "{} env create failed with exit code {:?}",
                            tool,
                            status.code()
                        );
                    }
                    eprintln!(
                        "  {} Environment '{}' created successfully.",
                        "✓".green(),
                        name_str
                    );
                    eprintln!("  Activate with: conda activate {}", name_str);
                }
                "pixi" => {
                    // The generated spec is itself a complete pixi project
                    // manifest ([project] + [dependencies]) — install it
                    // directly. `pixi init` would create an empty project
                    // and install nothing.
                    let pixi_toml = std::fs::read_to_string(&spec)
                        .with_context(|| format!("cannot read pixi spec: {}", spec.display()))?;

                    // Staged in a uniquely named temp directory instead of
                    // `temp_dir()/oxo-flow-<name>` — the same shared-machine
                    // hazard as the bundle extraction in `bundle.rs` (a
                    // predictable, user-controlled name another user can
                    // pre-create). The project must outlive this process —
                    // the user is told to `cd` into it and `pixi shell` — so
                    // it is kept only after a successful install; failures
                    // clean up automatically via the TempDir guard.
                    let temp_project =
                        tempfile::Builder::new()
                            .prefix("oxo-flow-env-")
                            .tempdir()
                            .context("failed to create temporary pixi project directory")?;
                    let project_dir = temp_project.path().to_path_buf();
                    std::fs::write(project_dir.join("pixi.toml"), &pixi_toml)
                        .with_context(|| "failed to write pixi.toml")?;

                    // M-8: `pixi install` blocks for minutes — off-thread.
                    let status = {
                        let project_dir = project_dir.clone();
                        tokio::task::spawn_blocking(move || {
                            std::process::Command::new("pixi")
                                .args(["install"])
                                .current_dir(&project_dir)
                                .status()
                                .with_context(|| "failed to run pixi install")
                        })
                        .await
                        .context("pixi install task failed")?
                    }?;

                    if !status.success() {
                        anyhow::bail!("pixi install failed");
                    }

                    // Success: hand the directory over to the user (the
                    // guard would otherwise delete it on drop).
                    let _ = temp_project.keep();

                    eprintln!(
                        "  {} Pixi project created at: {}",
                        "✓".green(),
                        project_dir.display()
                    );
                    eprintln!(
                        "  Activate with: cd {} && pixi shell",
                        project_dir.display()
                    );
                }
                other => {
                    anyhow::bail!(
                        "Environment backend '{}' not supported for env create yet",
                        other
                    );
                }
            }
        }
        EnvAction::Gc {
            min_age_days,
            dry_run,
        } => env_gc(min_age_days, dry_run)?,
    }
    Ok(())
}

/// `oxo-flow env gc` — delete unreferenced, age-eligible store dirs.
#[cfg(test)]
mod env_resolution_tests {
    use super::*;

    #[test]
    fn env_resolution_matches_run_defaults_and_overrides() {
        let config = WorkflowConfig::parse(
            r#"
[workflow]
name = "env-parity"

[defaults.environment]
conda = "envs/default.yaml"

[env_groups.grouped]
docker = "ubuntu:22.04"

[[rules]]
name = "defaulted"
shell = "echo hi"

[[rules]]
name = "override"
[rules.environment]
venv = ".venv"

[[rules]]
name = "grouped"
env_group = "grouped"
shell = "echo hi"
"#,
        )
        .expect("workflow parses");
        let by_name = |name: &str| {
            let rule = config.get_rule(name).expect("rule exists");
            resolved_rule_environment(&config, rule).kind().to_string()
        };
        assert_eq!(by_name("defaulted"), "conda");
        assert_eq!(by_name("override"), "venv");
        assert_eq!(by_name("grouped"), "docker");
    }

    #[test]
    fn env_resolution_without_declarations_stays_system() {
        let config = WorkflowConfig::parse(
            r#"
[workflow]
name = "plain"

[[rules]]
name = "plain_rule"
shell = "echo hi"
"#,
        )
        .expect("workflow parses");
        let rule = config.get_rule("plain_rule").expect("rule exists");
        assert_eq!(resolved_rule_environment(&config, rule).kind(), "system");
    }
}

/// `oxo-flow env gc` — delete unreferenced, age-eligible store dirs.
///
/// A store dir is protected when ANY discovered checkpoint's `env_store_refs`
/// names it. Discovery starts small: the current workdir's
/// `.oxo-flow/checkpoint.json` (the run a user is most plausibly standing
/// inside); the contract is extendable without changing GC semantics.
/// Everything else — torn or ready — is deletable once its mtime is older
/// than `min_age_days`: the age gate keeps a just-created env from vanishing
/// under a concurrent first run whose checkpoint has not recorded the
/// reference yet, and a torn dir may equally be a run mid-re-home.
fn env_gc(min_age_days: u64, dry_run: bool) -> Result<()> {
    let store = oxo_flow_core::executor::env_store::EnvStore::from_env().unwrap_or_else(|| {
        oxo_flow_core::executor::env_store::EnvStore::from_root(std::path::PathBuf::new())
    });
    if !store.is_enabled() {
        eprintln!(
            "{} OXO_FLOW_ENV_STORE is not set — the shared env store is disabled \
             (envs are self-contained inside each workflow tree, nothing to collect).",
            "Note:".yellow()
        );
        return Ok(());
    }
    let entries = store
        .entries()
        .with_context(|| format!("failed to scan env store at {}", store.root().display()))?;

    eprintln!(
        "{} {} ({} env dirs)",
        "Shared environment store:".bold(),
        store.root().display().to_string().dimmed(),
        entries.len()
    );
    if entries.is_empty() {
        eprintln!("  (nothing to collect)");
        return Ok(());
    }

    // Protect referenced store dirs: any checkpoint the CLI can discover
    // from the CURRENT directory (workdir `.oxo-flow/checkpoint.json`) is
    // honored; runs in other workdirs/trees are the user's responsibility
    // (the age gate bounds the blast radius).
    let mut referenced = std::collections::BTreeSet::new();
    for ck_path in discover_checkpoints() {
        match oxo_flow_core::executor::CheckpointState::load_from_file(&ck_path) {
            Ok(state) => {
                for dir in oxo_flow_core::executor::env_store::referenced_store_dirs([
                    &state.env_store_refs
                ]) {
                    referenced.insert(dir);
                }
            }
            Err(e) => {
                eprintln!(
                    "  {} unreadable checkpoint {}: {} (its references are ignored)",
                    "Warning:".yellow(),
                    ck_path.display(),
                    e
                );
            }
        }
    }

    let cutoff = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        .saturating_sub(min_age_days * 86_400);

    let mut total_freed: u64 = 0;
    let mut deleted = 0usize;
    let mut failed = 0usize;
    for entry in &entries {
        let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
        // Torn or not, an unreferenced dir waits out the age gate: a freshly
        // created torn dir may be a concurrent run mid-re-home (the
        // checkpoint ref only lands after the ready marker does), so young
        // dirs are never collected.
        let eligible =
            !referenced.contains(name.as_ref()) && entry.mtime.is_some_and(|mtime| mtime <= cutoff);
        let status = if referenced.contains(name.as_ref()) {
            "referenced by a checkpoint — kept".to_string()
        } else {
            match entry.mtime {
                Some(mtime) if mtime <= cutoff => {
                    if entry.ready {
                        "unreferenced and old enough — eligible".to_string()
                    } else {
                        "unreferenced (torn/incomplete) and old enough — eligible".to_string()
                    }
                }
                Some(mtime) => {
                    let days_left = mtime.saturating_sub(cutoff) / 86_400;
                    let hint = if days_left == 0 {
                        "eligible next gc run".to_string()
                    } else {
                        format!("~{days_left}d until eligible")
                    };
                    format!("unreferenced but too new ({hint})")
                }
                None => "unreferenced but mtime unknown — kept".to_string(),
            }
        };
        let size = format_bytes(entry.size);
        eprintln!("  {} [{}] {}", name, entry.kind.prefix(), status);
        eprintln!(
            "      {} {}",
            size,
            entry.path.display().to_string().dimmed()
        );

        if eligible {
            if !dry_run && let Err(e) = std::fs::remove_dir_all(&entry.path) {
                eprintln!("    {} failed to delete: {}", "✗".red(), e);
                failed += 1;
                continue;
            }
            deleted += 1;
            total_freed += entry.size;
        }
    }

    if !dry_run && failed > 0 {
        // Mirror `clean`: partial collection is an error, not a success with
        // footnotes — scripts gating on the exit code must see the failure.
        return Err(anyhow::anyhow!(
            "env gc: {} failed to delete",
            oxo_flow_core::plural(failed, "store dir", "store dirs")
        ));
    }

    if dry_run {
        eprintln!(
            "\n{} {} store dir(s) would be deleted, freeing ~{} (dry run — nothing touched)",
            "Summary:".bold(),
            deleted,
            format_bytes(total_freed)
        );
    } else {
        eprintln!(
            "\n{} {} store dir(s) deleted, ~{} freed",
            "Summary:".bold(),
            deleted,
            format_bytes(total_freed)
        );
    }
    if !dry_run && deleted > 0 {
        eprintln!(
            "  Workflow trees keep their symlinks; a deleted env is re-created on the next run."
        );
    }
    Ok(())
}

/// Checkpoint paths `env gc` honors when computing protected references:
/// the current workdir's `.oxo-flow/checkpoint.json` (the run a user is
/// most plausibly standing inside) — explicitly listed locations can be
/// added later without changing the GC contract.
fn discover_checkpoints() -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let ck = std::path::Path::new(".oxo-flow").join("checkpoint.json");
    if ck.is_file() {
        out.push(ck);
    }
    out
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn handle_config(action: ConfigAction) -> Result<()> {
    print_banner();
    match action {
        ConfigAction::Show { workflow } => {
            let config = WorkflowConfig::from_file(&workflow)
                .with_context(|| format!("failed to parse {}", workflow.display()))?;

            eprintln!("{}", "Workflow Configuration:".bold());
            eprintln!("  Name:    {}", config.workflow.name);
            eprintln!("  Version: {}", config.workflow.version);
            if let Some(ref desc) = config.workflow.description {
                eprintln!("  Desc:    {}", desc);
            }
            if let Some(ref author) = config.workflow.author {
                eprintln!("  Author:  {}", author);
            }

            eprintln!("\n{}", "Config Variables:".bold());
            // Derived fan-out keys (samples_list, pairs_list,
            // paired_pairs_*, samples_<group>) land in `config.config` at
            // parse time and used to be listed as if the user declared them.
            // Reuse the shared engine-injected registry (config_impact) to
            // split them into their own section — never retype the list.
            let group_names: Vec<&str> = config
                .sample_groups
                .iter()
                .map(|g| g.name.as_str())
                .collect();
            let (declared, derived): (Vec<(&String, &toml::Value)>, _) =
                config.config.iter().partition(|(k, _)| {
                    !oxo_flow_core::config_impact::is_engine_injected_key_with(k, &group_names)
                });
            if declared.is_empty() {
                eprintln!("  (none)");
            } else {
                for (k, v) in &declared {
                    eprintln!("  {} = {}", k, v);
                }
            }
            if !derived.is_empty() {
                eprintln!(
                    "\n{}",
                    "Derived Variables (engine-injected from sample/pair declarations):".bold()
                );
                for (k, v) in &derived {
                    eprintln!("  {} = {}", k, v);
                }
            }
        }
        ConfigAction::Stats { workflow } => {
            let config = WorkflowConfig::from_file(&workflow)
                .with_context(|| format!("failed to parse {}", workflow.display()))?;

            let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(&config)?;
            let stats = oxo_flow_core::format::workflow_stats_with_prefer(
                &config,
                operator_prefer.as_deref(),
            );
            eprintln!("{}", "Workflow Statistics:".bold());
            eprintln!("  Workflow:           {}", config.workflow.name);
            eprintln!("  Rules:              {}", stats.rule_count);
            eprintln!("  Shell rules:        {}", stats.shell_rules);
            eprintln!("  Script rules:       {}", stats.script_rules);
            eprintln!("  Dependencies:       {}", stats.dependency_count);
            eprintln!("  Parallel groups:    {}", stats.parallel_groups);
            eprintln!("  Max depth:          {}", stats.max_depth);
            eprintln!("  Total threads:      {}", stats.total_threads);
            eprintln!(
                "  Wildcards:          {} ({:?})",
                stats.wildcard_count, stats.wildcard_names
            );
            if !stats.environments.is_empty() {
                eprintln!("  Environments:       {:?}", stats.environments);
            }
        }
        ConfigAction::Get { workflow, key } => {
            let config = WorkflowConfig::from_file(&workflow)?;
            if let Some(val) = config.config.get(&key) {
                println!("{}", val);
            } else {
                return Err(anyhow::anyhow!("config key '{}' not found", key));
            }
        }
    }
    Ok(())
}

/// Verify a license file, or display the current license status without one.
/// With `json` set, both branches emit a machine-readable object on stdout
/// instead of the human summary (the global `--json` flag was previously a
/// silent no-op for this command).
pub fn handle_license(path: Option<std::path::PathBuf>, json: bool) -> Result<()> {
    let status = oxo_flow_web::check_license();
    if let Some(p) = path {
        match oxo_license::load_and_verify(Some(&p), &oxo_flow_web::OXO_FLOW_CONFIG) {
            Ok(license) => {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "verified": true,
                            "type": license.payload.license_type,
                            "issued_to": license.payload.issued_to_org,
                            "schema": license.payload.schema,
                            "id": license.payload.license_id,
                        })
                    );
                } else {
                    println!("{} License verified successfully", "✓".green().bold());
                    println!("  Type:    {}", license.payload.license_type);
                    println!("  Issued:  {}", license.payload.issued_to_org);
                    println!("  Schema:  {}", license.payload.schema);
                    println!("  ID:      {}", license.payload.license_id);
                }
            }
            Err(e) => {
                if json {
                    println!(
                        "{}",
                        serde_json::json!({ "verified": false, "error": e.to_string() })
                    );
                }
                anyhow::bail!("License verification failed: {e}");
            }
        }
    } else if json {
        println!(
            "{}",
            serde_json::json!({
                "valid": status.valid,
                "license_type": status.license_type,
                "issued_to": status.issued_to,
                "message": status.message,
            })
        );
    } else {
        println!("License status:");
        if status.valid {
            println!(
                "  Status:  {} ({})",
                "Valid".green().bold(),
                status.license_type.as_deref().unwrap_or("unknown")
            );
            if let Some(org) = &status.issued_to {
                println!("  Issued:  {org}");
            }
        } else {
            println!("  Status:  {}", "Invalid".red().bold());
        }
        println!("  Message: {}", status.message);
    }
    Ok(())
}

// ── AI-powered environment spec generation ────────────────────────────────

/// Generate an environment spec (conda YAML or pixi TOML) from a
/// natural-language description using the AI provider + built-in tool table.
/// Pre-resolve tools mentioned in a natural-language description against
/// the embedded Bioconda database (`env create --ai`).
///
/// Generic stop words and short fragments are filtered before matching,
/// and only NAME-level matches (the tool name contains the word) are
/// injected — summary-only matches are too loose. Returns (name, version,
/// summary) triples, deduplicated.
fn match_description_tools(description: &str) -> Vec<(String, String, String)> {
    const STOP_WORDS: &[&str] = &[
        "and", "the", "for", "with", "using", "into", "from", "your", "pipeline", "workflow",
        "analysis", "data", "files", "output", "input", "all", "new", "this", "that", "via",
        "then", "also", "based", "need", "want", "please",
    ];
    let mut matched = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for word in description
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_')
        .filter(|w| w.len() >= 3 && !STOP_WORDS.contains(&w.to_ascii_lowercase().as_str()))
    {
        let word_lower = word.to_ascii_lowercase();
        for tool in oxo_flow_ai::knowledge::bioconda::search_tools(word, 3) {
            // Keep only matches where the tool name actually contains the
            // word — summary-only matches are too loose to inject.
            if !tool.name.to_ascii_lowercase().contains(&word_lower) {
                continue;
            }
            if seen.insert(tool.name.clone()) {
                let summary = if tool.summary.is_empty() {
                    "(no description)".to_string()
                } else {
                    tool.summary.clone()
                };
                matched.push((tool.name.clone(), tool.version.clone(), summary));
            }
        }
    }
    matched
}

async fn create_env_from_ai(
    description: &std::path::Path,
    name: Option<String>,
    backend: &str,
) -> Result<()> {
    let description = description.to_string_lossy().to_string();
    let provider = crate::commands::ai_template::resolve_ai_provider()?;

    let is_pixi = backend.eq_ignore_ascii_case("pixi");
    if !is_pixi && !backend.eq_ignore_ascii_case("conda") {
        anyhow::bail!("unsupported backend '{}'. Use 'conda' or 'pixi'.", backend);
    }

    println!("{}", "AI Environment Generator".bold().green());
    println!(
        "  Model: {}",
        provider.model().unwrap_or_else(|| "default".into())
    );
    println!("  Backend: {}", if is_pixi { "pixi" } else { "conda" });
    println!("  Description: {description}\n");

    let matched = match_description_tools(&description);
    if !matched.is_empty() {
        eprintln!("{}", "  Matched Bioconda tools:".bold().cyan());
        for (name, version, summary) in &matched {
            eprintln!("    - {name} {version} — {summary}");
        }
    }

    // Shared by both prompt variants below — one place to keep in sync.
    let matched_tools_block = if matched.is_empty() {
        "(none matched)".to_string()
    } else {
        matched
            .iter()
            .map(|(n, v, s)| format!("- {n} {v} — {s}"))
            .collect::<Vec<_>>()
            .join("\n")
    };

    let system = if is_pixi {
        format!(
            r#"## Role
You are a bioinformatics environment specialist. Generate a pixi environment
TOML file from the user's natural-language description.

## Tool Reference
{}

## Matched Bioconda Tools (real names + current versions)
{}

## Output Requirements
Generate ONLY valid pixi.toml inside ```toml code fences:

```toml
[project]
name = "env-name"
channels = ["conda-forge", "bioconda"]
platforms = ["linux-64"]

[dependencies]
tool = "version"
```

Rules:
- Pin every tool version using the Matched Bioconda Tools above when present; otherwise use your knowledge of current stable versions
- Include all tools the user mentions; add common companions if clearly needed
- channels order: conda-forge first, bioconda second (Bioconda's recommended channel setup)
- Do NOT add comments beyond the file header
"#,
            oxo_flow_ai::knowledge::builtin::format_tool_table(),
            matched_tools_block
        )
    } else {
        format!(
            r#"## Role
You are a bioinformatics environment specialist. Generate a conda environment
YAML file from the user's natural-language description.

## Tool Reference
{}

## Matched Bioconda Tools (real names + current versions)
{}

## Output Requirements
Generate ONLY valid conda environment YAML inside ```yaml code fences:

```yaml
# envs/<name>.yaml
name: <kebab-case-env-name>
channels:
  - conda-forge
  - bioconda
dependencies:
  - <tool>=<pinned-version>
```

Rules:
- Pin every tool version using the Matched Bioconda Tools above when present; otherwise use your knowledge of current stable versions
- Include all tools the user mentions; add common companions if clearly needed
- channels order: conda-forge first, bioconda second (Bioconda's recommended channel setup)
- Do NOT add comments beyond the file header
"#,
            oxo_flow_ai::knowledge::builtin::format_tool_table(),
            matched_tools_block
        )
    };

    println!("{}", "  Generating...".bold().cyan());
    use oxo_flow_ai::types::Message;
    let messages = vec![Message::system(&system), Message::user(&description)];
    let response = provider.chat_with_tools(&messages, &[]).await?;
    let response_text = response.content.unwrap_or_default();

    // Extract spec from code fence (YAML for conda, TOML for pixi)
    let spec_content = if is_pixi {
        extract_toml(&response_text)
            .ok_or_else(|| anyhow::anyhow!("AI response did not contain valid pixi TOML"))?
    } else {
        extract_yaml(&response_text)
            .ok_or_else(|| anyhow::anyhow!("AI response did not contain valid conda YAML"))?
    };

    // Basic structural validation
    let has_deps = spec_content.contains("dependencies");
    if !has_deps {
        anyhow::bail!("generated spec missing 'dependencies' section");
    }

    // Determine output path: -n <name> → envs/<name>.<ext>
    let ext = if is_pixi { "toml" } else { "yaml" };
    let env_name = name.unwrap_or_else(|| {
        let name_key = if is_pixi {
            spec_content.lines().find_map(|l| l.strip_prefix("name = "))
        } else {
            spec_content.lines().find_map(|l| l.strip_prefix("name:"))
        };
        name_key
            .map(|n| n.trim().trim_matches('"').trim_matches('\'').to_string())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "generated".to_string())
    });
    let out_path = std::path::PathBuf::from("envs").join(format!("{env_name}.{ext}"));
    if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&out_path, &spec_content)?;

    println!(
        "{} Environment spec written to {}",
        "✓".green(),
        out_path.display()
    );
    println!();
    println!(
        "  Review the spec: {}",
        out_path.display().to_string().dimmed()
    );
    println!(
        "  Then create it with: oxo-flow env create {}",
        out_path.display().to_string().dimmed()
    );
    Ok(())
}

/// First fenced segment carrying the given info tag, via the shared fence
/// state machine (`pipeline_gen::fenced_segments`) so stray openers and
/// unclosed drafts pair exactly as the canonical extractor documents.
fn first_fenced(response: &str, tag: &str) -> Option<String> {
    oxo_flow_ai::agent::pipeline_gen::fenced_segments(response)
        .into_iter()
        .find(|(t, body)| t.eq_ignore_ascii_case(tag) && !body.trim().is_empty())
        .map(|(_, body)| body)
}

/// Fenced segment first, else the text from the first raw marker on —
/// models sometimes emit the spec without any fence at all. One place for
/// the fallback both spec flavors share.
fn fenced_or_after(response: &str, tag: &str, raw_marker: &str) -> Option<String> {
    first_fenced(response, tag).or_else(|| {
        response
            .find(raw_marker)
            .map(|pos| response[pos..].trim().to_string())
    })
}

/// Extract YAML content from an AI response (```yaml fence or raw `name:`).
fn extract_yaml(response: &str) -> Option<String> {
    fenced_or_after(response, "yaml", "name:")
}

/// Extract TOML content from an AI response (```toml fence or raw `[project]`).
fn extract_toml(response: &str) -> Option<String> {
    fenced_or_after(response, "toml", "[project]")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stop words and short fragments must not match anything.
    #[test]
    fn description_matching_filters_stop_words_and_short_words() {
        let matched = match_description_tools("please align with using fastp for the data");
        assert!(
            matched.iter().any(|(name, _, _)| name == "fastp"),
            "fastp must be matched: {matched:?}"
        );
        for (name, _, _) in &matched {
            assert_ne!(name, "and");
            assert_ne!(name, "using");
            assert_ne!(name, "the");
        }
    }

    /// Only NAME-level matches are injected: a query word that only
    /// appears in a summary must not pull the tool in.
    #[test]
    fn description_matching_requires_name_level_hit() {
        let matched = match_description_tools("trimming");
        for (name, _, _) in &matched {
            assert!(
                name.to_ascii_lowercase().contains("trim"),
                "name-level match required, got {name}"
            );
        }
    }

    /// The same tool mentioned twice contributes once.
    #[test]
    fn description_matching_deduplicates_tools() {
        let matched = match_description_tools("fastp fastp fastp");
        let fastp_hits: Vec<_> = matched.iter().filter(|(n, _, _)| n == "fastp").collect();
        assert_eq!(fastp_hits.len(), 1, "fastp must appear once: {matched:?}");
    }

    /// A known tool mentioned in the description resolves to a pinned
    /// version from the embedded database.
    #[test]
    fn description_matching_pins_versions_from_knowledge_base() {
        let matched = match_description_tools("trim adapters with fastp and index with samtools");
        let fastp = matched.iter().find(|(n, _, _)| n == "fastp").unwrap();
        assert!(
            !fastp.1.is_empty(),
            "fastp must carry a version: {matched:?}"
        );
        assert!(
            !fastp.2.is_empty(),
            "fastp must carry a summary: {matched:?}"
        );
        assert!(
            matched.iter().any(|(n, _, _)| n == "samtools"),
            "samtools must be matched: {matched:?}"
        );
    }
}
