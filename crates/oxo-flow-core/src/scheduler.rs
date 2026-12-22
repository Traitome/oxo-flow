//! Job scheduling with resource constraints.
// Test code uses deprecated `Rule::threads` / `Rule::memory` shorthand fields.
#![allow(deprecated)]
//!
//! The scheduler determines which jobs can run concurrently based on
//! available resources and dependency satisfaction.

use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;
use crate::error::Result;
use crate::executor::{JobRecord, JobStatus};
use crate::rule::Rule;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// Ready-rule tie-break policy for scheduling (`[engine] dispatch_order`,
/// issue #1089).
///
/// `Rule::priority` is always the primary dispatch key; this policy only
/// decides between rules whose effective priority is equal (including the
/// priority-aging counter).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DispatchOrder {
    /// Sort ready instances by instance name — the historical behaviour.
    /// With the conventional `<rule>_<group>_<sample>` instance naming this
    /// groups all instances of one rule together, so a per-sample
    /// fan-out/fan-in workflow runs as a sequence of phases.
    #[default]
    Rule,
    /// Sort ready instances by their fan-out binding (the group/sample or
    /// pair identity first, then any remaining bindings such as
    /// `[[values]]`), then by the rule's declaration order in the workflow
    /// file. All ready stages of one sample are dispatched before the next
    /// sample's, so per-sample results appear as each sample completes
    /// instead of after the slowest global phase.
    Sample,
}

/// Precomputed per-instance ordering keys for [`DispatchOrder::Sample`]
/// (issue #1089).
///
/// The engine records each instance's fan-out provenance during expansion
/// (`expansion_pairs`, `expansion_values`, `expansion_samples` on
/// [`WorkflowConfig`]) and maps every instance to its source `[[rules]]`
/// entry through `expansion_templates`; this type turns that provenance
/// into one canonical `(binding key, declaration index)` pair per
/// instance. Instance names are never parsed.
#[derive(Debug, Clone, Default)]
pub struct DispatchKeys {
    order: DispatchOrder,
    /// Instance name → (canonical fan-out binding key, declaration index).
    keys: HashMap<String, (String, usize)>,
}

impl DispatchKeys {
    /// Build the ordering keys for a workflow. In the default
    /// [`DispatchOrder::Rule`] mode the map stays empty: `ready_rules`
    /// keeps its historical name sort and this type only carries the mode.
    pub fn from_config(config: &WorkflowConfig) -> Self {
        let order = config.dispatch_order();
        if order == DispatchOrder::Rule {
            return Self::default();
        }

        // `rule_templates` preserves the pre-expansion file order — the
        // declared `[[rules]]` sequence issue #1089 asks for. It is empty
        // only when a caller never expanded wildcards; fall back to the
        // current rule list, which is then still in file order.
        let declared: HashMap<&str, usize> = if config.rule_templates.is_empty() {
            config
                .rules
                .iter()
                .enumerate()
                .map(|(index, rule)| (rule.name.as_str(), index))
                .collect()
        } else {
            config
                .rule_templates
                .iter()
                .enumerate()
                .map(|(index, rule)| (rule.name.as_str(), index))
                .collect()
        };
        let expanded: HashMap<&str, usize> = config
            .rules
            .iter()
            .enumerate()
            .map(|(index, rule)| (rule.name.as_str(), index))
            .collect();

        let mut keys = HashMap::with_capacity(config.rules.len());
        for rule in &config.rules {
            let template = config.template_of(&rule.name).unwrap_or(rule.name.as_str());
            let declaration_index = declared
                .get(template)
                .or_else(|| expanded.get(template))
                .copied()
                .unwrap_or(usize::MAX);
            keys.insert(
                rule.name.clone(),
                (instance_binding_key(config, &rule.name), declaration_index),
            );
        }
        Self { order, keys }
    }

    /// Explicit construction for backends/tests that carry their own keys.
    pub fn new(order: DispatchOrder, keys: HashMap<String, (String, usize)>) -> Self {
        Self { order, keys }
    }

    /// The configured mode. [`DispatchOrder::Rule`] means the historical
    /// name ordering is in force.
    pub fn order(&self) -> DispatchOrder {
        self.order
    }

    /// Order two instance names under the configured tie-break.
    ///
    /// `Rule`: plain name comparison (byte-identical to the pre-#1089
    /// sort). `Sample`: fan-out binding key, then declaration index, then
    /// name. Instances with no recorded key sort after keyed ones, by name
    /// among themselves.
    pub fn cmp_names(&self, a: &str, b: &str) -> Ordering {
        match self.order {
            DispatchOrder::Rule => a.cmp(b),
            DispatchOrder::Sample => match (self.keys.get(a), self.keys.get(b)) {
                (Some((key_a, index_a)), Some((key_b, index_b))) => key_a
                    .cmp(key_b)
                    .then_with(|| index_a.cmp(index_b))
                    .then_with(|| a.cmp(b)),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => a.cmp(b),
            },
        }
    }
}

/// The sample-like binding names that lead the ordering key, in priority
/// order. A group binding rides along with `sample` so equal sample names
/// in different groups never merge; pair workflows lead with their pair
/// identity.
const LEADING_BINDINGS: &[&str] = &["group", "sample", "pair_id", "experiment", "control"];

/// Canonical, injective rendering of one instance's fan-out bindings.
///
/// The sample-like identity leads the key and the remaining bindings follow
/// sorted by name, so an orthogonal `[[values]]` fan-out can never
/// interleave one sample's stages with another's: the identity prefix
/// dominates the comparison. Binding maps are `HashMap`s, so the tail is
/// sorted before rendering; `{:?}` escapes quotes, backslashes and control
/// characters, so no metadata value can forge a separator and merge two
/// samples into one ordering group.
fn binding_key(entries: &[(&String, &String)]) -> String {
    let mut leading: Vec<(&str, &str)> = Vec::new();
    let mut consumed: Vec<&str> = Vec::new();
    for name in LEADING_BINDINGS {
        if let Some((_, value)) = entries.iter().find(|(key, _)| key.as_str() == *name) {
            leading.push((name, value.as_str()));
            consumed.push(name);
        }
    }
    let mut rest: Vec<(&str, &str)> = entries
        .iter()
        .filter(|(key, _)| !consumed.contains(&key.as_str()))
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    rest.sort_unstable();
    rest.dedup();
    format!("{leading:?}|{rest:?}")
}

/// The binding key issue #1089 orders by: the sample/group/pair binding of
/// an expanded instance (plus any orthogonal `[[values]]` binding). Rules
/// that never fanned out have no binding and therefore an empty key.
fn instance_binding_key(config: &WorkflowConfig, instance: &str) -> String {
    let mut entries: Vec<(&String, &String)> = Vec::new();
    if let Some(bindings) = config.expansion_pairs.get(instance) {
        entries.extend(bindings.iter());
    }
    if let Some(bindings) = config.expansion_values.get(instance) {
        entries.extend(bindings.iter());
    }
    if entries.is_empty() {
        // Some fan-out paths record the sample names without a full combo
        // (readiness attribution); fall back to those so a sample-keyed
        // instance still groups with its own stages.
        if let Some(samples) = config.expansion_samples.get(instance) {
            let mut samples = samples.clone();
            samples.sort_unstable();
            samples.dedup();
            return format!("samples{samples:?}");
        }
    }
    binding_key(&entries)
}

/// Tracks the state of all jobs in a workflow execution.
#[derive(Debug)]
pub struct SchedulerState {
    /// Map from rule name to current status.
    statuses: HashMap<String, JobStatus>,

    /// Set of rules currently running.
    running: HashSet<String>,

    /// Map from rule name to execution record (once complete).
    records: HashMap<String, JobRecord>,

    /// Ready-rule tie-break policy + keys (issue #1089). The default keeps
    /// the historical name sort.
    dispatch: DispatchKeys,
}

impl SchedulerState {
    /// Create a new scheduler state for the given rules.
    pub fn new(rule_names: &[&str]) -> Self {
        let statuses = rule_names
            .iter()
            .map(|&name| (name.to_string(), JobStatus::Pending))
            .collect();

        Self {
            statuses,
            running: HashSet::new(),
            records: HashMap::new(),
            dispatch: DispatchKeys::default(),
        }
    }

    /// Attach the run's `[engine] dispatch_order` keys (issue #1089).
    /// Without this call `ready_rules` keeps the historical name sort.
    pub fn with_dispatch(mut self, dispatch: DispatchKeys) -> Self {
        self.dispatch = dispatch;
        self
    }

    /// Returns the status of a rule.
    pub fn status(&self, rule: &str) -> Option<JobStatus> {
        self.statuses.get(rule).copied()
    }

    /// Mark a rule as running.
    pub fn mark_running(&mut self, rule: &str) {
        self.statuses.insert(rule.to_string(), JobStatus::Running);
        self.running.insert(rule.to_owned());
    }

    /// Return a dispatched rule to the pending queue (issue #872 watchdog
    /// requeue). Clears both the running marker and the `Running` status so
    /// `ready_rules` re-admits the rule once its dependencies hold; an
    /// unknown rule is a no-op.
    pub fn reset_to_pending(&mut self, rule: &str) {
        self.statuses
            .entry(rule.to_string())
            .and_modify(|s| *s = JobStatus::Pending);
        self.running.remove(rule);
    }

    /// Names of the rules currently marked running (issue #685 watchdog).
    /// Sorted for deterministic diagnostics; `HashSet` iteration order is
    /// per-process random.
    pub fn running_rules(&self) -> Vec<String> {
        let mut names: Vec<String> = self.running.iter().cloned().collect();
        names.sort();
        names
    }

    /// Add a rule created mid-run (checkpoint re-entry, issue #78 P3).
    /// Unknown names are pending and become schedulable once their
    /// dependencies complete.
    pub fn add_rule(&mut self, rule: &str) {
        self.statuses
            .entry(rule.to_string())
            .or_insert(JobStatus::Pending);
    }

    /// Mark a rule as completed with a record.
    pub fn mark_completed(&mut self, record: JobRecord) {
        self.statuses.insert(record.rule.clone(), record.status);
        self.running.remove(&record.rule);
        self.records.insert(record.rule.clone(), record);
    }

    /// Free a dispatched rule's running-count slot at CHILD EXIT, before its
    /// task's post-run bookkeeping (input re-snapshot, output manifests,
    /// checkpoint record) runs (issue #1520 OPT-03 stage 1). The rule keeps
    /// its `Running` STATUS — [`Self::ready_rules`] still refuses its
    /// dependents until [`Self::mark_completed`] lands the terminal verdict —
    /// so the dispatch cap (`jobs.saturating_sub(running_count)`) turns the
    /// slot over while bookkeeping continues off the -j path.
    ///
    /// Crash ordering is unchanged: a dependent is admitted only by
    /// `mark_completed`, which the run loop reaches after the task returned,
    /// and a child whose terminal checkpoint record is not yet durable re-runs
    /// on restart (the documented kill-window contract) with its dependents
    /// invalidated by the freshness gate — never silently trusted.
    ///
    /// Unknown rules are a no-op (mirrors [`Self::reset_to_pending`]).
    pub fn mark_child_exited(&mut self, rule: &str) {
        self.running.remove(rule);
    }

    /// Check if the scheduler is in a deadlock state.
    ///
    /// A deadlock occurs if there are pending rules but none are ready to run,
    /// and no rules are currently running to release resources or satisfy
    /// dependencies. (Threads/memory waits cannot deadlock: reservations are
    /// clamped to the pool capacity by the private `reservation_threads` /
    /// `reservation_memory_mb` helpers. Group waits are NOT clamped —
    /// [`ResourcePool::can_accommodate`] rejects any request above the
    /// declared capacity — so the real guard against a group rule parking
    /// forever is the executor's `ResourceGroupExhausted` fast-fail pre-check
    /// (`Executor::check_resources`), which refuses such a rule before it
    /// ever reaches the wait loop.)
    pub fn check_deadlock(&self, dag: &WorkflowDag) -> Result<()> {
        let ready = self.ready_rules(dag)?;

        if ready.is_empty() && self.running.is_empty() {
            let pending: Vec<_> = self
                .statuses
                .iter()
                .filter(|(_, status)| **status == JobStatus::Pending)
                .map(|(n, _)| n.clone())
                .collect();

            if !pending.is_empty() {
                // Sorted before take(5): `statuses` iterates in HashMap order,
                // and the deadlock hint must list the same names every run.
                let mut pending = pending;
                pending.sort();
                let rule_list: Vec<String> = pending.iter().take(5).cloned().collect();
                let suffix = if pending.len() > 5 {
                    format!(" (and {} more)", pending.len() - 5)
                } else {
                    String::new()
                };
                return Err(crate::OxoFlowError::Config {
                    message: format!(
                        "Deadlock detected: {} rules stuck{}. Stuck rules: {}. Check resource constraints (threads/memory) and dependencies.",
                        pending.len(),
                        suffix,
                        rule_list.join(", ")
                    ),
                });
            }
        }

        Ok(())
    }

    /// Returns all rules that are ready to run (dependencies satisfied, not yet started).
    ///
    /// A dependency that is absent from `self.statuses` is outside this run's
    /// plan (e.g. a when-gated-false producer pruned by the targeted
    /// execution-order planner, which keeps the consumer via OR-per-output
    /// propagation as long as a surviving producer exists). Such dependencies
    /// never appear in the scheduler and must not block readiness; dataflow
    /// safety is guaranteed by the planner keeping the rule only when all of
    /// its required outputs have a surviving producer.
    pub fn ready_rules(&self, dag: &WorkflowDag) -> Result<Vec<String>> {
        let mut ready = Vec::new();

        for (rule, &status) in &self.statuses {
            if status != JobStatus::Pending {
                continue;
            }

            let deps = dag.dependencies(rule)?;
            let all_deps_done = deps.iter().all(|dep| {
                match self.statuses.get(dep) {
                    // Dependency not scheduled in this run: not our concern.
                    None => true,
                    Some(JobStatus::Success | JobStatus::Skipped) => true,
                    Some(_) => false,
                }
            });

            if all_deps_done {
                ready.push(rule.clone());
            }
        }

        // Deterministic ordering: historical name sort by default, or the
        // configured sample-aware tie-break (issue #1089).
        if self.dispatch.order() == DispatchOrder::Rule {
            ready.sort();
        } else {
            ready.sort_by(|a, b| self.dispatch.cmp_names(a, b));
        }
        Ok(ready)
    }

    /// Returns the rules still `Pending`, sorted — every rule that has not
    /// reached a terminal state. Unlike [`Self::ready_rules`], this includes
    /// rules whose dependencies already failed: under a latched cost-budget
    /// stop (#1400) no further rule can ever dispatch, so *any* remaining
    /// Pending rule is stranded, ready or not.
    pub fn pending_rules(&self) -> Vec<String> {
        let mut pending: Vec<String> = self
            .statuses
            .iter()
            .filter(|(_, status)| **status == JobStatus::Pending)
            .map(|(n, _)| n.clone())
            .collect();
        pending.sort();
        pending
    }

    /// Returns `true` if all rules have completed (success, failed, or skipped).
    pub fn is_complete(&self) -> bool {
        self.statuses.values().all(|s| {
            matches!(
                s,
                JobStatus::Success
                    | JobStatus::Failed
                    | JobStatus::Skipped
                    | JobStatus::Cancelled
                    | JobStatus::TimedOut
            )
        })
    }

    /// Returns the number of currently running rules.
    pub fn running_count(&self) -> usize {
        self.running.len()
    }

    /// Returns all job records.
    pub fn records(&self) -> &HashMap<String, JobRecord> {
        &self.records
    }

    /// Returns a summary of the execution state.
    pub fn summary(&self) -> SchedulerSummary {
        let mut summary = SchedulerSummary::default();
        for status in self.statuses.values() {
            match status {
                JobStatus::Pending => summary.pending += 1,
                JobStatus::Running => summary.running += 1,
                JobStatus::Success => summary.success += 1,
                JobStatus::Failed => summary.failed += 1,
                JobStatus::Skipped => summary.skipped += 1,
                JobStatus::Cancelled => summary.cancelled += 1,
                JobStatus::TimedOut => summary.timed_out += 1,
            }
        }
        summary.total = self.statuses.len();
        summary
    }
}

/// Summary of job execution progress.
#[derive(Debug, Default)]
pub struct SchedulerSummary {
    pub total: usize,
    pub pending: usize,
    pub running: usize,
    pub success: usize,
    pub failed: usize,
    pub skipped: usize,
    /// Jobs that were explicitly cancelled before completion.
    pub cancelled: usize,
    /// Jobs that exceeded their time limit.
    pub timed_out: usize,
}

impl std::fmt::Display for SchedulerSummary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "total: {}, success: {}, failed: {}, cancelled: {}, timed_out: {}, running: {}, pending: {}, skipped: {}",
            self.total,
            self.success,
            self.failed,
            self.cancelled,
            self.timed_out,
            self.running,
            self.pending,
            self.skipped
        )
    }
}

/// Parse a memory string (e.g., "8G", "16384M", "1T") into megabytes.
///
/// Overflow-safe (#523): the unit conversion uses checked arithmetic — a
/// hostile or typo'd value like `"18000000000000T"` returned `None`
/// instead of silently wrapping in release builds (the wrapped number fed
/// budget/OOM math and the raw string still reached the shell).
pub fn parse_memory_mb(memory: &str) -> Option<u64> {
    let memory = memory.trim();
    if memory.is_empty() {
        return None;
    }

    let (num_str, unit) = if memory.ends_with('T') || memory.ends_with('t') {
        (&memory[..memory.len() - 1], "T")
    } else if memory.ends_with('G') || memory.ends_with('g') {
        (&memory[..memory.len() - 1], "G")
    } else if memory.ends_with('M') || memory.ends_with('m') {
        (&memory[..memory.len() - 1], "M")
    } else if memory.ends_with('K') || memory.ends_with('k') {
        (&memory[..memory.len() - 1], "K")
    } else {
        // Assume megabytes
        (memory, "M")
    };

    let num: u64 = num_str.parse().ok()?;
    let mb_int = match unit {
        "T" => num.checked_mul(1024 * 1024)?,
        "G" => num.checked_mul(1024)?,
        "M" => num,
        "K" => num / 1024,
        _ => return None,
    };

    if mb_int == 0 && num > 0 {
        return None;
    }
    Some(mb_int)
}

#[cfg(test)]
mod parse_memory_overflow_tests {
    use super::*;

    #[test]
    fn parse_memory_mb_is_overflow_safe() {
        // #523: the T/G unit multiplications used unchecked arithmetic —
        // a huge value silently wrapped in release builds and fed budget
        // math, and the raw string still reached the shell.
        assert_eq!(parse_memory_mb("18000000000000T"), None);
        assert_eq!(parse_memory_mb("18446744073709551616G"), None);
        // Sensible values keep parsing.
        assert_eq!(parse_memory_mb("8G"), Some(8192));
        assert_eq!(parse_memory_mb("16384M"), Some(16384));
        assert_eq!(parse_memory_mb("1T"), Some(1024 * 1024));
        // 512K rounds below 1 MB → treated as unparsable (0 with num > 0).
        assert_eq!(parse_memory_mb("512k"), None);
    }
}

#[cfg(test)]
mod disk_pressure_tests {
    use super::*;
    use crate::executor::CheckpointState;
    use crate::rule::{EnvironmentSpec, Resources};

    #[test]
    fn disk_pressure_level_boundaries() {
        // Normal: at or above the reclaim floor.
        assert_eq!(
            disk_pressure_level(1000, 100, 200),
            DiskPressureLevel::Normal
        );
        // Reclaim: below reclaim, at or above min.
        assert_eq!(
            disk_pressure_level(199, 100, 200),
            DiskPressureLevel::Reclaim
        );
        assert_eq!(
            disk_pressure_level(100, 100, 200),
            DiskPressureLevel::Reclaim
        );
        // Hold: below min.
        assert_eq!(disk_pressure_level(99, 100, 200), DiskPressureLevel::Hold);
        // reclaim == min (only min configured): no Reclaim band exists —
        // at-min stays Normal, below-min is Hold.
        assert_eq!(
            disk_pressure_level(100, 100, 100),
            DiskPressureLevel::Normal
        );
        assert_eq!(disk_pressure_level(99, 100, 100), DiskPressureLevel::Hold);
    }

    /// Rule builder mirroring `make_rules`' explicit-init style; the extra
    /// knobs (temporary/protected/inputs) are what the reclaim gates read.
    fn reclaim_rule(name: &str, outputs: &[&str], temporary: bool) -> Rule {
        Rule {
            name: name.to_string(),
            input: vec![].into(),
            output: outputs
                .iter()
                .map(|o| o.to_string())
                .collect::<Vec<_>>()
                .into(),
            shell: Some(format!("echo {name}")),
            script: None,
            threads: None,
            memory: None,
            resources: Resources::default(),
            environment: EnvironmentSpec::default(),
            log: None,
            benchmark: None,
            params: HashMap::new(),
            priority: 0,
            target: false,
            group: None,
            description: None,
            temporary,
            ..Default::default()
        }
    }

    fn completed_checkpoint(rules: &[&str]) -> CheckpointState {
        let mut ck = CheckpointState::new();
        for r in rules {
            ck.mark_completed_quiet(r);
        }
        ck
    }

    #[test]
    fn reclaim_candidates_gates() {
        let tmp = tempfile::tempdir().unwrap();
        let workdir = tmp.path();
        // Real files on disk — reclaim only proposes paths that exist.
        for f in ["a.txt", "b.txt", "prot.txt", "w.txt"] {
            std::fs::write(workdir.join(f), "x").unwrap();
        }

        let mut rules = vec![
            reclaim_rule("gen", &["a.txt"], true),     // happy path
            reclaim_rule("keep", &["b.txt"], false),   // not temporary → skip
            reclaim_rule("prot", &["prot.txt"], true), // protected → skip
            reclaim_rule("wild", &["{s}.txt"], true),  // unexpanded wildcard → skip
            reclaim_rule("w", &["w.txt"], true),       // marked later per-case
        ];
        // prot: protected_output matches its own output.
        rules[2].protected_output = vec!["prot.txt".to_string()];

        // Missing rule "w"'s checkpoint completion → skipped as incomplete.
        let mut ck = completed_checkpoint(&["gen", "prot", "wild"]);
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        // Baseline: gen is a leaf in this DAG… leaves are skipped, so make
        // "gen" have a dependent by pointing w at a.txt — rebuild with deps.
        drop(dag);
        rules.push(reclaim_rule("down", &["d.txt"], false));
        rules[3].input = vec!["a.txt".to_string()].into();
        rules[4].input = vec!["b.txt".to_string()].into();
        rules[5].input = vec!["a.txt".to_string()].into();
        std::fs::write(workdir.join("d.txt"), "x").unwrap();
        ck.mark_completed_quiet("down");
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        // gen: temporary, completed, dependents wild + down (both done) →
        // candidate. w: not completed → skip. keep: not temporary → skip.
        // prot: protected → skip. wild: '{' → skip. down: not temporary.
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert_eq!(cands.len(), 1, "only gen passes: {cands:?}");
        assert_eq!(cands[0].rule, "gen");
        assert_eq!(cands[0].paths, vec!["a.txt".to_string()]);

        // Already tombstoned → skipped.
        ck.tombstones
            .insert("gen".to_string(), vec!["a.txt".into()]);
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert!(cands.is_empty());

        // Incomplete producer (mark gen not completed) → skipped.
        ck.tombstones.clear();
        ck.completed_rules.remove("gen");
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert!(cands.is_empty());

        // Pending dependent (wild not completed) → skipped.
        ck.mark_completed_quiet("gen");
        ck.completed_rules.remove("wild");
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert!(
            cands.is_empty(),
            "pending dependent must block reclaim: {cands:?}"
        );

        // Stale-completed dependent (down completed but d.txt deleted) →
        // skipped: down will re-execute and needs its input a.txt on disk.
        // w is completed too, but its only missing output is w.txt — also a
        // stale dependent on gen's other path (gen→w? no: w consumes b.txt).
        // Use wild (completed, '{' output counts as existing) as the other
        // dependent; "down" blocks via its missing output.
        ck.mark_completed_quiet("wild");
        std::fs::remove_file(workdir.join("d.txt")).unwrap();
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert!(
            cands.is_empty(),
            "stale-completed dependent must block reclaim: {cands:?}"
        );

        // Restoring the dependent's output re-arms reclaim.
        std::fs::write(workdir.join("d.txt"), "x").unwrap();
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert_eq!(cands.len(), 1, "gen must be a candidate again: {cands:?}");
        assert_eq!(cands[0].rule, "gen");

        // Unknown dependent (not in `rules`) → treated as not-done: no proof
        // it finished, so reclaim is blocked. Drop "down" from the rules the
        // caller passes while the DAG still knows it as gen's dependent.
        let without_down: Vec<Rule> = rules.iter().filter(|r| r.name != "down").cloned().collect();
        let cands = reclaim_candidates(
            &without_down,
            &dag,
            &ck,
            workdir,
            &HashMap::new(),
            &HashMap::new(),
        );
        // gen's dependents are wild (known) and down (unknown) — blocked.
        // "down" itself is no longer in the candidate set either (not passed).
        assert!(
            cands.is_empty(),
            "unknown dependent must block reclaim: {cands:?}"
        );
    }

    #[test]
    fn monitor_narrates_only_on_crossing() {
        let tmp = tempfile::tempdir().unwrap();
        let lines: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
        let mut narrate = |args: std::fmt::Arguments<'_>| {
            lines.lock().unwrap().push(args.to_string());
        };
        let mut monitor = DiskPressureMonitor::new(100, 200);

        // Non-measurable directory fails open to Normal, no narration.
        let level = monitor.observe(std::path::Path::new("/nonexistent-843"), &mut narrate);
        assert_eq!(level, DiskPressureLevel::Normal);
        assert!(lines.lock().unwrap().is_empty());

        // Same level repeatedly → narrated once.
        let level = monitor.observe(tmp.path(), &mut narrate);
        assert_eq!(level, DiskPressureLevel::Normal);
        assert!(
            lines.lock().unwrap().is_empty(),
            "start at Normal narrates nothing"
        );
        monitor.observe(tmp.path(), &mut narrate);
        assert!(lines.lock().unwrap().is_empty());
    }

    #[test]
    fn monitor_fail_open_resets_stale_hold_level() {
        // Thresholds beyond any real filesystem force a genuine Hold
        // measurement, then a measurement failure must reset the
        // remembered level to Normal (F2: without the reset the dispatch
        // cap would keep enforcing Hold across failing ticks and wedge
        // the run).
        let mut monitor = DiskPressureMonitor::new(u64::MAX / 2, u64::MAX);
        let mut narrate = |args: std::fmt::Arguments<'_>| {
            let _ = args;
        };
        let tmp = tempfile::tempdir().unwrap();
        let level = monitor.observe(tmp.path(), &mut narrate);
        assert_eq!(level, DiskPressureLevel::Hold);
        assert_eq!(monitor.last_level(), DiskPressureLevel::Hold);
        // Issue #1463 F5: the structured event reads the SAME measurement
        // that classified the level.
        assert!(monitor.last_available_mb().is_some());

        let level = monitor.observe(std::path::Path::new("/nonexistent-843"), &mut narrate);
        assert_eq!(level, DiskPressureLevel::Normal);
        assert_eq!(
            monitor.last_level(),
            DiskPressureLevel::Normal,
            "fail-open must reset the remembered level"
        );
        assert_eq!(
            monitor.last_available_mb(),
            None,
            "a failed measurement must not leave a stale free-space value"
        );
    }

    #[test]
    fn pattern_dependent_gate_keys_domains_by_template_name() {
        // The run loop records output_pattern domains under the producer
        // TEMPLATE name (`config.output_pattern_template_of`), not the
        // config-expanded pattern text. The reclaim gate's dependent check
        // must resolve the same key or the pattern branch is dead in
        // production: before the fix the lookup went through pattern text →
        // always miss → "assume present" → a stale-completed fan-out
        // consumer (checkpoint-completed, instances deleted) never blocked
        // reclaim of its producer's inputs.
        let tmp = tempfile::tempdir().unwrap();
        let workdir = tmp.path();

        // gen: temporary plain-output producer; collect: its dependent, an
        // output_pattern consumer. gen's inputs are reclaimable only while
        // collect's pattern outputs still exist on disk.
        let seed_rule = reclaim_rule("gen", &["seed.txt"], true);
        let mut collect = reclaim_rule("collect", &[], false);
        collect.input = vec!["seed.txt".to_string()].into();
        collect.output_pattern = Some("out/{i}.txt".to_string());

        let rules = vec![seed_rule, collect];
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        let mut ck = completed_checkpoint(&["gen", "collect"]);
        // Record the domain under the TEMPLATE name "collect" (no fan-out
        // expansion ran, so template == rule name) — NOT under the pattern
        // text "out/{i}.txt" the pre-fix lookup used.
        ck.record_output_pattern_domain(
            "collect",
            vec![{
                let mut combo = HashMap::new();
                combo.insert("i".to_string(), "1".to_string());
                combo
            }],
        );

        std::fs::write(workdir.join("seed.txt"), "x").unwrap();
        std::fs::create_dir_all(workdir.join("out")).unwrap();
        std::fs::write(workdir.join("out/1.txt"), "x").unwrap();

        // Instance out/1.txt exists → collect proven done → gen reclaimable.
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert_eq!(
            cands.len(),
            1,
            "pattern dependent with an existing instance must allow reclaim: {cands:?}"
        );
        assert_eq!(cands[0].rule, "gen");
        assert_eq!(cands[0].paths, vec!["seed.txt".to_string()]);

        // All recorded instances deleted (stale-completed collect) → the
        // gate must BLOCK reclaim: collect re-executes and needs seed.txt.
        std::fs::remove_file(workdir.join("out/1.txt")).unwrap();
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert!(
            cands.is_empty(),
            "stale-completed pattern dependent must block reclaim: {cands:?}"
        );

        // Domains recorded under a DIFFERENT template name (the fan-out
        // case: instance "collect_1" produced from template "collect_src")
        // → the dependent's own name finds no domains → not proven done →
        // gate blocks (conservative: without per-instance proof, inputs
        // stay).
        std::fs::write(workdir.join("out/1.txt"), "x").unwrap();
        ck.output_pattern_domains.remove("collect");
        ck.record_output_pattern_domain(
            "collect_src",
            vec![{
                let mut combo = HashMap::new();
                combo.insert("i".to_string(), "1".to_string());
                combo
            }],
        );
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert!(
            cands.is_empty(),
            "domains under an unresolved template name must keep the gate conservative: {cands:?}"
        );

        // Supplying the expansion_templates mapping resolves "collect" →
        // "collect_src" — the same resolution the run loop used when
        // recording — and re-arms reclaim.
        let mut templates = HashMap::new();
        templates.insert("collect".to_string(), "collect_src".to_string());
        let cands = reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &templates);
        assert_eq!(
            cands.len(),
            1,
            "template-name resolution must find the recorded domain: {cands:?}"
        );
        assert_eq!(cands[0].rule, "gen");
    }

    /// Fan-out producer + baked-instance consumer pair, mirroring what
    /// `expand_output_pattern_consumers` produces in a real run: the
    /// consumer's input is a concrete instance path (not the template).
    fn fanout_fixtures() -> (tempfile::TempDir, Vec<Rule>, WorkflowDag) {
        let tmp = tempfile::tempdir().unwrap();
        let workdir = tmp.path();

        let mut split = reclaim_rule("split", &[], true);
        split.output_pattern = Some("chunks/{i}.txt".to_string());
        let mut collect = reclaim_rule("collect", &["merged/1.txt"], false);
        collect.input = vec!["chunks/1.txt".to_string()].into();

        let rules = vec![split, collect];
        let dag = WorkflowDag::from_rules(&rules).unwrap();

        std::fs::create_dir_all(workdir.join("chunks")).unwrap();
        std::fs::write(workdir.join("chunks/1.txt"), "x").unwrap();
        std::fs::write(workdir.join("chunks/2.txt"), "x").unwrap();
        std::fs::create_dir_all(workdir.join("merged")).unwrap();
        std::fs::write(workdir.join("merged/1.txt"), "x").unwrap();
        (tmp, rules, dag)
    }

    fn combo(key: &str, value: &str) -> HashMap<String, String> {
        let mut c = HashMap::new();
        c.insert(key.to_string(), value.to_string());
        c
    }

    #[test]
    fn pattern_producer_instances_expand_from_recorded_domains() {
        // Issue #846 happy path: a fan-out producer (output_pattern,
        // temporary) registers no DAG edges, so dependents alone would
        // misclassify it as a leaf and never reclaim it. With the structural
        // consumer match + recorded-domain expansion it becomes a candidate
        // whose paths are exactly the recorded instance paths.
        let (_tmp, rules, dag) = fanout_fixtures();
        let workdir = _tmp.path();

        let mut ck = completed_checkpoint(&["split", "collect"]);
        ck.record_output_pattern_domain("split", vec![combo("i", "1"), combo("i", "2")]);

        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert_eq!(
            cands.len(),
            1,
            "fan-out producer must become a reclaim candidate: {cands:?}"
        );
        assert_eq!(cands[0].rule, "split");
        assert_eq!(
            cands[0].paths,
            vec!["chunks/1.txt".to_string(), "chunks/2.txt".to_string()]
        );

        // A recorded-but-deleted instance frees nothing: it is simply not
        // proposed (nothing on disk to strand or delete), the others proceed.
        std::fs::remove_file(workdir.join("chunks/2.txt")).unwrap();
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert_eq!(cands.len(), 1);
        assert_eq!(
            cands[0].paths,
            vec!["chunks/1.txt".to_string()],
            "absent instances are not proposed"
        );

        // Per-instance protection: a protected instance stays on disk while
        // its siblings are reclaimable (mirrors the post-run sweep).
        std::fs::write(workdir.join("chunks/2.txt"), "x").unwrap();
        let mut rules_protected = rules.clone();
        rules_protected[0].protected_output = vec!["chunks/2.txt".to_string()];
        let cands = reclaim_candidates(
            &rules_protected,
            &dag,
            &ck,
            workdir,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(cands.len(), 1);
        assert_eq!(
            cands[0].paths,
            vec!["chunks/1.txt".to_string()],
            "protected instance must be kept while siblings proceed"
        );
    }

    #[test]
    fn pattern_producer_fails_safe_without_full_instance_attribution() {
        // Issue #846 fail-safe: missing domains, or any combo that does not
        // resolve to a concrete path, skips the WHOLE rule — a partial
        // tombstone would claim outputs are gone while un-deleted instances
        // remain on disk.
        let (_tmp, rules, dag) = fanout_fixtures();
        let workdir = _tmp.path();

        let mut ck = completed_checkpoint(&["split", "collect"]);

        // No domains recorded at all → nothing attributable → no candidate.
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert!(
            cands.is_empty(),
            "missing instance bindings must fail the whole rule: {cands:?}"
        );

        // One good combo + one unresolvable combo (wrong wildcard key keeps
        // the {i} remnant) → still no candidate: chunks/1.txt must NOT be
        // deleted just because its sibling happened to resolve.
        ck.record_output_pattern_domain("split", vec![combo("i", "1"), combo("j", "2")]);
        let cands =
            reclaim_candidates(&rules, &dag, &ck, workdir, &HashMap::new(), &HashMap::new());
        assert!(
            cands.is_empty(),
            "one unresolvable combo must skip the WHOLE rule: {cands:?}"
        );

        // A pending consumer blocks regardless of domain quality: collect
        // still needs its inputs.
        ck.output_pattern_domains.remove("split");
        ck.record_output_pattern_domain("split", vec![combo("i", "1")]);
        let ck_pending = completed_checkpoint(&["split"]);
        let cands = reclaim_candidates(
            &rules,
            &dag,
            &ck_pending,
            workdir,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert!(
            cands.is_empty(),
            "pending consumer must block reclaim of the fan-out producer: {cands:?}"
        );
    }
}

/// Pre-flight check: report rules whose declared request can never fit an
/// *explicitly configured* budget (`--max-threads` / `--max-memory`), so the
/// run can fail fast instead of dying mid-pipeline on an impossible rule.
/// A cap of `None` means "auto-detect" and is not treated as a hard limit.
/// Returns one message per breaching rule (empty if feasible).
pub fn check_budget_feasibility(
    rules: &[&Rule],
    max_threads: Option<u32>,
    max_memory_mb: Option<u64>,
) -> Vec<String> {
    let mut breaches = Vec::new();
    for rule in rules {
        if let Some(cap) = max_memory_mb {
            let required = rule
                .effective_memory()
                .and_then(parse_memory_mb)
                .unwrap_or(0);
            if required > cap {
                breaches.push(format!(
                    "rule '{}' requires {}MB memory but the run's memory cap is {}MB (--max-memory / [resource_budget] max_memory)",
                    rule.name, required, cap
                ));
            }
        }
        if let Some(cap) = max_threads {
            let required = rule.effective_threads();
            if required > cap {
                breaches.push(format!(
                    "rule '{}' requires {} threads but the run's thread cap is {} (--max-threads / [resource_budget] max_threads)",
                    rule.name, required, cap
                ));
            }
        }
    }
    breaches
}

/// Validate that a rule's resource requirements don't exceed system capacity.
/// Returns a list of warning messages (empty if all requirements are within limits).
pub fn validate_resources_against_system(
    rule: &Rule,
    system_threads: u32,
    system_memory_mb: u64,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let req_threads = rule.effective_threads();
    let req_memory = rule
        .effective_memory()
        .and_then(parse_memory_mb)
        .unwrap_or(0);

    if req_threads > system_threads {
        warnings.push(format!(
            "rule '{}' requests {} threads but system has {} (will oversubscribe)",
            rule.name, req_threads, system_threads
        ));
    }

    // `0` means unknown (system memory detection failed) — skip the check
    // rather than warn that every rule exceeds a fictional 0 MB system.
    if system_memory_mb > 0 && req_memory > system_memory_mb {
        warnings.push(format!(
            "rule '{}' requests {}MB but system has {}MB (may OOM)",
            rule.name, req_memory, system_memory_mb
        ));
    }

    // Check disk requirement against available space (warning only)
    if let Some(ref disk) = rule.resources.disk
        && let Some(req_disk_mb) = parse_memory_mb(disk)
    {
        // We don't have workdir here, so just note the requirement
        if req_disk_mb > 100_000 {
            // > 100GB
            warnings.push(format!(
                "rule '{}' requests large disk space ({}) - verify availability",
                rule.name, disk
            ));
        }
    }

    warnings
}

/// Warn about rules whose declared `resources.disk` exceeds the free space
/// in the working directory (issue #75). Warning-only: the run proceeds,
/// but the user knows before committing hours of compute.
pub fn validate_disk_requirements(rules: &[&Rule], workdir: &std::path::Path) -> Vec<String> {
    let mut warnings = Vec::new();
    let available_mb = check_available_disk_mb(workdir).unwrap_or(u64::MAX);

    for rule in rules.iter().copied() {
        if let Some(ref disk) = rule.resources.disk
            && let Some(req_mb) = parse_memory_mb(disk)
            && req_mb > available_mb
        {
            warnings.push(format!(
                "rule '{}' declares {} disk but only {}MB available in {}",
                rule.name,
                disk,
                available_mb,
                workdir.display()
            ));
        }
    }

    warnings
}

/// Check available disk space in a directory.
/// Returns available space in MB, or None if check fails.
/// Only available on Unix platforms.
#[cfg(unix)]
pub fn check_available_disk_mb(path: &std::path::Path) -> Option<u64> {
    fs2::available_space(path)
        .ok()
        .map(|bytes| bytes / 1024 / 1024)
}

/// Stub for non-Unix platforms - always returns None.
#[cfg(not(unix))]
pub fn check_available_disk_mb(_path: &std::path::Path) -> Option<u64> {
    None
}

/// Total capacity of the volume containing `path`, in MB. `None` when the
/// measurement fails (or off Unix). Used by the pre-flight feasibility
/// warning: a `min_free_disk` above the volume's TOTAL capacity can never be
/// satisfied there, no matter what is deleted (issue #1463 F2).
#[cfg(unix)]
pub fn check_total_disk_mb(path: &std::path::Path) -> Option<u64> {
    fs2::total_space(path).ok().map(|bytes| bytes / 1024 / 1024)
}

/// Stub for non-Unix platforms - always returns None.
#[cfg(not(unix))]
pub fn check_total_disk_mb(_path: &std::path::Path) -> Option<u64> {
    None
}

/// Disk-pressure severity for the #843 runtime monitor, ordered
/// `Normal < Reclaim < Hold` so levels compare (used for crossing dedup).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiskPressureLevel {
    /// Plenty of free space — nothing to do.
    Normal,
    /// Free space dropped below `reclaim_free_disk` but not yet below
    /// `min_free_disk`: reclaim regenerable outputs of completed temporary
    /// rules (reclamation fires BEFORE the warn floor as space drops).
    Reclaim,
    /// Free space below `min_free_disk`: hold new dispatches (in-flight
    /// rules keep running) until space is freed — externally or by
    /// reclamation — or the run aborts when no progress is possible.
    Hold,
}

/// Classify available disk space (MB) against the `[engine]` thresholds.
/// Pure so the boundaries are unit-testable on any CI disk. `reclaim_mb` is
/// pre-clamped to `>= min_mb` by `EngineConfig::disk_thresholds()`.
pub fn disk_pressure_level(available_mb: u64, min_mb: u64, reclaim_mb: u64) -> DiskPressureLevel {
    if available_mb < min_mb {
        DiskPressureLevel::Hold
    } else if available_mb < reclaim_mb {
        DiskPressureLevel::Reclaim
    } else {
        DiskPressureLevel::Normal
    }
}

/// Stateful wrapper that turns raw measurements into narrated level
/// transitions: pressure warnings are deduplicated by STATE CROSSING — a
/// level is announced only when it differs from the previously observed
/// one, so a long stretch in `Reclaim` logs once, not every tick. Recovery
/// back to `Normal` is narrated too ("cleared"). Measurement failure (None,
/// e.g. non-Unix) fails open to `Normal` and resets the remembered level as
/// well, so the dispatch cap can never enforce a stale Hold level across a
/// failing measurement.
pub struct DiskPressureMonitor {
    thresholds: (u64, u64), // (min_free_disk, reclaim_free_disk), both MB
    last: DiskPressureLevel,
    /// The most recent successful measurement, in MB. `None` until the
    /// first measurement or after one fails (fail-open). Read by the
    /// structured `dispatch_held` event so it reports the SAME measurement
    /// that classified the level — never a second, drifting statvfs call.
    last_available_mb: Option<u64>,
}

impl DiskPressureMonitor {
    /// The most recently measured level, without re-measuring. Lets the
    /// dispatch cap read the enforced policy between observation points.
    pub fn last_level(&self) -> DiskPressureLevel {
        self.last
    }

    /// The most recent successful free-space measurement, in MB.
    pub fn last_available_mb(&self) -> Option<u64> {
        self.last_available_mb
    }

    pub fn new(min_mb: u64, reclaim_mb: u64) -> Self {
        Self {
            thresholds: (min_mb, reclaim_mb),
            last: DiskPressureLevel::Normal,
            last_available_mb: None,
        }
    }

    /// Measure, classify, and narrate any level crossing. Returns the new
    /// level. `workdir` anchors the `fs2` measurement; `narrate` receives
    /// the formatted warning line (pass `|args| diagnostic_narrate(args, …)`
    /// in the CLI layer).
    pub fn observe(
        &mut self,
        workdir: &std::path::Path,
        narrate: &mut dyn FnMut(std::fmt::Arguments<'_>),
    ) -> DiskPressureLevel {
        let Some(available_mb) = check_available_disk_mb(workdir) else {
            // Fail open: can't measure → don't hold or warn. Reset `last` so
            // a persistent measurement failure doesn't leave a stale Hold
            // level enforcing the dispatch cap after the grace counter has
            // already been cleared — that would wedge the run: neither
            // progressing (cap = 0) nor aborting.
            self.last = DiskPressureLevel::Normal;
            self.last_available_mb = None;
            return DiskPressureLevel::Normal;
        };
        self.last_available_mb = Some(available_mb);
        let (min_mb, reclaim_mb) = self.thresholds;
        let level = disk_pressure_level(available_mb, min_mb, reclaim_mb);
        if level != self.last {
            let message = match level {
                DiskPressureLevel::Normal => format!(
                    "disk pressure cleared: {}MB free (threshold: {}MB)",
                    available_mb, min_mb
                ),
                DiskPressureLevel::Reclaim => format!(
                    "disk pressure WARN: only {}MB free (min {}MB) — reclaiming regenerable outputs of completed temporary rules",
                    available_mb, min_mb
                ),
                DiskPressureLevel::Hold => format!(
                    "disk pressure CRITICAL: only {}MB free (min {}MB) — holding new rule dispatches; \
                     in-flight rules continue. Free space (delete intermediates, `oxo-flow clean`) \
                     or the run will abort after the Hold grace rounds when nothing is in flight \
                     (`OXO_FLOW_DISK_HOLD_ROUNDS` × `OXO_FLOW_DISK_TICK_SECS`, default ~2 minutes).",
                    available_mb, min_mb
                ),
            };
            narrate(format_args!("{message}"));
            self.last = level;
        }
        level
    }
}

/// One reclaimable rule: the completed temporary rule and its
/// workdir-relative output paths (expanded, no wildcards left).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReclaimCandidate {
    pub rule: String,
    pub paths: Vec<String>,
}

/// Warn once per (rule, reason) when mid-run reclaim skips an
/// output_pattern producer whose instances cannot be fully attributed.
/// The disk gate re-evaluates candidates on every tick — an unconditional
/// warn would spam the run log each tick.
fn warn_reclaim_skip(rule: &str, reason: &str) {
    static WARNED: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
        std::sync::OnceLock::new();
    let mut seen = WARNED
        .get_or_init(|| std::sync::Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if seen.insert(format!("{rule}: {reason}")) {
        tracing::warn!(
            rule = %rule,
            "mid-run reclaim skipped temporary output_pattern rule: {reason}; \
             instance outputs stay on disk (nothing is deleted without full attribution)"
        );
    }
}

/// Collect outputs of completed temporary rules that are safe to delete to
/// free disk space (issue #843). A candidate must pass ALL gates:
///
/// - declared `temporary` (regenerable by definition);
/// - completed in the checkpoint (never touch a rule that hasn't finished);
/// - not already tombstoned (post-run cleanup already deleted its outputs);
/// - non-leaf with every consumer completed (deleting outputs of a rule
///   whose consumer still needs them — or hasn't run — breaks the DAG).
///   Consumers are the DAG dependents plus, for `output_pattern`
///   producers (issue #846), any rule whose concrete input matches the
///   config-expanded pattern: pattern producers register no DAG edges by
///   design (dag.rs excludes pattern-claimed outputs from template
///   matching), so `dependents` alone would misclassify them as leaves;
/// - no `protected_output` declaration matches (shared matcher with the
///   failure-invalidation destroy path) — per instance for pattern
///   producers, mirroring the post-run sweep;
/// - every deletion target resolves to a concrete path that exists
///   (unexpanded wildcard remnants `{` are never proposed). Pattern
///   producers expand the recorded instance combos from
///   `checkpoint.output_pattern_domains` — never the pattern-level guess.
///   Fail-safe (issue #846): missing domains or any combo that does not
///   resolve to a concrete path skips the WHOLE rule with a once-per-rule
///   warning — a partial tombstone would claim outputs are gone while
///   un-deleted instances remain on disk.
///
/// Order-independent: rules are visited in `rules` order and paths in
/// declaration order; nothing here depends on hash iteration.
pub fn reclaim_candidates(
    rules: &[Rule],
    dag: &WorkflowDag,
    checkpoint: &crate::executor::CheckpointState,
    workdir: &std::path::Path,
    wildcard_values: &HashMap<String, String>,
    expansion_templates: &HashMap<String, String>,
) -> Vec<ReclaimCandidate> {
    let mut candidates = Vec::new();
    for rule in rules {
        if !rule.temporary || !checkpoint.is_completed(&rule.name) {
            continue;
        }
        // Already tombstoned: the post-run cleanup path owns this rule's
        // deletion (and its outputs are gone) — nothing to reclaim.
        if checkpoint.tombstones.contains_key(&rule.name) {
            continue;
        }
        let dependents = dag.dependents(&rule.name).unwrap_or_default();
        // Issue #846: output_pattern producers register no DAG edges by
        // design (dag.rs excludes pattern-claimed outputs from template
        // matching), so `dependents` alone misclassifies them as leaves.
        // Detect consumers structurally instead: compile the producer's
        // config-expanded output_pattern and match every other rule's
        // config-expanded input paths against it. Consumer instantiation
        // bakes instance inputs ("chunks/1.txt"), which match
        // `^chunks/(?P<i>\S+)\.txt$`; consumer TEMPLATES still carry a
        // `{` placeholder and are skipped so they cannot falsely match.
        let mut consumers: HashSet<String> = dependents.iter().cloned().collect();
        if let Some(pattern) = &rule.output_pattern {
            let expanded_pattern =
                crate::executor::checkpoint::expand_config_in_path(pattern, wildcard_values);
            if let Ok(re) = crate::wildcard::pattern_to_regex(&expanded_pattern) {
                for other in rules {
                    if other.name == rule.name {
                        continue;
                    }
                    for input in other.input.iter() {
                        let expanded = crate::executor::checkpoint::expand_config_in_path(
                            input,
                            wildcard_values,
                        );
                        if !expanded.contains('{') && re.is_match(&expanded) {
                            consumers.insert(other.name.clone());
                            break;
                        }
                    }
                }
            }
        }
        if consumers.is_empty() {
            continue;
        }
        // A consumer only counts as done if it is checkpoint-completed AND
        // its declared outputs still exist. A completed rule whose outputs
        // were deleted (e.g. a mid-run reclaim before #843, or manual
        // cleanup) re-executes and needs its inputs on disk — deleting them
        // underneath it is the reclaim race this gate prevents (#843).
        // Unknown consumers (not in `rules`) are treated as not-done:
        // reclaiming without proof they are finished is unsafe.
        let all_consumers_done = consumers.iter().all(|d| {
            let Some(dep) = rules.iter().find(|r| &r.name == d) else {
                return false;
            };
            checkpoint.is_completed(d)
                && crate::executor::checkpoint::rule_outputs_exist_with_patterns(
                    dep,
                    workdir,
                    wildcard_values,
                    &checkpoint.output_pattern_domains,
                    expansion_templates,
                )
        });
        if !all_consumers_done {
            continue;
        }
        let mut paths: Vec<String> = Vec::new();
        // Compile protection patterns once for every path this rule may
        // reclaim (issue #1670).
        let protected_patterns = crate::executor::output_invalidation::compiled_protected_patterns(
            rule,
            wildcard_values,
        );
        // Any pattern-derived path that cannot be attributed to a concrete
        // instance fails the WHOLE rule (fail-safe, issue #846).
        let mut unattributable = false;
        for (output, from_pattern) in rule
            .output
            .iter()
            .map(|o| (o, false))
            .chain(rule.output_pattern.iter().map(|o| (o, true)))
        {
            let expanded =
                crate::executor::checkpoint::expand_config_in_path(output, wildcard_values);
            if !expanded.contains('{') {
                if protected_patterns
                    .iter()
                    .any(|pattern| pattern.matches(&expanded))
                {
                    continue;
                }
                // Only paths that actually exist can free space.
                if workdir.join(&expanded).exists() {
                    paths.push(expanded);
                }
                continue;
            }
            if !from_pattern {
                // Legacy plain wildcard output: a completed instance's
                // outputs were baked at plan time, so a surviving `{` means
                // this path was never instantiated — skip the path, other
                // concrete outputs still delete (pre-#846 behavior).
                continue;
            }
            // Issue #846: an output_pattern producer has an EMPTY `output`
            // list — the pattern itself is the deletion target, expanded
            // per RECORDED instance combo, never the pattern-level guess.
            // Domains are recorded under the producer TEMPLATE name.
            let template = expansion_templates
                .get(&rule.name)
                .cloned()
                .unwrap_or_else(|| rule.name.clone());
            let combos = checkpoint
                .output_pattern_domains
                .get(&template)
                .filter(|c| !c.is_empty());
            let Some(combos) = combos else {
                warn_reclaim_skip(
                    &rule.name,
                    "no recorded instance bindings (legacy checkpoint or discovery never ran)",
                );
                unattributable = true;
                break;
            };
            for combo in combos {
                let instance = crate::wildcard::expand_pattern(&expanded, combo)
                    .unwrap_or_else(|_| expanded.clone());
                if instance.contains('{') {
                    warn_reclaim_skip(
                        &rule.name,
                        "an instance combo did not resolve to a concrete path",
                    );
                    unattributable = true;
                    break;
                }
                if protected_patterns
                    .iter()
                    .any(|pattern| pattern.matches(&instance))
                {
                    continue;
                }
                // Only instance paths that actually exist can free space; a
                // recorded-but-absent instance has nothing to strand.
                if workdir.join(&instance).exists() && !paths.contains(&instance) {
                    paths.push(instance);
                }
            }
            if unattributable {
                break;
            }
        }
        if unattributable || paths.is_empty() {
            continue;
        }
        candidates.push(ReclaimCandidate {
            rule: rule.name.clone(),
            paths,
        });
    }
    candidates
}

/// Estimate memory requirement from ResourceHint when explicit memory not set.
/// Returns estimated memory in MB.
pub fn estimate_memory_from_hint(hint: &crate::rule::ResourceHint, fallback_mb: u64) -> u64 {
    // If memory_scale is set, use it to scale estimated input size
    if let Some(scale) = hint.memory_scale {
        let size_base_mb = match hint.input_size.as_deref() {
            Some("small") => 1024,    // ~1GB input
            Some("medium") => 10240,  // ~10GB input
            Some("large") => 102400,  // ~100GB input
            Some("xlarge") => 512000, // ~500GB input
            _ => fallback_mb,         // Unknown, use fallback
        };

        let estimated = (size_base_mb as f64 * scale) as u64;
        tracing::debug!(
            input_size = ?hint.input_size,
            memory_scale = scale,
            estimated_mb = estimated,
            "estimated memory from resource_hint"
        );
        return estimated;
    }

    // No memory_scale, return fallback
    fallback_mb
}

/// Get effective memory for a rule, considering ResourceHint as fallback.
pub fn effective_memory_mb(rule: &Rule, fallback_mb: u64) -> u64 {
    // First check explicit memory declaration
    if let Some(mem_str) = rule.effective_memory() {
        return parse_memory_mb(mem_str).unwrap_or(fallback_mb);
    }

    // Check ResourceHint if available
    if let Some(ref hint) = rule.resource_hint {
        return estimate_memory_from_hint(hint, fallback_mb);
    }

    // No memory specified, use fallback
    fallback_mb
}

/// Clamped pool reservation for a rule's threads: requests beyond the pool's
/// total capacity are clamped — the declared request is the tool's upper
/// bound (often an upstream HPC label), not a scheduling requirement. An
/// over-capacity rule reserves the whole pool and therefore runs alone.
fn reservation_threads(rule: &Rule, capacity: u32) -> u32 {
    rule.effective_threads().min(capacity)
}

/// Clamped pool reservation for a rule's memory (MB); unset memory reserves 0.
fn reservation_memory_mb(rule: &Rule, capacity: u64) -> u64 {
    rule.effective_memory()
        .and_then(parse_memory_mb)
        .unwrap_or(0)
        .min(capacity)
}

/// Clamped pool reservation for a rule's GPU demand (issue #1486 D1).
///
/// Demand is [`Resources::requested_gpu_count`] — the maximum of `gpu` and
/// `gpu_spec.count`, never their sum — and the reservation is
/// `min(demand, capacity)`: an over-capacity rule reserves the whole pool and
/// runs alone. `None` capacity means enforcement is off, so nothing is
/// reserved (the historical metadata-only behavior).
fn reservation_gpus(rule: &Rule, capacity: Option<u32>) -> u32 {
    capacity.map_or(0, |capacity| {
        rule.resources.requested_gpu_count().min(capacity)
    })
}

/// Machine-level resource limits (threads + total memory), cgroup-aware where
/// the platform supports it. These are the values shell expansion clamps
/// tool-facing placeholders (`{effective_threads}` / `{effective_memory_mb}`)
/// against, and they double as the pool capacity when building the pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimits {
    /// Machine CPU threads.
    pub threads: u32,
    /// Machine total memory in MB.
    pub memory_mb: u64,
}

/// Planned thread demand at or above this share of the detected CPUs is
/// treated as full-host saturation (issue #1080 R1).
pub const CPU_SATURATION_WARN_PERCENT: u32 = 80;

/// Worst-case planned thread demand of a run (issue #1080 R1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CpuDemand {
    /// Concurrent jobs the plan can actually reach (requested `-j` capped
    /// by the widest parallel wave and the rule count).
    pub concurrent_jobs: usize,
    /// Heaviest thread request among the rules in that wave, clamped to
    /// what the scheduling pool can hand out.
    pub max_rule_threads: u32,
    /// `concurrent_jobs × max_rule_threads`.
    pub demand: u64,
    /// Detected CPUs (cgroup CPU quota / affinity aware).
    pub detected_cpus: u32,
    /// Demand as a percentage of the detected CPUs (may exceed 100).
    pub percent: u32,
}

/// One wave's worst-case demand, or `None` when the wave is empty or the
/// detected CPU count is unknown. `pool_threads` is the effective ceiling
/// the executor will build (explicit CLI / detected, capped by the
/// workflow budget), so a rule declaring more threads than the pool can
/// grant does not inflate the estimate.
fn cpu_demand_of_wave(
    rules: &[&Rule],
    requested_jobs: usize,
    detected_cpus: u32,
    pool_threads: u32,
) -> Option<CpuDemand> {
    if detected_cpus == 0 || rules.is_empty() {
        return None;
    }
    let declared = rules
        .iter()
        .map(|rule| rule.effective_threads().max(1))
        .max()?;
    let max_rule_threads = declared.min(pool_threads.max(1));
    let concurrent_jobs = requested_jobs.max(1).min(rules.len());
    let demand = (concurrent_jobs as u64).saturating_mul(u64::from(max_rule_threads));
    let percent =
        (demand.saturating_mul(100) / u64::from(detected_cpus)).min(u64::from(u32::MAX)) as u32;
    Some(CpuDemand {
        concurrent_jobs,
        max_rule_threads,
        demand,
        detected_cpus,
        percent,
    })
}

/// Compare one wave's worst-case thread demand with the detected CPUs,
/// returning `Some` when it reaches [`CPU_SATURATION_WARN_PERCENT`].
///
/// `max_concurrent_jobs` is the wave width: a run that asks for `-j 8` on
/// a strictly sequential workflow never has eight rules in flight, so it
/// must not be reported as saturating the host.
#[must_use]
pub fn analyze_cpu_demand(
    rules: &[&Rule],
    requested_jobs: usize,
    max_concurrent_jobs: usize,
    detected_cpus: u32,
    pool_threads: u32,
) -> Option<CpuDemand> {
    let width = max_concurrent_jobs.max(1).min(rules.len().max(1));
    let capped_jobs = requested_jobs.max(1).min(width);
    cpu_demand_of_wave(rules, capped_jobs, detected_cpus, pool_threads)
        .filter(|demand| demand.percent >= CPU_SATURATION_WARN_PERCENT)
}

/// Evaluate every scheduled parallel wave separately and report the peak
/// demand (issue #1080 R1). A wide light wave next to an isolated serial
/// heavy wave must not multiply the two, and a targeted run must not
/// borrow parallelism from rules it will never execute.
#[must_use]
pub fn analyze_cpu_demand_waves(
    waves: &[Vec<&Rule>],
    requested_jobs: usize,
    detected_cpus: u32,
    pool_threads: u32,
) -> Option<CpuDemand> {
    waves
        .iter()
        .filter_map(|wave| cpu_demand_of_wave(wave, requested_jobs, detected_cpus, pool_threads))
        .max_by_key(|demand| demand.demand)
        .filter(|demand| demand.percent >= CPU_SATURATION_WARN_PERCENT)
}

/// Tool-facing effective resources for a rule: the declared request clamped
/// to the machine. Unlike the pool reservation (which treats unset values as
/// 0 so the rule never blocks scheduling), tool-facing placeholders need a
/// usable number: unset threads default to 1 and unset memory defaults to the
/// whole machine — the tool may use everything the box has.
/// Detect machine-level limits once per process (threads via
/// affinity/cpuset tightened by any cgroup v2 CPU quota, and total memory
/// via sysinfo with a `/proc/meminfo` fallback).
pub fn detect_system_limits() -> ResourceLimits {
    static SYSTEM_LIMITS: std::sync::OnceLock<ResourceLimits> = std::sync::OnceLock::new();
    *SYSTEM_LIMITS.get_or_init(|| {
        // Affinity/cpuset plus any cgroup v2 CPU quota (issue #1080), so
        // `{effective_threads}` never advertises threads the quota will
        // not admit.
        let threads = crate::executor::process::detect_system_threads();
        // Tool-facing: RAM only, clamped to any cgroup memory.max
        // (issue #855). The scheduling ceiling (pool + container
        // clamps) counts swap separately — but tools that size themselves
        // from this placeholder (JVM heaps, cellranger --localmem) must
        // fit in what the kernel can give WITHOUT paging, or cgroup-aware
        // job managers (live: cellranger count) demand stages the box can
        // never satisfy.
        let memory_mb = crate::executor::process::clamp_to_cgroup_limit(
            crate::executor::process::detect_total_memory_mb(),
            true,
        );
        ResourceLimits { threads, memory_mb }
    })
}

pub fn effective_tool_resources(rule: &Rule, limits: ResourceLimits) -> (u32, u64) {
    let threads = match rule.effective_threads() {
        0 => 1, // unset sentinel (threads <= 1 documented convention)
        n => n.min(limits.threads.max(1)),
    };
    let memory_mb = match rule.effective_memory().and_then(parse_memory_mb) {
        Some(m) if m > 0 => m.min(limits.memory_mb),
        _ => limits.memory_mb,
    };
    (threads, memory_mb)
}

/// A rule's current holdings in the pool — the "who holds what" side of
/// wait diagnostics (issue #123).
#[derive(Debug, Clone, Default)]
pub struct ActiveReservation {
    /// Threads currently held.
    pub threads: u32,
    /// Memory currently held, in MB.
    pub memory_mb: u64,
    /// GPU units currently held — the **clamped pool reservation**
    /// (`min(demand, capacity)`), never the raw declared demand. Release
    /// credits this stored value, so an over-capacity rule cannot return
    /// more GPU units than it took.
    pub gpus: u32,
    /// Concrete GPU device indices assigned to this holder when the local
    /// capacity pool is enabled (issue #1562). Empty when enforcement is off
    /// or the rule requested no GPUs. Assignment is the lowest free indices,
    /// deterministic for a given reservation order.
    pub gpu_devices: Vec<u32>,
    /// Per-group units currently held.
    pub groups: HashMap<String, u32>,
}

/// Resource pool tracking available system resources and custom resource groups.
#[derive(Debug, Clone)]
pub struct ResourcePool {
    /// Available CPU threads.
    pub threads: u32,

    /// Available memory in MB.
    pub memory_mb: u64,

    /// Local GPU capacity when the operator opted into capacity-level
    /// enforcement (`--max-gpus` / `OXO_FLOW_MAX_GPUS`). `None` keeps the
    /// historical behavior: `resources.gpu` is metadata locally and never
    /// gates dispatch. `Some(n)` admits at most `n` GPU units across active
    /// rules; a rule demanding more than `n` reserves the whole pool and runs
    /// alone. `Some(0)` is normalized to `None` by [`Self::with_gpu_capacity`]
    /// (0 means "unset", matching `--max-threads`/`--max-memory`).
    pub gpu_capacity: Option<u32>,

    /// GPU units currently reserved across active holders (the reserved
    /// counter). Only meaningful alongside [`Self::gpu_capacity`]; release
    /// credits each holder's STORED [`ActiveReservation::gpus`], so this can
    /// never drift from the sum of live reservations.
    pub gpu_reserved: u32,

    /// Available capacity for each resource group.
    pub groups: HashMap<String, u32>,

    /// Per-rule active reservations — attribution for wait diagnostics.
    /// A waiting rule holds nothing (reservations are atomic), so this map
    /// never contains waiters; it is the holders-only side of the picture.
    pub active: HashMap<String, ActiveReservation>,
    /// Waiting rules in arrival order (issue #123, the 100% guarantee).
    /// Acquisition is FIFO-gated on this queue: fresh arrivals can never
    /// leapfrog a senior waiter, so priority-inversion starvation is
    /// impossible, not merely unlikely.
    pub waiters: std::collections::VecDeque<String>,
}

impl ResourcePool {
    /// Create a new resource pool with the given limits and group capacities.
    /// GPU enforcement is off by construction; opt in with
    /// [`Self::with_gpu_capacity`].
    pub fn new(threads: u32, memory_mb: u64) -> Self {
        Self {
            threads,
            memory_mb,
            gpu_capacity: None,
            gpu_reserved: 0,
            groups: HashMap::new(),
            active: HashMap::new(),
            waiters: std::collections::VecDeque::new(),
        }
    }

    /// Enable capacity-level local GPU concurrency enforcement (issue #1486
    /// D1). `None` and `Some(0)` keep enforcement off — `0` means "unset",
    /// consistent with `--max-threads`/`--max-memory`.
    #[must_use]
    pub fn with_gpu_capacity(mut self, capacity: Option<u32>) -> Self {
        self.gpu_capacity = capacity.filter(|capacity| *capacity > 0);
        self
    }

    /// GPU units free to hand out right now (`0` when enforcement is off).
    #[must_use]
    pub fn gpu_available(&self) -> u32 {
        self.gpu_capacity
            .map_or(0, |capacity| capacity.saturating_sub(self.gpu_reserved))
    }

    /// Concrete GPU device indices assigned to a current holder, or `None`
    /// when the rule holds no GPU devices (capacity pool off, no GPU request,
    /// or no reservation). The executor exposes these to the child process as
    /// `CUDA_VISIBLE_DEVICES` / `HIP_VISIBLE_DEVICES` (issue #1562).
    #[must_use]
    pub fn gpu_devices_for(&self, rule_name: &str) -> Option<Vec<u32>> {
        self.active
            .get(rule_name)
            .map(|reservation| reservation.gpu_devices.clone())
            .filter(|devices| !devices.is_empty())
    }

    /// Set initial capacities for resource groups.
    pub fn set_groups(&mut self, groups: HashMap<String, u32>) {
        self.groups = groups;
    }

    /// Check if a rule's resource requirements can be satisfied.
    ///
    /// Requests beyond the pool's total capacity are clamped for the check:
    /// the declared value is the tool's upper bound, not a hard scheduling
    /// requirement (an over-capacity rule simply runs alone).
    pub fn can_accommodate(&self, rule: &Rule, max_threads: u32, max_memory_mb: u64) -> bool {
        if self.threads < reservation_threads(rule, max_threads)
            || self.memory_mb < reservation_memory_mb(rule, max_memory_mb)
        {
            return false;
        }

        // GPU capacity (issue #1486 D1): only when the operator opted in.
        if self.gpu_capacity.is_some()
            && self.gpu_available() < reservation_gpus(rule, self.gpu_capacity)
        {
            return false;
        }

        // Check resource groups
        for (group_name, &required_amount) in &rule.resources.groups {
            match self.groups.get(group_name) {
                Some(&available) if available >= required_amount => {}
                _ => return false,
            }
        }

        true
    }

    /// FIFO-gated acquisition (issue #123, the 100% guarantee): a rule may
    /// reserve only when it is the OLDEST waiter. Fresh arrivals can never
    /// leapfrog a senior waiter, so starvation by priority inversion is
    /// impossible, not merely unlikely. Callers loop: `false` = registered
    /// (or already registered) as a waiter, wait for the next release
    /// notification and try again.
    ///
    /// Head-of-line semantics: when the oldest waiter cannot fit yet,
    /// everyone behind it waits too. That can idle capacity briefly, but it
    /// is the price of the guarantee — and it cannot deadlock: free capacity
    /// only grows while waiters stand (holders always release), so the head
    /// eventually fits and the line drains by induction.
    pub fn try_acquire_fair(&mut self, rule: &Rule, max_threads: u32, max_memory_mb: u64) -> bool {
        // An EMPTY queue means no one is ahead: the fast path for
        // uncontended rules (and survivors after a clear).
        let is_head = self.waiters.front().is_none_or(|head| head == &rule.name);
        if is_head && self.can_accommodate(rule, max_threads, max_memory_mb) {
            self.waiters.pop_front();
            self.reserve(rule, max_threads, max_memory_mb);
            return true;
        }
        if !self.waiters.iter().any(|w| w == &rule.name) {
            self.waiters.push_back(rule.name.clone());
        }
        false
    }

    /// Drops every waiter entry — the CLI abort path clears cancelled
    /// in-flight tasks so their registrations never hold the queue hostage
    /// (issue #131 interplay). Live waiters re-register on their next try.
    pub fn clear_waiters(&mut self) {
        self.waiters.clear();
    }

    /// Reserve resources for a rule (clamped to the pool's total capacity).
    pub fn reserve(&mut self, rule: &Rule, max_threads: u32, max_memory_mb: u64) {
        self.threads = self
            .threads
            .saturating_sub(reservation_threads(rule, max_threads));
        self.memory_mb = self
            .memory_mb
            .saturating_sub(reservation_memory_mb(rule, max_memory_mb));

        // Reserve group resources
        for (group_name, &amount) in &rule.resources.groups {
            if let Some(available) = self.groups.get_mut(group_name) {
                *available = available.saturating_sub(amount);
            }
        }

        // GPU capacity (issue #1486 D1): hold the clamped reservation, so an
        // over-capacity rule takes the whole pool and release can credit back
        // exactly what was taken.
        let gpus = reservation_gpus(rule, self.gpu_capacity);
        self.gpu_reserved = self.gpu_reserved.saturating_add(gpus);
        // Issue #1562: assign distinct device indices so concurrent GPU rules
        // do not all land on device 0. Only meaningful when the capacity pool
        // is enabled; `gpu_reserved` accounting already guarantees `gpus`
        // free indices exist (an over-capacity rule takes the whole pool).
        let gpu_devices = if self.gpu_capacity.is_some() && gpus > 0 {
            let used: std::collections::HashSet<u32> = self
                .active
                .values()
                .flat_map(|reservation| reservation.gpu_devices.iter().copied())
                .collect();
            (0..self.gpu_capacity.unwrap_or(0))
                .filter(|index| !used.contains(index))
                .take(gpus as usize)
                .collect()
        } else {
            Vec::new()
        };

        // Attribution for wait diagnostics (issue #123).
        let reservation = ActiveReservation {
            threads: reservation_threads(rule, max_threads),
            memory_mb: reservation_memory_mb(rule, max_memory_mb),
            gpus,
            gpu_devices,
            groups: rule.resources.groups.clone(),
        };
        self.active.insert(rule.name.clone(), reservation);
    }

    /// Release resources after a rule completes (success, failure, or
    /// cancellation — every terminal path calls this).
    ///
    /// Only a rule that actually holds a reservation may credit the pool
    /// back: releasing a rule with no entry in `active` (never reserved —
    /// e.g. a pre-reservation wedge requeued by the #872 watchdog — or
    /// already released by an internal completion path) is a no-op that
    /// credits nothing. An unconditional add-back here would phantom-credit
    /// free capacity and invite oversubscription (the #855 failure class).
    ///
    /// The credit is the STORED reservation, not the rule's current declared
    /// demand: `reserve` clamps to capacity, so crediting the raw value would
    /// over-credit an over-capacity rule (the D4 asymmetry), and GPU
    /// reservations in particular must be returned exactly as taken.
    pub fn release(
        &mut self,
        rule: &Rule,
        max_threads: u32,
        max_memory_mb: u64,
        max_groups: &HashMap<String, u32>,
    ) {
        let Some(reservation) = self.active.remove(&rule.name) else {
            return;
        };
        self.threads = (self.threads + reservation.threads).min(max_threads);
        self.memory_mb = (self.memory_mb + reservation.memory_mb).min(max_memory_mb);
        self.gpu_reserved = self.gpu_reserved.saturating_sub(reservation.gpus);

        // Release group resources
        for (group_name, &amount) in &reservation.groups {
            if let Some(available) = self.groups.get_mut(group_name) {
                let max = max_groups.get(group_name).copied().unwrap_or(u32::MAX);
                *available = (*available + amount).min(max);
            }
        }
    }

    /// Human-readable explanation of why `rule` cannot be accommodated right
    /// now, naming the top holders of whatever it needs (issue #123).
    ///
    /// Used by the executor's wait diagnostics — a rule stuck waiting on a
    /// contended group (or on threads/memory) must surface WHO holds it, so
    /// priority-inversion starvation is visible in the log instead of
    /// manifesting as rules that print "Running" and never spawn.
    ///
    /// Note: requests beyond the pool's total capacity are clamped by
    /// `can_accommodate`/`reserve` (an over-capacity rule runs alone), so a
    /// threads/memory/GPU shortfall only ever arises from active holders —
    /// the report is a contention picture, not an impossibility picture.
    pub fn blockage_report(&self, rule: &Rule, max_threads: u32, max_memory_mb: u64) -> String {
        let mut parts: Vec<String> = Vec::new();

        let need_threads = reservation_threads(rule, max_threads);
        if self.threads < need_threads {
            parts.push(format!(
                "threads: need {need_threads}, have {}",
                self.threads
            ));
        }
        let need_memory = reservation_memory_mb(rule, max_memory_mb);
        if self.memory_mb < need_memory {
            parts.push(format!(
                "memory: need {need_memory}MB, have {}MB",
                self.memory_mb
            ));
        }
        let need_gpus = reservation_gpus(rule, self.gpu_capacity);
        if self.gpu_capacity.is_some() && self.gpu_available() < need_gpus {
            let mut holders: Vec<&str> = self
                .active
                .iter()
                .filter(|(_, reservation)| reservation.gpus > 0)
                .map(|(name, _)| name.as_str())
                .collect();
            holders.sort_unstable();
            let holder_note = if holders.is_empty() {
                "(none active)".to_string()
            } else {
                format!("held by [{}]", holders.join(", "))
            };
            parts.push(format!(
                "gpus: need {need_gpus}, have {} {holder_note}",
                self.gpu_available()
            ));
        }
        for (group_name, &required) in &rule.resources.groups {
            let available = self.groups.get(group_name).copied().unwrap_or(0);
            if available < required {
                let mut holders: Vec<&str> = self
                    .active
                    .iter()
                    .filter(|(_, r)| r.groups.get(group_name).copied().unwrap_or(0) > 0)
                    .map(|(name, _)| name.as_str())
                    .collect();
                // HashMap order would render a different holder list every
                // run — sort like `running_rules()` does (running_rules sorts;
                // the old test even pinned the NONdeterminism in).
                holders.sort_unstable();
                let holder_note = if holders.is_empty() {
                    "(none active)".to_string()
                } else {
                    format!("held by [{}]", holders.join(", "))
                };
                parts.push(format!(
                    "group '{group_name}': need {required}, have {available} {holder_note}"
                ));
            }
        }
        if parts.is_empty() {
            // No constraint shortfall: the rule COULD fit right now, so the
            // FIFO guarantee (issue #123) is what blocks it — an older
            // waiter stands ahead in the queue. Name the line ahead; the
            // previous "no single constraint found" fallback misdiagnosed
            // this reachable contention state as an internal inconsistency
            // (issue #136). When the queue is empty this is unreachable
            // (an empty queue plus satisfiable needs always acquires), so
            // the fallback below is purely defensive.
            let ahead: Vec<&str> = self
                .waiters
                .iter()
                .take_while(|w| *w != &rule.name)
                .map(|w| w.as_str())
                .collect();
            if ahead.is_empty() {
                parts.push("waiting for a release — head of the FIFO queue".to_string());
            } else {
                parts.push(format!(
                    "queued behind [{}] — older waiters acquire first (FIFO)",
                    ahead.join(", ")
                ));
            }
        }

        // Top thread/memory holders help even when a group is the blocker.
        let mut by_threads: Vec<(&str, u32)> = self
            .active
            .iter()
            .map(|(n, r)| (n.as_str(), r.threads))
            .collect();
        // Deterministic tie order: equal holders otherwise render in
        // HashMap iteration order.
        by_threads.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let mut by_memory: Vec<(&str, u64)> = self
            .active
            .iter()
            .map(|(n, r)| (n.as_str(), r.memory_mb))
            .collect();
        by_memory.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let top_threads: Vec<String> = by_threads
            .iter()
            .take(3)
            .filter(|(_, t)| *t > 0)
            .map(|(n, t)| format!("{n}({t}t)"))
            .collect();
        let top_memory: Vec<String> = by_memory
            .iter()
            .take(3)
            .filter(|(_, m)| *m > 0)
            .map(|(n, m)| format!("{n}({m}MB)"))
            .collect();
        let mut by_gpus: Vec<(&str, u32)> = self
            .active
            .iter()
            .map(|(n, reservation)| (n.as_str(), reservation.gpus))
            .collect();
        by_gpus.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let top_gpus: Vec<String> = by_gpus
            .iter()
            .take(3)
            .filter(|(_, gpus)| *gpus > 0)
            .map(|(n, gpus)| format!("{n}({gpus}gpu)"))
            .collect();
        if !top_threads.is_empty() {
            parts.push(format!("top thread holders: [{}]", top_threads.join(", ")));
        }
        if !top_memory.is_empty() {
            parts.push(format!("top memory holders: [{}]", top_memory.join(", ")));
        }
        if !top_gpus.is_empty() {
            parts.push(format!("top GPU holders: [{}]", top_gpus.join(", ")));
        }
        parts.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkflowConfig;
    use crate::rule::{EnvironmentSpec, Resources};

    fn make_rules() -> Vec<Rule> {
        vec![
            Rule {
                name: "a".to_string(),
                input: vec![].into(),
                output: vec!["a.txt".to_string()].into(),
                shell: Some("echo a".to_string()),
                script: None,
                threads: None,
                memory: None,
                resources: Resources::default(),
                environment: EnvironmentSpec::default(),
                log: None,
                benchmark: None,
                params: HashMap::new(),
                priority: 0,
                target: false,
                group: None,
                description: None,
                ..Default::default()
            },
            Rule {
                name: "b".to_string(),
                input: vec!["a.txt".to_string()].into(),
                output: vec!["b.txt".to_string()].into(),
                shell: Some("echo b".to_string()),
                script: None,
                threads: None,
                memory: None,
                resources: Resources::default(),
                environment: EnvironmentSpec::default(),
                log: None,
                benchmark: None,
                params: HashMap::new(),
                priority: 0,
                target: false,
                group: None,
                description: None,
                ..Default::default()
            },
        ]
    }

    #[test]
    fn scheduler_initial_state() {
        let state = SchedulerState::new(&["a", "b"]);
        assert_eq!(state.status("a"), Some(JobStatus::Pending));
        assert_eq!(state.status("b"), Some(JobStatus::Pending));
        assert!(!state.is_complete());
    }

    #[test]
    fn scheduler_ready_rules() {
        let rules = make_rules();
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let state = SchedulerState::new(&["a", "b"]);

        let ready = state.ready_rules(&dag).unwrap();
        assert_eq!(ready, vec!["a"]);
    }

    /// #1400 review F1: a rule whose upstream FAILED stays Pending but is
    /// never `ready` — `pending_rules` must still report it, since under a
    /// latched cost stop it is stranded exactly like a ready rule.
    #[test]
    fn pending_rules_includes_failed_dependency_blockees() {
        let mut state = SchedulerState::new(&["a", "b"]);
        state.mark_completed(JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: "a".to_string(),
            status: JobStatus::Failed,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: Some(1),
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        });
        let dag = WorkflowDag::from_rules(&make_rules()).unwrap();
        assert!(state.ready_rules(&dag).unwrap().is_empty());
        assert_eq!(state.pending_rules(), vec!["b".to_string()]);
        assert!(!state.is_complete());
        // Terminal states leave nothing pending.
        state.mark_completed(JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: "b".to_string(),
            status: JobStatus::Skipped,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: Some("blocked by failed upstream dependency".into()),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        });
        assert!(state.pending_rules().is_empty());
        assert!(state.is_complete());
    }

    /// Two-sample diamond: `a → (b ∥ c) → d`, one instance per sample.
    /// `dispatch_order` is written verbatim into `[engine]` when `Some`.
    fn diamond_config(dispatch_order: Option<&str>) -> WorkflowConfig {
        let engine = dispatch_order
            .map(|order| format!("[engine]\ndispatch_order = \"{order}\"\n"))
            .unwrap_or_default();
        let toml = format!(
            r#"
[workflow]
name = "diamond"
{engine}
[[sample_groups]]
name = "batch"
samples = ["S1", "S2"]

[[rules]]
name = "a"
shell = "touch out/{{sample}}/a.txt"
output = ["out/{{sample}}/a.txt"]

[[rules]]
name = "b"
input = ["out/{{sample}}/a.txt"]
shell = "touch out/{{sample}}/b.txt"
output = ["out/{{sample}}/b.txt"]

[[rules]]
name = "c"
input = ["out/{{sample}}/a.txt"]
shell = "touch out/{{sample}}/c.txt"
output = ["out/{{sample}}/c.txt"]

[[rules]]
name = "d"
input = ["out/{{sample}}/b.txt", "out/{{sample}}/c.txt"]
shell = "touch out/{{sample}}/d.txt"
output = ["out/{{sample}}/d.txt"]
"#
        );
        let mut config: WorkflowConfig = toml::from_str(&toml).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        config
    }

    fn success_record(rule: String) -> JobRecord {
        JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule,
            status: JobStatus::Success,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        }
    }

    /// Dispatch one ready rule at a time (`-j 1`) and record the sequence.
    fn dispatch_sequence(config: &WorkflowConfig) -> Vec<String> {
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let names: Vec<&str> = config.rules.iter().map(|rule| rule.name.as_str()).collect();
        let mut state =
            SchedulerState::new(&names).with_dispatch(DispatchKeys::from_config(config));
        let mut sequence = Vec::new();
        while !state.is_complete() {
            let ready = state.ready_rules(&dag).unwrap();
            assert!(
                !ready.is_empty(),
                "no ready rule before completion: {sequence:?}"
            );
            let next = ready[0].clone();
            state.mark_completed(success_record(next.clone()));
            sequence.push(next);
        }
        sequence
    }

    #[test]
    fn rule_dispatch_keeps_historical_phase_order() {
        // Regression baseline (issue #1089): the default mode dispatches
        // every instance of one rule before the next rule's instances —
        // alphabetical instance-name order, unchanged by this feature.
        let config = diamond_config(None);
        assert_eq!(config.dispatch_order(), DispatchOrder::Rule);
        assert_eq!(
            dispatch_sequence(&config),
            vec![
                "a_batch_S1",
                "a_batch_S2",
                "b_batch_S1",
                "b_batch_S2",
                "c_batch_S1",
                "c_batch_S2",
                "d_batch_S1",
                "d_batch_S2",
            ]
        );
    }

    #[test]
    fn explicit_rule_dispatch_matches_the_default() {
        // `dispatch_order = "rule"` is the documented default spelled out.
        let default = diamond_config(None);
        let explicit = diamond_config(Some("rule"));
        assert_eq!(default.dispatch_order(), explicit.dispatch_order());
        assert_eq!(dispatch_sequence(&default), dispatch_sequence(&explicit));
    }

    #[test]
    fn sample_dispatch_orders_stages_within_one_sample() {
        // Issue #1089: with equal priority, ready ties follow the sample
        // binding then the `[[rules]]` declaration order. Sample 1's whole
        // diamond drains before sample 2's producer starts, so per-sample
        // results appear as each sample completes.
        let config = diamond_config(Some("sample"));
        assert_eq!(config.dispatch_order(), DispatchOrder::Sample);
        assert_eq!(
            dispatch_sequence(&config),
            vec![
                "a_batch_S1",
                "b_batch_S1",
                "c_batch_S1",
                "d_batch_S1",
                "a_batch_S2",
                "b_batch_S2",
                "c_batch_S2",
                "d_batch_S2",
            ]
        );
    }

    #[test]
    fn sample_key_leads_over_orthogonal_value_bindings() {
        // A `[[values]]` fan-out is orthogonal to the sample fan-out. The
        // sample identity must lead the key so value A of sample 2 does not
        // interleave between sample 1's values (issue #1089).
        let mut config: WorkflowConfig = toml::from_str(
            r#"
[workflow]
name = "values"
[engine]
dispatch_order = "sample"
[[sample_groups]]
name = "batch"
samples = ["S1", "S2"]
[[values]]
name = "assembler"
values = ["A", "B"]
[[rules]]
name = "run"
shell = "touch out/{sample}/{assembler}.txt"
output = ["out/{sample}/{assembler}.txt"]
"#,
        )
        .unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let names: Vec<&str> = config.rules.iter().map(|rule| rule.name.as_str()).collect();
        let state = SchedulerState::new(&names).with_dispatch(DispatchKeys::from_config(&config));
        assert_eq!(
            state.ready_rules(&dag).unwrap(),
            vec![
                "run_assembler_A_batch_S1",
                "run_assembler_B_batch_S1",
                "run_assembler_A_batch_S2",
                "run_assembler_B_batch_S2",
            ]
        );
    }

    #[test]
    fn scheduler_ready_rules_ignores_unscheduled_dep() {
        // Mirrors a targeted `-t` run: the planner prunes a when-gated-false
        // producer `p` but keeps its consumer `c` because another producer
        // survives (OR-per-output propagation). `c` therefore depends on `p`
        // in the DAG while `p` is absent from the scheduler statuses.
        let rules = vec![
            Rule {
                name: "a".to_string(),
                input: vec![].into(),
                output: vec!["a.txt".to_string()].into(),
                shell: Some("echo a".to_string()),
                script: None,
                threads: None,
                memory: None,
                resources: Resources::default(),
                environment: EnvironmentSpec::default(),
                log: None,
                benchmark: None,
                params: HashMap::new(),
                priority: 0,
                target: false,
                group: None,
                description: None,
                ..Default::default()
            },
            Rule {
                name: "p".to_string(),
                input: vec![].into(),
                output: vec!["p.txt".to_string()].into(),
                shell: Some("echo p".to_string()),
                script: None,
                threads: None,
                memory: None,
                resources: Resources::default(),
                environment: EnvironmentSpec::default(),
                log: None,
                benchmark: None,
                params: HashMap::new(),
                priority: 0,
                target: false,
                group: None,
                description: None,
                ..Default::default()
            },
            Rule {
                name: "c".to_string(),
                input: vec!["a.txt".to_string(), "p.txt".to_string()].into(),
                output: vec!["c.txt".to_string()].into(),
                shell: Some("echo c".to_string()),
                script: None,
                threads: None,
                memory: None,
                resources: Resources::default(),
                environment: EnvironmentSpec::default(),
                log: None,
                benchmark: None,
                params: HashMap::new(),
                priority: 0,
                target: false,
                group: None,
                description: None,
                ..Default::default()
            },
        ];
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        // Simulate the plan: `a` and `c` are scheduled; pruned producer `p` is not.
        let state = SchedulerState::new(&["a", "c"]);

        let ready = state.ready_rules(&dag).unwrap();
        assert_eq!(ready, vec!["a"]);
        // And once `a` completes, `c` becomes ready despite the absent `p`.
        let mut state = state;
        state.mark_completed(JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: "a".to_string(),
            status: JobStatus::Success,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: Some(0),
            stdout: Some(String::new()),
            stderr: Some(String::new()),
            command: Some(String::new()),
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: Some(String::new()),
        });
        let ready = state.ready_rules(&dag).unwrap();
        assert_eq!(ready, vec!["c"]);
    }

    #[test]
    fn scheduler_mark_running_and_complete() {
        let rules = make_rules();
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut state = SchedulerState::new(&["a", "b"]);

        state.mark_running("a");
        assert_eq!(state.status("a"), Some(JobStatus::Running));
        assert_eq!(state.running_count(), 1);

        state.mark_completed(JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: "a".to_string(),
            status: JobStatus::Success,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        });

        assert_eq!(state.status("a"), Some(JobStatus::Success));
        assert_eq!(state.running_count(), 0);

        // Now "b" should be ready
        let ready = state.ready_rules(&dag).unwrap();
        assert_eq!(ready, vec!["b"]);
    }

    #[test]
    fn scheduler_summary() {
        let mut state = SchedulerState::new(&["a", "b", "c"]);
        state.mark_running("a");
        let summary = state.summary();
        assert_eq!(summary.total, 3);
        assert_eq!(summary.running, 1);
        assert_eq!(summary.pending, 2);
    }

    #[test]
    fn scheduler_reset_to_pending_requeues_dispatched_rule() {
        let rules = make_rules();
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut state = SchedulerState::new(&["a", "b"]);

        state.mark_running("a");
        assert_eq!(state.running_count(), 1);

        state.reset_to_pending("a");
        assert_eq!(state.status("a"), Some(JobStatus::Pending));
        assert_eq!(state.running_count(), 0);
        assert!(state.running_rules().is_empty());

        // The requeued rule is immediately ready again (no dependencies).
        let ready = state.ready_rules(&dag).unwrap();
        assert_eq!(ready, vec!["a"]);
    }

    #[test]
    fn scheduler_reset_to_pending_unknown_rule_is_noop() {
        let mut state = SchedulerState::new(&["a"]);
        state.reset_to_pending("missing");
        assert_eq!(state.status("missing"), None);
        assert_eq!(state.running_count(), 0);
    }

    #[test]
    fn scheduler_mark_child_exited_frees_slot_but_holds_dependents() {
        // OPT-03 (issue #1520): the -j dispatch slot turns over at child
        // exit, while the Running STATUS — and therefore dependent
        // admission — stays held until mark_completed lands the verdict.
        let rules = make_rules();
        let dag = WorkflowDag::from_rules(&rules).unwrap();
        let mut state = SchedulerState::new(&["a", "b"]);

        state.mark_running("a");
        assert_eq!(state.running_count(), 1);
        assert_eq!(state.status("a"), Some(JobStatus::Running));
        assert!(state.ready_rules(&dag).unwrap().is_empty());

        state.mark_child_exited("a");
        // Slot freed for the dispatch cap…
        assert_eq!(state.running_count(), 0);
        assert!(state.running_rules().is_empty());
        // …but the status is still Running, so dependent "b" is NOT ready,
        // and the rule is neither pending nor complete.
        assert_eq!(state.status("a"), Some(JobStatus::Running));
        assert!(state.ready_rules(&dag).unwrap().is_empty());
        assert!(!state.is_complete());

        // The later terminal verdict clears the same slot idempotently and
        // admits the dependent.
        state.mark_completed(JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: "a".to_string(),
            status: JobStatus::Success,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        });
        assert_eq!(state.running_count(), 0);
        assert_eq!(state.ready_rules(&dag).unwrap(), vec!["b"]);
        assert!(!state.is_complete());
    }

    #[test]
    fn scheduler_mark_child_exited_unknown_rule_is_noop() {
        let mut state = SchedulerState::new(&["a"]);
        state.mark_child_exited("missing");
        assert_eq!(state.running_count(), 0);
        assert_eq!(state.status("missing"), None);
    }

    #[test]
    fn scheduler_reset_to_pending_keeps_completed_verdict() {
        // A rule that already finished is NOT touched by a requeue of a
        // different (stuck) rule — reset only flips the named rule.
        let mut state = SchedulerState::new(&["a", "b"]);
        state.mark_completed(JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: "a".to_string(),
            status: JobStatus::Success,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        });
        state.mark_running("b");
        state.reset_to_pending("b");

        assert_eq!(state.status("a"), Some(JobStatus::Success));
        assert_eq!(state.status("b"), Some(JobStatus::Pending));
    }

    #[test]
    fn parse_memory() {
        assert_eq!(parse_memory_mb("8G"), Some(8192));
        assert_eq!(parse_memory_mb("16384M"), Some(16384));
        assert_eq!(parse_memory_mb("1T"), Some(1048576));
        // Sub-megabyte values round to 0 MB, which is meaningless — return None.
        assert!(parse_memory_mb("512K").is_none());
        assert!(parse_memory_mb("").is_none());
        assert!(parse_memory_mb("abc").is_none());
    }

    #[test]
    fn resource_pool() {
        let rules = make_rules();
        let pool = ResourcePool::new(16, 32768);
        assert!(pool.can_accommodate(&rules[0], 16, 32768));
    }

    #[test]
    fn resource_pool_clamps_requests_beyond_total_capacity() {
        // A small machine (4 threads, 3.7GB): a rule requesting 96 threads /
        // 72G must still be schedulable — clamped to the total capacity, it
        // reserves the whole pool and runs alone.
        let mut rule = make_rules().into_iter().next().unwrap();
        rule.resources.threads = 96;
        rule.resources.memory = Some("72G".to_string());

        let mut pool = ResourcePool::new(4, 3723);
        assert!(pool.can_accommodate(&rule, 4, 3723));
        pool.reserve(&rule, 4, 3723);
        assert_eq!(pool.threads, 0);
        assert_eq!(pool.memory_mb, 0);

        // A second 1-thread rule cannot fit while the clamped rule holds the
        // pool — over-capacity rules serialize, they do not oversubscribe.
        let mut small = make_rules().into_iter().next().unwrap();
        small.resources.threads = 1;
        assert!(!pool.can_accommodate(&small, 4, 3723));

        // Release restores the pool exactly.
        pool.release(&rule, 4, 3723, &HashMap::new());
        assert_eq!(pool.threads, 4);
        assert_eq!(pool.memory_mb, 3723);
        assert!(pool.can_accommodate(&small, 4, 3723));
    }

    /// A rule declaring GPU demand through either spelling (issue #1486 D1).
    fn gpu_rule(name: &str, gpu: Option<u32>, gpu_spec_count: Option<u32>) -> Rule {
        let mut rule = Rule {
            name: name.to_string(),
            ..Default::default()
        };
        rule.resources.gpu = gpu;
        rule.resources.gpu_spec = gpu_spec_count.map(|count| crate::rule::GpuSpec {
            count,
            ..Default::default()
        });
        rule
    }

    #[test]
    fn gpu_demand_is_the_max_of_gpu_and_gpu_spec_not_the_sum() {
        // `gpu_spec` is an alternative spelling, not an additional
        // allocation: max(1, 3) = 3, never 4.
        assert_eq!(
            gpu_rule("both", Some(1), Some(3))
                .resources
                .requested_gpu_count(),
            3
        );
        assert_eq!(
            gpu_rule("both", Some(3), Some(1))
                .resources
                .requested_gpu_count(),
            3
        );
        assert_eq!(
            gpu_rule("simple", Some(2), None)
                .resources
                .requested_gpu_count(),
            2
        );
        assert_eq!(
            gpu_rule("spec", None, Some(2))
                .resources
                .requested_gpu_count(),
            2
        );
        assert_eq!(
            gpu_rule("zero", Some(0), None)
                .resources
                .requested_gpu_count(),
            0
        );
        assert_eq!(
            gpu_rule("none", None, None).resources.requested_gpu_count(),
            0
        );
    }

    #[test]
    fn gpu_capacity_unset_does_not_gate_dispatch() {
        // Historical behavior, preserved: without `--max-gpus` three GPU
        // rules are all admissible concurrently and nothing is accounted.
        let mut pool = ResourcePool::new(16, 32768);
        let rules = [
            gpu_rule("a", Some(1), None),
            gpu_rule("b", Some(1), None),
            gpu_rule("c", Some(1), None),
        ];
        for rule in &rules {
            assert!(
                pool.try_acquire_fair(rule, 16, 32768),
                "{} must acquire",
                rule.name
            );
        }
        assert_eq!(pool.active.len(), 3);
        assert_eq!(pool.gpu_capacity, None);
        assert_eq!(pool.gpu_reserved, 0);
    }

    #[test]
    fn gpu_capacity_one_serializes_acquisitions() {
        // Capacity 1: only one GPU rule may hold the pool at a time. The
        // assertion is on pool state (no wall clock).
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(1));
        let a = gpu_rule("a", Some(1), None);
        let b = gpu_rule("b", Some(1), None);
        let c = gpu_rule("c", Some(1), None);

        assert!(pool.try_acquire_fair(&a, 16, 32768));
        assert_eq!(pool.active.len(), 1, "exactly one GPU holder");
        assert!(!pool.try_acquire_fair(&b, 16, 32768));
        assert!(!pool.try_acquire_fair(&c, 16, 32768));
        assert_eq!(pool.active.len(), 1, "still exactly one GPU holder");
        assert_eq!(pool.gpu_reserved, 1);
        assert_eq!(pool.gpu_available(), 0);

        pool.release(&a, 16, 32768, &HashMap::new());
        assert_eq!(pool.gpu_reserved, 0);
        assert!(pool.try_acquire_fair(&b, 16, 32768), "FIFO head acquires");
        assert_eq!(pool.active.len(), 1);
        pool.release(&b, 16, 32768, &HashMap::new());
        assert!(pool.try_acquire_fair(&c, 16, 32768));
        pool.release(&c, 16, 32768, &HashMap::new());
        assert_eq!(pool.gpu_reserved, 0);
        assert_eq!(pool.gpu_available(), 1);
    }

    #[test]
    fn gpu_capacity_two_admits_two_and_blocks_the_third() {
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(2));
        let a = gpu_rule("a", Some(1), None);
        let b = gpu_rule("b", Some(1), None);
        let c = gpu_rule("c", Some(1), None);

        assert!(pool.try_acquire_fair(&a, 16, 32768));
        assert!(pool.try_acquire_fair(&b, 16, 32768));
        assert_eq!(pool.active.len(), 2);
        assert!(!pool.try_acquire_fair(&c, 16, 32768));

        pool.release(&a, 16, 32768, &HashMap::new());
        assert!(
            pool.try_acquire_fair(&c, 16, 32768),
            "a freed unit admits c"
        );
        assert_eq!(pool.active.len(), 2);
        assert_eq!(pool.gpu_reserved, 2);
    }

    #[test]
    fn gpu_capacity_pool_assigns_distinct_lowest_free_device_indices() {
        // Issue #1562: concurrent GPU rules must not all land on device 0.
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(2));
        let a = gpu_rule("a", Some(1), None);
        let b = gpu_rule("b", Some(1), None);
        assert!(pool.try_acquire_fair(&a, 16, 32768));
        assert!(pool.try_acquire_fair(&b, 16, 32768));
        assert_eq!(pool.gpu_devices_for("a"), Some(vec![0]));
        assert_eq!(pool.gpu_devices_for("b"), Some(vec![1]));

        // The pool is full; a third GPU rule waits.
        let c = gpu_rule("c", Some(1), None);
        assert!(!pool.try_acquire_fair(&c, 16, 32768));

        // Releasing "a" frees index 0; the queued "c" takes the lowest free.
        pool.release(&a, 16, 32768, &HashMap::new());
        assert!(pool.try_acquire_fair(&c, 16, 32768));
        assert_eq!(pool.gpu_devices_for("c"), Some(vec![0]));

        // A many-GPU rule gets its whole contiguous free set.
        let d = gpu_rule("d", Some(2), None);
        pool.release(&b, 16, 32768, &HashMap::new());
        pool.release(&c, 16, 32768, &HashMap::new());
        assert!(pool.try_acquire_fair(&d, 16, 32768));
        assert_eq!(pool.gpu_devices_for("d"), Some(vec![0, 1]));

        // No GPU request → no devices, even while the pool is enabled.
        let plain = Rule {
            name: "plain".to_string(),
            ..Default::default()
        };
        pool.release(&d, 16, 32768, &HashMap::new());
        assert!(pool.try_acquire_fair(&plain, 16, 32768));
        assert_eq!(pool.gpu_devices_for("plain"), None);
    }

    #[test]
    fn gpu_capacity_over_capacity_rule_reserves_the_whole_pool() {
        // Demand above capacity runs alone: the reservation is clamped to the
        // capacity, and release credits exactly that stored reservation.
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(2));
        let huge = gpu_rule("huge", Some(5), None);
        let small = gpu_rule("small", Some(1), None);

        assert!(pool.try_acquire_fair(&huge, 16, 32768));
        assert_eq!(pool.active["huge"].gpus, 2, "stored reservation is clamped");
        assert_eq!(pool.gpu_reserved, 2);
        assert!(!pool.try_acquire_fair(&small, 16, 32768));

        pool.release(&huge, 16, 32768, &HashMap::new());
        assert_eq!(pool.gpu_reserved, 0, "release credits the stored 2, not 5");
        assert!(pool.try_acquire_fair(&small, 16, 32768));
    }

    #[test]
    fn gpu_release_after_failure_frees_capacity() {
        // Every terminal path (failure/cancel included) calls `release`; the
        // pool must hand the unit to the next waiter and a duplicate release
        // must never phantom-credit.
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(1));
        let failed = gpu_rule("failed", Some(1), None);
        let next = gpu_rule("next", Some(1), None);

        assert!(pool.try_acquire_fair(&failed, 16, 32768));
        assert!(!pool.try_acquire_fair(&next, 16, 32768));
        pool.release(&failed, 16, 32768, &HashMap::new());
        assert_eq!(pool.gpu_reserved, 0);
        pool.release(&failed, 16, 32768, &HashMap::new());
        assert_eq!(pool.gpu_reserved, 0, "duplicate release credits nothing");
        assert_eq!(pool.gpu_available(), 1, "no over-credit");
        assert!(pool.try_acquire_fair(&next, 16, 32768));
    }

    #[test]
    fn gpu_capacity_zero_is_unset() {
        // `--max-gpus 0` / `OXO_FLOW_MAX_GPUS=0` = enforcement off, matching
        // the --max-threads/--max-memory convention.
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(0));
        assert_eq!(pool.gpu_capacity, None);
        let a = gpu_rule("a", Some(1), None);
        let b = gpu_rule("b", Some(1), None);
        assert!(pool.try_acquire_fair(&a, 16, 32768));
        assert!(pool.try_acquire_fair(&b, 16, 32768));
        assert_eq!(pool.gpu_reserved, 0);
    }

    #[test]
    fn gpu_spec_only_demand_is_accounted() {
        // A `gpu_spec`-only rule consumes capacity exactly like `gpu`.
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(1));
        let spec_only = gpu_rule("spec_only", None, Some(1));
        let simple = gpu_rule("simple", Some(1), None);
        assert!(pool.try_acquire_fair(&spec_only, 16, 32768));
        assert_eq!(pool.active["spec_only"].gpus, 1);
        assert!(!pool.try_acquire_fair(&simple, 16, 32768));
    }

    #[test]
    fn gpu_capacity_does_not_block_rules_without_gpu_demand() {
        // The cap gates GPU demand only: a CPU-only rule shares the pool.
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(1));
        let gpu = gpu_rule("gpu", Some(1), None);
        let cpu_only = Rule {
            name: "cpu_only".to_string(),
            ..Default::default()
        };
        assert!(pool.try_acquire_fair(&gpu, 16, 32768));
        assert!(pool.try_acquire_fair(&cpu_only, 16, 32768));
        assert_eq!(pool.active.len(), 2);
        assert_eq!(pool.gpu_reserved, 1);
    }

    #[test]
    fn gpu_zero_declaration_has_no_demand() {
        // An explicit `gpu = 0` (or `gpu_spec.count = 0`) asks for no GPU:
        // it must not consume capacity or be blocked by a full pool.
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(1));
        let holder = gpu_rule("holder", Some(1), None);
        assert!(pool.try_acquire_fair(&holder, 16, 32768));

        let zero = gpu_rule("zero", Some(0), None);
        assert_eq!(zero.resources.requested_gpu_count(), 0);
        assert!(
            pool.try_acquire_fair(&zero, 16, 32768),
            "gpu = 0 demands nothing and must not be blocked"
        );
        assert_eq!(pool.active["zero"].gpus, 0);
        assert_eq!(pool.gpu_reserved, 1, "the zero rule reserves no GPU");

        let zero_spec = gpu_rule("zero_spec", None, Some(0));
        assert_eq!(zero_spec.resources.requested_gpu_count(), 0);
        assert!(
            pool.try_acquire_fair(&zero_spec, 16, 32768),
            "gpu_spec.count = 0 demands nothing"
        );
        assert_eq!(pool.gpu_reserved, 1);
    }

    #[test]
    fn gpu_blockage_report_names_the_holder() {
        let mut pool = ResourcePool::new(16, 32768).with_gpu_capacity(Some(1));
        let holder = gpu_rule("holder", Some(1), None);
        let waiter = gpu_rule("waiter", Some(1), None);
        assert!(pool.try_acquire_fair(&holder, 16, 32768));
        let report = pool.blockage_report(&waiter, 16, 32768);
        assert!(report.contains("gpus: need 1, have 0"), "{report}");
        assert!(
            report.contains("top GPU holders: [holder(1gpu)]"),
            "{report}"
        );
    }

    #[test]
    fn release_credits_stored_requests_not_the_raw_demand() {
        // D4 regression: reserve clamps to capacity, so release must credit
        // the stored reservation. Crediting the rule's (mutated) raw demand
        // would leave phantom capacity behind.
        let mut pool = ResourcePool::new(16, 32768);
        pool.set_groups([("limit".to_string(), 2)].into_iter().collect());
        let mut rule = Rule {
            name: "holder".to_string(),
            resources: crate::rule::Resources {
                threads: 4,
                memory: Some("8G".to_string()),
                groups: [("limit".to_string(), 2)].into_iter().collect(),
                ..Default::default()
            },
            ..Default::default()
        };
        pool.reserve(&rule, 16, 32768);
        assert_eq!(pool.threads, 12);
        assert_eq!(pool.memory_mb, 24576);

        // Simulate a rule whose declaration changed before release.
        rule.resources.threads = 1;
        rule.resources.memory = Some("1G".to_string());
        rule.resources.groups.insert("limit".to_string(), 1);
        pool.release(
            &rule,
            16,
            32768,
            &[("limit".to_string(), 2)].into_iter().collect(),
        );
        assert_eq!(pool.threads, 16, "stored 4 threads restored, not raw 1");
        assert_eq!(pool.memory_mb, 32768, "stored 8G restored, not raw 1G");
        assert_eq!(pool.groups["limit"], 2, "stored 2 units restored");
    }

    #[test]
    fn validate_resources_memory_warning() {
        let rule = Rule {
            name: "big_mem".to_string(),
            threads: Some(4),
            memory: Some("128G".to_string()),
            ..Default::default()
        };

        let warnings = validate_resources_against_system(&rule, 64, 8192);
        assert!(
            warnings
                .iter()
                .any(|w| w.contains("OOM") && w.contains("big_mem"))
        );
    }

    #[test]
    fn validate_resources_no_warning_within_limits() {
        let rule = Rule {
            name: "normal".to_string(),
            threads: Some(4),
            memory: Some("4G".to_string()),
            ..Default::default()
        };

        let warnings = validate_resources_against_system(&rule, 64, 8192);
        assert!(warnings.is_empty());
    }

    #[test]
    fn budget_breach_on_explicit_memory_cap() {
        let rule = Rule {
            name: "hungry".to_string(),
            memory: Some("8G".to_string()),
            ..Default::default()
        };
        let breaches = check_budget_feasibility(&[&rule], None, Some(100));
        assert_eq!(breaches.len(), 1);
        assert!(breaches[0].contains("hungry"));
        assert!(breaches[0].contains("--max-memory"));
    }

    #[test]
    fn budget_breach_on_explicit_threads_cap() {
        let rule = Rule {
            name: "wide".to_string(),
            threads: Some(16),
            ..Default::default()
        };
        let breaches = check_budget_feasibility(&[&rule], Some(4), None);
        assert_eq!(breaches.len(), 1);
        assert!(breaches[0].contains("wide"));
        assert!(breaches[0].contains("--max-threads"));
    }

    #[test]
    fn budget_no_breach_within_caps() {
        let rule = Rule {
            name: "fits".to_string(),
            threads: Some(2),
            memory: Some("2G".to_string()),
            ..Default::default()
        };
        let breaches = check_budget_feasibility(&[&rule], Some(4), Some(4096));
        assert!(breaches.is_empty());
    }

    #[test]
    fn budget_none_cap_is_not_a_hard_limit() {
        // Auto-detect (None) must not be treated as a breach even for a huge request.
        let rule = Rule {
            name: "huge".to_string(),
            threads: Some(1024),
            memory: Some("1T".to_string()),
            ..Default::default()
        };
        let breaches = check_budget_feasibility(&[&rule], None, None);
        assert!(breaches.is_empty());
    }

    #[test]
    fn check_available_disk_mb_returns_value() {
        let dir = tempfile::tempdir().unwrap();
        let available = check_available_disk_mb(dir.path());
        assert!(available.is_some());
        assert!(available.unwrap() > 0);
    }

    #[test]
    fn estimate_memory_from_hint_small() {
        let hint = crate::rule::ResourceHint {
            input_size: Some("small".to_string()),
            memory_scale: Some(2.0),
            runtime: None,
            io_bound: None,
        };
        let est = estimate_memory_from_hint(&hint, 1024);
        // small (1GB) * 2.0 = 2GB = 2048MB
        assert_eq!(est, 2048);
    }

    #[test]
    fn estimate_memory_from_hint_large() {
        let hint = crate::rule::ResourceHint {
            input_size: Some("large".to_string()),
            memory_scale: Some(3.0),
            runtime: None,
            io_bound: None,
        };
        let est = estimate_memory_from_hint(&hint, 1024);
        // large (100GB) * 3.0 = 300GB = 307200MB
        assert_eq!(est, 307200);
    }

    #[test]
    fn estimate_memory_from_hint_no_scale() {
        let hint = crate::rule::ResourceHint {
            input_size: Some("medium".to_string()),
            memory_scale: None,
            runtime: None,
            io_bound: None,
        };
        let est = estimate_memory_from_hint(&hint, 4096);
        // No scale, use fallback
        assert_eq!(est, 4096);
    }

    #[test]
    fn effective_memory_mb_with_hint() {
        let rule = Rule {
            name: "hint_rule".to_string(),
            memory: None,
            resource_hint: Some(crate::rule::ResourceHint {
                input_size: Some("medium".to_string()),
                memory_scale: Some(1.5),
                runtime: None,
                io_bound: None,
            }),
            ..Default::default()
        };
        let mem = effective_memory_mb(&rule, 2048);
        // medium (10GB) * 1.5 = 15GB = 15360MB
        assert_eq!(mem, 15360);
    }

    #[test]
    fn effective_memory_mb_explicit_over_hint() {
        let rule = Rule {
            name: "explicit_rule".to_string(),
            memory: Some("32G".to_string()),
            resource_hint: Some(crate::rule::ResourceHint {
                input_size: Some("large".to_string()),
                memory_scale: Some(2.0),
                runtime: None,
                io_bound: None,
            }),
            ..Default::default()
        };
        let mem = effective_memory_mb(&rule, 2048);
        // Explicit memory takes precedence: 32G = 32768MB
        assert_eq!(mem, 32768);
    }

    #[test]
    fn effective_tool_resources_clamps_to_machine() {
        let limits = ResourceLimits {
            threads: 4,
            memory_mb: 3723,
        };
        let rule = Rule {
            name: "star".to_string(),
            threads: Some(12),
            memory: Some("72G".to_string()),
            ..Default::default()
        };
        assert_eq!(effective_tool_resources(&rule, limits), (4, 3723));
    }

    #[test]
    fn effective_tool_resources_under_capacity_passes_through() {
        let limits = ResourceLimits {
            threads: 16,
            memory_mb: 65536,
        };
        let rule = Rule {
            name: "fastqc".to_string(),
            threads: Some(2),
            memory: Some("4G".to_string()),
            ..Default::default()
        };
        assert_eq!(effective_tool_resources(&rule, limits), (2, 4096));
    }

    #[test]
    fn effective_tool_resources_unset_defaults_are_usable() {
        let limits = ResourceLimits {
            threads: 8,
            memory_mb: 32768,
        };
        let rule = Rule {
            name: "no_resources".to_string(),
            ..Default::default()
        };
        // Unset threads -> 1 (safe default), unset memory -> whole machine.
        assert_eq!(effective_tool_resources(&rule, limits), (1, 32768));
    }

    fn rule_with_group(name: &str, group: &str, amount: u32) -> Rule {
        let mut rule = Rule {
            name: name.to_string(),
            ..Default::default()
        };
        rule.resources.groups.insert(group.to_string(), amount);
        rule
    }

    #[test]
    fn reserve_records_active_attribution_and_release_clears_it() {
        let mut pool = ResourcePool::new(16, 32768);
        pool.set_groups([("limit_merge".to_string(), 2)].into_iter().collect());
        let rule = rule_with_group("merge_a", "limit_merge", 1);

        pool.reserve(&rule, 16, 32768);
        assert!(pool.active.contains_key("merge_a"));
        assert_eq!(pool.groups["limit_merge"], 1);

        pool.release(
            &rule,
            16,
            32768,
            &[("limit_merge".to_string(), 2)].into_iter().collect(),
        );
        assert!(!pool.active.contains_key("merge_a"));
        assert_eq!(pool.groups["limit_merge"], 2);
    }

    #[test]
    fn fair_acquire_prevents_fresh_arrivals_leapfrogging_a_senior_waiter() {
        // The 100% guarantee (issue #123): a senior waiter must be served
        // before any LATER arrival, even when the later arrival wakes first.
        let mut pool = ResourcePool::new(16, 32768);
        pool.set_groups([("limit".to_string(), 1)].into_iter().collect());
        let senior = rule_with_group("dump", "limit", 1);
        let fresh = rule_with_group("merge", "limit", 1);
        let holder = rule_with_group("holder", "limit", 1);

        // Holder occupies the single slot; senior registers first.
        pool.reserve(&holder, 16, 32768);
        assert!(
            !pool.try_acquire_fair(&senior, 16, 32768),
            "senior must wait"
        );
        // Fresh arrival tries (and would win the free-for-all race) —
        // must NOT acquire ahead of the senior.
        assert!(!pool.try_acquire_fair(&fresh, 16, 32768), "fresh must wait");

        // Holder releases. Simulate the adversarial wake order: FRESH wakes
        // and tries first. FIFO must refuse it.
        pool.release(
            &holder,
            16,
            32768,
            &[("limit".to_string(), 1)].into_iter().collect(),
        );
        assert!(
            !pool.try_acquire_fair(&fresh, 16, 32768),
            "fresh arrival must not leapfrog the senior waiter"
        );
        assert!(
            pool.try_acquire_fair(&senior, 16, 32768),
            "the senior waiter must acquire first"
        );
        // After the senior releases, the fresh arrival gets its turn.
        pool.release(
            &senior,
            16,
            32768,
            &[("limit".to_string(), 1)].into_iter().collect(),
        );
        assert!(
            pool.try_acquire_fair(&fresh, 16, 32768),
            "fresh must be served next"
        );
    }

    #[test]
    fn fair_acquire_holds_the_line_behind_an_incompatible_head() {
        // Head-of-line blocking is the price of the guarantee: a waiter that
        // cannot fit yet parks everyone behind it (free capacity is monotone
        // while waiters stand, so the head eventually fits — no deadlock).
        let mut pool = ResourcePool::new(8, 32768);
        let head = Rule {
            name: "big".to_string(),
            resources: crate::rule::Resources {
                threads: 8,
                ..Default::default()
            },
            ..Default::default()
        };
        let behind = Rule {
            name: "small".to_string(),
            resources: crate::rule::Resources {
                threads: 2,
                ..Default::default()
            },
            ..Default::default()
        };
        let holder = Rule {
            name: "holder".to_string(),
            resources: crate::rule::Resources {
                threads: 4,
                ..Default::default()
            },
            ..Default::default()
        };

        pool.reserve(&holder, 8, 32768); // free = 4
        assert!(!pool.try_acquire_fair(&head, 8, 32768)); // needs 8, waits (head)
        assert!(
            !pool.try_acquire_fair(&behind, 8, 32768),
            "a waiter behind an incompatible head must hold the line"
        );

        // Holder releases → free = 8 → the head fits and is served first.
        pool.release(&holder, 8, 32768, &HashMap::new());
        assert!(
            pool.try_acquire_fair(&head, 8, 32768),
            "head must fit after release"
        );
        pool.release(&head, 8, 32768, &HashMap::new());
        assert!(
            pool.try_acquire_fair(&behind, 8, 32768),
            "the line must drain"
        );
    }

    #[test]
    fn clear_waiters_removes_stale_entries_from_cancelled_tasks() {
        // The CLI abort path cancels in-flight tasks; their waiter entries
        // must not hold the queue hostage (issue #131 interplay).
        let mut pool = ResourcePool::new(16, 32768);
        pool.set_groups([("limit".to_string(), 1)].into_iter().collect());
        let stale = rule_with_group("cancelled", "limit", 1);
        let holder = rule_with_group("holder", "limit", 1);

        pool.reserve(&holder, 16, 32768);
        assert!(!pool.try_acquire_fair(&stale, 16, 32768));
        pool.clear_waiters();

        let survivor = rule_with_group("survivor", "limit", 1);
        pool.release(
            &holder,
            16,
            32768,
            &[("limit".to_string(), 1)].into_iter().collect(),
        );
        assert!(
            pool.try_acquire_fair(&survivor, 16, 32768),
            "a cleared queue must let fresh rules acquire immediately"
        );
    }

    #[test]
    fn blockage_report_names_group_holders() {
        let mut pool = ResourcePool::new(16, 32768);
        pool.set_groups([("limit_merge".to_string(), 2)].into_iter().collect());
        let holder = rule_with_group("merge_a", "limit_merge", 1);
        let holder2 = rule_with_group("merge_b", "limit_merge", 1);
        pool.reserve(&holder, 16, 32768);
        pool.reserve(&holder2, 16, 32768);
        // Group is now exhausted: both units held.
        let waiter = rule_with_group("dump_x", "limit_merge", 1);
        let report = pool.blockage_report(&waiter, 16, 32768);
        assert!(
            report.contains("group 'limit_merge': need 1, have 0"),
            "report must state the group shortfall: {report}"
        );
        assert!(
            report.contains("held by [merge_a, merge_b]")
                || report.contains("held by [merge_b, merge_a]"),
            "report must name the holders: {report}"
        );
    }

    #[test]
    fn blockage_report_names_senior_waiters_when_rule_can_fit() {
        // A junior rule whose own needs are satisfiable can still be blocked
        // by the FIFO guarantee (issue #123): an older waiter stands ahead of
        // it in the queue and cannot fit yet. The report must explain that
        // contention state instead of claiming "no single constraint found"
        // (issue #136) — that fallback misdiagnosed a real, reachable state
        // as an internal inconsistency.
        let mut pool = ResourcePool::new(8, 8192);
        let holder = Rule {
            name: "holder".to_string(),
            threads: Some(1),
            ..Default::default()
        };
        pool.reserve(&holder, 8, 8192); // 7 threads free
        let senior = Rule {
            name: "senior".to_string(),
            threads: Some(8),
            ..Default::default()
        };
        assert!(
            !pool.try_acquire_fair(&senior, 8, 8192),
            "senior needs all 8 threads; only 7 are free"
        );
        let junior = Rule {
            name: "junior".to_string(),
            threads: Some(1),
            ..Default::default()
        };
        assert!(
            !pool.try_acquire_fair(&junior, 8, 8192),
            "junior fits on paper but the FIFO queue blocks it behind the senior"
        );
        let report = pool.blockage_report(&junior, 8, 8192);
        assert!(
            !report.contains("no single constraint found"),
            "the old fallback misdiagnosed FIFO blocking as a bug: {report}"
        );
        assert!(
            report.contains("queued behind") && report.contains("senior"),
            "the report must name the senior waiter ahead: {report}"
        );
    }

    #[test]
    fn blockage_report_covers_threads_and_memory_contention() {
        // Over-capacity requests clamp to the whole pool (documented design),
        // so a threads/memory shortfall only arises from CONTENTION — a
        // holder consumes the capacity first.
        let mut pool = ResourcePool::new(2, 4096);
        let hog = Rule {
            name: "hog".to_string(),
            threads: Some(2),
            memory: Some("3G".to_string()),
            ..Default::default()
        };
        pool.reserve(&hog, 2, 4096);
        let waiter = Rule {
            name: "waiter".to_string(),
            threads: Some(1),
            memory: Some("2G".to_string()),
            ..Default::default()
        };
        let report = pool.blockage_report(&waiter, 2, 4096);
        assert!(
            report.contains("threads: need 1, have 0"),
            "threads shortfall: {report}"
        );
        assert!(
            report.contains("memory: need 2048MB, have 1024MB"),
            "memory shortfall: {report}"
        );
        assert!(report.contains("hog"), "top holders named: {report}");
    }
}

#[cfg(test)]
mod reentry_tests {
    use super::*;
    use crate::dag::WorkflowDag;

    fn two_rule_dag() -> WorkflowDag {
        let rules = vec![
            Rule {
                name: "a".to_string(),
                input: vec![].into(),
                output: vec!["a.txt".to_string()].into(),
                shell: Some("true".to_string()),
                ..Default::default()
            },
            Rule {
                name: "b".to_string(),
                input: vec!["a.txt".to_string()].into(),
                output: vec!["b.txt".to_string()].into(),
                shell: Some("true".to_string()),
                ..Default::default()
            },
        ];
        WorkflowDag::from_rules(&rules).unwrap()
    }

    #[test]
    fn add_rule_makes_rule_ready_when_deps_done() {
        let dag = two_rule_dag();
        let mut sched = SchedulerState::new(&["a"]);
        sched.mark_completed(JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: "a".to_string(),
            status: JobStatus::Success,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        });
        sched.add_rule("b");
        let ready = sched.ready_rules(&dag).unwrap();
        assert!(ready.contains(&"b".to_string()));
    }

    #[test]
    fn running_rules_reports_sorted_and_clears_on_completion() {
        // issue #685: the watchdog compares this set against live child
        // processes, so the output must be deterministic (sorted) and a
        // rule must leave the set exactly when its job reaches a terminal
        // state — otherwise it would be flagged as never-spawned forever.
        let mut sched = SchedulerState::new(&["c", "a", "b"]);
        sched.mark_running("c");
        sched.mark_running("a");
        sched.mark_running("b");
        assert_eq!(
            sched.running_rules(),
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        );

        sched.mark_completed(JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: "b".to_string(),
            status: JobStatus::Success,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        });
        assert_eq!(
            sched.running_rules(),
            vec!["a".to_string(), "c".to_string()]
        );
    }
}

#[cfg(test)]
mod cpu_demand_tests {
    use super::*;
    use crate::rule::{Resources, Rule};

    fn rule(threads: u32) -> Rule {
        Rule {
            name: format!("r{threads}"),
            resources: Resources {
                threads,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn warns_when_the_plan_consumes_every_detected_cpu() {
        // Issue #1080's incident: -j 8 × 8-thread rules on 64 CPUs.
        let rules: Vec<Rule> = (0..8).map(|_| rule(8)).collect();
        let refs: Vec<&Rule> = rules.iter().collect();
        let analysis = analyze_cpu_demand(&refs, 8, 100, 64, 64).expect("saturation warning");
        assert_eq!(analysis.concurrent_jobs, 8);
        assert_eq!(analysis.max_rule_threads, 8);
        assert_eq!(analysis.demand, 64);
        assert_eq!(analysis.percent, 100);
    }

    #[test]
    fn fires_at_the_eighty_percent_boundary() {
        let rules: Vec<Rule> = (0..5).map(|_| rule(8)).collect();
        let refs: Vec<&Rule> = rules.iter().collect();
        assert!(
            analyze_cpu_demand(&refs, 5, 100, 50, 50).is_some(),
            "40/50 = 80%"
        );
        let four: Vec<Rule> = (0..4).map(|_| rule(8)).collect();
        let four_refs: Vec<&Rule> = four.iter().collect();
        assert!(
            analyze_cpu_demand(&four_refs, 4, 100, 50, 50).is_none(),
            "32/50 = 64%"
        );
    }

    #[test]
    fn sequential_waves_do_not_count_a_large_jobs_flag_as_saturation() {
        // Two dependent rules never run together; -j 8 cannot create
        // 8 concurrent instances of the heavy rule.
        let rules = [rule(8), rule(8)];
        let refs: Vec<&Rule> = rules.iter().collect();
        assert!(analyze_cpu_demand(&refs, 8, 1, 64, 64).is_none());
    }

    #[test]
    fn unknown_capacity_or_an_empty_plan_is_silent() {
        let rules = [rule(8)];
        let refs: Vec<&Rule> = rules.iter().collect();
        assert!(analyze_cpu_demand(&refs, 8, 100, 0, 64).is_none());
        let empty: Vec<&Rule> = Vec::new();
        assert!(analyze_cpu_demand(&empty, 8, 100, 64, 64).is_none());
    }

    #[test]
    fn the_pool_ceiling_caps_a_huge_declared_request() {
        // A rule may declare more threads than the pool can grant; the
        // demand must use the effective (pool-clamped) figure.
        let rules: Vec<Rule> = (0..4).map(|_| rule(1024)).collect();
        let refs: Vec<&Rule> = rules.iter().collect();
        assert!(
            analyze_cpu_demand(&refs, 1, 100, 10, 2).is_none(),
            "one 2-thread pool on 10 CPUs is not saturating"
        );
        let demand = analyze_cpu_demand(&refs, 1, 100, 10, 10).expect("10/10 = 100%");
        assert_eq!(demand.max_rule_threads, 10);
        assert_eq!(demand.demand, 10);
    }

    #[test]
    fn per_wave_analysis_ignores_unrelated_parallelism() {
        // A wide light wave next to an isolated serial heavy wave: the old
        // global (widest × heaviest) formula multiplied the two.
        let light: Vec<Rule> = (0..100).map(|_| rule(1)).collect();
        let light_refs: Vec<&Rule> = light.iter().collect();
        let heavy = [rule(8)];
        let heavy_refs: Vec<&Rule> = heavy.iter().collect();
        let waves = vec![light_refs, heavy_refs];
        assert!(
            analyze_cpu_demand_waves(&waves, 8, 64, 64).is_none(),
            "8 threads on 64 CPUs per wave is not saturating"
        );
    }

    #[test]
    fn per_wave_analysis_reports_the_peak_wave() {
        let light: Vec<Rule> = (0..100).map(|_| rule(1)).collect();
        let light_refs: Vec<&Rule> = light.iter().collect();
        let heavy: Vec<Rule> = (0..8).map(|_| rule(8)).collect();
        let heavy_refs: Vec<&Rule> = heavy.iter().collect();
        let waves = vec![light_refs, heavy_refs];
        let demand = analyze_cpu_demand_waves(&waves, 8, 64, 64).expect("64/64 = 100%");
        assert_eq!(demand.concurrent_jobs, 8);
        assert_eq!(demand.max_rule_threads, 8);
        assert_eq!(demand.demand, 64);
    }

    #[test]
    fn unset_threads_use_the_single_thread_sentinel() {
        let rules: Vec<Rule> = (0..8).map(|_| Rule::default()).collect();
        let refs: Vec<&Rule> = rules.iter().collect();
        let analysis = analyze_cpu_demand(&refs, 8, 100, 8, 8).expect("8 jobs on 8 CPUs");
        assert_eq!(analysis.max_rule_threads, 1);
        assert_eq!(analysis.demand, 8);
    }
}
