use crate::config::WaitPolicy;
use crate::environment::{EnvironmentResolver, external_bind_mounts_for};
use crate::error::{OxoFlowError, Result};
use crate::rule::{FilePatterns, Rule};
use crate::scheduler::ResourcePool;
use crate::storage::StorageResolver;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};
use tokio::process::Command;
use tokio::sync::{Mutex, Semaphore};

/// Resolve a rule's report caption for the execution record (issue #281):
/// inline `report` text directly, `report.file` read relative to `workdir`.
/// Read failures degrade to `None` — a caption must never fail a run.
pub fn rule_report_caption(rule: &Rule, workdir: &Path) -> Option<String> {
    let report = rule.report.as_ref()?;
    if let Some(text) = report.caption() {
        return Some(text.to_owned());
    }
    let file = report.file()?;
    std::fs::read_to_string(workdir.join(file)).ok()
}

use super::checkpoint::{cleanup_temp_outputs, validate_outputs};
use super::security::{
    sanitize_shell_command, sanitize_shell_command_detailed, validate_path_safety,
    validate_shell_safety_in_workdir_with_declared, validate_wildcard_injection,
};

/// Default interpreter mapping for script file extensions.
pub static DEFAULT_INTERPRETER_MAP: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    map.insert(".py".to_string(), "python".to_string());
    map.insert(".py3".to_string(), "python3".to_string());
    map.insert(".R".to_string(), "Rscript".to_string());
    map.insert(".r".to_string(), "Rscript".to_string());
    map.insert(".jl".to_string(), "julia".to_string());
    map.insert(".sh".to_string(), "bash".to_string());
    map.insert(".bash".to_string(), "bash".to_string());
    map.insert(".pl".to_string(), "perl".to_string());
    map.insert(".rb".to_string(), "ruby".to_string());
    map.insert(".qmd".to_string(), "quarto render".to_string());
    map.insert(".Rmd".to_string(), "quarto render".to_string());
    map.insert(".rmd".to_string(), "quarto render".to_string());
    map.insert(
        ".ipynb".to_string(),
        "jupyter nbconvert --to notebook --execute".to_string(),
    );
    map.insert(".smk".to_string(), "snakemake".to_string());
    map.insert(".nextflow".to_string(), "nextflow run".to_string());
    map.insert(".wdl".to_string(), "miniwdl run".to_string());
    map
});

/// Detect interpreter for a script file based on extension.
pub fn detect_interpreter(
    script_path: &str,
    interpreter_override: Option<&str>,
    custom_map: &HashMap<String, String>,
) -> Result<Option<String>> {
    if let Some(interp) = interpreter_override {
        // A declared interpreter is a security decision, not a hint: a
        // rejected override aborts the rule instead of silently running the
        // script under an auto-detected (or no) interpreter (issue #1013).
        return match super::security::validate_interpreter_path(interp) {
            Ok(()) => Ok(Some(interp.to_string())),
            Err(e) => Err(e),
        };
    }
    let ext = Path::new(script_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| {
            let mut key = String::with_capacity(e.len() + 1);
            key.push('.');
            for c in e.chars() {
                for lc in c.to_lowercase() {
                    key.push(lc);
                }
            }
            key
        });

    if let Some(ref extension) = ext {
        if let Some(interp) = custom_map.get(extension) {
            // Custom mappings obey the same interpreter-path trust boundary
            // as a rule-level override (absolute safe dir or bare name).
            super::security::validate_interpreter_path(interp)?;
            return Ok(Some(interp.clone()));
        }
        if let Some(interp) = DEFAULT_INTERPRETER_MAP.get(extension) {
            return Ok(Some(interp.clone()));
        }
    }
    Ok(None)
}

/// Build command from interpreter and script path.
pub fn build_script_command(interpreter: &str, script_path: &str) -> String {
    format!("{} {}", interpreter, script_path)
}

/// Status of a job in the execution pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Pending,
    Running,
    Success,
    Failed,
    Skipped,
    Cancelled,
    TimedOut,
}

impl std::fmt::Display for JobStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::Running => write!(f, "running"),
            Self::Success => write!(f, "success"),
            Self::Failed => write!(f, "failed"),
            Self::Skipped => write!(f, "skipped"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::TimedOut => write!(f, "timed_out"),
        }
    }
}

/// Structured event emitted during workflow execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ExecutionEvent {
    WorkflowStarted {
        workflow_name: String,
        total_rules: usize,
    },
    RuleStarted {
        rule: String,
        command: Option<String>,
    },
    RuleCompleted {
        rule: String,
        status: JobStatus,
        duration_ms: u64,
    },
    /// A rule finished on its own failure (exit code / signal present).
    /// Issue #856: rule failures previously had no machine-greppable
    /// event — operators auditing `run.launch.log` had to match the
    /// human-facing `✗ rule` narration. Emitted beside that line so
    /// `grep -c 'rule_failed'` counts exactly the failed rules. The
    /// JSON is compact (serde_json `to_string`: no space after `:`),
    /// so a key-value grep must use `"event":"rule_failed"`.
    RuleFailed {
        rule: String,
        /// Process exit code, when the child exited by itself.
        exit_code: Option<i32>,
        /// Terminating signal, when the child was killed (e.g. 9 after
        /// an OOM-kill — the #855 incident's smoking gun).
        signal: Option<i32>,
        /// Retry attempts already spent when this failure was recorded.
        retries: u32,
        /// Wall time across all attempts, including the retry delays
        /// between them (same `finished_at - started_at` span the
        /// success path reports).
        duration_ms: u64,
    },
    RuleSkipped {
        rule: String,
        reason: String,
    },
    /// New rule dispatches are withheld (issue #1463 F5). Emitted by the
    /// scheduler loop when a hold engages or changes state (currently the
    /// #843 disk-pressure Hold) and as a bounded heartbeat on every grace
    /// round while the run is parked — so a `--json`-oriented monitor can
    /// tell "waiting under disk pressure" apart from "really stuck".
    DispatchHeld {
        /// Stable machine reason (`"disk_pressure"`).
        reason: String,
        /// Free space measured at the workdir when the hold was decided.
        free_mb: u64,
        /// The configured floor (`min_free_disk`).
        threshold_mb: u64,
        /// Rules still running; `0` means the hold has nothing in flight.
        in_flight: usize,
    },
    WorkflowCompleted {
        total_duration_ms: u64,
        succeeded: usize,
        failed: usize,
        skipped: usize,
    },
    /// The one-shot end-of-run temporary sweep (completion.rs), timed as a
    /// delimited phase (issue #1520 OPT-10): the discovery pass is
    /// O(P × N × I) in output_pattern producers × rules × inputs, and the
    /// harness needs the phase duration isolated from total wall time to
    /// decide whether a consumer index is material. Emitted once per fully
    /// successful run — the sweep (and with it the timer) lives inside the
    /// `fail_count == 0` completion block — and the all-skipped rerun
    /// sweeps too, so a rerun carries its own — much smaller — measurement.
    EndOfRunSweep {
        /// Wall time of the whole sweep (gate → discovery → tombstone
        /// persistence → deletion), in milliseconds.
        duration_ms: u64,
        /// Wall time of the candidate-discovery pass alone (the
        /// `dependents` lookup + per-producer `output_pattern` consumer
        /// scan) across all candidates, in milliseconds. The OPT-10
        /// acceptance metric — the rest of the phase is tombstone
        /// persistence (a whole-checkpoint save) and unlinking, which no
        /// discovery index can shrink.
        discovery_ms: u64,
        /// Rules visible to the sweep (`config.rules` at completion —
        /// includes output_pattern consumer instances added mid-run).
        rules: usize,
        /// Rules that passed the `temporary` + completed gate (the
        /// discovery candidates).
        temporary_candidates: usize,
        /// Candidates carrying an `output_pattern` (the regex-compile +
        /// scan population).
        pattern_producers: usize,
        /// Tombstones recorded by this sweep.
        tombstones: usize,
    },
}

impl ExecutionEvent {
    pub fn to_json_log(&self) -> String {
        let timestamp = Utc::now().to_rfc3339();
        match self {
            ExecutionEvent::WorkflowStarted {
                workflow_name,
                total_rules,
            } => serde_json::json!({
                "timestamp": timestamp,
                "event": "workflow_started",
                "workflow": workflow_name,
                "total_rules": total_rules
            })
            .to_string(),

            ExecutionEvent::RuleStarted { rule, command } => serde_json::json!({
                "timestamp": timestamp,
                "event": "rule_started",
                "rule": rule,
                "command": command.as_deref().unwrap_or("")
            })
            .to_string(),

            ExecutionEvent::RuleCompleted {
                rule,
                status,
                duration_ms,
            } => serde_json::json!({
                "timestamp": timestamp,
                "event": "rule_completed",
                "rule": rule,
                "status": status.to_string(),
                "duration_ms": duration_ms
            })
            .to_string(),

            ExecutionEvent::RuleFailed {
                rule,
                exit_code,
                signal,
                retries,
                duration_ms,
            } => serde_json::json!({
                "timestamp": timestamp,
                "event": "rule_failed",
                "rule": rule,
                "exit_code": exit_code,
                "signal": signal,
                "retries": retries,
                "duration_ms": duration_ms
            })
            .to_string(),

            ExecutionEvent::RuleSkipped { rule, reason } => serde_json::json!({
                "timestamp": timestamp,
                "event": "rule_skipped",
                "rule": rule,
                "reason": reason
            })
            .to_string(),

            ExecutionEvent::DispatchHeld {
                reason,
                free_mb,
                threshold_mb,
                in_flight,
            } => serde_json::json!({
                "timestamp": timestamp,
                "event": "dispatch_held",
                "reason": reason,
                "free_mb": free_mb,
                "threshold_mb": threshold_mb,
                "in_flight": in_flight
            })
            .to_string(),

            ExecutionEvent::WorkflowCompleted {
                total_duration_ms,
                succeeded,
                failed,
                skipped,
            } => serde_json::json!({
                "timestamp": timestamp,
                "event": "workflow_completed",
                "total_duration_ms": total_duration_ms,
                "succeeded": succeeded,
                "failed": failed,
                "skipped": skipped
            })
            .to_string(),

            ExecutionEvent::EndOfRunSweep {
                duration_ms,
                discovery_ms,
                rules,
                temporary_candidates,
                pattern_producers,
                tombstones,
            } => serde_json::json!({
                "timestamp": timestamp,
                "event": "endofrun_sweep",
                "duration_ms": duration_ms,
                "discovery_ms": discovery_ms,
                "rules": rules,
                "temporary_candidates": temporary_candidates,
                "pattern_producers": pattern_producers,
                "tombstones": tombstones
            })
            .to_string(),
        }
    }

    pub fn event_type(&self) -> &'static str {
        match self {
            ExecutionEvent::WorkflowStarted { .. } => "workflow_started",
            ExecutionEvent::RuleStarted { .. } => "rule_started",
            ExecutionEvent::RuleCompleted { .. } => "rule_completed",
            ExecutionEvent::RuleFailed { .. } => "rule_failed",
            ExecutionEvent::RuleSkipped { .. } => "rule_skipped",
            ExecutionEvent::DispatchHeld { .. } => "dispatch_held",
            ExecutionEvent::WorkflowCompleted { .. } => "workflow_completed",
            ExecutionEvent::EndOfRunSweep { .. } => "endofrun_sweep",
        }
    }
}

/// Record of a single job execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRecord {
    pub rule: String,
    pub status: JobStatus,
    /// When the execution attempt was enqueued — stamped on entry to
    /// `execute_rule_inner`, before resource acquisition can park the
    /// rule in a `ResourcePool` FIFO (issue #850). `started_at` is the
    /// post-acquisition execution start, so `finished_at - started_at`
    /// measures execution wall time while this preserves the queue wait
    /// for diagnostics (mirrors the cluster driver's queue/run split).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enqueued_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i32>,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub command: Option<String>,
    #[serde(default)]
    pub retries: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    /// Sampled peak RSS of the rule's process subtree in MiB
    /// (`None` when no child was spawned; issue #67 §4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rss_mb: Option<u64>,
    /// Sampled CPU time of the rule's process subtree in seconds (its own
    /// process, its threads, and its child processes; `None` when the
    /// sampler never observed the subtree; issue #83 P1-13, issue #1445 L1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_seconds: Option<f64>,
    /// The rule's resolved report caption (inline text or the content of
    /// its `report.file`), captured at execution time (issue #281).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// Terminating signal when the process died to one (`status.code()`
    /// is `None` then) — the evidence that distinguishes "killed by a
    /// run abort" from "self-failed with an exit code" (issue #498).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Normalized resource measurements beyond `max_rss_mb`/`cpu_seconds`
    /// (issue #1371): exact peak-RSS bytes, I/O bytes, scheduler wait,
    /// node/core allocation, and the source metadata. `None` when no
    /// sampler or accounting store ran for this attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resources: Option<crate::resource_ledger::ResourceUsage>,
    /// The environment backend actually selected for this rule attempt
    /// (issue #1605): the first declared/preferred candidate that was usable,
    /// or the offline-resolved candidate recorded before execution. `None`
    /// when the rule declares no environment backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_backend: Option<String>,
}

/// Configuration for the executor.
#[derive(Debug, Clone)]
pub struct ExecutorConfig {
    pub max_jobs: usize,
    pub dry_run: bool,
    pub workdir: PathBuf,
    /// Declared output roots for the shell-safety cleanup allowance
    /// (issue #1675 part 2): a recursive deletion outside `workdir` but
    /// under a declared root is the pipeline cleaning its own declared
    /// (absolute, external) `out_dir` and is allowed with a warning.
    /// Populated from `[config] out_dir` via
    /// [`crate::executor::security::declared_output_root`]; empty keeps
    /// the strict outside-workdir behavior.
    pub declared_output_roots: Vec<PathBuf>,
    pub keep_going: bool,
    pub retry_count: u32,
    pub timeout: Option<std::time::Duration>,
    pub max_threads: Option<u32>,
    pub max_memory_mb: Option<u64>,
    /// Local GPU capacity (issue #1486 D1): `--max-gpus` / `OXO_FLOW_MAX_GPUS`.
    /// `None` keeps GPU as metadata locally (the historical behavior, with a
    /// run-time advisory); `Some(n)` admits at most `n` GPU units across
    /// concurrently running rules. A rule's demand is
    /// `max(resources.gpu, resources.gpu_spec.count)` and its reservation is
    /// `min(demand, n)` — an over-capacity rule reserves the whole pool and
    /// runs alone. A reservation also pins the lowest free logical device
    /// indices through `CUDA_VISIBLE_DEVICES`/`HIP_VISIBLE_DEVICES`; this is
    /// pinning, not device-memory/compute isolation.
    pub max_gpus: Option<u32>,
    /// Workflow `[resource_budget] max_threads` cap (issue #1080 R2).
    /// Unlike `max_threads` (an explicit CLI ceiling that may deliberately
    /// exceed the host), a budget cap can only LOWER the effective thread
    /// ceiling — a budget larger than the machine never raises it.
    pub thread_cap: Option<u32>,
    /// Workflow `[resource_budget] max_memory` cap in MB, same semantics as
    /// [`Self::thread_cap`]: the effective memory ceiling is
    /// `min(explicit_or_detected, cap)`.
    pub memory_cap_mb: Option<u64>,
    pub resource_groups: HashMap<String, u32>,
    /// Per-group wait strategy mirrored from `[resource_groups.<name>].wait`
    /// (issue #1346): a group absent here defaults to [`WaitPolicy::Queue`],
    /// preserving the historical block-until-free behavior. Only consulted by
    /// the executor's resource-admission check.
    pub resource_group_wait: HashMap<String, WaitPolicy>,
    /// Force re-execution of every rule selected for this run, even when
    /// outputs are up to date (CLI `--rerun`). Checkpoint records for
    /// rules outside this run are untouched.
    pub force_rerun: bool,
    /// Rules forced to re-execute even when their outputs are fresh.
    ///
    /// Populated by config-change impact analysis (issue #62): rules
    /// invalidated in the checkpoint must bypass the mtime freshness gate,
    /// otherwise their stale outputs would be silently reused.
    pub force_rules: std::collections::HashSet<String>,
    pub skip_env_setup: bool,
    pub cache_dir: Option<PathBuf>,
    pub interpreter_map: HashMap<String, String>,
    /// Storage backends for remote input staging / output upload
    /// (issue #80 item 2). Defaults to the local backend only.
    pub storage_resolver: StorageResolver,
    /// Values of `[config_meta.*] sensitive = true` config keys — masked out
    /// of captured stdout/stderr and the recorded command before they reach
    /// the checkpoint/report (issue #99 B1). Empty = no masking.
    pub sensitive_values: Vec<String>,
    /// Workflow-global shell prelude prepended to every rule command and
    /// hook on its own line (issue #92), e.g. `set -euo pipefail`.
    /// Opt-in: `None` keeps the historical exact command text.
    pub shell_prelude: Option<String>,
    /// Shared checkpoint state (issue #194 B2): the freshness gate reads
    /// recorded provenance checksums from it to decide reuse by CONTENT
    /// identity instead of mtime. `None` (tests, cluster paths) keeps the
    /// mtime-only gate.
    pub checkpoint: Option<Arc<Mutex<super::checkpoint::CheckpointState>>>,
    /// Workflow-level `wildcard_constraints` (name -> regex) copied from the
    /// parsed config (issue #203): unconstrained wildcards fall back to the
    /// safe default charset inside `validate_wildcard_injection`, while a
    /// declared constraint here governs that wildcard instead.
    pub wildcard_constraints: HashMap<String, String>,
    /// The workflow file's parent directory (issue #241): `when` conditions
    /// with `file_exists(...)` resolve relative paths against this root at
    /// execution time, matching plan-time and every other engine path
    /// semantic. `None` keeps the historical process-cwd behavior (tests).
    pub base_dir: Option<PathBuf>,
    /// The workflow file's parent directory when the run workdir differs
    /// from it (issue #427): file-backed environment specs (`conda`,
    /// `mamba`, `pixi`, `venv_requirements`) and workflow-shipped rule
    /// inputs/scripts are anchored here before execution, because rule
    /// shells run with cwd = workdir and would otherwise see paths that
    /// only resolve from the workflow directory. `None` (tests, workdir =
    /// workflow dir) keeps the historical raw-spec behavior — the two
    /// roots coincide, so relative paths already resolve.
    pub workflow_root: Option<PathBuf>,
    /// Size of the stdout/stderr tail persisted per rule in the checkpoint
    /// (see [`super::checkpoint::DEFAULT_OUTPUT_TAIL_BYTES`], issue #719).
    /// Override with `OXO_FLOW_OUTPUT_TAIL_BYTES` outside the
    /// CLI run path; values above the 1 MiB capture tail window widen that
    /// window so the requested tail is actually captured.
    pub output_tail_bytes: usize,
    /// Workflow-global scratch directory (`[engine] tmp_dir`, issue #907):
    /// injected as `TMPDIR`/`TMP`/`TEMP` into every rule shell so tools
    /// that honor the POSIX/C_RUNTIME temp convention write their caches
    /// somewhere with room instead of the system default. `None` injects no
    /// temp variables; rule shells still run under the cleared-environment
    /// allowlist (issue #1108) either way.
    pub tmp_dir: Option<PathBuf>,
    /// Hardware topology for NUMA-aware scheduling and node binding.
    pub hardware_topology: Option<crate::hardware::HardwareTopology>,
    /// Multi-tier scratch storage ladder (Tier 0 RAM, Tier 1 NVMe, Tier 2 Shared).
    pub storage_tiers: Option<crate::hardware::StorageTierLadder>,
    /// Strict environment mode (`--strict-envs`, issue #1011 P2): disables
    /// the stale-pixi.lock graceful fallback so a lock-based install failure
    /// hard-fails exactly as before — for GxP-style deployments where a run
    /// must never proceed on a solution that diverges from the committed
    /// lock. Default off = graceful re-solve with disclosure.
    pub strict_envs: bool,
    /// Execution-time placeholder gate (issue #1078 F2). `None` (the CLI
    /// default) resolves from `[engine] strict_placeholders` and
    /// `OXO_FLOW_STRICT_PLACEHOLDERS`; tests and embedders pin it explicitly.
    pub strict_placeholders: Option<bool>,
    /// Strict output verification (issue #1426): when set, a completed rule
    /// may pass the freshness gate only if its recorded
    /// [`super::checkpoint::OutputManifest`] verifies — every currently
    /// expanded declared output has an entry, exists, matches its recorded
    /// size, and (when the entry carries one) its recomputed content hash.
    /// An unhashed (large/non-regular) entry or a missing manifest forces a
    /// re-run. `resume` sets this; plain `run` keeps the historical
    /// size+mtime behavior.
    pub verify_outputs: bool,
    /// Escape hatch for [`Self::verify_outputs`] (issue #1426, `resume
    /// --trust-mtime`): accept the existing size+mtime freshness verdict
    /// without requiring the content manifest. Ignored when
    /// `verify_outputs` is false.
    pub trust_mtime: bool,
    /// Operator backend preference list (issue #1605): an ordered subset of
    /// environment backends that restricts and orders the candidates of every
    /// rule environment on this host (see
    /// [`crate::rule::EnvironmentSpec::candidate_backends`]). `None`/empty
    /// leaves the workflow author's `prefer` list authoritative.
    pub environment_prefer: Option<Vec<String>>,
}

impl Default for ExecutorConfig {
    fn default() -> Self {
        Self {
            max_jobs: 1,
            dry_run: false,
            workdir: std::env::current_dir().unwrap_or_default(),
            declared_output_roots: Vec::new(),
            keep_going: false,
            retry_count: 0,
            timeout: None,
            max_threads: None,
            max_memory_mb: None,
            max_gpus: None,
            thread_cap: None,
            memory_cap_mb: None,
            resource_groups: HashMap::new(),
            resource_group_wait: HashMap::new(),
            force_rerun: false,
            force_rules: std::collections::HashSet::new(),
            skip_env_setup: false,
            cache_dir: None,
            interpreter_map: HashMap::new(),
            storage_resolver: StorageResolver::with_local(),
            sensitive_values: Vec::new(),
            shell_prelude: None,
            checkpoint: None,
            wildcard_constraints: HashMap::new(),
            base_dir: None,
            workflow_root: None,
            output_tail_bytes: super::checkpoint::DEFAULT_OUTPUT_TAIL_BYTES,
            tmp_dir: None,
            hardware_topology: None,
            storage_tiers: None,
            strict_envs: false,
            strict_placeholders: None,
            verify_outputs: false,
            trust_mtime: false,
            environment_prefer: None,
        }
    }
}

/// Default throttle for the resource-wait diagnostics (issue #123): a rule
/// parked on the pool prints a "waiting for resources" warning at most this
/// often, so priority-inversion starvation is diagnosable from the log
/// without spamming it. Injectable per-executor for tests; production runs
/// keep the 60s default (issue #136).
pub const DEFAULT_WAIT_REPORT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// How often a task blocked on the in-process env setup lock logs its wait
/// (issue #685) — same cadence as the resource-wait diagnostics above.
const SETUP_WAIT_LOG_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// Scratch-size default when a rule declares no `resources.disk`: small
/// enough to fit any tier, large enough to keep scratch jobs off the
/// workdir disk when a tier exists at all.
const DEFAULT_SCRATCH_REQUIRED_MB: u64 = 1024;

/// RAM-scratch admission gate: only jobs at or under this size may route to
/// tmpfs — a bigger working set would swap and defeat the purpose of Tier 0.
const MAX_RAM_SCRATCH_MB: u64 = 2048;

pub struct LocalExecutor {
    config: ExecutorConfig,
    semaphore: Arc<Semaphore>,
    env_resolver: EnvironmentResolver,
    resource_pool: Arc<Mutex<ResourcePool>>,
    /// Wakes waiters when resources are released back to the pool.
    resource_notify: Arc<tokio::sync::Notify>,
    /// Throttle interval for the "waiting for resources" diagnostics
    /// (issue #123); defaults to [`DEFAULT_WAIT_REPORT_INTERVAL`].
    wait_report_interval: std::time::Duration,
    /// Detected system thread count (respects cgroup limits on Linux).
    system_threads: u32,
    /// Detected system total memory in MB (respects cgroup limits on Linux).
    system_memory_mb: u64,
    /// Shared per-run peak-RSS sampler (issue #67 §4).
    rss_sampler: Arc<super::rss::RssSampler>,
    /// Currently spawned child pid per rule (issue #131) — the CLI's abort
    /// path reads this to signal in-flight rule processes before cancelling
    /// their tasks (`abort_all()` alone orphans them). `std::sync::Mutex`
    /// because the registry is only ever touched for instant insert/remove.
    active_pids: Arc<std::sync::Mutex<std::collections::HashMap<String, u32>>>,
    /// Number of rule execution attempts that reached a child/hook launch
    /// (issue #1562). A content-cache restore returns success before this
    /// point and does not count; a pre_exec hook does. Terminal paths use
    /// this — not the success counter — to decide whether the current host
    /// really executed work.
    executions_started: AtomicUsize,
    /// Opt-in content-addressed env store (issue #904): when
    /// `OXO_FLOW_ENV_STORE` is set, pixi/venv envs materialize once per
    /// content key here and the in-tree path becomes a symlink into the
    /// store; unset, this is an inert sentinel and every env stays
    /// self-contained in-tree.
    env_store: super::env_store::EnvStore,
}

/// Detect total system memory in MB using the most reliable method available
/// on the current platform. On Linux, falls back to parsing `/proc/meminfo`
/// if the sysinfo crate returns unexpected results.
pub(crate) fn detect_total_memory_mb() -> u64 {
    // Primary: sysinfo crate (cross-platform). `System::new()` is fallible
    // since sysinfo 0.40; an init error falls through to the /proc fallback.
    if let Some(mb) = std::panic::catch_unwind(|| -> Option<u64> {
        use sysinfo::System;
        // Only memory is needed; avoid `System::new_all()` scanning all of /proc.
        let mut sys = System::new().ok()?;
        sys.refresh_memory();
        Some(sys.total_memory() / 1024 / 1024)
    })
    .unwrap_or(None)
        && mb > 0
    {
        return mb;
    }

    // Fallback for Linux: read /proc/meminfo directly
    if let Ok(content) = std::fs::read_to_string("/proc/meminfo") {
        for line in content.lines() {
            if line.starts_with("MemTotal:") {
                // Format: "MemTotal:       1056640524 kB"
                if let Some(kb_str) = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse::<u64>().ok())
                {
                    let mb = kb_str / 1024;
                    if mb > 0 {
                        return mb;
                    }
                }
            }
        }
    }

    0
}

/// Detect total swap in MB (0 when absent). Swap is backable memory the
/// kernel will use under pressure — the effective resource ceiling is
/// RAM + swap, so tools sized by `{effective_memory_mb}` and the
/// container `--memory` clamp use the whole backable budget on
/// small-memory boxes (live: tx-ubuntu's 3.7G RAM + 6G swap).
pub(crate) fn detect_swap_mb() -> u64 {
    if let Some(mb) = std::panic::catch_unwind(|| -> Option<u64> {
        use sysinfo::System;
        let mut sys = System::new().ok()?;
        sys.refresh_memory();
        Some(sys.total_swap() / 1024 / 1024)
    })
    .unwrap_or(None)
        && mb > 0
    {
        return mb;
    }
    if let Ok(content) = std::fs::read_to_string("/proc/meminfo") {
        for line in content.lines() {
            if line.starts_with("SwapTotal:")
                && let Some(kb_str) = line
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse::<u64>().ok())
            {
                let mb = kb_str / 1024;
                if mb > 0 {
                    return mb;
                }
            }
        }
    }
    0
}

/// Cgroup v2 memory limit in MB, when this process lives under one
/// (container, systemd user slice, manual `systemd-run` scope). Issue
/// #855: the box reports 1007G via sysinfo while the systemd user slice
/// caps the session at 512G — scheduling against the host total let the
/// pool commit far more declared memory than the cgroup allowed and the
/// kernel OOM-killer tore the run down (exit 137 cascade).
///
/// Reads `memory.max` at the process's cgroup position and every
/// ancestor under `/sys/fs/cgroup`; the tightest limit wins. `"max"`
/// means unlimited. Returns `None` off-Linux, on cgroup v1, or when no
/// limit applies.
pub(crate) fn detect_cgroup_memory_limit_mb() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let cgroup_path = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        // Unified hierarchy only: the `0::` entry. v1 hosts have no such
        // line and per-controller trees we deliberately do not interpret.
        let rel = cgroup_path.lines().find_map(|l| l.strip_prefix("0::"))?;
        let root = std::path::Path::new("/sys/fs/cgroup");
        let full = if rel.is_empty() {
            root.to_path_buf()
        } else {
            root.join(rel.trim_start_matches('/'))
        };
        // Walk leaf → root; the tightest applicable limit wins. A missing
        // file (namespaced path, v1 remnant) simply contributes nothing.
        let mut cursor = Some(full.as_path());
        let mut limit: Option<u64> = None;
        while let Some(dir) = cursor {
            if let Ok(content) = std::fs::read_to_string(dir.join("memory.max"))
                && let Some(v) = parse_cgroup_memory_max(&content)
                && limit.is_none_or(|cur| v < cur)
            {
                limit = Some(v);
            }
            cursor = dir.parent();
            if dir == root {
                break;
            }
        }
        limit
    }
    #[cfg(not(target_os = "linux"))]
    None
}

/// Detected usable CPUs for the scheduling pool and the CPU-oversubscription
/// warning (issue #1080).
///
/// `num_cpus::get()` is already cgroup-quota aware: it honours affinity /
/// cpuset **and** cgroup v1/v2 CPU quotas (`cpu.max`, systemd `CPUQuota=`,
/// container `--cpus`), verified live under a `CPUQuota=200%` scope where
/// `nproc` reported 4 but the engine detected 2. Reusing that detector
/// avoids a second, divergent cgroup parser. An explicit `--max-threads`
/// bypasses this helper and remains the operator's escape hatch.
#[must_use]
pub fn detect_system_threads() -> u32 {
    num_cpus::get().max(1) as u32
}

/// Parse a `memory.max` body: a byte count, or the literal `max` meaning
/// no limit. Zero and garbage parse as no limit — the sibling walkers
/// treat them as unlimited, which matches kernel semantics for reads of
/// `0` on files the kernel rejected.
#[cfg_attr(not(test), allow(dead_code))] // exercised only on Linux
fn parse_cgroup_memory_max(content: &str) -> Option<u64> {
    let t = content.trim();
    if t == "max" {
        return None;
    }
    t.parse::<u64>()
        .ok()
        .map(|bytes| bytes / 1024 / 1024)
        .filter(|&mb| mb > 0)
}

/// Clamp a detected MB figure to the cgroup limit when one applies and is
/// tighter, logging the clamp loudly (issue #136: silent corrections hide
/// misconfigurations). `ram_only` marks the tool-facing clamp (RAM term
/// only) for the message. No-op when the detected figure is 0 (detection
/// failed) — the caller's own fallback handles that.
///
/// The warning is emitted once per process (issue #1078 F5): on a 1.4 TB
/// host under a 512 GB cgroup every rule used to replay the same line,
/// drowning real warnings.
pub(crate) fn clamp_to_cgroup_limit(detected_mb: u64, ram_only: bool) -> u64 {
    if let Some(cgroup_mb) = detect_cgroup_memory_limit_mb()
        && cgroup_mb > 0
        && detected_mb > cgroup_mb
    {
        static WARN_ONCE: std::sync::Once = std::sync::Once::new();
        WARN_ONCE.call_once(|| {
            tracing::warn!(
                host_mb = detected_mb,
                cgroup_limit_mb = cgroup_mb,
                ram_only,
                "cgroup memory limit is below the detected host memory — clamping the auto-detected ceiling (issue #855: scheduling past the cgroup cap OOM-kills the run; override with --max-memory if this is wrong)"
            );
        });
        cgroup_mb
    } else {
        detected_mb
    }
}

/// Removes a rule's pid entry when `execute_rule_with_config` returns on
/// any path — a rule with no in-flight child must not be signalable
/// (issue #131). Drop cannot be async, hence the `std::sync::Mutex`.
struct ActivePidGuard {
    registry: Arc<std::sync::Mutex<std::collections::HashMap<String, u32>>>,
    rule: String,
}

impl Drop for ActivePidGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = self.registry.lock() {
            active.remove(&self.rule);
        }
    }
}

impl LocalExecutor {
    /// Backend this executor's resolver selects for `env` on this host under
    /// the configured operator preference (issue #1605). Used by CLI
    /// synthetic failure records so they match the executed-attempt
    /// attribution.
    #[must_use]
    pub fn selected_backend_for(&self, env: &crate::rule::EnvironmentSpec) -> &'static str {
        self.env_resolver.selected_backend_or_offline(env)
    }

    /// [`Self::selected_backend_for`] under the rule shell's declared
    /// `envvars` (issue #1656 review): synthetic failure records must
    /// attribute the same backend the executor selected/verified/wrapped.
    #[must_use]
    pub fn selected_backend_for_with_env(
        &self,
        env: &crate::rule::EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> &'static str {
        self.env_resolver
            .selected_backend_or_offline_with_env(env, envvars)
    }

    pub fn new(config: ExecutorConfig) -> Self {
        let semaphore = Arc::new(Semaphore::new(config.max_jobs));
        let env_resolver = {
            let cache_dir = config
                .cache_dir
                .clone()
                .unwrap_or_else(|| config.workdir.join(".oxo-flow").join("env-cache"));
            EnvironmentResolver::with_cache_dir(&cache_dir)
                .with_operator_prefer(config.environment_prefer.clone())
        };
        let (max_threads, max_memory_mb) = Self::detect_system_resources(&config);
        tracing::debug!(
            threads = max_threads,
            memory_gb = format!("{:.1}", max_memory_mb as f64 / 1024.0),
            "Detected system resources"
        );
        let mut resource_pool =
            ResourcePool::new(max_threads, max_memory_mb).with_gpu_capacity(config.max_gpus);
        resource_pool.set_groups(config.resource_groups.clone());
        let resource_pool = Arc::new(Mutex::new(resource_pool));

        Self {
            config,
            semaphore,
            env_resolver,
            resource_pool,
            resource_notify: Arc::new(tokio::sync::Notify::new()),
            wait_report_interval: DEFAULT_WAIT_REPORT_INTERVAL,
            system_threads: max_threads,
            system_memory_mb: max_memory_mb,
            rss_sampler: Arc::new(super::rss::RssSampler::new()),
            active_pids: Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            executions_started: AtomicUsize::new(0),
            env_store: super::env_store::EnvStore::from_env().unwrap_or_else(|| {
                super::env_store::EnvStore::from_root(std::path::PathBuf::new())
            }),
        }
    }

    /// Override the resource-wait diagnostics throttle (issue #136): tests
    /// drive a tiny interval to exercise the report path; production keeps
    /// the 60s [`DEFAULT_WAIT_REPORT_INTERVAL`].
    pub fn set_wait_report_interval(&mut self, interval: std::time::Duration) {
        self.wait_report_interval = interval;
    }

    /// Move a rule command's sensitive values from the command line into the
    /// child environment (audit A1). Container backends route the same way
    /// (issue #1120, audit RB-12): the docker wrapper in `environment.rs`
    /// scans the wrapped command for the `OXO_FLOW_SENSITIVE_` references
    /// this pass splices in and forwards those names into the container
    /// (`docker run -e VAR`), so the reference resolves inside the container
    /// exactly as it does on the bare-local path. The wrap happens later (in
    /// `resolve_command`), so every container-routed command text here still
    /// carries the substituted value — the container prelude must run BEFORE
    /// the wrap so the value is off the command line by the time the wrapper
    /// string is built.
    ///
    /// singularity/apptainer read their per-container environment from HOST
    /// variables carrying the `APPTAINERENV_`/`SINGULARITYENV_` prefix, so
    /// this pass also exports both prefixed copies into the child
    /// environment. Doing it here (rather than as an inline
    /// `NAME="${NAME}" singularity …` assignment in the wrapper) keeps the
    /// command's first word a real program: `numactl … -- <cmd>` execs that
    /// first word directly, and a shell assignment sent to `execve` fails
    /// with ENOENT — while also re-exposing the expanded value in the
    /// numactl argv (/proc/<pid>/cmdline).
    fn route_sensitive_values(&self, cmd: &str, rule: &Rule) -> (String, HashMap<String, String>) {
        if self.config.sensitive_values.is_empty() {
            return (cmd.to_string(), HashMap::new());
        }
        let (routed, mut envs) =
            route_sensitive_values_through_env(cmd, &self.config.sensitive_values);
        self.add_sensitive_env_aliases(rule, &mut envs);
        (routed, envs)
    }

    /// Singularity/apptainer read per-container env from prefixed host
    /// variables, so routed sensitive bindings also get `SINGULARITYENV_`/
    /// `APPTAINERENV_` aliases. Shared by the main shell path and hook routing.
    fn add_sensitive_env_aliases(&self, rule: &Rule, envs: &mut HashMap<String, String>) {
        if self
            .env_resolver
            .selected_backend_or_offline_with_env(&rule.environment, &rule.envvars)
            != "singularity"
        {
            return;
        }
        let prefixed: Vec<(String, String)> = envs
            .iter()
            .flat_map(|(name, value)| {
                sensitive_env_aliases(name, "singularity")
                    .into_iter()
                    .map(|alias| (alias, value.clone()))
            })
            .collect();
        envs.extend(prefixed);
    }

    /// Snapshot of the in-flight child pid per rule (issue #131). The
    /// CLI's abort path signals these process trees before cancelling the
    /// tasks, so a failed run never orphans running rules.
    pub fn active_pids(&self) -> Vec<(String, u32)> {
        self.active_pids
            .lock()
            .map(|m| m.iter().map(|(k, v)| (k.clone(), *v)).collect())
            .unwrap_or_default()
    }

    /// Number of rule execution attempts that reached a child/hook launch.
    /// Cache-restored and skipped rules contribute nothing; a failure before
    /// the first launch contributes nothing either. Used for execution-host
    /// attribution (issue #1562).
    #[must_use]
    pub fn executions_started(&self) -> usize {
        self.executions_started.load(Ordering::Relaxed)
    }

    fn detect_system_resources(config: &ExecutorConfig) -> (u32, u64) {
        // Effective thread ceiling: an explicit CLI value (or auto-detect)
        // bounded by the workflow budget cap. The cap can only lower the
        // value, so a budget written for a bigger cluster node never raises
        // a small local machine's ceiling (issue #1080).
        let max_threads = config
            .max_threads
            .unwrap_or_else(detect_system_threads)
            .min(config.thread_cap.unwrap_or(u32::MAX));

        // Cross-platform memory detection with Linux /proc/meminfo fallback.
        // The ceiling is RAM + swap: swap is backable memory the kernel
        // will use under pressure, and ignoring it leaves real capacity
        // unused on small boxes (live: 3.7G RAM + 6G swap runs better
        // sized to ~9.7G). Override with --max-memory when the swap
        // should not count (e.g. latency-sensitive lanes).
        //
        // Issue #855: a cgroup memory.max (container, systemd user slice)
        // sits below the host total — scheduling against the host figure
        // OOM-killed a 1007G box whose slice capped the session at 512G.
        // The clamp applies to the auto-detect branch only: an explicit
        // --max-memory is the operator's escape hatch (run.md advises
        // raising it when the clamp misreads a deliberately generous
        // slice) and must win, as it does on the tool-facing
        // (scheduler.rs) and container-ceiling paths. Swap stays additive
        // for the detected branch: the kernel OOMs on a memory.max breach
        // even when memory.swap.max would back the excess, so clamping
        // the whole sum to memory.max is the conservative choice.
        let max_memory_mb = config
            .max_memory_mb
            .unwrap_or_else(|| {
                let detected = detect_total_memory_mb() + detect_swap_mb();
                let detected = if detected > 0 {
                    detected
                } else {
                    tracing::warn!(
                        "Could not detect system memory; defaulting to 8192MB. Set --max-memory to override."
                    );
                    8192
                };
                clamp_to_cgroup_limit(detected, false)
            })
            .min(config.memory_cap_mb.unwrap_or(u64::MAX));

        (max_threads, max_memory_mb)
    }

    /// Provide helpful suggestions for common environment setup failures.
    fn env_setup_hint(kind: &str, stderr: &str) -> Option<String> {
        let stderr_lower = stderr.to_lowercase();
        match kind {
            "mamba" => {
                // Order matters. The Anaconda Terms-of-Service refusal is a
                // distinct failure (issue #1890) and wins over every other
                // class: its stderr can sit beside solver/link noise, and a
                // "dependency solver conflict" or post-link hint would
                // misdirect the user. Link-stage failures (post-link/pre-link
                // scripts) come next because conda prints them with a
                // ClobberError "path collision" wall whose pip paths contain
                // the substring "solver" (resolver.pyc), which used to trigger
                // a misleading dependency-conflict hint.
                if let Some(h) = Self::conda_tos_hint(&stderr_lower) {
                    Some(h)
                } else if let Some(h) = Self::conda_link_stage_hint(&stderr_lower) {
                    Some(h)
                } else if stderr_lower.contains("command not found") {
                    Some("mamba / micromamba is not installed or not in PATH. Install Mambaforge: https://github.com/conda-forge/miniforge".into())
                } else if stderr_lower.contains("prefix already exists") {
                    Some("environment already exists — this should have been caught by the cache. Try running with a clean cache directory.".into())
                } else if stderr_lower.contains("environmentfilenotfound") {
                    Some("environment YAML file not found. Check that the path is correct and relative to the workflow file.".into())
                } else if stderr_lower.contains("permission denied")
                    || stderr_lower.contains("operation not permitted")
                {
                    Some(
                        "permission denied creating environment. If using a project-local prefix, check that the parent directory is writable."
                            .into(),
                    )
                } else {
                    Self::conda_solver_hint(&stderr_lower)
                }
            }
            "conda" => {
                if let Some(h) = Self::conda_tos_hint(&stderr_lower) {
                    Some(h)
                } else if let Some(h) = Self::conda_link_stage_hint(&stderr_lower) {
                    Some(h)
                } else if stderr_lower.contains("command not found") {
                    Some("conda is not installed or not in PATH. Install Miniconda: https://docs.conda.io/en/latest/miniconda.html".into())
                } else if stderr_lower.contains("prefix already exists") {
                    Some("environment already exists — this should have been caught by the cache. Try running with a clean cache directory.".into())
                } else if stderr_lower.contains("environmentfilenotfound") {
                    Some("environment YAML file not found. Check that the path is correct and relative to the workflow file.".into())
                } else if stderr_lower.contains("permission denied")
                    || stderr_lower.contains("operation not permitted")
                {
                    Some(
                        "permission denied creating conda environment. If using a project-local prefix, check that the parent directory is writable."
                            .into(),
                    )
                } else {
                    Self::conda_solver_hint(&stderr_lower)
                }
            }
            "docker" => {
                // Order matters: an unreachable daemon also reports a
                // missing socket as "no such file or directory", so the
                // daemon/connect arm must run BEFORE the not-installed arm.
                // Otherwise a perfectly installed Docker with a dead daemon
                // was told to install Docker (review wave 3 LOW-1).
                if stderr_lower.contains("cannot connect to the docker daemon")
                    || stderr_lower.contains("is the docker daemon running")
                    || stderr_lower.contains("failed to connect to the docker api")
                    || stderr_lower.contains("docker daemon is not running")
                    || stderr_lower.contains("error during connect")
                    || stderr_lower.contains("connection refused")
                {
                    Some("Docker daemon is not running or unreachable. Start Docker (open Docker Desktop, or run `sudo systemctl start docker`) and verify with `docker info`.".into())
                } else if stderr_lower.contains("command not found")
                    || stderr_lower.contains("no such file")
                {
                    Some("Docker is not installed or not in PATH. Install Docker: https://docs.docker.com/engine/install/".into())
                } else if stderr_lower.contains("permission denied") {
                    Some("Docker requires permission. Add your user to the 'docker' group or use sudo.".into())
                } else if (stderr_lower.contains("pull") && stderr_lower.contains("error"))
                    // Docker prefixes daemon failures with "Error response
                    // from daemon" but does not repeat the word "pull" for
                    // registry/network failures (`Get "https://…": context
                    // deadline exceeded`), so the old pull+error gate left
                    // the pull hint unreachable even once stderr was
                    // captured (H2).
                    || stderr_lower.contains("error response from daemon")
                    || stderr_lower.contains("manifest unknown")
                    || stderr_lower.contains("pull access denied")
                {
                    Some("Docker image pull failed. Check image name, network connectivity, or registry authentication.".into())
                } else {
                    None
                }
            }
            "singularity" => {
                if stderr_lower.contains("command not found")
                    || stderr_lower.contains("no such file")
                {
                    Some("Singularity/Apptainer is not installed. Install: https://apptainer.org/docs/admin/main/installation.html".into())
                } else {
                    None
                }
            }
            "pixi" => {
                if stderr_lower.contains("command not found") {
                    Some(
                        "pixi is not installed. Install: https://pixi.sh/latest/#installation"
                            .into(),
                    )
                } else if crate::executor::pixi_lock_fallback::is_stale_lock_fetch_failure(stderr) {
                    Some(
                        "the committed pixi.lock pins a package build that no longer exists \
                         upstream (stale lock). oxo-flow will re-solve from the manifest and \
                         park the fresh solution in pixi.lock.new for review."
                            .into(),
                    )
                } else {
                    None
                }
            }
            "venv" => {
                if stderr_lower.contains("command not found") {
                    Some("python3 is not installed. Install Python 3: https://www.python.org/downloads/".into())
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Detect the Anaconda Terms-of-Service refusal (issue #1890). Recent
    /// Anaconda conda (26.1+) raises `CondaToSNonInteractiveError` and prints
    /// "Terms of Service have not been accepted for the following channels"
    /// for the default `repo.anaconda.com` channels (`pkgs/main`, `pkgs/r`).
    /// `conda env create -f YAML` always consults the defaults and has no
    /// `--override-channels` option, so a YAML-backed rule hits this on a
    /// fresh machine even when the YAML lists only conda-forge. Inline specs
    /// already pass `--override-channels` and never reach the gate.
    ///
    /// Checked before the link-stage and solver heuristics so solver/link
    /// noise in the same stderr can never displace the actionable fix.
    fn conda_tos_hint(stderr_lower: &str) -> Option<String> {
        if stderr_lower.contains("condatosnoninteractiveerror")
            || stderr_lower.contains("terms of service have not been accepted")
            || stderr_lower.contains("conda tos")
        {
            Some(
                "conda refused to create the environment because the Anaconda Terms of Service \
                 have not been accepted for its default channels (https://repo.anaconda.com/pkgs/main \
                 and https://repo.anaconda.com/pkgs/r). Recent Anaconda conda requires ToS \
                 acceptance before it will use those channels, and `conda env create -f <yaml>` \
                 always consults them (it has no --override-channels option), even when the YAML \
                 lists only conda-forge. Accept the ToS once on this machine: \
                 `conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/main` \
                 and `conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/r`, \
                 then re-run. Alternatively install Miniforge3 \
                 (https://github.com/conda-forge/miniforge#miniforge3), whose conda uses conda-forge \
                 by default and does not require Anaconda's ToS."
                    .into(),
            )
        } else {
            None
        }
    }

    /// Detect conda/mamba link-stage failures (post-link/pre-link scripts).
    /// These print a ClobberError "path collision" wall whose pip paths
    /// contain "solver" as a substring of "resolver", so they must be
    /// classified before any solver-conflict heuristic.
    fn conda_link_stage_hint(stderr_lower: &str) -> Option<String> {
        if stderr_lower.contains("linkerror")
            || stderr_lower.contains("post-link")
            || stderr_lower.contains("pre-link")
        {
            Some("package post-link/pre-link script failed during environment setup — usually a data-download or script failure inside the package itself, not a dependency problem; check the script output above for curl/network errors.".into())
        } else {
            None
        }
    }

    /// Solver-conflict detection with tightened keywords. The old bare
    /// "solver" substring also matched the word "resolver" inside pip
    /// __pycache__ paths printed by ClobberError noise; these keywords
    /// only appear in genuine dependency-resolution failures.
    fn conda_solver_hint(stderr_lower: &str) -> Option<String> {
        if stderr_lower.contains("unsatisfiable")
            || stderr_lower.contains("conflicts with")
            || stderr_lower.contains("packagesnotfound")
            || stderr_lower.contains("could not solve")
            || stderr_lower.contains("package(s) not found")
        {
            Some("dependency solver conflict. Try relaxing version pins in the environment YAML, or add 'conda-forge' channel.".into())
        } else {
            None
        }
    }
    async fn ensure_environment_ready(&self, rule: &Rule) -> Result<()> {
        if self.config.skip_env_setup {
            // With setup skipped, a missing hash-suffixed conda env used to
            // surface only as conda's opaque EnvironmentLocationNotFound at
            // rule time. Diagnose it here instead: name the derivation and
            // the plain-name fallback when one exists (issue #300).
            match (&rule.environment.conda, &rule.environment.mamba) {
                (Some(spec), None) if rule.environment.conda_prefix.is_none() => {
                    crate::environment::diagnose_skipped_conda_env("conda", spec);
                }
                _ => {}
            }
            return Ok(());
        }
        // Issue #427: file-backed environment specs resolve against the
        // workflow root (the single documented base for relative paths),
        // not the execution cwd — rule shells run with cwd = workdir, so a
        // relative `conda = "envs/star.yaml"` would only resolve when
        // --workdir is not used. Anchoring at the boundary keeps the
        // cache_key, the setup command, verification, and wrapping all on
        // one consistent (already-absolute) spec.
        let mut env_spec = rule
            .environment
            .resolve_relative_paths(self.config.workflow_root.as_deref());
        // workflow_root is None when workdir == workflow_dir: the venv
        // default requirements file still materializes against the workdir
        // so the backend's missing-file check and the cache-key content
        // hash inspect the file the setup shell actually reads from its
        // cwd (#1040). Only the venv default is patched — anchoring every
        // other spec here would move existing conda/pixi cache keys.
        if self.config.workflow_root.is_none()
            && env_spec.venv.is_some()
            && env_spec.venv_requirements.is_none()
        {
            env_spec.venv_requirements = Some(
                self.config
                    .workdir
                    .join("requirements.txt")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        let env_spec = &env_spec;
        if env_spec.is_empty() {
            return Ok(());
        }
        // Issue #1656: verify HPC modules in the rule shell's declared
        // environment policy (allowlist + passthrough + declared envvars),
        // off the async worker and before any cache/ready fast path. Engine
        // runtime injections (TMPDIR/GPU/sensitive refs) are deliberately not
        // part of the probe env — env check/preflight/refs use the same
        // declared-envvars policy.
        let probe_envvars = rule.envvars.clone();
        self.env_resolver
            .prepare_module_probe_async(env_spec, &probe_envvars)
            .await?;
        // Issue #1605: every label/error/hint/dispatch decision in this
        // function follows the backend the resolver actually selects, never
        // the legacy first-declared `kind()`.
        let selected_backend = self
            .env_resolver
            .selected_backend_or_offline_with_env(env_spec, &probe_envvars);
        let key = self
            .env_resolver
            .cache_key_with_env(env_spec, &probe_envvars);
        // Issue #1011: a persisted degraded marker means a previous run
        // re-solved this environment after a stale-lock fetch failure.
        // Every warm-cache fast path below skips setup entirely, so the
        // one-way disclosure must re-flip here — before any early return —
        // for every later run that touches the environment.
        if self.env_resolver.pixi_degraded_contains(&key) {
            tracing::warn!(
                rule = %rule.name,
                env = %key,
                "environment reproducibility: degraded — this pixi environment was re-solved \
                 from the manifest after a stale pixi.lock fetch failure; proceeding on the \
                 re-solved environment without re-validating the committed lock. Review the \
                 parked pixi.lock.new beside the manifest and commit it to restore reproducibility"
            );
            if let Some(ck) = &self.config.checkpoint {
                ck.lock().await.env_repro_degraded = true;
            }
        }
        // Issue #904: pixi/venv envs are store-managed — a content-addressed
        // machine-level store holds the materialized env once per key and the
        // in-tree path becomes a symlink into it. Everything below is
        // best-effort: a store failure falls back to the plain in-tree env.
        let store_kind = super::env_store::StoreKind::from_spec(env_spec);
        // In-tree base for the store-managed kinds: pixi specs stay
        // relative here (anchoring at the workflow root happens above only
        // when a `--workdir` override is active) — pass the setup cwd (the
        // workdir) so the in-tree probe resolves exactly where
        // `pixi install --manifest-path` / `python -m venv` materialize,
        // independent of the process cwd (#928).
        let store_base: Option<&std::path::Path> = match store_kind {
            Some(super::env_store::StoreKind::Pixi) | Some(super::env_store::StoreKind::Venv) => {
                Some(self.config.workdir.as_path())
            }
            _ => None,
        };
        if self.env_resolver.cache_is_ready(&key).await {
            // A cache HIT is a promise, not a proof: the env may have
            // vanished since it was recorded (box migration, manual rm,
            // disk cleanup — live: tx-ubuntu's ENOSPC env migration left
            // stale entries that surfaced as EnvironmentLocationNotFound
            // at rule time). Re-verify in place; a failed check
            // invalidates the entry and falls through to the setup path
            // below instead of failing the rule later.
            match self
                .env_resolver
                .verify_command_with_env(env_spec, &probe_envvars)
            {
                Ok(Some(verify)) => {
                    if self.env_verify(&verify).await {
                        return Ok(());
                    }
                    tracing::warn!(
                        rule = %rule.name,
                        env = %key,
                        "cached environment no longer exists; invalidating the cache entry and rebuilding"
                    );
                    self.env_resolver.cache_invalidate(&key).await;
                }
                // Backends without a filesystem env (system) or unverifiable
                // specs: nothing to check — keep the cache hit. Store-managed
                // backends (pixi/venv, verify = None) are the exception: a
                // dangling in-tree symlink (store dir removed by `env gc` of
                // a stale checkpoint or manual cleanup) would pass every
                // check here and fail at rule time, so probe the link.
                Ok(None) => {
                    if let Some(kind) = store_kind {
                        match self.env_store.in_tree_state(
                            kind,
                            &Self::store_spec(kind, env_spec),
                            store_base,
                        ) {
                            super::env_store::InTreeState::Fine => return Ok(()),
                            super::env_store::InTreeState::BrokenLink => {
                                tracing::warn!(
                                    rule = %rule.name,
                                    env = %key,
                                    "cached environment link is broken (target missing); \
                                     invalidating the cache entry and rebuilding"
                                );
                                self.env_resolver.cache_invalidate(&key).await;
                            }
                            // Env dir missing entirely: normally keep the
                            // cache hit, but a ready store copy can still
                            // satisfy it — fall through to the fast path
                            // below, which links it in.
                            super::env_store::InTreeState::Absent => {
                                let ready = self.env_store.is_enabled()
                                    && self
                                        .env_store
                                        .store_is_ready(&self.env_store.store_dir(kind, &key));
                                if !ready {
                                    return Ok(());
                                }
                            }
                        }
                    } else {
                        return Ok(());
                    }
                }
                Err(error) => {
                    // Issue #1656: a module-resolution failure is actionable
                    // (names the unresolvable modules) and must not fall
                    // through to a persisted ready cache hit below.
                    if matches!(
                        &error,
                        OxoFlowError::Environment { kind, .. } if kind == "modules"
                    ) {
                        return Err(error);
                    }
                    // Unparseable spec: let the setup path produce the
                    // proper error instead of failing here.
                }
            }
        }
        // Cold cache but the env may already exist (checkpoint wipe, a
        // previous run, an external `conda create`): verify it in place
        // instead of re-running the setup. The setup's fallback
        // `conda env update --prune` re-resolves every dependency — live:
        // tcasia's majiq==2.5 pip resolution failed on a flaky mirror even
        // though the env was fully installed.
        if let Ok(Some(verify)) = self
            .env_resolver
            .verify_command_with_env(env_spec, &probe_envvars)
            && self.env_verify(&verify).await
        {
            self.env_resolver.cache_mark_ready(&key).await;
            return Ok(());
        }
        // Issue #904 store fast path: with the store enabled and a ready
        // store dir for this key, some prior run already materialized the
        // env — link it in-tree and skip setup entirely. A link failure
        // falls through to normal setup (non-fatal; the store just misses
        // the dedup).
        if let Some(kind) = store_kind
            && self.env_store.is_enabled()
        {
            let store_dir = self.env_store.store_dir(kind, &key);
            if self.env_store.store_is_ready(&store_dir) {
                let spec_str = Self::store_spec(kind, env_spec);
                match self
                    .env_store
                    .link_in_tree(kind, &spec_str, store_base, &store_dir)
                {
                    Ok(()) => {
                        self.env_resolver.cache_mark_ready(&key).await;
                        self.record_env_store_ref(rule, kind, &key, &store_dir)
                            .await;
                        return Ok(());
                    }
                    Err(e) => {
                        tracing::warn!(
                            rule = %rule.name,
                            error = %e,
                            "env store link failed — falling back to in-tree setup"
                        );
                    }
                }
            }
        }
        // The new content key's store dir is not ready (the fast path above
        // returned otherwise), but the in-tree path may still be a symlink
        // into the OLD key's store dir — `python -m venv` / `pixi install`
        // would follow it and mutate that env, which then serves stale
        // packages under a fresh key (journey-power P2). A DANGLING link
        // must be detached as well: the store entry was deleted (`env gc`,
        // manual cleanup) and setup cannot create an env over an existing
        // directory entry (`python3 -m venv`: [Errno 17] File exists) — the
        // documented broken-link auto-rebuild broke exactly there (H1).
        // Detach the link so setup materializes a fresh in-tree env; re-home
        // then moves it under the new key. A failure is fatal here:
        // installing through the wrong env is silent corruption, not a
        // best-effort degradation.
        if let Some(kind) = store_kind
            && self.env_store.is_enabled()
        {
            let spec_str = Self::store_spec(kind, env_spec);
            if let Err(e) = self
                .env_store
                .detach_link_for_rebuild(kind, &spec_str, store_base, &key)
            {
                return Err(OxoFlowError::Environment {
                    kind: selected_backend.to_string(),
                    message: format!(
                        "failed to detach the stale or broken env-store symlink for \
                         '{spec_str}' before rebuilding (refusing to install through a link \
                         into a different content-key environment or through a dangling \
                         one): {e}"
                    ),
                });
            }
        }
        // Serialize setup per environment: concurrent rule instances sharing
        // an env (e.g. S1 + S2 instances of the same rule) used to run two
        // `conda env create` in parallel — the loser's transaction removes
        // the winner's just-installed packages (live evidence: rnaseq's
        // env history shows `+fq` followed by `-fq` 12s later, leaving an
        // empty env that the cache then marked ready).
        let setup_lock = self.env_resolver.setup_lock(&key);
        // Bounded wait with periodic diagnostics (issue #685): the in-process
        // mutex can be held for the full duration of another instance's env
        // setup (tens of minutes for a fresh solve). A silent wait is
        // indistinguishable from a lost scheduler wakeup, so log the env key
        // every 60 s and time out with an actionable error — same timeout
        // derivation as the cross-process EnvCreateLock (one env-var, one
        // default). Each loop iteration re-polls the lock, so a holder
        // releasing mid-interval is picked up on the next pass.
        let setup_timeout = super::env_create_lock::lock_timeout();
        let setup_deadline = tokio::time::Instant::now() + setup_timeout;
        let setup_started = tokio::time::Instant::now();
        let _setup_guard = loop {
            match tokio::time::timeout(SETUP_WAIT_LOG_INTERVAL, setup_lock.lock()).await {
                Ok(guard) => break guard,
                Err(_elapsed) => {
                    let now = tokio::time::Instant::now();
                    if now >= setup_deadline {
                        return Err(OxoFlowError::Environment {
                            kind: selected_backend.to_string(),
                            message: format!(
                                "in-process env setup lock for '{key}' was not released within \
                                 {}s; the holder task may be stuck — restart the run or raise \
                                 OXO_ENV_LOCK_TIMEOUT_SECS",
                                setup_timeout.as_secs()
                            ),
                        });
                    }
                    tracing::warn!(
                        env = %key,
                        waited_secs = (now - setup_started).as_secs(),
                        "waiting for in-process env setup lock (another task may be creating this environment)"
                    );
                }
            }
        };
        // Double-check: another task may have completed the setup while we
        // waited for the lock.
        if self.env_resolver.cache_is_ready(&key).await {
            return Ok(());
        }
        let setup_cmd = self
            .env_resolver
            .setup_command_with_env(env_spec, &probe_envvars)?;
        // Some packages' post-link scripts download data during
        // `conda env create` (bioconductor-genomeinfodbdata fetches its
        // annotation tarballs) — before the new env's own ca-certificates
        // bundle is linked, so their curls die with SSL 77 (live evidence:
        // clindet + enrichment region_enrichment_analysis envs). Export
        // the base conda CA bundle for the setup command when available.
        let kind = selected_backend;
        let setup_cmd = if kind == "conda" || kind == "mamba" {
            format!(
                "CB=\"$(dirname \"$(dirname \"$(command -v conda)\")\")/ssl/cacert.pem\"; \
                 [ -f \"$CB\" ] && export SSL_CERT_FILE=\"$CB\"; {setup_cmd}"
            )
        } else {
            setup_cmd
        };
        // Cross-process serialization, PER ENVIRONMENT: another run on this
        // machine creating the SAME env would corrupt the transaction
        // (rnaseq +fq/-fq live evidence); DIFFERENT envs are independent by
        // conda/pixi semantics and must not contend (the old global lock
        // let a 3.5h bioconductor solve stall every env setup). The wait
        // is bounded — a stuck holder fails fast with a diagnostic instead
        // of hanging the queue (OXO_ENV_LOCK_TIMEOUT_SECS to tune).
        let lock_key = key.clone();
        let cross_process_guard = tokio::task::spawn_blocking(move || {
            super::env_create_lock::EnvCreateLock::acquire(&lock_key)
        })
        .await;
        let cross_process_guard = match cross_process_guard {
            Ok(Ok(guard)) => guard,
            Ok(Err(e)) => {
                tracing::error!(error = %e, "env create lock acquisition failed");
                return Err(OxoFlowError::Environment {
                    kind: kind.to_string(),
                    message: format!("env create lock acquisition failed: {e}"),
                });
            }
            Err(join_err) => {
                tracing::warn!(error = %join_err, "env lock task join failed — env setup proceeds unlocked");
                None
            }
        };
        if cross_process_guard.is_none() {
            tracing::warn!(
                "env-create cross-process lock unavailable — env setup proceeds unlocked"
            );
        }
        // #524: kill_on_drop — when the abort path cancels this task, the
        // in-flight conda/pixi/venv setup is killed at drop instead of
        // outliving the EnvCreateLock guard (a relaunched run would
        // otherwise run a second `conda env create` against the same
        // prefix while the orphan is still installing — the exact
        // transaction corruption the lock exists to prevent).
        // Issue #1174 (RB-15): this SETUP spawn deliberately keeps the
        // engine's full ambient environment — an accepted risk, not an
        // oversight. The workflow-authored setup inputs (requirements file,
        // conda YAML) already execute arbitrary code as the operator
        // (sdist build backends, conda post-link scripts), so an env clear
        // would be cosmetic rather than a boundary; it would also break
        // legitimate proxy/mirror/CA configuration. See
        // `env_tooling_shell_command` and the environment-system reference.
        let mut setup = env_tooling_shell_command(&setup_cmd, &self.config.workdir);
        setup
            // H2: CAPTURE both streams. This child used to inherit the
            // terminal, so `wait_bounded`'s bounded collector saw nothing:
            // every failure became the empty `setup failed: ` while the real
            // cause reached only the terminal — never the error, the
            // checkpoint's `stderr_tail`, or `env_setup_hint`. Null stdin
            // keeps a tty-launched run from handing the terminal to the env
            // tool (same batch-tool contract as rule shells).
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Bounded capture, no timeout (H-3): a chatty env tool must not
        // buffer unbounded, but legit env creation legitimately runs for
        // many minutes — the env-create lock timeout governs the overall
        // wait, not a per-command deadline.
        let output = match setup.spawn() {
            Ok(child) => wait_bounded(child, None).await,
            Err(e) => Err(e),
        };

        match output {
            Ok(o) if o.status.is_some_and(|s| s.success()) => {
                // Setup reported success — but conda/mamba can exit 0 while
                // leaving a broken env behind (interrupted transactions on
                // loaded machines; live evidence: tx-ubuntu, where
                // `conda env update --prune` left an env with no bin/ and
                // exit code 0). Verify usability; on failure, tear the env
                // down and retry setup once before reporting an error.
                match self
                    .env_resolver
                    .verify_command_with_env(env_spec, &probe_envvars)?
                {
                    None => {
                        // Store-managed envs (verify = None): re-home the
                        // freshly materialized dir into the store, then link
                        // back. Failure = plain in-tree env (pre-#904 path).
                        self.rehome_store_managed_env(rule, env_spec, store_kind, store_base, &key)
                            .await;
                        self.env_resolver.cache_mark_ready(&key).await;
                        Ok(())
                    }
                    Some(verify) => {
                        let mut verified = Self::env_verify(self, &verify).await;
                        if !verified
                            && let Ok(Some(teardown)) = self
                                .env_resolver
                                .teardown_command_with_env(env_spec, &probe_envvars)
                        {
                            tracing::warn!(
                                rule = %rule.name,
                                "environment setup exited 0 but verification failed — tearing down and retrying once"
                            );
                            let mut teardown_cmd =
                                env_tooling_shell_command(&teardown, &self.config.workdir);
                            if let Ok(child) = teardown_cmd.spawn() {
                                let _ = wait_bounded(child, None).await;
                            }
                            let mut retry_cmd =
                                env_tooling_shell_command(&setup_cmd, &self.config.workdir);
                            if let Ok(child) = retry_cmd.spawn()
                                && let Ok(waited) = wait_bounded(child, None).await
                                && waited.status.is_some_and(|s| s.success())
                            {
                                verified = Self::env_verify(self, &verify).await;
                            }
                        }
                        if verified {
                            self.rehome_store_managed_env(
                                rule, env_spec, store_kind, store_base, &key,
                            )
                            .await;
                            self.env_resolver.cache_mark_ready(&key).await;
                            Ok(())
                        } else {
                            // The retry failed too. The first failed attempt
                            // was already torn down; the second broken env
                            // used to stay on disk while the error only spoke
                            // of "tearing down" (journey-power P4/P10).
                            // Remove it so the next run starts clean.
                            if let Ok(Some(teardown)) = self
                                .env_resolver
                                .teardown_command_with_env(env_spec, &probe_envvars)
                            {
                                tracing::warn!(
                                    rule = %rule.name,
                                    "environment verification failed after retry — \
                                     tearing down the broken environment"
                                );
                                // Same tooling-shell contract as every other
                                // setup/teardown spawn (#1174): full ambient
                                // environment, never the rule-shell allowlist.
                                let mut teardown_cmd =
                                    env_tooling_shell_command(&teardown, &self.config.workdir);
                                if let Ok(child) = teardown_cmd.spawn() {
                                    let _ = wait_bounded(child, None).await;
                                }
                            }
                            Err(OxoFlowError::Environment {
                                kind: selected_backend.to_string(),
                                message:
                                    "environment setup exited 0 but verification failed — the \
                                     environment is broken (a previous interrupted creation \
                                     may have left a partial prefix)"
                                        .to_string(),
                            })
                        }
                    }
                }
            }
            Ok(o) => {
                let stderr = o.stderr;
                // Issue #1011 P0: a stale committed pixi.lock (upstream build
                // vanished from the channel) is recoverable — re-solve from
                // the manifest with loud disclosure instead of failing the
                // run. --strict-envs skips the fallback and keeps the hard
                // failure below.
                if self
                    .try_pixi_stale_lock_recovery(
                        rule, env_spec, &key, &setup_cmd, &stderr, store_kind, store_base,
                    )
                    .await
                {
                    return Ok(());
                }
                let hint = if self.config.strict_envs
                    && selected_backend == "pixi"
                    && crate::executor::pixi_lock_fallback::is_stale_lock_fetch_failure(&stderr)
                {
                    Some(
                        "the committed pixi.lock pins a package build that no longer exists \
                         upstream (stale lock). --strict-envs disables the automatic re-solve, \
                         so the run fails here; refresh the lock by hand (delete pixi.lock, \
                         `pixi install`, commit the re-solved lock) or rerun without \
                         --strict-envs to use the graceful fallback"
                            .to_string(),
                    )
                } else {
                    Self::env_setup_hint(selected_backend, &stderr)
                };
                Err(OxoFlowError::Environment {
                    kind: selected_backend.to_string(),
                    message: if let Some(h) = hint {
                        format!("setup failed: {}\nHint: {}", stderr.trim(), h)
                    } else {
                        format!("setup failed: {}", stderr.trim())
                    },
                })
            }
            Err(e) => {
                let err_msg = e.to_string();
                let hint = Self::env_setup_hint(selected_backend, &err_msg);
                Err(OxoFlowError::Environment {
                    kind: selected_backend.to_string(),
                    message: if let Some(h) = hint {
                        format!("setup command failed: {}\nHint: {}", err_msg, h)
                    } else {
                        format!("setup command failed: {}", err_msg)
                    },
                })
            }
        }
    }

    /// Issue #1011 P0: attempt graceful recovery from a stale committed
    /// `pixi.lock` (an upstream channel removed a pinned package build).
    ///
    /// Fires only when all of these hold:
    ///
    /// - the failing backend is pixi
    /// - `--strict-envs` is off (GxP-style deployments keep the hard fail)
    /// - stderr matches the stale-lock fetch signature — a deterministic
    ///   solver conflict re-solves into the same conflict and must not
    ///   trigger this
    /// - a committed `pixi.lock` sits beside the manifest
    ///
    /// On success: parks the fresh solution in `pixi.lock.new`, warns loudly
    /// with the package-level diff, flips the one-way `env_repro_degraded`
    /// checkpoint disclosure, and mirrors the normal pixi success path
    /// (re-home + cache mark-ready). Returns `true` and the caller returns
    /// `Ok(())`. Any failure returns `false` so the caller surfaces the
    /// ORIGINAL setup error — the fallback must never mask the root cause.
    #[allow(clippy::too_many_arguments)] // mirrors the setup-failure call site's existing context bundle
    async fn try_pixi_stale_lock_recovery(
        &self,
        rule: &Rule,
        env_spec: &crate::rule::EnvironmentSpec,
        key: &str,
        setup_cmd: &str,
        stderr: &str,
        store_kind: Option<super::env_store::StoreKind>,
        store_base: Option<&std::path::Path>,
    ) -> bool {
        if self.config.strict_envs
            || self
                .env_resolver
                .selected_backend_or_offline_with_env(env_spec, &rule.envvars)
                != "pixi"
        {
            return false;
        }
        if !crate::executor::pixi_lock_fallback::is_stale_lock_fetch_failure(stderr) {
            return false;
        }
        // The lock lives beside the manifest (mirrors
        // PixiBackend::cache_key's derivation). Pixi specs stay relative at
        // this site when no --workdir override is active, and rule shells
        // run with cwd = workdir, so a relative spec anchors at the workdir
        // — the same base store_base uses; absolute specs pass through.
        let Some(manifest) = env_spec.pixi.as_deref().filter(|s| !s.is_empty()) else {
            return false;
        };
        let manifest_path = Path::new(manifest);
        let lock_path = if manifest_path.is_absolute() {
            manifest_path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("pixi.lock")
        } else {
            self.config
                .workdir
                .join(manifest_path.parent().unwrap_or_else(|| Path::new(".")))
                .join("pixi.lock")
        };
        if !lock_path.is_file() {
            tracing::debug!(
                rule = %rule.name,
                lock = %lock_path.display(),
                "pixi setup failed with a stale-lock signature but no committed pixi.lock exists beside the manifest — no fallback to attempt"
            );
            return false;
        }
        let Ok(old_lock) = std::fs::read_to_string(&lock_path) else {
            tracing::warn!(
                rule = %rule.name,
                lock = %lock_path.display(),
                "stale pixi.lock suspected but it could not be read for diffing — surfacing the original setup failure"
            );
            return false;
        };

        // Re-run the exact setup command the executor already built (same
        // Command shape as the primary attempt, #524 kill_on_drop included)
        // so the re-solve exercises the identical pixi invocation.
        let reinstall = || async {
            let mut cmd = env_tooling_shell_command(setup_cmd, &self.config.workdir);
            match cmd.output().await {
                Ok(o) if o.status.success() => Ok(()),
                Ok(o) => Err(String::from_utf8_lossy(&o.stderr).into_owned()),
                Err(e) => Err(e.to_string()),
            }
        };
        match crate::executor::pixi_lock_fallback::re_solve_in_place(&lock_path, reinstall).await {
            Ok(fresh) => {
                let diff =
                    crate::executor::pixi_lock_fallback::package_diff(&old_lock, &fresh.content);
                tracing::warn!(
                    rule = %rule.name,
                    env = %key,
                    manifest = %manifest,
                    "STALE pixi.lock: the committed lock pinned package build(s) no longer \
                     present upstream — re-solved from the manifest and parked the fresh \
                     solution in {} for review; the committed lock was restored byte-identical, \
                     so this run proceeded on a re-solved environment (environment \
                     reproducibility: degraded). Adopt by replacing pixi.lock with the \
                     side-car and committing.\n{}",
                    crate::executor::pixi_lock_fallback::NEW_LOCK_NAME,
                    crate::executor::pixi_lock_fallback::format_package_diff(&diff)
                );
                // P1 disclosure: one-way flag persisted in the checkpoint so
                // report layers can disclose the degraded reproducibility.
                if let Some(ck) = &self.config.checkpoint {
                    ck.lock().await.env_repro_degraded = true;
                }
                // Mirror the normal pixi success path: re-home into the
                // shared store (best-effort), then mark the cache entry
                // ready — the committed-lock restore kept the cache key
                // (which folds in the lock content) stable.
                self.rehome_store_managed_env(rule, env_spec, store_kind, store_base, key)
                    .await;
                self.env_resolver.cache_mark_ready(key).await;
                // Rule execution wraps with `pixi run --as-is` from here on:
                // the committed lock was restored byte-identical, so the
                // default wrap would re-validate it and fail on the vanished
                // upstream build (issue #1011).
                self.env_resolver.pixi_mark_degraded(key);
                true
            }
            Err(e) => {
                tracing::warn!(
                    rule = %rule.name,
                    error = %e,
                    "stale pixi.lock fallback did not succeed — surfacing the original setup failure"
                );
                false
            }
        }
    }

    /// Run an environment verification command (success = usable env).
    async fn env_verify(&self, verify: &str) -> bool {
        let mut cmd = env_tooling_shell_command(verify, &self.config.workdir);
        // Bounded capture (H-3): verification output is never buffered
        // unbounded. No timeout — the caller's overall env-wait budget
        // governs.
        match cmd.spawn() {
            Ok(child) => wait_bounded(child, None)
                .await
                .is_ok_and(|waited| waited.status.is_some_and(|s| s.success())),
            Err(_) => false,
        }
    }

    /// Spec string the store operations should use for `kind`.
    ///
    /// Pixi stores the manifest path (the `.pixi` dir derives from it);
    /// venv stores the target dir itself.
    fn store_spec(
        kind: super::env_store::StoreKind,
        env_spec: &crate::rule::EnvironmentSpec,
    ) -> String {
        match kind {
            super::env_store::StoreKind::Pixi => env_spec.pixi.clone().unwrap_or_default(),
            super::env_store::StoreKind::Venv => env_spec.venv.clone().unwrap_or_default(),
        }
    }

    /// Issue #904: after a successful setup, move the materialized in-tree
    /// env into the shared store and symlink back. Best-effort — any failure
    /// just keeps the plain in-tree env (the store misses the dedup).
    async fn rehome_store_managed_env(
        &self,
        rule: &Rule,
        env_spec: &crate::rule::EnvironmentSpec,
        store_kind: Option<super::env_store::StoreKind>,
        store_base: Option<&std::path::Path>,
        key: &str,
    ) {
        let Some(kind) = store_kind else {
            return;
        };
        // Disabled store (OXO_FLOW_ENV_STORE unset): the sentinel has an
        // empty root, so re-homing would rename the freshly built env onto
        // a relative path resolved against the process CWD and leave a
        // dangling in-tree symlink. Store-managed kinds keep their plain
        // in-tree env, byte-for-byte like pre-#904.
        if !self.env_store.is_enabled() {
            return;
        }
        let spec_str = Self::store_spec(kind, env_spec);
        let result =
            super::env_store::rehome_into_store(&self.env_store, kind, &spec_str, store_base, key);
        match result {
            Ok(record) => {
                // Insert under the CURRENT checkpoint map (never
                // take + wholesale write-back: that races any concurrent
                // record_env_store_ref on another rule task and drops its
                // reference). Recorded before cache_mark_ready so `env gc`
                // can see the reference even if the process dies right
                // after linking.
                if let Some(ck) = &self.config.checkpoint {
                    ck.lock()
                        .await
                        .env_store_refs
                        .insert(rule.name.clone(), record);
                }
                tracing::debug!(rule = %rule.name, "environment re-homed into the shared env store");
            }
            Err(e) => {
                tracing::warn!(
                    rule = %rule.name,
                    error = %e,
                    "env store re-home failed — keeping the plain in-tree environment"
                );
            }
        }
    }

    /// Record a store reference for `rule` after linking a ready store dir
    /// in-tree (fast path). Best-effort: no checkpoint = nothing to update.
    async fn record_env_store_ref(
        &self,
        rule: &Rule,
        kind: super::env_store::StoreKind,
        key: &str,
        store_dir: &std::path::Path,
    ) {
        if let Some(ck) = &self.config.checkpoint {
            let record = super::env_store::EnvStoreRecord {
                store_dir: store_dir
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                kind: kind.prefix().to_string(),
                cache_key: key.to_string(),
            };
            ck.lock()
                .await
                .env_store_refs
                .insert(rule.name.clone(), record);
        }
    }

    /// Render a rule's command through its environment wrapper.
    ///
    /// A wrapping failure is a hard rule failure when the rule declares an
    /// environment: falling back to the bare command silently runs the tool
    /// from PATH instead of the declared environment (a
    /// `conda = "bioconda::bwa=0.7.17"` spec — the form the AI prompt
    /// mandates — cannot derive an env name, so the rule ran whatever `bwa`
    /// PATH offered; audit finding). A rule that declares no environment has
    /// nothing to wrap and keeps the plain command.
    fn resolve_command(
        &self,
        command: &str,
        mount_source: &str,
        rule: &Rule,
        scratch_dir: Option<&Path>,
    ) -> Result<String> {
        // Container backends use the declared memory as their cgroup limit.
        // Cap it at the PHYSICAL RAM (or the explicit --max-memory override):
        // a cgroup above physical RAM lets a tool allocate past what the
        // kernel has and the OOM killer then shoots the container (live:
        // nanoplot exit 137 under a 9.7G RAM+swap cgroup on a 3.7G box).
        // Swap counts for the SCHEDULING pool, not for container limits.
        // cgroup-aware tools (cellranger, picard, STAR) still see an honest
        // limit. Live: eager's MarkDuplicates got --memory 4096M on a
        // 3723MB machine.
        let mut resources = rule.resources.clone();
        // Issue #855: the ceiling must also honor a cgroup memory.max —
        // inside a systemd slice capped at 512G, a container cgroup above
        // that still gets OOM-killed even though the host shows 1007G.
        let container_ceiling_mb = self
            .config
            .max_memory_mb
            .unwrap_or_else(|| clamp_to_cgroup_limit(detect_total_memory_mb(), true))
            .min(self.config.memory_cap_mb.unwrap_or(u64::MAX));
        if let Some(declared) = resources
            .memory
            .as_deref()
            .and_then(crate::scheduler::parse_memory_mb)
            && declared > container_ceiling_mb
        {
            // Loud, not silent (issue #136 LOW): the clamp keeps the run
            // alive but a tool that genuinely needs the declared amount
            // will OOM inside the cgroup — the operator must see why.
            tracing::warn!(
                rule = %rule.name,
                declared_memory_mb = declared,
                ceiling_memory_mb = container_ceiling_mb,
                "rule declares more memory than the machine provides — clamping the container --memory limit (OOM risk if the tool actually needs the declared amount)"
            );
            resources.memory = Some(format!("{container_ceiling_mb}M"));
        }
        // Issue #427: wrap with the same workflow-anchored spec the setup
        // path used — wrap_command probes the spec relative to the
        // execution cwd, so a relative `conda = "envs/x.yaml"` must be
        // made valid from workdir before hashing/wrapping.
        let resolved_env = rule
            .environment
            .resolve_relative_paths(self.config.workflow_root.as_deref());
        // Issue #1177: `command` may already be the ROUTED text (sensitive
        // values replaced by `${OXO_FLOW_SENSITIVE_<n>}` references), so the
        // container backend's automatic host-path discovery must read the
        // PRE-routing `mount_source` — scanning the routed text silently
        // dropped the bind mount of a path-valued secret and the rule then
        // failed with a missing file inside the container. A mount whose
        // path IS a sensitive value is rendered through its variable, so the
        // literal never re-enters the wrapper string / child argv. Other
        // backends ignore the list.
        let selected_backend = self
            .env_resolver
            .selected_backend_or_offline_with_env(&resolved_env, &rule.envvars);
        let external_mounts = if selected_backend == "docker" {
            Some(external_bind_mounts_for(
                mount_source,
                &self.config.workdir,
                &sensitive_bindings(&self.config.sensitive_values),
            ))
        } else {
            None
        };
        let wrapped = match self.env_resolver.wrap_command_with_external_mounts_env(
            command,
            &resolved_env,
            &rule.envvars,
            Some(&resources),
            &self.config.workdir,
            external_mounts.as_deref(),
        ) {
            Ok(wrapped) => Ok(match scratch_dir {
                Some(scratch) => fixup_container_wrapper(
                    &wrapped,
                    selected_backend,
                    &self.config.workdir,
                    scratch,
                ),
                None => wrapped,
            }),
            Err(e) if rule.environment.is_empty() => {
                tracing::warn!(
                    rule = %rule.name,
                    error = %e,
                    "environment wrapping failed — running the unwrapped command (no environment declared)"
                );
                Ok(command.to_string())
            }
            Err(e) => Err(OxoFlowError::Environment {
                kind: selected_backend.to_string(),
                message: format!(
                    "rule '{}' declares environment '{}' but the wrapper could not be built \
                     (refusing to run the tool from PATH instead): {e}",
                    rule.name, selected_backend
                ),
            }),
        }?;

        if rule.resources.numa_pin || rule.resources.numa_node.is_some() {
            let topo = self
                .config
                .hardware_topology
                .clone()
                .unwrap_or_else(crate::hardware::HardwareTopology::discover);
            let node = rule.resources.numa_node.unwrap_or_else(|| {
                let mem_mb = rule
                    .resources
                    .memory
                    .as_deref()
                    .and_then(crate::scheduler::parse_memory_mb);
                topo.select_node_for_job(mem_mb).unwrap_or(0)
            });
            // Which node a memory-bound rule pins to is otherwise
            // invisible in the logs.
            tracing::debug!(
                rule = %rule.name,
                numa_node = node,
                "command wrapped with numactl"
            );
            Ok(topo.wrap_command_with_numa(&wrapped, node))
        } else {
            Ok(wrapped)
        }
    }

    /// Issue #1011: the execution command is wrapped ~200 lines BEFORE
    /// `ensure_environment_ready` runs (the wrap feeds validation, the
    /// content-cache identity, and the audit record). The stale-lock
    /// fallback marks the environment degraded only at setup time, so the
    /// wrap built earlier still carries the plain `pixi run` — which would
    /// re-validate the restored committed lock and fail the rule on the
    /// vanished upstream build (live-caught on the E2E rig's run 1). When
    /// the rule's environment is degraded, re-resolve the command so the
    /// rule executes with `pixi run --as-is`. Environments marked degraded
    /// before the wrap (persisted marker from an earlier run) re-resolve to
    /// the identical `--as-is` string, so this is a cheap no-op for them.
    fn rewrap_if_pixi_degraded(
        &self,
        base_cmd: &str,
        mount_source: &str,
        rule: &Rule,
        scratch_dir: Option<&Path>,
    ) -> Result<Option<String>> {
        let resolved_env = rule
            .environment
            .resolve_relative_paths(self.config.workflow_root.as_deref());
        if resolved_env.is_empty()
            || !self.env_resolver.pixi_degraded_contains(
                &self
                    .env_resolver
                    .cache_key_with_env(&resolved_env, &rule.envvars),
            )
        {
            return Ok(None);
        }
        tracing::warn!(
            rule = %rule.name,
            "environment is degraded (stale pixi.lock fallback) — executing with \
             'pixi run --as-is' so the restored committed lock is not re-validated"
        );
        Ok(Some(self.resolve_command(
            base_cmd,
            mount_source,
            rule,
            scratch_dir,
        )?))
    }

    /// Wait until the resource pool can accommodate the rule, then reserve
    /// atomically.  Rules that can never fit in the total pool capacity fail
    /// fast instead of waiting forever.
    pub(crate) async fn check_resources(&self, rule: &Rule) -> Result<()> {
        let required_threads = rule.effective_threads();
        let required_memory = rule
            .effective_memory()
            .and_then(crate::scheduler::parse_memory_mb)
            .unwrap_or(0);

        // Requests beyond the machine's total capacity are clamped for pool
        // accounting: the declared value is the tool's upper bound (often an
        // upstream HPC label copied verbatim by a port), not a hard scheduling
        // requirement. An over-capacity rule reserves the whole pool and
        // therefore runs alone.
        if required_threads > self.system_threads {
            tracing::warn!(
                rule = %rule.name,
                required_threads,
                available_threads = self.system_threads,
                "rule requests more threads than the machine provides — clamping the pool reservation (the rule will run alone)"
            );
        }
        if required_memory > self.system_memory_mb {
            tracing::warn!(
                rule = %rule.name,
                required_memory_mb = required_memory,
                available_memory_mb = self.system_memory_mb,
                "rule requests more memory than the machine provides — clamping the pool reservation (the rule will run alone)"
            );
        }
        // GPU capacity (issue #1486 D1): an over-capacity rule keeps its
        // declaration (tools still see it) but reserves the whole pool, so it
        // runs alone — same disclosure as threads/memory.
        let required_gpus = rule.resources.requested_gpu_count();
        if let Some(gpu_capacity) = self.config.max_gpus.filter(|capacity| *capacity > 0)
            && required_gpus > gpu_capacity
        {
            tracing::warn!(
                rule = %rule.name,
                required_gpus,
                gpu_capacity,
                "rule requests more GPUs than the local capacity provides — clamping the pool reservation (the rule will run alone)"
            );
        }

        // Fast-fail: a group requirement above the declared capacity (or an
        // undeclared group) can never be satisfied — the wait loop below
        // would otherwise hang forever. Group capacities are explicit user
        // declarations, so mismatches stay hard errors.
        for (group_name, &required) in &rule.resources.groups {
            let available = self
                .config
                .resource_groups
                .get(group_name)
                .copied()
                .unwrap_or(0);
            if required > available {
                return Err(OxoFlowError::ResourceGroupExhausted {
                    rule: rule.name.clone(),
                    group: group_name.clone(),
                    required,
                    available,
                });
            }

            // Wait-policy gate (issue #1346): `wait = "fail"` asks for
            // fail-fast. The requirement fits the declared capacity (checked
            // above), so this is contention, not impossibility: if the group
            // is currently short of the request, error out now instead of
            // parking in the wait loop below. The default `Queue` policy
            // skips this branch and blocks exactly as before.
            if matches!(
                self.config
                    .resource_group_wait
                    .get(group_name)
                    .copied()
                    .unwrap_or(WaitPolicy::Queue),
                WaitPolicy::Fail
            ) {
                let free = self
                    .resource_pool
                    .lock()
                    .await
                    .groups
                    .get(group_name)
                    .copied()
                    .unwrap_or(0);
                if free < required {
                    return Err(OxoFlowError::ResourceGroupBusy {
                        rule: rule.name.clone(),
                        group: group_name.clone(),
                        required,
                        available: free,
                    });
                }
            }
        }

        // Wait diagnostics (issue #123): a rule parked here is invisible
        // from the outside — it has printed "Running" but spawned nothing.
        // Emit a throttled warning (every `wait_report_interval`, 60s by
        // default) naming what the rule needs and WHO holds it, so
        // priority-inversion starvation (live: auto-sra dumps starved by
        // merges sharing the limit_merge group) is diagnosable from the log
        // instead of hanging silently.
        let wait_started = std::time::Instant::now();
        let mut last_report = wait_started;
        loop {
            // Lost-wakeup guard (issue #136): register the wakeup future
            // BEFORE the acquisition check. `notify_waiters()` wakes only
            // waiters that are already registered and stores nothing, so a
            // waiter that registered only at park time could miss a release
            // that lands between its failed check and its park — and if that
            // was the last release, sleep forever. Registering first closes
            // the window: a release after this point wakes this waiter; a
            // release before it is visible to the check below (or was caught
            // by the previous cycle's registration).
            let notified = self.resource_notify.notified();
            let mut notified = std::pin::pin!(notified);
            let waker = std::task::Waker::noop();
            let _ = notified
                .as_mut()
                .poll(&mut std::task::Context::from_waker(waker));
            {
                let mut pool = self.resource_pool.lock().await;
                // FIFO-gated acquisition (issue #123 100% guarantee): the
                // pool serves waiters strictly in arrival order, so a senior
                // waiter can never be leapfrogged by fresh arrivals.
                if pool.try_acquire_fair(rule, self.system_threads, self.system_memory_mb) {
                    let waited = wait_started.elapsed().as_secs();
                    if waited >= self.wait_report_interval.as_secs() {
                        tracing::info!(
                            rule = %rule.name,
                            waited_secs = waited,
                            "resource wait resolved"
                        );
                    }
                    return Ok(());
                }
                if last_report.elapsed() >= self.wait_report_interval {
                    tracing::warn!(
                        rule = %rule.name,
                        waited_secs = wait_started.elapsed().as_secs(),
                        "waiting for resources: {}",
                        pool.blockage_report(rule, self.system_threads, self.system_memory_mb)
                    );
                    last_report = std::time::Instant::now();
                }
            }
            // Resources busy — wait for a release notification. The future
            // was already registered above, so this park cannot miss a
            // release that happened between the check and the park.
            notified.await;
        }
    }

    /// Clears the pool's waiter queue (issue #131): the CLI abort path calls
    /// this before cancelling in-flight tasks, so cancelled waiters' entries
    /// cannot hold the FIFO line hostage. Live waiters re-register on their
    /// next acquisition attempt.
    pub async fn clear_resource_waiters(&self) {
        self.resource_pool.lock().await.clear_waiters();
    }

    /// Snapshot of the pool's FIFO waiter queue in arrival order (issue
    /// #847): the run loop's spawn watchdog uses it to tell a benign
    /// queued resource wait — which the scheduler already narrates with
    /// throttled blockage WARNs — apart from a genuine no-child wedge.
    pub async fn resource_waiters(&self) -> Vec<String> {
        self.resource_pool
            .lock()
            .await
            .waiters
            .iter()
            .cloned()
            .collect()
    }

    /// Release a dispatched rule's resource reservation, if any (issue
    /// #872 watchdog requeue). The pool gates on membership — a rule that
    /// holds no reservation (never reserved, or already released by the
    /// internal completion path) is a no-op that credits nothing, so an
    /// external release can never phantom-credit free capacity. Wakes pool
    /// waiters afterwards: released capacity may satisfy multiple rules.
    pub async fn release_resources(&self, rule: &Rule) {
        let max_threads = self.system_threads;
        let max_memory_mb = self.system_memory_mb;
        let mut pool = self.resource_pool.lock().await;
        pool.release(
            rule,
            max_threads,
            max_memory_mb,
            &self.config.resource_groups,
        );
        drop(pool);
        // Wake all waiters — released capacity may satisfy multiple rules.
        self.resource_notify.notify_waiters();
    }

    fn get_timeout(&self, rule: &Rule) -> Option<std::time::Duration> {
        if let Some(ref time_limit) = rule.resources.time_limit {
            // The shared walltime parser (#737): the same string means the
            // same thing here as on every cluster backend. An unparseable
            // value used to fall through to the global timeout with no
            // hint the rule's own limit was discarded.
            match crate::rule::parse_walltime_secs(time_limit) {
                Some(secs) => return Some(std::time::Duration::from_secs(secs)),
                None => tracing::warn!(
                    rule = %rule.name,
                    time_limit = %time_limit,
                    "unparseable rule time_limit — using the global timeout instead \
                     (accepted: 90s, 30m, 24h, 2d, 01:00:00, 1-06:00:00)"
                ),
            }
        }
        self.config.timeout
    }

    /// Build the per-instance scratch directory path for a scratch rule.
    ///
    /// The name combines a sanitized rule name with a millisecond timestamp
    /// and a process-local counter so parallel instances of the same rule
    /// never collide. The directory itself is created only right before the
    /// command spawns — pre-flight failures must not leak empty dirs.
    fn scratch_dir_for(&self, rule: &Rule) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let subpath = format!("{}-{millis}-{n}", sanitize_dir_component(&rule.name));

        if let Some(ref ladder) = self.config.storage_tiers {
            let required_mb = rule
                .resources
                .disk
                .as_deref()
                .and_then(crate::scheduler::parse_memory_mb)
                .unwrap_or(DEFAULT_SCRATCH_REQUIRED_MB);
            let allow_ram = required_mb <= MAX_RAM_SCRATCH_MB;
            if let Some((tier, tier_root)) = ladder.select_tier_for_scratch(required_mb, allow_ram)
            {
                // The tier a rule runs on (RAM disk vs NVMe vs shared FS)
                // is otherwise invisible — say it once per selection.
                tracing::debug!(
                    rule = %rule.name,
                    tier = tier.as_str(),
                    scratch_root = %tier_root.display(),
                    required_mb,
                    "scratch allocated on storage tier"
                );
                return tier_root.join(".oxo-flow-scratch").join(subpath);
            }
        }

        self.config
            .workdir
            .join(".oxo-flow")
            .join("scratch")
            .join(subpath)
    }

    /// Move every declared output that was produced inside the scratch
    /// directory back to its declared location in the main workdir.
    ///
    /// Outputs that never appeared in the scratch (e.g. a tool wrote an
    /// absolute path directly) are left where they are — validation runs
    /// against the main workdir either way.
    async fn move_scratch_outputs(
        &self,
        rule: &Rule,
        scratch_dir: &Path,
        wildcard_values: &HashMap<String, String>,
    ) -> Result<()> {
        for output in rule.output.to_vec() {
            let expanded = super::checkpoint::expand_config_in_path(&output, wildcard_values);
            // Unresolved wildcards have no single declared location and
            // validation skips them too — leave them in scratch.
            if crate::wildcard::has_wildcards(&expanded) {
                continue;
            }
            let src = scratch_dir.join(&expanded);
            if !src.exists() {
                continue;
            }
            let dest = self.config.workdir.join(&expanded);
            // Parent directories mirror the pre-execution creation logic.
            if let Some(parent) = dest.parent()
                && !parent.as_os_str().is_empty()
                && !parent.exists()
            {
                create_rule_dir(parent, rule, "output")?;
            }
            move_path(&src, &dest)
                .await
                .map_err(|e| OxoFlowError::Execution {
                    rule: rule.name.clone(),
                    message: format!(
                        "failed to move scratch output '{expanded}' back to the workdir: {e}"
                    ),
                })?;
            tracing::debug!(rule = %rule.name, output = %expanded, "moved scratch output to workdir");
        }
        Ok(())
    }

    pub async fn execute_rule(
        &self,
        rule: &Rule,
        wildcard_values: &HashMap<String, String>,
    ) -> Result<JobRecord> {
        self.execute_rule_with_config(rule, wildcard_values, &HashMap::new())
            .await
    }

    /// Fold one handle's sampled CPU seconds into the running total:
    /// values are summed per attempt, and `None` contributions (the
    /// sampler never observed the process) leave the total untouched.
    fn fold_cpu_seconds(total: Option<f64>, handle: &super::rss::RssHandle) -> Option<f64> {
        match (total, handle.cpu_seconds()) {
            (Some(a), Some(b)) => Some(a + b),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    /// Fold one handle's sampled CPU, peak RSS, and disk I/O into the running
    /// per-rule accumulators. A handle that never observed its child leaves
    /// every accumulator untouched (unknown stays unknown).
    fn fold_handle(
        handle: &super::rss::RssHandle,
        cpu_seconds: &mut Option<f64>,
        peak_bytes: &mut u64,
        io_read_bytes: &mut Option<u64>,
        io_write_bytes: &mut Option<u64>,
    ) {
        *cpu_seconds = Self::fold_cpu_seconds(*cpu_seconds, handle);
        if let Some((read, write)) = handle.io_bytes() {
            *io_read_bytes = Some(io_read_bytes.map_or(read, |total| total.saturating_add(read)));
            *io_write_bytes =
                Some(io_write_bytes.map_or(write, |total| total.saturating_add(write)));
        }
        *peak_bytes = (*peak_bytes).max(handle.peak_bytes());
    }

    /// Execute a single rule with typed config values for condition
    /// evaluation.
    ///
    /// `config` should be the original `WorkflowConfig.config` map (preserving
    /// TOML types). When provided, `when` conditions use typed comparisons
    /// (e.g., `config.min_qual >= 20` for integers). When empty, falls back to
    /// string-only comparisons from `wildcard_values` (backward compatible).
    pub async fn execute_rule_with_config(
        &self,
        rule: &Rule,
        wildcard_values: &HashMap<String, String>,
        config: &HashMap<String, toml::Value>,
    ) -> Result<JobRecord> {
        self.execute_rule_with_bindings(rule, wildcard_values, config, &HashMap::new())
            .await
    }

    /// Execute a single rule with EXPLICIT per-instance wildcard bindings
    /// (issue #276): the caller (CLI/web run loop) hands over the expansion
    /// combo the instance came from — sample names, `[[values]]` entries,
    /// pair metadata. These are the values external input (samplesheets,
    /// discovered filenames) can carry, so the substitution floor checks
    /// the rendered command against them. Callers without fan-out pass an
    /// empty map (via [`Self::execute_rule_with_config`]).
    pub async fn execute_rule_with_bindings(
        &self,
        rule: &Rule,
        wildcard_values: &HashMap<String, String>,
        config: &HashMap<String, toml::Value>,
        instance_bindings: &HashMap<String, String>,
    ) -> Result<JobRecord> {
        // Merge the instance bindings into the value map the guards see:
        // `validate_wildcard_injection` applies the charset layer + floor
        // to bare (non-`config.`) keys, and the rendered-command check
        // needs the raw values to detect spliced substitutions.
        let mut merged = wildcard_values.clone();
        for (key, value) in instance_bindings {
            merged.insert(key.clone(), value.clone());
        }
        self.execute_rule_inner(rule, &merged, config).await
    }

    async fn execute_rule_inner(
        &self,
        rule: &Rule,
        wildcard_values: &HashMap<String, String>,
        config: &HashMap<String, toml::Value>,
    ) -> Result<JobRecord> {
        // Covers every return path of this function: whatever the rule's
        // outcome, once we leave here it no longer has an in-flight child
        // (issue #131).
        let _pid_guard = ActivePidGuard {
            registry: Arc::clone(&self.active_pids),
            rule: rule.name.clone(),
        };
        let timeout = self.get_timeout(rule);

        let mut record = JobRecord {
            selected_backend: (!rule.environment.is_empty()).then(|| {
                self.env_resolver
                    .selected_backend_or_offline_with_env(&rule.environment, &rule.envvars)
                    .to_string()
            }),
            resources: None,
            signal: None,
            rule: rule.name.clone(),
            status: JobStatus::Running,
            // Execution start is stamped only after resource acquisition
            // (below); until then the attempt is merely enqueued, so
            // `duration_ms` never counts queue wait (issue #850).
            enqueued_at: Some(Utc::now()),
            started_at: None,
            finished_at: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: rule_report_caption(rule, &self.config.workdir),
        };

        // Condition evaluation happens before any remote staging so a rule
        // whose `when` is false never triggers downloads.
        if let Some(ref condition) = rule.when {
            // `wildcard.<key>` predicates resolve against the same
            // wildcard_values map the caller rendered this rule with.
            // Expansion-time per-instance filtering bakes each kept
            // instance's bindings into its `when`, so an unbound key here
            // genuinely cannot be met (false — rule skipped), never a
            // kept instance's veto.
            //
            // The workdir-aware entry (issue #282) lets runtime file
            // functions (`reads_count` / `wc_lines` / `file_size` /
            // `regex_extract`) resolve
            // relative paths against the run's workdir and decide on real
            // file contents; missing files fail closed here instead of
            // deferring like they do at plan time.
            //
            // Those functions do full-file (and gunzip) I/O, so the
            // evaluation runs on the blocking pool: this is the async
            // executor path, and a `when` over a multi-GB gzip would
            // otherwise park a tokio worker for the whole read (audit
            // finding). The shared helper also merges typed config with
            // `config.*` bindings exactly as the cluster driver's
            // dispatch-time gate does (issue #1627).
            let eval_result = {
                let condition = condition.clone();
                let typed_config = config.clone();
                let wildcard_values = wildcard_values.clone();
                let workdir = self.config.workdir.clone();
                let base_dir = self.config.base_dir.clone();
                tokio::task::spawn_blocking(move || {
                    evaluate_condition_at_execution(
                        &condition,
                        &typed_config,
                        &wildcard_values,
                        &workdir,
                        base_dir.as_deref(),
                    )
                })
                .await
            };
            // Issue #374: an evaluation *failure* must never masquerade as a
            // "condition evaluated to false" skip. Two distinct cases:
            // - Cancelled task (JoinError on abort — e.g. a sibling rule's
            //   failure triggered `abort_all()`): this rule was interrupted,
            //   not skipped. Record Cancelled with an honest reason and do
            //   NOT persist a when-verdict (the gate was never evaluated;
            //   checkpoint pollution would suppress it on replay).
            // - Panicked evaluator: engine fault — surface as Failed like a
            //   panicked task would be. Also no verdict to persist.
            let verdict = match eval_result {
                Ok(v) => v,
                Err(join_err) if join_err.is_cancelled() => {
                    tracing::warn!(
                        rule = %rule.name,
                        error = %join_err,
                        "when-condition evaluation was interrupted by the run abort \
                         — the rule is cancelled (not skipped; no gate verdict recorded)"
                    );
                    record.status = JobStatus::Cancelled;
                    record.skip_reason =
                        Some("when-condition evaluation interrupted by run abort".to_string());
                    record.finished_at = Some(Utc::now());
                    return Ok(record);
                }
                Err(join_err) => {
                    tracing::error!(
                        rule = %rule.name,
                        error = %join_err,
                        "when-condition evaluation task panicked — treating the rule as failed"
                    );
                    record.status = JobStatus::Failed;
                    record.skip_reason = None;
                    record.stderr = Some(format!(
                        "when-condition evaluation task panicked: {join_err}"
                    ));
                    record.exit_code = Some(-1);
                    record.finished_at = Some(Utc::now());
                    return Ok(record);
                }
            };
            if !verdict {
                record.status = JobStatus::Skipped;
                record.skip_reason = Some(SKIP_REASON_CONDITION_FALSE.to_string());
                record.finished_at = Some(Utc::now());
                // Issue #282: persist the runtime verdict so config-change
                // replay compares real gates (real-vs-real) instead of the
                // plan-time deferral. Dry runs must not pollute the
                // checkpoint — they decide nothing (the gate here runs
                // before the dry-run return below).
                if !self.config.dry_run
                    && let Some(ck) = &self.config.checkpoint
                {
                    // Issue #690: a when-false verdict means the rule did
                    // not fail — drop any stale failed_rules entry from an
                    // earlier real failure, the same way mark_completed
                    // mirrors its insert, so status consumers never see a
                    // gated-off rule as ✗ Failed.
                    // Issue #747: also drop the spawn-time running mark
                    // (run.rs persists it for every submitted rule before
                    // this gate runs) — a terminal skip must not leave the
                    // rule in `running`, or the web status poll renders a
                    // phantom Running node for a rule that never executed.
                    let mut ck = ck.lock().await;
                    ck.when_verdicts.insert(rule.name.clone(), false);
                    ck.failed_rules.remove(&rule.name);
                    ck.resolve_unsettled_skip(&rule.name, "condition evaluated to false");
                }
                return Ok(record);
            }
            // Verdict true: record it too, so a later threshold change that
            // flips this gate invalidates the completed output (issue #282).
            if !self.config.dry_run
                && let Some(ck) = &self.config.checkpoint
            {
                ck.lock()
                    .await
                    .when_verdicts
                    .insert(rule.name.clone(), true);
            }
        }

        // Dry runs stay read-only: no staging, no downloads.
        if self.config.dry_run {
            record.status = JobStatus::Skipped;
            record.finished_at = Some(Utc::now());
            return Ok(record);
        }

        // Stage remote inputs and redirect remote outputs to local
        // upload-stage paths (issue #80 item 2). The substitution lives on
        // a copy of the rule — `config.rules` is never mutated and
        // checkpoints keep recording the original remote URIs.
        let (rule, uploads, mut stream_guards) = match super::staging::stage_remote_io(
            rule,
            &self.config.workdir,
            wildcard_values,
            &self.config.storage_resolver,
        )
        .await
        {
            Ok(Some(prep)) => {
                if prep.missing_optional_input && rule.optional.is_optional() {
                    record.status = JobStatus::Skipped;
                    record.skip_reason = Some("optional inputs missing".to_string());
                    record.finished_at = Some(Utc::now());
                    return Ok(record);
                }
                (prep.rule, prep.uploads, prep.stream_guards)
            }
            Ok(None) => (rule.clone(), Vec::new(), Vec::new()),
            Err(e) => {
                record.status = JobStatus::Failed;
                record.finished_at = Some(Utc::now());
                record.exit_code = Some(-1);
                // Staging errors embed config-expanded URIs — mask them
                // like every other captured surface (issue #99 B1).
                record.stderr = Some(mask_sensitive(
                    &format!("\n[oxo-flow] {e}"),
                    &self.config.sensitive_values,
                ));
                return Ok(record);
            }
        };

        // Scratch rules render inputs (and scripts) as absolute paths into
        // the main workdir while keeping outputs relative — the shell runs
        // with its cwd in the scratch dir, so relative outputs land there
        // and are collected afterwards.
        // Issue #427: with a non-scratch rule whose run workdir differs from
        // the workflow directory, only rule scripts (and env specs and
        // [references].source, resolved elsewhere) name workflow-shipped
        // files, so ONLY those anchor to the workflow dir. `{input}` and
        // `{log}` stay workdir-relative: inputs are addressed from the run
        // cwd (the freshness/optional gates probe workdir-relative paths),
        // and the engine creates log parent dirs under the workdir.
        // Shared with dry-run's E011 preview (issue #1646): validation sees
        // the identical effective command (script build, prelude, routing).
        let prepared = match prepare_rule_command(
            &rule,
            wildcard_values,
            &self.config.interpreter_map,
            &self.config.workdir,
            self.config.workflow_root.as_deref(),
            self.config.shell_prelude.as_deref(),
            &self.config.sensitive_values,
            crate::scheduler::ResourceLimits {
                threads: self.system_threads,
                memory_mb: self.system_memory_mb,
            },
        ) {
            Ok(Some(prepared)) => prepared,
            Ok(None) => {
                record.status = JobStatus::Skipped;
                record.finished_at = Some(Utc::now());
                record.skip_reason = Some("no shell or script defined".to_string());
                // Terminal skip verdict: clear any in-flight/interrupted
                // markers so a skipped rule cannot remain "running" forever
                // (issue #1630 review). Dry runs stay read-only.
                if !self.config.dry_run
                    && let Some(ck) = &self.config.checkpoint
                {
                    ck.lock()
                        .await
                        .resolve_unsettled_skip(&rule.name, "no shell or script defined");
                }
                return Ok(record);
            }
            Err(e) => {
                // A rejected interpreter override (or any other
                // command-construction failure) fails the rule instead of
                // silently running the script under a different interpreter
                // (issue #1013). The error text embeds the declared path —
                // mask it like every other captured surface.
                record.status = JobStatus::Failed;
                record.finished_at = Some(Utc::now());
                record.exit_code = Some(-1);
                record.stderr = Some(mask_sensitive(
                    &format!("\n[oxo-flow] {e}"),
                    &self.config.sensitive_values,
                ));
                return Ok(record);
            }
        };
        // Issue #1177: keep the command BEFORE sensitive routing — container
        // backends discover their automatic host bind mounts from this text,
        // which still carries the real host paths.
        let unrouted_cmd = prepared.unrouted;
        // Sensitive values leave the command line here (audit A1): what the
        // shell runs references environment variables instead, and the
        // recorded command shows those references — the same masked surface
        // the report, the checkpoint, and `--debug` display.
        let base_cmd = prepared.routed;
        let mut sensitive_envs = prepared.sensitive_envs;
        self.add_sensitive_env_aliases(&rule, &mut sensitive_envs);
        let mut rule_envs = rule.envvars.clone();
        for (var, value) in &sensitive_envs {
            rule_envs.insert(var.clone(), value.clone());
        }
        // Global temp-directory routing (`[engine] tmp_dir`, issue #907):
        // mirrored into TMPDIR/TMP/TEMP like Snakemake's tmpdir resource, so
        // both POSIX (TMPDIR) and legacy (TEMP/TMP) readers land on the same
        // scratch volume. Applied to rule.envvars before spawn, which covers
        // reference builds too — they execute as ordinary DAG rules.
        insert_tmpdir_vars(&mut rule_envs, self.config.tmp_dir.as_deref());
        // Issue #1605: container-daemon env re-admission follows the
        // resolver-selected backend (operator preference + host capability),
        // never the legacy author-order predicate.
        let container_runtime = matches!(
            self.env_resolver
                .selected_backend_or_offline_with_env(&rule.environment, &rule.envvars),
            "docker" | "singularity"
        );

        // Optional rules skip (no error) when their declared inputs are
        // absent — e.g. analysis steps that only apply to some samples
        // (issue #75). Remote inputs were already resolved by staging
        // (missing optional remote inputs skipped above); this checks the
        // remaining local paths. Evaluated before the freshness gate so a
        // missing input never falls through to a failing shell command.
        if super::checkpoint::optional_inputs_missing(&rule, &self.config.workdir, wildcard_values)
        {
            record.status = JobStatus::Skipped;
            record.skip_reason = Some("optional inputs missing".to_string());
            record.finished_at = Some(Utc::now());
            // Terminal skip verdict: resolve any interrupted marker so the
            // rule does not stay reported as running/interrupted forever
            // (issue #1630 review).
            if !self.config.dry_run
                && let Some(ck) = &self.config.checkpoint
            {
                ck.lock()
                    .await
                    .resolve_unsettled_skip(&rule.name, "optional inputs missing");
            }
            return Ok(record);
        }

        // Freshness gate: outputs up-to-date. For remote outputs the
        // uploaded objects are authoritative for existence — a locally
        // cached upload stage is not proof the cloud still has the file.
        // Recorded provenance checksums tighten the gate (issue #194 B2):
        // content identity wins over mtime when digests are available.
        // The map is only ever queried (`contains_key`/`get` on the few
        // expanded outputs), so we clone just those lookups' worth of data
        // instead of deep-copying every recorded checksum per rule (#268
        // item 4). Consistency across the handful of queries below is all
        // that matters, and the small view is enough.
        let strict_output_verification = self.config.verify_outputs && !self.config.trust_mtime;
        let (freshness_checksums, recorded_output_manifest, interrupted_before_start): (
            Option<BTreeMap<String, String>>,
            Option<super::checkpoint::OutputManifest>,
            bool,
        ) = match &self.config.checkpoint {
            Some(ck) => {
                let guard = ck.lock().await;
                // Issue #1083: a rule whose last execution record still
                // reads `running`/`pending` was submitted by a driver that
                // died before the job settled. Its outputs may be partial,
                // so the freshness gate must not treat them as completion.
                let interrupted = guard.was_interrupted(&rule.name);
                let expanded: Vec<String> = rule
                    .output
                    .iter()
                    .map(|o| super::checkpoint::expand_config_in_path(o, wildcard_values))
                    .collect();
                let checksums = if expanded.iter().all(|o| guard.checksums.contains_key(o)) {
                    Some(
                        expanded
                            .iter()
                            .filter_map(|o| guard.checksums.get(o).map(|v| (o.clone(), v.clone())))
                            .collect(),
                    )
                } else {
                    // Not every output has a recorded hash — the gate
                    // degrades to the mtime path either way.
                    None
                };
                // Strict resume (issue #1426): clone only this rule's
                // manifest (small), not the whole map. Verification hashes
                // outputs on the blocking pool below.
                let manifest = strict_output_verification
                    .then(|| guard.output_manifests.get(&rule.name).cloned())
                    .flatten();
                (checksums, manifest, interrupted)
            }
            None => (None, None, false),
        };
        let freshness_gate_passes = !self.config.force_rerun
            && !self.config.force_rules.contains(&rule.name)
            && !interrupted_before_start
            && super::checkpoint::should_skip_rule_with_checksums_async(
                &rule,
                &self.config.workdir,
                wildcard_values,
                freshness_checksums.as_ref(),
            )
            .await
            && self.remote_outputs_present(&uploads).await;
        // Strict resume (issue #1426): size+mtime evidence is not enough.
        // A completed rule may be reused only when its recorded output
        // manifest also verifies; otherwise re-execute and say why. This
        // never weakens the existing gate — it only adds a requirement.
        let manifest_verdict = if freshness_gate_passes && strict_output_verification {
            super::checkpoint::verify_output_manifest_async(
                rule.clone(),
                self.config.workdir.clone(),
                wildcard_values.clone(),
                recorded_output_manifest,
            )
            .await
        } else {
            Ok(())
        };
        if freshness_gate_passes && manifest_verdict.is_ok() {
            // A 0-byte "up to date" output is usually a failed attempt's
            // leftover, not a legitimate result — warn loudly so the user
            // knows the skip may be serving an empty file (live: a 0-byte
            // BAM from a failed postprocess was silently reused, and the
            // downstream sort died on the header). Empty outputs CAN be
            // legitimate (empty call sets), so the verdict stays a skip —
            // the warning tells the user when to reach for --rerun.
            for output in &rule.output {
                let expanded = super::checkpoint::expand_config_in_path(output, wildcard_values);
                if let Ok(md) = std::fs::metadata(self.config.workdir.join(&expanded))
                    && md.is_file()
                    && md.len() == 0
                {
                    tracing::warn!(
                        rule = %rule.name,
                        output = %expanded,
                        "output is up to date but 0 bytes — possibly a failed attempt's leftover; re-execute with --rerun to regenerate it"
                    );
                }
            }
            record.status = JobStatus::Skipped;
            // Issue #1621: an existing reused output may be an absolute/`..`
            // symlink accepted by local verification but rejected by remote
            // result-pull extraction / Web delivery. Warn at the first
            // point the engine can decide it (this rule is up to date).
            warn_transfer_blocking_output_symlinks(
                &rule,
                &self.config.workdir,
                wildcard_values,
                &mut record,
            );
            record.skip_reason = Some("outputs up-to-date".to_string());
            record.finished_at = Some(Utc::now());
            return Ok(record);
        }
        if freshness_gate_passes && let Err(failure) = &manifest_verdict {
            // Strict verification forced this re-run (issue #1426). Name the
            // rule, path, and reason — a silent re-run would hide both the
            // defect (the artifact no longer matched) and the cost.
            tracing::warn!(
                rule = %rule.name,
                path = failure.path().unwrap_or("<rule>"),
                reason = %failure.describe(),
                "strict output verification failed — re-executing the rule instead of trusting \
                 size+mtime evidence (resume default; pass --trust-mtime to accept mtime \
                 evidence instead)"
            );
        }

        // Scratch rules run in an isolated directory. The path is decided
        // here (environment wrapping needs it for container mounts) but the
        // directory itself is only created right before the command spawns,
        // so pre-flight failures never leak empty dirs.
        let scratch_dir = rule.scratch.then(|| self.scratch_dir_for(&rule));

        // Pre-execution snapshot of the declared outputs: on failure, only
        // files this attempt creates or modifies are invalidated (issue
        // #118) — a failed rule must never leave partial outputs that the
        // freshness gate would treat as up-to-date on the next run.
        let output_snapshot = super::output_invalidation::snapshot_outputs(
            &rule,
            &self.config.workdir,
            wildcard_values,
        );

        let mut resolved_commands =
            vec![self.resolve_command(&base_cmd, &unrouted_cmd, &rule, scratch_dir.as_deref())?];
        record.command = resolved_commands
            .first()
            .cloned()
            .map(|c| mask_sensitive(&c, &self.config.sensitive_values));

        validate_wildcard_injection(wildcard_values, &self.config.wildcard_constraints)?;
        // Per-instance wildcard bindings (sample/group values, `[[values]]`
        // fan-out, scatter variables, `[[pairs]]` metadata — anything a
        // collaborator-supplied samplesheet or auto-discovered filename can
        // carry) are BAKED into the expanded rule's shell at expansion time,
        // so they never appear in the `config.*`-keyed map the guard above
        // receives. Check the RENDERED command against those values: a
        // `$()`/backtick riding on one of them is rejected before the shell
        // spawns (issue #276).
        for cmd in &resolved_commands {
            validate_rendered_command(
                &rule,
                cmd,
                &base_cmd,
                wildcard_values,
                &self.config.workdir,
                &self.config.declared_output_roots,
            )?;
        }

        // Placeholder gate switch (issue #1078 F2); the output-path check
        // below honors the same escape hatch as the command gate.
        let gate_enabled = crate::config::resolve_placeholder_gate(self.config.strict_placeholders);

        // Residual-wildcard gate (output patterns): a bare `{identifier}`
        // token surviving instance expansion means that wildcard never got
        // a value for this instance — executing would create literal-brace
        // paths like `trim/S1_{lane}.trim.txt` and report success (live
        // audit finding). Output patterns are engine-owned, so there is no
        // legitimate literal-brace use; fail loudly before the shell runs.
        for pattern in rule.output.to_vec() {
            let expanded = super::checkpoint::expand_config_in_path(&pattern, wildcard_values);
            if let Some(token) = residual_wildcard_token(&expanded) {
                return Err(OxoFlowError::Execution {
                    rule: rule.name.clone(),
                    message: format!(
                        "output pattern '{pattern}' contains unbound wildcard {{{token}}} for \
                         this instance — declare a value source (sample_pattern, [[values]], \
                         [[sample_groups]], input_groups) or remove it"
                    ),
                });
            }
            // Namespaced survivors (`{meta.*}`, `{config.*}`, `{params.*}`,
            // `{input…}`, `{output…}`) are equally invalid in an output
            // path: the engine would create a file literally named after
            // the placeholder. Fatal even for `singleton = true` (which
            // only softens the static diagnosis); the documented
            // `strict_placeholders` switch restores the historical
            // warning-only behavior (issue #1078 H1/R5).
            let scanned = crate::wildcard::strip_shell_comments(&expanded);
            let survivors = super::placeholder_gate::stale_placeholders(&scanned);
            if gate_enabled && !survivors.is_empty() {
                let tokens = survivors
                    .iter()
                    .map(|stale| stale.token.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                return Err(OxoFlowError::Execution {
                    rule: rule.name.clone(),
                    message: format!(
                        "output pattern '{pattern}' contains unresolved engine placeholder(s) \
                         {tokens} — the rule would create a literal-brace path; declare the \
                         value source or use a concrete output path"
                    ),
                });
            }
        }

        // Placeholder gate (issue #1078 F2). Engine placeholders are a
        // closed vocabulary: every one of them resolves to a value for an
        // executing rule, so a survivor means the rule never expanded and
        // the shell is about to receive the literal brace token (live: an
        // unexpanded per-sample rule ran TRUST4 with `{meta.bam_genomic}` as
        // its BAM path). Fatal by default; the workflow/operator switches
        // choose the historical warn-only behavior for migrating workflows
        // (`[engine] strict_placeholders`, `OXO_FLOW_STRICT_PLACEHOLDERS=0`).
        let limits = crate::scheduler::ResourceLimits {
            threads: self.system_threads,
            memory_mb: self.system_memory_mb,
        };
        let mut gate_texts: Vec<String> = std::iter::once(base_cmd.as_str())
            .chain(resolved_commands.iter().map(String::as_str))
            .map(crate::wildcard::strip_shell_comments)
            .collect();
        // Rule-level hooks and the log/benchmark paths are rendered and
        // executed by the engine too — a survivor there is the same defect
        // (issue #1078 M6). `render_shell_command` already warns; the gate
        // turns the fatal classes into a pre-spawn error.
        for text in [
            &rule.pre_exec,
            &rule.on_success,
            &rule.on_failure,
            &rule.log,
            &rule.benchmark,
        ]
        .into_iter()
        .flatten()
        {
            let rendered = render_shell_command(text, &rule, wildcard_values, limits);
            gate_texts.push(crate::wildcard::strip_shell_comments(&rendered));
        }
        let gate =
            super::placeholder_gate::evaluate(gate_texts.iter().map(String::as_str), gate_enabled);
        if !gate.fatal.is_empty() {
            let fatal = gate.tokens(&gate.fatal);
            // Class-specific fixes: telling the user to set `singleton`
            // for an undeclared `{config.x}` would send them in the
            // wrong direction (issue #1078 F2 usability). Reserved tokens
            // (`{log}`, `{memory}`, `{chunks}`) are bound by a RULE
            // DECLARATION, never by a data source, so they get their own
            // fix (issue #1463 F1) instead of the fan-out advice.
            let mut hints: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
            for survivor in &gate.fatal {
                if let Some(fix) =
                    super::placeholder_gate::reserved_placeholder_fix(&survivor.token)
                {
                    hints.insert(fix);
                    continue;
                }
                hints.insert(match survivor.class {
                    super::placeholder_gate::PlaceholderClass::FanOut => {
                        "declare the value source (sample_pattern, [[sample_groups]], \
                             [[pairs]], [[values]]) — a bare fan-out token has no value in a \
                             rule that did not expand"
                    }
                    super::placeholder_gate::PlaceholderClass::Meta => {
                        "give the rule a sample-domain binding, or use a one-row metadata table \
                         for a constant read; `{config.<key>}` is the workflow constant \
                         mechanism (`singleton` does not soften this gate)"
                    }
                    super::placeholder_gate::PlaceholderClass::Io => {
                        "check the `{input…}`/`{output…}` index or named key against the \
                             rule's declarations"
                    }
                    super::placeholder_gate::PlaceholderClass::Config => {
                        "declare the key under `[config]`"
                    }
                    super::placeholder_gate::PlaceholderClass::Params => {
                        "declare the key under the rule's `params`"
                    }
                });
            }
            let hint_text = hints.into_iter().collect::<Vec<_>>().join("; ");
            return Err(OxoFlowError::Execution {
                rule: rule.name.clone(),
                message: format!(
                    "unresolved placeholder(s) {fatal} reached the rendered command — the \
                         engine bound no value for them in this run, so the shell would receive \
                         the literal token (engine placeholders are filled from the rule's \
                         declarations and expansion; a survivor means neither supplied a \
                         value). Fix: {hint_text}. \
                         Shell `${{...}}` parameter expansion is never treated as a placeholder. \
                         `OXO_FLOW_STRICT_PLACEHOLDERS=0` downgrades this gate to a warning for \
                         migrating workflows."
                ),
            });
        }

        // Validate output paths for traversal safety
        for output_pattern in rule.output.to_vec() {
            validate_path_safety(&self.config.workdir, &output_pattern)?;
        }

        // Content-addressed reuse (issue #194 §2.3): when the rule declares
        // `cache_key`, its outputs are not already fresh, and no forced
        // re-run is requested, an existing cache entry whose identity
        // matches the current inputs, outputs, and rendered command is
        // restored instead of executing the shell. Remote outputs and
        // chunk-cleanup rules never participate; cache failures degrade to
        // normal execution (reuse is an optimization, never a gate).
        let cache_manifest = if rule.cache_key.is_none()
            || self.config.force_rerun
            || self.config.force_rules.contains(&rule.name)
            || !uploads.is_empty()
            || rule.cleanup_chunks
        {
            None
        } else {
            if rule.input.is_empty() {
                // A rule that declares no inputs has a provable (empty) input
                // identity: nothing external feeds it, so `cache_key` + the
                // rendered command + the outputs fully determine its result.
                // `snapshot_input_manifest` returns `Ok(None)` for this case
                // too (it cannot distinguish "no inputs" from "inputs exist
                // but none resolved"), so handle it here — otherwise every
                // source rule loses content caching.
                Some(Vec::new())
            } else {
                match super::checkpoint::snapshot_input_manifest_async(
                    &rule,
                    &self.config.workdir,
                    wildcard_values,
                    &self.config.storage_resolver,
                    // Content-cache identities are structural (issue #194
                    // §2.3) and computed before any output exists — no run
                    // memo can serve them yet.
                    None,
                )
                .await
                {
                    Ok(Some(manifest)) => Some(manifest),
                    // `Ok(None)` here is "no provable input identity"
                    // (declared inputs that do not resolve, engine wildcards
                    // still unresolved, or a chunk consumer). Mapping it to an
                    // empty manifest gave every such rule one shared identity
                    // and reused outputs across different real inputs — no
                    // reuse is better than unprovable reuse (see
                    // `content_cache`'s module doc).
                    Ok(None) => None,
                    Err(e) => {
                        tracing::debug!(
                            rule = %rule.name,
                            error = %e,
                            "input manifest unavailable — content cache lookup skipped"
                        );
                        None
                    }
                }
            }
        };
        let cache_plan = cache_manifest.as_ref().and_then(|manifest| {
            let command = resolved_commands.first().map(String::as_str)?;
            let key =
                super::content_cache::cache_entry_key(&rule, wildcard_values, command, manifest)?;
            Some((
                key.clone(),
                super::content_cache::cache_entry_dir(&self.config.workdir, &rule.name, &key),
            ))
        });
        if let Some((_, entry_dir)) = &cache_plan {
            match super::content_cache::restore_outputs(
                &rule,
                &self.config.workdir,
                wildcard_values,
                entry_dir,
            )
            .await
            {
                Ok(true) => {
                    tracing::info!(
                        rule = %rule.name,
                        cache_key = rule.cache_key.as_deref().unwrap_or(""),
                        "restored outputs from content cache"
                    );
                    record.status = JobStatus::Success;
                    record.skip_reason = Some("restored from content cache".to_string());
                    record.finished_at = Some(Utc::now());
                    return Ok(record);
                }
                Ok(false) => {}
                Err(e) => {
                    tracing::warn!(
                        rule = %rule.name,
                        error = %e,
                        "content cache restore failed — executing instead"
                    );
                }
            }
        }

        // GPU requirement on the LOCAL executor (issue #1486 D1): without an
        // opt-in capacity the local scheduler tracks threads, memory and
        // `[resource_groups]` only — `resources.gpu`/`resources.gpu_spec` are
        // metadata here and never gate dispatch, so concurrent GPU rules can
        // contend for the same device. `--max-gpus` / `OXO_FLOW_MAX_GPUS`
        // turns them into a capacity-level scheduling constraint, so the
        // advisory is suppressed when that pool is enabled.
        // `[resource_groups]` consumed through `resources.groups` is the
        // other enforced local mechanism; cluster backends map the
        // declaration to their own GPU directive. This path is local-only by
        // construction: `run --profile` submits through the cluster driver
        // and never reaches the LocalExecutor.
        let requested_gpus = rule.resources.requested_gpu_count();
        if requested_gpus > 0 && !self.config.max_gpus.is_some_and(|capacity| capacity > 0) {
            tracing::warn!(
                rule = %rule.name,
                gpus = requested_gpus,
                "GPU requirement declared but this is a local run without --max-gpus — GPU is \
                 metadata on the local path: no GPU capacity is tracked and concurrent GPU rules \
                 are not serialized. Pass --max-gpus N (or set OXO_FLOW_MAX_GPUS=N) to enforce a \
                 capacity-level pool, declare a [resource_groups.<pool>] pool consumed via \
                 resources.groups, or use a cluster backend (slurm, pbs, sge, lsf, kubernetes, \
                 aws-batch) that maps the GPU directive."
            );
        }

        // Create parent directories for all output files
        for output_pattern in &rule.output {
            // Expand config variables (e.g. {config.results_dir}) before
            // creating parent directories — otherwise a literal
            // `{config.…}` directory is created and the shell command
            // later fails to find it.
            let expanded =
                super::checkpoint::expand_config_in_path(output_pattern, wildcard_values);
            let path = self.config.workdir.join(expanded);
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
                && !parent.exists()
            {
                create_rule_dir(parent, &rule, "output")?;
            }
        }

        // Create the log file's parent directory with the same expansion
        // and failure semantics as output directories — `2> {log}` must
        // not fail because `logs/` does not exist yet.
        if let Some(log_pattern) = &rule.log {
            let expanded = super::checkpoint::expand_config_in_path(log_pattern, wildcard_values);
            let path = self.config.workdir.join(expanded);
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
                && !parent.exists()
            {
                create_rule_dir(parent, &rule, "log")?;
            }
        }

        self.ensure_environment_ready(&rule).await?;
        // Issue #1011: the command above was wrapped BEFORE setup ran. If
        // the stale-lock fallback just marked this environment degraded, the
        // plain `pixi run` wrap would re-validate the restored committed
        // lock and fail on the vanished upstream build — re-resolve with
        // `pixi run --as-is` and keep the audit record honest.
        if let Some(refreshed) =
            self.rewrap_if_pixi_degraded(&base_cmd, &unrouted_cmd, &rule, scratch_dir.as_deref())?
        {
            resolved_commands = vec![refreshed];
            record.command = resolved_commands
                .first()
                .cloned()
                .map(|c| mask_sensitive(&c, &self.config.sensitive_values));
            for cmd in &resolved_commands {
                validate_rendered_command(
                    &rule,
                    cmd,
                    &base_cmd,
                    wildcard_values,
                    &self.config.workdir,
                    &self.config.declared_output_roots,
                )?;
            }
        }
        // check_resources waits for availability AND reserves atomically.
        self.check_resources(&rule).await?;
        // Distinct GPU device assignment (issue #1562): when a capacity pool
        // is enabled, `reserve` assigned this rule its own device indices.
        // Expose them to the shell (and hooks) so concurrent GPU rules do
        // not all land on device 0. A rule's explicit envvars win; no pool
        // or no GPU request leaves the environment untouched (historical
        // behavior). Local-only by construction — cluster backends render
        // their own GPU directives. Host-process backends and
        // singularity/apptainer (which inherits the host environment) see
        // the pinning. Docker's client inherits but does not forward the
        // variables into the container (docker uses its own GPU flags, e.g.
        // `environment.gpus`).
        let gpu_envs: Vec<(String, String)> = self
            .resource_pool
            .lock()
            .await
            .gpu_devices_for(&rule.name)
            .map(|devices| gpu_visibility_envs(&devices))
            .unwrap_or_default();
        for (key, value) in &gpu_envs {
            if !rule.envvars.contains_key(key) {
                rule_envs.insert(key.clone(), value.clone());
            }
        }
        // Resource pool (and any env setup) no longer parks us: this is
        // the execution start `started_at` refers to, so `duration_ms`
        // measures execution wall time rather than enqueue→completion
        // (issue #850). Queue wait remains observable via `enqueued_at`.
        record.started_at = Some(Utc::now());

        let _permit = self
            .semaphore
            .acquire()
            .await
            .map_err(|e| OxoFlowError::Execution {
                rule: rule.name.clone(),
                message: format!("semaphore error: {e}"),
            })?;

        // Create the scratch working directory now that execution is
        // certain; its name was already decided for env wrapping above.
        if let Some(scratch) = &scratch_dir
            && let Err(e) = create_rule_dir(scratch, &rule, "scratch")
        {
            // `check_resources` above already reserved pool capacity; every
            // other post-reservation exit releases it. Leaking here parks
            // later rules in the wait loop forever (the holder is gone, so
            // the wait diagnostic names a rule that no longer runs).
            self.release_resources(&rule).await;
            return Err(e);
        }
        // The rule's shell cwd: scratch for scratch rules, main workdir
        // otherwise (docker/singularity run with `-w`/inherited cwd in the
        // scratch after the wrapper fixup above).
        let rule_cwd: &Path = scratch_dir.as_deref().unwrap_or(&self.config.workdir);

        // Hooks run the same placeholder rendering as the main command
        // ({config.x}, {input}, {output}) so hook commands see expanded
        // values instead of literal braces (issue #75).
        // Count the first child this rule attempts to launch — the pre_exec
        // hook counts too, so a signal during the hook still attributes the
        // host. Cache restores returned before this point and never count.
        let mut execution_counted = false;
        if let Some(ref pre_cmd) = rule.pre_exec {
            // Scratch rules render inputs absolute into the MAIN workdir
            // (the scratch dir is only the shell's cwd). Shared renderer
            // keeps dry-run's E011 preview identical (issue #1646).
            let rendered = render_pre_exec_command(
                &rule,
                pre_cmd,
                wildcard_values,
                &self.config.workdir,
                crate::scheduler::ResourceLimits {
                    threads: self.system_threads,
                    memory_mb: self.system_memory_mb,
                },
            );
            if let Err(e) = validate_shell_safety_in_workdir_with_declared(
                &rendered,
                &self.config.workdir,
                &self.config.declared_output_roots,
            ) {
                // Nothing ran yet — drop the empty scratch dir rather than
                // leaking one per attempt (the lifecycle contract: no
                // leftover dirs on paths where the shell never started).
                discard_scratch(scratch_dir.as_deref()).await;
                self.release_resources(&rule).await;
                return Err(e);
            }
            // pre_exec takes the same prelude as the other hooks (issue #92).
            let rendered_pre = crate::config::prepend_shell_prelude(
                &rendered,
                self.config.shell_prelude.as_deref(),
            );
            let (rendered_pre, pre_sensitive_envs) =
                self.route_sensitive_values(&rendered_pre, &rule);
            let mut pre_envs = rule.envvars.clone();
            for (var, value) in &pre_sensitive_envs {
                pre_envs.insert(var.clone(), value.clone());
            }
            // GPU rules get the same device pinning as the main shell
            // (issue #1562); an explicit envvars entry still wins.
            for (key, value) in &gpu_envs {
                if !rule.envvars.contains_key(key) {
                    pre_envs.insert(key.clone(), value.clone());
                }
            }
            // pre_exec runs with the same scratch routing as the rule shell
            // itself (issue #907): a hook that stages temp files must land
            // on the configured volume, not the system default.
            insert_tmpdir_vars(&mut pre_envs, self.config.tmp_dir.as_deref());
            let pre_child = spawn_rule_shell(&rendered_pre, rule_cwd, &pre_envs, container_runtime);
            let pre_result = match pre_child {
                Ok(child) => {
                    // Count only after the hook process actually spawned: a
                    // spawn failure means this host ran nothing.
                    if !execution_counted {
                        self.executions_started.fetch_add(1, Ordering::Relaxed);
                        execution_counted = true;
                    }
                    wait_bounded(child, Some(hook_timeout_duration())).await
                }
                Err(e) => {
                    discard_scratch(scratch_dir.as_deref()).await;
                    self.release_resources(&rule).await;
                    return Err(OxoFlowError::Execution {
                        rule: rule.name.clone(),
                        message: format!("failed to spawn pre_exec hook: {e}"),
                    });
                }
            };
            match pre_result {
                Ok(waited) if waited.timed_out => {
                    discard_scratch(scratch_dir.as_deref()).await;
                    self.release_resources(&rule).await;
                    return Err(OxoFlowError::Execution {
                        rule: rule.name.clone(),
                        message: format!(
                            "pre_exec hook timed out (limit {}s) — \
                             increase OXO_FLOW_HOOK_TIMEOUT_SECS if it is legitimate",
                            hook_timeout_duration().as_secs()
                        ),
                    });
                }
                Ok(waited) if !waited.status.is_some_and(|s| s.success()) => {
                    // The hook ran and may have written diagnostic files —
                    // preserve the scratch dir and name its path (matches
                    // the "preserved on failure" contract).
                    let note = scratch_dir
                        .as_deref()
                        .map(scratch_preserved_note)
                        .unwrap_or_default();
                    self.release_resources(&rule).await;
                    return Err(OxoFlowError::Execution {
                        rule: rule.name.clone(),
                        message: format!("pre_exec hook failed{note}"),
                    });
                }
                Ok(_) => {}
                Err(e) => {
                    discard_scratch(scratch_dir.as_deref()).await;
                    self.release_resources(&rule).await;
                    return Err(OxoFlowError::Execution {
                        rule: rule.name.clone(),
                        message: format!("failed to spawn pre_exec hook: {e}"),
                    });
                }
            }
        }

        let max_attempts = 1 + std::cmp::max(self.config.retry_count, rule.retries);
        let mut all_commands_succeeded = false;
        let mut combined_stdout = String::new();
        let mut combined_stderr = String::new();
        let mut last_exit_code: Option<i32> = None;
        // Sampled peak RSS across every attempt (issue #67 §4).
        let mut peak_bytes: u64 = 0;
        // Sampled CPU seconds across every attempt (issue #83 P1-13);
        // `None` until the sampler observes the child alive in a tick.
        let mut cpu_seconds: Option<f64> = None;
        // Sampled disk I/O across every attempt (issue #1371); `None` until
        // /proc/<pid>/io reports (Linux only).
        let mut io_read_bytes: Option<u64> = None;
        let mut io_write_bytes: Option<u64> = None;

        for attempt in 0..max_attempts {
            if attempt > 0 {
                record.retries = attempt;
            }

            all_commands_succeeded = true;
            // #526: attempts ACCUMULATE — attempt 1's traceback is the root
            // cause when the last attempt dies with a bare "command timed
            // out". Clearing it erased the only diagnosis from the
            // checkpoint stderr_tail, the report, and AI recovery, while
            // peak_bytes/cpu_seconds deliberately accumulated across
            // attempts. A separator line marks the boundary.
            if attempt > 0 {
                let boundary = format!("\n--- attempt {} (failed, retrying) ---\n", attempt);
                combined_stdout.push_str(&boundary);
                combined_stderr.push_str(&boundary);
            }

            for cmd in &resolved_commands {
                // Rules deliberately inherit the caller's process group instead
                // of starting their own (`process_group(0)`): one run = one
                // process group, so a supervisor (web cancel/pause/resume) or a
                // terminal Ctrl+C signals the run as a whole and no rule is ever
                // orphaned. Timeout enforcement kills the rule's subtree instead
                // (see timeout::kill_process_tree), so per-rule semantics are
                // unchanged.
                let mut child = match spawn_rule_shell(cmd, rule_cwd, &rule_envs, container_runtime)
                {
                    Ok(child) => {
                        // Count only after spawn succeeded — a failed `exec`
                        // did not execute work on this host.
                        if !execution_counted {
                            self.executions_started.fetch_add(1, Ordering::Relaxed);
                            execution_counted = true;
                        }
                        child
                    }
                    Err(e) => {
                        // The shell never started — no diagnostic files can
                        // exist in the scratch dir; drop it instead of
                        // leaking one per failed attempt.
                        discard_scratch(scratch_dir.as_deref()).await;
                        self.release_resources(&rule).await;
                        return Err(OxoFlowError::Execution {
                            rule: rule.name.clone(),
                            message: format!("failed to spawn: {e}"),
                        });
                    }
                };

                let child_id = child.id();
                if let Some(pid) = child_id
                    && let Ok(mut active) = self.active_pids.lock()
                {
                    // Latest spawn wins — a retry's earlier attempt is dead
                    // (or being killed) by the time its successor starts.
                    active.insert(rule.name.clone(), pid);
                }

                let rss_handle = child_id.map(|pid| self.rss_sampler.track(pid));

                // Drain both pipes through the bounded collector: the old
                // `wait_with_output` buffered the rule's ENTIRE stdout and
                // stderr in RAM (then copied them again), so a rule
                // streaming GBs OOMed the engine before any diagnostic
                // reached the user. The pipes are taken here so the reader
                // and `child.wait()` run concurrently.
                let stdout_pipe = child.stdout.take();
                let stderr_pipe = child.stderr.take();
                let mut stdout_cap = CappedCapture::with_tail_bytes(self.config.output_tail_bytes);
                let mut stderr_cap = CappedCapture::with_tail_bytes(self.config.output_tail_bytes);
                let wait_and_drain = async {
                    let (status, _, _) = tokio::join!(
                        child.wait(),
                        drain_capped(stdout_pipe, &mut stdout_cap),
                        drain_capped(stderr_pipe, &mut stderr_cap),
                    );
                    status
                };

                let cmd_result = if let Some(duration) = timeout {
                    tokio::time::timeout(duration, wait_and_drain).await.ok()
                } else {
                    Some(wait_and_drain.await)
                };

                match cmd_result {
                    None => {
                        // Timed out. R3 fix: use id directly and check it.
                        //
                        // PID-reuse guard (audit finding): the child may have
                        // exited at the instant the timeout fired, and tokio's
                        // SIGCHLD handler reaps exited children in the
                        // background — freeing the pid for reuse. `try_wait`
                        // observes that reaped status, so a pid that may now
                        // belong to an unrelated process is never signalled.
                        // While it returns `None` the child is an unreaped
                        // live child of this process, and the kernel does not
                        // reuse a pid that still has a process behind it. The
                        // residual window (the child exits and is reaped
                        // between this check and the signal) is inherent to
                        // pid-based signalling.
                        let already_exited = matches!(child.try_wait(), Ok(Some(_)));
                        // The grace poll inside `kill_process_tree` sleeps
                        // up to SIGTERM_GRACE on a blocking thread, so run
                        // it on the blocking pool — N simultaneous timeouts
                        // would otherwise park N tokio workers (starving
                        // every other rule's I/O) for up to 10 s each.
                        if let Some(pid) = child_id
                            && !already_exited
                        {
                            match tokio::task::spawn_blocking(move || {
                                super::timeout::kill_process_tree(pid)
                            })
                            .await
                            {
                                Ok(Ok(())) => {}
                                Ok(Err(e)) => {
                                    tracing::warn!(pid, error = %e, "process tree kill reported an error");
                                }
                                Err(e) => {
                                    tracing::warn!(pid, error = %e, "process tree kill task failed");
                                }
                            }
                        }
                        // Keep whatever the rule managed to print before
                        // the kill — it is the only diagnosis available.
                        combined_stdout.push_str(&stdout_cap.into_string());
                        combined_stderr.push_str(&stderr_cap.into_string());
                        all_commands_succeeded = false;
                        record.status = JobStatus::TimedOut;
                        last_exit_code = Some(124);
                        combined_stderr.push_str("command timed out");
                        if let Some(handle) = rss_handle {
                            Self::fold_handle(
                                &handle,
                                &mut cpu_seconds,
                                &mut peak_bytes,
                                &mut io_read_bytes,
                                &mut io_write_bytes,
                            );
                            handle.finish();
                        }
                        break;
                    }
                    Some(Ok(status)) => {
                        combined_stdout.push_str(&stdout_cap.into_string());
                        combined_stderr.push_str(&stderr_cap.into_string());
                        last_exit_code = status.code();
                        if !status.success() {
                            all_commands_succeeded = false;
                            record.status = JobStatus::Failed;
                            // Signal death carries no exit code; without a
                            // note the record fails silently — a rule killed
                            // by a run abort printed a bare "✗ failed" with
                            // an empty stderr tail.
                            #[cfg(unix)]
                            if status.code().is_none() {
                                use std::os::unix::process::ExitStatusExt;
                                if let Some(sig) = status.signal() {
                                    record.signal = Some(sig);
                                    combined_stderr.push_str(&format!(
                                        "\n[oxo-flow] command terminated by {}",
                                        signal_name(sig)
                                    ));
                                }
                            }
                            if let Some(handle) = rss_handle {
                                Self::fold_handle(
                                    &handle,
                                    &mut cpu_seconds,
                                    &mut peak_bytes,
                                    &mut io_read_bytes,
                                    &mut io_write_bytes,
                                );
                                handle.finish();
                            }
                            break;
                        }
                    }
                    Some(Err(e)) => {
                        combined_stdout.push_str(&stdout_cap.into_string());
                        combined_stderr.push_str(&stderr_cap.into_string());
                        all_commands_succeeded = false;
                        record.status = JobStatus::Failed;
                        combined_stderr.push_str(&e.to_string());
                        if let Some(handle) = rss_handle {
                            Self::fold_handle(
                                &handle,
                                &mut cpu_seconds,
                                &mut peak_bytes,
                                &mut io_read_bytes,
                                &mut io_write_bytes,
                            );
                            handle.finish();
                        }
                        break;
                    }
                }

                // Success path: fold EVERY metric, including I/O — the
                // sampler has been accumulating it since spawn and the
                // handle is about to be consumed.
                if let Some(handle) = rss_handle {
                    Self::fold_handle(
                        &handle,
                        &mut cpu_seconds,
                        &mut peak_bytes,
                        &mut io_read_bytes,
                        &mut io_write_bytes,
                    );
                    handle.finish();
                }
            }

            if all_commands_succeeded {
                record.status = JobStatus::Success;
                break;
            }

            // Timeouts enter the retry ladder like any other failure —
            // the shell exits 152 (SIGXCPU) and the classifier tags it.

            if attempt + 1 < max_attempts {
                // Retry visibility (audit #276 P4-3): retries were completely
                // silent unless -v; an operator watching the run must see
                // that an attempt failed and another is starting.
                tracing::warn!(
                    rule = %rule.name,
                    attempt = attempt + 1,
                    max_attempts,
                    "attempt failed — retrying"
                );
                if let Some(ref delay_str) = rule.retry_delay
                    && let Some(secs) = crate::rule::parse_duration_secs(delay_str)
                {
                    tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                }
                record.status = JobStatus::Running;
                continue;
            }
        }

        record.finished_at = Some(Utc::now());
        record.exit_code = last_exit_code;
        // Mask sensitive values at the capture boundary (issue #99 B1):
        // everything downstream — checkpoint stderr_tail, report, AI
        // recovery, web UI — derives from this record.
        record.stdout = Some(mask_sensitive(
            &combined_stdout,
            &self.config.sensitive_values,
        ));
        record.stderr = Some(mask_sensitive(
            &combined_stderr,
            &self.config.sensitive_values,
        ));
        if peak_bytes > 0 {
            record.max_rss_mb = Some(peak_bytes.div_ceil(1024 * 1024));
        }
        record.cpu_seconds = cpu_seconds;
        // Normalized resource record (issue #1371): the exact peak in bytes
        // (the MB field above is the rounded display value) plus the sampled
        // I/O and the method behind every number. The one collection point
        // `CheckpointState::record_run` persists.
        record.resources = Some(crate::resource_ledger::ResourceUsage {
            max_rss_bytes: (peak_bytes > 0).then_some(peak_bytes),
            // Persisted here (not only in the success benchmark) so a failed
            // or cancelled attempt still contributes the CPU it burned.
            cpu_seconds,
            io_read_bytes,
            io_write_bytes,
            scheduler_wait_secs: None,
            nodes: None,
            cores: None,
            source: Some(crate::resource_ledger::ResourceSource {
                backend: "local".to_string(),
                tool: "sysinfo".to_string(),
                version: None,
                note: None,
                raw_fields: {
                    let mut raw = std::collections::BTreeMap::new();
                    raw.insert(
                        "sample_interval_ms".to_string(),
                        super::rss::SAMPLE_INTERVAL_MILLIS.to_string(),
                    );
                    if io_read_bytes.is_some() || io_write_bytes.is_some() {
                        raw.insert("io_source".to_string(), "proc".to_string());
                    }
                    raw
                },
            }),
        });

        self.release_resources(&rule).await;

        if all_commands_succeeded {
            // Scratch rules: collect declared outputs produced inside the
            // scratch dir back to their main-workdir locations BEFORE the
            // freshness validation below.
            if let Some(scratch) = &scratch_dir
                && let Err(e) = self
                    .move_scratch_outputs(&rule, scratch, wildcard_values)
                    .await
            {
                record.status = JobStatus::Failed;
                record.exit_code = Some(-1);
                push_stderr_note(&mut record, &format!("\n[oxo-flow] {e}"));
                push_stderr_note(&mut record, &scratch_preserved_note(scratch));
                cleanup_temp_outputs(&rule, &self.config.workdir).await;
                let rolled_back =
                    super::output_invalidation::invalidate_failed_outputs(&output_snapshot).await;
                push_rollback_note(&mut record, &rolled_back);
                if let Some(ref hook_cmd) = rule.on_failure {
                    run_hook(
                        &render_shell_command(
                            hook_cmd,
                            &rule,
                            wildcard_values,
                            crate::scheduler::ResourceLimits {
                                threads: self.system_threads,
                                memory_mb: self.system_memory_mb,
                            },
                        ),
                        &rule,
                        &self.config.workdir,
                        self.config.shell_prelude.as_deref(),
                        self.config.tmp_dir.as_deref(),
                        container_runtime,
                    )
                    .await;
                }
                return Ok(record);
            }
            // Verify declared output files actually exist before marking success.
            // Shell commands can exit 0 even when tools fail internally
            // (e.g. "tool_a; rm -f temp" — rm succeeds, masking tool_a failure).
            let missing = validate_outputs(&rule, &self.config.workdir, wildcard_values);
            if missing.is_empty() {
                let mut stream_ok = true;
                for guard in &mut stream_guards {
                    if let Err(e) = guard.finish().await {
                        record.status = JobStatus::Failed;
                        record.exit_code = Some(-1);
                        push_stderr_note(
                            &mut record,
                            &format!("\n[oxo-flow] streaming FIFO failed: {e}"),
                        );
                        stream_ok = false;
                        break;
                    }
                }
                if !stream_ok {
                    cleanup_temp_outputs(&rule, &self.config.workdir).await;
                    let rolled_back =
                        super::output_invalidation::invalidate_failed_outputs(&output_snapshot)
                            .await;
                    push_rollback_note(&mut record, &rolled_back);
                    if let Some(ref hook_cmd) = rule.on_failure {
                        run_hook(
                            &render_shell_command(
                                hook_cmd,
                                &rule,
                                wildcard_values,
                                crate::scheduler::ResourceLimits {
                                    threads: self.system_threads,
                                    memory_mb: self.system_memory_mb,
                                },
                            ),
                            &rule,
                            &self.config.workdir,
                            self.config.shell_prelude.as_deref(),
                            self.config.tmp_dir.as_deref(),
                            container_runtime,
                        )
                        .await;
                    }
                    return Ok(record);
                }
                // Issue #1621: warn immediately when this rule produced a
                // declared output symlink whose target cannot cross the
                // remote result-pull boundary (absolute or `..`). Local
                // verification accepts it; Web remote pulls / bundle
                // extraction reject the whole extraction later.
                warn_transfer_blocking_output_symlinks(
                    &rule,
                    &self.config.workdir,
                    wildcard_values,
                    &mut record,
                );
                record.status = JobStatus::Success;
                // Remote outputs land in the cloud only after the local
                // copies passed validation (issue #80 item 2). An upload
                // failure fails the rule — a declared remote output that
                // did not land is a broken contract.
                let upload_ok =
                    if let Err(e) = self.upload_remote_outputs(&rule.name, &uploads).await {
                        record.status = JobStatus::Failed;
                        record.exit_code = Some(-1);
                        push_stderr_note(
                            &mut record,
                            &format!("\n[oxo-flow] remote output upload failed: {e}"),
                        );
                        if let Some(ref hook_cmd) = rule.on_failure {
                            run_hook(
                                &render_shell_command(
                                    hook_cmd,
                                    &rule,
                                    wildcard_values,
                                    crate::scheduler::ResourceLimits {
                                        threads: self.system_threads,
                                        memory_mb: self.system_memory_mb,
                                    },
                                ),
                                &rule,
                                &self.config.workdir,
                                self.config.shell_prelude.as_deref(),
                                self.config.tmp_dir.as_deref(),
                                container_runtime,
                            )
                            .await;
                        }
                        false
                    } else {
                        if let Some(ref hook_cmd) = rule.on_success {
                            run_hook(
                                &render_shell_command(
                                    hook_cmd,
                                    &rule,
                                    wildcard_values,
                                    crate::scheduler::ResourceLimits {
                                        threads: self.system_threads,
                                        memory_mb: self.system_memory_mb,
                                    },
                                ),
                                &rule,
                                &self.config.workdir,
                                self.config.shell_prelude.as_deref(),
                                self.config.tmp_dir.as_deref(),
                                container_runtime,
                            )
                            .await;
                        }
                        true
                    };
                // Best-effort populate (issue #194 §2.3): a later run with
                // identical content skips the shell entirely. Failure only
                // warns — caching must never fail a successful rule.
                if let (Some((key, entry_dir)), Some(manifest)) = (&cache_plan, &cache_manifest)
                    && let Some(command) = resolved_commands.first()
                    && let Err(e) = super::content_cache::populate_outputs(
                        &rule,
                        &self.config.workdir,
                        wildcard_values,
                        entry_dir,
                        manifest,
                        command,
                        key,
                    )
                    .await
                {
                    tracing::warn!(
                        rule = %rule.name,
                        error = %e,
                        "content cache populate failed"
                    );
                }

                // Scratch is transient: a fully successful rule drops it.
                // Failures (command, validation, upload) keep it around for
                // debugging, and the error message names its path.
                if upload_ok
                    && let Some(scratch) = &scratch_dir
                    && let Err(e) = tokio::fs::remove_dir_all(scratch).await
                {
                    tracing::warn!(
                        rule = %rule.name,
                        error = %e,
                        scratch = %scratch.display(),
                        "failed to remove scratch directory after success"
                    );
                }
            } else {
                record.status = JobStatus::Failed;
                record.exit_code = Some(-1);
                let missing_list = missing.join(", ");
                tracing::warn!(
                    rule = %rule.name,
                    missing = %missing_list,
                    "Shell exited 0 but declared outputs are missing — marking as failed"
                );
                let msg = format!(
                    "\n[oxo-flow] output validation failed: {} declared output(s) not found: {}",
                    missing.len(),
                    missing_list
                );
                push_stderr_note(&mut record, &msg);
                if let Some(scratch) = &scratch_dir {
                    push_stderr_note(&mut record, &scratch_preserved_note(scratch));
                }
                cleanup_temp_outputs(&rule, &self.config.workdir).await;
                let rolled_back =
                    super::output_invalidation::invalidate_failed_outputs(&output_snapshot).await;
                push_rollback_note(&mut record, &rolled_back);
                if let Some(ref hook_cmd) = rule.on_failure {
                    run_hook(
                        &render_shell_command(
                            hook_cmd,
                            &rule,
                            wildcard_values,
                            crate::scheduler::ResourceLimits {
                                threads: self.system_threads,
                                memory_mb: self.system_memory_mb,
                            },
                        ),
                        &rule,
                        &self.config.workdir,
                        self.config.shell_prelude.as_deref(),
                        self.config.tmp_dir.as_deref(),
                        container_runtime,
                    )
                    .await;
                }
            }
        } else {
            // Keep the status set in the loop (Failed or TimedOut)
            if let Some(scratch) = &scratch_dir {
                push_stderr_note(&mut record, &scratch_preserved_note(scratch));
            }
            cleanup_temp_outputs(&rule, &self.config.workdir).await;
            let rolled_back =
                super::output_invalidation::invalidate_failed_outputs(&output_snapshot).await;
            push_rollback_note(&mut record, &rolled_back);
            if let Some(ref hook_cmd) = rule.on_failure {
                run_hook(
                    &render_shell_command(
                        hook_cmd,
                        &rule,
                        wildcard_values,
                        crate::scheduler::ResourceLimits {
                            threads: self.system_threads,
                            memory_mb: self.system_memory_mb,
                        },
                    ),
                    &rule,
                    &self.config.workdir,
                    self.config.shell_prelude.as_deref(),
                    self.config.tmp_dir.as_deref(),
                    container_runtime,
                )
                .await;
            }
        }

        Ok(record)
    }

    /// A rule whose outputs are remote is only "up to date" when both the
    /// local upload-stage copies and the remote objects exist — the cloud
    /// copy is authoritative for existence (issue #80 item 2).
    async fn remote_outputs_present(
        &self,
        uploads: &[(crate::storage::StoragePath, PathBuf)],
    ) -> bool {
        for (remote, local) in uploads {
            if !local.exists() {
                return false;
            }
            let Some(backend) = self.config.storage_resolver.get_backend(&remote.scheme) else {
                return false;
            };
            if !matches!(backend.head(remote).await, Ok(Some(_))) {
                return false;
            }
        }
        true
    }

    /// Upload every prepared remote output; the first failure aborts.
    async fn upload_remote_outputs(
        &self,
        rule_name: &str,
        uploads: &[(crate::storage::StoragePath, PathBuf)],
    ) -> Result<()> {
        for (remote, local) in uploads {
            let backend = self
                .config
                .storage_resolver
                .get_backend(&remote.scheme)
                .ok_or_else(|| OxoFlowError::Config {
                    message: format!(
                        "no storage backend registered for '{}' (rule '{rule_name}')",
                        remote.raw
                    ),
                })?;
            backend
                .upload(local, remote)
                .await
                .map_err(|e| OxoFlowError::Execution {
                    rule: rule_name.to_string(),
                    message: format!("failed to upload remote output '{}': {e}", remote.raw),
                })?;
            // Post-upload verification (issue #194 §2.11): the remote copy
            // must match the local file before the rule is checkpointed as
            // complete — a silently truncated transfer would otherwise be
            // recorded as a healthy output.
            crate::storage::verify_upload(backend.as_ref(), local, remote)
                .await
                .map_err(|e| OxoFlowError::Execution {
                    rule: rule_name.to_string(),
                    message: format!("verification of remote output '{}' failed: {e}", remote.raw),
                })?;
        }
        Ok(())
    }

    pub fn dry_run_rules(&self, rules: &[Rule]) -> Vec<JobRecord> {
        rules
            .iter()
            .map(|rule| {
                let command = rule.shell.clone();
                // Dry-run is read-only: no scratch dir exists, so the
                // container wrapper is shown unmodified (a preview).
                // Preview only — nothing executes here, so a wrapping failure
                // shows the raw command rather than failing the dry run.
                let wrapped = command.as_deref().map(|cmd| {
                    self.resolve_command(cmd, cmd, rule, None).unwrap_or_else(|e| {
                        tracing::warn!(
                            rule = %rule.name,
                            error = %e,
                            "dry-run: environment wrapping failed"
                        );
                        cmd.to_string()
                    })
                });

                // Apply shell safety checks in dry-run mode so dangerous
                // commands are visible to users before actual execution.
                // Workdir-aware (issue #428) so absolute in-workdir cleanups
                // don't produce spurious warnings. Check the rendered USER
                // shell (issue #1603): the environment wrapper is engine text,
                // and scanning it false-warned on conda/pixi quote escaping.
                if let Some(ref cmd) = command {
                    if let Err(e) = validate_shell_safety_in_workdir_with_declared(
                        cmd,
                        &self.config.workdir,
                        &self.config.declared_output_roots,
                    ) {
                        tracing::warn!(rule = %rule.name, error = %e, "dry-run: dangerous shell command detected");
                    }
                    // L2: warn about USER idioms only — the wrapper's own
                    // `$(id -u)` / bash-shim `>/dev/null` are engine text.
                    for warning in sanitize_shell_command(cmd) {
                        tracing::info!(rule = %rule.name, "{warning}");
                    }
                }

                JobRecord {
                    selected_backend: None,
                    resources: None,
                    signal: None,
                    rule: rule.name.clone(),
                    status: JobStatus::Skipped,
                    enqueued_at: None,
                    started_at: None,
                    finished_at: None,
                    exit_code: None,
                    stdout: None,
                    stderr: None,
                    command: wrapped.or(command),
                    retries: 0,
                    skip_reason: None,
                    max_rss_mb: None,
                    cpu_seconds: None,
                    caption: rule_report_caption(rule, &self.config.workdir),
                }
            })
            .collect()
    }
}

/// Directories (under the rule's workdir) holding the cluster-path `pre_exec`
/// `started`/`ok` markers for one submission.
///
/// Markers are keyed by a per-submission token (issue #1599 review finding)
/// so a stale marker from an earlier run or a differently-keyed invocation
/// can never be mistaken for this job's state, and by the plan instance key
/// (hashed) so scatter instances of one rule keep separate state. The cluster
/// job shell writes `started` before running `pre_exec` and `ok` only after
/// it succeeds; settle suppresses `on_failure` iff `started` exists and `ok`
/// does not — covering `exec` replacing the shell, removed EXIT traps, and
/// signal kills, not just a nonzero hook status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreExecMarkers {
    /// Written before `pre_exec` runs (the job reached the guard).
    pub started: PathBuf,
    /// Written only after `pre_exec` exits zero.
    pub ok: PathBuf,
}

/// Generate a unique token for one cluster submission.
///
/// `namespace` distinguishes callers (`"run"` for `run --profile`, `"submit"`
/// for standalone `cluster submit`, `"default"` for direct plan builders).
pub fn new_pre_exec_token(namespace: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let clean: String = namespace
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "{}-{}-{nanos}-{seq}",
        if clean.is_empty() { "tok" } else { &clean },
        std::process::id()
    )
}

/// Marker paths for one plan instance under a submission token.
pub fn pre_exec_marker_paths(token: &str, rule_name: &str) -> PreExecMarkers {
    use sha2::{Digest, Sha256};
    let digest = hex::encode(Sha256::digest(rule_name.as_bytes()));
    let dir = PathBuf::from(".oxo-flow")
        .join("pre_exec")
        .join(token)
        .join(&digest[..16]);
    PreExecMarkers {
        started: dir.with_extension("started"),
        ok: dir.with_extension("ok"),
    }
}

/// Build the shell line for an expanded `script =` declaration (issue #1623).
///
/// The shared [`crate::deep_check::script_invocation`] parser decides which
/// token is the script file using the same interpreter vocabulary as the
/// static checks (E025/W045, D001, lock, fingerprint):
///
/// - an interpreter-led declaration (`python scripts/gen.py`, `bash x.sh`,
///   `/usr/bin/env python scripts/gen.py`, `python3.11 scripts/gen.py`) is
///   executed as written — only its script-path token is anchored to
///   `script_root` when the run workdir differs, never the interpreter
///   prefix or arguments;
/// - an explicit `interpreter =` override replaces the declared interpreter
///   token (keeping flags and an `/usr/bin/env` wrapper);
/// - a bare script path keeps the historical auto-detection and interpreter
///   prefixing;
/// - a form with no identifiable script file (`python -m module`, inline
///   `bash -c '…'`) is left verbatim for the shell, so it is not mangled
///   into `<root>/python`.
fn build_script_execution(
    expanded: &str,
    script_root: Option<&Path>,
    interpreter_override: Option<&str>,
    interpreter_map: &HashMap<String, String>,
) -> Result<String> {
    let Some(invocation) = crate::deep_check::script_invocation(expanded) else {
        // Still reject an unsafe explicit override even when no script file
        // is pinned (issue #1013).
        if let Some(interpreter) = interpreter_override {
            super::security::validate_interpreter_path(interpreter)?;
        }
        return Ok(expanded.to_string());
    };

    let anchored_path = match (
        script_root,
        invocation
            .path_span
            .as_ref()
            .and_then(|span| expanded.get(span.clone())),
    ) {
        (Some(root), Some(raw_token)) => anchor_script_path_token(
            raw_token,
            invocation.path.as_deref().unwrap_or(""),
            invocation.quoted,
            invocation.outer_quote,
            root,
        ),
        _ => None,
    };

    let mut edits: Vec<(std::ops::Range<usize>, String)> = Vec::new();
    if let Some(span) = invocation.path_span.clone()
        && let Some(token) = anchored_path
    {
        edits.push((span, token));
    }
    let interpreter_is_pure = invocation
        .interpreter
        .as_deref()
        .is_some_and(crate::deep_check::is_interpreter_token);
    if invocation.interpreter.is_some()
        && let Some(interpreter) = interpreter_override
    {
        super::security::validate_interpreter_path(interpreter)?;
        // An `env -S` split-string token that bundles flags (`python3 -u`)
        // spans the whole string; replacing it would drop those flags, so
        // override only a token that is a pure interpreter name.
        if interpreter_is_pure && let Some(span) = invocation.interpreter_span.clone() {
            edits.push((span, interpreter.to_string()));
        }
    }
    // Apply right-to-left so earlier byte spans in `expanded` stay valid.
    edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut command = expanded.to_string();
    for (span, replacement) in edits {
        command.replace_range(span, &replacement);
    }

    if invocation.interpreter.is_some() {
        // Interpreter-led: the declaration already names its command prefix;
        // this also covers no-script forms (`python -m`, inline `bash -c`,
        // dynamic paths) where an explicit override still applies.
        return Ok(command);
    }
    let Some(path) = invocation.path.as_deref() else {
        return Ok(command);
    };
    match detect_interpreter(path, interpreter_override, interpreter_map)? {
        Some(interpreter) => Ok(build_script_command(&interpreter, &command)),
        None => Ok(command),
    }
}

/// Anchor one relative script-path token to `root` (issues #427, #1623).
///
/// `raw_token` is the exact slice from the rendered declaration (quotes
/// included); `value` is its unquoted shell word. Returns `None` when the
/// token is already absolute or shell-expanded relative to the execution
/// environment (`$VAR`, backtick, braces, or an unquoted leading `~`) — those
/// stay for the shell to resolve. Quoted literal punctuation (including
/// spaces and parentheses) is kept as one single-quoted word. A relative glob
/// (`scripts/gen*.sh`) is still prefixed so the shell expands it under the
/// root, matching the previous behavior.
fn anchor_script_path_token(
    raw_token: &str,
    value: &str,
    quoted: bool,
    outer_quote: Option<char>,
    root: &Path,
) -> Option<String> {
    if value.is_empty() || Path::new(value).is_absolute() {
        return None;
    }
    if value.contains('$')
        || value.contains('`')
        || value.contains('{')
        || value.contains('}')
        || (!quoted && value.starts_with('~'))
    {
        return None;
    }
    let anchored = root.join(value).display().to_string();
    if let Some(quote) = outer_quote {
        // The replacement stays inside the author's outer quotes: escape only
        // what that quote style interprets rather than adding nested quotes.
        return Some(match quote {
            '"' => escape_for_sh_double_quoted(&anchored),
            _ => anchored.replace('\'', "'\\''"),
        });
    }
    if quoted || raw_token != value {
        // The author quoted (or escaped) the token: keep it one literal word.
        return Some(format!(
            "'{}'",
            crate::environment::escape_for_sh_single_quote(&anchored)
        ));
    }
    let root_text = root.display().to_string();
    if anchored_needs_quoting(&anchored) && anchored_needs_quoting(&root_text) {
        if value.chars().all(shell_safe_path_char) {
            return Some(format!(
                "'{}'",
                crate::environment::escape_for_sh_single_quote(&anchored)
            ));
        }
        // The root directory needs quoting but the relative value carries
        // shell syntax (e.g. a glob): quote only the root prefix so the
        // shell still expands the value under it.
        let root_prefix = if root_text.ends_with('/') {
            root_text
        } else {
            format!("{root_text}/")
        };
        return Some(format!(
            "'{}'{}",
            crate::environment::escape_for_sh_single_quote(&root_prefix),
            value
        ));
    }
    Some(anchored)
}

/// Escape a value to sit inside an author's double-quoted shell word.
fn escape_for_sh_double_quoted(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '"' | '\\' | '$' | '`') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// Characters safe in a bare shell word (no quoting/escaping needed).
fn shell_safe_path_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-' | '+' | ':' | '@' | '%' | ',')
}

/// True when `path` cannot appear as a bare shell word without quoting.
fn anchored_needs_quoting(path: &str) -> bool {
    path.is_empty() || path.chars().any(|c| !shell_safe_path_char(c))
}

pub fn build_execution_command(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    limits: crate::scheduler::ResourceLimits,
) -> Result<Option<String>> {
    build_execution_command_inner(
        rule,
        wildcard_values,
        interpreter_map,
        None,
        None,
        limits,
        None,
    )
}

/// Cluster-path variant: the same command as [`build_execution_command`]
/// but with the rule's `pre_exec` hook rendered into the script — after the
/// `export` lines for `rule.envvars` and before the `mkdir`/command body,
/// run in a subshell that writes a `started` marker before the hook and an
/// `ok` marker only after it succeeds (see [`PreExecMarkers`]); a failure
/// aborts the job shell before the rule runs (issue #1599). Running the hook
/// in a subshell preserves `set -e` (from the shell prelude) inside a
/// multiline hook instead of disabling errexit as a `||` guard would. The
/// local executor renders and runs `pre_exec` separately (it routes sensitive
/// values, GPU pinning and a hook timeout around the hook), so
/// `build_execution_command` stays pre_exec-free and nothing runs twice.
///
/// `marker_key` is the plan instance key (so scatter instances do not share
/// marker state) and `token` the per-submission token from
/// [`new_pre_exec_token`].
pub fn build_execution_command_with_pre_exec(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    limits: crate::scheduler::ResourceLimits,
    marker_key: &str,
    token: &str,
) -> Result<Option<String>> {
    build_execution_command_inner_with_pre_exec(
        rule,
        wildcard_values,
        interpreter_map,
        limits,
        Some((marker_key, token)),
    )
}

fn build_execution_command_inner_with_pre_exec(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    limits: crate::scheduler::ResourceLimits,
    pre_exec_markers: Option<(&str, &str)>,
) -> Result<Option<String>> {
    build_execution_command_inner(
        rule,
        wildcard_values,
        interpreter_map,
        None,
        None,
        limits,
        pre_exec_markers,
    )
}

/// Workflow-rooted variant (issue #427): when the run workdir differs from
/// the workflow directory, only rule scripts name workflow-shipped files —
/// they anchor to the workflow dir so they resolve from the execution cwd.
/// `{input}` and `{log}` stay workdir-relative: inputs are addressed from
/// the run cwd (the freshness/optional gates probe workdir-relative paths),
/// and the engine creates log parent dirs under the workdir. Env specs and
/// `[references].source` anchor separately (`resolve_relative_paths`).
pub(crate) fn build_execution_command_with_root(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    workflow_root: &Path,
    limits: crate::scheduler::ResourceLimits,
) -> Result<Option<String>> {
    build_execution_command_inner(
        rule,
        wildcard_values,
        interpreter_map,
        None,
        Some(workflow_root),
        limits,
        None,
    )
}

/// Scratch-mode variant: input and script paths render absolute (they live
/// in the main workdir), outputs stay relative so they land in the scratch
/// working directory.
pub(crate) fn build_execution_command_in_scratch(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    workdir: &Path,
    limits: crate::scheduler::ResourceLimits,
) -> Result<Option<String>> {
    build_execution_command_inner(
        rule,
        wildcard_values,
        interpreter_map,
        Some(workdir),
        Some(workdir),
        limits,
        None,
    )
}

/// The effective rule command prepared exactly as the local executor does
/// before spawning — used by both the executor and plan-time previews
/// (`dry-run` E011 validation, issue #1646).
pub struct PreparedRuleCommand {
    /// Command after build + shell prelude, before sensitive routing (used by
    /// container bind-mount discovery).
    pub unrouted: String,
    /// Command after sensitive-value routing — what `validate_rendered_command`
    /// validates and what is eventually executed.
    pub routed: String,
    /// `OXO_FLOW_SENSITIVE_<n>` bindings spliced out of the command.
    pub sensitive_envs: HashMap<String, String>,
}

/// Build a rule's effective command with the local executor's full pipeline:
/// script/interpreter construction, scratch or workflow-root anchoring, shell
/// prelude, and sensitive-value routing. Returns `None` when the rule declares
/// no shell/script. Shared by the executor and dry-run so previews validate
/// the same effective command `run` executes (issue #1646).
#[allow(clippy::too_many_arguments)]
pub fn prepare_rule_command(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    workdir: &Path,
    workflow_root: Option<&Path>,
    shell_prelude: Option<&str>,
    sensitive_values: &[String],
    limits: crate::scheduler::ResourceLimits,
) -> Result<Option<PreparedRuleCommand>> {
    let base_cmd = if rule.scratch {
        build_execution_command_in_scratch(rule, wildcard_values, interpreter_map, workdir, limits)?
    } else if let Some(root) = workflow_root {
        build_execution_command_with_root(rule, wildcard_values, interpreter_map, root, limits)?
    } else {
        build_execution_command(rule, wildcard_values, interpreter_map, limits)?
    };
    let Some(base_cmd) = base_cmd else {
        return Ok(None);
    };
    let base_cmd = crate::config::prepend_shell_prelude(&base_cmd, shell_prelude);
    let unrouted = base_cmd.clone();
    let (routed, sensitive_envs) = route_sensitive_values_through_env(&base_cmd, sensitive_values);
    Ok(Some(PreparedRuleCommand {
        unrouted,
        routed,
        sensitive_envs,
    }))
}

fn build_execution_command_inner(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    input_root: InputRoot<'_>,
    script_root: Option<&Path>,
    limits: crate::scheduler::ResourceLimits,
    pre_exec_markers: Option<(&str, &str)>,
) -> Result<Option<String>> {
    let shell_cmd = rule
        .shell
        .as_ref()
        .map(|cmd| render_shell_command_inner(cmd, rule, wildcard_values, input_root, limits));

    let script_cmd = rule
        .script
        .as_ref()
        .map(|script_path| {
            render_script_command_inner(
                script_path,
                rule,
                wildcard_values,
                input_root,
                script_root,
                interpreter_map,
                limits,
            )
        })
        .transpose()?;

    let Some(mut base_cmd) = combine_shell_and_script(shell_cmd.as_deref(), script_cmd.as_deref())
    else {
        return Ok(None);
    };

    // Auto-create output directories to eliminate mkdir -p boilerplate in shells
    let mut dirs_to_create: Vec<String> = Vec::new();
    for output in &rule.output {
        let expanded =
            render_shell_command_inner(output, rule, wildcard_values, input_root, limits);
        // Only create dirs for paths with directory separators, skip wildcards
        if expanded.contains('/')
            && !expanded.contains('{')
            && let Some(parent) = std::path::Path::new(&expanded).parent()
        {
            let dir = parent.to_string_lossy().to_string();
            if !dir.is_empty() && dir != "." && !dirs_to_create.contains(&dir) {
                dirs_to_create.push(dir);
            }
        }
    }
    if !dirs_to_create.is_empty() {
        // Quoted individually: `{config.results_dir}` etc. are not subject
        // to the wildcard charset gate, so a space in the value used to
        // split into two bogus mkdir targets.
        let quoted: Vec<String> = dirs_to_create
            .iter()
            .map(|d| format!("'{}'", crate::environment::escape_for_sh_single_quote(d)))
            .collect();
        let mkdir_cmd = format!("mkdir -p {}", quoted.join(" "));
        base_cmd = format!("{}\n{}", mkdir_cmd, base_cmd);
    }

    // Cluster-path pre_exec (issue #1599): the job shell runs the hook
    // before the mkdir/rule body with the same placeholder rendering the
    // local executor applies to the hook. A `started` marker is written
    // before the hook runs and an `ok` marker only after it exits zero (see
    // [`PreExecMarkers`]): the parent shell aborts on any other status before
    // the rule body, and settle suppresses `on_failure` iff `started` exists
    // and `ok` does not — matching the local executor, where a failed
    // `pre_exec` means the rule never started. That pair also covers `exec`
    // replacing the shell, a hook that clears its traps, and a signal kill,
    // none of which reach an EXIT trap. A `||` guard would disable `set -e`
    // inside a multiline hook (POSIX), so the subshell form keeps the
    // prelude's errexit semantics. envvars exports are prepended below, so
    // the hook sees them — as it sees the tmpdir exports and the shell
    // prelude, which are spliced in by the cluster plan builder around the
    // command.
    if let Some((marker_key, token)) = pre_exec_markers
        && let Some(pre_cmd) = rule.pre_exec.as_deref()
    {
        let rendered_pre =
            render_shell_command_inner(pre_cmd, rule, wildcard_values, input_root, limits);
        let trimmed_pre = rendered_pre.trim_end_matches('\n');
        let hook_body = if trimmed_pre.trim().is_empty() {
            ":"
        } else {
            trimmed_pre
        };
        let markers = pre_exec_marker_paths(token, marker_key);
        // Paths are engine-built (token filtered to [A-Za-z0-9-], filename is
        // hex) and quoted through the shared single-quote helper.
        let quote =
            |p: &Path| crate::environment::escape_for_sh_single_quote(&p.display().to_string());
        let started_path = quote(&markers.started);
        let ok_path = quote(&markers.ok);
        let marker_dir = markers.started.parent().map(quote).unwrap_or_default();
        let hook_guard = format!(
            "mkdir -p '{marker_dir}' && rm -f '{started_path}' '{ok_path}' || true\n\
             : > '{started_path}'\n\
             ( {hook_body} )\n\
             __oxo_pre_rc=$?\n\
             if [ $__oxo_pre_rc -ne 0 ]; then exit $__oxo_pre_rc; fi\n\
             : > '{ok_path}'"
        );
        base_cmd = format!("{}\n{}", hook_guard, base_cmd);
    }

    if !rule.envvars.is_empty() {
        let mut env_prefix = String::new();
        for (k, v) in &rule.envvars {
            // envvars values participate in placeholder expansion too: the
            // `init` scaffold routes `{config.greeting}` through an env var
            // so apostrophes/quotes in user data cannot break the command
            // (audit #276 P4-2). Expand BEFORE shell-escaping so the value
            // that lands in `export K='…'` is the final text.
            let mut expand_map = wildcard_values.clone();
            for (key, value) in wildcard_values {
                if !key.starts_with("config.") && !key.starts_with("wildcard.") {
                    expand_map.insert(format!("wildcard.{key}"), value.clone());
                }
            }
            let expanded_v = super::expand_to_fixed_point(v, &expand_map, render_wildcard_value);
            // Single choke point for shell-quoting (`'` → `'\''`): going
            // through the shared helper keeps this prefix builder in step
            // with every other `sh -c '…'` embed site.
            let escaped_v = crate::environment::escape_for_sh_single_quote(&expanded_v);
            env_prefix.push_str(&format!("export {}='{}'\n", k, escaped_v));
        }
        base_cmd = format!("{}{}", env_prefix, base_cmd);
    }

    Ok(Some(base_cmd))
}

/// Build the `sh -c` command used by every engine environment-SETUP spawn:
/// conda/mamba env create, pixi install, venv creation + `pip install`,
/// teardown/retry, and `env_verify` (the calls in this module).
///
/// Issue #1174 (RB-15, accepted risk, decision (b)): unlike rule shells
/// ([`spawn_rule_shell`]), these spawns deliberately inherit the engine
/// process's FULL ambient environment — no `env_clear()`, no allowlist.
/// The setup inputs are workflow-authored executable content (a
/// requirements file can pin an sdist whose build backend runs `setup.py`;
/// conda installs run package post-link scripts), and that code runs as
/// the operator with filesystem access, so hiding the environment would be
/// cosmetic rather than a security boundary. Clearing it would instead
/// break legitimate provisioning that depends on proxy, pip/conda mirror,
/// and CA-certificate variables the engine cannot enumerate per tool.
/// The real boundary is the workflow-trust decision: do not run workflows
/// you do not trust. Documented in
/// `docs/guide/src/reference/environment-system.md`.
fn env_tooling_shell_command(script: &str, workdir: &Path) -> Command {
    let mut cmd = Command::new("sh");
    cmd.kill_on_drop(true) // #524: die with the aborted task
        .arg("-c")
        .arg(script)
        .current_dir(workdir);
    cmd
}

/// Ambient variables re-admitted from the engine process into every rule
/// (and hook) shell (issue #1108, RB-15). Rule shells do NOT inherit the
/// engine's environment: `apply_rule_env_allowlist` clears it, so a rule
/// shell cannot read the engine's own credentials, proxy settings, or
/// arbitrary host state. That guarantee is rule-shell-only: environment
/// SETUP spawns deliberately keep the full ambient environment as an
/// accepted risk (issue #1174 — see `env_tooling_shell_command`).
/// `PATH`/`HOME`/`LANG` are the minimum a POSIX shell and the tooling it
/// invokes need to function; `LC_*` is handled separately by dynamic
/// prefix so a new locale variable needs no edit here.
pub const RULE_ENV_ALLOWLIST: &[&str] = &["PATH", "HOME", "LANG"];

/// Ambient variables re-admitted into a rule shell **only when that rule
/// runs through a local container runtime** — docker or
/// singularity/apptainer — which the engine itself invokes as a host
/// binary inside the otherwise env-cleared rule shell (issue #1173, RB-15
/// residual).
///
/// These names configure the container CLI's daemon/cache plumbing, not the
/// workflow: dropping them silently rerouted a pre-#1113 remote-daemon
/// setup to the default local socket, with no hint. The admission is a
/// deliberate, documented trade — the engine cannot run a remote daemon or
/// reuse an operator cache it cannot see — and it never widens the bare
/// (non-container) path's allowlist.
///
/// Exact names, deliberately NOT a `DOCKER_*`/`APPTAINER_*` prefix:
/// prefix admission would re-admit unknown future credential-bearing
/// variables (`DOCKER_AUTH_CONFIG`, …). Anything else needs a rule-level
/// `envvars` entry or the operator's `OXO_FLOW_ENV_PASSTHROUGH`.
/// `PODMAN_*` is absent because no podman backend is wired.
pub const CONTAINER_DAEMON_ENV_VARS: &[&str] = &[
    // Docker CLI: remote daemon endpoint, client config dir, TLS material,
    // build backend.
    "DOCKER_HOST",
    "DOCKER_CONFIG",
    "DOCKER_CERT_PATH",
    "DOCKER_TLS_VERIFY",
    "DOCKER_BUILDKIT",
    // Apptainer / Singularity: image and build caches, extra bind mounts,
    // scratch and local cache dirs (both spellings — upstream renamed the
    // SINGULARITY_* variables, deployments still set either).
    "APPTAINER_CACHEDIR",
    "SINGULARITY_CACHEDIR",
    "APPTAINER_BIND",
    "SINGULARITY_BIND",
    "APPTAINER_TMPDIR",
    "SINGULARITY_TMPDIR",
    "APPTAINER_LOCALCACHEDIR",
    "SINGULARITY_LOCALCACHEDIR",
];

/// Escape hatch for ambient variables a workflow legitimately needs
/// (issue #1108): a comma-separated list of names, each re-admitted from
/// the engine's environment into rule shells.
///
/// An environment variable rather than a new `[engine]` TOML key: the need
/// is host/invocation-specific (site modules, `LD_LIBRARY_PATH`, a
/// license-server variable), so it belongs to the operator's environment
/// rather than a portable workflow file, and it mirrors the existing
/// `OXO_FLOW_*` override pattern (`OXO_FLOW_TMPDIR`,
/// `OXO_FLOW_HOOK_TIMEOUT_SECS`). Names that are not set in the engine's
/// environment are silently ignored.
const ENV_PASSTHROUGH_ENV: &str = "OXO_FLOW_ENV_PASSTHROUGH";

/// Parse the comma-separated `OXO_FLOW_ENV_PASSTHROUGH` list: trim
/// whitespace, drop empty entries. Extracted as a pure function so tests
/// exercise it without process-global mutation, and `pub` (re-exported from
/// `executor`) so the web spawn path re-admits the SAME named variables the
/// operator listed — forwarding only the list would leave the CLI child's
/// ambient without their values (review of RB-01a, #1241).
pub fn parse_env_passthrough(raw: Option<&str>) -> Vec<String> {
    let Some(raw) = raw else {
        return Vec::new();
    };
    raw.split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The operator's `OXO_FLOW_ENV_PASSTHROUGH` names, as `Vec<String>`.
/// `pub(crate)` so the cluster script generators reuse the exact same list
/// instead of retyping it (issue #1108, RB-15; invariant "Reuse, never
/// retype").
pub(crate) fn env_passthrough_names() -> Vec<String> {
    parse_env_passthrough(std::env::var(ENV_PASSTHROUGH_ENV).ok().as_deref())
}

/// The minimal `Command` surface the environment-allowlist policy drives,
/// implemented for both `std::process::Command` and
/// `tokio::process::Command` so the policy is defined exactly once
/// (invariant "Reuse, never retype") and callable from every shell spawn
/// site: the executor's rule/hook shells (tokio) and the CLI's
/// reference-build and batch shells (one of each, issue #1233).
///
/// Method names (`clear_env` / `put_env` / `put_envs`) deliberately differ
/// from the inherent `env_clear` / `env` / `envs` so each impl delegates to
/// the inherent method without recursing into the trait.
pub trait RuleEnvCommand {
    /// Drop every inherited variable (the inherent `env_clear`).
    fn clear_env(&mut self);
    /// Set one variable (the inherent `env`).
    fn put_env(&mut self, key: &std::ffi::OsStr, value: &std::ffi::OsStr);
    /// Set every declared variable (the inherent `envs`); declared values
    /// are applied last and win over every ambient source.
    fn put_envs(&mut self, envs: &HashMap<String, String>);
}

impl RuleEnvCommand for std::process::Command {
    fn clear_env(&mut self) {
        self.env_clear();
    }
    fn put_env(&mut self, key: &std::ffi::OsStr, value: &std::ffi::OsStr) {
        self.env(key, value);
    }
    fn put_envs(&mut self, envs: &HashMap<String, String>) {
        self.envs(envs);
    }
}

impl RuleEnvCommand for tokio::process::Command {
    fn clear_env(&mut self) {
        self.env_clear();
    }
    fn put_env(&mut self, key: &std::ffi::OsStr, value: &std::ffi::OsStr) {
        self.env(key, value);
    }
    fn put_envs(&mut self, envs: &HashMap<String, String>) {
        self.envs(envs);
    }
}

/// Rebuild a rule/hook shell's environment from scratch (issue #1108,
/// RB-15): `env_clear()` drops everything the engine process carries —
/// API tokens, cloud credentials, proxy settings, the operator's shell —
/// and only these reach the child:
///
/// 1. the ambient allowlist ([`RULE_ENV_ALLOWLIST`] plus every `LC_*`),
/// 2. any `ENV_PASSTHROUGH_ENV` names the operator opted in,
/// 3. [`CONTAINER_DAEMON_ENV_VARS`] when `container_daemon` is set — the
///    rule's environment kind is docker/singularity, so the engine is
///    about to invoke that CLI from this very shell (issue #1173), and
/// 4. the declared `envs` map last, so a rule's own `envvars`
///    (and the sensitive-value + `TMPDIR`/`TMP`/`TEMP` injection layered
///    onto it by the caller) always wins over every ambient source.
///
/// Shared by every rule-shell spawn site: `spawn_rule_shell` is the one
/// choke point covering the rule command, `pre_exec`, rule-level hooks,
/// and workflow-level hooks, so this policy is defined exactly once
/// (invariant "Reuse, never retype"). Env setup/teardown/verify commands
/// (`sh -c` for conda/pixi/venv tooling) deliberately do NOT go through
/// this helper — they are engine tooling, not workflow-authored commands.
///
/// `container_daemon` must be `true` only for rules whose environment
/// kind is docker or singularity; the bare path's allowlist never widens.
pub fn apply_rule_env_allowlist<C: RuleEnvCommand>(
    cmd: &mut C,
    envs: &HashMap<String, String>,
    container_daemon: bool,
) {
    apply_rule_env_allowlist_with(cmd, envs, &env_passthrough_names(), container_daemon);
}

/// The policy body of [`apply_rule_env_allowlist`], with the operator
/// passthrough list passed in explicitly. Split out so tests can assert the
/// re-admission rule against a synthetic list — `std::env::set_var` is
/// process-wide, and this crate is `#![forbid(unsafe_code)]`, so tests may
/// not mutate the ambient environment to drive the escape hatch. Production
/// always reaches this through [`apply_rule_env_allowlist`].
pub(crate) fn apply_rule_env_allowlist_with<C: RuleEnvCommand>(
    cmd: &mut C,
    envs: &HashMap<String, String>,
    passthrough: &[String],
    container_daemon: bool,
) {
    apply_rule_env_allowlist_from(cmd, envs, passthrough, container_daemon, &|name| {
        std::env::var_os(name)
    });
}

/// The decision-making body of [`apply_rule_env_allowlist_with`] with the
/// ambient environment injected: production passes `std::env::var_os`, and
/// tests pass a synthetic map so they can assert admission **values** of
/// variables (`DOCKER_HOST`, …) the test process does not normally carry
/// without `std::env::set_var` (unsafe in edition 2024; this crate forbids
/// unsafe code).
///
/// Scope of the injection: every name-addressed lookup (`RULE_ENV_ALLOWLIST`,
/// passthrough, container-daemon names) goes through `ambient`. The `LC_*`
/// family is matched by PREFIX and therefore still enumerates the real
/// `std::env::vars_os()` — tests that observe the child environment can see
/// the developer's own locale variables, but no production behavior depends
/// on the injection for that branch.
fn apply_rule_env_allowlist_from<C: RuleEnvCommand>(
    cmd: &mut C,
    envs: &HashMap<String, String>,
    passthrough: &[String],
    container_daemon: bool,
    ambient: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) {
    cmd.clear_env();
    for (key, value) in rule_shell_env_vars(envs, passthrough, container_daemon, ambient) {
        cmd.put_env(&key, &value);
    }
}

/// The exact environment a rule shell receives (issue #1108, RB-15), as an
/// ordered `(name, value)` list: ambient allowlist, `LC_*`, operator
/// passthrough, optional container-daemon variables, then declared `envvars`
/// last. Shared by [`apply_rule_env_allowlist_from`] and the HPC module
/// verification probe (issue #1656) so verification and execution see the
/// same `PATH`/`HOME`/`LANG`/passthrough/declared environment.
pub(crate) fn rule_shell_env_vars(
    envs: &HashMap<String, String>,
    passthrough: &[String],
    container_daemon: bool,
    ambient: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    use std::ffi::OsString;
    let mut vars: Vec<(OsString, OsString)> = Vec::new();
    // Ambient allowlist: the bare minimum a POSIX shell needs. `var_os`
    // (not `var`) so a non-UTF-8 value is passed through verbatim.
    for key in RULE_ENV_ALLOWLIST {
        if let Some(value) = ambient(key) {
            vars.push((OsString::from(key), value));
        }
    }
    // Locale family (`LC_ALL`, `LC_CTYPE`, `LC_MESSAGES`, …): matched by
    // prefix so a new `LC_*` variable needs no edit here.
    for (key, value) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("LC_") {
            vars.push((key, value));
        }
    }
    // Operator escape hatch: re-admit named ambient variables.
    for name in passthrough {
        if let Some(value) = ambient(name) {
            vars.push((OsString::from(name), value));
        }
    }
    // Container-daemon plumbing (issue #1173): only a rule the engine runs
    // through a local docker/apptainer CLI gets these; a bare rule's shell
    // stays strictly on the base allowlist.
    if container_daemon {
        for name in CONTAINER_DAEMON_ENV_VARS {
            if let Some(value) = ambient(name) {
                vars.push((OsString::from(name), value));
            }
        }
    }
    // Declared environment last — it overrides every ambient source above.
    for (key, value) in envs {
        vars.push((OsString::from(key), OsString::from(value)));
    }
    vars
}

/// Spawn a rule command under `bash -c`, falling back to `sh -c` on
/// systems without bash (minimal containers). Upstream workflows rely on
/// bash features (process substitution `<(…)`, brace expansion) that
/// POSIX `sh` rejects; the bare execution path (no conda/docker/singularity
/// wrapping) must run under bash when available.
///
/// The fallback is logged once per process so operators can spot it.
pub(super) fn spawn_rule_shell(
    cmd: &str,
    workdir: &std::path::Path,
    envs: &HashMap<String, String>,
    container_daemon: bool,
) -> std::io::Result<tokio::process::Child> {
    fn shell_command(
        shell: &str,
        shell_args: &[&str],
        cmd: &str,
        workdir: &std::path::Path,
        envs: &HashMap<String, String>,
        container_daemon: bool,
    ) -> tokio::process::Command {
        let mut c = tokio::process::Command::new(shell);
        // #524: an aborted task (run abort, SIGINT) drops its in-flight
        // Command future — without kill_on_drop the spawned child survives
        // as an orphan. The main loop's child is additionally registered in
        // active_pids for the explicit tree kill; this is the
        // task-lifetime backstop that also covers pre_exec and hooks.
        c.kill_on_drop(true);
        c.args(shell_args);
        c.arg("-c").arg(cmd).current_dir(workdir);
        // Issue #1108 (RB-15): rule shells get a cleared environment plus
        // the shared allowlist — never the engine's ambient environment.
        // Issue #1173: a container rule additionally admits the docker/
        // apptainer daemon config the wrapper CLI is about to read.
        apply_rule_env_allowlist(&mut c, envs, container_daemon);
        // stdin is explicitly null (issue #101): tokio's default is INHERIT,
        // so a TTY-launched `oxo-flow run` would hand the terminal to every
        // rule — stdin-polling tools can park forever on it. Null stdin is
        // the batch-tool contract (what cluster submit scripts do with
        // </dev/null).
        c.stdin(Stdio::null());
        c.stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }
    // Rule shells are batch shells: pass `--noprofile --norc` for bash so a
    // denied `$HOME`/`/etc` (the web sandbox, RB-01) cannot break startup by
    // sourcing rc files. The sh fallback takes no such flags.
    match shell_command(
        "bash",
        &["--noprofile", "--norc"],
        cmd,
        workdir,
        envs,
        container_daemon,
    )
    .spawn()
    {
        Ok(child) => Ok(child),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            warn_shell_fallback_once();
            shell_command("sh", &[], cmd, workdir, envs, container_daemon).spawn()
        }
        Err(e) => Err(e),
    }
}

/// Bytes of a rule's stdout/stderr kept verbatim from the head of the
/// stream (the tool banner, the first error).
const CAPTURE_HEAD_BYTES: usize = 1 << 20;
/// Bytes kept from the tail of the stream — the last error / stack trace is
/// what diagnosis needs from a long log. Head + tail ≈ 2 MiB per stream.
const CAPTURE_TAIL_BYTES: usize = 1 << 20;

/// Bounded capture of one stream: the first [`CAPTURE_HEAD_BYTES`] and the
/// last `tail_window` bytes, with the dropped middle replaced by a marker
/// line when rendering. The tail window defaults to [`CAPTURE_TAIL_BYTES`]
/// and widens via [`ExecutorConfig::output_tail_bytes`] (issue #719)
/// so a larger checkpoint tail can actually be captured.
///
/// The engine used to buffer a rule's whole output (`wait_with_output`)
/// and then copy it again — a rule streaming GBs OOMed the engine before
/// any diagnostic reached the user. The cap is applied at the capture
/// boundary, so masking, the checkpoint's `stderr_tail`, the report and
/// the web UI all see the same bounded text.
#[derive(Debug)]
struct CappedCapture {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    /// Total bytes seen, kept or dropped.
    total: u64,
    /// Window kept from the stream tail; at least [`CAPTURE_TAIL_BYTES`].
    tail_window: usize,
}

impl Default for CappedCapture {
    fn default() -> Self {
        Self {
            head: Vec::new(),
            tail: std::collections::VecDeque::new(),
            total: 0,
            tail_window: CAPTURE_TAIL_BYTES,
        }
    }
}

impl CappedCapture {
    /// Capture with the tail window widened to `tail_bytes` when it exceeds
    /// the default — the checkpoint tail must not ask for bytes the capture
    /// already dropped. Values at or below the default keep the 2 MiB
    /// steady-state RAM bound per stream.
    fn with_tail_bytes(tail_bytes: usize) -> Self {
        Self {
            tail_window: tail_bytes.max(CAPTURE_TAIL_BYTES),
            ..Self::default()
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len() as u64;
        let head_room = CAPTURE_HEAD_BYTES.saturating_sub(self.head.len());
        let take = head_room.min(bytes.len());
        self.head.extend_from_slice(&bytes[..take]);
        let rest = &bytes[take..];
        if rest.is_empty() {
            return;
        }
        self.tail.extend(rest.iter().copied());
        let overflow = self.tail.len().saturating_sub(self.tail_window);
        self.tail.drain(..overflow);
    }

    /// Render to text, inserting the truncation marker between head and
    /// tail when the middle was dropped. Truncation is announced here (so
    /// it lands in the job record) and logged once per stream.
    fn into_string(self) -> String {
        let kept = self.head.len() + self.tail.len();
        if self.total as usize <= kept {
            return String::from_utf8_lossy(&self.head).into_owned();
        }
        let dropped = self.total as usize - kept;
        let mut out = String::from_utf8_lossy(&self.head).into_owned();
        out.push_str(&format!(
            "\n[oxo-flow] output truncated: {dropped} bytes dropped \
             (capture capped at {} MiB)\n",
            (CAPTURE_HEAD_BYTES + self.tail_window) / (1 << 20)
        ));
        let tail: Vec<u8> = self.tail.into_iter().collect();
        out.push_str(&String::from_utf8_lossy(&tail));
        out
    }
}

/// Read one pipe to EOF, feeding the bounded capture.
async fn drain_capped(
    pipe: Option<impl tokio::io::AsyncRead + Unpin>,
    capture: &mut CappedCapture,
) -> std::io::Result<()> {
    use tokio::io::AsyncReadExt;
    let Some(mut pipe) = pipe else {
        return Ok(());
    };
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        let n = pipe.read(&mut buf).await?;
        if n == 0 {
            return Ok(());
        }
        capture.push(&buf[..n]);
    }
}

/// Hook timeout (H-3): the rule path times out; a hook that hangs must
/// not hang the run forever either. `OXO_FLOW_HOOK_TIMEOUT_SECS`
/// overrides; invalid or `0` values fall back to the default so a typo
/// can never disable the abort.
const DEFAULT_HOOK_TIMEOUT_SECS: u64 = 300;

fn hook_timeout_duration() -> std::time::Duration {
    let secs = std::env::var("OXO_FLOW_HOOK_TIMEOUT_SECS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|secs| *secs > 0)
        .unwrap_or(DEFAULT_HOOK_TIMEOUT_SECS);
    std::time::Duration::from_secs(secs)
}

/// What [`wait_bounded`] observed for one spawned child.
struct BoundedWait {
    /// `None` when the timeout tripped before the child exited.
    status: Option<std::process::ExitStatus>,
    stderr: String,
    timed_out: bool,
}

/// Bounded wait for a spawned child (H-3): the rule path caps capture and
/// times out, but hooks and env setup used `wait_with_output()` /
/// `.output().await` — unbounded memory and, for hooks, no timeout at all,
/// so a chatty hook OOMed the engine and a hung hook froze the run.
/// Drain both pipes through [`CappedCapture`] and, when `timeout` is
/// `Some`, abandon the wait at the deadline (dropping the joined future
/// kills the child via `kill_on_drop`).
async fn wait_bounded(
    mut child: tokio::process::Child,
    timeout: Option<std::time::Duration>,
) -> std::io::Result<BoundedWait> {
    // stdout is drained (a full pipe would deadlock the child) but only
    // stderr is rendered — hooks and env setup diagnose through stderr.
    let mut stdout_cap = CappedCapture::default();
    let mut stderr_cap = CappedCapture::default();
    let wait = async {
        let (stdout_result, stderr_result) = tokio::join!(
            drain_capped(child.stdout.take(), &mut stdout_cap),
            drain_capped(child.stderr.take(), &mut stderr_cap),
        );
        let status = child.wait().await?;
        stdout_result?;
        stderr_result?;
        std::io::Result::Ok(status)
    };
    let waited = match timeout {
        Some(limit) => match tokio::time::timeout(limit, wait).await {
            Ok(result) => result.map(Some),
            Err(_elapsed) => Ok(None),
        },
        None => wait.await.map(Some),
    };
    let status = waited?;
    let timed_out = status.is_none();
    Ok(BoundedWait {
        stderr: stderr_cap.into_string(),
        status,
        timed_out,
    })
}

/// Emit the bash→sh fallback warning at most once per process.
fn warn_shell_fallback_once() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static WARNED: AtomicBool = AtomicBool::new(false);
    if !WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!("bash not found on PATH — falling back to sh -c for shell commands");
    }
}

/// Print a shell-safety warning once per (rule, pattern description) pair
/// instead of once per render site (#890 string batch): every wildcard
/// instance of a fan-out rule shares the template's idioms and the same
/// command renders at multiple sites (shell + hooks), so the identical
/// warning used to re-print per site and per instance (each instance's
/// warning embeds its own rendered command, so keying on the full
/// warning text would never dedupe). `rule` is the caller's rule name —
/// for expanded instances that is the instance name, so callers dedupe
/// per instance. Different patterns in the same rule each still print
/// once. The set lives for the process lifetime — a run is one process,
/// and it is bounded by the pattern count times rule count, not by run
/// length. A poisoned lock (a panic while holding it) is recovered from
/// rather than silently suppressing every future warning.
/// Validate one rendered command: instance-binding injection (issue #276),
/// workdir-scoped deletion safety (issue #428), and batched sanitize
/// warnings (issue #890 — each distinct pattern emits once per rule).
/// Shared by the initial environment wrap and the issue #1011 degraded
/// re-wrap (`LocalExecutor::rewrap_if_pixi_degraded`).
///
/// `_cmd` is the WRAPPED command (environment + optional numactl); all three
/// checks inspect `user_cmd` — the rendered rule shell BEFORE wrapping — so
/// the engine's own wrapper escaping can neither hide user content (conda/pixi
/// `'\''` hiding an apostrophe-bearing wildcard value containing `$(` or a
/// backtick from the binding check, issue #1603) nor add text of its own
/// (`$(id -u)`, bash shim `>/dev/null`, journey L2) that produces false
/// errors or INFO notes. The wrapped-command parameter stays in the signature
/// for the per-resolved-command call sites.
fn validate_rendered_command(
    rule: &Rule,
    _cmd: &str,
    user_cmd: &str,
    wildcard_values: &HashMap<String, String>,
    workdir: &Path,
    declared_output_roots: &[PathBuf],
) -> Result<()> {
    validate_instance_bindings(user_cmd, wildcard_values)?;
    // Workdir-aware check (issue #428): `rm -rf <workdir>/...` with an
    // absolute {config.out_dir} is a legitimate output cleanup idiom;
    // deletions outside the workdir stay hard errors — except under a
    // DECLARED output root (issue #1675 part 2: an absolute external
    // out_dir's stale-output cleanup).
    validate_shell_safety_in_workdir_with_declared(user_cmd, workdir, declared_output_roots)?;
    // #890 string batch: every wildcard instance of the same rule shares
    // the template's idioms, so the identical warning would re-print once
    // per instance (hundreds of lines for a fan-out rule). Emit each
    // distinct pattern once per rule instead — keyed on the pattern
    // description, because the rendered warning embeds the instance's own
    // command and would never collide. The rule's stderr still carries the
    // first instance's copy.
    for (pattern, warning) in user_command_warnings(user_cmd) {
        emit_once_per_rule(&rule.name, &pattern, |_| {
            tracing::info!(rule = %rule.name, "{warning}");
        });
    }
    Ok(())
}

/// Suspicious-idiom scan source for a rule: the rendered USER command,
/// never the engine-generated environment wrapper (journey L2). User
/// content still flows into it — wildcard/config expansion happens before
/// wrapping — so injected substitutions remain detectable.
fn user_command_warnings(user_cmd: &str) -> Vec<(String, String)> {
    sanitize_shell_command_detailed(user_cmd)
}

fn emit_once_per_rule(rule: &str, pattern: &str, emit: impl FnOnce(&str)) {
    use std::collections::HashSet;
    use std::sync::Mutex;
    static SEEN: LazyLock<Mutex<HashSet<(String, String)>>> =
        LazyLock::new(|| Mutex::new(HashSet::new()));
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if seen.insert((rule.to_string(), pattern.to_string())) {
        emit(pattern);
    }
}

/// Create a rule's output/log/scratch parent directory synchronously.
///
/// Directory creation is a handful of fast syscalls; routing it through
/// tokio's blocking pool meant failures surfaced as the opaque
/// "background task failed" (observed repeatedly in live runs), hiding
/// the real error (ENOSPC, EACCES, …) from operators.
fn create_rule_dir(path: &Path, rule: &Rule, what: &str) -> Result<()> {
    std::fs::create_dir_all(path).map_err(|e| OxoFlowError::Execution {
        rule: rule.name.clone(),
        message: format!("failed to create {what} directory {}: {e}", path.display()),
    })
}

/// Directory-name-safe rule names: alphanumerics plus `. _ -` survive,
/// everything else becomes `_` (rule names admit `:` per `Rule::validate`,
/// which is not a safe directory character everywhere).
pub(super) fn sanitize_dir_component(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Make a container wrapper (docker / singularity) for a scratch rule see
/// both the main workdir (absolute input paths) and the scratch dir, and
/// run inside the scratch.
///
/// The container backends wrap commands as plain shell strings that
/// bind-mount only the executor workdir (environment.rs). Scratch rules
/// need an additional scratch bind and — for docker — the `-w` working
/// directory switched to the scratch dir. Only the prefix before the
/// first ` sh -c '` is touched (with the bash re-exec shim that is the
/// shim's own `sh -c`, which still precedes all mounts), so a user command
/// that coincidentally contains the same tokens is never rewritten.
/// Non-container wrappers pass through unchanged.
pub(super) fn fixup_container_wrapper(
    wrapped: &str,
    kind: &str,
    workdir: &Path,
    scratch: &Path,
) -> String {
    let workdir_str = workdir.display().to_string();
    let scratch_str = scratch.display().to_string();
    let (prefix, rest) = match wrapped.find(" sh -c '") {
        Some(i) => (&wrapped[..i], &wrapped[i..]),
        None => (wrapped, ""),
    };
    // The backends single-quote host paths (`-v '/a b':'/a b'`) so a workdir
    // with a space cannot split the mount; hand-built wrappers (and the
    // tests pinning this helper) use the unquoted form. Detect which form
    // this wrapper carries and emit the same one — matching only the
    // unquoted form silently dropped the scratch bind for every real
    // container wrapper.
    let q = crate::environment::escape_for_sh_single_quote;
    let fixed = match kind {
        "docker" => {
            let quoted =
                prefix.contains(&format!("-v '{}':'{}'", q(&workdir_str), q(&workdir_str)));
            let main_mount = if quoted {
                format!("-v '{}':'{}'", q(&workdir_str), q(&workdir_str))
            } else {
                format!("-v {workdir_str}:{workdir_str}")
            };
            if !prefix.contains(&main_mount) {
                tracing::warn!(
                    wrapper = %prefix,
                    "docker wrapper lacks the expected workdir mount — scratch dir will not be mounted"
                );
                return wrapped.to_string();
            }
            let (scratch_mount, w_flag, scratch_w) = if quoted {
                (
                    format!("-v '{}':'{}'", q(&scratch_str), q(&scratch_str)),
                    format!("-w '{}'", q(&workdir_str)),
                    format!("-w '{}'", q(&scratch_str)),
                )
            } else {
                (
                    format!("-v {scratch_str}:{scratch_str}"),
                    format!("-w {workdir_str}"),
                    format!("-w {scratch_str}"),
                )
            };
            prefix
                .replace(&main_mount, &format!("{main_mount} {scratch_mount}"))
                .replace(&w_flag, &scratch_w)
        }
        "singularity" => {
            let quoted = prefix.contains(&format!(
                "--bind '{}':'{}'",
                q(&workdir_str),
                q(&workdir_str)
            ));
            let main_bind = if quoted {
                format!("--bind '{}':'{}'", q(&workdir_str), q(&workdir_str))
            } else {
                format!("--bind {workdir_str}:{workdir_str}")
            };
            if !prefix.contains(&main_bind) {
                tracing::warn!(
                    wrapper = %prefix,
                    "singularity wrapper lacks the expected workdir bind — scratch dir will not be mounted"
                );
                return wrapped.to_string();
            }
            let scratch_bind = if quoted {
                format!("--bind '{}':'{}'", q(&scratch_str), q(&scratch_str))
            } else {
                format!("--bind {scratch_str}:{scratch_str}")
            };
            prefix.replace(&main_bind, &format!("{main_bind} {scratch_bind}"))
        }
        _ => return wrapped.to_string(),
    };
    format!("{fixed}{rest}")
}

/// Move a file or directory, falling back to an atomic copy+delete when a
/// plain rename fails (e.g. scratch and workdir live on different
/// filesystems).
///
/// The fallback is crash-safe (issue #194 §2.5): content lands in a
/// temporary sibling of `dest` on the DESTINATION filesystem, is fsynced,
/// then renamed into place with the parent directory fsynced. A crash at
/// any point leaves either nothing at `dest` or the complete copy — never
/// a truncated output, which the direct copy this replaced could leave
/// behind when the run died mid-copy.
async fn move_path(src: &Path, dest: &Path) -> std::io::Result<()> {
    match tokio::fs::rename(src, dest).await {
        Ok(()) => Ok(()),
        Err(_) => {
            // The rename failure IS the cross-filesystem case (M-2): the
            // copy is exactly the unbounded, not-local work the sync
            // recursion must not run on a tokio worker. Off-thread with
            // owned paths; an aborted task drops the future (the spawn is
            // best-effort, the copy is the payload).
            let src = src.to_path_buf();
            let dest = dest.to_path_buf();
            let src_after_copy = src.clone();
            tokio::task::spawn_blocking(move || copy_tree_atomic(&src, &dest))
                .await
                .unwrap_or_else(|join_error| {
                    Err(std::io::Error::other(format!(
                        "cross-filesystem output copy task failed: {join_error}"
                    )))
                })?;
            remove_tree(&src_after_copy).await
        }
    }
}

/// Copy a file or directory tree onto `dest` atomically: into a temporary
/// sibling first, fsync, rename over the target, fsync the parent dir.
pub(super) fn copy_tree_atomic(src: &Path, dest: &Path) -> std::io::Result<()> {
    let tmp = sibling_tmp_path(dest);
    if let Err(e) = copy_tree(src, &tmp) {
        discard_tmp(&tmp);
        return Err(e);
    }
    if let Err(e) = sync_path(&tmp) {
        discard_tmp(&tmp);
        return Err(e);
    }
    // `rename(2)` refuses to replace a non-empty directory (ENOTEMPTY), so a
    // scratch rule whose output is a directory failed on its second run and a
    // cached directory output could never be restored (audit finding). The
    // freshly built tree is authoritative: clear the destination directory
    // first. File destinations keep rename's normal overwrite semantics.
    if tmp.is_dir()
        && dest.is_dir()
        && let Err(e) = std::fs::remove_dir_all(dest)
    {
        discard_tmp(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, dest) {
        discard_tmp(&tmp);
        return Err(e);
    }
    sync_parent_dir(dest)
}

/// `{dest}.oxo-tmp` — a sibling of the destination, so the final rename
/// never crosses filesystems. Concurrent moves to the same destination do
/// not occur (scratch dirs are per-instance unique), so the fixed suffix
/// cannot collide.
fn sibling_tmp_path(dest: &Path) -> PathBuf {
    let mut name = dest
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".oxo-tmp");
    dest.with_file_name(name)
}

/// Best-effort removal of a failed atomic-copy temporary path (file or
/// directory) — cleanup failure must never mask the original error.
fn discard_tmp(path: &Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_dir_all(path);
}

/// fsync a path's contents. Opening a directory handle is not portable
/// (Windows), so a failed open of a directory degrades to a debug note
/// instead of failing the move. Thin alias for the shared primitive so the
/// directory-copy path and the file staged-write path share one
/// implementation ([`crate::atomic_file::sync_path`]).
fn sync_path(path: &Path) -> std::io::Result<()> {
    crate::atomic_file::sync_path(path)
}

/// fsync the parent directory so the rename itself is durable; on
/// platforms that cannot open a directory handle this is best-effort.
/// Alias for the shared primitive
/// ([`crate::atomic_file::sync_parent_dir`]).
fn sync_parent_dir(path: &Path) -> std::io::Result<()> {
    crate::atomic_file::sync_parent_dir(path)
}

/// Recursively copy a file or directory tree. Synchronous `std::fs`
/// avoids an infinitely sized future that a recursive `async fn` would
/// need to box — and every production caller (`move_path`'s
/// cross-filesystem fallback, the atomic copy) runs under
/// `spawn_blocking`, so the blocking recursion never sits on a tokio
/// worker (M-2). Callers that add new production paths must do the same.
pub(super) fn copy_tree(src: &Path, dest: &Path) -> std::io::Result<()> {
    let meta = std::fs::metadata(src)?;
    if meta.is_dir() {
        std::fs::create_dir_all(dest)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_tree(&entry.path(), &dest.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(src, dest).map(|_| ())
    }
}

/// Remove a file or directory tree; a missing path is not an error.
async fn remove_tree(path: &Path) -> std::io::Result<()> {
    let meta = match tokio::fs::metadata(path).await {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.is_dir() {
        tokio::fs::remove_dir_all(path).await
    } else {
        tokio::fs::remove_file(path).await
    }
}

/// Append a diagnostic note to a job record's stderr, creating the field
/// when the rule produced no stderr at all.
/// Mask sensitive values in captured output (issue #99 B1).
///
/// Runner-side masking, GitHub-Actions-style: every occurrence of each
/// value is replaced with `***` before the text lands in the job record
/// (checkpoint, report, AI recovery, web). Every NON-EMPTY value is
/// masked — 3-character credentials are rare but real, and masking has no
/// false-positive cost for keys the user declared sensitive (issue #136).
/// Values of 4+ characters (`MASK_VARIANT_MIN_LEN`) also mask their encoded
/// forms — base64 (standard and URL-safe), percent-encoding, and JSON
/// string escaping — so a secret embedded in structured output is
/// redacted too (issue #194 §1.4).
pub fn mask_sensitive(text: &str, values: &[String]) -> String {
    if text.is_empty() || values.is_empty() {
        return text.to_string();
    }
    let mut masked = text.to_string();
    for value in values {
        if value.is_empty() {
            continue;
        }
        masked = masked.replace(value.as_str(), "***");
        if value.len() >= MASK_VARIANT_MIN_LEN {
            for variant in sensitive_variants(value) {
                masked = masked.replace(&variant, "***");
            }
        }
    }
    masked
}

/// Environment-variable namespace for secrets handed to rules OUTSIDE the
/// command line (audit A1): each routed value becomes
/// `{SENSITIVE_ENV_BASE}_{index}` (e.g. `OXO_FLOW_SENSITIVE_0`).
pub const SENSITIVE_ENV_BASE: &str = "OXO_FLOW_SENSITIVE";

/// The environment variable name for the `index`-th routed secret.
fn sensitive_env_name(index: usize) -> String {
    format!("{SENSITIVE_ENV_BASE}_{index}")
}

/// Extra variable names a routed sensitive value must also be exported under
/// for a container environment kind (issue #1120 / ledger RB-12).
///
/// Singularity/apptainer read the container-side environment from
/// `SINGULARITYENV_<name>` (deprecated but honored) and
/// `APPTAINERENV_<name>` variables in the CLI's own environment — the local
/// spawn path and the HPC env file must spell the aliases identically, so the
/// table lives here once. Docker forwards by name (`docker run -e <name>`)
/// and every other backend needs nothing.
pub fn sensitive_env_aliases(name: &str, env_kind: &str) -> Vec<String> {
    if env_kind == "singularity" {
        vec![
            format!("APPTAINERENV_{name}"),
            format!("SINGULARITYENV_{name}"),
        ]
    } else {
        Vec::new()
    }
}

/// The sensitive-routing variable names a rendered command references
/// (issue #1120, audit RB-12).
///
/// After `route_sensitive_values_through_env` rewrites a command, every
/// routed secret is referenced as `${OXO_FLOW_SENSITIVE_n}`. Container and
/// cloud artifacts cannot carry the value, so each backend's artifact
/// builder (docker `-e`, singularity/apptainer `*ENV_` prefix, k8s
/// `secretKeyRef`, GCP `secretVariables`) must first discover which names
/// to forward. This is the ONE scanner they all share — a per-backend copy
/// would drift from the numbering `route_sensitive_values_through_env`
/// assigns. Returned in sorted order so generated manifests are
/// order-independent (BTreeSet, not HashSet).
pub fn sensitive_env_refs(cmd: &str) -> Vec<String> {
    let needle = format!("{SENSITIVE_ENV_BASE}_");
    let mut names = std::collections::BTreeSet::new();
    let mut rest = cmd;
    while let Some(pos) = rest.find(&needle) {
        let after = &rest[pos + needle.len()..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        rest = &after[digits.len()..];
        if !digits.is_empty() {
            names.insert(format!("{SENSITIVE_ENV_BASE}_{digits}"));
        }
    }
    names.into_iter().collect()
}

/// Route declared sensitive values out of a rendered command and into the
/// child process environment (audit A1).
///
/// `/proc/<pid>/cmdline` is world-readable, so a secret embedded in the
/// `sh -c` argv is exposed to every local user through `ps`; a process
/// environment is readable only by its owner (and root). Every occurrence
/// of a routed value is replaced by a shell reference to a numbered
/// variable that the spawn site injects, and the variable → value map is
/// returned alongside the rewritten command.
///
/// Occurrences inside single quotes are spliced out of the quoting span
/// (`'x'"${VAR}"'y'`) because `$VAR` would not expand there. Values shorter
/// than the 4-character `MASK_VARIANT_MIN_LEN` floor stay on the command
/// line: a 2-3 character secret collides with ordinary command text too
/// easily to rewrite safely.
pub(crate) fn route_sensitive_values_through_env(
    cmd: &str,
    values: &[String],
) -> (String, HashMap<String, String>) {
    let bindings = sensitive_bindings(values);
    route_sensitive_values_with_bindings(cmd, &bindings)
}

/// The stable `VAR -> value` bindings for a run's declared sensitive values.
///
/// Numbering is derived from the VALUE LIST, not from what happens to appear
/// in one command, so the same value keeps the same variable name in every
/// rule, every array element, and every artifact (issue #1120 / RB-12). A
/// per-command numbering would let two instances bind `OXO_FLOW_SENSITIVE_0`
/// to different values once a backend projects the name into a shared Secret.
///
/// Longest first so a value that contains another claims its own occurrences
/// before the shorter one does, then lexically for deterministic numbering.
/// Values shorter than the `MASK_VARIANT_MIN_LEN` floor are excluded (they
/// stay on the command line: they collide with ordinary command text too
/// easily to rewrite safely).
pub fn sensitive_bindings(values: &[String]) -> Vec<(String, String)> {
    let mut ordered: Vec<&String> = values
        .iter()
        .filter(|value| value.len() >= MASK_VARIANT_MIN_LEN)
        .collect();
    ordered.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    ordered
        .into_iter()
        .enumerate()
        .map(|(index, value)| (sensitive_env_name(index), value.clone()))
        .collect()
}

/// Rewrite `cmd` with a precomputed binding table ([`sensitive_bindings`]).
///
/// Only bindings whose value actually occurs in `cmd` are spliced in and
/// returned; the numbering itself always comes from the shared table, so two
/// commands that use different subsets still agree on every variable name.
pub fn route_sensitive_values_with_bindings(
    cmd: &str,
    bindings: &[(String, String)],
) -> (String, HashMap<String, String>) {
    let mut envs: HashMap<String, String> = HashMap::new();
    let mut rewritten = cmd.to_string();
    for (var, value) in bindings {
        if !rewritten.contains(value.as_str()) {
            continue;
        }
        envs.insert(var.clone(), value.clone());
        rewritten = splice_out_value(&rewritten, value, var);
    }
    (rewritten, envs)
}

/// Replace every occurrence of `value` in `text` with a reference to `var`,
/// keeping the reference expandable in whatever quoting context it lands in.
fn splice_out_value(text: &str, value: &str, var: &str) -> String {
    let reference = format!("${{{var}}}");
    let spliced = format!("'\"{reference}\"'");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(value) {
        let (before, after) = rest.split_at(pos);
        out.push_str(before);
        if ends_inside_single_quotes(before) {
            out.push_str(&spliced);
        } else {
            out.push_str(&reference);
        }
        rest = &after[value.len()..];
    }
    out.push_str(rest);
    out
}

/// Shell quote state at the end of `text`: `true` when the text stops inside
/// a single-quoted span. Backslash escapes apply outside single quotes only
/// (`'\''` is the idiom for an embedded quote, not an escape inside one).
fn ends_inside_single_quotes(text: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' if !in_single => {
                chars.next();
            }
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            _ => {}
        }
    }
    in_single
}

/// Values shorter than this only mask in plaintext form: their encoded
/// variants are too collision-prone to redact (a 3-char secret
/// base64-encodes to a 4-char token that can appear legitimately in a
/// log). The plaintext itself is still masked per the issue #136 policy.
const MASK_VARIANT_MIN_LEN: usize = 4;

/// Encoded forms of a secret that surface in structured output: base64
/// (standard and URL-safe, padding kept), percent-encoding, and the
/// JSON-string form without its surrounding quotes (issue #194 §1.4).
fn sensitive_variants(value: &str) -> Vec<String> {
    use base64::Engine as _;
    let mut variants = vec![
        base64::engine::general_purpose::STANDARD.encode(value.as_bytes()),
        base64::engine::general_purpose::URL_SAFE.encode(value.as_bytes()),
        percent_encode(value),
    ];
    if let Ok(json) = serde_json::to_string(value) {
        variants.push(json.trim_matches('"').to_string());
    }
    variants
}

/// RFC 3986 percent-encoding: unreserved characters stay literal, every
/// other byte becomes `%XX` (uppercase hex).
fn percent_encode(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char);
            }
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }
    out
}

/// Human-readable fatal-signal annotation for a rule killed by a signal
/// (signal deaths carry no exit code — the stderr note is the only
/// diagnostic an operator gets).
#[cfg(unix)]
fn signal_name(sig: i32) -> String {
    match sig {
        1 => "SIGHUP (1)".to_string(),
        2 => "SIGINT (2)".to_string(),
        3 => "SIGQUIT (3)".to_string(),
        6 => "SIGABRT (6)".to_string(),
        9 => "SIGKILL (9)".to_string(),
        11 => "SIGSEGV (11)".to_string(),
        13 => "SIGPIPE (13)".to_string(),
        15 => "SIGTERM (15)".to_string(),
        other => format!("signal {other}"),
    }
}

fn push_stderr_note(record: &mut JobRecord, note: &str) {
    if let Some(ref mut stderr) = record.stderr {
        stderr.push_str(note);
    } else {
        record.stderr = Some(note.to_string());
    }
}

/// Emit the shared `W046` warning for every inferred transfer-blocking
/// declared output symlink (issue #1621).
///
/// One wording source: [`crate::symlink_policy::OutputSymlinkFinding::diagnostic`]
/// is also what `validate`/`lint` use, so the runtime warning and preflight
/// diagnostic cannot drift. Purely advisory — local CLI/Slurm verification
/// continues to accept symlinks; the remote-transfer boundary stays fail-closed.
fn warn_transfer_blocking_output_symlinks(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    record: &mut JobRecord,
) {
    for finding in
        crate::symlink_policy::inspect_declared_output_symlinks(rule, workdir, wildcard_values)
            .into_iter()
            .filter(crate::symlink_policy::OutputSymlinkFinding::transfer_blocking)
    {
        let diagnostic = finding.diagnostic();
        tracing::warn!(
            rule = %rule.name,
            output = %finding.path,
            target = %finding.target.display(),
            code = %diagnostic.code,
            "{}",
            diagnostic
        );
        push_stderr_note(record, &format!("\n[oxo-flow] WARNING {diagnostic}"));
    }
}

/// The note appended to a failing scratch rule's stderr so operators can
/// find the preserved working directory.
fn scratch_preserved_note(scratch: &Path) -> String {
    format!(
        "\n[oxo-flow] scratch directory preserved for debugging: {}",
        scratch.display()
    )
}

/// Name the declared outputs a failed rule rolled back (issue #1078 F3).
///
/// Without this, a rule that created one of two declared outputs and then
/// failed showed only the *missing* file — the present one silently
/// vanished, costing the reporter a debugging round to learn the step had
/// actually run. The note makes both halves self-documenting.
fn push_rollback_note(record: &mut JobRecord, rolled_back: &[PathBuf]) {
    if rolled_back.is_empty() {
        return;
    }
    let list = rolled_back
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    push_stderr_note(
        record,
        &format!(
            "\n[oxo-flow] declared outputs of the failed rule are rolled back \
             (deleted or moved aside as *.oxo-failed): {list}"
        ),
    );
}

/// Remove a scratch directory on paths where the rule's shell never
/// started (spawn/safety failures): nothing diagnostic can exist inside,
/// so a leftover dir is a pure leak. Best-effort — removal failure only
/// warns, it never changes the rule's outcome.
async fn discard_scratch(scratch: Option<&Path>) {
    if let Some(dir) = scratch
        && let Err(e) = tokio::fs::remove_dir_all(dir).await
    {
        tracing::warn!(
            scratch = %dir.display(),
            error = %e,
            "failed to remove scratch directory after early failure"
        );
    }
}

/// Execute a rendered rule hook (on_success / on_failure) in the rule's
/// environment. Hooks are best-effort: their failure never changes the
/// rule's own status (pre_exec is the exception and aborts the rule).
/// `tmp_dir` is the run's global scratch dir (issue #907) — hooks get the
/// same TMPDIR/TMP/TEMP routing as the rule shell so tools they invoke
/// spill to the configured volume too.
///
/// Public wrapper for the cluster path's settle-time hook runner (issue
/// #1599): the `run --profile` driver has no local executor, so it calls
/// this to give `on_success` / `on_failure` the same envvars, tmpdir
/// routing, shell prelude, container-runtime flag and best-effort warning
/// behavior the local executor gives them.
pub async fn run_rule_hook(
    rendered_cmd: &str,
    rule: &Rule,
    workdir: &std::path::Path,
    shell_prelude: Option<&str>,
    tmp_dir: Option<&std::path::Path>,
    container_daemon: bool,
) {
    run_hook(
        rendered_cmd,
        rule,
        workdir,
        shell_prelude,
        tmp_dir,
        container_daemon,
    )
    .await;
}

/// Route the global scratch directory (`[engine] tmp_dir`, issue #907) into
/// `TMPDIR`/`TMP`/`TEMP` like Snakemake's tmpdir resource, so both POSIX
/// (TMPDIR) and legacy (TEMP/TMP) readers land on the same scratch volume.
/// `None` leaves `envs` untouched.
pub fn insert_tmpdir_vars(envs: &mut HashMap<String, String>, tmp_dir: Option<&std::path::Path>) {
    if let Some(tmp) = tmp_dir {
        for var in ["TMPDIR", "TMP", "TEMP"] {
            envs.insert(var.to_string(), tmp.display().to_string());
        }
    }
}

/// Environment variables that pin a rule shell/hook to assigned GPU devices
/// on the local executor (issue #1562): NVIDIA reads `CUDA_VISIBLE_DEVICES`,
/// ROCm/HIP reads `HIP_VISIBLE_DEVICES`. Empty when no devices were assigned.
pub(crate) fn gpu_visibility_envs(devices: &[u32]) -> Vec<(String, String)> {
    if devices.is_empty() {
        return Vec::new();
    }
    let list = devices
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(",");
    vec![
        ("CUDA_VISIBLE_DEVICES".to_string(), list.clone()),
        ("HIP_VISIBLE_DEVICES".to_string(), list),
    ]
}

async fn run_hook(
    cmd: &str,
    rule: &Rule,
    workdir: &std::path::Path,
    shell_prelude: Option<&str>,
    tmp_dir: Option<&std::path::Path>,
    container_daemon: bool,
) {
    // Hooks take the same prelude as rule commands (issue #92).
    let cmd = crate::config::prepend_shell_prelude(cmd, shell_prelude);
    let mut envs = rule.envvars.clone();
    insert_tmpdir_vars(&mut envs, tmp_dir);
    let child = match spawn_rule_shell(&cmd, workdir, &envs, container_daemon) {
        Ok(child) => child,
        Err(e) => {
            tracing::warn!(rule = %rule.name, error = %e, "failed to spawn rule hook");
            return;
        }
    };
    let result = match wait_bounded(child, Some(hook_timeout_duration())).await {
        Ok(waited) => waited,
        Err(e) => {
            tracing::warn!(rule = %rule.name, error = %e, "failed to spawn rule hook");
            return;
        }
    };
    if result.timed_out {
        tracing::warn!(
            rule = %rule.name,
            "rule hook timed out (best-effort) — increase OXO_FLOW_HOOK_TIMEOUT_SECS if it is legitimate"
        );
    } else if let Some(status) = result.status
        && !status.success()
    {
        tracing::warn!(
            rule = %rule.name,
            code = %status.code().unwrap_or(-1),
            stderr = %result.stderr.trim(),
            "rule hook failed (best-effort)"
        );
    }
}

/// Expand `{key}` placeholders in a workflow-level hook command from an
/// arbitrary value map (`{config.*}`, run counters, `{workdir}`). Unknown
/// keys stay literal so a typo is visible in the executed command.
pub fn expand_placeholders(cmd: &str, values: &HashMap<String, String>) -> String {
    // Workflow-level hooks are shell commands too: mask `${...}` so a
    // `{workdir}` inside a parameter expansion is never rewritten (R1).
    super::placeholder_gate::map_shell_parameters(cmd, |masked| {
        super::expand_to_fixed_point(masked, values, render_wildcard_value)
    })
}

/// Execute a workflow-level terminal hook (`on_complete` / `on_error`) in
/// the workflow root. Best-effort like rule hooks: a failing hook is a
/// warning, never a run-status change. `tmp_dir` routes the hook's scratch
/// the same way as rule shells (issue #907) — pass `None` to inject no temp
/// variables. Either way the hook runs under the cleared-environment
/// allowlist (issue #1108), not the engine's ambient environment.
pub async fn run_workflow_hook(
    cmd: &str,
    workdir: &std::path::Path,
    shell_prelude: Option<&str>,
    tmp_dir: Option<&std::path::Path>,
) {
    // Hooks take the same prelude as rule commands (issue #92).
    let cmd = crate::config::prepend_shell_prelude(cmd, shell_prelude);
    let mut envs = HashMap::new();
    insert_tmpdir_vars(&mut envs, tmp_dir);
    let child = match spawn_rule_shell(&cmd, workdir, &envs, false) {
        Ok(child) => child,
        Err(e) => {
            tracing::warn!(error = %e, "failed to spawn workflow hook");
            return;
        }
    };
    let result = match wait_bounded(child, Some(hook_timeout_duration())).await {
        Ok(waited) => waited,
        Err(e) => {
            tracing::warn!(error = %e, "failed to spawn workflow hook");
            return;
        }
    };
    if result.timed_out {
        tracing::warn!(
            "workflow hook timed out (best-effort) — increase OXO_FLOW_HOOK_TIMEOUT_SECS if it is legitimate"
        );
    } else if let Some(status) = result.status
        && !status.success()
    {
        tracing::warn!(
            code = %status.code().unwrap_or(-1),
            stderr = %result.stderr.trim(),
            "workflow hook failed (best-effort)"
        );
    }
}

pub fn render_shell_command(
    cmd: &str,
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    limits: crate::scheduler::ResourceLimits,
) -> String {
    render_shell_command_inner(cmd, rule, wildcard_values, None, limits)
}

/// Render a rule's expanded preview command for `debug` and `dry-run`
/// (issue #1891) from the SAME inputs the executor uses and through the same
/// sub-functions (interpreter detection/override/map, script-path anchoring),
/// never a second hand-written copy. Returns `None` only when the rule
/// declares neither `shell` nor `script`.
///
/// The preview has no run workdir, so this passes `input_root = None` and
/// `script_root = None`: placeholders render workdir-relative exactly like
/// [`render_shell_command`], and a relative script path stays as authored
/// (no invented absolute path). Runtime-only wrappers (auto `mkdir -p`,
/// `envvars`, shell prelude, `pre_exec`, sensitive routing) are deliberately
/// absent, matching the shell preview contract; callers mask sensitive values
/// for human output.
pub fn render_rule_preview_command(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    limits: crate::scheduler::ResourceLimits,
) -> Result<Option<String>> {
    let shell_cmd = rule
        .shell
        .as_ref()
        .map(|cmd| render_shell_command_inner(cmd, rule, wildcard_values, None, limits));
    let script_cmd = render_script_command(rule, wildcard_values, interpreter_map, limits)?;
    Ok(combine_shell_and_script(
        shell_cmd.as_deref(),
        script_cmd.as_deref(),
    ))
}

/// Preview rendering for a rule's `script =` declaration alone (issue #1891):
/// the same expanded, interpreter-resolved command the executor builds, with
/// workdir-relative paths and no runtime-only wrappers. `None` when the rule
/// has no `script`.
pub fn render_script_command(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    interpreter_map: &HashMap<String, String>,
    limits: crate::scheduler::ResourceLimits,
) -> Result<Option<String>> {
    rule.script
        .as_ref()
        .map(|script_path| {
            render_script_command_inner(
                script_path,
                rule,
                wildcard_values,
                None,
                None,
                interpreter_map,
                limits,
            )
        })
        .transpose()
}

/// The shell and script bodies in execution order: shell first, then script
/// on the next line (the order the executor runs them), or whichever is
/// declared; `None` when neither is.
fn combine_shell_and_script(shell: Option<&str>, script: Option<&str>) -> Option<String> {
    match (shell, script) {
        (Some(shell), Some(script)) => Some(format!("{shell}\n{script}")),
        (Some(shell), None) => Some(shell.to_string()),
        (None, Some(script)) => Some(script.to_string()),
        (None, None) => None,
    }
}

/// Render one `script =` declaration through the shared pipeline: placeholder
/// expansion, then interpreter/override/map resolution and optional
/// script-path anchoring. Shared by the executor's command builder and the
/// preview helper so the two can never drift (issue #1891).
#[allow(clippy::too_many_arguments)]
fn render_script_command_inner(
    script_path: &str,
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    input_root: InputRoot<'_>,
    script_root: Option<&Path>,
    interpreter_map: &HashMap<String, String>,
    limits: crate::scheduler::ResourceLimits,
) -> Result<String> {
    let expanded_script =
        render_shell_command_inner(script_path, rule, wildcard_values, input_root, limits);
    build_script_execution(
        &expanded_script,
        script_root,
        rule.interpreter.as_deref(),
        interpreter_map,
    )
}

/// Scratch-mode rendering: `{input}` and `{log}` render as absolute paths
/// under `workdir` (they live outside the scratch directory), while
/// `{output}` keeps its declared relative form so the shell writes it into
/// the scratch working directory for later collection.
pub(crate) fn render_shell_command_in_scratch(
    cmd: &str,
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    workdir: &Path,
    limits: crate::scheduler::ResourceLimits,
) -> String {
    render_shell_command_inner(cmd, rule, wildcard_values, Some(workdir), limits)
}

/// Render a rule's `pre_exec` hook exactly as the executor validates it:
/// scratch mode renders inputs absolute under the main workdir, otherwise the
/// plain workdir-relative render. Shared by the executor and dry-run's E011
/// preview (issue #1646 review).
pub fn render_pre_exec_command(
    rule: &Rule,
    pre_cmd: &str,
    wildcard_values: &HashMap<String, String>,
    workdir: &Path,
    limits: crate::scheduler::ResourceLimits,
) -> String {
    if rule.scratch {
        render_shell_command_in_scratch(pre_cmd, rule, wildcard_values, workdir, limits)
    } else {
        render_shell_command(pre_cmd, rule, wildcard_values, limits)
    }
}

/// Root for `{input}` / `{log}` placeholder anchoring. `None` renders raw
/// (workdir-relative). Outputs are ALWAYS raw — they are run artifacts
/// addressed from the execution cwd.
///
/// Issue #427: scratch mode passes the main workdir (inputs/logs live
/// there); the non-scratch `--workdir` path passes `None` because plain
/// inputs and logs are addressed from the run cwd. Rule scripts are
/// anchored separately in [`build_execution_command_inner`].
type InputRoot<'a> = Option<&'a Path>;

fn render_shell_command_inner(
    cmd: &str,
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    input_root: InputRoot<'_>,
    limits: crate::scheduler::ResourceLimits,
) -> String {
    // Round-2 D4 / round-3 R1: `${...}` is shell-owned syntax. Mask it
    // before the plain `replace` sequence below, or `{threads}` inside
    // `${threads}` would be rewritten to `${4}` (and a `${q:-{sample}}`
    // default rewritten too). The execution-time gate and W024 already
    // skip these groups; the renderer now agrees. `map_shell_parameters`
    // is the same helper every config-time expansion uses.
    super::placeholder_gate::map_shell_parameters(cmd, |masked| {
        render_shell_command_unmasked(cmd, masked, rule, wildcard_values, input_root, limits)
    })
}

/// Substitute engine placeholders into `masked`, the `${...}`-masked form
/// of `command`.
///
/// The pre-mask `command` is kept for the `log` self-reference guard:
/// comparing the MASKED text to the unmasked `rule.log` never matches when
/// the log path contains a shell parameter group, so rendering the log path
/// recursed into itself until the stack overflowed (round-4 Q1).
fn render_shell_command_unmasked(
    command: &str,
    masked: &str,
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    input_root: InputRoot<'_>,
    limits: crate::scheduler::ResourceLimits,
) -> String {
    let mut expanded = masked.to_string();
    // `{log}` resolves to the rule's log path with the same wildcard and
    // config expansion as every other path (W004's suggestion was unwired
    // before: `2> {log}` silently created a literal "{log}" file).
    if let Some(log_path) = &rule.log {
        // Recursing on the log path itself (or a log path referencing
        // `{log}`) would loop forever — keep the literal instead. The
        // comparison uses the ORIGINAL command, never the masked text.
        let expanded_log = if command == log_path || log_path.contains("{log}") {
            log_path.clone()
        } else {
            render_shell_command_inner(log_path, rule, wildcard_values, input_root, limits)
        };
        let rendered_log = absolute_path(input_root, &expanded_log);
        expanded = expanded.replace("{log}", &rendered_log);
        // `{log[0]}` for snakemake ports (log is a scalar here, so the
        // indexed form maps to the same path).
        expanded = expanded.replace("{log[0]}", &rendered_log);
    }
    let all_outputs = rule.output.to_vec();
    expanded = expanded.replace("{output}", &all_outputs.join(" "));
    for i in 0..rule.output.len() {
        if let Some(out) = rule.output.get_index(i) {
            expanded = expanded.replace(&format!("{{output[{i}]}}"), out);
        }
    }
    if let FilePatterns::Map(ref m) = rule.output {
        for (name, out) in m {
            expanded = expanded.replace(&format!("{{output.{name}}}"), out);
        }
    }
    // Inputs expand their `{config.x}` / wildcard placeholders here so the
    // anchored form can be computed; with `input_root = None` the result is
    // byte-identical to the historical raw-pattern pass.
    let all_inputs: Vec<String> = rule
        .input
        .to_vec()
        .iter()
        .map(|inp| {
            absolute_path(
                input_root,
                &expand_wildcards_in_pattern(inp, wildcard_values),
            )
        })
        .collect();
    expanded = expanded.replace("{input}", &all_inputs.join(" "));
    for i in 0..rule.input.len() {
        if let Some(inp) = rule.input.get_index(i) {
            let rendered = absolute_path(
                input_root,
                &expand_wildcards_in_pattern(inp, wildcard_values),
            );
            expanded = expanded.replace(&format!("{{input[{i}]}}"), &rendered);
        }
    }
    if let FilePatterns::Map(ref m) = rule.input {
        for (name, inp) in m {
            let rendered = absolute_path(
                input_root,
                &expand_wildcards_in_pattern(inp, wildcard_values),
            );
            expanded = expanded.replace(&format!("{{input.{name}}}"), &rendered);
        }
    }
    expanded = expanded.replace("{threads}", &rule.effective_threads().to_string());
    if let Some(mem) = rule.effective_memory() {
        expanded = expanded.replace("{memory}", mem);
    }
    // Tool-facing effective resources: the declared request clamped to the
    // machine, so tools can size their own flags (e.g. -Xmx{effective_memory_mb}m)
    // instead of hardcoding HPC-scale values that OOM small boxes.
    let (eff_threads, eff_mem_mb) = crate::scheduler::effective_tool_resources(rule, limits);
    expanded = expanded.replace("{effective_threads}", &eff_threads.to_string());
    expanded = expanded.replace("{effective_memory_mb}", &eff_mem_mb.to_string());
    for (key, value) in &rule.params {
        let string_val = match value {
            toml::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        expanded = expanded.replace(&format!("{{params.{key}}}"), &string_val);
    }
    // `wildcard.<key>` placeholders: per-instance bindings (sample-group
    // metadata, expansion keys) live in wildcard_values as BARE keys (the
    // condition evaluator strips the prefix at lookup). Register the
    // prefixed aliases so shells can use the same `wildcard.<key>` grammar
    // as `when` conditions (live: rnaseq's umitools rule needed the
    // samplesheet umi1_pattern in its shell).
    let mut shell_values = wildcard_values.clone();
    for (key, value) in wildcard_values {
        if !key.starts_with("config.") && !key.starts_with("wildcard.") {
            shell_values.insert(format!("wildcard.{key}"), value.clone());
        }
    }
    expanded = super::expand_to_fixed_point(&expanded, &shell_values, render_wildcard_value);
    // Residual-placeholder warning: an unresolved ENGINE-known placeholder
    // (sample/config/input/output/…) reaching a shell or script arg is a
    // correctness defect — the rule executes with a literal brace token.
    // Live incident: auto-sra merges received literal `--sample {sample}`
    // under a --arg-triggered invalidation cascade (12 instances failed;
    // unreproducible after the state moved on — this guard makes any
    // recurrence loud and attributable instead of silent). Literal braces
    // in user shell code (awk '{print $1}') and shell `${...}` parameter
    // expansion are NOT flagged — the shared scanner matches only the
    // engine's closed placeholder grammar.
    //
    // Issue #1078 F2: a survivor here is what the execution gate turns into
    // a hard error; this loop stays because `dry-run`/`debug` render
    // commands without executing them and must still surface the finding.
    // Comments are prose, not executed code — scan with them stripped so
    // annotations like `# {input[N]} would interpolate …` don't warn.
    let scanned = crate::wildcard::strip_shell_comments(&expanded);
    for stale in super::placeholder_gate::stale_placeholders(&scanned) {
        // One warn per (expanded instance, placeholder): without the
        // dedupe one rule's single command logged the same line once
        // per render site (output pattern + shell + hooks — the issue
        // reporter saw it print twice from one rule's single command,
        // #973 F6). Each fan-out instance still logs its own line —
        // the key is the expanded instance name, and that is
        // deliberate: the message names the instance, so N instances
        // mean N lines pointing at their own command.
        //
        // Issue #1463 F1/review F7: the consequence wording must be TRUE in
        // every mode. With `strict_placeholders` enabled (the default) the
        // gate fails the rule before it spawns; with it disabled the rule
        // executes with the literal brace token. Reserved tokens (`{log}`,
        // `{memory}`, `{chunks}`) get their real fix named; there is no
        // data source that could bind them.
        let consequence = match super::placeholder_gate::reserved_placeholder_fix(&stale.token) {
            Some(fix) => format!(
                "with `strict_placeholders` enabled (the default) the execution-time gate \
                 fails the rule before it spawns; with the gate disabled \
                 (`OXO_FLOW_STRICT_PLACEHOLDERS=0` / `[engine] strict_placeholders = false`) \
                 the rule executes with the literal brace token. This placeholder is \
                 engine-reserved: {fix}."
            ),
            None if stale.class == super::placeholder_gate::PlaceholderClass::Io => format!(
                "`{}` does not match the rule's declared input/output. With \
                 `strict_placeholders` enabled (the default) the execution-time gate fails the \
                 rule before it spawns; with the gate disabled it executes with the literal \
                 brace token. Check the `{{input…}}`/`{{output…}}` index or named key against \
                 the rule's declarations.",
                stale.token
            ),
            None => "with `strict_placeholders` enabled (the default) the execution-time gate \
                     fails the rule before it spawns; with the gate disabled the rule executes \
                     with a literal brace token. Check the workflow's \
                     sample_groups/pairs/sample_pattern/metadata declarations and the \
                     --samples selection."
                .to_string(),
        };
        emit_once_per_rule(&rule.name, &stale.token, |_| {
            tracing::warn!(
                rule = %rule.name,
                placeholder = %stale.token,
                class = stale.class.as_str(),
                "unresolved placeholder remained in the rendered command — no value is bound to it in this run. {consequence}"
            );
        });
    }
    expanded
}

/// Return the first `{bare_identifier}` token left in an expanded path
/// pattern.
///
/// Only bare identifiers count: engine namespaces (`{config.x}`,
/// `{input[0]}`, `{params.k}`, `{wildcard.k}`) contain dots or brackets,
/// and shell brace literals (awk `'{print $1}'`) contain spaces or
/// operators — none of those are wildcards.
pub(crate) fn residual_wildcard_token(pattern: &str) -> Option<String> {
    let bytes = pattern.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        match pattern[i + 1..].find('}') {
            Some(end) => {
                let inner = &pattern[i + 1..i + 1 + end];
                let first = inner.chars().next();
                let is_bare = first
                    .map(|c| c.is_ascii_alphabetic() || c == '_')
                    .unwrap_or(false)
                    && inner.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if is_bare {
                    return Some(inner.to_string());
                }
                i += end + 2;
            }
            None => i += 1,
        }
    }
    None
}

/// Expand every `{key}` placeholder in a path pattern with the instance's
/// wildcard values, using shell-friendly rendering for array config values
/// (same semantics as the trailing wildcard pass of `render_shell_command`).
fn expand_wildcards_in_pattern(pattern: &str, wildcard_values: &HashMap<String, String>) -> String {
    super::expand_to_fixed_point(pattern, wildcard_values, render_wildcard_value)
}

/// Render a path as absolute under `root` when `root` is given and the path
/// is relative; otherwise pass it through unchanged.
fn absolute_path(root: Option<&Path>, path: &str) -> String {
    match root {
        Some(root) if !Path::new(path).is_absolute() => root.join(path).display().to_string(),
        _ => path.to_string(),
    }
}

/// Normalize a wildcard value for shell interpolation.
///
/// Callers (CLI/web) stringify TOML config arrays as `["a", "b"]` literals;
/// shells need the space-joined form (`a b`), matching the multi-value
/// semantics of `{input}`. Scalar values pass through unchanged.
pub(crate) fn render_wildcard_value(value: &str) -> String {
    // Cheap guard: TOML array literals always start with '['.
    if value.starts_with('[') {
        let wrapped = format!("_x = {value}");
        if let Ok(table) = toml::from_str::<toml::Table>(&wrapped)
            && let Some(toml::Value::Array(items)) = table.get("_x")
        {
            let mut joined = String::new();
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    joined.push(' ');
                }
                match item {
                    toml::Value::String(s) => joined.push_str(s),
                    other => joined.push_str(&other.to_string()),
                }
            }
            return joined;
        }
    }
    value.to_string()
}

/// Binding-aware substitution floor (issue #276): reject a rendered command
/// when one of the instance's own wildcard VALUES reached the shell carrying
/// `$(` or a backtick. `bindings` maps bare wildcard name → the raw value
/// the engine spliced (the expansion combo, NOT `config.*`).
///
/// The value-level guard ([`super::validate_wildcard_injection`]) only sees
/// the `config.*`-keyed map; sample names, `[[values]]` fan-out, group
/// metadata, and scatter variables are baked into the expanded rule's shell
/// text at expansion time and surface only in the rendered command. A value
/// that contains a substitution construct AND appears verbatim in the
/// command is hostile by construction — the author's template cannot have
/// put it there, because the engine rendered the external value verbatim
/// (samplesheet row, discovered filename, `[[values]]` entry,
/// `values_from` config override). A template's own `$(date …)` never
/// contains an instance value, so it passes untouched.
pub fn validate_instance_bindings(cmd: &str, bindings: &HashMap<String, String>) -> Result<()> {
    for (name, value) in bindings {
        if name.starts_with("config.") {
            continue; // trusted: workflow author / operator override
        }
        if !(value.contains("$(") || value.contains('`')) {
            continue;
        }
        // The engine splices the value verbatim; its presence in the
        // rendered command means the shell would evaluate it.
        if cmd.contains(value.as_str()) {
            return Err(OxoFlowError::Validation {
                message: format!(
                    "Wildcard injection detected: command substitution in the value of \
                     wildcard '{name}' reached the rendered shell command"
                ),
                rule: None,
                suggestion: Some(
                    "Sample names and other wildcard values must not contain '$(' or \
                     backticks; rename the sample, value, or file."
                        .to_string(),
                ),
            });
        }
    }
    Ok(())
}

/// Skip reason recorded by the execution-time `when` gate when it decides
/// false (issue #282). Shared by the local executor (process.rs) and the
/// cluster driver's dispatch-time re-check (issue #1627), and matched by
/// report/checkpoint consumers, so the literal lives in one place.
pub const SKIP_REASON_CONDITION_FALSE: &str = "condition evaluated to false";

/// Skip reason for a rule blocked because an upstream dependency failed
/// (issue #1624). Shared by the local executor's blocked-record builder and
/// the cluster driver's dependency propagation (issue #1655), and matched by
/// the shared run-result counting contract.
pub const SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM: &str = "blocked by failed upstream dependency";

/// Skip reason for a rule blocked because an optional upstream rule skipped
/// for missing inputs (issue #1624). Shared by the local blocked-record
/// builder and the shared counting contract (issue #1655).
pub const SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM: &str = "blocked by skipped upstream dependency";

/// Skip reason for an in-flight sibling cancelled by the cluster driver's
/// fail-fast abort after a required rule failed (issues #498/#1634/#1655).
/// The rule is incomplete, not failed: it is excluded from failure/blocked
/// counters, the failure listing, and `failed_rules`.
pub const SKIP_REASON_CANCELLED_BY_FAIL_FAST: &str =
    "cancelled after a required rule failed — incomplete, not failed";

/// Canonical skip reason for a rule interrupted by a termination signal
/// (SIGINT/SIGTERM/SIGHUP). Shared by local teardown and the cluster driver
/// so the wording cannot drift (issue #1655 review).
pub fn interrupted_skip_reason(signal_name: &str) -> String {
    format!("interrupted by {signal_name}")
}

/// Whether a rule record is a fail-fast collateral cancellation — incomplete,
/// never a failure (issues #498/#1655).
pub fn is_fail_fast_collateral_cancel(status: &JobStatus, skip_reason: Option<&str>) -> bool {
    *status == JobStatus::Cancelled && skip_reason == Some(SKIP_REASON_CANCELLED_BY_FAIL_FAST)
}

/// Execution-time `when` gate for ONE rule instance (issues #282, #1627).
///
/// Merges typed `[config]` values (which win, preserving int/float/bool for
/// numeric comparisons) with `config.*` string bindings from the wildcard
/// scope (CLI overrides and expansion), then evaluates with the run
/// `workdir` and the workflow `base_dir`. Relative paths in runtime
/// file-reading atoms resolve against `workdir`; a missing file fails
/// closed. Shared by the local executor and the cluster driver's
/// dispatch-time re-check so the two paths cannot drift.
pub fn evaluate_condition_at_execution(
    condition: &str,
    typed_config: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    workdir: &Path,
    base_dir: Option<&Path>,
) -> bool {
    let mut config_values: HashMap<String, toml::Value> = typed_config.clone();
    for (k, v) in wildcard_values {
        if let Some(key) = k.strip_prefix("config.") {
            config_values
                .entry(key.to_string())
                .or_insert_with(|| toml::Value::String(v.clone()));
        }
    }
    evaluate_condition_with_workdir_and_base_dir(
        condition,
        &config_values,
        wildcard_values,
        Some(workdir),
        base_dir,
    )
}

pub fn evaluate_condition(condition: &str, config_values: &HashMap<String, toml::Value>) -> bool {
    evaluate_condition_with_wildcards(condition, config_values, &HashMap::new())
}

/// Condition evaluation with a pair/group wildcard context (the expansion
/// combo). `wildcard.<key>` predicates resolve against this map; a key
/// absent from it evaluates false (the condition cannot be met) — the
/// expansion-time instance filter relies on this, and expansion bakes
/// per-instance values into kept rules' `when` so the execution-time
/// re-check never vetoes a kept instance (see `compare_wildcard_value`).
pub fn evaluate_condition_with_wildcards(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
) -> bool {
    evaluate_condition_with_wildcards_and_base_dir(condition, config_values, wildcard_values, None)
}

/// Condition evaluation with an explicit base directory for
/// `file_exists(...)` (issue #241). Relative paths resolve against
/// `base_dir` — the workflow file's parent, the same root every other
/// engine path resolves against — instead of the engine process's current
/// working directory. Absolute paths pass through unchanged; `None` keeps
/// the historical cwd-relative behavior (tests, callers without a workflow
/// root).
pub fn evaluate_condition_with_wildcards_and_base_dir(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    base_dir: Option<&std::path::Path>,
) -> bool {
    evaluate_condition_with_wildcards_and_base_dir_deferring(
        condition,
        config_values,
        wildcard_values,
        None,
        base_dir,
        None,
    )
}

/// [`evaluate_condition_with_wildcards_and_base_dir`] with an optional run
/// `workdir` for relative runtime-reader paths and a set of `wildcard.<key>`
/// names treated as **undecided** (issue #1669 review). Pre-scatter
/// pair/group/value filtering uses this for the rule's own scatter variable:
/// the variable is bound later by scatter expansion, so a condition
/// mentioning it must not prune the pre-scatter instance (Kleene
/// composition keeps `&& false` / `|| true` decisions intact; the verdict
/// is re-evaluated per scatter instance at plan and execution time).
/// Plan-time semantics apply: missing files and pending outputs defer.
pub fn evaluate_condition_with_wildcards_and_base_dir_deferring(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    workdir: Option<&std::path::Path>,
    base_dir: Option<&std::path::Path>,
    deferred_wildcards: Option<&std::collections::HashSet<String>>,
) -> bool {
    let mut eval = ConditionEval::new(
        config_values,
        wildcard_values,
        base_dir,
        workdir,
        None,
        false,
    )
    .with_plan_time(true)
    .with_deferred_wildcards(deferred_wildcards);
    evaluate_condition_inner(condition.trim(), &mut eval, false).into_bool()
}

/// The runtime READERS of the `when` language: functions that read a number
/// out of a file. The one definition of these names (issue #1882); the atom
/// detectors, the operand swap, the E018 vocabulary and the web admission
/// check all derive from it.
const RUNTIME_READER_FNS: [&str; 5] = [
    "reads_count",
    "wc_lines",
    "file_size",
    "regex_extract",
    "json_value",
];

/// Whether `name` is a function of the `when` language.
pub(crate) fn is_condition_function(name: &str) -> bool {
    matches!(name, "len" | "file_exists") || RUNTIME_READER_FNS.contains(&name)
}

/// Whether `condition` contains any runtime file atom: `file_exists` or a
/// runtime reader. Callers use this to avoid expanding concrete pending
/// outputs when no W047 warning can possibly be produced (issue #1625 review
/// performance), and the web admission check to see whether an expansion
/// would read the disk.
#[must_use]
pub fn condition_has_runtime_file_atom(condition: &str) -> bool {
    condition.contains("file_exists(") || condition_has_runtime_reader_atom(condition)
}

/// Whether `condition` contains a runtime READER — the only atoms affected by
/// pending outputs. `file_exists` is a decided plan-time atom and needs no
/// pending-output lookup.
pub(crate) fn condition_has_runtime_reader_atom(condition: &str) -> bool {
    RUNTIME_READER_FNS.iter().any(|name| {
        condition
            .match_indices(name)
            .any(|(at, _)| condition[at + name.len()..].starts_with('('))
    })
}

/// Test-only tri-state probe (issue #1717): returns `"yes"`, `"no"`, or
/// `"deferred"` for `condition` under an explicit deferred-wildcard set, so
/// a test can tell a plan-time `Deferred` verdict from a decided `Yes`
/// (the bool wrappers collapse both to `true`).
#[cfg(test)]
pub(crate) fn evaluate_condition_verdict_for_test(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    deferred_wildcards: &std::collections::HashSet<String>,
) -> &'static str {
    let mut eval = ConditionEval::new(config_values, wildcard_values, None, None, None, false)
        .with_plan_time(true)
        .with_deferred_wildcards(Some(deferred_wildcards));
    match evaluate_condition_inner(condition.trim(), &mut eval, false) {
        ConditionVerdict::Yes => "yes",
        ConditionVerdict::No => "no",
        ConditionVerdict::Deferred => "deferred",
    }
}

/// Plan-time **decided-false** probe (issue #1070): returns `true` only
/// when the condition evaluates to `ConditionVerdict::No` — a decided
/// false. Every other verdict (`Yes`, `Deferred`) returns `false`.
/// Callers use this to distinguish "the gate is off, execution will
/// never happen" from "the gate cannot be decided yet"; a bool wrapper
/// collapsing `Deferred` would misread an undecided gate as live.
pub fn evaluate_condition_decided_false(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    base_dir: Option<&std::path::Path>,
) -> bool {
    let mut eval = ConditionEval::new(config_values, wildcard_values, base_dir, None, None, false)
        .with_plan_time(true);
    evaluate_condition_inner(condition.trim(), &mut eval, false) == ConditionVerdict::No
}

/// Braced config-only operand (`{config.<key>}`, optional inner whitespace,
/// dotted/hyphenated keys allowed) normalized to its bare `config.<key>`
/// form before a static gate probe (issue #1717).
static BRACED_CONFIG_REF_RE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\{\s*(config\.[^\s{}]+)\s*\}")
        .expect("braced config reference regex is valid")
});

/// Context-independent plan-time gate probe (issues #1070, #1471).
///
/// Returns `true` only when the condition is DECIDED false without any
/// per-instance context. A `wildcard.<key>` comparison reads false with an
/// absent key even though the expanded instances may satisfy it, and a
/// `{meta.<column>}` reference is likewise per-instance — neither may be
/// treated as disabled before expansion. Any other brace-delimited token
/// (`{sample}`, `{values.x}`, `{input_group.g}`, …) may be per-instance or
/// runtime-resolved, so a condition carrying one is never statically
/// disabled. Only config-only conditions qualify: braced `{config.<key>}`
/// operands (issue #1717) are normalized to their bare form first, and a
/// condition with any remaining `{`/`}` is conservatively kept live. Shared
/// by the expansion-time dead-consumer probe and the scientific preflight's
/// `when` gate so the two surfaces cannot disagree on what "statically off"
/// means.
pub fn condition_statically_disabled(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    base_dir: Option<&std::path::Path>,
) -> bool {
    if condition.contains("wildcard.") || condition.contains("{meta.") {
        return false;
    }
    let normalized = BRACED_CONFIG_REF_RE.replace_all(condition, "$1");
    if normalized.contains('{') || normalized.contains('}') {
        return false;
    }
    evaluate_condition_decided_false(&normalized, config_values, &HashMap::new(), base_dir)
}

/// Plan-time evaluation with the run's **pending outputs** (issue #282
/// review): `pending_outputs` holds the concrete instantiated output paths
/// (callers must NOT pass raw wildcard templates, which would match
/// non-instantiated names; issue #1625 review). A runtime file-function
/// atom that references one of them defers even when a file already exists
/// on disk — a previous run's leftover that this run's producer will
/// overwrite — so the stale value cannot decide the gate at plan time. The
/// caller decides the run-root for relative pending paths the way they
/// appear in the config; atom paths expand the same way.
///
/// This legacy no-workdir form defers relative runtime-reader atoms instead
/// of resolving them against the process cwd; prefer
/// [`evaluate_condition_with_workdir_base_dir_and_pending_outputs`] with the
/// run's workdir so existing files can be read under the run root. Missing
/// files still defer at plan time.
pub fn evaluate_condition_with_wildcards_base_dir_and_pending_outputs(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    base_dir: Option<&std::path::Path>,
    pending_outputs: &[String],
) -> bool {
    evaluate_condition_with_workdir_base_dir_and_pending_outputs(
        condition,
        config_values,
        wildcard_values,
        None,
        base_dir,
        pending_outputs,
    )
}

/// [`evaluate_condition_with_wildcards_base_dir_and_pending_outputs`] with
/// the run's **workdir** for relative runtime-reader paths (issue #1669
/// review). A missing file (or a pending output) still defers at plan time;
/// when `workdir` is `None`, relative runtime-reader atoms defer instead of
/// falling back to the engine process's cwd. Absolute paths evaluate
/// directly as before.
pub fn evaluate_condition_with_workdir_base_dir_and_pending_outputs(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    workdir: Option<&std::path::Path>,
    base_dir: Option<&std::path::Path>,
    pending_outputs: &[String],
) -> bool {
    let mut eval = ConditionEval::new(
        config_values,
        wildcard_values,
        base_dir,
        workdir,
        Some(pending_outputs),
        false,
    )
    .with_plan_time(true);
    evaluate_condition_inner(condition.trim(), &mut eval, false).into_bool()
}

/// Condition evaluation in the **execution-time phase** (issue #282):
/// runtime file-reading functions (`reads_count` / `wc_lines` /
/// `file_size` / `regex_extract`) resolve relative paths against
/// `workdir` — the run's
/// working directory, the same root every shell command runs in — and a
/// referenced file that does not exist evaluates **false**: the gate
/// decides the instance here (its producer already ran, so a missing file
/// means the gate's precondition is not met). Callers without a workdir
/// (plan contexts) get the deferred semantics of
/// [`evaluate_condition_with_wildcards_and_base_dir`] instead: a missing
/// file — and any relative path, which has no run root without a workdir —
/// leaves the atom **true** (deferred) so instances survive expansion and
/// the verdict is made at execution time.
pub fn evaluate_condition_with_workdir_and_base_dir(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    workdir: Option<&std::path::Path>,
    base_dir: Option<&std::path::Path>,
) -> bool {
    let mut eval = ConditionEval::new(
        config_values,
        wildcard_values,
        base_dir,
        workdir,
        None,
        false,
    )
    .with_plan_time(workdir.is_none());
    evaluate_condition_inner(condition.trim(), &mut eval, false).into_bool()
}

/// Plan-time probe for a per-instance (`wildcard.<key>` / `{meta.<col>}`)
/// `when` condition that evaluated **decided false** (issue #1625).
///
/// When a per-instance condition mixes a plan-time predicate with a
/// runtime file atom — typically `file_exists('results/prefix.flag')`
/// written by a producer rule — the plan-time evaluator decides it before
/// the producer runs. This probe reports the runtime file paths that kept
/// the condition undecidable at plan time, so expansion can emit `W047`
/// instead of silently dropping the instance:
///
/// - The ordinary plan-time verdict must be `No` (the caller dropped the
///   instance); a decided `Yes`/`Deferred` returns `None`.
/// - The optimistic probe treats a missing `file_exists(path)` target as
///   `Deferred`, and the existing runtime readers (`reads_count`,
///   `wc_lines`, `file_size`, `regex_extract`) defer as usual for missing
///   files or files that match `pending_outputs` (a previous run's stale
///   leftover this run's producer will rewrite).
/// - The probe returns the deferred paths only when the optimistic verdict
///   is no longer `No` — i.e. the plan-time drop actually depended on
///   runtime file state. A condition that is false for an unrelated
///   reason (a non-matching `wildcard.*` value, a config flag) stays
///   silent.
pub fn plan_time_runtime_file_dependencies(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    base_dir: Option<&std::path::Path>,
    pending_outputs: &[String],
) -> Option<Vec<String>> {
    plan_time_runtime_file_dependencies_detailed(
        condition,
        config_values,
        wildcard_values,
        None,
        base_dir,
        pending_outputs,
        None,
    )
    .map(|paths| paths.into_iter().map(|entry| entry.path).collect())
}

/// One runtime path that kept a dropped per-instance condition undecidable.
/// `pending` distinguishes a declared output of this run (stale or not yet
/// produced) from an ordinary missing input file: pending paths are
/// regenerated by a producer, so W047 must not tell the user to pre-create
/// them, and a stale pending read is reported even under `!` (issue #1625
/// review).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeferredRuntimePath {
    /// Expanded concrete path (e.g. `counts/S1.txt`).
    pub path: String,
    /// True when the path denotes a concrete output of this run.
    pub pending: bool,
}

/// Detailed form of [`plan_time_runtime_file_dependencies`] carrying the
/// pending-output classification for W047 wording.
pub(crate) fn plan_time_runtime_file_dependencies_detailed(
    condition: &str,
    config_values: &HashMap<String, toml::Value>,
    wildcard_values: &HashMap<String, String>,
    workdir: Option<&std::path::Path>,
    base_dir: Option<&std::path::Path>,
    pending_outputs: &[String],
    deferred_wildcards: Option<&std::collections::HashSet<String>>,
) -> Option<Vec<DeferredRuntimePath>> {
    let condition = condition.trim();
    // Fast path: a condition with no runtime file atom cannot defer.
    if !condition_has_runtime_file_atom(condition) {
        return None;
    }
    // Only a decided-false plan-time verdict was dropped.
    let mut normal = ConditionEval::new(
        config_values,
        wildcard_values,
        base_dir,
        workdir,
        None,
        false,
    )
    .with_plan_time(true)
    .with_deferred_wildcards(deferred_wildcards);
    if evaluate_condition_inner(condition, &mut normal, false) != ConditionVerdict::No {
        return None;
    }
    // Optimistic probe: missing runtime files (and stale pending outputs)
    // are unknown rather than false. If the gate survives under that
    // assumption, the plan-time drop was caused by runtime file state.
    let mut probe = ConditionEval::new(
        config_values,
        wildcard_values,
        base_dir,
        workdir,
        Some(pending_outputs),
        true,
    )
    .with_plan_time(true)
    .with_deferred_wildcards(deferred_wildcards);
    if evaluate_condition_inner(condition, &mut probe, false) == ConditionVerdict::No {
        return None;
    }
    if probe.deferred_paths.is_empty() {
        return None;
    }
    Some(probe.deferred_paths)
}

/// Does a concrete path match an output pattern? `{name}` tokens are
/// wildcard slots (same grammar the DAG uses to match producer outputs —
/// see `pattern_to_regex`); a literal pattern matches itself.
pub(crate) fn path_matches_output(path: &str, pattern: &str) -> bool {
    if pattern == path {
        return true;
    }
    crate::wildcard::pattern_to_regex(pattern)
        .ok()
        .is_some_and(|re| re.is_match(path))
}

/// Evaluation options threaded through the recursive `when` evaluator.
///
/// `defer_missing_file_exists` is used only by the plan-time `W047` probe
/// ([`plan_time_runtime_file_dependencies`]): it makes a missing
/// `file_exists(path)` atom `Deferred` and records the path, instead of
/// deciding it false as the ordinary plan-time evaluation (issue #241)
/// must. `deferred_paths` collects every runtime file atom that returned
/// `Deferred` so the warning can name the missing flag.
struct ConditionEval<'a> {
    config_values: &'a HashMap<String, toml::Value>,
    wildcard_values: &'a HashMap<String, String>,
    base_dir: Option<&'a std::path::Path>,
    workdir: Option<&'a std::path::Path>,
    pending_outputs: Option<&'a [String]>,
    defer_missing_file_exists: bool,
    /// Plan-time phase: missing runtime-reader files (and pending outputs)
    /// defer instead of failing closed, even when a workdir is known.
    plan_time: bool,
    /// `wildcard.<key>` names whose truth value is not decided in the
    /// current phase (the rule's scatter variable during pre-scatter
    /// filtering). References to them evaluate `Deferred`.
    deferred_wildcards: Option<&'a std::collections::HashSet<String>>,
    deferred_paths: Vec<DeferredRuntimePath>,
}

impl<'a> ConditionEval<'a> {
    fn new(
        config_values: &'a HashMap<String, toml::Value>,
        wildcard_values: &'a HashMap<String, String>,
        base_dir: Option<&'a std::path::Path>,
        workdir: Option<&'a std::path::Path>,
        pending_outputs: Option<&'a [String]>,
        defer_missing_file_exists: bool,
    ) -> Self {
        Self {
            config_values,
            wildcard_values,
            base_dir,
            workdir,
            pending_outputs,
            defer_missing_file_exists,
            plan_time: false,
            deferred_wildcards: None,
            deferred_paths: Vec::new(),
        }
    }

    fn with_plan_time(mut self, plan_time: bool) -> Self {
        self.plan_time = plan_time;
        self
    }

    fn with_deferred_wildcards(
        mut self,
        deferred_wildcards: Option<&'a std::collections::HashSet<String>>,
    ) -> Self {
        self.deferred_wildcards = deferred_wildcards;
        self
    }

    fn wildcard_is_deferred(&self, key: &str) -> bool {
        self.deferred_wildcards
            .is_some_and(|deferred| deferred.contains(key.trim()))
    }

    fn record_deferred_path(&mut self, path: &str) {
        self.record_deferred(DeferredRuntimePath {
            path: path.to_string(),
            pending: false,
        });
    }

    fn record_deferred_pending_path(&mut self, path: &str) {
        self.record_deferred(DeferredRuntimePath {
            path: path.to_string(),
            pending: true,
        });
    }

    /// Resolve the path argument of a runtime reader. A path that cannot be
    /// read yet is recorded for W047 and returned as its deferred verdict.
    fn resolve_reader_path(
        &mut self,
        raw_path: &str,
        negated: bool,
    ) -> std::result::Result<PathBuf, ConditionVerdict> {
        resolve_runtime_path(
            raw_path,
            self.wildcard_values,
            self.workdir,
            self.pending_outputs,
            self.plan_time,
        )
        .map_err(|deferral| {
            if self.defer_missing_file_exists && (deferral.stale || !negated) {
                if deferral.pending {
                    self.record_deferred_pending_path(&deferral.path);
                } else {
                    self.record_deferred_path(&deferral.path);
                }
            }
            deferral.verdict
        })
    }

    /// Verdict of a malformed reader call. It defers at plan time (regardless
    /// of a supplied workdir, issue #1669 third review) so the instance
    /// survives to the fail-fast W030/W048 diagnostic instead of being
    /// silently pruned by expansion, and fails closed at execution time.
    fn malformed_call_verdict(&self) -> ConditionVerdict {
        if self.plan_time || self.workdir.is_none() {
            ConditionVerdict::Deferred
        } else {
            ConditionVerdict::No
        }
    }

    fn record_deferred(&mut self, entry: DeferredRuntimePath) {
        if let Some(existing) = self
            .deferred_paths
            .iter_mut()
            .find(|seen| seen.path == entry.path)
        {
            existing.pending |= entry.pending;
            return;
        }
        self.deferred_paths.push(entry);
    }
}

/// Tri-state verdict for a `when` condition (issue #282 review). `Yes`/`No`
/// are decided. `Deferred` means a runtime file-function atom referenced a
/// file that cannot be read yet in the plan-time phase — the verdict
/// belongs to the execution-time re-check. Composition is Kleene-style so
/// deferral survives `!`, `&&`, and `||` (a negated or chained deferred
/// atom must not collapse to a plan-time decision that prunes instances);
/// the bool-returning wrappers collapse `Deferred` to `true`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ConditionVerdict {
    Yes,
    No,
    Deferred,
}

impl ConditionVerdict {
    fn decided(value: bool) -> Self {
        if value {
            ConditionVerdict::Yes
        } else {
            ConditionVerdict::No
        }
    }

    fn into_bool(self) -> bool {
        match self {
            ConditionVerdict::Yes | ConditionVerdict::Deferred => true,
            ConditionVerdict::No => false,
        }
    }
}

/// Normalize a braced namespace placeholder operand to its bare evaluator
/// form: `{config.<key>}` → `config.<key>`, `{wildcard.<key>}` →
/// `wildcard.<key>` (issue #1717). Trivial surrounding whitespace inside the
/// braces is tolerated (`{ config.mode }`), matching how shell/`input`
/// placeholders render. Quoted literals (`'{config.mode}'`) are data and
/// deliberately NOT normalized (the token starts with a quote, not `{`).
///
/// Before issue #1717 a braced operand was not recognized as a config/
/// wildcard reference at all, so `when = "{config.mode} == 'b'"` fell into
/// the old default-true fallback and always ran. The evaluator now decodes
/// BOTH sides of a comparison through [`decode_condition_operand`] and
/// fails closed (decided false) on shapes it cannot decide without an
/// unexpanded placeholder. A malformed/empty namespace token
/// (`{config.}`, `{config.a b}`) is left untouched.
pub(crate) fn normalize_braced_namespace_operand(token: &str) -> Option<&str> {
    let inner = token.strip_prefix('{')?.strip_suffix('}')?.trim();
    let rest = inner
        .strip_prefix("config.")
        .or_else(|| inner.strip_prefix("wildcard."))?;
    let key = rest.trim();
    if key.is_empty() || key.chars().any(char::is_whitespace) || key.contains(['{', '}']) {
        return None;
    }
    Some(inner)
}

/// One decoded side of a `when` comparison (issue #1717).
///
/// The decoder is applied to BOTH operands so a comparison is symmetric:
/// `'y' == {config.mode}` and `{config.mode} == 'y'` decide the same
/// verdict, and `true == {config.off}` no longer slips through to a
/// default-true fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ConditionOperand<'a> {
    /// `config.<key>` or the braced `{config.<key>}` form (key trimmed).
    Config(&'a str),
    /// `wildcard.<key>` or the braced `{wildcard.<key>}` form (key trimmed).
    Wildcard(&'a str),
    /// A single- or double-quoted string literal, unquoted (doubled wrapper
    /// quotes unescaped exactly as [`strip_quotes`] does).
    Quoted(String),
    /// Anything else (a bare number/`true`/`false`, a function atom, a
    /// malformed or unexpanded `{...}` token, or junk).
    Bare(&'a str),
}

/// Decode one trimmed comparison operand token (issue #1717). Braced
/// `{config.<key>}` / `{wildcard.<key>}` tokens are normalized to their
/// bare namespace form first; a malformed token (`{config.}`, `{config.a
/// b}`) stays `Bare` so the comparison fails closed unless it still holds
/// an unexpanded placeholder.
fn decode_condition_operand(token: &str) -> ConditionOperand<'_> {
    let token = token.trim();
    let normalized = normalize_braced_namespace_operand(token).unwrap_or(token);
    if let Some(key) = normalized.strip_prefix("config.") {
        let key = key.trim();
        if !key.is_empty() && !key.chars().any(char::is_whitespace) {
            return ConditionOperand::Config(key);
        }
    }
    if let Some(key) = normalized.strip_prefix("wildcard.") {
        let key = key.trim();
        if !key.is_empty() && !key.chars().any(char::is_whitespace) {
            return ConditionOperand::Wildcard(key);
        }
    }
    if let Some(quoted) = strip_quotes(normalized) {
        return ConditionOperand::Quoted(quoted);
    }
    ConditionOperand::Bare(normalized)
}

/// Whether the expression still carries a brace-delimited placeholder
/// (`{sample}`, `{values.x}`, `{meta.col}`, `{input_group.g}`, or a
/// malformed `{config.}`). Those are resolved per instance / at expansion
/// time; an undecidable comparison touching one must stay live
/// (conservatively true) instead of pruning the rule.
fn contains_placeholder_brace(text: &str) -> bool {
    text.contains('{') || text.contains('}')
}

/// Comparison operators recognized by the `when` evaluator, the per-instance
/// bakers, and the lint scanners. Longest-first so `>=` and `<=` are never
/// read as `>` / `<`; every matcher shares this one list so the evaluator,
/// the bakers, and the lints cannot drift apart.
pub(crate) const WHEN_COMPARISON_OPS: [&str; 6] = [">=", "<=", "==", "!=", ">", "<"];

/// Whether `text` starts with a function atom, which may appear on either side
/// of a comparison (`2 == len({config.a})` swaps into `len({config.a}) == 2`).
fn starts_with_condition_function(text: &str) -> bool {
    text.split_once('(')
        .is_some_and(|(name, _)| is_condition_function(name))
}

/// Mirror a comparison operator for an operand swap (`a > b` ⇔ `b < a`).
fn swap_comparison_op(op: &str) -> &str {
    match op {
        "==" => "==",
        "!=" => "!=",
        ">=" => "<=",
        "<=" => ">=",
        ">" => "<",
        "<" => ">",
        other => other,
    }
}

/// Compare two config values (issue #1717: `{config.a} != {config.b}`).
///
/// Missing on either side → false for EVERY operator (including `!=` and
/// ordering ops; an undecidable operand closes the gate, matching the
/// single-operand missing-key rule). Type match is strict for booleans
/// (`==`/`!=` only) and strings (`compare_strings`, numeric-first);
/// integers and floats compare across each other as `f64` so `config.n <
/// config.threshold` works; `==`/`!=` on floats use the same 1e-9 tolerance
/// as [`compare_config_value`]. A type mismatch decides false.
fn compare_config_values(lhs: Option<&toml::Value>, rhs: Option<&toml::Value>, op: &str) -> bool {
    let (Some(lhs), Some(rhs)) = (lhs, rhs) else {
        return false;
    };
    match (lhs, rhs) {
        (toml::Value::Boolean(a), toml::Value::Boolean(b)) => match op {
            "==" => a == b,
            "!=" => a != b,
            _ => false,
        },
        (toml::Value::Integer(a), toml::Value::Integer(b)) => match op {
            "==" => a == b,
            "!=" => a != b,
            ">=" => a >= b,
            "<=" => a <= b,
            ">" => a > b,
            "<" => a < b,
            _ => false,
        },
        (toml::Value::Float(a), toml::Value::Float(b)) => compare_f64(*a, *b, op),
        (toml::Value::Integer(a), toml::Value::Float(b)) => compare_f64(*a as f64, *b, op),
        (toml::Value::Float(a), toml::Value::Integer(b)) => compare_f64(*a, *b as f64, op),
        (toml::Value::String(a), toml::Value::String(b)) => compare_strings(a, b, op),
        _ => false,
    }
}

/// Float comparison with the shared `==`/`!=` tolerance.
fn compare_f64(a: f64, b: f64, op: &str) -> bool {
    const FLOAT_EQ_EPSILON: f64 = 1e-9;
    match op {
        "==" => (a - b).abs() < FLOAT_EQ_EPSILON,
        "!=" => (a - b).abs() >= FLOAT_EQ_EPSILON,
        ">=" => a >= b,
        "<=" => a <= b,
        ">" => a > b,
        "<" => a < b,
        _ => false,
    }
}

/// Stringify a config value for a mixed config-vs-wildcard comparison
/// (issue #1717). Scalars only: booleans render `true`/`false`, integers
/// and floats via `to_string`, strings verbatim; arrays/tables have no
/// scalar canonical form and decide false (returns `None`).
fn config_value_as_scalar_string(value: &toml::Value) -> Option<String> {
    match value {
        toml::Value::Boolean(b) => Some(b.to_string()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        toml::Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// Literal text of a decoded comparison operand, or `None` when the operand
/// is not a plain literal: a config/wildcard reference, a function atom, or
/// a token still carrying an unexpanded `{...}` placeholder is not a literal.
fn literal_operand_text<'o>(operand: &'o ConditionOperand<'_>) -> Option<&'o str> {
    match operand {
        ConditionOperand::Quoted(text) => Some(text.as_str()),
        ConditionOperand::Bare(text)
            if !contains_placeholder_brace(text) && !starts_with_condition_function(text) =>
        {
            Some(text)
        }
        _ => None,
    }
}

/// Compare two decoded wildcard values (issue #1717). Either side deferred →
/// [`ConditionVerdict::Deferred`]; missing on either side → false for EVERY
/// operator (including `!=`); otherwise the numeric-first string comparison
/// shared with the wildcard-vs-literal path.
fn compare_wildcard_values(lhs: Option<&String>, rhs: Option<&String>, op: &str) -> bool {
    let (Some(lhs), Some(rhs)) = (lhs, rhs) else {
        return false;
    };
    compare_strings(lhs, rhs, op)
}

/// Mixed config-vs-wildcard comparison (issue #1717): the config value is
/// stringified ([`config_value_as_scalar_string`]) and compared with the
/// wildcard binding through [`compare_strings`]. Missing either side (or a
/// non-scalar config value) → false for every operator.
fn compare_config_with_wildcard(
    config: Option<&toml::Value>,
    wildcard: Option<&String>,
    op: &str,
    config_on_left: bool,
) -> bool {
    let (Some(config), Some(wildcard)) = (config, wildcard) else {
        return false;
    };
    let Some(config_text) = config_value_as_scalar_string(config) else {
        return false;
    };
    if config_on_left {
        compare_strings(&config_text, wildcard, op)
    } else {
        compare_strings(wildcard, &config_text, op)
    }
}

/// Decide a comparison whose operands were both decoded through
/// [`decode_condition_operand`] (issue #1717). Returns `None` when the
/// operand pair is outside the comparison matrix (a bare/invalid literal
/// pair, or a function atom on one side), leaving the caller to apply the
/// function-swap and brace-conservative rules.
fn evaluate_decoded_comparison(
    lhs: &ConditionOperand<'_>,
    rhs: &ConditionOperand<'_>,
    op: &str,
    eval: &ConditionEval<'_>,
) -> Option<ConditionVerdict> {
    match (lhs, rhs) {
        (ConditionOperand::Config(a), ConditionOperand::Config(b)) => {
            Some(ConditionVerdict::decided(compare_config_values(
                eval.config_values.get(*a),
                eval.config_values.get(*b),
                op,
            )))
        }
        (ConditionOperand::Wildcard(a), ConditionOperand::Wildcard(b)) => {
            if eval.wildcard_is_deferred(a) || eval.wildcard_is_deferred(b) {
                return Some(ConditionVerdict::Deferred);
            }
            Some(ConditionVerdict::decided(compare_wildcard_values(
                eval.wildcard_values.get(*a),
                eval.wildcard_values.get(*b),
                op,
            )))
        }
        (ConditionOperand::Config(key), ConditionOperand::Wildcard(wkey)) => {
            if eval.wildcard_is_deferred(wkey) {
                return Some(ConditionVerdict::Deferred);
            }
            Some(ConditionVerdict::decided(compare_config_with_wildcard(
                eval.config_values.get(*key),
                eval.wildcard_values.get(*wkey),
                op,
                true,
            )))
        }
        (ConditionOperand::Wildcard(wkey), ConditionOperand::Config(key)) => {
            if eval.wildcard_is_deferred(wkey) {
                return Some(ConditionVerdict::Deferred);
            }
            Some(ConditionVerdict::decided(compare_config_with_wildcard(
                eval.config_values.get(*key),
                eval.wildcard_values.get(*wkey),
                op,
                false,
            )))
        }
        (ConditionOperand::Config(key), rhs) => {
            let literal = literal_operand_text(rhs)?;
            Some(ConditionVerdict::decided(compare_config_value(
                eval.config_values.get(*key),
                op,
                literal,
            )))
        }
        (ConditionOperand::Wildcard(key), rhs) => {
            if eval.wildcard_is_deferred(key) {
                return Some(ConditionVerdict::Deferred);
            }
            let literal = literal_operand_text(rhs)?;
            Some(ConditionVerdict::decided(compare_wildcard_value(
                eval.wildcard_values.get(*key),
                op,
                literal,
            )))
        }
        (lhs, ConditionOperand::Config(key)) => {
            let literal = literal_operand_text(lhs)?;
            Some(ConditionVerdict::decided(compare_config_value(
                eval.config_values.get(*key),
                swap_comparison_op(op),
                literal,
            )))
        }
        (lhs, ConditionOperand::Wildcard(key)) => {
            if eval.wildcard_is_deferred(key) {
                return Some(ConditionVerdict::Deferred);
            }
            let literal = literal_operand_text(lhs)?;
            Some(ConditionVerdict::decided(compare_wildcard_value(
                eval.wildcard_values.get(*key),
                swap_comparison_op(op),
                literal,
            )))
        }
        (ConditionOperand::Quoted(a), ConditionOperand::Quoted(b)) => {
            Some(ConditionVerdict::decided(compare_strings(a, b, op)))
        }
        _ => None,
    }
}

/// Decide one top-level comparison (issue #1717): both operands are decoded
/// symmetrically, so `'y' == {config.mode}` and `{config.mode} == 'y'` reach
/// the same verdict. Shapes outside the operand matrix with a recognized
/// function atom on the right (`2 == len({config.a})`) are swapped into the
/// function's canonical left-hand position and re-evaluated once (the
/// recursed string starts with a function head, so this cannot loop). Any
/// remaining undecidable comparison fails closed (decided false) unless an
/// operand still carries an unexpanded `{...}` placeholder, which is
/// resolved at expansion time and stays conservatively live.
fn evaluate_comparison(
    lhs_text: &str,
    rhs_text: &str,
    op: &str,
    eval: &mut ConditionEval<'_>,
    negated: bool,
) -> ConditionVerdict {
    let lhs = decode_condition_operand(lhs_text);
    let rhs = decode_condition_operand(rhs_text);
    if let Some(verdict) = evaluate_decoded_comparison(&lhs, &rhs, op, eval) {
        return verdict;
    }
    if starts_with_condition_function(rhs_text)
        && !matches!(
            lhs,
            ConditionOperand::Config(_) | ConditionOperand::Wildcard(_)
        )
        && !starts_with_condition_function(lhs_text)
    {
        let swapped = format!("{rhs_text} {} {lhs_text}", swap_comparison_op(op));
        return evaluate_condition_inner(&swapped, eval, negated);
    }
    if contains_placeholder_brace(lhs_text) || contains_placeholder_brace(rhs_text) {
        ConditionVerdict::Yes
    } else {
        ConditionVerdict::No
    }
}

fn evaluate_condition_inner(
    s: &str,
    eval: &mut ConditionEval<'_>,
    negated: bool,
) -> ConditionVerdict {
    let s = s.trim();
    // A whole-expression braced namespace placeholder (issue #1717) is the
    // bare operand in truthiness position. Normalizing here also covers each
    // operand after `!`/`&&`/`||`/parenthesis recursion, which re-enters
    // this function.
    let s = normalize_braced_namespace_operand(s).unwrap_or(s);
    // An unterminated quote means the expression cannot be tokenized: the
    // quote-aware scanners cannot distinguish grouping or operators inside
    // the string. Fail closed (issue #1622 review); the final fallthrough
    // also decides false for undecodable expressions.
    if has_unbalanced_quotes(s) {
        return ConditionVerdict::No;
    }
    if s.is_empty() || s == "true" {
        return ConditionVerdict::Yes;
    }
    if s == "false" {
        return ConditionVerdict::No;
    }
    if s.starts_with('(') && s.ends_with(')') && balanced_parens(s) {
        return evaluate_condition_inner(&s[1..s.len() - 1], eval, negated);
    }
    if let Some(idx) = find_top_level_op(s, "||") {
        let lhs = evaluate_condition_inner(&s[..idx], eval, negated);
        // Kleene OR: a decided Yes short-circuits; otherwise a Deferred on
        // either side defers the whole disjunction.
        if lhs == ConditionVerdict::Yes {
            return ConditionVerdict::Yes;
        }
        return match evaluate_condition_inner(&s[idx + 2..], eval, negated) {
            ConditionVerdict::Yes => ConditionVerdict::Yes,
            ConditionVerdict::Deferred => ConditionVerdict::Deferred,
            ConditionVerdict::No => lhs,
        };
    }
    if let Some(idx) = find_top_level_op(s, "&&") {
        let lhs = evaluate_condition_inner(&s[..idx], eval, negated);
        // Kleene AND: a decided No short-circuits; otherwise a Deferred on
        // either side defers the whole conjunction.
        if lhs == ConditionVerdict::No {
            return ConditionVerdict::No;
        }
        return match evaluate_condition_inner(&s[idx + 2..], eval, negated) {
            ConditionVerdict::No => ConditionVerdict::No,
            ConditionVerdict::Deferred => ConditionVerdict::Deferred,
            ConditionVerdict::Yes => lhs,
        };
    }
    if let Some(rest) = s.strip_prefix('!') {
        return match evaluate_condition_inner(rest.trim(), eval, !negated) {
            ConditionVerdict::Yes => ConditionVerdict::No,
            ConditionVerdict::No => ConditionVerdict::Yes,
            ConditionVerdict::Deferred => ConditionVerdict::Deferred,
        };
    }
    // `len(...)` — cardinality of a config value (issue #252): array length,
    // string char count, table key count. An absent key has length 0 (nothing
    // in it), so `len(config.x) > 0` separates "declared non-empty" from
    // "absent or empty" without changing the bare truthiness of arrays
    // (`Some(_) => true` — `when = "config.gene_sets"` stays true for `[]`).
    if let Some(rest) = s.strip_prefix("len(")
        && let Some(close) = find_matching_paren(rest)
    {
        let inner = normalize_braced_namespace_operand(rest[..close].trim())
            .unwrap_or(rest[..close].trim());
        let after = rest[close + 1..].trim();
        let n = if let Some(key) = inner.strip_prefix("config.") {
            // Absent key: 0 elements (nothing in it) — `len(config.x) == 0`
            // is true both for an empty array and an undefined key. Defined
            // non-length types (bool/number) stay None: they have no length.
            match eval.config_values.get(key.trim()) {
                Some(v) => len_of_value(Some(v)),
                None => Some(0),
            }
        } else if let Some(key) = inner.strip_prefix("wildcard.") {
            if eval.wildcard_is_deferred(key) {
                return ConditionVerdict::Deferred;
            }
            eval.wildcard_values
                .get(key.trim())
                .map(|v| v.chars().count() as i64)
        } else if is_quoted_literal(inner) {
            // `len('a.txt')` counts the literal's characters. A quoted string
            // is data, not a file path: the file-reading functions are the
            // explicit way to inspect a path.
            Some(strip_matching_quotes(inner).chars().count() as i64)
        } else {
            // `len()` of an unnamespaced term — outside the condition
            // vocabulary; evaluate false rather than silently treating an
            // unquoted path as a literal.
            None
        };
        if after.is_empty() {
            // Bare `len(config.x)` — true when the value exists and is
            // non-empty.
            return ConditionVerdict::decided(n.is_some_and(|n| n > 0));
        }
        // The length is compared like a runtime count (issue #1717): a
        // non-numeric right-hand side or a lengthless left-hand value
        // (`len(config.flag) != 'few'`) decides false for EVERY operator,
        // including `!=` — before, a non-numeric threshold parsed to
        // `i64::MIN` and `!=` evaluated true.
        return compare_runtime_number(n.map(RuntimeNumber::Integer), after, eval);
    }
    if let Some(inner) = s
        .strip_prefix("file_exists(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let path = inner.trim().trim_matches('"').trim_matches('\'');
        let exists = match eval.base_dir {
            Some(root) if !Path::new(path).is_absolute() => root.join(path).exists(),
            _ => Path::new(path).exists(),
        };
        // W047 probe only: a missing target in positive polarity is unknown
        // at plan time, not a decided false — the warning path records it
        // and keeps the gate undecided so the caller can tell a
        // runtime-dependent drop from an ordinary plan-time prune. A missing
        // target under `!` stays decided false (the negation is already
        // satisfied by its absence): deferring or reporting it would name a
        // path whose pre-creation closes the negated gate. Existing targets
        // stay decided (a pre-created flag schedules the instance as
        // before).
        if !exists && eval.defer_missing_file_exists && !negated {
            eval.record_deferred_path(path);
            return ConditionVerdict::Deferred;
        }
        return ConditionVerdict::decided(exists);
    }
    // Runtime regex extraction (issue #312): `regex_extract(path, pattern,
    // group?)` parses a number out of a text report — the flagstat
    // mapped-count and bcftools-stats record-count gates no counting fn
    // can express, and metrics such as a rate of 92.7. The captured text
    // must parse as an integer or a decimal (when-language comparisons
    // are numeric); the group defaults to 0 (the
    // whole match). Line-oriented (`(?m)`) so `^`/`$` anchor per line.
    // Malformed CALLS defer at plan time like every other gate that
    // cannot yet be established (the instance survives to the execution
    // re-check) and fail closed at execution time.
    if let Some(rest) = s.strip_prefix("regex_extract(")
        && let Some(close) = find_matching_paren(rest)
    {
        let after = rest[close + 1..].trim();
        let args = split_top_level_commas(&rest[..close]);
        let parsed: Option<(&str, &str, usize)> = match args.as_slice() {
            [p, pat] => Some((
                strip_matching_quotes(p.trim()),
                strip_matching_quotes(pat.trim()),
                0,
            )),
            [p, pat, g] => {
                let group = strip_matching_quotes(g.trim()).trim().parse::<usize>().ok();
                group.map(|group| {
                    (
                        strip_matching_quotes(p.trim()),
                        strip_matching_quotes(pat.trim()),
                        group,
                    )
                })
            }
            _ => None,
        };
        let Some((raw_path, pattern, group)) = parsed else {
            return eval.malformed_call_verdict();
        };
        // Compile FIRST — a malformed pattern fails before any file I/O.
        let re = match regex::Regex::new(&format!("(?m){pattern}")) {
            Ok(re) => re,
            Err(_) => return eval.malformed_call_verdict(),
        };
        let candidate = match eval.resolve_reader_path(raw_path, negated) {
            Ok(candidate) => candidate,
            Err(verdict) => return verdict,
        };
        let n = read_text_report(&candidate).and_then(|content| {
            let caps = re.captures(&content)?;
            RuntimeNumber::parse(caps.get(group)?.as_str())
        });
        return compare_runtime_number(n, after, eval);
    }
    // One number of a JSON report (issue #1882): `json_value(path, field)`.
    // Unlike the first match of a regular expression, a field names one place
    // in the document, whatever the order of its keys.
    if let Some(rest) = s.strip_prefix("json_value(")
        && let Some(close) = find_matching_paren(rest)
    {
        let after = rest[close + 1..].trim();
        let args = split_top_level_commas(&rest[..close]);
        let [raw_path, field] = args.as_slice() else {
            return eval.malformed_call_verdict();
        };
        let field = strip_matching_quotes(field.trim());
        if json_field_error(field).is_some() {
            return eval.malformed_call_verdict();
        }
        let raw_path = strip_matching_quotes(raw_path.trim());
        let candidate = match eval.resolve_reader_path(raw_path, negated) {
            Ok(candidate) => candidate,
            Err(verdict) => return verdict,
        };
        let n = read_text_report(&candidate).and_then(|text| json_number(&text, field));
        return compare_runtime_number(n, after, eval);
    }
    // Runtime file-reading functions (issue #282): `reads_count(path)`,
    // `wc_lines(path)`, `file_size(path)` — a small pure-read stdlib so
    // `when` can gate on runtime-produced values, e.g.
    // `reads_count('{sample}/trimmed/{sample}.fq.gz') > config.min_reads`.
    // Only these three names are recognized by THIS loop (`regex_extract` and
    // `json_value` above have their own multi-arg parsers), only `when`
    // strings reach this evaluator, and each function just opens a file and counts — no shell,
    // no arbitrary code. `{wildcard}` tokens in the path expand against the
    // caller's wildcard context (unbound tokens cannot exist on disk and
    // fall into the missing-file semantics below). Relative paths resolve
    // against `workdir` when one is supplied (execution time and
    // config-change replay): a missing file there means the producer has
    // not delivered it, so the atom fails closed. Without a workdir (plan
    // time) a file the run has not produced yet leaves the atom
    // **Deferred** — the verdict is made at the execution-time re-check and
    // expansion must not drop the instance. Composition is Kleene-style
    // (`!`/`&&`/`||` propagate the deferral; see [`ConditionVerdict`]), so
    // negated or chained forms are equally safe at plan time. A file that
    // exists and is not an output of the run evaluates to its real value in
    // both phases (a prior run's own output being overwritten this run
    // counts as pending via `pending_outputs`).
    for name in ["reads_count", "wc_lines", "file_size"] {
        let Some(rest) = s.strip_prefix(name) else {
            continue;
        };
        if !rest.starts_with('(') {
            continue;
        }
        let Some(close) = find_matching_paren(&rest[1..]) else {
            continue;
        };
        let arg = rest[1..1 + close].trim();
        let after = rest[close + 2..].trim();
        let raw_path = arg.trim_matches('"').trim_matches('\'');
        let candidate = match eval.resolve_reader_path(raw_path, negated) {
            Ok(candidate) => candidate,
            Err(verdict) => return verdict,
        };
        let n = match name {
            "file_size" => std::fs::metadata(&candidate).ok().map(|md| md.len() as i64),
            "reads_count" => count_fastq_records(&candidate),
            _ => count_text_lines(&candidate),
        };
        return compare_runtime_number(n.map(RuntimeNumber::Integer), after, eval);
    }
    // Comparison operands are decoded symmetrically (issue #1717) and every
    // undecidable comparison fails closed; see [`evaluate_comparison`].
    for op in &WHEN_COMPARISON_OPS {
        if let Some(idx) = find_top_level_op(s, op) {
            let lhs_text = s[..idx].trim();
            let rhs_text = s[idx + op.len()..].trim();
            return evaluate_comparison(lhs_text, rhs_text, op, eval, negated);
        }
    }
    if let Some(key) = s.strip_prefix("config.").map(str::trim) {
        return ConditionVerdict::decided(match eval.config_values.get(key) {
            Some(toml::Value::Boolean(b)) => *b,
            Some(toml::Value::String(sv)) => !sv.is_empty() && sv != "false" && sv != "0",
            Some(toml::Value::Integer(i)) => *i != 0,
            Some(toml::Value::Float(f)) => *f != 0.0,
            Some(_) => true,
            None => false,
        });
    }
    if let Some(key) = s.strip_prefix("wildcard.").map(str::trim) {
        // Truthiness of a wildcard binding. An absent key is false — an
        // unbound wildcard reference means the condition cannot be met
        // (W027 warns about keys no instance can ever bind). Instances
        // expansion kept are baked with their per-instance values, so this
        // strict rule only vetoes rules whose wildcard reference is
        // genuinely unresolvable.
        if eval.wildcard_is_deferred(key) {
            return ConditionVerdict::Deferred;
        }
        return ConditionVerdict::decided(match eval.wildcard_values.get(key) {
            Some(v) => !v.is_empty() && v != "false" && v != "0",
            None => false,
        });
    }
    // Fail closed: an unrecognized bare identifier or malformed token is NOT
    // a live gate. A condition that still carries a placeholder brace
    // (`{sample}`, `{values.x}`, …) is resolved at expansion time and stays
    // conservatively live until then.
    if contains_placeholder_brace(s) {
        ConditionVerdict::Yes
    } else {
        ConditionVerdict::No
    }
}

/// Element count of a config/wildcard value for `len(...)` (issue #252).
/// Arrays count items, strings count chars, tables count keys, booleans and
/// numbers have no length (None → the comparison evaluates false; an absent
/// key is 0 elements so `len(config.missing) == 0` is true).
fn len_of_value(val: Option<&toml::Value>) -> Option<i64> {
    match val {
        Some(toml::Value::Array(items)) => Some(items.len() as i64),
        Some(toml::Value::String(s)) => Some(s.chars().count() as i64),
        Some(toml::Value::Table(t)) => Some(t.len() as i64),
        _ => None,
    }
}

fn is_quoted_literal(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() >= 2
        && matches!(
            (bytes[0], bytes[bytes.len() - 1]),
            (b'\'', b'\'') | (b'"', b'"')
        )
}

/// FASTQ record count for `reads_count(path)` (issue #282): every 4 lines
/// are one record. Plain and gzip-compressed (`.gz`, streamed through
/// `MultiGzDecoder`) files are supported; BAM/CRAM is out of scope for v1
/// (documented — needs a BGZF parser, not line arithmetic). The count is
/// the streamed line total divided by 4 — every line counts, including
/// blank ones.
fn count_fastq_records(path: &Path) -> Option<i64> {
    const RECORD_LINES: i64 = 4;
    let lines = count_lines_streamed(
        path,
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gz")),
    )?;
    Some(lines / RECORD_LINES)
}

/// Total line count for `wc_lines(path)` (issue #282): plain and
/// gzip-compressed (`.gz`, same detection as `reads_count`) text files —
/// the line count of the *decompressed* content.
fn count_text_lines(path: &Path) -> Option<i64> {
    count_lines_streamed(
        path,
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("gz")),
    )
}

/// Stream a file line by line, decompressing on the fly when `gzip` is set
/// (`MultiGzDecoder` handles concatenated gzip members, the form
/// chunked FASTQ pipelines produce). Returns `None` when the file cannot
/// be opened or read — the caller's missing-file semantics.
fn count_lines_streamed(path: &Path, gzip: bool) -> Option<i64> {
    // Refuse special files before opening: `File::open` on a writer-less
    // FIFO blocks forever — and this runs inside the scheduler loop, so a
    // leftover `tmp.fifo.read*` from a killed run (issue #695) would hang
    // the whole run, not just one job (same stat-first gate as
    // compute_file_checksum). Sockets/char devices have no line count.
    let md = std::fs::metadata(path).ok()?;
    if !md.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut lines = 0i64;
    if gzip {
        let reader = std::io::BufReader::new(flate2::read::MultiGzDecoder::new(file));
        for line in reader.lines() {
            line.ok()?;
            lines += 1;
        }
    } else {
        let reader = std::io::BufReader::new(file);
        for line in reader.lines() {
            line.ok()?;
            lines += 1;
        }
    }
    Some(lines)
}

/// A number in a runtime comparison. Integers stay integers, so counts and
/// file sizes compare exactly; only a decimal operand compares as `f64`.
#[derive(Debug, Clone, Copy)]
enum RuntimeNumber {
    Integer(i64),
    Decimal(f64),
}

impl RuntimeNumber {
    /// Integer or finite decimal text; `NaN` and infinities are no numbers.
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Ok(i) = text.parse::<i64>() {
            return Some(Self::Integer(i));
        }
        text.parse::<f64>().ok().and_then(Self::finite)
    }

    /// Threshold from `config.*`: typed integers/floats read directly,
    /// strings parsed (values merged from wildcard bindings arrive as
    /// strings).
    fn from_config(value: &toml::Value) -> Option<Self> {
        match value {
            toml::Value::Integer(i) => Some(Self::Integer(*i)),
            toml::Value::Float(f) => Self::finite(*f),
            toml::Value::String(s) => Self::parse(s),
            _ => None,
        }
    }

    fn finite(f: f64) -> Option<Self> {
        f.is_finite().then_some(Self::Decimal(f))
    }

    fn as_f64(self) -> f64 {
        match self {
            Self::Integer(i) => i as f64,
            Self::Decimal(f) => f,
        }
    }

    fn compare(self, other: Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Integer(a), Self::Integer(b)) => a.cmp(&b),
            // Both sides are finite, so an order always exists.
            _ => self
                .as_f64()
                .partial_cmp(&other.as_f64())
                .unwrap_or(std::cmp::Ordering::Equal),
        }
    }
}

/// Quote-state tracking shared by the when-string scanners. A quote
/// toggles its state only when NOT backslash-escaped: regex patterns
/// legitimately contain escaped quotes (`\"mapped\"`), and treating them
/// as delimiters desyncs the scanner (issue #312 review, #1622).
///
/// Escaping is decided by the parity of the preceding backslash run: a
/// quote after `\\` (a literal regex backslash) is a delimiter, not an
/// escaped quote — only an odd run escapes it.
#[derive(Default)]
pub(crate) struct QuoteState {
    in_double: bool,
    in_single: bool,
}

impl QuoteState {
    pub(crate) fn advance(&mut self, bytes: &[u8], i: usize) {
        let b = bytes[i];
        let escaped = preceded_by_odd_backslashes(bytes, i);
        match b {
            b'"' if !escaped && !self.in_single => self.in_double = !self.in_double,
            b'\'' if !escaped && !self.in_double => self.in_single = !self.in_single,
            _ => {}
        }
    }
    pub(crate) fn in_quote(&self) -> bool {
        self.in_double || self.in_single
    }
}

/// Whether the byte at `i` is escaped by an odd-length run of backslashes
/// immediately before it.
fn preceded_by_odd_backslashes(bytes: &[u8], i: usize) -> bool {
    let mut count = 0usize;
    let mut j = i;
    while j > 0 && bytes[j - 1] == b'\\' {
        count += 1;
        j -= 1;
    }
    count % 2 == 1
}

/// Whether a `when` expression ends inside an unterminated single- or
/// double-quoted string. Uses the same quote/escaper rules as the scanners
/// (`QuoteState`), so escaped quotes (`\"`) and a literal backslash before a
/// closing quote (`\\`) stay balanced. An unbalanced expression is rejected
/// as decided false by the evaluator before any comparison is attempted
/// (issue #1622 review).
fn has_unbalanced_quotes(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut quotes = QuoteState::default();
    for i in 0..bytes.len() {
        quotes.advance(bytes, i);
    }
    quotes.in_quote()
}

/// Byte index of the `)` that balances an opening `(` already consumed by
/// the caller — the input starts just after that `(`. Respects nesting and
/// quoted strings (quote-aware: parens inside single- or double-quoted
/// arguments are data, issue #1622).
pub(crate) fn find_matching_paren(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 1i32;
    let mut quotes = QuoteState::default();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        quotes.advance(bytes, i);
        let b = bytes[i];
        if !quotes.in_quote() {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Split function arguments on top-level commas. Commas inside `()` groups,
/// `{}` regex quantifiers (`\d{2,3}`), `[]` character classes, or quoted
/// arguments do not split — the delimiter only counts at nesting depth
/// zero, outside quotes (issue #312 review: `'AC=(\d+),AN=(\d+)'` is ONE
/// argument).
pub(crate) fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    let bytes = s.as_bytes();
    let mut quotes = QuoteState::default();
    for (i, c) in s.char_indices() {
        quotes.advance(bytes, i);
        if quotes.in_quote() {
            continue;
        }
        match c {
            '(' | '{' | '[' => depth += 1,
            ')' | '}' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Strip an argument's wrapping quote pair — only a MATCHING pair of the
/// same quote character is removed. A regex pattern whose first and last
/// characters are the OTHER quote style keeps them (they are content:
/// `"(\\d+)"` matches quoted numbers, and `'(\\d+)'` stays intact when
/// authored under double quotes) (issue #312 review).
pub(crate) fn strip_matching_quotes(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let (first, last) = (bytes[0], bytes[bytes.len() - 1]);
        if (first == b'\'' || first == b'"') && last == first {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// The when-string content OUTSIDE quoted arguments, one string per
/// unquoted span (delimiter quotes and quoted content excluded). Used by
/// the lint layer (issue #312): `config.<key>` text inside a
/// `regex_extract` pattern argument is a string literal, not a variable
/// reference.
pub(crate) fn unquoted_spans(s: &str) -> Vec<String> {
    let bytes = s.as_bytes();
    let mut quotes = QuoteState::default();
    let mut prev_in_quote = false;
    let mut spans = Vec::new();
    let mut current = String::new();
    for (i, c) in s.char_indices() {
        quotes.advance(bytes, i);
        let in_quote = quotes.in_quote();
        if in_quote && !prev_in_quote {
            spans.push(std::mem::take(&mut current));
        } else if !in_quote {
            current.push(c);
        }
        prev_in_quote = in_quote;
    }
    spans.push(current);
    spans.retain(|s| !s.is_empty());
    spans
}

/// Detailed deferral result from [`resolve_runtime_path`].
struct RuntimePathDeferral {
    verdict: ConditionVerdict,
    path: String,
    /// The path matches a concrete pending output of this run.
    pending: bool,
    /// The path exists on disk AND matches a pending output — i.e. a stale
    /// previous-run value the producer will overwrite. Such a read is
    /// reported as W047 even when the atom sits under `!`; a merely missing
    /// file is not.
    stale: bool,
}

/// Shared preamble of the runtime file-reading atoms (issues #282/#312):
/// expand wildcards, resolve the path against the workdir, and apply the
/// plan-time deferral rule (missing file, or a previous run's leftover
/// this run's producer will overwrite). `Err(RuntimePathDeferral)` carries
/// the deferred verdict plus the pending/stale classification; otherwise
/// the candidate path is returned.
///
/// Relative paths never fall back to the engine process's cwd: without a
/// workdir they defer as unresolvable (issue #1669 review), because a
/// run-relative file belongs under the run workdir (what the executor
/// uses), not wherever the CLI happened to start. A file that is missing
/// (or matches `pending_outputs`) also defers while evaluating at plan
/// time (`workdir.is_none() || pending_outputs.is_some()`); execution-time
/// callers pass a workdir with no pending set and fail closed on missing
/// files instead.
fn resolve_runtime_path(
    raw_path: &str,
    wildcard_values: &HashMap<String, String>,
    workdir: Option<&std::path::Path>,
    pending_outputs: Option<&[String]>,
    plan_time: bool,
) -> std::result::Result<PathBuf, RuntimePathDeferral> {
    let expanded = crate::wildcard::expand_pattern(raw_path, wildcard_values)
        .unwrap_or_else(|_| raw_path.to_string());
    // Plan-time deferral: the referenced output cannot exist yet, or it
    // exists only as a previous run's leftover that this run's producer
    // will overwrite (`pending_outputs`). Pending outputs are concrete
    // instance paths from the workflow's domain (never raw templates), and
    // the concrete target is `expanded` — match in `(path, pattern)` order.
    // The expanded path and its pending/stale classification travel with
    // the Deferred verdict so W047 names the concrete target, attributes
    // its producer, and does not tell the user to pre-create a pending
    // output.
    let pending = pending_outputs
        .is_some_and(|pending| pending.iter().any(|p| path_matches_output(&expanded, p)));
    let candidate = if Path::new(&expanded).is_absolute() {
        Some(PathBuf::from(&expanded))
    } else {
        workdir.map(|root| root.join(&expanded))
    };
    let Some(candidate) = candidate else {
        return Err(RuntimePathDeferral {
            verdict: ConditionVerdict::Deferred,
            path: expanded,
            pending,
            stale: false,
        });
    };
    let exists = candidate.exists();
    if pending || (plan_time && !exists) {
        return Err(RuntimePathDeferral {
            verdict: ConditionVerdict::Deferred,
            path: expanded,
            pending,
            stale: exists && pending,
        });
    }
    Ok(candidate)
}

/// What is wrong with the field argument of `json_value`, if anything. A field
/// is a JSON Pointer (RFC 6901) without its leading slash.
pub(crate) fn json_field_error(field: &str) -> Option<&'static str> {
    if field.is_empty() {
        return Some("the field is empty");
    }
    if field.starts_with('/') {
        return Some("the field starts with '/' (write 'a/b', not '/a/b')");
    }
    let bad_escape = field
        .split('~')
        .skip(1)
        .any(|rest| !rest.starts_with(['0', '1']));
    bad_escape.then_some("'~' in the field is not followed by 0 or 1 ('~0' is '~', '~1' is '/')")
}

/// The number at `field` of a JSON document, or `None` for broken JSON, a
/// missing field, or a value that is no number. A text is read as
/// `regex_extract` reads its capture.
///
/// An integer outside `i64` has no exact value here. The parser hands one
/// beyond `u64` over as `f64`, where `1e20` looks the same as its digits
/// written out, so every number of that size counts as unreadable.
fn json_number(text: &str, field: &str) -> Option<RuntimeNumber> {
    const I64_LIMIT: f64 = 9_223_372_036_854_775_808.0; // 2^63
    let document: serde_json::Value = serde_json::from_str(text).ok()?;
    match document.pointer(&format!("/{field}"))? {
        serde_json::Value::Number(number) => match number.as_i64() {
            Some(integer) => Some(RuntimeNumber::Integer(integer)),
            None => number
                .as_f64()
                .filter(|decimal| decimal.abs() < I64_LIMIT)
                .and_then(RuntimeNumber::finite),
        },
        serde_json::Value::String(text) => RuntimeNumber::parse(text),
        _ => None,
    }
}

/// Read a text report for `regex_extract` (issue #312) and
/// `json_value` (issue #1882): transparent `.gz`
/// decompression like the counting fns, bounded at 16 MiB (reports are
/// small; the cap keeps every phase's read cheap and predictable).
fn read_text_report(path: &Path) -> Option<String> {
    const MAX_REPORT_BYTES: u64 = 16 * 1024 * 1024;
    let meta = std::fs::metadata(path).ok()?;
    // Same FIFO/special-file gate as count_lines_streamed: the 16 MiB size
    // cap can't save us — a FIFO reports 0 bytes, then `File::open` blocks
    // the scheduler loop forever.
    if !meta.is_file() {
        return None;
    }
    if meta.len() > MAX_REPORT_BYTES {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut buf = String::new();
    let read = if path.to_string_lossy().ends_with(".gz") {
        use std::io::Read;
        flate2::read::MultiGzDecoder::new(file)
            .take(MAX_REPORT_BYTES + 1)
            .read_to_string(&mut buf)
    } else {
        use std::io::Read;
        file.take(MAX_REPORT_BYTES + 1).read_to_string(&mut buf)
    };
    read.ok()?;
    if buf.len() as u64 > MAX_REPORT_BYTES {
        return None;
    }
    Some(buf)
}

/// Shared comparison tail of the runtime file-reading atoms (issues #282
/// and #312): compare a read value against a runtime threshold (a number
/// literal, a quoted number, a `config.*` value, or a per-instance
/// `wildcard.*` value), fail-closed on missing/unparseable values.
fn compare_runtime_number(
    n: Option<RuntimeNumber>,
    after: &str,
    eval: &ConditionEval<'_>,
) -> ConditionVerdict {
    if after.is_empty() {
        // Bare `reads_count('x')` — true when a non-empty value was read
        // (consistent with bare `len(config.x)`).
        return ConditionVerdict::decided(
            n.is_some_and(|n| n.compare(RuntimeNumber::Integer(0)).is_gt()),
        );
    }
    let Some((op, rhs_text)) = WHEN_COMPARISON_OPS
        .iter()
        .find_map(|op| after.strip_prefix(op).map(|rhs| (*op, rhs)))
    else {
        return ConditionVerdict::No;
    };
    match resolve_runtime_threshold(rhs_text, eval) {
        // A deferred threshold cannot be established yet: stays undecided so
        // scatter expansion re-evaluates with the real binding.
        ThresholdResolution::Deferred => ConditionVerdict::Deferred,
        // Unresolvable threshold (absent config key, non-numeric): the gate
        // cannot be established — the same absent-key behavior as
        // `compare_config_value`.
        ThresholdResolution::Unresolvable => ConditionVerdict::No,
        ThresholdResolution::Value(rhs_num) => {
            // Missing or unreadable at the deciding phase: the producer has
            // not delivered the file — fail closed.
            let Some(n) = n else {
                return ConditionVerdict::No;
            };
            let order = n.compare(rhs_num);
            ConditionVerdict::decided(match op {
                "==" => order.is_eq(),
                "!=" => order.is_ne(),
                ">=" => order.is_ge(),
                "<=" => order.is_le(),
                ">" => order.is_gt(),
                "<" => order.is_lt(),
                _ => false,
            })
        }
    }
}

/// Resolved right-hand threshold of a runtime number comparison.
enum ThresholdResolution {
    Value(RuntimeNumber),
    /// `wildcard.<key>` is the rule's own scatter variable — undecided until
    /// scatter expansion binds it.
    Deferred,
    /// Absent config key or non-numeric text — callers fail closed.
    Unresolvable,
}

/// Resolve the right-hand threshold of a runtime number comparison
/// (`len(...)`, `regex_extract(...)`, `reads_count`/`wc_lines`/`file_size`):
///
/// - `config.<key>` / `{config.<key>}` → the typed value through
///   [`RuntimeNumber::from_config`] (integers/floats direct, numeric
///   strings parsed);
/// - `wildcard.<key>` / `{wildcard.<key>}` → the per-instance binding,
///   parsed; a deferred wildcard stays [`ThresholdResolution::Deferred`];
/// - a quoted literal (`'2'`, `"2.5"`) → its content parsed, so a
///   per-instance threshold baked into a quoted string (`{meta.k}` →
///   `'2'`) compares instead of failing closed;
/// - anything else → [`RuntimeNumber::parse`].
fn resolve_runtime_threshold(rhs_text: &str, eval: &ConditionEval<'_>) -> ThresholdResolution {
    let rhs_text = rhs_text.trim();
    let rhs_text = normalize_braced_namespace_operand(rhs_text).unwrap_or(rhs_text);
    let number = if let Some(key) = rhs_text.strip_prefix("config.") {
        eval.config_values
            .get(key.trim())
            .and_then(RuntimeNumber::from_config)
    } else if let Some(key) = rhs_text.strip_prefix("wildcard.") {
        let key = key.trim();
        if eval.wildcard_is_deferred(key) {
            return ThresholdResolution::Deferred;
        }
        eval.wildcard_values
            .get(key)
            .and_then(|value| RuntimeNumber::parse(value))
    } else if let Some(unquoted) = strip_quotes(rhs_text) {
        RuntimeNumber::parse(&unquoted)
    } else {
        RuntimeNumber::parse(rhs_text)
    };
    match number {
        Some(n) => ThresholdResolution::Value(n),
        None => ThresholdResolution::Unresolvable,
    }
}

/// Lint-side shape of a runtime comparison threshold: does it name a number,
/// definitely not a number, or a value only known per instance / at runtime?
/// Shares [`resolve_runtime_threshold`] with the evaluator so W029 and the
/// runtime verdict cannot disagree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThresholdShape {
    Numeric,
    NonNumeric,
    /// A `wildcard.*` / placeholder operand, a deferred binding, or a
    /// `config.*` key the config does not define (E005 owns that error).
    Dynamic,
}

pub(crate) fn classify_runtime_threshold(
    rhs_text: &str,
    config_values: &HashMap<String, toml::Value>,
) -> ThresholdShape {
    let trimmed = rhs_text.trim();
    let normalized = normalize_braced_namespace_operand(trimmed).unwrap_or(trimmed);
    if normalized.starts_with("wildcard.") || contains_placeholder_brace(normalized) {
        return ThresholdShape::Dynamic;
    }
    if let Some(key) = normalized.strip_prefix("config.")
        && !config_values.contains_key(key.trim())
    {
        return ThresholdShape::Dynamic;
    }
    let wildcard_values: HashMap<String, String> = HashMap::new();
    let eval = ConditionEval::new(config_values, &wildcard_values, None, None, None, false);
    match resolve_runtime_threshold(rhs_text, &eval) {
        ThresholdResolution::Value(_) => ThresholdShape::Numeric,
        ThresholdResolution::Unresolvable => ThresholdShape::NonNumeric,
        ThresholdResolution::Deferred => ThresholdShape::Dynamic,
    }
}

/// Byte index of the first top-level (paren-depth-zero, outside quoted
/// strings) occurrence of `op` in `s`. Shared with the lint layer so a lint
/// pass and the evaluator agree on how a `when` expression splits.
pub(crate) fn find_top_level_op(s: &str, op: &str) -> Option<usize> {
    let op_bytes = op.as_bytes();
    let op_len = op_bytes.len();
    let bytes = s.as_bytes();
    let mut depth: i32 = 0;
    let mut quotes = QuoteState::default();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        quotes.advance(bytes, i);
        let b = bytes[i];
        if !quotes.in_quote() {
            match b {
                b'(' => depth += 1,
                b')' => depth -= 1,
                _ => {}
            }
        }
        if !quotes.in_quote() && depth == 0 && i + op_len <= n && &bytes[i..i + op_len] == op_bytes
        {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Whether `s` is exactly ONE parenthesized group: the leading `(` matches
/// the trailing `)`, with no earlier balance point. Quote-aware like the
/// other scanners — parentheses inside single- or double-quoted arguments
/// are data, not grouping (issue #1622).
fn balanced_parens(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'(') || bytes.last() != Some(&b')') {
        return false;
    }
    // `find_matching_paren` starts at depth 1 for the leading `(`; it must
    // return the final byte of the string, not an earlier close.
    find_matching_paren(&s[1..]) == Some(s.len() - 2)
}

/// Compare a typed config value against a literal operand (issue #1717).
///
/// `rhs` is already decoded by [`decode_condition_operand`]: a quoted literal
/// arrives unwrapped (`'b'` → `b`), a bare token arrives as its trimmed raw
/// text (`true`, `30`, `1e-10`), so no quote stripping happens here. A
/// missing key decides false for every operator, and type mismatches (e.g.
/// an integer config vs a non-numeric string) also decide false.
fn compare_config_value(val: Option<&toml::Value>, op: &str, rhs: &str) -> bool {
    match val {
        Some(toml::Value::Boolean(b)) => {
            let rhs_bool = match rhs {
                "true" => true,
                "false" => false,
                _ => return false,
            };
            match op {
                "==" => *b == rhs_bool,
                "!=" => *b != rhs_bool,
                _ => false,
            }
        }
        Some(toml::Value::Integer(i)) => {
            if let Ok(rhs_num) = rhs.parse::<i64>() {
                match op {
                    "==" => *i == rhs_num,
                    "!=" => *i != rhs_num,
                    ">=" => *i >= rhs_num,
                    "<=" => *i <= rhs_num,
                    ">" => *i > rhs_num,
                    "<" => *i < rhs_num,
                    _ => false,
                }
            } else {
                false
            }
        }
        Some(toml::Value::Float(f)) => {
            if let Ok(rhs_num) = rhs.parse::<f64>() {
                match op {
                    "==" => (f - rhs_num).abs() < 1e-9,
                    "!=" => (f - rhs_num).abs() >= 1e-9,
                    ">=" => *f >= rhs_num,
                    "<=" => *f <= rhs_num,
                    ">" => *f > rhs_num,
                    "<" => *f < rhs_num,
                    _ => false,
                }
            } else {
                false
            }
        }
        Some(toml::Value::String(sv)) => match op {
            "==" => sv == rhs,
            "!=" => sv != rhs,
            _ => false,
        },
        _ => false,
    }
}

/// Compare a pair/group wildcard value (a string from the expansion combo)
/// against a literal operand (issue #1717). `rhs` is already decoded by
/// [`decode_condition_operand`] (quoted literals unwrapped, bare tokens raw).
/// An unbound key evaluates to **false** for every operator — a `when`
/// referencing a wildcard that has no binding cannot be met, so the rule
/// must not run (live incident: snparcher's
/// `wildcard.input_type == 'srr'` fired for a fastq cohort whose group
/// metadata declared no `input_type`, running `download_sra` against a
/// literal `{accession}`). Expansion-time instance filtering relies on
/// this, and the execution-time re-check re-evaluates baked per-instance
/// values instead of relying on missing-key fallthrough.
fn compare_wildcard_value(val: Option<&String>, op: &str, rhs: &str) -> bool {
    let Some(v) = val else { return false };
    match op {
        "==" => v == rhs,
        "!=" => v != rhs,
        _ => compare_strings(v, rhs, op),
    }
}

/// Numeric-first, then lexicographic comparison used by the wildcard and
/// literal comparison paths of `when` evaluation (numeric values compare
/// numerically so baked `'7' > '10'` is false, matching shell intuition).
fn compare_strings(a: &str, b: &str, op: &str) -> bool {
    match op {
        "==" => a == b,
        "!=" => a != b,
        _ => {
            if let (Ok(x), Ok(y)) = (a.parse::<f64>(), b.parse::<f64>()) {
                match op {
                    ">=" => x >= y,
                    "<=" => x <= y,
                    ">" => x > y,
                    "<" => x < y,
                    _ => false,
                }
            } else {
                match op {
                    ">=" => a >= b,
                    "<=" => a <= b,
                    ">" => a > b,
                    "<" => a < b,
                    _ => false,
                }
            }
        }
    }
}

/// Strip a fully quoted string literal (`'v'` or `"v"`) to its content.
/// Returns `None` when the input is not an exact quoted literal.
pub(crate) fn strip_quotes(s: &str) -> Option<String> {
    let first = s.as_bytes().first().copied()?;
    let last = s.as_bytes().last().copied()?;
    match (first, last) {
        (b'\'', b'\'') | (b'"', b'"') if s.len() >= 2 => {
            let inner = &s[1..s.len() - 1];
            // #537: the when-baking escapes the wrapper quote by DOUBLING
            // it (the only escape both the baker and this evaluator
            // understand — a value containing both quote types used to be
            // wrapped with its inner quote raw, breaking the predicate).
            let unescaped = if first == b'\'' {
                inner.replace("''", "'")
            } else {
                inner.replace("\"\"", "\"")
            };
            Some(unescaped)
        }
        _ => None,
    }
}

pub fn hostname() -> String {
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(var)
            && !value.is_empty()
        {
            return value;
        }
    }
    // macOS shells and some minimal environments export neither variable,
    // so fall back to the OS-reported name. Best-effort: a failed probe keeps
    // the explicit `unknown` sentinel rather than inventing a host.
    std::process::Command::new("hostname")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::{EnvironmentSpec, Resources};

    #[test]
    fn gpu_visibility_envs_pin_cuda_and_hip_device_lists() {
        // Issue #1562: an assigned device set is exported to both the NVIDIA
        // and ROCm visibility variables; no assignment is a no-op.
        assert!(gpu_visibility_envs(&[]).is_empty());
        assert_eq!(
            gpu_visibility_envs(&[0, 2]),
            vec![
                ("CUDA_VISIBLE_DEVICES".to_string(), "0,2".to_string()),
                ("HIP_VISIBLE_DEVICES".to_string(), "0,2".to_string()),
            ]
        );
    }

    /// Issue #1622: the when-string scanners treat parentheses inside
    /// single- or double-quoted arguments as data: grouping must not count
    /// them, and an escaped backslash before a closing quote still closes
    /// the string.
    #[test]
    fn when_paren_scanners_are_quote_aware() {
        // A grouped expression whose first group contains an escaped literal
        // `(` plus a capture group is not one outer group.
        assert!(!balanced_parens(
            r"(config.a && regex_extract('f', '^(\d+) \+ \d+ mapped \(', 1) > 0) || (config.b)"
        ));
        assert!(balanced_parens(
            r"((config.a && regex_extract('f', '^(\d+) \+ \d+ mapped \(', 1) > 0) || (config.b))"
        ));
        // Escaped literal `)` inside a quoted argument does not close the
        // group early.
        assert!(balanced_parens(
            r"(regex_extract('f', 'mapped: ([0-9]+) \)', 1) > 0)"
        ));
        assert!(balanced_parens(
            r#"(regex_extract("f", "mapped: ([0-9]+) \)", 1) > 0)"#
        ));
        // Quote parity: `\\` is a literal regex backslash, so the following
        // quote closes the argument (only an odd run escapes a quote).
        let args = split_top_level_commas(r"'trail.txt', '([0-9]+) \\', 1");
        assert_eq!(args.len(), 3);
        assert_eq!(args[1].trim(), r"'([0-9]+) \\'");
        let rest = r#""\"mapped\": ([0-9]+) \(", 1) > 0"#;
        let close = find_matching_paren(rest).expect("balanced call");
        assert_eq!(rest[close + 1..].trim(), "> 0");
        // Top-level operator splitting ignores operators inside quoted
        // arguments (including patterns with escaped quotes and parens).
        let call = r#"regex_extract('f', "\"a || b\": ([0-9]+) \(", 1) > 0 && config.a"#;
        assert_eq!(find_top_level_op(call, "||"), None);
        assert!(find_top_level_op(call, "&&").is_some());
    }

    /// Issue #1622 review: unterminated quotes are detected as unbalanced
    /// so the evaluator can fail closed, while escaped quotes and `\\`
    /// parity still terminate quoted arguments normally.
    #[test]
    fn when_unbalanced_quote_detection_respects_escapes() {
        assert!(has_unbalanced_quotes("(config.mode == 'fast)"));
        assert!(has_unbalanced_quotes(r#"(config.mode == "fast)"#));
        assert!(has_unbalanced_quotes(
            "(config.a && (config.mode == 'fast))"
        ));
        assert!(!has_unbalanced_quotes("(config.mode == 'fast')"));
        assert!(!has_unbalanced_quotes(
            r#"(regex_extract('f', "\"mapped\": ([0-9]+) \(", 1) == 80)"#
        ));
        assert!(!has_unbalanced_quotes(
            r"regex_extract('trail.txt', '([0-9]+) \\', 1) == 7"
        ));
    }

    /// A writer-less FIFO left behind by a killed run (issue #695's
    /// `tmp.fifo.read*` shape) must not hang the when-atom readers — they
    /// run inside the scheduler loop, so one blocked open would freeze the
    /// whole run. Both readers now stat first and treat special files as
    /// "cannot verify" (None → the missing-file semantics).
    #[cfg(unix)]
    #[test]
    fn when_atom_readers_refuse_fifo_without_blocking() {
        let wd = std::env::temp_dir().join("of-fifo-when-atoms");
        let _ = std::fs::remove_dir_all(&wd);
        std::fs::create_dir_all(&wd).unwrap();
        let fifo = wd.join("tmp.fifo.read1");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo must exist on unix");
        assert!(status.success(), "mkfifo failed");

        // Would hang forever before the gate: count_lines_streamed and
        // read_text_report both opened the FIFO and blocked in
        // wait_for_partner. Must now return None immediately.
        assert_eq!(count_lines_streamed(&fifo, false), None);
        assert_eq!(count_text_lines(&fifo), None);
        assert_eq!(count_fastq_records(&fifo), None);
        assert_eq!(read_text_report(&fifo), None);

        let _ = std::fs::remove_dir_all(&wd);
    }

    /// Issue #855: `memory.max` parsing — bytes → MB, `max` → unlimited,
    /// zero/garbage → unlimited (the walk treats them as not-applicable).
    #[test]
    fn parse_cgroup_memory_max_handles_all_bodies() {
        assert_eq!(parse_cgroup_memory_max("107374182400\n"), Some(102400));
        assert_eq!(parse_cgroup_memory_max("536870912000"), Some(512000));
        assert_eq!(parse_cgroup_memory_max("max\n"), None);
        assert_eq!(parse_cgroup_memory_max("0"), None);
        assert_eq!(parse_cgroup_memory_max(""), None);
        assert_eq!(parse_cgroup_memory_max("bogus"), None);
    }

    /// The clamp helper passes figures through when no cgroup limit
    /// applies (the off-Linux default on this CI) and never revives a 0
    /// detection — the caller's own fallback owns that path.
    #[test]
    fn cgroup_clamp_passes_through_without_a_limit() {
        assert_eq!(clamp_to_cgroup_limit(0, false), 0);
        // On a Linux box under a tight cgroup this could in principle
        // clamp; CI (macOS / uncgrouped Linux) has no applicable limit.
        let n = clamp_to_cgroup_limit(8192, true);
        assert!(n <= 8192);
    }

    /// Issue #856: the rule_failed event must serialize the fields an
    /// operator greps for — event name, rule, exit code, signal, retries,
    /// duration — in the one-JSON-line shape every other event uses.
    #[test]
    fn rule_failed_event_json_carries_failure_evidence() {
        let event = ExecutionEvent::RuleFailed {
            rule: "align".into(),
            exit_code: Some(137),
            signal: Some(9),
            retries: 2,
            duration_ms: 45_000,
        };
        let line = event.to_json_log();
        // Full-line parse: the compact shape must survive as valid JSON,
        // not just contain the right substrings.
        let parsed: serde_json::Value =
            serde_json::from_str(&line).expect("rule_failed line must be valid JSON");
        assert_eq!(parsed["event"], "rule_failed");
        assert_eq!(parsed["rule"], "align");
        assert_eq!(parsed["exit_code"], 137);
        assert_eq!(parsed["signal"], 9);
        assert_eq!(parsed["retries"], 2);
        assert_eq!(parsed["duration_ms"], 45_000);
        assert!(line.contains(r#""event":"rule_failed""#), "{line}");
        assert!(line.contains(r#""rule":"align""#), "{line}");
        assert!(line.contains(r#""exit_code":137"#), "{line}");
        assert!(line.contains(r#""signal":9"#), "{line}");
        assert!(line.contains(r#""retries":2"#), "{line}");
        assert!(line.contains(r#""duration_ms":45000"#), "{line}");
        assert_eq!(event.event_type(), "rule_failed");

        // OOM-kill shape: no exit code, only the signal.
        let killed = ExecutionEvent::RuleFailed {
            rule: "count".into(),
            exit_code: None,
            signal: Some(9),
            retries: 0,
            duration_ms: 100,
        };
        let line = killed.to_json_log();
        let parsed: serde_json::Value =
            serde_json::from_str(&line).expect("OOM-kill line must be valid JSON");
        assert!(parsed["exit_code"].is_null());
        assert_eq!(parsed["signal"], 9);
        assert!(line.contains(r#""exit_code":null"#), "{line}");
        assert!(line.contains(r#""signal":9"#), "{line}");
    }

    #[test]
    fn capped_capture_keeps_small_streams_verbatim() {
        let mut cap = CappedCapture::default();
        cap.push(b"hello ");
        cap.push(b"world");
        assert_eq!(cap.into_string(), "hello world");
    }

    #[test]
    fn capped_capture_keeps_head_and_tail_with_truncation_marker() {
        // A rule streaming GBs must not be buffered whole: the capture keeps
        // the first MiB and the last MiB and names what it dropped.
        let mut cap = CappedCapture::default();
        let chunk = vec![b'a'; 64 * 1024];
        let chunks = (CAPTURE_HEAD_BYTES + CAPTURE_TAIL_BYTES) / chunk.len() + 8;
        for _ in 0..chunks {
            cap.push(&chunk);
        }
        cap.push(b"LAST-ERROR");
        let total = cap.total;
        let out = cap.into_string();

        assert!(out.starts_with(&"a".repeat(64 * 1024)), "head is kept");
        assert!(out.ends_with("LAST-ERROR"), "tail is kept");
        assert!(out.contains("output truncated:"), "{out:?}");
        assert!(out.contains("bytes dropped"), "{out:?}");
        assert!(
            out.len() < total as usize,
            "the middle must actually be dropped"
        );
    }

    #[test]
    fn capped_capture_drops_only_the_middle_after_the_head_fills() {
        let mut cap = CappedCapture::default();
        cap.push(b"HEAD");
        cap.push(&vec![b'x'; CAPTURE_HEAD_BYTES + CAPTURE_TAIL_BYTES]);
        cap.push(b"TAIL");
        let out = cap.into_string();
        assert!(out.starts_with("HEADxxx"));
        assert!(out.ends_with("TAIL"));
        assert_eq!(out.matches("output truncated:").count(), 1);
    }

    #[test]
    fn capped_capture_widens_tail_window_when_configured() {
        // Issue #691: a tail request above the default 1 MiB window must
        // widen the capture, or the checkpoint tail silently drops bytes
        // the configuration asked to keep. Sub-default requests keep the
        // 1 MiB floor instead of shrinking the steady-state buffer.
        let small = CappedCapture::with_tail_bytes(64 * 1024);
        assert_eq!(small.tail_window, CAPTURE_TAIL_BYTES);

        let requested = 2 * 1024 * 1024 + 512;
        let mut cap = CappedCapture::with_tail_bytes(requested);
        cap.push(b"HEAD");
        cap.push(&vec![b'x'; CAPTURE_HEAD_BYTES + requested]);
        cap.push(b"TAIL");
        let out = cap.into_string();
        assert!(out.starts_with("HEADxxx"));
        assert!(out.ends_with("TAIL"));
        // The marker names the widened head+window total, not the default.
        let marker_mib = (CAPTURE_HEAD_BYTES + requested) / (1 << 20);
        assert!(out.contains(&format!("{marker_mib} MiB")), "{out:?}");
        // Head fills to exactly CAPTURE_HEAD_BYTES; the tail window holds
        // `requested` bytes ((requested-4) x's + "TAIL"), so the whole
        // rendered string is head + marker + requested.
        let dropped = 4 + CAPTURE_HEAD_BYTES + requested + 4 - (CAPTURE_HEAD_BYTES + requested);
        let marker = format!(
            "\n[oxo-flow] output truncated: {dropped} bytes dropped (capture capped at {marker_mib} MiB)\n"
        );
        assert_eq!(
            out,
            format!(
                "HEAD{}{marker}{}TAIL",
                "x".repeat(CAPTURE_HEAD_BYTES - 4),
                "x".repeat(requested - 4),
            ),
            "window raise must keep exactly the requested tail"
        );
    }

    #[test]
    fn residual_wildcard_token_flags_unbound_wildcards() {
        assert_eq!(
            residual_wildcard_token("trim/S1_{lane}.trim.txt"),
            Some("lane".to_string())
        );
        assert_eq!(
            residual_wildcard_token("{sample}_{lane}.txt"),
            Some("sample".to_string()),
            "first residual token wins"
        );
    }

    #[test]
    fn residual_wildcard_token_ignores_engine_namespaces_and_shell_braces() {
        assert_eq!(residual_wildcard_token("out/{config.build}/a.txt"), None);
        assert_eq!(residual_wildcard_token("out/in[0]_{params.k}.txt"), None);
        assert_eq!(residual_wildcard_token("logs/{wildcard.lane}/x"), None);
        assert_eq!(residual_wildcard_token("awk '{print $1}'"), None);
        assert_eq!(residual_wildcard_token("awk '{a = $1}'"), None);
        assert_eq!(residual_wildcard_token("plain/path.txt"), None);
        assert_eq!(residual_wildcard_token("{1numeric}/x"), None);
        assert_eq!(residual_wildcard_token("{}/x"), None);
    }

    #[tokio::test]
    async fn signal_death_is_annotated_in_stderr() {
        // A rule whose shell dies by signal has no exit code; the record
        // must still name the signal instead of failing silently (this is
        // what a collateral kill during a run abort used to look like).
        let dir = tempfile::tempdir().unwrap();
        let executor = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            ..Default::default()
        });
        let rule = crate::RuleBuilder::new("signalled")
            .shell("kill -TERM $$")
            .output(vec![])
            .build();
        let record = executor
            .execute_rule_with_config(&rule, &HashMap::new(), &HashMap::new())
            .await
            .unwrap();
        assert_eq!(record.status, JobStatus::Failed);
        assert_eq!(
            record.exit_code, None,
            "signal death must not carry an exit code"
        );
        let stderr = record.stderr.as_deref().unwrap_or_default();
        assert!(
            stderr.contains("command terminated by SIGTERM (15)"),
            "stderr must name the signal: {stderr:?}"
        );
    }

    #[tokio::test]
    async fn wait_bounded_caps_streaming_output() {
        // H-3: hooks and env setup used `wait_with_output()` — a chatty
        // child buffered unbounded and OOMed the engine. The bounded wait
        // must finish with a status and truncated capture.
        let child = spawn_rule_shell(
            "seq 1 2000000 >&2",
            std::path::Path::new("/tmp"),
            &HashMap::new(),
            false,
        )
        .unwrap();
        let waited = wait_bounded(child, None).await.unwrap();
        let status = waited.status.expect("no timeout was set");
        assert!(status.success());
        assert!(
            waited.stderr.contains("output truncated"),
            "a multi-MB stream must be capped, not buffered whole"
        );
    }

    #[tokio::test]
    async fn wait_bounded_times_out_a_hung_child() {
        // H-3: a hook that hangs must not hang the run forever — the
        // deadline abandons the wait (the child dies via kill_on_drop).
        let child = spawn_rule_shell(
            "sleep 30",
            std::path::Path::new("/tmp"),
            &HashMap::new(),
            false,
        )
        .unwrap();
        let waited = wait_bounded(child, Some(std::time::Duration::from_millis(100)))
            .await
            .unwrap();
        assert!(waited.timed_out);
        assert!(waited.status.is_none(), "a timed-out child has no status");
    }

    #[tokio::test]
    async fn rule_receives_routed_sensitive_values_through_the_environment() {
        // Audit A1 end to end: the shell reads the secret from its
        // environment (the value never appears in the command it runs).
        let dir = tempfile::tempdir().unwrap();
        let executor = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            sensitive_values: vec!["s3cr3t-token-42".to_string()],
            ..Default::default()
        });
        let rule = crate::RuleBuilder::new("use_secret")
            .shell("printf '%s' {config.api_key} > out.txt")
            .output(vec!["out.txt".to_string()])
            .build();
        let mut values = HashMap::new();
        values.insert("config.api_key".to_string(), "s3cr3t-token-42".to_string());
        let record = executor
            .execute_rule_with_config(&rule, &values, &HashMap::new())
            .await
            .unwrap();
        assert_eq!(
            record.status,
            JobStatus::Success,
            "rule failed: {:?}",
            record.stderr
        );
        let written = std::fs::read_to_string(dir.path().join("out.txt")).unwrap();
        assert_eq!(written, "s3cr3t-token-42", "the value must arrive");
        assert!(
            !record
                .command
                .as_deref()
                .unwrap_or_default()
                .contains("s3cr3t-token-42"),
            "the recorded command must not carry the secret: {:?}",
            record.command
        );
    }

    /// Issue #1108 (RB-15): the shared helper clears the ambient environment.
    /// Only the base allowlist (`PATH`/`HOME`/`LANG`/`LC_*`) plus an explicit
    /// passthrough list may survive into the child command — never the
    /// engine's credentials. Driven at the `Command`-builder level (not by
    /// mutating `std::env`, which is `unsafe` in edition 2024 and forbidden
    /// here): whatever this test process carries, nothing outside the allowed
    /// families may appear.
    #[test]
    fn apply_rule_env_allowlist_clears_ambient_environment() {
        let envs = HashMap::new();
        let mut cmd = Command::new("sh");
        apply_rule_env_allowlist_with(&mut cmd, &envs, &[], false);
        // `env_clear()` + re-add: `get_envs()` exposes the exact set handed
        // to the child. Any name outside {PATH, HOME, LANG, LC_*} proves the
        // clear did not happen (or leaked an unlisted credential such as
        // ANTHROPIC_AUTH_TOKEN).
        let kept: Vec<String> = cmd
            .as_std()
            .get_envs()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for name in &kept {
            let allowed =
                matches!(name.as_str(), "PATH" | "HOME" | "LANG") || name.starts_with("LC_");
            assert!(
                allowed,
                "an ambient variable outside the allowlist reached the child: {kept:?}"
            );
        }
        // No credential canary may appear regardless of what this process
        // happens to carry.
        assert!(
            !kept.iter().any(|k| k == "ANTHROPIC_AUTH_TOKEN"),
            "an ambient credential must never reach the child: {kept:?}"
        );
    }

    /// Issue #1108: the declared `envs` map always reaches the child and is
    /// applied last, so it overrides the ambient allowlist. Asserted on the
    /// command's final environment rather than an executed shell so the test
    /// stays independent of any particular shell being installed.
    #[test]
    fn apply_rule_env_allowlist_keeps_declared_and_tmpdir_vars() {
        let envs = HashMap::from([
            ("MY_DECLARED_VAR".to_string(), "declared-value".to_string()),
            ("TMPDIR".to_string(), "/scratch/oxo".to_string()),
            ("TMP".to_string(), "/scratch/oxo".to_string()),
            ("TEMP".to_string(), "/scratch/oxo".to_string()),
        ]);
        let mut cmd = Command::new("sh");
        apply_rule_env_allowlist_with(&mut cmd, &envs, &[], false);
        let found: HashMap<String, String> = cmd
            .as_std()
            .get_envs()
            .filter_map(|(k, v)| {
                v.map(|v| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect();
        assert_eq!(
            found.get("MY_DECLARED_VAR").map(String::as_str),
            Some("declared-value"),
            "a declared env var must reach the child"
        );
        for key in ["TMPDIR", "TMP", "TEMP"] {
            assert_eq!(
                found.get(key).map(String::as_str),
                Some("/scratch/oxo"),
                "the tmp-dir triple must reach the child: {found:?}"
            );
        }
    }

    /// Issue #1108: the `OXO_FLOW_ENV_PASSTHROUGH` escape hatch re-admits a
    /// listed ambient variable; a name not listed stays hidden. The
    /// passthrough list is passed in explicitly (production derives it from
    /// the env var) so no unsafe process-global mutation is needed.
    #[test]
    fn apply_rule_env_allowlist_honours_passthrough_list() {
        // `PWD` is set in every spawned process but is NOT in the base
        // allowlist, so its presence or absence is decided solely by the
        // passthrough list — exactly the rule under test.
        let ambient_name = "PWD";
        if std::env::var_os(ambient_name).is_none() {
            // No such ambient variable in this process; the re-admission
            // rule is vacuously satisfied and there is nothing to assert.
            return;
        }
        let envs = HashMap::new();

        let mut listed = Command::new("sh");
        apply_rule_env_allowlist_with(&mut listed, &envs, &[ambient_name.to_string()], false);
        let kept: Vec<String> = listed
            .as_std()
            .get_envs()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert!(
            kept.iter().any(|k| k == ambient_name),
            "a passthrough-listed ambient variable must be re-admitted: {kept:?}"
        );

        let mut unlisted = Command::new("sh");
        apply_rule_env_allowlist_with(&mut unlisted, &envs, &[], false);
        let hidden: Vec<String> = unlisted
            .as_std()
            .get_envs()
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        assert!(
            !hidden.iter().any(|k| k == ambient_name),
            "an ambient variable that is not listed must stay hidden: {hidden:?}"
        );
    }

    /// Final environment the builder hands to the child, as owned strings.
    fn child_env(cmd: &Command) -> HashMap<String, String> {
        cmd.as_std()
            .get_envs()
            .filter_map(|(k, v)| {
                v.map(|v| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
            })
            .collect()
    }

    /// Issue #1173 (RB-15 residual): a docker/singularity rule's shell
    /// admits the container-daemon variables its local `docker run` /
    /// `apptainer exec` wrapper is about to read; a bare rule's shell does
    /// not. Values are asserted (not just presence) against an injected
    /// ambient map, because `DOCKER_HOST` is not normally set in the test
    /// process and mutating the real environment would need the `unsafe`
    /// `std::env::set_var` this crate forbids.
    #[test]
    fn container_daemon_vars_admitted_only_for_container_rules() {
        let ambient = HashMap::from([
            ("DOCKER_HOST", "tcp://remote.example:2376"),
            ("DOCKER_CERT_PATH", "/etc/docker/certs"),
            ("APPTAINER_CACHEDIR", "/scratch/apptainer-cache"),
            ("SINGULARITY_BIND", "/data:/data"),
            ("UNRELATED_SECRET", "must-not-leak"),
        ]);
        let lookup = |name: &str| ambient.get(name).map(std::ffi::OsString::from);

        let docker_rule = crate::RuleBuilder::new("docker_rule")
            .shell("true")
            .environment(EnvironmentSpec {
                docker: Some("biocontainers/bwa:0.7.17".to_string()),
                ..Default::default()
            })
            .build();
        assert!(
            docker_rule.environment.is_container_runtime(),
            "a docker rule must be recognized as a container runtime"
        );
        let mut docker_cmd = Command::new("sh");
        apply_rule_env_allowlist_from(
            &mut docker_cmd,
            &HashMap::new(),
            &[],
            docker_rule.environment.is_container_runtime(),
            &lookup,
        );
        let docker_env = child_env(&docker_cmd);
        assert_eq!(
            docker_env.get("DOCKER_HOST").map(String::as_str),
            Some("tcp://remote.example:2376"),
            "a docker rule's shell must carry the ambient daemon endpoint: {docker_env:?}"
        );
        assert_eq!(
            docker_env.get("DOCKER_CERT_PATH").map(String::as_str),
            Some("/etc/docker/certs"),
            "a docker rule's shell must carry the ambient TLS cert path: {docker_env:?}"
        );
        assert_eq!(
            docker_env.get("APPTAINER_CACHEDIR").map(String::as_str),
            Some("/scratch/apptainer-cache"),
            "a container rule's shell must carry the ambient apptainer cache: {docker_env:?}"
        );
        assert_eq!(
            docker_env.get("SINGULARITY_BIND").map(String::as_str),
            Some("/data:/data"),
            "a container rule's shell must carry the ambient singularity binds: {docker_env:?}"
        );
        assert!(
            !docker_env.contains_key("UNRELATED_SECRET"),
            "container admission must be an exact-name list, never a prefix: {docker_env:?}"
        );

        let singularity_rule = crate::RuleBuilder::new("singularity_rule")
            .shell("true")
            .environment(EnvironmentSpec {
                singularity: Some("library://sylabs/examples/singularity:latest".to_string()),
                ..Default::default()
            })
            .build();
        assert!(
            singularity_rule.environment.is_container_runtime(),
            "a singularity rule must be recognized as a container runtime"
        );

        let bare_rule = crate::RuleBuilder::new("bare_rule").shell("true").build();
        assert!(
            !bare_rule.environment.is_container_runtime(),
            "a rule without a container environment must not widen the allowlist"
        );
        let mut bare_cmd = Command::new("sh");
        apply_rule_env_allowlist_from(
            &mut bare_cmd,
            &HashMap::new(),
            &[],
            bare_rule.environment.is_container_runtime(),
            &lookup,
        );
        let bare_env = child_env(&bare_cmd);
        for name in [
            "DOCKER_HOST",
            "DOCKER_CERT_PATH",
            "APPTAINER_CACHEDIR",
            "SINGULARITY_BIND",
        ] {
            assert!(
                !bare_env.contains_key(name),
                "a bare rule's shell must not admit {name}: {bare_env:?}"
            );
        }
    }

    /// Issue #1173: the rule's declared `envvars` map still wins over the
    /// admitted ambient container-daemon copy (the declared map is applied
    /// last, so an explicit override is never shadowed by the ambient one).
    #[test]
    fn declared_envvars_override_ambient_container_daemon_vars() {
        let ambient = HashMap::from([("DOCKER_HOST", "tcp://remote.example:2376")]);
        let lookup = |name: &str| ambient.get(name).map(std::ffi::OsString::from);
        let envs = HashMap::from([(
            "DOCKER_HOST".to_string(),
            "unix:///run/user/1000/docker.sock".to_string(),
        )]);
        let mut cmd = Command::new("sh");
        apply_rule_env_allowlist_from(&mut cmd, &envs, &[], true, &lookup);
        let found = child_env(&cmd);
        assert_eq!(
            found.get("DOCKER_HOST").map(String::as_str),
            Some("unix:///run/user/1000/docker.sock"),
            "a declared DOCKER_HOST must override the ambient one: {found:?}"
        );
    }

    /// Pick an ambient variable that this test process carries and that is
    /// NOT in the rule-shell allowlist, so the setup-vs-rule-shell
    /// difference is observable. `None` only when the process carries none
    /// of the candidates (the tests then skip instead of passing vacuously).
    fn ambient_non_allowlisted_sentinel() -> Option<(String, std::ffi::OsString)> {
        const CANDIDATES: &[&str] = &[
            "USER",
            "LOGNAME",
            "CI",
            "GITHUB_ACTIONS",
            "SHELL",
            "TERM",
            "HOSTNAME",
        ];
        // Hermetic against the operator's own shell config: a name listed in
        // `OXO_FLOW_ENV_PASSTHROUGH` IS re-admitted into rule shells, so the
        // rule-shell side of the contract would observe it and the test
        // would fail for a correct engine (independently caught with the
        // documented example `OXO_FLOW_ENV_PASSTHROUGH=SLURM_JOB_ID,USER`).
        let passthrough = env_passthrough_names();
        CANDIDATES
            .iter()
            .filter(|name| !passthrough.iter().any(|p| p.as_str() == **name))
            .find_map(|name| std::env::var_os(name).map(|value| ((*name).to_string(), value)))
    }

    /// Issue #1174 (RB-15 accepted risk): environment SETUP spawns keep the
    /// engine's full ambient environment — the deliberate opposite of the
    /// rule-shell contract. Executed end to end through the shared setup
    /// command builder with a sentinel that is NOT in the rule allowlist,
    /// so the rule-shell allowlist tests cannot mask this contract.
    #[tokio::test]
    async fn env_setup_spawn_inherits_ambient_environment() {
        let Some((name, expected)) = ambient_non_allowlisted_sentinel() else {
            // This process carries none of the candidates; nothing ambient
            // is observable, so there is no contract to assert.
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let script = format!("printf '%s' \"${name}\"");
        let mut cmd = env_tooling_shell_command(&script, dir.path());
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let out = cmd.output().await.expect("setup probe must spawn");
        assert!(
            out.status.success(),
            "setup probe failed: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected.to_string_lossy(),
            "env setup must inherit the ambient {name}"
        );
    }

    /// Issue #1174: the two contracts are deliberately split — the same
    /// ambient sentinel that reaches an environment SETUP spawn stays
    /// hidden from a rule shell (cleared environment + allowlist). Pinning
    /// both sides keeps a future "helpful" change from silently moving
    /// either one.
    #[tokio::test]
    async fn rule_shell_does_not_inherit_the_setup_sentinel() {
        let Some((name, _)) = ambient_non_allowlisted_sentinel() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        // `${NAME-hidden}` distinguishes "unset" from "set to empty".
        let script = format!("printf '%s' \"${{{name}-hidden}}\"");
        let child = spawn_rule_shell(&script, dir.path(), &HashMap::new(), false)
            .expect("rule shell must spawn");
        let out = child.wait_with_output().await.unwrap();
        assert!(
            out.status.success(),
            "rule shell probe failed: {:?}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "hidden",
            "a rule shell must not inherit the ambient {name} that env setup sees"
        );
    }

    /// Issue #1108: the allowlist still admits the minimum a POSIX shell
    /// needs — `PATH` must reach the rule or no tool could be found.
    #[tokio::test]
    async fn rule_shell_keeps_allowlisted_path() {
        let dir = tempfile::tempdir().unwrap();
        let executor = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            ..Default::default()
        });
        let rule = crate::RuleBuilder::new("path_probe")
            .shell("printf '%s' \"${PATH-unset}\" > out.txt")
            .output(vec!["out.txt".to_string()])
            .build();
        // The rule shells out to `printf` via the shell, which needs PATH.
        let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
        assert_eq!(
            record.status,
            JobStatus::Success,
            "stderr: {:?}",
            record.stderr
        );
        let written = std::fs::read_to_string(dir.path().join("out.txt")).unwrap();
        assert_ne!(written, "unset", "an allowlisted PATH must reach the shell");
        assert!(!written.is_empty(), "PATH must not be empty");
    }

    /// Issue #1108: a variable a rule declares explicitly still reaches it —
    /// the declared map is applied last and overrides the ambient allowlist.
    #[tokio::test]
    async fn rule_declared_env_still_reaches_shell() {
        let dir = tempfile::tempdir().unwrap();
        let executor = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            ..Default::default()
        });
        let rule = crate::RuleBuilder::new("declared_env_probe")
            .shell("printf '%s' \"$MY_DECLARED_VAR\" > out.txt")
            .envvars(HashMap::from([(
                "MY_DECLARED_VAR".to_string(),
                "declared-value".to_string(),
            )]))
            .output(vec!["out.txt".to_string()])
            .build();
        let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
        assert_eq!(
            record.status,
            JobStatus::Success,
            "stderr: {:?}",
            record.stderr
        );
        let written = std::fs::read_to_string(dir.path().join("out.txt")).unwrap();
        assert_eq!(
            written, "declared-value",
            "a declared env var must reach the shell"
        );
    }

    /// Issue #1108: the tmp-dir triple from `[engine] tmp_dir` survives the
    /// environment clear (it is layered onto the declared map by the
    /// caller), end to end through a real rule shell.
    #[tokio::test]
    async fn rule_shell_receives_configured_tmpdir_under_cleared_env() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let executor = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            tmp_dir: Some(scratch.clone()),
            ..Default::default()
        });
        let rule = crate::RuleBuilder::new("tmp_probe")
            .shell("printf '%s' \"$TMPDIR\" > out.txt")
            .output(vec!["out.txt".to_string()])
            .build();
        let record = executor.execute_rule(&rule, &HashMap::new()).await.unwrap();
        assert_eq!(
            record.status,
            JobStatus::Success,
            "stderr: {:?}",
            record.stderr
        );
        let written = std::fs::read_to_string(dir.path().join("out.txt")).unwrap();
        assert_eq!(
            written,
            scratch.to_string_lossy(),
            "the configured tmp_dir must reach the shell under a cleared environment"
        );
    }

    /// The passthrough list is comma-separated, whitespace-trimmed, and
    /// tolerates empty / unset values (pure derivation, no env mutation).
    #[test]
    fn parse_env_passthrough_list() {
        assert!(parse_env_passthrough(None).is_empty());
        assert!(parse_env_passthrough(Some("")).is_empty());
        assert!(parse_env_passthrough(Some(" , ,")).is_empty());
        assert_eq!(
            parse_env_passthrough(Some("A, B ,C")),
            vec!["A".to_string(), "B".to_string(), "C".to_string()]
        );
    }

    #[test]
    fn sensitive_values_route_through_the_environment_out_of_argv() {
        // Audit A1: a rendered command that embeds a secret is visible to
        // every local user through `ps`; the secret must travel in the child
        // process environment instead.
        let cmd = r#"curl -s -H "Authorization: Bearer s3cr3t-token-42" https://api.invalid"#;
        let (rewritten, envs) =
            route_sensitive_values_through_env(cmd, &["s3cr3t-token-42".to_string()]);
        assert!(
            !rewritten.contains("s3cr3t-token-42"),
            "the rewritten command must not carry the secret: {rewritten}"
        );
        assert!(
            rewritten.contains(&format!("${{{SENSITIVE_ENV_BASE}_0}}")),
            "the secret must be referenced through its environment variable: {rewritten}"
        );
        assert_eq!(
            envs.get(&sensitive_env_name(0)).map(String::as_str),
            Some("s3cr3t-token-42")
        );
    }

    /// singularity/apptainer only inject host variables carrying the
    /// `APPTAINERENV_`/`SINGULARITYENV_` prefix. The engine exports both
    /// copies into the child environment (never as an inline assignment in
    /// the wrapped command, which `numactl … --` would exec as a program).
    #[test]
    fn singularity_rules_get_prefixed_sensitive_env_names() {
        let executor = LocalExecutor::new(ExecutorConfig {
            sensitive_values: vec!["s3cr3t-token-42".to_string()],
            ..Default::default()
        });
        let rule = Rule {
            environment: crate::rule::EnvironmentSpec {
                singularity: Some("img.sif".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        let (routed, env) = executor.route_sensitive_values("tool --token s3cr3t-token-42", &rule);
        assert!(routed.contains("${OXO_FLOW_SENSITIVE_0}"), "{routed}");
        assert!(!routed.contains("s3cr3t-token-42"), "{routed}");
        for prefix in ["APPTAINERENV_", "SINGULARITYENV_"] {
            assert_eq!(
                env.get(&format!("{prefix}OXO_FLOW_SENSITIVE_0"))
                    .map(String::as_str),
                Some("s3cr3t-token-42"),
                "missing {prefix} copy"
            );
        }
    }

    /// A bare (non-container) rule must not gain the container-only
    /// prefixes — the docker/singularity forwarding contract is scoped to
    /// the backends that consume it.
    #[test]
    fn bare_rules_get_no_prefixed_sensitive_env_names() {
        let executor = LocalExecutor::new(ExecutorConfig {
            sensitive_values: vec!["s3cr3t-token-42".to_string()],
            ..Default::default()
        });
        let (_, env) =
            executor.route_sensitive_values("tool --token s3cr3t-token-42", &Rule::default());
        assert!(env.keys().all(|k| !k.starts_with("APPTAINERENV_")));
        assert!(env.keys().all(|k| !k.starts_with("SINGULARITYENV_")));
    }

    #[test]
    fn sensitive_value_inside_single_quotes_is_spliced_out() {
        // A `${VAR}` inside single quotes would not expand, so the rewrite
        // closes and reopens the quoted span: 'x'"${VAR}"'y'.
        let cmd = r#"curl -s -H 'Authorization: Bearer s3cr3t-token-42' https://api.invalid"#;
        let (rewritten, envs) =
            route_sensitive_values_through_env(cmd, &["s3cr3t-token-42".to_string()]);
        assert!(!rewritten.contains("s3cr3t-token-42"), "{rewritten}");
        assert!(
            rewritten.contains("'\"${") && rewritten.contains("}\"'"),
            "single-quoted occurrences must splice out of the quotes: {rewritten}"
        );
        assert_eq!(
            envs.get(&sensitive_env_name(0)).map(String::as_str),
            Some("s3cr3t-token-42")
        );
    }

    #[test]
    fn short_sensitive_values_stay_out_of_the_rewrite() {
        // A 2-char secret would collide with ordinary command text; the
        // masking policy already treats short values as too collision-prone
        // (MASK_VARIANT_MIN_LEN), so rewriting keeps the historical form
        // rather than corrupting the command.
        let cmd = "tool --token ab --region eu-west-1";
        let (rewritten, envs) = route_sensitive_values_through_env(cmd, &["ab".to_string()]);
        assert_eq!(rewritten, cmd, "short values must not be rewritten");
        assert!(envs.is_empty());
    }

    #[test]
    fn sensitive_rewrite_without_a_match_is_a_noop() {
        let cmd = "echo hello";
        let (rewritten, envs) =
            route_sensitive_values_through_env(cmd, &["s3cr3t-token-42".to_string()]);
        assert_eq!(rewritten, cmd);
        assert!(envs.is_empty(), "no occurrence means nothing to inject");
        // No declared sensitive values: unchanged, nothing injected.
        let (rewritten, envs) = route_sensitive_values_through_env(cmd, &[]);
        assert_eq!(rewritten, cmd);
        assert!(envs.is_empty());
    }

    #[test]
    fn multiple_sensitive_values_get_distinct_variables() {
        let cmd = "tool --user alice-01 --token s3cr3t-token-42";
        let (rewritten, envs) = route_sensitive_values_through_env(
            cmd,
            &["alice-01".to_string(), "s3cr3t-token-42".to_string()],
        );
        assert!(!rewritten.contains("alice-01"), "{rewritten}");
        assert!(!rewritten.contains("s3cr3t-token-42"), "{rewritten}");
        assert_eq!(envs.len(), 2);
        assert_eq!(
            envs.get(&sensitive_env_name(0)).map(String::as_str),
            Some("s3cr3t-token-42")
        );
        assert_eq!(
            envs.get(&sensitive_env_name(1)).map(String::as_str),
            Some("alice-01")
        );
    }

    #[test]
    fn mask_sensitive_redacts_matching_values_only() {
        // Every non-empty value is masked — 3-char credentials are rare but
        // real, and masking has no false-positive cost for keys the user
        // declared sensitive (issue #136). Overlapping values are masked
        // independently of order.
        let values = vec!["s3cr3t-token-42".to_string(), "ab".to_string()];
        let text = "token is s3cr3t-token-42 and again s3cr3t-token-42; ab is short but masked";
        let masked = mask_sensitive(text, &values);
        assert_eq!(
            masked, "token is *** and again ***; *** is short but masked",
            "every non-empty value masks, including short ones"
        );
        assert!(!masked.contains("s3cr3t-token-42"));
        assert!(!masked.contains("ab"));

        // Empty input and empty value list are no-ops.
        assert_eq!(mask_sensitive("plain", &[]), "plain");
        assert_eq!(mask_sensitive("plain", &["".to_string()]), "plain");
    }

    #[test]
    fn mask_sensitive_redacts_encoded_variants() {
        // Expected encodings cross-checked against Python
        // base64/urllib.parse.quote/json.dumps (issue #194 §1.4).
        let values = vec!["s3cr*t!".to_string(), "say\"hi".to_string()];
        let text = concat!(
            "plain s3cr*t! b64 czNjcip0IQ== url s3cr%2At%21 ",
            "plain2 say\"hi b64 c2F5Imhp url say%22hi json say\\\"hi"
        );
        let masked = mask_sensitive(text, &values);
        assert_eq!(
            masked,
            "plain *** b64 *** url *** plain2 *** b64 *** url *** json ***"
        );
        assert!(!masked.contains("czNjcip0IQ=="));
        assert!(!masked.contains("c2F5Imhp"));
        assert!(!masked.contains("%2A"));
        assert!(!masked.contains("%22"));
    }

    #[test]
    fn mask_sensitive_keeps_short_values_plaintext_only() {
        // Below MASK_VARIANT_MIN_LEN the encoded forms are too
        // collision-prone to redact ("ab" base64-encodes to "YWI=" — a
        // token that can appear in any log); the plaintext still masks.
        let text = "ab here, b64 YWI= stays";
        assert_eq!(
            mask_sensitive(text, &["ab".to_string()]),
            "*** here, b64 YWI= stays"
        );
    }

    #[test]
    fn percent_encode_keeps_unreserved_and_encodes_the_rest() {
        assert_eq!(percent_encode("s3cr*t!"), "s3cr%2At%21");
        assert_eq!(percent_encode("a b/c+d~.-_"), "a%20b%2Fc%2Bd~.-_");
        assert_eq!(percent_encode("plain"), "plain");
        assert_eq!(percent_encode(""), "");
    }

    // ── Cross-filesystem atomic output moves (issue #194 §2.5) ─────────

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Runtime::new().unwrap().block_on(future)
    }

    #[test]
    fn move_path_renames_within_one_filesystem() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("a");
        let dest = dir.path().join("b");
        std::fs::write(&src, b"content").expect("write src");
        block_on(move_path(&src, &dest)).expect("move");
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"content");
        assert!(!src.exists(), "source removed after rename");
    }

    #[test]
    fn expand_placeholders_renders_workflow_keys() {
        // Workflow-hook placeholders (issue #227 item 1): config.* values
        // and the run counters the CLI injects.
        let mut values = HashMap::new();
        values.insert("config.email".to_string(), "a@b.c".to_string());
        values.insert("succeeded".to_string(), "3".to_string());
        values.insert("failed".to_string(), "0".to_string());
        let cmd = "mail -s '{succeeded}/{failed}' {config.email}";
        let rendered = expand_placeholders(cmd, &values);
        assert_eq!(rendered, "mail -s '3/0' a@b.c");
    }

    #[tokio::test]
    async fn run_workflow_hook_executes_in_workdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        run_workflow_hook("touch hooked.marker", dir.path(), None, None).await;
        assert!(
            dir.path().join("hooked.marker").exists(),
            "workflow hook ran in the workflow root"
        );
    }

    #[test]
    fn copy_tree_atomic_writes_complete_content_and_leaves_no_tmp() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("a");
        let dest = dir.path().join("b");
        std::fs::write(&src, b"content").expect("write src");
        copy_tree_atomic(&src, &dest).expect("atomic copy");
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"content");
        assert!(
            !dir.path().join("b.oxo-tmp").exists(),
            "the temporary sibling is gone — no .oxo-tmp litter"
        );
    }

    #[test]
    fn copy_tree_atomic_copies_directories_recursively() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("tree");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("f1"), b"one").unwrap();
        std::fs::create_dir(src.join("sub")).unwrap();
        std::fs::write(src.join("sub").join("f2"), b"two").unwrap();
        let dest = dir.path().join("moved");
        copy_tree_atomic(&src, &dest).expect("atomic dir copy");
        assert_eq!(std::fs::read(dest.join("f1")).unwrap(), b"one");
        assert_eq!(std::fs::read(dest.join("sub").join("f2")).unwrap(), b"two");
        assert!(!dir.path().join("moved.oxo-tmp").exists());
    }

    #[test]
    fn copy_tree_atomic_replaces_existing_dest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("a");
        let dest = dir.path().join("b");
        std::fs::write(&src, b"new").unwrap();
        std::fs::write(&dest, b"old").unwrap();
        copy_tree_atomic(&src, &dest).expect("atomic copy over existing dest");
        assert_eq!(std::fs::read(&dest).unwrap(), b"new");
    }

    #[test]
    fn move_path_missing_source_errors_and_leaves_no_tmp() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("missing");
        let dest = dir.path().join("dest");
        // Plain rename fails (ENOENT), the copy fallback fails too — the
        // error surfaces and no temporary sibling remains.
        block_on(move_path(&src, &dest)).expect_err("missing src must fail");
        assert!(!dest.exists());
        assert!(!dir.path().join("dest.oxo-tmp").exists(), "no tmp litter");
    }

    fn executor_with(max_threads: u32, max_memory_mb: u64) -> LocalExecutor {
        LocalExecutor::new(ExecutorConfig {
            max_threads: Some(max_threads),
            max_memory_mb: Some(max_memory_mb),
            ..Default::default()
        })
    }

    fn docker_rule(memory: &str) -> Rule {
        Rule {
            name: "bigmem".to_string(),
            resources: Resources {
                memory: Some(memory.to_string()),
                ..Default::default()
            },
            environment: EnvironmentSpec {
                docker: Some("img:latest".to_string()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn resolve_command_clamps_container_memory_to_system_total() {
        let ex = executor_with(4, 2048);
        // 72G (an upstream HPC label) on a 2G box — the container cgroup
        // must reflect the machine, not the declaration.
        let cmd = ex
            .resolve_command("echo hi", "echo hi", &docker_rule("72G"), None)
            .unwrap();
        assert!(cmd.contains("--memory 2048M"), "cmd: {cmd}");
    }

    #[test]
    fn resolve_command_keeps_declared_memory_when_within_system_total() {
        let ex = executor_with(4, 2048);
        let cmd = ex
            .resolve_command("echo hi", "echo hi", &docker_rule("1G"), None)
            .unwrap();
        assert!(cmd.contains("--memory 1G"), "cmd: {cmd}");
    }

    /// Issue #1603: `validate_rendered_command` must run workdir-scoped shell
    /// safety on the rendered USER shell, not the engine-generated conda
    /// wrapper whose escaped trap quotes (`'\''`) tripped the unbalanced-quote
    /// repair and blocked legitimate cleanup at run start.
    #[test]
    fn validate_rendered_command_ignores_conda_wrapper_escaping() {
        let workdir = Path::new("/data/run");
        let rule = Rule {
            name: "cleanup".to_string(),
            ..Default::default()
        };
        let values = HashMap::new();

        let single = "trap 'rm -rf \"$scratch\"' EXIT";
        let single_wrapped = crate::environment::conda_wrap_named_env("conda", single, "e");
        assert!(single_wrapped.contains("conda run"), "{single_wrapped}");
        assert!(
            single_wrapped.contains("'\\''"),
            "precondition: conda escapes the trap apostrophes as '\\'': {single_wrapped}"
        );
        validate_rendered_command(&rule, &single_wrapped, single, &values, workdir, &[])
            .expect("the wrapper's quote escaping must not block the trap cleanup");

        let double = "trap \"rm -rf $SCRATCH\" EXIT";
        let double_wrapped = crate::environment::conda_wrap_named_env("conda", double, "e");
        assert!(double_wrapped.contains("conda run"), "{double_wrapped}");
        validate_rendered_command(&rule, &double_wrapped, double, &values, workdir, &[])
            .expect("double-quoted trap cleanup must pass with the wrapper");

        let evil = "rm -rf /";
        let evil_wrapped = crate::environment::conda_wrap_named_env("conda", evil, "e");
        let err = validate_rendered_command(&rule, &evil_wrapped, evil, &values, workdir, &[])
            .expect_err("a conda-wrapped `rm -rf /` must still be rejected");
        assert!(
            err.to_string().contains("recursive deletion"),
            "expected the workdir deletion verdict, got: {err}"
        );

        // Issue #1603 review: conda's `'\''` escaping hides an
        // apostrophe-bearing wildcard value from the wrapped text; the
        // binding check must inspect the unwrapped user shell so the
        // injection stays detectable.
        let hostile = "sample'$(id)";
        let hostile_user = format!("echo {hostile}");
        let hostile_wrapped = crate::environment::conda_wrap_named_env("conda", &hostile_user, "e");
        assert!(
            !hostile_wrapped.contains(hostile),
            "precondition: conda escaping hides the value from the wrapper: {hostile_wrapped}"
        );
        let bindings = HashMap::from([("sample".to_string(), hostile.to_string())]);
        let err = validate_rendered_command(
            &rule,
            &hostile_wrapped,
            &hostile_user,
            &bindings,
            workdir,
            &[],
        )
        .expect_err("an apostrophe-bearing wildcard `$(` must be rejected under a conda wrapper");
        assert!(
            err.to_string().contains("Wildcard injection detected"),
            "expected the wildcard-injection verdict, got: {err}"
        );
    }

    /// Issue #1177 (RB-12 residual): sensitive routing replaces a
    /// path-valued `sensitive = true` config value with
    /// `${OXO_FLOW_SENSITIVE_<n>}` BEFORE the docker wrap, so the executor
    /// must hand the wrapper the PRE-routing command as the mount source.
    /// Rescanning the routed text (the pre-fix behavior) drops the bind
    /// mount and the rule fails with a missing file inside the container.
    #[test]
    fn resolve_command_mounts_sensitive_path_from_pre_routing_command() {
        let reference_dir = tempfile::Builder::new()
            .prefix("oxo-1177-ref")
            .tempdir_in(std::env::current_dir().unwrap())
            .unwrap();
        let reference = reference_dir.path().join("hg38.fa");
        std::fs::write(&reference, b"ACGT").unwrap();
        let reference = reference.display().to_string();
        let workdir = tempfile::Builder::new()
            .prefix("oxo-1177-wd")
            .tempdir_in(std::env::current_dir().unwrap())
            .unwrap();
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: workdir.path().to_path_buf(),
            sensitive_values: vec![reference.clone()],
            ..Default::default()
        });
        let rule = docker_rule("1G");

        let unrouted = format!("bwa mem {reference} reads.fq > out.sam");
        let (routed, envs) = ex.route_sensitive_values(&unrouted, &rule);
        assert!(
            envs.contains_key("OXO_FLOW_SENSITIVE_0"),
            "the path value must be routed out of the command: {envs:?}"
        );

        // Pre-fix behavior: the routed text no longer carries the path, so
        // scanning it discovers no external mount.
        let from_routed = ex.resolve_command(&routed, &routed, &rule, None).unwrap();
        assert!(
            !from_routed.contains(":ro"),
            "the routed text alone loses the mount (this is the regression): {from_routed}"
        );

        // The pre-routing text keeps the mount, expanded through the routed
        // variable so the literal never re-enters the wrapper string.
        let wrapped = ex.resolve_command(&routed, &unrouted, &rule, None).unwrap();
        assert!(
            wrapped.contains(r#"-v "${OXO_FLOW_SENSITIVE_0}":"${OXO_FLOW_SENSITIVE_0}":ro"#),
            "the sensitive path must keep its bind mount: {wrapped}"
        );
        assert!(
            !wrapped.contains(&reference),
            "the sensitive literal must stay off the wrapper string: {wrapped}"
        );
    }

    #[test]
    fn resolve_command_wraps_inline_package_specs_and_still_fails_on_garbage() {
        // The audit finding behind this test stands: a declared environment
        // that cannot be wrapped must fail the rule rather than silently run
        // the tool from PATH. The `bioconda::bwa=` form USED to be the
        // cannot-wrap example — inline package lists are now first-class
        // (content-addressed env name + direct `conda create`), so the
        // wrap succeeds under the derived name, while a genuinely
        // unrenderable spec still fails hard.
        let ex = executor_with(4, 2048);
        let rule = Rule {
            name: "bwa_align".to_string(),
            environment: EnvironmentSpec {
                conda: Some("bioconda::bwa=0.7.17".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let wrapped = ex
            .resolve_command("bwa mem ref.fa", "bwa mem ref.fa", &rule, None)
            .expect("inline package specs are wrappable now");
        assert!(
            wrapped.contains("conda run --no-capture-output -n bwa-"),
            "expected a derived content-addressed env name, got: {wrapped}"
        );

        // A spec outside the package grammar and not a readable file still
        // cannot wrap — and must fail loudly, never fall back to PATH.
        let rule = Rule {
            name: "bwa_align".to_string(),
            environment: EnvironmentSpec {
                conda: Some("bioconda::fastp=0.23.4; rm -rf /".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let err = ex
            .resolve_command("bwa mem ref.fa", "bwa mem ref.fa", &rule, None)
            .expect_err("a declared environment that cannot be wrapped must fail the rule");
        assert!(
            matches!(err, OxoFlowError::Environment { .. }),
            "expected an Environment error, got {err:?}"
        );

        // No environment declared: there is nothing to wrap, so the plain
        // command is still correct.
        let plain = Rule {
            name: "plain".to_string(),
            ..Default::default()
        };
        assert_eq!(
            ex.resolve_command("echo hi", "echo hi", &plain, None)
                .unwrap(),
            "echo hi"
        );
    }

    #[tokio::test]
    async fn content_cache_skips_rules_without_a_provable_input_identity() {
        // A rule whose input still carries an engine wildcard cannot be
        // content-addressed; mapping the `Ok(None)` manifest to an empty one
        // gave it a shared identity and cached it anyway (audit finding).
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            ..Default::default()
        });
        let rule = Rule {
            name: "unprovable".to_string(),
            cache_key: Some("k".to_string()),
            input: FilePatterns::List(vec!["data/{sample}.bam".to_string()]),
            output: vec!["out.txt".to_string()].into(),
            shell: Some("printf fresh > out.txt".to_string()),
            ..Default::default()
        };
        let record = ex.execute_rule(&rule, &HashMap::new()).await.unwrap();
        assert_eq!(record.status, JobStatus::Success);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            "fresh"
        );
        assert!(
            !dir.path().join(".oxo-flow/content-cache").exists(),
            "a rule with no provable input identity must not populate the cache"
        );
    }

    #[tokio::test]
    async fn placeholder_gate_fails_before_spawning_the_shell() {
        // Issue #1078 F2: the live failure mode was a per-sample rule that
        // never expanded and handed `{meta.bam_genomic}` to the tool. The
        // gate fails the rule before the shell spawns.
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            strict_placeholders: Some(true),
            ..Default::default()
        });
        let rule = Rule {
            name: "unexpanded".to_string(),
            output: vec!["out.txt".to_string()].into(),
            shell: Some("printf '%s' {sample} > out.txt".to_string()),
            ..Default::default()
        };
        let err = ex
            .execute_rule(&rule, &HashMap::new())
            .await
            .expect_err("an unbound engine placeholder must fail the rule");
        let message = err.to_string();
        assert!(message.contains("{sample}"), "{message}");
        assert!(
            !dir.path().join("out.txt").exists(),
            "the gate must run before the shell can create outputs"
        );
    }

    #[tokio::test]
    async fn output_paths_reject_literal_placeholders_even_for_singletons() {
        // A singleton only softens a `{meta.*}` survivor in a COMMAND; an
        // output path must always be concrete, or the engine creates a file
        // literally named after the placeholder (issue #1078 H1).
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            strict_placeholders: Some(true),
            ..Default::default()
        });
        let rule = Rule {
            name: "literal_path".to_string(),
            singleton: true,
            output: vec!["out/{meta.case_id}.tsv".to_string()].into(),
            shell: Some("printf hi > out.tsv".to_string()),
            ..Default::default()
        };
        let err = ex
            .execute_rule(&rule, &HashMap::new())
            .await
            .expect_err("an unresolved placeholder in an output path must fail the rule");
        let message = err.to_string();
        assert!(message.contains("{meta.case_id}"), "{message}");
    }

    #[tokio::test]
    async fn placeholder_gate_reserved_token_hint_names_the_declaration() {
        // Issue #1463 F1: `{log}` is engine-reserved; the gate's fix hint
        // must name the rule's `log =` declaration, not the fan-out data
        // sources (which can never bind it).
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            strict_placeholders: Some(true),
            ..Default::default()
        });
        let rule = Rule {
            name: "probe".to_string(),
            output: vec!["out.txt".to_string()].into(),
            shell: Some("echo hi 2> {log} > out.txt".to_string()),
            ..Default::default()
        };
        let err = ex
            .execute_rule(&rule, &HashMap::new())
            .await
            .expect_err("an undeclared {log} must fail the rule");
        let message = err.to_string();
        assert!(message.contains("`log ="), "{message}");
        assert!(
            !message.contains("declare the value source"),
            "the fan-out advice is wrong for a reserved token: {message}"
        );
        assert!(
            !dir.path().join("out.txt").exists(),
            "the gate must run before the shell can create outputs"
        );
    }

    #[tokio::test]
    async fn placeholder_gate_reaches_envvars_and_parameter_surfaces() {
        // Issue #1463 review F1: envvars values are exported into the gated
        // command line AFTER rendering (so `{log}` is never substituted
        // there), and parameter values are interpolated after placeholder
        // resolution. E024 claims these fail at execution; this pins the
        // claim at the executor.
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            strict_placeholders: Some(true),
            ..Default::default()
        });
        let env_rule = Rule {
            name: "env".to_string(),
            output: vec!["env.txt".to_string()].into(),
            log: Some("logs/env.log".to_string()),
            envvars: HashMap::from([("EXTRA".to_string(), "{log}".to_string())]),
            shell: Some("echo hi > env.txt".to_string()),
            ..Default::default()
        };
        let err = ex
            .execute_rule(&env_rule, &HashMap::new())
            .await
            .expect_err("an envvars value is never placeholder-rendered");
        assert!(err.to_string().contains("{log}"), "{err}");

        let param_rule = Rule {
            name: "param".to_string(),
            output: vec!["param.txt".to_string()].into(),
            log: Some("logs/param.log".to_string()),
            params: HashMap::from([(
                "label".to_string(),
                toml::Value::String("{log}".to_string()),
            )]),
            shell: Some("echo {params.label} > param.txt".to_string()),
            ..Default::default()
        };
        let err = ex
            .execute_rule(&param_rule, &HashMap::new())
            .await
            .expect_err("a parameter value is interpolated after resolution");
        assert!(err.to_string().contains("{log}"), "{err}");
    }

    #[tokio::test]
    async fn placeholder_gate_ignores_shell_parameter_expansion() {
        // F7: `${sample}` is the shell's own variable syntax. The gate must
        // not turn a working bash construct into a run-killing error.
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            strict_placeholders: Some(true),
            ..Default::default()
        });
        let rule = Rule {
            name: "shell_var".to_string(),
            output: vec!["out.txt".to_string()].into(),
            shell: Some("sample=ok; printf '%s' ${sample} > out.txt".to_string()),
            ..Default::default()
        };
        let record = ex
            .execute_rule(&rule, &HashMap::new())
            .await
            .expect("shell ${...} is not an engine placeholder");
        assert_eq!(record.status, JobStatus::Success);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            "ok"
        );
    }

    #[tokio::test]
    async fn placeholder_gate_env_override_restores_warning_only_mode() {
        // The one-release escape hatch: with the gate disabled the rule
        // executes exactly as before (the render-time warning remains).
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            strict_placeholders: Some(false),
            ..Default::default()
        });
        let rule = Rule {
            name: "legacy".to_string(),
            output: vec!["out.txt".to_string()].into(),
            shell: Some("printf '%s' '{sample}' > out.txt".to_string()),
            ..Default::default()
        };
        let record = ex
            .execute_rule(&rule, &HashMap::new())
            .await
            .expect("the disabled gate must not fail the rule");
        assert_eq!(record.status, JobStatus::Success);
    }

    #[tokio::test]
    async fn placeholder_gate_scans_rule_hooks() {
        // Rule hooks are rendered and executed by the engine too; a
        // surviving token there is the same defect (issue #1078 M6).
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            strict_placeholders: Some(true),
            ..Default::default()
        });
        let rule = Rule {
            name: "hooked".to_string(),
            output: vec!["out.txt".to_string()].into(),
            shell: Some("printf hi > out.txt".to_string()),
            pre_exec: Some("echo {sample}".to_string()),
            ..Default::default()
        };
        let err = ex
            .execute_rule(&rule, &HashMap::new())
            .await
            .expect_err("an unbound token in a hook must fail the rule");
        assert!(err.to_string().contains("{sample}"), "{err}");
    }

    #[tokio::test]
    async fn content_cache_covers_rules_with_no_inputs() {
        // A source rule (no declared inputs) has a PROVABLE empty input
        // identity — `snapshot_input_manifest` returns Ok(None) for it too,
        // and treating that as "unprovable" disabled caching for every
        // source rule (regression caught by the live verification script).
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            ..Default::default()
        });
        let rule = Rule {
            name: "source".to_string(),
            cache_key: Some("k".to_string()),
            input: FilePatterns::List(vec![]),
            output: vec!["out.txt".to_string()].into(),
            shell: Some("printf fresh > out.txt".to_string()),
            ..Default::default()
        };
        ex.execute_rule(&rule, &HashMap::new()).await.unwrap();
        let cache_root = dir.path().join(".oxo-flow/content-cache");
        let entries = std::fs::read_dir(cache_root.join("source"))
            .map(|d| d.count())
            .unwrap_or(0);
        assert_eq!(entries, 1, "a source rule must populate exactly one entry");

        // A second run with the output removed restores it and reuses the
        // same entry (the identity is stable, so the cache does not grow).
        std::fs::remove_file(dir.path().join("out.txt")).unwrap();
        ex.execute_rule(&rule, &HashMap::new()).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            "fresh"
        );
        let entries = std::fs::read_dir(cache_root.join("source"))
            .map(|d| d.count())
            .unwrap_or(0);
        assert_eq!(entries, 1, "the identity must be stable across runs");
    }

    #[tokio::test]
    async fn executions_started_ignores_content_cache_restores() {
        // Host attribution must count only child processes that really ran.
        // A cache restore returns Success without spawning a shell, so the
        // success counter alone would falsely claim this host executed work.
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            ..Default::default()
        });
        let rule = Rule {
            name: "cached".to_string(),
            cache_key: Some("k".to_string()),
            input: FilePatterns::List(vec![]),
            output: vec!["out.txt".to_string()].into(),
            shell: Some("printf fresh > out.txt".to_string()),
            ..Default::default()
        };
        ex.execute_rule(&rule, &HashMap::new()).await.unwrap();
        assert_eq!(ex.executions_started(), 1);

        std::fs::remove_file(dir.path().join("out.txt")).unwrap();
        let restored = ex.execute_rule(&rule, &HashMap::new()).await.unwrap();
        assert_eq!(restored.status, JobStatus::Success);
        assert_eq!(
            restored.skip_reason.as_deref(),
            Some("restored from content cache")
        );
        assert_eq!(
            ex.executions_started(),
            1,
            "a cache restore must not count as a spawned child"
        );
    }

    #[tokio::test]
    async fn pre_exec_hook_counts_as_one_execution_attempt() {
        // A signal during the hook must still attribute the host, but the
        // hook + main shell are one rule attempt, not two executions.
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            ..Default::default()
        });
        let rule = Rule {
            name: "hooked".to_string(),
            output: vec!["out.txt".to_string()].into(),
            pre_exec: Some("true".to_string()),
            shell: Some("printf hi > out.txt".to_string()),
            ..Default::default()
        };
        let record = ex.execute_rule(&rule, &HashMap::new()).await.unwrap();
        assert_eq!(record.status, JobStatus::Success);
        assert_eq!(
            ex.executions_started(),
            1,
            "pre_exec + main shell are one rule execution attempt"
        );
    }

    #[tokio::test]
    async fn spawn_failure_does_not_count_as_an_execution_attempt() {
        // Host attribution keys on `executions_started`. A rule whose shell
        // cannot even be spawned (here: no usable PATH, so neither bash nor
        // the sh fallback resolves) ran nothing on this host and must not
        // count — a spawn error is not execution.
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            ..Default::default()
        });
        let mut envvars = HashMap::new();
        envvars.insert(
            "PATH".to_string(),
            "/nonexistent-oxo-flow-spawn-test".to_string(),
        );
        let rule = Rule {
            name: "unspawnable".to_string(),
            output: vec!["out.txt".to_string()].into(),
            shell: Some("printf hi > out.txt".to_string()),
            envvars,
            ..Default::default()
        };
        let err = ex
            .execute_rule(&rule, &HashMap::new())
            .await
            .expect_err("an unresolvable shell must fail to spawn");
        assert!(
            matches!(err, OxoFlowError::Execution { .. }),
            "expected a spawn failure, got {err:?}"
        );
        assert_eq!(
            ex.executions_started(),
            0,
            "a failed spawn must not claim this host executed the rule"
        );
    }

    // ── Resource-wait diagnostics (issue #123 / #136) ────────────────

    /// Minimal tracing subscriber that captures formatted events (level +
    /// fields) for assertions — avoids a tracing-subscriber dev-dependency.
    struct CaptureSubscriber {
        events: Arc<std::sync::Mutex<Vec<(tracing::Level, String)>>>,
    }

    impl tracing::Subscriber for CaptureSubscriber {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
        fn enter(&self, _span: &tracing::span::Id) {}
        fn exit(&self, _span: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            struct Fields(String);
            impl tracing::field::Visit for Fields {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if !self.0.is_empty() {
                        self.0.push(' ');
                    }
                    self.0.push_str(field.name());
                    self.0.push('=');
                    self.0.push_str(&format!("{value:?}"));
                }
                fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
                    if !self.0.is_empty() {
                        self.0.push(' ');
                    }
                    self.0.push_str(field.name());
                    self.0.push('=');
                    self.0.push_str(value);
                }
                fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
                    if !self.0.is_empty() {
                        self.0.push(' ');
                    }
                    self.0.push_str(field.name());
                    self.0.push('=');
                    self.0.push_str(&value.to_string());
                }
                fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                    if !self.0.is_empty() {
                        self.0.push(' ');
                    }
                    self.0.push_str(field.name());
                    self.0.push('=');
                    self.0.push_str(&value.to_string());
                }
                fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
                    if !self.0.is_empty() {
                        self.0.push(' ');
                    }
                    self.0.push_str(field.name());
                    self.0.push('=');
                    self.0.push_str(&value.to_string());
                }
            }
            let mut fields = Fields(String::new());
            event.record(&mut fields);
            self.events
                .lock()
                .unwrap()
                .push((*event.metadata().level(), fields.0));
        }
    }

    /// Recompute every callsite's cached interest under THIS test's
    /// subscriber. tracing caches `Interest` globally per callsite; a
    /// callsite is registered (and cached) on first use by whichever thread
    /// executes it first. A parallel test that emits through a callsite
    /// while no subscriber is active on its thread (the common case in this
    /// binary) caches that callsite as `Interest::never` — and `event!`
    /// then drops it process-wide, silently, forever. Rebuilding while our
    /// `with_default` guard is live (and is the only registered dispatcher)
    /// repins every callsite to `always`, so assertions on captured events
    /// stop depending on global registration order.
    fn repair_interest_cache() {
        tracing::callsite::rebuild_interest_cache();
    }

    fn rule_with_resources(name: &str, threads: u32, memory_mb: u32) -> Rule {
        Rule {
            name: name.to_string(),
            resources: Resources {
                threads,
                memory: Some(format!("{memory_mb}M")),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn wait_diagnostics_are_throttled_and_name_holders() {
        // The report interval is injectable (issue #136): with a 20ms
        // interval the throttled "waiting for resources" warn must fire
        // naming the holder, and the "resource wait resolved" info must
        // follow once the waiter acquires.
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        tracing::subscriber::with_default(
            CaptureSubscriber {
                events: Arc::clone(&events),
            },
            || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async {
                    let mut ex = executor_with(2, 2048);
                    ex.set_wait_report_interval(std::time::Duration::from_millis(20));
                    let ex = Arc::new(ex);
                    // Occupy the whole pool with two holders so a partial
                    // release keeps the waiter parked long enough to trip
                    // the throttled report.
                    let holder_a = rule_with_resources("holder_a", 1, 1024);
                    let holder_b = rule_with_resources("holder_b", 1, 1024);
                    {
                        let mut pool = ex.resource_pool.lock().await;
                        pool.reserve(&holder_a, 2, 2048);
                        pool.reserve(&holder_b, 2, 2048);
                    }
                    let waiter = rule_with_resources("waiter", 2, 2048);
                    let ex_task = Arc::clone(&ex);
                    let task = tokio::spawn(async move { ex_task.check_resources(&waiter).await });
                    // First iteration parks without reporting (below the
                    // interval); the park itself is the wakeup registration.
                    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    // Partial release: still not enough for the waiter —
                    // the throttled warn fires now, naming holder_b. The
                    // interest-cache repair is synchronous here, so the
                    // waiter task (which only runs when we next await) sees
                    // a cache that lets its events through.
                    repair_interest_cache();
                    {
                        let mut pool = ex.resource_pool.lock().await;
                        pool.release(&holder_a, 2, 2048, &HashMap::new());
                    }
                    ex.resource_notify.notify_waiters();
                    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                    // Full release: the waiter acquires and logs the
                    // resolve info.
                    repair_interest_cache();
                    {
                        let mut pool = ex.resource_pool.lock().await;
                        pool.release(&holder_b, 2, 2048, &HashMap::new());
                    }
                    ex.resource_notify.notify_waiters();
                    task.await
                        .expect("waiter task joins")
                        .expect("waiter acquires");
                });
            },
        );
        let events = events.lock().unwrap();
        let report_warns: Vec<&str> = events
            .iter()
            .filter(|(level, text)| {
                *level == tracing::Level::WARN && text.contains("waiting for resources")
            })
            .map(|(_, text)| text.as_str())
            .collect();
        assert!(
            report_warns.iter().any(|text| text.contains("holder_b")),
            "the throttled warn must name who holds the resources: {report_warns:?}"
        );
        assert!(
            report_warns.len() <= 2,
            "the warn must be throttled, not spammed: {report_warns:?}"
        );
        assert!(
            events.iter().any(|(level, text)| {
                *level == tracing::Level::INFO && text.contains("resource wait resolved")
            }),
            "the resolve info must be emitted: {events:?}"
        );
    }

    #[test]
    fn resource_waiters_snapshot_reports_queued_rule() {
        // Issue #847: the watchdog's queued-vs-wedged split reads the pool's
        // FIFO waiter queue through `resource_waiters()`. A rule parked by
        // `check_resources` must appear in the snapshot in arrival order,
        // and drop out once it acquires.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let ex = executor_with(2, 2048);
            let ex = Arc::new(ex);
            // Occupy the whole pool so the waiter cannot acquire.
            let holder_a = rule_with_resources("holder_a", 1, 1024);
            let holder_b = rule_with_resources("holder_b", 1, 1024);
            {
                let mut pool = ex.resource_pool.lock().await;
                pool.reserve(&holder_a, 2, 2048);
                pool.reserve(&holder_b, 2, 2048);
            }
            assert!(
                ex.resource_waiters().await.is_empty(),
                "no waiter registered yet: {:?}",
                ex.resource_waiters().await
            );
            let waiter = rule_with_resources("waiter", 2, 2048);
            let ex_task = Arc::clone(&ex);
            let task = tokio::spawn(async move { ex_task.check_resources(&waiter).await });
            tokio::time::sleep(std::time::Duration::from_millis(60)).await;
            assert_eq!(
                ex.resource_waiters().await,
                vec!["waiter".to_string()],
                "the parked rule must be visible as a pool waiter"
            );
            // Release everything: the waiter acquires and leaves the queue.
            {
                let mut pool = ex.resource_pool.lock().await;
                pool.release(&holder_a, 2, 2048, &HashMap::new());
                pool.release(&holder_b, 2, 2048, &HashMap::new());
            }
            ex.resource_notify.notify_waiters();
            task.await
                .expect("waiter task joins")
                .expect("waiter acquires");
            assert!(
                ex.resource_waiters().await.is_empty(),
                "acquired rule must leave the waiter queue: {:?}",
                ex.resource_waiters().await
            );
        });
    }

    #[test]
    fn resource_wait_wakes_on_release_notification_after_park() {
        // Reasoning test for the lost-wakeup ordering guarantee (issue
        // #136): the wait loop registers its `notified()` future BEFORE
        // the acquisition check, so a release landing after the check but
        // before the park wakes the waiter — `notify_waiters()` stores
        // nothing for unregistered waiters, so a waiter that registered
        // only at park time could miss the LAST release and sleep forever.
        // A deterministic reproduction of that scheduling window is not
        // feasible in a unit test; this pins the observable contract: a
        // waiter parked on a fully held pool must wake and acquire from a
        // SINGLE release+notify, with no further notifications ever
        // arriving.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let mut ex = executor_with(1, 1024);
            ex.set_wait_report_interval(std::time::Duration::from_millis(1));
            let ex = Arc::new(ex);
            let holder = rule_with_resources("holder", 1, 1024);
            {
                let mut pool = ex.resource_pool.lock().await;
                pool.reserve(&holder, 1, 1024);
            }
            let waiter = rule_with_resources("waiter", 1, 1024);
            let ex_task = Arc::clone(&ex);
            let task = tokio::spawn(async move { ex_task.check_resources(&waiter).await });
            // Let the waiter register and park.
            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            {
                let mut pool = ex.resource_pool.lock().await;
                pool.release(&holder, 1, 1024, &HashMap::new());
            }
            // Exactly one notification — no retries, no further releases.
            ex.resource_notify.notify_waiters();
            task.await
                .expect("waiter task joins")
                .expect("waiter must acquire from the single notification");
        });
    }

    #[test]
    fn started_at_stamped_after_resource_acquisition() {
        // Issue #850: `started_at` must be the post-acquisition execution
        // start, not the enqueue time. A rule parked on a fully held pool
        // carries `started_at = None` while queued (with `enqueued_at`
        // set); once it acquires, `started_at` is stamped — and the
        // resulting duration excludes the queue wait, which preceded it.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let ex = executor_with(1, 1024);
            let ex = Arc::new(ex);
            let holder = rule_with_resources("holder", 1, 1024);
            {
                let mut pool = ex.resource_pool.lock().await;
                pool.reserve(&holder, 1, 1024);
            }
            // The rule needs a shell — the no-shell early return precedes
            // resource acquisition, so a shell-less rule would skip instead
            // of parking on the pool.
            let mut waiter = rule_with_resources("waiter", 1, 1024);
            waiter.shell = Some("true".to_string());
            let ex_task = Arc::clone(&ex);
            let values = HashMap::new();
            let task = tokio::spawn(async move { ex_task.execute_rule(&waiter, &values).await });
            // While the rule is parked on the pool, the record cannot be
            // observed directly — assert via the waiter queue instead:
            // still queued, and the queue IS the pre-acquisition window.
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            assert_eq!(
                ex.resource_waiters().await,
                vec!["waiter".to_string()],
                "rule must be parked pre-acquisition before release"
            );
            // Measure how long the rule sat queued before we released.
            let release_after = std::time::Instant::now();
            {
                let mut pool = ex.resource_pool.lock().await;
                pool.release(&holder, 1, 1024, &HashMap::new());
            }
            ex.resource_notify.notify_waiters();
            let record = task
                .await
                .expect("task joins")
                .expect("waiter rule succeeds");
            let queue_wait = release_after.elapsed();
            let duration = record
                .finished_at
                .zip(record.started_at)
                .map(|(f, s)| f.signed_duration_since(s))
                .unwrap_or_default();
            assert!(
                record.started_at >= record.enqueued_at,
                "execution start must follow enqueue: {:?} vs {:?}",
                record.started_at,
                record.enqueued_at
            );
            // The execution duration must be shorter than the queue wait
            // the rule endured before release — if `started_at` were still
            // stamped at enqueue, the duration would swallow the park time
            // (milliseconds of queue vs sub-millisecond echo).
            assert!(
                duration.num_milliseconds() as f64 / 1000.0 < queue_wait.as_secs_f64(),
                "duration ({:?}) must exclude the queue wait (>= {:?})",
                duration,
                queue_wait
            );
        });
    }

    #[test]
    fn wildcard_placeholders_render_in_shells() {
        // Per-instance bindings (e.g. sample-group metadata) render in
        // shells under the same `wildcard.<key>` grammar as when-conditions
        // (live: rnaseq's umitools rule needed the samplesheet umi1_pattern
        // in its shell).
        let rule = Rule {
            name: "umi_extract".to_string(),
            shell: Some("umi_tools --bc-pattern {wildcard.umi1_pattern}".to_string()),
            ..Default::default()
        };
        let mut values = HashMap::new();
        values.insert("umi1_pattern".to_string(), "NNNNNN".to_string());
        values.insert("sample".to_string(), "S1".to_string());
        values.insert("config.tag".to_string(), "x".to_string());
        let rendered = render_shell_command(
            rule.shell.as_deref().unwrap(),
            &rule,
            &values,
            crate::scheduler::ResourceLimits {
                threads: 8,
                memory_mb: 16_384,
            },
        );
        assert_eq!(rendered, "umi_tools --bc-pattern NNNNNN");
        // Unbound wildcard keys stay literal (the residual-placeholder guard
        // flags engine-known names; unknown dynamic keys pass through).
        let rule2 = Rule {
            name: "r2".to_string(),
            shell: Some("tool --flag {wildcard.not_bound}".to_string()),
            ..Default::default()
        };
        let rendered2 = render_shell_command(
            rule2.shell.as_deref().unwrap(),
            &rule2,
            &values,
            crate::scheduler::ResourceLimits {
                threads: 8,
                memory_mb: 16_384,
            },
        );
        assert_eq!(rendered2, "tool --flag {wildcard.not_bound}");
    }

    #[test]
    fn shell_parameter_expansions_are_never_rendered() {
        // Round-2 D4: the renderer substituted engine tokens inside the
        // shell's own `${...}` groups — `echo ${threads}` became `echo ${4}`
        // and `${q:-{a}}` became `${q:-x}`. The renderer now masks the
        // groups first, matching the execution-time gate and W024.
        let rule = Rule {
            name: "param-expansion".to_string(),
            resources: Resources {
                threads: 4,
                ..Default::default()
            },
            ..Default::default()
        };
        let limits = crate::scheduler::ResourceLimits {
            threads: 8,
            memory_mb: 16_384,
        };
        let render = |text: &str| render_shell_command(text, &rule, &HashMap::new(), limits);

        assert_eq!(
            render("threads=SH; echo ${threads} > t.txt"),
            "threads=SH; echo ${threads} > t.txt",
            "a shell variable named like an engine token keeps its expansion"
        );
        assert_eq!(
            render("echo {threads}"),
            "echo 4",
            "bare tokens still render"
        );
        assert_eq!(
            render("echo \"$(echo ${threads})\""),
            "echo \"$(echo ${threads})\"",
            "parameter expansion inside a command substitution stays shell text"
        );
        assert_eq!(
            render("echo ${a:-${threads}}"),
            "echo ${a:-${threads}}",
            "nested parameter expansions are left intact"
        );
        assert_eq!(
            render("echo \\${threads}"),
            "echo \\${threads}",
            "an escaped dollar still precedes a shell-owned group"
        );

        let mut values = HashMap::new();
        values.insert("a".to_string(), "x".to_string());
        assert_eq!(
            render_shell_command("echo ${q:-{a}}", &rule, &values, limits),
            "echo ${q:-{a}}",
            "a wildcard token inside a parameter-expansion default is shell text"
        );
        assert_eq!(
            render_shell_command("echo {a}", &rule, &values, limits),
            "echo x",
            "a real wildcard token outside a parameter expansion still renders"
        );
    }

    #[test]
    fn injected_sentinel_shapes_cannot_corrupt_parameter_masking() {
        // Round-3 R3: the old mask used U+0001<index>U+0002 as its sentinel,
        // which a TOML `\u0001`/`\u0002` escape can inject into the command.
        // Restore order could then replace the later sentinel inside an
        // earlier group. Such text must survive byte for byte, the bare
        // token must still render, and no sentinel may leak.
        let rule = Rule {
            name: "sentinel-collision".to_string(),
            resources: Resources {
                threads: 4,
                ..Default::default()
            },
            ..Default::default()
        };
        let limits = crate::scheduler::ResourceLimits {
            threads: 8,
            memory_mb: 16_384,
        };
        let cmd = "echo \u{1}0\u{2} ${q:-\u{1}1\u{2}} \u{1}2\u{2} ${threads} {threads} \u{1}3\u{2}";
        let rendered = render_shell_command(cmd, &rule, &HashMap::new(), limits);
        assert_eq!(
            rendered, "echo \u{1}0\u{2} ${q:-\u{1}1\u{2}} \u{1}2\u{2} ${threads} 4 \u{1}3\u{2}",
            "injected control sequences and the shell group survive; the bare token still renders"
        );
        assert!(
            !rendered.contains("__oxo_flow_shell_param_"),
            "no masking sentinel may leak: {rendered:?}"
        );
    }

    #[test]
    fn log_path_with_a_shell_parameter_group_never_recurses() {
        // Round-4 Q1: masking ran BEFORE the log self-reference guard, so
        // `log = "a${b}c.log"` compared the masked command with the
        // unmasked path, recursed into the log render forever, and
        // stack-overflowed `dry-run` and `run`.
        let rule = Rule {
            name: "log-param".to_string(),
            log: Some("a${b}c.log".to_string()),
            ..Default::default()
        };
        let limits = crate::scheduler::ResourceLimits {
            threads: 2,
            memory_mb: 8_192,
        };
        assert_eq!(
            render_shell_command("echo hi > out.txt", &rule, &HashMap::new(), limits),
            "echo hi > out.txt"
        );
        assert_eq!(
            render_shell_command("echo {log}", &rule, &HashMap::new(), limits),
            "echo a${b}c.log",
            "the log path still renders when a command references {{log}}"
        );
        // A log path legitimately equal to the command must stay literal:
        // the guard compares the ORIGINAL text, not the masked form.
        assert_eq!(
            render_shell_command("a${b}c.log", &rule, &HashMap::new(), limits),
            "a${b}c.log"
        );
    }

    #[test]
    fn execution_command_with_root_anchors_scripts_inputs_stay_workdir_relative() {
        // Issue #427: with the run workdir distinct from the workflow
        // directory, only rule scripts name workflow-shipped files, so only
        // they anchor to the workflow dir (rule shells run with cwd =
        // workdir). `{input}` / `{log}` stay workdir-relative — the
        // freshness gates probe workdir-relative inputs and the engine
        // creates log parent dirs under the workdir — and outputs stay raw
        // so they land under the run workdir.
        let rule = Rule {
            name: "anchor".to_string(),
            input: vec!["data/{sample}.fq.gz".to_string()].into(),
            output: vec!["out/{sample}.txt".to_string()].into(),
            log: Some("logs/{sample}.log".to_string()),
            script: Some("scripts/calc.py".to_string()),
            ..Default::default()
        };
        let mut values = HashMap::new();
        values.insert("sample".to_string(), "S1".to_string());
        let limits = crate::scheduler::ResourceLimits {
            threads: 4,
            memory_mb: 8192,
        };
        let rendered = build_execution_command_with_root(
            &rule,
            &values,
            &HashMap::new(),
            std::path::Path::new("/wf"),
            limits,
        )
        .unwrap_or_else(|e| panic!("script rule renders: {e}"))
        .expect("script rule renders a command");
        assert!(
            rendered.contains("/wf/scripts/calc.py"),
            "script must be workflow-absolute: {rendered}"
        );
        assert!(
            !rendered.contains("/wf/data/") && !rendered.contains("/wf/logs/"),
            "inputs/logs must stay workdir-relative: {rendered}"
        );
        assert!(
            !rendered.contains("/wf/out/S1.txt"),
            "output must stay workdir-relative: {rendered}"
        );
        // {input}/{log} only appear in the SHELL — exercise them there.
        let shell_rule = Rule {
            name: "anchor_shell".to_string(),
            input: vec!["data/{sample}.fq.gz".to_string()].into(),
            output: vec!["out/{sample}.txt".to_string()].into(),
            log: Some("logs/{sample}.log".to_string()),
            shell: Some("cat {input} > {output[0]} 2> {log}".to_string()),
            ..Default::default()
        };
        let rendered_shell = build_execution_command_with_root(
            &shell_rule,
            &values,
            &HashMap::new(),
            std::path::Path::new("/wf"),
            limits,
        )
        .unwrap_or_else(|e| panic!("shell rule renders: {e}"))
        .expect("shell rule renders a command");
        assert!(
            rendered_shell.contains("cat data/S1.fq.gz"),
            "input must stay workdir-relative: {rendered_shell}"
        );
        assert!(
            rendered_shell.contains("2> logs/S1.log"),
            "log must stay workdir-relative: {rendered_shell}"
        );
        assert!(
            rendered_shell.contains("out/S1.txt") && !rendered_shell.contains("/wf/"),
            "output must stay workdir-relative: {rendered_shell}"
        );
        // No root → historical raw rendering (workdir == workflow dir).
        let raw = build_execution_command(&shell_rule, &values, &HashMap::new(), limits)
            .unwrap_or_else(|e| panic!("shell rule renders: {e}"))
            .expect("shell rule renders a command");
        assert!(raw.contains("cat data/S1.fq.gz"));
        assert!(raw.contains("out/S1.txt"));
        assert!(!raw.contains("/wf/"));
        let raw_script = build_execution_command(&rule, &values, &HashMap::new(), limits)
            .unwrap_or_else(|e| panic!("script rule renders: {e}"))
            .expect("script rule renders a command");
        assert!(raw_script.contains("scripts/calc.py") && !raw_script.contains("/wf/"));
    }

    fn script_rule_for_test(script: &str) -> Rule {
        Rule {
            name: "scripted".to_string(),
            script: Some(script.to_string()),
            ..Default::default()
        }
    }

    fn render_script_with_root(script: &str, root: &str) -> String {
        let limits = crate::scheduler::ResourceLimits {
            threads: 2,
            memory_mb: 4096,
        };
        build_execution_command_with_root(
            &script_rule_for_test(script),
            &HashMap::new(),
            &HashMap::new(),
            Path::new(root),
            limits,
        )
        .unwrap_or_else(|e| panic!("script declaration renders: {e}"))
        .expect("a script declaration renders a command")
    }

    #[test]
    fn interpreter_led_script_anchors_only_the_script_path() {
        // Issue #1623: with `--workdir` differing from the workflow directory
        // the executor rooted the whole declaration, turning
        // `python scripts/foo.py` into `<root>/python scripts/foo.py` (exit
        // 127). The shared interpreter-aware resolver must anchor ONLY the
        // script-file token; the interpreter prefix, flags, and args stay as
        // authored.
        let cases = [
            (
                "python scripts/gen.py --out out.txt",
                "python /wf/scripts/gen.py --out out.txt",
            ),
            ("bash scripts/x.sh", "bash /wf/scripts/x.sh"),
            (
                "/usr/bin/env python scripts/x.py",
                "/usr/bin/env python /wf/scripts/x.py",
            ),
            (
                "/usr/bin/python3 scripts/gen.py",
                "/usr/bin/python3 /wf/scripts/gen.py",
            ),
            (
                "python3.11 scripts/x.py --threads 4",
                "python3.11 /wf/scripts/x.py --threads 4",
            ),
            ("Rscript scripts/run.R", "Rscript /wf/scripts/run.R"),
            (
                "python scripts/gen.py --label \"a b\"",
                "python /wf/scripts/gen.py --label \"a b\"",
            ),
            // Unsupported interpreter forms have no script file to anchor:
            // the declaration must stay intact for the shell instead of
            // becoming `<root>/python -m ...`.
            ("python -m missing_module", "python -m missing_module"),
            ("bash -c 'echo hi'", "bash -c 'echo hi'"),
        ];
        for (declared, expected) in cases {
            let rendered = render_script_with_root(declared, "/wf");
            assert_eq!(
                rendered, expected,
                "{declared:?} must anchor only the script path"
            );
            assert!(
                !rendered.starts_with("/wf/python")
                    && !rendered.starts_with("/wf/bash")
                    && !rendered.starts_with("/wf/Rscript")
                    && !rendered.starts_with("/wf/usr"),
                "the interpreter prefix must never receive the workflow root: {rendered}"
            );
        }
    }

    #[test]
    fn interpreter_led_script_explicit_interpreter_replaces_declared_token() {
        let limits = crate::scheduler::ResourceLimits {
            threads: 2,
            memory_mb: 4096,
        };
        let render = |script: &str, interpreter: &str| {
            let mut rule = script_rule_for_test(script);
            rule.interpreter = Some(interpreter.to_string());
            build_execution_command_with_root(
                &rule,
                &HashMap::new(),
                &HashMap::new(),
                Path::new("/wf"),
                limits,
            )
        };
        let rendered = render("python scripts/gen.py --x", "python3.11")
            .expect("valid override")
            .expect("script renders");
        assert_eq!(rendered, "python3.11 /wf/scripts/gen.py --x");

        // The env wrapper and interpreter flags survive an override.
        let rendered = render("/usr/bin/env python -u scripts/x.py", "/usr/bin/python3")
            .expect("valid override")
            .expect("script renders");
        assert_eq!(
            rendered,
            "/usr/bin/env /usr/bin/python3 -u /wf/scripts/x.py"
        );

        // Secondary review #1623: an override still replaces the declared
        // interpreter token for interpreter-led forms without an identifiable
        // script argument (`python -m`, dynamic path, inline code).
        for (script, interpreter, expected) in [
            ("python -m pkg", "python3.11", "python3.11 -m pkg"),
            ("python $DIR/gen.py", "python3.11", "python3.11 $DIR/gen.py"),
            ("/usr/bin/python3 -m pkg", "python3.11", "python3.11 -m pkg"),
            (
                "/usr/bin/python3 $DIR/gen.py",
                "python3.11",
                "python3.11 $DIR/gen.py",
            ),
            ("bash -lc 'echo hi'", "/bin/sh", "/bin/sh -lc 'echo hi'"),
            (
                "/usr/bin/env python -m pkg",
                "/usr/bin/python3",
                "/usr/bin/env /usr/bin/python3 -m pkg",
            ),
            // Secondary review #1623: an `env -S` split-string token that
            // bundles flags is left intact (never rewritten without them);
            // the script path still anchors.
            (
                "env -S 'python3 -u' scripts/x.py",
                "python3.11",
                "env -S 'python3 -u' /wf/scripts/x.py",
            ),
            (
                "/usr/bin/env -S 'python3' scripts/x.py",
                "python3.11",
                "/usr/bin/env -S python3.11 /wf/scripts/x.py",
            ),
        ] {
            let rendered = render(script, interpreter)
                .unwrap_or_else(|e| panic!("{script}: {e}"))
                .expect("script renders");
            assert_eq!(rendered, expected, "{script}");
        }

        // A rejected override stays a hard error (issue #1013), even when the
        // declaration already names its own interpreter.
        let rejected = render("python scripts/gen.py", "/tmp/evil/python")
            .expect_err("unsafe override must be rejected");
        assert!(
            rejected.to_string().contains("not in safe directories"),
            "error must carry the security reason: {rejected}"
        );
    }

    #[test]
    fn script_anchoring_handles_quotes_scratch_and_dynamic_tokens() {
        let limits = crate::scheduler::ResourceLimits {
            threads: 2,
            memory_mb: 4096,
        };
        // Quoted bare path with quoted arguments: the path is anchored as one
        // shell word, extension detection still runs, and args are untouched.
        assert_eq!(
            render_script_with_root("'scripts/calc.py' --label 'a b'", "/wf"),
            "python '/wf/scripts/calc.py' --label 'a b'"
        );
        // Quoted interpreter-led path containing a space.
        assert_eq!(
            render_script_with_root("python \"scripts/my script.py\" --x", "/wf"),
            "python '/wf/scripts/my script.py' --x"
        );
        // Shell-expanded tokens are left for the shell — never prefixed with
        // the workflow root (dynamic-token contract).
        assert_eq!(
            render_script_with_root("$PWD/scripts/gen.sh", "/wf"),
            "bash $PWD/scripts/gen.sh"
        );
        assert_eq!(
            render_script_with_root("~/scripts/gen.sh", "/wf"),
            "bash ~/scripts/gen.sh"
        );
        assert_eq!(
            render_script_with_root("scripts/gen*.sh", "/wf"),
            "bash /wf/scripts/gen*.sh"
        );
        // A bare script path anchors and detects its interpreter as before.
        assert_eq!(
            render_script_with_root("scripts/calc.py --out out.txt", "/wf"),
            "python /wf/scripts/calc.py --out out.txt"
        );
        // A workflow root containing whitespace is quoted; a glob stays
        // unquoted after the quoted root so the shell still expands it.
        assert_eq!(
            render_script_with_root("python scripts/gen.py --x", "/wf dir"),
            "python '/wf dir/scripts/gen.py' --x"
        );
        assert_eq!(
            render_script_with_root("scripts/gen*.sh", "/wf dir"),
            "bash '/wf dir/'scripts/gen*.sh"
        );

        // Scratch mode anchors both the script and {input} to the main workdir
        // (the scratch shell runs elsewhere), never `<workdir>/python`.
        let rule = Rule {
            name: "scratch_script".to_string(),
            input: vec!["data/{sample}.txt".to_string()].into(),
            script: Some("python scripts/gen.py {input[0]}".to_string()),
            scratch: true,
            ..Default::default()
        };
        let mut values = HashMap::new();
        values.insert("sample".to_string(), "S1".to_string());
        let rendered = build_execution_command_in_scratch(
            &rule,
            &values,
            &HashMap::new(),
            Path::new("/main"),
            limits,
        )
        .unwrap_or_else(|e| panic!("scratch script renders: {e}"))
        .expect("script rule renders a command");
        assert_eq!(rendered, "python /main/scripts/gen.py /main/data/S1.txt");

        // `shell` rules are not script-anchored: commands keep the workflow
        // directory contract untouched.
        let shell_rule = Rule {
            name: "shell_rule".to_string(),
            input: vec!["data/{sample}.txt".to_string()].into(),
            shell: Some("python scripts/gen.py {input[0]}".to_string()),
            ..Default::default()
        };
        let rendered = build_execution_command_with_root(
            &shell_rule,
            &values,
            &HashMap::new(),
            Path::new("/wf"),
            limits,
        )
        .unwrap_or_else(|e| panic!("shell rule renders: {e}"))
        .expect("shell rule renders a command");
        assert!(
            rendered.contains("python scripts/gen.py data/S1.txt") && !rendered.contains("/wf/"),
            "shell commands must stay workdir-relative: {rendered}"
        );
    }

    #[test]
    fn preview_command_shares_script_rendering_without_a_workdir() {
        // Issue #1891: the preview helper must equal the executor's script
        // pipeline minus runtime wrappers, with workdir-relative paths
        // (never an invented absolute path) and interpreter override/map
        // applied exactly as at run time.
        let limits = crate::scheduler::ResourceLimits {
            threads: 4,
            memory_mb: 8192,
        };
        let mut values = HashMap::new();
        values.insert("sample".to_string(), "S1".to_string());
        values.insert("min_q".to_string(), "20".to_string());
        let script_rule = Rule {
            name: "count".to_string(),
            input: vec!["raw/{sample}.fastq".to_string()].into(),
            output: vec!["counts/{sample}.count.txt".to_string()].into(),
            script: Some(
                "scripts/count.sh {input[0]} --min-quality {min_q} -o {output[0]}".to_string(),
            ),
            ..Default::default()
        };
        let preview = render_rule_preview_command(&script_rule, &values, &HashMap::new(), limits)
            .unwrap_or_else(|e| panic!("preview renders: {e}"))
            .expect("script rule renders a preview command");
        assert_eq!(
            preview,
            "bash scripts/count.sh raw/S1.fastq --min-quality 20 -o counts/S1.count.txt"
        );
        // The executor's un-anchored builder differs only in runtime
        // wrappers (the auto `mkdir -p`), proving the body is identical.
        let runtime = build_execution_command(&script_rule, &values, &HashMap::new(), limits)
            .unwrap_or_else(|e| panic!("runtime renders: {e}"))
            .expect("script rule renders");
        assert_eq!(runtime, format!("mkdir -p 'counts'\n{preview}"));

        // Explicit interpreter override and [workflow.interpreter_map] both
        // flow through the same resolver as the executor.
        let mut override_rule = script_rule.clone();
        override_rule.interpreter = Some("python3.11".to_string());
        override_rule.script = Some("scripts/gen.py {output[0]}".to_string());
        assert_eq!(
            render_script_command(&override_rule, &values, &HashMap::new(), limits)
                .unwrap_or_else(|e| panic!("override renders: {e}"))
                .as_deref(),
            Some("python3.11 scripts/gen.py counts/S1.count.txt")
        );
        let mut map = HashMap::new();
        map.insert(".sh".to_string(), "sh".to_string());
        assert_eq!(
            render_script_command(&script_rule, &values, &map, limits)
                .unwrap_or_else(|e| panic!("map renders: {e}"))
                .as_deref(),
            Some("sh scripts/count.sh raw/S1.fastq --min-quality 20 -o counts/S1.count.txt")
        );
        // An interpreter-led declaration keeps its prefix and args.
        let led = Rule {
            name: "led".to_string(),
            script: Some("python scripts/gen.py --x {output[0]}".to_string()),
            output: vec!["out.txt".to_string()].into(),
            ..Default::default()
        };
        assert_eq!(
            render_script_command(&led, &HashMap::new(), &HashMap::new(), limits)
                .unwrap_or_else(|e| panic!("led renders: {e}"))
                .as_deref(),
            Some("python scripts/gen.py --x out.txt")
        );
        // A rejected explicit interpreter stays a hard error in preview too.
        let mut rejected = Rule {
            name: "bad".to_string(),
            script: Some("scripts/gen.py".to_string()),
            interpreter: Some("/tmp/evil/python".to_string()),
            ..Default::default()
        };
        assert!(
            render_rule_preview_command(&rejected, &HashMap::new(), &HashMap::new(), limits)
                .is_err(),
            "unsafe override must be rejected"
        );
        // A rule with no shell or script renders nothing.
        rejected.script = None;
        rejected.interpreter = None;
        assert_eq!(
            render_script_command(&rejected, &HashMap::new(), &HashMap::new(), limits)
                .unwrap_or_else(|e| panic!("no-script rule: {e}")),
            None
        );
        // Shell-only preview matches render_shell_command byte for byte.
        let shell_rule = Rule {
            name: "shell".to_string(),
            shell: Some("echo {sample} > {output[0]}".to_string()),
            output: vec!["out.txt".to_string()].into(),
            ..Default::default()
        };
        assert_eq!(
            render_rule_preview_command(&shell_rule, &values, &HashMap::new(), limits)
                .unwrap_or_else(|e| panic!("shell renders: {e}"))
                .as_deref(),
            Some(
                render_shell_command("echo {sample} > {output[0]}", &shell_rule, &values, limits)
                    .as_str()
            )
        );
        // Both declared: shell first, script on the next line (execution order).
        let both = Rule {
            name: "both".to_string(),
            shell: Some("echo hi > out.txt".to_string()),
            script: Some("scripts/append.sh out.txt".to_string()),
            output: vec!["out.txt".to_string()].into(),
            ..Default::default()
        };
        assert_eq!(
            render_rule_preview_command(&both, &HashMap::new(), &HashMap::new(), limits)
                .unwrap_or_else(|e| panic!("both renders: {e}"))
                .as_deref(),
            Some("echo hi > out.txt\nbash scripts/append.sh out.txt")
        );
    }

    #[test]
    fn interpreter_flag_values_and_inline_code_are_preserved() {
        // Must-fix review #1623: separate-value flags keep their values; the
        // value is never anchored as a script path, and inline code is never
        // mistaken for a script file (quoted or path-like).
        let anchored = [
            (
                "python3 -X utf8 scripts/gen.py --out out.txt",
                "python3 -X utf8 /wf/scripts/gen.py --out out.txt",
            ),
            (
                "python -W ignore scripts/x.py",
                "python -W ignore /wf/scripts/x.py",
            ),
            (
                "python -X /opt/utf8 scripts/gen.py",
                "python -X /opt/utf8 /wf/scripts/gen.py",
            ),
            (
                "bash -o pipefail scripts/x.sh",
                "bash -o pipefail /wf/scripts/x.sh",
            ),
            (
                "bash -euo pipefail scripts/x.sh",
                "bash -euo pipefail /wf/scripts/x.sh",
            ),
            (
                "bash --rcfile rc.sh scripts/x.sh",
                "bash --rcfile rc.sh /wf/scripts/x.sh",
            ),
            ("perl -I lib scripts/x.pl", "perl -I lib /wf/scripts/x.pl"),
            (
                "Rscript --encoding UTF-8 scripts/x.R",
                "Rscript --encoding UTF-8 /wf/scripts/x.R",
            ),
            ("R --file=scripts/real.R", "R --file=/wf/scripts/real.R"),
            (
                "R --file=scripts/real.R --vanilla",
                "R --file=/wf/scripts/real.R --vanilla",
            ),
            ("R -f scripts/real.R", "R -f /wf/scripts/real.R"),
            (
                "R --file=\"scripts/my real.R\"",
                "R --file='/wf/scripts/my real.R'",
            ),
            ("R \"--file=scripts/rw.R\"", "R \"--file=/wf/scripts/rw.R\""),
            (
                "R \"--file=scripts/a b.R\"",
                "R \"--file=/wf/scripts/a b.R\"",
            ),
            (
                "R \"-f\" \"scripts/my rw.R\"",
                "R \"-f\" '/wf/scripts/my rw.R'",
            ),
            (
                "R4.4 --file=scripts/real.R",
                "R4.4 --file=/wf/scripts/real.R",
            ),
            ("R4.4 -f scripts/real.R", "R4.4 -f /wf/scripts/real.R"),
            (
                "R4.4 \"--file=scripts/rw.R\"",
                "R4.4 \"--file=/wf/scripts/rw.R\"",
            ),
            (
                "Rscript --file scripts/real.R",
                "Rscript --file /wf/scripts/real.R",
            ),
            (
                "ruby --dump insns scripts/x.rb",
                "ruby --dump insns /wf/scripts/x.rb",
            ),
            (
                "ruby --dump insns -c scripts/x.rb",
                "ruby --dump insns -c /wf/scripts/x.rb",
            ),
            (
                "ruby --dump=insns scripts/x.rb",
                "ruby --dump=insns /wf/scripts/x.rb",
            ),
            (
                "julia --threads auto scripts/gen.jl",
                "julia --threads auto /wf/scripts/gen.jl",
            ),
            (
                "julia -L scripts/setup.jl scripts/gen.jl",
                "julia -L scripts/setup.jl /wf/scripts/gen.jl",
            ),
            (
                "julia -J image.so scripts/gen.jl",
                "julia -J image.so /wf/scripts/gen.jl",
            ),
            (
                "julia -t auto -p 2 scripts/gen.jl",
                "julia -t auto -p 2 /wf/scripts/gen.jl",
            ),
            (
                "julia --sysimage image.so scripts/gen.jl",
                "julia --sysimage image.so /wf/scripts/gen.jl",
            ),
            (
                "julia --project scripts/gen.jl",
                "julia --project /wf/scripts/gen.jl",
            ),
            (
                "julia --project=. scripts/gen.jl",
                "julia --project=. /wf/scripts/gen.jl",
            ),
            (
                "julia --startup-file no scripts/gen.jl",
                "julia --startup-file no /wf/scripts/gen.jl",
            ),
            (
                "julia --compiled-modules no scripts/gen.jl",
                "julia --compiled-modules no /wf/scripts/gen.jl",
            ),
            (
                "julia --optimize scripts/gen.jl",
                "julia --optimize /wf/scripts/gen.jl",
            ),
            (
                "julia --debug-info scripts/gen.jl",
                "julia --debug-info /wf/scripts/gen.jl",
            ),
            (
                "julia --min-optlevel scripts/gen.jl",
                "julia --min-optlevel /wf/scripts/gen.jl",
            ),
            (
                "julia --optimize=2 scripts/gen.jl",
                "julia --optimize=2 /wf/scripts/gen.jl",
            ),
            (
                "julia -O 2 -g 1 scripts/gen.jl",
                "julia -O 2 -g 1 /wf/scripts/gen.jl",
            ),
            (
                "julia -O2 -g1 scripts/gen.jl",
                "julia -O2 -g1 /wf/scripts/gen.jl",
            ),
            (
                "julia -C generic scripts/gen.jl",
                "julia -C generic /wf/scripts/gen.jl",
            ),
            (
                "julia --cpu-target native scripts/gen.jl",
                "julia --cpu-target native /wf/scripts/gen.jl",
            ),
            (
                "julia -H /opt/julia scripts/gen.jl",
                "julia -H /opt/julia /wf/scripts/gen.jl",
            ),
            (
                "julia --compile min scripts/gen.jl",
                "julia --compile min /wf/scripts/gen.jl",
            ),
            (
                "julia --inline yes scripts/gen.jl",
                "julia --inline yes /wf/scripts/gen.jl",
            ),
            (
                "julia --trace-dispatch trace.log scripts/gen.jl",
                "julia --trace-dispatch trace.log /wf/scripts/gen.jl",
            ),
            (
                "julia --code-coverage-mode all scripts/gen.jl",
                "julia --code-coverage-mode all /wf/scripts/gen.jl",
            ),
            (
                "julia --permalloc-pkgimg yes scripts/gen.jl",
                "julia --permalloc-pkgimg yes /wf/scripts/gen.jl",
            ),
            (
                "julia --bug-report always scripts/gen.jl",
                "julia --bug-report always /wf/scripts/gen.jl",
            ),
            (
                "/usr/bin/env -u FOO python scripts/x.py",
                "/usr/bin/env -u FOO python /wf/scripts/x.py",
            ),
            (
                "/usr/bin/env -S python3 -u scripts/x.py",
                "/usr/bin/env -S python3 -u /wf/scripts/x.py",
            ),
        ];
        for (declared, expected) in anchored {
            assert_eq!(render_script_with_root(declared, "/wf"), expected);
        }

        let unchanged = [
            "bash -lc 'echo scripts/x.sh && echo OK > a.txt'",
            "bash -c scripts/x.py",
            "python -c scripts/x.py",
            "python -Bc scripts/x.py",
            "perl -ne 'print \"scripts/x.pl\"'",
            "python -m scripts/x.py",
            "julia -m MyModule",
            "julia --module MyModule",
            "julia --module=MyModule",
            "julia -O scripts/missing.jl",
            "julia -g scripts/missing.jl",
            "env -S 'python3 -m pkg' scripts/missing.py",
            "env -S 'bash -c \"echo hi\"' scripts/x.py",
            "R --file=$DIR/real.R",
            "R -f $DIR/real.R",
            "R --file scripts/missing.R",
            "R -fscripts/missing.R",
            "R \"-fscripts/rw.R\"",
            "Rscript -f scripts/missing.R",
            "Rscript --file=scripts/missing.R",
            "Rscript -fscripts/missing.R",
        ];
        for declared in unchanged {
            let rendered = render_script_with_root(declared, "/wf");
            assert_eq!(rendered, declared, "{declared:?} must stay verbatim");
            assert!(
                !rendered.contains("/wf/"),
                "inline code must not receive the workflow root: {rendered}"
            );
        }
    }

    #[test]
    fn script_names_matching_interpreters_anchor_as_bare_paths() {
        // Must-fix review #1623: workflow-shipped scripts named R/env/bash/
        // Rscript are bare script paths, not interpreter prefixes.
        for (declared, expected) in [
            ("scripts/R --out out.txt", "/wf/scripts/R --out out.txt"),
            ("scripts/R results/out.txt", "/wf/scripts/R results/out.txt"),
            ("scripts/env --flag", "/wf/scripts/env --flag"),
            ("scripts/bash", "/wf/scripts/bash"),
            ("scripts/Rscript", "/wf/scripts/Rscript"),
            (
                "/Users/me/wf/scripts/R --in /Users/me/data/input.txt",
                "/Users/me/wf/scripts/R --in /Users/me/data/input.txt",
            ),
        ] {
            assert_eq!(
                render_script_with_root(declared, "/wf"),
                expected,
                "{declared}"
            );
        }
    }

    #[test]
    fn quoted_literal_script_paths_with_guard_characters_anchor_as_one_word() {
        // Secondary review #1623: quoted literal punctuation is not a dynamic
        // shell expression; it is anchored as one shell word.
        for (declared, expected) in [
            (
                "python3 \"scripts/a(1).py\"",
                "python3 '/wf/scripts/a(1).py'",
            ),
            (
                "\"scripts/a(1).py\" --x",
                "python '/wf/scripts/a(1).py' --x",
            ),
            ("python3 \"scripts/a=b.py\"", "python3 '/wf/scripts/a=b.py'"),
            (
                "python3 \"$PWD/scripts/x.py\"",
                "python3 \"$PWD/scripts/x.py\"",
            ),
        ] {
            assert_eq!(render_script_with_root(declared, "/wf"), expected);
        }
    }

    #[test]
    fn interpreter_led_script_renders_on_the_cluster_command_path() {
        // Cluster job scripts go through the same builder with no workflow
        // root (the job cwd is the staged workdir); the declaration must stay
        // intact, and an explicit override must replace the declared token
        // instead of prepending a second interpreter.
        let limits = crate::scheduler::ResourceLimits {
            threads: 2,
            memory_mb: 4096,
        };
        let rule = Rule {
            name: "cluster_script".to_string(),
            script: Some("python scripts/gen.py --x".to_string()),
            pre_exec: Some("echo pre".to_string()),
            ..Default::default()
        };
        let token = new_pre_exec_token("test");
        let rendered = build_execution_command_with_pre_exec(
            &rule,
            &HashMap::new(),
            &HashMap::new(),
            limits,
            "cluster_script",
            &token,
        )
        .unwrap_or_else(|e| panic!("cluster script renders: {e}"))
        .expect("script rule renders a command");
        assert!(
            rendered.contains("python scripts/gen.py --x")
                && !rendered.contains("/python scripts/gen.py")
                && !rendered.contains("python3 scripts/gen.py"),
            "cluster command must keep the interpreter-led declaration: {rendered}"
        );
        assert!(rendered.contains("( echo pre )"), "{rendered}");

        let mut overridden = rule;
        overridden.interpreter = Some("python3.11".to_string());
        let rendered = build_execution_command_with_pre_exec(
            &overridden,
            &HashMap::new(),
            &HashMap::new(),
            limits,
            "cluster_script",
            &token,
        )
        .unwrap_or_else(|e| panic!("cluster script override renders: {e}"))
        .expect("script rule renders a command");
        assert!(
            rendered.contains("python3.11 scripts/gen.py --x"),
            "override must replace the declared interpreter token: {rendered}"
        );
    }

    // --- env_setup_hint classification (real stderr shapes from live runs) ---

    #[test]
    fn hint_link_stage_failure_beats_resolver_clobber_noise() {
        // Real shape: bioconductor-genomeinfodbdata post-link curl failure
        // wrapped in ClobberError "path collision" noise whose pip paths
        // contain "solver" as a substring of "resolver". Must classify as a
        // link-stage failure, NOT a dependency solver conflict.
        let stderr = r#"ClobberError: The package 'conda-forge/noarch::sysroot_linux-64-2.34-h087de78_3' cannot be installed due to a
path collision for 'lib/python3.14/site-packages/pip/_internal/resolver.cpython-314.pyc'.

ERROR conda.core.link:_execute(1033): An error occurred while installing package 'bioconda::bioconductor-genomeinfodbdata-1.2.9-r42hdfd78af_0'.

LinkError: post-link script failed for package bioconda::bioconductor-genomeinfodbdata-1.2.9-r42hdfd78af_0
location of failed script: /opt/conda/envs/amp/bin/.bioconductor-genomeinfodbdata-post-link.sh
==> script output <==
stderr: + curl -L file:///tmp/relay/GenomeInfoDbData_1.2.9.tar.gz
curl: (37) Could not open file /tmp/relay/GenomeInfoDbData_1.2.9.tar.gz
"#;
        for kind in ["mamba", "conda"] {
            let hint = LocalExecutor::env_setup_hint(kind, stderr).unwrap();
            assert!(
                hint.contains("post-link/pre-link script failed"),
                "{kind}: got {hint}"
            );
            assert!(
                !hint.contains("dependency solver conflict"),
                "{kind}: solver hint leaked: {hint}"
            );
        }
    }

    #[test]
    fn hint_clean_post_link_failure_without_noise() {
        // Clean repro: post-link LinkError with zero ClobberError/solver
        // keywords — previously fell through to no hint at all.
        let stderr = "ERROR conda.core.link:_execute(1033): An error occurred while installing package 'bioconda::bioconductor-genomeinfodbdata-1.2.9-r42hdfd78af_0'.\n\nLinkError: post-link script failed for package bioconda::bioconductor-genomeinfodbdata-1.2.9-r42hdfd78af_0\ncurl: (37) Could not open file\n";
        for kind in ["mamba", "conda"] {
            let hint = LocalExecutor::env_setup_hint(kind, stderr).unwrap();
            assert!(
                hint.contains("data-download or script failure"),
                "{kind}: got {hint}"
            );
        }
    }

    #[test]
    fn hint_true_solver_conflict_still_fires() {
        // Real LibMambaUnsatisfiableError (bcftools vs curl pin clash):
        // the solver hint must keep firing.
        let stderr = "LibMambaUnsatisfiableError: Encountered problems while solving:\n  - package bcftools-1.22-h3a4d415_0 requires htslib >=1.22,<1.25.0a0, but none of the providers can be installed\n\nCould not solve for environment specs\n└─ curl =7.86.0 * is not installable because there are no viable options\n   └─ libcurl ==7.86.0 h7bff187_0, which conflicts with any installable versions previously reported.\n";
        for kind in ["mamba", "conda"] {
            let hint = LocalExecutor::env_setup_hint(kind, stderr).unwrap();
            assert!(
                hint.contains("dependency solver conflict"),
                "{kind}: got {hint}"
            );
        }
    }

    #[test]
    fn hint_resolver_word_alone_does_not_trigger_solver_hint() {
        // "resolver" (pip internals) alone must not read as a solver error.
        let stderr = "path collision for 'lib/python3.14/site-packages/pip/_internal/resolver.cpython-314.pyc'.\n";
        for kind in ["mamba", "conda"] {
            assert!(LocalExecutor::env_setup_hint(kind, stderr).is_none());
        }
    }

    #[test]
    fn hint_pixi_stale_lock_404_fires_fallback_hint() {
        // Live pixi 0.84.1 stderr: lock pinned a python build that vanished
        // from conda-forge. Must classify as stale-lock, not leave hintless.
        let stderr = r#"
 WARN Encountered 1 warning while parsing the manifest:
  ⚠ The `project` field is deprecated. Use `workspace` instead.
   ╭─[/tmp/oxo-resolve2/pixi.toml:1:1]
 1 │ ╭─▶ [project]
 2 │ │   name = "probe"
 3 │ │   channels = ["conda-forge"]
 4 │ ├─▶ platforms = ["osx-arm64"]
   · ╰──── replace this with 'workspace'
 5 │
   ╰────

Error:   × failed to fetch python-3.12.16-hDEADBEEF_0_cpython.conda
  ├─▶ failed to interact with the package cache layer.
  ╰─▶ HTTP status client error (404 Not Found) for url (https://
      conda.anaconda.org/conda-forge/osx-arm64/python-3.12.16-
      hDEADBEEF_0_cpython.conda)
"#;
        let hint = LocalExecutor::env_setup_hint("pixi", stderr).unwrap();
        assert!(
            hint.contains("stale lock"),
            "pixi 404 stderr must produce the stale-lock hint: {hint}"
        );
    }

    #[test]
    fn hint_pixi_solver_conflict_does_not_fire_stale_lock_hint() {
        // Deterministic manifest conflict: the fallback cannot fix it, so
        // the stale-lock hint must stay silent.
        let stderr = "Error:   × failed to solve requirements\n  \
                      ├─▶ No candidates were found for python-3.13\n";
        assert!(LocalExecutor::env_setup_hint("pixi", stderr).is_none());
    }

    #[test]
    fn hint_pixi_deprecation_warning_alone_is_hintless() {
        let stderr = " WARN Encountered 1 warning while parsing the manifest:\n  \
                      ⚠ The `project` field is deprecated. Use `workspace` instead.\n";
        assert!(LocalExecutor::env_setup_hint("pixi", stderr).is_none());
    }

    #[test]
    fn hint_docker_daemon_pull_failure_fires_pull_hint() {
        // tx-ubuntu live shape when Docker Hub is unreachable: the daemon
        // error never repeats the word "pull", so the old pull+error gate
        // left the pull hint unreachable even after stderr was captured.
        let stderr = "Error response from daemon: Get \"https://registry-1.docker.io/v2/\": \
                      context deadline exceeded (Client.Timeout exceeded while awaiting headers)\n";
        let hint = LocalExecutor::env_setup_hint("docker", stderr).unwrap();
        assert!(hint.contains("Docker image pull failed"), "got {hint}");
        // A wrong tag / missing manifest is a pull failure too.
        let hint = LocalExecutor::env_setup_hint(
            "docker",
            "Error response from daemon: manifest unknown: manifest unknown\n",
        )
        .unwrap();
        assert!(hint.contains("Docker image pull failed"), "got {hint}");
    }

    /// A dead/unreachable Docker daemon is not a missing binary. Its stderr
    /// contains `no such file or directory`, which used to match the
    /// not-installed arm first and print "Docker is not installed" for a
    /// perfectly installed Docker (review wave 3 LOW-1). Both live client
    /// shapes must classify as a daemon failure; a genuinely missing binary
    /// keeps the install hint.
    #[test]
    fn hint_dead_docker_daemon_is_not_misread_as_missing_binary() {
        // Shape 1: docker CLI with a DOCKER_HOST pointing at a dead socket.
        let cli = "Cannot connect to the Docker daemon at unix:///tmp/dead-docker.sock. \
                   Is the docker daemon running?";
        let hint = LocalExecutor::env_setup_hint("docker", cli).unwrap();
        assert!(hint.contains("daemon"), "{hint}");
        assert!(
            !hint.contains("not installed"),
            "daemon failure must not claim Docker is missing: {hint}"
        );

        // Shape 2: API-level connect error (also contains "no such file or
        // directory", the substring the old arm keyed on).
        let api = "failed to connect to the docker API at unix:///tmp/dead-docker.sock; \
                   check if the path is correct and if the daemon is running: dial unix \
                   /tmp/dead-docker.sock: connect: no such file or directory";
        let hint = LocalExecutor::env_setup_hint("docker", api).unwrap();
        assert!(hint.contains("daemon"), "{hint}");
        assert!(
            !hint.contains("not installed"),
            "daemon failure must not claim Docker is missing: {hint}"
        );

        // A truly absent binary keeps the install hint.
        for stderr in [
            "zsh: command not found: docker",
            "No such file or directory (os error 2)",
        ] {
            let hint = LocalExecutor::env_setup_hint("docker", stderr).unwrap();
            assert!(
                hint.contains("not installed"),
                "missing binary must keep the install hint for {stderr:?}: {hint}"
            );
        }
    }

    /// Issue #1890: a fresh Anaconda conda (26.1+) refuses to create an
    /// environment until the default channels' Terms of Service are
    /// accepted. The hint must show both accept commands and the
    /// Miniforge3/conda-forge alternative, and explain why it happened.
    #[test]
    fn hint_conda_tos_failure_yields_accept_commands_hint() {
        // Real captured stderr (conda 26.1.1, isolated HOME, 2026-12-30) from
        // `conda env create -n qc-5562b777 -f 'envs/qc.yaml'` with a
        // conda-forge-only YAML; conda prints the block twice.
        let stderr = r#"CondaToSNonInteractiveError: Terms of Service have not been accepted for the following channels. Please accept or remove them before proceeding:
    - https://repo.anaconda.com/pkgs/main
    - https://repo.anaconda.com/pkgs/r

To accept these channels' Terms of Service, run the following commands:
    conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/main
    conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/r

For information on safely removing channels from your conda configuration,
please see the official documentation:

    https://www.anaconda.com/docs/tools/working-with-conda/channels
"#;
        for kind in ["mamba", "conda"] {
            let hint = LocalExecutor::env_setup_hint(kind, stderr)
                .unwrap_or_else(|| panic!("{kind}: ToS stderr must yield a hint"));
            assert!(
                hint.contains(
                    "conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/main"
                ),
                "{kind}: missing pkgs/main accept command: {hint}"
            );
            assert!(
                hint.contains(
                    "conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/r"
                ),
                "{kind}: missing pkgs/r accept command: {hint}"
            );
            assert!(
                hint.contains("Miniforge3") && hint.contains("conda-forge"),
                "{kind}: missing Miniforge/conda-forge alternative: {hint}"
            );
            assert!(
                hint.contains("Terms of Service") && hint.contains("conda env create -f"),
                "{kind}: missing explanation of why it happened: {hint}"
            );
            assert!(
                !hint.contains("dependency solver conflict")
                    && !hint.contains("post-link/pre-link script failed"),
                "{kind}: ToS hint must not leak solver/link-stage noise: {hint}"
            );
        }
    }

    /// The ToS class must win over link-stage/solver noise in the same
    /// stderr — a solver-style hint would misdirect the user to relax pins
    /// when the real fix is accepting the ToS (or using Miniforge3).
    #[test]
    fn hint_conda_tos_beats_solver_and_link_stage_noise() {
        let noisy = "CondaToSNonInteractiveError: Terms of Service have not been accepted for the \
                     following channels.\n\
                     LibMambaUnsatisfiableError: Encountered problems while solving:\n\
                     Could not solve for environment specs\n\
                     ClobberError: path collision for 'lib/python3.14/site-packages/pip/_internal/resolver.cpython-314.pyc'\n\
                     conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/main\n";
        for kind in ["mamba", "conda"] {
            let hint = LocalExecutor::env_setup_hint(kind, noisy).unwrap();
            assert!(
                hint.contains("conda tos accept"),
                "{kind}: ToS must win: {hint}"
            );
            assert!(
                !hint.contains("dependency solver conflict"),
                "{kind}: solver hint must not displace ToS: {hint}"
            );
            assert!(
                !hint.contains("post-link/pre-link script failed"),
                "{kind}: link-stage hint must not displace ToS: {hint}"
            );
        }
    }

    /// Each ToS signal matches on its own: the exception name, the sentence,
    /// and a bare `conda tos` mention.
    #[test]
    fn hint_conda_tos_matches_each_signal() {
        for stderr in [
            "CondaToSNonInteractiveError: something went wrong\n",
            "Terms of Service have not been accepted for the following channels\n",
            "Run `conda tos accept` first\n",
        ] {
            for kind in ["mamba", "conda"] {
                let hint = LocalExecutor::env_setup_hint(kind, stderr)
                    .unwrap_or_else(|| panic!("{kind}: {stderr:?} must yield the ToS hint"));
                assert!(
                    hint.contains(
                        "conda tos accept --override-channels --channel https://repo.anaconda.com/pkgs/main"
                    ),
                    "{kind}: {hint}"
                );
            }
        }
    }

    /// A YAML `env create` failure that does not mention ToS keeps its
    /// existing classification (the new arm must not swallow solver
    /// failures).
    #[test]
    fn hint_yaml_solver_failure_without_tos_stays_solver_hint() {
        let stderr = "CondaValueError: Malformed version string 'x': invalid character(s)\n\
                      PackagesNotFoundError: The following packages are not available from current channels:\n\
                      - foo\n";
        for kind in ["mamba", "conda"] {
            let hint = LocalExecutor::env_setup_hint(kind, stderr).unwrap();
            assert!(
                hint.contains("dependency solver conflict"),
                "{kind}: non-ToS failure must keep the solver hint: {hint}"
            );
        }
    }

    #[test]
    fn hint_existing_arms_unchanged() {
        let cases: [(&str, &str, &str); 5] = [
            (
                "conda",
                "zsh: command not found: conda",
                "conda is not installed",
            ),
            (
                "mamba",
                "CondaError: prefix already exists: /tmp/env-abc",
                "already exists",
            ),
            (
                "conda",
                "EnvironmentFileNotFound: '/wf/envs/x.yaml' file not found",
                "YAML file not found",
            ),
            (
                "mamba",
                "mkdir /wf/.oxo-flow/env: permission denied",
                "permission denied",
            ),
            (
                "pixi",
                "zsh: command not found: pixi",
                "pixi is not installed",
            ),
        ];
        for (kind, stderr, expect) in cases {
            let hint = LocalExecutor::env_setup_hint(kind, stderr).unwrap();
            assert!(hint.contains(expect), "{kind}: {hint} lacks {expect}");
        }
    }

    /// L2: the engine's own container wrapper contains `$(id -u)` and the
    /// bash shim's `>/dev/null`; scanning the WRAPPED command flagged both on
    /// every docker rule. The warning scan now reads the user command only.
    #[test]
    fn docker_wrapper_idioms_are_not_user_shell_warnings() {
        let ex = executor_with(4, 2048);
        let rule = docker_rule("1G");
        let user_cmd = "echo hello > out.txt";
        let wrapped = ex.resolve_command(user_cmd, user_cmd, &rule, None).unwrap();
        let wrapper_hits = user_command_warnings(&wrapped);
        assert!(
            wrapper_hits
                .iter()
                .any(|(pattern, _)| pattern == "Command substitution detected"),
            "the engine wrapper itself is the noise source: {wrapper_hits:?}"
        );
        assert!(
            wrapper_hits
                .iter()
                .any(|(pattern, _)| pattern == "Redirect to /dev/ detected"),
            "the engine wrapper itself is the noise source: {wrapper_hits:?}"
        );
        assert!(
            user_command_warnings(user_cmd).is_empty(),
            "a clean user command must not inherit wrapper warnings"
        );
    }

    #[test]
    fn user_command_warnings_still_flag_user_idioms() {
        for (user_cmd, expected) in [
            ("echo $(whoami) > out.txt", "Command substitution detected"),
            ("echo hi >/dev/null", "Redirect to /dev/ detected"),
        ] {
            let hits = user_command_warnings(user_cmd);
            assert!(
                hits.iter().any(|(pattern, _)| pattern == expected),
                "{user_cmd}: {hits:?}"
            );
        }
    }

    #[test]
    fn resolve_command_wraps_with_numactl_when_numa_pin_enabled() {
        let ex = LocalExecutor::new(ExecutorConfig::default());
        let rule = Rule {
            name: "align".to_string(),
            resources: crate::rule::Resources {
                numa_pin: true,
                numa_node: Some(2),
                ..Default::default()
            },
            ..Default::default()
        };
        let wrapped = ex
            .resolve_command("echo hello", "echo hello", &rule, None)
            .unwrap();
        assert_eq!(wrapped, "numactl --cpunodebind=2 --membind=2 -- echo hello");
    }

    #[test]
    fn scratch_dir_routes_to_storage_tier_when_configured() {
        let tmp = tempfile::tempdir().unwrap();
        let nvme_scratch = tmp.path().join("local_nvme");
        std::fs::create_dir_all(&nvme_scratch).unwrap();

        let ladder = crate::hardware::StorageTierLadder::new(
            None::<std::path::PathBuf>,
            Some(nvme_scratch.clone()),
            None::<std::path::PathBuf>,
        );

        let ex = LocalExecutor::new(ExecutorConfig {
            storage_tiers: Some(ladder),
            ..Default::default()
        });

        let rule = Rule {
            name: "heavy_sort".to_string(),
            scratch: true,
            // Sized below any host's free disk: the tier must be selected on
            // free-space grounds alone, not on the machine's capacity.
            resources: crate::rule::Resources {
                disk: Some("64M".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };

        let scratch = ex.scratch_dir_for(&rule);
        assert!(
            scratch.starts_with(&nvme_scratch),
            "expected scratch under nvme: {scratch:?}"
        );
    }

    /// Builds a manifest dir with a committed lock and returns an
    /// ExecutorConfig anchored so the fallback's relative-lock resolution
    /// (workdir + manifest dir) lands on it.
    fn recovery_env(
        tmp: &tempfile::TempDir,
        lock_bytes: &str,
    ) -> (ExecutorConfig, crate::rule::EnvironmentSpec) {
        let manifest_dir = tmp.path().join("wf/pixi");
        std::fs::create_dir_all(&manifest_dir).unwrap();
        std::fs::write(
            manifest_dir.join("pixi.toml"),
            "[workspace]\nname = \"probe\"\n",
        )
        .unwrap();
        std::fs::write(manifest_dir.join("pixi.lock"), lock_bytes).unwrap();
        let env_spec = crate::rule::EnvironmentSpec {
            pixi: Some("wf/pixi/pixi.toml".to_string()),
            ..Default::default()
        };
        let config = ExecutorConfig {
            workdir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        (config, env_spec)
    }

    fn recovery_rule() -> Rule {
        Rule {
            name: "quantify".to_string(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn stale_lock_recovery_rewrites_and_restores() {
        let tmp = tempfile::tempdir().unwrap();
        let old_lock = "- conda: https://conda.anaconda.org/conda-forge/osx-arm64/python-3.12.16-hDEADBEEF_0_cpython.conda\n";
        let (config, env_spec) = recovery_env(&tmp, old_lock);
        let ex = LocalExecutor::new(config);
        let rule = recovery_rule();

        let fresh_lock = "- conda: https://conda.anaconda.org/conda-forge/osx-arm64/python-3.13.7-hNEW_0_cpython.conda\n";
        // Fake "re-solve": the setup command's manifest dir currently holds a
        // committed pixi.lock — remove it and write the fresh lock, exactly
        // what a real re-solve run does after the executor deletes the lock.
        // The trailing newline is added by the shell printf, so the side-car
        // content ends with one too.
        let reinstall_script = format!(
            "rm -f {0}/pixi.lock && printf '%s\\n' '{1}' > {0}/pixi.lock",
            tmp.path().join("wf/pixi").display(),
            fresh_lock.trim_end_matches('\n')
        );

        let key = ex.env_resolver.cache_key(&env_spec);
        let recovered = ex
            .try_pixi_stale_lock_recovery(
                &rule,
                &env_spec,
                &key,
                &format!("echo would-install; {reinstall_script}"),
                &stale_404_stderr(),
                Some(crate::executor::env_store::StoreKind::Pixi),
                Some(tmp.path()),
            )
            .await;
        assert!(recovered, "stale-lock 404 must trigger recovery");

        // Committed lock restored byte-identical…
        let restored = std::fs::read_to_string(tmp.path().join("wf/pixi/pixi.lock")).unwrap();
        assert_eq!(restored, old_lock);
        // …fresh solution parked in the side-car…
        let side_car = std::fs::read_to_string(tmp.path().join("wf/pixi/pixi.lock.new")).unwrap();
        assert_eq!(side_car, fresh_lock);
        // …and the cache entry marked ready.
        assert!(ex.env_resolver.cache_is_ready(&key).await);
    }

    #[tokio::test]
    async fn stale_lock_recovery_sets_checkpoint_disclosure() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, env_spec) = recovery_env(&tmp, "old\n");
        let ck = Arc::new(Mutex::new(
            crate::executor::checkpoint::CheckpointState::new(),
        ));
        let config = ExecutorConfig {
            checkpoint: Some(ck.clone()),
            ..config
        };
        let ex = LocalExecutor::new(config);
        let rule = recovery_rule();
        let key = ex.env_resolver.cache_key(&env_spec);

        let ok = ex
            .try_pixi_stale_lock_recovery(
                &rule,
                &env_spec,
                &key,
                &format!(
                    "printf '%s' 'fresh lock content' > {}/pixi.lock",
                    tmp.path().join("wf/pixi").display()
                ),
                &stale_404_stderr(),
                None,
                None,
            )
            .await;
        assert!(ok);
        assert!(
            ck.lock().await.env_repro_degraded,
            "checkpoint disclosure must flip after a successful re-solve"
        );
    }

    #[tokio::test]
    async fn stale_lock_recovery_strict_envs_skips_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, env_spec) = recovery_env(&tmp, "old\n");
        let config = ExecutorConfig {
            strict_envs: true,
            ..config
        };
        let ex = LocalExecutor::new(config);
        let rule = recovery_rule();
        let key = ex.env_resolver.cache_key(&env_spec);

        let recovered = ex
            .try_pixi_stale_lock_recovery(
                &rule,
                &env_spec,
                &key,
                "true",
                &stale_404_stderr(),
                None,
                None,
            )
            .await;
        assert!(!recovered, "--strict-envs must keep the hard failure");

        // Committed lock untouched, no side-car.
        assert!(tmp.path().join("wf/pixi/pixi.lock").is_file());
        assert!(!tmp.path().join("wf/pixi/pixi.lock.new").exists());
    }

    #[tokio::test]
    async fn stale_lock_recovery_ignores_solver_conflict_stderr() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, env_spec) = recovery_env(&tmp, "old\n");
        let ex = LocalExecutor::new(config);
        let rule = recovery_rule();

        let recovered = ex
            .try_pixi_stale_lock_recovery(
                &rule,
                &env_spec,
                &key_of(&ex, &env_spec),
                "true",
                "Error:   × failed to solve requirements\n  ├─▶ No candidates were found for python-3.13\n",
                None,
                None,
            )
            .await;
        assert!(
            !recovered,
            "deterministic solver conflict must not re-solve"
        );
        assert!(tmp.path().join("wf/pixi/pixi.lock").is_file());
        assert!(!tmp.path().join("wf/pixi/pixi.lock.new").exists());
    }

    #[tokio::test]
    async fn stale_lock_recovery_needs_committed_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest_dir = tmp.path().join("wf/pixi");
        std::fs::create_dir_all(&manifest_dir).unwrap();
        std::fs::write(
            manifest_dir.join("pixi.toml"),
            "[workspace]\nname = \"probe\"\n",
        )
        .unwrap();
        let config = ExecutorConfig {
            workdir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        let ex = LocalExecutor::new(config);
        let env_spec = crate::rule::EnvironmentSpec {
            pixi: Some("wf/pixi/pixi.toml".to_string()),
            ..Default::default()
        };
        let rule = recovery_rule();

        let recovered = ex
            .try_pixi_stale_lock_recovery(
                &rule,
                &env_spec,
                &key_of(&ex, &env_spec),
                "true",
                &stale_404_stderr(),
                None,
                None,
            )
            .await;
        assert!(
            !recovered,
            "no committed pixi.lock — nothing to fall back from"
        );
    }

    #[tokio::test]
    async fn stale_lock_recovery_failed_resolve_falls_through() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, env_spec) = recovery_env(&tmp, "old\n");
        let ex = LocalExecutor::new(config);
        let rule = recovery_rule();

        // Re-solve command fails: original setup error must surface (the
        // caller returns false → the outer arm reports the root cause).
        let recovered = ex
            .try_pixi_stale_lock_recovery(
                &rule,
                &env_spec,
                &key_of(&ex, &env_spec),
                "exit 42",
                &stale_404_stderr(),
                None,
                None,
            )
            .await;
        assert!(!recovered, "a failed re-solve must not report success");
        // The committed lock must still be back in place.
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("wf/pixi/pixi.lock")).unwrap(),
            "old\n"
        );
    }

    #[tokio::test]
    async fn stale_lock_recovery_wraps_followup_rules_as_is() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, env_spec) = recovery_env(&tmp, "old lock bytes\n");
        let ex = LocalExecutor::new(config);
        let rule = recovery_rule();

        let recovered = ex
            .try_pixi_stale_lock_recovery(
                &rule,
                &env_spec,
                &key_of(&ex, &env_spec),
                &format!(
                    "printf '%s' 'fresh lock content' > {}/pixi.lock",
                    tmp.path().join("wf/pixi").display()
                ),
                &stale_404_stderr(),
                None,
                None,
            )
            .await;
        assert!(recovered);

        // Rule execution must now wrap with `--as-is`: the committed lock
        // was restored byte-identical, so the default wrap would re-validate
        // it and fail on the vanished upstream build.
        let wrapped = ex
            .env_resolver
            .wrap_command("python main.py", &env_spec, None, std::path::Path::new("."))
            .unwrap();
        assert_eq!(
            wrapped,
            "pixi run --as-is --manifest-path wf/pixi/pixi.toml bash -c 'python main.py'"
        );
    }

    #[tokio::test]
    async fn degraded_env_rerun_still_discloses_reproducibility() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, env_spec) = recovery_env(&tmp, "old lock bytes\n");
        let cache_dir = tmp.path().join("shared-cache");
        let ex = LocalExecutor::new(ExecutorConfig {
            cache_dir: Some(cache_dir.clone()),
            ..config
        });
        let rule = Rule {
            environment: env_spec.clone(),
            ..recovery_rule()
        };

        // Run 1: recovery succeeds and persists the degraded marker.
        let recovered = ex
            .try_pixi_stale_lock_recovery(
                &rule,
                &env_spec,
                &key_of(&ex, &env_spec),
                &format!(
                    "printf '%s' 'fresh lock content' > {}/pixi.lock",
                    tmp.path().join("wf/pixi").display()
                ),
                &stale_404_stderr(),
                None,
                None,
            )
            .await;
        assert!(recovered);

        // Run 2: fresh executor, fresh checkpoint, same cache dir. The env
        // is cache-ready (in-tree state Fine), so setup is skipped — but
        // the persisted degraded marker must still flip the disclosure.
        let ck = Arc::new(Mutex::new(
            crate::executor::checkpoint::CheckpointState::new(),
        ));
        let ex2 = LocalExecutor::new(ExecutorConfig {
            workdir: tmp.path().to_path_buf(),
            cache_dir: Some(cache_dir),
            checkpoint: Some(ck.clone()),
            ..Default::default()
        });
        ex2.ensure_environment_ready(&rule).await.unwrap();
        assert!(
            ck.lock().await.env_repro_degraded,
            "a later run proceeding on the degraded environment must disclose it again"
        );
    }

    #[tokio::test]
    async fn stale_lock_recovery_rewraps_command_for_same_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (config, env_spec) = recovery_env(&tmp, "old lock bytes\n");
        let ex = LocalExecutor::new(config);
        let rule = Rule {
            environment: env_spec.clone(),
            ..recovery_rule()
        };

        // Live-caught ordering bug (run 1 of the E2E rig): the execution
        // command is wrapped ~200 lines BEFORE ensure_environment_ready, so
        // the pre-setup wrap cannot see the degraded marker that recovery
        // sets at setup time — it carries the plain `pixi run`.
        let wrapped = ex
            .resolve_command("python main.py", "python main.py", &rule, None)
            .unwrap();
        assert_eq!(
            wrapped,
            "pixi run --manifest-path wf/pixi/pixi.toml bash -c 'python main.py'"
        );

        // Recovery fires at setup time and marks the environment degraded.
        let recovered = ex
            .try_pixi_stale_lock_recovery(
                &rule,
                &env_spec,
                &key_of(&ex, &env_spec),
                &format!(
                    "printf '%s' 'fresh lock content' > {}/pixi.lock",
                    tmp.path().join("wf/pixi").display()
                ),
                &stale_404_stderr(),
                None,
                None,
            )
            .await;
        assert!(recovered);

        // The post-setup re-wrap must hand the executor the `--as-is`
        // variant — without it the rule fails with the same 404, because
        // the pre-setup wrap re-validates the restored committed lock.
        let refreshed = ex
            .rewrap_if_pixi_degraded("python main.py", "python main.py", &rule, None)
            .unwrap();
        let refreshed = refreshed.expect("a degraded environment must trigger a re-wrap");
        assert_eq!(
            refreshed,
            "pixi run --as-is --manifest-path wf/pixi/pixi.toml bash -c 'python main.py'"
        );

        // A rule whose environment is not degraded keeps its command.
        let plain_rule = recovery_rule();
        assert!(
            ex.rewrap_if_pixi_degraded("echo hi", "echo hi", &plain_rule, None)
                .unwrap()
                .is_none()
        );
    }

    /// The live pixi 404 stderr fixture (shared with the pure-logic tests in
    /// the fallback module) reduced to the essentials for orchestration tests.
    fn stale_404_stderr() -> String {
        "Error:   × failed to fetch python-3.12.16-hDEADBEEF_0_cpython.conda\n  \
         ╰─▶ HTTP status client error (404 Not Found) for url (https://conda.anaconda.org/conda-forge/noarch/python-3.12.16-hDEADBEEF_0_cpython.conda)\n"
            .to_string()
    }

    /// Cache key helper: mirrors the production keying so the lock-derived
    /// spec content stays part of the key in these tests too.
    fn key_of(ex: &LocalExecutor, env_spec: &crate::rule::EnvironmentSpec) -> String {
        ex.env_resolver.cache_key(env_spec)
    }

    /// H2: the env-setup child used to INHERIT the terminal streams, so the
    /// bounded collector saw nothing and every failure surfaced as the empty
    /// `setup failed: ` — while the real cause reached only the terminal,
    /// never the error, the checkpoint's `stderr_tail`, or `env_setup_hint`.
    /// Force a fast, network-free venv failure (the venv target's parent is
    /// a regular file) and require the captured stderr in the message.
    #[tokio::test]
    async fn setup_failure_message_carries_captured_stderr() {
        let tmp = tempfile::tempdir().unwrap();
        let blocker = tmp.path().join("blocker");
        std::fs::write(&blocker, b"not a directory").unwrap();
        let env_spec = crate::rule::EnvironmentSpec {
            venv: Some(blocker.join("venv").to_string_lossy().into_owned()),
            venv_requirements: Some(
                tmp.path()
                    .join("missing-requirements.txt")
                    .to_string_lossy()
                    .into_owned(),
            ),
            ..Default::default()
        };
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: tmp.path().to_path_buf(),
            cache_dir: Some(tmp.path().join("cache")),
            ..Default::default()
        });
        let rule = Rule {
            name: "venv-setup-failure".to_string(),
            environment: env_spec,
            ..Default::default()
        };
        let err = ex
            .ensure_environment_ready(&rule)
            .await
            .expect_err("venv creation under a regular file must fail");
        let OxoFlowError::Environment { kind, message } = err else {
            panic!("expected an Environment error, got {err:?}");
        };
        assert_eq!(kind, "venv");
        let cause = message
            .strip_prefix("setup failed: ")
            .unwrap_or_else(|| panic!("unexpected setup error shape: {message:?}"));
        assert!(
            !cause.trim().is_empty(),
            "the captured setup stderr must reach the error message (H2): {message:?}"
        );
    }

    // issue #1346: `[resource_groups.gpu] wait = "fail"` must fail the rule
    // immediately when the group is momentarily busy, instead of parking in
    // the wait loop. The requirement (1) fits the declared capacity (2), so
    // this is contention, not an impossible request.
    #[tokio::test]
    async fn check_resources_fail_policy_errors_fast_when_group_busy() {
        let config = ExecutorConfig {
            resource_groups: HashMap::from([("gpu".to_string(), 2)]),
            resource_group_wait: HashMap::from([("gpu".to_string(), WaitPolicy::Fail)]),
            ..Default::default()
        };
        let ex = LocalExecutor::new(config);
        // Occupy the whole group so nothing is free right now.
        let holder = Rule {
            name: "holder".to_string(),
            resources: Resources {
                groups: HashMap::from([("gpu".to_string(), 2)]),
                ..Default::default()
            },
            ..Default::default()
        };
        {
            let mut pool = ex.resource_pool.lock().await;
            pool.reserve(&holder, ex.system_threads, ex.system_memory_mb);
        }
        let rule = Rule {
            name: "gpu_job".to_string(),
            resources: Resources {
                groups: HashMap::from([("gpu".to_string(), 1)]),
                ..Default::default()
            },
            ..Default::default()
        };
        // Bound the call: with the fail policy honored it returns at once; a
        // neutered gate would instead park in the wait loop, and the timeout
        // turns that regression into a clean assertion failure rather than a
        // hung test.
        let err =
            tokio::time::timeout(std::time::Duration::from_secs(2), ex.check_resources(&rule))
                .await
                .expect("fail policy must resolve immediately, not park")
                .unwrap_err();
        match err {
            OxoFlowError::ResourceGroupBusy {
                group,
                required,
                available,
                ..
            } => {
                assert_eq!(group, "gpu");
                assert_eq!(required, 1);
                assert_eq!(available, 0);
            }
            other => panic!("expected ResourceGroupBusy, got {other}"),
        }
    }

    // Control for issue #1346: with NO wait policy declared, the default
    // (`queue`) must keep the historical block-until-free behavior — the rule
    // parks rather than erroring. A short timeout proves it is still waiting
    // instead of returning the fail-policy error.
    #[tokio::test]
    async fn check_resources_queue_policy_waits_instead_of_failing() {
        let config = ExecutorConfig {
            resource_groups: HashMap::from([("gpu".to_string(), 2)]),
            ..Default::default()
        };
        let ex = LocalExecutor::new(config);
        let holder = Rule {
            name: "holder".to_string(),
            resources: Resources {
                groups: HashMap::from([("gpu".to_string(), 2)]),
                ..Default::default()
            },
            ..Default::default()
        };
        {
            let mut pool = ex.resource_pool.lock().await;
            pool.reserve(&holder, ex.system_threads, ex.system_memory_mb);
        }
        let rule = Rule {
            name: "gpu_job".to_string(),
            resources: Resources {
                groups: HashMap::from([("gpu".to_string(), 1)]),
                ..Default::default()
            },
            ..Default::default()
        };
        let outcome = tokio::time::timeout(
            std::time::Duration::from_millis(150),
            ex.check_resources(&rule),
        )
        .await;
        assert!(
            outcome.is_err(),
            "queue-policy rule must block on the busy group, not return early"
        );
    }

    #[tokio::test]
    async fn failed_pre_exec_does_not_fire_on_failure() {
        // Issue #1599 review finding: a pre_exec failure means the rule
        // never started — the local executor returns before the body and
        // does not fire the rule-level on_failure hook.
        let dir = tempfile::tempdir().expect("tempdir");
        let ex = LocalExecutor::new(ExecutorConfig {
            workdir: dir.path().to_path_buf(),
            ..Default::default()
        });
        let rule = Rule {
            name: "prefail".to_string(),
            output: vec!["out.txt".to_string()].into(),
            pre_exec: Some("exit 3".to_string()),
            on_failure: Some("touch on_failure.txt".to_string()),
            shell: Some("touch body.txt && printf hi > out.txt".to_string()),
            ..Default::default()
        };
        let err = ex
            .execute_rule(&rule, &HashMap::new())
            .await
            .expect_err("failed pre_exec must fail the rule");
        assert!(
            matches!(err, OxoFlowError::Execution { .. }),
            "expected a pre_exec Execution error, got {err:?}"
        );
        assert!(!dir.path().join("body.txt").exists());
        assert!(
            !dir.path().join("on_failure.txt").exists(),
            "on_failure must not fire when pre_exec fails before the rule starts"
        );
    }

    #[test]
    fn pre_exec_markers_suppress_on_failure_on_started_without_ok() {
        // Issue #1599 review finding: a hook can exit nonzero without
        // reaching an EXIT trap (`exec`, trap removal, a signal kill). The
        // guard writes `started` before the hook and `ok` only after it
        // succeeds, so settle suppresses `on_failure` iff started exists and
        // ok does not. Also verify a successful hook writes both markers.
        let limits = crate::scheduler::ResourceLimits {
            threads: 1,
            memory_mb: 0,
        };
        let run = |pre: &str, token: &str| {
            let dir = tempfile::tempdir().expect("tempdir");
            let rule = Rule {
                name: "multiline".to_string(),
                output: vec!["out.txt".to_string()].into(),
                pre_exec: Some(pre.to_string()),
                shell: Some("touch body.txt && printf hi > out.txt".to_string()),
                ..Default::default()
            };
            let cmd = build_execution_command_with_pre_exec(
                &rule,
                &HashMap::new(),
                &HashMap::new(),
                limits,
                "align-0",
                token,
            )
            .expect("command builds")
            .expect("command present");
            let cmd = crate::config::prepend_shell_prelude(&cmd, Some("set -euo pipefail"));
            let status = std::process::Command::new("bash")
                .arg("-c")
                .arg(&cmd)
                .current_dir(dir.path())
                .output()
                .expect("bash runs")
                .status;
            (status.success(), dir)
        };
        for (label, pre) in [
            ("exec", "exec /bin/false"),
            ("trap - EXIT; false", "trap - EXIT; false"),
        ] {
            let token = new_pre_exec_token("test");
            let (ok, dir) = run(pre, &token);
            assert!(!ok, "{label} must fail the job shell");
            let m = pre_exec_marker_paths(&token, "align-0");
            assert!(
                dir.path().join(&m.started).exists() && !dir.path().join(&m.ok).exists(),
                "{label}: expected started without ok at {}",
                m.started.display()
            );
        }
        let token = new_pre_exec_token("test");
        let (ok, dir) = run("true", &token);
        assert!(ok, "a passing hook must let the body run");
        let m = pre_exec_marker_paths(&token, "align-0");
        assert!(
            dir.path().join(&m.started).exists() && dir.path().join(&m.ok).exists(),
            "a passing hook must write both markers"
        );
        // Different tokens/keys must not share marker state.
        let other = pre_exec_marker_paths(&new_pre_exec_token("test"), "align-0");
        assert!(!dir.path().join(other.started).exists());
        assert!(
            !dir.path()
                .join(pre_exec_marker_paths(&token, "align-1").started)
                .exists()
        );
    }

    #[test]
    fn cluster_guard_preserves_errexit_in_multiline_pre_exec() {
        // Issue #1599 review finding: `(pre) || exit $?` disables errexit
        // inside a multiline hook (POSIX). The rendered cluster command must
        // preserve the prelude's `set -e`, abort on the failing hook, leave
        // the started marker without ok, and never run the body.
        let dir = tempfile::tempdir().expect("tempdir");
        let rule = Rule {
            name: "multiline".to_string(),
            output: vec!["out.txt".to_string()].into(),
            pre_exec: Some("echo start\nfalse\necho after_hook".to_string()),
            shell: Some("touch body.txt && printf hi > out.txt".to_string()),
            ..Default::default()
        };
        let token = new_pre_exec_token("test");
        let cmd = build_execution_command_with_pre_exec(
            &rule,
            &HashMap::new(),
            &HashMap::new(),
            crate::scheduler::ResourceLimits {
                threads: 1,
                memory_mb: 0,
            },
            "multiline",
            &token,
        )
        .expect("command builds")
        .expect("command present");
        let cmd = crate::config::prepend_shell_prelude(&cmd, Some("set -euo pipefail"));
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(&cmd)
            .current_dir(dir.path())
            .output()
            .expect("bash runs");
        assert!(
            !out.status.success(),
            "errexit in the prelude must abort the multiline pre_exec: stdout={} stderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !String::from_utf8_lossy(&out.stdout).contains("after_hook"),
            "set -e must stop the hook at the failing command: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(!dir.path().join("body.txt").exists());
        let markers = pre_exec_marker_paths(&token, "multiline");
        assert!(
            dir.path().join(&markers.started).exists(),
            "the guard must write the started marker at {}",
            markers.started.display()
        );
        assert!(
            !dir.path().join(&markers.ok).exists(),
            "a failing hook must not write the ok marker"
        );
    }

    /// Issue #1656: bootstrap verifies declared HPC modules through the host
    /// module system. An unresolvable module must fail before a ready report
    /// (no setup timer is started / consumed), and a persisted ready cache
    /// entry must not shortcut the check.
    #[cfg(unix)]
    #[tokio::test]
    async fn bootstrap_verifies_declared_modules_before_ready() {
        use std::os::unix::fs::PermissionsExt;
        let work = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let log = work.path().join("module-calls.log");
        let shim = bin.path().join("module");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\n\
                 printf '%s\\n' \"$*\" >> '{}'\n\
                 if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)'; exit 0; fi\n\
                 if [ \"$1\" = \"show\" ] || [ \"$1\" = \"load\" ]; then\n\
                   shift\n\
                   for m in \"$@\"; do\n\
                     case \"$m\" in *missing/*) echo \"Unable to locate a modulefile for '$m'\" >&2; exit 1;; esac\n\
                   done\n\
                   exit 0\n\
                 fi\n\
                 exit 1\n",
                log.display()
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&shim).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&shim, perms).unwrap();
        let path =
            std::env::join_paths([bin.path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap();
        let mut ex = LocalExecutor::new(ExecutorConfig {
            workdir: work.path().to_path_buf(),
            ..Default::default()
        });
        ex.env_resolver = ex.env_resolver.with_module_probe_path(path);

        let bad_rule = Rule {
            name: "align".to_string(),
            environment: EnvironmentSpec {
                modules: vec!["gcc/11.2".into(), "missing/1".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        let key = ex.env_resolver.cache_key(&bad_rule.environment);
        let err = ex
            .ensure_environment_ready(&bad_rule)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing/1"), "{err}");
        assert!(
            !ex.env_resolver.cache_is_ready(&key).await,
            "a refused environment must not be marked ready"
        );
        assert!(
            ex.env_resolver.pending_bootstrap_count() == 0,
            "a refused bootstrap must not start/consume the ready timer"
        );

        // A persisted ready entry must not hide a module that no longer
        // resolves (cache-hit verify failure is propagated, not swallowed).
        ex.env_resolver.cache_mark_ready(&key).await;
        assert!(ex.env_resolver.cache_is_ready(&key).await);
        let err = ex
            .ensure_environment_ready(&bad_rule)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing/1"), "{err}");
        assert!(
            ex.env_resolver.pending_bootstrap_count() == 0,
            "cache-hit refusal must not emit a ready report"
        );

        // A resolvable list completes bootstrap and marks the environment
        // ready (the timer is consumed by the ready report).
        let good_rule = Rule {
            name: "align-ok".to_string(),
            environment: EnvironmentSpec {
                modules: vec!["gcc/11.2".into(), "cuda/11.7".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        ex.ensure_environment_ready(&good_rule).await.unwrap();
        let good_key = ex.env_resolver.cache_key(&good_rule.environment);
        assert!(ex.env_resolver.cache_is_ready(&good_key).await);
        assert!(ex.env_resolver.pending_bootstrap_count() == 0);
    }
}
