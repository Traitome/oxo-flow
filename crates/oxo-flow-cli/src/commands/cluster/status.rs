//! `cluster status`: the run-aware instance view (issue #1085) when a run
//! directory exists, else the raw scheduler view — listing the current
//! user's jobs when no ids are given, or one verdict per requested id.
//! Pure relocation of the former match arm (issue #1490).

use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::backend::BackendJobStatus;
use oxo_flow_core::backend::ExecutorBackend;
use oxo_flow_core::cluster::ClusterJobConfig;
use std::io::IsTerminal;
use std::path::PathBuf;

use super::*;

/// Human `cluster status` rows printed before truncation. A production run
/// can hold >10k instances; the machine forms (TSV on a pipe, `--json`)
/// always carry every instance.
const STATUS_ROW_LIMIT: usize = 50;

pub(super) async fn status_command(
    backend: Option<String>,
    job_ids: Vec<String>,
    run_dir: Option<PathBuf>,
    queue: Option<String>,
    all: bool,
    json: bool,
) -> Result<()> {
    let cluster_backend = resolve_backend(backend.as_deref())?;

    // Run-aware mode (issue #1085): an explicit `--run-dir`, or the
    // workflow's newest run directory when one exists. `--all` and
    // checkouts that never hosted a cluster run keep the raw
    // scheduler view. Probe the default ONCE: the old guard probed
    // it and then re-derived it for the value, so a run directory
    // rotating in between reached an `expect` with `None`.
    let default_dir = if all { None } else { default_run_dir() };
    if !all && (run_dir.is_some() || default_dir.is_some()) {
        let dir = resolve_run_aware_dir(run_dir.clone(), default_dir)?;
        let mut instances = load_run_instances(&dir)?;
        if !job_ids.is_empty() {
            instances.retain(|instance| {
                job_ids.iter().any(|query| {
                    query == &instance.instance
                        || instance.job_id.as_deref() == Some(query.as_str())
                })
            });
        }

        // Best-effort live-state overlay (PENDING is written at
        // submission; the driver only updates it on settlement).
        // A scheduler failure must not hide the recorded state.
        let ids = instance_job_ids(&instances);
        if !ids.is_empty() {
            let queue_for_status = queue.clone();
            let report = tokio::task::spawn_blocking(move || {
                query_status(
                    &cluster_backend,
                    &ids,
                    queue_for_status.as_deref(),
                    |program, args| {
                        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                        let output = std::process::Command::new(program)
                            .args(&arg_refs)
                            .output()
                            .map_err(|e| anyhow::anyhow!("Failed to execute {program}: {e}"))?;
                        Ok(String::from_utf8_lossy(&output.stdout).to_string())
                    },
                )
            })
            .await
            .context("status query task failed")?;
            if let Ok(report) = report {
                overlay_scheduler_states(&mut instances, &report);
            }
        }

        let counts = state_counts(&instances);
        if json {
            let doc = serde_json::json!({
                "run_dir": dir.display().to_string(),
                "counts": counts,
                "instances": instances,
            });
            println!("{}", serde_json::to_string_pretty(&doc)?);
            return Ok(());
        }

        eprintln!("{} run {}", "Cluster:".bold().cyan(), dir.display());
        if counts.is_empty() {
            eprintln!("  no rule instances recorded");
        } else {
            let summary: Vec<String> = counts
                .iter()
                .map(|(state, count)| format!("{state} {count}"))
                .collect();
            eprintln!("  {}", summary.join("   "));
        }
        if !instances.is_empty() {
            let width = instances
                .iter()
                .map(|i| i.instance.len())
                .max()
                .unwrap_or(8)
                .max("instance".len());
            eprintln!(
                "  {:<width$}  {:<8}  {:<10}  {:<10}  {:<12}  exit",
                "instance", "job", "state", "elapsed", "placement"
            );
            for instance in instances.iter().take(STATUS_ROW_LIMIT) {
                eprintln!(
                    "  {:<width$}  {:<8}  {:<10}  {:<10}  {:<12}  {}",
                    instance.instance,
                    instance.job_id.as_deref().unwrap_or("-"),
                    instance.state,
                    instance.elapsed_label(),
                    instance
                        .placement
                        .as_ref()
                        .map(|p| p.label())
                        .unwrap_or_else(|| "-".to_string()),
                    instance
                        .exit_code
                        .map(|code| code.to_string())
                        .unwrap_or_else(|| "-".to_string()),
                );
            }
            if instances.len() > STATUS_ROW_LIMIT {
                eprintln!(
                    "  … {} more (use --json for the full list)",
                    instances.len() - STATUS_ROW_LIMIT
                );
            }
        }

        // Machine-readable form on stdout (one tab-separated row
        // per instance). In a TTY the human table above is the
        // whole answer — printing the same list twice was issue
        // #1085 C1.
        if !std::io::stdout().is_terminal() {
            for instance in &instances {
                println!("{}", instance_tsv(instance));
            }
        }
        return Ok(());
    }

    if job_ids.is_empty() {
        // No ids: answer "what of MINE is in the queue right now" —
        // the natural first question after a submit, and the one the
        // old hard error left unanswered (the command used to bail
        // with "requires at least one job ID").
        //
        // Tencent Batch's DescribeJobs has no per-user or per-queue
        // scope (only job ids or attribute filters), so an empty
        // listing there means "unsupported", not "no jobs" — say so
        // instead of printing a misleading zero.
        if !oxo_flow_core::backend::cluster::supports_my_jobs_listing(&cluster_backend) {
            eprintln!(
                "{} raw job listing is not supported for {} — pass job ids or use \
                 a run-based view (`cluster status --run-dir <DIR>`)",
                "Note:".yellow(),
                cluster_backend
            );
            if json {
                println!("[]");
            }
            return Ok(());
        }
        // M-8: the scheduler round-trip is a blocking subprocess —
        // off-thread so this async command body never parks a
        // tokio worker.
        let listing = tokio::task::spawn_blocking(move || {
            query_my_jobs(&cluster_backend, queue.as_deref(), |program, args| {
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let output = match std::process::Command::new(program).args(&arg_refs).output() {
                    Ok(out) => out,
                    Err(e) => {
                        eprintln!("  Is {program} installed on this system?");
                        anyhow::bail!("Failed to execute status command: {e}");
                    }
                };
                if !output.status.success() {
                    // bjobs exits non-zero when the queue is empty;
                    // treat that as an empty answer, not a failure.
                    eprintln!(
                        "{} exited {} (no jobs listed)",
                        program,
                        output.status.code().unwrap_or(-1)
                    );
                    return Ok(String::new());
                }
                Ok(String::from_utf8_lossy(&output.stdout).to_string())
            })
        })
        .await
        .context("status query task failed")?;
        let listing = listing?;

        eprintln!(
            "{} {}",
            "Cluster:".bold().cyan(),
            oxo_flow_core::plural(listing.len(), "queued job", "queued jobs")
        );
        for (id, status) in &listing {
            eprintln!("{}", status_line(id, *status));
        }
        // Machine-readable form on stdout, one `<id>\t<state>` per
        // job — human output stays on stderr, the codebase-wide
        // convention. A TTY keeps only the human listing (issue
        // #1085 C1: the same list printed twice).
        if json {
            let jobs: Vec<serde_json::Value> = listing
                .iter()
                .map(|(id, status)| serde_json::json!({"job_id": id, "state": status.label()}))
                .collect();
            println!("{}", serde_json::to_string_pretty(&jobs)?);
        } else if !std::io::stdout().is_terminal() {
            for (id, status) in &listing {
                println!("{id}\t{}", status.label());
            }
        }
        return Ok(());
    }
    for (program, args) in oxo_flow_core::backend::cluster::status_invocations(
        &cluster_backend,
        &job_ids,
        queue.as_deref(),
    ) {
        eprintln!(
            "{} Executing '{} {}'...",
            "Cluster:".bold().cyan(),
            program,
            args.join(" ")
        );
    }

    let mut report = {
        let job_ids = job_ids.clone();
        let queue_for_status = queue.clone();
        tokio::task::spawn_blocking(move || {
            query_status(
                &cluster_backend,
                &job_ids,
                queue_for_status.as_deref(),
                |program, args| {
                    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    let output = match std::process::Command::new(program).args(&arg_refs).output()
                    {
                        Ok(out) => out,
                        Err(e) => {
                            eprintln!("  Is {program} installed on this system?");
                            anyhow::bail!("Failed to execute status command: {e}");
                        }
                    };
                    if !output.status.success() {
                        // A scheduler exits non-zero for "no such job" (qstat -j)
                        // while still naming the others; what it printed still
                        // answers for the ids it did list.
                        eprintln!("{} exited {}", program, output.status.code().unwrap_or(-1));
                    }
                    Ok(String::from_utf8_lossy(&output.stdout).to_string())
                },
            )
        })
        .await
        .context("status query task failed")??
    };

    eprintln!(
        "{} {}:",
        "Cluster:".bold().cyan(),
        oxo_flow_core::plural(report.len(), "job", "jobs")
    );
    // The live queue only answers for jobs still in it. A finished
    // job is invisible to squeue/qstat, yet that is exactly the
    // state a user asks about most — layer the accounting store
    // over the Unknown verdicts, the same way the run driver does
    // (see the executor's terminal_status and issue #244's
    // no-slurmdbd story). A job with no accounting record either
    // keeps its Unknown ("finished, or an unknown id") below.
    let unknown: Vec<String> = report
        .iter()
        .filter(|(_, s)| *s == BackendJobStatus::Unknown)
        .map(|(id, _)| id.clone())
        .collect();
    if !unknown.is_empty() {
        let executor = oxo_flow_core::backend::cluster::ClusterExecutor::new(
            cluster_backend,
            ClusterJobConfig {
                backend: cluster_backend,
                queue: None,
                account: None,
                walltime: None,
                extra_args: Vec::new(),
                name_scope: None,
                volume: None,
            },
        );
        for id in &unknown {
            if let Some(record) = executor.terminal_status(id).await
                && let Some(entry) = report.iter_mut().find(|(rid, _)| rid == id)
            {
                // `id` came from `report`, so the find cannot miss;
                // a skipped overlay is the safe answer if it ever
                // does, never a panic in a status command.
                entry.1 = record.status;
            }
        }
    }
    for (id, status) in &report {
        eprintln!("{}", status_line(id, *status));
    }
    // Machine-readable form on stdout, one `<id>\t<state>` per job —
    // human output stays on stderr, the codebase-wide convention. A
    // TTY keeps only the human listing (issue #1085 C1).
    if json {
        let jobs: Vec<serde_json::Value> = report
            .iter()
            .map(|(id, status)| serde_json::json!({"job_id": id, "state": status.label()}))
            .collect();
        println!("{}", serde_json::to_string_pretty(&jobs)?);
    } else if !std::io::stdout().is_terminal() {
        for (id, status) in &report {
            println!("{id}\t{}", status.label());
        }
    }
    Ok(())
}
