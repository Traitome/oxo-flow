//! Operator environment-backend preference resolution (issue #1605).
//!
//! Precedence: the comma-separated `OXO_FLOW_ENV_PREFER` environment
//! variable wins over the workflow file's `[cluster] environment_prefer`
//! list. An explicit value is validated strictly, so a typo never silently
//! changes backend selection. With neither set, `None` leaves the workflow
//! author's per-environment `prefer` list authoritative.

use anyhow::Result;
use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::rule::parse_prefer_list;

/// Resolve the operator backend preference list for a workflow: the
/// environment variable wins, then `[cluster] environment_prefer`, else
/// `None`.
pub(crate) fn resolve_operator_prefer(config: &WorkflowConfig) -> Result<Option<Vec<String>>> {
    let env = std::env::var("OXO_FLOW_ENV_PREFER").ok();
    let cluster_prefer: &[String] = config
        .cluster
        .as_ref()
        .map(|c| c.environment_prefer.as_slice())
        .unwrap_or(&[]);
    resolve_operator_prefer_with(env.as_deref(), cluster_prefer)
}

/// Best-effort operator preference for preview-only paths that cannot
/// propagate an error: an invalid explicit list yields `None` here and is
/// rejected by the authoritative [`resolve_operator_prefer`] call before any
/// run/dry-run executes anything.
pub(crate) fn resolve_operator_prefer_lenient(config: &WorkflowConfig) -> Option<Vec<String>> {
    resolve_operator_prefer(config).ok().flatten()
}

/// Shared E026 findings for every environment surface (issue #1605, #1648):
/// static multi-backend ambiguity, invalid/duplicate/empty-selection
/// `prefer`, and `modules` conflicts from `env_groups`, `[defaults]`, every
/// rule's effective environment, and `[[references]]`, plus operator
/// preference (`OXO_FLOW_ENV_PREFER` / `[cluster] environment_prefer`)
/// exclusions. One rendered line per finding, prefixed `[E026]`.
pub(crate) fn environment_e026_findings(
    config: &WorkflowConfig,
    operator_prefer: Option<&[String]>,
) -> Vec<String> {
    let mut findings = oxo_flow_core::format::environment_backend_findings(config);
    findings.extend(oxo_flow_core::format::operator_environment_findings(
        config,
        operator_prefer,
    ));
    findings
}

/// Plan-time environment selection gates shared by `run`/`dry-run`,
/// `cluster submit`, lock generation, and the `run --locked` gate (issue
/// #1605): static E026 ambiguity/invalid-`prefer`/modules conflict, operator
/// preference excluding every declared backend, and the host-effective GPU
/// passthrough check (declaring `gpus` while the backend the resolver would
/// actually select on this host is not docker).
pub(crate) fn validate_environment_selection(
    config: &WorkflowConfig,
    operator_prefer: Option<&[String]>,
) -> Result<()> {
    let backend_findings = environment_e026_findings(config, operator_prefer);
    if !backend_findings.is_empty() {
        anyhow::bail!(
            "workflow has an invalid or ambiguous environment backend specification — fix before running:\n  {}",
            backend_findings.join("\n  ")
        );
    }
    let gpu_findings = oxo_flow_core::format::gpu_selection_findings(config, operator_prefer);
    if !gpu_findings.is_empty() {
        anyhow::bail!(
            "GPU passthrough is declared for an environment whose selected backend cannot honor it — fix before running:\n  {}",
            gpu_findings.join("\n  ")
        );
    }
    Ok(())
}

/// The backend the resolver selects for `rule_name`'s effective environment
/// on this host under the operator preference (issue #1605), or `None` for an
/// environment-less rule. Used by synthetic failure/interrupt records so they
/// carry the same attribution as completed attempts.
pub(crate) fn selected_backend_for_rule(
    config: &WorkflowConfig,
    rule_name: &str,
) -> Option<String> {
    let rule = config.get_rule(rule_name)?;
    let env = config.resolve_environment(rule)?;
    if env.is_empty() {
        return None;
    }
    let operator_prefer = resolve_operator_prefer_lenient(config);
    let resolver = oxo_flow_core::environment::EnvironmentResolver::new()
        .with_operator_prefer(operator_prefer);
    Some(
        resolver
            .selected_backend_or_offline_with_env(&env, &rule.envvars)
            .to_string(),
    )
}

/// The pure decision behind [`resolve_operator_prefer`], with the
/// environment value injected (the test crate forbids `unsafe`, which rules
/// out `set_var`).
pub(crate) fn resolve_operator_prefer_with(
    env: Option<&str>,
    cluster_prefer: &[String],
) -> Result<Option<Vec<String>>> {
    let env_active = env
        .map(parse_prefer_list)
        .is_some_and(|list| !list.is_empty());
    oxo_flow_core::rule::resolve_operator_prefer_list(env, cluster_prefer).map_err(|e| {
        let source = if env_active {
            "OXO_FLOW_ENV_PREFER"
        } else {
            "[cluster] environment_prefer"
        };
        anyhow::anyhow!("{source}: {e}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_wins_over_cluster_and_trims() {
        let got =
            resolve_operator_prefer_with(Some(" pixi , conda "), &["singularity".to_string()])
                .unwrap();
        assert_eq!(got, Some(vec!["pixi".to_string(), "conda".to_string()]));
    }

    #[test]
    fn blank_env_falls_through_to_cluster() {
        let got = resolve_operator_prefer_with(Some("  , "), &["pixi".to_string()]).unwrap();
        assert_eq!(got, Some(vec!["pixi".to_string()]));
    }

    #[test]
    fn neither_set_is_none() {
        assert_eq!(resolve_operator_prefer_with(None, &[]).unwrap(), None);
    }

    #[test]
    fn unknown_env_backend_is_an_error() {
        let err = resolve_operator_prefer_with(Some("pixi,pixie"), &[])
            .unwrap_err()
            .to_string();
        assert!(err.contains("OXO_FLOW_ENV_PREFER"), "{err}");
        assert!(err.contains("pixie"), "{err}");
    }

    #[test]
    fn duplicate_cluster_backend_is_an_error() {
        let err = resolve_operator_prefer_with(None, &["conda".to_string(), "conda".to_string()])
            .unwrap_err()
            .to_string();
        assert!(err.contains("environment_prefer"), "{err}");
        assert!(err.contains("duplicate"), "{err}");
    }
}
