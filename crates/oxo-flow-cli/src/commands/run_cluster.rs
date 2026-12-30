//! `run --profile <NAME>` cluster path (issue #74 phase 2).
//!
//! Submission, tracking, and checkpoint bookkeeping for a workflow executed
//! through a scheduler instead of the local executor. The engine's decisions
//! are not re-derived here: the will-run set comes from `preview_run_plan` —
//! the same producer `dry-run` uses, and the set `BackendDriver`'s #78
//! acceptance test already pins submissions to — and job execution belongs to
//! `BackendDriver`. This module is the glue between them.

use crate::commands::run::counts::{
    OutcomeBucket, RunCounts, blocked_cause, blocked_detail_display, classify_record_outcome,
    classify_status_outcome, failure_reason, human_counts_body, is_fail_fast_cancellation,
    is_fail_fast_collateral_cancel, rule_required, status_from_rule_run,
};
use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::backend::ScheduledPlan;
use oxo_flow_core::backend::ScheduledRule;
use oxo_flow_core::backend::SingularitySifOptions;
use oxo_flow_core::backend::cluster::ClusterExecutor;
use oxo_flow_core::backend::driver::{BackendDriver, CancelSignal, DriverConfig, DriverOptions};
use oxo_flow_core::cluster::{ClusterBackend, ClusterJobConfig};
use oxo_flow_core::config::{ClusterProfile, WorkflowConfig};
use oxo_flow_core::dag::WorkflowDag;
use oxo_flow_core::environment::{EnvironmentResolver, SingularitySifMemo};
use oxo_flow_core::executor::checkpoint::{
    BenchmarkRecord, CheckpointState, ClusterJobRecord, ClusterRunRecord,
};
use oxo_flow_core::executor::{JobRecord, JobStatus};
use oxo_flow_core::rule::Rule;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::Mutex;

/// `--provenance` bookkeeping for the cluster path (issue #1093 F1).
///
/// The local executor records output checksums as each rule completes; a
/// cluster checkpoint used to record none because the flag never reached
/// this path. [`fold_record`] now mirrors that recording at its settle
/// point, and this tracker carries what the fold needs to know about the
/// run: whether checksums were requested, how many were recorded (drives
/// the zero-result warning), and which rules were already hashed — the
/// same record is folded twice on the normal path (settle hook, then the
/// post-run loop) and outputs can be hundreds of GB.
///
/// Hashing itself runs OFF the driver's poll loop: the settle hook is
/// awaited inline between polls, so hashing a large output there would
/// stall scheduling, signal handling, and the submission of dependents.
/// Each eligible rule schedules one background task; [`Self::join_pending`]
/// settles them before the run reports its result.
pub(crate) struct ClusterProvenance {
    pub requested: bool,
    recorded: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    rules_hashed: std::sync::Mutex<HashSet<String>>,
    pending: tokio::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>,
    /// In-run content-hash memo (issue #1520 OPT-04): created WITH this
    /// run's provenance state and dropped with it — one artifact is read
    /// at most once per run across the settle-time output manifest,
    /// provenance digests, and the twice-invoked fold input snapshot.
    /// Never shared across runs.
    content_memo: std::sync::Arc<oxo_flow_core::executor::content_hash_memo::ContentHashMemo>,
}

impl ClusterProvenance {
    pub fn new(requested: bool) -> Self {
        Self {
            requested,
            recorded: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            rules_hashed: std::sync::Mutex::new(HashSet::new()),
            pending: tokio::sync::Mutex::new(Vec::new()),
            content_memo: std::sync::Arc::new(
                oxo_flow_core::executor::content_hash_memo::ContentHashMemo::new(),
            ),
        }
    }

    /// Checksums recorded so far. Only meaningful after [`Self::join_pending`].
    pub fn recorded(&self) -> usize {
        self.recorded.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Await every scheduled hashing task. Called before the run reports
    /// its result so the zero-checksum warning sees the final count.
    pub async fn join_pending(&self) {
        let handles: Vec<tokio::task::JoinHandle<()>> =
            std::mem::take(&mut *self.pending.lock().await);
        for handle in handles {
            let _ = handle.await;
        }
    }
}

/// Everything the cluster path needs from `run_command`'s scope.
pub(crate) struct ClusterRunArgs<'a> {
    pub config: &'a WorkflowConfig,
    pub dag: &'a WorkflowDag,
    pub order: &'a [String],
    pub checkpoint: &'a Arc<Mutex<CheckpointState>>,
    pub checkpoint_path: &'a Path,
    pub workdir: &'a Path,
    /// Directory containing the workflow file: anchor for relative
    /// `[[references]]` source paths and relative `environment =` paths
    /// (issue #1580 — the reference auto-build runs on the submit host
    /// before any job is dispatched, via the same helper the local path
    /// calls).
    pub workflow_dir: &'a Path,
    /// `--skip-ref-build`: honored on the cluster path too, matching the
    /// local executor's reference auto-build gate (issue #1580).
    pub skip_ref_build: bool,
    pub wildcard_values: &'a HashMap<String, String>,
    /// Profile name this cluster run was launched with (`--profile`, or the
    /// profile `resume` resolved from the checkpoint). Recorded in the
    /// checkpoint (issue #1427) so a later `resume` can re-resolve the same
    /// profile without asking the operator to retype it.
    pub profile_name: &'a str,
    pub sensitive_keys: &'a HashSet<String>,
    /// Sensitive config values masked out of recorded job commands
    /// (issue #99 B1, cluster path).
    pub sensitive_values: &'a [String],
    /// Rules the run's invalidation analysis already forced. The local
    /// executor receives this set to bypass its freshness gate; the cluster
    /// path unions it into the submission set for the same reason.
    pub force_rules: &'a HashSet<String>,
    /// `--max-submitted`: a one-off override of the profile's queue cap.
    pub max_submitted: Option<usize>,
    pub rerun: bool,
    pub resume_failed: bool,
    /// `-k/--keep-going` (issue #1093 F2b): a required rule's failure is
    /// recorded and still fails the run, but must not cancel jobs already
    /// in flight — the driver finishes them and keeps dispatching ready
    /// independent instances until the queue drains, while dependents of
    /// the failed rule stay blocked. Interrupts and driver errors still
    /// cancel everything.
    pub keep_going: bool,
    /// `--cache-dir`: env cache location (falls back to the same
    /// `workdir/.oxo-flow/env-cache` default the local executor uses, so
    /// the two execution paths share env state — issue #136 tier-2 audit).
    pub cache_dir: Option<PathBuf>,
    /// `--skip-env-setup`: honored by the local executor for rule
    /// environments. On the cluster path rule environments are prepared inside
    /// each job script on compute nodes, and this flag also disables
    /// submit-host singularity SIF pulls — a pull URI missing from the env
    /// cache must be pre-staged or mapped via `[cluster.singularity_sifs]`, or
    /// submission fails before any job is submitted (issue #1600 review).
    /// Reference-build environments declared on `[[references]]` are still
    /// prepared on the submit host, matching the local executor (which also
    /// does not pass `skip_env_setup` to `auto_build_references`).
    pub skip_env_setup: bool,
    /// `--ai-recover`: supported by the local loop only; the cluster path
    /// has no AI recovery. A request is announced at submit time, never
    /// silently accepted.
    pub ai_recover: bool,
    /// `--provenance` / per-rule `checksum = "…"`: recorded by
    /// [`fold_record`] for every completed rule, mirroring the local
    /// executor (issue #1093 F1).
    pub provenance: &'a ClusterProvenance,
    /// Resolved run scratch directory (`[engine] tmp_dir` /
    /// `OXO_FLOW_TMPDIR`, issues #907 + #1013 C2): exported as
    /// `TMPDIR`/`TMP`/`TEMP` into every cluster job shell, matching the
    /// local executor's process-env injection.
    pub tmp_dir: Option<&'a Path>,
    /// Issue #1426: `resume`'s strict output verification (`false` for
    /// plain `run` and `--trust-mtime`). A rule the plan would skip is
    /// submitted instead when its recorded output manifest does not verify,
    /// so a resumed cluster checkpoint cannot reuse a damaged artifact
    /// merely because it exists.
    pub strict_output_verification: bool,
    /// Live workflow config shared with the driver's runtime discovery and
    /// merge hooks (issue #1581): `output_pattern` fan-out mutates the
    /// config mid-run, so settle bookkeeping reads the expanded snapshot.
    pub shared_config: Arc<std::sync::Mutex<WorkflowConfig>>,
    /// Consumer instances discovered at runtime and merged into the plan
    /// (issue #1581) — unioned into progress/cost accounting and the final
    /// required-rule outcome check.
    pub discovered: Arc<std::sync::Mutex<HashSet<String>>>,
}

/// Outcome of a cluster run, mirroring what the local loop reports.
///
/// The counters are the shared [`RunCounts`] contract (issue #1655): a blocked
/// dependent contributes to `blocked` and to its primary bucket (`skipped` for
/// failed-upstream / best-effort blocking, `failed` for a required rule
/// blocked by a skipped-optional chain per #1624).
pub(crate) struct ClusterRunSummary {
    pub counts: RunCounts,
    /// `128 + signum` of the signal that interrupted the run (SIGINT→130,
    /// SIGTERM→143, SIGHUP→129), or `None` for an ordinary terminal
    /// outcome. Carried out of [`run_on_cluster`] so the caller ends the
    /// process the way the local executor does: an interrupt is never a
    /// successful run, even when every interrupted rule was
    /// `required = false`.
    pub interrupt_exit_code: Option<i32>,
    /// #1400 structured cost-budget detail, present whenever the cluster
    /// cost gate fired (the driver stops NEW dispatch; in-flight jobs settle
    /// honestly) or, since issue #1837, when the run completed under
    /// `on_unknown = "report"` with an unknown accrual (the reported
    /// residual). `None` for every ordinary run so the JSON summary stays
    /// byte-identical to before.
    pub cost_budget: Option<serde_json::Value>,
    /// Review F2 (#1400): `true` only when the DRIVER ended the run on the
    /// latched cost stop (its `Config` error carrying the gate's message) —
    /// the "halted with work stranded" outcome that reports
    /// `cost_budget_exceeded`. A run whose every record reached a terminal
    /// state while the cap was breached keeps `false`: it ends by its own
    /// counts (`completed`/`failed`) with `cost_budget` attached for
    /// visibility, mirroring the local completion path.
    pub cost_halt: bool,
    /// Structured per-rule failure reasons, matching the local completion
    /// path's `Failed rules:` block. For a failed/cancelled/timed-out
    /// `output_pattern` producer, each pending consumer enters here with
    /// `"not instantiated — output_pattern producer '<name>' failed"` (issue
    /// #1581 review, parity with `commands/run/scheduler_loop.rs`).
    pub failures: Vec<(String, String)>,
    /// Rules blocked by an upstream dependency, as `(rule, dependency)` pairs
    /// matching the local `Blocked rules (did not run):` listing (issue
    /// #1655). A fallback detail may carry the raw skip reason when the
    /// blocking dependency cannot be resolved.
    pub blocked_rules: Vec<(String, String)>,
    /// Driver-internal failure (non-cost) that ended the run after some
    /// records settled. Carried out so the caller still emits a real `--json`
    /// summary and failure webhook before returning the CLI error (issue
    /// #1655 review SHOULD-FIX 5).
    pub driver_error: Option<String>,
}

impl ClusterRunSummary {
    pub(crate) fn new() -> Self {
        Self {
            counts: RunCounts::default(),
            interrupt_exit_code: None,
            cost_budget: None,
            cost_halt: false,
            failures: Vec::new(),
            blocked_rules: Vec::new(),
            driver_error: None,
        }
    }

    pub fn is_success(&self) -> bool {
        self.counts.failed == 0
            && self.interrupt_exit_code.is_none()
            && !self.cost_halt
            && self.driver_error.is_none()
    }
}

/// Translate a `[cluster]` profile into the job config the renderer uses.
///
/// `backend` is the only required key: without it there is no scheduler to
/// submit to, and guessing one would submit real jobs to the wrong place.
fn job_config(cluster: &ClusterProfile) -> Result<(ClusterBackend, ClusterJobConfig)> {
    let backend_name = cluster.backend.as_deref().ok_or_else(|| {
        anyhow::anyhow!(
            "profile has a [cluster] block without `backend` — set backend = \"slurm\" \
             (or pbs/sge/lsf)"
        )
    })?;
    let backend = ClusterBackend::from_str(backend_name).map_err(|_| {
        anyhow::anyhow!(
            "unknown cluster backend '{backend_name}' — expected {}",
            oxo_flow_core::cluster::SUPPORTED_BACKENDS_HINT
        )
    })?;
    let volume = cluster.volume.clone();
    // Issue #1787: Kubernetes AND the cloud batch backends render
    // `[cluster.volume]` (cloud arrays require it); HPC schedulers see the
    // submit host's filesystem directly and fail closed instead of silently
    // ignoring a declaration. One shared validator keeps this rule and
    // `cluster submit` from drifting.
    oxo_flow_core::cluster::validate_volume_for_backend(volume.as_ref(), backend)
        .map_err(|message| anyhow::anyhow!("{message}"))?;
    validate_singularity_sifs(&cluster.singularity_sifs, backend)?;
    if let Some(placement) = &cluster.placement {
        oxo_flow_core::placement::validate_placement(placement, backend)
            .map_err(|message| anyhow::anyhow!("{message}"))?;
    }
    // Issue #1794: `partition`, `account` and `extra_args` are interpolated
    // into scheduler directives (`#SBATCH`/`#PBS`/`#$`/`#BSUB`); reject
    // control characters, option-shaped values and non-flag extra args at
    // plan time as well as in the renderers.
    oxo_flow_core::cluster::validate_cluster_directives(
        cluster.partition.as_deref(),
        cluster.account.as_deref(),
        &cluster.extra_args,
    )
    .map_err(|message| anyhow::anyhow!("{message}"))?;
    Ok((
        backend,
        ClusterJobConfig {
            backend,
            queue: cluster.partition.clone(),
            account: cluster.account.clone(),
            walltime: cluster.walltime.clone(),
            extra_args: cluster.extra_args.clone(),
            name_scope: None,
            volume,
        },
    ))
}

/// Validate `[cluster.singularity_sifs]` shape for `backend` (issue #1600):
/// keys must be pull URIs (`contains("://")`), values absolute non-empty paths,
/// and the mapping is only supported on HPC schedulers (slurm/pbs/sge/lsf).
/// File existence is checked only when a planned rule actually uses an entry
/// (a shared profile map may hold entries for other workflows).
pub(crate) fn validate_singularity_sifs(
    mapping: &std::collections::BTreeMap<String, String>,
    backend: ClusterBackend,
) -> Result<()> {
    if mapping.is_empty() {
        return Ok(());
    }
    if !backend.is_hpc_scheduler() {
        anyhow::bail!(
            "[cluster.singularity_sifs] is only used by HPC schedulers \
             (slurm, pbs, sge, lsf) — backend '{backend}' would ignore it"
        );
    }
    for (uri, path) in mapping {
        if !uri.contains("://") {
            anyhow::bail!(
                "[cluster.singularity_sifs] key '{uri}' must be a pull URI \
                 (e.g. docker://image:tag or https://depot.galaxyproject.org/singularity/...)"
            );
        }
        if path.is_empty() {
            anyhow::bail!(
                "[cluster.singularity_sifs] '{uri}' maps to an empty path — set an absolute \
                 SIF path on a filesystem shared with the compute nodes"
            );
        }
        if !Path::new(path).is_absolute() {
            anyhow::bail!(
                "[cluster.singularity_sifs] '{uri}' maps to relative path '{path}' — the SIF \
                 path must be absolute (compute nodes resolve it from their own filesystem)"
            );
        }
    }
    Ok(())
}

/// Fail before any submission when a rule declares more than the workflow's
/// own `[resource_budget]` allows.
///
/// Only an explicit cap gates — auto-detected machine limits are advice, not
/// a threshold, the same contract the local path applies to
/// `--max-threads`/`--max-memory`. A job that alone exceeds the budget its
/// workflow declares can never be scheduled inside it; on a scheduler the
/// queue rejects it (or runs it into swap) long after the submit, so saying
/// so here — with every offender named — beats discovering it mid-run.
fn check_budget(
    plan: &ScheduledPlan,
    to_run: &HashSet<String>,
    budget: &oxo_flow_core::config::ResourceBudget,
) -> Result<()> {
    // A cap that cannot be read is not "no cap": gating on `u64::MAX` would
    // silently wave every rule through.
    let memory_cap = budget
        .max_memory
        .as_deref()
        .map(|m| {
            oxo_flow_core::scheduler::parse_memory_mb(m)
                .map(|mb| (m, mb))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "[resource_budget] max_memory = '{m}' is not a memory figure — use e.g. 64G"
                    )
                })
        })
        .transpose()?;
    let mut breaches: Vec<String> = Vec::new();
    for name in to_run {
        let Some(sr) = plan.rules.get(name) else {
            continue; // not schedulable — skipped later, nothing to submit
        };
        let rule = &sr.rule;
        if let Some((cap, cap_mb)) = memory_cap
            && let Some(requested) = rule.effective_memory()
            && oxo_flow_core::scheduler::parse_memory_mb(requested).is_some_and(|mb| mb > cap_mb)
        {
            breaches.push(format!(
                "rule '{name}' requests {requested} but [resource_budget] max_memory = {cap}"
            ));
        }
        if let Some(cap) = budget.max_threads
            && rule.effective_threads() > cap
        {
            breaches.push(format!(
                "rule '{name}' requests {} threads but [resource_budget] max_threads = {cap}",
                rule.effective_threads()
            ));
        }
    }
    if breaches.is_empty() {
        return Ok(());
    }
    Err(anyhow::anyhow!(
        "[resource_budget] exceeded by {} — nothing was submitted:\n  {}",
        oxo_flow_core::plural(breaches.len(), "rule", "rules"),
        breaches.join("\n  ")
    ))
}

/// Shared cluster plan-gate predicates (issue #1659): `checkpoint = true`,
/// `localrule = true`, and `scratch = true` are local-executor-only. `run
/// --profile`, `cluster submit` (including `--dry-run`), and cluster-routed
/// `dry-run --profile` all refuse them through
/// [`crate::commands::cluster_plan_gates`] with the same actionable message.
///
/// Only rules in this run's execution set are judged — a rule outside
/// `to_run` is not submitted (or is already preserved work), so it is never
/// an offender. Names are sorted by the shared helper, keeping messages
/// deterministic across `HashSet` iteration order and covering every
/// expanded/defaulted/discovered instance name.
fn plan_gate_candidates<'a>(
    plan: &'a ScheduledPlan,
    to_run: &'a HashSet<String>,
) -> Vec<(&'a str, &'a Rule)> {
    let mut names: Vec<&'a str> = to_run.iter().map(String::as_str).collect();
    names.sort_unstable();
    names
        .into_iter()
        .filter_map(|name| plan.rules.get(name).map(|sr| (name, &sr.rule)))
        .collect()
}

/// Refuse every unsupported cluster-only directive in `to_run`, in the
/// stable checkpoint → localrule → scratch order.
fn reject_cluster_plan_directives(plan: &ScheduledPlan, to_run: &HashSet<String>) -> Result<()> {
    crate::commands::cluster_plan_gates::reject_all(plan_gate_candidates(plan, to_run))
}

/// Checkpoint re-entry (`checkpoint = true` rules that expand into new
/// instances mid-run) is wired on the local executor only. Retained as a
/// named gate for its focused unit tests; delegates to the shared predicate.
#[cfg(test)]
fn reject_checkpoint_reentry(plan: &ScheduledPlan, to_run: &HashSet<String>) -> Result<()> {
    crate::commands::cluster_plan_gates::ClusterPlanDirective::CheckpointReentry
        .reject(plan_gate_candidates(plan, to_run))
}

/// `localrule = true` is a promise that a rule never leaves this machine.
/// Retained as a named gate for its focused unit tests; delegates to the
/// shared predicate (issue #1013 E2).
#[cfg(test)]
fn reject_localrules(plan: &ScheduledPlan, to_run: &HashSet<String>) -> Result<()> {
    crate::commands::cluster_plan_gates::ClusterPlanDirective::LocalRule
        .reject(plan_gate_candidates(plan, to_run))
}

/// `scratch = true` promises each instance a private scratch directory with
/// its outputs moved back on success. Retained as a named gate for its
/// focused unit tests; delegates to the shared predicate (issue #1013 C3).
#[cfg(test)]
fn reject_scratch_rules(plan: &ScheduledPlan, to_run: &HashSet<String>) -> Result<()> {
    crate::commands::cluster_plan_gates::ClusterPlanDirective::Scratch
        .reject(plan_gate_candidates(plan, to_run))
}

/// Issue #1078 F2: the local executor gates a rule's rendered command before
/// the shell spawns. The cluster path renders the job script itself, so the
/// same gate runs here over every command about to leave for the scheduler —
/// otherwise an unexpanded per-sample rule would ship a literal
/// `{meta.bam_genomic}` to a remote node and fail there.
fn reject_unbound_placeholders(
    plan: &ScheduledPlan,
    config: &WorkflowConfig,
    to_run: &HashSet<String>,
) -> Result<()> {
    let enabled = oxo_flow_core::config::resolve_placeholder_gate(
        config
            .engine
            .as_ref()
            .and_then(|engine| engine.strict_placeholders),
    );
    let mut offenders: Vec<String> = Vec::new();
    for name in to_run {
        let Some(sr) = plan.rules.get(name) else {
            continue;
        };
        let scanned_body = oxo_flow_core::wildcard::strip_shell_comments(&sr.shell_cmd);
        // A rule's `pre_exec` is rendered into the same job script (issue
        // #1599) and runs before the body, so an unbound token there would
        // fail just as remotely. Render it with the same helper the script
        // builder uses first (review finding): the local gate renders
        // `pre_exec` before scanning, so a valid runtime placeholder like
        // `{log}` or `{threads}` is substituted, while a truly unbound token
        // survives rendering and is still rejected.
        let limits = oxo_flow_core::scheduler::detect_system_limits();
        let scanned_pre = sr
            .rule
            .pre_exec
            .as_deref()
            .map(|pre| {
                let rendered = oxo_flow_core::executor::process::render_shell_command(
                    pre,
                    &sr.rule,
                    &sr.wildcard_values,
                    limits,
                );
                oxo_flow_core::wildcard::strip_shell_comments(&rendered)
            })
            .unwrap_or_default();
        let outcome = oxo_flow_core::executor::placeholder_gate::evaluate(
            [scanned_body.as_str(), scanned_pre.as_str()],
            enabled,
        );
        if !outcome.fatal.is_empty() {
            offenders.push(format!("{name}: {}", outcome.tokens(&outcome.fatal)));
        }
    }
    if offenders.is_empty() {
        return Ok(());
    }
    Err(anyhow::anyhow!(
        "unresolved placeholder(s) reached the rendered command of {} — the \
         engine bound no value for them, so the remote job would receive the \
         literal brace token. Fix the value source (`sample_pattern`, \
         `[[sample_groups]]`, `[[pairs]]`, `[[values]]`, or the `{{config…}}`/\
         `{{params…}}` declaration); a one-row metadata table is the constant \
         `{{meta.*}}` read (`singleton` does not soften this gate). The local \
         executor rejects the same commands; `OXO_FLOW_STRICT_PLACEHOLDERS=0` \
         downgrades the gate:\n  {}",
        oxo_flow_core::plural(offenders.len(), "rule", "rules"),
        offenders.join("\n  ")
    ))
}

/// The local executor screens every rendered command with
/// `validate_shell_safety_in_workdir` before spawning (issue #1599 review
/// finding). The cluster path renders the job script itself and previously
/// never ran that gate, so a dangerous rendered body or `pre_exec` could ship
/// to the scheduler unchecked. Run the same helper over the bare rendered
/// rule body (`unwrapped_shell_cmd` — the environment wrapper is engine text,
/// and validating it produced false positives on conda/pixi quote escaping,
/// issue #1603) and the rendered `pre_exec`, naming every offending rule.
fn reject_unsafe_rendered_commands(
    plan: &ScheduledPlan,
    to_run: &HashSet<String>,
    workdir: &Path,
) -> Result<()> {
    let mut offenders: Vec<String> = Vec::new();
    let limits = oxo_flow_core::scheduler::detect_system_limits();
    for name in to_run {
        let Some(sr) = plan.rules.get(name) else {
            continue;
        };
        if let Err(e) = oxo_flow_core::executor::validate_shell_safety_in_workdir(
            &sr.unwrapped_shell_cmd,
            workdir,
        ) {
            offenders.push(format!("{name}: {e}"));
            continue;
        }
        if let Some(pre) = sr.rule.pre_exec.as_deref() {
            let rendered = oxo_flow_core::executor::process::render_shell_command(
                pre,
                &sr.rule,
                &sr.wildcard_values,
                limits,
            );
            if let Err(e) =
                oxo_flow_core::executor::validate_shell_safety_in_workdir(&rendered, workdir)
            {
                offenders.push(format!("{name}: pre_exec: {e}"));
            }
        }
    }
    if offenders.is_empty() {
        return Ok(());
    }
    Err(anyhow::anyhow!(
        "unsafe rendered command(s) rejected before cluster submission:\n  {}",
        offenders.join("\n  ")
    ))
}

/// Create `.oxo-flow/runs/<timestamp>/` and repoint the `latest` symlink.
///
/// The timestamp is the directory name so runs sort chronologically with
/// `ls`; `latest` is a convenience for `cd`, not something the code reads.
fn create_run_dir(workdir: &Path) -> Result<PathBuf> {
    let runs_root = workdir.join(".oxo-flow").join("runs");
    // Sub-second suffix: two cluster runs inside the same second used to
    // create_dir_all into ONE directory and share checkpoints/logs.
    let now = chrono::Utc::now();
    let stamp = format!(
        "{}-{:03}",
        now.format("%Y-%m-%dT%H-%M-%S"),
        now.timestamp_subsec_millis()
    );
    let run_dir = runs_root.join(&stamp);
    std::fs::create_dir_all(&run_dir)
        .with_context(|| format!("failed to create run directory {}", run_dir.display()))?;

    #[cfg(unix)]
    {
        let latest = runs_root.join("latest");
        // Replace rather than fail: `latest` points at the newest run, and a
        // stale symlink from a previous run is expected, not an error.
        let _ = std::fs::remove_file(&latest);
        if let Err(e) = std::os::unix::fs::symlink(&stamp, &latest) {
            tracing::debug!(error = %e, "could not update the runs/latest symlink");
        }
    }
    Ok(run_dir)
}

/// The env cache dir for a cluster run: `--cache-dir` when given, else the
/// same `workdir/.oxo-flow/env-cache` default the local executor uses, so
/// the two execution paths share env state (issue #136 tier-2 audit).
pub(crate) fn cluster_env_cache_dir(cache_dir: Option<&Path>, workdir: &Path) -> PathBuf {
    cache_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| workdir.join(".oxo-flow").join("env-cache"))
}

/// Emit the shared `W046` runtime warning for transfer-blocking declared
/// output symlinks (issue #1621) at the cluster settle/adoption boundary.
///
/// The cluster path renders job scripts directly (no local `validate_outputs`
/// warning), so this is its first decidable point after a rule succeeds.
/// Advisory only: the local/shared-filesystem checkpoint keeps the symlink;
/// Web remote pulls and bundle extraction fail closed later with the archive
/// error, which names the member, target, policy, and fix.
pub(crate) fn warn_transfer_blocking_output_symlinks(
    rule: &Rule,
    rule_name: &str,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) {
    for finding in oxo_flow_core::symlink_policy::inspect_declared_output_symlinks(
        rule,
        workdir,
        wildcard_values,
    )
    .into_iter()
    .filter(oxo_flow_core::symlink_policy::OutputSymlinkFinding::transfer_blocking)
    {
        let diagnostic = finding.diagnostic();
        tracing::warn!(
            rule = %rule_name,
            output = %finding.path,
            target = %finding.target.display(),
            "{}",
            diagnostic
        );
    }
}

/// Schedule output-record collection for this rule instance: the always-on
/// declared-output manifest (issue #1426) plus, when requested, the
/// `--provenance` / per-rule `checksum = "…"` digests (issue #1093 F1).
///
/// The collection routines are the same ones the local executor calls
/// ([`oxo_flow_core::executor::output_checksums::collect_output_manifest`] /
/// [`oxo_flow_core::executor::output_checksums::collect_output_checksums`]),
/// so a cluster checkpoint carries identical entries (keys, algorithms) for
/// the same workflow.
///
/// It runs as a background task rather than inline at the settle point:
/// the driver awaits its settle hook between polls, and hashing a
/// multi-GB output there would stall scheduling, Ctrl-C handling, and the
/// submission of dependents — while the completion verdict is already
/// persisted by the time this is scheduled. Recording is deduplicated per
/// rule within one run (the record is folded twice), and the tasks are
/// joined by [`ClusterProvenance::join_pending`] before the run reports.
async fn schedule_output_records(args: &ClusterRunArgs<'_>, rule: &Rule, rule_name: &str) {
    {
        let mut hashed = match args.provenance.rules_hashed.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                // Nothing in this block panics, but a poisoned lock must
                // never crash a settle path that is only de-duplicating
                // hashing work: recover the set and keep recording.
                tracing::warn!("provenance hash set lock was poisoned — recovering");
                poisoned.into_inner()
            }
        };
        if !hashed.insert(rule_name.to_string()) {
            return;
        }
    }
    let config = expanded_config(args);
    let mut wildcard_scope: HashMap<String, String> = (*args.wildcard_values).clone();
    for (k, v) in config.instance_bindings(rule_name) {
        wildcard_scope.insert(k, v);
    }
    warn_transfer_blocking_output_symlinks(rule, rule_name, args.workdir, &wildcard_scope);
    let wants_checksums = args.provenance.requested || rule.checksum.is_some();
    let rule = rule.clone();
    let workdir = args.workdir.to_path_buf();
    let checkpoint = args.checkpoint.clone();
    let checkpoint_path = args.checkpoint_path.to_path_buf();
    let recorded = args.provenance.recorded.clone();
    let count = args.provenance.requested;
    let rule_name = rule_name.to_string();
    // OPT-04 (issue #1520): the manifest digests populate this run's memo;
    // the sha256 provenance pass below reuses them instead of re-reading
    // every output (md5 always hashes fresh).
    let content_memo = args.provenance.content_memo.clone();
    let reuse_cap = oxo_flow_core::executor::checkpoint::output_manifest_hash_max_bytes();
    let handle = tokio::spawn(async move {
        // File I/O off the async workers: outputs are routinely tens of GB.
        let (manifest, entries) = match tokio::task::spawn_blocking(move || {
            let manifest = oxo_flow_core::executor::output_checksums::collect_output_manifest(
                &rule,
                &workdir,
                &wildcard_scope,
                reuse_cap,
                Some(&content_memo),
            );
            let entries = if wants_checksums {
                oxo_flow_core::executor::output_checksums::collect_output_checksums(
                    &rule,
                    &workdir,
                    &wildcard_scope,
                    Some(&content_memo),
                    reuse_cap,
                )
            } else {
                Vec::new()
            };
            (manifest, entries)
        })
        .await
        {
            Ok(records) => records,
            Err(e) => {
                // A panicked collector must not disappear into a silent
                // default: the operator needs to know which rule lost its
                // provenance/manifest evidence. The completion verdict is
                // already saved and collection is best-effort, so the run
                // continues (strict `resume` will re-run this rule).
                tracing::warn!(
                    rule = %rule_name,
                    error = %e,
                    "output record collection failed — manifest/checksums for this rule were not recorded"
                );
                (Vec::new(), Vec::new())
            }
        };
        let recorded_here = entries.len();
        {
            let mut ck = checkpoint.lock().await;
            ck.record_output_manifest(&rule_name, manifest);
            for (path, checksum) in entries {
                ck.record_checksum(&path, checksum);
            }
            // Always save: the output manifest is recorded regardless of
            // whether provenance checksums were requested (issue #1426).
            if let Err(e) = ck.save_to_file_async(&checkpoint_path).await {
                tracing::warn!("Failed to save output records (manifest/checksums): {e}");
            }
        }
        if count {
            recorded.fetch_add(recorded_here, std::sync::atomic::Ordering::Relaxed);
        }
    });
    args.provenance.pending.lock().await.push(handle);
}

/// Fold one driver-returned record into the checkpoint, mirroring the local
/// loop's bookkeeping so `status`, `resume`, and re-runs cannot tell the two
/// execution paths apart.
///
/// Invoked twice per record on the normal path: once by the driver's settle
/// hook as the job settles (issue #1083 — a crash from here on must not lose
/// the verdict), and once by the post-run loop that also counts the summary.
/// Both writes are idempotent.
/// Snapshot the shared workflow config (issue #1581): the output_pattern
/// discovery hook mutates it (expanding deferred consumers) while the settle
/// hook and post-run folding read it, so every read goes through this clone
/// under the mutex.
fn expanded_config(args: &ClusterRunArgs<'_>) -> WorkflowConfig {
    match args.shared_config.lock() {
        Ok(guard) => guard.clone(),
        Err(poisoned) => {
            tracing::warn!("shared config lock was poisoned — recovering");
            poisoned.into_inner().clone()
        }
    }
}

/// Whether `record` is the dispatch-time `when` gate's false-condition skip
/// (issue #1627).
fn is_when_gate_skip(record: &JobRecord) -> bool {
    record.status == JobStatus::Skipped
        && record.skip_reason.as_deref()
            == Some(oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE)
}

/// Whether `record` is a dispatch-time `when`-gate failure or cancellation
/// that happened before any scheduler job was submitted. Such records carry no
/// submit/start timestamps, exactly like local executor records that return
/// before the rule body/hook path: they must not fire rule-level
/// `on_failure` and must not leave a pre-run `when_verdicts` entry behind
/// (issue #1627 re-review).
fn is_gate_originated_failure(record: &JobRecord) -> bool {
    matches!(record.status, JobStatus::Failed | JobStatus::Cancelled)
        && record.enqueued_at.is_none()
        && record.started_at.is_none()
}

/// Whether the checkpoint records `rule` as skipped by a false `when` gate.
///
/// A recorded true verdict wins over a stale runtime-false skip-attempt marker
/// (issue #1627 review SHOULD-FIX 4): when a gate flips true, config-impact
/// replay writes `when_verdicts = true` while `skipped_attempts` can still
/// carry the earlier marker until the rule executes — honoring the marker
/// would misclassify the pending rule in cost-budget accounting, the
/// `SkippedFresh` warning filter, and terminal-hook counters.
fn when_gate_skipped_rule(ck: &CheckpointState, rule: &str) -> bool {
    match ck.when_verdicts.get(rule) {
        Some(true) => false,
        Some(false) => true,
        None => {
            ck.skipped_attempts.get(rule).map(String::as_str)
                == Some(oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE)
        }
    }
}

/// Batched durable flushes for runtime when-false skip records (issue #1627
/// review SHOULD-FIX 3): a dispatch wave can skip many mutually exclusive
/// twins at once, and each skip used to serialize and fsync the whole
/// checkpoint on the settle hook and again in the post-run fold. Mirrors the
/// local executor's debounced terminal flush (K records / T window); the
/// post-driver flush bounds the crash window. Losing an unflushed skip only
/// costs re-evaluating its gate on resume — never a stale completion.
const WHEN_SKIP_FLUSH_K: usize = 16;
const WHEN_SKIP_FLUSH_T: std::time::Duration = std::time::Duration::from_millis(250);

struct WhenSkipSaveBatch {
    unflushed: usize,
    last_flush: std::time::Instant,
}

impl WhenSkipSaveBatch {
    fn new() -> Self {
        Self {
            unflushed: 0,
            last_flush: std::time::Instant::now(),
        }
    }

    /// Count one changed skip; returns whether a durable flush is owed.
    fn note_skip(&mut self) -> bool {
        self.unflushed += 1;
        self.unflushed >= WHEN_SKIP_FLUSH_K || self.last_flush.elapsed() >= WHEN_SKIP_FLUSH_T
    }

    fn mark_flushed(&mut self) {
        self.unflushed = 0;
        self.last_flush = std::time::Instant::now();
    }
}

/// Apply the when-false skip bookkeeping in memory. Returns whether any
/// checkpoint field actually changed, so an idempotent re-fold (the post-run
/// loop after the settle hook) does not pay a second save.
///
/// Mirrors the local executor's terminal skip reconciliation (issue #1630):
/// `resolve_unsettled_skip` clears the transient `running`/`interrupted_rules`
/// markers, rewrites a nonterminal `rule_runs` record to `skipped`, and keeps
/// the durable `rerun_required` veto when the rule had unsettled evidence.
async fn fold_when_gate_skip_in_memory(args: &ClusterRunArgs<'_>, record: &JobRecord) -> bool {
    let mut ck = args.checkpoint.lock().await;
    let rule = record.rule.clone();
    let reason = oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE;
    let mut changed = false;
    if ck.when_verdicts.insert(rule.clone(), false) != Some(false) {
        changed = true;
    }
    if ck.failed_rules.remove(&rule) {
        changed = true;
    }
    if ck.skipped_attempts.get(&rule).map(String::as_str) != Some(reason) {
        ck.record_skipped_attempt(&rule, reason);
        changed = true;
    }
    if ck.cluster_jobs.remove(&rule).is_some() {
        changed = true;
    }
    // `resolve_unsettled_skip` mutates `running`, `interrupted_rules`, a
    // nonterminal `rule_runs.status`/`skip_reason`, and may insert
    // `rerun_required`. Any of the first three pre-states means a change;
    // `rerun_required` alone is reinserted unchanged.
    let had_running = ck.running.contains(&rule);
    let had_interrupted = ck.interrupted_rules.contains(&rule);
    let had_nonterminal_run = ck
        .rule_runs
        .get(&rule)
        .and_then(|rec| rec.status.as_deref())
        .is_some_and(|status| matches!(status, "running" | "pending"));
    ck.resolve_unsettled_skip(&rule, reason);
    changed |= had_running || had_interrupted || had_nonterminal_run;
    changed
}

async fn save_checkpoint_async(args: &ClusterRunArgs<'_>) -> oxo_flow_core::error::Result<()> {
    let ck = args.checkpoint.lock().await;
    ck.save_to_file_async(args.checkpoint_path).await
}

/// Flush any unflushed runtime when-skip mutations (K/T debounce + final
/// flush). On a failed save the owed count stays for the next flush.
async fn flush_when_gate_skip_saves(
    args: &ClusterRunArgs<'_>,
    batch: &std::sync::Mutex<WhenSkipSaveBatch>,
) {
    let owed = {
        let guard = match batch.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.unflushed
    };
    if owed == 0 {
        return;
    }
    match save_checkpoint_async(args).await {
        Ok(()) => {
            let mut guard = match batch.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.unflushed = guard.unflushed.saturating_sub(owed);
            if guard.unflushed == 0 {
                guard.mark_flushed();
            }
        }
        Err(e) => tracing::warn!("Failed to save checkpoint: {e}"),
    }
}

async fn fold_when_gate_skip_throttled(
    args: &ClusterRunArgs<'_>,
    record: &JobRecord,
    batch: &std::sync::Mutex<WhenSkipSaveBatch>,
) {
    if !fold_when_gate_skip_in_memory(args, record).await {
        return;
    }
    let flush = {
        let mut guard = match batch.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.note_skip()
    };
    if flush {
        flush_when_gate_skip_saves(args, batch).await;
    }
}

async fn fold_record(args: &ClusterRunArgs<'_>, record: &JobRecord) {
    // Runtime `when` gate false at dispatch (issue #1627): persist the
    // false verdict and the skip attempt so status, config-change replay,
    // and resource-ledger accounting match the local executor. Dependents
    // were already released by the driver — a when-false skip is not a
    // failure and does not block them.
    if is_when_gate_skip(record) {
        if fold_when_gate_skip_in_memory(args, record).await
            && let Err(e) = save_checkpoint_async(args).await
        {
            tracing::warn!("Failed to save checkpoint: {e}");
        }
        return;
    }
    // Skip-only records carry no completion credit. Return before taking
    // the lock: a blocked downstream wave can produce thousands of these,
    // and each one would otherwise pay a full checkpoint serialization.
    if !matches!(
        record.status,
        JobStatus::Success | JobStatus::Failed | JobStatus::Cancelled | JobStatus::TimedOut
    ) {
        return;
    }
    let config = expanded_config(args);
    let duration = record
        .finished_at
        .and_then(|f| record.started_at.map(|s| f.signed_duration_since(s)))
        .map(|d| d.num_milliseconds() as f64 / 1000.0)
        .unwrap_or(0.0);
    // No ExecutorConfig on the cluster path — the tail policy (inline
    // excerpt cap, full sidecar cap, the sidecar workdir) resolves from the
    // same env overrides the signal handler reads (issue #691, #1520
    // OPT-02). Sidecars land beside this checkpoint, on the same shared
    // filesystem the jobs write their outputs to.
    let output_tails = oxo_flow_core::executor::TailCapture::from_env(args.workdir);
    // OPT-04 (issue #1520): the completed rule's input manifest is
    // snapshotted BEFORE the checkpoint mutex (and on the blocking pool) —
    // it used to hash inputs inline while the lock was held, twice per
    // record (settle hook + post-run fold). This run's memo makes the
    // second fold a stat-only resolution with no second read.
    let input_manifest = if record.status == JobStatus::Success {
        match config.get_rule(&record.rule) {
            Some(rule) => match oxo_flow_core::executor::checkpoint::snapshot_input_manifest_async(
                rule,
                args.workdir,
                args.wildcard_values,
                &crate::commands::run_preview::storage_resolver(),
                Some(args.provenance.content_memo.clone()),
            )
            .await
            {
                Ok(manifest) => manifest,
                Err(e) => {
                    tracing::warn!(
                        rule = %record.rule,
                        error = %e,
                        "could not snapshot inputs of completed rule — no input manifest recorded (later runs may re-execute it)"
                    );
                    None
                }
            },
            None => None,
        }
    } else {
        None
    };
    let mut ck = args.checkpoint.lock().await;
    // A when-true verdict is recorded at submit acceptance time (`on_submit`),
    // matching the local executor's before-execution insert. A gate failure or
    // cancellation never reaches `on_submit`, so no when verdict is persisted
    // for it; config-impact replay can have prepopulated a pre-run verdict
    // (typically false for a previously gated-off rule), so clear it — status's
    // `reconcile_failed_rules` must report this as a real failure, not a
    // skipped-by-when rule (issue #1627 re-review NIT 1).
    if is_gate_originated_failure(record) {
        ck.when_verdicts.remove(&record.rule);
    }
    match record.status {
        JobStatus::Success => {
            let rule = config.get_rule(&record.rule);
            let benchmark = BenchmarkRecord {
                rule: record.rule.clone(),
                wall_time_secs: duration,
                // Read from the scheduler's accounting store as the job
                // settled, so this is the store's own peak rather than the
                // sampled one the local executor reports. Still `None` when
                // the store did not report it (LSF, and any job whose
                // accounting row never appeared) — a fabricated number
                // would be worse than none.
                max_memory_mb: record.max_rss_mb,
                memory_limit_mb: rule
                    .and_then(|r| r.effective_memory())
                    .and_then(oxo_flow_core::scheduler::parse_memory_mb),
                cpu_seconds: record.cpu_seconds,
                retries: record.retries,
                recorded_as: None,
            };
            ck.record_run(record, &output_tails);
            ck.mark_completed(&record.rule, benchmark);
            // Snapshotted before the lock was taken (OPT-04, issue #1520).
            if let Some(manifest) = input_manifest {
                ck.record_input_manifest(&record.rule, manifest);
            }
            // Output records (issue #1093 F1 + #1426): the always-on output
            // manifest and, when requested, `--provenance` / per-rule
            // `checksum = "…"` digests are recorded from the same settle
            // point that persists completion. Scheduled off this path — the
            // verdict above is saved before any hashing starts, and the
            // driver's poll loop keeps running while outputs are hashed.
            if let Some(rule) = rule {
                schedule_output_records(args, rule, &record.rule).await;
            }
        }
        // A timed-out job is a failure classification, matching the shared
        // counting contract and the local task accounting (#1655 review).
        JobStatus::Failed | JobStatus::TimedOut => {
            ck.record_run(record, &output_tails);
            ck.mark_failed(&record.rule);
        }
        // A signal-interrupted job arrives as Failed (handled above). A
        // Cancelled record is persisted as failed for gate cancellations and
        // scheduler-side cancellations (matching local task accounting and
        // issue #1627 review), but a collateral sibling cancelled by our own
        // fail-fast abort is incomplete, not failed (#498/#1655): record its
        // cancelled run without adding it to `failed_rules`.
        JobStatus::Cancelled => {
            ck.record_run(record, &output_tails);
            if !is_fail_fast_cancellation(&record.status, record.skip_reason.as_deref()) {
                ck.mark_failed(&record.rule);
            }
        }
        // Skipped records carry no completion credit — nothing to persist
        // beyond resolving any in-flight/interrupted markers (issue #1630
        // review): a terminal skip must not leave the rule running forever.
        JobStatus::Skipped => {
            let reason = record
                .skip_reason
                .clone()
                .unwrap_or_else(|| record.status.to_string());
            ck.resolve_unsettled_skip(&record.rule, &reason);
        }
        _ => {}
    }
    // The job's fate is now recorded, so its scheduler id is no longer
    // evidence of a live submission (issue #1427). Persisted in the same
    // save as the terminal record: a resume can never see a charted job
    // whose verdict this checkpoint already holds.
    ck.clear_cluster_job(&record.rule);
    // M-7: the local scheduler loop saves through the async API at every
    // site; the cluster path must not serialize submissions behind fsync
    // latency either.
    if let Err(e) = ck.save_to_file_async(args.checkpoint_path).await {
        tracing::warn!("Failed to save checkpoint: {e}");
    }
}

/// Shared registry mapping a rule name to its plan `Rule` and wildcard
/// bindings, so the driver's settle hook can render `on_success` /
/// `on_failure` for the settled job (issue #1599).
type HookRuleRegistry = Arc<std::sync::Mutex<HashMap<String, (Rule, HashMap<String, String>)>>>;

/// Fire a rule's `on_success` / `on_failure` hook on the submit host after
/// the driver settles it (issue #1599).
///
/// Mirrors the local executor's terminal-hook semantics: `on_success` runs
/// only on `Success`; `on_failure` runs on `Failed` and `TimedOut` (the local
/// failure paths). `Cancelled` (a scheduler-reported cancel) and `Skipped`
/// (never executed) fire neither — the local executor's own `on_failure`
/// paths do not cover them either, and a hook named "on_failure" must not
/// claim a job that never failed. Records produced by a SIGINT interrupt are
/// settled by the post-run loop (they never reach the driver's `on_settle`)
/// and carry `Failed`, so they fire `on_failure` once there.
///
/// A `pre_exec` failure on the cluster aborts the job before the rule body
/// runs, matching the local executor where no `on_failure` fires (review
/// finding). The job script's guard writes two marker files under the
/// submission's token namespace: `started` before `pre_exec` runs, `ok` only
/// after it exits zero (so `exec`, a removed EXIT trap, or a signal kill —
/// which exit nonzero without running any trap — still leave `started`
/// without `ok`). The markers are removed here for EVERY settled status so a
/// stale one can never affect a later attempt; `on_failure` is suppressed iff
/// `started` exists and `ok` does not. Marker cleanup happens even when the
/// rule has no hook. The hook is best-effort (see `run_rule_hook`): a hook
/// failure or timeout only warns.
///
/// The hook is rendered with the same rule placeholders/wildcards/config
/// values as the local path (`render_shell_command`), then executed in the
/// run workdir with the rule's envvars, shell prelude and tmpdir routing.
///
/// `pre_exec_token` is the per-submission token embedded in the job commands
/// when the plan was built; it namespaces the marker paths so concurrent or
/// subsequent runs/submissions cannot collide.
async fn run_settle_rule_hook(
    args: &ClusterRunArgs<'_>,
    registry: &HookRuleRegistry,
    pre_exec_token: &str,
    record: &JobRecord,
) {
    let markers =
        oxo_flow_core::executor::process::pre_exec_marker_paths(pre_exec_token, &record.rule);
    let started = args.workdir.join(&markers.started);
    let ok = args.workdir.join(&markers.ok);
    let pre_exec_failed = started.exists() && !ok.exists();
    // Consume the markers for every terminal status (Success, Failed,
    // TimedOut, Cancelled, Skipped) so no stale marker survives to suppress
    // a later legitimate on_failure.
    let _ = std::fs::remove_file(&started);
    let _ = std::fs::remove_file(&ok);
    let hook_field = match record.status {
        JobStatus::Success => "on_success",
        JobStatus::Failed | JobStatus::TimedOut => "on_failure",
        _ => return,
    };
    if hook_field == "on_failure" && pre_exec_failed {
        tracing::debug!(
            rule = %record.rule,
            "pre_exec failed before the rule started; suppressing on_failure"
        );
        return;
    }
    if hook_field == "on_failure" && is_gate_originated_failure(record) {
        // Local executor panics/cancellations at the execution-time `when`
        // gate return before the rule hook path; mirror that here instead of
        // firing `on_failure` for a gate failure that never started a job.
        tracing::debug!(
            rule = %record.rule,
            "when-gate evaluation failed before any job started; suppressing on_failure"
        );
        return;
    }
    let entry = {
        let guard = match registry.lock() {
            Ok(guard) => guard,
            Err(poisoned) => {
                tracing::warn!("hook rule registry lock was poisoned — recovering");
                poisoned.into_inner()
            }
        };
        guard.get(&record.rule).cloned()
    };
    let Some((rule, rendering_values)) = entry else {
        // The record's rule is not in the plan (e.g. a stale checkpoint
        // re-entry record settled by the driver's early path), so there is
        // no rule definition to render the hook from.
        return;
    };
    let hook_cmd = match hook_field {
        "on_success" => rule.on_success.as_deref(),
        _ => rule.on_failure.as_deref(),
    };
    let Some(hook_cmd) = hook_cmd else {
        return;
    };
    let rendered = oxo_flow_core::executor::process::render_shell_command(
        hook_cmd,
        &rule,
        &rendering_values,
        oxo_flow_core::scheduler::detect_system_limits(),
    );
    // Issue #1605: hook env admission follows the backend the resolver
    // selected for the settled rule (driver record, else current resolution).
    let selected_backend = record.selected_backend.clone().or_else(|| {
        crate::commands::env_prefer::selected_backend_for_rule(args.config, &record.rule)
    });
    let container_daemon = matches!(selected_backend.as_deref(), Some("docker" | "singularity"));
    oxo_flow_core::executor::process::run_rule_hook(
        &rendered,
        &rule,
        args.workdir,
        args.config.defaults.shell_prelude.as_deref(),
        args.tmp_dir,
        container_daemon,
    )
    .await;
}

/// Count one driver-returned record into a summary under the shared counting
/// contract (issue #1655).
///
/// Used by the post-run loop (which owns the emitted summary because the same
/// record also arrives through the settle hook) and, into a separate live
/// tally, by the settle hook so interrupt/cost-halt paths that do not receive
/// the full record vector can still report settled work.
fn count_outcome(config: &WorkflowConfig, record: &JobRecord, summary: &mut ClusterRunSummary) {
    let required = rule_required(config, &record.rule);
    let Some(outcome) = classify_record_outcome(record, required) else {
        return;
    };
    summary.counts.record_outcome(outcome);
    if outcome.blocked {
        let detail = record.skip_reason.clone().unwrap_or_default();
        push_rule_listing(&mut summary.blocked_rules, &record.rule, detail);
    }
    if matches!(
        outcome.bucket,
        OutcomeBucket::Failed | OutcomeBucket::NonRequiredFailed
    ) {
        // A blocked required rule carries its skip-chain reason; an executed
        // failure uses the shared exit-code/stderr formatter. A failed
        // `required = false` rule is listed too (`(non-required)`), matching
        // the local failure summary.
        let reason = if outcome.blocked {
            record
                .skip_reason
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    oxo_flow_core::executor::process::SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM
                        .to_string()
                })
        } else {
            failure_reason(record, required)
        };
        push_rule_listing(&mut summary.failures, &record.rule, reason);
    }
}

/// Push `(rule, detail)` once, preserving the first reason recorded for the
/// rule (a fail-fast halt's richer diagnosis wins over the post-run fold).
fn push_rule_listing(entries: &mut Vec<(String, String)>, rule: &str, detail: String) {
    if !entries.iter().any(|(name, _)| name == rule) {
        entries.push((rule.to_string(), detail));
    }
}

/// Resolve each blocked rule's direct blocking dependency from the returned
/// record set, matching the local `Blocked rules (did not run):` listing
/// (`depends on '<dep>'`). The cluster driver's blocked record carries only
/// the generic skip reason; a fallback detail is preserved when no dependency
/// matches (for example when the blocker settled in an earlier invocation).
fn resolve_blocked_dependencies(
    dag: &WorkflowDag,
    records: &[JobRecord],
    summary: &mut ClusterRunSummary,
) {
    if summary.blocked_rules.is_empty() {
        return;
    }
    let failed: HashSet<&str> = records
        .iter()
        .filter(|r| {
            matches!(
                r.status,
                JobStatus::Failed | JobStatus::Cancelled | JobStatus::TimedOut
            ) && !is_fail_fast_collateral_cancel(r)
        })
        .map(|r| r.rule.as_str())
        .collect();
    let blocked: HashSet<&str> = records
        .iter()
        .filter(|r| {
            r.status == JobStatus::Skipped && blocked_cause(r.skip_reason.as_deref()).is_some()
        })
        .map(|r| r.rule.as_str())
        .collect();
    for (rule, detail) in &mut summary.blocked_rules {
        if let Ok(deps) = dag.dependencies(rule)
            && let Some(dep) = deps
                .iter()
                .filter(|d| failed.contains(d.as_str()) || blocked.contains(d.as_str()))
                .min()
        {
            *detail = dep.clone();
        }
    }
}

/// Resolve blocked-rule dependencies from the summary itself (failed and
/// blocked rule names), for terminal paths seeded from the live settle tally
/// where the full driver record vector is not available (issue #1655 review).
fn resolve_blocked_dependencies_from_summary(dag: &WorkflowDag, summary: &mut ClusterRunSummary) {
    if summary.blocked_rules.is_empty() {
        return;
    }
    let failed: HashSet<String> = summary
        .failures
        .iter()
        .map(|(rule, _)| rule.clone())
        .collect();
    let blocked: HashSet<String> = summary
        .blocked_rules
        .iter()
        .map(|(rule, _)| rule.clone())
        .collect();
    for (rule, detail) in &mut summary.blocked_rules {
        // Only fill unresolved raw skip reasons; a dependency name already
        // resolved from the returned records is authoritative.
        if !detail.starts_with("blocked by ") {
            continue;
        }
        if let Ok(deps) = dag.dependencies(rule)
            && let Some(dep) = deps
                .iter()
                .filter(|d| failed.contains(d.as_str()) || blocked.contains(d.as_str()))
                .min()
        {
            *detail = dep.clone();
        }
    }
}

/// Deterministic listing order for the cluster `Failed rules:` / `Blocked
/// rules (did not run):` blocks (persisted/report order must not depend on
/// settlement order).
fn sort_summary_lists(summary: &mut ClusterRunSummary) {
    summary.failures.sort_by(|a, b| a.0.cmp(&b.0));
    summary.blocked_rules.sort_by(|a, b| a.0.cmp(&b.0));
}

/// Print the cluster terminal summary (failed/blocked listings plus the
/// counter line) shared by the normal path, cost-budget halt, and
/// driver-error path (issue #1655).
fn print_cluster_terminal_summary(summary: &ClusterRunSummary) {
    if !summary.failures.is_empty() {
        eprintln!("\n{}", "Failed rules:".bold().red());
        for (rule, reason) in &summary.failures {
            eprintln!("  {} {} — {}", "✗".red(), rule.bold(), reason);
        }
    }
    if !summary.blocked_rules.is_empty() {
        eprintln!("\n{}", "Blocked rules (did not run):".bold().yellow());
        for (rule, detail) in &summary.blocked_rules {
            eprintln!(
                "  {} {} — {}",
                "⊘".yellow(),
                rule.bold(),
                blocked_detail_display(detail)
            );
        }
    }
    eprintln!(
        "\n{} {}",
        "Cluster:".bold(),
        human_counts_body(&summary.counts)
    );
}

/// Seed a post-run summary with the records that already settled through the
/// driver's `on_settle` hook. Used by terminal paths that do not receive the
/// full record vector (interrupt, cost-budget halt), so their counters and
/// listings reflect the run's real work (issue #1655).
fn seed_summary_from_settled(
    live_settled: &std::sync::Mutex<ClusterRunSummary>,
    summary: &mut ClusterRunSummary,
) {
    let live = match live_settled.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    summary.counts = live.counts.clone();
    summary.failures = live.failures.clone();
    summary.blocked_rules = live.blocked_rules.clone();
}

/// Fold one driver-returned record into the checkpoint and the summary.
async fn record_outcome(
    args: &ClusterRunArgs<'_>,
    record: &JobRecord,
    summary: &mut ClusterRunSummary,
) {
    let config = expanded_config(args);
    count_outcome(&config, record, summary);
    record_uninstantiated_output_pattern_consumers(&config, record, &mut summary.failures);
    fold_record(args, record).await;
}

/// Failure/skip attribution for output_pattern producers, matching the
/// local scheduler's diagnostics: a producer that failed, was cancelled, or
/// was skipped leaves its deferred consumers uninstantiated — name them so
/// the outcome is attributable.
fn record_uninstantiated_output_pattern_consumers(
    config: &WorkflowConfig,
    record: &JobRecord,
    failures: &mut Vec<(String, String)>,
) {
    let Some(producer_template) = config.output_pattern_template_of(&record.rule) else {
        return;
    };
    let consumers = config.pending_output_pattern_consumers_of(&producer_template);
    if consumers.is_empty() {
        return;
    }
    let producer_failed = matches!(record.status, JobStatus::Failed | JobStatus::TimedOut)
        || (record.status == JobStatus::Cancelled && !is_fail_fast_collateral_cancel(record));
    if producer_failed {
        eprintln!(
            "{} {} not instantiated — output_pattern producer '{}' failed",
            "Warning:".bold().yellow(),
            consumers.join(", "),
            producer_template
        );
        for c in consumers {
            failures.push((
                c,
                format!(
                    "not instantiated — output_pattern producer '{}' failed",
                    producer_template
                ),
            ));
        }
    } else if record.status == JobStatus::Skipped {
        eprintln!(
            "{} {} not instantiated — output_pattern producer '{}' was skipped",
            "Warning:".bold().yellow(),
            consumers.join(", "),
            producer_template
        );
        tracing::warn!(
            producer = %producer_template,
            consumers = ?consumers,
            "skipped output_pattern producer leaves deferred consumers uninstantiated"
        );
    }
}

/// What this cluster run will submit, derived from the same preview
/// `dry-run` reports.
struct SubmissionPlan {
    to_run: HashSet<String>,
    /// Rules skipped because their declared outputs exist but the
    /// checkpoint holds no completion record. A killed job can leave
    /// exactly that shape (issue #1083) — the run narrates them instead of
    /// counting them silently as done.
    skipped_fresh: Vec<String>,
}

/// The will-run set: the preview's non-skip rules, unioned with the run's
/// own forced rules, then pruned of `when`-false rules.
///
/// `force_rules` must be unioned here because by the time the cluster path
/// runs, `run_command` has already applied and persisted its invalidation
/// analysis — the cleared completion records and refreshed manifests the
/// preview would need to re-derive a cascade are gone, so a cascaded rule
/// whose outputs still look fresh classifies as a skip. `force_rules` is
/// that analysis's own output, and the local executor gets it for exactly
/// this purpose (see `ExecutorConfig.force_rules`), so consuming both here
/// is what keeps the two paths deciding identically.
///
/// The `when` gate then dominates `force_rules` (issue #1576), matching the
/// local executor's gate ordering (process.rs evaluates `when` BEFORE its
/// freshness/`force_rules` check): `force_rules` is the config-impact
/// invalidation set, which RETAINS a gate-flipped (true→false) rule, so
/// without this final prune a when-false rule flipped by config drift would
/// be unioned back into `to_run` and submitted despite the preview's correct
/// `SkippedByWhen` verdict — several mutually exclusive variants sharing one
/// output would then race.
#[allow(clippy::too_many_arguments)]
async fn plan_submissions(
    ck: &CheckpointState,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    order: &[String],
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    sensitive_keys: &HashSet<String>,
    interpreter_map: &HashMap<String, String>,
    checkpoint_path: &Path,
    rerun: bool,
    resume_failed: bool,
    force_rules: &HashSet<String>,
    strict_output_verification: bool,
) -> SubmissionPlan {
    let preview = crate::commands::run_preview::preview_run_plan(
        ck,
        config,
        dag,
        order,
        workdir,
        wildcard_values,
        sensitive_keys,
        interpreter_map,
        checkpoint_path,
        rerun,
        resume_failed,
    );
    let mut to_run: HashSet<String> = preview
        .plan
        .iter()
        .filter(|p| !p.status.is_skip())
        .map(|p| p.name.clone())
        .collect();
    // Forced rules are still constrained to this run's execution set — a
    // `--target` subset must not pull in rules the user excluded.
    to_run.extend(
        order
            .iter()
            .filter(|name| force_rules.contains(*name))
            .cloned(),
    );
    // Strict resume (issue #1426): the read-only preview classifies skips
    // from existence, mtime, and recorded checksums — it does not verify the
    // output manifest. Re-check every rule the plan would skip and submit it
    // when its manifest does not verify, so a resumed cluster checkpoint
    // cannot reuse a damaged artifact.
    //
    // Verification hashes on the blocking pool (LOW-5), and a failure also
    // cascades to the rule's completed downstream: otherwise a dependent
    // pre-skipped on its own intact output would keep results derived from
    // the damaged producer (MEDIUM-3). `when`-false and tombstoned rules are
    // stop points: neither will regenerate its outputs for this run, so its
    // own downstream remains consistent with them.
    if strict_output_verification {
        let mut failed: Vec<String> = Vec::new();
        let mut candidates = Vec::new();
        for entry in &preview.plan {
            if !entry.status.is_skip()
                || matches!(
                    entry.status,
                    crate::commands::run_preview::RuleStatus::SkippedByWhen
                )
                || ck.tombstones.contains_key(&entry.name)
            {
                continue;
            }
            let Some(rule) = config.get_rule(&entry.name) else {
                continue;
            };
            // Same merged expansion scope the executor's gate uses for this
            // instance.
            let mut scope = wildcard_values.clone();
            for (key, value) in config.instance_bindings(&entry.name) {
                scope.insert(key, value);
            }
            candidates.push((
                entry.name.clone(),
                rule.clone(),
                scope,
                ck.output_manifests.get(&entry.name).cloned(),
            ));
        }
        for (name, rule, scope, manifest) in candidates {
            if let Err(failure) = oxo_flow_core::executor::checkpoint::verify_output_manifest_async(
                rule,
                workdir.to_path_buf(),
                scope,
                manifest,
            )
            .await
            {
                tracing::warn!(
                    rule = %name,
                    path = failure.path().unwrap_or("<rule>"),
                    reason = %failure.describe(),
                    "strict output verification failed — submitting the rule instead of \
                     reusing its recorded outputs (resume default; pass --trust-mtime to \
                     accept mtime evidence instead)"
                );
                failed.push(name);
            }
        }
        if !failed.is_empty() {
            let order_set: HashSet<&str> = order.iter().map(String::as_str).collect();
            let mut closure: HashSet<String> = HashSet::new();
            let mut frontier = failed.clone();
            while let Some(name) = frontier.pop() {
                let Ok(dependents) = dag.dependents(&name) else {
                    continue;
                };
                for dep in dependents {
                    if !order_set.contains(dep.as_str()) || closure.contains(&dep) {
                        continue;
                    }
                    let Some(dep_rule) = config.get_rule(&dep) else {
                        continue;
                    };
                    if crate::commands::run_preview::when_condition_false(
                        dep_rule,
                        config,
                        wildcard_values,
                        Some(workdir),
                    ) || ck.tombstones.contains_key(&dep)
                    {
                        // Not regenerated this run — stop the cascade here.
                        continue;
                    }
                    closure.insert(dep.clone());
                    frontier.push(dep);
                }
            }
            for name in failed.iter().chain(closure.iter()) {
                to_run.insert(name.clone());
            }
            if !closure.is_empty() {
                let mut cascaded: Vec<&String> = closure.iter().collect();
                cascaded.sort();
                tracing::warn!(
                    rules = %cascaded
                        .iter()
                        .map(|name| name.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    "strict output verification re-runs a damaged rule — its completed downstream is resubmitted too"
                );
            }
        }
    }
    // The `when` gate dominates `force_rules` (issue #1576), matching the
    // local executor's ordering. The strict-verification block above and the
    // `force_rules` union can both re-admit a rule the preview correctly
    // classified `SkippedByWhen`, so prune every rule whose `when` evaluates
    // false with the SAME helper the preview uses — keying off
    // `when_condition_false` (not the preview status) is what makes local and
    // cluster agree. Each rule is evaluated against its own merged scope
    // (per-instance bindings overlaid on the wildcard values), exactly as the
    // executor's runtime gate builds it. Tombstoned rules are a separate
    // mechanism and are left alone.
    let mut gated_off: Vec<String> = Vec::new();
    to_run.retain(|name| {
        let Some(rule) = config.get_rule(name) else {
            return true;
        };
        let mut scope = wildcard_values.clone();
        for (key, value) in config.instance_bindings(name) {
            scope.insert(key, value);
        }
        if crate::commands::run_preview::when_condition_false(rule, config, &scope, Some(workdir)) {
            gated_off.push(name.clone());
            false
        } else {
            true
        }
    });
    if !gated_off.is_empty() {
        gated_off.sort();
        tracing::info!(
            rules = %gated_off.join(", "),
            "the when gate dominates config-drift invalidation — these rules were \
             not submitted (parity with the local executor)"
        );
    }
    let skipped_fresh = preview
        .plan
        .iter()
        .filter(|p| {
            p.status == crate::commands::run_preview::RuleStatus::SkippedFresh
                && !to_run.contains(&p.name)
                && !when_gate_skipped_rule(ck, &p.name)
        })
        .map(|p| p.name.clone())
        .collect();
    // Issue #1621: reused/skipped cluster rules (checkpoint-completed or
    // fresh outputs) never reach settle/adoption — warn on transfer-blocking
    // declared output symlinks here, matching the local pre-completed path.
    for entry in &preview.plan {
        if !matches!(
            entry.status,
            crate::commands::run_preview::RuleStatus::Skipped
                | crate::commands::run_preview::RuleStatus::SkippedFresh
        ) || to_run.contains(&entry.name)
        {
            continue;
        }
        let Some(rule) = config.get_rule(&entry.name) else {
            continue;
        };
        let mut scope = wildcard_values.clone();
        for (key, value) in config.instance_bindings(&entry.name) {
            scope.insert(key, value);
        }
        for diagnostic in
            oxo_flow_core::symlink_policy::rule_output_symlink_diagnostics(rule, workdir, &scope)
        {
            tracing::warn!(rule = %entry.name, "{}", diagnostic);
        }
    }
    SubmissionPlan {
        to_run,
        skipped_fresh,
    }
}

/// Record the per-rule container-image provenance for a Kubernetes submission
/// (issue #1388) into `ck`.
///
/// Extracted from [`run_on_cluster`] so the wiring — which instances, which
/// map, merged into the checkpoint — is unit-tested without a live scheduler
/// (review M7). Persistence stays with the caller, which writes the checkpoint
/// before submitting so a crashed driver still leaves the record. The record
/// describes what the run PLANNED to submit; an abort after this point leaves
/// an identity for a job that may never have left.
fn record_planned_cluster_images(
    ck: &mut CheckpointState,
    plan: &ScheduledPlan,
    to_run: &HashSet<String>,
) {
    let mut planned: Vec<String> = to_run.iter().cloned().collect();
    planned.sort();
    ck.record_cluster_images(oxo_flow_core::backend::cluster_image_records(
        plan, &planned,
    ));
}

/// Map the blocking evaluator's outcome onto a dispatch-time `when` gate
/// decision (issue #1627), mirroring the local executor's issue-#374
/// handling: a panicked evaluator is a rule failure (exit `-1`, no when
/// verdict), and a cancelled evaluator is a `Cancelled` record (no when
/// verdict) — neither may masquerade as a false-condition skip.
fn when_gate_decision(
    rule_name: &str,
    evaluated: std::result::Result<bool, tokio::task::JoinError>,
) -> oxo_flow_core::backend::driver::WhenGateDecision {
    use oxo_flow_core::backend::driver::WhenGateDecision;
    match evaluated {
        Ok(true) => WhenGateDecision::Run,
        Ok(false) => WhenGateDecision::Skip(
            oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE.to_string(),
        ),
        Err(join_err) if join_err.is_cancelled() => {
            tracing::warn!(
                rule = %rule_name,
                error = %join_err,
                "when-condition evaluation was interrupted by the run abort — the rule is \
                 cancelled (not skipped; no gate verdict recorded)"
            );
            WhenGateDecision::Cancelled(
                "when-condition evaluation interrupted by run abort".to_string(),
            )
        }
        Err(join_err) => {
            tracing::error!(
                rule = %rule_name,
                error = %join_err,
                "when-condition evaluation task panicked — treating the rule as failed"
            );
            WhenGateDecision::Failed {
                exit_code: Some(-1),
                stderr: format!("when-condition evaluation task panicked: {join_err}"),
            }
        }
    }
}

/// Submit and track this workflow through the scheduler named by `cluster`.
pub(crate) async fn run_on_cluster(
    cluster: &ClusterProfile,
    args: ClusterRunArgs<'_>,
) -> Result<ClusterRunSummary> {
    let (backend, cluster_config) = job_config(cluster)?;

    // The will-run set: the same computation `dry-run` reports (see
    // `plan_submissions` for why `force_rules` is unioned in).
    // Snapshot under the checkpoint lock, then plan WITHOUT holding it:
    // strict resume hashes output manifests (on the blocking pool), and an
    // async lock must never span that work (LOW-5). The preview clones the
    // checkpoint internally anyway, so the snapshot adds no new class of cost.
    let ck_snapshot = args.checkpoint.lock().await.clone();
    let submission = plan_submissions(
        &ck_snapshot,
        args.config,
        args.dag,
        args.order,
        args.workdir,
        args.wildcard_values,
        args.sensitive_keys,
        &args.config.workflow.interpreter_map,
        args.checkpoint_path,
        args.rerun,
        args.resume_failed,
        args.force_rules,
        args.strict_output_verification,
    )
    .await;
    let to_run = submission.to_run;
    // Issue #1371 review N1: mark preserved checkpoint work as NOT executed
    // in this invocation before any submission — a cluster re-run with
    // nothing to submit, or a subset submission, must not look like it
    // performed the earlier run's work. Rules that settle through
    // `fold_record` clear their marker on the terminal record; a crashed
    // invocation keeps it (the rule did not complete there).
    {
        let mut ck = args.checkpoint.lock().await;
        ck.begin_execution_pass();
        if let Err(e) = ck.save_to_file_async(args.checkpoint_path).await {
            tracing::warn!("Failed to save checkpoint at run start: {e}");
        }
    }
    if !submission.skipped_fresh.is_empty() {
        // Issue #1083 (suggestion 4): output existence is not completion.
        // Say when a rule is skipped on that heuristic alone, so a lost
        // sample cannot hide behind a green run.
        let shown: Vec<String> = submission.skipped_fresh.iter().take(5).cloned().collect();
        let more = submission.skipped_fresh.len().saturating_sub(shown.len());
        eprintln!(
            "  {} {} skipped because declared outputs exist but the checkpoint \
             has no completion record — a killed job can leave partial outputs; \
             pass --rerun to force re-execution: {}{}",
            "Warning:".bold().yellow(),
            oxo_flow_core::plural(submission.skipped_fresh.len(), "rule was", "rules were"),
            shown.join(", "),
            if more > 0 {
                format!(" (+{more} more)")
            } else {
                String::new()
            }
        );
    }

    let mut summary = ClusterRunSummary::new();

    if to_run.is_empty() {
        eprintln!(
            "{} everything is up to date — nothing to submit",
            "Cluster:".bold().cyan()
        );
        // A run that executed nothing records nothing — and must say so,
        // exactly like the local path does when every rule was already
        // up to date (issue #276): the silent-empty case is what made
        // `provenance verify` claim "--provenance was never passed" to
        // users who had passed it (issue #1093).
        warn_if_nothing_recorded(&args).await;
        // Workflow-level terminal hooks (issue #1599): the local path's
        // all-up-to-date rerun still flows through `handle_run_completion`
        // and fires `on_complete`; mirror that here (failed = 0, so
        // `on_error` never fires on a clean no-op). Skipped counts the
        // already-fresh rules.
        crate::commands::run::hooks::run_terminal_hook(
            args.config,
            args.workdir,
            args.tmp_dir,
            0,
            0,
            submission.skipped_fresh.len(),
        )
        .await;
        return Ok(summary);
    }

    // The local path's cache default is `workdir/.oxo-flow/env-cache` (or
    // --cache-dir); the cluster path must share it so env state is not
    // split across two caches (issue #136 tier-2 audit — `EnvironmentResolver::new()`
    // would silently use the process-global default instead).
    let env_cache_dir = cluster_env_cache_dir(args.cache_dir.as_deref(), args.workdir);
    // Issue #1605: operator backend preference applies identically on the
    // cluster path (submit-host preflight and job-script rendering).
    let operator_prefer = crate::commands::env_prefer::resolve_operator_prefer(args.config)?;
    let env_resolver =
        EnvironmentResolver::with_cache_dir(&env_cache_dir).with_operator_prefer(operator_prefer);
    // Flags the cluster path cannot honor are announced at submit time —
    // never silently accepted (issue #136 tier-2 audit).
    if args.skip_env_setup {
        eprintln!(
            "  {} --skip-env-setup: rule environments are prepared inside each job script on \
             compute nodes, and this flag also disables submit-host singularity SIF pulls on \
             the cluster path — a singularity pull URI missing from the env cache must be \
             pre-staged or mapped via [cluster.singularity_sifs], or submission fails before \
             any job is submitted. Reference-build environments declared on [[references]] are \
             still prepared on the submit host, matching the local executor (accepted for \
             command-line parity)",
            "Warning:".bold().yellow()
        );
    }
    if args.ai_recover {
        eprintln!(
            "  {} --ai-recover is not supported on the cluster path — failed jobs are \
             recorded for resume/--resume-failed instead of AI-repaired",
            "Warning:".bold().yellow()
        );
    }
    // issue #1013 C2: honor the run's scratch directory on the cluster
    // path — export it into every job shell (build_with_scratch), since
    // jobs start from the scheduler's clean environment. The `merge` hook
    // passes the same `tmp_dir` into `merge_new_instances`, so runtime-
    // discovered output_pattern consumer instances get the exports too
    // (issue #1588).
    //
    // Sensitive values (issue #1120 / ledger RB-12) are routed BEFORE the
    // environment wrapper is built, so docker/singularity forward them by
    // name instead of re-expanding the literal on the compute node. Every
    // backend then gets the value through its own channel: an HPC env file
    // the driver writes and removes, or the cloud body's secret reference.
    // A unique token namespaces this submission's pre_exec hook markers
    // (issue #1599 review finding): stale markers from an earlier run or a
    // standalone `cluster submit` can never be mistaken for this run's.
    let pre_exec_token = oxo_flow_core::executor::process::new_pre_exec_token("run");
    let mut plan = ScheduledPlan::build_with_scratch_and_sensitive_token(
        args.config,
        args.dag,
        args.workdir,
        &env_resolver,
        args.wildcard_values,
        args.tmp_dir,
        args.sensitive_values,
        &pre_exec_token,
    )
    .map_err(|e| anyhow::anyhow!("failed to build the execution plan: {e}"))?;

    let run_dir = create_run_dir(args.workdir)?;

    // Record the cluster identity before anything is submitted (issue
    // #1427): a later `resume` re-resolves the profile/backend/queue from the
    // checkpoint instead of guessing. An up-to-date run returns before this
    // point (it creates no run directory either), keeping the predecessor's
    // identity.
    {
        let mut ck = args.checkpoint.lock().await;
        ck.set_cluster_run(Some(ClusterRunRecord {
            profile: args.profile_name.to_string(),
            backend: backend.to_string(),
            queue: cluster_config.queue.clone(),
            account: cluster_config.account.clone(),
            run_dir: Some(run_dir.to_string_lossy().into_owned()),
        }));
        if let Err(e) = ck.save_to_file_async(args.checkpoint_path).await {
            tracing::warn!("Failed to save checkpoint cluster identity: {e}");
        }
    }

    // A rule that alone exceeds the workflow's own declared budget would be
    // rejected by the queue (or run into swap) after the fact — say so before
    // anything leaves for the scheduler.
    if let Some(budget) = args.config.resource_budget.as_ref() {
        check_budget(&plan, &to_run, budget)?;
    }
    reject_cluster_plan_directives(&plan, &to_run)?;
    reject_unbound_placeholders(&plan, args.config, &to_run)?;
    reject_unsafe_rendered_commands(&plan, &to_run, args.workdir)?;

    // Submit-host singularity SIF resolution (issue #1600): HPC job scripts
    // share the submit host's filesystem, so pull URIs are resolved to local
    // SIF paths here and the wrapper is rewritten before any script leaves.
    // One memo spans the initial plan and merge-discovered rules: a cached
    // SIF verifies once per unique (path, spec) and collisions fail closed
    // across both resolution passes.
    let sif_memo = std::sync::Arc::new(std::sync::Mutex::new(SingularitySifMemo::default()));
    if backend.is_hpc_scheduler() {
        let mut planned: Vec<String> = to_run.iter().cloned().collect();
        planned.sort();
        let mut memo = sif_memo
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        oxo_flow_core::backend::resolve_plan_singularity_sifs(
            &mut plan,
            &planned,
            &env_resolver,
            SingularitySifOptions {
                cache_dir: &env_cache_dir,
                mapping: &cluster.singularity_sifs,
                dry_run: false,
                allow_pull: !args.skip_env_setup,
            },
            &mut memo,
        )
        .map_err(|e| {
            anyhow::anyhow!("singularity image resolution failed before submission: {e}")
        })?;
    }

    // Container-image provenance (issue #1388). Kubernetes renders a rule's
    // container environment as the pod's own image; record which image each
    // planned rule is to run as — or that it fell back to the folded local
    // wrapper, or runs a system environment — so `provenance verify` can
    // report it after the fact. The digest is the submit host's offline
    // `docker image inspect` answer, or absent; it never claims what a node
    // pulled. Recorded (and persisted) before submission so a crashed driver
    // still leaves the record.
    if backend == ClusterBackend::Kubernetes {
        let mut ck = args.checkpoint.lock().await;
        record_planned_cluster_images(&mut ck, &plan, &to_run);
        if let Err(e) = ck.save_to_file_async(args.checkpoint_path).await {
            tracing::warn!("Failed to save checkpoint: {e}");
        }
    }

    let driver_defaults = DriverConfig::default();
    let mut max_submitted = args
        .max_submitted
        .or(cluster.max_submitted)
        .unwrap_or(driver_defaults.max_submitted);
    // `[resource_budget] max_jobs` caps the total concurrently running jobs;
    // on the cluster path the in-flight cap IS max_submitted, so the budget
    // clamps the resolved cap the same way the local path clamps `-j`
    // (issue #1013 E1). max_memory/max_threads stay hard per-rule errors in
    // check_budget above.
    if let Some(max_jobs) = args
        .config
        .resource_budget
        .as_ref()
        .and_then(|b| b.max_jobs)
        && max_submitted > max_jobs
    {
        eprintln!(
            "  {} [resource_budget] max_jobs = {} caps the requested submission concurrency — submitting at most {} jobs in flight",
            "Warning:".bold().yellow(),
            max_jobs,
            max_jobs
        );
        max_submitted = max_jobs;
    }
    let mut driver_config = DriverConfig {
        // CLI flag beats the profile, which beats the driver default.
        max_submitted,
        max_array_size: cluster
            .max_array_size
            .unwrap_or(driver_defaults.max_array_size),
        no_arrays: false,
        poll_interval: cluster
            .poll_interval_duration()
            .unwrap_or(driver_defaults.poll_interval),
        // No wall-clock budget: cluster jobs legitimately sit in the queue
        // for hours. Cancellation is the user's signal call (below).
        poll_timeout: None,
        unknown_settle_grace: std::time::Duration::from_secs(90),
        // Wired below, after the watch channel exists.
        cancel: None,
        // Issue #1093 F2b: `-k` reaches the driver — the required-failure
        // cancel decision is the one thing it changes (interrupts below
        // always cancel).
        keep_going: args.keep_going,
    };
    // Wire OS signals into the driver: SIGINT/SIGTERM/SIGHUP cancel every
    // in-flight scheduler job and surface as a Cancelled error carrying the
    // interrupted records (issue #1013 C1).
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(None::<CancelSignal>);
    let signal_task = tokio::spawn(async move {
        if let Some(signal) = crate::commands::run::signals::wait_for_termination_signal().await {
            let _ = cancel_tx.send(Some(CancelSignal {
                signal_name: signal.name,
                signum: signal.signum,
            }));
        }
    });
    driver_config.cancel = Some(cancel_rx);

    eprintln!(
        "{} submitting up to {} to {} (max {} in flight)",
        "Cluster:".bold().cyan(),
        oxo_flow_core::plural(to_run.len(), "job", "jobs"),
        backend,
        driver_config.max_submitted
    );
    eprintln!("  run directory: {}", run_dir.display());

    // Operator-supplied secret references (OXO_FLOW_SECRET_REFS): only GCP
    // Batch has a submission-time field (`secretVariables`) for them; the
    // other backends resolve routed names through their own channel
    // (issue #1120 / ledger RB-12).
    let executor = ClusterExecutor::new(backend, cluster_config)
        .with_placement(cluster.placement.clone())?
        .with_workdir(args.workdir.to_path_buf())
        // K8s Job names carry this scope so a re-run never collides with the
        // previous run's completed Jobs (issue #1158 live campaign).
        .with_name_scope(run_dir.to_string_lossy().into_owned())
        .with_secret_refs(oxo_flow_core::backend::secret_refs_from_env());
    let driver = BackendDriver::new(Arc::new(executor), driver_config);
    // Rule lifecycle hooks (issue #1599). `on_success`/`on_failure` fire on
    // the SUBMIT HOST at settle time, from the driver's `on_settle` hook —
    // the same place the local executor runs them after a rule settles. The
    // settle hook receives only a `JobRecord` (the rule name), so the plan's
    // rules and their wildcard bindings are mirrored into a shared registry
    // keyed by rule name. The registry is extended by the `merge` hook when
    // an output_pattern producer discovers new instances, so a discovered
    // consumer's hooks run with the same rendered values as the planned
    // instances. Lock order is always short: entries are cloned out and the
    // std mutex guard is dropped before any await or hook execution.
    let hook_rules: HookRuleRegistry = Arc::new(std::sync::Mutex::new(
        plan.rules
            .iter()
            .map(|(name, sr)| (name.clone(), (sr.rule.clone(), sr.wildcard_values.clone())))
            .collect(),
    ));
    let settle_hook_rules = hook_rules.clone();
    let submit_hook_rules = hook_rules.clone();
    // Backend selected per rule by the resolver (issue #1605), mirrored in
    // a shared registry like the hooks so the submit-time RUNNING record
    // and merge-discovered instances carry the same attribution.
    let selected_backends: std::sync::Arc<std::sync::Mutex<HashMap<String, Option<String>>>> =
        std::sync::Arc::new(std::sync::Mutex::new(
            plan.rules
                .iter()
                .map(|(name, sr)| (name.clone(), sr.selected_backend.clone()))
                .collect(),
        ));
    let submit_selected_backends = selected_backends.clone();
    let merge_selected_backends = selected_backends.clone();
    // Submit-time checkpoint recording (issue #136 H6): a crashed driver
    // leaves truthful RUNNING entries for accepted jobs, so `resume` /
    // `--resume-failed` re-queue them instead of losing them. The scheduler
    // job id (and an array element's base id) is recorded alongside
    // (issue #1427), which is what lets `resume` re-attach to a live job
    // instead of blindly resubmitting it.
    // Kubernetes image provenance for instances discovered at merge time
    // (issue #1581 review): the sync merge hook cannot await the checkpoint
    // lock, so it queues the records and every checkpoint-writing hook
    // (`on_submit`, `on_settle`) drains them under the lock before saving —
    // before any discovered consumer can be submitted.
    let op_pending_images: std::sync::Arc<
        std::sync::Mutex<
            std::collections::BTreeMap<
                String,
                oxo_flow_core::executor::checkpoint::ClusterImageRecord,
            >,
        >,
    > = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new()));
    let submit_ck = args.checkpoint.clone();
    let submit_path = args.checkpoint_path.to_path_buf();
    let backend_name = backend.to_string();
    let submit_pending_images = op_pending_images.clone();
    let on_submit = move |rule: String,
                          job: String,
                          array_base: Option<String>,
                          placement: Option<oxo_flow_core::placement::PlacementDecision>|
          -> std::pin::Pin<
        Box<dyn std::future::Future<Output = oxo_flow_core::error::Result<()>> + Send>,
    > {
        let ck = submit_ck.clone();
        let path = submit_path.clone();
        let backend_name = backend_name.clone();
        let pending_images = submit_pending_images.clone();
        let selected_backends = submit_selected_backends.clone();
        let hook_rules = submit_hook_rules.clone();
        Box::pin(async move {
            // Record the true runtime when verdict the moment the gate-passed
            // rule is accepted, mirroring the local executor's insert before
            // staging/execution (issue #1627 review NIT): a long-running or
            // SIGKILLed in-flight rule then never leaves a stale pre-run false.
            // Gate failures/cancellations never reach this hook, so they
            // persist no verdict.
            let has_when = {
                let guard = match hook_rules.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => {
                        tracing::warn!("hook rule registry lock was poisoned — recovering");
                        poisoned.into_inner()
                    }
                };
                guard.get(&rule).is_some_and(|(r, _)| r.when.is_some())
            };
            let mut ck = ck.lock().await;
            let drained = {
                let mut pending = match pending_images.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                std::mem::take(&mut *pending)
            };
            if !drained.is_empty() {
                ck.record_cluster_images(drained);
            }
            if has_when {
                ck.when_verdicts.insert(rule.clone(), true);
            }
            // The in-flight set is what the local scheduler consults
            // (issue #685); on this path it is also the truthful answer to
            // "was this rule submitted and never settled" when the driver
            // dies (issue #1083).
            ck.mark_running(&rule);
            ck.record_cluster_job(
                &rule,
                ClusterJobRecord {
                    job_id: job,
                    array_base,
                    backend: backend_name,
                    submitted_at: chrono::Utc::now(),
                    placement: placement.clone(),
                },
            );
            let selected_backend = {
                let guard = match selected_backends.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                guard.get(&rule).cloned().flatten()
            };
            ck.record_run(
                &oxo_flow_core::executor::JobRecord {
                    selected_backend,
                    resources: None,
                    signal: None,
                    rule: rule.clone(),
                    status: oxo_flow_core::executor::JobStatus::Running,
                    enqueued_at: Some(chrono::Utc::now()),
                    started_at: Some(chrono::Utc::now()),
                    finished_at: None,
                    exit_code: None,
                    stdout: None,
                    stderr: None,
                    command: None,
                    retries: 0,
                    skip_reason: None,
                    max_rss_mb: None,
                    cpu_seconds: None,
                    caption: None,
                },
                // The submit placeholder carries no captured streams —
                // inline-only keeps it sidecar-free (nothing to reference).
                &oxo_flow_core::executor::TailCapture::inline_only(),
            );
            // Issue #1663: persist the placement decision on the rule-run
            // record; later terminal record updates preserve it.
            if let Some(placement) = placement
                && let Some(run) = ck.rule_runs.get_mut(&rule)
            {
                run.placement = Some(placement);
            }
            // M-7: this hook is awaited inline inside the driver's submit
            // loop — the blocking save would park the executor thread on
            // disk I/O per submission.
            ck.save_to_file_async(&path).await
        })
    };
    // Incremental completion folding (issue #1083): the driver hands every
    // terminal record to this hook as it settles, and the checkpoint is
    // saved immediately. A crash from here on leaves authoritative
    // completed/failed sets instead of an empty `completed_rules`, so the
    // restart never has to guess from output existence.
    let settle_args = &args;
    let settle_pending_images = op_pending_images.clone();
    let settle_pre_exec_token = pre_exec_token.clone();
    // Runtime when-false skips during a dispatch wave batch their checkpoint
    // saves (issue #1627 review SHOULD-FIX 3); the post-driver flush below
    // bounds the crash window. Other terminal records keep immediate saves.
    let when_skip_save_batch = std::sync::Arc::new(std::sync::Mutex::new(WhenSkipSaveBatch::new()));
    let settle_when_skip_batch = when_skip_save_batch.clone();
    // Live tally of records settled through the driver hook (issue #1655).
    // Normal/RequiredFailureHalt paths count the driver's returned record
    // vector fresh below; interrupt and cost-halt paths do not receive the
    // full vector, so they seed their summary from this settled truth
    // instead of reporting zeros.
    let live_settled: std::sync::Arc<std::sync::Mutex<ClusterRunSummary>> =
        std::sync::Arc::new(std::sync::Mutex::new(ClusterRunSummary::new()));
    let settle_live_settled = live_settled.clone();
    let on_settle: oxo_flow_core::backend::driver::SettleHook<'_> =
        Box::new(move |record: JobRecord| {
            let pending_images = settle_pending_images.clone();
            let hook_rules = settle_hook_rules.clone();
            let pre_exec_token = settle_pre_exec_token.clone();
            let when_skip_batch = settle_when_skip_batch.clone();
            let live_settled = settle_live_settled.clone();
            Box::pin(async move {
                if is_when_gate_skip(&record) {
                    fold_when_gate_skip_throttled(settle_args, &record, &when_skip_batch).await;
                } else {
                    fold_record(settle_args, &record).await;
                }
                // Count the settled record once for the interrupt/cost-halt
                // seed. This is a separate tally from the post-run summary so
                // the normal path never double-counts.
                {
                    let config = expanded_config(settle_args);
                    let mut live = match live_settled.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    count_outcome(&config, &record, &mut live);
                }
                let drained = {
                    let mut pending = match pending_images.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    std::mem::take(&mut *pending)
                };
                if !drained.is_empty() {
                    let mut ck = settle_args.checkpoint.lock().await;
                    ck.record_cluster_images(drained);
                    if let Err(e) = ck.save_to_file_async(settle_args.checkpoint_path).await {
                        tracing::warn!("Failed to save checkpoint: {e}");
                    }
                }
                run_settle_rule_hook(settle_args, &hook_rules, &pre_exec_token, &record).await;
                Ok(())
            })
        });
    // #1400 enforced cost budget: the driver consults this async gate once per
    // round before the submit wave, reusing the SAME canonical accrual the
    // local scheduler uses (`resource_ledger` + `cost_budget`) over the shared
    // checkpoint — never a hand copy. `Some(message)` withholds every NEW
    // dispatch; in-flight jobs settle honestly (they are never killed). The
    // gate's message AND structured detail are stashed so the terminal
    // contract can classify the driver's own cost-stop error (it returns the
    // message verbatim) and still report the breach after the run ends.
    // Review F4: classification is by the latched MESSAGE matched against the
    // driver's error, never by slot presence alone — a deadline or stall
    // error that happens to follow a latched cap keeps its real identity.
    let cost_slot: std::sync::Arc<std::sync::Mutex<Option<(String, serde_json::Value)>>> =
        std::sync::Arc::new(std::sync::Mutex::new(None));
    let cost_gate: Option<oxo_flow_core::backend::driver::CostGateHook<'_>> = args
        .config
        .resource_budget
        .as_ref()
        .and_then(|b| b.max_cost.clone())
        .map(|budget| {
            let gate_ck = args.checkpoint.clone();
            let gate_discovered = args.discovered.clone();
            let slot = cost_slot.clone();
            // Sorted: `pending_ready` rides the persisted summary, so it
            // must not depend on HashSet iteration order (review finding 4).
            // The discovered set is read at call time so runtime-instantiated
            // output_pattern consumers join the pending-rule accounting.
            let base_names: Vec<String> = to_run.iter().cloned().collect();
            Box::new(move || {
                let ck = gate_ck.clone();
                let discovered = gate_discovered.clone();
                let slot = slot.clone();
                let budget = budget.clone();
                let mut names = base_names.clone();
                {
                    let d = match discovered.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    names.extend(d.iter().cloned());
                }
                names.sort();
                names.dedup();
                Box::pin(async move {
                    let (rules, pending_names) = {
                        let ck = ck.lock().await;
                        let rules = oxo_flow_core::resource_ledger::build_resource_ledger(
                            &ck, None, None, None,
                        )
                        .rules;
                        let pending: Vec<String> = names
                            .iter()
                            .filter(|r| {
                                !ck.completed_rules.contains(*r)
                                    && !ck.failed_rules.contains(*r)
                                    && !when_gate_skipped_rule(&ck, r)
                            })
                            .cloned()
                            .collect();
                        (rules, pending)
                    };
                    let accrual = oxo_flow_core::cost_budget::accrue_cost(&rules, &budget);
                    if !accrual.must_stop() {
                        return None;
                    }
                    let message = crate::commands::run::cost_budget_abort_message(
                        &accrual,
                        pending_names.len(),
                    );
                    *slot
                        .lock()
                        .expect("cost-slot mutex is never held across a panic-prone operation") =
                        Some((
                            message.clone(),
                            crate::commands::run::cost_budget_detail(&accrual, &pending_names),
                        ));
                    Some(message)
                })
                    as std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send>>
            }) as oxo_flow_core::backend::driver::CostGateHook<'_>
        });
    // Terminal-breach reporting (review F2/F3): the Ok path needs the SAME
    // canonical budget + checkpoint the gate used, so a run that ends with
    // every record terminal while the cap was latched can attach the final
    // accrual (recomputed — the latch-time detail predates the last settles).
    let post_cost_ck = args.checkpoint.clone();
    let post_cost_budget = args
        .config
        .resource_budget
        .as_ref()
        .and_then(|b| b.max_cost.clone());
    // Runtime output_pattern discovery (issue #1581): when a producer
    // instance succeeds, run the shared core scan/domain-contribution/
    // consumer-instantiation helper exactly like the local path does, then
    // merge the discovered consumer instances into the live plan so they are
    // submitted in this run. The hook and merge read the shared config the
    // production loop updates as discoveries land.
    let op_checkpoint = args.checkpoint.clone();
    let op_shared_config = args.shared_config.clone();
    let op_discovered = args.discovered.clone();
    let op_workdir = args.workdir.to_path_buf();
    let op_checkpoint_path = args.checkpoint_path.to_path_buf();
    let output_pattern: oxo_flow_core::backend::driver::OutputPatternHook<'_> =
        Box::new(move |instance_name: String| {
            let checkpoint = op_checkpoint.clone();
            let shared_config = op_shared_config.clone();
            let discovered = op_discovered.clone();
            let workdir = op_workdir.clone();
            let checkpoint_path = op_checkpoint_path.clone();
            Box::pin(async move {
                let completed: std::collections::BTreeSet<String> =
                    checkpoint.lock().await.completed_rules.clone();
                let mut config = match shared_config.lock() {
                    Ok(guard) => guard.clone(),
                    Err(poisoned) => {
                        tracing::warn!("shared config lock was poisoned — recovering");
                        poisoned.into_inner().clone()
                    }
                };
                // The settling producer's instance is Success by the time
                // the driver invokes this hook, but `on_settle` marks it
                // completed only after the hook returns — count the settling
                // instance itself so the completeness gate sees the truth.
                let is_complete =
                    |rule: &Rule| rule.name == instance_name || completed.contains(&rule.name);
                let discovery = oxo_flow_core::output_pattern::process_output_pattern_instance(
                    &mut config,
                    &instance_name,
                    &workdir,
                    &checkpoint,
                    &checkpoint_path,
                    &is_complete,
                )
                .await?;
                if discovery.matched_no_files {
                    let pattern = oxo_flow_core::output_pattern::output_pattern_display(
                        &config,
                        &instance_name,
                        discovery.producer_template.as_deref(),
                    );
                    eprintln!(
                        "{} {}",
                        "Warning:".bold().yellow(),
                        oxo_flow_core::output_pattern::output_pattern_no_files_warning(
                            &pattern,
                            &instance_name
                        )
                    );
                }
                {
                    let mut guard = match shared_config.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    *guard = config;
                }
                let new_names = discovery.new_instances;
                if !new_names.is_empty() {
                    let mut discovered = match discovered.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    discovered.extend(new_names.iter().cloned());
                }
                Ok(new_names)
            })
        });
    let merge_hook_rules = hook_rules.clone();
    let merge_shared_config = args.shared_config.clone();
    let merge_workdir = args.workdir;
    let merge_values = args.wildcard_values;
    let merge_tmp_dir = args.tmp_dir;
    let merge_pre_exec_token = pre_exec_token.clone();
    let merge_sensitive = args.sensitive_values;
    let merge_budget = args.config.resource_budget.clone();
    let merge_backend = backend;
    let merge_sif_cache_dir = env_cache_dir.clone();
    let merge_singularity_sifs = cluster.singularity_sifs.clone();
    let merge_allow_pull = !args.skip_env_setup;
    let merge_sif_memo = sif_memo.clone();
    let merge_pending_images = op_pending_images.clone();
    let merge: oxo_flow_core::backend::driver::PlanMerge<'_> = Box::new(
        move |plan: &mut ScheduledPlan,
              new_names: &[String]|
              -> std::result::Result<(), oxo_flow_core::error::OxoFlowError> {
            let config = match merge_shared_config.lock() {
                Ok(guard) => guard.clone(),
                Err(poisoned) => {
                    tracing::warn!("shared config lock was poisoned — recovering");
                    poisoned.into_inner().clone()
                }
            };
            let dag = WorkflowDag::from_config(&config).map_err(|e| {
                oxo_flow_core::error::OxoFlowError::Config {
                    message: format!(
                        "failed to rebuild workflow DAG after output_pattern fan-out: {e}"
                    ),
                }
            })?;
            plan.merge_new_instances_token(
                &config,
                &dag,
                merge_workdir,
                &env_resolver,
                merge_values,
                merge_tmp_dir,
                new_names,
                &oxo_flow_core::executor::process::sensitive_bindings(merge_sensitive),
                &merge_pre_exec_token,
            )?;
            // Issue #1581 review: the plan-time cluster rejection gates ran
            // only on the initial plan. A deferred output_pattern consumer is
            // a whole Rule clone, so a runtime-discovered instance can carry
            // `localrule = true`, `scratch = true`, an
            // unbound placeholder, or a budget breach — re-run the SAME
            // helpers over the discovered instances before any submission.
            let discovered: HashSet<String> = new_names.iter().cloned().collect();
            let gate_error = |e: anyhow::Error| oxo_flow_core::error::OxoFlowError::Config {
                message: e.to_string(),
            };
            if let Some(budget) = merge_budget.as_ref() {
                check_budget(plan, &discovered, budget).map_err(gate_error)?;
            }
            reject_cluster_plan_directives(plan, &discovered).map_err(gate_error)?;
            reject_unbound_placeholders(plan, &config, &discovered).map_err(gate_error)?;
            reject_unsafe_rendered_commands(plan, &discovered, merge_workdir)
                .map_err(gate_error)?;
            // Issue #1599: discovered instances join the settle-time hook
            // registry BEFORE any of them can be submitted (the driver only
            // submits after this merge hook returns).
            {
                let mut registry = match merge_hook_rules.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => {
                        tracing::warn!("hook rule registry lock was poisoned — recovering");
                        poisoned.into_inner()
                    }
                };
                let mut selected_backends = match merge_selected_backends.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => {
                        tracing::warn!("selected backend registry lock was poisoned — recovering");
                        poisoned.into_inner()
                    }
                };
                for name in new_names {
                    if let Some(sr) = plan.rules.get(name) {
                        registry
                            .insert(name.clone(), (sr.rule.clone(), sr.wildcard_values.clone()));
                        selected_backends.insert(name.clone(), sr.selected_backend.clone());
                    }
                }
            }
            if merge_backend.is_hpc_scheduler() {
                let mut sorted: Vec<String> = discovered.iter().cloned().collect();
                sorted.sort();
                let mut memo = merge_sif_memo
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                oxo_flow_core::backend::resolve_plan_singularity_sifs(
                    plan,
                    &sorted,
                    &env_resolver,
                    SingularitySifOptions {
                        cache_dir: &merge_sif_cache_dir,
                        mapping: &merge_singularity_sifs,
                        dry_run: false,
                        allow_pull: merge_allow_pull,
                    },
                    &mut memo,
                )
                .map_err(|e| gate_error(anyhow::anyhow!(e)))?;
            }
            if merge_backend == ClusterBackend::Kubernetes {
                let mut sorted: Vec<String> = discovered.into_iter().collect();
                sorted.sort();
                let images = oxo_flow_core::backend::cluster_image_records(plan, &sorted);
                let mut pending = match merge_pending_images.lock() {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
                pending.extend(images);
            }
            Ok(())
        },
    );
    // Dispatch-time `when` gate (issue #1627). `plan_submissions` prunes
    // plan-time-false rules; runtime functions (`reads_count` / `wc_lines` /
    // `file_size` / `regex_extract` / `json_value`) defer at plan time and can only be
    // decided after their producer's job has settled. Re-evaluate every
    // ready rule here with the SAME shared evaluator the local executor
    // uses — typed config + wildcard scope, run workdir, workflow base dir —
    // so a false variant is skipped instead of submitted alongside its
    // mutually exclusive twin sharing declared outputs.
    let when_shared_config = args.shared_config.clone();
    let when_workdir = args.workdir.to_path_buf();
    // Same workflow root the local executor passes as `base_dir` (issue
    // #241): `file_exists(...)` resolves relative paths against it.
    let when_base_dir = args.workflow_dir.to_path_buf();
    let when_gate: Option<oxo_flow_core::backend::driver::WhenGateHook<'_>> =
        Some(Box::new(move |sr: &ScheduledRule| {
            let shared_config = when_shared_config.clone();
            let workdir = when_workdir.clone();
            let base_dir = when_base_dir.clone();
            let rule = sr.rule.clone();
            let wildcard_values = sr.wildcard_values.clone();
            Box::pin(async move {
                let Some(condition) = rule.when.clone() else {
                    return oxo_flow_core::backend::driver::WhenGateDecision::Run;
                };
                let typed_config = {
                    let guard = match shared_config.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => {
                            tracing::warn!("shared config lock was poisoned — recovering");
                            poisoned.into_inner()
                        }
                    };
                    guard.config.clone()
                };
                let rule_name = rule.name.clone();
                let evaluated = tokio::task::spawn_blocking(move || {
                    oxo_flow_core::executor::process::evaluate_condition_at_execution(
                        &condition,
                        &typed_config,
                        &wildcard_values,
                        &workdir,
                        Some(&base_dir),
                    )
                })
                .await;
                when_gate_decision(&rule_name, evaluated)
            })
        }));
    let run_result = driver
        .run(
            &mut plan,
            &to_run,
            DriverOptions {
                run_dir: &run_dir,
                on_checkpoint: None,
                merge: Some(merge),
                output_pattern: Some(output_pattern),
                sensitive_values: args.sensitive_values,
                on_submit: Some(Box::new(on_submit)),
                on_settle: Some(on_settle),
                cost_gate,
                when_gate,
            },
        )
        .await;
    // Bound the runtime when-skip save debounce window on every exit path
    // (success, interrupt, cost halt, driver error) before the records are
    // folded/reported (issue #1627 review SHOULD-FIX 3).
    flush_when_gate_skip_saves(&args, &when_skip_save_batch).await;
    // Current invocation's execution set (to_run plus runtime-discovered
    // consumers): terminal hooks on the error/cost paths count only rules in
    // this scope, never historical checkpoint entries (issue #1627 re-review
    // NIT 2).
    let mut execution_scope: HashSet<String> = to_run.clone();
    {
        let discovered = match args.discovered.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        execution_scope.extend(discovered.iter().cloned());
    }
    signal_task.abort();
    // Safety drain for Kubernetes image records queued by the merge hook
    // when no checkpoint-writing hook ran after the merge (e.g. a merge right
    // before an abort/error).
    {
        let drained = {
            let mut pending = match op_pending_images.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            std::mem::take(&mut *pending)
        };
        if !drained.is_empty() {
            let mut ck = args.checkpoint.lock().await;
            ck.record_cluster_images(drained);
            if let Err(e) = ck.save_to_file_async(args.checkpoint_path).await {
                tracing::warn!("Failed to save checkpoint: {e}");
            }
        }
    }
    // A cancellation must persist its interrupted records like any terminal
    // state — dropping them through map_err would lose the only truthful
    // account of what the signal stopped (and skip the failed-count
    // summary the webhook + exit contract below rely on). The signal's
    // `128 + signum` exit code rides along: grading the run by its failure
    // counts alone made a `required = false` interrupt look like success.
    //
    // Review finding: the driver's cancel path marks each interrupted record
    // `Failed` and returns without `on_settle`, so the post-run settle-hook
    // loop below must fire `on_failure` for them (exactly once — they never
    // passed `on_settle`).
    let mut from_interrupt = false;
    let records = match run_result {
        Ok(records) => records,
        Err(oxo_flow_core::error::OxoFlowError::Cancelled {
            records: interrupted,
            exit_code,
            message,
            ..
        }) => {
            // Surface the cancellation detail (including "may still be
            // running: <ids>" when a cancel itself failed) at ERROR level:
            // the per-target WARNs are suppressed by --quiet / RUST_LOG=error,
            // and that detail must never be silent (review of #1188, D2).
            if !message.trim().is_empty() {
                eprintln!("{} {}", "Cancelled:".red().bold(), message);
            }
            // The Cancelled error carries only the interrupted in-flight
            // records; rules that settled before the signal are already in
            // the live settle tally and the checkpoint. Seed the summary from
            // that settled truth so the interrupt reports actual counts
            // instead of zeros (issue #1655).
            seed_summary_from_settled(&live_settled, &mut summary);
            summary.interrupt_exit_code = Some(exit_code);
            from_interrupt = true;
            interrupted
        }
        Err(oxo_flow_core::error::OxoFlowError::RequiredFailureHalt {
            rule,
            message,
            records,
        }) => {
            // Issue #1634 review: the required-failure fail-fast halt is a
            // terminal RUN failure, not an infrastructure error. Its records
            // carry the settled truth (failed rule, cancelled siblings,
            // blocked dependents), so route them through the same post-run
            // counting/terminal-hook path as a normal failure — the `--json`
            // summary and `workflow_failed` webhook still fire with real
            // counts instead of the zeroed Drop fallback. The failed rule
            // enters the "Failed rules:" block with the driver's diagnosis.
            push_rule_listing(&mut summary.failures, &rule, message);
            records
        }
        Err(e) => {
            // #1400: the cost gate fired and ended the run with a structured
            // `Config` error. In-flight jobs already settled through the
            // `on_settle` hook, so the checkpoint holds their truth; surface
            // the terminal contract through `summary.cost_budget` instead of
            // swallowing it into a bare error (the caller maps it to the
            // observable `cost_budget_exceeded` outcome).
            //
            // Review F4: classification matches the DRIVER'S OWN cost-stop
            // error (it returns the gate's message verbatim) against the
            // latched slot — never slot presence alone, so a deadline
            // ("poll timeout exceeded") or stall error that follows a
            // latched cap keeps its real identity.
            let stop = cost_slot
                .lock()
                .expect("cost-slot mutex is never held across a panic-prone operation")
                .take();
            let cost_stopped = matches!(
                &e,
                oxo_flow_core::error::OxoFlowError::Config { message }
                    if stop.as_ref().is_some_and(|(m, _)| m == message)
            );
            if cost_stopped {
                let (_, detail) = stop.expect("matched the latched cost slot");
                eprintln!("{} {}", "Cost budget:".red().bold(), e);
                seed_summary_from_settled(&live_settled, &mut summary);
                resolve_blocked_dependencies_from_summary(args.dag, &mut summary);
                sort_summary_lists(&mut summary);
                summary.cost_budget = Some(detail);
                summary.cost_halt = true;
                print_cluster_terminal_summary(&summary);
                flush_when_gate_skip_saves(&args, &when_skip_save_batch).await;
                warn_if_nothing_recorded(&args).await;
                terminal_hook_from_checkpoint(&args, &execution_scope, Some(&summary.counts)).await;
                return Ok(summary);
            }
            // A real failure after a latched cap: the failure keeps its
            // identity, but the breach is never silent — the latched detail
            // names what was known when the cap tripped.
            if let Some((_, detail)) = &stop {
                eprintln!(
                    "{} the cost budget had latched before this failure: {detail}",
                    "Cost budget:".red().bold()
                );
            }
            // Issue #1655 review SHOULD-FIX 5: a driver-internal error is a
            // terminal run outcome. Seed the summary from every settled
            // record (including blocked/no-shell skips now routed through
            // on_settle), print the human summary, and hand the summary to
            // the caller so `--json`/webhook emit real counts instead of the
            // zeroed Drop fallback before the CLI error is returned.
            seed_summary_from_settled(&live_settled, &mut summary);
            resolve_blocked_dependencies_from_summary(args.dag, &mut summary);
            sort_summary_lists(&mut summary);
            summary.driver_error = Some(e.to_string());
            print_cluster_terminal_summary(&summary);
            // Workflow-level terminal hooks (issue #1599): the run failed,
            // so `on_error` must fire before the error propagates. At least
            // one failure is forced so `on_error` is selected even when the
            // driver failed before any rule settled.
            flush_when_gate_skip_saves(&args, &when_skip_save_batch).await;
            terminal_hook_from_checkpoint(&args, &execution_scope, Some(&summary.counts)).await;
            return Ok(summary);
        }
    };
    // Review F2/F3 (#1400): the driver also breaks out with `Ok` when every
    // record reached a terminal state while the cap was latched — in-flight
    // settles pushed the accrual past it (terminal breach), or dep-blocked
    // rules were skipped into `done` (F2's silent-drop case). The run is
    // over, not halted: attach the FINAL accrual — recomputed from the
    // settled checkpoint so late in-flight settles count — and let the
    // records decide the status, exactly like the local completion path.
    // An interrupted run (the Cancelled arm above) keeps its own truth: its
    // jobs did NOT settle, so no "settled" breach line and no detail.
    //
    // Issue #1837: the same recomputed accrual also catches the
    // `on_unknown = "report"` unknown-accrual residual — the gate never
    // latched (dispatch continued), and the run completed with no number to
    // enforce. Mirror the local completion path: attach `cost_budget`
    // (`accrued: null`, `unknown_rules`, `on_unknown: "report"`,
    // `pending_ready: []`) and print the `Cost budget:` residual line.
    if summary.interrupt_exit_code.is_none()
        && let Some(budget) = post_cost_budget.as_ref()
    {
        let latched_cost = cost_slot
            .lock()
            .expect("cost-slot mutex is never held across a panic-prone operation")
            .take();
        // Sorted (review finding 4): `pending_ready` must not depend on
        // HashSet iteration order — the persisted artifact is compared and
        // audited.
        let mut names: Vec<String> = to_run.iter().cloned().collect();
        {
            let discovered = match args.discovered.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            names.extend(discovered.iter().cloned());
        }
        names.sort();
        names.dedup();
        let (rules, pending_names) = {
            let ck = post_cost_ck.lock().await;
            let rules =
                oxo_flow_core::resource_ledger::build_resource_ledger(&ck, None, None, None).rules;
            let pending: Vec<String> = names
                .iter()
                .filter(|r| {
                    !ck.completed_rules.contains(*r)
                        && !ck.failed_rules.contains(*r)
                        && !when_gate_skipped_rule(&ck, r)
                })
                .cloned()
                .collect();
            (rules, pending)
        };
        let accrual = oxo_flow_core::cost_budget::accrue_cost(&rules, budget);
        if latched_cost.is_some() {
            eprintln!(
                "{} the run ended with the declared [resource_budget] max_cost cap \
                 exceeded: accrued {} against the cap of {} {} — every dispatched \
                 job settled; the cost_budget detail rides the --json summary.",
                "Cost budget:".red().bold(),
                accrual
                    .accrued
                    .map(|v| format!("{v:.6} {}", accrual.currency))
                    .unwrap_or_else(|| "unknown".to_string()),
                accrual.limit,
                accrual.currency
            );
            summary.cost_budget = Some(crate::commands::run::cost_budget_detail(
                &accrual,
                &pending_names,
            ));
        } else if accrual.reports_unknown_residual() {
            eprintln!(
                "{} {}",
                "Cost budget:".yellow().bold(),
                crate::commands::run::cost_residual_message(&accrual)
            );
            summary.cost_budget = Some(crate::commands::run::cost_budget_detail(&accrual, &[]));
        }
    }

    for record in &records {
        record_outcome(&args, record, &mut summary).await;
        if is_when_gate_skip(record) {
            // Retry any runtime when-skip flush that failed just after the
            // driver returned (issue #1627 review NIT): the owed count is
            // kept until a save succeeds, and the post-run fold of these
            // records is a changed-state no-op.
            flush_when_gate_skip_saves(&args, &when_skip_save_batch).await;
        }
        if from_interrupt {
            // Interrupted records never passed the driver's `on_settle`, so
            // their rule-level terminal hook still has to fire (review
            // finding). They were just persisted with `Failed`, so
            // `on_failure` runs — matching the local path's failure
            // semantics. Fires exactly once here.
            run_settle_rule_hook(&args, &hook_rules, &pre_exec_token, record).await;
        }
    }
    flush_when_gate_skip_saves(&args, &when_skip_save_batch).await;

    resolve_blocked_dependencies(args.dag, &records, &mut summary);
    resolve_blocked_dependencies_from_summary(args.dag, &mut summary);
    sort_summary_lists(&mut summary);
    print_cluster_terminal_summary(&summary);
    // Settle every scheduled hashing task before reporting, then speak up
    // if nothing was recorded.
    warn_if_nothing_recorded(&args).await;

    // Workflow-level terminal hooks (issue #1599): fire `on_complete` /
    // `on_error` once the run reached its terminal outcome. The local path
    // selects between the two from its failure count; mirror that here,
    // with one deliberate difference for an interrupted run: a required =
    // false interrupt leaves `failed == 0` yet the caller treats the run as
    // failed (`interrupt_exit_code`). Force at least one failure so an
    // interrupted run fires `on_error`.
    let hook_failed = if summary.interrupt_exit_code.is_some() {
        summary.counts.failed.max(1)
    } else {
        summary.counts.failed
    };
    crate::commands::run::hooks::run_terminal_hook(
        args.config,
        args.workdir,
        args.tmp_dir,
        summary.counts.succeeded,
        hook_failed,
        summary.counts.skipped,
    )
    .await;
    Ok(summary)
}

/// Fire the workflow terminal hook (`on_complete` / `on_error`) for a
/// terminal error path.
///
/// `settled` is the live summary seeded from every terminal record observed
/// via `on_settle` (including blocked/no-shell skips, issue #1655). When it
/// is absent (direct unit tests / legacy fallback), the checkpoint is
/// classified through the same shared counting contract so cancelled,
/// timed-out, and fail-fast collateral records cannot disagree with
/// [`classify_record_outcome`]. A non-success terminal outcome forces
/// `failed >= 1` so `on_error` — not `on_complete` — is selected.
async fn terminal_hook_from_checkpoint(
    args: &ClusterRunArgs<'_>,
    execution_scope: &HashSet<String>,
    settled: Option<&RunCounts>,
) {
    let (succeeded, failed, skipped) = if let Some(counts) = settled {
        (counts.succeeded, counts.failed.max(1), counts.skipped)
    } else {
        let ck = args.checkpoint.lock().await;
        let succeeded = ck
            .completed_rules
            .iter()
            .filter(|rule| execution_scope.contains(rule.as_str()))
            .count();
        let mut failed_rules: HashSet<&str> = ck
            .failed_rules
            .iter()
            .filter(|rule| {
                execution_scope.contains(rule.as_str()) && rule_required(args.config, rule)
            })
            .map(String::as_str)
            .collect();
        let mut skipped_rules: HashSet<&str> = HashSet::new();
        for rule in execution_scope {
            if ck.completed_rules.contains(rule) || ck.failed_rules.contains(rule) {
                continue;
            }
            let required = rule_required(args.config, rule);
            if let Some(rec) = ck.rule_runs.get(rule)
                && let Some(status) = rec.status.as_deref().and_then(status_from_rule_run)
                && let Some(outcome) =
                    classify_status_outcome(&status, rec.skip_reason.as_deref(), required)
            {
                match outcome.bucket {
                    OutcomeBucket::Skipped => {
                        skipped_rules.insert(rule.as_str());
                    }
                    OutcomeBucket::Failed => {
                        failed_rules.insert(rule.as_str());
                    }
                    OutcomeBucket::Succeeded | OutcomeBucket::NonRequiredFailed => {}
                }
                continue;
            }
            if when_gate_skipped_rule(&ck, rule) {
                skipped_rules.insert(rule.as_str());
            }
        }
        (succeeded, failed_rules.len().max(1), skipped_rules.len())
    };
    crate::commands::run::hooks::run_terminal_hook(
        args.config,
        args.workdir,
        args.tmp_dir,
        succeeded,
        failed,
        skipped,
    )
    .await;
}

/// The local completion path's zero-checksum warning (issue #276), shared
/// by the cluster run's early-return and normal-exit paths.
///
/// The historical cluster failure mode was silent AND empty — the flag
/// was dropped before this path, so the checkpoint held zero checksums
/// with no warning at all (issue #1093 F1).
async fn warn_if_nothing_recorded(args: &ClusterRunArgs<'_>) {
    args.provenance.join_pending().await;
    if args.provenance.requested && args.provenance.recorded() == 0 {
        eprintln!(
            "  {} --provenance recorded 0 checksums — no literal outputs completed \
             (templated or wildcard outputs are tracked per instance only after fan-out); \
             'provenance verify' will find nothing to check",
            "⚠".yellow()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::check_budget;
    use super::cluster_env_cache_dir;
    use super::job_config;
    use super::plan_submissions;
    use super::record_planned_cluster_images;
    use super::reject_checkpoint_reentry;
    use super::reject_localrules;
    use super::reject_scratch_rules;
    use super::reject_unbound_placeholders;
    use super::reject_unsafe_rendered_commands;
    use super::validate_singularity_sifs;
    use crate::commands::run::counts::RunCounts;
    use oxo_flow_core::backend::ScheduledPlan;
    use oxo_flow_core::config::{ClusterProfile, ResourceBudget, WorkflowConfig};
    use oxo_flow_core::dag::WorkflowDag;
    use oxo_flow_core::environment::EnvironmentResolver;
    use oxo_flow_core::executor::checkpoint::{CheckpointState, RuleRunRecord};
    use std::collections::{HashMap, HashSet};

    #[test]
    fn env_cache_defaults_to_workdir_env_cache() {
        // The cluster path must share the local executor's default cache
        // dir (`workdir/.oxo-flow/env-cache`), not EnvironmentResolver's
        // process-global default (issue #136 tier-2 audit).
        let dir = cluster_env_cache_dir(None, std::path::Path::new("/wf"));
        assert_eq!(dir, std::path::PathBuf::from("/wf/.oxo-flow/env-cache"));
    }

    #[test]
    fn env_cache_flag_wins_over_default() {
        let dir = cluster_env_cache_dir(
            Some(std::path::Path::new("/custom/cache")),
            std::path::Path::new("/wf"),
        );
        assert_eq!(dir, std::path::PathBuf::from("/custom/cache"));
    }

    #[test]
    fn validate_singularity_sifs_accepts_hpc_mappings_and_rejects_bad_shapes() {
        use oxo_flow_core::cluster::ClusterBackend;
        let valid = std::collections::BTreeMap::from([(
            "docker://quay.io/x/y:1".to_string(),
            "/shared/sifs/y.sif".to_string(),
        )]);
        for backend in [
            ClusterBackend::Slurm,
            ClusterBackend::Pbs,
            ClusterBackend::Sge,
            ClusterBackend::Lsf,
        ] {
            assert!(
                validate_singularity_sifs(&valid, backend).is_ok(),
                "{backend} must accept a valid mapping"
            );
        }
        // Empty mappings never fail, even on a non-HPC backend.
        assert!(
            validate_singularity_sifs(
                &std::collections::BTreeMap::new(),
                ClusterBackend::Kubernetes
            )
            .is_ok()
        );
        // Non-HPC backend with a mapping is rejected with the actionable text.
        let err = validate_singularity_sifs(&valid, ClusterBackend::Kubernetes)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("only used by HPC schedulers (slurm, pbs, sge, lsf)")
                && err.contains("kubernetes")
                && err.contains("would ignore it"),
            "{err}"
        );
        // Relative mapped path rejected.
        let relative = std::collections::BTreeMap::from([(
            "docker://x/y:1".to_string(),
            "sifs/y.sif".to_string(),
        )]);
        let err = validate_singularity_sifs(&relative, ClusterBackend::Slurm)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("absolute") && err.contains("sifs/y.sif"),
            "{err}"
        );
        // Non-URI key rejected.
        let non_uri = std::collections::BTreeMap::from([(
            "image.sif".to_string(),
            "/shared/sifs/image.sif".to_string(),
        )]);
        let err = validate_singularity_sifs(&non_uri, ClusterBackend::Slurm)
            .unwrap_err()
            .to_string();
        assert!(err.contains("must be a pull URI"), "{err}");
        // Empty value rejected.
        let empty =
            std::collections::BTreeMap::from([("docker://x/y:1".to_string(), String::new())]);
        assert!(validate_singularity_sifs(&empty, ClusterBackend::Slurm).is_err());
    }

    #[test]
    fn job_config_rejects_singularity_sifs_on_kubernetes_and_accepts_slurm() {
        let mapping = std::collections::BTreeMap::from([(
            "docker://quay.io/x/y:1".to_string(),
            "/shared/sifs/y.sif".to_string(),
        )]);
        let mut k8s = ClusterProfile {
            backend: Some("kubernetes".to_string()),
            singularity_sifs: mapping,
            ..Default::default()
        };
        let err = job_config(&k8s).unwrap_err().to_string();
        assert!(
            err.contains("[cluster.singularity_sifs]") && err.contains("kubernetes"),
            "{err}"
        );
        let mut slurm = k8s.clone();
        slurm.backend = Some("slurm".to_string());
        let (backend, config) = job_config(&slurm).expect("mapping is valid for slurm");
        assert_eq!(backend, oxo_flow_core::cluster::ClusterBackend::Slurm);
        assert_eq!(config.backend, backend);
        // No mapping: kubernetes remains accepted.
        k8s.singularity_sifs.clear();
        assert!(job_config(&k8s).is_ok());
    }

    #[test]
    fn job_config_accepts_cloud_volume_and_rejects_it_on_hpc_schedulers() {
        use oxo_flow_core::cluster::ClusterBackend;
        use oxo_flow_core::config::ClusterVolume;
        let volume = ClusterVolume {
            kind: "hostpath".into(),
            host_path: Some("/srv/oxoflow".into()),
            mount_root: Some("/oxoflow".into()),
            ..Default::default()
        };
        // Issue #1787: Kubernetes + the three cloud batch backends carry the
        // volume into the job config; an HPC scheduler fails closed.
        for (name, expected) in [
            ("kubernetes", ClusterBackend::Kubernetes),
            ("aws-batch", ClusterBackend::AwsBatch),
            ("gcp-batch", ClusterBackend::GcpBatch),
            ("tencent-batch", ClusterBackend::TencentBatch),
        ] {
            let cluster = ClusterProfile {
                backend: Some(name.to_string()),
                volume: Some(volume.clone()),
                ..Default::default()
            };
            let (backend, config) = job_config(&cluster).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(backend, expected);
            assert_eq!(config.volume, Some(volume.clone()));
        }
        for name in ["slurm", "pbs", "sge", "lsf"] {
            let cluster = ClusterProfile {
                backend: Some(name.to_string()),
                volume: Some(volume.clone()),
                ..Default::default()
            };
            let err = job_config(&cluster).unwrap_err().to_string();
            assert!(
                err.contains("[cluster.volume]")
                    && err.contains("only rendered by the kubernetes backend and the cloud batch")
                    && err.contains(name)
                    && err.contains("would silently ignore it"),
                "{name}: {err}"
            );
        }
        // Malformed volume: the shape check names the missing field before
        // the backend check.
        let broken = ClusterProfile {
            backend: Some("aws-batch".to_string()),
            volume: Some(ClusterVolume {
                kind: "nfs".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let err = job_config(&broken).unwrap_err().to_string();
        assert!(
            err.contains("kind = \"nfs\" requires server and path"),
            "{err}"
        );
    }

    #[test]
    fn cloud_array_with_job_config_volume_reaches_the_cloud_generator() {
        use oxo_flow_core::cluster::generate_array_submit_script;
        use oxo_flow_core::config::ClusterVolume;
        use oxo_flow_core::rule::Rule;
        // Issue #1787 failure scenario: a cloud profile declaring a volume
        // used to die in `job_config`; with the shared predicate the array
        // path reaches the cloud generator and maps cmd.N.sh onto the mount.
        let dir = tempfile::tempdir().unwrap();
        let host_path = dir.path().display().to_string();
        let cluster = ClusterProfile {
            backend: Some("aws-batch".to_string()),
            partition: Some("oxoflow-queue".to_string()),
            account: Some("oxoflow-job-def".to_string()),
            volume: Some(ClusterVolume {
                kind: "hostpath".into(),
                host_path: Some(host_path.clone()),
                mount_root: Some("/oxoflow".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let (backend, config) = job_config(&cluster).expect("cloud volume is accepted");
        let rule = Rule {
            name: "align".into(),
            ..Default::default()
        };
        let cmd_dir = dir.path().join("run/array").display().to_string();
        let spec = generate_array_submit_script(
            &backend,
            &rule,
            &cmd_dir,
            2,
            &[],
            Some(&host_path),
            &config,
        )
        .expect("array renders with the carried volume");
        assert!(
            spec.contains("/oxoflow/run/array/cmd."),
            "array command must read from the mount:\n{spec}"
        );
        // Without the volume the same call still fails closed: the volume is
        // the cloud array's shared-filesystem contract.
        let mut no_volume = config.clone();
        no_volume.volume = None;
        let err = generate_array_submit_script(
            &backend,
            &rule,
            &cmd_dir,
            2,
            &[],
            Some(&host_path),
            &no_volume,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("cloud array jobs require [cluster.volume]"),
            "{err}"
        );
    }

    /// A plan with one rule declaring `memory` and `threads`.
    fn hungry_plan(workdir: &std::path::Path, memory: &str, threads: u32) -> ScheduledPlan {
        let toml = format!(
            "[workflow]\nname = \"budget\"\n[[rules]]\nname = \"align\"\n\
             memory = \"{memory}\"\nthreads = {threads}\n\
             shell = \"true\"\noutput = [\"out.txt\"]\n"
        );
        let path = workdir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        ScheduledPlan::build(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap()
    }

    /// A plan spanning the three render decisions: an image-rendered docker
    /// rule, a conda fallback, and a system rule (issue #1388 review M7).
    fn image_plan(workdir: &std::path::Path) -> ScheduledPlan {
        let toml = "[workflow]\nname = \"images\"\n\
                    [[rules]]\nname = \"aligned\"\nshell = \"true\"\noutput = [\"a.out\"]\n\
                    environment = { docker = \"busybox:1.36\" }\n\
                    [[rules]]\nname = \"qc\"\nshell = \"true\"\noutput = [\"q.out\"]\n\
                    environment = { conda = \"envs/qc.yaml\" }\n\
                    [[rules]]\nname = \"report\"\nshell = \"true\"\noutput = [\"r.out\"]\n";
        let path = workdir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        ScheduledPlan::build(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap()
    }

    /// Issue #1388 review M7: the run-cluster recording wiring stores the
    /// planned instances' render decisions (image / wrapper-fallback /
    /// system) in the checkpoint and persists them.
    #[test]
    fn planned_cluster_images_are_recorded_and_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let plan = image_plan(dir.path());
        let to_run: std::collections::HashSet<String> =
            ["aligned".to_string(), "report".to_string()]
                .into_iter()
                .collect();
        let mut ck = CheckpointState::new();

        record_planned_cluster_images(&mut ck, &plan, &to_run);

        assert_eq!(
            ck.cluster_images.len(),
            2,
            "only planned rules are recorded"
        );
        assert!(
            !ck.cluster_images.contains_key("qc"),
            "a rule outside to_run must not be recorded"
        );
        assert_eq!(
            ck.cluster_images["aligned"].render,
            oxo_flow_core::executor::checkpoint::ClusterImageRecord::IMAGE
        );
        assert_eq!(ck.cluster_images["aligned"].spec, "busybox:1.36");
        assert!(
            !ck.cluster_images["aligned"].image.contains("docker run"),
            "the record names an image, not a command"
        );
        assert_eq!(
            ck.cluster_images["report"].render,
            oxo_flow_core::executor::checkpoint::ClusterImageRecord::SYSTEM
        );

        // Persisted through the shared checkpoint writer (the run uses the
        // async variant of the same save path).
        let path = dir.path().join("checkpoint.json");
        ck.save_to_file(&path).unwrap();
        let json = std::fs::read_to_string(&path).unwrap();
        assert!(
            json.contains("\"cluster_images\"") && json.contains("busybox:1.36"),
            "the record must survive serialization: {json}"
        );
    }

    #[test]
    fn budget_rejects_a_rule_that_cannot_fit() {
        // A rule asking for 100000G against a declared budget of 64G used to
        // be handed to the scheduler verbatim.
        let dir = tempfile::tempdir().unwrap();
        let plan = hungry_plan(dir.path(), "100000G", 4);
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let budget = ResourceBudget {
            max_threads: None,
            max_memory: Some("64G".to_string()),
            max_jobs: None,
            max_cost: None,
        };
        let err = check_budget(&plan, &to_run, &budget).unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("align") && msg.contains("100000G") && msg.contains("64G"),
            "the breach must name the rule, the request, and the cap: {msg}"
        );
        assert!(
            msg.contains("nothing was submitted"),
            "the run must be able to stop before any submission: {msg}"
        );
    }

    #[test]
    fn budget_rejects_an_impossible_thread_request() {
        let dir = tempfile::tempdir().unwrap();
        let plan = hungry_plan(dir.path(), "8G", 64);
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let budget = ResourceBudget {
            max_threads: Some(16),
            max_memory: None,
            max_jobs: None,
            max_cost: None,
        };
        let msg = check_budget(&plan, &to_run, &budget)
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("requests 64 threads") && msg.contains("max_threads = 16"),
            "unexpected breach message: {msg}"
        );
    }

    #[test]
    fn budget_passes_a_request_that_fits() {
        let dir = tempfile::tempdir().unwrap();
        let plan = hungry_plan(dir.path(), "8G", 4);
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let budget = ResourceBudget {
            max_threads: Some(16),
            max_memory: Some("64G".to_string()),
            max_jobs: None,
            max_cost: None,
        };
        assert!(check_budget(&plan, &to_run, &budget).is_ok());
    }

    #[test]
    fn max_jobs_caps_the_resolved_max_submitted() {
        // E1: `[resource_budget] max_jobs` caps the cluster path's in-flight
        // submission cap. The precedence chain (CLI flag > profile > driver
        // default) resolves first; the budget then clamps the result — the
        // same clamp semantics the local path applies to `-j`.
        let budget = |max_jobs: Option<usize>| ResourceBudget {
            max_threads: None,
            max_memory: None,
            max_jobs,
            max_cost: None,
        };
        let resolved = 50_usize; // driver default, as if no flag/profile set

        // Budget below the resolved cap: clamped down.
        let clamped = resolved.min(budget(Some(4)).max_jobs.unwrap_or(resolved));
        assert_eq!(clamped, 4);

        // Budget above the resolved cap (or absent): no change.
        assert_eq!(
            resolved.min(budget(Some(100)).max_jobs.unwrap_or(resolved)),
            50
        );
        assert_eq!(resolved.min(budget(None).max_jobs.unwrap_or(resolved)), 50);
    }

    #[test]
    fn budget_ignores_rules_outside_this_run() {
        // Only what this run submits is gated: a stale rule kept out of
        // `to_run` by the invalidation analysis must not block the run.
        let dir = tempfile::tempdir().unwrap();
        let plan = hungry_plan(dir.path(), "100000G", 64);
        let budget = ResourceBudget {
            max_threads: Some(1),
            max_memory: Some("1G".to_string()),
            max_jobs: None,
            max_cost: None,
        };
        assert!(check_budget(&plan, &std::collections::HashSet::new(), &budget).is_ok());
    }

    /// A one-rule crash-recovery fixture: `emit` writes `out/S1/done.txt`
    /// incrementally (start marker first, `done` last) — the shape of a
    /// streaming tool and of the issue #1083 reproduction.
    fn interrupted_fixture(
        dir: &std::path::Path,
    ) -> (
        WorkflowConfig,
        WorkflowDag,
        Vec<String>,
        HashMap<String, String>,
        std::path::PathBuf,
    ) {
        let wf = dir.join("wf.oxoflow");
        std::fs::write(
            &wf,
            r#"
[workflow]
name = "crash"

[[rules]]
name = "emit"
output = ["out/S1/done.txt"]
shell = "mkdir -p out/S1 && echo started > out/S1/done.txt && sleep 45 && echo done >> out/S1/done.txt"
"#,
        )
        .unwrap();
        // The killed job's partial output: the file exists, the rule never
        // finished.
        std::fs::create_dir_all(dir.join("out/S1")).unwrap();
        std::fs::write(dir.join("out/S1/done.txt"), "started\n").unwrap();

        let mut config = WorkflowConfig::from_file(&wf).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        (
            config,
            dag,
            order,
            HashMap::new(),
            dir.join(".oxo-flow/checkpoint.json"),
        )
    }

    fn running_record() -> RuleRunRecord {
        RuleRunRecord {
            exit_code: None,
            started_at: None,
            finished_at: None,
            command: None,
            stderr_tail: None,
            stdout_tail: None,
            caption: None,
            status: Some("running".to_string()),
            skip_reason: None,
            signal: None,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn killed_job_with_partial_output_is_requeued_on_restart() {
        // Issue #1083 regression: the driver was killed while this Slurm
        // job was running. Its declared output exists (partially written),
        // and the checkpoint carries the submit-time `running` record.
        // Nothing proves the rule finished — the restart must submit it.
        let dir = tempfile::tempdir().unwrap();
        let (config, dag, order, values, checkpoint_path) = interrupted_fixture(dir.path());
        let mut ck = CheckpointState::new();
        ck.rule_runs.insert("emit".to_string(), running_record());

        let plan = plan_submissions(
            &ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &std::collections::HashSet::new(),
            false,
        )
        .await;
        assert!(
            plan.to_run.contains("emit"),
            "an interrupted submission must be re-queued, not skipped as 'outputs up-to-date'"
        );
        assert!(
            plan.skipped_fresh.is_empty(),
            "the interrupted rule must not be reported as a fresh skip"
        );

        // Control: without the execution record the same on-disk state is
        // the historical crash-leftover skip — and it is now narrated
        // instead of passing silently.
        let plan = plan_submissions(
            &CheckpointState::new(),
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &std::collections::HashSet::new(),
            false,
        )
        .await;
        assert!(!plan.to_run.contains("emit"));
        assert_eq!(plan.skipped_fresh, vec!["emit".to_string()]);
    }

    /// Issue #1630 re-review: cluster `plan_submissions` shares the preview,
    /// so a when-blocked `rerun_required` rule must not submit its preserved
    /// completed downstream (matching reconcile + the local run plan).
    #[tokio::test]
    async fn when_blocked_rerun_required_rule_is_not_submitted_downstream() {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(
            &wf,
            "[workflow]\nname = \"cluster-gate\"\n\
             [[rules]]\nname = \"a\"\nwhen = \"file_exists('gate.txt')\"\n\
             output = [\"a.txt\"]\nshell = \"echo a > {output}\"\n\
             [[rules]]\nname = \"b\"\ninput = [\"a.txt\"]\n\
             output = [\"b.txt\"]\nshell = \"cp {input[0]} {output}\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        std::fs::write(dir.path().join("b.txt"), "a\n").unwrap();
        let mut config = WorkflowConfig::from_file(&wf).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let values = config.config_placeholder_values();
        let checkpoint_path = dir.path().join("checkpoint.json");
        let mut ck = CheckpointState::new();
        ck.mark_completed_quiet("a");
        ck.mark_completed_quiet("b");
        ck.rerun_required.insert("a".into());

        let plan = plan_submissions(
            &ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &std::collections::HashSet::new(),
            false,
        )
        .await;
        assert!(
            !plan.to_run.contains("a") && !plan.to_run.contains("b"),
            "when-closed rerun_required must not submit itself or downstream: {:?}",
            plan.to_run
        );

        std::fs::write(dir.path().join("gate.txt"), "open\n").unwrap();
        let plan = plan_submissions(
            &ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &std::collections::HashSet::new(),
            false,
        )
        .await;
        assert!(
            plan.to_run.contains("a") && plan.to_run.contains("b"),
            "gate-open rerun_required must submit the rule and cascaded downstream: {:?}",
            plan.to_run
        );
    }

    /// Issue #1426: a rule the preview would skip is submitted when strict
    /// resume's recorded output manifest does not verify — existence/mtime
    /// evidence alone is not enough. A completed DEPENDENT of the damaged
    /// producer is submitted too (MEDIUM-3): its own intact output was built
    /// from the artifact the producer is about to regenerate.
    #[tokio::test]
    async fn strict_verification_submits_a_rule_whose_manifest_fails() {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(
            &wf,
            "[workflow]\nname = \"strict\"\n[[rules]]\nname = \"emit\"\n\
             output = [\"out.txt\"]\nshell = \"true\"\n\n\
             [[rules]]\nname = \"consume\"\ninput = [\"out.txt\"]\n\
             output = [\"final.txt\"]\nshell = \"true\"\n",
        )
        .unwrap();
        let mut config = WorkflowConfig::from_file(&wf).unwrap();
        config.apply_defaults();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let values = config.config_placeholder_values();
        let checkpoint_path = dir.path().join("checkpoint.json");
        std::fs::write(dir.path().join("out.txt"), "hello").unwrap();
        std::fs::write(dir.path().join("final.txt"), "done").unwrap();

        let mut ck = CheckpointState::new();
        ck.mark_completed_quiet("emit");
        ck.record_output_manifest(
            "emit",
            vec![oxo_flow_core::executor::checkpoint::OutputManifestEntry {
                path: "out.txt".to_string(),
                size: 99,
                sha256: None,
            }],
        );
        // The dependent's own output is intact, so its manifest verifies; it
        // is still stale with respect to the regenerated producer output.
        ck.mark_completed_quiet("consume");
        ck.record_output_manifest(
            "consume",
            vec![oxo_flow_core::executor::checkpoint::OutputManifestEntry {
                path: "final.txt".to_string(),
                size: 4,
                sha256: oxo_flow_core::executor::checkpoint::compute_file_checksum(
                    &dir.path().join("final.txt"),
                )
                .ok(),
            }],
        );

        let historical = plan_submissions(
            &ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &std::collections::HashSet::new(),
            false,
        )
        .await;
        assert!(
            !historical.to_run.contains("emit") && !historical.to_run.contains("consume"),
            "without strict verification the existing skips stand"
        );

        let strict = plan_submissions(
            &ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &std::collections::HashSet::new(),
            true,
        )
        .await;
        assert!(
            strict.to_run.contains("emit"),
            "a failing output manifest must force a submission"
        );
        assert!(
            strict.to_run.contains("consume"),
            "the damaged producer's completed downstream must be resubmitted too: {:?}",
            strict.to_run
        );
        assert!(
            strict.skipped_fresh.is_empty(),
            "the forced rules must not be reported as fresh skips"
        );
    }

    /// The `when` gate must dominate config-drift invalidation on the cluster
    /// path (issue #1576). Two mutually exclusive variants share one output;
    /// `use_a = true` makes `variant_a` eligible and `variant_b` gated OFF.
    /// `variant_b` is completed and its `when` flipped true→false, so the
    /// config-impact analysis retains it in `force_rules`. Without the final
    /// prune the force-union would resubmit it and race `variant_a` for the
    /// same output — the local executor never would. `plan_submissions` must
    /// drop it and submit only the live variant.
    #[tokio::test]
    async fn when_false_rule_is_pruned_from_a_forced_cluster_submission() {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(
            &wf,
            "[workflow]\nname = \"gate\"\n[config]\nuse_a = true\n\n\
             [[rules]]\nname = \"variant_a\"\noutput = [\"out.txt\"]\n\
             when = \"config.use_a\"\nshell = \"true\"\n\n\
             [[rules]]\nname = \"variant_b\"\noutput = [\"out.txt\"]\n\
             when = \"!config.use_a\"\nshell = \"true\"\n",
        )
        .unwrap();
        let mut config = WorkflowConfig::from_file(&wf).unwrap();
        config.apply_defaults();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let values = config.config_placeholder_values();
        let checkpoint_path = dir.path().join("checkpoint.json");

        // `variant_b` completed under an earlier config where its gate was
        // true; the drift flips it false, so config-impact retention lists it.
        let mut ck = CheckpointState::new();
        ck.mark_completed_quiet("variant_b");

        let force_rules = std::collections::HashSet::from(["variant_b".to_string()]);
        let plan = plan_submissions(
            &ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &force_rules,
            false,
        )
        .await;

        assert!(
            plan.to_run.contains("variant_a"),
            "the live when-true variant must be submitted: {:?}",
            plan.to_run
        );
        assert!(
            !plan.to_run.contains("variant_b"),
            "the when gate must dominate config-drift invalidation — a when-false \
             rule must never be submitted (local/cluster parity): {:?}",
            plan.to_run
        );
    }

    /// A plan whose single rule declares checkpoint re-entry.
    fn checkpoint_plan(workdir: &std::path::Path) -> ScheduledPlan {
        let toml = "[workflow]\nname = \"checkpoint\"\n[[rules]]\nname = \"discover\"\n\
                    checkpoint = true\ncheckpoint_manifest = \"manifest.toml\"\n\
                    shell = \"true\"\noutput = [\"out.txt\"]\n";
        let path = workdir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        ScheduledPlan::build(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap()
    }

    #[test]
    fn checkpoint_reentry_is_rejected_on_the_cluster_plan() {
        // The driver accepts the hooks but the cluster path passes
        // `on_checkpoint: None` — without this gate the manifest would be
        // silently ignored.
        let dir = tempfile::tempdir().unwrap();
        let plan = checkpoint_plan(dir.path());
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let msg = reject_checkpoint_reentry(&plan, &to_run)
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("discover") && msg.contains("oxo-flow run"),
            "the rejection must name the rule and the workaround: {msg}"
        );
    }

    #[test]
    fn checkpoint_reentry_gate_passes_plain_rules() {
        let dir = tempfile::tempdir().unwrap();
        let plan = hungry_plan(dir.path(), "8G", 4);
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        assert!(reject_checkpoint_reentry(&plan, &to_run).is_ok());
    }

    #[test]
    fn checkpoint_reentry_gate_ignores_rules_outside_this_run() {
        let dir = tempfile::tempdir().unwrap();
        let plan = checkpoint_plan(dir.path());
        assert!(reject_checkpoint_reentry(&plan, &std::collections::HashSet::new()).is_ok());
    }

    /// A plan whose single rule pins itself to local execution.
    fn localrule_plan(workdir: &std::path::Path) -> ScheduledPlan {
        let toml = "[workflow]\nname = \"localrule\"\n[[rules]]\nname = \"stage_refs\"\n\
                    localrule = true\nshell = \"true\"\noutput = [\"out.txt\"]\n";
        let path = workdir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        ScheduledPlan::build(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap()
    }

    #[test]
    fn localrule_rules_are_rejected_on_the_cluster_plan() {
        // E2: `localrule = true` used to be parsed and ignored — the rule
        // went to the scheduler anyway. The directive must be honored by
        // refusing the submission, naming the rule, before anything leaves.
        let dir = tempfile::tempdir().unwrap();
        let plan = localrule_plan(dir.path());
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let msg = reject_localrules(&plan, &to_run).unwrap_err().to_string();
        assert!(
            msg.contains("stage_refs") && msg.contains("oxo-flow run"),
            "the rejection must name the rule and the local path: {msg}"
        );
        assert!(
            msg.contains("localrule"),
            "the rejection must name the directive being dishonored: {msg}"
        );
    }

    #[test]
    fn localrule_gate_passes_plain_rules() {
        let dir = tempfile::tempdir().unwrap();
        let plan = hungry_plan(dir.path(), "8G", 4);
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        assert!(reject_localrules(&plan, &to_run).is_ok());
    }

    #[test]
    fn localrule_gate_ignores_rules_outside_this_run() {
        let dir = tempfile::tempdir().unwrap();
        let plan = localrule_plan(dir.path());
        assert!(reject_localrules(&plan, &std::collections::HashSet::new()).is_ok());
    }

    /// A plan whose single rule declares `scratch = true`.
    fn scratch_plan(workdir: &std::path::Path) -> ScheduledPlan {
        let toml = "[workflow]\nname = \"scratch\"\n[[rules]]\nname = \"sort_bam\"\n\
                    scratch = true\nshell = \"true\"\noutput = [\"out.txt\"]\n";
        let path = workdir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        ScheduledPlan::build(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap()
    }

    #[test]
    fn scratch_rules_are_rejected_on_the_cluster_plan() {
        // C3: `scratch = true` exists to run each instance in a private
        // scratch directory whose outputs are moved back. The cluster path
        // never consulted it — the job ran directly in the shared workdir,
        // where fixed-filename tools collide across concurrent instances.
        // The directive must be honored by refusing the submission, naming
        // the rule, before anything leaves (issue #1013 C3).
        let dir = tempfile::tempdir().unwrap();
        let plan = scratch_plan(dir.path());
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let msg = reject_scratch_rules(&plan, &to_run)
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("sort_bam") && msg.contains("oxo-flow run"),
            "the rejection must name the rule and the local path: {msg}"
        );
        assert!(
            msg.contains("scratch"),
            "the rejection must name the directive being dishonored: {msg}"
        );
    }

    #[test]
    fn scratch_gate_passes_plain_rules() {
        let dir = tempfile::tempdir().unwrap();
        let plan = hungry_plan(dir.path(), "8G", 4);
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        assert!(reject_scratch_rules(&plan, &to_run).is_ok());
    }

    #[test]
    fn scratch_gate_ignores_rules_outside_this_run() {
        let dir = tempfile::tempdir().unwrap();
        let plan = scratch_plan(dir.path());
        assert!(reject_scratch_rules(&plan, &std::collections::HashSet::new()).is_ok());
    }

    /// A plan with one rule whose shell is supplied by the test.
    fn placeholder_plan(
        workdir: &std::path::Path,
        shell: &str,
        strict: Option<bool>,
    ) -> (WorkflowConfig, ScheduledPlan) {
        let toml = format!(
            "[workflow]\nname = \"ph\"\n[[rules]]\nname = \"bad\"\nshell = \"{shell}\"\n\
             output = [\"out.txt\"]\n"
        );
        let path = workdir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        if let Some(strict) = strict {
            let mut engine = config.engine.clone().unwrap_or_default();
            engine.strict_placeholders = Some(strict);
            config.engine = Some(engine);
        }
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap();
        (config, plan)
    }

    #[test]
    fn placeholder_gate_rejects_unbound_cluster_commands() {
        // Issue #1078 F2: an unexpanded per-sample rule must never ship a
        // literal `{sample}` to a remote node.
        let dir = tempfile::tempdir().unwrap();
        let (config, plan) = placeholder_plan(dir.path(), "echo {sample} > out.txt", None);
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let msg = reject_unbound_placeholders(&plan, &config, &to_run)
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("bad") && msg.contains("{sample}"),
            "the rejection must name the rule and the token: {msg}"
        );
    }

    #[test]
    fn placeholder_gate_passes_clean_cluster_commands() {
        let dir = tempfile::tempdir().unwrap();
        let (config, plan) = placeholder_plan(dir.path(), "echo hi > out.txt", None);
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        assert!(reject_unbound_placeholders(&plan, &config, &to_run).is_ok());
    }

    #[test]
    fn placeholder_gate_honors_the_workflow_escape_hatch() {
        let dir = tempfile::tempdir().unwrap();
        let (config, plan) = placeholder_plan(dir.path(), "echo {sample} > out.txt", Some(false));
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        assert!(
            reject_unbound_placeholders(&plan, &config, &to_run).is_ok(),
            "[engine] strict_placeholders = false must restore warn-only mode"
        );
    }

    /// A plan whose single rule declares a rule-level lifecycle hook.
    fn rule_hook_plan(
        workdir: &std::path::Path,
        hook_field: &str,
    ) -> (WorkflowConfig, ScheduledPlan) {
        let extra = if hook_field == "pre_exec" {
            "envvars = { EXTRA = \"x\" }\nenvironment = { docker = \"busybox:1.36\" }\n"
        } else {
            ""
        };
        let toml = format!(
            "[workflow]\nname = \"hooks\"\n[[rules]]\nname = \"align\"\n\
             {extra}{hook_field} = \"echo hooked\"\nshell = \"true\"\noutput = [\"out.txt\"]\n"
        );
        let path = workdir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap();
        (config, plan)
    }

    /// A plan whose `[workflow]` declares a terminal lifecycle hook.
    fn workflow_hook_plan(
        workdir: &std::path::Path,
        hook_field: &str,
    ) -> (WorkflowConfig, ScheduledPlan) {
        let toml = format!(
            "[workflow]\nname = \"hooks\"\n{hook_field} = \"echo done\"\n\
             [[rules]]\nname = \"align\"\nshell = \"true\"\noutput = [\"out.txt\"]\n"
        );
        let path = workdir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap();
        (config, plan)
    }

    #[test]
    fn pre_exec_is_rendered_into_the_cluster_job_command() {
        // Issue #1599: the cluster job script renders `pre_exec` inside the
        // same shell command as the rule body, after the envvar exports and
        // before the rule shell, guarded so a failing pre_exec aborts the
        // job (fail-fast, matching the local executor).
        let dir = tempfile::tempdir().unwrap();
        let (config, plan) = rule_hook_plan(dir.path(), "pre_exec");
        let sr = &plan.rules["align"];
        let exports_at = sr
            .shell_cmd
            .find("EXTRA")
            .expect("the envvar export must be present in the job command");
        let pre_at = sr
            .shell_cmd
            .find("( echo hooked )")
            .expect("pre_exec must be rendered inside the guarded subshell");
        assert!(
            sr.shell_cmd.contains("__oxo_pre_rc=$?"),
            "the guard must capture the pre_exec status: {}",
            sr.shell_cmd
        );
        let body_at = sr
            .shell_cmd
            .rfind("true")
            .expect("the rule body must be present in the job command");
        assert!(
            exports_at < pre_at && pre_at < body_at,
            "order must be exports -> pre_exec -> body: {}",
            sr.shell_cmd
        );
        // The container image command (Kubernetes) carries the same pre_exec.
        let ci = sr
            .container_image
            .as_ref()
            .expect("cluster plan must render a container image command");
        assert!(
            ci.command.contains("( echo hooked )"),
            "container image command must include pre_exec: {}",
            ci.command
        );
        assert!(
            !config.rules.is_empty(),
            "the workflow must parse with the pre_exec rule"
        );
    }

    #[test]
    fn pre_exec_is_guarded_to_abort_the_job_on_failure() {
        // Guarded pre_exec proof (review finding: the old test checked a
        // marker text file, but a `trap - EXIT` / `exec` / signal kill
        // leaves no EXIT trap). Build a real plan with a failing pre_exec
        // whose body would leave a marker file, run the rendered
        // `sr.shell_cmd` through bash, and assert: nonzero exit, body
        // never ran, the "started" marker exists, and the "ok" marker
        // does not — the pair the cluster settle hook uses to detect a
        // pre_exec failure across every failure shape.
        let dir = tempfile::tempdir().unwrap();
        let toml = "[workflow]\nname = \"hooks\"\n[[rules]]\nname = \"align\"\n\
                    pre_exec = \"exec /bin/false\"\n\
                    shell = \"touch body_ran && touch out.txt\"\noutput = [\"out.txt\"]\n";
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let token = oxo_flow_core::executor::process::new_pre_exec_token("test");
        let plan = ScheduledPlan::build_with_sensitive_token(
            &config,
            &dag,
            dir.path(),
            &EnvironmentResolver::new(),
            &HashMap::new(),
            &[],
            &token,
        )
        .unwrap();
        let cmd = &plan.rules["align"].shell_cmd;
        let status = std::process::Command::new("bash")
            .arg("-c")
            .arg(cmd)
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(
            !status.success(),
            "a failing pre_exec must abort the rendered job command: {cmd}"
        );
        assert!(
            !dir.path().join("body_ran").exists(),
            "the rule body must not run after a failed pre_exec"
        );
        let markers = oxo_flow_core::executor::process::pre_exec_marker_paths(&token, "align");
        assert!(
            dir.path().join(&markers.started).exists(),
            "the started marker must exist after pre_exec ran"
        );
        assert!(
            !dir.path().join(&markers.ok).exists(),
            "the ok marker must NOT exist when pre_exec failed"
        );
    }

    #[test]
    fn cluster_plan_gate_still_accepts_rule_hooks() {
        // Issue #1599: rule-level hooks are supported on the cluster path
        // (pre_exec runs inside the job script; on_success/on_failure run
        // on the submit host at settle). The plan-time gate must not reject
        // them, and `reject_unbound_placeholders` must accept a well-bound
        // pre_exec.
        for field in ["pre_exec", "on_success", "on_failure"] {
            let dir = tempfile::tempdir().unwrap();
            let (config, plan) = rule_hook_plan(dir.path(), field);
            let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
            assert!(
                reject_unbound_placeholders(&plan, &config, &to_run).is_ok(),
                "the placeholder gate must not reject a plain `{field}` hook"
            );
        }
        // Workflow-level terminal hooks also pass the plan gate (they are
        // fired by `run_on_cluster`, not rejected at plan time).
        for field in ["on_complete", "on_error"] {
            let dir = tempfile::tempdir().unwrap();
            let (config, plan) = workflow_hook_plan(dir.path(), field);
            let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
            assert!(reject_unbound_placeholders(&plan, &config, &to_run).is_ok());
        }
    }

    #[test]
    fn placeholder_gate_rejects_unbound_pre_exec_tokens() {
        // Issue #1599: pre_exec is rendered into the cluster job script, so
        // an unbound placeholder there must fail at plan time like one in
        // the body (the strict-placeholder gate scans both).
        let dir = tempfile::tempdir().unwrap();
        let toml = "[workflow]\nname = \"ph\"\n[[rules]]\nname = \"bad\"\n\
                    pre_exec = \"echo {sample}\"\nshell = \"true\"\noutput = [\"out.txt\"]\n";
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            dir.path(),
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap();
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let msg = reject_unbound_placeholders(&plan, &config, &to_run)
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("bad") && msg.contains("{sample}"),
            "the rejection must name the rule and the token: {msg}"
        );
    }

    #[test]
    fn placeholder_gate_accepts_bound_placeholders_in_pre_exec() {
        // Issue #1599 review finding: the placeholder gate must scan the
        // RENDERED pre_exec — a runtime placeholder such as `{log}` that
        // binds at render time is valid and must not be rejected.
        let dir = tempfile::tempdir().unwrap();
        let toml = "[workflow]\nname = \"ph\"\n[[rules]]\nname = \"good\"\n\
                    log = \"x.log\"\npre_exec = \"mkdir -p {log}\"\n\
                    shell = \"true\"\noutput = [\"out.txt\"]\n";
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            dir.path(),
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap();
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        if let Err(e) = reject_unbound_placeholders(&plan, &config, &to_run) {
            panic!("rendered pre_exec placeholders must pass: {e}");
        }
    }

    #[test]
    fn unsafe_rendered_body_and_pre_exec_are_rejected() {
        // Issue #1599 review finding: the cluster plan gate runs the same
        // shell-safety check as the local executor on the rendered body AND
        // the rendered pre_exec.
        let cases = [
            "[workflow]\nname = \"unsafe\"\n[[rules]]\nname = \"evil\"\n\
             shell = \"rm -rf /\"\noutput = [\"out.txt\"]\n",
            "[workflow]\nname = \"unsafe\"\n[[rules]]\nname = \"evil\"\n\
             pre_exec = \"rm -rf /\"\nshell = \"true\"\noutput = [\"out.txt\"]\n",
        ];
        for toml in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("wf.oxoflow");
            std::fs::write(&path, toml).unwrap();
            let mut config = WorkflowConfig::from_file(&path).unwrap();
            config.apply_defaults();
            config.expand_wildcards().unwrap();
            let dag = WorkflowDag::from_rules(&config.rules).unwrap();
            let plan = ScheduledPlan::build(
                &config,
                &dag,
                dir.path(),
                &EnvironmentResolver::new(),
                &HashMap::new(),
            )
            .unwrap();
            let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
            let err = reject_unsafe_rendered_commands(&plan, &to_run, dir.path())
                .expect_err("unsafe rendered command must be rejected")
                .to_string();
            assert!(
                err.contains("evil"),
                "the rejection must name the rule: {err}"
            );
        }
    }

    /// Build a one-rule conda-environment plan (conda wrapping is pure
    /// string formatting — no conda binary needed). Issue #1603.
    fn conda_rule_plan(dir: &std::path::Path, name: &str, shell: &str) -> ScheduledPlan {
        let toml = format!(
            "[workflow]\nname = \"conda\"\n[[rules]]\nname = \"{name}\"\n\
             shell = {shell:?}\noutput = [\"out.txt\"]\n\
             environment = {{ conda = \"envs/e.yaml\" }}\n"
        );
        let path = dir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        ScheduledPlan::build(
            &config,
            &dag,
            dir,
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap()
    }

    #[test]
    fn conda_wrapped_trap_cleanups_pass_the_shell_safety_gate() {
        // Issue #1603: validate the bare rendered rule shell, not the conda
        // wrapper whose escaped trap quotes (`'\''`) tripped the
        // unbalanced-quote repair before any job was submitted.
        for shell in [
            "trap 'rm -rf \"$scratch\"' EXIT",
            "trap \"rm -rf $SCRATCH\" EXIT",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let plan = conda_rule_plan(dir.path(), "cleanup", shell);
            let sr = &plan.rules["cleanup"];
            assert!(sr.shell_cmd.contains("conda run"), "{}", sr.shell_cmd);
            // Negative control: the escaped wrapper text itself would have
            // failed the gate before the fix — proving the test is meaningful.
            assert!(
                oxo_flow_core::executor::validate_shell_safety_in_workdir(
                    &sr.shell_cmd,
                    dir.path()
                )
                .is_err(),
                "negative control: the conda-wrapped text must trip the gate: {}",
                sr.shell_cmd
            );
            let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
            reject_unsafe_rendered_commands(&plan, &to_run, dir.path()).unwrap_or_else(|e| {
                panic!("conda-wrapped cleanup `{shell}` must pass the gate: {e}")
            });
        }
        // The single-quoted shape must really exercise conda's `'\''`
        // escaping, or the regression test proves nothing.
        let dir = tempfile::tempdir().unwrap();
        let plan = conda_rule_plan(dir.path(), "cleanup", "trap 'rm -rf \"$scratch\"' EXIT");
        let wrapped = &plan.rules["cleanup"].shell_cmd;
        assert!(
            wrapped.contains("'\\''"),
            "conda escaping must be present: {wrapped}"
        );
    }

    #[test]
    fn conda_wrapped_unsafe_command_is_still_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let plan = conda_rule_plan(dir.path(), "evil", "rm -rf /");
        assert!(
            plan.rules["evil"].shell_cmd.contains("conda run"),
            "{}",
            plan.rules["evil"].shell_cmd
        );
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let err = reject_unsafe_rendered_commands(&plan, &to_run, dir.path())
            .expect_err("a conda-wrapped `rm -rf /` must still be rejected")
            .to_string();
        assert!(
            err.contains("evil"),
            "the rejection must name the rule: {err}"
        );
    }

    #[test]
    fn build_execution_command_alone_omits_pre_exec() {
        // Issue #1599: the local executor runs pre_exec itself, so the
        // shared builder used by the local path must NOT embed it (no
        // double execution); the cluster wrapper appends it.
        let dir = tempfile::tempdir().unwrap();
        let (_config, plan) = rule_hook_plan(dir.path(), "pre_exec");
        let rule = &plan.rules["align"].rule;
        let no_pre = oxo_flow_core::executor::process::build_execution_command(
            rule,
            &HashMap::new(),
            &HashMap::new(),
            oxo_flow_core::scheduler::ResourceLimits {
                threads: 1,
                memory_mb: 0,
            },
        )
        .unwrap()
        .expect("rule has a shell");
        assert!(
            !no_pre.contains("echo hooked"),
            "build_execution_command must not embed pre_exec: {no_pre}"
        );
        let token = oxo_flow_core::executor::process::new_pre_exec_token("test");
        let with_pre = oxo_flow_core::executor::process::build_execution_command_with_pre_exec(
            rule,
            &HashMap::new(),
            &HashMap::new(),
            oxo_flow_core::scheduler::ResourceLimits {
                threads: 1,
                memory_mb: 0,
            },
            "align",
            &token,
        )
        .unwrap()
        .expect("rule has a shell");
        assert!(
            with_pre.contains("__oxo_pre_rc=$?")
                && with_pre.contains("( echo hooked )")
                && with_pre.contains(".started")
                && with_pre.contains(".ok"),
            "build_execution_command_with_pre_exec must embed the guarded pre_exec and started/ok markers: {with_pre}"
        );
        assert!(
            with_pre.find("echo hooked") < with_pre.rfind("true"),
            "pre_exec must precede the rule body: {with_pre}"
        );
    }

    #[test]
    fn lifecycle_hook_gate_passes_plain_workflows() {
        // No hooks declared => cluster plan is byte-identical.
        let dir = tempfile::tempdir().unwrap();
        let toml = "[workflow]\nname = \"clean\"\n[[rules]]\nname = \"align\"\n\
                    shell = \"true\"\noutput = [\"out.txt\"]\n";
        let path = dir.path().join("clean.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            dir.path(),
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap();
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        assert!(reject_unbound_placeholders(&plan, &config, &to_run).is_ok());
    }

    #[test]
    fn budget_rejects_an_unreadable_cap_instead_of_ignoring_it() {
        // An unparseable cap must not silently become "no cap at all".
        let dir = tempfile::tempdir().unwrap();
        let plan = hungry_plan(dir.path(), "8G", 4);
        let to_run: std::collections::HashSet<String> = plan.order.iter().cloned().collect();
        let budget = ResourceBudget {
            max_threads: None,
            max_memory: Some("lots".to_string()),
            max_jobs: None,
            max_cost: None,
        };
        let msg = check_budget(&plan, &to_run, &budget)
            .unwrap_err()
            .to_string();
        assert!(
            msg.contains("max_memory = 'lots'"),
            "the message must name the bad value: {msg}"
        );
    }

    // ── issue #1093 F1: cluster-path provenance recording ──────────────

    use super::ClusterProvenance;
    use super::ClusterRunArgs;
    use super::fold_record;
    use oxo_flow_core::executor::{JobRecord, JobStatus};

    /// A workflow directory with the given TOML, its parsed/expanded
    /// config, DAG, and a fresh checkpoint — everything [`fold_record`]
    /// needs except the provenance tracker, which each test drives.
    struct FoldFixture {
        _dir: tempfile::TempDir,
        workdir: std::path::PathBuf,
        config: WorkflowConfig,
        dag: WorkflowDag,
        order: Vec<String>,
        checkpoint: std::sync::Arc<tokio::sync::Mutex<CheckpointState>>,
        checkpoint_path: std::path::PathBuf,
        wildcard_values: HashMap<String, String>,
    }

    impl FoldFixture {
        fn new(toml: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let workdir = dir.path().to_path_buf();
            let path = workdir.join("wf.oxoflow");
            std::fs::write(&path, toml).unwrap();
            let mut config = WorkflowConfig::from_file(&path).unwrap();
            config.apply_defaults();
            config.expand_wildcards().unwrap();
            let dag = WorkflowDag::from_rules(&config.rules).unwrap();
            let order = dag.execution_order().unwrap();
            let checkpoint_path = workdir.join(".oxo-flow").join("checkpoint.json");
            std::fs::create_dir_all(checkpoint_path.parent().unwrap()).unwrap();
            Self {
                _dir: dir,
                workdir,
                config,
                dag,
                order,
                checkpoint: std::sync::Arc::new(tokio::sync::Mutex::new(CheckpointState::new())),
                checkpoint_path,
                wildcard_values: HashMap::new(),
            }
        }

        fn args<'a>(
            &'a self,
            provenance: &'a ClusterProvenance,
            sensitive_keys: &'a std::collections::HashSet<String>,
            force_rules: &'a std::collections::HashSet<String>,
        ) -> ClusterRunArgs<'a> {
            ClusterRunArgs {
                config: &self.config,
                dag: &self.dag,
                order: &self.order,
                checkpoint: &self.checkpoint,
                checkpoint_path: &self.checkpoint_path,
                workdir: &self.workdir,
                workflow_dir: &self.workdir,
                skip_ref_build: true,
                wildcard_values: &self.wildcard_values,
                profile_name: "test-profile",
                sensitive_keys,
                sensitive_values: &[],
                force_rules,
                max_submitted: None,
                rerun: false,
                resume_failed: false,
                keep_going: false,
                cache_dir: None,
                skip_env_setup: false,
                ai_recover: false,
                provenance,
                tmp_dir: None,
                strict_output_verification: false,
                shared_config: std::sync::Arc::new(std::sync::Mutex::new(self.config.clone())),
                discovered: std::sync::Arc::new(std::sync::Mutex::new(
                    std::collections::HashSet::new(),
                )),
            }
        }

        /// Fold one record through the real [`fold_record`] path.
        async fn fold(&self, provenance: &ClusterProvenance, record: &JobRecord) {
            let sensitive_keys = std::collections::HashSet::new();
            let force_rules = std::collections::HashSet::new();
            let args = self.args(provenance, &sensitive_keys, &force_rules);
            fold_record(&args, record).await;
        }

        /// Fold one Success record for `rule` through the real
        /// [`fold_record`] path.
        async fn fold_success(&self, provenance: &ClusterProvenance, rule: &str) {
            let now = chrono::Utc::now();
            let record = JobRecord {
                selected_backend: None,
                resources: None,
                rule: rule.to_string(),
                status: JobStatus::Success,
                enqueued_at: Some(now),
                started_at: Some(now),
                finished_at: Some(now),
                exit_code: Some(0),
                stdout: None,
                stderr: None,
                command: None,
                retries: 0,
                skip_reason: None,
                max_rss_mb: None,
                cpu_seconds: None,
                caption: None,
                signal: None,
            };
            self.fold(provenance, &record).await;
            // Checksum collection is scheduled off the settle path; settle
            // it before the test asserts on the checkpoint.
            provenance.join_pending().await;
        }

        async fn checksums(&self) -> std::collections::BTreeMap<String, String> {
            self.checkpoint.lock().await.checksums.clone()
        }

        async fn manifests(
            &self,
        ) -> std::collections::BTreeMap<String, oxo_flow_core::executor::checkpoint::OutputManifest>
        {
            self.checkpoint.lock().await.output_manifests.clone()
        }
    }

    const ONE_RULE_WORKFLOW: &str = "[workflow]\nname = \"prov\"\n[[rules]]\nname = \"emit\"\n\
                                     output = [\"out.txt\"]\nshell = \"true\"\n";

    #[tokio::test]
    async fn cluster_fold_records_the_output_manifest_without_provenance() {
        // Issue #1426: the always-on output manifest is recorded by the
        // cluster settle hook too, even when `--provenance` is absent — the
        // local executor and cluster paths must not diverge on reuse
        // evidence.
        let f = FoldFixture::new(ONE_RULE_WORKFLOW);
        std::fs::write(f.workdir.join("out.txt"), "hello").unwrap();
        let prov = ClusterProvenance::new(false);
        f.fold_success(&prov, "emit").await;
        let manifests = f.manifests().await;
        let entry = manifests
            .get("emit")
            .and_then(|m| m.first())
            .expect("the output manifest must be recorded");
        assert_eq!(entry.path, "out.txt");
        assert_eq!(entry.size, 5);
        assert!(
            entry
                .sha256
                .as_deref()
                .is_some_and(|hash| hash.starts_with("sha256:")),
            "the manifest must carry the sha256: {entry:?}"
        );
        assert!(
            f.checksums().await.is_empty(),
            "no provenance checksums are recorded without --provenance"
        );
    }

    #[tokio::test]
    async fn cluster_provenance_records_literal_output_checksums() {
        // Issue #1093 F1: `--provenance` used to be dropped on the cluster
        // path, leaving the checkpoint with zero checksums where the local
        // executor records one per literal output.
        let f = FoldFixture::new(ONE_RULE_WORKFLOW);
        std::fs::write(f.workdir.join("out.txt"), "hello").unwrap();
        let prov = ClusterProvenance::new(true);
        f.fold_success(&prov, "emit").await;
        let checksums = f.checksums().await;
        let recorded = checksums.get("out.txt").expect("out.txt must be recorded");
        assert!(
            recorded.starts_with("sha256:"),
            "the default algorithm must be sha256: {recorded}"
        );
        assert_eq!(
            prov.recorded.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the zero-warning counter must count this run's checksums"
        );
    }

    #[tokio::test]
    async fn cluster_provenance_hashes_each_rule_once_despite_double_fold() {
        // The same record is folded twice on the normal path (settle hook,
        // then the post-run loop); the second fold must not re-hash —
        // outputs are routinely tens of GB.
        let f = FoldFixture::new(ONE_RULE_WORKFLOW);
        std::fs::write(f.workdir.join("out.txt"), "hello").unwrap();
        let prov = ClusterProvenance::new(true);
        f.fold_success(&prov, "emit").await;
        f.fold_success(&prov, "emit").await;
        assert_eq!(
            prov.recorded.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "the second fold must be a no-op, not a second hash"
        );
        assert_eq!(f.checksums().await.len(), 1);
    }

    #[tokio::test]
    async fn cluster_rule_checksum_records_without_the_flag() {
        // Per-rule `checksum = "md5"` opts a rule into recorded integrity
        // even without --provenance — the same contract the local executor
        // applies (issue #1013 E6), recomputed with the declared algorithm.
        let toml = "[workflow]\nname = \"prov\"\n[[rules]]\nname = \"emit\"\n\
                    output = [\"out.txt\"]\nchecksum = \"md5\"\nshell = \"true\"\n";
        let f = FoldFixture::new(toml);
        std::fs::write(f.workdir.join("out.txt"), "hello").unwrap();
        let prov = ClusterProvenance::new(false);
        f.fold_success(&prov, "emit").await;
        let checksums = f.checksums().await;
        assert!(
            checksums["out.txt"].starts_with("md5:"),
            "the rule's declared algorithm must be used: {checksums:?}"
        );
        assert_eq!(
            prov.recorded.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "without --provenance the zero-warning counter stays untouched"
        );
    }

    #[tokio::test]
    async fn cluster_provenance_skips_absent_outputs() {
        // No file on disk → nothing recorded, and the zero-warning counter
        // stays 0 so the completion path can speak up.
        let f = FoldFixture::new(ONE_RULE_WORKFLOW);
        let prov = ClusterProvenance::new(true);
        f.fold_success(&prov, "emit").await;
        assert!(f.checksums().await.is_empty());
        assert_eq!(prov.recorded.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn cluster_provenance_records_fanned_out_instance_outputs() {
        // Per-instance outputs are keyed by their expanded path, exactly
        // like the local executor records them — never by the template.
        let toml = "[workflow]\nname = \"prov\"\n[[sample_groups]]\nname = \"batch\"\n\
                    samples = [\"S1\", \"S2\"]\n[[rules]]\nname = \"align\"\n\
                    output = [\"aln/{sample}.bam\"]\nshell = \"true\"\n";
        let f = FoldFixture::new(toml);
        std::fs::create_dir_all(f.workdir.join("aln")).unwrap();
        std::fs::write(f.workdir.join("aln/S1.bam"), "bam").unwrap();
        let prov = ClusterProvenance::new(true);
        f.fold_success(&prov, "align_batch_S1").await;
        let checksums = f.checksums().await;
        assert!(
            checksums.contains_key("aln/S1.bam"),
            "the instance's expanded path must be the key: {checksums:?}"
        );
        assert!(
            !checksums.keys().any(|k| k.contains('{')),
            "template keys must never be recorded: {checksums:?}"
        );
    }

    /// Regression (issue #1627 review SHOULD-FIX 2): a panicked evaluator
    /// maps to a failed decision (exit -1, no when verdict), never a false
    /// skip; Ok(true)/Ok(false) map to Run/Skip with the shared reason.
    #[tokio::test]
    async fn when_gate_panic_maps_to_failed_decision() {
        use oxo_flow_core::backend::driver::WhenGateDecision;
        let evaluated = tokio::task::spawn_blocking(|| panic!("injected evaluator panic")).await;
        let decision = super::when_gate_decision("twin", evaluated);
        match decision {
            WhenGateDecision::Failed { exit_code, stderr } => {
                assert_eq!(exit_code, Some(-1));
                assert!(
                    stderr.contains("when-condition evaluation task panicked"),
                    "unexpected stderr: {stderr}"
                );
            }
            other => panic!("a panicked evaluator must map to Failed, got {other:?}"),
        }
        assert_eq!(
            super::when_gate_decision("twin", Ok(true)),
            WhenGateDecision::Run
        );
        assert_eq!(
            super::when_gate_decision("twin", Ok(false)),
            WhenGateDecision::Skip(
                oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE.to_string()
            )
        );
    }

    /// Regression (issue #1627 review SHOULD-FIX 2): a gate failure folds as
    /// a failed rule and never persists a `when` verdict (the panic happened
    /// before the gate decided), so a later config-change replay does not
    /// compare a fabricated true/false verdict.
    #[tokio::test]
    async fn gate_failure_fold_persists_failed_without_when_verdict() {
        for status in [JobStatus::Failed, JobStatus::Cancelled] {
            let f = FoldFixture::new(
                "[workflow]\nname = \"gate\"\n\
                 [[rules]]\nname = \"twin\"\nwhen = \"false\"\n\
                 output = [\"out.txt\"]\nshell = \"true\"\n",
            );
            let prov = ClusterProvenance::new(false);
            let now = chrono::Utc::now();
            // Config-impact replay prepopulates `when_verdicts` for every
            // when-rule before dispatch; a gate failure must clear that pre-run
            // verdict so status does not reconcile it as skipped-by-when.
            {
                let mut ck = f.checkpoint.lock().await;
                ck.when_verdicts.insert("twin".to_string(), false);
            }
            let record = JobRecord {
                selected_backend: None,
                resources: None,
                rule: "twin".to_string(),
                status,
                enqueued_at: None,
                started_at: None,
                finished_at: Some(now),
                exit_code: (status == JobStatus::Failed).then_some(-1),
                stdout: None,
                stderr: (status == JobStatus::Failed)
                    .then(|| "when-condition evaluation task panicked: injected".to_string()),
                command: None,
                retries: 0,
                skip_reason: (status == JobStatus::Cancelled)
                    .then(|| "when-condition evaluation interrupted by run abort".to_string()),
                max_rss_mb: None,
                cpu_seconds: None,
                caption: None,
                signal: None,
            };
            f.fold(&prov, &record).await;
            let ck = f.checkpoint.lock().await;
            assert!(ck.failed_rules.contains("twin"));
            assert_eq!(
                ck.when_verdicts.get("twin"),
                None,
                "a gate {status:?} must clear the pre-run when verdict"
            );
            assert!(!ck.skipped_attempts.contains_key("twin"));
            assert!(
                !ck.completed_rules.contains("twin"),
                "a gate failure/cancellation must not complete the rule"
            );
            let (failed, skipped) = crate::commands::run::status::reconcile_failed_rules(
                &ck.failed_rules,
                &ck.when_verdicts,
            );
            assert!(
                failed.contains(&"twin") && !skipped.contains(&"twin"),
                "status reconcile must report the gate failure as failed, not skipped-by-when"
            );
        }
    }

    /// Regression (issue #1627 review SHOULD-FIX 3): folding the same
    /// runtime-false skip twice (settle hook then post-run loop) must not
    /// rewrite the checkpoint once the state is already recorded.
    #[tokio::test]
    async fn when_gate_skip_fold_does_not_resave_unchanged_checkpoint() {
        let f = FoldFixture::new(
            "[workflow]\nname = \"gate\"\n[config]\nrun_x = false\n\
             [[rules]]\nname = \"off\"\nwhen = \"config.run_x\"\n\
             output = [\"off.txt\"]\nshell = \"true\"\n",
        );
        let prov = ClusterProvenance::new(false);
        let now = chrono::Utc::now();
        let record = JobRecord {
            selected_backend: None,
            resources: None,
            rule: "off".to_string(),
            status: JobStatus::Skipped,
            enqueued_at: None,
            started_at: None,
            finished_at: Some(now),
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: Some(
                oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE.to_string(),
            ),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: None,
        };
        f.fold(&prov, &record).await;
        assert!(f.checkpoint_path.exists(), "first fold must persist");
        {
            let ck = f.checkpoint.lock().await;
            assert_eq!(ck.when_verdicts.get("off"), Some(&false));
            assert_eq!(
                ck.skipped_attempts.get("off").map(String::as_str),
                Some(oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE)
            );
        }
        std::fs::remove_file(&f.checkpoint_path).unwrap();
        f.fold(&prov, &record).await;
        assert!(
            !f.checkpoint_path.exists(),
            "an unchanged repeat fold must not re-save the checkpoint"
        );
    }

    /// Regression (issue #1627 review MUST-FIX 1): the runtime-false skip
    /// path must run the #1630 `resolve_unsettled_skip` reconciliation —
    /// clearing `running`/`interrupted_rules`, rewriting a nonterminal
    /// `rule_runs` record, and retaining the `rerun_required` veto — and the
    /// changed-state check must count those fields so the fold persists them.
    #[tokio::test]
    async fn when_gate_skip_resolves_unsettled_skip_state() {
        let f = FoldFixture::new(
            "[workflow]\nname = \"gate\"\n[config]\nrun_x = false\n\
             [[rules]]\nname = \"off\"\nwhen = \"config.run_x\"\n\
             output = [\"off.txt\"]\nshell = \"true\"\n",
        );
        let prov = ClusterProvenance::new(false);
        let now = chrono::Utc::now();
        let record = JobRecord {
            selected_backend: None,
            resources: None,
            rule: "off".to_string(),
            status: JobStatus::Skipped,
            enqueued_at: None,
            started_at: None,
            finished_at: Some(now),
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: Some(
                oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE.to_string(),
            ),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: None,
        };
        {
            let mut ck = f.checkpoint.lock().await;
            // Pre-seed the verdict/attempt so the ONLY changes this fold can
            // make are the unsettled-skip fields; a changed-state check that
            // ignored them would skip the save.
            ck.when_verdicts.insert("off".to_string(), false);
            ck.record_skipped_attempt(
                "off",
                oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE,
            );
            ck.running.insert("off".to_string());
            ck.interrupted_rules.insert("off".to_string());
            ck.rule_runs.insert(
                "off".to_string(),
                RuleRunRecord {
                    status: Some("running".to_string()),
                    ..Default::default()
                },
            );
        }
        assert!(!f.checkpoint_path.exists());
        f.fold(&prov, &record).await;
        assert!(
            f.checkpoint_path.exists(),
            "resolve_unsettled_skip mutations must count as a change and persist"
        );
        let ck = f.checkpoint.lock().await;
        assert!(!ck.running.contains("off"));
        assert!(!ck.interrupted_rules.contains("off"));
        let run = ck.rule_runs.get("off").expect("rule_runs entry kept");
        assert_eq!(run.status.as_deref(), Some("skipped"));
        assert_eq!(
            run.skip_reason.as_deref(),
            Some(oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE)
        );
        assert!(
            ck.rerun_required.contains("off"),
            "unsettled evidence must retain the rerun veto"
        );
        assert_eq!(ck.when_verdicts.get("off"), Some(&false));
    }

    /// Regression (issue #1627 review SHOULD-FIX 3): the runtime when-skip
    /// save debounce flushes on the K-record or T-window threshold.
    #[test]
    fn when_skip_save_batch_debounces_until_threshold() {
        let mut batch = super::WhenSkipSaveBatch::new();
        for _ in 0..super::WHEN_SKIP_FLUSH_K - 1 {
            assert!(!batch.note_skip(), "below K must stay in memory");
        }
        assert!(batch.note_skip(), "the Kth skip owes a durable flush");
        batch.mark_flushed();
        assert!(!batch.note_skip(), "the counter resets after a flush");
        batch.last_flush = std::time::Instant::now() - super::WHEN_SKIP_FLUSH_T;
        assert!(batch.note_skip(), "the time window also triggers a flush");
    }

    /// Regression (issue #1627 review NIT): a failed post-driver skip flush
    /// keeps its owed count and persists on retry once the checkpoint path is
    /// writable again.
    #[tokio::test]
    async fn when_skip_flush_retries_owed_count_until_save_succeeds() {
        let mut f = FoldFixture::new(
            "[workflow]\nname = \"gate\"\n[config]\nrun_x = false\n\
             [[rules]]\nname = \"off\"\nwhen = \"config.run_x\"\n\
             output = [\"off.txt\"]\nshell = \"true\"\n",
        );
        let prov = ClusterProvenance::new(false);
        let obstacle = tempfile::tempdir().unwrap();
        let block = obstacle.path().join("not-a-dir");
        std::fs::write(&block, "not a directory").unwrap();
        f.checkpoint_path = block.join("checkpoint.json");
        let record = JobRecord {
            selected_backend: None,
            resources: None,
            rule: "off".to_string(),
            status: JobStatus::Skipped,
            enqueued_at: None,
            started_at: None,
            finished_at: Some(chrono::Utc::now()),
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: Some(
                oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE.to_string(),
            ),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: None,
        };
        let batch = std::sync::Mutex::new(super::WhenSkipSaveBatch::new());
        {
            let sensitive_keys = std::collections::HashSet::new();
            let force_rules = std::collections::HashSet::new();
            let args = f.args(&prov, &sensitive_keys, &force_rules);
            assert!(super::fold_when_gate_skip_in_memory(&args, &record).await);
            batch.lock().unwrap().unflushed = 1;
            super::flush_when_gate_skip_saves(&args, &batch).await;
        }
        assert_eq!(
            batch.lock().unwrap().unflushed,
            1,
            "a failed save must keep the owed count for retry"
        );
        f.checkpoint_path = obstacle.path().join("checkpoint.json");
        {
            let sensitive_keys = std::collections::HashSet::new();
            let force_rules = std::collections::HashSet::new();
            let args = f.args(&prov, &sensitive_keys, &force_rules);
            super::flush_when_gate_skip_saves(&args, &batch).await;
        }
        assert_eq!(batch.lock().unwrap().unflushed, 0);
        assert!(
            f.checkpoint_path.exists(),
            "the retry must persist once the checkpoint path is writable"
        );
    }

    /// Regression (issue #1627 review SHOULD-FIX 5): rerunning a workflow
    /// whose unselected runtime-gated twin left a shared output must not
    /// classify that twin as a `SkippedFresh` "killed job" leftover.
    #[tokio::test]
    async fn rerun_skipped_fresh_excludes_runtime_when_false_twin() {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(
            &wf,
            "[workflow]\nname = \"rerun-gate\"\n\
             [[rules]]\nname = \"twin\"\noutput = [\"out.txt\"]\n\
             when = \"wc_lines('out.txt') > 0\"\n\
             shell = \"printf twin > out.txt\"\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("out.txt"), "twin").unwrap();
        let mut config = WorkflowConfig::from_file(&wf).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let order = dag.execution_order().unwrap();
        let values = config.config_placeholder_values();
        let checkpoint_path = dir.path().join(".oxo-flow/checkpoint.json");

        // Control: with no recorded skip this shape is the killed-job
        // leftover the warning exists for.
        let control = plan_submissions(
            &CheckpointState::new(),
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &std::collections::HashSet::new(),
            false,
        )
        .await;
        assert_eq!(control.skipped_fresh, vec!["twin".to_string()]);

        // A recorded runtime-false verdict explains the existing output.
        let mut ck = CheckpointState::new();
        ck.when_verdicts.insert("twin".to_string(), false);
        ck.record_skipped_attempt(
            "twin",
            oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE,
        );
        let plan = plan_submissions(
            &ck,
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &std::collections::HashSet::new(),
            false,
        )
        .await;
        assert!(
            plan.skipped_fresh.is_empty(),
            "the runtime-false twin must not be warned as a killed job: {:?}",
            plan.skipped_fresh
        );
        assert!(plan.to_run.is_empty());

        // SHOULD-FIX 4: once the gate flips true, config-impact writes
        // when_verdicts = true while the old runtime-false skip-attempt marker
        // can linger until execution. The current true verdict must win, so
        // the twin is NOT classified as skipped by the old marker.
        let mut flipped = CheckpointState::new();
        flipped.when_verdicts.insert("twin".to_string(), true);
        flipped.record_skipped_attempt(
            "twin",
            oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE,
        );
        assert!(!super::when_gate_skipped_rule(&flipped, "twin"));
        let flipped_plan = plan_submissions(
            &flipped,
            &config,
            &dag,
            &order,
            dir.path(),
            &values,
            &std::collections::HashSet::new(),
            &config.workflow.interpreter_map,
            &checkpoint_path,
            false,
            false,
            &std::collections::HashSet::new(),
            false,
        )
        .await;
        assert_eq!(
            flipped_plan.skipped_fresh,
            vec!["twin".to_string()],
            "a now-true verdict must ignore the stale runtime-false marker"
        );
    }

    /// Regression (issue #1627 review SHOULD-FIX 3): cancelled records follow
    /// the same required/non-required failure classification as failed ones,
    /// matching the checkpoint's `mark_failed` and the local task accounting.
    #[test]
    fn count_outcome_classifies_cancelled_as_failure_by_required() {
        let config: WorkflowConfig = toml::from_str(
            "[workflow]\nname = \"cancel\"\n\
             [[rules]]\nname = \"req\"\nrequired = true\nshell = \"true\"\n\
             [[rules]]\nname = \"opt\"\nrequired = false\nshell = \"true\"\n",
        )
        .unwrap();
        let make = |rule: &str| JobRecord {
            selected_backend: None,
            resources: None,
            rule: rule.to_string(),
            status: JobStatus::Cancelled,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: Some("cancelled".to_string()),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: None,
        };
        let mut summary = super::ClusterRunSummary::new();
        super::count_outcome(&config, &make("req"), &mut summary);
        super::count_outcome(&config, &make("opt"), &mut summary);
        assert_eq!(summary.counts.failed, 1, "required cancel is a run failure");
        assert_eq!(
            summary.counts.non_required_failed, 1,
            "non-required cancel is a non-required failure"
        );
        assert_eq!(summary.counts.skipped, 0, "cancelled is not skipped");
        assert!(!summary.is_success());
    }

    /// Issue #1655: cluster counting shares the local contract — blocked
    /// rules enter `blocked` plus their primary bucket, while a when-gated
    /// skip is only `skipped` (never blocked).
    #[test]
    fn count_outcome_mirrors_local_blocked_and_when_skip_semantics() {
        use oxo_flow_core::executor::process::{
            SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM, SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM,
            SKIP_REASON_CONDITION_FALSE,
        };
        let config: WorkflowConfig = toml::from_str(
            "[workflow]\nname = \"counts\"\n\
             [[rules]]\nname = \"req\"\nrequired = true\nshell = \"true\"\n\
             [[rules]]\nname = \"opt\"\nrequired = false\nshell = \"true\"\n",
        )
        .unwrap();
        let make = |rule: &str, status: JobStatus, reason: Option<&str>| JobRecord {
            selected_backend: None,
            resources: None,
            rule: rule.to_string(),
            status,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: reason.map(str::to_string),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: None,
        };

        let mut summary = super::ClusterRunSummary::new();
        super::count_outcome(
            &config,
            &make(
                "req",
                JobStatus::Skipped,
                Some(SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM),
            ),
            &mut summary,
        );
        super::count_outcome(
            &config,
            &make(
                "opt",
                JobStatus::Skipped,
                Some(SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM),
            ),
            &mut summary,
        );
        assert_eq!(summary.counts.skipped, 2);
        assert_eq!(summary.counts.blocked, 2);
        assert_eq!(summary.blocked_rules.len(), 2);
        assert!(summary.failures.is_empty(), "blocked rules are not failed");
        assert!(
            summary.is_success(),
            "best-effort blocked dependents stay rc 0"
        );

        let mut skipped_optional = super::ClusterRunSummary::new();
        super::count_outcome(
            &config,
            &make(
                "req",
                JobStatus::Skipped,
                Some(SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM),
            ),
            &mut skipped_optional,
        );
        super::count_outcome(
            &config,
            &make(
                "opt",
                JobStatus::Skipped,
                Some(SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM),
            ),
            &mut skipped_optional,
        );
        assert_eq!(
            skipped_optional.counts.failed, 1,
            "required skipped-optional blocked mirrors into failed"
        );
        assert_eq!(skipped_optional.counts.skipped, 1);
        assert_eq!(skipped_optional.counts.blocked, 2);
        assert_eq!(skipped_optional.failures.len(), 1);
        assert_eq!(skipped_optional.failures[0].0, "req");
        assert!(!skipped_optional.is_success());

        let mut when_skip = super::ClusterRunSummary::new();
        super::count_outcome(
            &config,
            &make("req", JobStatus::Skipped, Some(SKIP_REASON_CONDITION_FALSE)),
            &mut when_skip,
        );
        assert_eq!(when_skip.counts.skipped, 1);
        assert_eq!(when_skip.counts.blocked, 0, "a when-skip never blocks");
        assert!(when_skip.failures.is_empty());
        assert!(when_skip.blocked_rules.is_empty());

        let mut failed = super::ClusterRunSummary::new();
        let mut rec = make("req", JobStatus::Failed, None);
        rec.exit_code = Some(7);
        super::count_outcome(&config, &rec, &mut failed);
        assert_eq!(failed.counts.failed, 1);
        assert_eq!(
            failed.failures,
            vec![("req".to_string(), "exit code 7".to_string())]
        );
    }

    /// Issue #1655 review: fail-fast collateral cancellations are incomplete
    /// (never counted/listed as failures), while timed-out records are
    /// failures and fold into `failed_rules` (issue #1655 SHOULD-FIX 3/6).
    #[tokio::test]
    async fn fail_fast_collateral_cancel_is_incomplete_and_timedout_is_failure() {
        use oxo_flow_core::executor::process::SKIP_REASON_CANCELLED_BY_FAIL_FAST;
        let config: WorkflowConfig = toml::from_str(
            "[workflow]\nname = \"ff\"\n\
             [[rules]]\nname = \"sib\"\nshell = \"true\"\n\
             [[rules]]\nname = \"timeout\"\nshell = \"true\"\n",
        )
        .unwrap();
        let record = |rule: &str, status: JobStatus, reason: Option<&str>| JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: rule.to_string(),
            status,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: reason.map(str::to_string),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        };

        let mut summary = super::ClusterRunSummary::new();
        super::count_outcome(
            &config,
            &record(
                "sib",
                JobStatus::Cancelled,
                Some(SKIP_REASON_CANCELLED_BY_FAIL_FAST),
            ),
            &mut summary,
        );
        assert_eq!(summary.counts, RunCounts::default());
        assert!(summary.failures.is_empty());
        assert!(summary.blocked_rules.is_empty());

        let mut timed_out = super::ClusterRunSummary::new();
        super::count_outcome(
            &config,
            &record("timeout", JobStatus::TimedOut, None),
            &mut timed_out,
        );
        assert_eq!(timed_out.counts.failed, 1);
        assert_eq!(timed_out.failures.len(), 1);

        let f = FoldFixture::new(ONE_RULE_WORKFLOW);
        let prov = ClusterProvenance::new(false);
        f.fold(
            &prov,
            &record("emit", JobStatus::TimedOut, Some("timed out")),
        )
        .await;
        {
            let ck = f.checkpoint.lock().await;
            assert!(
                ck.failed_rules.contains("emit"),
                "TimedOut must be marked failed like the shared contract"
            );
        }
        let f2 = FoldFixture::new(ONE_RULE_WORKFLOW);
        f2.fold(
            &prov,
            &record(
                "emit",
                JobStatus::Cancelled,
                Some(SKIP_REASON_CANCELLED_BY_FAIL_FAST),
            ),
        )
        .await;
        {
            let ck = f2.checkpoint.lock().await;
            assert!(
                !ck.failed_rules.contains("emit"),
                "fail-fast collateral cancellation must stay out of failed_rules"
            );
            assert_eq!(
                ck.rule_runs.get("emit").and_then(|r| r.status.as_deref()),
                Some("cancelled")
            );
        }
    }

    /// Issue #1655 review SHOULD-FIX 6: checkpoint-derived hook counters use
    /// the shared classification — timed_out is a failure, collateral
    /// cancellation is ignored, skipped stays skipped.
    #[tokio::test]
    async fn checkpoint_terminal_hook_uses_shared_classification() {
        use oxo_flow_core::executor::process::SKIP_REASON_CANCELLED_BY_FAIL_FAST;
        let f = FoldFixture::new(
            "[workflow]\nname = \"hook-classify\"\n\
             on_error = \"echo '{succeeded}/{failed}/{skipped}' > {workdir}/hook.txt\"\n\
             [[rules]]\nname = \"t\"\nwhen = \"true\"\noutput = [\"t.txt\"]\nshell = \"true\"\n\
             [[rules]]\nname = \"c\"\noutput = [\"c.txt\"]\nshell = \"true\"\n\
             [[rules]]\nname = \"s\"\noutput = [\"s.txt\"]\nshell = \"true\"\n",
        );
        {
            let mut ck = f.checkpoint.lock().await;
            ck.rule_runs.insert(
                "t".to_string(),
                RuleRunRecord {
                    status: Some("timed_out".to_string()),
                    ..Default::default()
                },
            );
            ck.rule_runs.insert(
                "c".to_string(),
                RuleRunRecord {
                    status: Some("cancelled".to_string()),
                    skip_reason: Some(SKIP_REASON_CANCELLED_BY_FAIL_FAST.to_string()),
                    ..Default::default()
                },
            );
            ck.rule_runs.insert(
                "s".to_string(),
                RuleRunRecord {
                    status: Some("skipped".to_string()),
                    ..Default::default()
                },
            );
        }
        let prov = ClusterProvenance::new(false);
        let sensitive_keys = std::collections::HashSet::new();
        let force_rules = std::collections::HashSet::new();
        let args = f.args(&prov, &sensitive_keys, &force_rules);
        let scope: HashSet<String> = ["t", "c", "s"].into_iter().map(String::from).collect();
        super::terminal_hook_from_checkpoint(&args, &scope, None).await;
        let content = std::fs::read_to_string(f.workdir.join("hook.txt")).unwrap();
        assert_eq!(
            content.trim(),
            "0/1/1",
            "timed_out must count as failed, collateral cancel ignored, skipped counted"
        );
    }

    /// Regression (issue #1627 re-review SHOULD-FIX): a gate-originated
    /// failure never started a scheduler job, so it must suppress the rule's
    /// `on_failure` hook exactly like the local executor's pre-hook evaluator
    /// return; an ordinary failed job still fires it.
    #[tokio::test]
    async fn gate_failure_suppresses_rule_on_failure_hook() {
        let f = FoldFixture::new(
            "[workflow]\nname = \"hooks\"\n\
             [[rules]]\nname = \"twin\"\noutput = [\"out.txt\"]\n\
             on_failure = \"touch fired.txt\"\nshell = \"true\"\n",
        );
        let prov = ClusterProvenance::new(false);
        let sensitive_keys = std::collections::HashSet::new();
        let force_rules = std::collections::HashSet::new();
        let args = f.args(&prov, &sensitive_keys, &force_rules);
        let registry: super::HookRuleRegistry = std::sync::Arc::new(std::sync::Mutex::new(
            f.config
                .rules
                .iter()
                .map(|r| (r.name.clone(), (r.clone(), HashMap::new())))
                .collect(),
        ));
        let now = chrono::Utc::now();
        let gate_record = JobRecord {
            selected_backend: None,
            resources: None,
            rule: "twin".to_string(),
            status: JobStatus::Failed,
            enqueued_at: None,
            started_at: None,
            finished_at: Some(now),
            exit_code: Some(-1),
            stdout: None,
            stderr: Some("when-condition evaluation task panicked: injected".to_string()),
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: None,
        };
        super::run_settle_rule_hook(&args, &registry, "tok", &gate_record).await;
        assert!(
            !f.workdir.join("fired.txt").exists(),
            "a gate failure that never started a job must not fire on_failure"
        );
        let submitted_failure = JobRecord {
            status: JobStatus::Failed,
            enqueued_at: Some(now),
            started_at: Some(now),
            exit_code: Some(1),
            stderr: None,
            skip_reason: None,
            ..gate_record
        };
        super::run_settle_rule_hook(&args, &registry, "tok", &submitted_failure).await;
        assert!(
            f.workdir.join("fired.txt").exists(),
            "an ordinary failed job still fires on_failure"
        );
    }

    /// Regression (issue #1627 re-review NIT 2): checkpoint-derived terminal
    /// hook counters count skipped rules only from the current execution set,
    /// never historical skipped entries outside this run/target.
    #[tokio::test]
    async fn checkpoint_terminal_hook_skips_historical_rules_outside_scope() {
        let f = FoldFixture::new(
            "[workflow]\nname = \"hook-scope\"\n\
             on_error = \"echo '{succeeded}/{failed}/{skipped}' > {workdir}/hook.txt\"\n\
             [[rules]]\nname = \"a_skip\"\nwhen = \"false\"\n\
             output = [\"a.txt\"]\nshell = \"true\"\n\
             [[rules]]\nname = \"cur_skip\"\noutput = [\"c.txt\"]\nshell = \"true\"\n",
        );
        let prov = ClusterProvenance::new(false);
        {
            let mut ck = f.checkpoint.lock().await;
            ck.failed_rules.insert("failed".to_string());
            ck.when_verdicts.insert("a_skip".to_string(), false);
            ck.when_verdicts
                .insert("historical_when".to_string(), false);
            ck.record_skipped_attempt(
                "a_skip",
                oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE,
            );
            ck.record_skipped_attempt(
                "historical_when",
                oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE,
            );
            ck.rule_runs.insert(
                "cur_skip".to_string(),
                RuleRunRecord {
                    status: Some("skipped".to_string()),
                    ..Default::default()
                },
            );
            ck.rule_runs.insert(
                "historical_run".to_string(),
                RuleRunRecord {
                    status: Some("skipped".to_string()),
                    ..Default::default()
                },
            );
        }
        let scope: std::collections::HashSet<String> = ["a_skip", "cur_skip"]
            .into_iter()
            .map(String::from)
            .collect();
        let sensitive_keys = std::collections::HashSet::new();
        let force_rules = std::collections::HashSet::new();
        let args = f.args(&prov, &sensitive_keys, &force_rules);
        super::terminal_hook_from_checkpoint(&args, &scope, None).await;
        let content = std::fs::read_to_string(f.workdir.join("hook.txt")).unwrap();
        assert_eq!(
            content.trim(),
            "0/1/2",
            "only current-scope skipped rules count: {content}"
        );
    }
}
