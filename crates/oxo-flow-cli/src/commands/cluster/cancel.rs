//! `cluster cancel`: cancel submitted jobs through the backend's shared
//! invocation mapping. Pure relocation of the former match arm (issue #1490).

use anyhow::{Context, Result};
use colored::Colorize;

use super::*;

pub(super) async fn cancel_command(
    backend: Option<String>,
    job_ids: Vec<String>,
    queue: Option<String>,
    json: bool,
) -> Result<()> {
    let cluster_backend = resolve_backend(backend.as_deref())?;
    // One shared invocation mapping with the driver
    // (`cancel_invocations`): k8s needs `kubectl delete job`, the
    // cloud APIs cancel one id per API call, and the local
    // schedulers take all ids at once (issue #1158 live campaign).
    // `--queue` supplies the GCP location / Tencent zone a cloud
    // CLI needs to resolve a bare id.
    let invocations = oxo_flow_core::backend::cluster::cancel_invocations(
        &cluster_backend,
        &job_ids,
        queue.as_deref(),
    );

    // job_ids is clap-enforced as required, so the empty case never
    // reaches here — usage errors surface at argument parsing with
    // exit code 2, matching `cluster logs` (missing JOB_ID).
    eprintln!(
        "{} Canceling {}...",
        "Cluster:".bold().cyan(),
        oxo_flow_core::plural(job_ids.len(), "job", "jobs")
    );

    let mut outputs: Vec<(String, String)> = Vec::new();
    for (program, args) in invocations {
        let display = format!("{program} {}", args.join(" "));
        let result = tokio::task::spawn_blocking(move || {
            std::process::Command::new(&program).args(&args).output()
        })
        .await
        .context("cancel task failed")?;
        match result {
            Ok(out) if out.status.success() => {
                outputs.push((display, String::from_utf8_lossy(&out.stdout).into_owned()))
            }
            Ok(out) => anyhow::bail!(
                "Command failed with exit code: {}",
                out.status.code().unwrap_or(-1)
            ),
            Err(e) => {
                eprintln!("  Is the cancel command installed on this system?");
                anyhow::bail!("Failed to execute cancel command: {}", e);
            }
        }
    }

    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "backend": cluster_backend.to_string(),
                "job_ids": job_ids,
                "success": true,
                "invocations": outputs
                    .iter()
                    .map(|(command, output)| serde_json::json!({
                        "command": command,
                        "output": output,
                    }))
                    .collect::<Vec<_>>(),
            }))?
        );
        return Ok(());
    }
    eprintln!("{} Successfully canceled jobs.", "✓".green());
    Ok(())
}
