//! Submission phase: dispatch a wave of ready rules.
//!
//! Ready rules are ordered by effective priority, grouped into scheduler
//! arrays when the backend supports them, rendered into private job
//! scripts, and recorded as in flight. Every bookkeeping failure cancels the
//! accepted jobs and ends the run: a job the driver already submitted must
//! never be left running after the driver returns.

use super::{
    BackendDriver, InFlight, RunState, SettleHook, array_key, deps_ok, emit, same_dependencies,
    sanitize, write_status,
};
use crate::backend::{
    SENSITIVE_ENV_FILE_NAME, ScheduledPlan, ScheduledRule, source_sensitive_env_file,
    write_private, write_sensitive_env_file,
};
use crate::error::{OxoFlowError, Result};
use crate::executor::{JobRecord, JobStatus};
use chrono::Utc;
use std::collections::{HashMap, HashSet};

impl RunState<'_, '_> {
    /// Phase 2 of a round: submit a wave of ready rules up to the in-flight
    /// cap, ordered by effective priority (aging, issue #134); the tail
    /// passed over this round ages +1.
    ///
    /// Returns the number of rules that made progress this round — accepted
    /// submissions plus runtime `when`-gate skips (issue #1627) — so the
    /// round-end stall guard does not mistake a gate-only round for a stall.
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
        let mut when_skipped_this_round = 0usize;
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
            let available = driver.config.max_submitted.saturating_sub(inflight.len());
            // Dispatch-time `when` gate (issue #1627): evaluate each ready
            // rule only when it is about to claim a submission slot, after
            // its dependencies settled. A runtime-false gate becomes a
            // Skipped record and frees the slot for the next ready rule, so
            // mutually exclusive variants whose gates deferred at plan time
            // cannot both be submitted and race on shared outputs.
            let mut to_submit: Vec<String> = Vec::with_capacity(available.min(ordered.len()));
            let mut gate_passed: HashSet<String> = HashSet::new();
            let mut idx = 0usize;
            while idx < ordered.len() && to_submit.len() < available {
                let name = ordered[idx].clone();
                idx += 1;
                if !to_run_set.contains(&name)
                    || done.contains_key(&name)
                    || inflight.values().any(|f| f.rule == name)
                    || !deps_ok(&name, done, to_run_set, plan, blocked)
                {
                    continue;
                }
                let gate_decision = match (opts.when_gate.as_mut(), plan.rules.get(&name)) {
                    (Some(gate), Some(sr)) => gate(sr).await,
                    _ => None,
                };
                if let Some(reason) = gate_decision {
                    mark_when_gated_off(
                        &name,
                        plan,
                        &mut *records,
                        &mut *done,
                        &mut *events,
                        &mut opts.on_settle,
                        reason,
                    )
                    .await;
                    when_skipped_this_round += 1;
                    continue;
                }
                gate_passed.insert(name.clone());
                to_submit.push(name);
            }
            for name in ordered.iter().skip(idx) {
                *waited_rounds.entry(name.clone()).or_insert(0) += 1;
            }
            for name in to_submit {
                if inflight.len() >= driver.config.max_submitted {
                    break;
                }
                if !to_run_set.contains(&name)
                    || done.contains_key(&name)
                    || inflight.values().any(|f| f.rule == name)
                    || !deps_ok(&name, done, to_run_set, plan, blocked)
                {
                    continue;
                }
                if !plan.rules.contains_key(&name) {
                    // Not schedulable (no shell/script) — mirror the local
                    // executor's skip. The rule has no plan entry to read
                    // a declared caption from, so the record's caption is
                    // always None here.
                    records.push(JobRecord {
                        selected_backend: None,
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
                        skip_reason: Some("no shell or script defined".into()),
                        max_rss_mb: None,
                        cpu_seconds: None,
                        caption: None,
                    });
                    done.insert(name.clone(), JobStatus::Skipped);
                    emit(
                        &mut *events,
                        "SKIPPED",
                        &name,
                        None,
                        Some("no shell or script"),
                    );
                    continue;
                }
                let sr = plan.rules[&name].clone();
                // Array grouping (issue #74 phase 3): batch every READY
                // sibling instance of the same template with an identical
                // directive signature into one scheduler array, chunked
                // at max_array_size. Instance-level records, dependency
                // gates, and resume semantics are unchanged — arrays are
                // transport-level (one submission, element-wise records).
                let sibling_candidates: Vec<(String, ScheduledRule)> = if driver.config.no_arrays {
                    vec![]
                } else {
                    plan.order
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
                        .collect()
                };
                // Every array element carries its own `when` gate: filter
                // gated-off siblings out before grouping, or a runtime-false
                // variant rides into the same scheduler array (issue #1627).
                let mut siblings: Vec<(String, ScheduledRule)> = Vec::new();
                for (sib_name, sib_sr) in sibling_candidates {
                    let sib_gate = if gate_passed.contains(&sib_name) {
                        None
                    } else if let Some(gate) = opts.when_gate.as_mut() {
                        gate(&sib_sr).await
                    } else {
                        None
                    };
                    if let Some(reason) = sib_gate {
                        mark_when_gated_off(
                            &sib_name,
                            plan,
                            &mut *records,
                            &mut *done,
                            &mut *events,
                            &mut opts.on_settle,
                            reason,
                        )
                        .await;
                        when_skipped_this_round += 1;
                        continue;
                    }
                    gate_passed.insert(sib_name.clone());
                    siblings.push((sib_name, sib_sr));
                }
                let mut batch: Vec<(String, ScheduledRule)> = vec![(name.clone(), sr.clone())];
                batch.extend(siblings);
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
                        let base_id = cancel_on_error!(driver.backend.submit(&script_path).await);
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
                                },
                            );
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
                            cancel_on_error!(write_status(
                                &inst_dir,
                                &element_id,
                                &crate::executor::process::mask_sensitive(
                                    driver.backend.submitted_cmd(c_sr),
                                    opts.sensitive_values,
                                ),
                                "PENDING",
                            ));
                            emit(&mut *events, "SUBMITTED", c_name, Some(&element_id), None);
                            if let Some(ref mut hook) = opts.on_submit {
                                let fut =
                                    hook(c_name.clone(), element_id.clone(), Some(base_id.clone()));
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
                        let job_id = cancel_on_error!(driver.backend.submit(&script_path).await);
                        inflight.insert(
                            job_id.clone(),
                            InFlight {
                                rule: c_name.clone(),
                                selected_backend: c_sr.selected_backend.clone(),
                                submitted_at: Utc::now(),
                                array_base: None,
                                env_file,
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
                        cancel_on_error!(write_status(
                            &job_dir,
                            &job_id,
                            &crate::executor::process::mask_sensitive(
                                driver.backend.submitted_cmd(c_sr),
                                opts.sensitive_values,
                            ),
                            "PENDING",
                        ));
                        submitted_this_round += 1;
                        emit(&mut *events, "SUBMITTED", c_name, Some(&job_id), None);
                        if let Some(ref mut hook) = opts.on_submit {
                            let fut = hook(c_name.clone(), job_id.clone(), None);
                            if let Err(e) = fut.await {
                                tracing::warn!(rule = %c_name, error = %e, "checkpoint submit hook failed");
                            }
                        }
                    }
                }
            }
        }

        Ok(submitted_this_round + when_skipped_this_round)
    }
}

/// Record a rule whose runtime `when` gate evaluated false at dispatch
/// (issue #1627): a `Skipped` record with the shared when-false reason, an
/// `events.jsonl` SKIPPED line, and — through the settle hook — checkpoint
/// persistence. Like the local executor's when-false skip, this is not a
/// failure and does not block dependents.
async fn mark_when_gated_off(
    name: &str,
    plan: &ScheduledPlan,
    records: &mut Vec<JobRecord>,
    done: &mut HashMap<String, JobStatus>,
    events: &mut std::fs::File,
    on_settle: &mut Option<SettleHook<'_>>,
    reason: String,
) {
    let sr = plan.rules.get(name);
    let record = JobRecord {
        selected_backend: sr.and_then(|s| s.selected_backend.clone()),
        resources: None,
        signal: None,
        rule: name.to_string(),
        status: JobStatus::Skipped,
        enqueued_at: None,
        started_at: None,
        finished_at: Some(Utc::now()),
        exit_code: None,
        stdout: None,
        stderr: None,
        command: None,
        retries: 0,
        skip_reason: Some(reason.clone()),
        max_rss_mb: None,
        cpu_seconds: None,
        caption: sr
            .and_then(|s| crate::executor::process::rule_report_caption(&s.rule, &s.workdir)),
    };
    emit(events, "SKIPPED", name, None, Some(&reason));
    done.insert(name.to_string(), JobStatus::Skipped);
    if let Some(hook) = on_settle
        && let Err(e) = hook(record.clone()).await
    {
        tracing::warn!(rule = %name, error = %e, "when-skip settle hook failed");
    }
    records.push(record);
}
