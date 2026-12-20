//! Round-end decision: exit, budget stop, stall, deadline, or interrupt.
//!
//! Runs after the submit and settle phases of every round. It decides
//! whether the run is complete (all rules settled, nothing in flight), ends
//! it under the cost budget, diagnoses a stall, enforces the poll deadline,
//! or cancels every in-flight job on an interrupt.

use super::{
    RunState, append_error_context, emit, emit_with_placement, sanitize, write_status_full,
};
use crate::error::{OxoFlowError, Result};
use crate::executor::{JobRecord, JobStatus};
use chrono::Utc;
use std::collections::BTreeSet;
use std::time::Instant;

impl RunState<'_, '_> {
    /// Phase 4 of a round: return `Ok(true)` when the run is complete,
    /// `Ok(false)` to poll again, or a terminal error (which cancels every
    /// in-flight job first).
    pub(super) async fn finish_round(
        &mut self,
        submitted_this_round: usize,
        settled_this_round: usize,
    ) -> Result<bool> {
        let Self {
            driver,
            plan,
            to_run_set,
            done,
            inflight,
            events,
            records,
            opts,
            cost_stop,
            deadline,
            required_failure,
            ..
        } = self;

        macro_rules! cancel_on_error {
            ($expr:expr) => {
                match $expr {
                    Ok(value) => value,
                    Err(error) => return driver.fail_with_cancel(&*inflight, error).await,
                }
            };
        }

        let all_done = plan
            .order
            .iter()
            .all(|n| !to_run_set.contains(n) || done.contains_key(n));
        if all_done && inflight.is_empty() {
            // #1400 (review F2/F3): consult the cost gate once more —
            // the settle that pushed the accrual over the cap may have
            // landed in THIS round's Step 3, after the round's gate
            // consult at the top, so without this the run would break
            // `Ok` with the slot empty and the terminal breach would be
            // invisible. The closure latches the caller's slot; the run
            // still ends by its own records (a terminal breach is not a
            // halt — nothing was stranded).
            if cost_stop.is_none()
                && let Some(gate) = opts.cost_gate.as_mut()
                && gate().await.is_some()
            {
                // Latched: the slot carries the breach for the caller.
            }
            return Ok(true);
        }
        // Cost-budget stop (issue #1400): the gate fired, every job it
        // allowed to start has settled (none were killed), and rules
        // remain pending — the run cannot make progress under the cap,
        // so end it with the gate's message. Emitted before the generic
        // stall guard so a budget stop is never mis-reported as a
        // plan/dependency stall.
        if let Some(message) = cost_stop.as_ref()
            && inflight.is_empty()
            && !all_done
        {
            emit(&mut *events, "FAILED", "-", None, Some(message));
            return Err(OxoFlowError::Config {
                message: message.clone(),
            });
        }
        // A stall is "nothing in flight, nothing submitted AND nothing
        // settled this round": the wave above already tried every ready
        // rule, so the remaining pending rules are blocked on deps that
        // can never finish. Settling counts — a completion can unblock
        // dependents that the NEXT round's wave will pick up.
        //
        // #1577: this guard is a FALLBACK, not the primary diagnosis. The
        // usual cause is a required rule failing and cancelling its
        // in-flight siblings (fail-fast, no `-k`): the cancelled siblings
        // settle as `JobStatus::Cancelled`, which neither satisfies
        // `deps_ok` nor marks dependents blocked (only a `Failed` dep
        // does), so those dependents stay pending with nothing left to
        // run. That failed rule is already recorded — surface it by name
        // instead of a generic stall that masked the real failure.
        // A deadline expiry or interrupt request is a real terminal outcome,
        // not a plan stall: do not let the fallback below mask it when the
        // submit wave stopped early to service the signal/deadline (issue
        // #1627 review — gate I/O must not delay cancellation).
        let deadline_expired = deadline.is_some_and(|d| Instant::now() > d);
        let cancel_requested = driver
            .config
            .cancel
            .as_ref()
            .is_some_and(|rx| rx.borrow().is_some());
        if cost_stop.is_none()
            && !all_done
            && inflight.is_empty()
            && submitted_this_round == 0
            && settled_this_round == 0
            && !deadline_expired
            && !cancel_requested
        {
            // Issue #1634: a latched fail-fast halt is the primary
            // diagnosis — report the original required failure (with its
            // scheduler exit code when known) and the rules that will not
            // run, never a generic stall. Cancellation attribution comes
            // from the driver's backend-confirmed cancellations, never from
            // every `Cancelled` job in `done` (a scheduler-side preemption is
            // not the failure's cancellation) and never from an unconfirmed
            // cancel attempt.
            if let Some(halt) = required_failure.as_ref() {
                let mut pending: Vec<String> = plan
                    .order
                    .iter()
                    .filter(|n| to_run_set.contains(*n) && !done.contains_key(*n))
                    .cloned()
                    .collect();
                pending.sort();
                return Err(OxoFlowError::RequiredFailureHalt {
                    rule: halt.rule.clone(),
                    message: failure_terminal_message(
                        "required rule failed",
                        halt.exit_code,
                        halt.cancelled_jobs.len(),
                        &halt.unconfirmed_targets,
                        &pending,
                    ),
                    records: std::mem::take(records),
                });
            }
            let mut failed: Vec<String> = done
                .iter()
                .filter(|(_, s)| **s == JobStatus::Failed)
                .map(|(r, _)| r.clone())
                .collect();
            failed.sort();
            if !failed.is_empty() {
                let mut pending: Vec<String> = plan
                    .order
                    .iter()
                    .filter(|n| to_run_set.contains(*n) && !done.contains_key(*n))
                    .cloned()
                    .collect();
                pending.sort();
                let failed_rule = failed[0].clone();
                // This is the non-latched fallback: it can fire on a
                // `required = false` failure (plus a scheduler-cancelled
                // sibling leaving its dependent stranded). Do not label that
                // as a required-rule failure, and do not attribute any
                // scheduler-side cancellation to the driver. The error stays
                // a non-halt `Execution` so the cluster path fails closed
                // instead of grading the run by `non_required_failed`.
                let failure = match plan
                    .rules
                    .get(&failed_rule)
                    .is_none_or(|sr| sr.rule.required)
                {
                    true => "required rule failed",
                    false => "rule failed (required = false)",
                };
                return Err(OxoFlowError::Execution {
                    rule: failed_rule,
                    message: failure_terminal_message(failure, None, 0, &BTreeSet::new(), &pending),
                });
            }
            return Err(OxoFlowError::Config {
                message: "driver stall: no jobs in flight but rules remain pending (plan/dependency mismatch)".into(),
            });
        }
        if let Some(d) = *deadline
            && Instant::now() > d
        {
            let jobs: Vec<(String, String, Option<String>)> = inflight
                .iter()
                .map(|(id, f)| (id.clone(), f.rule.clone(), f.array_base.clone()))
                .collect();
            let timeout = OxoFlowError::Config {
                message: "poll timeout exceeded".into(),
            };
            let cancel_outcome = driver.cancel_inflight(&jobs).await;
            // Issue #1599 re-review finding 3: the timed-out in-flight
            // rules are terminal failures. Record each as a Failed
            // JobRecord (checkpoint + events) and fire the settle hook
            // (rule-level on_failure) once, so a poll timeout behaves
            // like every other terminal failure for lifecycle hooks.
            let reason = "poll timeout exceeded".to_string();
            let run_dir = opts.run_dir;
            for (job_id, f) in inflight.iter() {
                let job_dir = run_dir.join("jobs").join(sanitize(&f.rule));
                let status_id = f.array_base.as_deref().unwrap_or(job_id);
                if let Err(error) = write_status_full(
                    &job_dir,
                    status_id,
                    "",
                    "FAILED",
                    Some((f.submitted_at, Utc::now())),
                    None,
                    f.placement.as_ref(),
                ) {
                    tracing::warn!(
                        rule = %f.rule,
                        error = %error,
                        "failed to record poll-timeout status for in-flight job"
                    );
                }
                emit_with_placement(
                    &mut *events,
                    "FAILED",
                    &f.rule,
                    Some(status_id),
                    Some(&reason),
                    f.placement.as_ref(),
                );
                if let Some(placement) = &f.placement {
                    driver.backend.release_placement(placement).await;
                }
                let record = JobRecord {
                    selected_backend: f.selected_backend.clone(),
                    resources: None,
                    signal: None,
                    rule: f.rule.clone(),
                    // Failed, not a fabricated exit: the job was
                    // cancelled and its real exit is unknown (never
                    // fabricate — issue #525).
                    status: JobStatus::Failed,
                    enqueued_at: Some(f.submitted_at),
                    started_at: Some(f.submitted_at),
                    finished_at: Some(Utc::now()),
                    exit_code: None,
                    stdout: None,
                    stderr: None,
                    command: Some(crate::executor::process::mask_sensitive(
                        driver.backend.submitted_cmd(&plan.rules[&f.rule]),
                        opts.sensitive_values,
                    )),
                    retries: 0,
                    skip_reason: Some(reason.clone()),
                    max_rss_mb: None,
                    cpu_seconds: None,
                    caption: crate::executor::process::rule_report_caption(
                        &plan.rules[&f.rule].rule,
                        &plan.rules[&f.rule].workdir,
                    ),
                };
                if let Some(ref mut hook) = opts.on_settle
                    && let Err(e) = hook(record.clone()).await
                {
                    tracing::warn!(rule = %record.rule, error = %e, "on_settle hook failed");
                }
                records.push(record);
            }
            return Err(match cancel_outcome {
                Ok(()) => timeout,
                // Never drop the unresolved job ids from the terminal
                // error: the run is ending, and jobs the scheduler did
                // not confirm cancelled may still be running (#1156).
                Err(cancel_error) => append_error_context(timeout, &cancel_error.to_string()),
            });
        }
        // Interrupt requested (Ctrl-C / SIGTERM / SIGHUP): cancel every
        // in-flight job, record each as interrupted, and end the run
        // with a Cancelled error carrying those records — the caller
        // persists them like any terminal state.
        if let Some(cancel) = &driver.config.cancel
            && let Some(sig) = cancel.borrow().as_ref()
        {
            let signal_name = sig.signal_name;
            let exit_code = sig.exit_code();
            let jobs: Vec<(String, String, Option<String>)> = inflight
                .iter()
                .map(|(id, f)| (id.clone(), f.rule.clone(), f.array_base.clone()))
                .collect();
            // Keep going even when a cancel is not confirmed: the
            // interrupted records are the only truthful account of what
            // the signal stopped and must never be dropped. The outcome
            // rides in the terminal message instead — an unconfirmed
            // cancel is never reported as "cancelled" (issue #1156).
            let cancel_outcome = driver.cancel_inflight(&jobs).await;
            let mut interrupted: Vec<JobRecord> = Vec::new();
            for (job_id, f) in inflight.iter() {
                let reason = crate::executor::process::interrupted_skip_reason(signal_name);
                let job_dir = opts.run_dir.join("jobs").join(sanitize(&f.rule));
                let status_id = f.array_base.as_deref().unwrap_or(job_id);
                cancel_on_error!(write_status_full(
                    &job_dir,
                    status_id,
                    "",
                    "FAILED",
                    Some((f.submitted_at, Utc::now())),
                    None,
                    f.placement.as_ref(),
                ));
                emit_with_placement(
                    &mut *events,
                    "FAILED",
                    &f.rule,
                    Some(status_id),
                    Some(&reason),
                    f.placement.as_ref(),
                );
                if let Some(placement) = &f.placement {
                    driver.backend.release_placement(placement).await;
                }
                interrupted.push(JobRecord {
                    selected_backend: f.selected_backend.clone(),
                    resources: None,
                    signal: Some(sig.signum),
                    rule: f.rule.clone(),
                    // Failed, not a fabricated exit: the job was killed
                    // by the signal, so the exit code is unknown (never
                    // fabricate — issue #525).
                    status: JobStatus::Failed,
                    enqueued_at: Some(f.submitted_at),
                    started_at: Some(f.submitted_at),
                    finished_at: Some(Utc::now()),
                    exit_code: None,
                    stdout: None,
                    stderr: None,
                    command: Some(crate::executor::process::mask_sensitive(
                        driver.backend.submitted_cmd(&plan.rules[&f.rule]),
                        opts.sensitive_values,
                    )),
                    retries: 0,
                    skip_reason: Some(reason),
                    max_rss_mb: None,
                    cpu_seconds: None,
                    caption: crate::executor::process::rule_report_caption(
                        &plan.rules[&f.rule].rule,
                        &plan.rules[&f.rule].workdir,
                    ),
                });
            }
            tracing::warn!(
                signal = %signal_name,
                cancelled = interrupted.len(),
                "interrupt received — cancelling in-flight jobs"
            );
            let base_reason = crate::executor::process::interrupted_skip_reason(signal_name);
            let message = match cancel_outcome {
                Ok(()) => format!("{base_reason}; in-flight jobs cancelled"),
                Err(cancel_error) => format!("{base_reason}; {cancel_error}"),
            };
            return Err(OxoFlowError::Cancelled {
                message,
                records: interrupted,
                signal_name: signal_name.to_string(),
                exit_code,
            });
        }

        Ok(false)
    }
}

/// Terminal message for a fail-fast halt or a failed-rule stall: name the
/// triggering failure (with its scheduler exit code only when accounting
/// reported one), how many in-flight jobs the driver actually confirmed
/// cancelled for it, any unconfirmed cancel attempts (with unresolved
/// scheduler ids), and the rules that never ran. The categories stay separate
/// — a failure with no confirmed cancellation must not claim it cancelled
/// jobs, and ready-but-withheld rules are not described as unable to run.
fn failure_terminal_message(
    failure: &str,
    exit_code: Option<i32>,
    cancelled_in_flight: usize,
    unconfirmed_targets: &BTreeSet<String>,
    pending: &[String],
) -> String {
    let exit_code = exit_code
        .map(|code| format!(" with exit code {code}"))
        .unwrap_or_default();
    let cancelled = if cancelled_in_flight > 0 {
        format!("cancelled {cancelled_in_flight} in-flight job(s); ")
    } else {
        String::new()
    };
    let unconfirmed = if unconfirmed_targets.is_empty() {
        String::new()
    } else {
        let named = unconfirmed_targets
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "cancel attempt failed for {} scheduler job(s): [{}]; ",
            unconfirmed_targets.len(),
            named
        )
    };
    format!(
        "{failure}{exit_code}; {cancelled}{unconfirmed}dispatch halted with {} rule(s) not run: [{}]",
        pending.len(),
        pending.join(", ")
    )
}
