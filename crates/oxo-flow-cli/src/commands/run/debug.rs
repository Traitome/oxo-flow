//! `debug` command execution: expands rule shell and script commands and
//! explains them, optionally with AI analysis.

use super::*;
use crate::commands::print_banner;
use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use std::path::PathBuf;

pub async fn debug_command(workflow: PathBuf, rule_name: Option<String>, ai: bool) -> Result<()> {
    print_banner();
    let mut config = WorkflowConfig::from_file(&workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;

    config.apply_defaults();
    config
        .expand_wildcards()
        .context("failed to expand wildcard rules")?;

    // One placeholder map shared by every consumer below (AI analysis, DAG
    // build, rule dump) — all expand from the same config, so they must see
    // the same values. Per-rule rendering adds the instance's own fan-out
    // bindings through `rule_placeholder_values` (the executor's exact
    // scope), so a transform stage's carried metadata token resolves here
    // like it does in `run` (issue #1472).
    let wildcard_values = config_placeholder_values(&config.config);
    let sensitive_values = sensitive_values_of(&config);
    let interpreter_map = config.workflow.interpreter_map.clone();

    // AI: auto-detect from workflow [ai] or explicit --ai flag
    if let Some(provider) = crate::commands::ai_template::try_resolve_ai(Some(&workflow), ai) {
        let expanded: Vec<String> = config
            .rules
            .iter()
            .map(|r| {
                let rule_scope = rule_placeholder_values(&config, &r.name, &wildcard_values);
                let command = preview_command_or_error(
                    r,
                    &rule_scope,
                    &interpreter_map,
                    &sensitive_values,
                    oxo_flow_core::scheduler::detect_system_limits(),
                )
                .unwrap_or_else(|| "(no shell or script command)".to_string());
                format!(
                    "## {}\nthreads={}, memory={}, env={:?}\n```bash\n{}\n```",
                    r.name,
                    r.resources.threads,
                    r.resources.memory.as_deref().unwrap_or("1G"),
                    r.environment,
                    command
                )
            })
            .collect();
        let joined = expanded.join("\n\n");

        let system = r#"## Role
You are a bioinformatics pipeline debugger. Explain each expanded shell or script command in plain language,
flagging potential issues: parameter misuse, resource mismatch, missing required flags, or
logical errors. Output format per rule:

**rule_name**: <what this command does — 1 sentence>
⚠ <any issues found — 1 line per issue, or "No issues" if clean>
"#
        .to_string();
        let user = format!(
            "## Workflow: {}\n\n## Expanded Commands\n\n{joined}\n\n## Task\nExplain each command and flag issues.",
            workflow.display()
        );

        println!("{}", "  Analyzing commands...".bold().cyan());
        // Session archival is part of the "everything archived" contract:
        // both outcomes — analysis and provider failure — must leave a
        // session record behind. On a provider failure the command still
        // falls through to the deterministic rule dump below (existing
        // behavior); the session records the failure before the fallthrough.
        let mut session = crate::commands::ai_session::AiCommandSession::begin(
            "debug",
            &workflow.display().to_string(),
            &provider,
        )
        .with_workflow(&workflow);
        // `provider.chat` hides the usage record behind a bare String, so the
        // session calls the message-level API directly — same transcript,
        // plus the token counts the archive needs. An empty reply keeps the
        // old `chat` semantics (EmptyResponse → fall through).
        use oxo_flow_ai::types::Message;
        let mut messages = vec![Message::system(&system), Message::user(&user)];
        session.record_messages(&messages);
        match provider.chat_with_tools(&messages, &[]).await {
            Ok(response) => {
                session.record_usage(&response.usage);
                match response.content {
                    Some(text) if !text.trim().is_empty() => {
                        // Archive the model's answer as the assistant turn
                        // (issue #1736): the transcript must be the full
                        // exchange, not just the prompt.
                        messages.push(Message::assistant(&text));
                        session.record_messages(&messages);
                        println!("\n{}\n{text}", "AI Analysis".bold().green().underline());
                        session.complete(0.9);
                        return Ok(());
                    }
                    _ => {
                        session.fail("empty response");
                        eprintln!("  AI analysis failed: empty response");
                    }
                }
            }
            Err(e) => {
                // Sanitized reason: never echo the endpoint URL or upstream
                // response body to the terminal or the session archive.
                let reason = e.attribution_reason();
                session.fail(&reason);
                eprintln!("  AI analysis failed: {reason}");
            }
        }
    }

    let dag = WorkflowDag::from_config(&config).context("failed to build workflow DAG")?;

    let rules_to_show: Vec<&oxo_flow_core::rule::Rule> = if let Some(ref name) = rule_name {
        match config.rules.iter().find(|r| r.name == *name) {
            Some(r) => vec![r],
            None => {
                // Instance names are what the expanded DAG holds, but every
                // other surface — the workflow file, `lint`, `validate`,
                // docs — uses the template name (issue #862). Accept it and
                // show every instance expanded from that template.
                let instances: Vec<&oxo_flow_core::rule::Rule> = config
                    .rules
                    .iter()
                    .filter(|r| config.template_of(&r.name) == Some(name.as_str()))
                    .collect();
                if !instances.is_empty() {
                    if !crate::commands::is_quiet() {
                        eprintln!(
                            "{} template '{}' expanded to {}",
                            "Debug:".bold().cyan(),
                            name,
                            oxo_flow_core::plural(instances.len(), "instance", "instances")
                        );
                    }
                    instances
                } else {
                    let mut candidates: Vec<&str> = config
                        .rule_templates
                        .iter()
                        .map(|r| r.name.as_str())
                        .chain(config.rules.iter().map(|r| r.name.as_str()))
                        .collect();
                    candidates.sort_unstable();
                    candidates.dedup();
                    let suggestions = nearest_rule_names(name, &candidates, 5);
                    if suggestions.is_empty() {
                        eprintln!("{} rule '{}' not found", "error:".bold().red(), name);
                    } else {
                        eprintln!(
                            "{} rule '{}' not found — did you mean: {}?",
                            "error:".bold().red(),
                            name,
                            suggestions.join(", ")
                        );
                    }
                    return Err(anyhow::anyhow!("rule not found"));
                }
            }
        }
    } else {
        config.rules.iter().collect()
    };

    // --quiet suppresses the per-rule debug listing (docs/commands/debug.md);
    // resolution errors above remain visible.
    if crate::commands::is_quiet() {
        return Ok(());
    }

    eprintln!(
        "{} Debugging {} rules",
        "Debug:".bold().cyan(),
        rules_to_show.len()
    );

    for rule in &rules_to_show {
        eprintln!("{}", format!("── Rule: {} ──", rule.name).bold().cyan());

        // The executor's exact per-instance scope: workflow-wide
        // `{config.*}` values plus this instance's fan-out bindings.
        let rule_scope = rule_placeholder_values(&config, &rule.name, &wildcard_values);

        if let Some(ref desc) = rule.description {
            eprintln!("  {} {}", "Description:".dimmed(), desc);
        }

        if !rule.output.is_empty() {
            let expanded_outputs: Vec<String> = rule
                .output
                .iter()
                .map(|o| {
                    let expanded =
                        oxo_flow_core::executor::checkpoint::expand_config_in_path(o, &rule_scope);
                    oxo_flow_core::executor::process::mask_sensitive(&expanded, &sensitive_values)
                })
                .collect();
            eprintln!("  {} {:?}", "Outputs:".dimmed(), expanded_outputs);
        }

        if !rule.envvars.is_empty() {
            let expanded_env: std::collections::BTreeMap<&str, String> = rule
                .envvars
                .iter()
                .map(|(k, v)| {
                    let expanded =
                        oxo_flow_core::executor::checkpoint::expand_config_in_path(v, &rule_scope);
                    (
                        k.as_str(),
                        oxo_flow_core::executor::process::mask_sensitive(
                            &expanded,
                            &sensitive_values,
                        ),
                    )
                })
                .collect();
            eprintln!("  {} {:?}", "Envvars:".dimmed(), expanded_env);
        }

        if let Some(ref cmd) = rule.shell {
            let expanded = oxo_flow_core::executor::process::render_shell_command(
                cmd,
                rule,
                &rule_scope,
                oxo_flow_core::scheduler::detect_system_limits(),
            );
            let masked =
                oxo_flow_core::executor::process::mask_sensitive(&expanded, &sensitive_values);
            eprintln!("  {} {}", "Shell (expanded):".dimmed(), masked);
        }

        if rule.script.is_some() {
            // Same shared renderer the executor uses (issue #1891), so the
            // preview shows the interpreter override/map and expansion the
            // run would apply.
            match oxo_flow_core::executor::process::render_script_command(
                rule,
                &rule_scope,
                &interpreter_map,
                oxo_flow_core::scheduler::detect_system_limits(),
            ) {
                Ok(Some(expanded)) => {
                    let masked = oxo_flow_core::executor::process::mask_sensitive(
                        &expanded,
                        &sensitive_values,
                    );
                    eprintln!("  {} {}", "Script (expanded):".dimmed(), masked);
                }
                Ok(None) => {}
                Err(error) => eprintln!(
                    "  {} {}",
                    "Script (expanded):".dimmed(),
                    format!(
                        "(could not render: {})",
                        oxo_flow_core::executor::process::mask_sensitive(
                            &error.to_string(),
                            &sensitive_values
                        )
                    )
                    .red()
                ),
            }
        }

        if let Ok(deps) = dag.dependencies(&rule.name)
            && !deps.is_empty()
        {
            let mut deps = deps;
            deps.sort();
            deps.dedup();
            eprintln!("  {} {:?}", "Dependencies:".dimmed(), deps);
        }

        eprintln!();
    }

    Ok(())
}

/// The preview command for the `--ai` rule transcript: the shared expanded
/// shell/script command, masked. A render error is shown inline rather than
/// dropping the rule from the prompt.
fn preview_command_or_error(
    rule: &oxo_flow_core::rule::Rule,
    rule_scope: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    sensitive_values: &[String],
    limits: oxo_flow_core::scheduler::ResourceLimits,
) -> Option<String> {
    match oxo_flow_core::executor::process::render_rule_preview_command(
        rule,
        rule_scope,
        interpreter_map,
        limits,
    ) {
        Ok(command) => command
            .map(|text| oxo_flow_core::executor::process::mask_sensitive(&text, sensitive_values)),
        Err(error) => Some(format!(
            "(could not render command: {})",
            oxo_flow_core::executor::process::mask_sensitive(&error.to_string(), sensitive_values)
        )),
    }
}
