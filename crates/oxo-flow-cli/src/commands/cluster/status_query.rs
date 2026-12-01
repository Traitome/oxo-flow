//! Captured scheduler status questions (`cluster status`): one verdict per
//! requested id, and the current user's live listing. The scheduler's output
//! is captured and parsed rather than streamed; `run` is the execution seam.

use anyhow::Result;
use colored::Colorize;
use oxo_flow_core::backend::BackendJobStatus;
use oxo_flow_core::cluster::ClusterBackend;

/// Human one-liner for the parsed status of one job.
pub(super) fn status_line(id: &str, status: BackendJobStatus) -> String {
    match status {
        BackendJobStatus::Unknown => {
            format!("  {id}: not in the queue (finished, or an unknown id)")
        }
        other => format!("  {id}: {}", other.label()),
    }
}

/// Ask the scheduler after `job_ids` and answer one status per id.
///
/// The scheduler's output is CAPTURED and parsed rather than streamed: a bare
/// passthrough gave the caller a transcript when it asked a question, and
/// nothing a machine could read. `run` is the execution seam — the command
/// hands in the real scheduler binary, tests hand in a stub.
pub(super) fn query_status(
    backend: &ClusterBackend,
    job_ids: &[String],
    queue: Option<&str>,
    run: impl Fn(&str, &[String]) -> Result<String>,
) -> Result<Vec<(String, BackendJobStatus)>> {
    let mut report: Vec<(String, BackendJobStatus)> = job_ids
        .iter()
        .map(|id| (id.clone(), BackendJobStatus::Unknown))
        .collect();
    for (program, args) in
        oxo_flow_core::backend::cluster::status_invocations(backend, job_ids, queue)
    {
        for (id, status) in
            oxo_flow_core::backend::cluster::status_report(backend, job_ids, &run(program, &args)?)
        {
            // A scheduler that does not know an id stays silent about it:
            // keep the earlier verdict rather than overwriting it with
            // unknown.
            if status != BackendJobStatus::Unknown
                && let Some(entry) = report.iter_mut().find(|(rid, _)| rid == &id)
            {
                entry.1 = status;
            }
        }
    }
    Ok(report)
}

/// Ask the scheduler for the current user's live jobs and answer one
/// `(id, status)` per listed row — the no-arguments `cluster status` view.
/// Same execution seam as [`query_status`].
///
/// A backend may need more than one invocation to answer the live view
/// (AWS Batch's list-jobs returns only RUNNING jobs unless each live
/// status is requested explicitly), so every invocation is run and the rows
/// are merged; the first id wins if a job transitions between calls.
pub(super) fn query_my_jobs(
    backend: &ClusterBackend,
    queue: Option<&str>,
    run: impl Fn(&str, &[String]) -> Result<String>,
) -> Result<Vec<(String, BackendJobStatus)>> {
    let mut listing: Vec<(String, BackendJobStatus)> = Vec::new();
    for (program, args) in oxo_flow_core::backend::cluster::my_jobs_invocations(backend, queue) {
        eprintln!(
            "{} Executing '{} {}'...",
            "Cluster:".bold().cyan(),
            program,
            args.join(" ")
        );
        // A user listing has no per-requested-id contract: the rows the
        // scheduler returns ARE the answer.
        let rows =
            oxo_flow_core::backend::cluster::parse_job_listing(backend, &run(program, &args)?);
        for row in rows {
            if !listing.iter().any(|(id, _)| id == &row.0) {
                listing.push(row);
            }
        }
    }
    Ok(listing)
}
