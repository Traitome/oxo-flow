//! Final run settlement (issue #1490 C1): the post-loop counters, the
//! checkpoint lock hand-off, the completion/reporting call, and the
//! cost-budget detail/abort rendering.
//!
//! Pure relocation from `scheduler_loop.rs`: the loop itself stays there;
//! everything that happens AFTER it lives here.

use super::*;
use std::sync::atomic::AtomicUsize;

/// The `cost_budget` detail object embedded in the `--json` run summary when
/// the #1400 gate fires. Mirrors [`oxo_flow_core::cost_budget::CostAccrual`]
/// and adds the rules still undispatched when the run stopped (the historical
/// `pending_ready` name is kept for JSON compatibility; the list is every
/// stranded rule, ready or blocked-on-failure alike).
pub(crate) fn cost_budget_detail(
    accrual: &oxo_flow_core::cost_budget::CostAccrual,
    pending_ready: &[String],
) -> serde_json::Value {
    serde_json::json!({
        "currency": accrual.currency,
        "limit": accrual.limit,
        "accrued": accrual.accrued,
        "method": accrual.method,
        "on_unknown": accrual.on_unknown,
        "cpu_seconds": accrual.cpu_seconds,
        "gb_seconds": accrual.gb_seconds,
        "cpu_cost": accrual.cpu_cost,
        "gb_cost": accrual.gb_cost,
        "unknown_rules": accrual.unknown_rules,
        "currency_mismatch": accrual.currency_mismatch,
        "pending_ready": pending_ready,
    })
}

/// The human abort message for a cost-budget stop, naming the method, cap, and
/// (when unknown) the recalcitrant rules so the operator knows what to fix.
pub(crate) fn cost_budget_abort_message(
    accrual: &oxo_flow_core::cost_budget::CostAccrual,
    pending_ready: usize,
) -> String {
    let accrued = match accrual.accrued {
        Some(v) => format!("{v:.6} {}", accrual.currency),
        None => "unknown".to_string(),
    };
    let mut message = format!(
        "cost budget exceeded: accrued {accrued} (method: {}) against the \
         [resource_budget] max_cost cap of {} {}, with {pending_ready} rule(s) remaining \
         undispatched and nothing in flight — the run cannot make progress. Raise the cap, \
         lower the rates, or resume from the checkpoint after freeing budget.",
        accrual.method, accrual.limit, accrual.currency
    );
    if !accrual.currency_mismatch.is_empty() {
        message.push_str(&format!(
            " Currency mismatch on executed rule(s): {}.",
            accrual.currency_mismatch.join(", ")
        ));
    }
    if !accrual.unknown_rules.is_empty() {
        message.push_str(&format!(
            " Unknown accrual under on_unknown={}: executed rule(s) missing a configured-rate \
             metric: {}.",
            accrual.on_unknown,
            accrual.unknown_rules.join(", ")
        ));
    }
    message
}

/// The human residual message for an `on_unknown = "report"` unknown accrual
/// (issue #1837): the run was allowed to continue, so this is a report, not an
/// abort. Shared by the local completion path and the cluster path so both
/// surfaces say the same thing.
pub(crate) fn cost_residual_message(
    accrual: &oxo_flow_core::cost_budget::CostAccrual,
) -> String {
    format!(
        "unknown accrual under on_unknown = \"report\": accrued unknown (null) for rule(s) {} \
         against the cap of {} {} — the run continued to completion; the unbounded residual is \
         reported in the `cost_budget` field of the --json summary.",
        accrual.unknown_rules.join(", "),
        accrual.limit,
        accrual.currency
    )
}

/// Settle a finished scheduler loop: release the signal receiver, read the
/// terminal counters, take the checkpoint/failure locks, and hand everything
/// to `completion::handle_run_completion` for the final report.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn settle_run(
    signal_rx: tokio::sync::watch::Receiver<Option<InterruptSignal>>,
    success_count: &Arc<AtomicUsize>,
    fail_count: &Arc<AtomicUsize>,
    non_required_fail_count: &Arc<AtomicUsize>,
    skipped_count: &Arc<AtomicUsize>,
    executed_count: usize,
    provenance_recorded: &Arc<AtomicUsize>,
    checkpoint: &Arc<Mutex<CheckpointState>>,
    checkpoint_path: &Path,
    failures: &Arc<Mutex<Vec<(String, String)>>>,
    blocked: &Arc<Mutex<Vec<(String, String)>>>,
    progress: &indicatif::ProgressBar,
    run_started: std::time::Instant,
    workflow: &Path,
    workdir_actual: &Path,
    tmp_dir_resolved: Option<&Path>,
    run_log: &SharedRunLog,
    no_report_snapshot: bool,
    provenance: bool,
    config: &WorkflowConfig,
    order: &[String],
    wildcard_values: &HashMap<String, String>,
    disk_thresholds: Option<(u64, u64)>,
    dag: &WorkflowDag,
    samples_filter: &[String],
    cost_breach: Option<oxo_flow_core::cost_budget::CostAccrual>,
    json_summary: &mut RunJsonSummary,
) -> anyhow::Result<()> {
    // #540: the run loop is done — drop the receiver so a Ctrl-C landing
    // in the post-run work (report snapshot, webhook POST, AI report)
    // makes the watcher's `send` fail and its process-exit fallback
    // engage. With the receiver alive but never polled again, the late
    // signal was swallowed: nothing happened for potentially minutes.
    drop(signal_rx);

    let success_count = success_count.load(std::sync::atomic::Ordering::Relaxed);
    let fail_count = fail_count.load(std::sync::atomic::Ordering::Relaxed);
    let non_required_fail_count =
        non_required_fail_count.load(std::sync::atomic::Ordering::Relaxed);
    let skipped_count = skipped_count.load(std::sync::atomic::Ordering::Relaxed);
    let mut checkpoint_guard = checkpoint.lock().await;
    let failures = failures.lock().await;
    let blocked = blocked.lock().await;

    progress.finish_and_clear();

    handle_run_completion(CompletionContext {
        run_started,
        success_count,
        fail_count,
        non_required_fail_count,
        skipped_count,
        executed_count,
        checkpoint: &mut checkpoint_guard,
        checkpoint_path,
        failures: &failures,
        blocked: &blocked,
        workflow,
        workdir_actual,
        tmp_dir_resolved,
        run_log,
        no_report_snapshot,
        provenance,
        provenance_recorded: provenance_recorded.load(std::sync::atomic::Ordering::Relaxed),
        config,
        order,
        wildcard_values,
        disk_thresholds,
        dag,
        samples_filter,
        cost_breach,
        json_summary,
    })
    .await
}
