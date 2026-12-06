//! Subcommand dispatch for workflow data exchange and packaging: `import`,
//! `export-dsl`, `export`, `diff`, `pull`, `verify-data`, `schema`, `lock`,
//! and `publish`.
//!
//! The arms moved verbatim out of the crate-root `main` (issue #1490);
//! `global_json` is the global `--json` flag.

use super::Commands;
use crate::commands::output::{handle_diff, handle_export};
use crate::commands::publish::publish_command;
use crate::commands::verify_data::verify_data_command;
use anyhow::Result;

pub(crate) async fn dispatch(command: Commands, global_json: bool) -> Result<()> {
    match command {
        Commands::Import {
            source,
            from,
            output,
        } => {
            let parsed_from = match from.as_deref() {
                Some("nextflow") | Some("nf") => {
                    Some(oxo_flow_core::transpile::SourceFormat::Nextflow)
                }
                Some("snakemake") | Some("smk") => {
                    Some(oxo_flow_core::transpile::SourceFormat::Snakemake)
                }
                Some(other) => anyhow::bail!(
                    "unknown source format '{other}': expected 'nextflow' or 'snakemake'"
                ),
                None => None,
            };
            crate::commands::import::handle_import(
                &source,
                parsed_from,
                output.as_deref(),
                global_json,
            )?;
        }
        Commands::ExportDsl {
            workflow,
            format,
            output,
        } => {
            crate::commands::export_dsl::handle_export_dsl(
                &workflow,
                format.as_deref(),
                output.as_deref(),
                global_json,
            )?;
        }
        Commands::ExportCwl { workflow, output } => {
            crate::commands::export_cwl::handle_export_cwl(
                &workflow,
                output.as_deref(),
                global_json,
            )?;
        }
        Commands::Export {
            workflow,
            format,
            output,
        } => handle_export(workflow, format, output)?,
        Commands::Diff {
            workflow_a,
            workflow_b,
        } => handle_diff(workflow_a, workflow_b, global_json)?,
        Commands::Pull { url, output } => crate::commands::pull::pull_command(&url, output).await?,
        Commands::VerifyData { tree, from } => verify_data_command(tree, from, global_json)?,
        Commands::Schema => {
            let schema = include_str!("../../schema/oxoflow-v1.schema.json");
            print!("{schema}");
            if !schema.ends_with('\n') {
                println!();
            }
        }
        Commands::Lock {
            workflow,
            output,
            check,
            profile,
            args,
        } => crate::commands::lock::lock_command(crate::commands::lock::LockRequest {
            workflow,
            output,
            check,
            profile,
            config_args: args,
            json: global_json,
        })?,
        Commands::Publish {
            workflow,
            output,
            with_lockfiles,
            format,
            sign_key,
        } => publish_command(workflow, output, with_lockfiles, format, sign_key)?,
        _ => unreachable!("outer dispatch routes only this family's commands"),
    }
    Ok(())
}
