use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    Paused,
    Completed,
    Failed,
    Cancelled,
}

impl std::fmt::Display for RunStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Queued => write!(f, "queued"),
            Self::Running => write!(f, "running"),
            Self::Paused => write!(f, "paused"),
            Self::Completed => write!(f, "completed"),
            Self::Failed => write!(f, "failed"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    Parsing,
    Validating,
    Preparing,
    Executing,
    Reporting,
}

impl std::fmt::Display for RunPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parsing => write!(f, "parsing"),
            Self::Validating => write!(f, "validating"),
            Self::Preparing => write!(f, "preparing"),
            Self::Executing => write!(f, "executing"),
            Self::Reporting => write!(f, "reporting"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Pending,
    Running,
    Success,
    Failed,
    /// The rule was killed because the RUN was cancelled — terminal and
    /// non-success, but not a failure of the rule.
    Cancelled,
    Skipped,
}

impl std::fmt::Display for NodeStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pending => write!(f, "pending"),
            Self::Running => write!(f, "running"),
            Self::Success => write!(f, "success"),
            Self::Failed => write!(f, "failed"),
            Self::Cancelled => write!(f, "cancelled"),
            Self::Skipped => write!(f, "skipped"),
        }
    }
}

/// The wire contract of `POST /api/runs` (issue #324 F-4): a flat
/// `toml_content` plus flat options — the exact shape the frontend client
/// sends and the handler parses. Kept in one place so the OpenAPI spec,
/// the handler, and the TypeScript client can never drift again.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CreateRunRequest {
    /// Workflow definition in `.oxoflow` TOML format. Required.
    pub toml_content: String,
    #[serde(default)]
    pub max_jobs: Option<usize>,
    #[serde(default)]
    pub dry_run: Option<bool>,
    /// Continue past a failed required rule (CLI `-k`/`--keep-going`,
    /// default `false` = the historical abort-on-required-failure policy:
    /// the engine cancels in-flight jobs when a required rule fails). When
    /// `true`, already-running independent rules finish, ready independent
    /// rules keep dispatching, dependents of the failure stay blocked, and
    /// the run still exits non-zero. Run-only — ignored for `dry_run: true`
    /// (nothing executes). Cluster (`cluster_id`) runs carry the flag into
    /// the remote wrapper command. Retry does not re-apply it: the failure
    /// policy is chosen by the original create request only.
    #[serde(default)]
    pub keep_going: Option<bool>,
    #[serde(default)]
    pub cluster_id: Option<String>,
    #[serde(default)]
    pub pipeline_id: Option<String>,
    #[serde(default)]
    pub samples: Option<Vec<String>>,
    #[serde(default)]
    pub targets: Option<Vec<String>>,
    /// Secondary workflow files ([[include]] sources) keyed by their
    /// workflow-relative path, e.g. `{"envs/clinical/pixi.toml": "..."}`.
    /// Keys are validated as relative workspace paths (no absolute paths,
    /// no `..`, not `workflow.oxoflow` itself) and written beside
    /// `workflow.oxoflow` in the run directory, where the CLI's
    /// `resolve_includes` resolves them unchanged. `BTreeMap` keeps the
    /// persisted staging order-independent.
    #[serde(default)]
    pub include_files: Option<std::collections::BTreeMap<String, String>>,
    /// CLI config overrides passed through to the spawned run as
    /// `KEY=VALUE` argv entries (`--arg`/positional semantics live inside
    /// the CLI). Each entry must be a non-empty `KEY=VALUE` string; the
    /// CLI warns on unknown keys and hard-fails on invalid values for
    /// declared keys.
    #[serde(default)]
    pub config_overrides: Option<Vec<String>>,
    /// Proceed despite protected data tree drift (issue #935). The CLI's
    /// run gate refuses to execute when protected-tree files changed since
    /// the recorded baseline; this flag forwards `--allow-protected-drift`
    /// to override that refusal. Preview the drift first via
    /// `GET /api/runs/{id}/protected-drift` — the CLI still narrates the
    /// drift into the run log. Retry keeps the gate: only explicit create
    /// requests may set it.
    #[serde(default)]
    pub allow_protected_drift: Option<bool>,
    /// Record output checksums for later integrity verification (CLI
    /// `--provenance`, run-only). Affects the spawned run only — dry runs
    /// reject the flag inside the CLI. Verify recorded outputs afterwards
    /// via `GET /api/runs/{id}/provenance-verify`. Retry does not set it
    /// (the checkpoint either already carries checksums or never will).
    #[serde(default)]
    pub provenance: Option<bool>,
}

/// Response of `GET /api/runs/{id}/protected-drift` — the read-only
/// protected-tree drift preview (issue #935 slice 3). Mirrors the CLI
/// dry-run's `protected_tree_drift` JSON object: one `describe()` line per
/// drifted file across all `[engine] protected_data_trees`, the number of
/// trees that would be baselined on first observation, and per-tree
/// warnings (unreadable tree, ignored empty path values).
///
/// The preview is read-only: unlike `oxo-flow run` (which persists new
/// baselines into the checkpoint) nothing is recorded here, so repeated
/// calls are stable and a `new_trees` count is reported as "would be
/// baselined" rather than adopted. An absent `drifted_files` list plus a
/// non-zero `new_trees` means the trees are clean but not yet baselined —
/// the next real run adopts them silently.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ProtectedDriftResponse {
    /// One human-readable line per drifted file (removed / added / changed,
    /// with `(TRUNCATED)` and `sha256:` labels — `ManifestChange::describe`
    /// rendering, identical to the CLI dry-run and the run-gate refusal).
    pub drifted_files: Vec<String>,
    /// Trees under `[engine] protected_data_trees` that exist but have no
    /// baseline yet — the next real run adopts them; this preview never does.
    pub new_trees: usize,
    /// Per-tree warnings (unreadable tree, ignored empty path values).
    pub warnings: Vec<String>,
}

/// The wire contract of `POST /api/data/verify` (issue #935 P2 web slice):
/// a workspace-relative tree to audit plus the vendor md5 sidecar content
/// inline — the server stages it for the CLI subprocess, so the caller
/// never needs filesystem access to the delivery.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct VerifyDataRequest {
    /// Directory to verify, relative to the acting user's workspace root
    /// (`workspace/users/<user>/...` — uploaded inputs and run workdirs
    /// both live there). Absolute paths and `..` are rejected.
    pub tree: String,
    /// Full md5 sidecar text in the standard `md5sum` format
    /// (`<32-hex md5> <path>`), as shipped by vendors.
    pub md5_content: String,
}

/// One classified file from a verify-data audit — mirrors the CLI's
/// `--json` entries (`VerifyDataEntry`, oxo-flow-cli `verify_data.rs`).
/// `expected` is absent for extras, `actual` for missing files; `note`
/// carries free-form context (checksum read errors, the empty-sidecar
/// notice).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct VerifyDataEntry {
    pub file: String,
    /// `matched` | `mismatched` | `missing` | `extra`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Response of `POST /api/data/verify` — the parsed CLI `--json` document.
/// The audit operation itself always succeeds here (HTTP 200) even when it
/// finds drift: `mismatched`/`missing`/`extra` > 0 IS the finding, not an
/// error. HTTP errors are reserved for infrastructure failures (spawn,
/// parse of the CLI output) and request problems (bad tree).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct VerifyDataResponse {
    /// Workspace-relative tree as requested (echoed for correlation).
    pub tree: String,
    pub matched: usize,
    pub mismatched: usize,
    pub missing: usize,
    /// Files present under the tree but not listed in the sidecar.
    pub extra: usize,
    pub entries: Vec<VerifyDataEntry>,
    /// Set only for the empty-sidecar case: nothing to verify, extras scan
    /// skipped (mirrors the CLI's `"note"` field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One classified file from a provenance verification — mirrors the CLI's
/// `--json` entries (`VerifyEntry`, oxo-flow-cli `provenance.rs`).
/// `expected`/`actual` checksums are present only for mismatched files;
/// `note` carries free-form context on the fallback paths.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ProvenanceVerifyEntry {
    pub file: String,
    /// `matched` | `mismatched` | `missing` | `cleaned`
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Re-hash verdict for the workflow file behind a verified checkpoint
/// (issue #1350) — mirrors the CLI's `workflow_content_check` object.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ProvenanceWorkflowContentCheck {
    /// `matched` (file re-hashes to the recorded digest), `changed` (the
    /// file's bytes moved since the run — a drift finding that drives
    /// `ok: false`), or `unverifiable` (missing/unreadable at its recorded
    /// path — reported without failing).
    pub status: String,
    /// The digest recorded at run start.
    pub recorded: String,
    /// The digest recomputed from disk (absent for unverifiable files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<String>,
}

/// Response of `GET /api/runs/{id}/provenance-verify` — the parsed CLI
/// `--json` document (`provenance verify`, issue #276). Read-only over the
/// run's recorded output checksums: HTTP 200 even with drift (a non-zero
/// `mismatched`/`missing` count, or a workflow file that no longer matches
/// its recorded digest, IS the finding); the `ok` flag collapses the CLI's
/// exit code (1 = drift found). HTTP errors are reserved for
/// infrastructure failures (spawn, parse of the CLI output) and a missing
/// run.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ProvenanceVerifyResponse {
    /// Absolute path of the verified checkpoint (echoed for correlation).
    pub checkpoint: String,
    pub matched: usize,
    pub mismatched: usize,
    pub missing: usize,
    /// Outputs removed by cleanup rules (`temporary = true`) — not a drift
    /// finding.
    pub cleaned: usize,
    pub entries: Vec<ProvenanceVerifyEntry>,
    /// Set only on the fallback paths: no stored checksums (run without
    /// `--provenance`) or no completed rules — mirrors the CLI's `note`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// Workflow-file re-hash verdict (issue #1350); `None` when the
    /// checkpoint records no content digest (legacy checkpoints).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_content_check: Option<ProvenanceWorkflowContentCheck>,
    /// True when no drift was found (mirrors the CLI exit code: 1 =
    /// mismatched or missing > 0, or the workflow file changed since the
    /// run).
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RunConfig {
    pub max_jobs: Option<usize>,
    pub dry_run: Option<bool>,
    pub keep_going: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct CreateRunResponse {
    pub run_id: String,
    pub status: String,
    pub estimated_resources: EstimatedResources,
    pub execution_plan: ExecutionPlan,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct EstimatedResources {
    pub max_memory_mb: u64,
    pub max_threads: u32,
    pub estimated_duration_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ExecutionPlan {
    pub total_rules: usize,
    pub parallel_groups: Vec<Vec<String>>,
    pub execution_order: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RunStatusResponse {
    pub status: RunStatus,
    pub phase: String,
    pub nodes: Vec<NodeStatusItem>,
    pub timeline: Vec<TimelineEvent>,
    pub resources: ResourceSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct NodeStatusItem {
    pub rule: String,
    pub status: NodeStatus,
    pub started_at: Option<String>,
    pub duration_ms: Option<u64>,
    pub exit_code: Option<i32>,
    pub progress_pct: Option<u8>,
    /// Bounded stderr tail of a failed rule, straight from the checkpoint's
    /// `rule_runs` record (issue #758) — lets the monitor and the AI
    /// assistant show WHY a rule failed without opening the raw log.
    ///
    /// NOT shipped by default on the polled status/DAG/instance responses
    /// (issue #1520 OPT-07): no SPA component reads it there, and a
    /// 1000-failed-node cohort multiplied the payload for every poller.
    /// Present only when the request opts in with `?include=tails`; the
    /// full recorded tail lives at
    /// `GET /api/runs/{id}/nodes/{rule}/tail`. Internal consumers (the AI
    /// monitor classification, the chat status tool) receive the tails
    /// regardless — only the external response boundary strips them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_tail: Option<String>,
    /// Bounded stdout tail of a failed rule (issue #765) — some tools print
    /// their root cause on stdout, which #691 persisted for exactly this
    /// reason; the web surfaces it alongside stderr. Same default-omission
    /// and `?include=tails` opt-in as [`Self::stderr_tail`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_tail: Option<String>,
}

/// One stream's full recorded tail for a single rule instance
/// (`GET /api/runs/{id}/nodes/{rule}/tail`, issue #1520 OPT-07).
///
/// Resolved through the OPT-02 gated reader
/// (`oxo_flow_core::executor::rule_logs::resolve_full_tail`): the full
/// capped tail comes from the per-run sidecar when the record references
/// one, else the record's inline text IS the whole recorded tail (legacy
/// pre-OPT-02 checkpoints, output that fit the excerpt, or a degraded
/// write). Unknown is never zero: an untrusted sidecar degrades to the
/// inline excerpt plus an explicit `note`, never to a silent empty success.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct NodeTailResponse {
    /// The rule instance name exactly as requested (the checkpoint's
    /// expanded instance name, e.g. `trim_S1`).
    pub rule: String,
    /// Which stream was read: `stderr` or `stdout`.
    pub stream: String,
    /// Where the returned text came from:
    /// - `sidecar` — the full capped tail, read from the run's per-rule
    ///   sidecar under `<workdir>/.oxo-flow/rule-logs/`;
    /// - `inline` — the record's inline text is the whole recorded tail
    ///   (legacy checkpoint, output that fit the excerpt, or no sidecar
    ///   was written);
    /// - `excerpt` — the referenced sidecar could NOT be trusted (missing,
    ///   non-regular, truncated, oversized, unreadable): the inline excerpt
    ///   ships as the best available evidence and `note` says so;
    /// - `not_recorded` — nothing was recorded for this stream (the rule
    ///   produced no output on it).
    pub source: String,
    /// The tail text. Absent (serialized as `null` in JSON terms) for
    /// `not_recorded` (nothing was ever captured) and for the rare
    /// `source: "excerpt"` shape with no inline excerpt either
    /// (`OXO_FLOW_TAIL_EXCERPT_BYTES=0` records are sidecar-only; if that
    /// sidecar is then unreadable there is no excerpt to fall back to — the
    /// `note` field names it). Never a fabricated success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    /// Present when the recorded evidence could not be fully honored
    /// (`source: "excerpt"`): names what happened to the sidecar so a
    /// consumer can distinguish "the tool was quiet" from "the tail is
    /// unavailable".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct TimelineEvent {
    pub timestamp: String,
    pub event: String,
    pub node: Option<String>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ResourceSnapshot {
    pub cpu_pct: f64,
    pub memory_mb: u64,
    pub disk_mb: u64,
}

impl Default for ResourceSnapshot {
    fn default() -> Self {
        Self {
            cpu_pct: 0.0,
            memory_mb: 0,
            disk_mb: 0,
        }
    }
}

// DAG status types
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DagStatusResponse {
    pub nodes: Vec<DagNode>,
    pub edges: Vec<DagEdge>,
    pub parallel_groups: Vec<Vec<String>>,
    pub critical_path: Vec<String>,
    pub metrics: DagMetrics,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DagNode {
    pub id: String,
    pub label: String,
    pub status: String,
    pub color: String,
    /// RFC 3339 UTC execution start, from the checkpoint's `rule_runs`
    /// record. Present alongside `duration_ms` for terminal nodes that ran
    /// (success/failed/cancelled); `null` for pending, running, skipped, and
    /// legacy checkpoints that predate the timestamp fields.
    pub started_at: Option<String>,
    pub duration_ms: Option<u64>,
    pub exit_code: Option<i32>,
    /// Bounded stderr tail of a failed rule (issue #758) — the DAG canvas
    /// uses it to show WHY a node failed without opening the raw log.
    ///
    /// NOT shipped by default on this polled response (issue #1520 OPT-07):
    /// omitted unless the request opts in with `?include=tails`; the full
    /// recorded tail lives at `GET /api/runs/{id}/nodes/{rule}/tail`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_tail: Option<String>,
    /// Bounded stdout tail of a failed rule (issue #765) — some tools print
    /// their root cause on stdout; surfaced alongside stderr. Same
    /// default-omission and `?include=tails` opt-in as `stderr_tail`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_tail: Option<String>,
    /// Environment the run wraps the rule in (issue #1149), resolved from
    /// the run's own pipeline snapshot the way the run path resolves it —
    /// the shared `apply_defaults` fold, which materializes the documented
    /// precedence `env_group` → the rule's inline environment →
    /// `[defaults] environment` (issue #1210) — so the monitor no longer
    /// mislabels every rule as `system` and cannot claim a wrapping the run
    /// does not perform. The value is the backend kind (`conda`, `mamba`,
    /// `pixi`, `docker`, `singularity`, `venv`, `modules`, `system`). `None`
    /// for a node that no longer maps to a snapshot rule (an orphaned
    /// instance of a workflow edited since the run): the environment is
    /// genuinely unknown there, and reporting `system` would be a
    /// fabrication.
    pub environment: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DagEdge {
    pub source: String,
    pub target: String,
}

// Run-tracking DAG metrics. Schema name is distinct from the workflow
// domain's `DagMetrics` (different field sets; both land in the OpenAPI
// components and would otherwise collide).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
#[schema(as = RunDagMetrics)]
pub struct DagMetrics {
    pub total_nodes: usize,
    pub completed_nodes: usize,
    pub failed_nodes: usize,
    pub running_nodes: usize,
    pub pending_nodes: usize,
    /// when-gated-off / abort-cancelled siblings — counted separately so
    /// `completed + failed + cancelled + running + pending + skipped == total`
    /// partitions exactly (issue #907 P1-2).
    pub skipped_nodes: usize,
    /// Nodes killed because the run itself was cancelled — kept distinct
    /// from `failed_nodes` so a cancelled run is not reported as a failure
    /// tally.
    pub cancelled_nodes: usize,
    pub eta_ms: Option<u64>,
}

// Diagnostics types
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DiagnosticsResponse {
    pub failed_nodes: Vec<FailedNode>,
    pub warnings: Vec<DiagnosticWarning>,
    pub resource_bottlenecks: Vec<ResourceBottleneck>,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct FailedNode {
    pub rule: String,
    pub error_pattern: Option<String>,
    pub likely_cause: String,
    pub suggestions: Vec<String>,
    pub auto_fixable: bool,
    pub fix_action: Option<FixAction>,
    pub relevant_log_lines: Vec<String>,
}

/// Actionable fix that can be applied to resolve a diagnostic finding.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct FixAction {
    pub description: String,
    pub config_change: Option<ConfigChange>,
    pub command: Option<String>,
}

/// A specific configuration change suggested by the diagnostics engine.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ConfigChange {
    pub path: String,
    pub old_value: String,
    pub new_value: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct DiagnosticWarning {
    pub rule: String,
    pub pattern: String,
    pub suggestion: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ResourceBottleneck {
    pub rule: String,
    pub metric: String,
    pub actual: f64,
    pub limit: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RetryResponse {
    pub new_run_id: String,
    /// Rules the retry expects to re-execute. Advisory: the plan adds the
    /// failed/cancelled rules plus their direct dependents, while the
    /// engine's runtime invalidation may cascade transitively; strict output
    /// verification can only expand this set.
    pub will_rerun: Vec<String>,
    /// Completed rules the retry expects to reuse. PRE-VERIFICATION and
    /// ADVISORY: the spawned retry carries `--verify-outputs`, so a listed
    /// rule whose recorded output manifest fails re-executes together with
    /// its completed downstream. This list never suppresses a failed rule.
    pub will_skip: Vec<String>,
    /// Honesty note when the plan cannot describe the retry (issue #760):
    /// a previous run that failed before executing any rule yields an
    /// empty `will_rerun`/`will_skip` — the retry re-attempts the same
    /// pipeline and re-fails unless the configuration error is fixed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Optional body of `POST /api/runs/{id}/pause` — a free-text reason
/// recorded in the audit/event payload (default `user_request`).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct PauseRunRequest {
    pub reason: Option<String>,
}

/// Optional body of `POST /api/runs/{id}/resume`. A paused run continues in
/// place, so a non-null `from_rule` is rejected with `400 UNSUPPORTED_FIELD`
/// (cancel and retry to re-execute from a rule).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ResumeRunRequest {
    pub from_rule: Option<String>,
}

/// Body of `POST /api/runs/{id}/retry`. `from_rule` re-executes that rule
/// and its transitive dependents; `skip_succeeded` (default `true`) reuses
/// completed rules outside that closure.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RetryRunRequest {
    pub from_rule: Option<String>,
    pub skip_succeeded: Option<bool>,
}

/// Body of `POST /api/runs/{id}/resume-checkpoint`. `max_jobs` is the
/// engine's `-j` for the resumed run (default `1`).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ResumeCheckpointRequest {
    pub max_jobs: Option<u64>,
}

/// Body of `POST /api/runs/{id}/report/ask`. The question is answered from
/// the deterministic run report (default `what are the results`).
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ReportAskRequest {
    pub question: Option<String>,
}

/// Body of `POST /api/runs/{id}/report/visualize`. `type` selects the chart
/// (default `volcano`); unknown values answer `400 INVALID_CHART_TYPE`.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ReportVisualizeRequest {
    #[serde(rename = "type")]
    pub chart_type: Option<String>,
}

/// Body of `POST /api/runs/{id}/apply-repair` (issue #1302): the reviewed
/// repair document — a WHOLE `.oxoflow` workflow in the exact shape the CLI's
/// verified-repair path writes (`apply_fix`). The web layer never writes the
/// workflow itself; it stages this document into the run workdir and the
/// spawned CLI applies it through the SAME validated path `--apply-patch`
/// uses (validate -> archive -> atomic write), so a patch that would drop
/// sections of the stored workflow is refused by the CLI, not blind-written.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ApplyRepairRequest {
    /// The reviewed repair document (complete workflow TOML).
    pub patch: String,
}

/// Response of `POST /api/runs/{id}/apply-repair`: the handle of the run
/// that applies-and-verifies the patch. The `REPAIR_*` outcome is a
/// checkpoint record produced DURING that run (the verification rerun
/// executes real rules), so it is read back afterwards via
/// `GET /api/runs/{run_id}/repair` rather than returned inline.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct ApplyRepairResponse {
    /// The new run that re-attempts the failed workflow with the reviewed
    /// patch; poll it like any other run.
    pub run_id: String,
    /// The failed run whose repair is being applied.
    pub repair_source_run: String,
    /// Workdir-relative path the patch was staged at (audit evidence).
    pub patch_path: String,
    /// What this request actually did and what happens next.
    pub note: String,
}

/// Response of `GET /api/runs/{id}/repair` (issue #1302): the checkpoint's
/// `repair_record` — the same `REPAIR_APPLIED` / `REPAIR_RERUN_*` contract
/// the CLI narrates and persists, served verbatim from the run workdir's
/// checkpoint. `repair_record` is `null` when no repair was ever applied
/// (or the checkpoint predates the field); `checkpoint_present` distinguishes
/// "no repair yet" from "no checkpoint to read".
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct RepairRecordResponse {
    pub run_id: String,
    /// Whether a readable checkpoint exists in the run workdir.
    pub checkpoint_present: bool,
    /// The engine's `RepairRecord` — `{applied, session_id, rerun_attempted,
    /// rerun_succeeded, detail, timestamp}` — or `null`.
    pub repair_record: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_run_status_display() {
        assert_eq!(RunStatus::Queued.to_string(), "queued");
        assert_eq!(RunStatus::Running.to_string(), "running");
        assert_eq!(RunStatus::Completed.to_string(), "completed");
        assert_eq!(RunStatus::Failed.to_string(), "failed");
        assert_eq!(RunStatus::Cancelled.to_string(), "cancelled");
    }

    #[test]
    fn test_run_phase_display() {
        assert_eq!(RunPhase::Parsing.to_string(), "parsing");
        assert_eq!(RunPhase::Validating.to_string(), "validating");
        assert_eq!(RunPhase::Preparing.to_string(), "preparing");
        assert_eq!(RunPhase::Executing.to_string(), "executing");
        assert_eq!(RunPhase::Reporting.to_string(), "reporting");
    }

    #[test]
    fn test_node_status_display() {
        assert_eq!(NodeStatus::Pending.to_string(), "pending");
        assert_eq!(NodeStatus::Running.to_string(), "running");
        assert_eq!(NodeStatus::Success.to_string(), "success");
        assert_eq!(NodeStatus::Failed.to_string(), "failed");
        assert_eq!(NodeStatus::Cancelled.to_string(), "cancelled");
        assert_eq!(NodeStatus::Skipped.to_string(), "skipped");
    }

    #[test]
    fn test_create_run_request_roundtrip() {
        // The WIRE contract of POST /api/runs (issue #324 F-4): a flat
        // toml_content plus flat options — the shape the frontend client
        // and the handler actually speak. The type must parse exactly this
        // payload; a divergent typed contract is a decorated lie.
        let json = serde_json::json!({
            "toml_content": "[workflow]\nname = \"x\"",
            "max_jobs": 4,
            "dry_run": true,
            "keep_going": false,
            "cluster_id": null,
            "pipeline_id": "p1",
            "samples": ["S1"],
            "targets": [],
            "include_files": {"envs/clinical/pixi.toml": "[env]"},
            "config_overrides": ["min_quality=30"],
        });
        let back: CreateRunRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back.toml_content, "[workflow]\nname = \"x\"");
        assert_eq!(back.pipeline_id.as_deref(), Some("p1"));
        assert_eq!(back.max_jobs, Some(4));
        assert_eq!(back.dry_run, Some(true));
        assert_eq!(back.keep_going, Some(false));
        assert_eq!(back.samples.as_deref(), Some(&["S1".to_string()][..]));
        assert_eq!(
            back.include_files
                .as_ref()
                .and_then(|m| m.get("envs/clinical/pixi.toml")),
            Some(&"[env]".to_string())
        );
        assert_eq!(
            back.config_overrides.as_deref(),
            Some(&["min_quality=30".to_string()][..])
        );
    }

    #[test]
    fn test_create_run_request_defaults() {
        // Both new fields are optional with serde defaults — an older
        // client payload (no include_files / config_overrides) must keep
        // parsing so the API stays backward-compatible.
        let back: CreateRunRequest =
            serde_json::from_value(serde_json::json!({"toml_content": "[workflow]\nname = \"x\""}))
                .unwrap();
        assert!(back.include_files.is_none());
        assert!(back.config_overrides.is_none());
        assert!(
            back.keep_going.is_none(),
            "absent keep_going means the historical abort-on-required-failure policy"
        );
    }

    #[test]
    fn create_run_request_keep_going_deserializes_every_explicit_value() {
        // Absent => None; both explicit booleans survive unchanged (the
        // handler's `unwrap_or(false)` keeps the CLI default).
        let parse = |value: serde_json::Value| -> CreateRunRequest {
            serde_json::from_value(value).unwrap()
        };

        let on = parse(serde_json::json!({"toml_content": "wf", "keep_going": true}));
        assert_eq!(on.keep_going, Some(true));

        let off = parse(serde_json::json!({"toml_content": "wf", "keep_going": false}));
        assert_eq!(off.keep_going, Some(false));
    }

    #[test]
    fn test_verify_data_request_roundtrip() {
        // The WIRE contract of POST /api/data/verify (issue #935 P2): a
        // workspace-relative tree plus the inline sidecar text.
        let back: VerifyDataRequest = serde_json::from_value(serde_json::json!({
            "tree": "inputs/delivery-2026-10",
            "md5_content": "d41d8cd98f00b204e9800998ecf8427e  raw/S1.fq\n"
        }))
        .unwrap();
        assert_eq!(back.tree, "inputs/delivery-2026-10");
        assert!(back.md5_content.contains("raw/S1.fq"));
    }

    #[test]
    fn test_verify_data_response_roundtrip() {
        // Must parse the CLI's `--json` document shape: statuses are
        // free-form strings here (the CLI owns the vocabulary), optional
        // fields skip when absent, `note` only appears when set.
        let cli_doc = serde_json::json!({
            "tree": "inputs/delivery-2026-10",
            "matched": 1,
            "mismatched": 1,
            "missing": 1,
            "extra": 1,
            "entries": [
                {"file": "raw/S1.fq", "status": "matched", "expected": "aa", "actual": "aa"},
                {"file": "raw/S2.fq", "status": "mismatched", "expected": "bb", "actual": "cc"},
                {"file": "raw/S3.fq", "status": "missing", "expected": "dd"},
                {"file": "raw/unlisted.txt", "status": "extra", "actual": "ee"}
            ]
        });
        let resp: VerifyDataResponse = serde_json::from_value(cli_doc).unwrap();
        assert_eq!(resp.matched, 1);
        assert_eq!(resp.mismatched, 1);
        assert_eq!(resp.missing, 1);
        assert_eq!(resp.extra, 1);
        assert_eq!(resp.entries.len(), 4);
        assert_eq!(resp.entries[0].status, "matched");
        assert!(resp.entries[2].actual.is_none());
        assert!(resp.entries[3].expected.is_none());
        assert!(resp.note.is_none());

        // Empty-sidecar document: counts zero, note present.
        let empty: VerifyDataResponse = serde_json::from_value(serde_json::json!({
            "tree": "inputs/delivery",
            "matched": 0, "mismatched": 0, "missing": 0, "extra": 0,
            "entries": [],
            "note": "The md5 sidecar lists no files."
        }))
        .unwrap();
        assert_eq!(
            empty.note.as_deref(),
            Some("The md5 sidecar lists no files.")
        );
        assert!(empty.entries.is_empty());
    }

    #[test]
    fn test_run_status_response_roundtrip() {
        let resp = RunStatusResponse {
            status: RunStatus::Running,
            phase: "executing".to_string(),
            nodes: vec![NodeStatusItem {
                rule: "rule1".into(),
                status: NodeStatus::Running,
                started_at: Some("2024-01-01T00:00:00Z".into()),
                duration_ms: Some(1000),
                exit_code: None,
                progress_pct: Some(50),
                stderr_tail: None,
                stdout_tail: None,
            }],
            timeline: vec![TimelineEvent {
                timestamp: "2024-01-01T00:00:00Z".into(),
                event: "started".into(),
                node: Some("rule1".into()),
                message: Some("rule started".into()),
            }],
            resources: ResourceSnapshot {
                cpu_pct: 45.5,
                memory_mb: 1024,
                disk_mb: 2048,
            },
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: RunStatusResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.status, RunStatus::Running);
    }

    #[test]
    fn test_diagnostics_response_roundtrip() {
        let resp = DiagnosticsResponse {
            failed_nodes: vec![FailedNode {
                rule: "rule1".into(),
                error_pattern: Some("OOM".into()),
                likely_cause: "out of memory".into(),
                suggestions: vec!["increase memory".into()],
                auto_fixable: true,
                fix_action: Some(FixAction {
                    description: "Increase memory".into(),
                    config_change: Some(ConfigChange {
                        path: "resources.memory".into(),
                        old_value: "16GB".into(),
                        new_value: "32GB".into(),
                    }),
                    command: None,
                }),
                relevant_log_lines: vec!["fatal error".into()],
            }],
            warnings: vec![DiagnosticWarning {
                rule: "rule2".into(),
                pattern: "slow".into(),
                suggestion: "optimize".into(),
            }],
            resource_bottlenecks: vec![ResourceBottleneck {
                rule: "rule3".into(),
                metric: "memory".into(),
                actual: 8000.0,
                limit: 4096.0,
            }],
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: DiagnosticsResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.failed_nodes.len(), 1);
    }

    #[test]
    fn test_retry_response_roundtrip() {
        let resp = RetryResponse {
            new_run_id: "run2".into(),
            will_rerun: vec!["rule1".into()],
            will_skip: vec!["rule2".into()],
            note: None,
        };
        let json = serde_json::to_string(&resp).unwrap();
        let back: RetryResponse = serde_json::from_str(&json).unwrap();
        assert_eq!(back.new_run_id, "run2");
        assert!(back.note.is_none());
        // The note survives serialization when set.
        let noted = RetryResponse {
            note: Some("previous run failed before executing any rule".into()),
            ..resp
        };
        let json = serde_json::to_string(&noted).unwrap();
        let back: RetryResponse = serde_json::from_str(&json).unwrap();
        assert!(back.note.is_some());
    }

    /// Pin the run-DAG wire contract (`GET /api/runs/{id}/dag-status`). It
    /// is DELIBERATELY not the workflow-DAG schema
    /// (`workflow::types::DagJsonResponse`, pinned in that module): run
    /// nodes carry execution status/timing/tails, edges are
    /// `{source,target}`, and metrics count run states. Sharing one struct
    /// would change the JSON both endpoints serve, so only the leaf string
    /// lists are common and not worth a wrapper. This test freezes the
    /// execution side.
    #[test]
    fn run_dag_status_wire_shape_is_pinned() {
        let response = DagStatusResponse {
            nodes: vec![DagNode {
                id: "align".into(),
                label: "align".into(),
                status: "failed".into(),
                color: "#f00".into(),
                started_at: Some("2026-12-08T00:00:00Z".into()),
                duration_ms: Some(1200),
                exit_code: Some(1),
                stderr_tail: Some("boom".into()),
                stdout_tail: None,
                environment: Some("conda".into()),
            }],
            edges: vec![DagEdge {
                source: "trim".into(),
                target: "align".into(),
            }],
            parallel_groups: vec![vec!["trim".into()]],
            critical_path: vec!["trim".into(), "align".into()],
            metrics: DagMetrics {
                total_nodes: 2,
                completed_nodes: 1,
                failed_nodes: 1,
                running_nodes: 0,
                pending_nodes: 0,
                skipped_nodes: 0,
                cancelled_nodes: 0,
                eta_ms: None,
            },
        };
        let value = serde_json::to_value(&response).unwrap();
        assert_eq!(
            value["nodes"][0],
            serde_json::json!({
                "id": "align",
                "label": "align",
                "status": "failed",
                "color": "#f00",
                "started_at": "2026-12-08T00:00:00Z",
                "duration_ms": 1200,
                "exit_code": 1,
                "stderr_tail": "boom",
                "environment": "conda",
            }),
            "run DAG node keys are a client contract (stdout_tail omitted when None): {value}"
        );
        assert_eq!(
            value["edges"][0],
            serde_json::json!({"source": "trim", "target": "align"}),
            "run DAG edges use source/target: {value}"
        );
        assert_eq!(
            value["metrics"],
            serde_json::json!({
                "total_nodes": 2,
                "completed_nodes": 1,
                "failed_nodes": 1,
                "running_nodes": 0,
                "pending_nodes": 0,
                "skipped_nodes": 0,
                "cancelled_nodes": 0,
                "eta_ms": null,
            }),
            "run DAG metrics count execution states: {value}"
        );
    }
}
