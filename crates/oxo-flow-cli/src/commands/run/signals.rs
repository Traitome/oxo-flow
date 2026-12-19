//! Interrupt/termination plumbing: InterruptSignal, wait_for_termination_signal, terminate_on_signal teardown, reclaim_rule_outputs (#948 P2-5).

use super::*;

/// A termination signal `run` handles (audit C14), with the shell exit
/// convention `128 + signum`: SIGINT → 130, SIGTERM → 143, SIGHUP → 129.
#[derive(Debug, Clone, Copy)]
pub struct InterruptSignal {
    /// Signal name, for the operator-facing message.
    pub name: &'static str,
    /// Raw signal number.
    pub signum: i32,
}

impl InterruptSignal {
    /// Process exit status for a run stopped by this signal.
    pub fn exit_code(&self) -> i32 {
        128 + self.signum
    }
}

/// Resolve when a termination signal arrives (audit C14). Installs handlers
/// for SIGINT, SIGTERM, and SIGHUP; `None` where they cannot be installed.
pub(crate) async fn wait_for_termination_signal() -> Option<InterruptSignal> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigint = signal(SignalKind::interrupt()).ok()?;
        let mut sigterm = signal(SignalKind::terminate()).ok()?;
        let mut sighup = signal(SignalKind::hangup()).ok()?;
        tokio::select! {
            _ = sigint.recv() => Some(InterruptSignal { name: "SIGINT", signum: 2 }),
            _ = sigterm.recv() => Some(InterruptSignal { name: "SIGTERM", signum: 15 }),
            _ = sighup.recv() => Some(InterruptSignal { name: "SIGHUP", signum: 1 }),
        }
    }
    #[cfg(not(unix))]
    {
        tokio::signal::ctrl_c().await.ok()?;
        Some(InterruptSignal {
            name: "SIGINT",
            signum: 2,
        })
    }
}

/// Live scheduler counters threaded into the interrupt teardown so the
/// terminal summary and hooks report the run's actual records instead of
/// zeros (issue #1655).
pub(crate) struct InterruptCounts<'a> {
    pub(crate) success_count: &'a Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) fail_count: &'a Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) non_required_fail_count: &'a Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) skipped_count: &'a Arc<std::sync::atomic::AtomicUsize>,
    pub(crate) failures: &'a Arc<Mutex<Vec<(String, String)>>>,
    pub(crate) blocked: &'a Arc<Mutex<Vec<(String, String)>>>,
}

/// Tear the run down on a termination signal (audit C14): signal every
/// in-flight rule's process tree (the default disposition would orphan them
/// with PPID 1), record the interrupted rules in the checkpoint, persist it,
/// emit the terminal summary/hook/webhook with the real counts, and exit
/// `128 + signum`. Never returns.
#[allow(clippy::too_many_arguments)] // the teardown needs the full teardown context
pub(crate) async fn terminate_on_signal(
    signal: InterruptSignal,
    executor: &LocalExecutor,
    join_set: &mut tokio::task::JoinSet<(
        String,
        oxo_flow_core::executor::JobStatus,
        oxo_flow_core::executor::JobRecord,
    )>,
    in_flight: impl Iterator<Item = &String>,
    checkpoint: &Arc<Mutex<CheckpointState>>,
    checkpoint_path: &Path,
    // #540: `std::process::exit` bypassed the RunJsonSummary Drop backstop
    // AND skipped the terminal webhook — --json consumers got zero bytes
    // and webhook subscribers never saw the run end. Emit both here.
    json_summary: &mut RunJsonSummary,
    config: &WorkflowConfig,
    workdir: &Path,
    tmp_dir: Option<&Path>,
    run_log: &SharedRunLog,
    counts: InterruptCounts<'_>,
) -> ! {
    eprintln!(
        "\n{} {} received — stopping in-flight rules and saving the checkpoint",
        "Interrupted:".yellow().bold(),
        signal.name
    );
    // Same teardown as the first-failure abort (issue #131): release queued
    // resource waiters, then signal each live child's whole subtree.
    executor.clear_resource_waiters().await;
    // Blocking-pool sweep + a post-abort_all second pass — same shape and
    // rationale as the first-failure abort (#524).
    let snapshot = executor.active_pids();
    let had_live_child = !snapshot.is_empty();
    tokio::task::spawn_blocking(move || {
        for (rule, pid) in snapshot {
            if let Err(e) = oxo_flow_core::executor::timeout::kill_process_tree(pid) {
                tracing::warn!(rule = %rule, pid, error = %e, "failed to signal in-flight rule on {}", signal.name);
            }
        }
    })
    .await
    .ok();
    join_set.abort_all();
    let late = executor.active_pids();
    let had_late_child = !late.is_empty();
    if had_late_child {
        tokio::task::spawn_blocking(move || {
            for (rule, pid) in late {
                if let Err(e) = oxo_flow_core::executor::timeout::kill_process_tree(pid) {
                    tracing::warn!(rule = %rule, pid, error = %e, "failed to signal late-spawned rule on {}", signal.name);
                }
            }
        })
        .await
        .ok();
    }

    // Deterministic order for the persisted interrupted records and the
    // failure listing (HashMap iteration order is process-random).
    let mut in_flight: Vec<String> = in_flight.cloned().collect();
    in_flight.sort();
    in_flight.dedup();
    let mut interrupted_rules: Vec<String> = Vec::new();
    let mut ck = checkpoint.lock().await;
    for rule in &in_flight {
        // A task whose result landed while the signal teardown was killing
        // its child already recorded its terminal verdict and counted it in
        // the live atomics (the completion race the `biased` select above
        // narrows but cannot close once a kill wakes the waiter). Never
        // overwrite or double-count that settled rule: a rule whose only
        // `skipped_attempts` entry is the preserved-work marker from an
        // earlier invocation was not settled this pass; any terminal record
        // or current-pass skip marker proves it was.
        let preserved = ck.skipped_attempts.get(rule).map(String::as_str)
            == Some(oxo_flow_core::executor::checkpoint::PRESERVED_ATTEMPT_REASON);
        let settled_this_pass = !preserved
            && (ck.is_completed(rule)
                || ck.failed_rules.contains(rule)
                || ck.skipped_attempts.contains_key(rule));
        if settled_this_pass {
            // The task recorded its failure while the signal teardown was
            // killing its child; keep the documented interrupt evidence on
            // that record without rewriting its counts. Narrow the patch to
            // current-pass failure evidence: a current-pass skip marker on a
            // historically failed rule_runs record must not relabel history.
            let failed_this_pass =
                ck.failed_rules.contains(rule) && !ck.skipped_attempts.contains_key(rule);
            if failed_this_pass
                && let Some(entry) = ck.rule_runs.get_mut(rule)
                && entry.status.as_deref() == Some("failed")
                && entry.exit_code.is_none()
                && entry.signal.is_some()
            {
                entry.skip_reason = Some(
                    oxo_flow_core::executor::process::interrupted_skip_reason(signal.name),
                );
                ck.mark_dirty();
            }
            continue;
        }
        // #525: the engine killed this rule — record the signal evidence,
        // never a fabricated exit code. `exit_code: Some(130)` read as a
        // real process exit in rule_runs/reports (the exact inverse of the
        // #498 evidence model, and undemotable).
        let record = oxo_flow_core::executor::JobRecord {
            selected_backend: crate::commands::env_prefer::selected_backend_for_rule(config, rule),
            resources: None,
            signal: Some(15), // SIGTERM — what kill_process_tree sends first
            rule: rule.clone(),
            status: oxo_flow_core::executor::JobStatus::Failed,
            enqueued_at: None,
            started_at: None,
            finished_at: Some(chrono::Utc::now()),
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: Some(oxo_flow_core::executor::process::interrupted_skip_reason(
                signal.name,
            )),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        };
        // The interrupt record carries no captured streams, so no sidecar
        // can exist for it: inline-only keeps this path sidecar-free
        // without deriving the run workdir from a caller-chosen
        // checkpoint path.
        ck.record_run(
            &record,
            &oxo_flow_core::executor::TailCapture::inline_only(),
        );
        ck.mark_failed(rule);
        interrupted_rules.push(rule.clone());
    }
    // A task in flight is not necessarily a child process: a content-cache
    // restore succeeds without spawning one, and a pre-spawn failure never
    // executes. Attribute this host only when a child was actually spawned
    // or was still live when the signal arrived (issue #1562).
    if executor.executions_started() > 0 || had_live_child || had_late_child {
        record_executing_host(&mut ck);
    }
    if let Err(e) = ck.save_to_file(checkpoint_path) {
        tracing::warn!(error = %e, "failed to save checkpoint after interruption");
    }
    drop(ck);

    // Issue #1655: the interrupt emits real counts, not RunCounts::default().
    // The live counters already cover every rule that settled before the
    // signal; each in-flight rule this pass had to interrupt was just
    // persisted as a Failed record, so count it in its required/non-required
    // failure bucket and list the interruption in the failure summary.
    for rule in &interrupted_rules {
        if rule_required(config, rule) {
            counts
                .fail_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        } else {
            counts
                .non_required_fail_count
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        counts.failures.lock().await.push((
            rule.clone(),
            oxo_flow_core::executor::process::interrupted_skip_reason(signal.name),
        ));
    }
    let run_counts = RunCounts {
        succeeded: counts
            .success_count
            .load(std::sync::atomic::Ordering::Relaxed),
        skipped: counts
            .skipped_count
            .load(std::sync::atomic::Ordering::Relaxed),
        failed: counts.fail_count.load(std::sync::atomic::Ordering::Relaxed),
        non_required_failed: counts
            .non_required_fail_count
            .load(std::sync::atomic::Ordering::Relaxed),
        blocked: counts.blocked.lock().await.len(),
    };
    let failures = counts.failures.lock().await.clone();
    let blocked = counts.blocked.lock().await.clone();
    if !failures.is_empty() || !blocked.is_empty() {
        narrate_failure_summary(&failures, &blocked, &config.module_rules, run_log);
    }
    eprintln!("\n{} {}", "Done:".bold(), human_counts_body(&run_counts));
    json_summary.emit("failed", &run_counts, vec![]);
    // An interrupted run fires `on_error` even when every interrupted rule
    // was `required = false` (matching the cluster path, issue #1599).
    crate::commands::run::hooks::run_terminal_hook(
        config,
        workdir,
        tmp_dir,
        run_counts.succeeded,
        run_counts.failed.max(1),
        run_counts.skipped,
    )
    .await;
    notify_webhook(
        config,
        oxo_flow_core::webhook::WebhookEvent::WorkflowFailed,
        Some((run_counts.succeeded, run_counts.failed, run_counts.skipped)),
    )
    .await;
    // `std::process::exit` skips Drop, so the background pid file would
    // otherwise outlive the child (issue #1078 M2).
    crate::background::remove_pid_file_from_env();
    std::process::exit(signal.exit_code());
}

/// #843: reclaim one candidate's outputs mid-run — the runtime counterpart
/// of the post-run temporary-cleanup sweep. Same persist-before-unlink audit
/// rule (issue #315 F2): tombstone + checksum migration are persisted first,
/// and the unlink is skipped when persistence fails, so a crash can never
/// leave an output gone-but-not-tombstoned. Returns the number of unlinked
/// paths so the caller can narrate reclaimed bytes.
pub(crate) async fn reclaim_rule_outputs(
    candidate: &oxo_flow_core::scheduler::ReclaimCandidate,
    workdir: &std::path::Path,
    checkpoint: &Arc<Mutex<CheckpointState>>,
    checkpoint_path: &Path,
    run_log: &SharedRunLog,
) -> anyhow::Result<usize> {
    let mut paths = Vec::new();
    {
        let mut ck = checkpoint.lock().await;
        for path in &candidate.paths {
            let resolved = workdir.join(path);
            if !resolved.exists() {
                continue;
            }
            if let Some(sha) = ck.checksums.remove(path) {
                ck.record_cleaned_checksum(path, sha);
            }
            paths.push(path.clone());
        }
        if paths.is_empty() {
            return Ok(0);
        }
        ck.tombstones.insert(candidate.rule.clone(), paths.clone());
        // Issue #1426: the reclaimed outputs are about to disappear, so their
        // manifest entries must go with them — a later strict resume must not
        // verify reuse against files the engine deleted by design.
        let previous_manifest = ck.output_manifests.get(&candidate.rule).cloned();
        ck.clear_output_manifest_paths(&candidate.rule, &paths);
        if let Err(e) = ck.save_to_file_async(checkpoint_path).await {
            // Roll back the in-memory migration; the outputs stay on disk.
            ck.tombstones.remove(&candidate.rule);
            match previous_manifest {
                Some(manifest) => {
                    ck.output_manifests.insert(candidate.rule.clone(), manifest);
                }
                None => {
                    ck.output_manifests.remove(&candidate.rule);
                }
            }
            for path in &paths {
                if let Some(sha) = ck.cleaned_checksums.remove(path) {
                    ck.checksums.insert(path.clone(), sha);
                }
            }
            return Err(anyhow::anyhow!(
                "persisting tombstone failed: {e} — outputs kept"
            ));
        }
    }
    let mut unlinked = 0usize;
    for path in &paths {
        let resolved = workdir.join(path);
        // Symlink-aware classification (review): `is_dir` follows links, so
        // a symlinked output directory would hit remove_dir_all's
        // not-a-directory failure. A symlink is always unlinked as the link
        // itself — never the bytes it points at.
        let ok = match std::fs::symlink_metadata(&resolved) {
            Ok(md) if md.file_type().is_symlink() => std::fs::remove_file(&resolved).is_ok(),
            Ok(md) if md.is_dir() => std::fs::remove_dir_all(&resolved).is_ok(),
            Ok(_) => std::fs::remove_file(&resolved).is_ok(),
            Err(_) => false,
        };
        if ok {
            unlinked += 1;
        } else {
            diagnostic_narrate(
                format_args!(
                    "  {} reclaim unlink failed for '{}' path '{path}'",
                    "!".yellow(),
                    candidate.rule
                ),
                Some(run_log),
            );
        }
    }
    diagnostic_narrate(
        format_args!(
            "  {} reclaimed temporary outputs of '{}' ({}) — regenerated on demand via cascade-up",
            "⊘".dimmed(),
            candidate.rule,
            oxo_flow_core::plural(unlinked, "file", "files")
        ),
        Some(run_log),
    );
    Ok(unlinked)
}
