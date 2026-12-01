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
