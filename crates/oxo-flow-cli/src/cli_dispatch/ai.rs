//! Subcommand dispatch for the AI-facing commands: `ai`, `template`, and
//! `debug`.
//!
//! The arms moved verbatim out of the crate-root `main` (issue #1490).
//! `global_json` is the global `--json` flag; the `ai` arm combines it with
//! its own action flag exactly as before.

use super::Commands;
use crate::commands::ai_status::{ai_setup_command, ai_status_command, ai_test_command};
use crate::commands::project::template_command;
use crate::commands::run::debug_command;
use anyhow::Result;

pub(crate) async fn dispatch(command: Commands, global_json: bool) -> Result<()> {
    match command {
        Commands::Template {
            template,
            output,
            ai,
            force,
            from_url,
            from_file,
            ai_max_retries,
            ai_team_profile,
            ai_attempts,
            ai_contract_feedback,
        } => {
            // CLI flag wins over `[ai] team_profile` — the resolved-config
            // value is merged inside generate_workflow from the config chain.
            let team_profile = match ai_team_profile.as_deref() {
                Some(flag) => Some(
                    flag.parse::<oxo_flow_ai::agent::team::TeamProfile>()
                        .map_err(|e| anyhow::anyhow!(e))?,
                ),
                None => None,
            };
            template_command(
                template,
                output,
                ai,
                force,
                from_url,
                from_file,
                crate::commands::project::TemplateAiOptions {
                    max_retries: ai_max_retries,
                    team_profile,
                    attempts: ai_attempts,
                    contract_feedback: ai_contract_feedback,
                },
            )
            .await?
        }
        Commands::Ai {
            action,
            workflow,
            step,
            level,
            json,
        } => {
            // The global --json and the action's own flag are equivalent:
            // `ai explain` is the only action with a JSON document, and a
            // user may place the global flag before the subcommand.
            let json = json || global_json;
            // `--level` has no default in clap so its PRESENCE can be
            // detected (issue #1703): `--level beginner` is still a request
            // for an explanation, not the quick status. The dispatch applies
            // the beginner default below.
            let level_present = level.is_some();
            let level = level.unwrap_or(crate::commands::ai_explain::ExplainLevel::Beginner);
            // #541: `ai --json` is whitelisted as a JSON command, so an
            // action-less invocation answers with the provider status
            // document instead of a usage error. (With an explicit action
            // the flag keeps its per-action meaning.)
            if action.is_none() && json && workflow.is_none() && step.is_none() && !level_present {
                let provider = oxo_flow_ai::provider::create_provider_from_env()?;
                let name = provider.name();
                let doc = serde_json::json!({
                    "command": "ai",
                    "provider": name,
                    "model": provider.model(),
                    "configured": !matches!(name, "noop" | "disabled"),
                    "hint": "use `oxo-flow ai explain <workflow.oxoflow>` for AI analysis",
                });
                println!("{}", serde_json::to_string_pretty(&doc)?);
                return Ok(());
            }
            // --step/--level/--json/workflow only make sense with 'explain'.
            let explain_args = workflow.is_some() || step.is_some() || level_present || json;
            match action.as_deref() {
                Some("explain") => {
                    let Some(workflow) = workflow else {
                        anyhow::bail!(
                            "'ai explain' requires a workflow file:\n  oxo-flow ai explain <workflow.oxoflow> [--step <rule>] [--level beginner|expert] [--json]"
                        );
                    };
                    crate::commands::ai_explain::ai_explain_command(
                        &workflow,
                        step.as_deref(),
                        level,
                        json,
                    )
                    .await?
                }
                Some("test") => {
                    if explain_args {
                        anyhow::bail!(
                            "'ai test' takes no workflow/--step/--level arguments (a global --json \
                             before the subcommand is accepted but has no document here)"
                        );
                    }
                    ai_test_command().await?
                }
                Some("setup") => {
                    if explain_args {
                        anyhow::bail!(
                            "'ai setup' takes no workflow/--step/--level arguments (a global --json \
                             before the subcommand is accepted but has no document here)"
                        );
                    }
                    ai_setup_command().await?
                }
                None => {
                    if explain_args {
                        anyhow::bail!(
                            "workflow/--step/--level/--json require the 'explain' action:\n  oxo-flow ai explain <workflow.oxoflow>"
                        );
                    }
                    ai_status_command().await?
                }
                Some(other) => {
                    anyhow::bail!(
                        "unknown ai action '{other}' — expected one of: test, setup, explain"
                    )
                }
            }
        }
        Commands::Debug {
            workflow,
            rule_name,
            ai,
        } => debug_command(workflow, rule_name, ai).await?,
        _ => unreachable!("outer dispatch routes only this family's commands"),
    }
    Ok(())
}
