//! Opt-in HPC placement engine (issue #1663).
//!
//! One scheduler-agnostic placement engine shared by the file-based HPC
//! schedulers (`slurm`, `pbs`, `sge`, `lsf`):
//!
//! - **Configuration** ([`validate_placement`]) turns the raw
//!   `[cluster.placement]` table into a validated [`ValidatedPlacement`].
//!   Invalid values and non-HPC backends are rejected with actionable
//!   errors at plan time.
//! - **Normalized node inventory** ([`NodeInfo`]) is what each scheduler's
//!   probe adapter parses into. All parsers are strict: malformed or
//!   partial output is a probe failure, never a partial selection.
//! - **Selection** ([`decide_placement`], [`select_node`]) is deterministic
//!   (BTree ordering everywhere): pool order and node name break ties.
//! - **In-flight accounting** ([`PlacementState`]) subtracts this run's own
//!   submitted-not-yet-terminal placements (per-element request times array
//!   element count) from node capacity so waves spread across nodes.
//! - **Submit overrides** ([`placement_override_args`]) render the chosen
//!   partition and node pin as scheduler-native CLI flags; the rendered job
//!   script itself is never rewritten.
//!
//! Feature-off is exact: without `[cluster.placement]` no probe is run, no
//! decision is made, and every rendered script and submission argv stays
//! byte-identical to the pre-placement behavior.

use crate::cluster::ClusterBackend;
use crate::config::ClusterPlacement;
use crate::rule::Rule;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Default placement strategy when `strategy` is omitted (`first-fit`).
pub const DEFAULT_STRATEGY: &str = "first-fit";
/// Default `match` dimensions when `match` is omitted (all three).
pub const DEFAULT_MATCH_DIMS: [&str; 3] = ["memory", "cpus", "gpu"];
/// Default probe timeout string.
pub const DEFAULT_PROBE_TIMEOUT: &str = "5s";
/// Default probe timeout in seconds.
pub const DEFAULT_PROBE_TIMEOUT_SECS: u64 = 5;
/// Hard upper bound on `probe_timeout` (300 seconds).
pub const MAX_PROBE_TIMEOUT_SECS: u64 = 300;
/// Bounded probe attempts: the initial probe plus one retry.
pub const PROBE_ATTEMPTS: u32 = 2;
/// Default fallback when probing or selection cannot produce a candidate.
pub const DEFAULT_FALLBACK: &str = "profile-partition";

/// Value of [`PlacementDecision::node`] when the scheduler, not the engine,
/// chooses the node within the selected partition (no node pin).
pub const SCHEDULER_NODE: &str = "scheduler";

/// Placement source: the policy chose a partition and a node pin.
pub const SOURCE_PLACEMENT: &str = "placement";
/// Placement source (placement off): explicit rule `resources.partition`,
/// no node pin.
pub const SOURCE_RULE_PARTITION: &str = "rule-partition";
/// Placement source (placement off): profile `partition`, no node pin.
pub const SOURCE_PROFILE_PARTITION: &str = "profile-partition";
/// Placement source (placement off): no partition configured — the
/// scheduler's own default, no node pin.
pub const SOURCE_SCHEDULER: &str = "scheduler";
/// Fallback source: existing precedence (rule partition else profile
/// partition), no node pin.
pub const SOURCE_FALLBACK_PROFILE_PARTITION: &str = "fallback:profile-partition";
/// Fallback source: hand the pool to the scheduler as its native
/// multi-partition/queue request, no node pin.
pub const SOURCE_FALLBACK_SCHEDULER: &str = "fallback:scheduler";

/// Placement strategy (`[cluster.placement] strategy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlacementStrategy {
    /// First eligible `(partition, node)` in pool order, then node-name
    /// order.
    FirstFit,
    /// Eligible node with the most free memory, then free CPUs, then free
    /// GPUs, then pool order, then node name.
    MostFree,
    /// Eligible node with the lowest allocated memory fraction, then CPU
    /// fraction, then GPU fraction, then pool order, then node name.
    LeastAllocated,
}

impl PlacementStrategy {
    /// Stable lowercase name used in config, output, and errors.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FirstFit => "first-fit",
            Self::MostFree => "most-free",
            Self::LeastAllocated => "least-allocated",
        }
    }

    /// Parse one strategy name.
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim() {
            "first-fit" => Ok(Self::FirstFit),
            "most-free" => Ok(Self::MostFree),
            "least-allocated" => Ok(Self::LeastAllocated),
            other => Err(format!(
                "[cluster.placement] unknown strategy '{other}' — expected \"first-fit\" \
                 (default), \"most-free\", or \"least-allocated\""
            )),
        }
    }
}

/// Native node-inventory probe command per backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeKind {
    /// SLURM: `scontrol show node -o`.
    Scontrol,
    /// PBS/Torque: `pbsnodes -a`.
    Pbsnodes,
    /// SGE: `qhost -q -F`.
    Qhost,
    /// LSF: `bhosts`, `lshosts`, `lsload`, `bqueues` (GPU best-effort via
    /// `bhosts -gpu`).
    Bhosts,
}

impl ProbeKind {
    /// The backend's native probe, or `None` for non-HPC backends.
    pub fn native_for(backend: ClusterBackend) -> Option<Self> {
        match backend {
            ClusterBackend::Slurm => Some(Self::Scontrol),
            ClusterBackend::Pbs => Some(Self::Pbsnodes),
            ClusterBackend::Sge => Some(Self::Qhost),
            ClusterBackend::Lsf => Some(Self::Bhosts),
            _ => None,
        }
    }

    /// Config/observability name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Scontrol => "scontrol",
            Self::Pbsnodes => "pbsnodes",
            Self::Qhost => "qhost",
            Self::Bhosts => "bhosts",
        }
    }

    /// Validate `probe = "auto" | <native>` for `backend`.
    pub fn parse_for_backend(raw: &str, backend: ClusterBackend) -> Result<Self, String> {
        let native = Self::native_for(backend).ok_or_else(|| {
            format!(
                "[cluster.placement] is only supported by HPC schedulers \
                 (slurm, pbs, sge, lsf) — backend '{backend}' cannot be placed on nodes; \
                 remove [cluster.placement] or switch the cluster backend"
            )
        })?;
        let value = raw.trim();
        if value == "auto" || value.is_empty() {
            return Ok(native);
        }
        if value == native.as_str() {
            return Ok(native);
        }
        Err(format!(
            "[cluster.placement] probe = \"{value}\" does not match backend '{backend}' — \
             its native probe is \"{}\"; use probe = \"auto\" or \"{}\"",
            native.as_str(),
            native.as_str()
        ))
    }
}

/// Placement fallback when probing fails or no candidate fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementFallback {
    /// Existing precedence: rule `resources.partition` else profile
    /// `partition`, no node pin.
    ProfilePartition,
    /// Fail closed with an actionable error; nothing is submitted.
    Fail,
    /// Let the scheduler choose among the pool using its native
    /// multi-partition/queue request (Slurm comma list, SGE comma list,
    /// LSF quoted space list). PBS supports one queue destination per
    /// submission and rejects this mode at plan time.
    Scheduler,
}

impl PlacementFallback {
    /// Stable lowercase name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ProfilePartition => "profile-partition",
            Self::Fail => "fail",
            Self::Scheduler => "scheduler",
        }
    }
}

/// Dimensions checked when matching a rule's request against a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MatchDims {
    /// Check declared memory against free memory.
    pub memory: bool,
    /// Check effective threads against free CPUs.
    pub cpus: bool,
    /// Check requested GPU count against free GPUs.
    pub gpu: bool,
}

impl MatchDims {
    /// Canonical order used for display and JSON: memory, cpus, gpu.
    pub fn names(self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.memory {
            out.push("memory");
        }
        if self.cpus {
            out.push("cpus");
        }
        if self.gpu {
            out.push("gpu");
        }
        out
    }

    /// True when no dimension is selected (rejected by validation).
    pub fn is_empty(self) -> bool {
        !self.memory && !self.cpus && !self.gpu
    }
}

/// Validated, defaulted placement policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedPlacement {
    /// Ordered partition pool (pool priority for first-fit and tie-break).
    pub partitions: Vec<String>,
    /// Selection strategy.
    pub strategy: PlacementStrategy,
    /// Dimensions that must fit.
    pub match_dims: MatchDims,
    /// Effective native probe for the backend.
    pub probe: ProbeKind,
    /// Per-attempt probe timeout.
    pub probe_timeout: Duration,
    /// Whether explicit rule `resources.partition` narrows the pool.
    pub respect_rule_partition: bool,
    /// Fallback when probing fails or no candidate fits.
    pub fallback: PlacementFallback,
}

impl ValidatedPlacement {
    /// Probe timeout in whole seconds (for display/tests).
    pub fn probe_timeout_secs(&self) -> u64 {
        self.probe_timeout.as_secs()
    }

    /// Human/JSON probe timeout label (`"5s"`, `"500ms"`).
    pub fn probe_timeout_label(&self) -> String {
        format_duration_label(self.probe_timeout)
    }
}

/// Format a duration as a config-style label (`5s`, `500ms`).
pub fn format_duration_label(duration: Duration) -> String {
    let millis = duration.as_millis();
    if millis.is_multiple_of(1000) {
        format!("{}s", duration.as_secs())
    } else if millis >= 1000 {
        format!("{}.{:03}s", duration.as_secs(), millis % 1000)
    } else {
        format!("{millis}ms")
    }
}

fn parse_probe_timeout(raw: &str) -> Option<Duration> {
    let value = raw.trim();
    if let Some(ms) = value
        .strip_suffix("ms")
        .or_else(|| value.strip_suffix("MS"))
        .and_then(|n| n.parse::<u64>().ok())
    {
        return Some(Duration::from_millis(ms));
    }
    crate::rule::parse_duration_secs(value).map(Duration::from_secs)
}

/// Validate raw `[cluster.placement]` for `backend`, filling documented
/// defaults. Every error is a complete, actionable sentence naming the
/// offending key/value.
pub fn validate_placement(
    placement: &ClusterPlacement,
    backend: ClusterBackend,
) -> Result<ValidatedPlacement, String> {
    if !backend.is_hpc_scheduler() {
        return Err(format!(
            "[cluster.placement] is only supported by HPC schedulers \
             (slurm, pbs, sge, lsf) — backend '{backend}' cannot place jobs on nodes; \
             remove [cluster.placement] or switch the cluster backend"
        ));
    }

    if placement.partitions.is_empty() {
        return Err(
            "[cluster.placement] requires a non-empty `partitions` list — declare the \
             partition/queue pool in priority order, e.g. partitions = [\"cpu\", \"gpu\"]"
                .to_string(),
        );
    }
    let mut seen = BTreeSet::new();
    for partition in &placement.partitions {
        if partition.is_empty() {
            return Err(
                "[cluster.placement] partitions must not contain an empty entry".to_string(),
            );
        }
        if partition.chars().any(char::is_whitespace) {
            return Err(format!(
                "[cluster.placement] partition '{partition}' contains whitespace — \
                 each entry must be a single partition/queue name"
            ));
        }
        if partition.contains(',') {
            return Err(format!(
                "[cluster.placement] partition '{partition}' contains a comma — declare \
                 each partition as its own entry in `partitions`"
            ));
        }
        if !seen.insert(partition.clone()) {
            return Err(format!(
                "[cluster.placement] duplicate partition '{partition}' in `partitions`"
            ));
        }
    }

    let strategy = match placement.strategy.as_deref() {
        None => PlacementStrategy::parse(DEFAULT_STRATEGY)?,
        Some(raw) => PlacementStrategy::parse(raw)?,
    };

    let match_dims = match placement.match_dims.as_deref() {
        None => MatchDims {
            memory: true,
            cpus: true,
            gpu: true,
        },
        Some(dims) => {
            if dims.is_empty() {
                return Err(
                    "[cluster.placement] `match` must not be empty — choose a subset of \
                     [\"memory\", \"cpus\", \"gpu\"], or omit it to match all three"
                        .to_string(),
                );
            }
            let mut out = MatchDims::default();
            let mut seen_dims = BTreeSet::new();
            for dim in dims {
                if !seen_dims.insert(dim.as_str()) {
                    return Err(format!(
                        "[cluster.placement] duplicate dimension '{dim}' in `match`"
                    ));
                }
                match dim.as_str() {
                    "memory" => out.memory = true,
                    "cpus" => out.cpus = true,
                    "gpu" => out.gpu = true,
                    other => {
                        return Err(format!(
                            "[cluster.placement] unknown `match` dimension '{other}' — \
                             expected a subset of [\"memory\", \"cpus\", \"gpu\"]"
                        ));
                    }
                }
            }
            out
        }
    };

    let probe = match placement.probe.as_deref() {
        None => ProbeKind::native_for(backend)
            .ok_or_else(|| format!("backend '{backend}' has no placement probe"))?,
        Some(raw) => ProbeKind::parse_for_backend(raw, backend)?,
    };

    let probe_timeout = match placement.probe_timeout.as_deref() {
        None => Duration::from_secs(DEFAULT_PROBE_TIMEOUT_SECS),
        Some(raw) => {
            let timeout = parse_probe_timeout(raw).ok_or_else(|| {
                format!(
                    "[cluster.placement] probe_timeout = \"{raw}\" is not a duration — use \
                     a positive duration like \"5s\", \"500ms\", or \"2m\" (maximum \
                     {MAX_PROBE_TIMEOUT_SECS}s)"
                )
            })?;
            if timeout.is_zero() {
                return Err(format!(
                    "[cluster.placement] probe_timeout = \"{raw}\" must be positive"
                ));
            }
            if timeout > Duration::from_secs(MAX_PROBE_TIMEOUT_SECS) {
                return Err(format!(
                    "[cluster.placement] probe_timeout = \"{raw}\" exceeds the \
                     {MAX_PROBE_TIMEOUT_SECS}s maximum"
                ));
            }
            timeout
        }
    };

    let fallback = match placement.fallback.as_deref() {
        None => PlacementFallback::ProfilePartition,
        Some("profile-partition") => PlacementFallback::ProfilePartition,
        Some("fail") => PlacementFallback::Fail,
        Some("scheduler") => PlacementFallback::Scheduler,
        Some(other) => {
            return Err(format!(
                "[cluster.placement] unknown fallback '{other}' — expected \
                 \"profile-partition\" (default), \"fail\", or \"scheduler\""
            ));
        }
    };

    if fallback == PlacementFallback::Scheduler && backend == ClusterBackend::Pbs {
        return Err(
            "[cluster.placement] fallback = \"scheduler\" is not supported on PBS — \
             qsub accepts a single queue destination, so the scheduler cannot choose \
             among the pool; use fallback = \"profile-partition\" or \"fail\""
                .to_string(),
        );
    }

    Ok(ValidatedPlacement {
        partitions: placement.partitions.clone(),
        strategy,
        match_dims,
        probe,
        probe_timeout,
        respect_rule_partition: placement.respect_rule_partition.unwrap_or(true),
        fallback,
    })
}

/// One observable placement decision (schema-additive in `status.json`,
/// `events.jsonl`, `cluster status --json`, checkpoint cluster records).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementDecision {
    /// Chosen partition (or comma-joined pool when `source` is
    /// `fallback:scheduler`; `"scheduler"` when no partition is configured).
    pub partition: String,
    /// Chosen node pin, or `"scheduler"` when no node pin is applied.
    pub node: String,
    /// Placement source (`placement`, `fallback:profile-partition`,
    /// `fallback:scheduler`, `rule-partition`, `profile-partition`,
    /// `scheduler`).
    pub source: String,
    /// Configured strategy when a placement policy is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy: Option<String>,
    /// Why the policy fell back, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// Engine-internal reservation id (never serialized).
    #[serde(skip)]
    pub reservation: Option<u64>,
}

impl PlacementDecision {
    /// The node pin, or `None` when the scheduler chooses the node.
    pub fn node_pin(&self) -> Option<&str> {
        (self.node != SCHEDULER_NODE).then_some(self.node.as_str())
    }

    /// True when a configured policy fell back instead of choosing a node.
    pub fn is_fallback(&self) -> bool {
        self.source.starts_with("fallback:") || self.fallback_reason.is_some()
    }

    /// Compact human label: `partition/node`, or `partition` when the
    /// scheduler chooses the node.
    pub fn label(&self) -> String {
        match self.node_pin() {
            Some(node) => format!("{}/{}", self.partition, node),
            None => self.partition.clone(),
        }
    }

    /// Context appended to scheduler submission errors, naming the chosen
    /// partition (and node when pinned).
    pub fn error_context(&self) -> String {
        match self.node_pin() {
            Some(node) => format!(
                "chosen placement: partition '{}', node '{}'",
                self.partition, node
            ),
            None => format!(
                "chosen placement: partition '{}' (node chosen by scheduler)",
                self.partition
            ),
        }
    }
}

/// Normalized node inventory entry parsed from a scheduler probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeInfo {
    /// Node/host name.
    pub name: String,
    /// Explicit partition/queue membership.
    pub partitions: BTreeSet<String>,
    /// True when the scheduler does not expose queue membership per node and
    /// the backend treats unassociated nodes as eligible for every pool
    /// partition (PBS nodes with no `queue` attribute).
    pub unrestricted_partitions: bool,
    /// Whether the node is in a usable administrative state.
    pub usable: bool,
    /// Total schedulable CPUs.
    pub cpus_total: u32,
    /// Allocated CPUs, when exposed by the scheduler.
    pub cpus_allocated: Option<u32>,
    /// Total memory in MB.
    pub mem_total_mb: u64,
    /// Allocated memory in MB, when exposed by the scheduler.
    pub mem_allocated_mb: Option<u64>,
    /// Total GPUs, when exposed by the scheduler.
    pub gpus_total: Option<u32>,
    /// Allocated GPUs, when exposed by the scheduler.
    pub gpus_allocated: Option<u32>,
}

impl NodeInfo {
    /// Free CPUs, or `None` when the allocation is unknown.
    pub fn free_cpus(&self) -> Option<u32> {
        self.cpus_allocated
            .map(|alloc| self.cpus_total.saturating_sub(alloc))
    }

    /// Free memory in MB, or `None` when the allocation is unknown.
    pub fn free_memory_mb(&self) -> Option<u64> {
        self.mem_allocated_mb
            .map(|alloc| self.mem_total_mb.saturating_sub(alloc))
    }

    /// Free GPUs, or `None` when total or allocation is unknown.
    pub fn free_gpus(&self) -> Option<u32> {
        match (self.gpus_total, self.gpus_allocated) {
            (Some(total), Some(alloc)) => Some(total.saturating_sub(alloc)),
            _ => None,
        }
    }

    /// Whether this node belongs to `partition` under `pool` membership rules.
    pub fn in_partition(&self, partition: &str) -> bool {
        self.unrestricted_partitions || self.partitions.contains(partition)
    }
}

/// The resource request derived from one rule (per array element).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlacementRequest {
    /// Effective threads (`Rule::effective_threads`).
    pub cpus: u32,
    /// Parsed memory request in MB, when the rule declares memory.
    pub memory_mb: Option<u64>,
    /// Requested GPUs: `max(resources.gpu, resources.gpu_spec.count)`.
    pub gpus: u32,
}

impl PlacementRequest {
    /// Derive the per-element request from a rule. Unparseable declared
    /// memory is an error (it would otherwise silently widen or narrow the
    /// fit test).
    pub fn from_rule(rule: &Rule) -> Result<Self, String> {
        let memory_mb = match rule.effective_memory() {
            Some(raw) => Some(parse_memory_mb_lenient(raw).ok_or_else(|| {
                format!(
                    "rule '{}' declares memory '{raw}' that cannot be parsed for placement",
                    rule.name
                )
            })?),
            None => None,
        };
        let gpu_spec = rule
            .resources
            .gpu_spec
            .as_ref()
            .map_or(0, |spec| spec.count);
        let gpus = rule.resources.gpu.unwrap_or(0).max(gpu_spec);
        Ok(Self {
            cpus: rule.effective_threads(),
            memory_mb,
            gpus,
        })
    }
}

/// Parse a memory string as reported by schedulers: integers with the shared
/// grammar (`parse_memory_mb`) plus decimal values and byte-style suffixes
/// (PBS `kb`, LSF `31.9G`, `126.1G`, …). Returns MB.
pub fn parse_memory_mb_lenient(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() || s == "-" {
        return None;
    }
    if let Some(mb) = crate::scheduler::parse_memory_mb(s) {
        return Some(mb);
    }
    // Split a decimal numeric prefix from its unit suffix.
    let split = s
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.'))
        .map(|(idx, _)| idx)
        .unwrap_or(s.len());
    if split == 0 {
        return None;
    }
    let (num, unit) = s.split_at(split);
    if num.ends_with('.') || num.matches('.').count() > 1 {
        return None;
    }
    let value: f64 = num.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let factor_to_mb = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "m" | "mb" => 1.0,
        "k" | "kb" => 1.0 / 1024.0,
        "g" | "gb" => 1024.0,
        "t" | "tb" => 1024.0 * 1024.0,
        "b" => 1.0 / (1024.0 * 1024.0),
        _ => return None,
    };
    let mb = (value * factor_to_mb).round();
    if !mb.is_finite() || mb < 0.0 || mb > u64::MAX as f64 {
        return None;
    }
    if mb == 0.0 && value > 0.0 && factor_to_mb >= 1.0 {
        return None;
    }
    Some(mb as u64)
}

/// This run's own reserved capacity per node (in-flight placements).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reservation {
    /// Node the reservation is pinned to.
    pub node: String,
    /// Partition under which it was chosen.
    pub partition: String,
    /// Rule name (diagnostics).
    pub rule: String,
    /// Per-element CPU request.
    pub cpus_per_element: u32,
    /// Per-element memory request in MB.
    pub memory_mb_per_element: u64,
    /// Per-element GPU request.
    pub gpus_per_element: u32,
    /// Number of array elements (1 for a plain job).
    pub elements: u32,
}

impl Reservation {
    /// Total reserved CPUs.
    pub fn total_cpus(&self) -> u64 {
        u64::from(self.cpus_per_element).saturating_mul(u64::from(self.elements))
    }

    /// Total reserved memory in MB.
    pub fn total_memory_mb(&self) -> u64 {
        self.memory_mb_per_element
            .saturating_mul(u64::from(self.elements))
    }

    /// Total reserved GPUs.
    pub fn total_gpus(&self) -> u64 {
        u64::from(self.gpus_per_element).saturating_mul(u64::from(self.elements))
    }
}

/// Subtracted capacity for one node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReservedTotals {
    /// Reserved CPUs.
    pub cpus: u64,
    /// Reserved memory MB.
    pub memory_mb: u64,
    /// Reserved GPUs.
    pub gpus: u64,
}

/// In-flight placement accounting for one run.
#[derive(Debug, Clone, Default)]
pub struct PlacementState {
    next_id: u64,
    reservations: BTreeMap<u64, Reservation>,
}

impl PlacementState {
    /// Reserve capacity for a placed submission, returning its id.
    pub fn reserve(
        &mut self,
        node: &str,
        partition: &str,
        rule: &str,
        request: &PlacementRequest,
        elements: usize,
    ) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.reservations.insert(
            id,
            Reservation {
                node: node.to_string(),
                partition: partition.to_string(),
                rule: rule.to_string(),
                cpus_per_element: request.cpus,
                memory_mb_per_element: request.memory_mb.unwrap_or(0),
                gpus_per_element: request.gpus,
                elements: u32::try_from(elements.max(1)).unwrap_or(u32::MAX),
            },
        );
        id
    }

    /// Release a reservation. Idempotent (array elements share one decision
    /// and may each report terminal). Returns true when a reservation was
    /// present.
    pub fn release(&mut self, id: u64) -> bool {
        self.reservations.remove(&id).is_some()
    }

    /// Reserved capacity on `node`.
    pub fn reserved_on(&self, node: &str) -> ReservedTotals {
        let mut totals = ReservedTotals::default();
        for reservation in self.reservations.values() {
            if reservation.node == node {
                totals.cpus = totals.cpus.saturating_add(reservation.total_cpus());
                totals.memory_mb = totals
                    .memory_mb
                    .saturating_add(reservation.total_memory_mb());
                totals.gpus = totals.gpus.saturating_add(reservation.total_gpus());
            }
        }
        totals
    }

    /// Number of live reservations.
    pub fn len(&self) -> usize {
        self.reservations.len()
    }

    /// True when no reservation is live.
    pub fn is_empty(&self) -> bool {
        self.reservations.is_empty()
    }
}

/// Result of selecting a node from a snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionOutcome {
    /// A fitting node was chosen.
    Selected {
        /// Chosen partition.
        partition: String,
        /// Chosen node pin.
        node: String,
    },
    /// No usable, fitting node exists; the reason is actionable.
    NoCandidate {
        /// Human-readable reason included in fallback warnings/errors.
        reason: String,
    },
}

/// Check that a probe snapshot covers every configured pool partition.
///
/// A configured pool partition with zero reported nodes is treated as an
/// incomplete snapshot (the probe may have been truncated) — never as
/// "partition absent, pick from the others".
pub fn validate_snapshot_coverage(
    snapshot: &BTreeMap<String, NodeInfo>,
    pool: &[String],
) -> Result<(), String> {
    if snapshot.is_empty() {
        return Err("probe returned an empty node inventory".to_string());
    }
    let missing: Vec<&str> = pool
        .iter()
        .filter(|partition| {
            !snapshot
                .values()
                .any(|node| node.in_partition(partition.as_str()))
        })
        .map(String::as_str)
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(format!(
        "probe snapshot is incomplete: no nodes reported for pool partition(s) {} — \
         refusing a partial snapshot",
        missing
            .iter()
            .map(|p| format!("'{p}'"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// Whether `node` can satisfy `request` under `policy` with `state`'s
/// in-flight reservations applied.
fn node_fits(
    node: &NodeInfo,
    request: &PlacementRequest,
    policy: &ValidatedPlacement,
    state: &PlacementState,
) -> bool {
    let reserved = state.reserved_on(&node.name);
    if policy.match_dims.cpus {
        let Some(free) = node.free_cpus() else {
            return false;
        };
        let reserved_cpus = u32::try_from(reserved.cpus).unwrap_or(u32::MAX);
        if free.saturating_sub(reserved_cpus) < request.cpus {
            return false;
        }
    }
    if policy.match_dims.memory
        && let Some(memory_mb) = request.memory_mb
    {
        let Some(free) = node.free_memory_mb() else {
            return false;
        };
        if free.saturating_sub(reserved.memory_mb) < memory_mb {
            return false;
        }
    }
    if request.gpus > 0 {
        // A GPU rule only matches a node known to have GPUs, even when the
        // `gpu` dimension is not in `match`.
        let Some(total) = node.gpus_total else {
            return false;
        };
        if total == 0 {
            return false;
        }
        if policy.match_dims.gpu {
            let Some(free) = node.free_gpus() else {
                return false;
            };
            let reserved_gpus = u32::try_from(reserved.gpus).unwrap_or(u32::MAX);
            if free.saturating_sub(reserved_gpus) < request.gpus {
                return false;
            }
        }
    }
    true
}

/// A candidate `(partition, node)` pair.
struct Candidate<'a> {
    pool_index: usize,
    partition: &'a str,
    node: &'a NodeInfo,
    free_mem: u64,
    free_cpus: u64,
    free_gpus: u64,
    mem_alloc_num: u64,
    mem_alloc_den: u64,
    mem_unknown: bool,
    cpu_alloc_num: u64,
    cpu_alloc_den: u64,
    cpu_unknown: bool,
    gpu_alloc_num: u64,
    gpu_alloc_den: u64,
    gpu_unknown: bool,
}

fn candidate_metrics<'a>(
    pool_index: usize,
    partition: &'a str,
    node: &'a NodeInfo,
    state: &PlacementState,
) -> Candidate<'a> {
    let reserved = state.reserved_on(&node.name);
    let free_mem = node
        .free_memory_mb()
        .map(|v| v.saturating_sub(reserved.memory_mb))
        .unwrap_or(0);
    let free_cpus = node
        .free_cpus()
        .map(|v| u64::from(v).saturating_sub(reserved.cpus))
        .unwrap_or(0);
    let free_gpus = node
        .free_gpus()
        .map(|v| u64::from(v).saturating_sub(reserved.gpus))
        .unwrap_or(0);
    let mem_alloc_den = node.mem_total_mb;
    let (mem_alloc_num, mem_unknown) = match node.mem_allocated_mb {
        Some(alloc) if mem_alloc_den > 0 => (alloc.saturating_add(reserved.memory_mb), false),
        _ => (0, true),
    };
    let cpu_alloc_den = u64::from(node.cpus_total);
    let (cpu_alloc_num, cpu_unknown) = match node.cpus_allocated {
        Some(alloc) if cpu_alloc_den > 0 => (u64::from(alloc).saturating_add(reserved.cpus), false),
        _ => (0, true),
    };
    let gpu_alloc_den = u64::from(node.gpus_total.unwrap_or(0));
    let (gpu_alloc_num, gpu_unknown) = match node.gpus_allocated {
        Some(alloc) if gpu_alloc_den > 0 => (u64::from(alloc).saturating_add(reserved.gpus), false),
        _ => (0, true),
    };
    Candidate {
        pool_index,
        partition,
        node,
        free_mem,
        free_cpus,
        free_gpus,
        mem_alloc_num,
        mem_alloc_den,
        mem_unknown,
        cpu_alloc_num,
        cpu_alloc_den,
        cpu_unknown,
        gpu_alloc_num,
        gpu_alloc_den,
        gpu_unknown,
    }
}

/// Compare two allocation fractions (ascending). Unknown fractions sort
/// after every known fraction; numerator/denominator comparison is exact
/// (no floating point).
fn cmp_fraction(
    a_num: u64,
    a_den: u64,
    a_unknown: bool,
    b_num: u64,
    b_den: u64,
    b_unknown: bool,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a_unknown, b_unknown) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let left = u128::from(a_num) * u128::from(b_den);
            let right = u128::from(b_num) * u128::from(a_den);
            left.cmp(&right)
        }
    }
}

/// Select one `(partition, node)` from a validated snapshot.
///
/// Candidates are usable nodes in an effective pool partition that fit the
/// per-element request (after in-flight reservations). `first-fit` walks
/// pool order then node name; `most-free` and `least-allocated` rank all
/// candidates with the documented deterministic tie-breakers.
pub fn select_node(
    snapshot: &BTreeMap<String, NodeInfo>,
    policy: &ValidatedPlacement,
    request: &PlacementRequest,
    pool: &[String],
    state: &PlacementState,
) -> SelectionOutcome {
    let mut candidates: Vec<Candidate<'_>> = Vec::new();
    for (pool_index, partition) in pool.iter().enumerate() {
        for node in snapshot.values() {
            if !node.usable || !node.in_partition(partition) {
                continue;
            }
            if node_fits(node, request, policy, state) {
                candidates.push(candidate_metrics(pool_index, partition, node, state));
                if policy.strategy == PlacementStrategy::FirstFit {
                    break;
                }
            }
        }
        if policy.strategy == PlacementStrategy::FirstFit && !candidates.is_empty() {
            break;
        }
    }
    if candidates.is_empty() {
        return SelectionOutcome::NoCandidate {
            reason: no_candidate_reason(policy, request, pool, snapshot),
        };
    }
    match policy.strategy {
        PlacementStrategy::FirstFit => {
            // Already in (pool_index, node name) order because snapshot is
            // a BTreeMap and the outer loop is pool order.
            let chosen = &candidates[0];
            SelectionOutcome::Selected {
                partition: chosen.partition.to_string(),
                node: chosen.node.name.clone(),
            }
        }
        PlacementStrategy::MostFree => {
            candidates.sort_by(|a, b| {
                b.free_mem
                    .cmp(&a.free_mem)
                    .then_with(|| b.free_cpus.cmp(&a.free_cpus))
                    .then_with(|| b.free_gpus.cmp(&a.free_gpus))
                    .then_with(|| a.pool_index.cmp(&b.pool_index))
                    .then_with(|| a.node.name.cmp(&b.node.name))
            });
            let chosen = &candidates[0];
            SelectionOutcome::Selected {
                partition: chosen.partition.to_string(),
                node: chosen.node.name.clone(),
            }
        }
        PlacementStrategy::LeastAllocated => {
            candidates.sort_by(|a, b| {
                cmp_fraction(
                    a.mem_alloc_num,
                    a.mem_alloc_den,
                    a.mem_unknown,
                    b.mem_alloc_num,
                    b.mem_alloc_den,
                    b.mem_unknown,
                )
                .then_with(|| {
                    cmp_fraction(
                        a.cpu_alloc_num,
                        a.cpu_alloc_den,
                        a.cpu_unknown,
                        b.cpu_alloc_num,
                        b.cpu_alloc_den,
                        b.cpu_unknown,
                    )
                })
                .then_with(|| {
                    cmp_fraction(
                        a.gpu_alloc_num,
                        a.gpu_alloc_den,
                        a.gpu_unknown,
                        b.gpu_alloc_num,
                        b.gpu_alloc_den,
                        b.gpu_unknown,
                    )
                })
                .then_with(|| a.pool_index.cmp(&b.pool_index))
                .then_with(|| a.node.name.cmp(&b.node.name))
            });
            let chosen = &candidates[0];
            SelectionOutcome::Selected {
                partition: chosen.partition.to_string(),
                node: chosen.node.name.clone(),
            }
        }
    }
}

fn no_candidate_reason(
    policy: &ValidatedPlacement,
    request: &PlacementRequest,
    pool: &[String],
    snapshot: &BTreeMap<String, NodeInfo>,
) -> String {
    let usable_in_pool: usize = snapshot
        .values()
        .filter(|node| {
            node.usable
                && pool
                    .iter()
                    .any(|partition| node.in_partition(partition.as_str()))
        })
        .count();
    let mut request_bits = vec![format!("cpus={}", request.cpus)];
    if let Some(mb) = request.memory_mb {
        request_bits.push(format!("memory={mb}MB"));
    }
    if request.gpus > 0 {
        request_bits.push(format!("gpus={}", request.gpus));
    }
    format!(
        "no usable eligible node in pool [{}] fits {} under match [{}] ({} usable \
         node(s) in pool)",
        pool.join(", "),
        request_bits.join(", "),
        policy.match_dims.names().join(", "),
        usable_in_pool
    )
}

/// Decide placement for one submission, applying the configured fallback
/// when probing failed or no candidate fits.
///
/// `snapshot` is the probe result: `Ok` with the parsed inventory or `Err`
/// with the probe failure message (after bounded retries). On a successful
/// node selection `state` receives the reservation (per-element request ×
/// `elements`); fallbacks carry no reservation.
#[allow(clippy::too_many_arguments)]
pub fn decide_placement(
    policy: &ValidatedPlacement,
    rule_name: &str,
    rule: &Rule,
    rule_partition: Option<&str>,
    profile_partition: Option<&str>,
    elements: usize,
    snapshot: Result<&BTreeMap<String, NodeInfo>, String>,
    state: &mut PlacementState,
) -> Result<PlacementDecision, String> {
    let strategy = Some(policy.strategy.as_str().to_string());
    let request = PlacementRequest::from_rule(rule)?;

    // `respect_rule_partition = true` narrows the pool to the rule's own
    // partition (which must belong to the configured pool).
    let effective_pool: Vec<String> = match (policy.respect_rule_partition, rule_partition) {
        (true, Some(rule_part)) => {
            if policy.partitions.iter().any(|p| p == rule_part) {
                vec![rule_part.to_string()]
            } else {
                return fallback_decision(
                    policy,
                    rule_name,
                    rule_partition,
                    profile_partition,
                    &policy.partitions,
                    strategy,
                    format!(
                        "rule partition '{rule_part}' is not in the placement pool [{}]",
                        policy.partitions.join(", ")
                    ),
                );
            }
        }
        _ => policy.partitions.clone(),
    };

    let snapshot = match snapshot {
        Ok(snapshot) => snapshot,
        Err(reason) => {
            return fallback_decision(
                policy,
                rule_name,
                rule_partition,
                profile_partition,
                &effective_pool,
                strategy,
                format!("probe failed: {reason}"),
            );
        }
    };

    // Validate the whole snapshot against the configured pool before any
    // selection: a truncated probe must never produce a partial selection.
    if let Err(reason) = validate_snapshot_coverage(snapshot, &policy.partitions) {
        return fallback_decision(
            policy,
            rule_name,
            rule_partition,
            profile_partition,
            &effective_pool,
            strategy,
            reason,
        );
    }

    match select_node(snapshot, policy, &request, &effective_pool, state) {
        SelectionOutcome::Selected { partition, node } => {
            let reservation = state.reserve(&node, &partition, rule_name, &request, elements);
            Ok(PlacementDecision {
                partition,
                node,
                source: SOURCE_PLACEMENT.to_string(),
                strategy,
                fallback_reason: None,
                reservation: Some(reservation),
            })
        }
        SelectionOutcome::NoCandidate { reason } => fallback_decision(
            policy,
            rule_name,
            rule_partition,
            profile_partition,
            &effective_pool,
            strategy,
            reason,
        ),
    }
}

/// Build the configured fallback decision, or fail closed for `fallback = "fail"`.
/// `scheduler_pool` is the rule's effective pool (rule partition narrowing
/// applied when valid) handed to the scheduler in `scheduler` fallback mode.
#[allow(clippy::too_many_arguments)]
fn fallback_decision(
    policy: &ValidatedPlacement,
    rule_name: &str,
    rule_partition: Option<&str>,
    profile_partition: Option<&str>,
    scheduler_pool: &[String],
    strategy: Option<String>,
    reason: String,
) -> Result<PlacementDecision, String> {
    match policy.fallback {
        PlacementFallback::Fail => Err(format!(
            "placement failed for rule '{rule_name}': {reason}; fallback = \"fail\" — \
             no job was submitted (fix [cluster.placement], the probe, or the pool)"
        )),
        PlacementFallback::ProfilePartition => {
            let partition = rule_partition.or(profile_partition);
            Ok(PlacementDecision {
                partition: partition.unwrap_or(SCHEDULER_NODE).to_string(),
                node: SCHEDULER_NODE.to_string(),
                source: SOURCE_FALLBACK_PROFILE_PARTITION.to_string(),
                strategy,
                fallback_reason: Some(reason),
                reservation: None,
            })
        }
        PlacementFallback::Scheduler => Ok(PlacementDecision {
            partition: scheduler_pool.join(","),
            node: SCHEDULER_NODE.to_string(),
            source: SOURCE_FALLBACK_SCHEDULER.to_string(),
            strategy,
            fallback_reason: Some(reason),
            reservation: None,
        }),
    }
}

/// Scheduler-native CLI override arguments for a placement decision,
/// inserted before the script path by the submit adapters.
///
/// - `source = "placement"`: chosen partition + node pin, per scheduler:
///   - Slurm: `--partition=<p> [--nodelist=<n>]`
///   - PBS: `-q <p> [-l host=<n>]`
///   - SGE: `-q <p> [-l h=<n>]`
///   - LSF: `-q <p> [-m <n>]`
/// - `source = "fallback:scheduler"`: the pool as the scheduler's native
///   multi-partition/queue request (no node pin):
///   - Slurm: `--partition=p1,p2`
///   - SGE: `-q p1,p2`
///   - LSF: `-q "p1 p2"` (one argument containing spaces)
/// - any other source (existing precedence / scheduler default): no
///   arguments — the rendered script already carries the partition.
///
/// Global `extra_args` stay in the script appended last, preserving their
/// historical last-wins override behavior.
pub fn placement_override_args(
    backend: ClusterBackend,
    decision: &PlacementDecision,
) -> Vec<String> {
    let node_pin = decision.node_pin();
    match decision.source.as_str() {
        SOURCE_PLACEMENT => match backend {
            ClusterBackend::Slurm => {
                let mut args = vec![format!("--partition={}", decision.partition)];
                if let Some(node) = node_pin {
                    args.push(format!("--nodelist={node}"));
                }
                args
            }
            ClusterBackend::Pbs => {
                let mut args = vec!["-q".to_string(), decision.partition.clone()];
                if let Some(node) = node_pin {
                    args.push("-l".to_string());
                    args.push(format!("host={node}"));
                }
                args
            }
            ClusterBackend::Sge => {
                let mut args = vec!["-q".to_string(), decision.partition.clone()];
                if let Some(node) = node_pin {
                    args.push("-l".to_string());
                    args.push(format!("h={node}"));
                }
                args
            }
            ClusterBackend::Lsf => {
                let mut args = vec!["-q".to_string(), decision.partition.clone()];
                if let Some(node) = node_pin {
                    args.push("-m".to_string());
                    args.push(node.to_string());
                }
                args
            }
            _ => Vec::new(),
        },
        SOURCE_FALLBACK_SCHEDULER => match backend {
            ClusterBackend::Slurm => vec![format!("--partition={}", decision.partition)],
            ClusterBackend::Sge => vec!["-q".to_string(), decision.partition.clone()],
            ClusterBackend::Lsf => vec!["-q".to_string(), decision.partition.replace(',', " ")],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Namespace for probe parsers and the probe failure type.
pub mod probes {
    use super::*;

    /// Why a probe attempt failed.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ProbeFailure {
        /// Attempts made (bounded by [`PROBE_ATTEMPTS`]).
        pub attempts: u32,
        /// Last concrete failure message.
        pub message: String,
    }

    impl std::fmt::Display for ProbeFailure {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            if self.attempts > 1 {
                write!(
                    f,
                    "{} (after {} attempts)",
                    self.message.trim_end_matches('.'),
                    self.attempts
                )
            } else {
                write!(f, "{}", self.message)
            }
        }
    }

    /// Parse `scontrol show node -o` output (`slurm`).
    ///
    /// Required fields per node: `NodeName`, `CPUTot`, `CPUAlloc`,
    /// `RealMemory`, `State`, `Partitions`. Usable states: base state
    /// `IDLE`, `MIXED`, or `ALLOCATED` with no `DRAIN`/`DRAINING`/`DOWN`/
    /// `FAIL`/`NOT_RESPONDING` flag (e.g. `IDLE+DRAIN` is excluded).
    /// Free memory is `RealMemory - max(AllocMem, AllocTRES mem)` (MB),
    /// matching Slurm's scheduler allocation accounting. GPUs come from
    /// `CfgTRES gres/gpu` (fallback `Gres gpu:<model>:<n>`); allocated GPUs
    /// from `AllocTRES gres/gpu` (absent key = 0 when GPUs are known).
    pub fn parse_slurm_nodes(text: &str) -> Result<BTreeMap<String, NodeInfo>, String> {
        let mut nodes = BTreeMap::new();
        for (line_no, raw_line) in text.lines().enumerate() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if !line.starts_with("NodeName=") {
                return Err(format!(
                    "malformed scontrol node output at line {}: expected a NodeName= record",
                    line_no + 1
                ));
            }
            let attrs = parse_key_values_line(line);
            let name = attrs
                .get("NodeName")
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    format!(
                        "malformed scontrol node at line {}: missing NodeName",
                        line_no + 1
                    )
                })?
                .clone();
            let cpus_total = parse_required_u32(&attrs, "CPUTot", &name)?;
            let cpus_allocated = parse_required_u32(&attrs, "CPUAlloc", &name)?;
            let mem_total_raw = attrs
                .get("RealMemory")
                .ok_or_else(|| format!("malformed scontrol node '{name}': missing RealMemory"))?;
            let mem_total_mb = parse_memory_mb_lenient(mem_total_raw).ok_or_else(|| {
                format!("malformed scontrol node '{name}': unparseable RealMemory")
            })?;
            let state_raw = attrs
                .get("State")
                .ok_or_else(|| format!("malformed scontrol node '{name}': missing State"))?;
            let usable = slurm_state_usable(state_raw);
            let partitions_raw = attrs
                .get("Partitions")
                .ok_or_else(|| format!("malformed scontrol node '{name}': missing Partitions"))?;
            let partitions: BTreeSet<String> = partitions_raw
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string)
                .collect();
            if partitions.is_empty() {
                return Err(format!(
                    "malformed scontrol node '{name}': empty Partitions list"
                ));
            }
            let cfg_tres = parse_tres(attrs.get("CfgTRES"));
            let alloc_tres = attrs.get("AllocTRES").map(|v| parse_tres(Some(v)));
            let gpus_total = slurm_gpu_total(&attrs, &cfg_tres);
            let gpus_allocated = gpus_total.and_then(|_| {
                alloc_tres.as_ref().map(|tres| {
                    tres.get("gres/gpu")
                        .and_then(|v| v.parse::<u32>().ok())
                        .unwrap_or(0)
                })
            });
            let alloc_mem_field = attrs
                .get("AllocMem")
                .and_then(|v| parse_memory_mb_lenient(v));
            let alloc_mem_tres = alloc_tres
                .as_ref()
                .and_then(|tres| tres.get("mem"))
                .and_then(|v| parse_memory_mb_lenient(v));
            let mem_allocated_mb = match (alloc_mem_field, alloc_mem_tres) {
                (Some(a), Some(t)) => Some(a.max(t)),
                (Some(a), None) => Some(a),
                (None, Some(t)) => Some(t),
                (None, None) => None,
            };
            let info = NodeInfo {
                name: name.clone(),
                partitions,
                unrestricted_partitions: false,
                usable,
                cpus_total,
                cpus_allocated: Some(cpus_allocated),
                mem_total_mb,
                mem_allocated_mb,
                gpus_total,
                gpus_allocated,
            };
            if nodes.insert(name.clone(), info).is_some() {
                return Err(format!(
                    "malformed scontrol output: duplicate node '{name}'"
                ));
            }
        }
        if nodes.is_empty() {
            return Err("scontrol returned an empty node inventory".to_string());
        }
        Ok(nodes)
    }

    fn parse_required_u32(
        attrs: &BTreeMap<String, String>,
        key: &str,
        node: &str,
    ) -> Result<u32, String> {
        let raw = attrs
            .get(key)
            .ok_or_else(|| format!("malformed scontrol node '{node}': missing {key}"))?;
        raw.parse::<u32>()
            .map_err(|_| format!("malformed scontrol node '{node}': unparseable {key}='{raw}'"))
    }

    /// Exact SLURM usable-state rule.
    fn slurm_state_usable(raw: &str) -> bool {
        let mut parts = raw.split('+').map(|p| p.trim().to_ascii_uppercase());
        let base = parts.next().unwrap_or_default();
        if !matches!(base.as_str(), "IDLE" | "MIXED" | "ALLOCATED") {
            return false;
        }
        !parts.any(|flag| {
            matches!(
                flag.as_str(),
                "DRAIN" | "DRAINING" | "DOWN" | "FAIL" | "FAILING" | "NOT_RESPONDING"
            )
        })
    }

    fn parse_tres(raw: Option<&String>) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        if let Some(raw) = raw {
            for item in raw.split(',') {
                if let Some((key, value)) = item.split_once('=') {
                    map.insert(key.trim().to_string(), value.trim().to_string());
                }
            }
        }
        map
    }

    fn slurm_gpu_total(
        attrs: &BTreeMap<String, String>,
        cfg_tres: &BTreeMap<String, String>,
    ) -> Option<u32> {
        if let Some(raw) = cfg_tres.get("gres/gpu") {
            return raw.parse::<u32>().ok();
        }
        let gres = attrs.get("Gres")?;
        if gres.eq_ignore_ascii_case("(null)") || gres.trim().is_empty() {
            return None;
        }
        let mut total: Option<u32> = None;
        for entry in gres.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let mut segments = entry.split(':');
            let kind = segments.next().unwrap_or_default();
            if !kind.eq_ignore_ascii_case("gpu") && !kind.eq_ignore_ascii_case("gres/gpu") {
                continue;
            }
            // `gpu:4` (count last) or `gpu:tesla:4` (model then count).
            let count = entry
                .rsplit(':')
                .next()
                .and_then(|v| v.parse::<u32>().ok())?;
            total = Some(total.unwrap_or(0).saturating_add(count));
        }
        total
    }

    /// Parse `pbsnodes -a` output (`pbs`) in PBS Pro/Torque text form, or
    /// JSON when the output is a recognized PBS JSON document.
    ///
    /// Required per node: `state`, CPU total (`resources_available.ncpus`
    /// or `pcpus`), memory total (`resources_available.mem`). CPU/memory/
    /// GPU allocated figures are read from `resources_assigned.*`; when
    /// absent they stay unknown and a dimension in `match` fails closed.
    /// Queue membership comes from the node `queue` attribute; an
    /// unassociated node (no `queue` attribute) is eligible for every pool
    /// partition per PBS semantics. Usable states: only `free`, `busy`,
    /// `job-exclusive`, `job-shared`, `time-shared` (any other token —
    /// down, offline, stale, unknown, provisioning, … — excludes the node).
    pub fn parse_pbsnodes_nodes(
        text: &str,
        pool: &[String],
    ) -> Result<BTreeMap<String, NodeInfo>, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("pbsnodes returned empty output".to_string());
        }
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            return parse_pbsnodes_json(trimmed, pool);
        }
        let mut nodes = BTreeMap::new();
        let mut current_name: Option<String> = None;
        let mut current_attrs: BTreeMap<String, String> = BTreeMap::new();
        let flush = |name: &str,
                     attrs: &BTreeMap<String, String>,
                     nodes: &mut BTreeMap<String, NodeInfo>|
         -> Result<(), String> {
            let info = pbs_node_from_attrs(name, attrs, pool)?;
            if nodes.insert(name.to_string(), info).is_some() {
                return Err(format!("pbsnodes returned duplicate node '{name}'"));
            }
            Ok(())
        };
        for (line_no, raw_line) in text.lines().enumerate() {
            let line = raw_line.trim_end();
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some((key, value)) = trimmed.split_once('=') {
                if current_name.is_none() {
                    return Err(format!(
                        "malformed pbsnodes output at line {}: attribute outside a node block",
                        line_no + 1
                    ));
                }
                current_attrs.insert(key.trim().to_string(), value.trim().to_string());
            } else {
                // A new node header (node name only). A non-indented line
                // without '=' is a node name in both PBS Pro and Torque.
                if trimmed.split_whitespace().count() != 1 {
                    return Err(format!(
                        "malformed pbsnodes output at line {}: expected a node name or key = value",
                        line_no + 1
                    ));
                }
                if let Some(prev) = current_name.take() {
                    flush(&prev, &current_attrs, &mut nodes)?;
                    current_attrs.clear();
                }
                current_name = Some(trimmed.to_string());
            }
        }
        if let Some(prev) = current_name {
            flush(&prev, &current_attrs, &mut nodes)?;
        }
        if nodes.is_empty() {
            return Err("pbsnodes returned no node blocks".to_string());
        }
        Ok(nodes)
    }

    fn pbs_lookup<'a>(attrs: &'a BTreeMap<String, String>, keys: &[&str]) -> Option<&'a str> {
        for prefix in ["", "attributes."] {
            for key in keys {
                let full = format!("{prefix}{key}");
                if let Some(value) = attrs.get(&full) {
                    return Some(value.as_str());
                }
            }
        }
        None
    }

    fn pbs_node_from_attrs(
        name: &str,
        attrs: &BTreeMap<String, String>,
        pool: &[String],
    ) -> Result<NodeInfo, String> {
        let state = pbs_lookup(attrs, &["state"])
            .ok_or_else(|| format!("malformed pbsnodes node '{name}': missing state"))?;
        let usable = pbs_state_usable(state);
        let cpus_total_raw = pbs_lookup(attrs, &["resources_available.ncpus", "pcpus"])
            .ok_or_else(|| {
                format!("malformed pbsnodes node '{name}': missing resources_available.ncpus")
            })?;
        let cpus_total = cpus_total_raw.parse::<u32>().map_err(|_| {
            format!("malformed pbsnodes node '{name}': unparseable CPU count '{cpus_total_raw}'")
        })?;
        let mem_total_raw = pbs_lookup(attrs, &["resources_available.mem"]).ok_or_else(|| {
            format!("malformed pbsnodes node '{name}': missing resources_available.mem")
        })?;
        let mem_total_mb = parse_memory_mb_lenient(mem_total_raw).ok_or_else(|| {
            format!("malformed pbsnodes node '{name}': unparseable memory '{mem_total_raw}'")
        })?;
        let cpus_allocated = pbs_lookup(attrs, &["resources_assigned.ncpus"])
            .map(|v| v.parse::<u32>())
            .transpose()
            .map_err(|_| {
                format!("malformed pbsnodes node '{name}': unparseable resources_assigned.ncpus")
            })?;
        let mem_allocated_mb = pbs_lookup(attrs, &["resources_assigned.mem"])
            .map(|v| {
                parse_memory_mb_lenient(v).ok_or_else(|| {
                    format!("malformed pbsnodes node '{name}': unparseable resources_assigned.mem")
                })
            })
            .transpose()?;
        let gpus_total = pbs_lookup(
            attrs,
            &["resources_available.ngpus", "resources_available.gpus"],
        )
        .map(|v| v.parse::<u32>())
        .transpose()
        .map_err(|_| format!("malformed pbsnodes node '{name}': unparseable GPU total"))?;
        let gpus_allocated = pbs_lookup(
            attrs,
            &["resources_assigned.ngpus", "resources_assigned.gpus"],
        )
        .map(|v| v.parse::<u32>())
        .transpose()
        .map_err(|_| format!("malformed pbsnodes node '{name}': unparseable GPU allocation"))?;
        let queue = pbs_lookup(attrs, &["queue"]).unwrap_or("").trim();
        let (partitions, unrestricted_partitions) = if queue.is_empty() {
            let _ = pool; // unassociated nodes are eligible for every pool partition
            (BTreeSet::new(), true)
        } else {
            (
                queue
                    .split(',')
                    .map(str::trim)
                    .filter(|q| !q.is_empty())
                    .map(str::to_string)
                    .collect(),
                false,
            )
        };
        Ok(NodeInfo {
            name: name.to_string(),
            partitions,
            unrestricted_partitions,
            usable,
            cpus_total,
            cpus_allocated,
            mem_total_mb,
            mem_allocated_mb,
            gpus_total,
            gpus_allocated,
        })
    }

    fn pbs_state_usable(raw: &str) -> bool {
        let tokens: Vec<String> = raw
            .split([',', ' '])
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .collect();
        !tokens.is_empty()
            && tokens.iter().all(|t| {
                matches!(
                    t.as_str(),
                    "free" | "busy" | "job-exclusive" | "job-shared" | "time-shared"
                )
            })
    }

    fn parse_pbsnodes_json(
        text: &str,
        pool: &[String],
    ) -> Result<BTreeMap<String, NodeInfo>, String> {
        let value: serde_json::Value = serde_json::from_str(text)
            .map_err(|e| format!("pbsnodes JSON output is not valid JSON: {e}"))?;
        let mut entries: Vec<(String, BTreeMap<String, String>)> = Vec::new();
        let collect_object = |name: Option<String>,
                              obj: &serde_json::Map<String, serde_json::Value>,
                              entries: &mut Vec<(String, BTreeMap<String, String>)>|
         -> Result<(), String> {
            let mut flat = BTreeMap::new();
            flatten_json_object(obj, "", &mut flat);
            let node_name = name
                .or_else(|| pbs_lookup(&flat, &["name", "Mom", "id", "Host"]).map(str::to_string))
                .ok_or_else(|| "pbsnodes JSON node has no name field".to_string())?;
            entries.push((node_name, flat));
            Ok(())
        };
        match &value {
            serde_json::Value::Object(root) => {
                let nodes = root
                    .get("nodes")
                    .or_else(|| root.get("pbsnodes"))
                    .unwrap_or(&value);
                match nodes {
                    serde_json::Value::Object(map) => {
                        // Either `{ "node1": { ... }, ... }` or a single
                        // node object (has state/resources_* keys itself).
                        let looks_like_single = map
                            .keys()
                            .any(|k| k == "state" || k.starts_with("resources_available"));
                        if looks_like_single {
                            collect_object(None, map, &mut entries)?;
                        } else {
                            for (name, node) in map {
                                let serde_json::Value::Object(obj) = node else {
                                    return Err(format!(
                                        "pbsnodes JSON node '{name}' is not an object"
                                    ));
                                };
                                collect_object(Some(name.clone()), obj, &mut entries)?;
                            }
                        }
                    }
                    serde_json::Value::Array(array) => {
                        for node in array {
                            let serde_json::Value::Object(obj) = node else {
                                return Err("pbsnodes JSON node entry is not an object".to_string());
                            };
                            collect_object(None, obj, &mut entries)?;
                        }
                    }
                    _ => return Err("pbsnodes JSON has no recognized nodes container".to_string()),
                }
            }
            serde_json::Value::Array(array) => {
                for node in array {
                    let serde_json::Value::Object(obj) = node else {
                        return Err("pbsnodes JSON node entry is not an object".to_string());
                    };
                    collect_object(None, obj, &mut entries)?;
                }
            }
            _ => return Err("pbsnodes JSON output has an unrecognized shape".to_string()),
        }
        if entries.is_empty() {
            return Err("pbsnodes JSON returned no nodes".to_string());
        }
        let mut nodes = BTreeMap::new();
        for (name, attrs) in entries {
            let info = pbs_node_from_attrs(&name, &attrs, pool)?;
            if nodes.insert(name.clone(), info).is_some() {
                return Err(format!("pbsnodes JSON returned duplicate node '{name}'"));
            }
        }
        Ok(nodes)
    }

    fn flatten_json_object(
        obj: &serde_json::Map<String, serde_json::Value>,
        prefix: &str,
        out: &mut BTreeMap<String, String>,
    ) {
        for (key, value) in obj {
            let full = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            match value {
                serde_json::Value::Object(child) => flatten_json_object(child, &full, out),
                serde_json::Value::String(s) => {
                    out.insert(full, s.clone());
                }
                serde_json::Value::Number(n) => {
                    out.insert(full, n.to_string());
                }
                serde_json::Value::Bool(b) => {
                    out.insert(full, b.to_string());
                }
                _ => {}
            }
        }
    }

    /// Parse `qhost -q -F` output (`sge`).
    ///
    /// Host rows provide `NCPU`, `MEMTOT`, and `MEMUSE` (memory free =
    /// MEMTOT - MEMUSE). Queue lines (`<qname> <type> <reserved>/<used>/
    /// <available>`) supply partition membership and used slots (CPU
    /// allocated = sum of used slots, capped at NCPU; unknown when the host
    /// has no queue lines). Full-format resource lines may expose
    /// `hc:gpu=<available>[/<total>]`; only a numeric host `gpu` resource
    /// is recognized — scheduler-config-specific GPU complexes (e.g. `cuda`)
    /// stay unknown and therefore do not satisfy a GPU request. A host row
    /// with `-` in its CPU/memory fields is unreachable and not usable.
    pub fn parse_qhost_nodes(text: &str) -> Result<BTreeMap<String, NodeInfo>, String> {
        struct Builder {
            name: String,
            useful: bool,
            cpus_total: u32,
            mem_total_mb: u64,
            mem_allocated_mb: Option<u64>,
            queues: BTreeSet<String>,
            used_slots: u64,
            saw_queue_line: bool,
            gpus_total: Option<u32>,
            gpus_allocated: Option<u32>,
        }
        impl Builder {
            fn finish(self) -> NodeInfo {
                let cpus_allocated = if self.saw_queue_line {
                    Some(
                        u32::try_from(self.used_slots.min(u64::from(self.cpus_total)))
                            .unwrap_or(self.cpus_total),
                    )
                } else {
                    None
                };
                NodeInfo {
                    name: self.name,
                    partitions: self.queues,
                    unrestricted_partitions: false,
                    usable: self.useful,
                    cpus_total: self.cpus_total,
                    cpus_allocated,
                    mem_total_mb: self.mem_total_mb,
                    mem_allocated_mb: self.mem_allocated_mb,
                    gpus_total: self.gpus_total,
                    gpus_allocated: self.gpus_allocated,
                }
            }
        }

        let mut lines = text.lines().enumerate();
        let mut header: Option<BTreeMap<String, usize>> = None;
        for (line_no, raw) in lines.by_ref() {
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            let upper = line.to_ascii_uppercase();
            if upper.split_whitespace().next() == Some("HOSTNAME") {
                let mut map = BTreeMap::new();
                for (idx, token) in line.split_whitespace().enumerate() {
                    map.insert(token.to_ascii_uppercase(), idx);
                }
                header = Some(map);
                break;
            }
            return Err(format!(
                "malformed qhost output at line {}: expected the HOSTNAME header",
                line_no + 1
            ));
        }
        let header = header.ok_or_else(|| "qhost output has no HOSTNAME header".to_string())?;
        let host_col = *header.get("HOSTNAME").unwrap_or(&0);
        let ncpu_col = header
            .get("NCPU")
            .copied()
            .ok_or_else(|| "malformed qhost header: missing NCPU column".to_string())?;
        let memtot_col = header
            .get("MEMTOT")
            .copied()
            .ok_or_else(|| "malformed qhost header: missing MEMTOT column".to_string())?;
        let memuse_col = header
            .get("MEMUSE")
            .copied()
            .ok_or_else(|| "malformed qhost header: missing MEMUSE column".to_string())?;

        let mut nodes = BTreeMap::new();
        let mut current: Option<Builder> = None;
        let mut saw_separator = false;
        for (line_no, raw) in lines {
            let is_indented = raw.starts_with(char::is_whitespace);
            let line = raw.trim();
            if line.is_empty() {
                continue;
            }
            if !is_indented && line.chars().all(|c| c == '-' || c == '=' || c == ' ') {
                saw_separator = true;
                continue;
            }
            if !saw_separator && line.starts_with('-') {
                saw_separator = true;
                continue;
            }
            if is_indented {
                let builder = current.as_mut().ok_or_else(|| {
                    format!(
                        "malformed qhost output at line {}: continuation line outside a host row",
                        line_no + 1
                    )
                })?;
                let tokens: Vec<&str> = line.split_whitespace().collect();
                if let Some(slots_idx) = tokens.iter().position(|t| parse_slot_triple(t).is_some())
                {
                    let qname = tokens.first().copied().unwrap_or_default();
                    if qname.is_empty() || qname.contains('=') {
                        return Err(format!(
                            "malformed qhost queue line at line {}: '{line}'",
                            line_no + 1
                        ));
                    }
                    let (_, used, _) = parse_slot_triple(tokens[slots_idx]).unwrap_or((0, 0, 0));
                    builder.queues.insert(qname.to_string());
                    builder.used_slots = builder.used_slots.saturating_add(u64::from(used));
                    builder.saw_queue_line = true;
                    continue;
                }
                // Resource lines: `<prefix>:<name>=<value>` (possibly
                // several tokens per line).
                for token in tokens {
                    let Some((left, value)) = token.split_once('=') else {
                        continue;
                    };
                    let name = left.rsplit(':').next().unwrap_or(left);
                    if name.eq_ignore_ascii_case("gpu")
                        && let Some((avail, total)) = parse_qhost_gpu_value(value)
                    {
                        let total = total.unwrap_or(avail).max(avail);
                        builder.gpus_total = Some(total);
                        builder.gpus_allocated = Some(total.saturating_sub(avail));
                    }
                }
                continue;
            }
            // Host row.
            if let Some(prev) = current.take() {
                let info = prev.finish();
                if nodes.insert(info.name.clone(), info).is_some() {
                    return Err(format!("qhost returned duplicate host '{}'", line_no + 1));
                }
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            let host = tokens
                .get(host_col)
                .copied()
                .ok_or_else(|| format!("malformed qhost host row at line {}", line_no + 1))?;
            if host == "global" {
                continue;
            }
            let max_col = host_col.max(ncpu_col).max(memtot_col).max(memuse_col);
            if tokens.len() <= max_col {
                return Err(format!(
                    "malformed qhost host row at line {}: expected at least {} columns, found {}",
                    line_no + 1,
                    max_col + 1,
                    tokens.len()
                ));
            }
            let ncpu_tok = tokens[ncpu_col];
            let memtot_tok = tokens[memtot_col];
            let memuse_tok = tokens[memuse_col];
            if ncpu_tok == "-" || memtot_tok == "-" || memuse_tok == "-" {
                current = Some(Builder {
                    name: host.to_string(),
                    useful: false,
                    cpus_total: 0,
                    mem_total_mb: 0,
                    mem_allocated_mb: None,
                    queues: BTreeSet::new(),
                    used_slots: 0,
                    saw_queue_line: false,
                    gpus_total: None,
                    gpus_allocated: None,
                });
                continue;
            }
            let cpus_total = ncpu_tok.parse::<u32>().map_err(|_| {
                format!(
                    "malformed qhost host row at line {}: unparseable NCPU '{ncpu_tok}'",
                    line_no + 1
                )
            })?;
            let mem_total_mb = parse_memory_mb_lenient(memtot_tok).ok_or_else(|| {
                format!(
                    "malformed qhost host row at line {}: unparseable MEMTOT '{memtot_tok}'",
                    line_no + 1
                )
            })?;
            let mem_used_mb = parse_memory_mb_lenient(memuse_tok).ok_or_else(|| {
                format!(
                    "malformed qhost host row at line {}: unparseable MEMUSE '{memuse_tok}'",
                    line_no + 1
                )
            })?;
            current = Some(Builder {
                name: host.to_string(),
                useful: cpus_total > 0,
                cpus_total,
                mem_total_mb,
                mem_allocated_mb: Some(mem_used_mb),
                queues: BTreeSet::new(),
                used_slots: 0,
                saw_queue_line: false,
                gpus_total: None,
                gpus_allocated: None,
            });
        }
        if let Some(prev) = current {
            let info = prev.finish();
            if nodes.insert(info.name.clone(), info).is_some() {
                return Err("qhost returned duplicate hosts".to_string());
            }
        }
        if nodes.is_empty() {
            return Err("qhost returned no host rows".to_string());
        }
        Ok(nodes)
    }

    fn parse_slot_triple(token: &str) -> Option<(u32, u32, u32)> {
        let mut parts = token.split('/');
        let reserved = parts.next()?.parse::<u32>().ok()?;
        let used = parts.next()?.parse::<u32>().ok()?;
        let available = parts.next()?.parse::<u32>().ok()?;
        if parts.next().is_some() {
            return None;
        }
        Some((reserved, used, available))
    }

    /// Parse a `qhost -F` GPU value: `avail`, `avail/total`, or
    /// `avail+reserved/total` (preempted capacity added to available).
    fn parse_qhost_gpu_value(value: &str) -> Option<(u32, Option<u32>)> {
        let trimmed = value.trim();
        let (avail_part, total_part) = match trimmed.split_once('/') {
            Some((a, t)) => (a, Some(t)),
            None => (trimmed, None),
        };
        let avail: u32 = avail_part
            .split('+')
            .map(|piece| piece.trim().parse::<u32>().ok())
            .collect::<Option<Vec<u32>>>()?
            .into_iter()
            .sum();
        let total = match total_part {
            Some(t) => {
                let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
                Some(digits.parse::<u32>().ok()?)
            }
            None => None,
        };
        Some((avail, total))
    }

    /// Inputs for the LSF adapter (`bhosts -X`, `lshosts`, `lsload`,
    /// optional `bhosts -gpu`, and `bqueues -l <partition>` per pool
    /// partition).
    pub struct LsfProbeInput<'a> {
        /// Output of `bhosts -X` (or `bhosts`).
        pub bhosts: &'a str,
        /// Output of `lshosts`.
        pub lshosts: &'a str,
        /// Output of `lsload`.
        pub lsload: &'a str,
        /// Optional output of `bhosts -gpu` (unsupported on older LSF →
        /// `None`, GPU match fails closed).
        pub gpu: Option<&'a str>,
        /// `bqueues -l <partition>` output keyed by pool partition.
        pub queues: &'a BTreeMap<String, String>,
    }

    /// Parse the normalized LSF node inventory.
    ///
    /// - `bhosts` supplies status (`ok` is the only usable status), MAX
    ///   slots (used as CPUs total), and job counts. LSF `bhosts` does not
    ///   report allocated slots, so the adapter conservatively treats
    ///   `NJOBS` (capped at MAX) as occupied slots — it can exclude a node
    ///   that still has free slots, never select an overcommitted one.
    /// - `lshosts` supplies `ncpus` (fallback CPU total) and `maxmem`.
    /// - `lsload` supplies available memory (`mem` column); allocated =
    ///   maxmem - mem. If a host lacks the memory load value, its memory
    ///   is unknown and a `memory` match fails closed.
    /// - `bhosts -gpu`, when available, supplies GPU total/allocated per
    ///   host (row per GPU; allocated when RUN/SUSP/RSV > 0). Otherwise a
    ///   numeric `ngpus=`/`gpus=`/`gpu=` in the `lshosts` RESOURCES column
    ///   gives a total with unknown allocation (GPU match fails closed).
    /// - `bqueues -l` supplies each queue's `HOSTS` list; `HOSTS: all`
    ///   expands to every host. Membership is explicit, never guessed.
    ///
    /// The three primary outputs must agree on the host set; a mismatch is
    /// a partial probe failure.
    pub fn parse_lsf_nodes(
        input: &LsfProbeInput<'_>,
    ) -> Result<BTreeMap<String, NodeInfo>, String> {
        let bhosts = parse_bhosts(input.bhosts)?;
        let lshosts = parse_lshosts(input.lshosts)?;
        let lsload = parse_lsload(input.lsload)?;
        let host_set: BTreeSet<String> = bhosts.keys().cloned().collect();
        for (label, keys) in [
            ("lshosts", lshosts.keys().cloned().collect::<BTreeSet<_>>()),
            ("lsload", lsload.keys().cloned().collect::<BTreeSet<_>>()),
        ] {
            if keys != host_set {
                return Err(format!(
                    "probe outputs disagree on the host set: bhosts [{}] vs {label} [{}] \
                     — refusing a partial snapshot",
                    host_set.iter().cloned().collect::<Vec<_>>().join(", "),
                    keys.iter().cloned().collect::<Vec<_>>().join(", ")
                ));
            }
        }
        let gpu_info = input.gpu.and_then(parse_bhosts_gpu);
        let mut memberships: BTreeMap<String, BTreeSet<String>> = host_set
            .iter()
            .map(|h| (h.clone(), BTreeSet::new()))
            .collect();
        for (partition, queue_output) in input.queues {
            let allowed = parse_bqueues_hosts(queue_output, &host_set, partition)?;
            for host in allowed {
                if let Some(set) = memberships.get_mut(&host) {
                    set.insert(partition.clone());
                }
            }
        }
        let mut nodes = BTreeMap::new();
        for (name, bh) in &bhosts {
            let lh = lshosts.get(name).ok_or_else(|| {
                format!("probe snapshot is incomplete: lshosts omitted host '{name}'")
            })?;
            let ll = lsload.get(name).ok_or_else(|| {
                format!("probe snapshot is incomplete: lsload omitted host '{name}'")
            })?;
            let cpus_total = bh.max_slots.unwrap_or(lh.ncpus);
            let cpus_allocated = bh
                .max_slots
                .map(|max| bh.njobs.min(max))
                .or_else(|| Some(bh.njobs.min(lh.ncpus)));
            let mem_total_mb = lh.maxmem_mb;
            let mem_allocated_mb = ll
                .available_mem_mb
                .map(|available| mem_total_mb.saturating_sub(available.min(mem_total_mb)));
            let (gpus_total, gpus_allocated) = match gpu_info.as_ref().and_then(|g| g.get(name)) {
                Some((total, allocated)) => (Some(*total), Some(*allocated)),
                None => match lh.ngpus {
                    Some(total) => (Some(total), None),
                    None => (None, None),
                },
            };
            nodes.insert(
                name.clone(),
                NodeInfo {
                    name: name.clone(),
                    partitions: memberships.get(name).cloned().unwrap_or_default(),
                    unrestricted_partitions: false,
                    usable: bh.usable,
                    cpus_total,
                    cpus_allocated,
                    mem_total_mb,
                    mem_allocated_mb,
                    gpus_total,
                    gpus_allocated,
                },
            );
        }
        Ok(nodes)
    }

    struct BhostRow {
        usable: bool,
        max_slots: Option<u32>,
        njobs: u32,
    }

    fn parse_bhosts(text: &str) -> Result<BTreeMap<String, BhostRow>, String> {
        let (header, rows) = parse_table_with_header(text, "HOST_NAME", "bhosts")?;
        let host_idx = *header
            .get("HOST_NAME")
            .ok_or("bhosts header lacks HOST_NAME")?;
        let status_idx = header
            .get("STATUS")
            .copied()
            .ok_or("bhosts header lacks STATUS")?;
        let max_idx = header.get("MAX").copied();
        let njobs_idx = header
            .get("NJOBS")
            .copied()
            .ok_or("bhosts header lacks NJOBS")?;
        let mut out = BTreeMap::new();
        for (line_no, cols) in rows {
            let need = host_idx
                .max(status_idx)
                .max(njobs_idx)
                .max(max_idx.unwrap_or(0));
            if cols.len() <= need {
                return Err(format!(
                    "malformed bhosts row at line {}: expected at least {} columns, found {}",
                    line_no,
                    need + 1,
                    cols.len()
                ));
            }
            let host = cols[host_idx].to_string();
            let status = cols[status_idx].to_ascii_lowercase();
            let max_slots = match max_idx.and_then(|idx| cols.get(idx)) {
                Some(&"-") | None => None,
                Some(raw) => Some(
                    raw.parse::<u32>()
                        .map_err(|_| format!("malformed bhosts MAX '{raw}' for host '{host}'"))?,
                ),
            };
            let njobs = cols[njobs_idx].parse::<u32>().map_err(|_| {
                format!(
                    "malformed bhosts NJOBS '{}' for host '{host}'",
                    cols[njobs_idx]
                )
            })?;
            if out
                .insert(
                    host.clone(),
                    BhostRow {
                        usable: status == "ok",
                        max_slots,
                        njobs,
                    },
                )
                .is_some()
            {
                return Err(format!("bhosts returned duplicate host '{host}'"));
            }
        }
        if out.is_empty() {
            return Err("bhosts returned no host rows".to_string());
        }
        Ok(out)
    }

    struct LshostRow {
        ncpus: u32,
        maxmem_mb: u64,
        ngpus: Option<u32>,
    }

    fn parse_lshosts(text: &str) -> Result<BTreeMap<String, LshostRow>, String> {
        let (header, rows) = parse_table_with_header(text, "HOST_NAME", "lshosts")?;
        let host_idx = *header
            .get("HOST_NAME")
            .ok_or("lshosts header lacks HOST_NAME")?;
        let ncpus_idx = *header.get("NCPUS").ok_or("lshosts header lacks NCPUS")?;
        let maxmem_idx = *header.get("MAXMEM").ok_or("lshosts header lacks MAXMEM")?;
        let resources_idx = header.get("RESOURCES").copied();
        let mut out = BTreeMap::new();
        for (line_no, cols) in rows {
            let need = host_idx.max(ncpus_idx).max(maxmem_idx);
            if cols.len() <= need {
                return Err(format!(
                    "malformed lshosts row at line {}: expected at least {} columns, found {}",
                    line_no,
                    need + 1,
                    cols.len()
                ));
            }
            let host = cols[host_idx].to_string();
            let ncpus = cols[ncpus_idx].parse::<u32>().map_err(|_| {
                format!(
                    "malformed lshosts ncpus '{}' for host '{host}'",
                    cols[ncpus_idx]
                )
            })?;
            let maxmem_mb = parse_memory_mb_lenient(cols[maxmem_idx]).ok_or_else(|| {
                format!(
                    "malformed lshosts maxmem '{}' for host '{host}'",
                    cols[maxmem_idx]
                )
            })?;
            let resources = resources_idx
                .and_then(|idx| cols.get(idx..))
                .map(|rest| rest.join(" "))
                .unwrap_or_default();
            let ngpus = parse_lsf_resources_gpus(&resources);
            if out
                .insert(
                    host.clone(),
                    LshostRow {
                        ncpus,
                        maxmem_mb,
                        ngpus,
                    },
                )
                .is_some()
            {
                return Err(format!("lshosts returned duplicate host '{host}'"));
            }
        }
        if out.is_empty() {
            return Err("lshosts returned no host rows".to_string());
        }
        Ok(out)
    }

    fn parse_lsf_resources_gpus(resources: &str) -> Option<u32> {
        let lower = resources.to_ascii_lowercase();
        for key in ["ngpus=", "gpus=", "gpu="] {
            if let Some(pos) = lower.find(key) {
                let rest = &resources[pos + key.len()..];
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(n) = digits.parse::<u32>() {
                    return Some(n);
                }
            }
        }
        None
    }

    struct LsloadRow {
        available_mem_mb: Option<u64>,
    }

    fn parse_lsload(text: &str) -> Result<BTreeMap<String, LsloadRow>, String> {
        let (header, rows) = parse_table_with_header(text, "HOST_NAME", "lsload")?;
        let host_idx = *header
            .get("HOST_NAME")
            .ok_or("lsload header lacks HOST_NAME")?;
        let mem_idx = *header.get("MEM").ok_or("lsload header lacks MEM")?;
        let mut out = BTreeMap::new();
        for (line_no, cols) in rows {
            let need = host_idx.max(mem_idx);
            if cols.len() <= need {
                return Err(format!(
                    "malformed lsload row at line {}: expected at least {} columns, found {}",
                    line_no,
                    need + 1,
                    cols.len()
                ));
            }
            let host = cols[host_idx].to_string();
            let available_mem_mb = match cols[mem_idx] {
                "-" => None,
                raw => Some(
                    parse_memory_mb_lenient(raw)
                        .ok_or_else(|| format!("malformed lsload mem '{raw}' for host '{host}'"))?,
                ),
            };
            if out
                .insert(host.clone(), LsloadRow { available_mem_mb })
                .is_some()
            {
                return Err(format!("lsload returned duplicate host '{host}'"));
            }
        }
        if out.is_empty() {
            return Err("lsload returned no host rows".to_string());
        }
        Ok(out)
    }

    /// Uppercased header map plus `(line_number, whitespace_columns)` rows.
    type TableRows<'a> = (BTreeMap<String, usize>, Vec<(usize, Vec<&'a str>)>);

    /// Split a scheduler table into its uppercased header map and data rows.
    fn parse_table_with_header<'a>(
        text: &'a str,
        first_column: &str,
        tool: &str,
    ) -> Result<TableRows<'a>, String> {
        let mut lines = text.lines().enumerate();
        let (header_line_no, header_line) = loop {
            let Some((idx, raw)) = lines.next() else {
                return Err(format!("{tool} output has no {first_column} header"));
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.split_whitespace().next() == Some(first_column) {
                break (idx, trimmed);
            }
            return Err(format!(
                "malformed {tool} output at line {}: expected the {first_column} header",
                idx + 1
            ));
        };
        let header: BTreeMap<String, usize> = header_line
            .split_whitespace()
            .enumerate()
            .map(|(idx, tok)| (tok.to_ascii_uppercase(), idx))
            .collect();
        let mut rows = Vec::new();
        for (idx, raw) in lines {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.chars().all(|c| c == '-' || c == '=' || c == ' ') {
                continue;
            }
            if trimmed.eq_ignore_ascii_case("HOST_NAME") {
                continue;
            }
            // Repeated headers (e.g. `bhosts -X` can print one per group).
            if trimmed
                .split_whitespace()
                .next()
                .is_some_and(|t| t.eq_ignore_ascii_case(first_column))
            {
                continue;
            }
            rows.push((idx + 1, trimmed.split_whitespace().collect()));
        }
        let _ = header_line_no;
        Ok((header, rows))
    }

    /// Parse `bhosts -gpu` output into host -> (total GPUs, allocated GPUs).
    fn parse_bhosts_gpu(text: &str) -> Option<BTreeMap<String, (u32, u32)>> {
        let (header, rows) = parse_table_with_header(text, "HOST_NAME", "bhosts -gpu").ok()?;
        if !header.contains_key("ID") || !header.contains_key("RUN") {
            return None;
        }
        let host_idx = *header.get("HOST_NAME")?;
        let id_idx = *header.get("ID")?;
        let run_idx = *header.get("RUN")?;
        let susp_idx = header.get("SUSP").copied();
        let rsv_idx = header.get("RSV").copied();
        let mut out: BTreeMap<String, (u32, u32)> = BTreeMap::new();
        for (_, cols) in rows {
            let host = cols.get(host_idx)?.to_string();
            // Require a parseable GPU id so header/odd rows are not counted.
            let _id = cols.get(id_idx)?;
            let run: u32 = cols.get(run_idx)?.parse().ok()?;
            let susp: u32 = susp_idx
                .and_then(|idx| cols.get(idx))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let rsv: u32 = rsv_idx
                .and_then(|idx| cols.get(idx))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            let entry = out.entry(host).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(1);
            if run > 0 || susp > 0 || rsv > 0 {
                entry.1 = entry.1.saturating_add(1);
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// Parse `bqueues -l <queue>` into the set of allowed host names.
    fn parse_bqueues_hosts(
        text: &str,
        known_hosts: &BTreeSet<String>,
        partition: &str,
    ) -> Result<Vec<String>, String> {
        let mut collected: Option<String> = None;
        let mut collecting = false;
        for raw in text.lines() {
            let trimmed = raw.trim();
            if collecting {
                // Continuation lines are indented in bqueues -l output;
                // stop at the next `KEY:`/`KEY =` header.
                if trimmed.is_empty() {
                    continue;
                }
                if let Some((key, _)) = trimmed.split_once(':')
                    && !key.contains(char::is_whitespace)
                    && key.chars().all(|c| c.is_ascii_uppercase() || c == '_')
                {
                    break;
                }
                if let Some(rest) = collected.as_mut() {
                    rest.push(' ');
                    rest.push_str(trimmed);
                }
                continue;
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower.starts_with("hosts:") || lower.starts_with("hosts =") {
                let (_, rest) = trimmed
                    .split_once(':')
                    .or_else(|| trimmed.split_once('='))
                    .unwrap_or(("", ""));
                collected = Some(rest.trim().to_string());
                collecting = true;
            }
        }
        let hosts_text = collected.ok_or_else(|| {
            format!("bqueues -l {partition} output has no HOSTS line — refusing to guess queue membership")
        })?;
        let tokens: Vec<&str> = hosts_text
            .split([' ', '\t', ','])
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        let mut all = false;
        let mut include: Vec<String> = Vec::new();
        let mut exclude: BTreeSet<String> = BTreeSet::new();
        for token in tokens {
            if token.eq_ignore_ascii_case("all") {
                all = true;
            } else if let Some(rest) = token.strip_prefix('!').or_else(|| token.strip_prefix('~')) {
                exclude.insert(rest.to_string());
            } else {
                include.push(token.to_string());
            }
        }
        let mut allowed: Vec<String> = if all {
            known_hosts.iter().cloned().collect()
        } else {
            for host in &include {
                if !known_hosts.contains(host) {
                    return Err(format!(
                        "bqueues -l {partition} names unknown host '{host}' — refusing a \
                         partial snapshot"
                    ));
                }
            }
            include
        };
        allowed.retain(|h| !exclude.contains(h));
        if allowed.is_empty() {
            return Err(format!(
                "bqueues -l {partition} lists no hosts usable for placement"
            ));
        }
        Ok(allowed)
    }

    /// Helper for tests and adapters: join a key=value line where values may
    /// contain spaces/commas (`CfgTRES=cpu=64,mem=...`).
    fn parse_key_values_line(line: &str) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for token in line.split_whitespace() {
            if let Some((key, value)) = token.split_once('=')
                && !key.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '/')
            {
                map.insert(key.to_string(), value.to_string());
            }
        }
        map
    }
}

#[cfg(test)]
#[path = "placement_tests.rs"]
mod tests;
