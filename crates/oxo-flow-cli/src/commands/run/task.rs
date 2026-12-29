//! Scheduled task execution: executes a single rule within the scheduler worker pool,
//! records execution metrics, manages input/output manifests and provenance checksums,
//! and updates checkpoint state.

use super::*;
use colored::Colorize;
use oxo_flow_core::executor::{JobRecord, JobStatus, LocalExecutor, TailCapture};
use oxo_flow_core::rule::Rule;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use tokio::sync::Mutex;

/// Render a BenchmarkRecord as JSON for the rule's declared benchmark file.
pub(crate) fn render_benchmark_json(
    b: &oxo_flow_core::executor::checkpoint::BenchmarkRecord,
) -> String {
    serde_json::json!({
        "rule": b.rule,
        "wall_time_secs": b.wall_time_secs,
        "max_memory_mb": b.max_memory_mb,
        "memory_limit_mb": b.memory_limit_mb,
        "cpu_seconds": b.cpu_seconds,
        "retries": b.retries,
    })
    .to_string()
}

/// Shared execution context threaded to each scheduled rule task.
pub(crate) struct TaskContext {
    pub executor: Arc<LocalExecutor>,
    pub checkpoint: Arc<Mutex<CheckpointState>>,
    pub workdir_actual: Arc<PathBuf>,
    pub task_run_log: SharedRunLog,
    pub sensitive_values: Vec<String>,
    pub failures: Arc<Mutex<Vec<(String, String)>>>,
    pub failed_rules_set: Arc<Mutex<HashSet<String>>>,
    /// Rules skipped for absent optional inputs (or transitively blocked by
    /// one) mapped to the start of the skip chain — the optional producer
    /// whose missing inputs caused the rule to produce nothing. The value is
    /// the rule's own name for a producer skipped with reason
    /// `"optional inputs missing"`, and the originating optional producer
    /// for a blocked dependent.
    pub skipped_no_output: Arc<Mutex<HashMap<String, String>>>,
    pub success_count: Arc<AtomicUsize>,
    pub fail_count: Arc<AtomicUsize>,
    pub non_required_fail_count: Arc<AtomicUsize>,
    pub skipped_count: Arc<AtomicUsize>,
    pub provenance_recorded: Arc<AtomicUsize>,
    pub provenance: bool,
    pub is_tty: bool,
    pub semaphore: Arc<tokio::sync::Semaphore>,
    /// Post-child bookkeeping limiter (issue #1520 OPT-03 stage 1): the -j
    /// permit is released when the child exits, so the post-run manifest /
    /// checkpoint work of one rule must not consume another rule's dispatch
    /// slot — but it is still bounded, independently of -j, so hashing
    /// concurrency cannot multiply past the run's own width.
    pub bookkeeping: Arc<tokio::sync::Semaphore>,
    /// Rules whose CHILD process has exited (or never spawned) but whose task
    /// is still bookkeeping. The run loop drains this each round into
    /// `SchedulerState::mark_child_exited`, freeing the -j dispatch slot at
    /// child exit instead of at task return. Status stays `Running` (the
    /// terminal verdict still lands through `sched.mark_completed` after the
    /// task returns), so dependents are never admitted early — the
    /// crash-ordering invariant is unchanged.
    pub exited_children: Arc<Mutex<Vec<String>>>,
    /// Per-rule webhook dispatch (`rule_completed`/`rule_failed`, issue
    /// #1013 H1): `None` when the workflow has no `[webhook]` table — the
    /// client filters unsubscribed events, so `Some` configs that only
    /// subscribe to workflow-level events cost nothing per rule.
    pub webhook: Option<oxo_flow_core::webhook::WebhookConfig>,
    /// In-run content-hash memo (issue #1520 OPT-04): created with this
    /// run's context and dropped with it — hashes are never reused across
    /// runs. The producer's output manifest populates it; input snapshots
    /// and provenance reuse it, so the producer→consumer→provenance path
    /// performs at most one content read per artifact.
    pub content_memo: std::sync::Arc<oxo_flow_core::executor::content_hash_memo::ContentHashMemo>,
    pub workflow_name: String,
    /// Early-cutoff evidence; `None` unless `[engine] content_aware_cutoff`.
    pub cutoff: Option<Arc<CutoffGate>>,
}

/// Parameters specific to one scheduled rule invocation.
pub(crate) struct TaskInvocation {
    pub rule: Rule,
    pub rule_caption: Option<String>,
    pub when_gated_off: bool,
    /// Set when the rule runs only because upstream rules ran again.
    pub cutoff: Option<CutoffCandidate>,
    pub instance_bindings: HashMap<String, String>,
    pub wildcard_values: Arc<HashMap<String, String>>,
    pub typed_config: HashMap<String, toml::Value>,
}

/// Execute a single rule task asynchronously within the scheduler pool.
pub(crate) async fn execute_rule_task(
    inv: TaskInvocation,
    ctx: Arc<TaskContext>,
) -> (String, JobStatus, JobRecord) {
    let rule = inv.rule;
    let rule_name = rule.name.clone();
    let rule_caption = inv.rule_caption;
    let when_gated_off = inv.when_gated_off;
    let instance_bindings = inv.instance_bindings;
    let wildcard_values = inv.wildcard_values;
    let typed_config = inv.typed_config;

    let permit = ctx.semaphore.acquire().await;

    // Snapshot the input file set BEFORE execution (issue #72):
    // the manifest records what the rule is about to consume, so
    // files added mid-run are not silently baked into the
    // recorded baseline.
    // Remote inputs record (scheme, key, size, etag) when a cloud
    // backend is registered (issue #78 P2); without one they
    // degrade gracefully (warning + entry skipped).
    // A failed snapshot is narrated, not swallowed (issue #633):
    // with no manifest recorded, every later run re-invalidates
    // this rule — the least the user can expect is to be told.
    let input_manifest = if when_gated_off {
        // Gated-off rule: it will be skipped this run — its
        // inputs are absent by design, and snapshotting them
        // only emits spurious warnings (#757 part 3).
        None
    } else {
        match oxo_flow_core::executor::checkpoint::snapshot_input_manifest_async(
            &rule,
            ctx.workdir_actual.as_ref(),
            &wildcard_values,
            &crate::commands::run_preview::storage_resolver(),
            Some(ctx.content_memo.clone()),
        )
        .await
        {
            Ok(manifest) => manifest,
            Err(e) => {
                let msg = format!("could not snapshot inputs: {e}");
                diagnostic_narrate(
                    format_args!(
                        "  {} could not snapshot inputs of rule '{}' — {} (no manifest recorded; later runs may re-execute it)",
                        "⚠".yellow(),
                        rule_name,
                        oxo_flow_core::executor::process::mask_sensitive(
                            &msg,
                            &ctx.sensitive_values,
                        )
                    ),
                    Some(&ctx.task_run_log),
                );
                None
            }
        }
    };

    // Early cutoff: the producers have settled, so the snapshot above shows
    // whether running them again changed anything for this rule.
    let cutoff_scope = match (&ctx.cutoff, &inv.cutoff) {
        (Some(gate), Some(candidate)) => {
            let mut scope = (*wildcard_values).clone();
            scope.extend(instance_bindings.clone());
            gate.is_proven_unchanged(
                candidate,
                &rule,
                input_manifest.as_ref(),
                &ctx.checkpoint,
                ctx.workdir_actual.as_ref(),
                &wildcard_values,
                &scope,
                &typed_config,
            )
            .await
            .then_some(scope)
        }
        _ => None,
    };
    let cut_off = cutoff_scope.is_some();
    let result = match cutoff_scope {
        Some(scope) => Ok(cut_off_record(
            &rule,
            &ctx.executor,
            ctx.workdir_actual.as_ref(),
            &scope,
            rule_caption.clone(),
        )),
        None => {
            ctx.executor
                .execute_rule_with_bindings(
                    &rule,
                    &wildcard_values,
                    &typed_config,
                    &instance_bindings,
                )
                .await
        }
    };

    // The child exited (or never spawned): free the -j permit AND — via the
    // exited set the run loop drains into
    // `SchedulerState::mark_child_exited` — the scheduler's running-count
    // slot, BEFORE any post-run bookkeeping (issue #1520 OPT-03 stage 1).
    // Everything below (input re-snapshot, output manifests, checkpoint
    // record) runs under the bounded bookkeeping limiter instead of holding
    // a dispatch slot.
    drop(permit);
    ctx.exited_children.lock().await.push(rule_name.clone());
    let _bookkeeping_permit = ctx.bookkeeping.acquire().await;

    match result {
        Ok(mut record) => {
            let duration = record
                .finished_at
                .and_then(|f| record.started_at.map(|s| f.signed_duration_since(s)))
                .map(|d| d.num_milliseconds() as f64 / 1000.0)
                .unwrap_or(0.0);

            if record.status == oxo_flow_core::executor::JobStatus::Success {
                // Issue #1655 review: the success counter and completion
                // event are emitted only AFTER the terminal checkpoint record
                // is written under the checkpoint lock, so interrupt teardown
                // observing the lock can never see a counted success whose
                // checkpoint still says in-flight (or double-count it).

                // Issue #832: a succeeded rule whose declared
                // `log` path stayed empty (0-byte file or empty
                // dir) while BOTH captured tails are empty too
                // almost certainly self-logs somewhere the
                // workflow did not declare (dnbc4tools writes
                // `scrna/count/Pt01/logs/<date>.txt`). One Info
                // hint, and only when all three are empty — a
                // quiet-but-correct tool with content in any of
                // them stays silent. The hint never gates the
                // rule; captured tails are persisted in the
                // checkpoint job records regardless (issue #692).
                if let Some(log_pattern) = &rule.log {
                    let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                        log_pattern,
                        &wildcard_values,
                    );
                    if !expanded.contains('{') {
                        let log_path = ctx.workdir_actual.as_ref().join(&expanded);
                        let log_empty = if log_path.is_dir() {
                            std::fs::read_dir(&log_path)
                                .map(|mut entries| entries.next().is_none())
                                .unwrap_or(false)
                        } else if log_path.is_file() {
                            std::fs::metadata(&log_path)
                                .map(|m| m.len() == 0)
                                .unwrap_or(false)
                        } else {
                            // Never created: the rule's `2> {log}`
                            // redirect never ran — a different
                            // signal than "declared log stayed
                            // empty", so stay silent here.
                            false
                        };
                        let tails_empty = record
                            .stdout
                            .as_deref()
                            .map(str::trim)
                            .unwrap_or("")
                            .is_empty()
                            && record
                                .stderr
                                .as_deref()
                                .map(str::trim)
                                .unwrap_or("")
                                .is_empty();
                        if log_empty && tails_empty {
                            diagnostic_narrate(
                                format_args!(
                                    "  {} rule '{}' succeeded but its declared log '{}' is empty — the tool likely writes its own log elsewhere (declare that path in `log`, or check the tool's default log location); captured stdout/stderr tails are persisted in the checkpoint job records regardless",
                                    "ℹ".dimmed(),
                                    rule_name,
                                    log_path.display()
                                ),
                                Some(&ctx.task_run_log),
                            );
                        }
                    }
                }
                let benchmark = oxo_flow_core::executor::checkpoint::BenchmarkRecord {
                    rule: rule_name.clone(),
                    wall_time_secs: duration,
                    max_memory_mb: record.max_rss_mb,
                    memory_limit_mb: rule
                        .effective_memory()
                        .and_then(oxo_flow_core::scheduler::parse_memory_mb),
                    cpu_seconds: record.cpu_seconds,
                    retries: record.retries,
                    recorded_as: None,
                };
                // `benchmark` declaration (issue #469): write the
                // engine-sampled metrics to the declared path,
                // per instance (the declaration may carry
                // `{sample}`-style wildcards). Best-effort — a
                // benchmark write failure must never fail a
                // completed rule.
                if let Some(bench_decl) = &rule.benchmark {
                    let bench_path = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                        bench_decl,
                        &wildcard_values,
                    );
                    if !bench_path.contains('{') {
                        let rendered = render_benchmark_json(&benchmark);
                        let dest = ctx.workdir_actual.as_ref().join(&bench_path);
                        if let Some(parent) = dest.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if let Err(e) = std::fs::write(&dest, rendered) {
                            tracing::warn!(
                                rule = %rule_name,
                                path = %dest.display(),
                                error = %e,
                                "failed to write benchmark file"
                            );
                        }
                    }
                }
                // Post-run manifest re-verification
                // (issue #194 §2.10): an external writer
                // touching an input mid-run is invisible to the
                // pre-run snapshot alone. Re-snapshot now; on
                // any change, warn loudly and keep the PRE-run
                // manifest recorded — the next run's comparison
                // then sees the mismatch and re-executes this
                // rule instead of serving outputs built from a
                // mixed file state.
                // OPT-04 (issue #1520): this re-snapshot goes
                // through the run's content-hash memo, so an
                // input whose stat identity is unchanged since
                // the pre-run snapshot resolves to the SAME
                // digest without a second read. A rewrite that
                // changes size or mtime is a new identity and
                // still hashes fresh (detected); a rewrite that
                // preserves size AND nanosecond mtime is no
                // longer detected here (documented weaker
                // guarantee, run.md/resume.md) — the next run's
                // fresh-hash comparison still re-executes the
                // rule, so reuse never silently trusts stale
                // content.
                let post_result =
                    oxo_flow_core::executor::checkpoint::snapshot_input_manifest_async(
                        &rule,
                        ctx.workdir_actual.as_ref(),
                        &wildcard_values,
                        &crate::commands::run_preview::storage_resolver(),
                        Some(ctx.content_memo.clone()),
                    )
                    .await;
                let post_manifest = match post_result {
                    Ok(manifest) => manifest,
                    Err(e) => {
                        let msg = format!("could not re-snapshot inputs: {e}");
                        diagnostic_narrate(
                            format_args!(
                                "  {} could not re-snapshot inputs of rule '{}' — {} (mid-run input changes cannot be detected for it)",
                                "⚠".yellow(),
                                rule_name,
                                oxo_flow_core::executor::process::mask_sensitive(
                                    &msg,
                                    &ctx.sensitive_values,
                                )
                            ),
                            Some(&ctx.task_run_log),
                        );
                        None
                    }
                };
                if let (Some(pre), Some(post)) = (&input_manifest, &post_manifest) {
                    let changes = oxo_flow_core::executor::checkpoint::manifest_changes(pre, post);
                    if !changes.is_empty() {
                        let described: Vec<String> = changes.iter().map(|c| c.describe()).collect();
                        let note = format!(
                            "\n[oxo-flow] WARNING: an input changed while this rule was running ({}); outputs may be inconsistent — the next run will re-execute this rule",
                            described.join(", ")
                        );
                        tracing::warn!(
                            rule = %rule_name,
                            changes = %described.join(", "),
                            "input changed while the rule was running; outputs may be inconsistent"
                        );
                        if let Some(ref mut stderr) = record.stderr {
                            stderr.push_str(&oxo_flow_core::executor::process::mask_sensitive(
                                &note,
                                &ctx.sensitive_values,
                            ));
                        } else {
                            record.stderr = Some(oxo_flow_core::executor::process::mask_sensitive(
                                &note,
                                &ctx.sensitive_values,
                            ));
                        }
                    }
                }

                // Declared-output manifest (issue #1426): recorded on EVERY
                // successful rule, independent of `--provenance`, so a later
                // `resume` can verify content instead of trusting size+mtime.
                // Collected before the checkpoint lock is taken; the shared
                // async helper hashes on the blocking pool, so this never
                // serializes other rule completions behind the fsync.
                // OPT-04 (issue #1520): the computed digests populate the
                // run's content memo — the consumer side of the ≤1-read
                // path.
                let mut wildcard_scope: HashMap<String, String> = (*wildcard_values).clone();
                for (key, value) in &instance_bindings {
                    wildcard_scope.insert(key.clone(), value.clone());
                }
                let output_manifest =
                    oxo_flow_core::executor::output_checksums::collect_output_manifest_async(
                        rule.clone(),
                        ctx.workdir_actual.as_ref().to_path_buf(),
                        wildcard_scope.clone(),
                        oxo_flow_core::executor::checkpoint::output_manifest_hash_max_bytes(),
                        Some(ctx.content_memo.clone()),
                    )
                    .await;
                // Provenance/checksum collection (issue #1093 + #1520 OPT-04):
                // MOVED OFF the checkpoint mutex — it used to run inline
                // while this task held `ctx.checkpoint`, so every concurrent
                // completion paused behind one rule's output hashing.
                // Collection now runs on the blocking pool BEFORE the lock
                // is taken (the same shape the cluster settle path already
                // had), and the critical section below only records the
                // pre-computed entries. SHA-256 reuses the memoized manifest
                // digest under the same cap; an explicit `md5` hashes fresh.
                let provenance_entries = if ctx.provenance || rule.checksum.is_some() {
                    Some(
                        oxo_flow_core::executor::output_checksums::collect_output_checksums_async(
                            rule.clone(),
                            ctx.workdir_actual.as_ref().to_path_buf(),
                            wildcard_scope.clone(),
                            Some(ctx.content_memo.clone()),
                            oxo_flow_core::executor::checkpoint::output_manifest_hash_max_bytes(),
                        )
                        .await,
                    )
                } else {
                    None
                };

                let mut ck = ctx.checkpoint.lock().await;
                ck.record_run(&record, &TailCapture::from_env(ctx.workdir_actual.as_ref()));
                ck.mark_completed(&rule_name, benchmark);
                // #843: a rule re-executed via cascade-up has
                // just regenerated its outputs — the old
                // tombstone (from reclaim or the post-run sweep)
                // is stale and would make the post-run sweep
                // skip re-deleting them. Clear it here; the
                // sweep re-tombstones below.
                ck.tombstones.remove(&rule_name);
                if let Some(ref manifest) = input_manifest {
                    ck.record_input_manifest(&rule_name, manifest.clone());
                }
                ck.record_output_manifest(&rule_name, output_manifest);
                if let Some(entries) = provenance_entries {
                    // Collection lives in `executor::output_checksums` so
                    // the cluster path records the SAME entries — same
                    // expanded keys, same algorithms (issue #1093). The
                    // expansion lesson (issue #276): recording the
                    // UNEXPANDED template stored a path that never existed.
                    // E6 (issue #1013): a rule with an explicit
                    // `checksum = "sha256"|"md5"` records its outputs even
                    // without `--provenance`, hashed with the declared
                    // algorithm. Fan-out bindings are merged into the
                    // expansion map — the same merge the executor performs
                    // for its own path handling (and the same scope the
                    // output manifest above used).
                    for (path, checksum) in &entries {
                        ck.record_checksum(path, checksum.clone());
                    }
                    if ctx.provenance {
                        ctx.provenance_recorded
                            .fetch_add(entries.len(), std::sync::atomic::Ordering::Relaxed);
                    }
                }
                // OPT-03 stage 2 (issue #1520): the terminal record stays
                // in memory — the run loop's dispatch-batch save (or the
                // debounced flush / final settle save) persists it. A crash
                // before that flush re-runs this rule on resume (the
                // existing kill-window contract); its dependents are never
                // admitted until `sched.mark_completed` fires after this
                // task returns, and a resumed producer re-run invalidates
                // them through the freshness gate — never silently trusted.
                ck.mark_dirty();
                ctx.success_count
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                drop(ck);
                emit_execution_event(oxo_flow_core::executor::ExecutionEvent::RuleCompleted {
                    rule: rule_name.clone(),
                    status: oxo_flow_core::executor::JobStatus::Success,
                    duration_ms: (duration * 1000.0) as u64,
                });
                if !ctx.is_tty {
                    if record.skip_reason.as_deref() == Some("restored from content cache") {
                        progress_narrate(
                            format_args!(
                                "  {} {} (restored from content cache)",
                                "↺".cyan(),
                                rule_name,
                            ),
                            &ctx.task_run_log,
                        );
                    } else {
                        progress_narrate(
                            format_args!("  {} {} ({:.1}s)", "✓".green(), rule_name, duration),
                            &ctx.task_run_log,
                        );
                    }
                }
                notify_webhook_rule(
                    ctx.webhook.as_ref(),
                    &ctx.workflow_name,
                    oxo_flow_core::webhook::WebhookEvent::RuleCompleted,
                    &rule_name,
                    record.exit_code,
                    None,
                )
                .await;
                (
                    rule_name,
                    oxo_flow_core::executor::JobStatus::Success,
                    record,
                )
            } else if record.status == oxo_flow_core::executor::JobStatus::Skipped {
                // Issue #747: a Skipped record is terminal. Drop
                // the spawn-time running mark regardless of which
                // skip path produced it (when-gate false skips it
                // in the executor; the other terminal skip
                // reasons clear it here). Otherwise the persisted
                // running set outlives the run and the web status
                // poll renders phantom Running nodes.
                if record.skip_reason.as_deref() != Some("outputs up-to-date") {
                    let mut ck = ctx.checkpoint.lock().await;
                    // Mark the rule's latest attempt as a skip (issue #1371
                    // review I4) without overwriting its last real
                    // rule_runs record: the resource ledger must not count
                    // stale work as this run's.
                    let skip_reason = record.skip_reason.as_deref().unwrap_or("skipped");
                    ck.record_skipped_attempt(&rule_name, skip_reason);
                    // Issue #1630 review: a terminal skip (when-false,
                    // optional inputs missing, no shell/script) must resolve
                    // both the in-flight/interrupted markers and any stale
                    // nonterminal rule_runs record, not only `running`.
                    ck.resolve_unsettled_skip(&rule_name, skip_reason);
                    ck.mark_dirty();
                    ctx.skipped_count
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                if record.skip_reason.as_deref() == Some("optional inputs missing") {
                    // No outputs will exist — block non-optional
                    // dependents instead of letting them run into
                    // a missing-file shell error (issue #200). The map
                    // value names the root optional producer so a blocked
                    // required dependent's failure can say why (#1624).
                    let mut sno = ctx.skipped_no_output.lock().await;
                    sno.insert(rule_name.clone(), rule_name.clone());
                }
                if record.skip_reason.as_deref() == Some("outputs up-to-date") {
                    // Up-to-date outputs are valid completions
                    // (issue #324 F-1): a rule interrupted
                    // mid-run can leave outputs behind (its
                    // shell kept running after a SIGKILL), and
                    // resume verdicts it up-to-date. Recording
                    // it prevents re-submission on every later
                    // run and keeps the audit trail aligned
                    // with the disk.
                    // Record a synthetic benchmark only when the
                    // rule has no real one (e.g. first adoption
                    // of a pre-existing run). A zero-wall
                    // placeholder must never overwrite measured
                    // wall-time history — the Dashboard's
                    // "Total Runtime", `status --timing`, and
                    // Prometheus duration gauges read these
                    // records, and the marker keeps the
                    // placeholder out of their sums (issue #481).
                    let mut ck = ctx.checkpoint.lock().await;
                    // Mark the latest attempt as a skip (issue #1371 review
                    // I4) so the ledger does not present the preserved
                    // benchmark/resource_usage as this run's work. The
                    // existing rule_runs record is left intact.
                    ck.record_skipped_attempt(&rule_name, "outputs up-to-date");
                    if !ck.benchmarks.contains_key(&rule_name) {
                        let benchmark = oxo_flow_core::executor::checkpoint::BenchmarkRecord {
                            rule: rule_name.clone(),
                            wall_time_secs: 0.0,
                            max_memory_mb: None,
                            memory_limit_mb: rule
                                .effective_memory()
                                .and_then(oxo_flow_core::scheduler::parse_memory_mb),
                            cpu_seconds: None,
                            retries: 0,
                            recorded_as: Some("outputs up-to-date".to_string()),
                        };
                        ck.mark_completed(&rule_name, benchmark);
                    } else {
                        ck.mark_completed_quiet(&rule_name);
                    }
                    ck.mark_dirty();
                    ctx.skipped_count
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                // Surface the executor's skip reason (condition
                // false, optional inputs missing, outputs
                // up-to-date) — otherwise a submitted rule that
                // never executes looks indistinguishable from one
                // that ran.
                if !ctx.is_tty {
                    let reason = if cut_off {
                        "inputs unchanged, outputs up-to-date"
                    } else {
                        record.skip_reason.as_deref().unwrap_or("skipped")
                    };
                    narrate_console_line(format_args!(
                        "  {} {} ({reason})",
                        "⊝".dimmed(),
                        rule_name
                    ));
                }
                (
                    rule_name,
                    oxo_flow_core::executor::JobStatus::Skipped,
                    record,
                )
            } else {
                // A failed `required = false` rule is recorded and
                // blocks its dependents, but does not fail the
                // run (issue #99 B2).
                {
                    let mut frs = ctx.failed_rules_set.lock().await;
                    frs.insert(rule_name.clone());
                }
                let mut ck = ctx.checkpoint.lock().await;
                ck.record_run(&record, &TailCapture::from_env(ctx.workdir_actual.as_ref()));
                ck.mark_failed(&rule_name);
                ck.mark_dirty();
                if rule.required {
                    ctx.fail_count
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                } else {
                    ctx.non_required_fail_count
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                drop(ck);
                let mut err_msg = format!("rule '{}' failed", rule_name);
                if let Some(ref stderr) = record.stderr {
                    let trimmed = stderr.trim();
                    if !trimmed.is_empty() {
                        err_msg.push_str(&format!("\nstderr: {}", trimmed));
                    }
                }
                if let Some(code) = record.exit_code {
                    err_msg.push_str(&format!("\n  exit code: {}", code));
                }
                progress_narrate(
                    format_args!("  {} {}", "✗".red(), err_msg),
                    &ctx.task_run_log,
                );
                // Issue #856: rule failures must be greppable as
                // machine events too — the pretty ✗ line alone
                // made `grep rule_failed run.launch.log` return
                // 0 while 19 rules had died.
                emit_execution_event(oxo_flow_core::executor::ExecutionEvent::RuleFailed {
                    rule: rule_name.clone(),
                    exit_code: record.exit_code,
                    signal: record.signal,
                    retries: record.retries,
                    duration_ms: (duration * 1000.0) as u64,
                });
                // Always record the failure listing BEFORE any webhook
                // await: a signal interrupting the await must not leave a
                // failed count without its `Failed rules:` entry (issue
                // #1655 review). The reason shape is shared with the
                // cluster summary.
                {
                    let reason = failure_reason(&record, rule.required);
                    let mut f = ctx.failures.lock().await;
                    f.push((rule_name.clone(), reason));
                }
                // Same masked-error contract as the checkpoint record
                // (issue #99 B1): captured stderr is masked before it
                // leaves the process boundary.
                notify_webhook_rule(
                    ctx.webhook.as_ref(),
                    &ctx.workflow_name,
                    oxo_flow_core::webhook::WebhookEvent::RuleFailed,
                    &rule_name,
                    record.exit_code,
                    record.stderr.as_deref().map(|stderr| {
                        let trimmed = stderr.trim();
                        trimmed.lines().next_back().unwrap_or(trimmed).to_string()
                    }),
                )
                .await;
                (
                    rule_name,
                    record.status, // Failed or TimedOut
                    record,
                )
            }
        }
        Err(e) => {
            {
                let mut frs = ctx.failed_rules_set.lock().await;
                frs.insert(rule_name.clone());
            }
            // Build the failure record first so the checkpoint
            // captures the same diagnostics the report will show
            // (issue #83 WS2).
            let record = oxo_flow_core::executor::JobRecord {
                selected_backend: (!rule.environment.is_empty()).then(|| {
                    ctx.executor
                        .selected_backend_for_with_env(&rule.environment, &rule.envvars)
                        .to_string()
                }),
                resources: None,
                signal: None,
                rule: rule_name.clone(),
                status: oxo_flow_core::executor::JobStatus::Failed,
                enqueued_at: None,
                started_at: None,
                finished_at: None,
                exit_code: Some(-1),
                stdout: None,
                // Staging/security errors embed config-expanded
                // URIs and full commands — mask them like every
                // other captured surface (issue #99 B1).
                stderr: Some(oxo_flow_core::executor::process::mask_sensitive(
                    &e.to_string(),
                    &ctx.sensitive_values,
                )),
                command: None,
                retries: 0,
                skip_reason: None,
                max_rss_mb: None,
                cpu_seconds: None,
                caption: rule_caption,
            };
            let mut ck = ctx.checkpoint.lock().await;
            ck.record_run(&record, &TailCapture::from_env(ctx.workdir_actual.as_ref()));
            ck.mark_failed(&rule_name);
            ck.mark_dirty();
            if rule.required {
                ctx.fail_count
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            } else {
                ctx.non_required_fail_count
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            drop(ck);
            // Same #856 greppability contract as the executed-failure
            // branch above: a rule that dies at spawn/staging is a
            // FAILED rule, not a completion — emitting RuleCompleted
            // here made `grep -c rule_failed` undercount by one.
            emit_execution_event(oxo_flow_core::executor::ExecutionEvent::RuleFailed {
                rule: rule_name.clone(),
                exit_code: record.exit_code,
                signal: record.signal,
                retries: record.retries,
                duration_ms: 0,
            });
            // Narrate unconditionally, matching the executed-failure branch
            // above: the failure is real in either mode, and the abort path
            // (without --keep-going) narrates it again — duplicated there is
            // preferable to a silent spawn/staging death under --keep-going.
            progress_narrate(
                format_args!("  {} rule '{}' failed: {}", "✗".red(), rule_name, e),
                &ctx.task_run_log,
            );
            // Always record the listing BEFORE the webhook await: a signal
            // interrupting the await must not leave a counted failure with
            // no `Failed rules:` entry. The AI recovery path must also be
            // able to find the ABORTING rule by name (a non-required failure
            // recorded earlier must not shadow it).
            let reason = if rule.required {
                e.to_string()
            } else {
                format!("{} (non-required)", e)
            };
            {
                let mut f = ctx.failures.lock().await;
                f.push((rule_name.clone(), reason));
            }
            notify_webhook_rule(
                ctx.webhook.as_ref(),
                &ctx.workflow_name,
                oxo_flow_core::webhook::WebhookEvent::RuleFailed,
                &rule_name,
                record.exit_code,
                record.stderr.clone(),
            )
            .await;
            (
                rule_name,
                oxo_flow_core::executor::JobStatus::Failed,
                record,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_benchmark_json_carries_sampled_fields() {
        let b = oxo_flow_core::executor::checkpoint::BenchmarkRecord {
            rule: "fastqc".into(),
            wall_time_secs: 2.75,
            max_memory_mb: Some(512),
            memory_limit_mb: Some(1024),
            cpu_seconds: Some(2.1),
            retries: 0,
            recorded_as: None,
        };
        let json = render_benchmark_json(&b);
        assert!(json.contains(r#""rule":"fastqc""#), "{json}");
        assert!(json.contains(r#""wall_time_secs":2.75"#), "{json}");
        assert!(json.contains(r#""max_memory_mb":512"#), "{json}");
    }
}
