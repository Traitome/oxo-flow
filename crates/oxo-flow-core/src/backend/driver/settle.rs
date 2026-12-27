//! Settlement phase: poll the scheduler and settle terminal jobs.
//!
//! One round's poll resolves every in-flight job's state (directly, or
//! through the array base on base-only backends), probes the accounting
//! store for finished jobs, reports queue waits, guards against jobs that
//! vanished without a terminal state, and turns each terminal verdict into a
//! [`JobRecord`](crate::executor::JobRecord) — firing the settle hook before
//! the next round so a driver killed from here on leaves a checkpoint that
//! already knows what finished.

use super::{
    InFlight, PENDING_HEARTBEAT_ROUNDS, RequiredFailure, RunState, UNKNOWN_SETTLE_ROUNDS,
    emit_with_placement, record_t, return_record_failure, sanitize, terminal_resources,
    withheld_array_resources, write_status_full, write_status_with_placement,
};
use crate::backend::{BackendJobStatus, TerminalRecord};
use crate::error::{OxoFlowError, Result};
use crate::executor::{JobRecord, JobStatus};
use chrono::Utc;
use std::collections::{BTreeSet, HashMap};

impl RunState<'_, '_> {
    /// Phase 3 of a round: poll and settle terminal jobs. Returns how many
    /// jobs settled, which the round-end decision uses to tell a stall from
    /// a completion that can unblock dependents next round.
    pub(super) async fn poll_and_settle(&mut self) -> Result<usize> {
        let Self {
            driver,
            plan,
            to_run_set,
            opts,
            events,
            records,
            done,
            inflight,
            pending_rounds,
            unknown_rounds,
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

        let mut settled_this_round = 0usize;
        if !inflight.is_empty() {
            // Schedulers that report arrays only by their base id
            // (PBS/LSF/SGE) are polled by BASE id; the verdict then
            // expands to every element of that array (issue #136 H4).
            // SLURM polls element ids directly and keeps per-element
            // fidelity.
            let direct = driver.backend.polls_elements_directly();
            let ids: Vec<String> = if direct {
                inflight.keys().cloned().collect()
            } else {
                let mut targets: Vec<String> = inflight
                    .values()
                    .filter_map(|f| f.array_base.clone())
                    .collect();
                targets.extend(
                    inflight
                        .iter()
                        .filter(|(_, f)| f.array_base.is_none())
                        .map(|(id, _)| id.clone()),
                );
                targets.sort();
                targets.dedup();
                targets
            };
            let polled = cancel_on_error!(driver.backend.poll(&ids).await);
            let mut statuses = HashMap::new();
            if direct {
                statuses = polled;
            } else {
                for (id, f) in inflight.iter() {
                    let target = f.array_base.as_deref().unwrap_or(id);
                    if let Some(st) = polled.get(target).copied() {
                        statuses.insert(id.clone(), st);
                    }
                }
            }
            // Short jobs vanish from the live queue the instant they
            // finish (squeue/qstat only list active jobs), so a missing
            // id is NOT "still running" — settle it from the accounting
            // store once it is old enough (a fresh submission can
            // legitimately be absent for a moment; the accounting
            // record itself takes a few seconds to appear). Array
            // elements probe the accounting store by BASE id on
            // non-element backends (their element ids never exist
            // there); SLURM probes per element.
            const ACCOUNT_GRACE_SECS: i64 = 5;
            let now = Utc::now();
            let mut probes: Vec<String> = inflight
                .iter()
                .filter(|(id, _)| !statuses.contains_key(*id))
                .filter(|(_, f)| (now - f.submitted_at).num_seconds() >= ACCOUNT_GRACE_SECS)
                .map(|(id, f)| {
                    if direct {
                        id.clone()
                    } else {
                        f.array_base.clone().unwrap_or_else(|| id.clone())
                    }
                })
                .collect();
            probes.sort();
            probes.dedup();
            let mut accounting: HashMap<String, TerminalRecord> = HashMap::new();
            for probe in probes {
                if let Some(rec) = driver.backend.terminal_status(&probe).await
                    && rec.status != BackendJobStatus::Unknown
                {
                    if direct {
                        statuses.insert(probe.clone(), rec.status);
                        accounting.insert(probe, rec);
                    } else {
                        // Base verdict expands to every element of the
                        // array (per-element accounting fidelity stays
                        // SLURM-only).
                        for (id, f) in inflight.iter() {
                            let target = f.array_base.as_deref().unwrap_or(id);
                            if target == probe {
                                statuses.insert(id.clone(), rec.status);
                                // TerminalRecord is no longer Copy (it
                                // carries the provenance bundle), so the
                                // aggregate is cloned per element.
                                accounting.insert(id.clone(), rec.clone());
                            }
                        }
                    }
                }
            }
            // Queue-wait heartbeat: a job parked in PENDING used to be
            // completely silent, so a driver facing a full partition was
            // indistinguishable from a hung one. Every
            // PENDING_HEARTBEAT_ROUNDS polls each waiting job gets one
            // line naming the rule, the job id, and how long it has been
            // waiting. A job that left the queue drops out of the count.
            for id in inflight.keys() {
                let is_waiting = statuses
                    .get(id)
                    .is_none_or(|s| *s == BackendJobStatus::Pending);
                if is_waiting {
                    *pending_rounds.entry(id.clone()).or_insert(0) += 1;
                } else {
                    pending_rounds.remove(id);
                }
            }
            let mut waiting: Vec<(&String, &InFlight, u32)> = inflight
                .iter()
                .filter(|(id, _)| {
                    pending_rounds
                        .get(*id)
                        .is_some_and(|r| r % PENDING_HEARTBEAT_ROUNDS == 0)
                })
                .map(|(id, f)| (id, f, pending_rounds[id]))
                .collect();
            waiting.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(b.0)));
            // Scheduler pending reason (issue #1663; `squeue %r` on SLURM,
            // best-effort elsewhere). Placement-enabled runs only: feature-off
            // runs must issue no extra scheduler query and keep the historical
            // `pending for Ns` wording byte-identical. Unsupported/missing is
            // tolerated — the WAITING event then carries only the elapsed wait.
            let waiting_ids: Vec<String> = waiting.iter().map(|(id, _, _)| (*id).clone()).collect();
            let pending_reasons = if waiting_ids.is_empty() || !driver.backend.has_placement() {
                std::collections::HashMap::new()
            } else {
                driver.backend.pending_reasons(&waiting_ids).await
            };
            for (id, f, rounds) in waiting {
                let waited = (now - f.submitted_at).num_seconds();
                let reason_text = match pending_reasons.get(id) {
                    Some(reason) if !reason.trim().is_empty() => {
                        format!("pending for {waited}s (reason: {})", reason.trim())
                    }
                    _ => format!("pending for {waited}s"),
                };
                tracing::info!(
                    rule = %f.rule,
                    job = %id,
                    pending_polls = rounds,
                    waited_secs = waited,
                    pending_reason = %reason_text,
                    "job is still waiting in the queue"
                );
                // The event stream keeps the wait on record after the run
                // ends — `queue_wait_secs` only exists once the job
                // settles, and a job killed mid-queue never does.
                emit_with_placement(
                    &mut *events,
                    "WAITING",
                    &f.rule,
                    Some(id),
                    Some(&reason_text),
                    f.placement.as_ref(),
                );
            }
            // Terminal-unknown settlement guard (issue #244): a job
            // gone from the live queue whose accounting store (and the
            // scontrol fallback) yields NOTHING is otherwise polled
            // forever — on a slurmdbd-less cluster the engine hung
            // indefinitely (queue empty, sacct empty, zero progress).
            // After UNKNOWN_SETTLE_ROUNDS consecutive blind rounds the
            // job settles as Failed with exit code unavailable and a
            // loud warning telling the operator to verify via output
            // files. Never an infinite poll.
            for (id, f) in inflight.iter() {
                let age = (now - f.submitted_at).to_std().unwrap_or_default();
                match statuses.get(id) {
                    None | Some(BackendJobStatus::Unknown)
                        if age >= driver.config.unknown_settle_grace =>
                    {
                        *unknown_rounds.entry(id.clone()).or_insert(0) += 1;
                    }
                    _ => {
                        unknown_rounds.remove(id);
                    }
                }
            }
            let mut blind: Vec<String> = unknown_rounds
                .iter()
                .filter(|(_, r)| **r >= UNKNOWN_SETTLE_ROUNDS)
                .map(|(id, _)| id.clone())
                .collect();
            blind.sort();
            for id in &blind {
                if let Some(f) = inflight.get(id) {
                    tracing::warn!(
                        rule = %f.rule,
                        job = %id,
                        blind_rounds = unknown_rounds.get(id).copied().unwrap_or(0),
                        "job left the queue but no terminal state is available from the scheduler or accounting store — settling as FAILED with exit code unknown; verify via the rule's output files"
                    );
                    emit_with_placement(
                        &mut *events,
                        "FAILED",
                        &f.rule,
                        Some(id),
                        Some(
                            "terminal state unavailable (no accounting store?) — verify via output files",
                        ),
                        f.placement.as_ref(),
                    );
                    statuses.insert(id.clone(), BackendJobStatus::Failed);
                }
                unknown_rounds.remove(id);
            }
            let mut round_cancel = RoundCancelContext {
                blind_array_bases: blind
                    .iter()
                    .filter_map(|id| inflight.get(id).and_then(|f| f.array_base.clone()))
                    .collect(),
                cancelled_this_round: Vec::new(),
            };
            let mut settled: Vec<(String, InFlight, BackendJobStatus)> = inflight
                .iter()
                .filter_map(|(id, f)| statuses.get(id).map(|s| (id.clone(), f.clone(), *s)))
                .filter(|(_, _, s)| {
                    *s != BackendJobStatus::Pending
                        && *s != BackendJobStatus::Running
                        && *s != BackendJobStatus::Unknown
                })
                .collect();
            // `inflight` is a HashMap, so without an explicit order two
            // required rules failing in the same round would latch whichever
            // hash order produced first and alternate the reported rule and
            // exit code between runs (issue #1634 review). Sort by rule then
            // job id so the settlement records, events, and latched failure
            // are deterministic.
            settled.sort_by(|a, b| a.1.rule.cmp(&b.1.rule).then_with(|| a.0.cmp(&b.0)));
            settled_this_round = settled.len();
            // Jobs the live poller settled have no accounting yet: the
            // poller reports the state, the store reports what the job
            // cost. One lookup per job as it finishes, not per poll.
            for (job_id, f, _) in &settled {
                if accounting.contains_key(job_id) {
                    continue;
                }
                // On backends whose accounting store never knew the
                // element ids, the array base is the only key that
                // resolves.
                let probe = if direct {
                    job_id.as_str()
                } else {
                    f.array_base.as_deref().unwrap_or(job_id)
                };
                if let Some(rec) = driver.backend.terminal_status(probe).await {
                    accounting.insert(job_id.clone(), rec);
                }
            }
            // When the driver NOTICED the job was terminal, which is not
            // when the job ended: a poll interval, plus the accounting
            // grace period for jobs that vanished from the live queue,
            // can sit in between. One instant for the whole batch keeps
            // `started_at`, `finished_at`, and `queue_wait_secs`
            // consistent with each other instead of drifting apart by
            // however long the writes took.
            let observed_at = Utc::now();
            // Pre-remove EVERY settled id before any bookkeeping write.
            // Removing one at a time left same-round siblings in
            // `inflight`; a write failure then made `fail_with_cancel`
            // try to cancel jobs the scheduler had just reported
            // terminal, and a scheduler that rejects cancelling a
            // finished job would produce a false "may still be running"
            // message (review of #1188, D1).
            for (job_id, _, _) in &settled {
                inflight.remove(job_id);
            }
            // Issue #1120 / RB-12: once no in-flight job still needs a
            // secret env file (a chunk's array elements share one), it is
            // removed — the value must not outlive the job it belongs to.
            for (_, f, _) in &settled {
                let Some(path) = f.env_file.as_ref() else {
                    continue;
                };
                let still_needed = inflight
                    .values()
                    .any(|other| other.env_file.as_deref() == Some(path.as_path()));
                if !still_needed {
                    let _ = std::fs::remove_file(path);
                }
            }
            for (job_id, f, polled_status) in settled {
                // Issue #1663: the job is terminal — release this array
                // element from its placement reservation (array chunk
                // reservations are refcounted and freed after the last
                // element settles).
                if let Some(placement) = &f.placement {
                    driver.backend.release_placement(placement).await;
                }
                // Issue #1786: the live poller's queue word is the first
                // verdict, not necessarily the last. A `Completed` report
                // is reconciled against the RAW accounting record (the
                // stripped array copy below withholds the aggregate exit
                // code, but the store still knows the job's fate): a
                // Failed/Cancelled accounting verdict — or a non-zero
                // exit code — wins, so a rule is never recorded as
                // Success alongside a non-zero accounting exit code.
                let raw_acct = accounting.get(&job_id);
                let status = reconcile_verdict(polled_status, raw_acct);
                let acct_override = (status != polled_status).then(|| match raw_acct {
                    Some(acct) if acct.status == BackendJobStatus::Completed => format!(
                        "accounting exit code {} conflicts with polled {} — settled as {}",
                        acct.exit_code
                            .map_or_else(|| "unknown".to_string(), |code| code.to_string()),
                        polled_status.label(),
                        status.label()
                    ),
                    _ => format!(
                        "accounting verdict {} overrides polled {}",
                        status.label(),
                        polled_status.label()
                    ),
                });
                // Array elements on a base-only backend (PBS/LSF/SGE)
                // carry an aggregate verdict, not an independently
                // observed one: this adapter's poll invocations see only
                // the array base id (issue #136 H4, live-verified). The
                // record therefore drops the aggregate's process-level
                // numbers (exit code, memory, CPU — they are not the
                // element's numbers) and names its provenance in
                // `skip_reason` below, so a checkpoint never presents
                // the aggregate as a per-element measurement (issue
                // #1132 / ledger RB-06). The aggregate DURATION is kept:
                // it describes the shared array allocation, which is
                // how long this element ran. Cloud backends poll
                // elements directly and never set this.
                let base_only_array = (!direct && f.array_base.is_some()).then(|| {
                    let mut reason = format!(
                        "array base {} verdict {}: per-element outcome unavailable from {}",
                        f.array_base.as_deref().unwrap_or_default(),
                        status.label(),
                        driver.backend.name()
                    );
                    if let Some(note) = &acct_override {
                        reason.push_str(&format!("; {note}"));
                    }
                    reason
                });
                // On a base-only backend the accounting record read for
                // an ARRAY ELEMENT is the whole array's aggregate. Its
                // DURATION genuinely describes this element — an array
                // runs its elements as one scheduler allocation, so the
                // aggregate `Elapsed` IS how long each element spent
                // running — but its exit code / memory / CPU belong to
                // whichever element the scheduler happened to report, so
                // they are dropped and `skip_reason` names the
                // provenance. Keeping the duration while withholding
                // every per-process number is exactly what the non-array
                // path does: `started_at` (hence
                // `benchmarks.wall_time_secs` and `queue_wait_secs`)
                // comes from the store's run duration instead of
                // submit-to-settle, so wall time stops absorbing queue
                // wait (issue #1132 F2). With no duration the record is
                // `None` and submit-to-settle stays the fallback.
                let acct = accounting.get(&job_id).cloned().map(|a| {
                    if base_only_array.is_some() {
                        TerminalRecord {
                            status: a.status,
                            exit_code: None,
                            elapsed_secs: a.elapsed_secs,
                            max_rss_mb: None,
                            cpu_seconds: None,
                            // Per-element I/O, wait, and allocation are the
                            // aggregate's numbers, not this element's —
                            // withheld exactly like memory and CPU, with
                            // the source note saying why.
                            resources: withheld_array_resources(&a),
                        }
                    } else {
                        a
                    }
                });
                // The driver only ever sees submit-to-settle. When the
                // store reports how long the job RAN, the start time is
                // recomputed from it so `benchmarks.wall_time_secs`
                // stops silently including queue wait.
                let started_at = acct
                    .as_ref()
                    .and_then(|a| a.elapsed_secs)
                    .and_then(|s| i64::try_from(s).ok())
                    .and_then(|s| observed_at.checked_sub_signed(chrono::Duration::seconds(s)))
                    .unwrap_or(f.submitted_at);
                let record = match status {
                    BackendJobStatus::Completed => {
                        // Checkpoint re-entry (P3): new instances merge
                        // and are added to the work set.
                        if plan.rules[&f.rule].rule.checkpoint
                            && let Some(ref mut hook) = opts.on_checkpoint
                        {
                            match hook(&f.rule) {
                                Err(e) => {
                                    cancel_on_error!(write_status_with_placement(
                                        &opts.run_dir.join("jobs").join(sanitize(&f.rule)),
                                        &job_id,
                                        "",
                                        "FAILED",
                                        f.placement.as_ref(),
                                    ));
                                    let record = return_record_failure(records, done, &f, &e);
                                    // Issue #1083 F2: this failure record
                                    // never reaches the main settle site
                                    // below, so fire the settle hook here
                                    // too — a crash between this settle
                                    // and run() returning must not lose
                                    // the verdict either.
                                    if let Some(ref mut hook) = opts.on_settle
                                        && let Err(e) = hook(record.clone()).await
                                    {
                                        tracing::warn!(
                                            rule = %record.rule,
                                            error = %e,
                                            "checkpoint settle hook failed"
                                        );
                                    }
                                    emit_with_placement(
                                        &mut *events,
                                        "FAILED",
                                        &f.rule,
                                        Some(&job_id),
                                        Some(&e.to_string()),
                                        f.placement.as_ref(),
                                    );
                                    continue;
                                }
                                Ok(new_names) => {
                                    if !new_names.is_empty() {
                                        match &mut opts.merge {
                                            Some(merge) => {
                                                cancel_on_error!(merge(plan, &new_names));
                                                for n in &new_names {
                                                    to_run_set.insert(n.clone());
                                                }
                                            }
                                            None => {
                                                let error = OxoFlowError::Config {
                                                    message: "checkpoint re-entry produced new instances but no merge hook is configured".into(),
                                                };
                                                return driver
                                                    .fail_with_cancel(&*inflight, error)
                                                    .await;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        // Runtime-discovered output_pattern fan-out (issue #1581).
                        if let Some(ref mut hook) = opts.output_pattern {
                            match hook(f.rule.clone()).await {
                                Err(e) => {
                                    tracing::error!(
                                        rule = %f.rule,
                                        error = %e,
                                        "output_pattern discovery failed"
                                    );
                                    cancel_on_error!(write_status_with_placement(
                                        &opts.run_dir.join("jobs").join(sanitize(&f.rule)),
                                        &job_id,
                                        "",
                                        "FAILED",
                                        f.placement.as_ref(),
                                    ));
                                    // Issue #1581 review: a discovery failure is
                                    // a rule failure. A required producer must
                                    // fail fast exactly like the Failed arm —
                                    // cancelling in-flight siblings unless
                                    // --keep-going, and narrating why.
                                    handle_required_rule_failure(
                                        driver,
                                        plan,
                                        inflight,
                                        &f.rule,
                                        &job_id,
                                        f.array_base.as_deref(),
                                        Some(1),
                                        &mut round_cancel,
                                        required_failure,
                                    )
                                    .await;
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
                                        skip_reason: Some(format!("output_pattern discovery: {e}")),
                                        max_rss_mb: None,
                                        cpu_seconds: None,
                                        caption: crate::executor::process::rule_report_caption(
                                            &plan.rules[&f.rule].rule,
                                            &plan.rules[&f.rule].workdir,
                                        ),
                                    };
                                    done.insert(f.rule.clone(), JobStatus::Failed);
                                    if let Some(ref mut hook) = opts.on_settle
                                        && let Err(e) = hook(record.clone()).await
                                    {
                                        tracing::warn!(
                                            rule = %record.rule,
                                            error = %e,
                                            "checkpoint settle hook failed"
                                        );
                                    }
                                    emit_with_placement(
                                        &mut *events,
                                        "FAILED",
                                        &f.rule,
                                        Some(&job_id),
                                        record.skip_reason.as_deref(),
                                        f.placement.as_ref(),
                                    );
                                    records.push(record);
                                    continue;
                                }
                                Ok(new_names) => {
                                    if !new_names.is_empty() {
                                        match &mut opts.merge {
                                            Some(merge) => {
                                                cancel_on_error!(merge(plan, &new_names));
                                                for n in &new_names {
                                                    to_run_set.insert(n.clone());
                                                }
                                            }
                                            None => {
                                                let error = OxoFlowError::Config {
                                                    message: "output_pattern discovery produced new instances but no merge hook is configured".into(),
                                                };
                                                return driver
                                                    .fail_with_cancel(&*inflight, error)
                                                    .await;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        cancel_on_error!(write_status_full(
                            &opts.run_dir.join("jobs").join(sanitize(&f.rule)),
                            &job_id,
                            &crate::executor::process::mask_sensitive(
                                driver.backend.submitted_cmd(&plan.rules[&f.rule]),
                                opts.sensitive_values,
                            ),
                            "COMPLETED",
                            Some((f.submitted_at, observed_at)),
                            acct.clone(),
                            f.placement.as_ref(),
                        ));
                        JobRecord {
                            selected_backend: f.selected_backend.clone(),
                            resources: terminal_resources(driver.backend.name(), acct.as_ref()),
                            signal: None,
                            rule: f.rule.clone(),
                            status: JobStatus::Success,
                            enqueued_at: Some(f.submitted_at),
                            started_at: Some(started_at),
                            finished_at: Some(observed_at),
                            // A Completed verdict proves the scheduler
                            // saw the job finish; only the accounting
                            // store can say with WHICH code. Without an
                            // accounting record the code is unknown, not
                            // 0 — the same rule the Failed branch applies
                            // below (issue #1132 / ledger RB-06).
                            exit_code: acct.as_ref().and_then(|a| a.exit_code),
                            stdout: None,
                            stderr: None,
                            command: Some(crate::executor::process::mask_sensitive(
                                driver.backend.submitted_cmd(&plan.rules[&f.rule]),
                                opts.sensitive_values,
                            )),
                            retries: 0,
                            skip_reason: base_only_array.clone(),
                            max_rss_mb: acct.as_ref().and_then(|a| a.max_rss_mb),
                            cpu_seconds: acct
                                .as_ref()
                                .and_then(|a| a.cpu_seconds)
                                .map(|s| s as f64),
                            caption: crate::executor::process::rule_report_caption(
                                &plan.rules[&f.rule].rule,
                                &plan.rules[&f.rule].workdir,
                            ),
                        }
                    }
                    BackendJobStatus::Failed => {
                        // Issue #1786: a Failed verdict reached by
                        // reconciliation (a polled Completed whose
                        // accounting record says Failed) is named in
                        // `skip_reason` even outside the base-only array
                        // path, so the record says why it is not Success.
                        let skip_reason = match &base_only_array {
                            Some(reason) => Some(reason.clone()),
                            None => acct_override.clone(),
                        };
                        cancel_on_error!(write_status_full(
                            &opts.run_dir.join("jobs").join(sanitize(&f.rule)),
                            &job_id,
                            "",
                            "FAILED",
                            Some((f.submitted_at, observed_at)),
                            acct.clone(),
                            f.placement.as_ref(),
                        ));
                        // Fail fast, mirroring the local executor's
                        // abort-on-first-failure default (run.rs): the
                        // remaining inflight entries are exactly this
                        // failure's live siblings, and a run that can no
                        // longer succeed must not keep billing for them.
                        // Non-required failures leave the run salvageable
                        // (record_outcome counts them separately), so
                        // only a required rule's failure cancels.
                        //
                        // `-k/--keep-going` opts out of that decision
                        // (issue #1093 F2b): the failure is still
                        // recorded and still fails the run, but
                        // independent jobs already in flight finish and
                        // the driver keeps dispatching ready independent
                        // instances until the queue drains. Dependents
                        // of this rule are blocked by the propagation
                        // step at the top of each round.
                        handle_required_rule_failure(
                            driver,
                            plan,
                            inflight,
                            &f.rule,
                            &job_id,
                            f.array_base.as_deref(),
                            acct.as_ref().and_then(|a| a.exit_code),
                            &mut round_cancel,
                            required_failure,
                        )
                        .await;
                        JobRecord {
                            selected_backend: f.selected_backend.clone(),
                            resources: terminal_resources(driver.backend.name(), acct.as_ref()),
                            signal: None,
                            rule: f.rule.clone(),
                            status: JobStatus::Failed,
                            enqueued_at: Some(f.submitted_at),
                            started_at: Some(started_at),
                            finished_at: Some(observed_at),
                            // Without accounting the code is unknown, not
                            // 1: reporting a rule that exited 7 as 1 is a
                            // wrong answer where none was available.
                            exit_code: acct.as_ref().and_then(|a| a.exit_code),
                            stdout: None,
                            stderr: None,
                            command: Some(crate::executor::process::mask_sensitive(
                                driver.backend.submitted_cmd(&plan.rules[&f.rule]),
                                opts.sensitive_values,
                            )),
                            retries: 0,
                            skip_reason,
                            max_rss_mb: acct.as_ref().and_then(|a| a.max_rss_mb),
                            cpu_seconds: acct
                                .as_ref()
                                .and_then(|a| a.cpu_seconds)
                                .map(|s| s as f64),
                            caption: crate::executor::process::rule_report_caption(
                                &plan.rules[&f.rule].rule,
                                &plan.rules[&f.rule].workdir,
                            ),
                        }
                    }
                    BackendJobStatus::Cancelled => {
                        // #1577: a job cancelled because a sibling
                        // required rule failed must reach a terminal
                        // state, never PENDING. The Completed/Failed arms
                        // already persist status.json; without this the
                        // cancelled sibling kept its submit-time PENDING
                        // file and the operator saw a bogus "driver
                        // stall" instead of the required-rule failure.
                        //
                        // #1655 review: distinguish a collateral sibling
                        // cancelled by our own fail-fast abort from a
                        // scheduler-side cancellation — the former is
                        // incomplete, not failed (#498), and must not count
                        // or list as a failure.
                        let fail_fast_cancelled = required_failure
                            .as_ref()
                            .is_some_and(|rf| rf.cancelled_jobs.contains(&job_id));
                        let masked_cmd = crate::executor::process::mask_sensitive(
                            driver.backend.submitted_cmd(&plan.rules[&f.rule]),
                            opts.sensitive_values,
                        );
                        cancel_on_error!(write_status_full(
                            &opts.run_dir.join("jobs").join(sanitize(&f.rule)),
                            &job_id,
                            &masked_cmd,
                            "CANCELLED",
                            Some((f.submitted_at, observed_at)),
                            acct.clone(),
                            f.placement.as_ref(),
                        ));
                        JobRecord {
                            selected_backend: f.selected_backend.clone(),
                            resources: terminal_resources(driver.backend.name(), acct.as_ref()),
                            signal: None,
                            rule: f.rule.clone(),
                            status: JobStatus::Cancelled,
                            enqueued_at: Some(f.submitted_at),
                            started_at: Some(started_at),
                            finished_at: Some(observed_at),
                            exit_code: acct.as_ref().and_then(|a| a.exit_code),
                            stdout: None,
                            stderr: None,
                            command: Some(masked_cmd),
                            retries: 0,
                            skip_reason: Some(if fail_fast_cancelled {
                                crate::executor::process::SKIP_REASON_CANCELLED_BY_FAIL_FAST
                                    .to_string()
                            } else {
                                base_only_array
                                    .clone()
                                    .or_else(|| acct_override.clone())
                                    .unwrap_or_else(|| "cancelled".into())
                            }),
                            max_rss_mb: acct.as_ref().and_then(|a| a.max_rss_mb),
                            cpu_seconds: acct
                                .as_ref()
                                .and_then(|a| a.cpu_seconds)
                                .map(|s| s as f64),
                            caption: crate::executor::process::rule_report_caption(
                                &plan.rules[&f.rule].rule,
                                &plan.rules[&f.rule].workdir,
                            ),
                        }
                    }
                    _ => unreachable!("non-terminal states filtered above"),
                };
                let event_t = record_t(&record.status);
                emit_with_placement(
                    &mut *events,
                    event_t,
                    &f.rule,
                    Some(&job_id),
                    record.skip_reason.as_deref(),
                    f.placement.as_ref(),
                );
                done.insert(f.rule.clone(), record.status);
                // Issue #1083: persist the terminal verdict before the
                // next polling round — a driver killed from here on
                // leaves a checkpoint that already knows what finished.
                if let Some(ref mut hook) = opts.on_settle
                    && let Err(e) = hook(record.clone()).await
                {
                    tracing::warn!(
                        rule = %record.rule,
                        error = %e,
                        "checkpoint settle hook failed"
                    );
                }
                records.push(record);
            }
        }

        Ok(settled_this_round)
    }
}

/// Reconcile the live poller's terminal verdict against the accounting
/// store's record (issue #1786).
///
/// The queue word is the first verdict, not necessarily the last: SGE
/// deletion states (`d`/`dr`/`dt`/`dR`) mean the job left the queue while
/// being torn down, and a scheduler can report a job gone while the
/// accounting store proves it failed (SIGKILL → `exit_status 137`) or was
/// cancelled. A polled [`BackendJobStatus::Completed`] therefore yields to
/// an accounting `Failed`/`Cancelled` verdict, and to a `Completed` record
/// whose exit code is non-zero — a rule must never record `Success`
/// alongside a non-zero accounting exit code. Every other polled state is
/// returned unchanged. An accounting `Unknown` (or a missing record) is
/// not evidence against a polled completion and leaves it `Completed`.
pub(super) fn reconcile_verdict(
    polled: BackendJobStatus,
    acct: Option<&TerminalRecord>,
) -> BackendJobStatus {
    if polled != BackendJobStatus::Completed {
        return polled;
    }
    let Some(acct) = acct else {
        return polled;
    };
    match acct.status {
        BackendJobStatus::Failed => BackendJobStatus::Failed,
        BackendJobStatus::Cancelled => BackendJobStatus::Cancelled,
        BackendJobStatus::Completed if acct.exit_code.is_some_and(|code| code != 0) => {
            BackendJobStatus::Failed
        }
        _ => polled,
    }
}

/// Apply required-rule failure semantics shared by every failed settle path
/// (backend Failed verdict, and an `output_pattern` discovery hook error —
/// issue #1581 review): a required rule failing without `--keep-going`
/// latches the fail-fast halt state (issue #1634 — no further submission
/// waves may dispatch) and cancels the remaining in-flight siblings
/// (fail-fast, mirroring the local executor's abort-on-first-failure
/// default); with `--keep-going` it warns and lets independent jobs
/// continue. Non-required rules only record the failure. The caller still
/// records the failed verdict, so a cleanup error is logged but never
/// replaces that verdict (issue #1156).
///
/// `pub(super)`/`Default` keep the shared context constructible by the
/// dispatch-time `when` gate in `submit.rs` (issue #1627).
#[derive(Default)]
pub(super) struct RoundCancelContext {
    blind_array_bases: Vec<String>,
    cancelled_this_round: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_required_rule_failure(
    driver: &super::BackendDriver,
    plan: &crate::backend::ScheduledPlan,
    inflight: &HashMap<String, InFlight>,
    rule: &str,
    job_id: &str,
    array_base: Option<&str>,
    exit_code: Option<i32>,
    round_cancel: &mut RoundCancelContext,
    required_failure: &mut Option<RequiredFailure>,
) {
    if !plan.rules[rule].rule.required {
        return;
    }
    if !driver.config.keep_going {
        // Latch the first triggering failure: even if another required rule
        // settles as Failed in the same or a later round, the run reports
        // this original failure and its exit code. Same-round failures are
        // ordered deterministically by `settled` (rule, then job id).
        if required_failure.is_none() {
            *required_failure = Some(RequiredFailure {
                rule: rule.to_string(),
                exit_code,
                cancelled_jobs: BTreeSet::new(),
                unconfirmed_targets: BTreeSet::new(),
            });
        }
        let mut siblings: Vec<(String, String, Option<String>)> = inflight
            .iter()
            .map(|(id, f)| (id.clone(), f.rule.clone(), f.array_base.clone()))
            .collect();
        // The settled job was pre-removed from `inflight` before the
        // settlement loop, and when every element of a failed rule's array
        // settles in the same round its array base is no longer represented
        // in `inflight` at all — so the failed rule's own array job was
        // never in the cancel target list and stayed queued (issue #1595).
        // Add its base explicitly, but ONLY when an element of that array
        // may still be live: the job was blind-settled (Unknown for
        // UNKNOWN_SETTLE_ROUNDS, so the scheduler may still be running it),
        // or a sibling still in `inflight` shares the base. When every
        // element settled known-terminal in this round there is nothing
        // left to cancel, and scancel on the finished base would merely
        // fail and log an error; a plain (non-array) job needs no extra
        // cancel either.
        if let Some(base) = array_base {
            let may_still_be_live = round_cancel.blind_array_bases.iter().any(|b| b == base)
                || inflight
                    .values()
                    .any(|other| other.array_base.as_deref() == Some(base));
            if may_still_be_live {
                siblings.push((job_id.to_string(), rule.to_string(), Some(base.to_string())));
            }
        }
        let jobs: Vec<(String, String, Option<String>)> = siblings
            .into_iter()
            .filter(|(id, _, base)| {
                let target = base.as_deref().unwrap_or(id);
                !round_cancel
                    .cancelled_this_round
                    .iter()
                    .any(|c| c == target)
            })
            .collect();
        // Dedupe across the settlement round: two elements of the same
        // required array can fail in one round, and the second failure must
        // not scancel the same base again (finding of PR #1596 review).
        let new_targets = super::BackendDriver::cancel_targets(&jobs);
        if !new_targets.is_empty() {
            tracing::warn!(
                rule = %rule,
                job = %job_id,
                cancelling = new_targets.len(),
                "required rule failed — cancelling remaining in-flight jobs"
            );
            round_cancel.cancelled_this_round.extend(new_targets);
            let (confirmed, unresolved) = driver.cancel_inflight_outcomes(&jobs).await;
            if let Some(halt) = required_failure.as_mut() {
                for target in &confirmed {
                    halt.unconfirmed_targets.remove(target);
                    // Count live rule instances/elements covered by this
                    // confirmed target, never the injected own failed job
                    // id (not in `inflight`) and never one per array base.
                    for (id, _, base) in &jobs {
                        let target_key = base.as_deref().unwrap_or(id.as_str());
                        if inflight.contains_key(id) && target_key == target.as_str() {
                            halt.cancelled_jobs.insert(id.clone());
                        }
                    }
                }
                for (target, _) in &unresolved {
                    halt.unconfirmed_targets.insert(target.clone());
                }
            }
            if !unresolved.is_empty() {
                let cancel_error = super::cancel_unresolved_error(&unresolved);
                tracing::error!(
                    rule = %rule,
                    error = %cancel_error,
                    "required rule failed and some in-flight jobs could not be cancelled"
                );
            }
        }
    } else {
        tracing::warn!(
            rule = %rule,
            job = %job_id,
            "required rule failed — --keep-going: recording the failure and continuing with independent jobs (dependents stay skipped)"
        );
    }
}
