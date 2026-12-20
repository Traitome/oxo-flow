//! Submission phase: dispatch a wave of ready rules.
//!
//! Ready rules are ordered by effective priority, grouped into scheduler
//! arrays when the backend supports them, rendered into private job
//! scripts, and recorded as in flight. Every bookkeeping failure cancels the
//! accepted jobs and ends the run: a job the driver already submitted must
//! never be left running after the driver returns.

use super::settle::{RoundCancelContext, handle_required_rule_failure};
use super::{
    BackendDriver, DriverOptions, InFlight, RequiredFailure, RunState, SettleHook,
    WhenGateDecision, array_key, deps_ok, emit, emit_with_placement, record_t, same_dependencies,
    sanitize, write_status_with_placement,
};
use crate::backend::{
    SENSITIVE_ENV_FILE_NAME, ScheduledPlan, ScheduledRule, source_sensitive_env_file,
    write_private, write_sensitive_env_file,
};
use crate::error::{OxoFlowError, Result};
use crate::executor::{JobRecord, JobStatus};
use crate::placement::PlacementDecision;
use chrono::Utc;
use std::collections::{HashMap, HashSet};

impl RunState<'_, '_> {
    /// Phase 2 of a round: submit a wave of ready rules up to the in-flight
    /// cap, ordered by effective priority (aging, issue #134); the tail
    /// passed over this round ages +1.
    ///
    /// Returns the number of rules that made progress this round — accepted
    /// submissions plus runtime `when`-gate terminal decisions (skips,
    /// failures, cancellations; issue #1627) — so the round-end stall guard
    /// does not mistake a gate-only round for a stall.
    pub(super) async fn submit_ready_wave(&mut self) -> Result<usize> {
        // Required-failure fail-fast halt (issue #1634): once a required
        // rule has failed without `-k`, no new wave may dispatch — ready
        // independent rules stay unsubmitted while the cancelled in-flight
        // wave drains and the run ends with the original failure.
        if self.required_failure.is_some() {
            return Ok(0);
        }
        let Self {
            driver,
            plan,
            to_run_set,
            opts,
            events,
            records,
            done,
            inflight,
            blocked,
            waited_rounds,
            array_index,
            index_path,
            sensitive_bindings,
            cost_stop,
            required_failure,
            deadline,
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

        let mut submitted_this_round = 0usize;
        let mut gate_terminated_this_round = 0usize;
        // Cost-budget gate (issue #1400): consulted once per round. A
        // stop latches for the run so a later, partially-costed total
        // can never un-stop a run the operator already budget-capped.
        if cost_stop.is_none()
            && let Some(gate) = opts.cost_gate.as_mut()
            && let Some(message) = gate().await
        {
            *cost_stop = Some(message);
        }
        if cost_stop.is_none() && inflight.len() < driver.config.max_submitted {
            let ready_now: Vec<String> = plan
                .order
                .iter()
                .filter(|n| {
                    to_run_set.contains(*n)
                        && !done.contains_key(*n)
                        && !inflight.values().any(|f| f.rule == **n)
                        && deps_ok(n, done, to_run_set, plan, blocked)
                })
                .cloned()
                .collect();
            let ordered = BackendDriver::aged_ready_order(ready_now, plan, waited_rounds);
            let mut round_cancel = RoundCancelContext::default();
            let mut cursor = 0usize;
            // Cancellation/deadline checks guard only the dispatch-time gate
            // (the I/O-bearing phase): with no gate hook the pre-existing
            // round contract stands — submit the ready wave, then service an
            // interrupt at the round-end cancel check.
            let gate_active = opts.when_gate.is_some();
            // Dispatch-time `when` gate (issue #1627): evaluate each ready
            // rule only when it is about to claim a submission slot, after
            // its dependencies settled. A runtime-false gate becomes a
            // Skipped record and frees the slot for the next ready rule, so
            // mutually exclusive variants whose gates deferred at plan time
            // cannot both be submitted and race on shared outputs.
            //
            // A passed gate is decided once, when the rule is admitted to a
            // batch; sibling evaluation is bounded by the remaining
            // `max_submitted` quota so a large scatter never evaluates an
            // unconsidered tail or records a skip for a sibling that was not
            // about to claim a slot.
            'dispatch: while inflight.len() < driver.config.max_submitted && cursor < ordered.len()
            {
                if gate_active && dispatch_interrupted(driver, *deadline) {
                    break;
                }
                // Pick the next ready rule that passes its dispatch-time
                // `when` gate. A terminal gate decision frees the slot.
                let name = loop {
                    if cursor >= ordered.len() {
                        break 'dispatch;
                    }
                    let candidate = ordered[cursor].clone();
                    cursor += 1;
                    if !to_run_set.contains(&candidate)
                        || done.contains_key(&candidate)
                        || inflight.values().any(|f| f.rule == candidate)
                        || !deps_ok(&candidate, done, to_run_set, plan, blocked)
                    {
                        continue;
                    }
                    if !plan.rules.contains_key(&candidate) {
                        // Not schedulable (no shell/script) — mirror the local
                        // executor's skip. The rule has no plan entry to read
                        // a declared caption from, so the record's caption is
                        // always None here.
                        let record = JobRecord {
                            selected_backend: None,
                            resources: None,
                            signal: None,
                            rule: candidate.clone(),
                            status: JobStatus::Skipped,
                            enqueued_at: None,
                            started_at: None,
                            finished_at: Some(Utc::now()),
                            exit_code: None,
                            stdout: None,
                            stderr: None,
                            command: None,
                            retries: 0,
                            skip_reason: Some("no shell or script defined".into()),
                            max_rss_mb: None,
                            cpu_seconds: None,
                            caption: None,
                        };
                        records.push(record.clone());
                        done.insert(candidate.clone(), JobStatus::Skipped);
                        // Issue #1655 review: deliver no-shell skips to the
                        // settle hook too, like every other terminal record
                        // (before the event so observers waiting on the event
                        // see the settled state).
                        if let Some(ref mut hook) = opts.on_settle
                            && let Err(e) = hook(record).await
                        {
                            tracing::warn!(
                                rule = %candidate,
                                error = %e,
                                "checkpoint settle hook failed for no-shell skip"
                            );
                        }
                        emit(
                            &mut *events,
                            "SKIPPED",
                            &candidate,
                            None,
                            Some("no shell or script"),
                        );
                        continue;
                    }
                    if gate_active && dispatch_interrupted(driver, *deadline) {
                        break 'dispatch;
                    }
                    let candidate_sr = plan.rules[&candidate].clone();
                    match consult_when_gate(
                        &candidate,
                        &candidate_sr,
                        driver,
                        plan,
                        &*inflight,
                        &mut round_cancel,
                        opts,
                        &mut *records,
                        &mut *done,
                        &mut *blocked,
                        &mut *events,
                        &mut *required_failure,
                    )
                    .await
                    {
                        GateOutcome::Pass => break candidate,
                        GateOutcome::Halt => break 'dispatch,
                        GateOutcome::Terminal => {
                            gate_terminated_this_round += 1;
                            continue;
                        }
                    }
                };
                if gate_active && dispatch_interrupted(driver, *deadline) {
                    break;
                }
                let sr = plan.rules[&name].clone();
                // Array grouping (issue #74 phase 3): batch every READY
                // sibling instance of the same template with an identical
                // directive signature into one scheduler array, chunked
                // at max_array_size. Instance-level records, dependency
                // gates, and resume semantics are unchanged — arrays are
                // transport-level (one submission, element-wise records).
                // The batch never exceeds the remaining submission quota;
                // gated-off siblings free their slot for the next candidate.
                let remaining_quota = driver.config.max_submitted.saturating_sub(inflight.len());
                let mut batch: Vec<(String, ScheduledRule)> = vec![(name.clone(), sr.clone())];
                if !driver.config.no_arrays && remaining_quota > 1 {
                    let sibling_candidates: Vec<(String, ScheduledRule)> = plan
                        .order
                        .iter()
                        .filter(|o| {
                            **o != name
                                && !done.contains_key(*o)
                                && to_run_set.contains(*o)
                                && !inflight.values().any(|f| f.rule == **o)
                                && deps_ok(o, done, to_run_set, plan, blocked)
                                && plan.rules.get(*o).is_some_and(|o_sr| {
                                    o_sr.template == sr.template
                                        && array_key(o_sr) == array_key(&sr)
                                        && same_dependencies(&o_sr.dependencies, &sr.dependencies)
                                })
                        })
                        .map(|o| (o.clone(), plan.rules[o].clone()))
                        .collect();
                    // Every array element carries its own `when` gate: filter
                    // gated-off siblings out before grouping, or a runtime-false
                    // variant rides into the same scheduler array (issue #1627).
                    for (sib_name, sib_sr) in sibling_candidates {
                        if batch.len() >= remaining_quota {
                            break;
                        }
                        if gate_active && dispatch_interrupted(driver, *deadline) {
                            break;
                        }
                        match consult_when_gate(
                            &sib_name,
                            &sib_sr,
                            driver,
                            plan,
                            &*inflight,
                            &mut round_cancel,
                            opts,
                            &mut *records,
                            &mut *done,
                            &mut *blocked,
                            &mut *events,
                            &mut *required_failure,
                        )
                        .await
                        {
                            GateOutcome::Pass => batch.push((sib_name, sib_sr)),
                            GateOutcome::Halt => break 'dispatch,
                            GateOutcome::Terminal => {
                                gate_terminated_this_round += 1;
                            }
                        }
                    }
                }
                // A cancel/deadline that arrived while a gate read files
                // must stop this batch before it starts new scheduler jobs.
                if gate_active && dispatch_interrupted(driver, *deadline) {
                    break;
                }
                // Chunking walks the batch by hand rather than via
                // `slice::chunks`: every array's elements count against
                // the in-flight cap, so the LAST chunk of a batch is cut
                // to the slots that actually remain (issue #136 H5 fixed
                // the per-rule overshoot; a 900-element array under a cap
                // of 50 overshot it just the same).
                let mut offset = 0usize;
                let mut chunk_k = 0usize;
                while offset < batch.len() {
                    if inflight.len() >= driver.config.max_submitted {
                        // The cap binds per SUBMISSION, not per rule —
                        // a multi-chunk batch must not overshoot it
                        // (issue #136 H5).
                        break;
                    }
                    let quota = driver
                        .config
                        .max_submitted
                        .saturating_sub(inflight.len())
                        .max(1);
                    let size = driver.config.max_array_size.max(1).min(quota);
                    let end = (offset + size).min(batch.len());
                    let chunk = &batch[offset..end];
                    offset = end;
                    chunk_k += 1;
                    if chunk.len() > 1 {
                        // Array submission: one script + per-index
                        // command files under a PER-CHUNK job dir —
                        // sibling chunks must never overwrite each
                        // other's cmd files / job.sh while the earlier
                        // array is still pending (issue #136 H3).
                        let job_dir = opts
                            .run_dir
                            .join("jobs")
                            .join(sanitize(&sr.template))
                            .join(format!("chunk-{}", chunk_k));
                        cancel_on_error!(std::fs::create_dir_all(&job_dir).map_err(|e| {
                            OxoFlowError::Config {
                                message: format!("cannot create {}: {e}", job_dir.display()),
                            }
                        }));
                        // Routed sensitive references live in the
                        // per-index command files, not the dispatch
                        // line; cloud array bodies still need the union
                        // so their secret channel can provide every
                        // name (issue #1120 / RB-12).
                        let sensitive_refs: Vec<String> = chunk
                            .iter()
                            .flat_map(|(_, sr)| {
                                crate::executor::process::sensitive_env_refs(
                                    driver.backend.submitted_cmd(sr),
                                )
                            })
                            .collect::<std::collections::BTreeSet<_>>()
                            .into_iter()
                            .collect();
                        // HPC backends: one private env file per chunk,
                        // sourced by every per-index command file. The
                        // scheduler's copy of `job.sh` therefore carries
                        // only references (issue #1120 / RB-12).
                        let env_file = if driver.backend.uses_secret_env_file()
                            && !sensitive_refs.is_empty()
                        {
                            let path = job_dir.join(SENSITIVE_ENV_FILE_NAME);
                            cancel_on_error!(write_sensitive_env_file(
                                &path,
                                sensitive_bindings,
                                &sensitive_refs,
                                chunk[0].1.selected_backend_or_offline(),
                            ));
                            Some(path)
                        } else {
                            None
                        };
                        let env_prefix = env_file
                            .as_deref()
                            .map(|path| format!("{} && ", source_sensitive_env_file(path)));
                        for (i, (_, c_sr)) in chunk.iter().enumerate() {
                            let cmd_path = job_dir.join(format!("cmd.{}.sh", i + 1));
                            // Issue #1388: an image-rendering backend
                            // (Kubernetes) writes the wrapper-free
                            // command — the pod image IS the environment;
                            // every other backend keeps the wrapped text.
                            let submitted = driver.backend.submitted_cmd(c_sr);
                            let mut contents = match env_prefix {
                                Some(ref prefix) => format!("{prefix}{submitted}"),
                                None => submitted.to_string(),
                            };
                            // Issue #1582: each array element's `{log}` parent
                            // is expanded from its own wildcard values, so the
                            // guard must be baked into the per-index command
                            // file.
                            contents = crate::backend::inject_log_parent_mkdir(
                                &contents,
                                &c_sr.rule,
                                &c_sr.wildcard_values,
                            );
                            // [cluster.volume] (issue #1387): the
                            // per-index command files fold
                            // `cd '<submit-host workdir>'`; on a
                            // shared-volume backend the files must cd
                            // onto the in-pod mount instead — the
                            // manifest generator rewrites only its own
                            // rendered dispatch line, never this text.
                            // Rewrite both the authored lexical workdir
                            // and its canonical symlink target (issue
                            // #1637 re-review), with component boundaries.
                            if let Some(pod_dir) = driver.backend.map_workdir_to_pod(&c_sr.workdir)
                            {
                                let host_dir = c_sr.workdir.to_string_lossy();
                                contents = crate::backend::k8s::rewrite_workdir_to_mount_root(
                                    &contents,
                                    host_dir.as_ref(),
                                    &pod_dir,
                                );
                            }
                            cancel_on_error!(
                                write_private(&cmd_path, contents.as_bytes()).map_err(|e| {
                                    OxoFlowError::Config {
                                        message: format!(
                                            "cannot write {}: {e}",
                                            cmd_path.display()
                                        ),
                                    }
                                })
                            );
                        }
                        // The array presents itself under the TEMPLATE
                        // name: naming it after `chunk[0]`'s instance
                        // made squeue/sacct report a job named after one
                        // arbitrary sample. The per-index log paths
                        // follow, so every element shares the template's
                        // log prefix.
                        let mut array_rule = chunk[0].1.rule.clone();
                        array_rule.name = chunk[0].1.template.clone();
                        // The chunk's command files fold
                        // `cd '<workdir>' &&` to the run workdir; the
                        // Kubernetes array manifest must mount that
                        // directory beside the command directory (live
                        // campaign residual: without the mount every
                        // element died on the folded `cd`).
                        let chunk_workdir = chunk[0].1.workdir.to_string_lossy().into_owned();
                        let script = cancel_on_error!(driver.backend.render_array_script(
                            &array_rule,
                            &job_dir.to_string_lossy(),
                            chunk.len(),
                            &sensitive_refs,
                            Some(&chunk_workdir),
                            Some(chunk[0].1.selected_backend_or_offline()),
                        ));
                        let script_path = job_dir.join("job.sh");
                        cancel_on_error!(write_private(&script_path, script.as_bytes()).map_err(
                            |e| {
                                OxoFlowError::Config {
                                    message: format!("cannot write {}: {e}", script_path.display()),
                                }
                            }
                        ));
                        // Issue #1663: one placement decision per array chunk
                        // (all elements share it); the per-element request is
                        // what must fit, the reservation covers every element.
                        let placement = cancel_on_error!(
                            driver
                                .backend
                                .choose_placement(&chunk[0].1.rule, chunk.len())
                                .await
                        );
                        let base_id = match driver
                            .backend
                            .submit_with_placement(&script_path, placement.as_ref())
                            .await
                        {
                            Ok(id) => id,
                            Err(error) => {
                                if let Some(placement) = &placement {
                                    driver.backend.release_placement_all(placement).await;
                                }
                                let error = placement_context_error(error, placement.as_ref());
                                return driver.fail_with_cancel(&*inflight, error).await;
                            }
                        };
                        let submitted_at = Utc::now();
                        // Register accepted elements before any bookkeeping
                        // write. If job.id, index.json, or status.json
                        // fails, fail_with_cancel must still see and
                        // reclaim the scheduler allocation.
                        for (i, (c_name, _)) in chunk.iter().enumerate() {
                            let element_id = driver.backend.array_element_id(&base_id, i + 1);
                            inflight.insert(
                                element_id,
                                InFlight {
                                    rule: c_name.clone(),
                                    selected_backend: chunk[i].1.selected_backend.clone(),
                                    submitted_at,
                                    array_base: Some(base_id.clone()),
                                    env_file: env_file.clone(),
                                    placement: placement.clone(),
                                },
                            );
                        }
                        if let Some(placement) = &placement {
                            emit_fallback_warning(&mut *events, &array_rule.name, placement);
                        }
                        cancel_on_error!(
                            write_private(job_dir.join("job.id").as_path(), base_id.as_bytes())
                                .map_err(|e| {
                                    OxoFlowError::Config {
                                        message: format!(
                                            "cannot write {}: {e}",
                                            job_dir.join("job.id").display()
                                        ),
                                    }
                                })
                        );
                        // index.json: array index → instance name, so the
                        // array stays an implementation detail (issue #74
                        // phase 3 — "an array index is meaningless on its
                        // own"). Accumulated in memory; the file is
                        // rewritten from the full map (issue #136 H3).
                        array_index.insert(
                            base_id.clone(),
                            chunk.iter().map(|(n, _)| n.clone()).collect(),
                        );
                        // The array→instance map is what status/resume
                        // read back — a lost write silently misleads
                        // them, so it fails the run like the sibling
                        // run-dir writes above (issue #136 tier-2
                        // audit; the old `let _ =` swallowed it).
                        if let Some(parent) = index_path.parent() {
                            cancel_on_error!(std::fs::create_dir_all(parent).map_err(|e| {
                                OxoFlowError::Config {
                                    message: format!("cannot create {}: {e}", parent.display()),
                                }
                            }));
                        }
                        let index_json = cancel_on_error!(
                            serde_json::to_string_pretty(&array_index).map_err(|e| {
                                OxoFlowError::Config {
                                    message: format!(
                                        "cannot serialize {}: {e}",
                                        index_path.display()
                                    ),
                                }
                            })
                        );
                        cancel_on_error!(std::fs::write(&index_path, index_json).map_err(|e| {
                            OxoFlowError::Config {
                                message: format!("cannot write {}: {e}", index_path.display()),
                            }
                        }));
                        for (i, (c_name, c_sr)) in chunk.iter().enumerate() {
                            let element_id = driver.backend.array_element_id(&base_id, i + 1);
                            // Per-INSTANCE dirs keep the run directory
                            // greppable (jobs/<instance>/job.sh + job.id)
                            // — the array stays an implementation detail
                            // (issue #74 phase 3). job.sh is a copy of
                            // the array script: it is exactly what ran
                            // for this element.
                            let inst_dir = opts.run_dir.join("jobs").join(sanitize(c_name));
                            cancel_on_error!(std::fs::create_dir_all(&inst_dir).map_err(|e| {
                                OxoFlowError::Config {
                                    message: format!("cannot create {}: {e}", inst_dir.display()),
                                }
                            }));
                            cancel_on_error!(
                                std::fs::copy(&script_path, inst_dir.join("job.sh")).map_err(|e| {
                                    OxoFlowError::Config {
                                        message: format!(
                                            "cannot copy {}: {e}",
                                            inst_dir.join("job.sh").display()
                                        ),
                                    }
                                },)
                            );
                            cancel_on_error!(
                                write_private(
                                    inst_dir.join("job.id").as_path(),
                                    element_id.as_bytes()
                                )
                                .map_err(|e| {
                                    OxoFlowError::Config {
                                        message: format!(
                                            "cannot write {}: {e}",
                                            inst_dir.join("job.id").display()
                                        ),
                                    }
                                },)
                            );
                            cancel_on_error!(write_status_with_placement(
                                &inst_dir,
                                &element_id,
                                &crate::executor::process::mask_sensitive(
                                    driver.backend.submitted_cmd(c_sr),
                                    opts.sensitive_values,
                                ),
                                "PENDING",
                                placement.as_ref(),
                            ));
                            emit_with_placement(
                                &mut *events,
                                "SUBMITTED",
                                c_name,
                                Some(&element_id),
                                None,
                                placement.as_ref(),
                            );
                            if let Some(ref mut hook) = opts.on_submit {
                                let fut = hook(
                                    c_name.clone(),
                                    element_id.clone(),
                                    Some(base_id.clone()),
                                    placement.clone(),
                                );
                                if let Err(e) = fut.await {
                                    tracing::warn!(rule = %c_name, error = %e, "checkpoint submit hook failed");
                                }
                            }
                        }
                        submitted_this_round += chunk.len();
                    } else {
                        let (c_name, c_sr) = &chunk[0];
                        let job_dir = opts.run_dir.join("jobs").join(sanitize(c_name));
                        cancel_on_error!(std::fs::create_dir_all(&job_dir).map_err(|e| {
                            OxoFlowError::Config {
                                message: format!("cannot create {}: {e}", job_dir.display()),
                            }
                        }));
                        // HPC backends: the literal never enters the
                        // scheduler-visible script. A `0o600` env file
                        // beside it carries the routed values and the
                        // command sources it inside the `env -i` shell
                        // (issue #1120 / RB-12).
                        let env_file = {
                            let refs = crate::executor::process::sensitive_env_refs(
                                driver.backend.submitted_cmd(c_sr),
                            );
                            if driver.backend.uses_secret_env_file() && !refs.is_empty() {
                                let path = job_dir.join(SENSITIVE_ENV_FILE_NAME);
                                cancel_on_error!(write_sensitive_env_file(
                                    &path,
                                    sensitive_bindings,
                                    &refs,
                                    c_sr.selected_backend_or_offline(),
                                ));
                                Some(path)
                            } else {
                                None
                            }
                        };
                        let mut rendered = c_sr.clone();
                        if let Some(ref path) = env_file {
                            rendered.shell_cmd = format!(
                                "{} && {}",
                                source_sensitive_env_file(path),
                                rendered.shell_cmd
                            );
                        }
                        let script = cancel_on_error!(driver.backend.render_script(&rendered));
                        let script_path = job_dir.join("job.sh");
                        cancel_on_error!(write_private(&script_path, script.as_bytes()).map_err(
                            |e| {
                                OxoFlowError::Config {
                                    message: format!("cannot write {}: {e}", script_path.display()),
                                }
                            }
                        ));
                        let placement =
                            cancel_on_error!(driver.backend.choose_placement(&c_sr.rule, 1).await);
                        let job_id = match driver
                            .backend
                            .submit_with_placement(&script_path, placement.as_ref())
                            .await
                        {
                            Ok(id) => id,
                            Err(error) => {
                                if let Some(placement) = &placement {
                                    driver.backend.release_placement_all(placement).await;
                                }
                                let error = placement_context_error(error, placement.as_ref());
                                return driver.fail_with_cancel(&*inflight, error).await;
                            }
                        };
                        inflight.insert(
                            job_id.clone(),
                            InFlight {
                                rule: c_name.clone(),
                                selected_backend: c_sr.selected_backend.clone(),
                                submitted_at: Utc::now(),
                                array_base: None,
                                env_file,
                                placement: placement.clone(),
                            },
                        );
                        cancel_on_error!(
                            write_private(job_dir.join("job.id").as_path(), job_id.as_bytes())
                                .map_err(|e| {
                                    OxoFlowError::Config {
                                        message: format!("cannot write {}: {e}", job_dir.display()),
                                    }
                                })
                        );
                        cancel_on_error!(write_status_with_placement(
                            &job_dir,
                            &job_id,
                            &crate::executor::process::mask_sensitive(
                                driver.backend.submitted_cmd(c_sr),
                                opts.sensitive_values,
                            ),
                            "PENDING",
                            placement.as_ref(),
                        ));
                        submitted_this_round += 1;
                        if let Some(placement) = &placement {
                            emit_fallback_warning(&mut *events, c_name, placement);
                        }
                        emit_with_placement(
                            &mut *events,
                            "SUBMITTED",
                            c_name,
                            Some(&job_id),
                            None,
                            placement.as_ref(),
                        );
                        if let Some(ref mut hook) = opts.on_submit {
                            let fut = hook(c_name.clone(), job_id.clone(), None, placement.clone());
                            if let Err(e) = fut.await {
                                tracing::warn!(rule = %c_name, error = %e, "checkpoint submit hook failed");
                            }
                        }
                    }
                }
            }
            // Ready rules the cap kept out of this wave age for priority
            // fairness (issue #134). Submitted and gate-terminal rules are
            // no longer pending, so only the passed-over tail is aged.
            for name in &ordered {
                if !done.contains_key(name) && !inflight.values().any(|f| f.rule == *name) {
                    *waited_rounds.entry(name.clone()).or_insert(0) += 1;
                }
            }
        }

        Ok(submitted_this_round + gate_terminated_this_round)
    }
}

/// Outcome of consulting the dispatch-time `when` gate for one rule.
enum GateOutcome {
    /// The gate passed: submit the rule.
    Pass,
    /// A terminal decision was recorded; dispatch may continue.
    Terminal,
    /// A required failure/cancellation was recorded and latched fail-fast
    /// dispatch halt: the caller halts the current wave/batch immediately.
    Halt,
}

/// Evaluate the dispatch-time `when` gate for one rule and record a terminal
/// decision when the gate is not `Run`. A terminal decision is recorded with
/// the same `JobRecord`/settle-hook/events path as a settled job so checkpoint
/// folding and dependents behave identically to the local executor.
///
/// A required `Failed`/`Cancelled` decision with `keep_going = false` mirrors
/// the settled required-failure path (issue #1634): in-flight jobs are
/// cancelled and attributed through `handle_required_rule_failure` BEFORE the
/// settle hook runs (so checkpoint/user-hook latency cannot delay
/// cancellation), the shared `RequiredFailure` latch stops all further
/// dispatch, and the caller halts the current wave/batch (an array sibling
/// failure never submits the array).
#[allow(clippy::too_many_arguments)]
async fn consult_when_gate(
    name: &str,
    sr: &ScheduledRule,
    driver: &BackendDriver,
    plan: &ScheduledPlan,
    inflight: &HashMap<String, InFlight>,
    round_cancel: &mut RoundCancelContext,
    opts: &mut DriverOptions<'_>,
    records: &mut Vec<JobRecord>,
    done: &mut HashMap<String, JobStatus>,
    blocked: &mut HashSet<String>,
    events: &mut std::fs::File,
    required_failure: &mut Option<RequiredFailure>,
) -> GateOutcome {
    let decision = match opts.when_gate.as_mut() {
        Some(gate) => gate(sr).await,
        None => WhenGateDecision::Run,
    };
    match decision {
        WhenGateDecision::Run => GateOutcome::Pass,
        WhenGateDecision::Skip(reason) => {
            record_terminal_gate_record(
                name,
                sr,
                JobStatus::Skipped,
                Some(reason),
                None,
                None,
                records,
                done,
                events,
                &mut opts.on_settle,
            )
            .await;
            GateOutcome::Terminal
        }
        WhenGateDecision::Failed { exit_code, stderr } => {
            let halt = sr.rule.required && !driver.config.keep_going;
            if halt {
                // Latch #1634's RequiredFailure and cancel the in-flight wave
                // with confirmed-cancel attribution BEFORE the settle hook
                // (mirrors the backend Failed settle arm).
                handle_required_rule_failure(
                    driver,
                    plan,
                    inflight,
                    name,
                    "-",
                    None,
                    exit_code,
                    round_cancel,
                    required_failure,
                )
                .await;
            }
            record_terminal_gate_record(
                name,
                sr,
                JobStatus::Failed,
                None,
                exit_code,
                Some(stderr),
                records,
                done,
                events,
                &mut opts.on_settle,
            )
            .await;
            if halt {
                GateOutcome::Halt
            } else {
                GateOutcome::Terminal
            }
        }
        WhenGateDecision::Cancelled(reason) => {
            let halt = sr.rule.required && !driver.config.keep_going;
            if halt {
                // Required cancellation is fail-fast (local semantics):
                // latch RequiredFailure and cancel the in-flight wave before
                // the settle hook; a cancelled gate has no exit code.
                handle_required_rule_failure(
                    driver,
                    plan,
                    inflight,
                    name,
                    "-",
                    None,
                    None,
                    round_cancel,
                    required_failure,
                )
                .await;
            }
            // A cancelled rule never releases its dependents (`deps_ok` admits
            // only Success/Skipped); marking it blocked makes the propagation
            // round skip them explicitly instead of stranding them silently.
            blocked.insert(name.to_string());
            record_terminal_gate_record(
                name,
                sr,
                JobStatus::Cancelled,
                Some(reason),
                None,
                None,
                records,
                done,
                events,
                &mut opts.on_settle,
            )
            .await;
            if halt {
                GateOutcome::Halt
            } else {
                GateOutcome::Terminal
            }
        }
    }
}

/// Record a non-submitted terminal `when`-gate outcome (issue #1627): write
/// the `JobRecord`, emit the matching event line, persist it through the
/// settle hook, and update `done` so dependents see the verdict.
#[allow(clippy::too_many_arguments)]
async fn record_terminal_gate_record(
    name: &str,
    sr: &ScheduledRule,
    status: JobStatus,
    skip_reason: Option<String>,
    exit_code: Option<i32>,
    stderr: Option<String>,
    records: &mut Vec<JobRecord>,
    done: &mut HashMap<String, JobStatus>,
    events: &mut std::fs::File,
    on_settle: &mut Option<SettleHook<'_>>,
) {
    let record = JobRecord {
        selected_backend: sr.selected_backend.clone(),
        resources: None,
        signal: None,
        rule: name.to_string(),
        status,
        enqueued_at: None,
        started_at: None,
        finished_at: Some(Utc::now()),
        exit_code,
        stdout: None,
        stderr,
        command: None,
        retries: 0,
        skip_reason,
        max_rss_mb: None,
        cpu_seconds: None,
        caption: crate::executor::process::rule_report_caption(&sr.rule, &sr.workdir),
    };
    emit(
        events,
        record_t(&status),
        name,
        None,
        record.skip_reason.as_deref().or(record.stderr.as_deref()),
    );
    done.insert(name.to_string(), status);
    if let Some(hook) = on_settle.as_mut()
        && let Err(e) = hook(record.clone()).await
    {
        tracing::warn!(rule = %name, error = %e, "when-gate settle hook failed");
    }
    records.push(record);
}

/// Whether dispatch must stop evaluating more gates: an interrupt was
/// requested or the poll deadline passed. Checked around gate batches so a
/// slow runtime-file evaluation cannot keep the round from servicing
/// cancellation or the deadline (issue #1627 review).
fn dispatch_interrupted(driver: &BackendDriver, deadline: Option<std::time::Instant>) -> bool {
    let cancelled = driver
        .config
        .cancel
        .as_ref()
        .is_some_and(|rx| rx.borrow().is_some());
    cancelled || deadline.is_some_and(|d| std::time::Instant::now() > d)
}

/// Attach the chosen partition/node to a submission error (issue #1663):
/// scheduler errors such as an account/partition association failure must
/// name where the job was routed.
fn placement_context_error(
    error: OxoFlowError,
    placement: Option<&PlacementDecision>,
) -> OxoFlowError {
    let Some(decision) = placement else {
        return error;
    };
    let context = decision.error_context();
    match error {
        OxoFlowError::Config { message } if message.contains(&context) => {
            OxoFlowError::Config { message }
        }
        OxoFlowError::Config { message } => OxoFlowError::Config {
            message: format!("{message}; {context}"),
        },
        other => OxoFlowError::Config {
            message: format!("{other}; {context}"),
        },
    }
}

/// Emit one `PLACEMENT_FALLBACK` event + warning log when a policy fell
/// back (probe failure or no eligible node).
fn emit_fallback_warning(events: &mut std::fs::File, rule: &str, placement: &PlacementDecision) {
    let Some(reason) = &placement.fallback_reason else {
        return;
    };
    tracing::warn!(
        rule = %rule,
        source = %placement.source,
        partition = %placement.partition,
        reason = %reason,
        "placement fell back instead of choosing a node"
    );
    emit_with_placement(
        events,
        "PLACEMENT_FALLBACK",
        rule,
        None,
        Some(reason),
        Some(placement),
    );
}
