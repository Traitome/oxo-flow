//! Monitor Agent — watches pipeline execution, predicts failures, generates alerts.
//!
//! Resource monitoring: CPU/Mem/Disk trends, OOM prediction, timeout prediction
//! Progress tracking: Done/pending/failed, ETA computation
//! Log analysis: stderr real-time, known error pattern matching
//! Decision engine: info -> warn -> alert -> critical with escalation

use super::types::*;
use crate::domains::execution::diagnostics::{DiagnosticsEngine, ErrorCategory};
use chrono::Utc;

/// Execution status of a single rule/node.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct NodeExecutionStatus {
    pub rule: String,
    pub status: String,
    pub duration_ms: Option<i64>,
    pub exit_code: Option<i32>,
    pub started_at: Option<String>,
    /// Bounded stderr tail of a failed rule (checkpoint `rule_runs`) — lets
    /// the monitor classify the failure via the shared DiagnosticsEngine
    /// instead of guessing from the exit code alone (issue #907 P1-3).
    #[serde(default)]
    pub stderr_tail: Option<String>,
    /// Bounded stdout tail of a failed rule — some tools print their root
    /// cause on stdout (issue #765); analyzed alongside stderr.
    #[serde(default)]
    pub stdout_tail: Option<String>,
}

/// Current resource usage.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResourceUsage {
    pub cpu_pct: f64,
    pub memory_pct: f64,
    pub memory_mb: f64,
    pub memory_total_mb: f64,
    pub disk_pct: f64,
    pub disk_mb: f64,
}

impl Default for ResourceUsage {
    fn default() -> Self {
        Self {
            cpu_pct: 50.0,
            memory_pct: 60.0,
            memory_mb: 12000.0,
            memory_total_mb: 16000.0,
            disk_pct: 45.0,
            disk_mb: 500000.0,
        }
    }
}

/// Memory usage as a percentage of the applicable limit, clamped to
/// `0.0..=100.0`. A non-positive or non-finite limit — or a non-finite
/// measurement — yields `0.0`: unknown is never reported as over 100%.
/// Shared by the monitor analysis and the `ai-status` handler so the
/// percentage shown can never exceed the limit it is measured against
/// (issue #1721: RSS summed over a 16-process tree divided by the host's
/// physical total produced "Memory at 774.9%").
pub fn memory_usage_percent(memory_mb: f64, total_mb: f64) -> f64 {
    if !memory_mb.is_finite() || !total_mb.is_finite() || total_mb <= 0.0 {
        return 0.0;
    }
    let pct = memory_mb / total_mb * 100.0;
    if pct.is_finite() {
        pct.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// Human-readable memory alert prediction naming both what was measured
/// (the run's process tree) and the limit it is compared against, in MB
/// (issue #1721).
fn memory_alert_prediction(memory_pct: f64, resources: &ResourceUsage) -> String {
    let total = resources.memory_total_mb;
    let used = resources.memory_mb;
    if total.is_finite() && total > 0.0 && used.is_finite() && used >= 0.0 {
        format!(
            "Run memory at {memory_pct:.1}% of the {total:.0} MB memory limit ({used:.0} MB used by the run's process tree) -- risk of OOM"
        )
    } else {
        format!("Run memory at {memory_pct:.1}% -- risk of OOM")
    }
}

/// Analyze current execution status and resource usage.
pub fn analyze_run_status(
    nodes: &[NodeExecutionStatus],
    resources: &ResourceUsage,
) -> MonitorStatus {
    let mut alerts = Vec::new();
    let now = Utc::now().to_rfc3339();

    // Clamp the reported percentage defensively: a caller-provided value
    // above 100 (or a non-finite one) must never surface as "774.9%"
    // (issue #1721).
    let memory_pct = if resources.memory_pct.is_finite() {
        resources.memory_pct.clamp(0.0, 100.0)
    } else {
        0.0
    };

    // Resource checks
    if memory_pct > 80.0 {
        let level = if memory_pct > 95.0 {
            AlertLevel::Critical
        } else if memory_pct > 90.0 {
            AlertLevel::Alert
        } else {
            AlertLevel::Warn
        };
        alerts.push(MonitorAlert {
            alert_id: "resource:memory".into(),
            level: level.clone(),
            rule_name: None,
            prediction: memory_alert_prediction(memory_pct, resources),
            suggestion: if memory_pct > 95.0 {
                // The web monitor only observes — it never pauses a run
                // (issue #1721: the old text promised "Auto-pausing" while
                // nothing was paused).
                "Reduce parallel jobs or raise the memory limit; the run is not paused automatically.".into()
            } else if memory_pct > 90.0 {
                "Consider reducing parallel jobs or increasing swap.".into()
            } else {
                "Monitor memory -- consider adjusting resource allocation.".into()
            },
            // A memory alert is advisory: there is no automated fix to
            // apply and nothing for a user to approve.
            auto_fixable: false,
            needs_approval: false,
            timestamp: now.clone(),
        });
    }

    if resources.disk_pct > 85.0 {
        let level = if resources.disk_pct > 95.0 {
            AlertLevel::Critical
        } else {
            AlertLevel::Warn
        };
        alerts.push(MonitorAlert {
            alert_id: "resource:disk".into(),
            level: level.clone(),
            rule_name: None,
            prediction: format!("Disk at {:.1}% -- may run out of space", resources.disk_pct),
            suggestion: "Clean intermediate files or increase disk quota.".into(),
            auto_fixable: false,
            needs_approval: level == AlertLevel::Critical,
            timestamp: now.clone(),
        });
    }

    // Slow rule detection
    let durations: Vec<f64> = nodes
        .iter()
        .filter_map(|n| n.duration_ms)
        .filter(|&d| d > 0)
        .map(|d| d as f64)
        .collect();
    let avg = if durations.is_empty() {
        0.0
    } else {
        durations.iter().sum::<f64>() / durations.len() as f64
    };

    for node in nodes {
        if node.status == "running"
            && let Some(dur) = node.duration_ms
            && avg > 0.0
            && dur as f64 > avg * 3.0
        {
            alerts.push(MonitorAlert {
                alert_id: format!("slow:{}", node.rule),
                level: AlertLevel::Warn,
                rule_name: Some(node.rule.clone()),
                prediction: format!(
                    "Rule '{}' is running {:.1}x slower than average",
                    node.rule,
                    dur as f64 / avg
                ),
                suggestion: "Check for resource contention or I/O bottleneck.".into(),
                auto_fixable: false,
                needs_approval: false,
                timestamp: now.clone(),
            });
        }

        if node.status == "failed" {
            let (prediction, suggestion, auto_fixable, level, pattern_id) = classify_failure(node);
            alerts.push(MonitorAlert {
                alert_id: format!("failed:{}:{}", node.rule, pattern_id),
                level,
                rule_name: Some(node.rule.clone()),
                prediction,
                suggestion,
                auto_fixable,
                needs_approval: true,
                timestamp: now.clone(),
            });
        }
    }

    // ETA computation. Only nodes still to do (running + pending) count as
    // remaining — failed/skipped nodes are not pending work, so a
    // terminal-failed run reports no ETA instead of a permanently positive
    // one (review finding on #908).
    let completed: Vec<&NodeExecutionStatus> =
        nodes.iter().filter(|n| n.status == "success").collect();
    let remaining_count = nodes
        .iter()
        .filter(|n| n.status == "running" || n.status == "pending")
        .count();
    // The structured (eta_state, eta_seconds) pair is computed in the same
    // branch as the legacy English `estimated_completion` string so the two
    // can never disagree (issue #1760).
    let (eta_state, eta_seconds, estimated_completion) =
        if !completed.is_empty() && remaining_count > 0 {
            let total_done: i64 = completed.iter().filter_map(|n| n.duration_ms).sum();
            let avg_per_step = total_done as f64 / completed.len() as f64;
            let eta_secs = (avg_per_step * remaining_count as f64 / 1000.0) as u64;
            (
                Some("estimating".to_string()),
                Some(eta_secs),
                Some(format!("~{}m {}s remaining", eta_secs / 60, eta_secs % 60)),
            )
        } else if !nodes.is_empty() && completed.len() == nodes.len() {
            (Some("complete".to_string()), None, Some("Complete".into()))
        } else {
            (None, None, None)
        };

    // Overall status
    let overall = if alerts.iter().any(|a| a.level == AlertLevel::Critical) {
        "critical"
    } else if alerts.iter().any(|a| a.level == AlertLevel::Alert) {
        "alert"
    } else if alerts.iter().any(|a| a.level == AlertLevel::Warn) {
        "warning"
    } else {
        "normal"
    };

    MonitorStatus {
        overall: overall.into(),
        alerts,
        resource_forecast: ResourceForecast {
            cpu_trend: if resources.cpu_pct > 80.0 {
                "high".into()
            } else {
                "normal".into()
            },
            memory_trend: if memory_pct > 80.0 {
                format!("rising ({:.1}%)", memory_pct)
            } else {
                "stable".into()
            },
            disk_trend: if resources.disk_pct > 85.0 {
                format!("critical ({:.1}%)", resources.disk_pct)
            } else {
                "normal".into()
            },
            oom_risk: (memory_pct / 100.0).clamp(0.0, 1.0),
            timeout_risk: if avg > 0.0 {
                (1.0 - (completed.len() as f64 / nodes.len() as f64)).min(1.0)
            } else {
                0.0
            },
        },
        estimated_completion,
        eta_state,
        eta_seconds,
    }
}

/// Classify a failed node into an alert. Prefers the shared
/// [`DiagnosticsEngine`] pattern table run over the persisted stderr/stdout
/// tails (issue #907 P1-3) — the engine knows 30+ concrete signatures, so
/// exit 1 no longer collapses every failure into "generic error". Falls
/// back to the classic exit-code signatures (OOM 137/9, segfault 139) when
/// no tail survived, and to the generic message when neither matches.
/// Returns `(prediction, suggestion, auto_fixable, level, pattern_id)`.
fn classify_failure(node: &NodeExecutionStatus) -> (String, String, bool, AlertLevel, String) {
    let tail = [node.stderr_tail.as_deref(), node.stdout_tail.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<&str>>()
        .join("\n");

    if tail.trim().is_empty() {
        // No tail: fall through to the exit-code-only signatures below.
    } else if let Some(result) = DiagnosticsEngine::global()
        .analyze(&node.rule, &tail, node.exit_code)
        .into_iter()
        .find(|r| r.error_pattern.as_deref() != Some("unknown_error"))
    {
        let pattern = result
            .error_pattern
            .clone()
            .unwrap_or_else(|| "unknown".to_string());
        let pattern_id: String = match pattern.as_str() {
            "oom_killed" => "oom_killed".to_string(),
            "segfault" => "segfault".to_string(),
            "command_not_found" => "command_not_found".to_string(),
            "timeout" => "timeout".to_string(),
            "disk_full" => "disk_full".to_string(),
            "permission_denied" => "permission_denied".to_string(),
            "network_error" => "network_error".to_string(),
            "conda_env_fail" => "conda_env_fail".to_string(),
            "shell_syntax" => "shell_syntax".to_string(),
            // The engine's full table is the identity, not just the 9 most
            // common signatures — an unmapped id is used verbatim so
            // alert ids stay specific and dedup consumers can tell causes
            // apart (issue #908 review). Owned, not leaked: a future
            // dynamic pattern id must not turn the polling endpoint into
            // an unbounded leak.
            other => other.to_string(),
        };
        let level = match result.category {
            // Resource exhaustion escalates the run regardless of whether the
            // evidence came from a tail or only the exit code — the no-tail
            // fallbacks below rate OOM/segfault Critical, so a tail-classified
            // match of the same failure must not downgrade it (#908 review).
            ErrorCategory::Resource => AlertLevel::Critical,
            ErrorCategory::Tool
                if matches!(node.exit_code, Some(139) | Some(11))
                    && result.error_pattern.as_deref() == Some("segfault") =>
            {
                AlertLevel::Critical
            }
            _ => AlertLevel::Alert,
        };
        let prediction = format!(
            "Rule '{}' failed: {} (exit {})",
            node.rule,
            result.likely_cause,
            node.exit_code.unwrap_or(-1)
        );
        let mut suggestion = result
            .suggestions
            .first()
            .cloned()
            .unwrap_or_else(|| "Review logs and adjust parameters.".into());
        if result.auto_fixable {
            suggestion.push_str(" (auto-fix available via Retry)");
        }
        return (
            prediction,
            suggestion,
            result.auto_fixable,
            level,
            pattern_id,
        );
    }

    // No tail (or no match): fall back to the exit-code-only signatures.
    match node.exit_code {
        Some(code @ (137 | 9)) => (
            format!("Rule '{}' killed by OOM (exit {})", node.rule, code),
            "Increase memory allocation and retry from checkpoint.".into(),
            true,
            AlertLevel::Critical,
            "oom_killed".to_string(),
        ),
        Some(139) => (
            format!("Rule '{}' segfaulted (exit 139)", node.rule),
            "Possible memory corruption -- reduce threads or check input data integrity.".into(),
            false,
            AlertLevel::Critical,
            "segfault".to_string(),
        ),
        _ => (
            format!(
                "Rule '{}' failed with exit code {}",
                node.rule,
                node.exit_code.unwrap_or(-1)
            ),
            "Review logs and adjust parameters.".into(),
            false,
            AlertLevel::Alert,
            "exit_code".to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_analyze_normal_run() {
        let nodes = vec![
            NodeExecutionStatus {
                rule: "step1".into(),
                status: "success".into(),
                duration_ms: Some(10_000),
                exit_code: Some(0),
                started_at: None,
                stderr_tail: None,
                stdout_tail: None,
            },
            NodeExecutionStatus {
                rule: "step2".into(),
                status: "running".into(),
                duration_ms: Some(5_000),
                exit_code: None,
                started_at: None,
                stderr_tail: None,
                stdout_tail: None,
            },
        ];
        let resources = ResourceUsage::default();
        let status = analyze_run_status(&nodes, &resources);
        assert_eq!(status.overall, "normal");
        assert!(status.alerts.is_empty());
    }

    #[test]
    fn test_analyze_oom_kill() {
        let nodes = vec![NodeExecutionStatus {
            rule: "star_align".into(),
            status: "failed".into(),
            duration_ms: Some(30_000),
            exit_code: Some(137),
            started_at: None,
            stderr_tail: None,
            stdout_tail: None,
        }];
        let resources = ResourceUsage {
            memory_pct: 95.0,
            ..Default::default()
        };
        let status = analyze_run_status(&nodes, &resources);
        assert!(
            status
                .alerts
                .iter()
                .any(|a| a.level == AlertLevel::Critical)
        );
        assert!(status.alerts.iter().any(|a| a.auto_fixable));
    }

    #[test]
    fn test_tail_classification_uses_diagnostics_engine() {
        // Issue #907 P1-3: exit 127 used to collapse into "generic error" even
        // when the persisted stderr named the real cause. With a tail, the
        // classification comes from the shared DiagnosticsEngine table.
        let nodes = vec![NodeExecutionStatus {
            rule: "qc".into(),
            status: "failed".into(),
            duration_ms: Some(5_000),
            exit_code: Some(127),
            started_at: None,
            stderr_tail: Some("sh: fastqc: command not found".into()),
            stdout_tail: None,
        }];
        let status = analyze_run_status(&nodes, &ResourceUsage::default());
        let alert = status
            .alerts
            .iter()
            .find(|a| a.rule_name.as_deref() == Some("qc"))
            .expect("failed rule must raise an alert");
        assert_eq!(alert.alert_id, "failed:qc:command_not_found");
        assert!(alert.prediction.contains("not installed or not in PATH"));
        assert!(alert.auto_fixable);
    }

    #[test]
    fn test_tail_unbound_wildcard_alert_path_end_to_end() {
        // Issue #917 NIT-2: the pattern table has a unbound_wildcard entry,
        // but nothing proved the alert path (analyze_run_status ->
        // classify_failure -> DiagnosticsEngine) maps the short-form tail
        // P1-3 checkpoints into stderr_tail to the specific alert id. The
        // tail is the exact engine wording from the residual-wildcard gate
        // (executor/process.rs), persisted with exit code -1.
        let nodes = vec![NodeExecutionStatus {
            rule: "call_variants".into(),
            status: "failed".into(),
            duration_ms: Some(1_000),
            exit_code: Some(-1),
            started_at: None,
            stderr_tail: Some(
                "output pattern 'results/{sample}/out.bam' contains unbound wildcard {sample} for this instance — declare a value source (sample_pattern, [[values]], [[sample_groups]], input_groups) or remove it"
                    .into(),
            ),
            stdout_tail: None,
        }];
        let status = analyze_run_status(&nodes, &ResourceUsage::default());
        let alert = status
            .alerts
            .iter()
            .find(|a| a.rule_name.as_deref() == Some("call_variants"))
            .expect("failed rule must raise an alert");
        assert_eq!(alert.alert_id, "failed:call_variants:unbound_wildcard");
        assert!(!alert.auto_fixable);
        // The Config category must not escalate to Critical (only Resource
        // failures do) and must not collapse to the generic exit_code id.
        assert!(matches!(alert.level, AlertLevel::Alert));
        assert_ne!(alert.alert_id, "failed:call_variants:exit_code");
    }

    #[test]
    fn test_tail_classified_segfault_stays_critical() {
        // Issue #908 review: the no-tail exit-139 fallback is Critical, so a
        // tail-classified segfault must not downgrade to Alert.
        let nodes = vec![NodeExecutionStatus {
            rule: "align".into(),
            status: "failed".into(),
            duration_ms: Some(8_000),
            exit_code: Some(139),
            started_at: None,
            stderr_tail: Some("segmentation fault (core dumped)".into()),
            stdout_tail: None,
        }];
        let status = analyze_run_status(&nodes, &ResourceUsage::default());
        let alert = status
            .alerts
            .iter()
            .find(|a| a.rule_name.as_deref() == Some("align"))
            .expect("failed rule must raise an alert");
        assert_eq!(alert.alert_id, "failed:align:segfault");
        assert!(matches!(alert.level, AlertLevel::Critical));
    }

    #[test]
    fn test_unmapped_engine_pattern_keeps_specific_alert_id() {
        // Issue #908 review: ids outside the 10 static arms must keep the
        // engine's own identity instead of collapsing to "exit_code".
        let nodes = vec![NodeExecutionStatus {
            rule: "fetch".into(),
            status: "failed".into(),
            duration_ms: Some(2_000),
            exit_code: Some(1),
            started_at: None,
            stderr_tail: Some("curl: (6) could not resolve host: example.org".into()),
            stdout_tail: None,
        }];
        let status = analyze_run_status(&nodes, &ResourceUsage::default());
        let alert = status
            .alerts
            .iter()
            .find(|a| a.rule_name.as_deref() == Some("fetch"))
            .expect("failed rule must raise an alert");
        assert_ne!(alert.alert_id, "failed:fetch:exit_code");
    }

    #[test]
    fn test_eta_is_none_when_only_failures_remain() {
        // Issue #908 review: failed/skipped nodes are not pending work, so a
        // terminal-failed run must not report a permanently positive ETA.
        let nodes = vec![
            NodeExecutionStatus {
                rule: "a".into(),
                status: "success".into(),
                duration_ms: Some(10_000),
                exit_code: Some(0),
                started_at: None,
                stderr_tail: None,
                stdout_tail: None,
            },
            NodeExecutionStatus {
                rule: "b".into(),
                status: "failed".into(),
                duration_ms: Some(5_000),
                exit_code: Some(1),
                started_at: None,
                stderr_tail: None,
                stdout_tail: None,
            },
        ];
        let status = analyze_run_status(&nodes, &ResourceUsage::default());
        assert_eq!(status.estimated_completion, None);
        assert_eq!(status.eta_state, None);
        assert_eq!(status.eta_seconds, None);
    }

    #[test]
    fn test_eta_structured_fields_estimating() {
        // Issue #1760: 10s completed average × 2 remaining = 20s; the legacy
        // string stays unchanged alongside the structured pair.
        let done = |rule: &str| NodeExecutionStatus {
            rule: rule.into(),
            status: "success".into(),
            duration_ms: Some(10_000),
            exit_code: Some(0),
            started_at: None,
            stderr_tail: None,
            stdout_tail: None,
        };
        let pend = |rule: &str, status: &str| NodeExecutionStatus {
            rule: rule.into(),
            status: status.into(),
            duration_ms: None,
            exit_code: None,
            started_at: None,
            stderr_tail: None,
            stdout_tail: None,
        };
        let nodes = vec![
            done("a"),
            done("b"),
            pend("c", "running"),
            pend("d", "pending"),
        ];
        let status = analyze_run_status(&nodes, &ResourceUsage::default());
        assert_eq!(status.eta_state.as_deref(), Some("estimating"));
        assert_eq!(status.eta_seconds, Some(20));
        assert_eq!(
            status.estimated_completion.as_deref(),
            Some("~0m 20s remaining")
        );
    }

    #[test]
    fn test_eta_structured_fields_complete() {
        // Issue #1760: all nodes completed → state complete, no seconds.
        let nodes = vec![
            NodeExecutionStatus {
                rule: "a".into(),
                status: "success".into(),
                duration_ms: Some(4_000),
                exit_code: Some(0),
                started_at: None,
                stderr_tail: None,
                stdout_tail: None,
            },
            NodeExecutionStatus {
                rule: "b".into(),
                status: "success".into(),
                duration_ms: Some(6_000),
                exit_code: Some(0),
                started_at: None,
                stderr_tail: None,
                stdout_tail: None,
            },
        ];
        let status = analyze_run_status(&nodes, &ResourceUsage::default());
        assert_eq!(status.eta_state.as_deref(), Some("complete"));
        assert_eq!(status.eta_seconds, None);
        assert_eq!(status.estimated_completion.as_deref(), Some("Complete"));
    }

    #[test]
    fn test_alert_ids_are_stable_across_polls() {
        // Issue #907 P1-8: the ai-status endpoint is polled every 5s; alert
        // identities (not timestamps) must be stable so consumers can dedup.
        let nodes = vec![NodeExecutionStatus {
            rule: "star_align".into(),
            status: "failed".into(),
            duration_ms: Some(30_000),
            exit_code: Some(137),
            started_at: None,
            stderr_tail: None,
            stdout_tail: None,
        }];
        let mk = || analyze_run_status(&nodes, &ResourceUsage::default());
        let a = mk();
        let b = mk();
        let ids_a: Vec<&str> = a.alerts.iter().map(|x| x.alert_id.as_str()).collect();
        let ids_b: Vec<&str> = b.alerts.iter().map(|x| x.alert_id.as_str()).collect();
        assert_eq!(ids_a, ids_b);
        assert!(ids_a.iter().any(|id| id.starts_with("failed:star_align:")));
    }

    #[test]
    fn test_resource_usage_default() {
        let r = ResourceUsage::default();
        assert!(r.memory_mb > 0.0);
    }

    #[test]
    fn test_disk_warning() {
        let nodes = vec![];
        let resources = ResourceUsage {
            disk_pct: 90.0,
            ..Default::default()
        };
        let status = analyze_run_status(&nodes, &resources);
        assert!(status.alerts.iter().any(|a| a.level == AlertLevel::Warn));
    }

    #[test]
    fn memory_usage_percent_clamps_and_handles_degenerate_limits() {
        assert_eq!(memory_usage_percent(40.0, 100.0), 40.0);
        assert_eq!(memory_usage_percent(100.0, 100.0), 100.0);
        // Over-limit input never reports above 100%.
        assert_eq!(memory_usage_percent(774.9, 100.0), 100.0);
        assert_eq!(memory_usage_percent(1_000_000.0, 129_000.0), 100.0);
        // Negative measurement floors at 0.
        assert_eq!(memory_usage_percent(-5.0, 100.0), 0.0);
        // Zero / negative / non-finite limits are unknown, not >100%.
        assert_eq!(memory_usage_percent(50.0, 0.0), 0.0);
        assert_eq!(memory_usage_percent(50.0, -1.0), 0.0);
        assert_eq!(memory_usage_percent(50.0, f64::NAN), 0.0);
        assert_eq!(memory_usage_percent(f64::NAN, 100.0), 0.0);
        assert_eq!(memory_usage_percent(f64::INFINITY, 100.0), 0.0);
    }

    #[test]
    fn test_memory_over_limit_is_clamped_and_never_claims_auto_pause() {
        // Issue #1721: a healthy run whose summed RSS exceeds the host total
        // showed "Memory at 774.9% -- risk of OOM" and promised "Auto-pausing"
        // although nothing was paused.
        let nodes = vec![];
        let resources = ResourceUsage {
            memory_pct: 774.9,
            memory_mb: 1_000_000.0,
            memory_total_mb: 129_000.0,
            ..Default::default()
        };
        let status = analyze_run_status(&nodes, &resources);
        let alert = status
            .alerts
            .iter()
            .find(|a| a.alert_id == "resource:memory")
            .expect("over-limit memory must still alert");
        assert!(matches!(alert.level, AlertLevel::Critical));
        assert!(
            alert.prediction.contains("100.0%"),
            "prediction must show the clamped percentage, got: {}",
            alert.prediction
        );
        assert!(
            !alert.prediction.contains("774.9"),
            "over-limit raw percentage must not leak: {}",
            alert.prediction
        );
        assert!(alert.prediction.contains("1000000 MB"));
        assert!(alert.prediction.contains("129000 MB"));
        assert!(alert.prediction.contains("risk of OOM"));
        assert!(!alert.auto_fixable, "nothing is auto-applied");
        assert!(!alert.needs_approval, "advisory alert needs no approval");
        let lower = alert.suggestion.to_lowercase();
        assert!(!lower.contains("auto-pausing"), "{}", alert.suggestion);
        assert!(!lower.contains("pausing"), "{}", alert.suggestion);
        assert!(status.resource_forecast.oom_risk <= 1.0);
        assert_eq!(status.resource_forecast.oom_risk, 1.0);
        assert!(status.resource_forecast.memory_trend.contains("100.0%"));
    }

    #[test]
    fn test_nan_memory_pct_is_treated_as_zero() {
        let resources = ResourceUsage {
            memory_pct: f64::NAN,
            ..Default::default()
        };
        let status = analyze_run_status(&[], &resources);
        assert!(
            !status
                .alerts
                .iter()
                .any(|a| a.alert_id == "resource:memory"),
            "NaN memory must not raise a memory alert"
        );
        assert_eq!(status.resource_forecast.oom_risk, 0.0);
        assert_eq!(status.resource_forecast.memory_trend, "stable");
    }

    #[test]
    fn test_healthy_memory_raises_no_alert() {
        let resources = ResourceUsage {
            memory_pct: 40.0,
            memory_mb: 40.0,
            memory_total_mb: 100.0,
            ..Default::default()
        };
        let status = analyze_run_status(&[], &resources);
        assert!(
            !status
                .alerts
                .iter()
                .any(|a| a.alert_id == "resource:memory"),
            "40% memory must not alert"
        );
        assert!((status.resource_forecast.oom_risk - 0.4).abs() < 1e-9);
        assert_eq!(status.resource_forecast.memory_trend, "stable");
    }

    #[test]
    fn test_warn_memory_alert_names_used_and_limit_mb() {
        let resources = ResourceUsage {
            memory_pct: 85.0,
            memory_mb: 8500.0,
            memory_total_mb: 10_000.0,
            ..Default::default()
        };
        let status = analyze_run_status(&[], &resources);
        let alert = status
            .alerts
            .iter()
            .find(|a| a.alert_id == "resource:memory")
            .expect("85% memory must raise a warn alert");
        assert!(matches!(alert.level, AlertLevel::Warn));
        assert!(alert.prediction.contains("85.0%"), "{}", alert.prediction);
        assert!(
            alert.prediction.contains("10000 MB"),
            "{}",
            alert.prediction
        );
        assert!(alert.prediction.contains("8500 MB"), "{}", alert.prediction);
        assert!(!alert.auto_fixable);
        assert!(!alert.needs_approval);
    }
}
