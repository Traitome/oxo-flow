//! `cluster logs`: resolve a job id (or run-dir instance) to captured or
//! scheduler-recorded logs, in the documented fallback order. Pure
//! relocation of the former match arm (issue #1490).

use anyhow::Result;
use colored::Colorize;
use oxo_flow_core::backend::ExecutorBackend;
use oxo_flow_core::cluster::ClusterBackend;
use std::path::PathBuf;

use super::*;

pub(super) async fn logs_command(
    backend: Option<String>,
    job_id: String,
    run_dir: Option<PathBuf>,
    queue: Option<String>,
    tail: Option<usize>,
    json: bool,
) -> Result<()> {
    // Issue #1085 C3: `logs` used to REQUIRE the accounting store
    // (`sacct`) and fail outright on sites without slurmdbd. The
    // chain is now run-dir capture → accounting → scontrol, and the
    // argument may be a rule instance as well as a scheduler id.
    let cluster_backend = resolve_backend(backend.as_deref())?;
    let dir = run_dir.clone().or_else(default_run_dir);
    let mut instance: Option<RunInstance> = None;
    let mut resolved_id = job_id.clone();
    if let Some(dir) = &dir
        && let Ok(instances) = load_run_instances(dir)
    {
        instance = instances
            .iter()
            .find(|i| i.instance == job_id)
            .or_else(|| {
                instances
                    .iter()
                    .find(|i| i.job_id.as_deref() == Some(job_id.as_str()))
            })
            .cloned();
        if let Some(found) = &instance
            && let Some(id) = &found.job_id
        {
            resolved_id = id.clone();
        }
    }

    // 1. The engine's own capture. Present for every submitted job,
    //    accounting or not.
    let captured = instance.as_ref().and_then(|found| {
        let dir = dir.as_deref()?;
        let workdir = run_workdir(dir)?;
        read_captured_logs(
            &workdir,
            &found.instance,
            Some(&dir.join("jobs").join(&found.instance)),
            cluster_backend,
        )
    });

    // 2. Accounting store (sacct / qstat -x / qacct / bacct).
    let executor = oxo_flow_core::backend::cluster::ClusterExecutor::new(
        cluster_backend,
        oxo_flow_core::cluster::ClusterJobConfig {
            backend: cluster_backend,
            queue: queue.clone(),
            account: None,
            walltime: None,
            extra_args: Vec::new(),
            name_scope: None,
            volume: None,
        },
    );
    let accounting = executor.logs(&resolved_id).await.ok();

    // 3. The controller's in-memory record (SLURM), which survives
    //    briefly after a job leaves the queue and needs no slurmdbd.
    let scontrol = if cluster_backend == ClusterBackend::Slurm {
        tokio::process::Command::new("scontrol")
            .args(["show", "job", &resolved_id])
            .output()
            .await
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        None
    };

    let Some((source, logs)) = first_log_source(vec![
        ("run-dir", captured),
        ("accounting", accounting),
        ("scontrol", scontrol),
    ]) else {
        anyhow::bail!(
            "no logs found for '{job_id}' — the run directory has no captured \
             logs (try --run-dir) and the scheduler returned neither an \
             accounting nor a controller record"
        );
    };
    let logs = tail_lines(&logs, tail);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "job_id": resolved_id,
                "instance": instance.as_ref().map(|i| i.instance.clone()),
                "source": source,
                "logs": logs,
            }))?
        );
    } else {
        eprintln!(
            "{} logs for {} (source: {source})",
            "Cluster:".bold().cyan(),
            resolved_id
        );
        println!("{logs}");
    }
    Ok(())
}
