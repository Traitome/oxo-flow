//! Wire types of the GA4GH WES 1.1.0 surface (issue #1526, stage 1).
//!
//! The WES 1.1.0 schema's property names are the literal JSON wire names and
//! they are SNAKE_CASE (`run_id`, `start_time`, `exit_code`,
//! `next_page_token`, `workflow_type_versions`, …), so the structs here carry
//! NO rename: the rust field names serialize verbatim as the spec spells
//! them. The single exception is `documentation_url` — a field of the GA4GH
//! DISCOVERY base schema (`Service`, service-info 1.0.0) that `ServiceInfo`
//! extends, and that base spells camelCase (`documentationUrl`) — renamed
//! per-field. The `State` enum's VALUES are SCREAMING_SNAKE_CASE. Stage 1
//! implements the six core run operations (`GetServiceInfo`, `ListRuns`,
//! `RunWorkflow`, `GetRunLog`, `GetRunStatus`, `CancelRun`);
//! `ListTasks`/`GetTask` are stage 2 and their shapes are deliberately
//! absent.
//!
//! Honesty boundary: this surface is a PARTIAL WES 1.1.0 implementation.
//! The state mapping never emits `UNKNOWN`, `SYSTEM_ERROR`, `CANCELING`, or
//! `PREEMPTED` for a status the engine itself produced — see
//! [`crate::domains::ga4gh::service::wes_state`].

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The 11-value WES `State` enum, verbatim from the 1.1.0 schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WesState {
    Unknown,
    Queued,
    Initializing,
    Running,
    Paused,
    Complete,
    ExecutorError,
    SystemError,
    Canceled,
    Canceling,
    Preempted,
}

impl std::fmt::Display for WesState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The serialized form is the contract; mirror the serde renaming so
        // non-JSON consumers (logs, docs examples) print the same value.
        let text = match self {
            Self::Unknown => "UNKNOWN",
            Self::Queued => "QUEUED",
            Self::Initializing => "INITIALIZING",
            Self::Running => "RUNNING",
            Self::Paused => "PAUSED",
            Self::Complete => "COMPLETE",
            Self::ExecutorError => "EXECUTOR_ERROR",
            Self::SystemError => "SYSTEM_ERROR",
            Self::Canceled => "CANCELED",
            Self::Canceling => "CANCELING",
            Self::Preempted => "PREEMPTED",
        };
        f.write_str(text)
    }
}

/// `GET /ga4gh/wes/v1/runs/{run_id}/status` — `{run_id, state}` and nothing
/// else (the WES `RunStatus` message; required `run_id`).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesRunStatus {
    pub run_id: String,
    pub state: WesState,
}

/// One item of the `ListRuns` page — the WES `RunSummary` shape (the spec's
/// recommended item type over the deprecated bare `RunStatus`): identity,
/// state, and the run's wall-clock window when the row records one. `tags` is
/// required by the schema and always empty here: WES client tags are not
/// persisted in stage 1 (documented in `docs/guide/src/reference/ga4gh-wes.md`).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesRunSummary {
    pub run_id: String,
    pub state: WesState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
    pub tags: BTreeMap<String, String>,
}

/// `GET /ga4gh/wes/v1/runs` — one page plus the opaque continuation token.
/// An EMPTY string means "no more pages" (the spec's convention); the token
/// is the run-list cursor value this server returned previously, passed back
/// verbatim.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesRunListResponse {
    pub runs: Vec<WesRunSummary>,
    pub next_page_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_runs: Option<i64>,
}

/// `POST /ga4gh/wes/v1/runs` and `POST .../cancel` — the WES `RunId`
/// message.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesRunId {
    pub run_id: String,
}

/// One stream's evidence in the run-level `Log` — resolved through the
/// OPT-02 gated sidecar reader; see
/// [`crate::domains::ga4gh::service::resolve_stream_evidence`].
#[derive(Debug, Clone, Default, utoipa::ToSchema)]
pub struct StreamEvidence {
    /// The tail text, or `None` when nothing was recorded for the stream.
    /// Untrusted sidecars degrade to the inline excerpt (which may itself be
    /// `None`) and mark [`Self::degraded`] — never a fabricated empty text.
    pub text: Option<String>,
    /// `true` when the recorded full tail could not be trusted (missing,
    /// truncated, oversized, non-regular sidecar): `text` then carries the
    /// inline excerpt, and the run log's `system_logs` name the degradation.
    pub degraded: bool,
}

/// The WES `Log` message for the run-level `run_log`.
#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
pub struct WesLog {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_logs: Option<Vec<String>>,
}

/// The echoed WES `RunRequest` inside `GetRunLog`'s response. Fields the
/// stage-1 mapping does not consume (`tags`, `workflow_engine_parameters`)
/// are echoed as parsed — echoed honestly as empty, never fabricated.
#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
pub struct WesRunRequestEcho {
    pub workflow_url: String,
    pub workflow_type: String,
    pub workflow_type_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_params: Option<BTreeMap<String, serde_json::Value>>,
    pub tags: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_engine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_engine_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_engine_parameters: Option<BTreeMap<String, String>>,
}

/// `GET /ga4gh/wes/v1/runs/{run_id}` — the WES `RunLog`. `task_logs` /
/// `task_logs_url` are stage 2 and deliberately absent; `outputs` is omitted
/// because stage 1 has no honest run-level output projection yet.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesRunLog {
    pub run_id: String,
    pub state: WesState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<WesRunRequestEcho>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_log: Option<WesLog>,
}

/// `service-info` type block (GA4GH discovery `ServiceType`).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesServiceType {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    pub artifact: String,
    pub version: String,
}

/// `service-info` organization block.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesOrganization {
    pub name: String,
    pub url: String,
}

/// One entry of `workflow_type_versions` — the accepted versions of a
/// workflow language.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesWorkflowTypeVersion {
    pub workflow_type_version: Vec<String>,
}

/// One entry of `workflow_engine_versions`.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesWorkflowEngineVersion {
    pub workflow_engine_version: Vec<String>,
}

/// `GET /ga4gh/wes/v1/service-info` — the WES `ServiceInfo` message over the
/// GA4GH discovery `Service` base. Every field the 1.1.0 schema marks
/// required is present; `system_state_counts` reports the caller-visible run
/// rows grouped by their mapped state (absent keys have zero runs).
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct WesServiceInfo {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub service_type: WesServiceType,
    pub description: String,
    pub organization: WesOrganization,
    /// Discovery-base casing exception: `documentationUrl` comes from the
    /// GA4GH discovery `Service` schema (service-info 1.0.0, camelCase) that
    /// `ServiceInfo` extends; every WES-extension field on this struct is
    /// the spec's own SNAKE_CASE wire name.
    #[serde(
        rename = "documentationUrl",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub documentation_url: Option<String>,
    pub version: String,
    pub workflow_type_versions: BTreeMap<String, WesWorkflowTypeVersion>,
    pub supported_wes_versions: Vec<String>,
    pub supported_filesystem_protocols: Vec<String>,
    pub workflow_engine_versions: BTreeMap<String, WesWorkflowEngineVersion>,
    pub default_workflow_engine_parameters: Vec<serde_json::Value>,
    pub system_state_counts: BTreeMap<String, i64>,
    pub auth_instructions_url: String,
    pub tags: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The serialized JSON key names must match the WES 1.1.0 schema
    /// EXACTLY — and the schema's property names are the literal wire names,
    /// SNAKE_CASE (`run_id`, `start_time`, `exit_code`, `next_page_token`,
    /// …). A single renamed field is a silent protocol break: a conformant
    /// client reads nothing. The one camelCase name on this surface,
    /// `documentationUrl`, comes from the GA4GH DISCOVERY base schema, not
    /// the WES extension, and is asserted here too.
    #[test]
    fn wire_field_names_match_the_wes_schema() {
        let summary = WesRunSummary {
            run_id: "r".into(),
            state: WesState::Running,
            start_time: Some("t".into()),
            end_time: Some("u".into()),
            tags: BTreeMap::new(),
        };
        let doc = serde_json::to_value(&summary).unwrap();
        for key in ["run_id", "state", "start_time", "end_time", "tags"] {
            assert!(
                doc.get(key).is_some(),
                "WesRunSummary must carry {key}: {doc}"
            );
        }
        for wrong in ["runId", "startTime", "endTime"] {
            assert!(
                doc.get(wrong).is_none(),
                "camelCase {wrong} must never appear on the wire: {doc}"
            );
        }

        let log = WesLog {
            exit_code: Some(0),
            system_logs: Some(vec!["note".into()]),
            ..Default::default()
        };
        let doc = serde_json::to_value(&log).unwrap();
        assert!(doc.get("exit_code").is_some(), "{doc}");
        assert!(doc.get("system_logs").is_some(), "{doc}");
        assert!(
            doc.get("exitCode").is_none() && doc.get("systemLogs").is_none(),
            "{doc}"
        );

        let page = WesRunListResponse {
            runs: vec![summary],
            next_page_token: String::new(),
            total_runs: Some(1),
        };
        let doc = serde_json::to_value(&page).unwrap();
        assert!(doc.get("next_page_token").is_some(), "{doc}");
        assert!(doc.get("total_runs").is_some(), "{doc}");
        assert!(
            doc.get("nextPageToken").is_none() && doc.get("totalRuns").is_none(),
            "{doc}"
        );

        // ServiceInfo: the REQUIRED WES-extension fields are snake_case; the
        // discovery-base `documentationUrl` is the single camelCase name.
        let info = WesServiceInfo {
            id: "i".into(),
            name: "n".into(),
            service_type: WesServiceType {
                group: None,
                artifact: "wes".into(),
                version: "1.1.0".into(),
            },
            description: "d".into(),
            organization: WesOrganization {
                name: "o".into(),
                url: "u".into(),
            },
            documentation_url: Some("du".into()),
            version: "v".into(),
            workflow_type_versions: BTreeMap::new(),
            supported_wes_versions: vec![],
            supported_filesystem_protocols: vec![],
            workflow_engine_versions: BTreeMap::new(),
            default_workflow_engine_parameters: vec![],
            system_state_counts: BTreeMap::new(),
            auth_instructions_url: "a".into(),
            tags: BTreeMap::new(),
        };
        let doc = serde_json::to_value(&info).unwrap();
        for key in [
            "workflow_type_versions",
            "supported_wes_versions",
            "supported_filesystem_protocols",
            "workflow_engine_versions",
            "default_workflow_engine_parameters",
            "system_state_counts",
            "auth_instructions_url",
        ] {
            assert!(
                doc.get(key).is_some(),
                "required ServiceInfo field {key} must use the spec's snake_case name: {doc}"
            );
        }
        assert_eq!(
            doc.get("documentationUrl").and_then(|v| v.as_str()),
            Some("du"),
            "the DISCOVERY base field keeps its camelCase wire name: {doc}"
        );
        assert!(doc.get("documentation_url").is_none(), "{doc}");
    }

    /// Every `State` value serializes to the exact 1.1.0 spelling.
    #[test]
    fn state_display_matches_the_spec_enum() {
        let pairs = [
            (WesState::Unknown, "UNKNOWN"),
            (WesState::Queued, "QUEUED"),
            (WesState::Initializing, "INITIALIZING"),
            (WesState::Running, "RUNNING"),
            (WesState::Paused, "PAUSED"),
            (WesState::Complete, "COMPLETE"),
            (WesState::ExecutorError, "EXECUTOR_ERROR"),
            (WesState::SystemError, "SYSTEM_ERROR"),
            (WesState::Canceled, "CANCELED"),
            (WesState::Canceling, "CANCELING"),
            (WesState::Preempted, "PREEMPTED"),
        ];
        for (state, text) in pairs {
            assert_eq!(state.to_string(), text);
            assert_eq!(
                serde_json::to_value(state).unwrap(),
                serde_json::Value::String(text.into()),
                "serde rename must match the spec spelling for {text}"
            );
        }
    }

    /// The 1.1.0 `State` enum has exactly 11 values; deserialization accepts
    /// every one of them (a value we add or drop would break spec clients).
    #[test]
    fn state_parses_all_eleven_spec_values() {
        for text in [
            "UNKNOWN",
            "QUEUED",
            "INITIALIZING",
            "RUNNING",
            "PAUSED",
            "COMPLETE",
            "EXECUTOR_ERROR",
            "SYSTEM_ERROR",
            "CANCELED",
            "CANCELING",
            "PREEMPTED",
        ] {
            let state: WesState = serde_json::from_value(serde_json::Value::String(text.into()))
                .unwrap_or_else(|e| panic!("{text} must parse: {e}"));
            assert_eq!(state.to_string(), text);
        }
        // Anything outside the enum is rejected, not coerced.
        assert!(
            serde_json::from_value::<WesState>(serde_json::Value::String("COMPLETE ".into()))
                .is_err()
        );
    }
}
