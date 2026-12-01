//! Subcommand dispatch for project scaffolding: `init` and `agent-docs`.
//!
//! The arms moved verbatim out of the crate-root `main` (issue #1490).
//! Both handlers are synchronous and take no global JSON document.

use super::Commands;
use crate::commands::agent_docs::agent_docs_command;
use crate::commands::project::init_command;
use anyhow::Result;

pub(crate) fn dispatch(command: Commands) -> Result<()> {
    match command {
        Commands::Init {
            name,
            dir,
            force,
            agent,
        } => init_command(name, dir, force, agent)?,
        Commands::AgentDocs { dir, force } => agent_docs_command(dir, force)?,
        _ => unreachable!("outer dispatch routes only this family's commands"),
    }
    Ok(())
}
