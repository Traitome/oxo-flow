//! Subcommand dispatch for observation and verification surfaces: `info`,
//! `graph`, `status`, `wait`, `knowledge`, `diagnostics`, `report`,
//! `provenance`, and `audit`.
//!
//! The arms moved verbatim out of the crate-root `main` (issue #1490);
//! `global_json` is the global `--json` flag.

use super::{Commands, ProvenanceAction};
use crate::AuditAction;
use crate::commands::attestation::{attest_command, attest_verify_command};
use crate::commands::audit::audit_verify_command;
use crate::commands::diagnostics::diagnostics_command;
use crate::commands::info::info_command;
use crate::commands::knowledge::knowledge_command;
use crate::commands::output::{handle_graph, handle_report};
use crate::commands::provenance::{provenance_diff_command, provenance_verify_command};
use crate::commands::run::handle_status;
use anyhow::Result;

pub(crate) async fn dispatch(command: Commands, global_json: bool) -> Result<()> {
    match command {
        Commands::Info { workflow, format } => info_command(workflow, format)?,
        Commands::Graph {
            workflow,
            format,
            output,
            expanded,
            granularity,
        } => handle_graph(workflow, format, output, expanded, granularity, global_json)?,
        Commands::Status {
            checkpoint,
            workdir,
            timing,
            limit,
        } => handle_status(checkpoint, workdir, global_json, timing, limit).await?,
        Commands::Wait {
            workdir,
            checkpoint,
            timeout,
            interval,
        } => {
            crate::commands::wait::wait_command(crate::commands::wait::WaitRequest {
                workdir,
                checkpoint,
                timeout_secs: timeout,
                interval_secs: interval,
                json: global_json,
            })
            .await?
        }
        Commands::Knowledge { action, format } => knowledge_command(action, format)?,
        Commands::Diagnostics { action, format } => diagnostics_command(action, format)?,
        Commands::Report {
            workflow,
            format,
            output,
            checkpoint_path,
            ai,
            workdir,
            ci,
            no_timestamps,
            strict,
            list_sections,
            run_dir,
            failed,
            plan,
            init_template,
            list_templates,
            r_data,
            diff,
            acct,
            resource_ledger,
            versions_yml,
        } => {
            handle_report(crate::commands::output::ReportArgs {
                workflow,
                format,
                output,
                checkpoint_path,
                ai,
                workdir,
                ci,
                no_timestamps,
                strict,
                list_sections,
                run_dir,
                failed,
                plan,
                init_template,
                list_templates,
                r_data,
                diff,
                acct,
                resource_ledger,
                versions_yml,
            })
            .await?
        }
        Commands::Provenance { action } => match action {
            ProvenanceAction::Verify { checkpoint, ignore } => {
                provenance_verify_command(checkpoint, global_json, &ignore)?
            }
            ProvenanceAction::Diff { left, right } => {
                provenance_diff_command(left, right, global_json)?
            }
            ProvenanceAction::Attest {
                checkpoint,
                key,
                sign,
                output,
            } => attest_command(checkpoint, key, sign, output, global_json)?,
            ProvenanceAction::AttestVerify { file, key } => {
                let code = attest_verify_command(file, key, global_json)?;
                if code != 0 {
                    std::process::exit(code);
                }
            }
            ProvenanceAction::ExportCrate {
                checkpoint,
                profile,
                output,
            } => {
                crate::commands::ro_crate::export_crate_command(
                    checkpoint,
                    output,
                    profile,
                    global_json,
                )?;
            }
        },
        Commands::Audit { action } => match action {
            AuditAction::Verify { export } => {
                let code = audit_verify_command(export, global_json)?;
                if code != 0 {
                    std::process::exit(code);
                }
            }
        },
        _ => unreachable!("outer dispatch routes only this family's commands"),
    }
    Ok(())
}
