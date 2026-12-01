//! Subcommand dispatch for server, environment, scheduler, and shell
//! infrastructure: `config`, `serve`, `env`, `runs`, `cluster`,
//! `completions`, and `license`.
//!
//! The arms moved verbatim out of the crate-root `main` (issue #1490);
//! `global_json` is the global `--json` flag.

use super::{Commands, EnvAction};
use crate::commands::cluster::cluster_command;
use crate::commands::completions::handle_completions;
use crate::commands::infra::{env_command, handle_license};
use crate::commands::runs_gc::runs_command;
use anyhow::Result;

pub(crate) async fn dispatch(command: Commands, global_json: bool) -> Result<()> {
    match command {
        Commands::Config { action } => crate::commands::infra::handle_config(action)?,
        Commands::Serve {
            mode,
            host,
            port,
            base_path,
            open_browser,
        } => crate::commands::web::handle_serve(mode, host, port, base_path, open_browser).await?,
        Commands::Env { action } => {
            // Global --json and the action flag are equivalent (issue #1336).
            let action_json = match &action {
                EnvAction::List { json, .. } | EnvAction::Check { json, .. } => *json,
                _ => false,
            };
            env_command(action, action_json || global_json).await?
        }
        Commands::Runs { action } => runs_command(action, global_json).await?,
        Commands::Cluster { action } => cluster_command(action, global_json).await?,
        Commands::Completions { shell } => handle_completions(shell)?,
        Commands::License { path } => handle_license(path, global_json)?,
        _ => unreachable!("outer dispatch routes only this family's commands"),
    }
    Ok(())
}
