//! Webhook notifications for run completion (issue #82 P1-12): the core
//! WebhookClient (HMAC-signed payloads) fires on terminal run states when
//! an admin has configured an endpoint. The web crate previously shipped
//! zero webhook references despite the feature being documented.

use oxo_flow_core::webhook::{
    HttpMethod, SignatureScheme, WebhookClient, WebhookConfig, WebhookEvent, WebhookPayload,
};

/// Secure default for newly configured web endpoints.
pub const DEFAULT_SIGNATURE_SCHEME: &str = "hmac-sha256";

/// Frozen compatibility scheme used by pre-existing webhook rows.
pub const LEGACY_SIGNATURE_SCHEME: &str = "sha256-keyed";

/// Parse a persisted/API signature scheme without silently coercing typos.
#[must_use]
pub fn signature_scheme(value: &str) -> Option<SignatureScheme> {
    match value.trim() {
        "hmac-sha256" => Some(SignatureScheme::HmacSha256),
        "sha256-keyed" => Some(SignatureScheme::Sha256Keyed),
        _ => None,
    }
}

/// Return the canonical stored spelling accepted by this API.
#[must_use]
pub fn canonical_signature_scheme(value: &str) -> Option<&'static str> {
    match signature_scheme(value)? {
        SignatureScheme::HmacSha256 => Some(DEFAULT_SIGNATURE_SCHEME),
        SignatureScheme::Sha256Keyed => Some(LEGACY_SIGNATURE_SCHEME),
    }
}

/// One config row (id=1) persisted by PUT /api/webhook.
pub struct WebhookSettings {
    pub enabled: bool,
    pub url: String,
    pub secret: Option<String>,
    pub events: Vec<String>,
    /// "hmac-sha256" or the frozen legacy "sha256-keyed".
    pub signature_scheme: String,
}

impl Default for WebhookSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            url: String::new(),
            secret: None,
            events: Vec::new(),
            signature_scheme: DEFAULT_SIGNATURE_SCHEME.into(),
        }
    }
}

pub async fn load_settings() -> Option<WebhookSettings> {
    // The trait is the only read path — `global_backend()` itself falls back
    // to the SQLite pool, so the raw-SQL twin that lived below this comment
    // was unreachable duplicate semantics (the StorageBackend docs forbid
    // adding raw-SQL paths beside it).
    let backend = crate::infra::db::global_backend()?;
    let row = backend
        .get_webhook_config()
        .await
        .map_err(|e| tracing::warn!("webhook config read failed: {e}"))
        .ok()??;
    let events = match parse_events_json(&row.events) {
        Ok(events) => events,
        Err(e) => {
            // Corrupt subscription JSON must fail closed (#1807): defaulting
            // to an empty list means "both terminal events", which would
            // BROADEN delivery. Treat the row as unconfigured until fixed.
            tracing::warn!("webhook config events JSON is invalid: {e}");
            return None;
        }
    };
    Some(WebhookSettings {
        url: row.url,
        // `open` transparently passes legacy plaintext through (pre-sealing
        // rows, or deployments without OXO_FLOW_MASTER_KEY).
        secret: row.secret.map(|s| crate::infra::crypto::open(&s)),
        enabled: row.enabled != 0,
        events,
        signature_scheme: row.signature_scheme,
    })
}

/// Parse the persisted webhook `events` column (#1807).
///
/// Kept separate so the corrupt-JSON refusal is unit-testable without a
/// storage backend.
fn parse_events_json(raw: &str) -> Result<Vec<String>, serde_json::Error> {
    serde_json::from_str(raw)
}

/// Pick the event for a terminal run state and apply the configured
/// subscription exactly.
///
/// The stored `events` list is a per-event subscription (same vocabulary and
/// semantics as the CLI's `[webhook]` table): a `["workflow_completed"]`
/// subscription must stay silent on a failed run, and vice versa. An empty
/// list (an explicitly saved `[]`, or the pre-existing row shape) keeps the
/// historical both-terminal-events behaviour.
#[must_use]
pub fn terminal_event(final_state: &str, events: &[String]) -> Option<WebhookEvent> {
    let event = if final_state == "completed" {
        WebhookEvent::WorkflowCompleted
    } else {
        WebhookEvent::WorkflowFailed
    };
    let name = event.to_string();
    if events.is_empty() || events.iter().any(|configured| configured == &name) {
        Some(event)
    } else {
        None
    }
}

/// Fire the configured webhook for a terminal run state. Best-effort —
/// notification failures must never affect the run record itself.
pub async fn notify_terminal(run_id: &str, final_state: &str) {
    let Some(settings) = load_settings().await else {
        return;
    };
    if !settings.enabled || settings.url.trim().is_empty() {
        return;
    }
    let Some(event) = terminal_event(final_state, &settings.events) else {
        return;
    };

    let backend = match crate::infra::db::global_backend() {
        Some(b) => b,
        None => return,
    };
    let run = match backend.get_run(run_id).await {
        Ok(Some(r)) => r,
        _ => return,
    };
    let workflow_name = run.workflow_name;
    let started_at = run.started_at;
    let finished_at = run.finished_at;
    let workdir = run.workdir;
    let run_status = run.status;
    let workflow_name = workflow_name.unwrap_or_else(|| "pipeline".to_string());

    // Rule counts from the engine's checkpoint (single source of truth).
    // Webhook delivery is best-effort, so a missing or unreadable checkpoint
    // degrades to zero counts rather than failing the notification
    // (issue #1520 OPT-05).
    let nodes = crate::domains::execution::checkpoint_status::load_node_statuses(
        std::path::Path::new(workdir.as_deref().unwrap_or("")),
        &run_status,
    )
    .unwrap_or_default();
    let succeeded = nodes
        .iter()
        .filter(|n| n.status == crate::domains::execution::types::NodeStatus::Success)
        .count();
    let skipped = nodes
        .iter()
        .filter(|n| n.status == crate::domains::execution::types::NodeStatus::Skipped)
        .count();
    let failed = nodes
        .iter()
        .filter(|n| n.status == crate::domains::execution::types::NodeStatus::Failed)
        .count();
    let duration_ms = match (&started_at, &finished_at) {
        (Some(s), Some(f)) => {
            let start = chrono::DateTime::parse_from_rfc3339(s).ok();
            let end = chrono::DateTime::parse_from_rfc3339(f).ok();
            match (start, end) {
                (Some(a), Some(b)) => Some((b - a).num_milliseconds().max(0) as u64),
                _ => None,
            }
        }
        _ => None,
    };

    let payload = WebhookPayload {
        event,
        workflow_name,
        timestamp: chrono::Utc::now().to_rfc3339(),
        data: oxo_flow_core::webhook::WebhookData {
            total_rules: Some(nodes.len()),
            succeeded: Some(succeeded),
            failed: Some(failed),
            skipped: Some(skipped),
            duration_ms,
            rule: None,
            exit_code: None,
            error: if final_state == "failed" {
                Some(format!("Run {run_id} failed"))
            } else {
                None
            },
        },
        version: env!("CARGO_PKG_VERSION").to_string(),
    };

    let Some(scheme) = signature_scheme(&settings.signature_scheme) else {
        tracing::error!(
            "webhook delivery disabled for run {run_id}: unsupported signature scheme '{}'",
            settings.signature_scheme
        );
        return;
    };
    let config = WebhookConfig {
        url: settings.url,
        method: HttpMethod::Post,
        headers: Default::default(),
        events: vec![event],
        secret: settings.secret,
        signature_scheme: scheme,
        timeout_secs: 10,
        max_retries: 1,
    };
    let client = WebhookClient::new(config);
    if let Err(e) = client.send(&payload).await {
        tracing::warn!("webhook delivery failed for run {run_id}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn subscription_is_exact_per_event() {
        // Regression: the old pre-filter only asked "is either terminal
        // spelling configured?", so a failed run notified subscribers that
        // asked for workflow_completed only (and vice versa).
        assert_eq!(
            terminal_event("completed", &events(&["workflow_completed"])),
            Some(WebhookEvent::WorkflowCompleted)
        );
        assert_eq!(
            terminal_event("failed", &events(&["workflow_completed"])),
            None,
            "a completed-only subscription must stay silent on failure"
        );
        assert_eq!(
            terminal_event("failed", &events(&["workflow_failed"])),
            Some(WebhookEvent::WorkflowFailed)
        );
        assert_eq!(
            terminal_event("completed", &events(&["workflow_failed"])),
            None,
            "a failed-only subscription must stay silent on success"
        );
    }

    #[test]
    fn subscription_ignores_unrelated_events() {
        assert_eq!(
            terminal_event("completed", &events(&["workflow_started"])),
            None
        );
        assert_eq!(
            terminal_event("failed", &events(&["rule_completed", "rule_failed"])),
            None
        );
    }

    #[test]
    fn empty_subscription_notifies_both_terminal_states() {
        // Explicitly-saved `[]` and pre-existing rows keep the historical
        // both-terminal-events behaviour.
        let parsed = parse_events_json("[]").expect("empty array is valid JSON");
        assert_eq!(parsed, Vec::<String>::new());
        assert_eq!(
            terminal_event("completed", &parsed),
            Some(WebhookEvent::WorkflowCompleted)
        );
        assert_eq!(
            terminal_event("failed", &parsed),
            Some(WebhookEvent::WorkflowFailed)
        );
        assert_eq!(
            terminal_event("failed", &[]),
            Some(WebhookEvent::WorkflowFailed)
        );
        assert_eq!(
            terminal_event(
                "failed",
                &events(&["workflow_completed", "workflow_failed"])
            ),
            Some(WebhookEvent::WorkflowFailed)
        );
    }

    #[test]
    fn corrupt_events_json_is_rejected_not_defaulted_to_broad_delivery() {
        // #1807: malformed JSON must fail closed. Defaulting to `[]` would
        // mean "both terminal events" and silently broaden delivery.
        assert!(parse_events_json(r#"["workflow_completed""#).is_err());
        assert!(parse_events_json("not json").is_err());
        assert!(parse_events_json(r#"{"workflow_completed":true}"#).is_err());

        let parsed = parse_events_json(r#"["workflow_completed"]"#).expect("valid array");
        assert_eq!(
            terminal_event("completed", &parsed),
            Some(WebhookEvent::WorkflowCompleted)
        );
        assert_eq!(
            terminal_event("failed", &parsed),
            None,
            "a valid completed-only subscription stays silent on failure"
        );
    }
}
