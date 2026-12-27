//! Cluster (SLURM/PBS/SGE/LSF) executor + shared scheduler-output parsing.
//!
//! Directive generation lives in `crate::cluster` and stays as-is (issue #74);
//! this module is the submission/tracking layer above it. Job-id and
//! status-line parsing is shared (issue #74 comment 5): tracking and
//! array-index mapping need the same logic.

use super::{BackendJobStatus, ScheduledRule, TerminalRecord};
use crate::cluster::{
    ArrayBodyExtras, ClusterBackend, ClusterJobConfig,
    generate_array_submit_script_with_secrets_selected,
    generate_submit_script_with_secrets_selected,
};
use crate::error::{OxoFlowError, Result};
use crate::resource_ledger::{ResourceSource, ResourceUsage};
use chrono::Utc;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// Bounded grace after killing a probe process group while waiting for the
/// child to be reaped.
const PROBE_KILL_GRACE: std::time::Duration = std::time::Duration::from_secs(1);
/// Bounded grace for probe output pipes to close after the child exits.
const PROBE_PIPE_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

struct BoundedCommandOutput {
    success: bool,
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

async fn read_child_pipe<R>(pipe: Option<R>) -> Vec<u8>
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;
    let mut bytes = Vec::new();
    if let Some(mut pipe) = pipe {
        let _ = pipe.read_to_end(&mut bytes).await;
    }
    bytes
}

/// Append the chosen partition/node context to a scheduler submission
/// error (issue #1663).
fn attach_placement_context(error: OxoFlowError, context: &str) -> OxoFlowError {
    match error {
        OxoFlowError::Config { message } => OxoFlowError::Config {
            message: format!("{message}; {context}"),
        },
        other => OxoFlowError::Config {
            message: format!("{other}; {context}"),
        },
    }
}

/// Parse the scheduler-assigned job id from a submission's output.
///
/// SLURM submissions use `--parsable` (bare id on stdout) with a sentence
/// fallback; PBS prints a bare id; SGE/LSF print sentences (issue #74
/// phase-1 item 1 — the old wrapper script chained `Submitted batch job N`
/// into `--dependency`, which silently broke).
pub fn parse_job_id(backend: &ClusterBackend, stdout: &str, stderr: &str) -> Result<String> {
    let out = stdout.trim();
    match backend {
        ClusterBackend::Slurm => {
            if !out.is_empty() && out.chars().all(|c| c.is_ascii_digit()) {
                return Ok(out.to_string()); // --parsable
            }
            // `--parsable` with a cluster name configured prints
            // `<jobid>;<cluster>` (issue #1792) — the numeric head is the
            // job id. Any other `;`-shaped text that has no all-digit field
            // falls through to the sentence fallback / error.
            if let Some(id) = out
                .split(';')
                .map(str::trim)
                .find(|field| !field.is_empty() && field.chars().all(|c| c.is_ascii_digit()))
            {
                return Ok(id.to_string());
            }
            parse_with_regex(r"Submitted batch job (\d+)", stderr.trim())
        }
        ClusterBackend::Pbs => {
            if !out.is_empty() && !out.contains(char::is_whitespace) {
                return Ok(out.to_string());
            }
            Err(unparseable("PBS", out, stderr.trim()))
        }
        ClusterBackend::Sge => parse_with_regex(r"Your job(?:-array)? (\d+)", out),
        ClusterBackend::Lsf => parse_with_regex(r"Job <(\d+)> is submitted", out),
        ClusterBackend::Kubernetes => {
            if !out.is_empty() {
                if let Some(name) = out
                    .strip_prefix("job.batch/")
                    .and_then(|s| s.strip_suffix(" created"))
                {
                    return Ok(name.trim().to_string());
                }
                return Ok(out.to_string());
            }
            Err(unparseable("Kubernetes", out, stderr.trim()))
        }
        ClusterBackend::AwsBatch => {
            if out.is_empty() {
                return Err(unparseable("AWS Batch", out, stderr.trim()));
            }
            // `--query jobId --output text` returns the bare id, but a
            // wrapped/older CLI may ignore the query and print the whole
            // SubmitJob response. Key on the id it carries instead of
            // returning the JSON document as a job id (which would also
            // corrupt array child handles `{id}:{n}`).
            if let Ok(doc) = serde_json::from_str::<serde_json::Value>(out)
                && let Some(id) = doc.get("jobId").and_then(|v| v.as_str())
                && !id.is_empty()
            {
                return Ok(id.to_string());
            }
            Ok(out.to_string())
        }
        ClusterBackend::GcpBatch => {
            if !out.is_empty() {
                return Ok(out.to_string());
            }
            Err(unparseable("GCP Batch", out, stderr.trim()))
        }
        ClusterBackend::TencentBatch => {
            // SubmitJob's reply is {"JobId":"job-…","RequestId":…}. Key on
            // the id field instead of echoing the whole document (which
            // would corrupt array child handles `{id}:{n}`).
            match serde_json::from_str::<serde_json::Value>(out)
                .ok()
                .and_then(|v| tccli_body(&v)["JobId"].as_str().map(str::to_string))
            {
                Some(id) => Ok(id),
                _ => Err(unparseable("Tencent Batch", out, stderr.trim())),
            }
        }
    }
}

fn parse_with_regex(pattern: &str, text: &str) -> Result<String> {
    let re = regex::Regex::new(pattern).expect("static regex compiles");
    re.captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .ok_or_else(|| unparseable("job id", text, ""))
}

/// Mint a GCP Batch job id from a rule/job directory name. GCP caps ids
/// at 63 chars (`^[a-z]([a-z0-9-]{0,61}[a-z0-9])?$`): "oxoflow-" (8) +
/// "-" (1) + millis (13) leaves 41 for the name — clamp the sanitized
/// dir or long rule names fail gcloud's id validation on every submit.
fn mint_gcp_job_id(dir: &str, millis: i64) -> String {
    let name = super::gcp_batch::sanitize_gcp_batch_name(dir);
    format!("oxoflow-{}-{}", &name[..name.len().min(41)], millis)
}

/// Identity portion of a minted GCP Batch job id: the script's job
/// directory, including the array chunk directory when there is one.
///
/// The driver writes `…/jobs/<template>/chunk-N/job.sh` for an array chunk
/// and `…/jobs/<instance>/job.sh` for a single job. Using only the immediate
/// parent named EVERY array chunk `chunk-1`/`chunk-2`, so two rules' arrays
/// submitted within the same millisecond minted the same GCP job id (a
/// duplicate-id error) and the ids named nothing recognizable. Walk up to
/// two components, stopping at the run's `jobs/` container.
fn gcp_job_name_source(script_path: &Path) -> String {
    let mut parts: Vec<&str> = Vec::new();
    let mut cursor = script_path.parent();
    while parts.len() < 2 {
        let Some(dir) = cursor else { break };
        let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
            break;
        };
        if name == "jobs" {
            break;
        }
        parts.insert(0, name);
        cursor = dir.parent();
    }
    if parts.is_empty() {
        "job".to_string()
    } else {
        parts.join("-")
    }
}

fn unparseable(what: &str, stdout: &str, stderr: &str) -> OxoFlowError {
    OxoFlowError::Config {
        message: format!("cannot parse {what} from '{stdout}' / '{stderr}'"),
    }
}

/// The response BODY of a tccli call.
///
/// `tccli --output json` prints the API response body itself
/// (`{"JobId": …}`) — tccli's action caller unwraps the HTTP layer's
/// `{"Response": …}` envelope before formatting (`tccli/action_caller.py`,
/// `raw.get("Response", raw)`). The API reference and its examples show the
/// envelope because that is the wire shape, so accept both: a recorded
/// API-shaped fixture and a real CLI reply parse alike.
fn tccli_body(doc: &serde_json::Value) -> &serde_json::Value {
    doc.get("Response")
        .filter(|value| value.is_object())
        .unwrap_or(doc)
}

/// Tencent Batch `JobState` → engine verdict. One table for the executor's
/// poller, the standalone `cluster status` reader, and their fixtures.
fn tencent_job_status(state: &str) -> BackendJobStatus {
    match state {
        "SUCCEED" => BackendJobStatus::Completed,
        "FAILED" | "FAILED_INTERRUPTED" => BackendJobStatus::Failed,
        "RUNNING" | "STARTING" => BackendJobStatus::Running,
        "SUBMITTED" | "PENDING" | "RUNNABLE" => BackendJobStatus::Pending,
        _ => BackendJobStatus::Unknown,
    }
}

/// GCP Batch `JobStatus.State` → engine verdict. One table for the
/// executor's poller and the shared `cluster status` line parser — the two
/// used to be hand-copied and had already drifted (`SCHEDULED` and
/// `CANCELLATION_IN_PROGRESS` read Unknown in `cluster status`).
fn gcp_job_status(state: &str) -> BackendJobStatus {
    match state.trim().to_uppercase().as_str() {
        "QUEUED" | "SCHEDULED" => BackendJobStatus::Pending,
        // CANCELLATION_IN_PROGRESS keeps polling; CANCELLED below is the
        // terminal verdict.
        "RUNNING" | "CANCELLATION_IN_PROGRESS" => BackendJobStatus::Running,
        "SUCCEEDED" => BackendJobStatus::Completed,
        "FAILED" | "DELETION_IN_PROGRESS" => BackendJobStatus::Failed,
        "CANCELLED" => BackendJobStatus::Cancelled,
        _ => BackendJobStatus::Unknown,
    }
}

/// Parse a `tccli batch DescribeJobs --output json` reply (body or
/// `Response`-wrapped) into `job id -> state`. Malformed output yields an
/// empty map — missing status data is never a verdict.
fn parse_tencent_job_states(stdout: &str) -> HashMap<String, BackendJobStatus> {
    let mut states = HashMap::new();
    let Ok(doc) = serde_json::from_str::<serde_json::Value>(stdout) else {
        return states;
    };
    let body = tccli_body(&doc);
    for job in body["JobSet"].as_array().unwrap_or(&Vec::new()) {
        let Some(id) = job["JobId"].as_str() else {
            continue;
        };
        states.insert(
            id.to_string(),
            tencent_job_status(job["JobState"].as_str().unwrap_or_default()),
        );
    }
    states
}

/// SGE state word → backend status. One table for all three read paths
/// (live-queue table rows, `qstat -j` positional pairing, the driver poll) —
/// the hand-copied versions had already drifted apart (`dr` was Completed in
/// the table but Unknown in `cluster status`; `Eqw` Failed in two of three).
///
/// Deletion states (`d`/`dr`/`dt`/`dR`) are deliberately `Unknown`: the job
/// left the queue while being torn down, which is not a verdict — the poller
/// falls through to the accounting store (`qacct`) and the driver reconciles
/// a polled completion against it (issue #1786).
fn sge_state(state: &str) -> BackendJobStatus {
    match state {
        "r" | "t" => BackendJobStatus::Running,
        "qw" | "hqw" | "h" | "Rq" | "P" => BackendJobStatus::Pending,
        "d" | "dr" | "dt" | "dR" => BackendJobStatus::Unknown,
        "Eqw" | "E" => BackendJobStatus::Failed,
        _ => BackendJobStatus::Unknown,
    }
}

/// Parse one scheduler status line into `(job id, status)`; `None` for
/// unrecognised shapes. SLURM lines use the driver's `%i|%T` format (array
/// elements like `12345_7` are preserved verbatim); PBS/LSF lines are the
/// default `qstat`/`bjobs` table rows.
pub fn parse_status_line(
    backend: &ClusterBackend,
    line: &str,
) -> Option<(String, BackendJobStatus)> {
    match backend {
        ClusterBackend::Slurm => {
            let (id, state) = line.split_once('|')?;
            let status = match state {
                // Long forms (`%T` — what the engine's squeue calls emit)…
                "PENDING" | "CONFIGURING" => BackendJobStatus::Pending,
                "RUNNING" | "COMPLETING" => BackendJobStatus::Running,
                "COMPLETED" => BackendJobStatus::Completed,
                "FAILED" | "TIMEOUT" | "OUT_OF_MEMORY" | "NODE_FAIL" | "BOOT_FAIL" => {
                    BackendJobStatus::Failed
                }
                "CANCELLED" | "PREEMPTED" => BackendJobStatus::Cancelled,
                // …and compact forms (`%t`): `squeue -o %t` prints `R`,
                // `PD`, `CG`, … Without these every live job parses as
                // `Unknown` (seen live: RUNNING jobs reported as
                // "finished, or an unknown id" by `cluster status`).
                "PD" => BackendJobStatus::Pending,
                "R" | "CG" => BackendJobStatus::Running,
                "CD" => BackendJobStatus::Completed,
                "F" | "NF" | "TO" | "OOM" | "BF" => BackendJobStatus::Failed,
                "CA" | "PR" => BackendJobStatus::Cancelled,
                _ => BackendJobStatus::Unknown,
            };
            Some((id.to_string(), status))
        }
        ClusterBackend::Pbs => {
            // "Job id  Name  User  Time Use  S  Queue"
            let fields: Vec<&str> = line.split_whitespace().collect();
            let id = (*fields.first()?).to_string();
            let status = match *fields.get(4)? {
                "Q" | "H" | "W" => BackendJobStatus::Pending,
                // "B" is a live array container (elements staged/running).
                "R" | "B" => BackendJobStatus::Running,
                "C" => BackendJobStatus::Completed,
                // F (finished) says nothing about the exit code at table
                // level — leave Unknown so the accounting probe settles it
                // with the real exit code.
                "F" => BackendJobStatus::Unknown,
                _ => BackendJobStatus::Unknown,
            };
            Some((id, status))
        }
        ClusterBackend::Lsf => {
            // "JOBID  USER  STAT  QUEUE  ..." — STAT follows IBM's bjobs
            // states. Suspend states split by WHEN the job was held:
            // USUSP held it while still pending (never started), while
            // PSUSP/SSUSP held a started job; LSF 10.x merged all three
            // into SUSP, which in practice means "started, then held".
            let fields: Vec<&str> = line.split_whitespace().collect();
            let id = (*fields.first()?).to_string();
            let status = match *fields.get(2)? {
                "PEND" | "USUSP" => BackendJobStatus::Pending,
                "RUN" | "PSUSP" | "SSUSP" | "SUSP" => BackendJobStatus::Running,
                "DONE" => BackendJobStatus::Completed,
                "EXIT" | "ZOMBI" => BackendJobStatus::Failed,
                _ => BackendJobStatus::Unknown,
            };
            Some((id, status))
        }
        ClusterBackend::Sge => {
            // The bare `qstat` table has whitespace columns with the state in
            // field 4 ("job-ID prior qname ... state"), matching the shape
            // PBS/LSF rows take above.
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() > 4 && fields[0].chars().all(|c| c.is_ascii_digit()) {
                return Some((fields[0].to_string(), sge_state(fields[4])));
            }
            // qstat -j output pairs "job_number: N" with "state: r"; the
            // executor collects both lines — here we extract the number only.
            Some((
                line.strip_prefix("job_number:")?.trim().to_string(),
                BackendJobStatus::Unknown,
            ))
        }
        ClusterBackend::TencentBatch
        | ClusterBackend::Kubernetes
        | ClusterBackend::AwsBatch
        | ClusterBackend::GcpBatch => {
            // Two real shapes: pipe rows from the jsonpath/query formats
            // this module asks for, and tab rows from gcloud's
            // `--format=value(name,state)`. `split_once` handles the pipe;
            // whitespace rows read id-first (gcloud prints name then
            // state).
            let (id, state) = match line.split_once('|') {
                Some(pair) => pair,
                None => {
                    let mut fields = line.split_whitespace();
                    let id = fields.next()?;
                    (id, fields.next()?)
                }
            };
            let state = state.trim();
            let status = if matches!(backend, ClusterBackend::GcpBatch) {
                // GCP has its own first-class state enum (SCHEDULED,
                // CANCELLATION_IN_PROGRESS, CANCELLED) — read it through the
                // poller's table so `cluster status` and settlement cannot
                // disagree.
                gcp_job_status(state)
            } else {
                match state.to_uppercase().as_str() {
                    "PENDING" | "SUBMITTED" | "RUNNABLE" | "QUEUED" => BackendJobStatus::Pending,
                    "RUNNING" | "STARTING" => BackendJobStatus::Running,
                    "COMPLETE" | "COMPLETED" | "SUCCEEDED" | "SUCCEED" => {
                        BackendJobStatus::Completed
                    }
                    "FAILED" | "DELETION_IN_PROGRESS" | "FAILED_INTERRUPTED" => {
                        BackendJobStatus::Failed
                    }
                    "CANCELLED" => BackendJobStatus::Cancelled,
                    _ => BackendJobStatus::Unknown,
                }
            };
            let mut id = id.trim();
            // gcloud's --format=value(name,…) prints the FULLY QUALIFIED
            // resource name (projects/p/locations/l/jobs/<id>) on both
            // describe and list — users (and this module's own submit path)
            // always speak the bare id, so slice the last segment or a
            // by-id `cluster status` query never matches.
            if matches!(backend, ClusterBackend::GcpBatch)
                && let Some(pos) = id.rfind("/jobs/")
            {
                id = &id[pos + "/jobs/".len()..];
            }
            Some((id.to_string(), status))
        }
    }
}

/// A parsed Slurm grouped array-job id like `131095_[1-2]` or
/// `131095_[1-2,5]`.
///
/// Slurm's `squeue -o "%i|%T"` prints a PENDING array (or an array whose
/// elements share a state) as one grouped row whose id carries the index
/// spec in brackets — never the bare `{base}_{index}` handles the driver
/// polls. Without matching those rows, they hit no in-flight element, so
/// the elements look absent from the queue and the blind-settlement guard
/// eventually marks still-PENDING jobs FAILED (issue #1595).
///
/// The spec is kept as inclusive `(start, end, step)` ranges and matched
/// against the requested element ids on demand, never expanded into a
/// list: a large `[cluster] max_array_size` (the driver permits more than
/// the 1001 default) stays bounded by the number of requested ids, and a
/// degenerate ranged spec can never allocate an unbounded list.
struct SlurmArraySpec<'a> {
    base: &'a str,
    ranges: Vec<(u32, u32, u32)>,
}

impl<'a> SlurmArraySpec<'a> {
    /// Parse a grouped id, or `None` for plain ids, element ids, or a
    /// malformed spec (empty base/spec, zero step, descending range,
    /// non-numeric parts, missing `]`).
    fn parse(id: &'a str) -> Option<Self> {
        let (base, rest) = id.rsplit_once("_[")?;
        let spec = rest.strip_suffix(']')?;
        if base.is_empty() || spec.is_empty() {
            return None;
        }
        let mut ranges = Vec::new();
        for part in spec.split(',') {
            let (range, step) = match part.split_once(':') {
                Some((range, step)) => {
                    let step: u32 = step.parse().ok()?;
                    if step == 0 {
                        return None;
                    }
                    (range, step)
                }
                None => (part, 1),
            };
            let (start, end) = match range.split_once('-') {
                Some((start, end)) => {
                    let start: u32 = start.parse().ok()?;
                    let end: u32 = end.parse().ok()?;
                    if end < start {
                        return None;
                    }
                    (start, end)
                }
                None => {
                    let index: u32 = range.parse().ok()?;
                    (index, index)
                }
            };
            ranges.push((start, end, step));
        }
        Some(Self { base, ranges })
    }

    /// Whether `element` is one of the per-element ids this grouped row
    /// covers (`{base}_{index}` within any spec range, respecting steps).
    fn matches(&self, element: &str) -> bool {
        let Some(index) = element
            .strip_prefix(self.base)
            .and_then(|rest| rest.strip_prefix('_'))
        else {
            return false;
        };
        if index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        let Ok(index) = index.parse::<u32>() else {
            return false;
        };
        self.ranges.iter().any(|&(start, end, step)| {
            index >= start && index <= end && (index - start) % step == 0
        })
    }
}

/// Split a Kubernetes array-element handle (`{jobName}_{ordinal}`) into the
/// base Job name and the ZERO-based completion index it names.
///
/// The base is what the driver submitted (`array_element_id` composes the
/// ordinal, 1-based, onto the base), and Kubernetes Job names are sanitized
/// to lowercase alphanumerics and dashes — so the last underscore is
/// unambiguous. `None` means the id is a plain Job name.
fn k8s_element_index(element_id: &str) -> Option<(&str, u32)> {
    let (base, ordinal) = element_id.rsplit_once('_')?;
    if base.is_empty() || ordinal.is_empty() || !ordinal.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let ordinal: u32 = ordinal.parse().ok()?;
    Some((base, ordinal.checked_sub(1)?))
}

/// Split a GCP Batch array-element handle (`{job}:{taskIndex}`) into the
/// base job id and the ZERO-based task index. `None` means the id is a
/// plain job id.
fn gcp_element_index(element_id: &str) -> Option<(&str, u32)> {
    let (base, index) = element_id.rsplit_once(':')?;
    if base.is_empty() || index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((base, index.parse().ok()?))
}

/// The vendor job id behind an engine-owned array-element handle.
///
/// GCP Batch and Tencent Batch element handles are `{base}:{index}` — the
/// vendor APIs address the base job (per-task/per-instance views are
/// separate calls this module does not make for cancel/logs). AWS Batch
/// child ids are REAL job ids (`{parent}:{arrayIndex}`) and must stay
/// verbatim.
fn vendor_job_id<'a>(backend: &ClusterBackend, id: &'a str) -> &'a str {
    match backend {
        ClusterBackend::GcpBatch | ClusterBackend::TencentBatch => {
            id.rsplit_once(':').map(|(base, _)| base).unwrap_or(id)
        }
        _ => id,
    }
}

/// [`vendor_job_id`] over a request list, deduplicated in request order —
/// cancelling `{job}:0` and `{job}:1` is one vendor call for `{job}`.
fn vendor_job_targets<'a>(backend: &ClusterBackend, job_ids: &'a [String]) -> Vec<&'a str> {
    let mut targets: Vec<&str> = Vec::new();
    for id in job_ids {
        let target = vendor_job_id(backend, id);
        if !targets.contains(&target) {
            targets.push(target);
        }
    }
    targets
}

/// AWS Batch `DescribeJobs` accepts at most 100 job ids per call — a longer
/// `--jobs` list is rejected outright as a validation error, not answered
/// partially. The driver can legitimately exceed that cap: `max_submitted`
/// has no 100 ceiling and every array element carries its own child id, so
/// a poll of 101+ in-flight elements must split the list and merge the
/// per-call answers (review of #1222, ledger RB-06).
pub const AWS_DESCRIBE_JOBS_MAX_IDS: usize = 100;

/// Non-terminal AWS Batch job statuses. `list-jobs` without `--job-status`
/// returns ONLY RUNNING jobs, so the raw live-queue view asks once per live
/// state (ListJobs has no "all statuses" selector).
const AWS_LIVE_JOB_STATUSES: [&str; 5] =
    ["SUBMITTED", "PENDING", "RUNNABLE", "STARTING", "RUNNING"];

/// JMESPath rendering one `jobId|STATE` row per job for the shared line
/// parser. The separator is a single-quoted raw string: a bare `|` is
/// JMESPath's pipe operator, so `join(|,…)` is rejected as a syntax error
/// before any API call.
const AWS_DESCRIBE_JOBS_QUERY: &str = "jobs[].join('|',[jobId,status])";

/// The same `id|STATE` row shape over `list-jobs`' `jobSummaryList`.
const AWS_LIST_JOBS_QUERY: &str = "jobSummaryList[].join('|',[jobId,status])";

/// Tencent `DescribeJobs` accepts at most 100 ids per call (`Limit` max is
/// 100); longer lists are split the same way AWS's are.
pub const TENCENT_DESCRIBE_JOBS_MAX_IDS: usize = 100;

/// The scheduler invocations that report `job_ids`, in the form each
/// scheduler actually accepts: `(program, arguments)`, one entry per call.
///
/// SLURM's `-j` takes ONE comma-separated list — ids as separate arguments
/// answer "Invalid job id specified" on a real cluster (the driver's own
/// poller always joined them; the standalone `cluster status` command did
/// not). PBS and LSF take ids positionally, SGE wants one `-j` per job.
/// SLURM is asked for the same `%i|%T` shape the poller reads, so both
/// paths share one parser.
///
/// The single by-id listing invocation for the two row-oriented schedulers
/// the driver poller handles in one call: PBS (`qstat -x`) and LSF
/// (`bjobs -a`).
///
/// One table feeds both the driver poller (`poll_pbs_lsf`) and
/// `cluster status` (`status_invocations`) so the two cannot drift again
/// (issue #1788): the poller used to send bare `qstat <ids>` / `bjobs <ids>`,
/// and the bare forms make a finished element fail the whole invocation
/// (OpenPBS exits 35 with "use -x or -H"; plain `bjobs` hides DONE rows).
/// `None` for backends that do not use this shape.
pub fn poll_invocation(
    backend: &ClusterBackend,
    job_ids: &[String],
) -> Option<(&'static str, Vec<String>)> {
    match backend {
        // `-x` includes finished (history) jobs: an OpenPBS by-id listing
        // without it refuses finished array elements outright (exit 35),
        // which would read as "left the queue" mid-flight.
        ClusterBackend::Pbs => {
            let mut args = vec!["-x".to_string()];
            args.extend(job_ids.iter().cloned());
            Some(("qstat", args))
        }
        ClusterBackend::Lsf => {
            // `-a`: plain bjobs lists only PEND/RUN, so a job that finished
            // between polls would vanish and settlement would depend on a
            // working `bacct` store. With `-a` the DONE/EXIT rows stay
            // visible directly in the poll answer.
            let mut args = vec!["-a".to_string()];
            args.extend(job_ids.iter().cloned());
            Some(("bjobs", args))
        }
        _ => None,
    }
}

/// `queue` carries the backend's addressing selector where the CLI needs
/// one: the GCP location for `gcloud batch jobs describe` (a bare job id is
/// not resolvable without `--location` unless gcloud defaults carry one) and
/// the Tencent placement zone, whose region scopes the tccli call.
pub fn status_invocations(
    backend: &ClusterBackend,
    job_ids: &[String],
    queue: Option<&str>,
) -> Vec<(&'static str, Vec<String>)> {
    match backend {
        ClusterBackend::Slurm => vec![(
            "squeue",
            vec![
                "-j".to_string(),
                job_ids.join(","),
                "--noheader".to_string(),
                "-o".to_string(),
                "%i|%T".to_string(),
            ],
        )],
        ClusterBackend::Pbs => poll_invocation(backend, job_ids).into_iter().collect(),
        ClusterBackend::Lsf => poll_invocation(backend, job_ids).into_iter().collect(),
        ClusterBackend::Sge => job_ids
            .iter()
            .map(|id| ("qstat", vec!["-j".to_string(), id.clone()]))
            .collect(),
        ClusterBackend::Kubernetes => job_ids
            .iter()
            .map(|id| {
                (
                    "kubectl",
                    vec![
                        "get".to_string(),
                        "job".to_string(),
                        id.clone(),
                        // `name|conditions` rows — the same pipe shape the
                        // shared parser reads. A job with no conditions
                        // yet yields `name|` (Unknown), which `cluster
                        // status` reports verbatim.
                        "-o".to_string(),
                        "jsonpath={.metadata.name}|{.status.conditions[*].type}".to_string(),
                    ],
                )
            })
            .collect(),
        ClusterBackend::AwsBatch => {
            // `--jobs` is a LIST parameter: each id must be its own argv
            // entry (a single space-joined argument becomes one invalid
            // id). Array elements are real child job ids (`{parent}:{n}`),
            // so this path answers per element too — and the 100-id
            // DescribeJobs cap applies per call, so long id lists become
            // one invocation per chunk.
            job_ids
                .chunks(AWS_DESCRIBE_JOBS_MAX_IDS)
                .map(|group| {
                    let mut args = vec![
                        "batch".to_string(),
                        "describe-jobs".to_string(),
                        "--jobs".to_string(),
                    ];
                    args.extend(group.iter().cloned());
                    // The driver poller reads the same `id|STATE` rows —
                    // one query shape, one parser. `|` must be a JMESPath
                    // raw string (single-quoted): a bare `|` is the pipe
                    // operator, and `join(|,…)` is rejected as a syntax
                    // error before any API call.
                    args.extend([
                        "--query".to_string(),
                        AWS_DESCRIBE_JOBS_QUERY.to_string(),
                        "--output".to_string(),
                        "text".to_string(),
                    ]);
                    ("aws", args)
                })
                .collect()
        }
        ClusterBackend::GcpBatch => job_ids
            .iter()
            // Array element handles (`{job}:{taskIndex}`) are engine-owned
            // bookkeeping, not job resource names — describing one makes
            // gcloud fail. The driver settles tasks through
            // `gcloud batch tasks list`; this per-id CLI view cannot, so an
            // element request stays unanswered (Unknown) instead of sending
            // an invalid id.
            .filter(|id| gcp_element_index(id).is_none())
            .map(|id| {
                let mut args = vec![
                    "batch".to_string(),
                    "jobs".to_string(),
                    "describe".to_string(),
                    id.clone(),
                ];
                if let Some(location) = queue {
                    args.push(format!("--location={location}"));
                }
                // `name<TAB>state` — the tab shape the shared
                // parser reads alongside the pipe form.
                args.push("--format=value(name,status.state)".to_string());
                ("gcloud", args)
            })
            .collect(),
        ClusterBackend::TencentBatch => {
            // The API takes real job ids; a `{job}:{instance}` element handle
            // would be rejected for the whole call. Query each base once and
            // let `status_report` apply the base verdict to its elements
            // (the same aggregate provenance the driver records).
            let targets = vendor_job_targets(backend, job_ids);
            targets
                .chunks(TENCENT_DESCRIBE_JOBS_MAX_IDS)
                .map(|group| {
                    // `--JobIds` is a standard JSON list argument; tccli
                    // prints the unwrapped response body as JSON (see
                    // `tccli_body`).
                    let mut args = vec![
                        "batch".to_string(),
                        "DescribeJobs".to_string(),
                        "--JobIds".to_string(),
                        serde_json::to_string(group).expect("job id list serializes"),
                        "--Limit".to_string(),
                        TENCENT_DESCRIBE_JOBS_MAX_IDS.to_string(),
                        "--output".to_string(),
                        "json".to_string(),
                    ];
                    if let Some(zone) = queue {
                        args.push("--region".to_string());
                        args.push(super::tencent_batch::region_from_zone(zone).to_string());
                    }
                    ("tccli", args)
                })
                .collect()
        }
    }
}

/// The invocations that list the CURRENT USER's jobs — the no-arguments
/// `cluster status` view. `std::process::Command` performs no shell
/// expansion, so the conventional `-u $USER` is resolved from the
/// environment here; SGE and LSF scope a bare call to the invoking user on
/// their own.
pub fn my_jobs_invocations(
    backend: &ClusterBackend,
    queue: Option<&str>,
) -> Vec<(&'static str, Vec<String>)> {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_default();
    match backend {
        ClusterBackend::Slurm => vec![(
            "squeue",
            vec![
                "-u".to_string(),
                user,
                "--noheader".to_string(),
                "-o".to_string(),
                "%i|%T".to_string(),
            ],
        )],
        ClusterBackend::Pbs => vec![("qstat", vec!["-u".to_string(), user])],
        ClusterBackend::Sge => vec![("qstat", Vec::new())],
        ClusterBackend::Lsf => vec![("bjobs", Vec::new())],
        ClusterBackend::Kubernetes => vec![(
            "kubectl",
            vec![
                "get".to_string(),
                "jobs".to_string(),
                "-o".to_string(),
                "jsonpath={range .items[*]}{.metadata.name}|{.status.conditions[*].type}{\"\n\"}{end}"
                    .to_string(),
            ],
        )],
        ClusterBackend::AwsBatch => {
            // list-jobs requires EXACTLY one of --job-queue,
            // --array-job-id, or --multi-node-job-id (client-side
            // validation — a bare call errors out). The queue is the same
            // `queue` profile key submit uses; when it is unset the submit
            // payload falls back to the engine's default queue name, so the
            // listing queries that same queue rather than fabricating an
            // empty table for jobs it would have submitted.
            //
            // Without `--job-status` the API returns ONLY RUNNING jobs, so
            // the live-queue view asks once per non-terminal status and the
            // caller merges the answers. (ListJobs has no per-user filter;
            // this is the queue's view, not strictly this account's.)
            let queue = queue.unwrap_or(super::aws_batch::AWS_DEFAULT_JOB_QUEUE);
            AWS_LIVE_JOB_STATUSES
                .iter()
                .map(|status| {
                    (
                        "aws",
                        vec![
                            "batch".to_string(),
                            "list-jobs".to_string(),
                            "--job-queue".to_string(),
                            queue.to_string(),
                            "--job-status".to_string(),
                            (*status).to_string(),
                            "--query".to_string(),
                            // Quoted separator: a bare `|` is JMESPath's
                            // pipe operator, not a string.
                            AWS_LIST_JOBS_QUERY.to_string(),
                            "--output".to_string(),
                            "text".to_string(),
                        ],
                    )
                })
                .collect()
        }
        ClusterBackend::GcpBatch => {
            let mut args = vec![
                "batch".to_string(),
                "jobs".to_string(),
                "list".to_string(),
            ];
            // `jobs list` needs a location (or a fully qualified parent)
            // unless the site's gcloud defaults carry one.
            if let Some(location) = queue {
                args.push(format!("--location={location}"));
            }
            args.push("--format=value(name,status.state)".to_string());
            vec![("gcloud", args)]
        }
        // tccli's DescribeJobs has no per-user or per-queue scope (only job
        // ids or attribute filters), so a "what of MINE is in the queue"
        // listing cannot be answered faithfully — `supports_my_jobs_listing`
        // tells the CLI to say so instead of printing an empty table.
        ClusterBackend::TencentBatch => vec![],
    }
}

/// Whether [`my_jobs_invocations`] can answer the no-argument
/// `cluster status` view for `backend`. Tencent Batch has no listing scoped
/// to the invoking identity or a queue; an empty invocation list there means
/// "unsupported", not "no jobs".
pub fn supports_my_jobs_listing(backend: &ClusterBackend) -> bool {
    !matches!(backend, ClusterBackend::TencentBatch)
}

/// Parse listing output — the scheduler's per-user table — into one
/// `(job id, status)` per LIVE row.
///
/// Unlike [`status_report`] this answers per parsed row: the question here
/// is "what is in my queue right now", so header lines are skipped (a PBS
/// header's first field is the literal `Job id`, not a numeric id) and there
/// is no requested-id list to anchor unknowns against.
pub fn parse_job_listing(
    backend: &ClusterBackend,
    stdout: &str,
) -> Vec<(String, BackendJobStatus)> {
    let is_hpc = !matches!(
        backend,
        ClusterBackend::Kubernetes | ClusterBackend::AwsBatch | ClusterBackend::GcpBatch
    );
    stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|line| parse_status_line(backend, line))
        // The numeric-first guard drops HPC table headers ("Job id  Name
        // ..."). Cloud rows come from jsonpath/query formats with no
        // headers, and their ids are alphanumeric — the guard filtered out
        // every cloud listing, so it only applies to HPC backends.
        .filter(|(id, _)| !is_hpc || id.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .collect()
}

/// One or more complete cancel invocations for `job_ids` on `backend`.
///
/// The standalone `cluster cancel` command and the executor's `cancel`
/// implementation share this mapping so the two can never drift (issue #1158 live campaign:
/// the CLI used to pass the bare job id, which `kubectl` rejected as an
/// unknown command). Scheduler-array-style backends cancel every id in one
/// call; per-job APIs (AWS Batch, GCP Batch, Tencent Batch) get one
/// invocation each. `queue` carries the addressing selector where the CLI
/// requires one: the GCP location (`gcloud batch jobs cancel` cannot resolve
/// a bare id without it) and the Tencent placement zone (whose region scopes
/// the tccli call).
pub fn cancel_invocations(
    backend: &ClusterBackend,
    job_ids: &[String],
    queue: Option<&str>,
) -> Vec<(String, Vec<String>)> {
    match backend {
        ClusterBackend::Slurm => vec![("scancel".to_string(), job_ids.to_vec())],
        ClusterBackend::Pbs | ClusterBackend::Sge => {
            vec![("qdel".to_string(), job_ids.to_vec())]
        }
        ClusterBackend::Lsf => vec![("bkill".to_string(), job_ids.to_vec())],
        ClusterBackend::Kubernetes => {
            let mut args = vec!["delete".to_string(), "job".to_string()];
            args.extend(job_ids.iter().cloned());
            vec![("kubectl".to_string(), args)]
        }
        ClusterBackend::AwsBatch => job_ids
            .iter()
            .map(|id| {
                (
                    "aws".to_string(),
                    vec![
                        "batch".to_string(),
                        // terminate-job, not cancel-job: cancel only
                        // accepts SUBMITTED/PENDING/RUNNABLE — on a
                        // RUNNING job it returns success without doing
                        // anything, silently abandoning the cancel.
                        "terminate-job".to_string(),
                        "--job-id".to_string(),
                        id.clone(),
                        "--reason".to_string(),
                        "cancelled".to_string(),
                    ],
                )
            })
            .collect(),
        ClusterBackend::GcpBatch => vendor_job_targets(backend, job_ids)
            .into_iter()
            .map(|id| {
                // CancelJob, not DeleteJob: delete removes the job record,
                // after which every describe answers NotFound and the
                // driver can only blind-settle the element as FAILED.
                // Cancel preserves the job, records CANCELLED, and stops
                // its running tasks.
                let mut args = vec![
                    "batch".to_string(),
                    "jobs".to_string(),
                    "cancel".to_string(),
                    id.to_string(),
                ];
                if let Some(location) = queue {
                    args.push(format!("--location={location}"));
                }
                args.push("--quiet".to_string());
                ("gcloud".to_string(), args)
            })
            .collect(),
        ClusterBackend::TencentBatch => vendor_job_targets(backend, job_ids)
            .into_iter()
            .map(|id| {
                let mut args = vec![
                    "batch".to_string(),
                    "TerminateJob".to_string(),
                    "--JobId".to_string(),
                    id.to_string(),
                    "--output".to_string(),
                    "json".to_string(),
                ];
                if let Some(zone) = queue {
                    args.push("--region".to_string());
                    args.push(super::tencent_batch::region_from_zone(zone).to_string());
                }
                ("tccli".to_string(), args)
            })
            .collect(),
    }
}

/// The command that cancels a job, matching [`super::ExecutorBackend::cancel`]
/// so the standalone `cluster cancel` command and the driver agree.
pub fn cancel_command(backend: &ClusterBackend) -> &'static str {
    match backend {
        ClusterBackend::Slurm => "scancel",
        ClusterBackend::Pbs | ClusterBackend::Sge => "qdel",
        ClusterBackend::Lsf => "bkill",
        ClusterBackend::Kubernetes => "kubectl",
        ClusterBackend::AwsBatch => "aws",
        ClusterBackend::GcpBatch => "gcloud",
        ClusterBackend::TencentBatch => "tccli",
    }
}

/// One `(job id, status)` per REQUESTED id, read out of scheduler status
/// output.
///
/// Reporting per request (rather than per parsed row) is what makes the
/// command answerable: a job the scheduler no longer lists — finished and
/// gone from the live queue, or a typo — comes back as
/// [`BackendJobStatus::Unknown`] instead of silently vanishing, and column
/// headers or site wrappers never turn into rows of their own.
pub fn status_report(
    backend: &ClusterBackend,
    job_ids: &[String],
    stdout: &str,
) -> Vec<(String, BackendJobStatus)> {
    // Tencent answers one JSON document (body or `Response`-wrapped), not
    // one row per line — parse it with the poller's reader. An element
    // handle resolves to its base job's verdict: the API has no per-id row
    // for `{job}:{instance}`, and the driver records the same aggregate
    // provenance for Tencent arrays.
    if matches!(backend, ClusterBackend::TencentBatch) {
        let found = parse_tencent_job_states(stdout);
        return job_ids
            .iter()
            .map(|id| {
                let base = vendor_job_id(backend, id);
                (
                    id.clone(),
                    found
                        .get(id)
                        .or_else(|| found.get(base))
                        .copied()
                        .unwrap_or(BackendJobStatus::Unknown),
                )
            })
            .collect();
    }
    let mut found: HashMap<String, BackendJobStatus> = HashMap::new();
    for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some((id, status)) = parse_status_line(backend, line) {
            if matches!(backend, ClusterBackend::Slurm)
                && let Some(spec) = SlurmArraySpec::parse(&id)
            {
                // A grouped pending array row (`131095_[1-2]`) answers for
                // every requested element id it covers (issue #1595).
                for requested in job_ids {
                    if spec.matches(requested) {
                        found.insert(requested.clone(), status);
                    }
                }
            }
            if job_ids.contains(&id) {
                found.insert(id, status);
            }
        }
    }
    // SGE's `qstat -j` splits an answer across two lines — the number and
    // the state pair up positionally, not line-by-line.
    if matches!(backend, ClusterBackend::Sge) {
        let mut current: Option<&str> = None;
        for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if let Some(id) = line.strip_prefix("job_number:") {
                current = Some(id.trim());
                found.insert(id.trim().to_string(), BackendJobStatus::Unknown);
            } else if let (Some(id), Some(state)) =
                (current, line.strip_prefix("state:").map(str::trim))
            {
                found.insert(id.to_string(), sge_state(state));
            }
        }
    }
    job_ids
        .iter()
        .map(|id| {
            (
                id.clone(),
                found.get(id).copied().unwrap_or(BackendJobStatus::Unknown),
            )
        })
        .collect()
}

/// Absolute lexical form of `path`, preserving the authored symlink
/// spelling and dropping `.` segments without collapsing `..` (which must
/// keep the shell's symlink-aware meaning). Used by the plan's folded `cd`
/// guard, the scheduler working-directory directive / log pre-creation, the
/// CLI's cluster run directory/checkpoint record, and every path-consumer
/// mapping (`[cluster.volume]`, Kubernetes hostPath, container bind checks)
/// so a symlinked workdir has one spelling across the guard, directive and
/// authored path consumers (issue #1631 / #1637 re-review).
pub fn lexical_absolute_workdir(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut cleaned = PathBuf::with_capacity(absolute.as_os_str().len());
    for component in absolute.components() {
        if !matches!(component, std::path::Component::CurDir) {
            cleaned.push(component);
        }
    }
    if cleaned.as_os_str().is_empty() {
        absolute
    } else {
        cleaned
    }
}

/// Log paths a rendered script directs its scheduler to open, in directive
/// order: `(output, error)` — either may be absent.
///
/// Parsed from the script TEXT rather than re-derived from the rule: array
/// scripts rewrite the directives to per-element patterns (`%A_%a`, `%I`)
/// and `--extra-arg` lines can add more, so the script itself is the only
/// source of truth for what the scheduler will open.
fn script_log_paths(script: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in script.lines() {
        let line = line.trim_start();
        // The four directive prefixes, with the log path either after '='
        // (SLURM `--output=`) or after a space (PBS/SGE/LSF `-o `/`-e `).
        for (prefix, sep) in [
            ("#SBATCH --output=", '='),
            ("#SBATCH --error=", '='),
            ("#PBS -o ", ' '),
            ("#PBS -e ", ' '),
            ("#$ -o ", ' '),
            ("#$ -e ", ' '),
            ("#BSUB -o ", ' '),
            ("#BSUB -e ", ' '),
        ] {
            if let Some(rest) = line.strip_prefix(prefix) {
                // The path runs to the next separator (or end of line) —
                // LSF appends nothing, but extra args on the same directive
                // line must not become part of the path.
                let raw = match rest.find(sep) {
                    Some(idx) => &rest[..idx],
                    None => rest,
                };
                // LSF's `-o` accepts %J-style patterns; whitespace never
                // belongs in the path itself.
                let raw = raw.split_whitespace().next().unwrap_or(raw);
                if !raw.is_empty() {
                    paths.push(PathBuf::from(raw));
                }
            }
        }
    }
    paths
}

/// The array index range a SLURM script declares, parsed from the script
/// TEXT (same philosophy as [`script_log_paths`]: `--extra-arg` lines can
/// add directives the rule never mentioned, so the rendered script is the
/// only source of truth).
///
/// Accepts only one straight `#SBATCH --array=START-END` directive at
/// column 0, with an optional `%throttle` — a throttle bounds concurrency,
/// not the index set, so it does not affect element-wise pairing. Every
/// other shape (comma lists, steps, repeated directives, the short `-a`
/// spelling, indented lines) returns `None`: an unparsed range must fall
/// back to the ready-batch dependency, never guess.
fn parse_array_range(script: &str) -> Option<(u32, u32)> {
    let mut range: Option<(u32, u32)> = None;
    for line in script.lines() {
        let Some(rest) = line.strip_prefix("#SBATCH --array=") else {
            continue;
        };
        let (start, end) = rest.split_once('-')?;
        // A `%throttle` suffix is allowed; anything else after the end
        // (steps, spaces) is a shape this parser does not understand.
        // Trailing whitespace is tolerated — schedulers accept it.
        let end = end.trim_end().split('%').next()?;
        let (start, end) = (start.parse().ok()?, end.parse().ok()?);
        if start > end {
            return None;
        }
        match range {
            // Two directives: which one the scheduler honours is ambiguous.
            Some(existing) if existing != (start, end) => return None,
            Some(_) => {}
            None => range = Some((start, end)),
        }
    }
    range
}

/// Whether a downstream rule may chain element-wise onto its single
/// upstream dependency with `--dependency=aftercorr:` (issue #371).
///
/// Requires both scripts to declare the same straight array range — SLURM
/// pairs `aftercorr` elements by index, so a mismatched start or end would
/// strand indexes silently. Any other shape keeps the ready-batch
/// `afterok:` dependency, which is correct for every fallback case.
pub fn elementwise_aftercorr(upstream_script: &str, downstream_script: &str) -> bool {
    match (
        parse_array_range(upstream_script),
        parse_array_range(downstream_script),
    ) {
        (Some(up), Some(down)) => up == down,
        _ => false,
    }
}

/// Pre-create the directories a scheduler will open log files in.
///
/// Every backend opens the `--output`/`-o`/`-e` files at job LAUNCH, before
/// the script body runs — the body's `mkdir -p logs` is too late (proven on
/// a live SLURM cluster: a job into a fresh run dir failed instantly with
/// "error: can't open ... logs/align.out"; the same job into a pre-made
/// `logs/` completed). Resolve each directive path relative to the pinned
/// working directory — the same resolution the scheduler does for
/// `--chdir`/`-d`/`-wd`/`-cwd` — and create its parent.
fn ensure_log_dirs(script: &str, workdir: &Path) {
    let base = lexical_absolute_workdir(workdir);
    for path in script_log_paths(script) {
        let full = if path.is_absolute() {
            path
        } else {
            base.join(path)
        };
        if let Some(parent) = full.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            // Never block submission on housekeeping: the scheduler may
            // itself create the directory, and the old behavior was to
            // create nothing at all.
            eprintln!(
                "warning: could not pre-create log dir {}: {e}",
                parent.display()
            );
        }
    }
}

/// Finish a generated scheduler script for submission.
///
/// Two things the directive generator (`crate::cluster`) does not do. It
/// pins the working directory — PBS/Torque starts a job in `$HOME` and SGE
/// in a queue-configured directory unless told otherwise, so a rule's
/// relative output paths (`out/{sample}.txt`) silently landed outside the
/// run directory. And it drops the `set -e` / `mkdir -p logs` lines the
/// array renderer appends after the command on top of the copies the base
/// script already carries before it.
fn finish_script(script: &str, backend: &ClusterBackend, workdir: &Path) -> String {
    // #534: scheduler directive paths must survive spaces (and quotes) —
    // SLURM/SGE/LSB parse the directive value as one token only when
    // quoted; PBS's shell `cd` needs shell quoting.
    // One spelling for the scheduler directive and the folded `cd` guard
    // (issue #1637 re-review): keep the authored lexical path rather than
    // canonicalizing here, or a symlinked workdir runs in the canonical
    // directory while the job body `cd`s to the lexical spelling.
    let dir = crate::environment::escape_for_sh_single_quote(
        &lexical_absolute_workdir(workdir).display().to_string(),
    );
    let directive = match backend {
        ClusterBackend::Slurm => format!("#SBATCH --chdir='{dir}'"),
        // OpenPBS qsub has no working-directory option at all (no `-d` —
        // that is Torque; no `-w` — that is PBS Pro), so for PBS the pin
        // happens in the script body instead of as a scheduler directive.
        ClusterBackend::Pbs => format!("cd '{dir}' || exit 1"),
        ClusterBackend::Sge => format!("#$ -wd '{dir}'"),
        ClusterBackend::Lsf => format!("#BSUB -cwd '{dir}'"),
        ClusterBackend::Kubernetes
        | ClusterBackend::AwsBatch
        | ClusterBackend::GcpBatch
        | ClusterBackend::TencentBatch => {
            return script.to_string();
        }
    };
    let mut lines = script.lines();
    let mut finished = vec![lines.next().unwrap_or_default().to_string()];
    let mut rest: Vec<String> = lines.map(String::from).collect();
    if backend == &ClusterBackend::Pbs {
        // A PBS body `cd` must come AFTER the whole `#PBS` directive block —
        // qsub stops parsing directives at the first non-directive line, so
        // inserting it at line 2 would silently drop every directive after
        // it.
        let insert_at = rest
            .iter()
            .take_while(|line| line.starts_with("#PBS"))
            .count();
        rest.insert(insert_at, directive);
        finished.extend(rest);
    } else {
        finished.push(directive);
        finished.extend(rest);
    }
    let mut deduped: Vec<String> = Vec::with_capacity(finished.len());
    for line in finished {
        let duplicated = (line == "set -e" || line == "mkdir -p logs")
            && deduped.iter().any(|existing| existing.as_str() == line);
        if !duplicated {
            deduped.push(line);
        }
    }
    // Keep whatever trailing newline the generator emitted.
    let tail = if script.ends_with('\n') { "\n" } else { "" };
    format!("{}{tail}", deduped.join("\n"))
}

/// Input for [`ClusterExecutor::resolve_placements`] (dry-run
/// `--resolve-placement`): one planned rule plus the metadata the driver's
/// array grouping uses (template, dependencies, workdir) for the approximate
/// static chunk preview.
#[derive(Debug, Clone)]
pub struct PlacementResolutionInput {
    /// Rule instance name.
    pub name: String,
    /// Expanded rule definition.
    pub rule: crate::rule::Rule,
    /// Template this instance expanded from (array-grouping key).
    pub template: String,
    /// Instance dependencies (array-grouping key).
    pub dependencies: Vec<String>,
    /// Run working directory (array-grouping key).
    pub workdir: PathBuf,
}

/// Cluster executor: renders scripts with the existing directive generator
/// and maps submit/poll/cancel/logs onto each scheduler's CLI.
pub struct ClusterExecutor {
    backend: ClusterBackend,
    cluster: ClusterJobConfig,
    /// Optional directory holding the scheduler binaries (sbatch, squeue,
    /// …) — for nonstandard installations and the mock-scheduler CI harness
    /// (`tests/fixtures/mock-scheduler`).
    bin_dir: Option<PathBuf>,
    /// Extra environment for scheduler commands (e.g. `MOCK_SCHEDULER_DIR`).
    env: Vec<(String, String)>,
    /// Working directory array jobs run in. A per-index command carries its
    /// own `cd` guard, but the scheduler still launches the script somewhere
    /// before reading it — and that somewhere defaults to `$HOME` on PBS.
    workdir: PathBuf,
    /// Operator-supplied secret-reference mapping for cloud bodies
    /// (`OXO_FLOW_SECRET_REFS`, issue #1120 / ledger RB-12): routed
    /// `OXO_FLOW_SENSITIVE_<n>` name → backend-native reference. GCP Batch
    /// projects the used entries into `taskSpec.environment
    /// .secretVariables`; AWS Batch has no submit-time field and ignores it.
    secret_refs: std::collections::BTreeMap<String, String>,
    /// Validated `[cluster.placement]` policy (issue #1663). `None` is the
    /// feature-off state: no probe runs and submit argv is unchanged.
    placement: Option<crate::placement::ValidatedPlacement>,
    /// This run's in-flight placement reservations (per-submission node
    /// capacity accounting).
    placement_state: std::sync::Mutex<crate::placement::PlacementState>,
    /// PBS/OpenPBS vs TORQUE flavor detected from the last successful
    /// `pbsnodes` probe, selecting `-l host=<n>` vs `-l nodes=<n>`.
    pbs_flavor: std::sync::Mutex<Option<crate::placement::PbsFlavor>>,
    /// Bounded backoff cache for a failed probe (issue #1663 review): a wide
    /// ready wave must not repeat the full timeout chain per rule.
    probe_failure_cache:
        std::sync::Mutex<Option<(std::time::Instant, crate::placement::probes::ProbeFailure)>>,
}

impl ClusterExecutor {
    pub fn new(backend: ClusterBackend, cluster: ClusterJobConfig) -> Self {
        Self {
            backend,
            cluster,
            bin_dir: None,
            env: Vec::new(),
            workdir: PathBuf::from("."),
            secret_refs: std::collections::BTreeMap::new(),
            placement: None,
            placement_state: std::sync::Mutex::new(crate::placement::PlacementState::default()),
            pbs_flavor: std::sync::Mutex::new(None),
            probe_failure_cache: std::sync::Mutex::new(None),
        }
    }

    /// Attach the validated `[cluster.placement]` policy (issue #1663).
    /// Validation happens once here so an executor can never run an
    /// unvalidated policy; `None` keeps the feature-off behavior.
    pub fn with_placement(
        mut self,
        placement: Option<crate::config::ClusterPlacement>,
    ) -> Result<Self> {
        self.placement = match placement {
            Some(raw) => Some(
                crate::placement::validate_placement(&raw, self.backend)
                    .map_err(|message| OxoFlowError::Config { message })?,
            ),
            None => None,
        };
        Ok(self)
    }

    /// Validate the configured placement policy (for plan-time gates that
    /// only need validation, not execution).
    pub fn placement_policy(&self) -> Option<&crate::placement::ValidatedPlacement> {
        self.placement.as_ref()
    }

    /// Attach the operator's secret-reference mapping (`OXO_FLOW_SECRET_REFS`,
    /// issue #1120 / ledger RB-12) to the cloud body renderers.
    pub fn with_secret_refs(mut self, refs: std::collections::BTreeMap<String, String>) -> Self {
        self.secret_refs = refs;
        self
    }

    /// Set the directory array jobs run in.
    pub fn with_workdir(mut self, dir: PathBuf) -> Self {
        self.workdir = dir;
        self
    }

    /// Scope Kubernetes Job names to this run/submission (issue #1158):
    /// repeated runs of one workflow must not collide on `AlreadyExists`.
    /// Other backends ignore it.
    pub fn with_name_scope(mut self, scope: impl Into<String>) -> Self {
        self.cluster.name_scope = Some(scope.into());
        self
    }

    /// Resolve scheduler commands from `dir` instead of `PATH`.
    pub fn with_scheduler_dir(mut self, dir: std::path::PathBuf) -> Self {
        self.bin_dir = Some(dir);
        self
    }

    /// Add an environment variable for scheduler commands.
    pub fn with_env(mut self, key: &str, value: &str) -> Self {
        self.env.push((key.to_string(), value.to_string()));
        self
    }

    fn scheduler_program(&self, program: &str) -> PathBuf {
        match &self.bin_dir {
            Some(dir) => dir.join(program),
            None => PathBuf::from(program),
        }
    }

    /// Run one read-only command under a bounded timeout, placing it in its
    /// own process group so a timeout kills the command and every descendant
    /// it spawned (never leaking grandchildren). Output pipes are bounded by
    /// [`PROBE_PIPE_GRACE`], so a descendant that survives in the group and
    /// keeps a pipe open cannot hang the probe.
    async fn run_bounded_command(
        &self,
        program: &str,
        args: &[&str],
        timeout: std::time::Duration,
    ) -> std::result::Result<BoundedCommandOutput, String> {
        let resolved = self.scheduler_program(program);
        let mut cmd = tokio::process::Command::new(&resolved);
        cmd.args(args)
            .envs(self.env.iter().cloned())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to run '{}': {e}", resolved.display()))?;
        let pid = child.id();
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let mut stdout_task = tokio::spawn(read_child_pipe(stdout_pipe));
        let mut stderr_task = tokio::spawn(read_child_pipe(stderr_pipe));
        let deadline = std::time::Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if std::time::Instant::now() >= deadline {
                        Self::kill_probe_process_group(pid, &mut child).await;
                        stdout_task.abort();
                        stderr_task.abort();
                        return Err(format!(
                            "'{program}' timed out after {}",
                            crate::placement::format_duration_label(timeout)
                        ));
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                Err(error) => {
                    Self::kill_probe_process_group(pid, &mut child).await;
                    stdout_task.abort();
                    stderr_task.abort();
                    return Err(format!("failed to wait for '{program}': {error}"));
                }
            }
        };
        let collected = tokio::time::timeout(PROBE_PIPE_GRACE, async {
            let stdout: Vec<u8> = (&mut stdout_task).await.unwrap_or_default();
            let stderr: Vec<u8> = (&mut stderr_task).await.unwrap_or_default();
            (stdout, stderr)
        })
        .await;
        let (stdout, stderr) = match collected {
            Ok(pair) => pair,
            Err(_) => {
                Self::kill_descendant_group(pid);
                stdout_task.abort();
                stderr_task.abort();
                return Err(format!(
                    "'{program}' did not close its output pipes after exiting"
                ));
            }
        };
        Ok(BoundedCommandOutput {
            success: status.success(),
            code: status.code(),
            stdout,
            stderr,
        })
    }

    async fn kill_probe_process_group(pid: Option<u32>, child: &mut tokio::process::Child) {
        Self::kill_descendant_group(pid);
        let _ = child.start_kill();
        let _ = tokio::time::timeout(PROBE_KILL_GRACE, child.wait()).await;
    }

    fn kill_descendant_group(pid: Option<u32>) {
        #[cfg(unix)]
        if let Some(pid) = pid {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid as i32),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
        #[cfg(not(unix))]
        let _ = pid;
    }

    /// Run one read-only probe command with a bounded timeout. Stdout is
    /// returned as text; timeout / spawn failure / non-zero exit are probe
    /// failures (never partial data).
    async fn run_probe_cmd(
        &self,
        program: &str,
        args: &[&str],
        timeout: std::time::Duration,
    ) -> std::result::Result<String, String> {
        let output = self.run_bounded_command(program, args, timeout).await?;
        if !output.success {
            return Err(format!(
                "'{program}' exited {}: {}",
                output.code.unwrap_or(-1),
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// One probe attempt for the policy's native scheduler adapter.
    async fn probe_inventory_once(
        &self,
        policy: &crate::placement::ValidatedPlacement,
    ) -> std::result::Result<BTreeMap<String, crate::placement::NodeInfo>, String> {
        use crate::placement::ProbeKind;
        use crate::placement::probes;
        let timeout = policy.probe_timeout;
        match policy.probe {
            ProbeKind::Scontrol => {
                let text = self
                    .run_probe_cmd("scontrol", &["show", "node", "-o"], timeout)
                    .await?;
                probes::parse_slurm_nodes(&text)
            }
            ProbeKind::Pbsnodes => {
                let text = self.run_probe_cmd("pbsnodes", &["-a"], timeout).await?;
                let nodes = probes::parse_pbsnodes_nodes(&text, &policy.partitions)?;
                let flavor = probes::detect_pbsnodes_flavor(&text);
                let mut guard = self
                    .pbs_flavor
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                *guard = Some(flavor);
                Ok(nodes)
            }
            ProbeKind::Qhost => {
                // Prefer `-st` (Altair/Univa Grid Engine) so `-F` reports
                // `available/total`; older SGE releases reject `-st`, in
                // which case fall back to plain `-q -F` and model the
                // reported availability honestly (no fabricated allocation).
                let text = match self
                    .run_probe_cmd("qhost", &["-q", "-F", "-st"], timeout)
                    .await
                {
                    Ok(text) => text,
                    Err(error) if Self::unsupported_qhost_st(&error) => {
                        self.run_probe_cmd("qhost", &["-q", "-F"], timeout).await?
                    }
                    Err(error) => return Err(error),
                };
                probes::parse_qhost_nodes(&text)
            }
            ProbeKind::Bhosts => {
                let bhosts = self.run_probe_cmd("bhosts", &["-X"], timeout).await?;
                let lshosts = self.run_probe_cmd("lshosts", &[], timeout).await?;
                let lsload = self.run_probe_cmd("lsload", &[], timeout).await?;
                // GPU support is best-effort (LSF < 10.1 has no `-gpu`);
                // a failed/unsupported invocation leaves GPU capacity
                // unknown, so GPU requests fail closed at match time.
                let gpu = self.run_probe_cmd("bhosts", &["-gpu"], timeout).await.ok();
                let mut queues = BTreeMap::new();
                for partition in &policy.partitions {
                    let out = self
                        .run_probe_cmd("bqueues", &["-l", partition], timeout)
                        .await?;
                    queues.insert(partition.clone(), out);
                }
                probes::parse_lsf_nodes(&probes::LsfProbeInput {
                    bhosts: &bhosts,
                    lshosts: &lshosts,
                    lsload: &lsload,
                    gpu: gpu.as_deref(),
                    queues: &queues,
                })
            }
        }
    }

    /// True when a failed `qhost -q -F -st` invocation looks like an older
    /// SGE binary that does not recognize `-st` (as opposed to a transient
    /// scheduler failure, which must not trigger a second call).
    fn unsupported_qhost_st(error: &str) -> bool {
        let lower = error.to_ascii_lowercase();
        [
            "illegal option",
            "invalid option",
            "unknown option",
            "unrecognized option",
            "unsupported option",
            "bad option",
            "unknown argument",
            "not supported",
            "usage:",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
    }

    /// Probe with bounded retries ([`crate::placement::PROBE_ATTEMPTS`]).
    /// A terminal failure is cached for
    /// [`crate::placement::PROBE_FAILURE_BACKOFF_SECS`] seconds so a wave of
    /// ready rules does not replay the full timeout chain per submission.
    /// Successful probes are never cached; feature-off never reaches here.
    async fn probe_inventory(
        &self,
        policy: &crate::placement::ValidatedPlacement,
    ) -> std::result::Result<
        BTreeMap<String, crate::placement::NodeInfo>,
        crate::placement::probes::ProbeFailure,
    > {
        let backoff = std::time::Duration::from_secs(crate::placement::PROBE_FAILURE_BACKOFF_SECS);
        {
            let guard = self
                .probe_failure_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((failed_at, failure)) = guard.as_ref()
                && failed_at.elapsed() < backoff
            {
                return Err(failure.clone());
            }
        }
        let mut last = String::new();
        for _attempt in 1..=crate::placement::PROBE_ATTEMPTS {
            match self.probe_inventory_once(policy).await {
                Ok(nodes) => {
                    match crate::placement::validate_snapshot_coverage(&nodes, &policy.partitions) {
                        Ok(()) => {
                            let mut guard = self
                                .probe_failure_cache
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            *guard = None;
                            return Ok(nodes);
                        }
                        // A configured pool partition with no reported nodes
                        // is a transient partial snapshot until proven
                        // otherwise: retry, then fall back — never select
                        // from a truncated view.
                        Err(message) => last = message,
                    }
                }
                Err(message) => last = message,
            }
        }
        let failure = crate::placement::probes::ProbeFailure {
            attempts: crate::placement::PROBE_ATTEMPTS,
            message: last,
        };
        {
            let mut guard = self
                .probe_failure_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard = Some((std::time::Instant::now(), failure.clone()));
        }
        Err(failure)
    }

    /// Decide placement from a probe result using shared `state`.
    #[allow(clippy::too_many_arguments)]
    fn decide_with_snapshot(
        &self,
        policy: &crate::placement::ValidatedPlacement,
        rule_name: &str,
        rule: &crate::rule::Rule,
        elements: usize,
        snapshot: &std::result::Result<
            BTreeMap<String, crate::placement::NodeInfo>,
            crate::placement::probes::ProbeFailure,
        >,
        state: &mut crate::placement::PlacementState,
    ) -> std::result::Result<crate::placement::PlacementDecision, String> {
        let snapshot_result: std::result::Result<
            &BTreeMap<String, crate::placement::NodeInfo>,
            String,
        > = match snapshot {
            Ok(nodes) => Ok(nodes),
            Err(failure) => Err(failure.to_string()),
        };
        crate::placement::decide_placement(
            policy,
            rule_name,
            rule,
            rule.resources.partition.as_deref(),
            self.cluster.queue.as_deref(),
            elements,
            snapshot_result,
            state,
        )
    }

    /// Probe the scheduler once and produce an APPROXIMATE placement preview
    /// for `rules` without submitting or mutating scheduler state (dry-run
    /// `--resolve-placement`, issue #1663). Rules with the same template,
    /// array-grouping signature, and dependency set are statically batched
    /// and chunked by `min(max_array_size, max_submitted)`, each chunk
    /// reserving `chunk.len()` elements in throwaway state. This does NOT
    /// simulate the driver's per-round quota, runtime `when` gates, settle
    /// timing, or cross-rule in-flight competition, so an actual run may
    /// split chunks differently or place later rules on different nodes.
    pub async fn resolve_placements(
        &self,
        rules: &[PlacementResolutionInput],
        max_array_size: usize,
        max_submitted: usize,
    ) -> Result<Vec<(String, crate::placement::PlacementDecision)>> {
        let policy = self
            .placement
            .as_ref()
            .ok_or_else(|| OxoFlowError::Config {
                message: "[cluster.placement] is not configured for this backend — nothing to \
                      resolve"
                    .to_string(),
            })?;
        let snapshot = self.probe_inventory(policy).await;
        let mut state = crate::placement::PlacementState::default();
        let chunk_limit = max_array_size.max(1).min(max_submitted.max(1));
        let mut used = vec![false; rules.len()];
        let mut decisions: BTreeMap<String, crate::placement::PlacementDecision> = BTreeMap::new();
        for start in 0..rules.len() {
            if used[start] {
                continue;
            }
            used[start] = true;
            let signature = crate::backend::driver::array_group_signature(
                &rules[start].rule,
                &rules[start].template,
                &rules[start].dependencies,
                &rules[start].workdir,
            );
            let mut batch = vec![start];
            for idx in start + 1..rules.len() {
                if used[idx] {
                    continue;
                }
                let other = crate::backend::driver::array_group_signature(
                    &rules[idx].rule,
                    &rules[idx].template,
                    &rules[idx].dependencies,
                    &rules[idx].workdir,
                );
                if other == signature {
                    used[idx] = true;
                    batch.push(idx);
                }
            }
            for chunk in batch.chunks(chunk_limit) {
                let first = &rules[chunk[0]];
                let decision = self
                    .decide_with_snapshot(
                        policy,
                        &first.name,
                        &first.rule,
                        chunk.len(),
                        &snapshot,
                        &mut state,
                    )
                    .map_err(|message| OxoFlowError::Config { message })?;
                for idx in chunk {
                    decisions.insert(rules[*idx].name.clone(), decision.clone());
                }
            }
        }
        let mut out = Vec::with_capacity(rules.len());
        for input in rules {
            if let Some(decision) = decisions.remove(&input.name) {
                out.push((input.name.clone(), decision));
            }
        }
        Ok(out)
    }

    async fn run_cmd(&self, program: &str, args: &[&str]) -> Result<std::process::Output> {
        let out = self.run_cmd_allow_failure(program, args).await?;
        if !out.status.success() {
            return Err(OxoFlowError::Config {
                message: format!(
                    "'{program}' exited {}: {}",
                    out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&out.stderr).trim()
                ),
            });
        }
        Ok(out)
    }

    /// Spawn `program` and return its [`std::process::Output`] even when the
    /// exit status is non-zero; only a spawn I/O error is `Err`.
    ///
    /// Scheduler listing commands have documented non-zero exits that still
    /// print usable rows on stdout (OpenPBS `qstat` exits 35 for a mixed
    /// live/finished id list, `bjobs` exits 1 when one id is unknown). The
    /// poller must read those rows instead of discarding stdout as `run_cmd`
    /// does (issue #1788).
    async fn run_cmd_allow_failure(
        &self,
        program: &str,
        args: &[&str],
    ) -> Result<std::process::Output> {
        let resolved = self.scheduler_program(program);
        tokio::process::Command::new(&resolved)
            .args(args)
            .envs(self.env.iter().cloned())
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| OxoFlowError::Config {
                message: format!("failed to run '{}': {e}", resolved.display()),
            })
    }

    /// `--location=…` for gcloud batch invocations (submit/describe/cancel
    /// and tasks list all require it unless the site's gcloud defaults
    /// carry one). The `--queue` cluster option carries the
    /// region/location for this backend, mirroring how AWS Batch reads it
    /// as the job queue.
    fn gcloud_location_args(&self) -> Vec<String> {
        match self.cluster.queue.as_deref() {
            Some(loc) => vec![format!("--location={loc}")],
            None => Vec::new(),
        }
    }

    /// `--region …` for tccli batch invocations. The `queue` cluster option
    /// carries the placement zone for this backend; tccli's configured
    /// region is otherwise a separate setting, and a SubmitJob whose zone
    /// belongs to another region is rejected
    /// (`InvalidParameterValue.InvalidZoneMismatchRegion`). Deriving the
    /// region from the zone keeps the two from disagreeing.
    fn tccli_region_args(&self) -> Vec<String> {
        if self.backend != ClusterBackend::TencentBatch {
            return Vec::new();
        }
        match self.cluster.queue.as_deref() {
            Some(zone) => vec![
                "--region".to_string(),
                super::tencent_batch::region_from_zone(zone).to_string(),
            ],
            None => Vec::new(),
        }
    }

    async fn poll_pbs_lsf(&self, job_ids: &[String]) -> Result<HashMap<String, BackendJobStatus>> {
        // One shared flag table with `cluster status` (issue #1788):
        // `qstat -x` keeps history rows visible, `bjobs -a` keeps DONE/EXIT
        // rows visible. The bare forms made a finished element fail the
        // whole listing.
        let Some((program, args)) = poll_invocation(&self.backend, job_ids) else {
            return Ok(HashMap::new());
        };
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        // A mixed live/finished id list makes these listing commands exit
        // non-zero even when they print the live rows (OpenPBS `qstat`
        // exits 35, `bjobs` exits 1 for an unknown id). That is expected
        // scheduler behaviour, not a driver failure — read whatever rows came
        // back and let the accounting probe settle the missing ids (same
        // shape as the SGE per-job path above). A spawn I/O error only.
        let out = match self.run_cmd_allow_failure(program, &arg_refs).await {
            Ok(out) => out,
            Err(err) => {
                tracing::warn!(
                    "{} listing failed, treating ids as absent: {}",
                    program,
                    err
                );
                return Ok(HashMap::new());
            }
        };
        // Shared parser with `cluster status` (numeric-first guard drops the
        // PBS/LSF table header row rather than inventing a "Job" entry).
        let statuses: HashMap<String, BackendJobStatus> =
            parse_job_listing(&self.backend, &String::from_utf8_lossy(&out.stdout))
                .into_iter()
                .collect();
        if !out.status.success() && statuses.is_empty() {
            tracing::warn!(
                "{} exited {} and returned no parseable rows, treating ids as absent: {}",
                program,
                out.status.code().unwrap_or(-1),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(statuses)
    }
}

#[async_trait::async_trait]
impl super::ExecutorBackend for ClusterExecutor {
    fn name(&self) -> &'static str {
        match self.backend {
            ClusterBackend::Slurm => "slurm",
            ClusterBackend::Pbs => "pbs",
            ClusterBackend::Sge => "sge",
            ClusterBackend::Lsf => "lsf",
            ClusterBackend::Kubernetes => "kubernetes",
            ClusterBackend::AwsBatch => "aws-batch",
            ClusterBackend::GcpBatch => "gcp-batch",
            ClusterBackend::TencentBatch => "tencent-batch",
        }
    }

    fn render_script(&self, rule: &ScheduledRule) -> Result<String> {
        // Issue #1582: create the rule instance's expanded `{log}` parent
        // directory before the command runs, matching the local executor.
        let command = super::inject_log_parent_mkdir(
            self.submitted_cmd(rule),
            &rule.rule,
            &rule.wildcard_values,
        );
        Ok(finish_script(
            &generate_submit_script_with_secrets_selected(
                &self.backend,
                &rule.rule,
                // Issue #1388: Kubernetes renders a renderable container
                // environment as the pod image and must receive the
                // wrapper-free command; every other backend receives the
                // wrapper-folded text unchanged.
                &command,
                &self.secret_refs,
                &self.cluster,
                // Issue #1605: the plan's resolver-selected backend drives
                // Kubernetes image rendering and container-daemon isolation.
                Some(rule.selected_backend_or_offline()),
            )?,
            &self.backend,
            &rule.workdir,
        ))
    }

    /// Kubernetes is the image-rendering backend (issue #1388): a rule whose
    /// environment resolves to a container image runs AS that image, so the
    /// job command is the wrapper-free `ScheduledRule::container_image`
    /// command. `OXO_FLOW_K8S_IMAGE_RENDER=0` forces the pre-#1388 wrapper
    /// fallback on the box. Every other backend keeps executing the local
    /// environment wrapper inside its job.
    fn renders_container_image(&self, rule: &ScheduledRule) -> bool {
        // Issue #1605: `ScheduledRule::container_image` is the resolver
        // selection (operator preference + capability) — an operator
        // override to a non-container backend leaves it `None` even when the
        // author declared docker/singularity.
        self.backend == ClusterBackend::Kubernetes
            && crate::backend::k8s::image_rendering_enabled()
            && rule.container_image.is_some()
    }

    fn render_array_script(
        &self,
        rule: &crate::rule::Rule,
        cmd_dir: &str,
        count: usize,
        sensitive_refs: &[String],
        workdir: Option<&str>,
        selected_backend: Option<&str>,
    ) -> Result<String> {
        Ok(finish_script(
            &generate_array_submit_script_with_secrets_selected(
                &self.backend,
                rule,
                cmd_dir,
                count,
                &ArrayBodyExtras {
                    sensitive_refs,
                    secret_refs: &self.secret_refs,
                    // The chunk's instances share the run workdir; fall back
                    // to the executor's own when the caller leaves it unset.
                    workdir: workdir
                        .map(str::to_string)
                        .or_else(|| Some(self.workdir.to_string_lossy().into_owned()))
                        .as_deref(),
                },
                &self.cluster,
                selected_backend,
            )?,
            &self.backend,
            &self.workdir,
        ))
    }

    fn map_workdir_to_pod(&self, workdir: &std::path::Path) -> Option<String> {
        let volume = self.cluster.volume.as_ref()?;
        // Issue #1787: the shared-volume predicate covers Kubernetes AND the
        // cloud batch backends — cloud array command files fold the same
        // submit-host `cd` guard and must be rewritten onto the in-pod mount
        // too, or every element dies on `cd` before its first tool.
        if !self.backend.supports_volume() {
            return None;
        }
        volume.in_pod_path(&workdir.to_string_lossy())
    }

    /// The script-based schedulers copy the script into scheduler-visible
    /// storage; their routed sensitive values travel through the private
    /// env file the driver writes beside the script (issue #1120 / RB-12).
    fn uses_secret_env_file(&self) -> bool {
        self.backend.is_hpc_scheduler()
    }

    fn has_placement(&self) -> bool {
        self.placement.is_some()
    }

    async fn choose_placement(
        &self,
        rule: &crate::rule::Rule,
        elements: usize,
    ) -> Result<Option<crate::placement::PlacementDecision>> {
        let Some(policy) = self.placement.as_ref() else {
            return Ok(None);
        };
        let snapshot = self.probe_inventory(policy).await;
        let mut state = self
            .placement_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let decision = self
            .decide_with_snapshot(policy, &rule.name, rule, elements, &snapshot, &mut state)
            .map_err(|message| OxoFlowError::Config { message })?;
        Ok(Some(decision))
    }

    async fn release_placement(&self, decision: &crate::placement::PlacementDecision) {
        let Some(id) = decision.reservation else {
            return;
        };
        let mut state = self
            .placement_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.release(id);
    }

    async fn release_placement_all(&self, decision: &crate::placement::PlacementDecision) {
        let Some(id) = decision.reservation else {
            return;
        };
        let mut state = self
            .placement_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.release_all(id);
    }

    async fn release_placement_element(&self, decision: &crate::placement::PlacementDecision) {
        self.release_placement(decision).await;
    }

    async fn submit_with_placement(
        &self,
        script_path: &Path,
        placement: Option<&crate::placement::PlacementDecision>,
    ) -> Result<String> {
        let Some(decision) = placement else {
            return self.submit(script_path).await;
        };
        if !self.backend.is_hpc_scheduler() {
            return self.submit(script_path).await;
        }
        let script_text = std::fs::read_to_string(script_path).ok();
        if let Some(script) = &script_text {
            ensure_log_dirs(script, &self.workdir);
        }
        let path_str = script_path.to_string_lossy().to_string();
        let flavor = {
            let guard = self
                .pbs_flavor
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *guard
        };
        let overrides = crate::placement::placement_override_args_for_script(
            self.backend,
            decision,
            flavor,
            script_text.as_deref(),
        );
        let (program, args): (&str, Vec<String>) = match self.backend {
            ClusterBackend::Slurm => {
                let mut args = vec!["--parsable".to_string()];
                args.extend(overrides);
                args.push(path_str);
                ("sbatch", args)
            }
            ClusterBackend::Pbs | ClusterBackend::Sge | ClusterBackend::Lsf => {
                let mut args = overrides;
                args.push(path_str);
                (crate::cluster::submit_command(&self.backend), args)
            }
            _ => return self.submit(script_path).await,
        };
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let context = decision.error_context();
        let out = self
            .run_cmd(program, &arg_refs)
            .await
            .map_err(|error| attach_placement_context(error, &context))?;
        parse_job_id(
            &self.backend,
            &String::from_utf8_lossy(&out.stdout),
            &String::from_utf8_lossy(&out.stderr),
        )
        .map_err(|error| attach_placement_context(error, &context))
    }

    async fn pending_reasons(&self, job_ids: &[String]) -> HashMap<String, String> {
        if job_ids.is_empty() {
            return HashMap::new();
        }
        // Bounded like the probe: a hung squeue/qstat must never stall the
        // WAITING heartbeat. Only placement-enabled runs call this at all.
        let timeout = self.placement.as_ref().map_or_else(
            || std::time::Duration::from_secs(crate::placement::DEFAULT_PROBE_TIMEOUT_SECS),
            |policy| policy.probe_timeout,
        );
        match self.backend {
            ClusterBackend::Slurm => {
                let list = job_ids.join(",");
                let out = match self
                    .run_probe_cmd(
                        "squeue",
                        &["-j", &list, "--noheader", "-o", "%i|%r"],
                        timeout,
                    )
                    .await
                {
                    Ok(out) => out,
                    Err(err) => {
                        tracing::warn!("squeue pending-reason query failed: {err}");
                        return HashMap::new();
                    }
                };
                let mut reasons = HashMap::new();
                for line in out.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    let Some((id, reason)) = line.split_once('|') else {
                        continue;
                    };
                    let reason = reason.trim();
                    if reason.is_empty() || reason.eq_ignore_ascii_case("none") {
                        continue;
                    }
                    let spec = SlurmArraySpec::parse(id);
                    for requested in job_ids {
                        let covered = spec.as_ref().is_some_and(|spec| spec.matches(requested));
                        if covered || requested == id {
                            reasons.insert(requested.clone(), reason.to_string());
                        }
                    }
                }
                reasons
            }
            ClusterBackend::Pbs => {
                // `qstat -f <ids>` exposes the scheduler's `comment`
                // field (e.g. "Not Running: …"), the closest PBS analogue
                // to squeue's pending reason.
                let mut args = vec!["-f"];
                args.extend(job_ids.iter().map(String::as_str));
                let out = match self.run_probe_cmd("qstat", &args, timeout).await {
                    Ok(out) => out,
                    Err(err) => {
                        tracing::warn!("qstat pending-reason query failed: {err}");
                        return HashMap::new();
                    }
                };
                let mut reasons = HashMap::new();
                let mut current: Option<String> = None;
                for line in out.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("Job Id:") {
                        current = Some(rest.trim().to_string());
                    } else if let Some(rest) = trimmed.strip_prefix("comment =")
                        && let Some(id) = current.as_deref()
                    {
                        let reason = rest.trim();
                        if !reason.is_empty() {
                            for requested in job_ids {
                                if requested == id
                                    || id.split('.').next() == Some(requested.as_str())
                                {
                                    reasons.insert(requested.clone(), reason.to_string());
                                }
                            }
                        }
                    }
                }
                reasons
            }
            _ => HashMap::new(),
        }
    }

    async fn submit(&self, script_path: &Path) -> Result<String> {
        // The scheduler opens the script's log files before the body runs —
        // pre-create their directories or a fresh run dir fails on launch
        // (issue: engine never created `logs/`, sbatch jobs died instantly).
        if let Ok(script) = std::fs::read_to_string(script_path) {
            ensure_log_dirs(&script, &self.workdir);
        }
        let path_str = script_path.to_string_lossy().to_string();
        // Per-backend submission shape. The HPC schedulers take the script
        // positionally (SLURM with --parsable for a bare id); the cloud
        // backends take a generated manifest whose invocations differ from
        // the script form — a batch/v1 Job for Kubernetes, a submit-job CLI
        // input document for AWS (jobName/jobQueue live inside the payload),
        // and a config file plus an id we mint for GCP.
        // GCP accepts the job id positionally but prints the submitted Job
        // resource, not the id; remember what was minted so `submit` can
        // return the scheduler handle every tracking path keys on.
        let mut minted_id: Option<String> = None;
        let (program, args): (&str, Vec<String>) = match self.backend {
            ClusterBackend::Slurm => ("sbatch", vec!["--parsable".into(), path_str.clone()]),
            ClusterBackend::Pbs | ClusterBackend::Sge | ClusterBackend::Lsf => (
                crate::cluster::submit_command(&self.backend),
                vec![path_str.clone()],
            ),
            // `create -f` prints `job.batch/<name> created` — the exact
            // shape parse_job_id's Kubernetes branch reads.
            ClusterBackend::Kubernetes => (
                "kubectl",
                vec!["create".into(), "-f".into(), path_str.clone()],
            ),
            ClusterBackend::AwsBatch => (
                "aws",
                vec![
                    "batch".into(),
                    "submit-job".into(),
                    "--cli-input-json".into(),
                    format!("file://{path_str}"),
                    // The default output is the whole SubmitJob response
                    // JSON — line breaks and braces in every path that
                    // keys on the id (job.id, status.json, and the array
                    // child ids `{id}:{n}`). Ask for the bare id.
                    "--query".into(),
                    "jobId".into(),
                    "--output".into(),
                    "text".into(),
                ],
            ),
            ClusterBackend::TencentBatch => {
                // tccli loads the payload from a JSON file (the `file://`
                // prefix is mandatory for --cli-input-json) and prints the
                // unwrapped response body; parse_job_id reads JobId from
                // either shape.
                let mut args = vec![
                    "batch".to_string(),
                    "SubmitJob".to_string(),
                    "--cli-input-json".to_string(),
                    format!("file://{path_str}"),
                    "--output".to_string(),
                    "json".to_string(),
                ];
                args.extend(self.tccli_region_args());
                ("tccli", args)
            }
            ClusterBackend::GcpBatch => {
                // GCP Batch takes the job id positionally and the Job
                // resource via --config. The manifest carries no id, so one
                // is minted from the job directory (the sanitized rule
                // name, plus the chunk directory for an array) and the
                // submission millisecond for uniqueness across concurrent
                // runs. `--location` rides the --queue cluster option,
                // mirroring how AWS Batch reads it as the job queue; a
                // missing location fails fast with gcloud's own
                // remediation message.
                let job_id = mint_gcp_job_id(
                    &gcp_job_name_source(script_path),
                    Utc::now().timestamp_millis(),
                );
                let mut args = vec![
                    "batch".to_string(),
                    "jobs".to_string(),
                    "submit".to_string(),
                    job_id.clone(),
                ];
                args.extend(self.gcloud_location_args());
                args.push("--config".to_string());
                // gcloud --config takes a plain path — the docs say "file
                // path ... in either JSON or YAML format" with no URI
                // scheme, and gcloud treats the string literally (a
                // file:// prefix fails with "file not found" on every
                // submit). AWS's file:// on --cli-input-json is the
                // standard AWS-CLI convention and stays.
                args.push(path_str.clone());
                minted_id = Some(job_id);
                ("gcloud", args)
            }
        };
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.run_cmd(program, &arg_refs).await?;
        if let Some(id) = minted_id {
            // `gcloud batch jobs submit <id>` prints the submitted Job
            // resource (name, taskGroups, …) — not the id it accepted
            // positionally. Returning that resource as a job id broke every
            // later describe/cancel and the per-element task handles.
            return Ok(id);
        }
        parse_job_id(
            &self.backend,
            &String::from_utf8_lossy(&out.stdout),
            &String::from_utf8_lossy(&out.stderr),
        )
    }

    async fn poll(&self, job_ids: &[String]) -> Result<HashMap<String, BackendJobStatus>> {
        match self.backend {
            ClusterBackend::TencentBatch => {
                // DescribeJobs answers one JSON document per call (≤100
                // ids): JobSet[] rows of {JobId, JobState}. Element handles
                // (`{jobId}:{instanceIndex}`) are engine-owned bookkeeping
                // keys; Tencent's per-instance records live behind
                // DescribeTask, which this adapter does not call, so every
                // element settles on the base job's state and the driver
                // records that aggregate provenance in `skip_reason`
                // (RB-06 residual for this backend).
                if job_ids.is_empty() {
                    return Ok(HashMap::new());
                }
                let bases: std::collections::BTreeSet<String> = job_ids
                    .iter()
                    .map(|id| {
                        id.rsplit_once(':')
                            .map(|(b, _)| b.to_string())
                            .unwrap_or_else(|| id.clone())
                    })
                    .collect();
                let mut base_states: HashMap<String, BackendJobStatus> = HashMap::new();
                for group in bases
                    .iter()
                    .collect::<Vec<_>>()
                    .chunks(TENCENT_DESCRIBE_JOBS_MAX_IDS)
                {
                    let ids_json = serde_json::to_string(group).expect("serialize job ids");
                    let mut args = vec![
                        "batch".to_string(),
                        "DescribeJobs".to_string(),
                        "--JobIds".to_string(),
                        ids_json,
                        "--Limit".to_string(),
                        TENCENT_DESCRIBE_JOBS_MAX_IDS.to_string(),
                        "--output".to_string(),
                        "json".to_string(),
                    ];
                    args.extend(self.tccli_region_args());
                    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    let out = match self.run_cmd("tccli", &arg_refs).await {
                        Ok(out) => out,
                        Err(err) => {
                            // Same contract as the AWS/PBS/LSF listings: a
                            // transient CLI failure is scheduler noise —
                            // report nothing for THIS chunk and let the
                            // accounting probe settle its ids; other chunks
                            // still answer.
                            tracing::warn!(
                                "tccli DescribeJobs failed, treating ids as absent: {err}"
                            );
                            continue;
                        }
                    };
                    let parsed = parse_tencent_job_states(&String::from_utf8_lossy(&out.stdout));
                    if parsed.is_empty() && !out.stdout.is_empty() {
                        tracing::warn!("tccli DescribeJobs returned invalid JSON");
                    }
                    base_states.extend(parsed);
                }
                let mut statuses = HashMap::new();
                for id in job_ids {
                    let base = id.rsplit_once(':').map(|(b, _)| b).unwrap_or(id);
                    if let Some(state) = base_states.get(base) {
                        statuses.insert(id.clone(), *state);
                    }
                }
                Ok(statuses)
            }
            ClusterBackend::Slurm => {
                let list = job_ids.join(",");
                // A transient squeue failure (slurmctld flap, scheduler
                // restart) must not tear down the whole run: one failed
                // poll used to cancel every in-flight job via the driver's
                // cancel-on-error, while the equivalent PBS/LSF listing was
                // deliberately warn-and-continue. Same contract here — the
                // accounting probe and the blind-settlement guard take over.
                let out = match self
                    .run_cmd("squeue", &["-j", &list, "--noheader", "-o", "%i|%T"])
                    .await
                {
                    Ok(out) => out,
                    Err(err) => {
                        tracing::warn!("squeue poll failed, treating ids as absent: {err}");
                        return Ok(HashMap::new());
                    }
                };
                let mut statuses = HashMap::new();
                for line in String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                {
                    if let Some((id, st)) = parse_status_line(&self.backend, line) {
                        // Slurm merges a pending array (or one whose elements
                        // share a state) into one grouped row like
                        // `131095_[1-2]`. The driver polls element ids
                        // (`131095_1`), so match the grouped id against the
                        // requested ids — otherwise the elements never match
                        // and blind settlement fails them while they are
                        // still queued (issue #1595). Ranges match on demand
                        // rather than expanding into a list, so this works
                        // for any configured `[cluster] max_array_size`, and
                        // ids that were not requested are never inserted.
                        let spec = SlurmArraySpec::parse(&id);
                        for requested in job_ids {
                            let covered = spec.as_ref().is_some_and(|spec| spec.matches(requested));
                            if covered || requested == &id {
                                statuses.insert(requested.clone(), st);
                            }
                        }
                    }
                }
                Ok(statuses)
            }
            ClusterBackend::Pbs | ClusterBackend::Lsf => self.poll_pbs_lsf(job_ids).await,
            ClusterBackend::Sge => {
                // qstat -j pairs "job_number:" with "state:" lines. For a
                // finished job the command exits non-zero (it left the
                // queue) — settle it from accounting instead of aborting
                // the whole driver on the error. A deleting job (`d`/`dr`/
                // `dt`/`dR`) is not a verdict either: `sge_state` maps it to
                // Unknown and the same accounting probe decides (issue
                // #1786).
                let mut statuses = HashMap::new();
                for id in job_ids {
                    let out = match self.run_cmd("qstat", &["-j", id]).await {
                        Ok(o) => o,
                        Err(_) => {
                            let state = self
                                .terminal_status(id)
                                .await
                                .map_or(BackendJobStatus::Unknown, |r| r.status);
                            if state != BackendJobStatus::Unknown {
                                statuses.insert(id.clone(), state);
                            }
                            continue;
                        }
                    };
                    let mut number = None;
                    let mut state = BackendJobStatus::Unknown;
                    for line in String::from_utf8_lossy(&out.stdout).lines().map(str::trim) {
                        if let Some((n, _)) = parse_status_line(&self.backend, line) {
                            number = Some(n);
                        }
                        if let Some(s) = line.strip_prefix("state:") {
                            state = sge_state(s.trim());
                        }
                    }
                    if let Some(n) = number {
                        if state == BackendJobStatus::Unknown {
                            // A deletion state (or an unrecognised word):
                            // ask the accounting store; an Unknown answer
                            // simply leaves the job in flight for the
                            // driver's unknown-settlement guard.
                            if let Some(rec) = self.terminal_status(&n).await
                                && rec.status != BackendJobStatus::Unknown
                            {
                                state = rec.status;
                            }
                        }
                        statuses.insert(n, state);
                    }
                }
                Ok(statuses)
            }
            ClusterBackend::Kubernetes => {
                let mut statuses = HashMap::new();
                // Element handles (`{jobName}_{ordinal}`, minted by
                // `array_element_id`) resolve against the Indexed Job's
                // per-index status; every other id is a plain Job name.
                let mut by_base: std::collections::BTreeMap<&str, Vec<(&String, u32)>> =
                    std::collections::BTreeMap::new();
                for id in job_ids {
                    let Some((base, index)) = k8s_element_index(id) else {
                        // succeeded + failed + spec.completions in one
                        // probe: with `backoffLimit: 0` a failed pod fails
                        // the Job while `succeeded` stays 0, so reading
                        // succeeded alone polled a dead job forever.
                        // Pipe-separated so a missing field leaves an empty
                        // cell instead of shifting the columns.
                        let out = match self
                            .run_cmd(
                                "kubectl",
                                &[
                                    "get",
                                    "job",
                                    id,
                                    "-o",
                                    "jsonpath={.status.succeeded}|{.status.failed}|{.spec.completions}",
                                ],
                            )
                            .await
                        {
                            Ok(o) => o,
                            Err(_) => continue,
                        };
                        if !out.status.success() {
                            continue;
                        }
                        let text = String::from_utf8_lossy(&out.stdout);
                        let trimmed = text.trim();
                        // With the pipe template the three cells always
                        // print (absent fields leave EMPTY cells). An empty
                        // answer is not a status at all → Unknown. The pipe
                        // shape is what stops an absent `succeeded` from
                        // shifting `spec.completions` into its cell and
                        // fabricating success (ledger RB-06).
                        if trimmed.is_empty() {
                            continue;
                        }
                        let cells: Vec<&str> = trimmed.split('|').collect();
                        if cells.len() < 3 {
                            continue;
                        }
                        // Kubernetes omits zero-valued counters, so an empty
                        // cell is 0, not missing data.
                        let succeeded = cells[0].trim().parse::<u64>().unwrap_or(0);
                        let failed = cells[1].trim().parse::<u64>().unwrap_or(0);
                        let completions = cells[2].trim().parse::<u64>().unwrap_or(0);
                        let st = if failed > 0 {
                            BackendJobStatus::Failed
                        } else if succeeded > 0 && (completions == 0 || succeeded >= completions) {
                            // No completions field: a plain (non-indexed)
                            // Job completes at 1.
                            BackendJobStatus::Completed
                        } else {
                            BackendJobStatus::Running
                        };
                        statuses.insert(id.clone(), st);
                        continue;
                    };
                    by_base.entry(base).or_default().push((id, index));
                }
                for (base, elements) in by_base {
                    // One probe per array base: the Indexed Job keeps every
                    // element's outcome in its own status fields, so no
                    // element inherits a sibling's verdict (ledger RB-06).
                    let out = match self
                        .run_cmd(
                            "kubectl",
                            &[
                                "get",
                                "job",
                                base,
                                "-o",
                                // completedIndexes/failedIndexes are the
                                // per-index record; the counts are the
                                // fallback for clusters predating them;
                                // the terminal condition is what lets an
                                // unrecorded index settle on a dead Job
                                // (backoffLimit: 0 never starts the rest).
                                "jsonpath={.status.succeeded}|{.status.failed}|{.spec.completions}|{.status.completedIndexes}|{.status.failedIndexes}|{.status.conditions[*].type}",
                            ],
                        )
                        .await
                    {
                        Ok(o) => o,
                        Err(_) => continue,
                    };
                    if !out.status.success() {
                        continue;
                    }
                    let text = String::from_utf8_lossy(&out.stdout);
                    let trimmed = text.trim();
                    // The template prints six cells (the literal pipes) even
                    // when every field is absent; anything shorter is not a
                    // status answer → Unknown.
                    if trimmed.is_empty() {
                        continue;
                    }
                    let cells: Vec<&str> = trimmed.split('|').collect();
                    if cells.len() < 6 {
                        continue;
                    }
                    let number = |i: usize| cells.get(i).and_then(|v| v.trim().parse::<u64>().ok());
                    // `status.failed` is omitempty: an empty cell is zero
                    // failures, not missing data. Requiring a value here
                    // would keep every healthy array in flight until the
                    // blind-settlement guard failed it.
                    let failed_count = number(1).unwrap_or(0);
                    let succeeded = number(0);
                    let completions = number(2);
                    let completed =
                        super::k8s::parse_index_list(cells.get(3).copied().unwrap_or_default());
                    let failed_indexes =
                        super::k8s::parse_index_list(cells.get(4).copied().unwrap_or_default());
                    // The conditions cell is the space-separated list of
                    // `status.conditions[*].type` values; a missing cell (an
                    // older probe output) leaves the Job non-terminal, and a
                    // Job still running has no terminal condition at all.
                    let conditions = cells.get(5).copied().unwrap_or_default();
                    let job_terminal = conditions.split_whitespace().fold(
                        None,
                        |acc: Option<super::k8s::IndexedJobTerminal>, t| match t {
                            "Failed" => Some(super::k8s::IndexedJobTerminal::Failed),
                            "Complete" if acc != Some(super::k8s::IndexedJobTerminal::Failed) => {
                                Some(super::k8s::IndexedJobTerminal::Complete)
                            }
                            _ => acc,
                        },
                    );
                    for (element_id, index) in elements {
                        let mut verdict = super::k8s::indexed_element_status(
                            &completed,
                            &failed_indexes,
                            failed_count,
                            index,
                            job_terminal,
                        );
                        // Clusters that do not publish completedIndexes leave
                        // the set empty even for a fully successful Job; the
                        // aggregate counts still prove every index completed.
                        if verdict == BackendJobStatus::Running
                            && completed.is_empty()
                            && let (Some(succeeded), Some(completions)) = (succeeded, completions)
                            && completions > 0
                            && succeeded >= completions
                        {
                            verdict = BackendJobStatus::Completed;
                        }
                        statuses.insert(element_id.clone(), verdict);
                    }
                }
                Ok(statuses)
            }
            ClusterBackend::AwsBatch => {
                // Batched describe per chunk (describe-jobs caps `--jobs` at
                // [`AWS_DESCRIBE_JOBS_MAX_IDS`] ids per call); the
                // join('|',…) query renders the same `id|STATE` rows the
                // shared parser reads, replacing the former per-job serial
                // describe calls.
                if job_ids.is_empty() {
                    return Ok(HashMap::new());
                }
                let mut statuses = HashMap::new();
                for group in job_ids.chunks(AWS_DESCRIBE_JOBS_MAX_IDS) {
                    // `--jobs` takes a list: each id is its own argv entry
                    // (a single space-joined argument would be one invalid
                    // id). Element ids are real AWS Batch child job ids
                    // (`{parent}:{arrayIndex}`), so one describe answers
                    // per element — no base-verdict expansion (ledger
                    // RB-06).
                    let mut args: Vec<String> =
                        vec!["batch".into(), "describe-jobs".into(), "--jobs".into()];
                    args.extend(group.iter().cloned());
                    args.push("--query".into());
                    // Single-quoted raw string: a bare `|` is the JMESPath
                    // pipe operator and makes the whole expression invalid.
                    args.push(AWS_DESCRIBE_JOBS_QUERY.to_string());
                    args.push("--output".into());
                    args.push("text".into());
                    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    let out = match self.run_cmd("aws", &arg_refs).await {
                        Ok(out) => out,
                        Err(err) => {
                            // Same contract as the PBS/LSF listing: a
                            // transient CLI failure is scheduler noise, not
                            // a driver failure — report nothing for THIS
                            // chunk and let the accounting probe settle its
                            // ids; the other chunks still answer.
                            tracing::warn!(
                                "aws batch describe-jobs failed, treating ids as absent: {err}"
                            );
                            continue;
                        }
                    };
                    for line in String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|l| !l.is_empty())
                    {
                        if let Some((id, st)) = parse_status_line(&self.backend, line) {
                            statuses.insert(id, st);
                        }
                    }
                }
                Ok(statuses)
            }
            ClusterBackend::GcpBatch => {
                let mut statuses = HashMap::new();
                // Element handles (`{job}:{taskIndex}`, minted by
                // `array_element_id`) resolve through the job's tasks; every
                // other id is a plain job.
                let mut by_base: std::collections::BTreeMap<&str, Vec<(&String, u32)>> =
                    std::collections::BTreeMap::new();
                for id in job_ids {
                    let Some((base, index)) = gcp_element_index(id) else {
                        // Documented synopsis: `gcloud batch jobs describe
                        // JOB [--location=LOCATION] [--format=…]`.
                        let mut args = vec![
                            "batch".to_string(),
                            "jobs".to_string(),
                            "describe".to_string(),
                            id.clone(),
                        ];
                        args.extend(self.gcloud_location_args());
                        args.push("--format=value(status.state)".to_string());
                        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                        let out = match self.run_cmd("gcloud", &arg_refs).await {
                            Ok(o) => o,
                            Err(_) => continue,
                        };
                        if !out.status.success() {
                            continue;
                        }
                        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                        // Empty or unrecognized output is missing status
                        // data: UNKNOWN, never a live state (which would
                        // poll forever) and never success (ledger RB-06).
                        // One state table shared with `cluster status`
                        // (`gcp_job_status`): CANCELLED settles as
                        // Cancelled, a deleted job settles failed, and
                        // CANCELLATION_IN_PROGRESS keeps polling.
                        let st = gcp_job_status(&text);
                        statuses.insert(id.clone(), st);
                        continue;
                    };
                    by_base.entry(base).or_default().push((id, index));
                }
                for (base, elements) in by_base {
                    // Documented synopsis: `gcloud batch tasks list
                    // --job=JOB [--location=LOCATION] [--format=…]`.
                    let mut args = vec![
                        "batch".to_string(),
                        "tasks".to_string(),
                        "list".to_string(),
                        format!("--job={base}"),
                    ];
                    args.extend(self.gcloud_location_args());
                    args.push("--format=value(name,status.state)".to_string());
                    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    let out = match self.run_cmd("gcloud", &arg_refs).await {
                        Ok(o) => o,
                        Err(_) => continue,
                    };
                    if !out.status.success() {
                        continue;
                    }
                    let states =
                        super::gcp_batch::parse_task_states(&String::from_utf8_lossy(&out.stdout));
                    for (element_id, index) in elements {
                        // A task the store does not describe is unknown —
                        // the driver's blind-settlement guard ends it, and
                        // no sibling's verdict is copied onto it.
                        let state = states.get(&index).copied().unwrap_or_default();
                        statuses.insert(element_id.clone(), state);
                    }
                }
                Ok(statuses)
            }
        }
    }

    async fn cancel(&self, job_id: &str) -> Result<()> {
        // One shared mapping with the standalone `cluster cancel` command.
        // The queue carries the GCP location / Tencent zone the per-job CLI
        // needs to resolve a bare id.
        let invocations = cancel_invocations(
            &self.backend,
            &[job_id.to_string()],
            self.cluster.queue.as_deref(),
        );
        for (program, args) in invocations {
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            self.run_cmd(&program, &arg_refs).await?;
        }
        Ok(())
    }

    async fn logs(&self, job_id: &str) -> Result<String> {
        // An engine-owned `{job}:{index}` element handle is not a vendor
        // job id (GCP/Tencent); the base job's record is the only one these
        // per-id log calls can address.
        let job_id = vendor_job_id(&self.backend, job_id);
        if self.backend == ClusterBackend::TencentBatch {
            // Two calls: DescribeJob names the task (the engine renders one
            // task per rule), DescribeTaskLogs answers base64-encoded
            // stdout/stderr — real log content, not job metadata. Both
            // replies are read through `tccli_body` (tccli prints the
            // unwrapped body; the API reference shows the HTTP envelope).
            let region = self.tccli_region_args();
            let mut args = vec![
                "batch".to_string(),
                "DescribeJob".to_string(),
                "--JobId".to_string(),
                job_id.to_string(),
                "--output".to_string(),
                "json".to_string(),
            ];
            args.extend(region.clone());
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let out = self.run_cmd("tccli", &arg_refs).await?;
            let doc: serde_json::Value =
                serde_json::from_slice(&out.stdout).map_err(|e| OxoFlowError::Config {
                    message: format!("tccli DescribeJob returned invalid JSON: {e}"),
                })?;
            let body = tccli_body(&doc);
            let task_name =
                body["TaskSet"][0]["TaskName"]
                    .as_str()
                    .ok_or_else(|| OxoFlowError::Config {
                        message: format!("tccli DescribeJob carried no TaskSet for {job_id}"),
                    })?;
            let mut args = vec![
                "batch".to_string(),
                "DescribeTaskLogs".to_string(),
                "--JobId".to_string(),
                job_id.to_string(),
                "--TaskName".to_string(),
                task_name.to_string(),
                "--output".to_string(),
                "json".to_string(),
            ];
            args.extend(region);
            let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
            let out = self.run_cmd("tccli", &arg_refs).await?;
            let doc: serde_json::Value =
                serde_json::from_slice(&out.stdout).map_err(|e| OxoFlowError::Config {
                    message: format!("tccli DescribeTaskLogs returned invalid JSON: {e}"),
                })?;
            let mut text = String::new();
            for entry in tccli_body(&doc)["TaskInstanceLogSet"]
                .as_array()
                .unwrap_or(&Vec::new())
            {
                let idx = entry["TaskInstanceIndex"].as_i64().unwrap_or_default();
                for (label, field) in [("stdout", "StdoutLog"), ("stderr", "StderrLog")] {
                    if let Some(raw) = entry[field].as_str()
                        && let Some(decoded) = decode_task_log(raw)
                    {
                        text.push_str(&format!("--- instance {idx} {label} ---\n{decoded}\n"));
                    }
                }
            }
            return Ok(text);
        }
        // TencentBatch returned above; the match below stays exhaustive
        // per backend.
        let (program, args): (&str, Vec<String>) = match self.backend {
            ClusterBackend::Slurm => (
                "sacct",
                vec![
                    "-j".to_string(),
                    job_id.to_string(),
                    format!("--format={SACCT_FORMAT_FIELDS}"),
                    // `--parsable2` keeps the header and empty cells between
                    // pipes; without it real sacct pads columns with spaces
                    // and blank MaxRSS/TotalCPU cells collapse, shifting
                    // Submit/Start (issue #1643).
                    "--parsable2".to_string(),
                ],
            ),
            ClusterBackend::Pbs => (
                "qstat",
                vec!["-x".to_string(), "-f".to_string(), job_id.to_string()],
            ),
            ClusterBackend::Sge => ("qacct", vec!["-j".to_string(), job_id.to_string()]),
            ClusterBackend::Lsf => ("bacct", vec![job_id.to_string()]),
            // kubectl resolves a bare name as a POD; Job resources need the
            // `job/` prefix or the call always fails.
            ClusterBackend::Kubernetes => {
                ("kubectl", vec!["logs".to_string(), format!("job/{job_id}")])
            }
            ClusterBackend::AwsBatch => (
                "aws",
                vec![
                    "batch".to_string(),
                    "describe-jobs".to_string(),
                    "--jobs".to_string(),
                    job_id.to_string(),
                ],
            ),
            ClusterBackend::GcpBatch => {
                // Documented synopsis: `gcloud batch jobs describe JOB
                // [--location=LOCATION]`.
                let mut args = vec![
                    "batch".to_string(),
                    "jobs".to_string(),
                    "describe".to_string(),
                    job_id.to_string(),
                ];
                args.extend(self.gcloud_location_args());
                ("gcloud", args)
            }
            ClusterBackend::TencentBatch => {
                // Unreachable: handled with the two-call log path above.
                ("tccli", vec![])
            }
        };
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = self.run_cmd(program, &arg_refs).await?;
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    /// Terminal record for a job that has left the live queue, read from the
    /// scheduler's accounting store (sacct / qstat -x / qacct / bacct).
    ///
    /// SLURM fallback (issue #244): on clusters WITHOUT slurmdbd, sacct
    /// errors ("accounting storage is disabled") and returns nothing —
    /// settlement would then poll forever. `scontrol show job <id>` reads
    /// the controller's in-memory record, which survives briefly after a
    /// job completes even without accounting; its JobState/ExitCode parse
    /// into the same TerminalRecord (Elapsed/MaxRSS/TotalCPU unavailable —
    /// the controller does not report them).
    async fn terminal_status(&self, job_id: &str) -> Option<TerminalRecord> {
        if let Ok(text) = self.logs(job_id).await
            && let Some(rec) = parse_accounting(&self.backend, &text)
        {
            return Some(rec);
        }
        if self.backend == ClusterBackend::Slurm {
            let out = self
                .run_cmd("scontrol", &["show", "job", job_id])
                .await
                .ok()?;
            return parse_scontrol(&String::from_utf8_lossy(&out.stdout));
        }
        None
    }

    fn polls_elements_directly(&self) -> bool {
        // squeue lists array elements as `{jobid}_{index}`; a Kubernetes
        // Indexed Job reports completed/failed indexes; AWS Batch child
        // jobs and GCP Batch tasks are individually addressable. qstat /
        // bjobs report only the array base id in the invocations this
        // adapter issues (issue #136 H4, live-verified for PBS/SGE), and
        // Tencent Batch's per-instance records sit behind a separate
        // DescribeTask call this adapter does not make — those keep
        // base-level polling with explicit aggregate provenance
        // (issue #1132 / ledger RB-06).
        matches!(
            self.backend,
            ClusterBackend::Slurm
                | ClusterBackend::Kubernetes
                | ClusterBackend::AwsBatch
                | ClusterBackend::GcpBatch
        )
    }

    fn array_element_id(&self, base: &str, index: usize) -> String {
        // OpenPBS echoes an array submission as `38[]` and addresses its
        // elements as `38[1]` … ; LSF echoes the bare array id and
        // addresses elements `44[2]` — the SLURM `{base}_{index}` form is
        // not a queryable id on either. AWS Batch child ids and GCP Batch
        // and Tencent Batch instance indexes are zero-based and shaped
        // `{base}:{index}`; the Tencent handle is engine bookkeeping (the
        // tenant API addresses instances by JobId + TaskName + index).
        match self.backend {
            ClusterBackend::Pbs if base.contains("[]") => {
                base.replacen("[]", &format!("[{index}]"), 1)
            }
            ClusterBackend::Pbs | ClusterBackend::Lsf => format!("{base}[{index}]"),
            ClusterBackend::AwsBatch => super::aws_batch::array_child_id(base, index),
            ClusterBackend::GcpBatch => super::gcp_batch::task_element_id(base, index),
            ClusterBackend::TencentBatch => super::tencent_batch::array_child_id(base, index),
            _ => format!("{base}_{index}"),
        }
    }
}

/// `sacct` field list requested for terminal accounting (issue #1371).
///
/// One place, so the parser's header mapping and the query can never drift:
/// scheduling/limit fields (`Submit`→`Start` wait, `AllocCPUS`, `NNodes`) and
/// disk accounting (`AveDiskRead`/`AveDiskWrite`) sit beside the historic
/// state/timing/memory/CPU columns. A store that ignores the request and
/// prints its own layout is still handled — the parser keys off the header
/// row, and columns a store omits stay unknown.
const SACCT_FORMAT_FIELDS: &str = "JobID,State,ExitCode,Elapsed,ElapsedRaw,MaxRSS,TotalCPU,\
Submit,Start,AllocCPUS,NNodes,AveDiskRead,AveDiskWrite";

/// Split an accounting row on `|` when the store emitted the pipe-separated
/// form, on whitespace otherwise. The Slurm query asks for `--parsable2`
/// (header plus pipes) so blank cells keep their column; the mock scheduler
/// emits the same pipes, while a store that ignores the flag and prints a
/// padded layout still goes through header-driven whitespace splitting.
fn accounting_columns(line: &str) -> Vec<&str> {
    if line.contains('|') {
        line.split('|').map(str::trim).collect()
    } else {
        line.split_whitespace().collect()
    }
}

/// Parse a SLURM `ExitCode` field into a process exit code.
///
/// The field is `<exit>:<signal>`. A signalled job reports exit `0`, so
/// reading only the first component would record an OOM kill (`0:9`) as a
/// clean exit — signalled jobs get the shell's `128 + signum` instead. Bare
/// integers (PBS `Exit_status`, SGE `exit_status`) parse as themselves.
fn parse_exit_code(raw: &str) -> Option<i32> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let (exit, signal) = match raw.split_once(':') {
        Some((e, s)) => (e.trim().parse::<i32>().ok()?, s.trim().parse::<i32>().ok()?),
        None => (raw.parse::<i32>().ok()?, 0),
    };
    Some(if signal != 0 { 128 + signal } else { exit })
}

/// Parse a scheduler **accounting** duration into seconds, keeping any
/// fractional tail.
///
/// One grammar for every scheduler adapter and for the CLI's `--acct`
/// importer (issue #1774 — the two hand-copied parsers used to disagree on
/// sub-second precision, and any grammar fix had to be made twice):
///
/// - `[D-]HH:MM:SS`, `HH:MM:SS`, `MM:SS`, or bare seconds (the optional
///   `D-` prefix is whole days).
/// - An optional fractional tail on the seconds field (`00:00:04.500` →
///   `4.5`, `00:00:00.5` → `0.5`, `1-00:00:00.25` → `86400.25`).
/// - Empty, `UNLIMITED`, and `INVALID` are `None` (queues print them for
///   jobs without a reported duration), as are non-numeric fields and four
///   or more colon-separated components.
///
/// Deliberately looser than [`crate::rule::parse_walltime_secs`], which
/// parses *user* walltime input: accounting output is a fixed machine
/// format, so bare seconds (PBS) and `MM:SS` (LSF) are unambiguous here
/// while the same strings are ambiguous in a user config. Keep the two
/// names distinct — a future caller must choose the grammar it actually
/// wants instead of silently inheriting the wrong one.
///
/// The scheduler adapters' `TerminalRecord` fields are whole `u64` seconds,
/// so they truncate this result at that boundary (sub-second precision,
/// common in SLURM's `TotalCPU`, is dropped there); the `--acct` importer
/// keeps the fraction.
pub fn parse_accounting_duration_secs_f64(raw: &str) -> Option<f64> {
    let raw = raw.trim();
    if raw.is_empty() || raw == "UNLIMITED" || raw == "INVALID" {
        return None;
    }
    let (days, rest) = match raw.split_once('-') {
        Some((d, r)) => (d.trim().parse::<u64>().ok()?, r),
        None => (0, raw),
    };
    let (clock, frac) = match rest.split_once('.') {
        Some((c, f)) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let scale = 10f64.powi(i32::try_from(f.len()).ok()?);
            (c, f.parse::<f64>().ok()? / scale)
        }
        None => (rest, 0.0),
    };
    let mut secs = days as f64 * 86_400.0 + frac;
    let unit = |p: &str| p.trim().parse::<u64>().ok();
    let parts: Vec<&str> = clock.split(':').collect();
    match parts.as_slice() {
        [h, m, s] => secs += unit(h)? as f64 * 3600.0 + unit(m)? as f64 * 60.0 + unit(s)? as f64,
        [m, s] => secs += unit(m)? as f64 * 60.0 + unit(s)? as f64,
        [s] => secs += unit(s)? as f64,
        _ => return None,
    }
    Some(secs)
}

/// Parse a scheduler **accounting** duration into whole seconds.
///
/// Delegates to [`parse_accounting_duration_secs_f64`] (the one shared
/// grammar, issue #1774) and truncates toward zero at the `u64`
/// `TerminalRecord` boundary: `00:00:04.500` → `4`. Accounting resolution is
/// not the point of these fields; the `--acct` importer keeps the fraction.
fn parse_accounting_duration_secs(raw: &str) -> Option<u64> {
    parse_accounting_duration_secs_f64(raw).map(|secs| secs as u64)
}

/// Parse an accounting memory figure into **bytes**.
///
/// One grammar for every scheduler adapter and for the CLI's `--acct`
/// importer (task-7c M-3 — the two hand-copied parsers used to disagree on
/// `c`, `KB`, and bare values):
///
/// - `K`/`KB`, `M`/`MB`, `G`/`GB`, `T`/`TB` are case-insensitive binary
///   multiples (SLURM, PBS).
/// - A trailing `n`/`N` is SLURM's per-node qualifier and does not change
///   the unit (`512Mn` = 512 MiB). A trailing `c`/`C` *after a unit letter*
///   is the per-core qualifier and is equally transparent (`512Kc` =
///   512 KiB, `512Mc` = 512 MiB).
/// - A trailing `c`/`C` directly after the number is SLURM's byte unit
///   (`sacct` prints `12345C` for a value that is not a whole KiB); the
///   figure is bytes as reported. `c` is therefore positional: `<unit>c`
///   qualifies, `<number>c` counts bytes.
/// - A bare number is kilobytes — what every one of these stores means by a
///   bare figure (SLURM `MaxRSS`, SGE `ru_maxrss`).
/// - A zero figure (`0`, `0K`, `0C`, `0c`, …) is the store's "not reported"
///   sentinel: `None`, never a measured zero.
pub fn parse_rss_bytes(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    // SLURM's per-core qualifier is transparent after a unit letter
    // (`512Kc`/`512Mc`); a `c` directly after the number is the byte unit
    // and is handled by the suffix match below.
    let raw = match raw.as_bytes() {
        [.., prev, b'c' | b'C'] if prev.is_ascii_alphabetic() => &raw[..raw.len() - 1],
        _ => raw,
    };
    // SLURM may qualify a memory figure per node; the unit is unchanged.
    let raw = raw
        .strip_suffix('n')
        .or_else(|| raw.strip_suffix('N'))
        .unwrap_or(raw)
        .trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let (digits, multiplier) = if let Some(v) = lower.strip_suffix("kb") {
        (v, 1024u64)
    } else if let Some(v) = lower.strip_suffix("mb") {
        (v, 1024u64.pow(2))
    } else if let Some(v) = lower.strip_suffix("gb") {
        (v, 1024u64.pow(3))
    } else if let Some(v) = lower.strip_suffix("tb") {
        (v, 1024u64.pow(4))
    } else {
        match lower.as_bytes().last().copied() {
            Some(b'k') => (&lower[..lower.len() - 1], 1024u64),
            Some(b'm') => (&lower[..lower.len() - 1], 1024u64.pow(2)),
            Some(b'g') => (&lower[..lower.len() - 1], 1024u64.pow(3)),
            Some(b't') => (&lower[..lower.len() - 1], 1024u64.pow(4)),
            Some(b'c') => (&lower[..lower.len() - 1], 1u64),
            Some(b) if b.is_ascii_alphabetic() => return None,
            _ => (lower.as_str(), 1024u64),
        }
    };
    let value: f64 = digits.trim().parse().ok()?;
    let bytes = value * multiplier as f64;
    if !bytes.is_finite() || bytes <= 0.0 {
        return None;
    }
    Some(bytes.round() as u64)
}

/// Convert a measured byte peak to whole mebibytes.
///
/// Rounds to the nearest MiB — the granularity every scheduler store already
/// reports — but a genuine positive peak below half a MiB rounds to **1**,
/// never to a fabricated `0` (a measured sub-MiB job is not "no memory").
/// `0` itself only ever means "nothing measured", so it stays `None`.
pub fn rss_bytes_to_mb(bytes: u64) -> Option<u64> {
    const MIB: u64 = 1024 * 1024;
    (bytes > 0).then(|| (bytes.saturating_add(MIB / 2) / MIB).max(1))
}

/// Parse an accounting memory figure into MB — the shape the scheduler
/// adapters persist (`TerminalRecord::max_rss_mb`).
pub fn parse_rss_mb(raw: &str) -> Option<u64> {
    parse_rss_bytes(raw).and_then(rss_bytes_to_mb)
}

/// Parse scheduler accounting output into a terminal record, or `None` when
/// the record is absent or the job is not terminal.
fn parse_accounting(backend: &ClusterBackend, text: &str) -> Option<TerminalRecord> {
    match backend {
        ClusterBackend::Slurm => parse_sacct(text),
        ClusterBackend::Pbs => {
            // qstat -x -f: "    job_state = C" + "    Exit_status = N", with
            // measurements under "resources_used.<field>". OpenPBS 23 marks
            // history jobs "F" (finished) rather than "C" — the exit code
            // still says which.
            let state = text
                .lines()
                .map(str::trim)
                .find_map(|l| l.strip_prefix("job_state = "))
                .unwrap_or_default()
                .to_string();
            if state != "C" && state != "F" && state != "E" {
                return None;
            }
            let field = |key: &str| {
                text.lines()
                    .map(str::trim)
                    .find_map(|l| l.strip_prefix(key)?.strip_prefix(" = "))
            };
            let exit_code = field("Exit_status").and_then(parse_exit_code);
            // "E" (exiting) is transient: the job's process is done but the
            // exit status may not have landed yet. No status, no settlement.
            if state == "E" && exit_code.is_none() {
                return None;
            }
            let mut raw_fields = BTreeMap::new();
            for (key, value) in [
                ("resources_used.walltime", field("resources_used.walltime")),
                ("resources_used.mem", field("resources_used.mem")),
                ("resources_used.cput", field("resources_used.cput")),
            ] {
                if let Some(value) = value {
                    raw_fields.insert(key.to_string(), value.to_string());
                }
            }
            Some(TerminalRecord {
                status: if exit_code == Some(0) {
                    BackendJobStatus::Completed
                } else {
                    BackendJobStatus::Failed
                },
                exit_code,
                elapsed_secs: field("resources_used.walltime")
                    .and_then(parse_accounting_duration_secs),
                max_rss_mb: field("resources_used.mem").and_then(parse_rss_mb),
                cpu_seconds: field("resources_used.cput").and_then(parse_accounting_duration_secs),
                resources: Some(ResourceUsage {
                    // qstat -x reports resources_used but this adapter does
                    // not parse queue wait or disk I/O from it.
                    source: Some(ResourceSource {
                        backend: "pbs".to_string(),
                        tool: "qstat -x".to_string(),
                        version: None,
                        note: Some(
                            "qstat -x reports walltime/memory/CPU only; scheduler wait and \
                             disk I/O are not parsed"
                                .to_string(),
                        ),
                        raw_fields,
                    }),
                    ..ResourceUsage::default()
                }),
            })
        }
        ClusterBackend::Sge => {
            // qacct emits "<key><padding><value>" pairs, one per line.
            let field = |key: &str| {
                text.lines()
                    .map(str::trim)
                    .find_map(|l| Some(l.strip_prefix(key)?.trim()))
                    .filter(|v| !v.is_empty())
            };
            let exit_code = field("exit_status").and_then(parse_exit_code)?;
            let mut raw_fields = BTreeMap::new();
            for (key, value) in [
                ("ru_wallclock", field("ru_wallclock")),
                ("ru_maxrss", field("ru_maxrss")),
                ("cpu", field("cpu")),
            ] {
                if let Some(value) = value {
                    raw_fields.insert(key.to_string(), value.to_string());
                }
            }
            Some(TerminalRecord {
                status: if exit_code == 0 {
                    BackendJobStatus::Completed
                } else {
                    BackendJobStatus::Failed
                },
                exit_code: Some(exit_code),
                elapsed_secs: field("ru_wallclock").and_then(parse_accounting_duration_secs),
                max_rss_mb: field("ru_maxrss").and_then(parse_rss_mb),
                cpu_seconds: field("cpu").and_then(parse_accounting_duration_secs),
                resources: Some(ResourceUsage {
                    source: Some(ResourceSource {
                        backend: "sge".to_string(),
                        tool: "qacct".to_string(),
                        version: None,
                        note: Some(
                            "qacct reports wallclock/memory/CPU only; scheduler wait, I/O, \
                             and allocation are not parsed"
                                .to_string(),
                        ),
                        raw_fields,
                    }),
                    ..ResourceUsage::default()
                }),
            })
        }
        ClusterBackend::Lsf => {
            // bacct: "Job <id>, ..., Status <DONE|EXIT|RUN>, ...". The
            // measurement columns vary too much between LSF versions to
            // parse blind, so this stays state-only — and says so, instead
            // of leaving the ledger to guess why every metric is absent.
            let status = if text.contains("Status <DONE>") {
                BackendJobStatus::Completed
            } else if text.contains("Status <EXIT>") {
                BackendJobStatus::Failed
            } else {
                return None;
            };
            Some(TerminalRecord {
                status,
                resources: Some(ResourceUsage::source_only(ResourceSource {
                    backend: "lsf".to_string(),
                    tool: "bacct".to_string(),
                    version: None,
                    note: Some(
                        "bacct is parsed for terminal state only; elapsed, memory, CPU, \
                         I/O, and scheduler wait are unknown (they vary by LSF version)"
                            .to_string(),
                    ),
                    raw_fields: BTreeMap::new(),
                })),
                ..TerminalRecord::default()
            })
        }
        ClusterBackend::Kubernetes
        | ClusterBackend::AwsBatch
        | ClusterBackend::GcpBatch
        | ClusterBackend::TencentBatch => None,
    }
}

/// Decode one `DescribeTaskLogs` payload.
///
/// The API reference documents a raw Base64 string ("标准输出日志
/// （Base64编码…）"); its own CLI example returns a
/// `data:text/plain;charset=utf-8;base64,…` URI. Accept both: strip an
/// optional data-URI prefix, then decode. A payload that is not valid
/// base64 is skipped rather than printed as mojibake.
fn decode_task_log(raw: &str) -> Option<String> {
    let payload = raw.split_once("base64,").map(|(_, p)| p).unwrap_or(raw);
    use_base64_decode(payload).ok()
}

/// Decode base64 (the DescribeTaskLogs payloads) without pulling
/// a new dependency — the `base64` crate is already in the tree.
fn use_base64_decode(input: &str) -> std::result::Result<String, String> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(input.trim())
        .map(|b| String::from_utf8_lossy(&b).to_string())
        .map_err(|e| e.to_string())
}

/// Parse an accounting byte figure (`AveDiskRead`/`AveDiskWrite`) into
/// bytes. SLURM prints base-1024 suffixes (`K`/`M`/`G`/`T`); an unsuffixed
/// value is bytes. Unlike [`parse_rss_mb`], a bare `0` is a real measurement
/// (the job read nothing), not a missing value — an empty cell is the only
/// unknown.
fn parse_accounting_bytes(raw: &str) -> Option<u64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    let (digits, multiplier) = if let Some(v) = lower.strip_suffix('k') {
        (v, 1024.0)
    } else if let Some(v) = lower.strip_suffix('m') {
        (v, 1024.0 * 1024.0)
    } else if let Some(v) = lower.strip_suffix('g') {
        (v, 1024.0 * 1024.0 * 1024.0)
    } else if let Some(v) = lower.strip_suffix('t') {
        (v, 1024.0 * 1024.0 * 1024.0 * 1024.0)
    } else {
        (lower.as_str(), 1.0)
    };
    let value: f64 = digits.trim().parse().ok()?;
    (value >= 0.0).then(|| (value * multiplier).round() as u64)
}

/// Parse a SLURM accounting timestamp (`Submit`/`Start`) into a naive
/// datetime. Both fields come from the same site clock, so the difference is
/// the queue wait regardless of the site's timezone. `Unknown` / `None` /
/// empty cells are not timestamps.
fn parse_slurm_timestamp(raw: &str) -> Option<chrono::NaiveDateTime> {
    let raw = raw.trim();
    if raw.is_empty() || raw.eq_ignore_ascii_case("unknown") || raw.eq_ignore_ascii_case("none") {
        return None;
    }
    chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S")
        .or_else(|_| chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f"))
        .ok()
}

/// Parse `sacct --parsable2 --format=JobID,State,ExitCode,Elapsed,ElapsedRaw,
/// MaxRSS,TotalCPU,Submit,Start,AllocCPUS,NNodes,AveDiskRead,AveDiskWrite`.
///
/// A job is several rows: the allocation itself, plus `.batch`, `.extern`,
/// and one per step. State and exit code come from the allocation row, but
/// `MaxRSS` is only populated on the step rows, so peak memory is the max
/// over every row — reading the first row alone (as this did) always
/// reported no memory at all. `TotalCPU` is resolved the same way (the
/// allocation row often leaves it blank); the max across rows is the job's
/// aggregate CPU, never a sum of rows (the allocation and `.batch` rows
/// describe the same work).
///
/// Scheduling fields (`Submit`→`Start`, `AllocCPUS`, `NNodes`) and disk
/// averages are optional: a store that omits them leaves those values
/// unknown rather than zero, and every raw cell used is preserved in
/// `resources.source.raw_fields`. A headerless store is still handled: a
/// full-width row is mapped from [`SACCT_FORMAT_FIELDS`], while narrower
/// rows keep the historic 6-column fallback.
fn parse_sacct<'a>(text: &'a str) -> Option<TerminalRecord> {
    // Sentinel for a column the store did not report. Without a header, a
    // row with the full requested width maps from SACCT_FORMAT_FIELDS; a
    // narrower row keeps the historic 6-column fallback
    // (State,ExitCode,Elapsed,MaxRSS,TotalCPU at 1..5) with the extended
    // fields unknown — guessing their positions would misread stores that
    // predate the request.
    const NO_COL: usize = usize::MAX;
    // Historic fallback positions, replaced wholesale by the header when one
    // is present: a header that omits a column must leave it unknown rather
    // than read whatever occupies that position in the store's own layout.
    let mut state = 1;
    let mut exit = 2;
    let mut elapsed = 3;
    let mut elapsed_raw = NO_COL;
    let mut max_rss = 4;
    let mut total_cpu = 5;
    let mut header_state = NO_COL;
    let mut header_exit = NO_COL;
    let mut header_elapsed = NO_COL;
    let mut header_max_rss = NO_COL;
    let mut header_total_cpu = NO_COL;
    let mut submit = NO_COL;
    let mut start = NO_COL;
    let mut cpus = NO_COL;
    let mut nodes = NO_COL;
    let mut disk_read = NO_COL;
    let mut disk_write = NO_COL;
    let mut saw_header = false;
    let mut rows: Vec<Vec<&'a str>> = Vec::new();
    let mut apply_column_names = |names: &[&str]| {
        for (i, name) in names.iter().enumerate() {
            match name.trim().to_ascii_lowercase().as_str() {
                "state" => {
                    state = i;
                    header_state = i;
                }
                "exitcode" => {
                    exit = i;
                    header_exit = i;
                }
                "elapsed" => {
                    elapsed = i;
                    header_elapsed = i;
                }
                "elapsedraw" => elapsed_raw = i,
                "maxrss" => {
                    max_rss = i;
                    header_max_rss = i;
                }
                "totalcpu" => {
                    total_cpu = i;
                    header_total_cpu = i;
                }
                "submit" => submit = i,
                "start" => start = i,
                "alloccpus" => cpus = i,
                "nnodes" => nodes = i,
                "avediskread" => disk_read = i,
                "avediskwrite" => disk_write = i,
                _ => {}
            }
        }
    };
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            continue;
        }
        let cells = accounting_columns(trimmed);
        // Reviewer catch (release-audit round): the first cell may carry a
        // sacct format-name variant — `JobIDRaw` on raw stores, `JobIDOK` on
        // completed-only views. Prefix-matching (not exact equality) keeps
        // every JobID* header recognized; main's blanket
        // `starts_with("JobID")` filter treated all of them as headers, and
        // the tighter check here would have regressed those stores.
        if cells.len() > 1 && cells[0].to_ascii_lowercase().starts_with("jobid") {
            saw_header = true;
            // Header row: derive the column layout from the names actually
            // present; a name outside the known set is ignored.
            apply_column_names(&cells);
            continue;
        }
        rows.push(cells);
    }
    let requested_columns: Vec<&str> = SACCT_FORMAT_FIELDS.split(',').collect();
    if !saw_header
        && rows
            .first()
            .is_some_and(|row| row.len() == requested_columns.len())
    {
        // Headerless output (`--noheader` wrappers, or a store that strips
        // the header) still follows the requested 13-column order when the
        // row has the full width. The historic fallback would read
        // ElapsedRaw as MaxRSS and never see Submit/Start.
        apply_column_names(&requested_columns);
    }
    if saw_header {
        // Only header-named columns are valid when the store echoed a
        // header; positions the header did not name stay unknown.
        state = header_state;
        exit = header_exit;
        elapsed = header_elapsed;
        max_rss = header_max_rss;
        total_cpu = header_total_cpu;
    }
    let allocation = rows.first()?;
    let state_text = allocation.get(state)?.trim();
    // The same state vocabulary the live poller maps in `parse_status_line`:
    // a job must not settle as Failed through one path and Unknown through
    // the other depending on whether squeue still had it.
    let state_word = state_text
        .split_whitespace()
        .next()
        .unwrap_or(state_text)
        // sacct marks a state whose reason was truncated with a trailing `+`
        // (`CANCELLED+`, `COMPLETED+`; issue #1792) — mirror `parse_scontrol`'s
        // trim so the same job does not parse as Unknown through sacct.
        .trim_end_matches('+');
    let status = match state_word {
        "COMPLETED" => BackendJobStatus::Completed,
        "FAILED" | "TIMEOUT" | "OUT_OF_MEMORY" | "NODE_FAIL" | "BOOT_FAIL" => {
            BackendJobStatus::Failed
        }
        // "CANCELLED by <uid>" / "PREEMPTED" — sacct appends the reason.
        "CANCELLED" | "PREEMPTED" => BackendJobStatus::Cancelled,
        _ => return None,
    };
    let cell = |row: &[&'a str], index: usize| -> Option<&'a str> {
        if index == NO_COL {
            return None;
        }
        row.get(index)
            .copied()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };

    // MaxRSS / TotalCPU: keep the raw cell that produced the max, so the
    // ledger's source can show exactly what the store said.
    let mut rss: Option<(u64, &str)> = None;
    let mut cpu: Option<(u64, &str)> = None;
    for row in &rows {
        if let Some(raw) = cell(row, max_rss)
            && let Some(mb) = parse_rss_mb(raw)
            && rss.is_none_or(|(current, _)| mb > current)
        {
            rss = Some((mb, raw));
        }
        if let Some(raw) = cell(row, total_cpu)
            && let Some(secs) = parse_accounting_duration_secs(raw)
            && cpu.is_none_or(|(current, _)| secs > current)
        {
            cpu = Some((secs, raw));
        }
    }

    // ElapsedRaw is exact seconds; Elapsed is the formatted fallback.
    let elapsed_secs = match cell(allocation, elapsed_raw) {
        Some(raw) => raw
            .parse::<u64>()
            .ok()
            .or_else(|| parse_accounting_duration_secs(raw)),
        None => cell(allocation, elapsed).and_then(parse_accounting_duration_secs),
    };

    // Queue wait needs both ends from the same store.
    let scheduler_wait_secs = cell(allocation, submit)
        .and_then(parse_slurm_timestamp)
        .zip(cell(allocation, start).and_then(parse_slurm_timestamp))
        .map(|(submitted, started)| {
            started
                .signed_duration_since(submitted)
                .num_seconds()
                .max(0) as u64
        });

    // AveDiskRead/AveDiskWrite are per-task averages; the engine submits one
    // task per job (arrays are distinct elements), so the average is the
    // rule's total. First non-empty row wins — the allocation row carries it.
    let disk_value = |index: usize| {
        rows.iter().find_map(|row| {
            cell(row, index).and_then(|raw| parse_accounting_bytes(raw).map(|bytes| (bytes, raw)))
        })
    };
    let disk_read_value = disk_value(disk_read);
    let disk_write_value = disk_value(disk_write);

    let mut raw_fields = BTreeMap::new();
    if saw_header {
        let mut keep = |key: &str, value: Option<&str>| {
            if let Some(value) = value {
                raw_fields.insert(key.to_string(), value.to_string());
            }
        };
        keep("State", cell(allocation, state));
        keep("ExitCode", cell(allocation, exit));
        keep("Elapsed", cell(allocation, elapsed));
        keep("ElapsedRaw", cell(allocation, elapsed_raw));
        keep("MaxRSS", rss.map(|(_, raw)| raw));
        keep("TotalCPU", cpu.map(|(_, raw)| raw));
        keep("Submit", cell(allocation, submit));
        keep("Start", cell(allocation, start));
        keep("AllocCPUS", cell(allocation, cpus));
        keep("NNodes", cell(allocation, nodes));
        keep("AveDiskRead", disk_read_value.map(|(_, raw)| raw));
        keep("AveDiskWrite", disk_write_value.map(|(_, raw)| raw));
    }
    let note = (rss.is_none() && cpu.is_none()).then(|| {
        "sacct reported no MaxRSS/TotalCPU for this job; memory and CPU are unknown".to_string()
    });
    let source = ResourceSource {
        backend: "slurm".to_string(),
        tool: "sacct".to_string(),
        version: None,
        note,
        raw_fields,
    };

    Some(TerminalRecord {
        status,
        exit_code: cell(allocation, exit).and_then(parse_exit_code),
        elapsed_secs,
        max_rss_mb: rss.map(|(mb, _)| mb),
        cpu_seconds: cpu.map(|(secs, _)| secs),
        resources: Some(ResourceUsage {
            io_read_bytes: disk_read_value.map(|(bytes, _)| bytes),
            io_write_bytes: disk_write_value.map(|(bytes, _)| bytes),
            scheduler_wait_secs,
            nodes: cell(allocation, nodes).and_then(|raw| raw.parse().ok()),
            cores: cell(allocation, cpus).and_then(|raw| raw.parse().ok()),
            source: Some(source),
            ..ResourceUsage::default()
        }),
    })
}

/// Parse `scontrol show job <id>` output (issue #244): the controller's
/// in-memory record, available on clusters WITHOUT slurmdbd while the job
/// stays in the controller's cache after completion. Only state and exit
/// code are recoverable — the controller does not report Elapsed/MaxRSS/
/// TotalCPU.
fn parse_scontrol(text: &str) -> Option<TerminalRecord> {
    let mut job_state = None;
    let mut exit_code = None;
    for token in text.split_whitespace() {
        if let Some(state) = token.strip_prefix("JobState=") {
            job_state = Some(state.trim_end_matches(['(', '+']).to_string());
        }
        if let Some(code) = token.strip_prefix("ExitCode=") {
            exit_code = Some(code.to_string());
        }
    }
    // A pending/running record from the controller is not terminal — the
    // live poller owns those states; only settle on terminal vocabulary.
    // "CANCELLED by <uid>"/"CANCELLED+(Reason)" — sacct/scontrol append
    // reasons; the alphabetic head is the state word.
    let state_word: String = job_state
        .as_deref()?
        .chars()
        .take_while(|c| c.is_ascii_alphabetic())
        .collect();
    let status = match state_word.as_str() {
        "COMPLETED" => BackendJobStatus::Completed,
        "FAILED" | "TIMEOUT" | "OUT_OF_MEMORY" | "NODE_FAIL" | "BOOT_FAIL" => {
            BackendJobStatus::Failed
        }
        "CANCELLED" | "PREEMPTED" => BackendJobStatus::Cancelled,
        _ => return None,
    };
    let mut raw_fields = BTreeMap::new();
    if let Some(state) = &job_state {
        raw_fields.insert("JobState".to_string(), state.clone());
    }
    if let Some(code) = &exit_code {
        raw_fields.insert("ExitCode".to_string(), code.clone());
    }
    Some(TerminalRecord {
        status,
        exit_code: exit_code.as_deref().and_then(parse_exit_code),
        resources: Some(ResourceUsage::source_only(ResourceSource {
            backend: "slurm".to_string(),
            tool: "scontrol".to_string(),
            version: None,
            note: Some(
                "scontrol reports JobState/ExitCode only; elapsed, memory, CPU, I/O, and \
                 scheduler wait are unavailable without an accounting store (slurmdbd)"
                    .to_string(),
            ),
            raw_fields,
        })),
        ..TerminalRecord::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::ExecutorBackend;
    use crate::cluster::ClusterBackend;
    use crate::config::WorkflowConfig;
    use crate::dag::WorkflowDag;
    use crate::environment::EnvironmentResolver;
    use serde_json::Value;
    use std::collections::HashMap;

    fn plan_with_workdir(workdir: &std::path::Path) -> crate::backend::ScheduledPlan {
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
            [workflow]
            name = "single"
            [[rules]]
            name = "align"
            shell = "bwa mem ref.fa in.fq > out.bam"
            output = ["out.bam"]
        "#;
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        crate::backend::ScheduledPlan::build(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap()
    }

    fn single_rule_plan() -> crate::backend::ScheduledPlan {
        plan_with_workdir(std::path::Path::new("."))
    }

    fn cluster_config() -> ClusterJobConfig {
        ClusterJobConfig {
            backend: ClusterBackend::Slurm,
            queue: Some("compute".into()),
            account: None,
            walltime: None,
            extra_args: vec![],
            name_scope: None,
            volume: None,
        }
    }

    #[test]
    fn log_parent_mkdir_helper_handles_nested_wildcard_paths_and_no_log() {
        let mut plan = single_rule_plan();
        let rule = &mut plan.rules.get_mut("align").unwrap();
        let original = rule.shell_cmd.clone();
        // No log configured: byte-identical command.
        assert_eq!(
            crate::backend::inject_log_parent_mkdir(&original, &rule.rule, &rule.wildcard_values),
            original
        );
        rule.rule.log = Some("logs/{sample}/tool/run.log".into());
        rule.shell_cmd = "cd '/wf' && bwa mem ref.fa in.fq > out.bam".into();
        let mut values_a = HashMap::new();
        values_a.insert("sample".to_string(), "A1".to_string());
        let mut values_b = HashMap::new();
        values_b.insert("sample".to_string(), "B2".to_string());
        let cmd_a = crate::backend::inject_log_parent_mkdir(&rule.shell_cmd, &rule.rule, &values_a);
        let cmd_b = crate::backend::inject_log_parent_mkdir(&rule.shell_cmd, &rule.rule, &values_b);
        assert!(
            cmd_a.contains("cd '/wf' && mkdir -p 'logs/A1/tool' && "),
            "nested parent must be created after the cd guard: {cmd_a}"
        );
        assert!(
            cmd_b.contains("mkdir -p 'logs/B2/tool'"),
            "each instance expands its own wildcard parent: {cmd_b}"
        );
        assert!(!cmd_a.contains("B2") && !cmd_b.contains("A1"));
        // A sensitive env-file source prefix stays before the cd/mkdir.
        let with_env = format!(". '/tmp/secret.env' && {}", rule.shell_cmd);
        let routed = crate::backend::inject_log_parent_mkdir(&with_env, &rule.rule, &values_a);
        assert!(
            routed.starts_with(". '/tmp/secret.env' && cd '/wf' && mkdir -p 'logs/A1/tool' && "),
            "env prefix ordering: {routed}"
        );
    }

    #[test]
    fn render_script_creates_nested_rule_log_parent_for_every_hpc_backend() {
        let mut plan = single_rule_plan();
        let direct = plan.rules.get_mut("align").unwrap();
        direct.rule.log = Some("logs/samtools/{sample}/create_dict.log".into());
        direct
            .wildcard_values
            .insert("sample".to_string(), "S1".to_string());
        for backend in [
            ClusterBackend::Slurm,
            ClusterBackend::Pbs,
            ClusterBackend::Sge,
            ClusterBackend::Lsf,
        ] {
            let exec = ClusterExecutor::new(backend, cluster_config());
            let script = exec.render_script(&plan.rules["align"]).unwrap();
            assert!(
                script.contains("logs/samtools/S1"),
                "{backend} script must create the expanded log parent: {script}"
            );
        }
    }

    #[test]
    fn kubernetes_operator_override_to_conda_renders_wrapper_fallback() {
        // Issue #1605: an operator preference that forces conda for a rule
        // whose author preferred docker must suppress image rendering and
        // stay consistent between the plan, submitted command and manifest
        // annotations (no debug_assert panic, no docker pod image mode).
        let conda_first =
            EnvironmentResolver::new().with_operator_prefer(Some(vec!["conda".to_string()]));
        let plan = environment_plan_with(
            "conda = \"envs/align.yaml\", docker = \"ubuntu:22.04\", \
             prefer = [\"docker\", \"conda\"]",
            &conda_first,
        );
        let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config());
        let scheduled = &plan.rules["align"];
        assert_eq!(scheduled.selected_backend.as_deref(), Some("conda"));
        assert!(
            scheduled.container_image.is_none(),
            "operator override to conda must suppress image rendering"
        );
        assert!(!exec.renders_container_image(scheduled));
        assert_eq!(exec.submitted_cmd(scheduled), scheduled.shell_cmd);
        assert!(
            scheduled.shell_cmd.contains("conda run"),
            "precondition: the conda wrapper is folded in: {}",
            scheduled.shell_cmd
        );
        let manifest: Value =
            serde_json::from_str(&exec.render_script(scheduled).unwrap()).unwrap();
        let annotations = &manifest["metadata"]["annotations"];
        assert_eq!(
            annotations["oxoflow.io/environment-render"],
            "wrapper-fallback"
        );
        assert_eq!(annotations["oxoflow.io/environment-kind"], "conda");
        let container = &manifest["spec"]["template"]["spec"]["containers"][0];
        let args = executed_rule_text(container);
        assert!(args.contains("conda run"), "{args}");
        assert!(!args.contains("docker run"), "{args}");
    }

    #[test]
    fn render_parity_with_cluster_rs() {
        let plan = single_rule_plan();
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config());
        let via_trait = exec.render_script(&plan.rules["align"]).unwrap();
        // The executor is a thin render layer over the directive generator,
        // plus the working-directory pin and the duplicate-line cleanup.
        let direct = finish_script(
            &generate_submit_script_with_secrets_selected(
                &ClusterBackend::Slurm,
                &plan.rules["align"].rule,
                &plan.rules["align"].shell_cmd,
                &std::collections::BTreeMap::new(),
                &cluster_config(),
                None,
            )
            .expect("script generation must succeed"),
            &ClusterBackend::Slurm,
            &plan.rules["align"].workdir,
        );
        assert_eq!(via_trait, direct);
    }

    /// A one-rule plan whose rule declares `environment` (issue #1388
    /// fixtures). Built through the canonical TOML/plan path so the
    /// wrapper-free command comes from the real builder, not a hand-written
    /// stand-in.
    fn environment_plan(environment: &str) -> crate::backend::ScheduledPlan {
        environment_plan_with(environment, &EnvironmentResolver::new())
    }

    fn environment_plan_with(
        environment: &str,
        resolver: &EnvironmentResolver,
    ) -> crate::backend::ScheduledPlan {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            "[workflow]\nname = \"env\"\n[[rules]]\nname = \"align\"\n\
             shell = \"bwa mem ref.fa in.fq > out.bam\"\noutput = [\"out.bam\"]\n\
             environment = {{ {environment} }}\n"
        );
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        crate::backend::ScheduledPlan::build(
            &config,
            &dag,
            std::path::Path::new("/abs/run"),
            resolver,
            &HashMap::new(),
        )
        .unwrap()
    }

    /// The rule text a rendered Job executes: an image-rendered job runs it
    /// through the container bash shim (args `[shim, "sh", text]`), the
    /// historical fallback keeps `args = [text]` under `/bin/bash -c`.
    fn executed_rule_text(container: &Value) -> &str {
        let args = container["args"].as_array().expect("args array");
        if args.first().and_then(Value::as_str) == Some(crate::environment::CONTAINER_BASH_SHIM) {
            args[2].as_str().expect("shim command text")
        } else {
            args[0].as_str().expect("command text")
        }
    }

    /// Issue #1388: a docker environment becomes the Kubernetes pod image and
    /// the local `docker run` wrapper disappears from the submitted command —
    /// no node daemon, no socket channel.
    #[test]
    fn kubernetes_renders_a_docker_environment_as_the_pod_image() {
        let plan = environment_plan("docker = \"biocontainers/bwa:0.7.17\"");
        let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config());
        let scheduled = &plan.rules["align"];
        let render = scheduled
            .container_image
            .as_ref()
            .expect("a docker spec must resolve for image rendering");
        assert_eq!(render.kind, "docker");
        assert_eq!(render.spec, "biocontainers/bwa:0.7.17");
        assert!(
            !render.command.contains("docker run"),
            "the wrapper-free command must not start a container runtime: {}",
            render.command
        );
        assert!(
            scheduled.shell_cmd.contains("docker run"),
            "precondition: the wrapper is present in the folded command: {}",
            scheduled.shell_cmd
        );
        assert!(exec.renders_container_image(scheduled));
        assert_eq!(exec.submitted_cmd(scheduled), render.command);

        let manifest: Value =
            serde_json::from_str(&exec.render_script(scheduled).unwrap()).unwrap();
        let container = &manifest["spec"]["template"]["spec"]["containers"][0];
        assert_eq!(container["image"], "biocontainers/bwa:0.7.17");
        assert_eq!(
            container["command"],
            serde_json::json!(["/bin/sh", "-c"]),
            "a bash-less image must be able to start the pod"
        );
        let args = executed_rule_text(container);
        assert!(
            !args.contains("docker run"),
            "the pod must not run `docker run` inside itself: {args}"
        );
        assert!(
            args.contains("cd '/abs/run' && bwa mem ref.fa in.fq > out.bam"),
            "the rule command (and its cd guard) must survive wrapper removal: {args}"
        );
        let annotations = &manifest["metadata"]["annotations"];
        assert_eq!(annotations["oxoflow.io/environment-render"], "image");
        assert_eq!(annotations["oxoflow.io/environment-kind"], "docker");
        assert_eq!(
            annotations["oxoflow.io/environment-image"], "biocontainers/bwa:0.7.17",
            "the manifest records the mirror-neutral workflow spec"
        );
    }

    /// Issue #1388: a singularity `docker://` URI renders its UNDERLYING
    /// docker image — the pod runtime pulls the image directly, so the local
    /// `singularity exec` wrapper is not submitted.
    #[test]
    fn kubernetes_renders_singularity_docker_uris_as_the_underlying_image() {
        let plan = environment_plan("singularity = \"docker://quay.io/biocontainers/bwa:0.7.17\"");
        let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config());
        let scheduled = &plan.rules["align"];
        let render = scheduled
            .container_image
            .as_ref()
            .expect("a docker:// URI must resolve for image rendering");
        assert_eq!(render.kind, "singularity");
        assert_eq!(render.spec, "quay.io/biocontainers/bwa:0.7.17");
        assert!(
            !render.command.contains("singularity exec")
                && !render.command.contains("apptainer exec"),
            "the wrapper-free command must not invoke singularity: {}",
            render.command
        );

        let manifest: Value =
            serde_json::from_str(&exec.render_script(scheduled).unwrap()).unwrap();
        let container = &manifest["spec"]["template"]["spec"]["containers"][0];
        assert_eq!(container["image"], "quay.io/biocontainers/bwa:0.7.17");
        let args = executed_rule_text(container);
        assert!(
            !args.contains("singularity exec") && !args.contains("apptainer exec"),
            "the pod must not exec a local singularity/apptainer wrapper: {args}"
        );
        assert_eq!(
            manifest["metadata"]["annotations"]["oxoflow.io/environment-kind"],
            "singularity"
        );
    }

    /// Issue #1388: environments with no renderable image (a local SIF, a
    /// conda env, a system rule) keep the historical wrapper-folding, the
    /// base image, and are marked `wrapper-fallback` in the manifest.
    #[test]
    fn kubernetes_marks_non_renderable_environments_as_the_wrapper_fallback() {
        for (environment, wrapper_fragment) in [
            (
                "singularity = \"/shared/containers/bwa.sif\"",
                "singularity exec",
            ),
            ("conda = \"envs/align.yaml\"", "conda run"),
        ] {
            let plan = environment_plan(environment);
            let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config());
            let scheduled = &plan.rules["align"];
            assert!(
                scheduled.container_image.is_none(),
                "{environment}: no image can be rendered"
            );
            assert!(!exec.renders_container_image(scheduled));
            assert_eq!(exec.submitted_cmd(scheduled), scheduled.shell_cmd);
            assert!(
                scheduled.shell_cmd.contains(wrapper_fragment)
                    || (wrapper_fragment == "singularity exec"
                        && scheduled.shell_cmd.contains("apptainer exec")),
                "{environment}: the local wrapper must stay folded in: {}",
                scheduled.shell_cmd
            );

            let manifest: Value =
                serde_json::from_str(&exec.render_script(scheduled).unwrap()).unwrap();
            let container = &manifest["spec"]["template"]["spec"]["containers"][0];
            assert_eq!(
                container["image"], "ubuntu:latest",
                "{environment}: fallback keeps the historical base image"
            );
            assert!(
                container["args"][0]
                    .as_str()
                    .unwrap()
                    .contains(wrapper_fragment)
                    || (wrapper_fragment == "singularity exec"
                        && container["args"][0]
                            .as_str()
                            .unwrap()
                            .contains("apptainer exec")),
                "{environment}: the pod runs the folded wrapper"
            );
            let annotations = &manifest["metadata"]["annotations"];
            assert_eq!(
                annotations["oxoflow.io/environment-render"], "wrapper-fallback",
                "{environment}: the fallback must be visible in the artifact"
            );
            assert!(
                annotations.get("oxoflow.io/environment-image").is_none(),
                "{environment}: no image identity may be claimed for a fallback"
            );
        }
    }

    /// Issue #1388: only the image-rendering backend unwraps. An HPC backend
    /// keeps the docker wrapper it has always run natively on the node.
    #[test]
    fn hpc_backends_never_unwrap_a_renderable_container_environment() {
        let plan = environment_plan("docker = \"ubuntu:22.04\"");
        let scheduled = &plan.rules["align"];
        assert!(
            scheduled.container_image.is_some(),
            "precondition: the environment IS renderable"
        );
        for backend in [
            ClusterBackend::Slurm,
            ClusterBackend::Pbs,
            ClusterBackend::Sge,
            ClusterBackend::Lsf,
        ] {
            let exec = ClusterExecutor::new(backend, cluster_config());
            assert!(!exec.renders_container_image(scheduled));
            assert_eq!(
                exec.submitted_cmd(scheduled),
                scheduled.shell_cmd,
                "{backend} must keep the wrapper"
            );
            let script = exec.render_script(scheduled).unwrap();
            assert!(
                script.contains("docker run"),
                "{backend} must render the local docker wrapper: {script}"
            );
        }
    }

    #[test]
    fn parse_job_id_slurm_parsable() {
        assert_eq!(
            parse_job_id(&ClusterBackend::Slurm, "12345\n", "").unwrap(),
            "12345"
        );
        // Issue #1792: `--parsable` with a cluster name prints `<id>;<cluster>`.
        assert_eq!(
            parse_job_id(&ClusterBackend::Slurm, "12345;clusterA\n", "").unwrap(),
            "12345"
        );
        // A semicolon-shaped non-id still errors (no sentence fallback hit).
        assert!(parse_job_id(&ClusterBackend::Slurm, "foo;bar", "").is_err());
    }

    #[test]
    fn parse_job_id_slurm_sentence_fallback() {
        assert_eq!(
            parse_job_id(&ClusterBackend::Slurm, "", "Submitted batch job 67890\n").unwrap(),
            "67890"
        );
    }

    #[test]
    fn parse_job_id_pbs_bare() {
        assert_eq!(
            parse_job_id(&ClusterBackend::Pbs, "777.queue\n", "").unwrap(),
            "777.queue"
        );
    }

    #[test]
    fn parse_job_id_sge_sentence() {
        assert_eq!(
            parse_job_id(
                &ClusterBackend::Sge,
                "Your job 4242 (\"align.sh\") has been submitted\n",
                ""
            )
            .unwrap(),
            "4242"
        );
    }

    #[test]
    fn parse_job_id_lsf_sentence() {
        assert_eq!(
            parse_job_id(
                &ClusterBackend::Lsf,
                "Job <9999> is submitted to queue <normal>.\n",
                ""
            )
            .unwrap(),
            "9999"
        );
    }

    #[test]
    fn parse_job_id_slurm_unparseable_is_error() {
        assert!(parse_job_id(&ClusterBackend::Slurm, "garbage", "also garbage").is_err());
    }

    /// Ledger RB-06: a SubmitJob response (default AWS CLI output) must
    /// yield the BARE job id — the whole JSON document is not a job id and
    /// would corrupt every describe/cancel and array child handle.
    #[test]
    fn parse_job_id_aws_extracts_the_json_job_id() {
        let response = "{\n  \"jobArn\": \"arn:aws:batch:job/abc\",\n  \
                        \"jobId\": \"abc-123\",\n  \"jobName\": \"oxoflow-x\"\n}";
        assert_eq!(
            parse_job_id(&ClusterBackend::AwsBatch, response, "").unwrap(),
            "abc-123"
        );
        // The bare `--query jobId --output text` shape still works.
        assert_eq!(
            parse_job_id(&ClusterBackend::AwsBatch, "abc-123\n", "").unwrap(),
            "abc-123"
        );
    }

    #[test]
    fn parse_status_line_slurm() {
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|RUNNING"),
            Some(("12345".into(), BackendJobStatus::Running))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345_7|COMPLETED"),
            Some(("12345_7".into(), BackendJobStatus::Completed))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|OUT_OF_MEMORY"),
            Some(("12345".into(), BackendJobStatus::Failed))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|CANCELLED"),
            Some(("12345".into(), BackendJobStatus::Cancelled))
        );
        // Compact forms (%t): a hand-written  query must
        // not read live jobs as Unknown (cluster status used to report
        // RUNNING jobs as "finished, or an unknown id").
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|R"),
            Some(("12345".into(), BackendJobStatus::Running))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|PD"),
            Some(("12345".into(), BackendJobStatus::Pending))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|CG"),
            Some(("12345".into(), BackendJobStatus::Running))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|CD"),
            Some(("12345".into(), BackendJobStatus::Completed))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|TO"),
            Some(("12345".into(), BackendJobStatus::Failed))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|CA"),
            Some(("12345".into(), BackendJobStatus::Cancelled))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "12345|WEIRD"),
            Some(("12345".into(), BackendJobStatus::Unknown))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Slurm, "no-pipe-here"),
            None
        );
    }

    #[test]
    fn slurm_array_spec_matches_grouped_row_elements() {
        // Issue #1595: squeue reports a pending array as one grouped row.
        let spec = SlurmArraySpec::parse("131095_[1-2]").unwrap();
        assert!(spec.matches("131095_1"));
        assert!(spec.matches("131095_2"));
        assert!(!spec.matches("131095_3"));
        assert!(!spec.matches("131096_1"));
        assert!(!spec.matches("131095"));

        let spec = SlurmArraySpec::parse("131095_[1-2,5]").unwrap();
        assert!(spec.matches("131095_1"));
        assert!(spec.matches("131095_2"));
        assert!(spec.matches("131095_5"));
        assert!(!spec.matches("131095_3"));

        let spec = SlurmArraySpec::parse("131095_[3]").unwrap();
        assert!(spec.matches("131095_3"));
        assert!(!spec.matches("131095_1"));

        let spec = SlurmArraySpec::parse("131095_[1-5:2]").unwrap();
        assert!(spec.matches("131095_1"));
        assert!(spec.matches("131095_3"));
        assert!(spec.matches("131095_5"));
        assert!(!spec.matches("131095_2"));

        // Ranges match on demand, so a configured `[cluster] max_array_size`
        // above the 1001 default resolves without expanding or capping.
        let spec = SlurmArraySpec::parse("131095_[1-5000]").unwrap();
        assert!(spec.matches("131095_1"));
        assert!(spec.matches("131095_5000"));
        assert!(!spec.matches("131095_5001"));

        assert!(
            SlurmArraySpec::parse("131095_1").is_none(),
            "plain element id"
        );
        assert!(SlurmArraySpec::parse("131095").is_none(), "plain job id");
        assert!(
            SlurmArraySpec::parse("131095_[2-1]").is_none(),
            "descending"
        );
        assert!(SlurmArraySpec::parse("131095_[1:x]").is_none(), "bad step");
        assert!(SlurmArraySpec::parse("131095_[1-").is_none(), "unclosed");
    }

    #[test]
    fn status_report_expands_grouped_slurm_pending_rows() {
        // squeue prints `131095_[1-2]|PENDING`; asking for the element ids
        // must resolve them to Pending, not Unknown (issue #1595).
        let squeue = "131095_[1-2]|PENDING\n";
        assert_eq!(
            status_report(
                &ClusterBackend::Slurm,
                &["131095_1".into(), "131095_2".into(), "131095_3".into()],
                squeue
            ),
            vec![
                ("131095_1".to_string(), BackendJobStatus::Pending),
                ("131095_2".to_string(), BackendJobStatus::Pending),
                ("131095_3".to_string(), BackendJobStatus::Unknown),
            ]
        );
    }

    #[test]
    fn status_report_expands_grouped_slurm_row_above_default_array_size() {
        // A configured `[cluster] max_array_size` above the 1001 default
        // yields grouped rows like `12345_[1-5000]`; they must still resolve.
        let squeue = "12345_[1-5000]|PENDING\n";
        assert_eq!(
            status_report(
                &ClusterBackend::Slurm,
                &["12345_1".into(), "12345_2500".into(), "12345_5000".into()],
                squeue
            ),
            vec![
                ("12345_1".to_string(), BackendJobStatus::Pending),
                ("12345_2500".to_string(), BackendJobStatus::Pending),
                ("12345_5000".to_string(), BackendJobStatus::Pending),
            ]
        );
    }

    #[test]
    fn parse_status_line_pbs() {
        // "Job id  Name  User  Time Use S Queue"
        let line = "777.queue   align.sh   me   0:00:00   R   batch";
        assert_eq!(
            parse_status_line(&ClusterBackend::Pbs, line),
            Some(("777.queue".into(), BackendJobStatus::Running))
        );
        let q_line = "778.queue   align.sh   me   0:00:00   Q   batch";
        assert_eq!(
            parse_status_line(&ClusterBackend::Pbs, q_line),
            Some(("778.queue".into(), BackendJobStatus::Pending))
        );
        // A live array container reports B while its elements run — the
        // job is alive, so it must not count toward blind settlement.
        let b_line = "779.queue   chunk      me   0:00:00   B   batch";
        assert_eq!(
            parse_status_line(&ClusterBackend::Pbs, b_line),
            Some(("779.queue".into(), BackendJobStatus::Running))
        );
    }

    #[test]
    fn parse_status_line_sge() {
        // The bare `qstat` table row (state in field 4) — what the
        // no-arguments `cluster status` listing reads.
        assert_eq!(
            parse_status_line(&ClusterBackend::Sge, "77  0.55500  align  me  r  batch"),
            Some(("77".into(), BackendJobStatus::Running))
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::Sge, "78  0.55500  call  me  qw  batch"),
            Some(("78".into(), BackendJobStatus::Pending))
        );
        // A `qstat -j` job_number line stays (id, unknown); the state pairs
        // up in status_report's positional handling.
        assert_eq!(
            parse_status_line(&ClusterBackend::Sge, "job_number: 99"),
            Some(("99".into(), BackendJobStatus::Unknown))
        );
        // Neither shape.
        assert_eq!(parse_status_line(&ClusterBackend::Sge, "garbage"), None);
    }

    #[test]
    fn parse_status_line_lsf() {
        let line = "12345  me  RUN  batch  1  1  8  Aug 14 12:00";
        assert_eq!(
            parse_status_line(&ClusterBackend::Lsf, line),
            Some(("12345".into(), BackendJobStatus::Running))
        );
        let done = "12345  me  DONE  batch  1  1  8  Aug 14 12:00";
        assert_eq!(
            parse_status_line(&ClusterBackend::Lsf, done),
            Some(("12345".into(), BackendJobStatus::Completed))
        );
        // Suspend states follow IBM's definitions: USUSP suspended the job
        // while it was still pending (never started), PSUSP/SSUSP suspended
        // it after it started, and LSF 10.x merged all three into SUSP —
        // which in practice means "started, then held".
        for (stat, expected) in [
            ("PEND", BackendJobStatus::Pending),
            ("USUSP", BackendJobStatus::Pending),
            ("SSUSP", BackendJobStatus::Running),
            ("PSUSP", BackendJobStatus::Running),
            ("SUSP", BackendJobStatus::Running),
        ] {
            let line = format!("12345  me  {stat}  batch  1  1  8  Aug 14 12:00");
            assert_eq!(
                parse_status_line(&ClusterBackend::Lsf, &line),
                Some(("12345".into(), expected)),
                "{stat}: wrong mapping"
            );
        }
    }

    // ─── cluster-path audit findings ───────────────────────────────────────

    #[test]
    fn status_invocations_match_each_scheduler_cli() {
        // G1: ids went to squeue as separate arguments, which real SLURM
        // rejects — `-j` takes one comma-separated list.
        let ids = ["101".to_string(), "202".to_string()];
        assert_eq!(
            status_invocations(&ClusterBackend::Slurm, &ids, None),
            vec![(
                "squeue",
                vec![
                    "-j".to_string(),
                    "101,202".to_string(),
                    "--noheader".to_string(),
                    "-o".to_string(),
                    "%i|%T".to_string(),
                ]
            )]
        );
        // -x includes history: without it a finished job (esp. array
        // elements) makes the whole by-id listing exit 35.
        assert_eq!(
            status_invocations(&ClusterBackend::Pbs, &ids, None),
            vec![(
                "qstat",
                vec!["-x".to_string(), "101".to_string(), "202".to_string()]
            )]
        );
        // LSF polls with -a so DONE/EXIT rows stay visible; plain bjobs
        // answers only for PEND/RUN jobs and a finished job would vanish.
        assert_eq!(
            status_invocations(&ClusterBackend::Lsf, &ids, None),
            vec![(
                "bjobs",
                vec!["-a".to_string(), "101".to_string(), "202".to_string()]
            )]
        );
        // SGE answers one job per -j.
        assert_eq!(
            status_invocations(&ClusterBackend::Sge, &ids, None),
            vec![
                ("qstat", vec!["-j".to_string(), "101".to_string()]),
                ("qstat", vec!["-j".to_string(), "202".to_string()]),
            ]
        );
        // AWS Batch takes `--jobs` as a list: each id is its own argv
        // entry (a single space-joined argument is one invalid id).
        assert_eq!(
            status_invocations(&ClusterBackend::AwsBatch, &ids, None),
            vec![(
                "aws",
                vec![
                    "batch".to_string(),
                    "describe-jobs".to_string(),
                    "--jobs".to_string(),
                    "101".to_string(),
                    "202".to_string(),
                    "--query".to_string(),
                    AWS_DESCRIBE_JOBS_QUERY.to_string(),
                    "--output".to_string(),
                    "text".to_string(),
                ]
            )]
        );
        // A GCP job id is resolvable only with its location (or a
        // configured gcloud default) — the profile queue supplies it.
        assert_eq!(
            status_invocations(
                &ClusterBackend::GcpBatch,
                &["job-1".to_string()],
                Some("us-central1")
            ),
            vec![(
                "gcloud",
                vec![
                    "batch".to_string(),
                    "jobs".to_string(),
                    "describe".to_string(),
                    "job-1".to_string(),
                    "--location=us-central1".to_string(),
                    "--format=value(name,status.state)".to_string(),
                ]
            )]
        );
        // An engine-owned `{job}:{task}` handle is not a job resource name;
        // describing one would make gcloud fail, so it is not queried.
        assert!(
            status_invocations(
                &ClusterBackend::GcpBatch,
                &["job-1:0".to_string()],
                Some("us-central1")
            )
            .is_empty(),
            "element handles never reach gcloud as job ids"
        );
    }

    #[test]
    fn my_jobs_invocations_scope_to_the_current_user() {
        // std::process::Command does no shell expansion, so `-u $USER` is
        // resolved from the environment at invocation-build time; SGE and
        // LSF answer a bare call for the invoking user.
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .unwrap_or_default();
        assert!(!user.is_empty(), "test environment must have USER/LOGNAME");
        assert_eq!(
            my_jobs_invocations(&ClusterBackend::Slurm, None),
            vec![(
                "squeue",
                vec![
                    "-u".to_string(),
                    user.clone(),
                    "--noheader".to_string(),
                    "-o".to_string(),
                    "%i|%T".to_string(),
                ]
            )]
        );
        assert_eq!(
            my_jobs_invocations(&ClusterBackend::Pbs, None),
            vec![("qstat", vec!["-u".to_string(), user])]
        );
        assert_eq!(
            my_jobs_invocations(&ClusterBackend::Sge, None),
            vec![("qstat", Vec::new())]
        );
        assert_eq!(
            my_jobs_invocations(&ClusterBackend::Lsf, None),
            vec![("bjobs", Vec::new())]
        );
    }

    #[test]
    fn parse_job_listing_reads_rows_and_skips_headers() {
        let squeue = "101|PENDING\n202|RUNNING\n";
        assert_eq!(
            parse_job_listing(&ClusterBackend::Slurm, squeue),
            vec![
                ("101".to_string(), BackendJobStatus::Pending),
                ("202".to_string(), BackendJobStatus::Running),
            ]
        );
        // The qstat header's first field is the literal "Job id" — a
        // non-numeric id, so the header never becomes a job row.
        let qstat = "Job id      Name    User  Time Use S Queue\n\
                      404.queue   align   me    0:00   R batch\n\
                      405.queue   call    me    0:00   Q batch\n";
        assert_eq!(
            parse_job_listing(&ClusterBackend::Pbs, qstat),
            vec![
                ("404.queue".to_string(), BackendJobStatus::Running),
                ("405.queue".to_string(), BackendJobStatus::Pending),
            ]
        );
        // SGE's bare `qstat` table puts the state in field 4, like PBS.
        let qstat_sge = "job-ID  prior   name       user         state\n\
                         77      0.55500 align      me           r\n\
                         78      0.55500 call       me           qw\n";
        assert_eq!(
            parse_job_listing(&ClusterBackend::Sge, qstat_sge),
            vec![
                ("77".to_string(), BackendJobStatus::Running),
                ("78".to_string(), BackendJobStatus::Pending),
            ]
        );
        // And a `qstat -j` pairing stays unknown-per-number as before — the
        // table arm must not swallow it.
        assert_eq!(
            parse_job_listing(&ClusterBackend::Sge, "job_number: 99\n"),
            vec![("99".to_string(), BackendJobStatus::Unknown)]
        );
        let bjobs = "JOBID   USER    STAT  QUEUE\n\
                     12345   me      RUN   normal\n";
        assert_eq!(
            parse_job_listing(&ClusterBackend::Lsf, bjobs),
            vec![("12345".to_string(), BackendJobStatus::Running)]
        );
    }

    #[test]
    fn status_report_answers_every_requested_id() {
        // G2: the scheduler's own table came back raw. Parsed per request, a
        // job that already left the queue reads as unknown rather than
        // disappearing, and the qstat header row never becomes a job.
        let squeue = "202|RUNNING\n303|COMPLETED\n";
        assert_eq!(
            status_report(
                &ClusterBackend::Slurm,
                &["101".into(), "202".into()],
                squeue
            ),
            vec![
                ("101".to_string(), BackendJobStatus::Unknown),
                ("202".to_string(), BackendJobStatus::Running),
            ]
        );
        // A qstat header row parses to a bogus id; it must not be reported.
        let qstat = "Job id      Name    User  Time Use S Queue\n\
                      404.queue   align   me    0:00   R batch\n";
        assert_eq!(
            status_report(&ClusterBackend::Pbs, &["404.queue".to_string()], qstat),
            vec![("404.queue".to_string(), BackendJobStatus::Running)]
        );
    }

    #[test]
    fn finish_script_pins_the_working_directory_per_backend() {
        // G9: no script ever said where it runs. PBS starts jobs in $HOME and
        // SGE in a queue-configured directory, so relative outputs landed
        // outside the run directory.
        let cases = [
            (ClusterBackend::Slurm, "#SBATCH --chdir='/wf'"),
            // OpenPBS qsub has NO working-directory option (no -d — that is
            // Torque; no -w — that is PBS Pro), so the pin happens in the
            // script body (found live, issue #356).
            (ClusterBackend::Pbs, "cd '/wf' || exit 1"),
            (ClusterBackend::Sge, "#$ -wd '/wf'"),
            (ClusterBackend::Lsf, "#BSUB -cwd '/wf'"),
        ];
        for (backend, pin) in cases {
            let script = finish_script("#!/bin/bash\nset -e\ntrue\n", &backend, Path::new("/wf"));
            assert_eq!(
                script,
                format!("#!/bin/bash\n{pin}\nset -e\ntrue\n"),
                "{backend}: the working directory must be pinned"
            );
        }
    }

    #[test]
    fn array_element_ids_match_each_scheduler() {
        let exec = |backend| ClusterExecutor::new(backend, cluster_config());
        // SLURM composes `{base}_{index}` (squeue lists elements that way).
        assert_eq!(
            exec(ClusterBackend::Slurm).array_element_id("123", 2),
            "123_2"
        );
        // OpenPBS echoes the array as `38[]` and addresses elements `38[1]`.
        assert_eq!(
            exec(ClusterBackend::Pbs).array_element_id("38[].pbs-master", 1),
            "38[1].pbs-master"
        );
        // LSF echoes the bare array id and addresses elements `44[2]`.
        assert_eq!(exec(ClusterBackend::Lsf).array_element_id("44", 2), "44[2]");
        // AWS Batch child jobs are real ids with a zero-based array index.
        assert_eq!(
            exec(ClusterBackend::AwsBatch).array_element_id("abc-123", 2),
            "abc-123:1"
        );
        // GCP Batch tasks are zero-based; the engine-owned `{job}:{task}`
        // handle is resolved through `gcloud batch tasks list`.
        assert_eq!(
            exec(ClusterBackend::GcpBatch).array_element_id("oxoflow-array-qc-7", 3),
            "oxoflow-array-qc-7:2"
        );
    }

    /// Write an executable scheduler shim (`kubectl`, `aws`, `gcloud`)
    /// into `dir` so `ClusterExecutor::with_scheduler_dir` resolves it
    /// without touching the real CLIs (ledger RB-06 wire tests).
    #[cfg(unix)]
    fn write_scheduler_shim(dir: &Path, program: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(program);
        std::fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Issue #1643: real `sacct` pads columns unless `--parsable2` is passed,
    /// which collapses blank cells and shifts `Start`/`Submit`. Pin the flag
    /// (with the default header) on the actual accounting invocation.
    #[tokio::test]
    #[cfg(unix)]
    async fn slurm_accounting_query_requests_parsable2_with_header() {
        let bin = tempfile::tempdir().unwrap();
        let args_log = bin.path().join("args");
        write_scheduler_shim(
            bin.path(),
            "sacct",
            &format!(
                "printf '%s\\n' \"$@\" > {log}\n\
                 echo 'JobID|State|ExitCode|Elapsed|ElapsedRaw|MaxRSS|TotalCPU|Submit|Start|AllocCPUS|NNodes|AveDiskRead|AveDiskWrite'\n\
                 echo '12345|COMPLETED|0:0|00:00:02|2|||2026-12-19T01:13:06|2026-12-19T01:13:21|1|1||'",
                log = args_log.display()
            ),
        );
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());

        let logs = exec.logs("12345").await.unwrap();
        let args: Vec<String> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert!(
            args.contains(&"--parsable2".to_string()),
            "sacct must request parsable2 output: {args:?}"
        );
        assert!(
            !args.contains(&"--noheader".to_string()) && !args.contains(&"-n".to_string()),
            "the header row stays: {args:?}"
        );
        let rec = parse_accounting(&ClusterBackend::Slurm, &logs).expect("terminal record");
        let resources = rec.resources.as_ref().expect("resource usage");
        assert_eq!(resources.scheduler_wait_secs, Some(15));
    }

    /// Issue #1788: the driver poller and `cluster status` must send the
    /// SAME by-id listing invocation for PBS and LSF (`qstat -x`,
    /// `bjobs -a`) — one shared table so they cannot drift.
    #[test]
    fn poll_invocation_matches_status_invocations() {
        let ids = ["101".to_string(), "202".to_string()];
        for backend in [ClusterBackend::Pbs, ClusterBackend::Lsf] {
            let poll = poll_invocation(&backend, &ids).expect("PBS/LSF have a poll invocation");
            assert_eq!(
                vec![poll],
                status_invocations(&backend, &ids, None),
                "{backend}: poller and cluster status invocations drifted"
            );
        }
        assert_eq!(
            poll_invocation(&ClusterBackend::Pbs, &ids).unwrap().0,
            "qstat"
        );
        assert_eq!(
            poll_invocation(&ClusterBackend::Pbs, &ids).unwrap().1[0],
            "-x"
        );
        assert_eq!(
            poll_invocation(&ClusterBackend::Lsf, &ids).unwrap().0,
            "bjobs"
        );
        assert_eq!(
            poll_invocation(&ClusterBackend::Lsf, &ids).unwrap().1[0],
            "-a"
        );
        for backend in [
            ClusterBackend::Slurm,
            ClusterBackend::Sge,
            ClusterBackend::Kubernetes,
            ClusterBackend::AwsBatch,
            ClusterBackend::GcpBatch,
            ClusterBackend::TencentBatch,
        ] {
            assert!(
                poll_invocation(&backend, &ids).is_none(),
                "{backend} does not use the single-call listing shape"
            );
        }
    }

    /// Issue #1788: a PBS poll where one element already finished makes
    /// `qstat` exit non-zero (35) while still printing the live rows on
    /// stdout. The poller must return the live id, and pass `-x`.
    #[tokio::test]
    #[cfg(unix)]
    async fn pbs_poll_reads_rows_from_a_nonzero_qstat_exit() {
        let bin = tempfile::tempdir().unwrap();
        let args_log = bin.path().join("qstat.args");
        write_scheduler_shim(
            bin.path(),
            "qstat",
            &format!(
                "printf '%s\\n' \"$@\" > {log}\n\
                 echo 'Job id   Name  User  Time Use  S  Queue'\n\
                 echo '102      align u     00:00:01  R  compute'\n\
                 echo 'qstat: Unknown Job Id Error (Job 101)' >&2\n\
                 exit 35",
                log = args_log.display()
            ),
        );
        let mut config = cluster_config();
        config.backend = ClusterBackend::Pbs;
        let exec = ClusterExecutor::new(ClusterBackend::Pbs, config)
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&["101".to_string(), "102".to_string()])
            .await
            .unwrap();
        assert_eq!(
            statuses.get("102"),
            Some(&BackendJobStatus::Running),
            "the live row must survive the non-zero exit: {statuses:?}"
        );
        assert!(
            !statuses.contains_key("101"),
            "the finished id stays absent for accounting: {statuses:?}"
        );
        let args: Vec<String> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(
            args,
            vec!["-x", "101", "102"],
            "poll must pass -x: {args:?}"
        );
    }

    /// Issue #1788: the LSF counterpart — `bjobs` exits 1 when one id is
    /// unknown but still prints the live rows; the poll must pass `-a`.
    #[tokio::test]
    #[cfg(unix)]
    async fn lsf_poll_reads_rows_from_a_nonzero_bjobs_exit() {
        let bin = tempfile::tempdir().unwrap();
        let args_log = bin.path().join("bjobs.args");
        write_scheduler_shim(
            bin.path(),
            "bjobs",
            &format!(
                "printf '%s\\n' \"$@\" > {log}\n\
                 echo 'JOBID USER STAT QUEUE FROM_HOST EXEC_HOST JOB_NAME SUBMIT_TIME'\n\
                 echo '102   u    RUN  compute host1 host1 align Dec 27 10:00'\n\
                 echo 'Job <101> is not found' >&2\n\
                 exit 1",
                log = args_log.display()
            ),
        );
        let mut config = cluster_config();
        config.backend = ClusterBackend::Lsf;
        let exec = ClusterExecutor::new(ClusterBackend::Lsf, config)
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&["101".to_string(), "102".to_string()])
            .await
            .unwrap();
        assert_eq!(
            statuses.get("102"),
            Some(&BackendJobStatus::Running),
            "the live row must survive the non-zero exit: {statuses:?}"
        );
        let args: Vec<String> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(
            args,
            vec!["-a", "101", "102"],
            "poll must pass -a: {args:?}"
        );
    }

    /// Issue #1788 control: a non-zero listing with NO parseable rows is an
    /// absent answer (warn-and-continue), not a driver error.
    #[tokio::test]
    #[cfg(unix)]
    async fn pbs_poll_nonzero_without_rows_returns_empty() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "qstat",
            "echo 'qstat: Unknown Job Id Error' >&2\nexit 35",
        );
        let mut config = cluster_config();
        config.backend = ClusterBackend::Pbs;
        let exec = ClusterExecutor::new(ClusterBackend::Pbs, config)
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec.poll(&["101".to_string()]).await.unwrap();
        assert!(statuses.is_empty(), "no rows => empty map: {statuses:?}");

        // Spawn failure (missing binary) is also the absent answer.
        let mut config = cluster_config();
        config.backend = ClusterBackend::Pbs;
        let exec = ClusterExecutor::new(ClusterBackend::Pbs, config)
            .with_scheduler_dir(bin.path().join("nonexistent"));
        let statuses = exec.poll(&["101".to_string()]).await.unwrap();
        assert!(
            statuses.is_empty(),
            "spawn error => empty map: {statuses:?}"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn slurm_poll_expands_grouped_pending_array_rows() {
        // Issue #1595: squeue reports a queued array as `131095_[1-2]`; the
        // poller must answer the per-element ids as Pending so the driver
        // keeps waiting instead of blind-settling them FAILED.
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(bin.path(), "squeue", "echo '131095_[1-2]|PENDING'");
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&["131095_1".to_string(), "131095_2".to_string()])
            .await
            .unwrap();
        assert_eq!(
            statuses.get("131095_1"),
            Some(&BackendJobStatus::Pending),
            "element 1 of the grouped row is Pending: {statuses:?}"
        );
        assert_eq!(
            statuses.get("131095_2"),
            Some(&BackendJobStatus::Pending),
            "element 2 of the grouped row is Pending: {statuses:?}"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn slurm_poll_filters_grouped_row_to_requested_ids() {
        // Issue #1595 review: a grouped row must answer only the ids the
        // caller requested — unrequested elements and the raw grouped handle
        // must not leak into the poll result. A range above the 1001 default
        // resolves on demand for a configured larger `max_array_size`.
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(bin.path(), "squeue", "echo '131095_[1-5000]|PENDING'");
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&["131095_1".to_string(), "131095_5000".to_string()])
            .await
            .unwrap();
        assert_eq!(
            statuses,
            HashMap::from([
                ("131095_1".to_string(), BackendJobStatus::Pending),
                ("131095_5000".to_string(), BackendJobStatus::Pending),
            ]),
            "only the requested element ids are reported: {statuses:?}"
        );
    }

    /// Ledger RB-06: a Kubernetes Indexed Job's completedIndexes /
    /// failedIndexes status is settled per element — one element failing
    /// does not turn its successful siblings into failures. The single
    /// base probe is what makes this per-element evidence, not a copy.
    #[tokio::test]
    #[cfg(unix)]
    async fn kubernetes_indexed_elements_report_independent_statuses() {
        let runs = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let calls = runs.path().join("calls");
        write_scheduler_shim(
            bin.path(),
            "kubectl",
            &format!(
                "printf '%s\\n' \"$@\" >> {calls}\n\
                     if [ \"$1\" = get ] && [ \"$2\" = job ]; then\n\
                     echo '1|1|2|0|1|'\n\
                     fi\n\
                     exit 0",
                calls = calls.display()
            ),
        );
        let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&["arr_1".to_string(), "arr_2".to_string()])
            .await
            .unwrap();
        assert_eq!(
            statuses.get("arr_1"),
            Some(&BackendJobStatus::Completed),
            "completion index 0 is recorded completed: {statuses:?}"
        );
        assert_eq!(
            statuses.get("arr_2"),
            Some(&BackendJobStatus::Failed),
            "completion index 1 is recorded failed: {statuses:?}"
        );
        // Both verdicts come from ONE probe of the base Job, and it asks
        // for the per-index fields.
        let calls = std::fs::read_to_string(&calls).unwrap();
        let probes: Vec<&str> = calls
            .lines()
            .filter(|l| l.contains("jsonpath={.status.succeeded}"))
            .collect();
        assert_eq!(
            probes.len(),
            1,
            "both elements resolve from ONE base-Job probe: {calls}"
        );
        assert!(
            calls.contains("completedIndexes"),
            "the probe must read the per-index status: {calls}"
        );
    }

    /// Ledger RB-06: when a cluster does not publish failedIndexes, the
    /// failed element cannot be identified — it must be Unknown, never a
    /// fabricated failure pinned on an arbitrary index.
    #[tokio::test]
    #[cfg(unix)]
    async fn kubernetes_missing_failed_indexes_are_unknown_not_guessed() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "kubectl",
            "if [ \"$1\" = get ] && [ \"$2\" = job ]; then echo '0|1|2|||'; fi\nexit 0",
        );
        let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&["arr_1".to_string(), "arr_2".to_string()])
            .await
            .unwrap();
        assert_eq!(
            statuses.get("arr_1"),
            Some(&BackendJobStatus::Unknown),
            "missing failedIndexes must not call element 1 failed: {statuses:?}"
        );
        assert_eq!(statuses.get("arr_2"), Some(&BackendJobStatus::Unknown));
    }

    /// A dead Indexed Job must not hold the driver hostage: with
    /// `backoffLimit: 0` and `parallelism` < count, one pod failure
    /// terminally fails the Job and the controller never creates the
    /// remaining pods, so their indexes appear in NEITHER status list.
    /// The probe reads the Job's terminal condition and settles those
    /// indexes as Failed — a `Running` verdict resets the driver's
    /// blind-settlement guard and real cluster runs have no poll budget.
    #[tokio::test]
    #[cfg(unix)]
    async fn kubernetes_dead_job_settles_its_unrecorded_elements() {
        let bin = tempfile::tempdir().unwrap();
        // Element 1 completed, element 2 failed, elements 3 and 4 never
        // started; the Job carries its terminal Failed condition.
        write_scheduler_shim(
            bin.path(),
            "kubectl",
            "if [ \"$1\" = get ] && [ \"$2\" = job ]; then echo '1|1|4|0|1|Failed'; fi\nexit 0",
        );
        let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&[
                "arr_1".to_string(),
                "arr_2".to_string(),
                "arr_3".to_string(),
                "arr_4".to_string(),
            ])
            .await
            .unwrap();
        assert_eq!(statuses.get("arr_1"), Some(&BackendJobStatus::Completed));
        assert_eq!(statuses.get("arr_2"), Some(&BackendJobStatus::Failed));
        assert_eq!(
            statuses.get("arr_3"),
            Some(&BackendJobStatus::Failed),
            "an unstarted element on a dead Job must settle, not report Running forever: {statuses:?}"
        );
        assert_eq!(statuses.get("arr_4"), Some(&BackendJobStatus::Failed));
    }

    /// Ledger RB-06: Kubernetes omits zero-valued counters, so they print
    /// as EMPTY fields. The fixture feeds the OLD space-delimited shape the
    /// pre-fix parser read — `succeeded` absent, `spec.completions` = 3 —
    /// so the old `split_whitespace()` column walk shifted `spec.completions`
    /// into the `succeeded` slot and fabricated success for a just-created
    /// Job. Fail-first: pre-fix this reads Completed; post-fix the pipe
    /// parser sees fewer than three cells and keeps the Job in flight.
    #[tokio::test]
    #[cfg(unix)]
    async fn kubernetes_unset_counters_do_not_shift_columns() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "kubectl",
            "if [ \"$1\" = get ] && [ \"$2\" = job ]; then echo ' 3'; fi\nexit 0",
        );
        let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec.poll(&["single-job".to_string()]).await.unwrap();
        assert_ne!(
            statuses.get("single-job"),
            Some(&BackendJobStatus::Completed),
            "an absent succeeded counter must not shift spec.completions into it \
             and fabricate success: {statuses:?}"
        );
        assert!(
            !statuses.contains_key("single-job"),
            "with no pipe cells the answer is not a status — the Job stays in flight: {statuses:?}"
        );
    }

    /// Ledger RB-06: an empty status answer is not a verdict — the job
    /// stays in flight (Unknown) instead of being fabricated as Running.
    #[tokio::test]
    #[cfg(unix)]
    async fn kubernetes_empty_status_answer_stays_unknown() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "kubectl",
            "if [ \"$1\" = get ] && [ \"$2\" = job ]; then echo ''; fi\nexit 0",
        );
        let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec.poll(&["single-job".to_string()]).await.unwrap();
        assert!(
            !statuses.contains_key("single-job"),
            "an empty status answer must stay absent (Unknown): {statuses:?}"
        );
    }

    /// Ledger RB-06: AWS Batch array elements are real child job ids and
    /// settle on their own rows. The `--jobs` list is passed as separate
    /// argv entries (one space-joined argument is a single invalid id).
    #[tokio::test]
    #[cfg(unix)]
    async fn aws_batch_child_jobs_report_independent_statuses() {
        let runs = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let args_log = runs.path().join("args");
        write_scheduler_shim(
            bin.path(),
            "aws",
            &format!(
                "printf '%s\\n' \"$@\" >> {args_log}\n\
                 echo 'arr:0|SUCCEEDED'\n\
                 echo 'arr:1|FAILED'\n\
                 exit 0",
                args_log = args_log.display()
            ),
        );
        let exec = ClusterExecutor::new(ClusterBackend::AwsBatch, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&["arr:0".to_string(), "arr:1".to_string()])
            .await
            .unwrap();
        assert_eq!(statuses.get("arr:0"), Some(&BackendJobStatus::Completed));
        assert_eq!(statuses.get("arr:1"), Some(&BackendJobStatus::Failed));
        let argv: Vec<String> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        let jobs_at = argv.iter().position(|a| a == "--jobs").unwrap();
        assert_eq!(
            &argv[jobs_at + 1..jobs_at + 3],
            &["arr:0".to_string(), "arr:1".to_string()],
            "each job id is its own argv entry: {argv:?}"
        );
    }

    /// The `--jobs` groups of one `aws` argv log, in call order. Shared by
    /// the wire tests that pin the DescribeJobs chunking contract.
    #[cfg(unix)]
    fn aws_jobs_groups(argv: &[String]) -> Vec<Vec<String>> {
        let mut groups = Vec::new();
        let mut i = 0;
        while i < argv.len() {
            if argv[i] == "--jobs" {
                let mut group = Vec::new();
                i += 1;
                while i < argv.len() && argv[i] != "--query" {
                    group.push(argv[i].clone());
                    i += 1;
                }
                groups.push(group);
            } else {
                i += 1;
            }
        }
        groups
    }

    /// Review of #1222 (ledger RB-06): `DescribeJobs` rejects a `--jobs`
    /// list over 100 ids outright, and the driver can legitimately hold
    /// 101+ elements in flight (`max_submitted` has no 100 ceiling and
    /// every element is its own child id). The poller must split the list
    /// into ≤100-id calls and merge the answers — one oversized call would
    /// fail, warn "treating ids as absent", and (AWS having no accounting
    /// store) leave every element to blind-settle as Failed despite
    /// AWS-side success.
    #[tokio::test]
    #[cfg(unix)]
    async fn aws_batch_poll_chunks_past_the_describe_jobs_100_id_cap() {
        const IDS: usize = 150; // two calls: 100 + 50
        let runs = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let args_log = runs.path().join("args");
        // Answer every id the call asked for, so merged results must cover
        // all 150 ids.
        write_scheduler_shim(
            bin.path(),
            "aws",
            &format!(
                "printf '%s\\n' \"$@\" >> {args_log}\n\
                 mode=0\n\
                 for a in \"$@\"; do\n\
                 if [ \"$a\" = \"--jobs\" ]; then mode=1; continue; fi\n\
                 if [ \"$a\" = \"--query\" ]; then mode=0; continue; fi\n\
                 if [ \"$mode\" = 1 ]; then echo \"$a|SUCCEEDED\"; fi\n\
                 done\n\
                 exit 0",
                args_log = args_log.display()
            ),
        );
        let exec = ClusterExecutor::new(ClusterBackend::AwsBatch, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let ids: Vec<String> = (0..IDS).map(|i| format!("elem:{i}")).collect();
        let statuses = exec.poll(&ids).await.unwrap();
        assert_eq!(
            statuses.len(),
            IDS,
            "every id must resolve across the merged chunk answers"
        );
        for id in &ids {
            assert_eq!(
                statuses.get(id),
                Some(&BackendJobStatus::Completed),
                "{id} must settle on its own row despite the chunking"
            );
        }
        let argv: Vec<String> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        // The poller must ask for the quoted-raw-string row query on every
        // describe call — the old `join(|,…)` was a JMESPath syntax error.
        let query_positions: Vec<usize> = argv
            .iter()
            .enumerate()
            .filter(|(_, a)| *a == "--query")
            .map(|(i, _)| i)
            .collect();
        assert_eq!(
            query_positions.len(),
            2,
            "one --query per describe call: {argv:?}"
        );
        for pos in query_positions {
            assert_eq!(
                argv[pos + 1],
                AWS_DESCRIBE_JOBS_QUERY,
                "the poll query must be the quoted row query: {argv:?}"
            );
        }
        let groups = aws_jobs_groups(&argv);
        assert_eq!(
            groups.len(),
            2,
            "150 ids must split into two describe calls: {groups:?}"
        );
        assert_eq!(groups[0].len(), AWS_DESCRIBE_JOBS_MAX_IDS);
        assert_eq!(groups[1].len(), IDS - AWS_DESCRIBE_JOBS_MAX_IDS);
        for group in &groups {
            assert!(
                group.len() <= AWS_DESCRIBE_JOBS_MAX_IDS,
                "no describe call may exceed the 100-id cap: {}",
                group.len()
            );
        }
    }

    /// The standalone `cluster status` command builds its invocations from
    /// the same id list — the chunking contract must hold there too.
    #[test]
    fn aws_status_invocations_chunk_past_the_describe_jobs_cap() {
        let ids: Vec<String> = (0..AWS_DESCRIBE_JOBS_MAX_IDS + 1)
            .map(|i| format!("elem:{i}"))
            .collect();
        let invocations = status_invocations(&ClusterBackend::AwsBatch, &ids, None);
        assert_eq!(
            invocations.len(),
            2,
            "101 ids must produce two describe calls: {}",
            invocations.len()
        );
        let (program, first) = &invocations[0];
        assert_eq!(*program, "aws");
        let groups: Vec<Vec<String>> = aws_jobs_groups(first);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), AWS_DESCRIBE_JOBS_MAX_IDS);
        let (_, second) = &invocations[1];
        let groups: Vec<Vec<String>> = aws_jobs_groups(second);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 1, "the remainder id rides its own call");
    }

    /// Ledger RB-06: GCP Batch array elements resolve through the job's
    /// task list, one status per task index.
    #[tokio::test]
    #[cfg(unix)]
    async fn gcp_batch_tasks_report_independent_statuses() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "gcloud",
            "echo 'projects/p/locations/l/jobs/arr/taskGroups/group0/tasks/0\tSUCCEEDED'\n\
             echo 'projects/p/locations/l/jobs/arr/taskGroups/group0/tasks/1\tFAILED'\n\
             exit 0",
        );
        let exec = ClusterExecutor::new(ClusterBackend::GcpBatch, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&["arr:0".to_string(), "arr:1".to_string()])
            .await
            .unwrap();
        assert_eq!(statuses.get("arr:0"), Some(&BackendJobStatus::Completed));
        assert_eq!(statuses.get("arr:1"), Some(&BackendJobStatus::Failed));
    }

    /// Ledger RB-06: `aws batch submit-job` must return the BARE job id —
    /// it is the handle the driver keys tracking on and the array child
    /// ids `{id}:{n}` extend. The CLI is asked for exactly that shape.
    #[tokio::test]
    #[cfg(unix)]
    async fn aws_batch_submit_returns_the_bare_job_id() {
        let runs = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let args_log = runs.path().join("args");
        write_scheduler_shim(
            bin.path(),
            "aws",
            &format!(
                "printf '%s\\n' \"$@\" >> {}\necho 'abc-123'\nexit 0",
                args_log.display()
            ),
        );
        let spec = runs.path().join("job.json");
        std::fs::write(&spec, "{}").unwrap();
        let exec = ClusterExecutor::new(ClusterBackend::AwsBatch, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let id = exec.submit(&spec).await.unwrap();
        assert_eq!(id, "abc-123");
        let argv = std::fs::read_to_string(&args_log).unwrap();
        assert!(
            argv.contains("--query\njobId\n--output\ntext"),
            "the submit must ask for the bare id, not the response JSON: {argv:?}"
        );
    }

    /// Ledger RB-06: `gcloud batch jobs submit <id>` prints the submitted
    /// Job resource, not the id; `submit` must return the minted id it
    /// passed positionally, or every describe/cancel and per-element task
    /// handle is keyed on YAML. The argv must also match gcloud's real
    /// grammar: `<id>` positional, `--config <plain path>` (no `file://`),
    /// `--location` from the profile queue.
    #[tokio::test]
    #[cfg(unix)]
    async fn gcp_batch_submit_returns_the_minted_job_id() {
        let runs = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let args_log = runs.path().join("args");
        write_scheduler_shim(
            bin.path(),
            "gcloud",
            &format!(
                "printf '%s\\n' \"$@\" >> {}\n\
                 printf 'name: projects/p/locations/l/jobs/whatever\\nstatus:\\n  state: QUEUED\\n'\n\
                 exit 0",
                args_log.display()
            ),
        );
        let job_dir = runs.path().join("jobs/trim");
        std::fs::create_dir_all(&job_dir).unwrap();
        let spec = job_dir.join("job.json");
        std::fs::write(&spec, "{}").unwrap();
        let mut config = cluster_config();
        config.queue = Some("us-central1".into());
        let exec = ClusterExecutor::new(ClusterBackend::GcpBatch, config)
            .with_scheduler_dir(bin.path().to_path_buf());
        let id = exec.submit(&spec).await.unwrap();
        assert!(id.starts_with("oxoflow-trim-"), "minted id expected: {id}");
        assert!(
            !id.contains('\n') && !id.contains("status:"),
            "the job resource must never become the job id: {id}"
        );
        let argv: Vec<String> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(argv[..3], ["batch", "jobs", "submit"], "{argv:?}");
        assert_eq!(
            argv[3], id,
            "the minted id is the positional JOB argument: {argv:?}"
        );
        let config_at = argv.iter().position(|a| a == "--config").unwrap();
        assert_eq!(
            argv[config_at + 1],
            spec.to_string_lossy(),
            "gcloud --config takes the plain manifest path: {argv:?}"
        );
        assert!(
            !argv.iter().any(|a| a.starts_with("file://")),
            "gcloud has no file:// scheme for --config: {argv:?}"
        );
        assert!(
            argv.contains(&"--location=us-central1".to_string()),
            "the profile queue names the GCP location: {argv:?}"
        );
    }

    /// An array chunk's script lives at `jobs/<template>/chunk-N/job.sh`;
    /// using only the immediate parent named every chunk `chunk-1` and
    /// collided across rules. The minted id must carry the template too.
    #[tokio::test]
    #[cfg(unix)]
    async fn gcp_batch_array_chunk_ids_name_the_template() {
        let runs = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(bin.path(), "gcloud", "exit 0");
        let chunk_dir = runs.path().join("jobs/trim/chunk-1");
        std::fs::create_dir_all(&chunk_dir).unwrap();
        let spec = chunk_dir.join("job.sh");
        std::fs::write(&spec, "{}").unwrap();
        let exec = ClusterExecutor::new(ClusterBackend::GcpBatch, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let id = exec.submit(&spec).await.unwrap();
        assert!(
            id.starts_with("oxoflow-trim-chunk-1-"),
            "the array chunk id must name the template: {id}"
        );
        assert!(id.len() <= 63, "GCP job ids cap at 63 chars: {id}");
    }

    /// Ledger RB-06: an empty / unrecognised `gcloud` state is Unknown,
    /// never Pending (which polls forever) and never success.
    #[tokio::test]
    #[cfg(unix)]
    async fn gcp_batch_missing_state_is_unknown_not_pending() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "gcloud",
            "if [ \"$1\" = batch ] && [ \"$2\" = jobs ]; then echo 'SOMETHING_NEW'; fi\nexit 0",
        );
        let exec = ClusterExecutor::new(ClusterBackend::GcpBatch, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec.poll(&["solo-job".to_string()]).await.unwrap();
        assert_eq!(
            statuses.get("solo-job"),
            Some(&BackendJobStatus::Unknown),
            "an unrecognised state is missing data, not a live job: {statuses:?}"
        );
    }

    /// job.proto's JobStatus.State enum is the vendor truth for every
    /// terminal/live verdict; CANCELLED is a first-class state and must
    /// settle as Cancelled (not rewritten as a generic failure), while a
    /// deleted job can no longer progress and settles.
    #[tokio::test]
    #[cfg(unix)]
    async fn gcp_batch_job_states_map_to_engine_verdicts() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(bin.path(), "gcloud", "echo \"$GCP_STATE\"");
        let cases = [
            ("QUEUED", BackendJobStatus::Pending),
            ("SCHEDULED", BackendJobStatus::Pending),
            ("RUNNING", BackendJobStatus::Running),
            ("CANCELLATION_IN_PROGRESS", BackendJobStatus::Running),
            ("SUCCEEDED", BackendJobStatus::Completed),
            ("FAILED", BackendJobStatus::Failed),
            ("DELETION_IN_PROGRESS", BackendJobStatus::Failed),
            ("CANCELLED", BackendJobStatus::Cancelled),
            ("SOMETHING_NEW", BackendJobStatus::Unknown),
        ];
        for (state, expected) in cases {
            let exec = ClusterExecutor::new(ClusterBackend::GcpBatch, cluster_config())
                .with_scheduler_dir(bin.path().to_path_buf())
                .with_env("GCP_STATE", state);
            let statuses = exec.poll(&["solo-job".to_string()]).await.unwrap();
            assert_eq!(
                statuses.get("solo-job"),
                Some(&expected),
                "state {state} must map to {expected:?}: {statuses:?}"
            );
        }
    }

    /// tccli prints the API response BODY (`{"JobId": …}`): its action
    /// caller unwraps the HTTP layer's `{"Response": …}` envelope before
    /// formatting. Both shapes parse; the unwrapped body is what a real
    /// CLI returns.
    #[test]
    fn tencent_replies_parse_with_or_without_the_api_envelope() {
        let body = r#"{"JobId":"job-4yn0we13","RequestId":"r"}"#;
        assert_eq!(
            parse_job_id(&ClusterBackend::TencentBatch, body, "").unwrap(),
            "job-4yn0we13"
        );
        let wrapped = r#"{"Response":{"JobId":"job-4yn0we13","RequestId":"r"}}"#;
        assert_eq!(
            parse_job_id(&ClusterBackend::TencentBatch, wrapped, "").unwrap(),
            "job-4yn0we13"
        );
        assert!(
            parse_job_id(&ClusterBackend::TencentBatch, "not json", "").is_err(),
            "a non-reply must never become a job id"
        );
    }

    /// api.json's JobState enum: SUBMITTED, PENDING, RUNNABLE, STARTING,
    /// RUNNING, SUCCEED, FAILED, FAILED_INTERRUPTED. Every member is mapped,
    /// an unknown value is Unknown, and the reply parses in both shapes.
    #[test]
    fn tencent_job_states_cover_every_documented_jobstate() {
        let body = r#"{"JobSet":[
            {"JobId":"j1","JobState":"SUBMITTED"},
            {"JobId":"j2","JobState":"PENDING"},
            {"JobId":"j3","JobState":"RUNNABLE"},
            {"JobId":"j4","JobState":"STARTING"},
            {"JobId":"j5","JobState":"RUNNING"},
            {"JobId":"j6","JobState":"SUCCEED"},
            {"JobId":"j7","JobState":"FAILED"},
            {"JobId":"j8","JobState":"FAILED_INTERRUPTED"},
            {"JobId":"j9","JobState":"SOMETHING_NEW"}
        ]}"#;
        let states = parse_tencent_job_states(body);
        let expected = [
            ("j1", BackendJobStatus::Pending),
            ("j2", BackendJobStatus::Pending),
            ("j3", BackendJobStatus::Pending),
            ("j4", BackendJobStatus::Running),
            ("j5", BackendJobStatus::Running),
            ("j6", BackendJobStatus::Completed),
            ("j7", BackendJobStatus::Failed),
            ("j8", BackendJobStatus::Failed),
            ("j9", BackendJobStatus::Unknown),
        ];
        for (id, status) in expected {
            assert_eq!(states.get(id), Some(&status), "{id} in {states:?}");
        }
        let wrapped = format!(r#"{{"Response":{body}}}"#);
        assert_eq!(parse_tencent_job_states(&wrapped), states);
        assert!(
            parse_tencent_job_states("garbage").is_empty(),
            "malformed output is missing data, never a verdict"
        );
    }

    /// The standalone `cluster status <ids>` path must talk to
    /// `DescribeJobs` (one JSON call per ≤100 ids, region derived from the
    /// zone) instead of answering every id Unknown.
    #[test]
    fn tencent_status_invocations_chunk_and_scope_the_region() {
        let ids: Vec<String> = (0..TENCENT_DESCRIBE_JOBS_MAX_IDS + 1)
            .map(|i| format!("job-{i}"))
            .collect();
        let invocations =
            status_invocations(&ClusterBackend::TencentBatch, &ids, Some("ap-shanghai-5"));
        assert_eq!(invocations.len(), 2, "101 ids → two DescribeJobs calls");
        let (program, args) = &invocations[0];
        assert_eq!(*program, "tccli");
        assert_eq!(args[..2], ["batch", "DescribeJobs"], "{args:?}");
        let ids_at = args.iter().position(|a| a == "--JobIds").unwrap();
        let payload: Vec<String> = serde_json::from_str(&args[ids_at + 1]).unwrap();
        assert_eq!(payload.len(), TENCENT_DESCRIBE_JOBS_MAX_IDS);
        assert!(args.contains(&"--region".to_string()));
        assert!(args.contains(&"ap-shanghai".to_string()));
        let output_at = args.iter().position(|a| a == "--output").unwrap();
        assert_eq!(
            args[output_at + 1],
            "json",
            "tccli's machine form is JSON: {args:?}"
        );
        let (_, second) = &invocations[1];
        let ids_at = second.iter().position(|a| a == "--JobIds").unwrap();
        let payload: Vec<String> = serde_json::from_str(&second[ids_at + 1]).unwrap();
        assert_eq!(payload.len(), 1, "the remainder id rides its own call");

        // Element handles are engine bookkeeping, not real job ids; the
        // call asks for each base once or the whole API call is rejected.
        let elements = status_invocations(
            &ClusterBackend::TencentBatch,
            &[
                "job-a:0".to_string(),
                "job-a:1".to_string(),
                "job-b".to_string(),
            ],
            None,
        );
        assert_eq!(elements.len(), 1);
        let ids_at = elements[0].1.iter().position(|a| a == "--JobIds").unwrap();
        let payload: Vec<String> = serde_json::from_str(&elements[0].1[ids_at + 1]).unwrap();
        assert_eq!(payload, ["job-a", "job-b"], "{payload:?}");
    }

    #[test]
    fn tencent_status_report_reads_the_json_reply() {
        let reply = r#"{"JobSet":[
            {"JobId":"job-a","JobState":"RUNNING"},
            {"JobId":"job-b","JobState":"SUCCEED"}
        ]}"#;
        assert_eq!(
            status_report(
                &ClusterBackend::TencentBatch,
                &[
                    "job-a".to_string(),
                    "job-b".to_string(),
                    "job-c".to_string()
                ],
                reply
            ),
            vec![
                ("job-a".to_string(), BackendJobStatus::Running),
                ("job-b".to_string(), BackendJobStatus::Completed),
                // A job the reply does not name reads Unknown, never
                // missing and never success.
                ("job-c".to_string(), BackendJobStatus::Unknown),
            ]
        );
        // An element handle resolves to its base job's verdict (the API has
        // no per-element row; the driver records the same aggregate).
        assert_eq!(
            status_report(
                &ClusterBackend::TencentBatch,
                &["job-a:2".to_string()],
                reply
            ),
            vec![("job-a:2".to_string(), BackendJobStatus::Running)]
        );
    }

    /// DescribeTaskLogs documents a raw Base64 string and its own example
    /// returns a data URI — `logs()` must decode both.
    #[test]
    fn tencent_task_logs_decode_raw_base64_and_data_uris() {
        assert_eq!(decode_task_log("aGVsbG8K").as_deref(), Some("hello\n"));
        assert_eq!(
            decode_task_log("data:text/plain;charset=utf-8;base64,aGVsbG8K").as_deref(),
            Some("hello\n"),
            "the API example's data-URI form"
        );
        assert_eq!(decode_task_log("not base64 !!"), None);
    }

    /// The tencent poller reads the unwrapped tccli body, scopes the call
    /// with the zone-derived region, and applies the base job's verdict to
    /// every element handle (documented aggregate provenance — per-instance
    /// DescribeTask settlement is the RB-06 residual).
    #[tokio::test]
    #[cfg(unix)]
    async fn tencent_batch_poll_reads_the_body_and_aggregates_elements() {
        let runs = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let args_log = runs.path().join("args");
        write_scheduler_shim(
            bin.path(),
            "tccli",
            &format!(
                "printf '%s\\n' \"$@\" >> {}\n\
                 echo '{{\"JobSet\":[{{\"JobId\":\"job-abc\",\"JobState\":\"FAILED\"}}],\"TotalCount\":1}}'\n\
                 exit 0",
                args_log.display()
            ),
        );
        let mut config = cluster_config();
        config.backend = ClusterBackend::TencentBatch;
        config.queue = Some("ap-shanghai-5".into());
        let exec = ClusterExecutor::new(ClusterBackend::TencentBatch, config)
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec
            .poll(&[
                "job-abc:0".to_string(),
                "job-abc:1".to_string(),
                "job-missing".to_string(),
            ])
            .await
            .unwrap();
        assert_eq!(
            statuses.get("job-abc:0"),
            Some(&BackendJobStatus::Failed),
            "elements inherit the base verdict (aggregate): {statuses:?}"
        );
        assert_eq!(statuses.get("job-abc:1"), Some(&BackendJobStatus::Failed));
        assert!(
            !statuses.contains_key("job-missing"),
            "a base the reply does not name stays absent (Unknown): {statuses:?}"
        );
        let argv: Vec<String> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(argv[..2], ["batch", "DescribeJobs"], "{argv:?}");
        assert!(
            argv.contains(&"--region".to_string()) && argv.contains(&"ap-shanghai".to_string()),
            "the zone's region scopes the call: {argv:?}"
        );
    }

    /// `cluster status job-…` for Tencent was an empty invocation list, so
    /// every id answered Unknown; the JSON logs path likewise hard-coded the
    /// `Response` envelope. Both wire calls are pinned here end to end.
    #[tokio::test]
    #[cfg(unix)]
    async fn tencent_logs_decode_the_unwrapped_reply() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "tccli",
            "if [ \"$2\" = DescribeJob ]; then\n\
             echo '{\"JobId\":\"job-a\",\"TaskSet\":[{\"TaskName\":\"task-a\"}]}'\n\
             else\n\
             echo '{\"TaskInstanceLogSet\":[{\"TaskInstanceIndex\":0,\
             \"StdoutLog\":\"aGVsbG8K\",\
             \"StderrLog\":\"data:text/plain;charset=utf-8;base64,d29ybGQK\"}]}'\n\
             fi\nexit 0",
        );
        let exec = ClusterExecutor::new(ClusterBackend::TencentBatch, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let logs = exec.logs("job-a").await.unwrap();
        assert!(logs.contains("hello"), "raw base64 stdout decodes: {logs}");
        assert!(logs.contains("world"), "data-URI stderr decodes: {logs}");
    }

    /// Every tccli call the executor issues is region-scoped from the
    /// placement zone: the submit and both log calls (DescribeJob,
    /// DescribeTaskLogs), not just the poller.
    #[tokio::test]
    #[cfg(unix)]
    async fn tencent_submit_and_logs_carry_the_zone_region() {
        let runs = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let args_log = runs.path().join("args");
        write_scheduler_shim(
            bin.path(),
            "tccli",
            &format!(
                "printf 'CALL\\n' >> {log}\n\
                 printf '%s\\n' \"$@\" >> {log}\n\
                 if [ \"$2\" = SubmitJob ]; then echo '{{\"JobId\":\"job-abc123\"}}'\n\
                 elif [ \"$2\" = DescribeJob ]; then echo '{{\"TaskSet\":[{{\"TaskName\":\"task-a\"}}]}}'\n\
                 else echo '{{\"TaskInstanceLogSet\":[]}}'\n fi\n\
                 exit 0",
                log = args_log.display()
            ),
        );
        let mut config = cluster_config();
        config.backend = ClusterBackend::TencentBatch;
        config.queue = Some("ap-shanghai-5".into());
        let exec = ClusterExecutor::new(ClusterBackend::TencentBatch, config)
            .with_scheduler_dir(bin.path().to_path_buf());
        let job_dir = runs.path().join("jobs/align");
        std::fs::create_dir_all(&job_dir).unwrap();
        let spec = job_dir.join("job.sh");
        std::fs::write(&spec, "{}").unwrap();
        assert_eq!(exec.submit(&spec).await.unwrap(), "job-abc123");
        exec.logs("job-abc123").await.unwrap();

        let log = std::fs::read_to_string(&args_log).unwrap();
        let calls: Vec<Vec<&str>> = log
            .split("CALL\n")
            .filter(|call| !call.trim().is_empty())
            .map(|call| call.lines().collect())
            .collect();
        assert_eq!(
            calls.len(),
            3,
            "submit + DescribeJob + DescribeTaskLogs: {log}"
        );
        for (call, action) in calls
            .iter()
            .zip(["SubmitJob", "DescribeJob", "DescribeTaskLogs"])
        {
            assert_eq!(call[1], action, "{call:?}");
            let at = call
                .iter()
                .position(|arg| *arg == "--region")
                .unwrap_or_else(|| panic!("{action} carries no --region: {call:?}"));
            assert_eq!(call[at + 1], "ap-shanghai", "{action}: {call:?}");
        }
    }

    /// `list-jobs` without `--job-status` returns only RUNNING jobs, so the
    /// raw live view asks for every non-terminal state — on the same
    /// default queue submit would use when the profile has none.
    #[test]
    fn aws_live_listing_asks_every_non_terminal_status() {
        let invocations = my_jobs_invocations(&ClusterBackend::AwsBatch, None);
        assert_eq!(invocations.len(), 5, "{invocations:?}");
        let mut statuses = Vec::new();
        for (program, args) in &invocations {
            assert_eq!(*program, "aws");
            assert!(args.contains(&"--job-queue".to_string()));
            assert!(
                args.contains(&super::super::aws_batch::AWS_DEFAULT_JOB_QUEUE.to_string()),
                "the listing queries the submit default queue: {args:?}"
            );
            let at = args.iter().position(|a| a == "--job-status").unwrap();
            statuses.push(args[at + 1].clone());
            // The listing's JMESPath must be the same quoted-raw-string
            // row query as the poller (a bare `|` is a syntax error).
            let query_at = args.iter().position(|a| a == "--query").unwrap();
            assert_eq!(
                args[query_at + 1],
                AWS_LIST_JOBS_QUERY,
                "the listing query must render quoted {AWS_LIST_JOBS_QUERY:?}: {args:?}"
            );
        }
        assert_eq!(
            statuses,
            ["SUBMITTED", "PENDING", "RUNNABLE", "STARTING", "RUNNING"]
        );
        // An explicit profile queue wins over the default.
        let explicit = my_jobs_invocations(&ClusterBackend::AwsBatch, Some("biotech"));
        assert!(
            explicit[0].1.contains(&"biotech".to_string()),
            "{:?}",
            explicit[0]
        );
    }

    /// The shared AWS row-query constants must keep the single-quoted
    /// JMESPath separator; a bare `|` is the pipe operator, so the CLI
    /// rejects the whole `--query` before any API call.
    #[test]
    fn aws_row_queries_use_a_quoted_jmespath_separator() {
        assert_eq!(AWS_DESCRIBE_JOBS_QUERY, "jobs[].join('|',[jobId,status])");
        assert_eq!(
            AWS_LIST_JOBS_QUERY,
            "jobSummaryList[].join('|',[jobId,status])"
        );
    }

    /// `gcloud batch jobs list` cannot resolve a bare project/location
    /// without `--location` (or a configured gcloud default); the profile's
    /// queue supplies it.
    #[test]
    fn gcp_raw_listing_passes_the_location_from_the_queue() {
        assert_eq!(
            my_jobs_invocations(&ClusterBackend::GcpBatch, Some("us-central1")),
            vec![(
                "gcloud",
                vec![
                    "batch".to_string(),
                    "jobs".to_string(),
                    "list".to_string(),
                    "--location=us-central1".to_string(),
                    "--format=value(name,status.state)".to_string(),
                ]
            )]
        );
        // No queue: no location flag (gcloud's configured default, if any,
        // is then the only source).
        let without = my_jobs_invocations(&ClusterBackend::GcpBatch, None);
        assert_eq!(without.len(), 1);
        assert!(
            !without[0].1.iter().any(|arg| arg.starts_with("--location")),
            "{:?}",
            without[0]
        );
    }

    /// Tencent has no identity/queue-scoped listing (DescribeJobs needs ids
    /// or attribute filters), so the CLI must say "unsupported", not print
    /// a zero-job table.
    #[test]
    fn tencent_raw_listing_is_declared_unsupported() {
        assert!(!supports_my_jobs_listing(&ClusterBackend::TencentBatch));
        assert!(my_jobs_invocations(&ClusterBackend::TencentBatch, None).is_empty());
        assert!(supports_my_jobs_listing(&ClusterBackend::AwsBatch));
        assert!(supports_my_jobs_listing(&ClusterBackend::GcpBatch));
    }

    /// The GCP job-id source must include the array chunk directory and
    /// stop at the run's `jobs/` container (never the run stamp or the
    /// absolute path).
    #[test]
    fn gcp_job_name_source_names_the_template_and_chunk() {
        assert_eq!(
            gcp_job_name_source(Path::new(
                "/run/.oxo-flow/runs/20260101/jobs/trim/chunk-2/job.sh"
            )),
            "trim-chunk-2"
        );
        assert_eq!(
            gcp_job_name_source(Path::new(
                "/run/.oxo-flow/runs/20260101/jobs/align_S1/job.sh"
            )),
            "align_S1"
        );
        assert_eq!(gcp_job_name_source(Path::new("job.sh")), "job");
    }

    /// GCP/Tencent element handles are engine bookkeeping, not vendor job
    /// ids; AWS Batch child ids ARE real ids and must never be stripped.
    #[test]
    fn vendor_job_ids_strip_only_engine_element_handles() {
        assert_eq!(vendor_job_id(&ClusterBackend::GcpBatch, "job-1:2"), "job-1");
        assert_eq!(
            vendor_job_id(&ClusterBackend::TencentBatch, "job-abc:0"),
            "job-abc"
        );
        assert_eq!(
            vendor_job_id(&ClusterBackend::AwsBatch, "parent:0"),
            "parent:0",
            "an AWS array child id is a real job id"
        );
        assert_eq!(vendor_job_id(&ClusterBackend::Slurm, "123_4"), "123_4");
        assert_eq!(
            vendor_job_targets(
                &ClusterBackend::TencentBatch,
                &[
                    "job-1:0".to_string(),
                    "job-1:1".to_string(),
                    "job-2".to_string()
                ]
            ),
            vec!["job-1", "job-2"]
        );
    }

    #[test]
    fn pbs_body_cd_lands_after_the_directive_block() {
        // qsub stops parsing `#PBS` directives at the first non-directive
        // line, so the body `cd` pin must follow — not precede — them.
        let script = finish_script(
            "#!/bin/bash\n#PBS -N prep\n#PBS -l nodes=1:ppn=1\nset -e\ntrue\n",
            &ClusterBackend::Pbs,
            Path::new("/wf"),
        );
        assert_eq!(
            script,
            "#!/bin/bash\n#PBS -N prep\n#PBS -l nodes=1:ppn=1\ncd '/wf' || exit 1\nset -e\ntrue\n",
            "{script}"
        );
    }

    #[test]
    fn finish_script_resolves_a_relative_workdir() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let script = finish_script(
            "#!/bin/bash\ntrue\n",
            &ClusterBackend::Slurm,
            nested.as_path(),
        );
        let expected = format!(
            "#!/bin/bash\n#SBATCH --chdir='{}'\ntrue\n",
            nested.display()
        );
        assert_eq!(script, expected);
    }

    #[cfg(unix)]
    #[test]
    fn hpc_scripts_keep_one_symlinked_workdir_spelling() {
        // Issue #1637 re-review: the scheduler directive and the folded `cd`
        // guard must name the workdir with the same spelling; otherwise a
        // symlinked workdir runs in the canonical directory while the job
        // body cds to the authored symlink path.
        let base = tempfile::tempdir().unwrap();
        let real = base.path().join("real");
        let proj = real.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let link = base.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let authored = link.join("proj");
        let canonical = std::fs::canonicalize(&proj).unwrap();

        let plan = plan_with_workdir(&authored);
        let rule = &plan.rules["align"];
        let quoted =
            crate::environment::escape_for_sh_single_quote(&authored.display().to_string());
        assert!(
            rule.shell_cmd.starts_with(&format!("cd '{quoted}' && ")),
            "plan guard must use the authored spelling: {}",
            rule.shell_cmd
        );
        for backend in [
            ClusterBackend::Slurm,
            ClusterBackend::Pbs,
            ClusterBackend::Sge,
            ClusterBackend::Lsf,
        ] {
            let script = ClusterExecutor::new(backend, cluster_config())
                .render_script(rule)
                .unwrap();
            assert!(
                script.contains(&format!("'{quoted}'")),
                "{backend} script must pin the authored spelling: {script}"
            );
            assert!(
                !script.contains(&canonical.display().to_string()),
                "{backend} script must not mix in the canonical spelling: {script}"
            );
        }
    }

    #[test]
    fn hpc_scripts_keep_a_relative_dotdot_workdir_spelling() {
        // The authored relative path with `..` resolves lexically once and
        // the same spelling reaches both the directive and the cd guard.
        let cwd = std::env::current_dir().unwrap();
        let base = tempfile::Builder::new()
            .prefix("oxo-cluster-rel-")
            .tempdir_in(&cwd)
            .unwrap();
        let sub = base.path().join("sub");
        let proj = base.path().join("proj");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        let base_name = base.path().file_name().unwrap().to_string_lossy();
        let relative = std::path::PathBuf::from(format!("{base_name}/sub/../proj"));
        let expected = lexical_absolute_workdir(&relative);
        assert!(expected.to_string_lossy().ends_with("sub/../proj"));

        let plan = plan_with_workdir(&relative);
        let rule = &plan.rules["align"];
        assert_eq!(rule.workdir, expected);
        let quoted =
            crate::environment::escape_for_sh_single_quote(&expected.display().to_string());
        assert!(
            rule.shell_cmd.starts_with(&format!("cd '{quoted}' && ")),
            "relative guard must keep the resolved lexical spelling: {}",
            rule.shell_cmd
        );
        let script = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .render_script(rule)
            .unwrap();
        assert!(
            script.contains(&format!("#SBATCH --chdir='{quoted}'")),
            "directive must match the guard spelling: {script}"
        );
        assert!(
            script.contains(&format!("'{quoted}'")),
            "guard must keep the same spelling: {script}"
        );
    }

    #[test]
    fn array_script_pins_workdir_without_duplicating_body_lines() {
        // G9 + P7-13: the array renderer re-appends `set -e` and
        // `mkdir -p logs` after the base script already emitted them.
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_workdir(PathBuf::from("/wf"));
        let rule = crate::rule::Rule {
            name: "align".to_string(),
            ..crate::rule::Rule::default()
        };
        let script = exec
            .render_array_script(&rule, "/run/jobs/align/chunk-1", 2, &[], None, None)
            .unwrap();
        assert_eq!(
            script.matches("set -e").count(),
            1,
            "one set -e only: {script}"
        );
        assert_eq!(
            script.matches("mkdir -p logs").count(),
            1,
            "one mkdir -p logs only: {script}"
        );
        assert!(
            script.contains("#SBATCH --chdir='/wf'\n"),
            "the array pins the working directory too: {script}"
        );
        assert!(
            script.starts_with("#!/bin/bash\n#SBATCH --chdir='/wf'\n#SBATCH --array=1-2\n"),
            "the array range stays right after the new chdir directive: {script}"
        );
    }

    #[test]
    fn script_log_paths_reads_every_backend_directive() {
        let slurm = "#!/bin/bash\n\
                     #SBATCH --output=logs/align.out\n\
                     #SBATCH --error=logs/align.err\n";
        assert_eq!(
            script_log_paths(slurm),
            vec![
                PathBuf::from("logs/align.out"),
                PathBuf::from("logs/align.err")
            ]
        );
        // Array forms: the per-element pattern is one shared parent dir.
        let array = "#SBATCH --output=logs/align.%A_%a.out\n#SBATCH --error=logs/align.%A_%a.err\n";
        assert_eq!(script_log_paths(array).len(), 2);

        let pbs = "#PBS -o logs/fastqc.out\n#PBS -e logs/fastqc.err\n";
        assert_eq!(script_log_paths(pbs).len(), 2);
        let sge = "#$ -o logs/align.out\n#$ -e logs/align.err\n";
        assert_eq!(script_log_paths(sge).len(), 2);
        let lsf = "#BSUB -o logs/sort.%I.out\n#BSUB -e logs/sort.%I.err\n";
        assert_eq!(script_log_paths(lsf).len(), 2);

        // Body lines that merely mention the directives stay untouched.
        assert!(script_log_paths("# echo #SBATCH --output=x\ntrue\n").is_empty());
    }

    #[test]
    fn parse_array_range_reads_the_straight_slurm_range() {
        assert_eq!(
            parse_array_range("#!/bin/bash\n#SBATCH --array=1-3\ntrue\n"),
            Some((1, 3))
        );
        // A %throttle bounds concurrency, not the index set: it must not
        // block a 1:1 match with an unthrottled downstream.
        assert_eq!(parse_array_range("#SBATCH --array=1-20%4\n"), Some((1, 20)));
        assert_eq!(parse_array_range("#SBATCH --array=0-9 \n"), Some((0, 9)));
    }

    #[test]
    fn parse_array_range_rejects_every_non_straight_range() {
        // No array directive at all.
        assert_eq!(parse_array_range("#!/bin/bash\necho hi\n"), None);
        // Comma lists and step forms are not one straight range.
        assert_eq!(parse_array_range("#SBATCH --array=1,3,5\n"), None);
        assert_eq!(parse_array_range("#SBATCH --array=0-15:4\n"), None);
        // Reversed or malformed ranges.
        assert_eq!(parse_array_range("#SBATCH --array=3-1\n"), None);
        assert_eq!(parse_array_range("#SBATCH --array=1-\n"), None);
        // Two directives: which one the scheduler honours is ambiguous —
        // refuse rather than guess.
        assert_eq!(
            parse_array_range("#SBATCH --array=1-3\n#SBATCH --array=4-6\n"),
            None
        );
        // sbatch honours directives only at column 0; an indented line is a
        // shell comment and must NOT read as an array declaration.
        assert_eq!(parse_array_range("  #SBATCH --array=1-3\n"), None);
        // The short -a spelling and other backends' directives are not
        // recognised (they conservatively fall back to afterok downstream).
        assert_eq!(parse_array_range("#SBATCH -a 1-3\n"), None);
        assert_eq!(parse_array_range("#PBS -J 1-3\n"), None);
    }

    #[test]
    fn elementwise_aftercorr_requires_matching_ranges_on_both_ends() {
        let up = "#!/bin/bash\n#SBATCH --array=1-3\n";
        // The straight chain: same start, same end.
        assert!(elementwise_aftercorr(up, "#SBATCH --array=1-3\n"));
        // Throttles differ but the index ranges match.
        assert!(elementwise_aftercorr("#SBATCH --array=1-3%2\n", up));
        // Mismatched end or start: the element-wise pairing would strand
        // indexes — fall back.
        assert!(!elementwise_aftercorr(up, "#SBATCH --array=1-4\n"));
        assert!(!elementwise_aftercorr(up, "#SBATCH --array=2-3\n"));
        // Scalar↔array mixes, both directions.
        assert!(!elementwise_aftercorr("true\n", up));
        assert!(!elementwise_aftercorr(up, "true\n"));
        // Both non-array: nothing to pair.
        assert!(!elementwise_aftercorr("true\n", "true\n"));
    }

    #[test]
    fn ensure_log_dirs_creates_the_referenced_directory_before_submit() {
        // Regression: a fresh run dir with no `logs/` made every backend's
        // job die at launch — the scheduler opens the output file before the
        // script body's `mkdir -p logs` runs.
        let dir = tempfile::tempdir().unwrap();
        let run_dir = dir.path().join("fresh-run");
        std::fs::create_dir(&run_dir).unwrap();
        let script =
            "#!/bin/bash\n#SBATCH --output=logs/align.out\n#SBATCH --error=logs/align.err\n";
        ensure_log_dirs(script, &run_dir);
        assert!(
            run_dir.join("logs").is_dir(),
            "logs/ must exist before the scheduler opens the file"
        );

        // Relative workdir resolves against the process cwd, matching the
        // scheduler's --chdir handling.
        ensure_log_dirs(script, Path::new("."));
        // no return value; must not panic on a relative workdir
    }

    #[test]
    fn ensure_log_dirs_tolerates_an_unreadable_or_missing_script() {
        // submit() reads the script best-effort: a missing file must not
        // block submission (the scheduler's own error is the truthful one).
        let dir = tempfile::tempdir().unwrap();
        ensure_log_dirs("", dir.path()); // empty script → no dirs
        std::fs::set_permissions(
            dir.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o555),
        )
        .unwrap();
        ensure_log_dirs("#SBATCH --output=logs/x.out\n", dir.path()); // read-only base
        std::fs::set_permissions(
            dir.path(),
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
    }

    /// Sentinel regression (ledger RB-12), per HPC backend: a rendered
    /// submit script for a routed command carries the
    /// `OXO_FLOW_SENSITIVE_<n>` reference, never the value — the value
    /// travels in the driver's private env file, and the script-based
    /// backends declare that channel (`uses_secret_env_file`).
    #[test]
    fn hpc_scripts_render_the_reference_not_the_sentinel_for_every_scheduler() {
        let sentinel = "SENTINEL_RENDER_VALUE_Q4";
        let mut plan = single_rule_plan();
        // Put the sentinel into the command, then route it through the
        // shared builder so the shell_cmd carries the reference (the
        // production ordering: route, then render the script).
        plan.rules.get_mut("align").unwrap().shell_cmd =
            format!("bwa mem ref.fa in.fq -R {sentinel} > out.bam");
        let bindings = crate::executor::process::sensitive_bindings(&[sentinel.to_string()]);
        let routed = crate::executor::process::route_sensitive_values_with_bindings(
            &plan.rules["align"].shell_cmd,
            &bindings,
        )
        .0;
        assert!(
            !routed.contains(sentinel) && routed.contains("${OXO_FLOW_SENSITIVE_0}"),
            "precondition: routing must swap the value for a reference: {routed}"
        );
        plan.rules.get_mut("align").unwrap().shell_cmd = routed;

        for backend in [
            ClusterBackend::Slurm,
            ClusterBackend::Pbs,
            ClusterBackend::Sge,
            ClusterBackend::Lsf,
        ] {
            let exec = ClusterExecutor::new(backend, cluster_config());
            assert!(
                exec.uses_secret_env_file(),
                "{backend} must declare the private env-file channel"
            );
            let script = exec.render_script(&plan.rules["align"]).unwrap();
            assert!(
                !script.contains(sentinel),
                "{backend} script leaked the sentinel: {script}"
            );
            assert!(
                script.contains("${OXO_FLOW_SENSITIVE_0}"),
                "{backend} script must carry the routed reference: {script}"
            );
        }

        // Cloud backends do not use the env file: their bodies carry the
        // reference into the backend's own secret channel.
        for backend in [
            ClusterBackend::Kubernetes,
            ClusterBackend::AwsBatch,
            ClusterBackend::GcpBatch,
        ] {
            let exec = ClusterExecutor::new(backend, cluster_config());
            assert!(
                !exec.uses_secret_env_file(),
                "{backend} must not declare the env-file channel"
            );
        }
    }
}

#[cfg(test)]
mod accounting_tests {
    use super::*;

    /// Drop the resource provenance bundle so historic field-by-field
    /// expectations stay readable; `sacct_resource_provenance_is_recorded`
    /// asserts the bundle itself.
    fn stripped(rec: Option<TerminalRecord>) -> Option<TerminalRecord> {
        rec.map(|mut r| {
            r.resources = None;
            r
        })
    }

    #[test]
    fn parses_scontrol_completed_record() {
        // Issue #244: the no-slurmdbd fallback. Real `scontrol show job`
        // output (whitespace-separated key=value pairs).
        let text = "JobId=12345 JobName=align\n\
   UserId=ops(1000) GroupId=ops(1000) MCS_label=N/A\n\
   Priority=4294901759 Nice=0 Account=(null) QOS=normal\n\
   JobState=COMPLETED Reason=(None) Dependency=(null)\n\
   ExitCode=0:0 RunTime=00:01:22 TimeLimit=02:00:00\n";
        assert_eq!(
            stripped(parse_scontrol(text)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Completed,
                exit_code: Some(0),
                ..TerminalRecord::default()
            })
        );

        // A failed job reports the signal-aware exit code.
        let failed = "JobId=12346 JobName=align\n   JobState=FAILED Reason=NonZeroExitCode\n   ExitCode=1:0\n";
        assert_eq!(
            stripped(parse_scontrol(failed)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Failed,
                exit_code: Some(1),
                ..TerminalRecord::default()
            })
        );

        // A CANCELLED job (state may carry the reason in parentheses).
        let cancelled = "JobId=12347 JobName=x\n   JobState=CANCELLED+(Reason)\n   ExitCode=0:15\n";
        assert_eq!(
            stripped(parse_scontrol(cancelled)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Cancelled,
                exit_code: Some(143),
                ..TerminalRecord::default()
            })
        );

        // A RUNNING record is NOT terminal — the live poller owns those.
        let running = "JobId=12348 JobName=x\n   JobState=RUNNING\n   ExitCode=0:0\n";
        assert_eq!(parse_scontrol(running), None);
    }

    #[test]
    fn parses_sacct_terminal_lines() {
        // Arrange — real sacct
        // --format=JobID,State,ExitCode,Elapsed,MaxRSS,TotalCPU
        // (State is the second column in that format order).
        let text = "JobID    State      ExitCode     Elapsed    MaxRSS  TotalCPU\n\
------------ ---------- -------- ---------- ---------- ----------\n\
12345    COMPLETED      0:0        00:01:22    128.2M   00:02:44\n";

        // Act / Assert
        // 128.2 MiB rounds to the nearest whole MB (128); a sub-MiB
        // measurement would report as 1 MB, never a fabricated zero.
        assert_eq!(
            stripped(parse_accounting(&ClusterBackend::Slurm, text)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Completed,
                exit_code: Some(0),
                elapsed_secs: Some(82),
                max_rss_mb: Some(128),
                cpu_seconds: Some(164),
            })
        );
        // A non-zero exit and a multi-day walltime, written out rather than
        // substituted: "0:0" is a substring of "00:01:22".
        let failed = "JobID    State      ExitCode     Elapsed    MaxRSS  TotalCPU\n\
------------ ---------- -------- ---------- ---------- ----------\n\
12345    FAILED         7:0        1-02:00:00  128.2M   00:02:44\n";
        assert_eq!(
            stripped(parse_accounting(&ClusterBackend::Slurm, failed)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Failed,
                exit_code: Some(7),
                elapsed_secs: Some(93_600),
                max_rss_mb: Some(128),
                cpu_seconds: Some(164),
            })
        );
        // The mock scheduler pipes the same columns.
        let piped = "JobID|State|ExitCode|Elapsed|MaxRSS|TotalCPU\n\
12345|COMPLETED|0:0|00:00:05|1234K|00:00:04\n";
        assert_eq!(
            stripped(parse_accounting(&ClusterBackend::Slurm, piped)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Completed,
                exit_code: Some(0),
                elapsed_secs: Some(5),
                max_rss_mb: Some(1),
                cpu_seconds: Some(4),
            })
        );
    }

    #[test]
    fn sacct_layout_comes_from_the_header_row() {
        // The tx-ubuntu mock scheduler prints its own fixed column order —
        // JobID,Elapsed,State,ExitCode,MaxRSS — regardless of the requested
        // `--format`. Positional parsing read Elapsed as the state, matched
        // nothing, and left every finished job Unknown in `cluster status`.
        // Verbatim rows from that store.
        let text = "       JobID    Elapsed      State ExitCode    MaxRSS\n\
4813        00:01:22  COMPLETED      0:0    128.2M\n";
        assert_eq!(
            stripped(parse_accounting(&ClusterBackend::Slurm, text)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Completed,
                exit_code: Some(0),
                elapsed_secs: Some(82),
                max_rss_mb: Some(128),
                cpu_seconds: None,
            })
        );
        // Sacct format-name variants (`JobIDRaw` on raw stores, `JobIDOK` on
        // completed-only views) must keep matching as header rows — main's
        // blanket `starts_with("JobID")` filter treated them as headers, and
        // an exact-equality check here would regress those stores.
        let raw = "       JobIDRaw    Elapsed      State ExitCode    MaxRSS\n\
4813        00:01:22  COMPLETED      0:0    128.2M\n";
        assert_eq!(
            stripped(parse_accounting(&ClusterBackend::Slurm, raw)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Completed,
                exit_code: Some(0),
                elapsed_secs: Some(82),
                max_rss_mb: Some(128),
                cpu_seconds: None,
            })
        );
    }

    #[test]
    fn sacct_resource_provenance_is_recorded() {
        // Issue #1371: the extended field list carries scheduling and disk
        // accounting beside the historic columns. A real store emits one
        // header row, the allocation row, and step rows where MaxRSS/TotalCPU
        // live.
        let text = "JobID|State|ExitCode|Elapsed|ElapsedRaw|MaxRSS|TotalCPU|Submit|Start|AllocCPUS|NNodes|AveDiskRead|AveDiskWrite\n\
12345|COMPLETED|0:0|00:01:22|82|||2026-11-25T10:00:00|2026-11-25T10:02:00|8|2|1.5G|2048K\n\
12345.batch|COMPLETED|0:0|00:01:22|82|1024M|00:02:44||||||\n";

        let rec = parse_accounting(&ClusterBackend::Slurm, text).unwrap();

        // ElapsedRaw wins over the formatted Elapsed; TotalCPU comes from
        // the step row; the allocation row supplies the scheduling figures.
        assert_eq!(rec.elapsed_secs, Some(82));
        assert_eq!(rec.max_rss_mb, Some(1024));
        assert_eq!(rec.cpu_seconds, Some(164));
        let resources = rec.resources.as_ref().unwrap();
        assert_eq!(resources.scheduler_wait_secs, Some(120));
        assert_eq!(resources.nodes, Some(2));
        assert_eq!(resources.cores, Some(8));
        assert_eq!(resources.io_read_bytes, Some(1_610_612_736));
        assert_eq!(resources.io_write_bytes, Some(2_097_152));

        let source = resources.source.as_ref().unwrap();
        assert_eq!(source.backend, "slurm");
        assert_eq!(source.tool, "sacct");
        assert_eq!(
            source.raw_fields.get("MaxRSS").map(String::as_str),
            Some("1024M")
        );
        assert_eq!(
            source.raw_fields.get("TotalCPU").map(String::as_str),
            Some("00:02:44")
        );
        assert_eq!(
            source.raw_fields.get("NNodes").map(String::as_str),
            Some("2")
        );
        assert_eq!(
            source.raw_fields.get("Submit").map(String::as_str),
            Some("2026-11-25T10:00:00")
        );
        assert_eq!(
            source.raw_fields.get("AveDiskRead").map(String::as_str),
            Some("1.5G")
        );
    }

    #[test]
    fn sacct_parsable2_preserves_blank_cells_and_parses_scheduler_wait() {
        // Issue #1643: without `--parsable2`, real sacct pads columns with
        // spaces and whitespace splitting collapses the allocation row's
        // blank MaxRSS/TotalCPU cells, shifting Submit/Start left. With the
        // flag, cells keep their position between pipes. Real `--parsable2`
        // suppresses padding; the padded cells here are defensive (the parser
        // trims each cell).
        let text = "JobID|State|ExitCode|Elapsed|ElapsedRaw|MaxRSS|TotalCPU|Submit|Start|AllocCPUS|NNodes|AveDiskRead|AveDiskWrite\n\
12345       |COMPLETED  |0:0     |00:00:02|2         |||2026-12-19T01:13:06|2026-12-19T01:13:21|1         |1     ||\n\
12345.batch |COMPLETED  |0:0     |00:00:02|2         |1234K|00:00:01||||||\n";

        let rec = parse_accounting(&ClusterBackend::Slurm, text).expect("terminal record");

        assert_eq!(rec.status, BackendJobStatus::Completed);
        assert_eq!(rec.elapsed_secs, Some(2));
        assert_eq!(rec.max_rss_mb, Some(1));
        assert_eq!(rec.cpu_seconds, Some(1));
        let resources = rec.resources.as_ref().expect("resource usage");
        assert_eq!(resources.scheduler_wait_secs, Some(15));
        assert_eq!(resources.cores, Some(1));
        assert_eq!(resources.nodes, Some(1));
        let source = resources.source.as_ref().expect("resource source");
        assert_eq!(
            source.raw_fields.get("Submit").map(String::as_str),
            Some("2026-12-19T01:13:06")
        );
        assert_eq!(
            source.raw_fields.get("Start").map(String::as_str),
            Some("2026-12-19T01:13:21")
        );
    }

    #[test]
    fn sacct_headerless_full_width_row_maps_requested_layout() {
        // Issue #1643 review: a site wrapper using `--noheader`, or a store
        // that strips the header, still returns the requested 13 columns in
        // order. The historic 6-column fallback read ElapsedRaw ("2") as
        // MaxRSS (fabricating 1 MB) and never saw Submit/Start.
        let text = "12345|COMPLETED|0:0|00:00:02|2|||2026-12-19T01:13:06|2026-12-19T01:13:21|1|1||\n\
12345.batch|COMPLETED|0:0|00:00:02|2|2G|00:00:04||||||\n";

        let rec = parse_accounting(&ClusterBackend::Slurm, text).expect("terminal record");

        assert_eq!(rec.status, BackendJobStatus::Completed);
        assert_eq!(rec.elapsed_secs, Some(2));
        assert_eq!(rec.max_rss_mb, Some(2048));
        assert_eq!(rec.cpu_seconds, Some(4));
        let resources = rec.resources.as_ref().expect("resource usage");
        assert_eq!(resources.scheduler_wait_secs, Some(15));
        assert_eq!(resources.cores, Some(1));
        assert_eq!(resources.nodes, Some(1));

        // Narrower headerless output keeps the historic 6-column fallback.
        let legacy = "12345|COMPLETED|0:0|00:01:22|128.2M|00:02:44\n";
        let rec = parse_accounting(&ClusterBackend::Slurm, legacy).expect("terminal record");
        assert_eq!(rec.elapsed_secs, Some(82));
        assert_eq!(rec.max_rss_mb, Some(128));
        assert_eq!(rec.cpu_seconds, Some(164));
        let resources = rec.resources.as_ref().expect("resource usage");
        assert_eq!(resources.scheduler_wait_secs, None);
    }

    #[test]
    fn sacct_omitted_columns_stay_unknown() {
        // A store that reports only the historic columns: every new field
        // is absent, not zero, and the source explains the missing memory.
        let text = "JobID|State|ExitCode|Elapsed\n\
12345|COMPLETED|0:0|00:00:05\n";
        let rec = parse_accounting(&ClusterBackend::Slurm, text).unwrap();
        assert_eq!(rec.elapsed_secs, Some(5));
        assert_eq!(rec.max_rss_mb, None);
        assert_eq!(rec.cpu_seconds, None);
        let resources = rec.resources.as_ref().unwrap();
        assert_eq!(resources.scheduler_wait_secs, None);
        assert_eq!(resources.nodes, None);
        assert_eq!(resources.cores, None);
        assert_eq!(resources.io_read_bytes, None);
        assert_eq!(resources.io_write_bytes, None);
        let note = resources.source.as_ref().unwrap().note.as_deref().unwrap();
        assert!(note.contains("unknown"), "{note}");
    }

    #[test]
    fn accounting_bytes_read_zero_as_a_measurement_not_unknown() {
        // Unlike MaxRSS (where bare 0 is SLURM's missing sentinel), disk
        // accounting's 0 is a measured value; an empty cell is unknown.
        assert_eq!(parse_accounting_bytes("0"), Some(0));
        assert_eq!(parse_accounting_bytes(""), None);
        assert_eq!(parse_accounting_bytes("2048K"), Some(2_097_152));
        assert_eq!(parse_accounting_bytes("1.5G"), Some(1_610_612_736));
    }

    #[test]
    fn sacct_max_rss_comes_from_the_step_rows() {
        // Arrange — real sacct reports MaxRSS only on the step rows; the
        // allocation row leaves it blank. Reading the first row alone (what
        // this did) always reported no memory at all.
        let text = "JobID|State|ExitCode|Elapsed|MaxRSS|TotalCPU\n\
12345|COMPLETED|0:0|00:01:00||\n\
12345.batch|COMPLETED|0:0|00:01:00|2G|00:00:30\n\
12345.extern|COMPLETED|0:0|00:01:00|4K|00:00:00\n";

        // Act
        let rec = parse_accounting(&ClusterBackend::Slurm, text).unwrap();

        // Assert — state and exit code from the allocation row, peak memory
        // as the max over every row (not the first, and not the last).
        assert_eq!(rec.status, BackendJobStatus::Completed);
        assert_eq!(rec.elapsed_secs, Some(60));
        assert_eq!(rec.max_rss_mb, Some(2048));
    }

    #[test]
    fn sacct_states_match_the_live_poller() {
        // A job must settle the same way whether squeue still had it or it
        // had to come from sacct — same vocabulary, same mapping.
        let row = |state: &str| format!("12345|{state}|0:0|00:00:05||\n");
        for state in [
            "FAILED",
            "TIMEOUT",
            "OUT_OF_MEMORY",
            "NODE_FAIL",
            "BOOT_FAIL",
        ] {
            let rec = parse_accounting(&ClusterBackend::Slurm, &row(state)).unwrap();
            assert_eq!(rec.status, BackendJobStatus::Failed, "{state}");
        }
        for state in ["CANCELLED by 1001", "PREEMPTED", "CANCELLED+"] {
            let rec = parse_accounting(&ClusterBackend::Slurm, &row(state)).unwrap();
            assert_eq!(rec.status, BackendJobStatus::Cancelled, "{state}");
        }
        // Issue #1792: sacct truncates a state with a trailing `+` when the
        // reason column is cut (`COMPLETED+`); the state must still settle.
        for state in ["COMPLETED", "COMPLETED+"] {
            let rec = parse_accounting(&ClusterBackend::Slurm, &row(state)).unwrap();
            assert_eq!(rec.status, BackendJobStatus::Completed, "{state}");
        }
        // Non-terminal states keep the job in flight.
        for state in ["RUNNING", "PENDING"] {
            assert_eq!(parse_accounting(&ClusterBackend::Slurm, &row(state)), None);
        }
    }

    #[test]
    fn sacct_signalled_job_does_not_report_a_clean_exit() {
        // Arrange — an OOM kill reports exit component 0 with signal 9.
        // Reading only the exit component records a kill as success.
        let text = "JobID|State|ExitCode|Elapsed|MaxRSS|TotalCPU\n\
12345|OUT_OF_MEMORY|0:9|00:00:30|32000M|00:00:25\n";

        // Act
        let rec = parse_accounting(&ClusterBackend::Slurm, text).unwrap();

        // Assert — the shell's 128 + signum, and a failed state.
        assert_eq!(rec.status, BackendJobStatus::Failed);
        assert_eq!(rec.exit_code, Some(137));
    }

    #[test]
    fn parses_scheduler_durations_and_memory_figures() {
        // Arrange / Act / Assert — the formats these four stores emit.
        assert_eq!(parse_accounting_duration_secs("00:00:05"), Some(5));
        assert_eq!(parse_accounting_duration_secs("01:02:03"), Some(3723));
        assert_eq!(parse_accounting_duration_secs("2-00:00:00"), Some(172_800));
        assert_eq!(parse_accounting_duration_secs("04:30"), Some(270));
        assert_eq!(parse_accounting_duration_secs("82"), Some(82));
        // SLURM TotalCPU carries sub-second precision; it truncates.
        assert_eq!(parse_accounting_duration_secs("00:00:04.500"), Some(4));
        assert_eq!(parse_accounting_duration_secs(""), None);
        assert_eq!(parse_accounting_duration_secs("UNLIMITED"), None);
    }

    /// Issue #1774: one grammar shared by every scheduler adapter and the
    /// CLI's `--acct` importer; the f64 form keeps the fractional tail the
    /// integer `TerminalRecord` boundary truncates.
    #[test]
    fn shared_accounting_duration_parser_keeps_fractional_seconds() {
        assert_eq!(parse_accounting_duration_secs_f64("00:00:05"), Some(5.0));
        assert_eq!(parse_accounting_duration_secs_f64("01:02:03"), Some(3723.0));
        assert_eq!(
            parse_accounting_duration_secs_f64("2-00:00:00"),
            Some(172_800.0)
        );
        assert_eq!(parse_accounting_duration_secs_f64("04:30"), Some(270.0));
        assert_eq!(parse_accounting_duration_secs_f64("82"), Some(82.0));
        assert_eq!(
            parse_accounting_duration_secs_f64("00:00:04.500"),
            Some(4.5)
        );
        assert_eq!(parse_accounting_duration_secs_f64("00:00:00.5"), Some(0.5));
        assert_eq!(
            parse_accounting_duration_secs_f64("1-00:00:00.25"),
            Some(86_400.25)
        );
        assert_eq!(parse_accounting_duration_secs_f64("  00:05  "), Some(5.0));
        assert_eq!(parse_accounting_duration_secs_f64("0"), Some(0.0));
        assert_eq!(parse_accounting_duration_secs_f64(""), None);
        assert_eq!(parse_accounting_duration_secs_f64("UNLIMITED"), None);
        assert_eq!(parse_accounting_duration_secs_f64("INVALID"), None);
        assert_eq!(parse_accounting_duration_secs_f64("abc"), None);
        assert_eq!(parse_accounting_duration_secs_f64("1:2:3:4"), None);
        assert_eq!(parse_accounting_duration_secs_f64("00:00:04."), None);
        // The integer boundary is the same grammar, truncated toward zero.
        assert_eq!(parse_accounting_duration_secs("00:00:04.500"), Some(4));
        assert_eq!(
            parse_accounting_duration_secs("1-00:00:00.25"),
            Some(86_400)
        );
    }

    /// Task-7c M-3: one parser for every scheduler adapter and the CLI's
    /// `--acct` importer. The table pins every suffix form to a single
    /// answer; the CLI parity test asserts its surface calls this one.
    #[test]
    fn parses_scheduler_memory_figures_to_bytes_and_mebibytes() {
        // (raw, bytes, MiB) — MiB rounds to nearest, with a positive
        // sub-MiB peak reported as 1 (never a fabricated zero).
        let cases: &[(&str, Option<u64>, Option<u64>)] = &[
            ("1K", Some(1024), Some(1)),
            ("1KB", Some(1024), Some(1)),
            ("1M", Some(1024 * 1024), Some(1)),
            ("1MB", Some(1024 * 1024), Some(1)),
            ("1G", Some(1024 * 1024 * 1024), Some(1024)),
            ("1GB", Some(1024 * 1024 * 1024), Some(1024)),
            ("1T", Some(1024u64.pow(4)), Some(1024 * 1024)),
            // Bare figures are kilobytes (SLURM MaxRSS, SGE ru_maxrss).
            ("2048", Some(2 * 1024 * 1024), Some(2)),
            // SLURM's byte unit: `12345C` is 12,345 bytes, not 12 MiB.
            ("12345c", Some(12_345), Some(1)),
            ("12345C", Some(12_345), Some(1)),
            // Per-node / per-core qualifiers do not change the unit.
            ("512Mn", Some(512 * 1024 * 1024), Some(512)),
            ("512Kc", Some(512 * 1024), Some(1)),
            ("512Mc", Some(512 * 1024 * 1024), Some(512)),
            ("2048c", Some(2048), Some(1)),
            // PBS writes kilobytes with a unit.
            ("2048kb", Some(2 * 1024 * 1024), Some(2)),
            ("1234K", Some(1_263_616), Some(1)),
            ("128.2M", Some(134_427_443), Some(128)),
            ("1.5G", Some(1_610_612_736), Some(1536)),
            ("  8G  ", Some(8 * 1024 * 1024 * 1024), Some(8192)),
            // Zero is every store's "not reported" sentinel.
            ("0", None, None),
            ("0K", None, None),
            ("0C", None, None),
            ("0c", None, None),
            ("0.0G", None, None),
            ("", None, None),
            ("12X", None, None),
            ("abc", None, None),
            ("UNLIMITED", None, None),
        ];
        for &(raw, bytes, mb) in cases {
            assert_eq!(parse_rss_bytes(raw), bytes, "bytes for {raw:?}");
            assert_eq!(parse_rss_mb(raw), mb, "MiB for {raw:?}");
        }
    }

    #[test]
    fn parses_pbs_qstat_x_terminal_blocks() {
        // Arrange — qstat -x -f job block with the resources_used fields a
        // completed job carries.
        let ok = "Job Id: 12345.vm\n    Job_Name = fastqc\n    job_state = C\n    \
Exit_status = 0\n    resources_used.walltime = 00:02:00\n    \
resources_used.mem = 65536kb\n    resources_used.cput = 00:03:30\n";
        assert_eq!(
            stripped(parse_accounting(&ClusterBackend::Pbs, ok)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Completed,
                exit_code: Some(0),
                elapsed_secs: Some(120),
                max_rss_mb: Some(64),
                cpu_seconds: Some(210),
            })
        );
        let bad = ok.replace("Exit_status = 0", "Exit_status = 1");
        let rec = parse_accounting(&ClusterBackend::Pbs, &bad).unwrap();
        assert_eq!(rec.status, BackendJobStatus::Failed);
        assert_eq!(rec.exit_code, Some(1));
        // OpenPBS 23 history marks finished jobs "F" instead of "C".
        let f = ok.replace("job_state = C", "job_state = F");
        let rec = parse_accounting(&ClusterBackend::Pbs, &f).unwrap();
        assert_eq!(rec.status, BackendJobStatus::Completed);
        // "E" without an Exit_status yet is transient — not terminal.
        let mut exiting_lines: Vec<String> = ok
            .lines()
            .filter(|l| !l.contains("Exit_status"))
            .map(String::from)
            .collect();
        exiting_lines[2] = "    job_state = E".into();
        let exiting = exiting_lines.join("\n");
        assert_eq!(parse_accounting(&ClusterBackend::Pbs, &exiting), None);
        // Still running: no terminal state.
        let running = ok.replace("job_state = C", "job_state = R");
        assert_eq!(parse_accounting(&ClusterBackend::Pbs, &running), None);
    }

    #[test]
    fn parses_qacct_exit_status() {
        // Arrange — qacct -j output
        let ok = "qname        all.q\njobnumber    12345\nexit_status  0\n\
ru_wallclock 82\nru_maxrss    262144\ncpu          164\n";
        assert_eq!(
            stripped(parse_accounting(&ClusterBackend::Sge, ok)),
            Some(TerminalRecord {
                resources: None,
                status: BackendJobStatus::Completed,
                exit_code: Some(0),
                elapsed_secs: Some(82),
                max_rss_mb: Some(256),
                cpu_seconds: Some(164),
            })
        );
        let bad = ok.replace("exit_status  0", "exit_status  137");
        let rec = parse_accounting(&ClusterBackend::Sge, &bad).unwrap();
        assert_eq!(rec.status, BackendJobStatus::Failed);
        assert_eq!(rec.exit_code, Some(137));
    }

    /// Issue #1371 re-review N2: the per-backend `resources.source`
    /// provenance (tool, note explaining the gap, raw fields) is asserted
    /// directly, not stripped away by the historic field-equality helpers.
    #[test]
    fn backend_sources_name_their_tool_and_limits() {
        let pbs = "Job Id: 12345.vm\n    Job_Name = fastqc\n    job_state = C\n    \
Exit_status = 0\n    resources_used.walltime = 00:02:00\n    \
resources_used.mem = 65536kb\n    resources_used.cput = 00:03:30\n";
        let rec = parse_accounting(&ClusterBackend::Pbs, pbs).unwrap();
        let source = rec.resources.unwrap().source.unwrap();
        assert_eq!(source.backend, "pbs");
        assert_eq!(source.tool, "qstat -x");
        assert!(source.note.as_deref().unwrap().contains("scheduler wait"));
        assert_eq!(
            source
                .raw_fields
                .get("resources_used.walltime")
                .map(String::as_str),
            Some("00:02:00")
        );

        let sge = "qname all.q\njobnumber 12345\nexit_status 0\nru_wallclock 82\n\
ru_maxrss 262144\ncpu 164\n";
        let source = parse_accounting(&ClusterBackend::Sge, sge)
            .unwrap()
            .resources
            .unwrap()
            .source
            .unwrap();
        assert_eq!(source.backend, "sge");
        assert_eq!(source.tool, "qacct");
        assert!(source.note.as_deref().unwrap().contains("qacct reports"));
        assert_eq!(
            source.raw_fields.get("ru_wallclock").map(String::as_str),
            Some("82")
        );

        let lsf = "Job <12345>, User <bioinf>, Status <DONE>, Queue <normal>\n";
        let source = parse_accounting(&ClusterBackend::Lsf, lsf)
            .unwrap()
            .resources
            .unwrap()
            .source
            .unwrap();
        assert_eq!(source.backend, "lsf");
        assert_eq!(source.tool, "bacct");
        assert!(
            source
                .note
                .as_deref()
                .unwrap()
                .contains("terminal state only")
        );

        let scontrol = "JobId=12345 JobName=x\n   JobState=COMPLETED\n   ExitCode=0:0\n";
        let source = parse_scontrol(scontrol)
            .unwrap()
            .resources
            .unwrap()
            .source
            .unwrap();
        assert_eq!(source.backend, "slurm");
        assert_eq!(source.tool, "scontrol");
        assert!(
            source
                .note
                .as_deref()
                .unwrap()
                .contains("JobState/ExitCode only")
        );
        assert_eq!(
            source.raw_fields.get("JobState").map(String::as_str),
            Some("COMPLETED")
        );
        assert_eq!(
            source.raw_fields.get("ExitCode").map(String::as_str),
            Some("0:0")
        );
    }

    #[test]
    fn parses_bacct_status_lines() {
        // Arrange — bacct output carries a Status <...> line. LSF's
        // measurement columns vary between versions, so this backend stays
        // state-only rather than guessing.
        let done = "Job <12345>, User <bioinf>, Status <DONE>, Queue <normal>, Command <fastqc>\n";
        assert_eq!(
            stripped(parse_accounting(&ClusterBackend::Lsf, done)),
            Some(TerminalRecord::status_only(BackendJobStatus::Completed))
        );
        let exited = done.replace("DONE", "EXIT");
        assert_eq!(
            stripped(parse_accounting(&ClusterBackend::Lsf, &exited)),
            Some(TerminalRecord::status_only(BackendJobStatus::Failed))
        );
        let running = done.replace("Status <DONE>", "Status <RUN>");
        assert_eq!(parse_accounting(&ClusterBackend::Lsf, &running), None);
    }

    #[test]
    fn sge_state_table_is_shared_across_read_paths() {
        // The three SGE read paths (live table, `qstat -j` positional
        // pairing, driver poll) all route through one `sge_state` table —
        // the hand-copied versions had already drifted apart (`dr` was
        // Completed in the table, Unknown in `cluster status`).
        assert_eq!(sge_state("r"), BackendJobStatus::Running);
        assert_eq!(sge_state("t"), BackendJobStatus::Running);
        assert_eq!(sge_state("qw"), BackendJobStatus::Pending);
        assert_eq!(sge_state("h"), BackendJobStatus::Pending);
        assert_eq!(sge_state("Rq"), BackendJobStatus::Pending);
        assert_eq!(sge_state("P"), BackendJobStatus::Pending);
        // Issue #1786: deletion states are not a verdict — the job left the
        // queue while being torn down; the accounting probe decides.
        assert_eq!(sge_state("d"), BackendJobStatus::Unknown);
        assert_eq!(sge_state("dr"), BackendJobStatus::Unknown);
        assert_eq!(sge_state("dt"), BackendJobStatus::Unknown);
        assert_eq!(sge_state("dR"), BackendJobStatus::Unknown);
        assert_eq!(sge_state("Eqw"), BackendJobStatus::Failed);
        assert_eq!(sge_state("E"), BackendJobStatus::Failed);
        assert_eq!(sge_state("weird"), BackendJobStatus::Unknown);

        // The `qstat -j` positional pairing path reports the same verdicts
        // as the table path for the same state word.
        let report = status_report(
            &ClusterBackend::Sge,
            &["42".to_string()],
            "job_number: 42\nstate: dr\n",
        );
        assert_eq!(report[0].1, BackendJobStatus::Unknown);
    }

    #[test]
    fn parse_status_line_reads_batched_aws_describe_rows() {
        // The driver poll renders `id|STATE` rows via
        // `--query jobs[].join('|',[jobId,status])`; the shared parser must
        // read the same shape the standalone `cluster status` path emits.
        let (id, st) = parse_status_line(&ClusterBackend::AwsBatch, "abc-123|SUCCEEDED").unwrap();
        assert_eq!(id, "abc-123");
        assert_eq!(st, BackendJobStatus::Completed);
        assert_eq!(
            parse_status_line(&ClusterBackend::AwsBatch, "abc-123|FAILED")
                .unwrap()
                .1,
            BackendJobStatus::Failed
        );
        assert_eq!(
            parse_status_line(&ClusterBackend::AwsBatch, "abc-123|RUNNABLE")
                .unwrap()
                .1,
            BackendJobStatus::Pending
        );
    }

    #[test]
    fn parse_status_line_reads_k8s_jsonpath_and_gcp_tab_rows() {
        // `kubectl get job -o jsonpath={.metadata.name}|{...type}` emits
        // pipe rows with a condition word, and gcloud's
        // --format=value(name,state) emits tab rows — both must route
        // through the shared parser.
        let (id, st) =
            parse_status_line(&ClusterBackend::Kubernetes, "oxoflow-align|Complete").unwrap();
        assert_eq!(id, "oxoflow-align");
        assert_eq!(st, BackendJobStatus::Completed);
        assert_eq!(
            parse_status_line(&ClusterBackend::Kubernetes, "oxoflow-align|Failed")
                .unwrap()
                .1,
            BackendJobStatus::Failed
        );
        // No conditions yet: empty state parses as Unknown, not garbage.
        assert_eq!(
            parse_status_line(&ClusterBackend::Kubernetes, "oxoflow-align|")
                .unwrap()
                .1,
            BackendJobStatus::Unknown
        );
        let (id, st) =
            parse_status_line(&ClusterBackend::GcpBatch, "oxoflow-x-1\tSUCCEEDED").unwrap();
        assert_eq!(id, "oxoflow-x-1");
        assert_eq!(st, BackendJobStatus::Completed);
    }

    /// The CLI status view reads GCP through the same table as the poller:
    /// SCHEDULED is pending, CANCELLATION_IN_PROGRESS keeps running, and
    /// CANCELLED is terminal. These two states used to read Unknown in
    /// `cluster status` while settlement knew better.
    #[test]
    fn gcp_cli_status_view_matches_the_poller_state_table() {
        let cases = [
            ("QUEUED", BackendJobStatus::Pending),
            ("SCHEDULED", BackendJobStatus::Pending),
            ("RUNNING", BackendJobStatus::Running),
            ("CANCELLATION_IN_PROGRESS", BackendJobStatus::Running),
            ("SUCCEEDED", BackendJobStatus::Completed),
            ("FAILED", BackendJobStatus::Failed),
            ("DELETION_IN_PROGRESS", BackendJobStatus::Failed),
            ("CANCELLED", BackendJobStatus::Cancelled),
            ("STATE_UNSPECIFIED", BackendJobStatus::Unknown),
        ];
        for (state, expected) in cases {
            let line = format!("projects/p/locations/l/jobs/oxoflow-x\t{state}");
            let (id, status) = parse_status_line(&ClusterBackend::GcpBatch, &line).unwrap();
            assert_eq!(id, "oxoflow-x");
            assert_eq!(status, expected, "parse_status_line {state}");
            // And the request-anchored `cluster status` view (the path that
            // actually prints the row) agrees.
            assert_eq!(
                status_report(&ClusterBackend::GcpBatch, &["oxoflow-x".to_string()], &line),
                vec![("oxoflow-x".to_string(), expected)],
                "status_report {state}"
            );
            assert_eq!(gcp_job_status(state), expected, "shared table {state}");
        }
    }

    #[test]
    fn minted_gcp_job_ids_respect_the_63_char_cap() {
        let id = mint_gcp_job_id(
            "a-very-long-rule-directory-name-exceeding-gcp-limit-xyz",
            1_700_000_000_000,
        );
        assert!(id.len() <= 63, "id too long: {} ({})", id, id.len());
        assert!(id.starts_with("oxoflow-"));
        assert!(id.ends_with("-1700000000000"));
        // Short names pass through whole.
        let short = mint_gcp_job_id("align", 1);
        assert_eq!(short, "oxoflow-align-1");
    }

    #[test]
    fn gcp_fully_qualified_names_normalize_to_bare_ids() {
        // `gcloud --format=value(name,…)` prints
        // projects/p/locations/l/jobs/<id>; the bare id is what users (and
        // the submit path) speak, and a by-id status query must match.
        let (id, st) = parse_status_line(
            &ClusterBackend::GcpBatch,
            "projects/p/locations/us-central1/jobs/oxoflow-x-1\tSUCCEEDED",
        )
        .unwrap();
        assert_eq!(id, "oxoflow-x-1");
        assert_eq!(st, BackendJobStatus::Completed);
        // Bare ids pass through untouched.
        let (id2, _) = parse_status_line(&ClusterBackend::GcpBatch, "oxoflow-x-1|RUNNING").unwrap();
        assert_eq!(id2, "oxoflow-x-1");
    }

    #[test]
    fn cloud_job_listings_are_not_filtered_by_the_hpc_header_guard() {
        // The numeric-first guard exists to drop HPC table headers; cloud
        // ids are alphanumeric and were ALL filtered out before it was
        // backend-gated.
        let rows = parse_job_listing(
            &ClusterBackend::AwsBatch,
            "job-abc-123|SUCCEEDED\njob-def-456|RUNNING\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "job-abc-123");
        assert_eq!(rows[0].1, BackendJobStatus::Completed);
        // HPC keeps its header guard.
        assert!(
            parse_job_listing(
                &ClusterBackend::Pbs,
                "Job id  Name  User  Time Use  S  Queue\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn submit_invocation_hints_match_executor_shapes() {
        // The manual-submit hints must name the same invocation form
        // ClusterExecutor::submit issues per backend (the cloud backends
        // take manifest files, not script arguments).
        let dir = "out";
        assert_eq!(
            crate::cluster::submit_invocation_hint(&ClusterBackend::Slurm, dir, None),
            "sbatch --parsable out/*.sh"
        );
        assert_eq!(
            crate::cluster::submit_invocation_hint(&ClusterBackend::Kubernetes, dir, None),
            "kubectl create -f out/*.json"
        );
        assert!(
            crate::cluster::submit_invocation_hint(&ClusterBackend::AwsBatch, dir, None)
                .contains("for f in out/*.json")
        );
        assert!(
            crate::cluster::submit_invocation_hint(&ClusterBackend::AwsBatch, dir, None)
                .contains("aws batch submit-job --cli-input-json")
        );
        // gcloud takes a plain --config path (no file://), a positional
        // minted id, and the location where the profile has one.
        let gcp = crate::cluster::submit_invocation_hint(
            &ClusterBackend::GcpBatch,
            dir,
            Some("us-central1"),
        );
        assert!(gcp.contains("gcloud batch jobs submit"), "{gcp}");
        assert!(gcp.contains("--config \"$f\""), "{gcp}");
        assert!(!gcp.contains("file://"), "no URI scheme for gcloud: {gcp}");
        assert!(!gcp.contains("--query"), "gcloud has no --query: {gcp}");
        assert!(gcp.contains("--location 'us-central1'"), "{gcp}");
        // tccli is region-scoped from the Tencent zone.
        let tencent = crate::cluster::submit_invocation_hint(
            &ClusterBackend::TencentBatch,
            dir,
            Some("ap-shanghai-5"),
        );
        assert!(tencent.contains("tccli batch SubmitJob"), "{tencent}");
        assert!(tencent.contains("--region 'ap-shanghai'"), "{tencent}");
    }
    #[test]
    fn cancel_invocations_match_each_backends_cli_grammar() {
        let ids = vec!["a".to_string(), "b".to_string()];
        let k8s = cancel_invocations(&ClusterBackend::Kubernetes, &ids, None);
        assert_eq!(
            k8s,
            vec![(
                "kubectl".to_string(),
                vec![
                    "delete".to_string(),
                    "job".to_string(),
                    "a".to_string(),
                    "b".to_string()
                ]
            )]
        );
        // Scheduler-array CLIs take every id in one call.
        assert_eq!(
            cancel_invocations(&ClusterBackend::Slurm, &ids, None),
            vec![("scancel".to_string(), ids.clone())]
        );
        // Per-job cloud APIs get one invocation per id.
        let aws = cancel_invocations(&ClusterBackend::AwsBatch, &ids, None);
        assert_eq!(aws.len(), 2);
        assert!(aws[0].1.contains(&"--job-id".to_string()));
        // GCP cancels (CancelJob) instead of deleting: a deleted job's
        // describe answers NotFound, so the driver could only blind-settle
        // it. The location is what lets gcloud resolve a bare job id.
        let gcp = cancel_invocations(&ClusterBackend::GcpBatch, &ids, Some("us-central1"));
        assert_eq!(gcp.len(), 2);
        assert_eq!(gcp[1].1[2], "cancel");
        assert!(gcp[1].1.contains(&"--location=us-central1".to_string()));
        // Element handles are engine bookkeeping: cancelling both elements
        // of one job is ONE vendor call for the base id.
        let gcp_elements = cancel_invocations(
            &ClusterBackend::GcpBatch,
            &["job-1:0".to_string(), "job-1:1".to_string()],
            None,
        );
        assert_eq!(gcp_elements.len(), 1);
        assert_eq!(gcp_elements[0].1[3], "job-1");
        // Tencent's TerminateJob is region-scoped; the zone's region is
        // derived the same way submit derives it.
        let tencent =
            cancel_invocations(&ClusterBackend::TencentBatch, &ids, Some("ap-shanghai-5"));
        assert_eq!(tencent.len(), 2);
        assert_eq!(
            tencent[0].1,
            vec![
                "batch".to_string(),
                "TerminateJob".to_string(),
                "--JobId".to_string(),
                "a".to_string(),
                "--output".to_string(),
                "json".to_string(),
                "--region".to_string(),
                "ap-shanghai".to_string(),
            ]
        );
    }
}

#[cfg(test)]
mod placement_probe_tests {
    use super::*;
    use crate::backend::ExecutorBackend;

    /// Issue #1786: a deleting SGE job (`dr`) is not settled as Completed
    /// from the queue word — the poller consults `qacct` and reports the
    /// accounting verdict (Failed when `exit_status` is non-zero).
    #[tokio::test]
    #[cfg(unix)]
    async fn sge_deletion_state_polls_from_accounting() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "qstat",
            "printf 'job_number: 42\\nstate: dr\\n'",
        );
        write_scheduler_shim(
            bin.path(),
            "qacct",
            "printf 'jobnumber 42\\nexit_status 137\\nru_wallclock 2.000000\\nru_maxrss 1024.000000\\ncpu 0.500000\\n'",
        );
        let exec = ClusterExecutor::new(ClusterBackend::Sge, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let statuses = exec.poll(&["42".to_string()]).await.unwrap();
        assert_eq!(
            statuses.get("42"),
            Some(&BackendJobStatus::Failed),
            "a deleting job with a non-zero accounting exit must poll as Failed: {statuses:?}"
        );

        // Control: the same deleting state with a clean accounting exit is
        // Completed — the verdict comes from the store, not the queue word.
        let ok_bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            ok_bin.path(),
            "qstat",
            "printf 'job_number: 43\\nstate: dr\\n'",
        );
        write_scheduler_shim(
            ok_bin.path(),
            "qacct",
            "printf 'jobnumber 43\\nexit_status 0\\nru_wallclock 2.000000\\n'",
        );
        let exec = ClusterExecutor::new(ClusterBackend::Sge, cluster_config())
            .with_scheduler_dir(ok_bin.path().to_path_buf());
        let statuses = exec.poll(&["43".to_string()]).await.unwrap();
        assert_eq!(
            statuses.get("43"),
            Some(&BackendJobStatus::Completed),
            "a deleting job with exit_status 0 settles Completed: {statuses:?}"
        );
    }

    fn cluster_config() -> ClusterJobConfig {
        ClusterJobConfig {
            backend: ClusterBackend::Slurm,
            queue: Some("compute".into()),
            account: None,
            walltime: None,
            extra_args: vec![],
            name_scope: None,
            volume: None,
        }
    }

    fn write_scheduler_shim(dir: &Path, program: &str, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(program);
        std::fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // ── issue #1663: placement probe / submit adapters ────────────────────

    fn placement_rule(name: &str, threads: u32, memory: Option<&str>) -> crate::rule::Rule {
        let mut rule = crate::rule::Rule {
            name: name.to_string(),
            shell: Some("true".into()),
            ..Default::default()
        };
        rule.resources.threads = threads;
        rule.resources.memory = memory.map(str::to_string);
        rule
    }

    fn placement_raw(partitions: &[&str], strategy: &str) -> crate::config::ClusterPlacement {
        crate::config::ClusterPlacement {
            partitions: partitions.iter().map(|p| (*p).to_string()).collect(),
            strategy: Some(strategy.to_string()),
            ..Default::default()
        }
    }

    fn pinned_decision() -> crate::placement::PlacementDecision {
        crate::placement::PlacementDecision {
            partition: "gpu".to_string(),
            node: "gpu01".to_string(),
            source: crate::placement::SOURCE_PLACEMENT.to_string(),
            strategy: Some("first-fit".to_string()),
            fallback_reason: None,
            pinned_node: Some("gpu01".to_string()),
            reservation: None,
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn placement_probe_retries_transient_failure_then_succeeds() {
        let bin = tempfile::tempdir().unwrap();
        let count = bin.path().join("count");
        let body = format!(
            "n=$(cat {count} 2>/dev/null || echo 0); n=$((n+1)); echo \"$n\" > {count}\n\
             if [ \"$n\" -eq 1 ]; then echo 'transient controller error' >&2; exit 1; fi\n\
             echo 'NodeName=c1 CPUAlloc=0 CPUTot=8 RealMemory=10000 AllocMem=0 State=IDLE Partitions=compute CfgTRES=cpu=8,mem=10000M AllocTRES='\n\
             echo 'NodeName=g1 CPUAlloc=0 CPUTot=8 RealMemory=10000 AllocMem=0 State=IDLE Partitions=gpu CfgTRES=cpu=8,mem=10000M AllocTRES='",
            count = count.display()
        );
        write_scheduler_shim(bin.path(), "scontrol", &body);
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(placement_raw(&["compute", "gpu"], "most-free")))
            .unwrap();
        let rule = placement_rule("r", 1, Some("1G"));
        let decision = exec
            .choose_placement(&rule, 1)
            .await
            .unwrap()
            .expect("decision");
        assert_eq!(decision.source, crate::placement::SOURCE_PLACEMENT);
        assert_eq!(decision.partition, "compute");
        assert_eq!(decision.node, "c1");
        assert_eq!(
            std::fs::read_to_string(&count).unwrap().trim(),
            "2",
            "probe must retry exactly once after the transient failure"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn placement_probe_timeout_fails_closed_with_fallback_fail() {
        let bin = tempfile::tempdir().unwrap();
        let log = bin.path().join("calls");
        write_scheduler_shim(
            bin.path(),
            "scontrol",
            &format!(
                "echo \"$*\" >> {log}\nsleep 2\necho 'NodeName=c1 CPUAlloc=0 CPUTot=8 RealMemory=10000 State=IDLE Partitions=compute'",
                log = log.display()
            ),
        );
        let mut raw = placement_raw(&["compute"], "first-fit");
        raw.probe_timeout = Some("1s".to_string());
        raw.fallback = Some("fail".to_string());
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(raw))
            .unwrap();
        let rule = placement_rule("r", 1, None);
        let err = exec
            .choose_placement(&rule, 1)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("timed out after 1s") && err.contains("fallback = \"fail\""),
            "{err}"
        );
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 2, "bounded to two attempts: {calls}");
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn placement_probe_timeout_reports_fractional_duration_and_kills_process_group() {
        let bin = tempfile::tempdir().unwrap();
        let pid_file = bin.path().join("grandchild.pid");
        write_scheduler_shim(
            bin.path(),
            "scontrol",
            &format!(
                "sleep 30 &\necho $! > {pid}\nwait\n",
                pid = pid_file.display()
            ),
        );
        let mut raw = placement_raw(&["compute"], "first-fit");
        raw.probe_timeout = Some("500ms".to_string());
        raw.fallback = Some("fail".to_string());
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(raw))
            .unwrap();
        let started = std::time::Instant::now();
        let err = exec
            .choose_placement(&placement_rule("r", 1, None), 1)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("timed out after 500ms") && !err.contains("after 1s"),
            "fractional timeout must be reported accurately: {err}"
        );
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "bounded kill must finish promptly: {:?}",
            started.elapsed()
        );
        let pid_text = std::fs::read_to_string(&pid_file).unwrap_or_default();
        let pid = pid_text.trim().to_string();
        assert!(!pid.is_empty(), "shim should have recorded grandchild pid");
        let alive = |pid: &str| {
            std::process::Command::new("kill")
                .args(["-0", pid])
                .stderr(std::process::Stdio::null())
                .status()
                .map(|status| status.success())
                .unwrap_or(false)
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline && alive(&pid) {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            !alive(&pid),
            "process-group kill must terminate grandchildren (pid {pid})"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn placement_probe_failure_is_cached_for_the_run() {
        let bin = tempfile::tempdir().unwrap();
        let log = bin.path().join("calls");
        write_scheduler_shim(
            bin.path(),
            "scontrol",
            &format!("echo \"$*\" >> {log}\nexit 1", log = log.display()),
        );
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(placement_raw(&["compute"], "first-fit")))
            .unwrap();
        let rule = placement_rule("r", 1, Some("1G"));
        for i in 0..3 {
            let decision = exec
                .choose_placement(&rule, 1)
                .await
                .unwrap()
                .expect("fallback decision");
            assert_eq!(
                decision.source,
                crate::placement::SOURCE_FALLBACK_PROFILE_PARTITION,
                "call {i}"
            );
        }
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            calls.lines().count(),
            2,
            "a failed probe retries twice once, then serves cached failure: {calls}"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn placement_probe_malformed_output_retries_then_falls_back() {
        let bin = tempfile::tempdir().unwrap();
        let log = bin.path().join("calls");
        write_scheduler_shim(
            bin.path(),
            "scontrol",
            &format!("echo \"$*\" >> {log}\necho garbage", log = log.display()),
        );
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(placement_raw(&["compute"], "first-fit")))
            .unwrap();
        let rule = placement_rule("r", 1, None);
        let decision = exec
            .choose_placement(&rule, 1)
            .await
            .unwrap()
            .expect("decision");
        assert_eq!(
            decision.source,
            crate::placement::SOURCE_FALLBACK_PROFILE_PARTITION
        );
        assert_eq!(decision.partition, "compute");
        assert_eq!(decision.node, crate::placement::SCHEDULER_NODE);
        assert!(
            decision
                .fallback_reason
                .as_deref()
                .unwrap()
                .contains("NodeName"),
            "{decision:?}"
        );
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), 2, "bounded to two attempts: {calls}");
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn placement_probe_adapters_wire_pbs_sge_and_lsf_commands() {
        // PBS `pbsnodes -a`.
        let pbs_bin = tempfile::tempdir().unwrap();
        let pbsnodes_out = "\
p1
    state = free
    queue = gpu
    resources_available.ncpus = 16
    resources_available.mem = 64gb
    resources_assigned.ncpus = 0
    resources_assigned.mem = 0gb
";
        write_scheduler_shim(
            pbs_bin.path(),
            "pbsnodes",
            &format!("cat <<'EOF'\n{pbsnodes_out}EOF"),
        );
        let pbs = ClusterExecutor::new(ClusterBackend::Pbs, cluster_config())
            .with_scheduler_dir(pbs_bin.path().to_path_buf())
            .with_placement(Some(placement_raw(&["gpu"], "first-fit")))
            .unwrap();
        let pbs_decision = pbs
            .choose_placement(&placement_rule("p", 1, Some("1G")), 1)
            .await
            .unwrap()
            .expect("decision");
        assert_eq!(
            (pbs_decision.partition.as_str(), pbs_decision.node.as_str()),
            ("gpu", "p1")
        );

        // SGE `qhost -q -F`.
        let sge_bin = tempfile::tempdir().unwrap();
        let qhost = "\
HOSTNAME ARCH NCPU NSOCK LOAD_AVG MEMTOT MEMUSE SWAPTO SWAPUS
--------------------------------------------------------------
q1 lx-amd64 16 1 0.0 64.0G 1.0G - 0.0
   gpu.q B 0/0/4
";
        let qhost_body = format!("cat <<'EOF'\n{qhost}EOF");
        write_scheduler_shim(sge_bin.path(), "qhost", &qhost_body);
        let sge = ClusterExecutor::new(ClusterBackend::Sge, cluster_config())
            .with_scheduler_dir(sge_bin.path().to_path_buf())
            .with_placement(Some(placement_raw(&["gpu.q"], "first-fit")))
            .unwrap();
        let sge_decision = sge
            .choose_placement(&placement_rule("s", 1, Some("1G")), 1)
            .await
            .unwrap()
            .expect("decision");
        assert_eq!(
            (sge_decision.partition.as_str(), sge_decision.node.as_str()),
            ("gpu.q", "q1")
        );

        // LSF `bhosts` / `lshosts` / `lsload` / `bqueues`.
        let lsf_bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            lsf_bin.path(),
            "bhosts",
            "if [ \"$1\" = \"-gpu\" ]; then printf 'HOST_NAME ID MODEL MUSED MRSV NJOBS RUN SUSP RSV\\nla 0 L20 0M 0M 0 0 0 0\\n'; else printf 'HOST_NAME STATUS JL/U MAX NJOBS RUN SSUSP USUSP RSV\\nla ok - 16 0 0 0 0 0\\n'; fi",
        );
        write_scheduler_shim(
            lsf_bin.path(),
            "lshosts",
            "printf 'HOST_NAME type model cpuf ncpus maxmem maxswp server RESOURCES\\nla X86_64 Intel 100.0 16 64.0G - Yes (ngpus=2)\\n'",
        );
        write_scheduler_shim(
            lsf_bin.path(),
            "lsload",
            "printf 'HOST_NAME status r15s r1m r15m ut pg ls it tmp swp mem\\nla ok 0.0 0.0 0.0 0%% 0.0 0 0 10G 0G 60.0G\\n'",
        );
        write_scheduler_shim(
            lsf_bin.path(),
            "bqueues",
            "printf 'QUEUE: gpu\\n  HOSTS: la\\n'",
        );
        let lsf = ClusterExecutor::new(ClusterBackend::Lsf, cluster_config())
            .with_scheduler_dir(lsf_bin.path().to_path_buf())
            .with_placement(Some(placement_raw(&["gpu"], "first-fit")))
            .unwrap();
        let lsf_decision = lsf
            .choose_placement(&placement_rule("l", 1, Some("1G")), 1)
            .await
            .unwrap()
            .expect("decision");
        assert_eq!(
            (lsf_decision.partition.as_str(), lsf_decision.node.as_str()),
            ("gpu", "la")
        );
    }

    #[test]
    fn with_placement_rejects_non_hpc_backend() {
        let exec = ClusterExecutor::new(ClusterBackend::Kubernetes, cluster_config());
        let err = exec
            .with_placement(Some(placement_raw(&["gpu"], "first-fit")))
            .err()
            .expect("non-HPC placement must be rejected")
            .to_string();
        assert!(err.contains("only supported by HPC schedulers"), "{err}");
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn submit_with_placement_passes_scheduler_override_flags() {
        let script_dir = tempfile::tempdir().unwrap();
        let script = script_dir.path().join("job.sh");
        std::fs::write(&script, "#!/bin/bash\ntrue\n").unwrap();
        let decision = pinned_decision();
        let cases: [(&ClusterBackend, &str, &str, Vec<&str>); 4] = [
            (
                &ClusterBackend::Slurm,
                "sbatch",
                "echo 123",
                vec!["--parsable", "--partition=gpu", "--nodelist=gpu01"],
            ),
            (
                &ClusterBackend::Pbs,
                "qsub",
                "echo 456",
                vec!["-q", "gpu", "-l", "host=gpu01"],
            ),
            (
                &ClusterBackend::Sge,
                "qsub",
                "echo 'Your job 789 (\".\") has been submitted'",
                vec!["-q", "gpu", "-l", "h=gpu01"],
            ),
            (
                &ClusterBackend::Lsf,
                "bsub",
                "echo 'Job <321> is submitted to default queue <gpu>.'",
                vec!["-q", "gpu", "-m", "gpu01"],
            ),
        ];
        for (backend, program, reply, expected_prefix) in cases {
            let bin = tempfile::tempdir().unwrap();
            let log = bin.path().join("args");
            write_scheduler_shim(
                bin.path(),
                program,
                &format!(
                    "printf '%s\\n' \"$@\" > {log}\n{reply}",
                    log = log.display()
                ),
            );
            let config = ClusterJobConfig {
                backend: *backend,
                ..cluster_config()
            };
            let exec =
                ClusterExecutor::new(*backend, config).with_scheduler_dir(bin.path().to_path_buf());
            let id = exec
                .submit_with_placement(&script, Some(&decision))
                .await
                .unwrap();
            assert!(!id.is_empty(), "{backend}");
            let args: Vec<String> = std::fs::read_to_string(&log)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect();
            let mut expected: Vec<String> =
                expected_prefix.iter().map(|s| (*s).to_string()).collect();
            expected.push(script.to_string_lossy().into_owned());
            assert_eq!(args, expected, "{backend}");
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn pbs_torque_probe_uses_nodes_pin_flag_on_submit() {
        let script_dir = tempfile::tempdir().unwrap();
        let script_path = script_dir.path().join("job.sh");
        let rule = pbs_resource_rule("p");
        let job_config = ClusterJobConfig {
            backend: ClusterBackend::Pbs,
            queue: Some("gpu".into()),
            extra_args: vec!["-l software=genomics".to_string()],
            ..cluster_config()
        };
        let script = crate::cluster::generate_submit_script(
            &ClusterBackend::Pbs,
            &rule,
            "true",
            &job_config,
        )
        .unwrap();
        assert!(
            script.contains("#PBS -l nodes=1:ppn=8,mem=16384mb,gpu=1,walltime=02:00:00"),
            "{script}"
        );
        assert!(
            script.contains("#PBS -l software=genomics"),
            "extra PBS directive missing from generated script: {script}"
        );
        std::fs::write(&script_path, &script).unwrap();
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "pbsnodes",
            "cat <<'EOF'\n\
tq01\n    state = mixed\n    np = 16\n    ntype = cluster\n    status = rectime=1,ncpus=16,totmem=67108864kb,availmem=67108864kb\n    jobs = 0/1.job\n    gpus = 4\n    gpus_used = 0\nEOF",
        );
        let log = bin.path().join("qsub-args");
        write_scheduler_shim(
            bin.path(),
            "qsub",
            &format!(
                "printf '%s\\n' \"$@\" > {log}\necho 456",
                log = log.display()
            ),
        );
        let exec = ClusterExecutor::new(ClusterBackend::Pbs, job_config)
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(placement_raw(&["gpu"], "first-fit")))
            .unwrap();
        let decision = exec
            .choose_placement(&rule, 1)
            .await
            .unwrap()
            .expect("decision");
        assert_eq!(decision.node, "tq01");
        let id = exec
            .submit_with_placement(&script_path, Some(&decision))
            .await
            .unwrap();
        assert_eq!(id, "456");
        let args: Vec<String> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(
            args,
            vec![
                "-q".to_string(),
                "gpu".to_string(),
                "-l".to_string(),
                "nodes=tq01:ppn=8,mem=16384mb,gpu=1,walltime=02:00:00,software=genomics"
                    .to_string(),
                script_path.to_string_lossy().into_owned(),
            ],
            "TORQUE node pin must preserve generated and extra -l resources"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn pbs_pro_placement_preserves_script_resources_on_submit() {
        let script_dir = tempfile::tempdir().unwrap();
        let script_path = script_dir.path().join("job.sh");
        let rule = pbs_resource_rule("p");
        let job_config = ClusterJobConfig {
            backend: ClusterBackend::Pbs,
            queue: Some("gpu".into()),
            extra_args: vec!["-l software=genomics".to_string()],
            ..cluster_config()
        };
        let script = crate::cluster::generate_submit_script(
            &ClusterBackend::Pbs,
            &rule,
            "true",
            &job_config,
        )
        .unwrap();
        assert!(
            script.contains("#PBS -l nodes=1:ppn=8,mem=16384mb,gpu=1,walltime=02:00:00")
                && script.contains("#PBS -l software=genomics"),
            "generated and extra PBS -l directives missing: {script}"
        );
        std::fs::write(&script_path, &script).unwrap();
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "pbsnodes",
            "cat <<'EOF'\n\
p1\n    state = free\n    queue = gpu\n    ntype = PBS\n    resources_available.ncpus = 16\n    resources_available.mem = 64gb\n    resources_available.ngpus = 4\n    resources_assigned.ncpus = 0\n    resources_assigned.mem = 0kb\n    resources_assigned.ngpus = 0\nEOF",
        );
        let log = bin.path().join("qsub-args");
        write_scheduler_shim(
            bin.path(),
            "qsub",
            &format!(
                "printf '%s\\n' \"$@\" > {log}\necho 789",
                log = log.display()
            ),
        );
        let exec = ClusterExecutor::new(ClusterBackend::Pbs, job_config)
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(placement_raw(&["gpu"], "first-fit")))
            .unwrap();
        let decision = exec
            .choose_placement(&rule, 1)
            .await
            .unwrap()
            .expect("decision");
        assert_eq!(decision.node, "p1");
        let id = exec
            .submit_with_placement(&script_path, Some(&decision))
            .await
            .unwrap();
        assert_eq!(id, "789");
        let args: Vec<String> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect();
        assert_eq!(
            args,
            vec![
                "-q".to_string(),
                "gpu".to_string(),
                "-l".to_string(),
                "nodes=1:ppn=8,mem=16384mb,gpu=1,walltime=02:00:00,software=genomics,host=p1"
                    .to_string(),
                script_path.to_string_lossy().into_owned(),
            ],
            "PBS Pro node pin must keep generated and extra -l resources and host pin"
        );
        assert!(
            script.contains("nodes=1:ppn=8,mem=16384mb,gpu=1,walltime=02:00:00"),
            "{script}"
        );
    }

    fn pbs_resource_rule(name: &str) -> crate::rule::Rule {
        let mut rule = placement_rule(name, 8, Some("16G"));
        rule.resources.gpu = Some(1);
        rule.resources.time_limit = Some("2h".to_string());
        rule
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn array_chunk_reservation_releases_incrementally_via_executor() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "scontrol",
            "echo 'NodeName=n1 CPUAlloc=0 CPUTot=8 RealMemory=100000 AllocMem=0 FreeMem=90000 State=IDLE Partitions=p CfgTRES=cpu=8,mem=100000M AllocTRES='",
        );
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(placement_raw(&["p"], "first-fit")))
            .unwrap();
        let rule = placement_rule("arr", 2, Some("1G"));
        let decision = exec
            .choose_placement(&rule, 4)
            .await
            .unwrap()
            .expect("decision");
        assert!(decision.reservation.is_some());
        {
            let state = exec.placement_state.lock().unwrap();
            assert_eq!(state.reserved_on("n1").cpus, 8, "4 elements × 2 CPUs");
        }
        for expected in [6u64, 4, 2] {
            exec.release_placement(&decision).await;
            let state = exec.placement_state.lock().unwrap();
            assert_eq!(
                state.reserved_on("n1").cpus,
                expected,
                "each settled element releases only its own share"
            );
        }
        exec.release_placement(&decision).await;
        let state = exec.placement_state.lock().unwrap();
        assert!(state.is_empty(), "last element frees the chunk reservation");
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn submit_with_placement_scheduler_fallback_uses_native_multi_queue_syntax() {
        let script_dir = tempfile::tempdir().unwrap();
        let script = script_dir.path().join("job.sh");
        std::fs::write(&script, "#!/bin/bash\ntrue\n").unwrap();
        let pool_decision = crate::placement::PlacementDecision {
            partition: "cpu,gpu".to_string(),
            node: crate::placement::SCHEDULER_NODE.to_string(),
            source: crate::placement::SOURCE_FALLBACK_SCHEDULER.to_string(),
            strategy: Some("first-fit".to_string()),
            fallback_reason: Some("probe failed".to_string()),
            pinned_node: None,
            reservation: None,
        };
        let cases: [(&ClusterBackend, &str, &str, Vec<&str>); 3] = [
            (
                &ClusterBackend::Slurm,
                "sbatch",
                "echo 123",
                vec!["--parsable", "--partition=cpu,gpu"],
            ),
            (
                &ClusterBackend::Sge,
                "qsub",
                "echo 'Your job 789 (\".\") has been submitted'",
                vec!["-q", "cpu,gpu"],
            ),
            (
                &ClusterBackend::Lsf,
                "bsub",
                "echo 'Job <321> is submitted to default queue <gpu>.'",
                vec!["-q", "cpu gpu"],
            ),
        ];
        for (backend, program, reply, expected_prefix) in cases {
            let bin = tempfile::tempdir().unwrap();
            let log = bin.path().join("args");
            write_scheduler_shim(
                bin.path(),
                program,
                &format!(
                    "printf '%s\\n' \"$@\" > {log}\n{reply}",
                    log = log.display()
                ),
            );
            let config = ClusterJobConfig {
                backend: *backend,
                ..cluster_config()
            };
            let exec =
                ClusterExecutor::new(*backend, config).with_scheduler_dir(bin.path().to_path_buf());
            exec.submit_with_placement(&script, Some(&pool_decision))
                .await
                .unwrap();
            let args: Vec<String> = std::fs::read_to_string(&log)
                .unwrap()
                .lines()
                .map(str::to_string)
                .collect();
            let mut expected: Vec<String> =
                expected_prefix.iter().map(|s| (*s).to_string()).collect();
            expected.push(script.to_string_lossy().into_owned());
            assert_eq!(args, expected, "{backend}");
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn submit_with_placement_error_names_partition_and_node() {
        let script_dir = tempfile::tempdir().unwrap();
        let script = script_dir.path().join("job.sh");
        std::fs::write(&script, "#!/bin/bash\ntrue\n").unwrap();
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "sbatch",
            "echo 'sbatch: error: allocation failure' >&2\nexit 1",
        );
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let err = exec
            .submit_with_placement(&script, Some(&pinned_decision()))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("allocation failure"), "{err}");
        assert!(
            err.contains("chosen placement: partition 'gpu', node 'gpu01'"),
            "{err}"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn sge_qhost_falls_back_without_st_and_uses_decimal_gpu() {
        let bin = tempfile::tempdir().unwrap();
        let log = bin.path().join("args");
        write_scheduler_shim(
            bin.path(),
            "qhost",
            &format!(
                "echo \"$*\" >> {log}\n\
                 case \" $* \" in *\" -st \"*) echo 'qhost: illegal option -- s' >&2; exit 2;; esac\n\
                 printf 'HOSTNAME ARCH NCPU MEMTOT MEMUSE\\nnodeA lx-amd64 16 64G 1G\\n   gpu.q B 0/0/16\\n   hc:gpu=2.000000\\n'",
                log = log.display()
            ),
        );
        let mut raw = placement_raw(&["gpu.q"], "first-fit");
        raw.match_dims = Some(vec!["cpus".to_string(), "gpu".to_string()]);
        let exec = ClusterExecutor::new(ClusterBackend::Sge, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(raw))
            .unwrap();
        let mut rule = placement_rule("gpu", 1, None);
        rule.resources.gpu = Some(1);
        let decision = exec
            .choose_placement(&rule, 1)
            .await
            .unwrap()
            .expect("decision");
        assert_eq!(decision.partition, "gpu.q");
        assert_eq!(decision.node, "nodeA");
        let calls = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = calls.lines().collect();
        assert_eq!(lines.len(), 2, "first -st attempt then fallback: {calls}");
        assert!(
            lines[0].contains("-st") && !lines[1].contains("-st"),
            "{calls}"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn sge_qhost_st_success_path_uses_total_and_availability() {
        let bin = tempfile::tempdir().unwrap();
        let log = bin.path().join("args");
        write_scheduler_shim(
            bin.path(),
            "qhost",
            &format!(
                "echo \"$*\" >> {log}\n\
                 case \" $* \" in *\" -st \"*) printf 'HOSTNAME ARCH NCPU MEMTOT MEMUSE\\nnodeA lx-amd64 16 64G 1G\\n   gpu.q B 0/0/16\\n   hc:gpu=2.000000/4.000000\\n';; *) echo 'plain -F output should not be needed' >&2; exit 2;; esac",
                log = log.display()
            ),
        );
        let mut raw = placement_raw(&["gpu.q"], "first-fit");
        raw.match_dims = Some(vec!["cpus".to_string(), "gpu".to_string()]);
        raw.fallback = Some("fail".to_string());
        let exec = ClusterExecutor::new(ClusterBackend::Sge, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(raw))
            .unwrap();
        let mut two_gpus = placement_rule("gpu2", 1, None);
        two_gpus.resources.gpu = Some(2);
        let decision = exec
            .choose_placement(&two_gpus, 1)
            .await
            .unwrap()
            .expect("decision");
        assert_eq!(decision.partition, "gpu.q");
        assert_eq!(decision.node, "nodeA");
        exec.release_placement(&decision).await;

        // The `-st` output reports available=2/total=4: a 3-GPU request must
        // fail closed against the 2 available GPUs.
        let mut three_gpus = placement_rule("gpu3", 1, None);
        three_gpus.resources.gpu = Some(3);
        let err = exec
            .choose_placement(&three_gpus, 1)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("no usable eligible node"), "{err}");
        let calls = std::fs::read_to_string(&log).unwrap();
        let lines: Vec<&str> = calls.lines().collect();
        assert_eq!(lines.len(), 2, "{calls}");
        assert!(
            lines.iter().all(|line| line.contains("-q -F -st")),
            "both probes must succeed through -st without fallback: {calls}"
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn pending_reasons_query_is_bounded_by_probe_timeout() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(bin.path(), "squeue", "sleep 30");
        let mut raw = placement_raw(&["compute"], "first-fit");
        raw.probe_timeout = Some("500ms".to_string());
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf())
            .with_placement(Some(raw))
            .unwrap();
        let started = std::time::Instant::now();
        let reasons = exec.pending_reasons(&["1".to_string()]).await;
        assert!(reasons.is_empty(), "{reasons:?}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "pending-reason query must be bounded: {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn pending_reasons_parse_slurm_and_pbs() {
        let bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            bin.path(),
            "squeue",
            "printf '123|Resources\\n456_1|Priority\\n789|None\\n'",
        );
        let exec = ClusterExecutor::new(ClusterBackend::Slurm, cluster_config())
            .with_scheduler_dir(bin.path().to_path_buf());
        let reasons = exec
            .pending_reasons(&["123".to_string(), "456_1".to_string(), "789".to_string()])
            .await;
        assert_eq!(reasons.get("123").map(String::as_str), Some("Resources"));
        assert_eq!(reasons.get("456_1").map(String::as_str), Some("Priority"));
        assert!(
            !reasons.contains_key("789"),
            "None is not a reason: {reasons:?}"
        );

        let pbs_bin = tempfile::tempdir().unwrap();
        write_scheduler_shim(
            pbs_bin.path(),
            "qstat",
            "printf 'Job Id: 77.pbs\\n    Job_Name = x\\n    comment = Not Running: Insufficient resources\\n'",
        );
        let pbs = ClusterExecutor::new(ClusterBackend::Pbs, cluster_config())
            .with_scheduler_dir(pbs_bin.path().to_path_buf());
        let reasons = pbs.pending_reasons(&["77".to_string()]).await;
        assert_eq!(
            reasons.get("77").map(String::as_str),
            Some("Not Running: Insufficient resources"),
            "{reasons:?}"
        );
    }
}
