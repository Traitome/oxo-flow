use crate::format::{Diagnostic, Severity};
use crate::rule::{EnvironmentSpec, Rule};

/// Best-effort recovery of the offending environment field's value for
/// the E016 message (shell_risk returns only the field name + character).
fn environment_field_value(env: &EnvironmentSpec, field: &str) -> String {
    let value = match field {
        "conda" => env.conda.as_deref(),
        "mamba" => env.mamba.as_deref(),
        "pixi" => env.pixi.as_deref(),
        "docker" => env.docker.as_deref(),
        "singularity" => env.singularity.as_deref(),
        "venv" => env.venv.as_deref(),
        "conda_prefix" => env.conda_prefix.as_deref(),
        "mamba_prefix" => env.mamba_prefix.as_deref(),
        "venv_requirements" => env.venv_requirements.as_deref(),
        _ => None,
    };
    value.unwrap_or_default().to_string()
}

/// E026 diagnostics for one environment spec (issue #1605): modules
/// combined with another backend, invalid `prefer`, and multi-backend
/// ambiguity without an explicit order. `rule` is the rule/env-group/
/// defaults/reference label the diagnostic attaches to.
fn check_prefer_and_backend_ambiguity(
    env: &EnvironmentSpec,
    rule: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    if let Some(message) = env.modules_conflict_message() {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message,
            rule: rule.map(str::to_string),
            code: "E026".to_string(),
            suggestion: Some(
                "split them across rules, or load the modules inside the rule's own shell"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
    if let Err(err) = env.validate_prefer() {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: err.to_string(),
            rule: rule.map(str::to_string),
            code: "E026".to_string(),
            suggestion: err.suggestion(),
            coercion_rule: None,
        });
    }
    if let Some((message, suggestion)) = env.backend_conflict_message() {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message,
            rule: rule.map(str::to_string),
            code: "E026".to_string(),
            suggestion: Some(suggestion),
            coercion_rule: None,
        });
    }
}

/// Workflow-level E026 pass over shared specs (`env_groups`,
/// `defaults.environment`, `[[references]]` environments) **and** each rule's
/// effective environment (`env_groups` → inline → `[defaults]`, issue #1210):
/// a rule shadowed by an `env_group` is validated on the spec that will
/// actually run, matching `run`/`dry-run`.
pub(super) fn check_environment_backend_ambiguity(
    config: &crate::config::WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut groups: Vec<(&String, &EnvironmentSpec)> = config.env_groups.iter().collect();
    groups.sort_by(|a, b| a.0.cmp(b.0));
    for (name, env) in groups {
        check_prefer_and_backend_ambiguity(env, Some(name), diagnostics);
    }
    if let Some(env) = config.defaults.environment.as_ref() {
        check_prefer_and_backend_ambiguity(env, Some("defaults.environment"), diagnostics);
    }
    for rule in &config.rules {
        if let Some(env) = config.resolve_environment(rule) {
            check_prefer_and_backend_ambiguity(&env, Some(&rule.name), diagnostics);
        }
    }
    for reference in &config.references {
        if let Some(env) = reference.environment.as_ref() {
            let label = format!("reference {}", reference.name);
            check_prefer_and_backend_ambiguity(env, Some(&label), diagnostics);
        }
    }
}

/// E026 diagnostics for an operator preference list that excludes every
/// backend a rule or reference declares (issue #1605). Depends on operator
/// input, so callers that know the resolved operator preference (`validate`,
/// plan-time gates) compute it and merge with the static E026 pass.
pub fn operator_preference_diagnostics(
    config: &crate::config::WorkflowConfig,
    operator_prefer: Option<&[String]>,
) -> Vec<Diagnostic> {
    let Some(prefer) = operator_prefer.filter(|p| !p.is_empty()) else {
        return Vec::new();
    };
    let mut diagnostics = Vec::new();
    let mut check = |env: &EnvironmentSpec, label: String| {
        if env.is_empty() || !env.candidate_backends(Some(prefer)).is_empty() {
            return;
        }
        let declared = env.declared_backends();
        let declared_list = if declared.is_empty() {
            "none (system)".to_string()
        } else {
            declared.join(", ")
        };
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "operator backend preference [{}] excludes every backend this environment declares ({declared_list}) — no backend can be selected",
                prefer.join(", ")
            ),
            rule: Some(label),
            code: "E026".to_string(),
            suggestion: Some(
                "adjust OXO_FLOW_ENV_PREFER / [cluster] environment_prefer, or declare a backend the preference allows"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    };
    for rule in &config.rules {
        if let Some(env) = config.resolve_environment(rule) {
            check(&env, rule.name.clone());
        }
    }
    for reference in &config.references {
        if let Some(env) = reference.environment.as_ref() {
            check(env, format!("reference {}", reference.name));
        }
    }
    diagnostics
}

fn render_backend_finding(d: &Diagnostic) -> String {
    let subject = d.rule.as_deref().unwrap_or("workflow");
    match d.suggestion.as_deref() {
        Some(s) => format!("[{}] {subject}: {} ({s})", d.code, d.message),
        None => format!("[{}] {subject}: {}", d.code, d.message),
    }
}

/// Plan-time E026 gate shared by `run` and `dry-run` (issue #1605): the
/// ambiguous-backend / invalid-`prefer` / modules-conflict checks `validate`
/// emits as E026 diagnostics, rendered as one-line actionable findings.
/// Empty means every rule's effective environment resolves to an unambiguous
/// backend order.
pub fn environment_backend_findings(config: &crate::config::WorkflowConfig) -> Vec<String> {
    let mut diagnostics = Vec::new();
    check_environment_backend_ambiguity(config, &mut diagnostics);
    diagnostics.iter().map(render_backend_finding).collect()
}

/// Plan-time E026 gate for an operator preference that excludes every
/// backend a rule/reference declares (issue #1605).
pub fn operator_environment_findings(
    config: &crate::config::WorkflowConfig,
    operator_prefer: Option<&[String]>,
) -> Vec<String> {
    operator_preference_diagnostics(config, operator_prefer)
        .iter()
        .map(render_backend_finding)
        .collect()
}

fn gpu_selection_diagnostics_with(
    config: &crate::config::WorkflowConfig,
    operator_prefer: Option<&[String]>,
    host_aware: bool,
) -> Vec<Diagnostic> {
    // Build the host-aware resolver lazily: `EnvironmentResolver::new`
    // probes mamba/micromamba/apptainer, and a workflow with no `gpus`
    // declaration (or static `validate`) needs no resolver at all.
    let mut resolver: Option<crate::environment::EnvironmentResolver> = None;
    let mut out = Vec::new();
    let mut check = |env: &EnvironmentSpec, label: String| {
        let Some(gpus) = env.gpus.as_deref() else {
            return;
        };
        let selected = if host_aware {
            let resolver = resolver.get_or_insert_with(|| {
                crate::environment::EnvironmentResolver::new()
                    .with_operator_prefer(operator_prefer.map(<[String]>::to_vec))
            });
            resolver.selected_backend_or_offline(env)
        } else {
            env.selected_backend_offline(operator_prefer)
        };
        if selected == "docker" {
            return;
        }
        out.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "environment declares 'gpus' = {gpus:?} but the selected backend is '{selected}' — GPU passthrough maps only to docker's --gpus"
            ),
            rule: Some(label),
            code: "E002".to_string(),
            suggestion: Some(
                "put docker first in prefer / adjust the operator preference, or remove gpus"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    };
    for rule in &config.rules {
        if let Some(env) = config.resolve_environment(rule) {
            check(&env, rule.name.clone());
        }
    }
    for reference in &config.references {
        if let Some(env) = reference.environment.as_ref() {
            check(env, format!("reference {}", reference.name));
        }
    }
    out
}

/// Static effective-selection GPU passthrough diagnostics for `validate`
/// (issue #1605): `gpus` maps only to docker's `--gpus`, so an effective
/// environment whose **statically** selected backend (author `prefer`,
/// operator preference, eligibility) is not docker is E002. No host-capability
/// probing — `validate` stays host-independent; `run`/`dry-run`/`cluster
/// submit`/lock apply the host-aware [`gpu_selection_findings`] gate.
pub fn gpu_selection_diagnostics(
    config: &crate::config::WorkflowConfig,
    operator_prefer: Option<&[String]>,
) -> Vec<Diagnostic> {
    gpu_selection_diagnostics_with(config, operator_prefer, false)
}

/// Host-effective GPU passthrough gate for `run`/`dry-run`, `cluster submit`,
/// and lock generation/verification (issue #1605): rendered one-line findings
/// when a host-capability fallback (or author/operator preference) would
/// select a non-docker backend for a rule that declares `gpus`.
pub fn gpu_selection_findings(
    config: &crate::config::WorkflowConfig,
    operator_prefer: Option<&[String]>,
) -> Vec<String> {
    gpu_selection_diagnostics_with(config, operator_prefer, true)
        .iter()
        .map(render_backend_finding)
        .collect()
}

pub(super) fn check_environment_shell_safety(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // E016: shell-unsafe characters in the environment spec. Every
    // environment field is interpolated into a rendered shell line, so
    // a metacharacter in e.g. `environment.docker` would execute on
    // the host. Path fields keep `~`/`$VAR`/`{config.*}` semantics and
    // only reject the hard injection set — see
    // `EnvironmentSpec::shell_risk` for the two-tier rules.
    if let Some((field, ch)) = rule.environment.shell_risk() {
        diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: format!(
                "environment.{field} contains shell-unsafe character {ch:?}: '{}'",
                environment_field_value(&rule.environment, field),
            ),
            rule: Some(rule.name.clone()),
            code: "E016".to_string(),
            suggestion: Some(format!(
                "remove shell metacharacters from environment.{field} — image refs and \
                 module names may only contain [A-Za-z0-9._:/@-]"
            )),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_unqualified_docker_image(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W028: unqualified docker image reference. A bare name is not an
    // error — docker re-resolves it against docker.io and the engine
    // adds a single quay.io/biocontainers fallback — but reproducibility
    // and mirror behavior depend on the full reference, so say so.
    if let Some(spec) = &rule.environment.docker
        && crate::environment::is_unqualified_image_spec(spec)
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "environment.docker '{spec}' is not fully qualified — resolves against \
                 docker.io with one quay.io/biocontainers fallback retry"
            ),
            rule: Some(rule.name.clone()),
            code: "W028".to_string(),
            suggestion: Some(
                "use the fully qualified reference (registry/name:tag) for reproducible pulls"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
}
