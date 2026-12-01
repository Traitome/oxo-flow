use crate::config::WorkflowConfig;
use crate::format::{Diagnostic, Severity};
use crate::rule::Rule;

pub(super) fn check_no_environment(
    rule: &Rule,
    config: &WorkflowConfig,
    executes: bool,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W008: No environment resolvable anywhere. Must mirror
    // WorkflowConfig::resolve_environment (config/expand.rs) — env_group →
    // rule.environment → defaults.environment — or the lint fires on rules
    // that actually inherit a real environment at run time (live: a
    // workflow with only [defaults] environment saw every rule told
    // "will use system environment" while dry-run applied conda).
    // Script- and transform-backed rules run in the same bare system
    // shell as a `shell =` rule (issue #1486 C1), so they are included.
    if executes && config.resolve_environment(rule).is_none() {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: "rule has no environment specification; will use system environment"
                .to_string(),
            rule: Some(rule.name.clone()),
            code: "W008".to_string(),
            suggestion: Some(
                "declare an environment for this rule via [rules.<name>.environment] (conda, docker, pixi, …), or a shared [defaults.environment]"
                    .to_string(),
            ),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_empty_env_group(
    rule: &Rule,
    config: &WorkflowConfig,
    diagnostics: &mut Vec<Diagnostic>,
) {
    // W043 (issue #1220): a rule selects an `[env_groups.<g>]` that is
    // empty. `resolve_environment` returns `Some(empty spec)`, so W008
    // above stays silent (the rule is not un-resolvable) yet the group
    // contributes nothing and the rule silently runs in `system` — the
    // group name reads as if it isolates an environment while the shell
    // gets the bare host. Statically decidable: an empty group is always
    // author error, so warn once per selecting rule.
    if let Some(group_name) = rule.env_group.as_deref()
        && let Some(group) = config.env_groups.get(group_name)
        && group.is_empty()
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: format!(
                "rule selects env_group '{group_name}', but [env_groups.{group_name}] \
                 is empty — the rule will silently run in the system environment"
            ),
            rule: Some(rule.name.clone()),
            code: "W043".to_string(),
            suggestion: Some(format!(
                "populate [env_groups.{group_name}] with a backend (conda/mamba/pixi/\
                 docker/singularity/venv/modules) or remove env_group from rule '{}'",
                rule.name
            )),
            coercion_rule: None,
        });
    }
}

pub(super) fn check_unpinned_environment(rule: &Rule, diagnostics: &mut Vec<Diagnostic>) {
    // W016: Environment uses unpinned specification
    if let Some(ref conda_env) = rule.environment.conda
        && !conda_env.ends_with(".lock")
        && !conda_env.ends_with(".lock.yml")
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: "conda environment file is not a lockfile — builds may not be reproducible"
                .to_string(),
            rule: Some(rule.name.clone()),
            code: "W016".to_string(),
            suggestion: Some(format!(
                "generate a lockfile with 'conda-lock -f {}' for reproducible builds",
                conda_env
            )),
            coercion_rule: None,
        });
    }
    if let Some(ref pixi_env) = rule.environment.pixi
        && !pixi_env.ends_with(".lock")
    {
        diagnostics.push(Diagnostic {
            severity: Severity::Info,
            message: "pixi environment is not a lockfile — builds may not be reproducible"
                .to_string(),
            rule: Some(rule.name.clone()),
            code: "W016".to_string(),
            suggestion: Some("use 'pixi.lock' for reproducible builds".to_string()),
            coercion_rule: None,
        });
    }
}
