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

/// E026 + invalid `prefer` diagnostics for one environment spec
/// (issue #1605). `rule` is the rule/env-group/defaults label the
/// diagnostic attaches to.
fn check_prefer_and_backend_ambiguity(
    env: &EnvironmentSpec,
    rule: Option<&str>,
    diagnostics: &mut Vec<Diagnostic>,
) {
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

/// Workflow-level E026 pass: `env_groups` and `defaults.environment` are
/// shared `EnvironmentSpec`s that rules inherit, so an ambiguous spec there
/// must fail validation even if no rule happens to reference it yet.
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
}

/// Plan-time E026 gate shared by `run` and `dry-run` (issue #1605): the
/// ambiguous-backend / invalid-`prefer` checks `validate` emits as E026
/// diagnostics, rendered as one-line actionable findings. Empty means every
/// rule's environment resolves to an unambiguous backend order. `config` is
/// expected post-`apply_defaults`, so inherited `env_group` / `[defaults]`
/// environments are checked on each rule too.
pub fn environment_backend_findings(config: &crate::config::WorkflowConfig) -> Vec<String> {
    let mut diagnostics = Vec::new();
    check_environment_backend_ambiguity(config, &mut diagnostics);
    for rule in &config.rules {
        check_prefer_and_backend_ambiguity(&rule.environment, Some(&rule.name), &mut diagnostics);
    }
    diagnostics
        .into_iter()
        .map(|d| {
            let subject = d.rule.as_deref().unwrap_or("workflow");
            match d.suggestion {
                Some(s) => format!("[{}] {subject}: {} ({s})", d.code, d.message),
                None => format!("[{}] {subject}: {}", d.code, d.message),
            }
        })
        .collect()
}

pub(super) fn check_environment_shell_safety(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // E026: explicit backend order (issue #1605). A spec declaring more
    // than one runnable backend without a non-empty `prefer` must fail
    // validation instead of silently picking one by source order; invalid
    // or duplicate `prefer` entries are rejected too.
    check_prefer_and_backend_ambiguity(&rule.environment, Some(&rule.name), diagnostics);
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
