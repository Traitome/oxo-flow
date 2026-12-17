//! `oxo-flow cluster …` dispatch (issue #1490 split).
//!
//! Physical layout split only: `crate::commands::cluster::cluster_command`
//! resolves exactly as before. Each action arm lives in its own file, and
//! the shared seams beside them are `backend` (`--backend` /
//! `$OXO_FLOW_CLUSTER_BACKEND` resolution), `status_query` (captured
//! scheduler status/listing questions), `submit_wrapper` (dependency-aware
//! submit-script generation), and `run_state` (run-directory state behind
//! the run-aware views).

mod backend;
mod cancel;
mod logs;
mod run_state;
mod status;
mod status_query;
mod submit;
mod submit_wrapper;
#[cfg(test)]
mod tests;

use backend::*;
use cancel::cancel_command;
use logs::logs_command;
use run_state::*;
use status::status_command;
use status_query::*;
use submit::submit_command;
use submit_wrapper::*;

use crate::ClusterAction;
use crate::commands::print_banner;
use anyhow::Result;

pub async fn cluster_command(action: ClusterAction, json: bool) -> Result<()> {
    print_banner();
    match action {
        ClusterAction::Submit {
            workflow,
            backend,
            queue,
            account,
            walltime,
            extra_args,
            singularity_sifs,
            output,
            target,
            module,
            dry_run,
            with_dependencies,
        } => submit_command(
            workflow,
            backend,
            queue,
            account,
            walltime,
            extra_args,
            singularity_sifs,
            output,
            target,
            module,
            dry_run,
            with_dependencies,
        )?,
        ClusterAction::Status {
            backend,
            job_ids,
            run_dir,
            queue,
            all,
        } => status_command(backend, job_ids, run_dir, queue, all, json).await?,
        ClusterAction::Cancel {
            backend,
            job_ids,
            queue,
        } => cancel_command(backend, job_ids, queue, json).await?,
        ClusterAction::Logs {
            backend,
            job_id,
            run_dir,
            queue,
            tail,
        } => logs_command(backend, job_id, run_dir, queue, tail, json).await?,
    }
    Ok(())
}
