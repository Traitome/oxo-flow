//! Per-rule run status derived from the engine's own checkpoint state.
//!
//! The CLI owns execution and writes `.oxo-flow/checkpoint.json` after each
//! rule completes. This module reads that state directly — it is the single
//! source of truth for which rules completed or failed, with per-rule wall
//! time from the benchmark records. Currently-running rules are surfaced by
//! matching the CLI's `Running: <rule>` lines in execution.log (valid only
//! while the run is live). There is no web-side state to drift.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use oxo_flow_core::executor::CheckpointState;
use oxo_flow_core::executor::checkpoint::RuleRunRecord;

use super::types::{NodeStatus, NodeStatusItem};

/// Terminal timing from the persisted `rule_runs` record: an RFC 3339 UTC
/// start timestamp and the execution duration derived from the record's
/// start/end pair. Both stay `None` when the record is absent, predates the
/// timestamp fields (legacy checkpoint), or describes a rule that never
/// started; a field the record does carry is reported as-is.
fn recorded_timing(record: Option<&RuleRunRecord>) -> (Option<String>, Option<u64>) {
    let Some(record) = record else {
        return (None, None);
    };
    let started_at = record.started_at.map(|start| start.to_rfc3339());
    let duration_ms = record
        .started_at
        .zip(record.finished_at)
        .map(|(start, end)| end.signed_duration_since(start).num_milliseconds().max(0) as u64);
    (started_at, duration_ms)
}

/// Every root-side reader of `<workdir>/.oxo-flow/checkpoint.json` goes
/// through this chain gate (issue #1520 fourth delta): the WORKDIR, the
/// intermediate `.oxo-flow` component, and the terminal leaf must all be
/// real filesystem objects — `O_NOFOLLOW` refuses only the terminal
/// component, so a tenant-planted `rm -rf .oxo-flow && ln -s <victim-dir>
/// .oxo-flow` would otherwise make the victim's checkpoint look regular
/// and be read by every no-follow leaf check.
///
/// `Ok(Some(meta))` = the leaf is a regular file (metadata returned for the
/// poll cache's identity key); `Ok(None)` = the run has no checkpoint yet
/// (a missing workdir/.oxo-flow/leaf); `Err` = a component is a symlink, a
/// non-regular file, or unreadable — the caller must not read the leaf.
pub fn checkpoint_chain_metadata(
    workdir: &Path,
) -> oxo_flow_core::Result<Option<std::fs::Metadata>> {
    fn cfg_err(message: String) -> oxo_flow_core::OxoFlowError {
        oxo_flow_core::OxoFlowError::Config { message }
    }
    match std::fs::symlink_metadata(workdir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(cfg_err(format!(
                "run workdir {} is unreadable: {e}",
                workdir.display()
            )));
        }
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(cfg_err(format!(
                "run workdir {} is a symlink or not a directory; refusing to read its                  checkpoint through it",
                workdir.display()
            )));
        }
        Ok(_) => {}
    }
    let dir = workdir.join(".oxo-flow");
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(cfg_err(format!("{} is unreadable: {e}", dir.display())));
        }
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(cfg_err(format!(
                "{} is a symlink or not a directory; refusing to read the checkpoint                  through it",
                dir.display()
            )));
        }
        Ok(_) => {}
    }
    let leaf = CheckpointState::default_path(workdir);
    match std::fs::symlink_metadata(&leaf) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(cfg_err(format!(
            "checkpoint path {} is unreadable: {e}",
            leaf.display()
        ))),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => Err(cfg_err(format!(
            "checkpoint path {} is a symlink or not a regular file; refusing to read it              (FIFO/socket/device can block forever)",
            leaf.display()
        ))),
        Ok(meta) => Ok(Some(meta)),
    }
}

/// Load the run's checkpoint through the full chain gate (issue #1520 fourth
/// delta). This is THE web-side checkpoint loader: every endpoint reads
/// through it, and the CLI keeps the historical loader.
///
/// `Ok(None)` = no checkpoint yet; `Some` = the parsed state; `Err` = a
/// gated component refused the read (an intermediate or terminal symlink,
/// a non-regular file, or a corrupt/oversized checkpoint).
pub fn load_web_checkpoint(workdir: &Path) -> oxo_flow_core::Result<Option<CheckpointState>> {
    if checkpoint_chain_metadata(workdir)?.is_none() {
        return Ok(None);
    }
    CheckpointState::load_from_file_nofollow(&CheckpointState::default_path(workdir)).map(Some)
}

/// Read the run's checkpoint, distinguishing "no checkpoint yet" from "a
/// checkpoint that cannot be trusted" (issue #1520 OPT-05).
///
/// `CheckpointState::load_from_file` is stat-first and size-capped; it
/// returns an error both for a MISSING file and for a non-regular/oversized/
/// corrupt one. A run that never started legitimately has no checkpoint and
/// must keep reporting empty status — so the missing case is normalized to a
/// fresh default here, while every other failure is surfaced to the caller as
/// the typed core error. `Path::exists` is what separates the two: a missing
/// path (or broken symlink) is "no checkpoint yet", while a pre-planted FIFO/
/// socket/device exists and is refused by the stat-first reader, never opened.
/// True when `path`'s immediate parent is a real directory (never a
/// symlink). The web's root-side readers gate on this because a rule can
/// replace its workdir tree (the parent of every workdir file) with
/// symlinks in any mode where it runs as the server uid; `O_NOFOLLOW` only
/// refuses the TERMINAL component (issue #1520 third delta).
/// True when `dir` is itself a real directory (never a symlink). Gate the
/// WORKDIR as well as the immediate parent: `O_NOFOLLOW` refuses only the
/// terminal component, so a workdir replaced by a symlink (reachable in
/// modes where the rule runs as the server uid) would redirect every
/// nested read (issue #1520 third delta).
pub(crate) fn run_dir_is_real(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir)
        .map(|m| m.is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false)
}

fn parent_dir_is_real(path: &Path) -> bool {
    path.parent()
        .map(|p| {
            std::fs::symlink_metadata(p)
                .map(|m| m.is_dir() && !m.file_type().is_symlink())
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

fn load_checkpoint(run_dir: &Path) -> oxo_flow_core::Result<CheckpointState> {
    // The shared chain gate refuses a symlinked workdir, .oxo-flow, or
    // leaf; a missing checkpoint (run not started) stays the normalized
    // empty status.
    Ok(load_web_checkpoint(run_dir)?.unwrap_or_else(CheckpointState::new))
}

/// Why the shared node-status derivation buckets a rule as
/// [`NodeStatus::Skipped`].
///
/// The bucket has exactly two known producers; a genuine up-to-date resume
/// completion is in `completed_rules` and derives [`NodeStatus::Success`],
/// never this bucket:
///
/// - [`Self::WhenGated`] — `when_verdicts[rule] == false`: the `when` gate
///   never fired, so the rule did not execute.
/// - [`Self::AbortCollateral`] — a `rule_runs`-only cancelled attempt
///   while the RUN itself was not cancelled: a fail-fast abort killed an
///   in-flight sibling after a required rule failed (issue #767). The rule
///   did not complete; presenting it as a success is a lie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipClass {
    /// The rule's `when` gate evaluated false; it never executed.
    WhenGated,
    /// The run's fail-fast abort killed the rule before it finished.
    AbortCollateral,
}

/// Whether a `rule_runs` record is the CLI's abort-collateral marker
/// (issue #767): a modern `status == "cancelled"` attempt, or the pre-#498
/// legacy shape (a `skip_reason` with no exit code and no status field).
///
/// Shared by the node-status derivation and the WES task projection so the
/// two can never disagree about which records are abort collateral.
#[must_use]
pub fn is_abort_collateral_record(record: &RuleRunRecord) -> bool {
    record.status.as_deref() == Some("cancelled")
        || (record.status.is_none() && record.skip_reason.is_some() && record.exit_code.is_none())
}

/// Classify a rule the shared derivation reports as [`NodeStatus::Skipped`].
///
/// This is the ONE classification both consumers share: the derivation uses
/// the same predicates to decide the status, and the WES task projection
/// uses this function to avoid presenting abort collateral as a success.
/// Returns `None` for a rule whose checkpoint evidence does not put it in
/// the skipped bucket (a completed/failed/running rule, or abort collateral
/// in a cancelled run, which derives [`NodeStatus::Cancelled`]).
#[must_use]
pub fn skip_class(checkpoint: &CheckpointState, rule: &str, run_status: &str) -> Option<SkipClass> {
    if checkpoint.when_verdicts.get(rule) == Some(&false) {
        return Some(SkipClass::WhenGated);
    }
    let run_cancelled = run_status == "cancelled";
    if !run_cancelled
        && !checkpoint.completed_rules.contains(rule)
        && !checkpoint.failed_rules.contains(rule)
        && checkpoint
            .rule_runs
            .get(rule)
            .is_some_and(is_abort_collateral_record)
    {
        return Some(SkipClass::AbortCollateral);
    }
    None
}

/// Derive node statuses from the run's checkpoint file.
///
/// `run_status` is the run record's own terminal/runtime status and drives
/// two things: the execution.log scan is gated on `"running"` (a finished
/// run must not report anything as still running), and a cancelled run's
/// killed rules surface as [`NodeStatus::Cancelled`] rather than `Failed`
/// — the process-tree kill is collateral of the operator's cancel, not a
/// rule failure. A rule with a recorded exit code
/// keeps `Failed` even in a cancelled run: that is a genuine failure that
/// happened before the cancel.
///
/// A missing checkpoint is a run that never started — `Ok(empty)`. An
/// existing-but-unreadable checkpoint (FIFO/socket/device, oversized, or
/// corrupt JSON) is surfaced as the typed error so the caller can answer a
/// structured failure instead of a misleading empty 200 (issue #1520 OPT-05).
pub fn load_node_statuses(
    run_dir: &Path,
    run_status: &str,
) -> oxo_flow_core::Result<Vec<NodeStatusItem>> {
    let checkpoint = load_checkpoint(run_dir)?;
    // The bounded log tail is read ONLY when the legacy fallback can
    // actually need it (status `running` + an empty persisted in-flight
    // set); every other shape derives purely from the checkpoint.
    let log = if run_status == "running" && checkpoint.running.is_empty() {
        Some(read_tail_bounded(
            &run_dir.join("execution.log"),
            1024 * 1024,
        ))
    } else {
        None
    };
    Ok(node_statuses_from_parts(
        &checkpoint,
        run_status,
        log.as_deref(),
    ))
}

/// Derive node statuses from an ALREADY-LOADED checkpoint without touching
/// the run log (issue #1520 OPT-06 poll cache).
///
/// Only valid when the derivation cannot need the legacy log fallback —
/// i.e. `run_status != "running"` or the checkpoint carries a non-empty
/// in-flight set; the poll cache guards that predicate before calling.
/// The output is field-identical to what [`load_node_statuses`] produces
/// for the same checkpoint and status.
pub(crate) fn node_statuses_from_checkpoint(
    checkpoint: &CheckpointState,
    run_status: &str,
) -> Vec<NodeStatusItem> {
    node_statuses_from_parts(checkpoint, run_status, None)
}

/// The shared derivation: `log` is the bounded `execution.log` tail when
/// the legacy in-flight fallback needs it (`Some`) and must not be
/// consulted (`None`) otherwise.
fn node_statuses_from_parts(
    checkpoint: &CheckpointState,
    run_status: &str,
    log: Option<&str>,
) -> Vec<NodeStatusItem> {
    let is_running = run_status == "running";
    let run_cancelled = run_status == "cancelled";

    let mut running: Vec<String> = Vec::new();
    if is_running {
        if !checkpoint.running.is_empty() {
            // The checkpoint's persisted in-flight set (issue #685) is
            // authoritative — written at spawn, removed at every terminal
            // transition — so the hot polled path reads O(in-flight) state
            // and never touches the log (issue #734).
            running.extend(checkpoint.running.iter().cloned());
        } else {
            // Legacy checkpoint (or genuinely nothing in flight): fall
            // back to the run log, bounded — the old code buffered the
            // whole file on every status poll, and a rule-writable
            // execution.log must not hang the poll on a planted FIFO
            // (#695/#734). Rules already completed or failed are skipped,
            // so their stale `Running:` lines cannot resurrect as phantom
            // Running nodes. `load_node_statuses` supplies the bounded
            // tail exactly when this branch can run.
            let Some(log) = log else {
                return Vec::new();
            };
            for line in log.lines() {
                if let Some(rest) = line.strip_prefix("Running: ") {
                    let name = rest.trim();
                    if !checkpoint.completed_rules.contains(name)
                        && !checkpoint.failed_rules.contains(name)
                    {
                        running.push(name.to_string());
                    }
                }
            }
        }
    }

    let mut items: Vec<NodeStatusItem> = Vec::new();
    for rule in &checkpoint.completed_rules {
        let record = checkpoint.rule_runs.get(rule);
        let benchmark = checkpoint.benchmarks.get(rule);
        // Synthetic up-to-date records (issue #324 F-1) carry a 0.0
        // placeholder wall time — report neither a start nor a fake "0ms":
        // the rule did not execute in this run. Adopted cluster benchmarks
        // carry a measured wall time (duration_ms) with no local start time.
        let is_synthetic = benchmark.is_some_and(|b| b.is_synthetic_up_to_date());
        let recorded_start = if is_synthetic {
            None
        } else {
            recorded_timing(record).0
        };
        items.push(NodeStatusItem {
            rule: rule.clone(),
            status: NodeStatus::Success,
            // Execution start from the same `rule_runs` record that
            // carries the exit code; paired with the benchmark duration
            // below so a current run's completed nodes report both
            // (issue #1040 P3-3).
            started_at: recorded_start,
            duration_ms: benchmark.and_then(|b| {
                if b.is_synthetic_up_to_date() {
                    None
                } else {
                    Some((b.wall_time_secs * 1000.0).round() as u64)
                }
            }),
            // The persisted rule_runs record (issue #758). A recorded code
            // (0 or a legacy value) is authoritative; when the record is
            // absent, or present without an exit code (synthetic up-to-date
            // rows, pre-upgrade checkpoints, cluster accounting the backend
            // could not settle — RB-06), the code is genuinely UNKNOWN and
            // stays `None`. The old `.or(Some(0))` fabricated a success exit
            // for rules the engine never accounted for (issue #1226).
            exit_code: record.and_then(|r| r.exit_code),
            progress_pct: None,
            stderr_tail: None,
            stdout_tail: None,
        });
    }
    for rule in &checkpoint.failed_rules {
        let record = checkpoint.rule_runs.get(rule);
        // Issue #690: a failed_rules entry whose recorded when-verdict is
        // false was gated off, not failed — typically a stale entry from an
        // earlier run under a different config. Surface it as Skipped so the
        // web view agrees with the CLI's dry-run tally.
        //
        // P-F4: in a cancelled run a rule with no recorded exit code was
        // killed by the cancel (the CLI may not reach its own
        // demote-to-cancelled reconciliation when the web server terminates
        // the whole process tree), so surface Cancelled. An exit code means
        // the rule failed on its own — keep Failed.
        let status = if skip_class(checkpoint, rule, run_status) == Some(SkipClass::WhenGated) {
            NodeStatus::Skipped
        } else if run_cancelled && record.is_none_or(|r| r.exit_code.is_none()) {
            NodeStatus::Cancelled
        } else {
            NodeStatus::Failed
        };
        let is_failed = status == NodeStatus::Failed;
        // A failed (or cancellation-demoted) rule has no benchmark record —
        // derive both its start and its duration from the execution
        // record's timestamp pair (issue #1040 P3-3). Skipped rules never
        // executed; they keep null timing.
        let (started_at, duration_ms) = if is_failed || status == NodeStatus::Cancelled {
            recorded_timing(record)
        } else {
            (None, None)
        };
        items.push(NodeStatusItem {
            rule: rule.clone(),
            status,
            started_at,
            duration_ms,
            // The persisted failure data the CLI narrates (issue #758) —
            // the web used to hardcode None here even though the frontend
            // already renders a non-null exit code.
            exit_code: if is_failed {
                record.and_then(|r| r.exit_code)
            } else {
                None
            },
            progress_pct: None,
            stderr_tail: if is_failed {
                record.and_then(|r| r.stderr_tail.clone())
            } else {
                None
            },
            stdout_tail: if is_failed {
                record.and_then(|r| r.stdout_tail.clone())
            } else {
                None
            },
        });
    }
    // When-skipped rules have no completed/failed entry at all — the
    // executor records only `when_verdicts[name] = false` (issue #739).
    // Without this loop they fell through to `Pending` forever in the web
    // status/DAG views (inflating pending_nodes and the ETA); same
    // reconciliation the CLI's resume banner got in #690.
    {
        let accounted: HashSet<&String> = checkpoint
            .completed_rules
            .iter()
            .chain(checkpoint.failed_rules.iter())
            .collect();
        let mut skipped: Vec<&String> = checkpoint
            .when_verdicts
            .iter()
            .filter(|(name, verdict)| {
                !**verdict && !accounted.contains(name) && !running.iter().any(|r| r == *name)
            })
            .map(|(name, _)| name)
            .collect();
        skipped.sort();
        for rule in skipped {
            items.push(NodeStatusItem {
                rule: rule.clone(),
                status: NodeStatus::Skipped,
                started_at: None,
                duration_ms: None,
                exit_code: None,
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            });
        }
    }
    // Abort-killed sibling rules (issue #767): on a fail-fast abort the
    // CLI records each not-yet-finished sibling in `rule_runs` with
    // status "cancelled" (+ skip_reason) but in NONE of the completed/
    // failed/when sets — they fell through to Pending forever, inflating
    // pending_nodes and the ETA. Derive from rule_runs, not set
    // membership: any rule_runs-only terminal state surfaces as Skipped
    // (the #739 reconciliation, extended to the cancelled source).
    {
        let accounted: HashSet<&String> = checkpoint
            .completed_rules
            .iter()
            .chain(checkpoint.failed_rules.iter())
            .collect();
        let mut cancelled: Vec<(&String, &RuleRunRecord)> = checkpoint
            .rule_runs
            .iter()
            .filter(|(name, rec)| {
                // The SHARED abort-collateral marker (modern "cancelled" or
                // the pre-#498 legacy shape) — one definition for the
                // derivation and the WES task projection.
                is_abort_collateral_record(rec)
                    && !accounted.contains(*name)
                    && checkpoint.when_verdicts.get(*name) != Some(&false)
                    && !running.iter().any(|r| r == *name)
            })
            .collect();
        cancelled.sort_by(|a, b| a.0.cmp(b.0));
        for (rule, record) in cancelled {
            // A run-level cancel killed these too — same terminal
            // vocabulary as the failed_rules branch above. In a FAILED
            // run they stay Skipped: abort collateral, not the failure.
            let status = if run_cancelled {
                NodeStatus::Cancelled
            } else {
                NodeStatus::Skipped
            };
            // A cancelled rule that was already executing has a recorded
            // start/end pair; surface it exactly like a failed rule. Skipped
            // abort collateral never reports execution timing.
            let (started_at, duration_ms) = if status == NodeStatus::Cancelled {
                recorded_timing(Some(record))
            } else {
                (None, None)
            };
            items.push(NodeStatusItem {
                rule: rule.clone(),
                status,
                started_at,
                duration_ms,
                exit_code: None,
                progress_pct: None,
                stderr_tail: None,
                stdout_tail: None,
            });
        }
    }
    for rule in &running {
        items.push(NodeStatusItem {
            rule: rule.clone(),
            status: NodeStatus::Running,
            started_at: None,
            duration_ms: None,
            exit_code: None,
            progress_pct: None,
            stderr_tail: None,
            stdout_tail: None,
        });
    }
    items
}

/// Strip the per-node `stdout_tail`/`stderr_tail` fields from already-built
/// node items (issue #1520 OPT-07).
///
/// [`load_node_statuses`] keeps filling the tails because INTERNAL consumers
/// need them: the AI monitor's failure classification
/// (`monitor_agent::classify_failure` runs the shared `DiagnosticsEngine`
/// over the persisted tails before falling back to exit-code-only
/// signatures) and the chat `get_run_status` tool, which answers "why did my
/// rule fail?" from exactly this data. The polled status/DAG/instance
/// RESPONSES, however, shipped the same text to every external poller even
/// though no SPA component ever read it — so the boundary strips the fields
/// unless the caller explicitly opted in with `?include=tails`. The
/// serialized `Option`s already `skip_serializing_if = "Option::is_none"`,
/// so a stripped item simply omits the keys from the JSON payload.
///
/// Borrows since OPT-06: the poll cache serves the derived vector as a
/// shared `Arc`, so the response boundary maps a fresh stripped vector
/// instead of mutating the cached one in place.
pub fn strip_tails(items: &[NodeStatusItem]) -> Vec<NodeStatusItem> {
    items
        .iter()
        .map(|item| NodeStatusItem {
            stderr_tail: None,
            stdout_tail: None,
            ..item.clone()
        })
        .collect()
}

/// Merge checkpoint-derived statuses with the full rule list, so rules that
/// have not run yet appear as `Pending` instead of being absent.
///
/// The checkpoint stores EXPANDED instance names (`qc_S1`, `qc_S2`) while the
/// pipeline snapshot's DAG holds base rule names (`qc`). Instance statuses
/// are aggregated onto their base rule (issue #79 P1-03: the old exact-string
/// match made every wildcard rule show `Pending` and the derived status stuck
/// at `queued` for the whole run). Longest base name wins, so `qc_fast_S1`
/// is attributed to `qc_fast`, never to a shorter `qc`; instances of rules
/// absent from the snapshot are surfaced under their own names.
pub fn with_all_rules(items: Vec<NodeStatusItem>, all_rules: &[String]) -> Vec<NodeStatusItem> {
    with_all_rules_slice(&items, all_rules)
}

/// Borrowing twin of [`with_all_rules`] (issue #1520 OPT-06): the poll
/// cache serves the derived vector as a shared `Arc`, so the merge maps
/// over a slice instead of consuming it.
///
/// The base-name prefixes are allocated once per rule up front — the
/// previous per-(item, rule) `format!("{r}_")` allocated a million strings
/// on a 1000-instance × 1000-rule run; the comparison semantics are
/// unchanged.
pub(crate) fn with_all_rules_slice(
    items: &[NodeStatusItem],
    all_rules: &[String],
) -> Vec<NodeStatusItem> {
    let prefixes: Vec<(&str, String)> = all_rules
        .iter()
        .map(|r| (r.as_str(), format!("{r}_")))
        .collect();
    let mut groups: HashMap<String, Vec<NodeStatusItem>> = HashMap::new();
    for item in items {
        let base = prefixes
            .iter()
            .filter(|(name, prefix)| item.rule == *name || item.rule.starts_with(prefix.as_str()))
            .map(|(name, _)| name)
            .max_by_key(|name| name.len())
            .copied()
            .map(str::to_string)
            .unwrap_or_else(|| item.rule.clone());
        groups.entry(base).or_default().push(item.clone());
    }

    let mut out = Vec::with_capacity(all_rules.len());
    let mut emitted: HashSet<String> = HashSet::new();
    for rule in all_rules {
        emitted.insert(rule.clone());
        out.push(aggregate_rule(rule, groups.remove(rule)));
    }
    // Instances of rules missing from the snapshot (workflow edited since the
    // run) are kept as their own rows rather than silently dropped. Sorted
    // by name: `groups` is a HashMap whose iteration order is
    // process-random, and the response rows must not shuffle across
    // restarts (issue #471).
    let mut orphans: Vec<(String, Vec<NodeStatusItem>)> = groups.into_iter().collect();
    orphans.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, items) in orphans {
        if !emitted.contains(&name) {
            out.push(aggregate_rule(&name, Some(items)));
        }
    }
    out
}

/// Combine one rule's instance statuses into a single rule-level status.
///
/// Priority: Failed > Running > Cancelled > Success (with at least one
/// success) > Skipped > Pending. Cancelled outranks Success because a rule
/// whose instances were partly cancelled did not fully run; showing Success
/// would hide the interruption. Duration is the max across instances.
fn aggregate_rule(name: &str, items: Option<Vec<NodeStatusItem>>) -> NodeStatusItem {
    let Some(items) = items else {
        return NodeStatusItem {
            rule: name.to_string(),
            status: NodeStatus::Pending,
            started_at: None,
            duration_ms: None,
            exit_code: None,
            progress_pct: None,
            stderr_tail: None,
            stdout_tail: None,
        };
    };
    let status = if items.iter().any(|i| i.status == NodeStatus::Failed) {
        NodeStatus::Failed
    } else if items.iter().any(|i| i.status == NodeStatus::Running) {
        NodeStatus::Running
    } else if items.iter().any(|i| i.status == NodeStatus::Cancelled) {
        NodeStatus::Cancelled
    } else if items.iter().any(|i| i.status == NodeStatus::Success) {
        NodeStatus::Success
    } else if items.iter().all(|i| i.status == NodeStatus::Skipped) {
        NodeStatus::Skipped
    } else {
        NodeStatus::Pending
    };
    NodeStatusItem {
        rule: name.to_string(),
        status,
        started_at: items.iter().filter_map(|i| i.started_at.clone()).next(),
        duration_ms: items.iter().filter_map(|i| i.duration_ms).max(),
        exit_code: items.iter().find_map(|i| i.exit_code),
        progress_pct: items.iter().filter_map(|i| i.progress_pct).max(),
        stderr_tail: items.iter().find_map(|i| i.stderr_tail.clone()),
        stdout_tail: items.iter().find_map(|i| i.stdout_tail.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// The chain gate refuses an INTERMEDIATE `.oxo-flow` symlink and a
    /// terminal leaf symlink, while a real chain still loads (issue #1520
    /// fourth delta).
    #[cfg(unix)]
    #[test]
    fn checkpoint_chain_refuses_intermediate_and_terminal_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let mut cp = CheckpointState::new();
        cp.completed_rules.insert("r".to_string());

        // A real chain loads.
        let good = dir.path().join("good");
        fs::create_dir(&good).unwrap();
        fs::create_dir(good.join(".oxo-flow")).unwrap();
        cp.save_to_file(&good.join(".oxo-flow").join("checkpoint.json"))
            .unwrap();
        assert!(load_web_checkpoint(&good).unwrap().is_some());
        assert!(checkpoint_chain_metadata(&good).unwrap().is_some());

        // Victim directory holding a VALID checkpoint.
        let victim = dir.path().join("victim");
        fs::create_dir(&victim).unwrap();
        cp.save_to_file(&victim.join("checkpoint.json")).unwrap();

        // INTERMEDIATE `.oxo-flow` symlink -> victim dir.
        let inter = dir.path().join("inter");
        fs::create_dir(&inter).unwrap();
        std::os::unix::fs::symlink(&victim, inter.join(".oxo-flow")).unwrap();
        let err = load_web_checkpoint(&inter)
            .expect_err("an intermediate .oxo-flow symlink must be refused");
        assert!(
            err.to_string().contains(".oxo-flow"),
            "names the component: {err}"
        );
        assert!(err.to_string().contains("symlink"), "{err}");
        assert!(checkpoint_chain_metadata(&inter).is_err());

        // TERMINAL leaf symlink -> victim checkpoint.
        let term = dir.path().join("term");
        fs::create_dir(&term).unwrap();
        fs::create_dir(term.join(".oxo-flow")).unwrap();
        std::os::unix::fs::symlink(
            victim.join("checkpoint.json"),
            term.join(".oxo-flow").join("checkpoint.json"),
        )
        .unwrap();
        assert!(load_web_checkpoint(&term).is_err());
        assert!(checkpoint_chain_metadata(&term).is_err());

        // Missing chain = Ok(None), the run-never-started contract.
        let empty = dir.path().join("empty");
        fs::create_dir(&empty).unwrap();
        assert!(load_web_checkpoint(&empty).unwrap().is_none());
        assert!(checkpoint_chain_metadata(&empty).unwrap().is_none());
    }

    fn write_checkpoint(dir: &std::path::Path, json: &str) {
        let dir = dir.join(".oxo-flow");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("checkpoint.json"), json).unwrap();
    }

    #[test]
    fn maps_completed_failed_and_pending_from_checkpoint() {
        let dir = std::env::temp_dir().join("cp-test-1");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["fastqc"],
                "failed_rules": ["align"],
                "benchmarks": {"fastqc": {"rule": "fastqc", "wall_time_secs": 1.5, "retries": 0}}
            }"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();
        assert_eq!(items.len(), 2);
        let fastqc = items.iter().find(|i| i.rule == "fastqc").unwrap();
        assert!(matches!(fastqc.status, NodeStatus::Success));
        assert_eq!(fastqc.duration_ms, Some(1500));
        let align = items.iter().find(|i| i.rule == "align").unwrap();
        assert!(matches!(align.status, NodeStatus::Failed));
    }

    #[test]
    fn terminal_nodes_report_started_at_and_duration() {
        // Issue #1040 P3-3: completed and failed nodes used to report
        // `duration_ms` without `started_at` (and failed nodes no duration at
        // all) because the checkpoint writer dropped the execution
        // timestamps. Both fields must come from the same `rule_runs`
        // record, and fields with no underlying data stay null together.
        let dir = std::env::temp_dir().join("cp-terminal-timing");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["fastqc", "cached"],
                "failed_rules": ["align"],
                "running": ["sort"],
                "benchmarks": {
                    "fastqc": {"rule": "fastqc", "wall_time_secs": 1.5, "retries": 0},
                    "cached": {"rule": "cached", "wall_time_secs": 0.0, "retries": 0, "recorded_as": "outputs up-to-date"}
                },
                "rule_runs": {
                    "fastqc": {"exit_code": 0, "started_at": "2026-01-01T00:00:00Z", "finished_at": "2026-01-01T00:00:01.500Z"},
                    "cached": {"exit_code": 0, "started_at": "2025-12-31T00:00:00Z", "finished_at": "2025-12-31T00:00:01Z"},
                    "align": {"exit_code": 1, "started_at": "2026-01-01T00:01:00Z", "finished_at": "2026-01-01T00:01:02.500Z"}
                }
            }"#,
        );
        let items = load_node_statuses(&dir, "running").unwrap();
        let fastqc = items.iter().find(|i| i.rule == "fastqc").unwrap();
        assert_eq!(
            fastqc.started_at.as_deref(),
            Some("2026-01-01T00:00:00+00:00"),
            "a completed node must carry its execution start"
        );
        assert_eq!(fastqc.duration_ms, Some(1500));
        let align = items.iter().find(|i| i.rule == "align").unwrap();
        assert_eq!(
            align.started_at.as_deref(),
            Some("2026-01-01T00:01:00+00:00"),
            "a failed node must carry its execution start"
        );
        assert_eq!(
            align.duration_ms,
            Some(2500),
            "a failed node's duration derives from the recorded start/end pair"
        );
        // Synthetic "outputs up-to-date" completions did not execute in this
        // run: neither field may be reported, even when a stale record keeps
        // timestamps from an earlier execution.
        let cached = items.iter().find(|i| i.rule == "cached").unwrap();
        assert_eq!(cached.started_at, None);
        assert_eq!(cached.duration_ms, None);
        // A running rule has no recorded start/end yet; a pending rule has
        // no record at all. Both keep sensible nulls.
        let running = items.iter().find(|i| i.rule == "sort").unwrap();
        assert_eq!(running.started_at, None);
        assert_eq!(running.duration_ms, None);
        let all = with_all_rules(
            items,
            &[
                "fastqc".into(),
                "cached".into(),
                "align".into(),
                "sort".into(),
                "pending".into(),
            ],
        );
        let pending = all.iter().find(|i| i.rule == "pending").unwrap();
        assert_eq!(pending.started_at, None);
        assert_eq!(pending.duration_ms, None);
    }

    #[test]
    fn adopted_cluster_benchmark_reports_measured_duration_without_a_local_start() {
        // An adopted cluster completion carries `recorded_as` provenance and
        // a measured wall time; it is not a synthetic placeholder, so the
        // node reports `duration_ms` while `started_at` stays null (no local
        // start timestamp was recorded).
        let dir = std::env::temp_dir().join("cp-adopted-benchmark");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["align"],
                "failed_rules": [],
                "benchmarks": {
                    "align": {"rule": "align", "wall_time_secs": 12.0, "retries": 0, "recorded_as": "adopted from slurm job 101"}
                },
                "rule_runs": {
                    "align": {"exit_code": 0, "finished_at": "2026-01-01T00:00:12Z", "status": "success"}
                }
            }"#,
        );
        let items = load_node_statuses(&dir, "running").unwrap();
        let align = items.iter().find(|i| i.rule == "align").unwrap();
        assert_eq!(align.started_at, None);
        assert_eq!(align.duration_ms, Some(12_000));
    }

    #[test]
    fn running_rules_come_from_execution_log() {
        let dir = std::env::temp_dir().join("cp-test-2");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{"completed_rules": ["fastqc"], "failed_rules": [], "benchmarks": {}}"#,
        );
        fs::write(
            dir.join("execution.log"),
            "Running: align\n✓ fastqc (0.1s)\n",
        )
        .unwrap();
        let items = load_node_statuses(&dir, "running").unwrap();
        let align = items.iter().find(|i| i.rule == "align").unwrap();
        assert!(matches!(align.status, NodeStatus::Running));
        // Without a live run, the same log must not claim anything is running.
        // Pending rules are expressed by absence — the caller merges with the
        // full rule list from the pipeline snapshot.
        let items = load_node_statuses(&dir, "completed").unwrap();
        assert!(!items.iter().any(|i| i.rule == "align"));
    }

    #[test]
    fn rule_runs_exit_code_and_stderr_surface_on_failed_nodes() {
        // #758: the checkpoint persists rich failure data in rule_runs,
        // but the web hardcoded exit_code: None — the frontend already
        // renders a non-null exit code, and the AI assistant needs the
        // stderr tail to answer "why did my rule fail?".
        let dir = std::env::temp_dir().join("cp-rule-runs-exit");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["fastqc"],
                "failed_rules": ["trim"],
                "benchmarks": {},
                "rule_runs": {
                    "fastqc": {"exit_code": 0},
                    "trim": {
                        "exit_code": -1,
                        "stderr_tail": "output pattern contains unbound wildcard {sample}",
                        "stdout_tail": "root cause printed on stdout"
                    }
                }
            }"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();
        let trim = items.iter().find(|i| i.rule == "trim").unwrap();
        assert!(matches!(trim.status, NodeStatus::Failed));
        assert_eq!(trim.exit_code, Some(-1));
        assert_eq!(
            trim.stderr_tail.as_deref(),
            Some("output pattern contains unbound wildcard {sample}")
        );
        assert_eq!(
            trim.stdout_tail.as_deref(),
            Some("root cause printed on stdout"),
            "stdout tail must surface too — root causes live there for some tools (#765)"
        );
        let fastqc = items.iter().find(|i| i.rule == "fastqc").unwrap();
        assert_eq!(fastqc.exit_code, Some(0));
        assert!(fastqc.stderr_tail.is_none());
    }

    #[test]
    fn completed_rule_without_accounting_reports_unknown_not_zero() {
        // #1226 (RB-06): a completed rule whose `rule_runs` record carries no
        // exit code has UNKNOWN accounting — the scheduler never settled it,
        // or the checkpoint predates the field. The old `.or(Some(0))`
        // fabricated a success exit code, contradicting the engine's own
        // "missing accounting is UNKNOWN, never success" contract.
        let dir = std::env::temp_dir().join("cp-unknown-exit");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["settled", "unaccounted", "no_record"],
                "failed_rules": [],
                "benchmarks": {},
                "rule_runs": {
                    "settled": {"exit_code": 0},
                    "unaccounted": {"started_at": "2026-01-01T00:00:00Z"}
                }
            }"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();

        let settled = items.iter().find(|i| i.rule == "settled").unwrap();
        assert_eq!(
            settled.exit_code,
            Some(0),
            "a recorded exit 0 is real evidence and must survive"
        );

        let unaccounted = items.iter().find(|i| i.rule == "unaccounted").unwrap();
        assert!(matches!(unaccounted.status, NodeStatus::Success));
        assert_eq!(
            unaccounted.exit_code, None,
            "a record without an exit code is UNKNOWN, not a fabricated 0"
        );

        let no_record = items.iter().find(|i| i.rule == "no_record").unwrap();
        assert_eq!(
            no_record.exit_code, None,
            "no rule_runs record at all is UNKNOWN, not a fabricated 0"
        );
    }

    #[test]
    fn synthetic_up_to_date_rule_is_not_alarmed() {
        // #324 F-1: a synthetic up-to-date row did not execute in this run and
        // must stay Success with no exit evidence — the #1226 change must not
        // turn it into a failure or invent an exit code for it.
        let dir = std::env::temp_dir().join("cp-synthetic-unknown");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["cached"],
                "failed_rules": [],
                "benchmarks": {
                    "cached": {"rule": "cached", "wall_time_secs": 0.0,
                               "retries": 0, "recorded_as": "outputs up-to-date"}
                },
                "rule_runs": {"cached": {"exit_code": 0}}
            }"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();
        let cached = items.iter().find(|i| i.rule == "cached").unwrap();
        assert!(matches!(cached.status, NodeStatus::Success));
        assert_eq!(
            cached.duration_ms, None,
            "synthetic rows report no fake duration"
        );
        assert_eq!(cached.started_at, None);
    }

    #[test]
    fn missing_checkpoint_yields_empty() {
        let dir = std::env::temp_dir().join("cp-test-3");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(load_node_statuses(&dir, "completed").unwrap().is_empty());
    }

    /// A pre-planted FIFO at the checkpoint path must produce a structured
    /// error, never a hang or an empty 200 (issue #1520 OPT-05): the stat-first
    /// core reader refuses a non-regular file before opening it, and this
    /// module surfaces that refusal instead of swallowing it.
    #[cfg(unix)]
    #[test]
    fn non_regular_checkpoint_is_a_structured_error() {
        let dir = std::env::temp_dir().join("cp-fifo-checkpoint");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".oxo-flow")).unwrap();
        let fifo = CheckpointState::default_path(&dir);
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo available on unix");
        assert!(status.success());
        // The call must return (not hang on a writer-less FIFO open) with an
        // error the handler can map to a structured failure.
        assert!(
            load_node_statuses(&dir, "running").is_err(),
            "a non-regular checkpoint must surface as an error, not empty Ok"
        );
    }

    /// A corrupt (existing, regular) checkpoint surfaces the parse error too
    /// — the same structured-failure contract as the FIFO case.
    #[test]
    fn corrupt_checkpoint_is_a_structured_error() {
        let dir = std::env::temp_dir().join("cp-corrupt-checkpoint");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(&dir, "{ not valid json ");
        assert!(
            load_node_statuses(&dir, "running").is_err(),
            "a corrupt checkpoint must surface as an error, not empty Ok"
        );
    }

    #[test]
    fn read_tail_bounded_returns_whole_small_file() {
        let dir = std::env::temp_dir().join("cp-tail-small");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("execution.log"), "line one\nline two\n").unwrap();
        assert_eq!(
            read_tail_bounded(&dir.join("execution.log"), 256 * 1024),
            "line one\nline two\n"
        );
    }

    #[test]
    fn read_tail_bounded_reads_only_the_tail_window() {
        let dir = std::env::temp_dir().join("cp-tail-window");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let big = "x".repeat(4096);
        let mut log = String::new();
        for i in 0..100 {
            log.push_str(&format!("{big} line {i}\n"));
        }
        fs::write(dir.join("execution.log"), &log).unwrap();
        let tail = read_tail_bounded(&dir.join("execution.log"), 8192);
        // Bounded well under the file size…
        assert!(tail.len() <= 8192, "tail is {} bytes", tail.len());
        // …starts on a whole line (no torn prefix)…
        assert!(tail.starts_with("xxxx"));
        // …and carries the newest content.
        assert!(tail.contains("line 99"));
        assert!(!tail.contains("line 0\n"));
    }

    #[test]
    fn read_tail_bounded_missing_file_is_empty() {
        let dir = std::env::temp_dir().join("cp-tail-missing");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            read_tail_bounded(&dir.join("execution.log"), 256 * 1024),
            ""
        );
    }

    #[test]
    fn abort_killed_siblings_surface_as_skipped_not_pending() {
        // #767: the CLI records abort-killed siblings in rule_runs with
        // status "cancelled" but in none of the completed/failed/when
        // sets — the web showed them Pending forever (inflating
        // pending_nodes and the ETA).
        let dir = std::env::temp_dir().join("cp-cancelled-siblings");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["fastqc"],
                "failed_rules": ["trim"],
                "benchmarks": {},
                "rule_runs": {
                    "trim": {"exit_code": 1},
                    "align": {
                        "status": "cancelled",
                        "skip_reason": "run aborted before this rule finished — required rule 'trim' failed"
                    }
                }
            }"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();
        let align = items
            .iter()
            .find(|i| i.rule == "align")
            .expect("abort-killed sibling must appear");
        assert!(
            matches!(align.status, NodeStatus::Skipped),
            "abort-killed sibling must be Skipped, not absent/Pending: {:?}",
            align.status
        );
        let trim = items.iter().find(|i| i.rule == "trim").unwrap();
        assert!(matches!(trim.status, NodeStatus::Failed));

        // The shared classification names WHY the derivation skipped the
        // sibling, so consumers (the WES task projection) never present
        // abort collateral as a success.
        let ck = load_checkpoint(&dir).unwrap();
        assert_eq!(
            skip_class(&ck, "align", "completed"),
            Some(SkipClass::AbortCollateral)
        );
        // The failed rule itself is not skipped, and a run-level cancel
        // derives NodeStatus::Cancelled (not Skipped) for the same record.
        assert_eq!(skip_class(&ck, "trim", "completed"), None);
        assert_eq!(skip_class(&ck, "align", "cancelled"), None);
    }

    /// `Skipped` has two producers and neither is "the rule succeeded":
    /// a `when` gate that never fired, and abort collateral. A genuine
    /// up-to-date resume completion derives Success and is never skipped —
    /// this pins the classification that lets consumers tell them apart.
    #[test]
    fn skip_class_distinguishes_when_gates_abort_collateral_and_reuse() {
        use oxo_flow_core::executor::checkpoint::BenchmarkRecord;

        let mut ck = CheckpointState::new();
        ck.when_verdicts.insert("gated".into(), false);
        ck.completed_rules.insert("reused".into());
        ck.rule_runs.insert(
            "reused".into(),
            RuleRunRecord {
                status: Some("success".into()),
                exit_code: Some(0),
                ..RuleRunRecord::default()
            },
        );
        ck.benchmarks.insert(
            "reused".into(),
            BenchmarkRecord {
                rule: "reused".into(),
                wall_time_secs: 0.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: Some("outputs up-to-date".into()),
            },
        );
        ck.rule_runs.insert(
            "killed".into(),
            RuleRunRecord {
                status: Some("cancelled".into()),
                skip_reason: Some(
                    "run aborted before this rule finished — required rule 'x' failed".into(),
                ),
                ..RuleRunRecord::default()
            },
        );

        assert_eq!(
            skip_class(&ck, "gated", "running"),
            Some(SkipClass::WhenGated)
        );
        assert_eq!(
            skip_class(&ck, "killed", "failed"),
            Some(SkipClass::AbortCollateral)
        );
        assert_eq!(
            skip_class(&ck, "reused", "completed"),
            None,
            "an up-to-date resume completion is Success, never Skipped"
        );
        let items = node_statuses_from_parts(&ck, "completed", None);
        let reused = items.iter().find(|i| i.rule == "reused").unwrap();
        assert_eq!(
            reused.status,
            NodeStatus::Success,
            "the SPA derivation keeps reporting reused work as Success"
        );
    }

    #[test]
    fn legacy_cancelled_entry_without_status_field_surfaces_as_skipped() {
        // Pre-#498 checkpoints record aborts as skip_reason + no exit_code
        // without the status field — the same Skipped surfacing applies.
        let dir = std::env::temp_dir().join("cp-cancelled-legacy");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": [],
                "failed_rules": ["trim"],
                "benchmarks": {},
                "rule_runs": {
                    "align": {
                        "skip_reason": "run aborted before this rule finished — required rule 'trim' failed"
                    }
                }
            }"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();
        let align = items.iter().find(|i| i.rule == "align").unwrap();
        assert!(
            matches!(align.status, NodeStatus::Skipped),
            "{:?}",
            align.status
        );
        // The legacy marker classifies as abort collateral too — a consumer
        // must not present it as a success.
        let ck = load_checkpoint(&dir).unwrap();
        assert_eq!(
            skip_class(&ck, "align", "completed"),
            Some(SkipClass::AbortCollateral)
        );
    }

    #[test]
    fn when_skipped_rules_surface_as_skipped_not_pending() {
        // #739: the executor records only `when_verdicts[name] = false` for
        // a gated-off rule — no completed/failed entry. The web status and
        // DAG views must show Skipped, not a forever-Pending node that
        // inflates pending_nodes and the ETA.
        let dir = std::env::temp_dir().join("cp-when-skip");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["align"],
                "failed_rules": [],
                "benchmarks": {},
                "when_verdicts": {"qc": false}
            }"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();
        let qc = items
            .iter()
            .find(|i| i.rule == "qc")
            .expect("when-skipped rule must appear");
        assert!(matches!(qc.status, NodeStatus::Skipped), "{:?}", qc.status);
    }

    #[test]
    fn running_rules_prefer_checkpoint_set_over_log_scan() {
        // #734: the persisted in-flight set (#685) is authoritative — the
        // polled path must not buffer the log at all when it is present.
        // The stale `Running: align` line in the log must also lose to the
        // completed entry instead of resurrecting a phantom Running node.
        let dir = std::env::temp_dir().join("cp-running-prefer");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["align"],
                "failed_rules": [],
                "benchmarks": {},
                "running": ["samtools_sort"]
            }"#,
        );
        fs::write(
            dir.join("execution.log"),
            "Running: align\n✓ align\nRunning: samtools_sort\n",
        )
        .unwrap();
        let items = load_node_statuses(&dir, "running").unwrap();
        let align = items.iter().find(|i| i.rule == "align").unwrap();
        assert!(
            matches!(align.status, NodeStatus::Success),
            "stale log line must not resurrect a completed rule: {:?}",
            align.status
        );
        let sort = items.iter().find(|i| i.rule == "samtools_sort").unwrap();
        assert!(matches!(sort.status, NodeStatus::Running));
    }

    #[test]
    fn read_head_bounded_returns_whole_lines_from_the_head() {
        let dir = std::env::temp_dir().join("cp-head-bounded");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let log = "first line\nsecond line\nthird line\n";
        fs::write(dir.join("execution.log"), log).unwrap();
        // A window far larger than the file yields the whole content.
        assert_eq!(read_head_bounded(&dir.join("execution.log"), 4096), log);
        // A tiny window ends on a whole line, never a torn record.
        let head = read_head_bounded(&dir.join("execution.log"), 20);
        assert!(head.ends_with('\n'), "no torn line: {head:?}");
        assert!(head.starts_with("first line"));
        // Missing file → empty.
        assert_eq!(read_head_bounded(&dir.join("absent.log"), 4096), "");
    }

    #[test]
    fn when_gated_failed_entries_show_as_skipped() {
        // Issue #690: a stale failed_rules entry whose recorded when-verdict
        // is false was gated off, not failed — the web view must show
        // Skipped, matching the CLI's dry-run tally, not an alarming Failed.
        let dir = std::env::temp_dir().join("cp-test-690");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["fastqc"],
                "failed_rules": ["primers_map_primers", "align"],
                "when_verdicts": {"primers_map_primers": false},
                "benchmarks": {}
            }"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();
        let gated = items
            .iter()
            .find(|i| i.rule == "primers_map_primers")
            .unwrap();
        assert!(matches!(gated.status, NodeStatus::Skipped));
        let real = items.iter().find(|i| i.rule == "align").unwrap();
        assert!(matches!(real.status, NodeStatus::Failed));
    }

    #[test]
    fn with_all_rules_fills_pending_entries() {
        let dir = std::env::temp_dir().join("cp-test-4");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{"completed_rules": ["a"], "failed_rules": [], "benchmarks": {}}"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();
        let all = with_all_rules(items, &["a".into(), "b".into(), "c".into()]);
        assert_eq!(all.len(), 3);
        let statuses: Vec<&NodeStatus> = all.iter().map(|i| &i.status).collect();
        assert!(matches!(statuses[0], NodeStatus::Success));
        assert!(matches!(statuses[1], NodeStatus::Pending));
        assert!(matches!(statuses[2], NodeStatus::Pending));
    }

    #[test]
    fn stale_when_false_entries_render_skipped_not_failed() {
        // Issue #690: a checkpoint written by an older version keeps a
        // when-gated rule in failed_rules even though the gate evaluated
        // to false — it must surface as Skipped, never as ✗ Failed.
        let dir = std::env::temp_dir().join("cp-test-5");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": [],
                "failed_rules": ["align", "real_fail"],
                "when_verdicts": {"align": false},
                "benchmarks": {}
            }"#,
        );
        let items = load_node_statuses(&dir, "completed").unwrap();
        let align = items.iter().find(|i| i.rule == "align").unwrap();
        assert!(matches!(align.status, NodeStatus::Skipped));
        let real_fail = items.iter().find(|i| i.rule == "real_fail").unwrap();
        assert!(matches!(real_fail.status, NodeStatus::Failed));
    }

    /// Report finding P-F4: cancelling a run kills the in-flight rule. The
    /// checkpoint shows it in failed_rules with no exit code (the CLI never
    /// reached its own demote-to-cancelled reconciliation), and the web used
    /// to report it as `failed`. With the run record cancelled, the node is
    /// `cancelled` — the cancel is the cause, not a rule failure.
    #[test]
    fn cancelled_run_maps_killed_rule_to_cancelled_not_failed() {
        let dir = std::env::temp_dir().join("cp-run-cancelled-killed");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": ["fastqc"],
                "failed_rules": ["sleep"],
                "benchmarks": {},
                "rule_runs": {"sleep": {}}
            }"#,
        );
        let items = load_node_statuses(&dir, "cancelled").unwrap();
        let killed = items.iter().find(|i| i.rule == "sleep").unwrap();
        assert!(
            matches!(killed.status, NodeStatus::Cancelled),
            "killed rule must be Cancelled: {:?}",
            killed.status
        );
        assert_eq!(killed.exit_code, None);
        let done = items.iter().find(|i| i.rule == "fastqc").unwrap();
        assert!(matches!(done.status, NodeStatus::Success));
    }

    /// A genuine failure that happened BEFORE the cancel keeps its exit
    /// code and must stay `failed` — cancellation must not launder real
    /// failures (report finding P-F4).
    #[test]
    fn cancelled_run_keeps_genuine_failure_failed() {
        let dir = std::env::temp_dir().join("cp-run-cancelled-real-fail");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": [],
                "failed_rules": ["align"],
                "benchmarks": {},
                "rule_runs": {"align": {"exit_code": 1, "stderr_tail": "boom"}}
            }"#,
        );
        let items = load_node_statuses(&dir, "cancelled").unwrap();
        let failed = items.iter().find(|i| i.rule == "align").unwrap();
        assert!(
            matches!(failed.status, NodeStatus::Failed),
            "a recorded exit code is a real failure: {:?}",
            failed.status
        );
        assert_eq!(failed.exit_code, Some(1));
        assert_eq!(failed.stderr_tail.as_deref(), Some("boom"));
    }

    /// The CLI's own abort-cancelled records (status "cancelled", not in
    /// failed_rules) follow the same run-level vocabulary: Cancelled when
    /// the run was cancelled, Skipped when it failed.
    #[test]
    fn cancelled_run_maps_rule_runs_cancelled_entries_to_cancelled() {
        let dir = std::env::temp_dir().join("cp-run-cancelled-siblings");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        write_checkpoint(
            &dir,
            r#"{
                "completed_rules": [],
                "failed_rules": [],
                "benchmarks": {},
                "rule_runs": {
                    "align": {
                        "status": "cancelled",
                        "skip_reason": "run cancelled by operator"
                    }
                }
            }"#,
        );
        let cancelled = load_node_statuses(&dir, "cancelled").unwrap();
        let align = cancelled.iter().find(|i| i.rule == "align").unwrap();
        assert!(matches!(align.status, NodeStatus::Cancelled));
        // Same checkpoint on a FAILED run: abort collateral stays Skipped,
        // so the failed-run view does not grow a cancelled vocabulary.
        let failed = load_node_statuses(&dir, "failed").unwrap();
        let align = failed.iter().find(|i| i.rule == "align").unwrap();
        assert!(matches!(align.status, NodeStatus::Skipped));
    }
}

#[cfg(test)]
mod aggregation_tests {
    use super::*;

    fn item(rule: &str, status: NodeStatus) -> NodeStatusItem {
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
    fn wildcard_instances_aggregate_onto_base_rule() {
        // The exact scenario of issue #79 P1-03: checkpoint holds expanded
        // instance names, the snapshot DAG holds the base name.
        let items = vec![
            item("qc_S1", NodeStatus::Success),
            item("qc_S2", NodeStatus::Success),
        ];
        let all = with_all_rules(items, &["qc".into(), "report".into()]);
        assert_eq!(all.len(), 2);
        let qc = all.iter().find(|i| i.rule == "qc").unwrap();
        assert_eq!(qc.status, NodeStatus::Success);
        let report = all.iter().find(|i| i.rule == "report").unwrap();
        assert_eq!(report.status, NodeStatus::Pending);
    }

    #[test]
    fn partial_instance_failure_marks_rule_failed() {
        let items = vec![
            item("qc_S1", NodeStatus::Success),
            item("qc_S2", NodeStatus::Failed),
        ];
        let all = with_all_rules(items, &["qc".into()]);
        assert_eq!(all[0].status, NodeStatus::Failed);
    }

    #[test]
    fn running_instance_marks_rule_running() {
        let items = vec![
            item("qc_S1", NodeStatus::Success),
            item("qc_S2", NodeStatus::Running),
        ];
        let all = with_all_rules(items, &["qc".into()]);
        assert_eq!(all[0].status, NodeStatus::Running);
    }

    #[test]
    fn cancelled_instance_outranks_success_in_aggregation() {
        // A partly-run wildcard rule was interrupted: showing Success for
        // the base rule would hide the cancellation of its other instances.
        let items = vec![
            item("qc_S1", NodeStatus::Success),
            item("qc_S2", NodeStatus::Cancelled),
        ];
        let all = with_all_rules(items, &["qc".into()]);
        assert_eq!(all[0].status, NodeStatus::Cancelled);
        // A genuine failure still outranks the cancellation.
        let items = vec![
            item("qc_S1", NodeStatus::Failed),
            item("qc_S2", NodeStatus::Cancelled),
        ];
        let all = with_all_rules(items, &["qc".into()]);
        assert_eq!(all[0].status, NodeStatus::Failed);
    }

    #[test]
    fn longest_base_rule_wins_attribution() {
        // `qc_fast_S1` must belong to `qc_fast`, never to `qc`.
        let items = vec![item("qc_fast_S1", NodeStatus::Success)];
        let all = with_all_rules(items, &["qc".into(), "qc_fast".into()]);
        let qc = all.iter().find(|i| i.rule == "qc").unwrap();
        assert_eq!(qc.status, NodeStatus::Pending);
        let fast = all.iter().find(|i| i.rule == "qc_fast").unwrap();
        assert_eq!(fast.status, NodeStatus::Success);
    }

    #[test]
    fn unknown_instances_are_kept_not_dropped() {
        // Rule removed from the workflow after the run — its checkpoint rows
        // must not silently disappear.
        let items = vec![item("deleted_rule_S1", NodeStatus::Success)];
        let all = with_all_rules(items, &["kept".into()]);
        assert!(all.iter().any(|i| i.rule == "deleted_rule_S1"));
        assert!(all.iter().any(|i| i.rule == "kept"));
    }
}

/// Benchmark records from the run's checkpoint (empty when unavailable) —
/// the `actual` side of resource-bottleneck detection (issue #67 §4).
pub fn load_benchmarks(
    run_dir: &Path,
) -> BTreeMap<String, oxo_flow_core::executor::checkpoint::BenchmarkRecord> {
    load_web_checkpoint(run_dir)
        .map(|opt| opt.map(|ck| ck.benchmarks).unwrap_or_default())
        .unwrap_or_default()
}

/// Load the run's sampled resource telemetry from `workdir/metrics.jsonl`
/// (written by the executor's per-run sampler, issue #82 P1-2). Returns
/// JSON samples in chronological order: `{ts, memory_mb, cpu_pct,
/// processes}`. An absent or unreadable file yields an empty list — the
/// monitor then shows "no telemetry" instead of fabricated numbers.
///
/// Returns only the newest `max_bytes` of the telemetry file. Telemetry
/// grows once per sample for the whole run lifetime and status endpoints
/// re-read it on every poll, so the read is bounded. When truncated, the
/// leading partial line is skipped and only whole lines within the window
/// are returned (chronological order preserved).
pub fn load_metrics_bounded(run_dir: &Path, max_bytes: u64) -> Vec<serde_json::Value> {
    read_tail_bounded(&run_dir.join("metrics.jsonl"), max_bytes)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .collect()
}

/// Read at most the first `max_bytes` of a file (issue #734): the head
/// window is where run-start artifacts live — the dry-run preview JSON and
/// the invalidation summary print before any rule executes, so a tail
/// window would miss them in a long log. The window ends on a whole line.
/// A missing, unreadable, or non-regular file yields an empty string.
pub fn read_head_bounded(path: &Path, max_bytes: u64) -> String {
    // symlink_metadata + O_NOFOLLOW + parent gate: the workdir is
    // tenant-writable (issue #1520 third delta).
    if !parent_dir_is_real(path) || !oxo_flow_core::result::is_regular_file_nofollow(path) {
        return String::new();
    }
    let Ok(file) = oxo_flow_core::result::open_read_nofollow(path) else {
        return String::new();
    };
    let mut content = String::new();
    {
        use std::io::Read;
        if std::io::BufReader::new(file)
            .take(max_bytes)
            .read_to_string(&mut content)
            .is_err()
        {
            return String::new();
        }
    }
    // End on a whole line so consumers never see a torn final record.
    match content.rfind('\n') {
        Some(i) => content[..=i].to_owned(),
        None => content,
    }
}

/// Newest `execution.log` window every deterministic diagnostics surface
/// reads: `/api/runs/{id}/diagnostics`, the run report (and its Q&A/visualize
/// consumers), and the AI explain path. One constant so the caps cannot
/// diverge (audit F8e: 256 KiB in the execution handlers vs 1 MiB in AI
/// explain). Classification keys off trailing error context; the full log
/// stays on `GET /api/runs/{id}/logs`.
pub const DIAGNOSTICS_LOG_TAIL_BYTES: u64 = 256 * 1024;

/// Read at most the newest `max_bytes` of a file, seeking to the tail
/// first so a multi-gigabyte log is never buffered whole (issue #710).
/// When the window starts mid-line the torn first line is dropped, so
/// consumers only ever see whole lines. A missing, unreadable, or
/// non-regular file (FIFO/socket/device — `File::open` would block on a
/// writer-less FIFO, #695 family) yields an empty string.
///
/// A thin alias over the shared core reader
/// ([`oxo_flow_core::result::read_tail_bounded`]): the implementation moved
/// there in issue #1520 OPT-02 so core (sidecar readers) and web (log
/// windows) share one stat-first bounded read instead of retyping it. The
/// web call sites keep this name.
pub fn read_tail_bounded(path: &Path, max_bytes: u64) -> String {
    // The web wrapper is used ONLY by root-side readers of the
    // tenant-writable workdir (log windows, diagnostics, AI/chat context,
    // metrics), so it selects the no-follow variant and gates the parent
    // directory too; the CLI's `oxo_flow_core::result::read_tail_bounded`
    // keeps following symlinks for ordinary user input (issue #1520 third
    // delta).
    if !parent_dir_is_real(path) {
        return String::new();
    }
    oxo_flow_core::result::read_tail_bounded_nofollow(path, max_bytes)
}
