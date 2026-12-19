//! Shared run-result counting contract (issue #1655).
//!
//! The local scheduler, the cluster driver path, interrupt teardown, and the
//! workflow terminal hooks all report the same [`RunCounts`]. A terminal rule
//! outcome contributes to exactly one primary bucket (`succeeded`, `skipped`,
//! `failed`, or `non_required_failed`), and a blocked rule additionally
//! increments `blocked`:
//!
//! - a failed (or cancelled/timed-out) rule counts in `failed` or
//!   `non_required_failed` by its `required` flag;
//! - a `when`-gated false skip, an up-to-date skip, or any other legitimate
//!   skip counts only in `skipped` — it does not block its dependents;
//! - a rule blocked by a failed upstream dependency counts in `skipped` +
//!   `blocked` regardless of its own `required` flag (the `required = false`
//!   best-effort case is the same primary bucket);
//! - a required non-optional rule blocked by a skipped-optional chain counts
//!   in `failed` + `blocked` (issue #1624); a best-effort (`required = false`)
//!   dependent of such a chain stays `skipped` + `blocked`.

use oxo_flow_core::config::WorkflowConfig;
use oxo_flow_core::executor::process::{
    SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM, SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM,
};
use oxo_flow_core::executor::{JobRecord, JobStatus};

/// Terminal run counters shared by the `--json` summary, workflow terminal
/// hooks, and both execution paths. Grouped so the summary emitter stays under
/// clippy's argument-count lint.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RunCounts {
    pub(crate) succeeded: usize,
    pub(crate) skipped: usize,
    pub(crate) failed: usize,
    pub(crate) non_required_failed: usize,
    pub(crate) blocked: usize,
}

/// Why a rule was blocked by an upstream dependency.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BlockedCause {
    /// A required or best-effort rule blocked because an upstream failed:
    /// mirrored as `skipped` + `blocked`.
    FailedUpstream,
    /// A rule blocked because an optional producer skipped for missing inputs
    /// (issue #1624). A required dependent becomes `failed` + `blocked`; a
    /// `required = false` dependent stays `skipped` + `blocked`.
    SkippedOptional,
}

/// Primary counter bucket a terminal outcome contributes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OutcomeBucket {
    Succeeded,
    Skipped,
    Failed,
    NonRequiredFailed,
}

/// Counting effect of one terminal rule outcome under the shared contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OutcomeCount {
    pub(crate) bucket: OutcomeBucket,
    pub(crate) blocked: bool,
}

impl OutcomeCount {
    const fn new(bucket: OutcomeBucket, blocked: bool) -> Self {
        Self { bucket, blocked }
    }
}

/// Whether a rule is required; unknown rules default to required (matching the
/// local scheduler's long-standing attribution).
pub(crate) fn rule_required(config: &WorkflowConfig, rule: &str) -> bool {
    config.get_rule(rule).is_none_or(|r| r.required)
}

/// Whether a rule is optional (`optional = true` / `"any"`). Shared by local
/// dispatch and transitive propagation so the two optional exemptions cannot
/// drift (issue #1655 review).
pub(crate) fn rule_optional(config: &WorkflowConfig, rule: &str) -> bool {
    config
        .get_rule(rule)
        .is_some_and(|r| r.optional.is_optional())
}

/// Whether a blocked rule's primary bucket is `failed` (a required,
/// non-optional rule blocked by a skipped-optional chain, #1624) rather than
/// `skipped` (best-effort, optional-exempt, or failed-upstream blocking).
pub(crate) fn blocked_rule_counts_as_required(config: &WorkflowConfig, rule: &str) -> bool {
    rule_required(config, rule) && !rule_optional(config, rule)
}

/// Whether a record is a fail-fast collateral cancellation (incomplete, not
/// failed — issues #498/#1655).
pub(crate) fn is_fail_fast_collateral_cancel(record: &JobRecord) -> bool {
    oxo_flow_core::executor::process::is_fail_fast_collateral_cancel(
        &record.status,
        record.skip_reason.as_deref(),
    )
}

/// Whether a raw status + skip-reason pair is a fail-fast collateral
/// cancellation (shared by record and checkpoint-derived classification).
pub(crate) fn is_fail_fast_cancellation(status: &JobStatus, skip_reason: Option<&str>) -> bool {
    oxo_flow_core::executor::process::is_fail_fast_collateral_cancel(status, skip_reason)
}

/// Classify a blocked rule into its primary bucket plus the `blocked` counter.
pub(crate) fn blocked_outcome(required: bool, cause: BlockedCause) -> OutcomeCount {
    let bucket = match cause {
        BlockedCause::FailedUpstream => OutcomeBucket::Skipped,
        BlockedCause::SkippedOptional if required => OutcomeBucket::Failed,
        BlockedCause::SkippedOptional => OutcomeBucket::Skipped,
    };
    OutcomeCount::new(bucket, true)
}

/// Recognize a blocked-rule skip reason. `SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM`
/// also covers the #1624 diagnostic detail that appends the skip chain.
pub(crate) fn blocked_cause(reason: Option<&str>) -> Option<BlockedCause> {
    let reason = reason?;
    if reason == SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM {
        Some(BlockedCause::FailedUpstream)
    } else if reason.starts_with(SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM) {
        Some(BlockedCause::SkippedOptional)
    } else {
        None
    }
}

/// Classify a raw status + skip reason into the shared counting contract.
///
/// Returns `None` for non-terminal statuses and for fail-fast collateral
/// cancellations (incomplete, never counted as failures — issues #498/#1655).
pub(crate) fn classify_status_outcome(
    status: &JobStatus,
    skip_reason: Option<&str>,
    required: bool,
) -> Option<OutcomeCount> {
    if is_fail_fast_cancellation(status, skip_reason) {
        return None;
    }
    match status {
        JobStatus::Success => Some(OutcomeCount::new(OutcomeBucket::Succeeded, false)),
        JobStatus::Failed | JobStatus::Cancelled | JobStatus::TimedOut => Some(OutcomeCount::new(
            if required {
                OutcomeBucket::Failed
            } else {
                OutcomeBucket::NonRequiredFailed
            },
            false,
        )),
        JobStatus::Skipped => Some(match blocked_cause(skip_reason) {
            Some(cause) => blocked_outcome(required, cause),
            None => OutcomeCount::new(OutcomeBucket::Skipped, false),
        }),
        JobStatus::Pending | JobStatus::Running => None,
    }
}

/// Classify one terminal job record into the shared counting contract.
pub(crate) fn classify_record_outcome(record: &JobRecord, required: bool) -> Option<OutcomeCount> {
    classify_status_outcome(&record.status, record.skip_reason.as_deref(), required)
}

/// Parse a checkpoint `rule_runs.status` string into a [`JobStatus`] for the
/// shared classification (issue #1655 review SHOULD-FIX 6).
pub(crate) fn status_from_rule_run(status: &str) -> Option<JobStatus> {
    match status {
        "success" | "completed" => Some(JobStatus::Success),
        "failed" => Some(JobStatus::Failed),
        "cancelled" => Some(JobStatus::Cancelled),
        "skipped" => Some(JobStatus::Skipped),
        "timed_out" => Some(JobStatus::TimedOut),
        _ => None,
    }
}

impl RunCounts {
    /// Apply one classified terminal outcome.
    pub(crate) fn record_outcome(&mut self, outcome: OutcomeCount) {
        match outcome.bucket {
            OutcomeBucket::Succeeded => self.succeeded += 1,
            OutcomeBucket::Skipped => self.skipped += 1,
            OutcomeBucket::Failed => self.failed += 1,
            OutcomeBucket::NonRequiredFailed => self.non_required_failed += 1,
        }
        if outcome.blocked {
            self.blocked += 1;
        }
    }
}

/// Human-readable counter body shared by the `Done:` / `Cluster:` terminal
/// summaries: one consistent field order with non-required failures and the
/// blocked total appended only when nonzero (issue #1655).
pub(crate) fn human_counts_body(counts: &RunCounts) -> String {
    let mut line = format!(
        "{} succeeded, {} skipped, {} failed",
        counts.succeeded, counts.skipped, counts.failed
    );
    if counts.non_required_failed > 0 {
        line.push_str(&format!(
            ", {} non-required failed",
            counts.non_required_failed
        ));
    }
    if counts.blocked > 0 {
        line.push_str(&format!(", {} blocked", counts.blocked));
    }
    line
}

/// Human-readable reason for a failed rule, shared by the local failure
/// summary and the cluster summary so the two paths render identically.
pub(crate) fn failure_reason(record: &JobRecord, required: bool) -> String {
    let mut reason = String::new();
    if let Some(code) = record.exit_code {
        reason.push_str(&format!("exit code {code}"));
    }
    if let Some(ref stderr) = record.stderr
        && let Some(last) = stderr.trim().lines().next_back().filter(|l| !l.is_empty())
    {
        if !reason.is_empty() {
            reason.push_str(" — ");
        }
        reason.push_str(last);
    }
    if reason.is_empty() {
        reason.push_str(
            record
                .skip_reason
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("failed"),
        );
    }
    if record.retries > 0 {
        reason.push_str(&format!(
            " (after {} retr{})",
            record.retries,
            if record.retries == 1 { "y" } else { "ies" }
        ));
    }
    if !required {
        reason.push_str(" (non-required)");
    }
    reason
}

/// Render a blocked rule's dependency detail. A bare dependency name renders
/// as `depends on 'dep'` (matching the local summary); a raw skip reason is
/// shown as-is when no dependency name is available.
pub(crate) fn blocked_detail_display(detail: &str) -> String {
    let detail = detail.trim();
    if detail.is_empty() {
        "blocked by an upstream dependency".to_string()
    } else if detail.starts_with("blocked by ") {
        detail.to_string()
    } else {
        format!("depends on '{detail}'")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(status: JobStatus, skip_reason: Option<&str>) -> JobRecord {
        JobRecord {
            selected_backend: None,
            resources: None,
            signal: None,
            rule: "r".to_string(),
            status,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: skip_reason.map(str::to_string),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
        }
    }

    fn apply(record: &JobRecord, required: bool) -> RunCounts {
        let mut counts = RunCounts::default();
        counts.record_outcome(
            classify_record_outcome(record, required).expect("terminal record must classify"),
        );
        counts
    }

    #[test]
    fn success_and_when_skip_take_single_primary_buckets() {
        assert_eq!(
            apply(&record(JobStatus::Success, None), true),
            RunCounts {
                succeeded: 1,
                ..Default::default()
            }
        );
        let when_skip = record(
            JobStatus::Skipped,
            Some(oxo_flow_core::executor::process::SKIP_REASON_CONDITION_FALSE),
        );
        assert_eq!(
            apply(&when_skip, true),
            RunCounts {
                skipped: 1,
                ..Default::default()
            },
            "a when-gated skip is skipped, never blocked"
        );
    }

    #[test]
    fn failed_upstream_blocked_rule_counts_skipped_and_blocked() {
        let blocked = record(
            JobStatus::Skipped,
            Some(SKIP_REASON_BLOCKED_BY_FAILED_UPSTREAM),
        );
        for required in [true, false] {
            assert_eq!(
                apply(&blocked, required),
                RunCounts {
                    skipped: 1,
                    blocked: 1,
                    ..Default::default()
                },
                "failed-upstream blocking is skipped+blocked for required={required}"
            );
        }
    }

    #[test]
    fn skipped_optional_blocked_required_counts_failed_and_blocked() {
        let blocked = record(
            JobStatus::Skipped,
            Some(SKIP_REASON_BLOCKED_BY_SKIPPED_UPSTREAM),
        );
        assert_eq!(
            apply(&blocked, true),
            RunCounts {
                failed: 1,
                blocked: 1,
                ..Default::default()
            }
        );
        assert_eq!(
            apply(&blocked, false),
            RunCounts {
                skipped: 1,
                blocked: 1,
                ..Default::default()
            },
            "a best-effort dependent stays best-effort"
        );
        // The #1624 diagnostic detail form (which appends the skip chain)
        // classifies as the same skipped-optional cause.
        let detailed = record(
            JobStatus::Skipped,
            Some(
                "blocked by skipped upstream dependency 'mid' (optional rule 'opt' skipped: \
                 optional inputs missing)",
            ),
        );
        assert_eq!(
            apply(&detailed, true),
            RunCounts {
                failed: 1,
                blocked: 1,
                ..Default::default()
            }
        );
    }

    #[test]
    fn failed_cancelled_timed_out_follow_the_required_bucket() {
        for status in [JobStatus::Failed, JobStatus::Cancelled, JobStatus::TimedOut] {
            assert_eq!(
                apply(&record(status, None), true),
                RunCounts {
                    failed: 1,
                    ..Default::default()
                },
                "{status:?} required"
            );
            assert_eq!(
                apply(&record(status, None), false),
                RunCounts {
                    non_required_failed: 1,
                    ..Default::default()
                },
                "non-required"
            );
        }
    }

    #[test]
    fn failure_reason_shared_shape_matches_local_contract() {
        let mut rec = record(JobStatus::Failed, None);
        rec.exit_code = Some(7);
        rec.stderr = Some("line one\nlast line\n".to_string());
        rec.retries = 1;
        assert_eq!(
            failure_reason(&rec, true),
            "exit code 7 — last line (after 1 retry)"
        );
        assert_eq!(
            failure_reason(&rec, false),
            "exit code 7 — last line (after 1 retry) (non-required)"
        );
        let interrupted = record(JobStatus::Failed, Some("interrupted by SIGTERM"));
        assert_eq!(failure_reason(&interrupted, true), "interrupted by SIGTERM");
    }
}
