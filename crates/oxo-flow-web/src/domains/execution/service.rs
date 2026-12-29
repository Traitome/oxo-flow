//! Pure execution domain logic — zero HTTP dependency.
//!
//! Each function takes plain Rust types and returns `Result<T, String>`.
//! Suitable for reuse from handlers, CLI commands, or tests without
//! coupling to axum or any web framework.

use oxo_flow_core::WorkflowConfig;
use oxo_flow_core::dag::WorkflowDag;

use crate::infra::db::models;

use super::diagnostics::DiagnosticsEngine;
use super::types::*;

/// Why a run could not be created.
///
/// The web handler maps each variant to a stable API error code: a declared
/// BioType violation must keep answering `TYPE_CONTRACT_VIOLATION` (the code
/// the resolved-admission gate has always used), while every other parse /
/// DAG / plan failure answers `RUN_ERROR`. Folding both into one string, as
/// the type-blocked include path did before, silently rewrote the public
/// error code (issue #1152 review, LOW).
#[derive(Debug)]
pub enum CreateRunError {
    /// Declared biological type contracts are violated.
    TypeContract(String),
    /// Any other parse/DAG/plan failure.
    Other(String),
}

impl CreateRunError {
    /// The legacy string form [`create_run`] returns.
    fn into_message(self) -> String {
        match self {
            Self::TypeContract(message) | Self::Other(message) => message,
        }
    }
}

/// Well-formedness, DAG, and biological-type errors for an already-loaded
/// workflow — shared by `service::create_run` (string entry point) and the
/// staged-include path in the run handler.
pub fn create_run(
    pipeline_toml: &str,
    config: &RunConfig,
    _pipeline_id: Option<&str>,
) -> Result<CreateRunResponse, String> {
    let wf = WorkflowConfig::parse(pipeline_toml).map_err(|e| format!("Parse: {e}"))?;
    create_run_from_config(&wf, config).map_err(CreateRunError::into_message)
}

/// Rules that a statically-false `when` gate excludes from a run.
///
/// When-awareness (issue #739): a rule whose gate is statically false under
/// the current `[config]` never runs — the spawned CLI prints
/// `[skip: when condition false]` for it — so neither the run plan nor the
/// quota demand may count it. The predicate is the core
/// `condition_statically_disabled` (issues #1070, #1471, #1717): a
/// config-only condition that is decided false — both the bare
/// `config.run_qc` and the braced `{config.run_qc}` form. Wildcard/
/// `{meta.*}` gates and per-instance placeholders (`{sample}`, `{values.x}`)
/// bake per instance and are never treated as gated off (the conservative
/// stance the CLI dry-run takes). ONE definition shared by the plan
/// ([`create_run_from_config`]) and the admission quota demand
/// (`handlers::quota_demand_for_config`).
pub(crate) fn gated_off_rule_names(wf: &WorkflowConfig) -> std::collections::HashSet<&str> {
    wf.rules
        .iter()
        .filter_map(|r| {
            let when = r.when.as_deref()?;
            oxo_flow_core::executor::process::condition_statically_disabled(
                when,
                &wf.config,
                wf.base_dir(),
            )
            .then_some(r.name.as_str())
        })
        .collect()
}

/// Build the run-creation response (plan, estimates) from an already-loaded
/// workflow.
///
/// [`create_run`] is the string entry point for single-file workflows. The
/// web run handler calls this function directly with the
/// `from_file`-resolved config when `include_files` are staged: the string
/// parse cannot see rules contributed by an `[[include]]`, so deriving the
/// plan from it would report fewer rules than the spawned CLI executes, and
/// an `extends` chain crossing an include would fail to resolve at all
/// (issue #1152, ledger WF-01 — resolve inherited rules BEFORE deriving).
pub fn create_run_from_config(
    wf: &WorkflowConfig,
    config: &RunConfig,
) -> Result<CreateRunResponse, CreateRunError> {
    // Config expansion matches `run` (issue #707): {config.*}-routed
    // producer/consumer pairs only match after placeholder expansion.
    let dag =
        WorkflowDag::from_config(wf).map_err(|e| CreateRunError::Other(format!("DAG: {e}")))?;

    // Web admission uses the same canonical biological contract gate as the
    // CLI preflight. Rejecting here prevents an invalid run from being
    // persisted or queued while deferring the failure to the spawned CLI.
    // The error text comes from the shared core formatter (issue #1352 F1):
    // the marker phrase is ONE constant owned by the gate, never retyped.
    if let Err(type_errors) = oxo_flow_core::types::validate_workflow_types(wf, &dag) {
        return Err(CreateRunError::TypeContract(
            oxo_flow_core::types::type_admission_error_message(&type_errors),
        ));
    }

    let execution_order = dag
        .execution_order()
        .map_err(|e| CreateRunError::Other(format!("Order: {e}")))?;
    let parallel_groups = dag.parallel_groups().unwrap_or_default();

    // When-awareness (issue #739): a rule whose gate is statically false
    // under the current [config] never runs — the spawned CLI prints
    // `[skip: when condition false]` for it — so the plan must not count
    // it. Wildcard/`{meta.*}` gates bake per instance during expansion and
    // stay in the plan, the same conservative stance the CLI dry-run
    // takes. Same evaluator call readiness and deep_check make.
    let gated_off = gated_off_rule_names(wf);
    let execution_order: Vec<String> = execution_order
        .into_iter()
        .filter(|name| !gated_off.contains(name.as_str()))
        .collect();
    let parallel_groups: Vec<Vec<String>> = parallel_groups
        .into_iter()
        .map(|group| {
            group
                .into_iter()
                .filter(|name| !gated_off.contains(name.as_str()))
                .collect()
        })
        .filter(|group: &Vec<String>| !group.is_empty())
        .collect();

    // Estimate memory from rules. The engine's canonical parser
    // (`scheduler::parse_memory_mb`) is the single source of truth for
    // units: a heuristic guess (">1000 means already MB") silently
    // misreported legal values like `memory = "2048M"` as 2 GB in MB
    // (= 2,097,152 MB) and `memory = "8G"` as 8 MB.
    let memory_mb: u64 = wf
        .rules
        .iter()
        .filter_map(|r| r.effective_memory())
        .filter_map(oxo_flow_core::scheduler::parse_memory_mb)
        .max()
        .unwrap_or(0);

    // Rough duration estimate: 5 min per rule with parallel execution
    let max_jobs = config.max_jobs.unwrap_or(4).max(1) as u64;
    let estimated_secs = execution_order.len() as u64 * 300 / max_jobs;

    Ok(CreateRunResponse {
        run_id: uuid::Uuid::new_v4().to_string(),
        status: "queued".into(),
        estimated_resources: EstimatedResources {
            max_memory_mb: memory_mb.max(1024),
            max_threads: config.max_jobs.unwrap_or(4) as u32,
            estimated_duration_secs: estimated_secs.max(60),
        },
        execution_plan: ExecutionPlan {
            total_rules: execution_order.len(),
            parallel_groups,
            execution_order,
        },
    })
}

/// The metadata-contract verdict for one resolved workflow, at admission
/// (issue #1368 contracts, #1520 OPT-08 web-admission parity).
#[derive(Debug)]
pub struct MetadataAdmissionVerdict {
    /// Every finding — errors and warnings — in the core evaluator's
    /// canonical `(code, row, column, id)` sort. This is the exact order the
    /// CLI surfaces carry (`validate --json` / `dry-run --json` `metadata`
    /// arrays), so web and CLI verdicts compare element-wise.
    pub findings: Vec<oxo_flow_core::config::MetadataFinding>,
    pub error_count: usize,
    pub warning_count: usize,
}

impl MetadataAdmissionVerdict {
    /// Whether the contract refuses the run (the CLI `run` preflight's
    /// criterion, verbatim).
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.error_count > 0
    }
}

/// Evaluate the workflow's `[workflow.metadata_schema]` contract with the
/// SAME core evaluator the CLI `validate` / `dry-run` / `run` preflight uses
/// (`WorkflowConfig::metadata_contract_report`) — never a web-side re-deriva-
/// tion of the META codes. Pure and I/O-free: the metadata table (a staged
/// `metadata_file` beside the workflow, or inline `[metadata]` rows) was
/// already loaded by `from_file` during staging, so an admission that reaches
/// this function always holds the complete table.
///
/// As-authored by construction: there is no `--samples` filter at admission,
/// which is exactly the evaluation point the CLI's run preflight documents
/// (a filtered cohort must not turn every other row into an out-of-domain
/// finding). A workflow without any metadata evaluates to an empty verdict —
/// the gate is a no-op for it, with no new I/O and no new error path.
#[must_use]
pub fn metadata_admission_verdict(wf: &WorkflowConfig) -> MetadataAdmissionVerdict {
    let report = wf.metadata_contract_report();
    MetadataAdmissionVerdict {
        findings: report.findings,
        error_count: report.error_count,
        warning_count: report.warning_count,
    }
}

/// The structured 400 body fields for a refused contract: message names the
/// contract (the CLI preflight's wording), `detail` carries every finding —
/// one line each, in the canonical sorted order — and `suggestion` mirrors
/// the CLI's failure hint, naming the `[workflow.metadata_schema]` escape
/// hatch only when a schema is declared.
#[must_use]
pub fn metadata_refusal_payload(
    verdict: &MetadataAdmissionVerdict,
    schema_declared: bool,
) -> (String, String, String) {
    let message = format!(
        "metadata contract failed: {}",
        oxo_flow_core::plural(verdict.error_count, "error", "errors"),
    );
    let detail = metadata_findings_detail(&verdict.findings);
    let suggestion = if schema_declared {
        "fix the metadata table or relax [workflow.metadata_schema]".to_string()
    } else {
        "fix the metadata table".to_string()
    };
    (message, detail, suggestion)
}

/// One line per finding for the structured error `detail`, in the report's
/// canonical order. The CLI prints the same `severity [CODE]:` shape on
/// stderr (`quality::print_metadata_findings`); the row/column/id location
/// is carried between the code and the message so a client can parse the
/// full `(code, severity, row, column, id)` tuple back out of the text.
#[must_use]
pub fn metadata_findings_detail(findings: &[oxo_flow_core::config::MetadataFinding]) -> String {
    findings
        .iter()
        .map(|finding| {
            let mut line = format!("{} [{}]", finding.severity, finding.code);
            if let Some(row) = finding.row {
                line.push_str(&format!(" row {row}"));
            }
            if let Some(column) = &finding.column {
                line.push_str(&format!(" column '{column}'"));
            }
            if let Some(id) = &finding.id {
                line.push_str(&format!(" id '{id}'"));
            }
            line.push_str(": ");
            line.push_str(&finding.message);
            if let Some(hint) = &finding.suggestion {
                line.push_str(&format!(" — hint: {hint}"));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Serialize the EFFECTIVE workflow — includes merged and `extends` resolved
/// — as a self-contained `.oxoflow` document.
///
/// The run row's `pipeline_snapshot` keeps the host document exactly as
/// submitted, which is not self-contained for a run created from
/// `include_files` (a rule may `extends` a base that lives in a staged
/// include). The run workdir persists this document beside the staged
/// sources so retry, resume, DAG/status, and protected-drift reload what the
/// executor actually planned, through the pure string parser — no include
/// resolution, no module-cache access, and no network fetch on polled
/// endpoints (issue #1152 review, MEDIUM).
///
/// `include` directives are cleared: the merged rules are already in
/// `rules`, and leaving the directives in would re-resolve — and
/// re-fetch — them on every reload. Engine-internal state is
/// `#[serde(skip)]` on [`WorkflowConfig`], so the output re-parses cleanly.
///
/// The engine-computed `config.paired_pairs_list` / `config.paired_pairs_count`
/// keys (#881) are removed from the serialized `[config]`: declaring them in
/// `[config]` is rejected at load (issue #1838), and the reload re-derives
/// both from the serialized `[[pairs]]` (`sync_paired_pairs_config`). The
/// `[config]` table itself is dropped when no other key remains.
pub fn resolved_snapshot_toml(wf: &WorkflowConfig) -> Result<String, String> {
    let mut effective = wf.clone();
    effective.includes.clear();
    for (key, _) in oxo_flow_core::config::ENGINE_PAIRED_CONFIG_KEYS {
        effective.config.remove(key);
    }
    toml::to_string(&effective).map_err(|e| format!("serialize resolved workflow: {e}"))
}

/// Compute overall run status from node statuses.
///
/// `db_status` is the executor-written status column and owns the run
/// lifecycle. Concretely:
///
/// - A terminal DB status (`completed`/`failed`/`cancelled`) is the
///   authoritative outcome — the executor attributes it from the CLI's exit
///   code — and overrides any node-level derivation (the checkpoint may lag
///   the final write).
/// - An ACTIVE DB status (`queued`/`running`/`paused`) is likewise
///   authoritative: the run is not terminal, whatever the node table says.
///   This is what makes a continuation run honest. Retry and apply-repair
///   spawn into the PREDECESSOR's workdir and share its checkpoint, so the
///   first poll after spawn can still see the predecessor's failed node
///   while the new CLI is parsing (`status=failed, phase=executing` before
///   audit F7). The derived terminal state there is stale history, not this
///   run's outcome; the status follows the DB lifecycle until the executor
///   writes the continuation's terminal status. `paused` stays paused for
///   the same reason.
/// - With no DB row status (legacy rows, unit tests), the node derivation
///   is all there is.
pub fn compute_overall_status(nodes: &[NodeStatusItem], db_status: Option<&str>) -> RunStatus {
    let derived = if nodes.iter().any(|n| n.status == NodeStatus::Failed) {
        RunStatus::Failed
    } else if nodes.iter().any(|n| n.status == NodeStatus::Running) {
        RunStatus::Running
    } else if nodes.iter().any(|n| n.status == NodeStatus::Cancelled) {
        // Report finding P-F4: a cancelled node is a terminal non-failure;
        // without this arm the run derived as Queued and only the stored
        // status saved it.
        RunStatus::Cancelled
    } else if !nodes.is_empty()
        && nodes
            .iter()
            .all(|n| n.status == NodeStatus::Success || n.status == NodeStatus::Skipped)
    {
        RunStatus::Completed
    } else {
        RunStatus::Queued
    };

    match db_status {
        Some("completed") => RunStatus::Completed,
        Some("failed") => RunStatus::Failed,
        Some("cancelled") => RunStatus::Cancelled,
        Some("paused") => RunStatus::Paused,
        // Active rows own the lifecycle: a derived terminal state can be a
        // predecessor's checkpoint in a continuation run (audit F7).
        Some("running") => RunStatus::Running,
        Some("queued") => RunStatus::Queued,
        _ => derived,
    }
}

/// The CLI flag pair (`--resume-failed`, `--rerun`) that makes a retry's
/// spawned execution follow the same reuse decision as [`compute_retry_plan`].
///
/// - `from_rule` set: the CLI's `--from-rule` transitive-closure
///   invalidation subsumes both flags (issue #1017), so both are suppressed.
/// - `skip_succeeded`: the plan lists a pre-verification skip set
///   (`will_skip`); the checkpoint skip set applies it, and `--resume-failed`
///   clears the failed-rule markers so the failed set re-executes.
///   `--rerun` force-re-executes every rule and contradicts that skip set.
/// - `!skip_succeeded`: the plan lists nothing as skipped — `--rerun` is what
///   makes that true.
///
/// The plan is advisory, not a promise: the spawned retry always carries
/// `--verify-outputs`, so strict manifest verification can only EXPAND the
/// executed set (a listed skip whose recorded output fails re-executes with
/// its completed downstream) — it never skips a rule whose output failed.
pub fn retry_spawn_flags(from_rule: bool, skip_succeeded: bool) -> (bool, bool) {
    if from_rule {
        (false, false)
    } else {
        (skip_succeeded, !skip_succeeded)
    }
}

/// Compute retry plan: the expected re-executed set and a pre-verification
/// skip set.
///
/// The plan is advisory. `will_skip` lists completed rules the retry expects
/// to reuse; the spawned retry verifies their recorded output manifests
/// before reuse, so a failed entry re-executes (with its completed
/// downstream). `will_rerun` is an estimate, not the final executed set: it
/// adds the failed/cancelled rules and their direct dependents, while the
/// engine's runtime invalidation may cascade transitively.
///
/// - `skip_succeeded` (default true): reruns the failed/cancelled set plus
///   their downstream dependents; completed rules outside that closure are
///   listed in `will_skip` (pre-verification — strict manifest verification
///   can still re-run one of them).
/// - `!skip_succeeded`: the spawn receives `--rerun`, which re-executes
///   EVERY rule, so `will_rerun` lists every rule in the DAG and
///   `will_skip` is empty.
/// - `from_rule`: the downstream closure of the named rule re-executes,
///   plus any failed/cancelled rule in the named rule's upstream target set
///   (those have no success checkpoint, so the spawned run re-executes
///   them); completed rules outside that set keep their checkpoint state
///   (the flag pair is suppressed), so they are listed in `will_skip`
///   (again pre-verification: strict verification can expand the run).
pub fn compute_retry_plan(
    run_nodes: &[NodeStatusItem],
    dag: &WorkflowDag,
    skip_succeeded: bool,
    from_rule: Option<&str>,
) -> Result<RetryResponse, String> {
    // Issue #1017: when `from_rule` is set the plan is not "re-run the
    // failed set" but "re-run from this rule downstream". The transitive-
    // dependent closure of the from-rule root replaces the failed-set
    // closure; the named rule itself is always in the re-run set.
    if let Some(rule) = from_rule {
        let mut will_rerun: Vec<String> = vec![rule.to_string()];
        // An unknown from_rule used to be swallowed here (`if let Ok`), so a
        // typo produced a 200 plan and a doomed spawned run. Propagate the
        // DAG's RuleNotFound; the handler turns it into a structured 400
        // before anything is inserted or spawned (audit F5).
        let closure = dag
            .transitive_dependents(rule)
            .map_err(|error| error.to_string())?;
        for dep in closure {
            if !will_rerun.contains(&dep) {
                will_rerun.push(dep);
            }
        }
        // The spawned run targets the named rule (the CLI maps --from-rule
        // into the --target slot) and invalidates its downstream closure.
        // Failed/cancelled rules inside that target's upstream closure have
        // no success checkpoint record, so they re-execute too; omitting
        // them left the union of `will_rerun`/`will_skip` short of the
        // executed set (review wave 3 LOW-2).
        let target_set = dag
            .execution_order_for_targets(&[rule])
            .map_err(|error| error.to_string())?;
        for node in run_nodes {
            if matches!(node.status, NodeStatus::Failed | NodeStatus::Cancelled)
                && target_set.contains(&node.rule)
                && !will_rerun.contains(&node.rule)
            {
                will_rerun.push(node.rule.clone());
            }
        }
        // `--from-rule` subsumes the retry flag pair, so the checkpoint
        // skip set applies regardless of `skip_succeeded`; listing the
        // completed rules outside the closure is honest in both cases.
        let will_skip: Vec<String> = run_nodes
            .iter()
            .filter(|n| n.status == NodeStatus::Success && !will_rerun.contains(&n.rule))
            .map(|n| n.rule.clone())
            .collect();
        return Ok(RetryResponse {
            new_run_id: uuid::Uuid::new_v4().to_string(),
            will_rerun,
            will_skip,
            note: Some(format!(
                "from-rule: re-running from '{rule}' downstream — the transitive-dependent \
                 closure is invalidated and re-executed regardless of checkpoint state, and \
                 failed/cancelled upstream rules without a success record re-run too."
            )),
        });
    }

    // `skip_succeeded: false` spawns `--rerun` (see `retry_spawn_flags`),
    // which re-executes EVERY rule regardless of status. The plan must
    // describe that executed set; listing only the failed closure left
    // succeeded rules in neither list while execution re-ran them (review
    // wave 2 MEDIUM-3).
    if !skip_succeeded {
        let all_rules = dag
            .topological_order()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|node| node.name.clone())
            .collect();
        return Ok(RetryResponse {
            new_run_id: uuid::Uuid::new_v4().to_string(),
            will_rerun: all_rules,
            will_skip: vec![],
            note: None,
        });
    }

    // Cancelled nodes never completed, so a retry must re-execute them just
    // like failed ones (report finding P-F4 made them visible; leaving them
    // out would produce a plan that promises nothing to run while the
    // spawned --resume-failed run re-runs them).
    let mut will_rerun: Vec<String> = run_nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Failed || n.status == NodeStatus::Cancelled)
        .map(|n| n.rule.clone())
        .collect();

    // Add all downstream dependents of failed nodes
    let failed_clone = will_rerun.clone();
    for failed in &failed_clone {
        if let Ok(dependents) = dag.dependents(failed) {
            for dep in dependents {
                if !will_rerun.contains(&dep) {
                    will_rerun.push(dep);
                }
            }
        }
    }

    // Reached only when `skip_succeeded` is true (the full-rerun case
    // returned above): completed rules outside the failed closure are listed
    // as pre-verification skips. The retry's strict manifest verification
    // can still re-run a listed rule (and its downstream), so this list is
    // advisory — it never suppresses a rule whose output failed to verify.
    let will_skip: Vec<String> = run_nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Success && !will_rerun.contains(&n.rule))
        .map(|n| n.rule.clone())
        .collect();

    Ok(RetryResponse {
        new_run_id: uuid::Uuid::new_v4().to_string(),
        will_rerun,
        will_skip,
        note: None,
    })
}

/// Memory-pressure threshold: a rule whose sampled peak RSS reached this
/// fraction of its declared limit counts as a resource bottleneck
/// (issue #67 §4). Sampled peaks underestimate true maxima, so the
/// threshold is conservative.
const MEMORY_BOTTLENECK_THRESHOLD_PCT: u64 = 80;

/// Elapsed seconds between `started_at` and `finished_at`.
///
/// Single source for both the list items and the run detail (journey-power
/// P8): the detail used to omit the field even though the list carried it.
/// Unparseable or missing timestamps yield `None` rather than a fabricated
/// duration.
pub fn run_duration_secs(r: &models::RunRow) -> Option<i64> {
    match (&r.started_at, &r.finished_at) {
        (Some(s), Some(f)) => {
            let start = chrono::DateTime::parse_from_rfc3339(s).ok();
            let end = chrono::DateTime::parse_from_rfc3339(f).ok();
            match (start, end) {
                (Some(a), Some(b)) => Some((b - a).num_seconds().max(0)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Shape one `RunRow` into the API's public list-item JSON (#948 P2-6).
///
/// Deliberately NO `pid`: the host process id is engine bookkeeping (cancel
/// and liveness probes use it server-side) and discloses host internals to
/// API consumers.
pub fn run_row_to_list_item(r: &models::RunRow) -> serde_json::Value {
    let duration_secs = run_duration_secs(r);
    serde_json::json!({
        "id": r.id,
        "user_id": r.user_id,
        "pipeline_id": r.pipeline_id,
        "workflow_name": r.workflow_name,
        "status": r.status,
        "phase": r.phase,
        "dry_run": r.dry_run,
        "workdir": r.workdir,
        // Non-null when a remote result pull failed and the run's artifacts
        // may be missing (issue #1112 / audit RB-05): `status` alone cannot
        // express an incomplete-while-terminal run.
        "artifacts_incomplete": r.artifacts_incomplete,
        // Durable cluster routing fact (issue #1257 / audit RB-05); `null` for
        // local runs and for retry rows (which re-execute locally). A resume
        // row is also `null` here even though the spawned CLI `resume` may
        // re-attach through the checkpoint's recorded cluster profile
        // (issue #1427) — the web layer does not own that routing.
        "cluster_id": r.cluster_id,
        "started_at": r.started_at,
        "finished_at": r.finished_at,
        "created_at": r.created_at,
        "duration_secs": duration_secs,
    })
}

/// Chart types `POST /api/runs/{id}/report/visualize` accepts. `files`
/// selects the workdir file-size dataset; every other type selects the
/// per-rule duration dataset (the requested type is echoed in the spec).
/// The list is the documented vocabulary's union: the runtime section names
/// `files`/`durations`/`volcano`, and the report agent's chart suggestions
/// emit `volcano`/`heatmap`/`bar`/`line`. One list feeds validation and the
/// error text (audit F8b: `type: "bogus"` used to answer 200).
pub const REPORT_CHART_TYPES: [&str; 8] = [
    "files",
    "durations",
    "volcano",
    "heatmap",
    "coverage",
    "pathway",
    "bar",
    "line",
];

/// Diagnose a failed run using the deterministic diagnostics engine.
///
/// `benchmarks` carries the engine's per-rule measurements (sampled peak
/// RSS + declared limit) from the run's checkpoint — the source for the
/// resource-bottleneck list.
pub fn diagnose_run(
    run_nodes: &[NodeStatusItem],
    log_output: &str,
    benchmarks: &std::collections::BTreeMap<
        String,
        oxo_flow_core::executor::checkpoint::BenchmarkRecord,
    >,
) -> DiagnosticsResponse {
    // Shared engine: the static pattern table's regexes compile once (#708).
    let engine = DiagnosticsEngine::global();

    // Sampled peak RSS at ≥80% of the declared memory limit = sustained
    // memory pressure worth surfacing.
    let resource_bottlenecks: Vec<ResourceBottleneck> = benchmarks
        .iter()
        .filter_map(|(rule, b)| {
            let actual = b.max_memory_mb?;
            let limit = b.memory_limit_mb?;
            if limit == 0 || actual * 100 < limit * MEMORY_BOTTLENECK_THRESHOLD_PCT {
                return None;
            }
            Some(ResourceBottleneck {
                rule: rule.clone(),
                metric: "max_memory_mb".into(),
                actual: actual as f64,
                limit: limit as f64,
            })
        })
        .collect();

    // If there are no nodes at all, the run failed before execution (e.g. parsing/validation).
    if run_nodes.is_empty() && !log_output.is_empty() {
        let lines: Vec<&str> = log_output.lines().rev().take(5).collect();
        return DiagnosticsResponse {
            failed_nodes: vec![FailedNode {
                rule: "workflow".into(),
                error_pattern: Some("pre_execution_failure".into()),
                likely_cause:
                    "Pipeline failed before execution (parsing, validation, or preparation error)."
                        .into(),
                suggestions: vec![
                    "Check the pipeline TOML for syntax errors.".into(),
                    "Ensure all referenced tools are available in the environment.".into(),
                    "Review the pipeline configuration for missing required fields.".into(),
                ],
                auto_fixable: false,
                fix_action: None,
                relevant_log_lines: lines.into_iter().map(|s| s.to_string()).collect(),
            }],
            warnings: vec![],
            resource_bottlenecks,
        };
    }

    let failed_nodes: Vec<FailedNode> = run_nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Failed)
        .flat_map(|n| {
            let results = engine.analyze(&n.rule, log_output, n.exit_code);
            results
                .into_iter()
                .map(|r| FailedNode {
                    rule: r.rule,
                    error_pattern: r.error_pattern,
                    likely_cause: r.likely_cause,
                    suggestions: r.suggestions,
                    auto_fixable: r.auto_fixable,
                    fix_action: r.fix_action.map(|fa| FixAction {
                        description: fa.description,
                        config_change: fa.config_change.map(|cc| ConfigChange {
                            path: cc.path,
                            old_value: cc.old_value,
                            new_value: cc.new_value,
                        }),
                        command: fa.command,
                    }),
                    relevant_log_lines: r.relevant_log_lines,
                })
                .collect::<Vec<_>>()
        })
        .collect();

    let warnings: Vec<DiagnosticWarning> = run_nodes
        .iter()
        .filter(|n| n.status == NodeStatus::Skipped)
        .map(|n| DiagnosticWarning {
            rule: n.rule.clone(),
            pattern: "skipped".into(),
            // Every Skipped item this path produces is a when-gate skip
            // (checkpoint_status keys both sources on
            // `when_verdicts == false`) — the old "upstream failure"
            // reason was never true here (issue #739).
            suggestion: "This rule's when-condition evaluated false — it did not run \
                         in this configuration."
                .into(),
        })
        .collect();

    DiagnosticsResponse {
        failed_nodes,
        warnings,
        resource_bottlenecks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn retry_node(rule: &str, status: NodeStatus) -> NodeStatusItem {
        NodeStatusItem {
            rule: rule.into(),
            status,
            started_at: None,
            duration_ms: None,
            exit_code: None,
            progress_pct: None,
            stderr_tail: None,
            stdout_tail: None,
        }
    }

    #[test]
    fn retry_spawn_flags_follow_the_plan_decision() {
        // skip_succeeded → checkpoint-driven partial retry: --resume-failed
        // on, --rerun off (the plan lists a pre-verification will_skip set).
        assert_eq!(retry_spawn_flags(false, true), (true, false));
        // no skip → force the full pass (the plan lists nothing skipped).
        assert_eq!(retry_spawn_flags(false, false), (false, true));
        // from_rule → the closure invalidation subsumes both flags.
        assert_eq!(retry_spawn_flags(true, true), (false, false));
        assert_eq!(retry_spawn_flags(true, false), (false, false));
    }

    #[test]
    fn create_run_rejects_reserved_values_name() {
        // #760: the reserved-name collision must fail at PLAN time — the
        // web used to accept the run, persist it as queued, and fail 13 ms
        // after spawn.
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"

[[values]]
name = "sample"
values = ["s1", "s2"]
"#;
        let config = RunConfig {
            max_jobs: Some(2),
            dry_run: None,
            keep_going: None,
        };
        let err = create_run(toml, &config, None).expect_err("reserved name must fail");
        assert!(
            err.contains("collides with a built-in wildcard"),
            "error must name the collision: {err}"
        );
    }

    #[test]
    fn create_run_rejects_declared_type_contract_violations() {
        let toml = r#"
[workflow]
name = "type-gate"
version = "0.1.0"

[types.sam_unsorted]
format = "sam"
sort_order = "unsorted"

[types.bam_sorted_indexed]
format = "bam"
sort_order = "coordinate"
index = "bai"

[[rules]]
name = "align"
output = ["aligned.sam"]
shell = "touch aligned.sam"

[rules.types]
outputs = { default = "sam_unsorted" }

[[rules]]
name = "call"
input = ["aligned.sam"]
output = ["calls.vcf"]
shell = "touch calls.vcf"

[rules.types]
inputs = { default = "bam_sorted_indexed" }
"#;
        let config = RunConfig {
            max_jobs: Some(2),
            dry_run: None,
            keep_going: None,
        };
        let err = create_run(toml, &config, None)
            .expect_err("web admission must reject declared type violations");
        assert!(err.contains("TYPE-001"), "{err}");
        assert!(err.contains("TYPE-002"), "{err}");
        assert!(err.contains("TYPE-003"), "{err}");
        assert!(err.contains("hint:"), "{err}");
    }

    #[test]
    fn test_create_run() {
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"
[[rules]]
name = "hello"
shell = "echo hi"
output = ["hi.txt"]
"#;
        let config = RunConfig {
            max_jobs: Some(2),
            dry_run: None,
            keep_going: None,
        };
        let resp = create_run(toml, &config, None).unwrap();
        assert_eq!(resp.execution_plan.total_rules, 1);
        assert_eq!(resp.estimated_resources.max_threads, 2);
    }

    #[test]
    fn create_run_plan_excludes_when_gated_off_rules() {
        // #739: a rule whose gate is statically false never runs — the
        // spawned CLI prints `[skip: when condition false]` for it — so the
        // plan's order and rule count must not include it.
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"

[config]
run_qc = false

[[rules]]
name = "hello"
shell = "echo hi"
output = ["hi.txt"]

[[rules]]
name = "qc"
when = "config.run_qc"
shell = "echo qc"
output = ["qc.txt"]
"#;
        let config = RunConfig {
            max_jobs: Some(2),
            dry_run: None,
            keep_going: None,
        };
        let resp = create_run(toml, &config, None).unwrap();
        assert_eq!(
            resp.execution_plan.total_rules, 1,
            "gated-off rule must not count"
        );
        assert!(
            !resp
                .execution_plan
                .execution_order
                .iter()
                .any(|name| name == "qc"),
            "gated-off rule must not appear in the plan: {:?}",
            resp.execution_plan.execution_order
        );
    }

    #[test]
    fn create_run_memory_estimate_uses_canonical_units() {
        // Legal `8G` must report 8192 MB, not the heuristic's 8 MB
        // (bare "8" parsed, <1000, multiplied by 1024 — units guessed
        // from magnitude). Likewise `2048M` is 2048 MB, not 2 GB in MB.
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"
[[rules]]
name = "a"
memory = "8G"
shell = "true"
output = ["a.txt"]
[[rules]]
name = "b"
resources.memory = "2048M"
shell = "true"
output = ["b.txt"]
"#;
        let config = RunConfig {
            max_jobs: Some(2),
            dry_run: None,
            keep_going: None,
        };
        let resp = create_run(toml, &config, None).unwrap();
        assert_eq!(resp.estimated_resources.max_memory_mb, 8192);
    }

    #[test]
    fn create_run_memory_estimate_empty_workflow_floors_at_1gb() {
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"
[[rules]]
name = "hello"
shell = "echo hi"
output = ["hi.txt"]
"#;
        let config = RunConfig {
            max_jobs: Some(2),
            dry_run: None,
            keep_going: None,
        };
        let resp = create_run(toml, &config, None).unwrap();
        assert_eq!(resp.estimated_resources.max_memory_mb, 1024);
    }

    #[test]
    fn test_compute_retry() {
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"
[[rules]]
name = "step1"
shell = "echo 1"
output = ["a.txt"]
[[rules]]
name = "step2"
shell = "echo 2"
input = ["a.txt"]
output = ["b.txt"]
"#;
        let wf = WorkflowConfig::parse(toml).unwrap();
        let dag = WorkflowDag::from_rules(&wf.rules).unwrap();
        let nodes = vec![
            NodeStatusItem {
                rule: "step1".into(),
                status: NodeStatus::Failed,
                started_at: None,
                duration_ms: None,
                exit_code: Some(1),
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
            NodeStatusItem {
                rule: "step2".into(),
                status: NodeStatus::Pending,
                started_at: None,
                duration_ms: None,
                exit_code: None,
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
        ];
        let plan = compute_retry_plan(&nodes, &dag, true, None).unwrap();
        assert!(plan.will_rerun.contains(&"step1".to_string()));
        assert!(plan.will_rerun.contains(&"step2".to_string()));
    }

    #[test]
    fn report_chart_vocabulary_covers_the_documented_types() {
        // Audit F8b: the handler validates against this list; it must accept
        // every documented type (the runtime section names `durations`, the
        // report suggestions emit volcano/heatmap/bar/line) and nothing else.
        for documented in [
            "files",
            "durations",
            "volcano",
            "heatmap",
            "coverage",
            "pathway",
            "bar",
            "line",
        ] {
            assert!(
                REPORT_CHART_TYPES.contains(&documented),
                "{documented} must stay accepted"
            );
        }
        assert!(!REPORT_CHART_TYPES.contains(&"bogus"));
    }

    #[test]
    fn retry_plan_rejects_an_unknown_from_rule() {
        // Audit F5: the plan used to swallow the DAG's RuleNotFound and
        // describe a run from a rule that does not exist.
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"
[[rules]]
name = "step1"
shell = "echo 1"
output = ["a.txt"]
"#;
        let wf = WorkflowConfig::parse(toml).unwrap();
        let dag = WorkflowDag::from_rules(&wf.rules).unwrap();
        let error = compute_retry_plan(&[], &dag, true, Some("nosuch")).unwrap_err();
        assert!(
            error.contains("nosuch"),
            "the error must name the unknown rule: {error}"
        );
    }

    /// `skip_succeeded: false` spawns `--rerun`, which re-executes EVERY
    /// rule (including succeeded ones). The plan must list the same set —
    /// otherwise `will_rerun` understates the execution (review wave 2
    /// MEDIUM-3: a succeeded "a" appeared in neither list while the retry
    /// re-ran it).
    #[test]
    fn test_compute_retry_full_rerun_lists_every_rule() {
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"
[[rules]]
name = "a"
shell = "echo a"
output = ["a.txt"]
[[rules]]
name = "b"
shell = "echo b"
input = ["a.txt"]
output = ["b.txt"]
[[rules]]
name = "c"
shell = "echo c"
input = ["b.txt"]
output = ["c.txt"]
"#;
        let wf = WorkflowConfig::parse(toml).unwrap();
        let dag = WorkflowDag::from_rules(&wf.rules).unwrap();
        let nodes = vec![
            retry_node("a", NodeStatus::Success),
            retry_node("b", NodeStatus::Failed),
            retry_node("c", NodeStatus::Pending),
        ];

        let plan = compute_retry_plan(&nodes, &dag, false, None).unwrap();

        let mut rerun = plan.will_rerun.clone();
        rerun.sort();
        assert_eq!(rerun, vec!["a", "b", "c"], "plan: {plan:?}");
        assert!(
            plan.will_skip.is_empty(),
            "a full rerun skips nothing: {plan:?}"
        );
        // The spawn pair this plan must match is the full-rerun branch.
        assert_eq!(retry_spawn_flags(false, false), (false, true));
    }

    /// `from_rule` targets the named rule (the CLI maps it into the
    /// `--target` slot) and invalidates its downstream closure. A FAILED
    /// upstream rule has no success checkpoint record, so the spawned run
    /// re-executes it too — it used to appear in neither `will_rerun` nor
    /// `will_skip` (review wave 3 LOW-2). The plan must list every rule the
    /// retry is expected to execute; a failed rule in an unrelated branch is
    /// outside the target closure and must stay out (strict verification can
    /// later expand the executed set, never shrink it).
    #[test]
    fn test_compute_retry_from_rule_lists_failed_upstream_rule() {
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"
[[rules]]
name = "a"
shell = "echo a"
output = ["a.txt"]
[[rules]]
name = "b"
shell = "echo b"
input = ["a.txt"]
output = ["b.txt"]
[[rules]]
name = "c"
shell = "echo c"
input = ["b.txt"]
output = ["c.txt"]
[[rules]]
name = "other"
shell = "echo other"
output = ["other.txt"]
"#;
        let wf = WorkflowConfig::parse(toml).unwrap();
        let dag = WorkflowDag::from_rules(&wf.rules).unwrap();
        let nodes = vec![
            retry_node("a", NodeStatus::Success),
            retry_node("b", NodeStatus::Failed),
            retry_node("c", NodeStatus::Pending),
            retry_node("other", NodeStatus::Failed),
        ];

        let plan = compute_retry_plan(&nodes, &dag, true, Some("c")).unwrap();

        let mut rerun = plan.will_rerun.clone();
        rerun.sort();
        assert_eq!(
            rerun,
            vec!["b", "c"],
            "failed upstream rule b executes and must be listed: {plan:?}"
        );
        assert_eq!(plan.will_skip, vec!["a"], "plan: {plan:?}");
        assert!(
            !plan.will_rerun.contains(&"other".to_string()),
            "a failed rule outside the from-rule target closure does not run: {plan:?}"
        );
    }

    /// Report finding P-F4: a cancelled node never completed, so the retry
    /// plan must list it for re-execution exactly like a failed one — the
    /// spawned `--resume-failed` run will re-run it, and a plan that says
    /// otherwise is a promise the engine breaks.
    #[test]
    fn test_compute_retry_reruns_cancelled_nodes() {
        let toml = r#"
[workflow]
name = "test"
version = "0.1.0"
[[rules]]
name = "step1"
shell = "echo 1"
output = ["a.txt"]
[[rules]]
name = "step2"
shell = "echo 2"
input = ["a.txt"]
output = ["b.txt"]
"#;
        let wf = WorkflowConfig::parse(toml).unwrap();
        let dag = WorkflowDag::from_rules(&wf.rules).unwrap();
        let nodes = vec![NodeStatusItem {
            rule: "step1".into(),
            status: NodeStatus::Cancelled,
            started_at: None,
            duration_ms: None,
            exit_code: None,
            progress_pct: None,
            stderr_tail: None,
            stdout_tail: None,
        }];
        let plan = compute_retry_plan(&nodes, &dag, true, None).unwrap();
        assert!(
            plan.will_rerun.contains(&"step1".to_string()),
            "cancelled rule must be re-run: {plan:?}"
        );
        assert!(plan.will_rerun.contains(&"step2".to_string()));
        assert!(!plan.will_skip.contains(&"step1".to_string()));
    }

    #[test]
    fn test_compute_overall_status_cancelled_node() {
        let nodes = vec![
            NodeStatusItem {
                rule: "done".into(),
                status: NodeStatus::Success,
                started_at: None,
                duration_ms: None,
                exit_code: Some(0),
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
            NodeStatusItem {
                rule: "killed".into(),
                status: NodeStatus::Cancelled,
                started_at: None,
                duration_ms: None,
                exit_code: None,
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
        ];
        assert_eq!(compute_overall_status(&nodes, None), RunStatus::Cancelled);
        // Audit F7: an ACTIVE stored status owns the lifecycle. This node
        // vector is exactly what a continuation run's first poll sees (the
        // predecessor's checkpoint) while the new CLI is parsing — it must
        // not surface as the continuation's terminal status.
        assert_eq!(
            compute_overall_status(&nodes, Some("running")),
            RunStatus::Running
        );
        assert_eq!(
            compute_overall_status(&nodes, Some("queued")),
            RunStatus::Queued
        );
        // A terminal stored status still wins.
        assert_eq!(
            compute_overall_status(&nodes, Some("cancelled")),
            RunStatus::Cancelled
        );
    }

    #[test]
    fn continuation_run_never_reports_the_predecessors_terminal_state() {
        // Audit F7: retry/apply-repair reuse the predecessor's workdir, so
        // the first poll can read its failed node while the DB row is
        // already running/executing. Status and phase must agree (active).
        let failed = vec![NodeStatusItem {
            rule: "boom".into(),
            status: NodeStatus::Failed,
            started_at: None,
            duration_ms: None,
            exit_code: Some(3),
            progress_pct: None,
            stderr_tail: None,
            stdout_tail: None,
        }];
        assert_eq!(
            compute_overall_status(&failed, Some("running")),
            RunStatus::Running
        );
        assert_eq!(
            compute_overall_status(&failed, Some("queued")),
            RunStatus::Queued
        );
        // Once the executor writes the continuation's terminal status, it
        // reports that outcome (no regression to terminal reporting).
        assert_eq!(
            compute_overall_status(&failed, Some("completed")),
            RunStatus::Completed
        );
        assert_eq!(
            compute_overall_status(&failed, Some("failed")),
            RunStatus::Failed
        );
        // A live row with a queued derivation keeps issue #79 P1-03 fixed.
        assert_eq!(
            compute_overall_status(&[], Some("running")),
            RunStatus::Running
        );
    }

    #[test]
    fn test_compute_overall_status_all_success() {
        let nodes = vec![NodeStatusItem {
            rule: "r1".into(),
            status: NodeStatus::Success,
            started_at: None,
            duration_ms: None,
            exit_code: Some(0),
            progress_pct: None,
            stderr_tail: None,
            stdout_tail: None,
        }];
        assert_eq!(compute_overall_status(&nodes, None), RunStatus::Completed);
    }

    #[test]
    fn test_compute_overall_status_one_failed() {
        let nodes = vec![
            NodeStatusItem {
                rule: "r1".into(),
                status: NodeStatus::Success,
                started_at: None,
                duration_ms: None,
                exit_code: Some(0),
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
            NodeStatusItem {
                rule: "r2".into(),
                status: NodeStatus::Failed,
                started_at: None,
                duration_ms: None,
                exit_code: Some(1),
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
        ];
        assert_eq!(compute_overall_status(&nodes, None), RunStatus::Failed);
    }

    #[test]
    fn test_compute_overall_status_running() {
        let nodes = vec![
            NodeStatusItem {
                rule: "r1".into(),
                status: NodeStatus::Success,
                started_at: None,
                duration_ms: None,
                exit_code: Some(0),
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
            NodeStatusItem {
                rule: "r2".into(),
                status: NodeStatus::Running,
                started_at: None,
                duration_ms: None,
                exit_code: None,
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
        ];
        assert_eq!(compute_overall_status(&nodes, None), RunStatus::Running);
    }

    #[test]
    fn test_diagnose_run() {
        let nodes = vec![
            NodeStatusItem {
                rule: "oom_rule".into(),
                status: NodeStatus::Failed,
                started_at: None,
                duration_ms: None,
                exit_code: Some(137),
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
            NodeStatusItem {
                rule: "skipped_rule".into(),
                status: NodeStatus::Skipped,
                started_at: None,
                duration_ms: None,
                exit_code: None,
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            },
        ];
        let log = "FATAL: out of memory\nprocess killed";
        let resp = diagnose_run(&nodes, log, &Default::default());
        assert_eq!(resp.failed_nodes.len(), 1);
        assert_eq!(
            resp.failed_nodes[0].error_pattern.as_deref(),
            Some("oom_killed")
        );
        assert_eq!(resp.warnings.len(), 1);
        assert_eq!(resp.warnings[0].pattern, "skipped");
    }
}

/// One entry in a recursive workdir listing.
#[derive(Debug, Clone)]
pub struct FileListingEntry {
    pub name: String,
    pub path: String,
    pub size_bytes: i64,
    pub is_dir: bool,
}

/// Recursive workdir listing for result browsers and reports (issue #79
/// P1-08: the old top-level-only `read_dir` hid real products nested in
/// output directories — peaks.bed, sam/bam, taxa.tsv were invisible).
///
/// Each entry's `path` is workdir-RELATIVE with forward slashes (issue
/// #1768: the listing used to leak absolute host workdir paths, and
/// `/files?path=` rejects a leading `/`). `name` stays the basename. The
/// relative spelling matches `/files?path=` and the zip entry names, so a
/// consumer can feed a listed `path` straight back into the file endpoint.
///
/// The engine's internal `.oxo-flow` directory is skipped. Depth and count
/// caps keep pathological workdirs (thousands of chunk files) from bloating
/// responses.
pub fn list_files_recursive(root: &std::path::Path) -> Vec<FileListingEntry> {
    const MAX_DEPTH: usize = 4;
    const MAX_ENTRIES: usize = 500;

    /// Forward-slash relative path from `root` to `path` (the walker only
    /// ever descends below `root`, so the strip always succeeds; a
    /// component is joined by `/` explicitly so the output is identical on
    /// every platform).
    fn rel_path(root: &std::path::Path, path: &std::path::Path) -> String {
        let rel = path.strip_prefix(root).unwrap_or(path);
        rel.components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }

    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        depth: usize,
        out: &mut Vec<FileListingEntry>,
    ) {
        if depth > MAX_DEPTH || out.len() >= MAX_ENTRIES {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<std::fs::DirEntry> = entries.filter_map(|e| e.ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if out.len() >= MAX_ENTRIES {
                return;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".oxo-flow" {
                continue;
            }
            let path = entry.path();
            // symlink_metadata deliberately does not follow symlinks — the
            // same rule the zip path (files.rs) applies: a rule-created link
            // may point outside the workdir, and both views of the tree must
            // agree on what is exposed.
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let is_dir = meta.is_dir();
            out.push(FileListingEntry {
                name,
                path: rel_path(root, &path),
                size_bytes: if is_dir { 0 } else { meta.len() as i64 },
                is_dir,
            });
            if is_dir {
                walk(root, &path, depth + 1, out);
            }
        }
    }

    let mut out = Vec::new();
    walk(root, root, 0, &mut out);
    out
}

#[cfg(test)]
mod file_listing_tests {
    use super::*;

    #[test]
    fn recursive_listing_reaches_nested_outputs_and_skips_internals() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("results/sample1")).unwrap();
        std::fs::create_dir_all(dir.path().join(".oxo-flow")).unwrap();
        std::fs::write(dir.path().join("top.txt"), "a").unwrap();
        std::fs::write(dir.path().join("results/sample1/peaks.bed"), "b").unwrap();
        std::fs::write(dir.path().join(".oxo-flow/checkpoint.json"), "{}").unwrap();

        let files = list_files_recursive(dir.path());
        let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"top.txt"));
        assert!(names.contains(&"results"));
        assert!(
            names.contains(&"peaks.bed"),
            "nested product must be listed: {names:?}"
        );
        assert!(
            !files.iter().any(|f| f.path.contains(".oxo-flow")),
            "engine internals must be excluded: {files:?}"
        );
        let bed = files.iter().find(|f| f.name == "peaks.bed").unwrap();
        assert_eq!(bed.size_bytes, 1);
        assert!(!bed.is_dir);
        assert_eq!(bed.path, "results/sample1/peaks.bed");
    }

    /// Issue #1768: listing `path` values are workdir-relative with forward
    /// slashes (never the absolute host workdir), so they round-trip
    /// straight into `/files?path=`.
    #[test]
    fn listing_paths_are_workdir_relative() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("results/sample1")).unwrap();
        std::fs::write(dir.path().join("top.txt"), "a").unwrap();
        std::fs::write(dir.path().join("results/sample1/peaks.bed"), "b").unwrap();

        let files = list_files_recursive(dir.path());
        let workdir_prefix = dir.path().to_string_lossy().to_string();
        let top = files.iter().find(|f| f.name == "top.txt").unwrap();
        assert_eq!(top.path, "top.txt");
        let results = files.iter().find(|f| f.name == "results").unwrap();
        assert_eq!(results.path, "results");
        assert!(results.is_dir);
        let bed = files.iter().find(|f| f.name == "peaks.bed").unwrap();
        assert_eq!(bed.path, "results/sample1/peaks.bed");
        for f in &files {
            assert!(
                !f.path.starts_with('/'),
                "listing path must not be absolute: {f:?}"
            );
            assert!(
                !f.path.contains(&workdir_prefix),
                "listing path must not carry the host workdir prefix: {f:?}"
            );
            assert!(
                !f.path.contains('\\'),
                "listing path must use forward slashes: {f:?}"
            );
        }
    }

    #[test]
    fn caps_bound_listing_size() {
        let dir = tempfile::tempdir().unwrap();
        // 600 files at depth 1 — the cap must hold.
        for i in 0..600 {
            std::fs::write(dir.path().join(format!("f{i:03}.txt")), "x").unwrap();
        }
        let files = list_files_recursive(dir.path());
        assert!(files.len() <= 500);
    }

    #[test]
    fn diagnose_flags_memory_bottleneck_at_or_above_80pct() {
        use oxo_flow_core::executor::checkpoint::BenchmarkRecord;
        let mut benchmarks = std::collections::BTreeMap::new();
        benchmarks.insert(
            "tight_rule".to_string(),
            BenchmarkRecord {
                rule: "tight_rule".into(),
                wall_time_secs: 10.0,
                max_memory_mb: Some(810),
                memory_limit_mb: Some(1000),
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        benchmarks.insert(
            "comfy_rule".to_string(),
            BenchmarkRecord {
                rule: "comfy_rule".into(),
                wall_time_secs: 5.0,
                max_memory_mb: Some(790),
                memory_limit_mb: Some(1000),
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        let resp = diagnose_run(&[], "", &benchmarks);
        assert_eq!(resp.resource_bottlenecks.len(), 1);
        let b = &resp.resource_bottlenecks[0];
        assert_eq!(b.rule, "tight_rule");
        assert_eq!(b.metric, "max_memory_mb");
        assert_eq!(b.actual, 810.0);
        assert_eq!(b.limit, 1000.0);
    }

    #[test]
    fn diagnose_degrades_to_empty_bottlenecks_without_measurements() {
        let resp = diagnose_run(&[], "", &Default::default());
        assert!(resp.resource_bottlenecks.is_empty());
        // A measured peak without a declared limit is not a bottleneck.
        let mut benchmarks = std::collections::BTreeMap::new();
        benchmarks.insert(
            "no_limit".to_string(),
            oxo_flow_core::executor::checkpoint::BenchmarkRecord {
                rule: "no_limit".into(),
                wall_time_secs: 1.0,
                max_memory_mb: Some(5000),
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        let resp = diagnose_run(&[], "", &benchmarks);
        assert!(resp.resource_bottlenecks.is_empty());
    }
}

#[cfg(test)]
mod run_list_item_tests {
    use super::*;

    #[test]
    fn list_item_omits_pid_and_computes_duration() {
        let row = models::RunRow {
            id: "r1".into(),
            user_id: "u1".into(),
            pipeline_id: None,
            pipeline_snapshot: String::new(),
            workflow_name: Some("wf".into()),
            status: "completed".into(),
            phase: "executing".into(),
            dry_run: false,
            pid: Some(4242),
            workdir: None,
            config_overrides: None,
            artifacts_incomplete: None,
            cluster_id: None,
            started_at: Some("2026-01-01T00:00:00Z".into()),
            finished_at: Some("2026-01-01T00:01:10Z".into()),
            created_at: "2026-01-01T00:00:00Z".into(),
        };
        let item = run_row_to_list_item(&row);
        assert!(item.get("pid").is_none(), "pid must never be public");
        assert_eq!(item["id"], "r1");
        assert_eq!(item["user_id"], "u1");
        assert_eq!(item["status"], "completed");
        assert_eq!(item["duration_secs"], 70);
        // A run without both timestamps has no duration to report.
        let open = models::RunRow {
            finished_at: None,
            pid: None,
            ..row
        };
        assert_eq!(
            run_row_to_list_item(&open)["duration_secs"],
            serde_json::Value::Null
        );
        // Clock skew (finished_at before started_at) clamps at 0, never
        // goes negative.
        let skewed = models::RunRow {
            started_at: Some("2026-01-01T00:01:10Z".into()),
            finished_at: Some("2026-01-01T00:00:00Z".into()),
            ..open
        };
        assert_eq!(run_row_to_list_item(&skewed)["duration_secs"], 0);
    }

    /// Issue #1838 regression: `resolved_snapshot_toml` must omit the two
    /// engine-computed paired-pair keys (a user `[config]` declaration is
    /// rejected at load) so the snapshot reparses cleanly, while every
    /// other `[config]` entry — including the `[config]` table itself when
    /// nothing else remains — is preserved.
    #[test]
    fn resolved_snapshot_omits_engine_paired_keys_only() {
        let toml = r#"
[workflow]
name = "pairs"
version = "1.0.0"

[config]
data = "raw"

[[pairs]]
pair_id = "P1"
experiment = "T1"
control = "N1"

[[rules]]
name = "step1"
output = ["a.txt"]
shell = "echo {config.data} {config.paired_pairs_list} {config.paired_pairs_count}"
"#;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pairs.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let wf = WorkflowConfig::from_file(&path).unwrap();
        assert!(wf.config.contains_key("paired_pairs_list"));
        let snapshot = resolved_snapshot_toml(&wf).expect("snapshot serializes");
        let doc: toml::Value = toml::from_str(&snapshot).expect("snapshot is TOML");
        let cfg = doc
            .get("config")
            .and_then(toml::Value::as_table)
            .expect("[config] survives for the user key");
        assert!(!cfg.contains_key("paired_pairs_list"), "{snapshot}");
        assert!(!cfg.contains_key("paired_pairs_count"), "{snapshot}");
        assert_eq!(
            cfg.get("data").and_then(toml::Value::as_str),
            Some("raw"),
            "user config keys survive: {snapshot}"
        );
        let reparsed = WorkflowConfig::parse(&snapshot).expect("snapshot reparses");
        assert_eq!(
            reparsed.config.get("data").and_then(toml::Value::as_str),
            Some("raw")
        );
        assert_eq!(reparsed.pairs.len(), 1, "pairs are persisted: {snapshot}");

        // Without a user-declared key, the remaining [config] table holds
        // only the other engine-injected lists and never the paired keys.
        let minimal = toml.replace("[config]\ndata = \"raw\"\n\n", "");
        let path2 = dir.path().join("minimal.oxoflow");
        std::fs::write(&path2, minimal).unwrap();
        let wf2 = WorkflowConfig::from_file(&path2).unwrap();
        let snapshot2 = resolved_snapshot_toml(&wf2).expect("snapshot serializes");
        let doc2: toml::Value = toml::from_str(&snapshot2).expect("snapshot is TOML");
        let cfg2 = doc2
            .get("config")
            .and_then(toml::Value::as_table)
            .expect("[config] survives for the injected sample lists");
        assert!(!cfg2.contains_key("paired_pairs_list"), "{snapshot2}");
        assert!(!cfg2.contains_key("paired_pairs_count"), "{snapshot2}");
        WorkflowConfig::parse(&snapshot2).expect("snapshot reparses");
    }
}
