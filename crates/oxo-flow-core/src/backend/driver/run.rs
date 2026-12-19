//! Round orchestration: builds one run's state and drives it round by round.
//!
//! A round is four phases in a fixed order: failure propagation
//! (`propagate_blocked`), the submission wave (`submit`), polling and
//! settlement (`settle`), and the round-end decision (`round`). The loop
//! sleeps between rounds and returns the collected records when a round
//! decides the run is over.

use super::{BackendDriver, DriverOptions, RunState, emit};
use crate::backend::ScheduledPlan;
use crate::error::{OxoFlowError, Result};
use crate::executor::{JobRecord, JobStatus};
use chrono::Utc;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

impl BackendDriver {
    /// Execute exactly `to_run` on `plan`, one round at a time.
    ///
    /// Sets up the run directory and event log, builds the `RunState`, and
    /// delegates the round loop. Errors are terminal: everything in flight is
    /// cancelled and the error propagates (partial state lives in the run
    /// directory). The one exception is `OxoFlowError::Cancelled` — an
    /// interrupt delivered via `DriverConfig::cancel` — which carries the
    /// interrupted job records itself so the caller can persist them before
    /// exiting.
    pub(super) async fn run_inner(
        &self,
        plan: &mut ScheduledPlan,
        to_run: &HashSet<String>,
        opts: DriverOptions<'_>,
    ) -> Result<Vec<JobRecord>> {
        std::fs::create_dir_all(opts.run_dir).map_err(|e| OxoFlowError::Config {
            message: format!("cannot create run dir {}: {e}", opts.run_dir.display()),
        })?;
        let events_path = opts.run_dir.join("events.jsonl");
        let events = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&events_path)
            .map_err(|e| OxoFlowError::Config {
                message: format!("cannot open {}: {e}", events_path.display()),
            })?;

        let started = Instant::now();
        let deadline = self.config.poll_timeout.map(|t| started + t);
        let sensitive_bindings =
            crate::executor::process::sensitive_bindings(opts.sensitive_values);
        let index_path = opts.run_dir.join("index.json");
        RunState {
            driver: self,
            plan,
            to_run_set: to_run.clone(),
            opts,
            events,
            records: Vec::new(),
            done: HashMap::new(),
            inflight: HashMap::new(),
            blocked: HashSet::new(),
            waited_rounds: HashMap::new(),
            array_index: BTreeMap::new(),
            index_path,
            pending_rounds: HashMap::new(),
            unknown_rounds: HashMap::new(),
            sensitive_bindings,
            cost_stop: None,
            required_failure: None,
            deadline,
        }
        .run_rounds()
        .await
    }
}

impl RunState<'_, '_> {
    /// Drive the plan until every rule settles, a terminal condition fires,
    /// or an error cancels the in-flight wave.
    async fn run_rounds(mut self) -> Result<Vec<JobRecord>> {
        loop {
            self.propagate_blocked().await;
            let submitted_this_round = self.submit_ready_wave().await?;
            let settled_this_round = self.poll_and_settle().await?;
            // Propagate failures settled in this round before finish_round
            // decides on a budget stop / mandatory halt: the terminal error
            // path must include the dependents blocked by those failures,
            // not leave them pending for a next round that the stop never
            // starts (issue #1655 review race).  Restricted to a latched
            // stop so an unrelated interrupt/deadline is never delayed by
            // blocked-rule settle hooks.
            if self.cost_stop.is_some() || self.required_failure.is_some() {
                self.propagate_blocked().await;
            }
            if self
                .finish_round(submitted_this_round, settled_this_round)
                .await?
            {
                break;
            }
            tokio::time::sleep(self.driver.config.poll_interval).await;
        }
        Ok(self.records)
    }

    /// Failure propagation — pending rules blocked by a failed dep are
    /// recorded Skipped before any dispatch (run at the top of a round), and
    /// again after polling when a budget/mandatory stop latched in this
    /// round so the terminal summary includes dependents settled now.
    ///
    /// Issue #1655 review: each blocked record also passes the settle hook so
    /// callers observing settlements (the cluster summary live tally,
    /// interrupt/cost-halt terminal contracts) see every terminal record.
    async fn propagate_blocked(&mut self) {
        let Self {
            plan,
            to_run_set,
            done,
            blocked,
            records,
            events,
            opts,
            ..
        } = self;
        let failed: HashSet<String> = done
            .iter()
            .filter(|(_, s)| **s == JobStatus::Failed)
            .map(|(r, _)| r.clone())
            .collect();
        let pending_names: Vec<String> = plan
            .order
            .iter()
            .filter(|n| to_run_set.contains(*n) && !done.contains_key(*n))
            .cloned()
            .collect();
        for name in pending_names {
            let is_blocked = plan.rules.get(&name).is_some_and(|sr| {
                sr.dependencies
                    .iter()
                    .any(|d| failed.contains(d) || blocked.contains(d))
            });
            if is_blocked {
                blocked.insert(name.clone());
                let record = JobRecord {
                    selected_backend: plan
                        .rules
                        .get(&name)
                        .and_then(|sr| sr.selected_backend.clone()),
                    resources: None,
                    signal: None,
                    rule: name.clone(),
                    status: JobStatus::Skipped,
                    enqueued_at: None,
                    started_at: None,
                    finished_at: Some(Utc::now()),
                    exit_code: None,
                    stdout: None,
                    stderr: None,
                    command: None,
                    retries: 0,
                    skip_reason: Some(
                        crate::executor::process::SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM.into(),
                    ),
                    max_rss_mb: None,
                    cpu_seconds: None,
                    caption: plan.rules.get(&name).and_then(|sr| {
                        crate::executor::process::rule_report_caption(&sr.rule, &sr.workdir)
                    }),
                };
                records.push(record.clone());
                done.insert(name.clone(), JobStatus::Skipped);
                if let Some(ref mut hook) = opts.on_settle
                    && let Err(e) = hook(record).await
                {
                    tracing::warn!(
                        rule = %name,
                        error = %e,
                        "checkpoint settle hook failed for blocked rule"
                    );
                }
                emit(
                    &mut *events,
                    "SKIPPED",
                    &name,
                    None,
                    Some(crate::executor::process::SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM),
                );
            }
        }
    }
}
