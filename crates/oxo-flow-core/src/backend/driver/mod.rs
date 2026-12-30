//! BackendDriver: executes a [`ScheduledPlan`] through an [`ExecutorBackend`].
//!
//! The driver never decides *what* to run: the caller computes `to_run` from
//! the shared invalidation predicates (run_preview). It submits waves of at
//! most `max_submitted` in-flight jobs, polls, and maps scheduler states to
//! [`JobRecord`]s — the same record type the local executor produces, so
//! checkpoint semantics are identical.
//!
//! The run loop is split into phase modules so each phase names the state it
//! touches: `run` owns the round state and failure propagation, `submit`
//! dispatches ready rules, `settle` polls and settles terminal jobs, and
//! `round` decides whether a round ends the run.

use super::{ExecutorBackend, ScheduledPlan, ScheduledRule, TerminalRecord, write_private};
use crate::error::{OxoFlowError, Result};
use crate::executor::{JobRecord, JobStatus};
use crate::resource_ledger::{ResourceSource, ResourceUsage};
use chrono::{DateTime, Utc};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod round;
mod run;
mod settle;
mod submit;

#[cfg(test)]
mod tests;

/// Behaviour knobs for [`BackendDriver::run`].
#[derive(Debug, Clone)]
pub struct DriverConfig {
    /// Jobs in flight at once (pending + running). Submissions top up to
    /// this cap as slots free.
    pub max_submitted: usize,
    /// Maximum scheduler array size (SLURM MaxArraySize, commonly 1001):
    /// larger scatter groups are chunked into several arrays (issue #74
    /// phase 3).
    pub max_array_size: usize,
    /// Disable automatic array grouping — every instance submits as its
    /// own job (the pre-phase-3 behavior).
    pub no_arrays: bool,
    /// Delay between scheduler polls.
    pub poll_interval: Duration,
    /// Overall wall-clock budget; `None` = run until terminal states.
    pub poll_timeout: Option<Duration>,
    /// How long a job must be in flight before the blind-settlement guard
    /// starts counting (issue #244): accounting stores legitimately lag —
    /// slurmdbd can take tens of seconds to surface a record — so the
    /// guard must never race a slow-but-alive store. `UNKNOWN_SETTLE_
    /// ROUNDS` consecutive blind rounds AFTER this grace settle the job
    /// as Failed with an unknown exit code.
    pub unknown_settle_grace: Duration,
    /// Watch channel delivering an interrupt request (Ctrl-C / SIGTERM /
    /// SIGHUP). `Some(Some(signal))` cancels every in-flight job, records
    /// them as interrupted, and ends the run with
    /// [`OxoFlowError::Cancelled`]; `None` (or `Some(None)`) leaves the
    /// driver polling to terminal states. The receiver is cloned into the
    /// driver; the sender stays with the caller's signal watcher.
    pub cancel: Option<tokio::sync::watch::Receiver<Option<CancelSignal>>>,
    /// `-k/--keep-going` (issue #1093 F2b): a required rule's failure is
    /// recorded but does not cancel jobs already in flight. The driver
    /// finishes them, keeps dispatching every independent ready instance
    /// until the queue drains, and leaves dependents of the failed rule
    /// blocked — the caller still fails the run because a required rule
    /// failed. `false` keeps the local executor's
    /// abort-on-first-required-failure default: the first required failure
    /// cancels every in-flight job and suppresses any further submission
    /// wave (issue #1634), so queued independent rules and dependents are
    /// never dispatched. If rules remain unrun when the queue empties, the
    /// driver returns [`OxoFlowError::RequiredFailureHalt`] naming the
    /// original failed rule (and its scheduler exit code when accounting
    /// reported one); if every rule already reached a terminal state, the
    /// driver returns its records and the caller grades the run by their
    /// counts.
    ///
    /// This gates ONLY the required-failure decision: interrupts
    /// ([`Self::cancel`]) and driver-internal errors always cancel every
    /// in-flight job.
    pub keep_going: bool,
}

/// An interrupt request delivered through [`DriverConfig::cancel`].
///
/// Core-side mirror of the CLI's `InterruptSignal` (the CLI module is
/// private and core must not depend on the CLI crate).
#[derive(Debug, Clone)]
pub struct CancelSignal {
    /// Canonical name, e.g. `"SIGINT"` — surfaces in skip_reason and events.
    pub signal_name: &'static str,
    /// Raw signal number, e.g. `2` — recorded on the job record.
    pub signum: i32,
}

impl CancelSignal {
    /// Process exit convention for signal termination: 128 + signum.
    pub fn exit_code(&self) -> i32 {
        128 + self.signum
    }
}

impl Default for DriverConfig {
    fn default() -> Self {
        Self {
            max_submitted: 50,
            max_array_size: 1001,
            no_arrays: false,
            poll_interval: Duration::from_secs(5),
            poll_timeout: None,
            unknown_settle_grace: Duration::from_secs(90),
            cancel: None,
            keep_going: false,
        }
    }
}

/// Checkpoint completion hook: returns the names of newly created rule
/// instances, or an error that fails the checkpoint rule.
pub type CheckpointHook<'a> = Box<dyn FnMut(&str) -> Result<Vec<String>> + Send + 'a>;

/// Plan-merge hook: folds newly created instances into the plan (the
/// caller's re-expansion has already produced them).
pub type PlanMerge<'a> = Box<dyn FnMut(&mut ScheduledPlan, &[String]) -> Result<()> + Send + 'a>;

/// Submit hook: records a rule as RUNNING in the caller's checkpoint the
/// moment its job is accepted — a crashed driver then leaves truthful
/// pending state instead of nothing (issue #136 H6, terminal-state-only
/// recording). Errors are logged, not fatal.
///
/// `(rule, job_id, array_base)`: `array_base` is `Some(base)` for a job-array
/// element, whose cancel/poll target is the base id on schedulers that report
/// arrays only by base (issue #1427 — the caller persists it so a resume can
/// re-attach through the right handle).
pub type SubmitHook = Box<
    dyn FnMut(
            String,
            String,
            Option<String>,
            Option<crate::placement::PlacementDecision>,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>
        + Send,
>;

/// Settle hook: observes every terminal [`JobRecord`] the moment the driver
/// reconciles it.
///
/// The cluster path uses this to fold completions into the checkpoint
/// incrementally (issue #1083): folding only after `run` returns lost every
/// completion when the driver was killed, leaving the restart with no
/// trustworthy state. Errors are logged, not fatal — a checkpoint write
/// failure must not abort a run whose jobs are already executing.
pub type SettleHook<'a> = Box<
    dyn FnMut(
            JobRecord,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>>
        + Send
        + 'a,
>;

/// Cost-budget gate hook (issue #1400): awaited once per dispatch round,
/// before the submit wave. `Some(message)` when the declared
/// `[resource_budget] max_cost` stop condition holds — the driver then
/// stops submitting NEW ready rules (jobs already in flight settle
/// honestly, they are never killed) and, once nothing is in flight and
/// rules remain pending, ends the run with [`OxoFlowError::Config`]
/// carrying `message` (the caller maps that to the observable
/// `cost_budget_exceeded` outcome). `None` keeps dispatching.
///
/// Async because the caller's accrual reads live checkpoint state behind
/// an async mutex; the driver awaits the gate inline, next to the submit
/// wave, so the decision sees the current round's settled records.
pub type CostGateHook<'a> = Box<
    dyn FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>>
        + Send
        + 'a,
>;

/// Outcome of a dispatch-time [`WhenGateHook`] consult (issue #1627).
///
/// Mirrors the local executor's execution-time gate decisions, including the
/// two `JoinError` cases (see `executor/process.rs` issue #374): a panicked
/// evaluator is a rule failure, never a false-condition skip, and an
/// interrupted evaluator is a cancellation with no persisted verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhenGateDecision {
    /// Condition true (or no condition): submit the rule.
    Run,
    /// Condition evaluated false: record `Skipped` with this reason, release
    /// dependents, and free the submission slot.
    Skip(String),
    /// Evaluator failed (panicked task): record `Failed` with no when
    /// verdict; dependents stay blocked. Matches the local executor's
    /// panicked-evaluator record (`exit_code = -1`, stderr text).
    Failed {
        /// Process exit code recorded for the failure (`Some(-1)` for a
        /// panicked evaluator).
        exit_code: Option<i32>,
        /// Failure detail stored in the record's stderr.
        stderr: String,
    },
    /// Evaluation was interrupted/cancelled: record `Cancelled` with this
    /// reason and no when verdict; dependents are not released.
    Cancelled(String),
}

/// Dispatch-time `when` gate hook (issue #1627): consulted for each rule
/// immediately before the driver submits it, once its declared dependencies
/// have settled and their outputs exist. [`WhenGateDecision::Run`] submits
/// the rule; [`WhenGateDecision::Skip`] records it as `Skipped` (no scheduler
/// job) and lets dependents proceed — the same semantics as the local
/// executor's execution-time gate. A failure or cancellation decision is
/// recorded like the equivalent local terminal record and never persisted as
/// a when-false verdict. The gate owns the evaluation policy (config, workflow
/// root, workdir, wildcard scope), so this crate only carries the callback
/// shape.
///
/// Async because the evaluation reads files for runtime functions
/// (`reads_count` / `wc_lines` / `file_size` / `regex_extract` / `json_value`) and the
/// caller may move that I/O onto the blocking pool.
pub type WhenGateHook<'a> = Box<
    dyn FnMut(
            &ScheduledRule,
        )
            -> std::pin::Pin<Box<dyn std::future::Future<Output = WhenGateDecision> + Send + 'a>>
        + Send
        + 'a,
>;

/// Runtime-discovered `output_pattern` hook (issue #1581): invoked when a
/// rule settles as completed, with the rule name. The hook runs the shared
/// discovery pass (a no-op for non-producers) and returns any newly
/// instantiated consumer rule names. An error fails the settling rule with
/// the same diagnostic the local path records; returned names are merged
/// through [`DriverOptions::merge`] and scheduled (mirroring checkpoint
/// re-entry).
pub type OutputPatternHook<'a> = Box<
    dyn FnMut(
            String,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<Vec<String>>> + Send + 'a>,
        > + Send
        + 'a,
>;

/// Per-run hooks: checkpoint re-entry (issue #78 P3).
pub struct DriverOptions<'a> {
    /// Run directory root: `events.jsonl` + `jobs/<rule>/` below it.
    pub run_dir: &'a Path,
    /// Invoked when a `checkpoint = true` rule completes.
    pub on_checkpoint: Option<CheckpointHook<'a>>,
    /// Merges newly created instances into the plan; called when
    /// `on_checkpoint` returns names.
    pub merge: Option<PlanMerge<'a>>,
    /// Sensitive config values masked out of recorded job commands
    /// (issue #99 B1, cluster path — mirrors the local executor's
    /// capture-boundary masking).
    pub sensitive_values: &'a [String],
    /// Invoked after each successful submission `(rule, job_id)`.
    pub on_submit: Option<SubmitHook>,
    /// Invoked as each job settles with its terminal record (issue #1083).
    pub on_settle: Option<SettleHook<'a>>,
    /// Runtime-discovered `output_pattern` fan-out (issue #1581): invoked
    /// when a rule completes successfully; returns any newly instantiated
    /// consumer rule names, merged via [`DriverOptions::merge`].
    pub output_pattern: Option<OutputPatternHook<'a>>,
    /// Cost-budget dispatch gate (issue #1400): called once per round
    /// before the submit wave. `Some(message)` stops NEW dispatch; the
    /// message rides in the terminal [`OxoFlowError::Config`] once the
    /// in-flight wave drains (see [`CostGateHook`]).
    pub cost_gate: Option<CostGateHook<'a>>,
    /// Dispatch-time `when` gate (issue #1627): called for each rule right
    /// before submission, after its dependencies have settled. `Some(reason)`
    /// marks the rule skipped (when-false) without submitting it; `None`
    /// proceeds. Mirrors the local executor's execution-time gate so
    /// runtime-flipped mutually exclusive variants do not all submit.
    pub when_gate: Option<WhenGateHook<'a>>,
}

/// Executes a static plan through a backend.
pub struct BackendDriver {
    backend: Arc<dyn ExecutorBackend>,
    config: DriverConfig,
}

#[derive(Clone)]
struct InFlight {
    rule: String,
    /// Backend the plan selected for this rule (issue #1605), carried onto
    /// every JobRecord the driver produces for it.
    selected_backend: Option<String>,
    submitted_at: DateTime<Utc>,
    /// Base array job id for element submissions (`None` = a plain job).
    /// Polling/cancelling targets the base for schedulers that report
    /// arrays only by their base id (PBS/LSF/SGE — issue #136 H4).
    array_base: Option<String>,
    /// Private env file carrying this job's routed sensitive values
    /// (issue #1120 / RB-12). Removed as soon as the driver observes the job
    /// terminal — or by the run-end sweep if the driver itself exits first.
    env_file: Option<PathBuf>,
    /// Placement decision this submission was made with (issue #1663).
    /// `None` when `[cluster.placement]` is not configured.
    placement: Option<crate::placement::PlacementDecision>,
}

/// Scheduler-visible array-grouping signature shared by the driver (which
/// batches ready rule instances into one scheduler array) and the dry-run
/// placement resolver (which previews the same chunked decisions). Two
/// instances are array-eligible only when every directive a scheduler could
/// split on agrees, their template and dependency set match, and they run in
/// the same workdir; the environment is included so conda vs docker
/// instances never share an array.
pub fn array_group_signature(
    rule: &crate::rule::Rule,
    template: &str,
    dependencies: &[String],
    workdir: &std::path::Path,
) -> String {
    let mut deps = dependencies.to_vec();
    deps.sort();
    format!(
        "{template}|{}|{}|{}|{}|{}|{:?}|{}|{}",
        rule.effective_threads(),
        rule.effective_memory().unwrap_or_default(),
        rule.resources.time_limit.as_deref().unwrap_or_default(),
        rule.resources.partition.as_deref().unwrap_or_default(),
        rule.resources
            .gpu_spec
            .as_ref()
            .map(|g| format!("{:?}", g))
            .unwrap_or_else(|| rule
                .resources
                .gpu
                .map(|n| n.to_string())
                .unwrap_or_default()),
        rule.environment,
        deps.join(","),
        workdir.display(),
    )
}

/// Scheduler-visible directive signature: two instances are array-eligible
/// only when every directive a scheduler could split on agrees (issue #74
/// phase 3). The environment is included — conda vs docker instances must
/// never share an array.
fn array_key(sr: &ScheduledRule) -> String {
    array_group_signature(&sr.rule, &sr.template, &sr.dependencies, &sr.workdir)
}

/// Do two instances depend on the same set of rules?
///
/// Order-insensitive on purpose: the dependency list is assembled from DAG
/// edges and `depends_on`, so two instances of one template can carry the
/// same producers in a different order. Comparing the vectors directly (as
/// this used to) meant a second-level fan-out — whose deps arrive in
/// discovery order — silently never grouped into an array.
fn same_dependencies(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().all(|d| b.contains(d))
}

/// How many polls a job may sit in PENDING before the driver says so again.
/// With the default 5s poll interval this is one line per minute — enough
/// to tell a full partition from a hung driver without drowning the log.
const PENDING_HEARTBEAT_ROUNDS: u32 = 12;

/// How many consecutive blind rounds (invisible to the live queue AND the
/// accounting/terminal probes) a job may sit in before the driver settles
/// it as Failed with an unknown exit code (issue #244). At the default 5s
/// poll interval this is 3 minutes — long enough for a slow accounting
/// store to catch up, short enough that a slurmdbd-less cluster cannot
/// poll forever.
const UNKNOWN_SETTLE_ROUNDS: u32 = 36;

impl BackendDriver {
    pub fn new(backend: Arc<dyn ExecutorBackend>, config: DriverConfig) -> Self {
        Self { backend, config }
    }

    /// Fair-dispatch ordering (issue #134): the cluster counterpart of the
    /// local priority aging — ready rules are sorted by effective priority
    /// (declared + rounds waited), so fresh high-priority arrivals cannot
    /// starve a producer parked at the submission cap. Effective-priority
    /// ties follow the plan's [`DispatchKeys`](crate::scheduler::DispatchKeys)
    /// — name order by default, sample-aware ordering under `[engine]
    /// dispatch_order = "sample"` (issue #1089). The caller ages the tail
    /// that is NOT submitted this round.
    fn aged_ready_order(
        ready: Vec<String>,
        plan: &ScheduledPlan,
        waited: &HashMap<String, i32>,
    ) -> Vec<String> {
        let mut ready = ready;
        ready.sort_by(|a, b| {
            let pa = plan.rules.get(a).map(|sr| sr.rule.priority).unwrap_or(0)
                + waited.get(a).copied().unwrap_or(0);
            let pb = plan.rules.get(b).map(|sr| sr.rule.priority).unwrap_or(0)
                + waited.get(b).copied().unwrap_or(0);
            pb.cmp(&pa).then_with(|| plan.dispatch.cmp_names(a, b))
        });
        ready
    }

    /// The scheduler ids a cancellation would target: an element cancels via
    /// its array BASE id (qdel/bkill do not understand `{base}_{index}` —
    /// issue #136 H4), and each target appears once.
    pub(super) fn cancel_targets(jobs: &[(String, String, Option<String>)]) -> Vec<String> {
        let mut targets: Vec<String> = Vec::new();
        for (id, _rule, base) in jobs {
            let target = base.clone().unwrap_or_else(|| id.clone());
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
        targets
    }

    /// Attempt every unique cancel target in `jobs`, returning the scheduler
    /// targets the backend confirmed cancelled and the unresolved ones (with
    /// the scheduler-reported error text), both in first-seen order.
    /// Unconfirmed targets may still be running and must never be reported as
    /// cancelled (issue #1156, ledger CL-01).
    async fn cancel_inflight_outcomes(
        &self,
        jobs: &[(String, String, Option<String>)],
    ) -> (Vec<String>, Vec<(String, String)>) {
        let mut confirmed = Vec::new();
        let mut unresolved: Vec<(String, String)> = Vec::new();
        for id in Self::cancel_targets(jobs) {
            match self.backend.cancel(&id).await {
                Ok(()) => confirmed.push(id),
                Err(error) => {
                    tracing::warn!(
                        job = %id,
                        error = %error,
                        "scheduler cancel failed — the job may still be running"
                    );
                    unresolved.push((id, error.to_string()));
                }
            }
        }
        (confirmed, unresolved)
    }

    /// Cancel every job in `jobs` (`(job_id, rule_name, array_base)` triples),
    /// attempting every target even when an earlier one fails. Returns an
    /// error naming exactly the jobs the scheduler did NOT confirm cancelled:
    /// those may still be running, and a caller must never report them as
    /// cancelled (issue #1156, ledger CL-01).
    pub async fn cancel_inflight(&self, jobs: &[(String, String, Option<String>)]) -> Result<()> {
        let (_, unresolved) = self.cancel_inflight_outcomes(jobs).await;
        if unresolved.is_empty() {
            Ok(())
        } else {
            Err(cancel_unresolved_error(&unresolved))
        }
    }

    /// Cancel every accepted job before returning a terminal driver error.
    /// Errors after submission must never leave billable scheduler jobs
    /// running after `run` has already returned to its caller.
    ///
    /// The returned error names the accepted scheduler job ids and their
    /// cancel outcome: confirmed cancellations say so, and a failed cleanup
    /// is appended as "may still be running: <ids>" instead of being
    /// silently swallowed (issue #1156, ledger CL-01). The original failure
    /// text is always preserved.
    async fn fail_with_cancel<T>(
        &self,
        inflight: &HashMap<String, InFlight>,
        error: OxoFlowError,
    ) -> Result<T> {
        let jobs: Vec<(String, String, Option<String>)> = inflight
            .iter()
            .map(|(id, f)| (id.clone(), f.rule.clone(), f.array_base.clone()))
            .collect();
        let targets = Self::cancel_targets(&jobs);
        if targets.is_empty() {
            return Err(error);
        }
        match self.cancel_inflight(&jobs).await {
            Ok(()) => Err(append_error_context(
                error,
                &format!(
                    "accepted scheduler job(s) cancelled: {}",
                    targets.join(", ")
                ),
            )),
            Err(cancel_error) => Err(append_error_context(error, &cancel_error.to_string())),
        }
    }

    /// Execute exactly `to_run` on `plan`, returning one [`JobRecord`] per
    /// rule. Errors are terminal: everything in flight is cancelled and the
    /// error propagates (partial state lives in the run directory). The one
    /// exception is [`OxoFlowError::Cancelled`] — an interrupt delivered via
    /// [`DriverConfig::cancel`] — which carries the interrupted job records
    /// itself so the caller can persist them before exiting.
    ///
    /// Sensitive env files this run wrote are swept on EVERY exit path —
    /// success, terminal error, interrupt (issue #1120 / ledger RB-12), so an
    /// inspected or restarted run directory never leaves a recoverable value.
    pub async fn run(
        &self,
        plan: &mut ScheduledPlan,
        to_run: &HashSet<String>,
        opts: DriverOptions<'_>,
    ) -> Result<Vec<JobRecord>> {
        let run_dir = opts.run_dir.to_path_buf();
        // A resume (or a caller reusing a directory after a crash) may find
        // env files from a previous process that never reached its sweep.
        sweep_sensitive_env_files(&run_dir);
        let result = self.run_inner(plan, to_run, opts).await;
        sweep_sensitive_env_files(&run_dir);
        result
    }
}

/// Fail-fast halt state (issue #1634): latched when a `required = true` rule
/// fails while [`DriverConfig::keep_going`] is false. Once set, the driver
/// dispatches no further submission wave; any jobs still in flight were
/// targeted for cancellation at failure time and drain to terminal. If rules
/// remain unrun when the queue empties, the run ends with
/// [`OxoFlowError::RequiredFailureHalt`] naming this original failed rule
/// (with its scheduler exit code when the accounting store reported one)
/// rather than continuing with independent ready rules. When every rule
/// already reached a terminal state (for example the failed rule had only
/// blocked dependents), the driver returns its records and the caller grades
/// the run by their counts instead.
#[derive(Debug, Clone)]
struct RequiredFailure {
    /// The required rule whose failure triggered the halt.
    rule: String,
    /// The scheduler-reported exit code for that failure, when known.
    exit_code: Option<i32>,
    /// Live in-flight job/element ids the backend confirmed cancelled,
    /// deduplicated across rounds. An array-base cancel contributes every
    /// live element it covers, so the terminal message counts jobs, not
    /// scheduler targets. Scheduler-side cancellations (for example
    /// preemption) never enter this set.
    cancelled_jobs: BTreeSet<String>,
    /// Scheduler targets whose cancel attempt was not confirmed — they may
    /// still be running. Named as failed attempts in the terminal message,
    /// never counted as cancelled.
    unconfirmed_targets: BTreeSet<String>,
}

/// Mutable state of one driver run, threaded through the round phases (see
/// `BackendDriver::run`). The phases borrow only the fields they touch, so
/// each one names exactly the state it mutates.
struct RunState<'d, 'o> {
    /// The driver whose backend and knobs every phase consults.
    driver: &'d BackendDriver,
    /// The plan being executed. The checkpoint re-entry merge hook mutates it
    /// when a completed rule creates new instances.
    plan: &'d mut ScheduledPlan,
    /// Rules this invocation must execute; re-entry adds newly created
    /// instances.
    to_run_set: HashSet<String>,
    /// Caller hooks and the run directory.
    opts: DriverOptions<'o>,
    /// The `events.jsonl` append handle.
    events: std::fs::File,
    /// One record per settled rule.
    records: Vec<JobRecord>,
    /// Terminal state of every settled rule.
    done: HashMap<String, JobStatus>,
    /// Accepted jobs awaiting a terminal verdict.
    inflight: HashMap<String, InFlight>,
    /// Rules skipped because an upstream failed. Tracked separately from
    /// `done`'s Skipped status so the dependency gate can tell "blocked"
    /// (must not release downstream rules) from "skipped as complete"
    /// (up-to-date / non-schedulable — may release). Transitive: a rule
    /// blocked this round blocks its own dependents next round.
    blocked: HashSet<String>,
    /// Priority aging (issue #134): each round a ready rule spends beyond
    /// the cap adds +1 to its effective priority.
    waited_rounds: HashMap<String, i32>,
    /// Array index: base job id -> element instance names, accumulated in
    /// memory and persisted after each change (issue #136 H3 — the
    /// read-modify-write pattern could lose earlier chunks).
    /// BTreeMap: index.json is a user-visible, diff-able run artifact —
    /// HashMap iteration is process-random and the key order shuffles
    /// across restarts (issue #471).
    array_index: BTreeMap<String, Vec<String>>,
    /// Path of the persisted `array_index` (`index.json`).
    index_path: PathBuf,
    /// Consecutive polls each job has been seen waiting (PENDING, or not
    /// yet reported by the scheduler) — drives the queue-wait heartbeat.
    pending_rounds: HashMap<String, u32>,
    /// Consecutive polls a job has been invisible to BOTH the live queue
    /// and the accounting/terminal probes (issue #244 guard).
    unknown_rounds: HashMap<String, u32>,
    /// The run's stable `VAR -> value` table for routed `sensitive = true`
    /// values. The plan carries only the `${OXO_FLOW_SENSITIVE_<n>}`
    /// references; an HPC backend needs the values to write each job's
    /// private env file (issue #1120 / RB-12). Same helper, same ordering
    /// the plan routing used, so the names cannot disagree.
    sensitive_bindings: Vec<(String, String)>,
    /// Cost-budget stop message (issue #1400): latched once the caller's
    /// gate fires so a later, partially-costed total can never un-stop a
    /// run the operator already budget-capped.
    cost_stop: Option<String>,
    /// Fail-fast halt (issue #1634): latched on the first required-rule
    /// failure while `keep_going` is false. Suppresses every subsequent
    /// submission wave; the run ends with this original failure.
    required_failure: Option<RequiredFailure>,
    /// Absolute wall-clock deadline derived from `DriverConfig::poll_timeout`.
    deadline: Option<Instant>,
}

/// Format the terminal error for scheduler targets whose cancellation was
/// not confirmed. The unresolved ids are named verbatim and never reported as
/// cancelled (issue #1156, ledger CL-01).
fn cancel_unresolved_error(unresolved: &[(String, String)]) -> OxoFlowError {
    let named = unresolved
        .iter()
        .map(|(id, _)| id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let first_error = unresolved
        .first()
        .map_or("unknown", |(_, error)| error.as_str());
    OxoFlowError::Config {
        message: format!(
            "failed to cancel {} scheduler job(s) — they may still be running: {} (scheduler error: {})",
            unresolved.len(),
            named,
            first_error
        ),
    }
}

/// Append `context` to an error's message, preserving the original failure
/// text so the cause stays first and greppable (e.g. the exact run-dir file
/// that could not be written). Used to attach the scheduler cancel outcome
/// to a terminal driver error — a failed cleanup must never be reported as
/// a successful cancellation (issue #1156, ledger CL-01).
fn append_error_context(error: OxoFlowError, context: &str) -> OxoFlowError {
    match error {
        OxoFlowError::Config { message } => OxoFlowError::Config {
            message: format!("{message}; {context}"),
        },
        other => OxoFlowError::Config {
            message: format!("{other}; {context}"),
        },
    }
}

/// Is every dependency of `name` satisfied?
///
/// A dependency outside `to_run` is satisfied by definition: the caller's
/// invalidation analysis decided it is already complete, so it is never
/// submitted and never lands in `done`. Requiring it there would wedge every
/// partial re-run — resume after a failure, an edit to a downstream rule,
/// `--target` on a leaf — into the stall branch below with nothing submitted.
///
/// A dependency in `blocked` is NOT satisfied even though `done` records it
/// as Skipped: that Skipped means "an upstream failed", so releasing
/// downstream rules would run them against stale or missing inputs and
/// record success (live audit finding — a gather rule completed after its
/// whole prep array failed). Only genuinely up-to-date skips — which never
/// enter `to_run` — may satisfy a dependency.
fn deps_ok(
    name: &str,
    done: &HashMap<String, JobStatus>,
    to_run: &HashSet<String>,
    plan: &ScheduledPlan,
    blocked: &HashSet<String>,
) -> bool {
    plan.rules.get(name).is_none_or(|sr| {
        sr.dependencies.iter().all(|d| {
            !to_run.contains(d)
                || (!blocked.contains(d)
                    && matches!(done.get(d), Some(JobStatus::Success | JobStatus::Skipped)))
        })
    })
}

fn record_t(status: &JobStatus) -> &'static str {
    match status {
        JobStatus::Success => "COMPLETED",
        JobStatus::Failed => "FAILED",
        JobStatus::Skipped => "SKIPPED",
        JobStatus::Cancelled => "CANCELLED",
        _ => "UNKNOWN",
    }
}

/// Append one event to `events.jsonl`.
///
/// Every line carries an RFC 3339 `ts`. Ordering alone cannot answer the
/// questions the log exists for — how long a job waited in the queue, where
/// a run's wall-clock actually went, what was in flight when the driver
/// died — and the timestamp has to be written at emit time because nothing
/// downstream can reconstruct it afterwards.
fn emit(events: &mut std::fs::File, t: &str, rule: &str, job: Option<&str>, reason: Option<&str>) {
    emit_with_placement(events, t, rule, job, reason, None);
}

/// [`emit`] with an optional placement decision (issue #1663): the event
/// line gains a `placement` object (`partition`, `node`, `source`,
/// optional `strategy`/`fallback_reason`). Schema-additive.
fn emit_with_placement(
    events: &mut std::fs::File,
    t: &str,
    rule: &str,
    job: Option<&str>,
    reason: Option<&str>,
    placement: Option<&crate::placement::PlacementDecision>,
) {
    let ts = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    // serde_json, not Rust's {finding} Debug (#536): Debug escapes control
    // bytes as \u{1} (invalid JSON) — commands embed arbitrary user shell
    // text and reason embeds scheduler stderr.
    let mut obj = serde_json::json!({
        "ts": ts,
        "t": t,
        "rule": rule,
    });
    if let Some(j) = job {
        obj["job"] = serde_json::Value::String(j.to_string());
    }
    if let Some(r) = reason {
        obj["reason"] = serde_json::Value::String(r.to_string());
    }
    if let Some(p) = placement {
        obj["placement"] = serde_json::to_value(p).unwrap_or(serde_json::Value::Null);
    }
    if let Err(e) = writeln!(events, "{obj}") {
        // The events stream is the cluster run's audit trail — silently
        // swallowing write failures (full disk, closed handle) truncated
        // the trail with no warning anywhere, defeating the post-mortem
        // analysis this file exists for (audit #655). Warn once; the run
        // itself continues unaffected.
        use std::sync::atomic::{AtomicBool, Ordering};
        static EMIT_WARNED: AtomicBool = AtomicBool::new(false);
        if !EMIT_WARNED.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                "cluster events.jsonl write failed — the event trail from here on is incomplete: {e}"
            );
        }
    }
}

#[allow(dead_code)]
fn write_status(job_dir: &Path, job_id: &str, command: &str, state: &str) -> Result<()> {
    write_status_full(job_dir, job_id, command, state, None, None, None)
}

fn write_status_with_placement(
    job_dir: &Path,
    job_id: &str,
    command: &str,
    state: &str,
    placement: Option<&crate::placement::PlacementDecision>,
) -> Result<()> {
    write_status_full(job_dir, job_id, command, state, None, None, placement)
}

/// Remove every private secret env file below `run_dir/jobs` (issue #1120 /
/// ledger RB-12).
///
/// Runs at the start of a driver run (a crashed predecessor may have left
/// files behind, and a resume reuses the directory) and on every exit path.
/// The per-job removal in the settle loop is the normal case; this is the
/// backstop that also covers cancellation, driver errors, and interrupts.
fn sweep_sensitive_env_files(run_dir: &Path) {
    fn walk(dir: &Path) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path);
            } else if path
                .file_name()
                .is_some_and(|name| name == std::ffi::OsStr::new(super::SENSITIVE_ENV_FILE_NAME))
            {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    walk(&run_dir.join("jobs"));
}

/// Write `jobs/<instance>/status.json`.
///
/// Terminal writes carry the accounting record plus the submit and
/// observation timestamps, so the file answers on its own what the job cost.
/// `queue_wait_secs` is derived here rather than left to the reader: it is
/// submit-to-observed minus the scheduler's `Elapsed`, and that subtraction
/// is the only way to separate time spent waiting from time spent running —
/// the driver never sees the moment a job starts. It is an upper bound: the
/// poll interval and the accounting grace period both land inside it.
fn write_status_full(
    job_dir: &Path,
    job_id: &str,
    command: &str,
    state: &str,
    times: Option<(DateTime<Utc>, DateTime<Utc>)>,
    acct: Option<TerminalRecord>,
    placement: Option<&crate::placement::PlacementDecision>,
) -> Result<()> {
    std::fs::create_dir_all(job_dir).map_err(|e| OxoFlowError::Config {
        message: format!("cannot create {}: {e}", job_dir.display()),
    })?;
    // serde_json, not {heading} Debug — same reasoning as `emit` (#536):
    // `command` carries arbitrary user shell text whose control bytes made
    // status.json unparseable.
    let json_string = |v: &str| serde_json::Value::String(v.to_string()).to_string();
    let mut fields = vec![
        format!(r#""state":{}"#, json_string(state)),
        format!(r#""job_id":{}"#, json_string(job_id)),
        format!(r#""command":{}"#, json_string(command)),
    ];
    if let Some(placement) = placement {
        fields.push(format!(
            r#""placement":{}"#,
            serde_json::to_string(placement).unwrap_or_else(|_| "{}".to_string())
        ));
    }
    if let Some((submitted, observed)) = times {
        let fmt = |t: DateTime<Utc>| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        fields.push(format!(r#""submitted_at":"{}""#, fmt(submitted)));
        fields.push(format!(r#""finished_at":"{}""#, fmt(observed)));
        if let Some(elapsed) = acct.as_ref().and_then(|a| a.elapsed_secs) {
            let wait = (observed - submitted)
                .num_seconds()
                .saturating_sub(elapsed as i64)
                .max(0);
            fields.push(format!(r#""queue_wait_secs":{wait}"#));
        }
    }
    if let Some(a) = acct {
        if let Some(code) = a.exit_code {
            fields.push(format!(r#""exit_code":{code}"#));
        }
        if let Some(secs) = a.elapsed_secs {
            fields.push(format!(r#""elapsed_secs":{secs}"#));
        }
        if let Some(mb) = a.max_rss_mb {
            fields.push(format!(r#""max_rss_mb":{mb}"#));
        }
        if let Some(secs) = a.cpu_seconds {
            fields.push(format!(r#""cpu_seconds":{secs}"#));
        }
    }
    let body = format!("{{{}}}", fields.join(","));
    write_private(job_dir.join("status.json").as_path(), body.as_bytes())
}

/// Normalized resource record for a settled rule (issue #1371): the exact
/// peak-RSS bytes (from the accounting store's MB figure), I/O, scheduler
/// wait, and node/core allocation, always carrying a source.
///
/// With no accounting record at all, the source still names the backend and
/// says explicitly that nothing was reported — a cloud backend whose API
/// exposes no usage numbers must not look like a measured zero.
fn terminal_resources(backend: &str, acct: Option<&TerminalRecord>) -> Option<ResourceUsage> {
    match acct {
        Some(record) => {
            let usage = record.resources.clone().unwrap_or_default();
            let source = usage.source.unwrap_or_else(|| ResourceSource {
                backend: backend.to_string(),
                tool: "none".to_string(),
                version: None,
                note: Some(
                    "the accounting record carried no resource measurements for this job"
                        .to_string(),
                ),
                raw_fields: BTreeMap::new(),
            });
            Some(ResourceUsage {
                max_rss_bytes: record.max_rss_mb.map(|mb| mb.saturating_mul(1024 * 1024)),
                // Persisted here too so a FAILED/CANCELLED rule keeps the
                // CPU the scheduler measured (it has no benchmark record).
                cpu_seconds: record.cpu_seconds.map(|secs| secs as f64),
                source: Some(source),
                ..usage
            })
        }
        None => Some(ResourceUsage::source_only(ResourceSource {
            backend: backend.to_string(),
            tool: "none".to_string(),
            version: None,
            note: Some(
                "no scheduler accounting record was available for this job; resource \
                 measurements are unknown, not zero"
                    .to_string(),
            ),
            raw_fields: BTreeMap::new(),
        })),
    }
}

/// Withdraw an array aggregate's per-process resource numbers from one
/// element's record (issue #1132 / RB-06): the I/O, wait, and allocation
/// belong to whichever element the store reported as the array, not to this
/// one. The source is kept with a note naming the aggregate so the ledger
/// can explain the unknown metrics.
fn withheld_array_resources(aggregate: &TerminalRecord) -> Option<ResourceUsage> {
    let usage = aggregate.resources.clone()?;
    let mut source = usage.source;
    if let Some(source) = &mut source {
        source.note = Some(
            "accounting record is the array aggregate; per-element resource values withheld"
                .to_string(),
        );
    }
    Some(ResourceUsage {
        source,
        ..ResourceUsage::default()
    })
}

/// Push a Failed record for a rule whose checkpoint re-entry hook errored
/// (issue #78): the manifest is unreadable, so the rule counts as failed
/// even though the backend reported the job Completed. Returns the record
/// so the settle-hook fire sites can pass it to the caller's fold (#1083).
fn return_record_failure(
    records: &mut Vec<JobRecord>,
    done: &mut HashMap<String, JobStatus>,
    f: &InFlight,
    e: &OxoFlowError,
) -> JobRecord {
    let record = JobRecord {
        selected_backend: f.selected_backend.clone(),
        resources: None,
        signal: None,
        rule: f.rule.clone(),
        status: JobStatus::Failed,
        enqueued_at: Some(f.submitted_at),
        started_at: Some(f.submitted_at),
        finished_at: Some(Utc::now()),
        exit_code: Some(1),
        stdout: None,
        stderr: None,
        command: None,
        retries: 0,
        skip_reason: Some(format!("re-entry manifest: {e}")),
        max_rss_mb: None,
        cpu_seconds: None,
        caption: None,
    };
    records.push(record.clone());
    done.insert(f.rule.clone(), JobStatus::Failed);
    record
}

/// Job-directory-safe rule names: alphanumerics plus `. _ - =` survive,
/// everything else becomes `_` (rule names already use `_` separators; the
/// `=` keeps the greppable `jobs/<rule>/<key>=<value>` layout from #74).
fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '=') {
                c
            } else {
                '_'
            }
        })
        .collect()
}
