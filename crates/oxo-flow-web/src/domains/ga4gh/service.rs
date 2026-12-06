//! Pure logic of the GA4GH WES stage-1 surface.
//!
//! Everything here is a projection of data the engine already produced —
//! state mapping, request translation onto the existing create-run contract,
//! and the run-level log aggregation over the checkpoint's `rule_runs`
//! records. No business logic is invented: the WES handler delegates run
//! creation to the SAME `create_run` handler the SPA uses, so admission
//! (`claim_run_row`), quota, rate limiting, staging, and the spawned CLI
//! pipeline are byte-identical.

use std::collections::BTreeMap;
use std::path::Path;

use crate::domains::execution::types::RunStatus;
use crate::domains::ga4gh::types::{StreamEvidence, WesRunRequestEcho, WesState};
use oxo_flow_core::executor::checkpoint::RuleRunRecord;
use oxo_flow_core::executor::rule_logs::{self, FullTail};

/// The only workflow language this instance runs. The 1.1.0 spec text says
/// `workflow_type` "must be CWL or WDL currently (or another alternative
/// supported by this WES instance)" — declaring OXO-FLOW is spec-conformant
/// and requires no CWL/WDL support at all. Non-OXO-FLOW submissions are
/// refused with a structured 400 (`UNSUPPORTED_WORKFLOW_TYPE`).
pub const SUPPORTED_WORKFLOW_TYPE: &str = "OXO-FLOW";

/// The only accepted `workflow_type_version` — the `.oxoflow` format version
/// (`docs/schema/oxoflow-v1.schema.json`).
pub const SUPPORTED_WORKFLOW_TYPE_VERSION: &str = "1";

/// The only workflow engine behind the supported workflow type; its version
/// is the server's own package version.
pub const SUPPORTED_WORKFLOW_ENGINE: &str = "OXO-FLOW";

/// THE state mapping: [`RunStatus`] → the WES `State` enum as one
/// `#[must_use]` function, exhaustive over the core enum by construction
/// (adding a `RunStatus` variant fails to compile here instead of silently
/// misreporting). Documented contract:
///
/// - `Queued → QUEUED`, `Running → RUNNING`, `Paused → PAUSED`,
///   `Completed → COMPLETE`, `Failed → EXECUTOR_ERROR`,
///   `Cancelled → CANCELED`
/// - `UNKNOWN` / `INITIALIZING` / `SYSTEM_ERROR` / `CANCELING` /
///   `PREEMPTED` are never emitted from a core status: the engine has no
///   initializing/preempting/preempted phases, a system-level failure
///   surfaces as `Failed` (the CLI's non-zero exit), and cancellation is
///   persisted as a single terminal write (no observable `CANCELING` window
///   on this surface). `UNKNOWN` is produced only by
///   [`wes_state_from_row_status`] for a status string the server itself
///   never writes (a forward-compatibility answer, never a fabrication).
#[must_use]
pub fn wes_state(status: RunStatus) -> WesState {
    match status {
        RunStatus::Queued => WesState::Queued,
        RunStatus::Running => WesState::Running,
        RunStatus::Paused => WesState::Paused,
        RunStatus::Completed => WesState::Complete,
        RunStatus::Failed => WesState::ExecutorError,
        RunStatus::Cancelled => WesState::Canceled,
    }
}

/// Map a run row's stored status string through the serde contract of
/// [`RunStatus`] into the WES state. The six status strings the server
/// writes (`queued|running|paused|completed|failed|cancelled`) parse and map
/// exactly as [`wes_state`]; anything else (a future status an older server
/// is reading, or corruption) answers `UNKNOWN` — the spec's designed safe
/// default — never a guessed `QUEUED`.
#[must_use]
pub fn wes_state_from_row_status(raw: &str) -> WesState {
    match serde_json::from_value::<RunStatus>(serde_json::Value::String(raw.to_string())) {
        Ok(status) => wes_state(status),
        Err(_) => WesState::Unknown,
    }
}

/// One rejected WES run request, carrying the house structured-error fields.
#[derive(Debug, Clone)]
pub struct WesFieldError {
    pub code: &'static str,
    pub message: String,
    pub detail: Option<String>,
    pub suggestion: Option<String>,
}

impl WesFieldError {
    fn new(code: &'static str, message: String) -> Self {
        Self {
            code,
            message,
            detail: None,
            suggestion: None,
        }
    }

    fn with_suggestion(mut self, suggestion: impl Into<String>) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }
}

/// The multipart form fields of `POST /ga4gh/wes/v1/runs`, collected by the
/// handler before translation. `workflow_attachment` entries arrive as
/// `(filename, utf-8 content)` pairs in arrival order.
#[derive(Debug, Default)]
pub struct WesRunFields {
    pub workflow_url: Option<String>,
    pub workflow_params: Option<String>,
    pub workflow_type: Option<String>,
    pub workflow_type_version: Option<String>,
    pub tags: Option<String>,
    pub workflow_engine: Option<String>,
    pub workflow_engine_version: Option<String>,
    pub workflow_engine_parameters: Option<String>,
    pub attachments: Vec<(String, String)>,
}

/// The WES request translated onto the web create-run contract: the primary
/// document, the staged `[[include]]` sources, the config overrides derived
/// from `workflow_params`, and the request echo `GetRunLog` returns.
#[derive(Debug, Clone)]
pub struct TranslatedRun {
    pub toml_content: String,
    pub include_files: BTreeMap<String, String>,
    pub config_overrides: Vec<String>,
    pub echo: WesRunRequestEcho,
}

/// Validate the language declarations and translate the request.
///
/// The accepted shape (documented in
/// `docs/guide/src/reference/ga4gh-wes.md`):
///
/// - `workflow_type` must be `OXO-FLOW` (case-insensitive); CWL/WDL (or any
///   other value) is refused — there is no cross-language import.
/// - `workflow_type_version` must be `1`.
/// - `workflow_url` must reference an attached file (`file://` prefix
///   optional). External `http(s)/s3/gs` URLs are refused — the server never
///   fetches remote documents on the caller's behalf.
/// - `workflow_params` is REQUIRED (a `{}` object is valid) and maps onto
///   the workflow's `[config]` overrides: every top-level key becomes
///   `KEY=VALUE`; scalar values only (nested objects/arrays/null are
///   refused — the engine's overrides are TOML-typed strings, and a flattened
///   guess could silently change a value's type).
/// - every OTHER attachment becomes a staged include source, validated by
///   the same hardened include path the SPA uses (`INVALID_INCLUDE_PATH` —
///   no absolute paths, no `..`, no `workflow.oxoflow` key).
/// - `tags` / `workflow_engine_parameters` are shape-validated but not
///   persisted in stage 1 (explicitly documented non-behavior).
pub fn translate_run_request(mut fields: WesRunFields) -> Result<TranslatedRun, WesFieldError> {
    let workflow_type = fields
        .workflow_type
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| {
            WesFieldError::new("MISSING_WORKFLOW_TYPE", "workflow_type is required".into())
                .with_suggestion(format!(
                    "Send workflow_type = \"{SUPPORTED_WORKFLOW_TYPE}\" — the only language \
                 this instance runs."
                ))
        })?;
    if !workflow_type.eq_ignore_ascii_case(SUPPORTED_WORKFLOW_TYPE) {
        return Err(WesFieldError::new(
            "UNSUPPORTED_WORKFLOW_TYPE",
            format!("workflow_type '{workflow_type}' is not supported by this WES instance"),
        )
        .with_suggestion(format!(
            "Only {SUPPORTED_WORKFLOW_TYPE} (.oxoflow TOML) workflows can run here; \
             CWL and WDL documents are not imported. Author the pipeline in .oxoflow \
             (see the workflow-format reference) or generate one with \
             `oxo-flow template --ai`."
        )));
    }

    let version = fields
        .workflow_type_version
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            WesFieldError::new(
                "MISSING_WORKFLOW_TYPE_VERSION",
                "workflow_type_version is required".into(),
            )
            .with_suggestion(format!(
                "Send workflow_type_version = \"{SUPPORTED_WORKFLOW_TYPE_VERSION}\"."
            ))
        })?;
    if version != SUPPORTED_WORKFLOW_TYPE_VERSION {
        return Err(WesFieldError::new(
            "UNSUPPORTED_WORKFLOW_TYPE_VERSION",
            format!("workflow_type_version '{version}' is not supported by this WES instance"),
        )
        .with_suggestion(format!(
            "The accepted version is \"{SUPPORTED_WORKFLOW_TYPE_VERSION}\" (.oxoflow format v1)."
        )));
    }

    if let Some(engine) = fields
        .workflow_engine
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        && !engine.eq_ignore_ascii_case(SUPPORTED_WORKFLOW_ENGINE)
    {
        return Err(WesFieldError::new(
            "UNSUPPORTED_WORKFLOW_ENGINE",
            format!("workflow_engine '{engine}' is not supported by this WES instance"),
        )
        .with_suggestion(format!("The only engine is {SUPPORTED_WORKFLOW_ENGINE}.")));
    }

    let workflow_url = fields
        .workflow_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| {
            WesFieldError::new("MISSING_WORKFLOW_URL", "workflow_url is required".into())
                .with_suggestion(
                    "Attach the workflow with workflow_attachment and reference it here, e.g. \
                 workflow_url = \"workflow.oxoflow\".",
                )
        })?;

    // Refuse external fetches BEFORE matching attachments so the error names
    // the real limitation (the server never downloads remote documents).
    let lowered = workflow_url.to_ascii_lowercase();
    for scheme in [
        "http://",
        "https://",
        "s3://",
        "gs://",
        "sftp://",
        "synapse://",
    ] {
        if lowered.starts_with(scheme) {
            return Err(WesFieldError::new(
                "UNSUPPORTED_WORKFLOW_URL",
                format!(
                    "workflow_url '{workflow_url}' is an external URL; this instance does \
                     not fetch remote workflow documents"
                ),
            )
            .with_suggestion(
                "Upload the document with workflow_attachment and set workflow_url to the \
                 attachment's relative name (an optional file:// prefix is accepted).",
            ));
        }
    }
    let wanted = workflow_url
        .strip_prefix("file://")
        .unwrap_or(workflow_url)
        .trim_start_matches("./");

    // Attachment names are matched exactly (with duplicate detection); the
    // selected name is only a lookup key — the primary document is written
    // as `workflow.oxoflow` in the run workdir and its name never touches
    // the filesystem. The OTHER attachments become include sources and are
    // validated by create_run's hardened include gate.
    let attachment_names: Vec<String> = fields
        .attachments
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    let mut seen = std::collections::BTreeSet::new();
    for name in &attachment_names {
        if !seen.insert(name.as_str()) {
            return Err(WesFieldError::new(
                "DUPLICATE_ATTACHMENT",
                format!("workflow_attachment contains the filename '{name}' more than once"),
            ));
        }
    }
    let primary_index = fields
        .attachments
        .iter()
        .position(|(name, _)| name == wanted);
    let Some(primary_index) = primary_index else {
        return Err(WesFieldError::new(
            "WORKFLOW_URL_UNRESOLVED",
            format!("workflow_url '{workflow_url}' does not match any workflow_attachment"),
        )
        .with_suggestion(if attachment_names.is_empty() {
            "Attach the workflow file with workflow_attachment, or inline a minimal \
             .oxoflow document."
                .into()
        } else {
            format!(
                "Attached filenames: {} — reference one of them exactly.",
                attachment_names.join(", ")
            )
        }));
    };
    let (_, toml_content) = fields.attachments.remove(primary_index);
    let include_files: BTreeMap<String, String> = fields.attachments.drain(..).collect();

    let workflow_params = parse_workflow_params(fields.workflow_params.as_deref())?;
    let tags = parse_string_map(fields.tags.as_deref(), "tags", "INVALID_TAGS")?;
    let engine_parameters = parse_optional_string_map(
        fields.workflow_engine_parameters.as_deref(),
        "workflow_engine_parameters",
        "INVALID_WORKFLOW_ENGINE_PARAMETERS",
    )?;

    Ok(TranslatedRun {
        toml_content,
        include_files,
        config_overrides: workflow_params.overrides,
        echo: WesRunRequestEcho {
            workflow_url: workflow_url.to_string(),
            workflow_type: SUPPORTED_WORKFLOW_TYPE.to_string(),
            workflow_type_version: SUPPORTED_WORKFLOW_TYPE_VERSION.to_string(),
            workflow_params: Some(workflow_params.parsed),
            tags,
            workflow_engine: fields.workflow_engine,
            workflow_engine_version: fields.workflow_engine_version,
            workflow_engine_parameters: engine_parameters,
        },
    })
}

/// The parsed `workflow_params`: the echo-shaped object plus the flat
/// `KEY=VALUE` override strings derived from it.
#[derive(Debug, Clone)]
struct ParsedParams {
    parsed: BTreeMap<String, serde_json::Value>,
    overrides: Vec<String>,
}

/// `workflow_params` is REQUIRED by this stage-1 mapping (the issue's
/// acceptance names it explicitly) and must be a JSON object of scalars.
/// Values are stringified exactly as JSON renders them — strings verbatim,
/// numbers and booleans via their JSON text — because the engine's
/// `[config]` overrides are typed strings the CLI validates against the
/// declared keys.
fn parse_workflow_params(raw: Option<&str>) -> Result<ParsedParams, WesFieldError> {
    let raw = raw
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| {
            WesFieldError::new(
                "MISSING_WORKFLOW_PARAMS",
                "workflow_params is required".into(),
            )
            .with_suggestion(
                "Send the workflow's [config] parameterization as a JSON object — send {} \
                 when the workflow declares no parameters.",
            )
        })?;
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|e| {
        WesFieldError::new(
            "INVALID_WORKFLOW_PARAMS",
            format!("workflow_params is not valid JSON: {e}"),
        )
        .with_suggestion("Send a JSON object, e.g. {\"min_quality\": 30}.")
    })?;
    let serde_json::Value::Object(map) = value else {
        return Err(WesFieldError::new(
            "INVALID_WORKFLOW_PARAMS",
            "workflow_params must be a JSON object".into(),
        ));
    };
    let mut parsed = BTreeMap::new();
    let mut overrides = Vec::new();
    for (key, value) in map {
        let rendered = match &value {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Number(_) | serde_json::Value::Bool(_) => value.to_string(),
            other => {
                // Nested objects/arrays/null are refused, never flattened: a
                // `{"a": {"b": 1}}` → `a={"b": 1}` stringification could
                // silently change a declared `[config.a]` table's type.
                let rejection = WesFieldError::new(
                    "INVALID_WORKFLOW_PARAM",
                    format!(
                        "workflow_params['{key}'] is a non-scalar value \
                         ({other}): only string, number, and boolean parameters are \
                         supported"
                    ),
                )
                .with_detail_and_suggestion(
                    other.to_string(),
                    "Flatten the parameter to a scalar, or declare it in the workflow's \
                     [config] section with a typed default.",
                );
                return Err(rejection);
            }
        };
        overrides.push(format!("{key}={rendered}"));
        parsed.insert(key, value);
    }
    Ok(ParsedParams { parsed, overrides })
}

impl WesFieldError {
    fn with_detail_and_suggestion(
        mut self,
        detail: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        self.detail = Some(detail.into());
        self.suggestion = Some(suggestion.into());
        self
    }
}

/// Parse an optional JSON object whose values are all strings (`tags`,
/// `workflow_engine_parameters`). An absent/empty field parses to an empty
/// map; anything else is a structured 400.
fn parse_string_map(
    raw: Option<&str>,
    field: &str,
    code: &'static str,
) -> Result<BTreeMap<String, String>, WesFieldError> {
    Ok(parse_optional_string_map(raw, field, code)?.unwrap_or_default())
}

/// Like [`parse_string_map`] but preserving absence: `None` when the client
/// did not send the field, `Some(map)` when it did — so the GetRunLog echo
/// never fabricates a `workflowEngineParameters: {}` the request did not
/// carry.
fn parse_optional_string_map(
    raw: Option<&str>,
    field: &str,
    code: &'static str,
) -> Result<Option<BTreeMap<String, String>>, WesFieldError> {
    let Some(raw) = raw.map(str::trim).filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let value: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| WesFieldError::new(code, format!("{field} is not valid JSON: {e}")))?;
    let serde_json::Value::Object(map) = value else {
        return Err(WesFieldError::new(
            code,
            format!("{field} must be a JSON object"),
        ));
    };
    let mut out = BTreeMap::new();
    for (key, value) in map {
        let serde_json::Value::String(text) = value else {
            return Err(WesFieldError::new(
                code,
                format!("{field}.['{key}'] must be a string"),
            ));
        };
        out.insert(key, text);
    }
    Ok(Some(out))
}

/// A checkpoint record whose execution attempt reached a terminal outcome:
/// a recorded status, or (legacy records) an exit code.
fn is_terminal(record: &RuleRunRecord) -> bool {
    record.status.is_some() || record.exit_code.is_some()
}

/// Whether the attempt ended badly — the class of records the run-level log
/// prefers. `success`/`skipped` are the good outcomes; a legacy record with
/// only an exit code is bad exactly when that code is non-zero.
fn is_bad(record: &RuleRunRecord) -> bool {
    match record.status.as_deref() {
        Some(status) => status != "success" && status != "skipped",
        None => record.exit_code.is_some_and(|code| code != 0),
    }
}

/// The chosen node behind the run-level `Log`, with the selection's identity
/// so a consumer can trace it.
#[derive(Debug, Clone)]
pub struct SelectedNodeLog {
    pub instance: String,
    pub record: RuleRunRecord,
}

/// Aggregation rule for `GetRunLog.run_log` (documented in
/// `docs/guide/src/reference/ga4gh-wes.md`):
///
/// Among the checkpoint's `rule_runs` records whose attempt TERMINATED
/// (status recorded, or an exit code for legacy records), prefer the
/// non-success class (`failed` / `cancelled` / `timed_out` / legacy
/// non-zero) when ANY record is in it, otherwise the success class; within
/// the preferred class take the latest `finished_at`, ties broken by
/// instance name. A run whose failure is a kill-before-record (no terminal
/// record at all) selects nothing — the run log then carries no stdout/
/// stderr/exit_code rather than a fabricated stream.
///
/// Rationale: the run's own stderr/stdout live per rule; the one a WES
/// client needs is the evidence of why the run ended the way it did — the
/// last failing attempt when there is one, else the last completed attempt
/// (for a successful run: the final node's output is the run's output).
pub fn select_run_log_node(records: &BTreeMap<String, RuleRunRecord>) -> Option<SelectedNodeLog> {
    let candidates: Vec<(&String, &RuleRunRecord)> = records
        .iter()
        .filter(|(_, record)| is_terminal(record))
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let pick = |pool: Vec<(&String, &RuleRunRecord)>| -> Option<SelectedNodeLog> {
        pool.into_iter()
            .max_by(|(a_name, a), (b_name, b)| {
                (a.finished_at, a_name.as_str()).cmp(&(b.finished_at, b_name.as_str()))
            })
            .map(|(name, record)| SelectedNodeLog {
                instance: name.clone(),
                record: record.clone(),
            })
    };
    let bad: Vec<_> = candidates
        .iter()
        .copied()
        .filter(|(_, record)| is_bad(record))
        .collect();
    if bad.is_empty() {
        pick(candidates)
    } else {
        pick(bad)
    }
}

/// Resolve ONE recorded stream through the OPT-02 gated reader — the same
/// precedence `GET /api/runs/{id}/nodes/{rule}/tail` uses: a sidecar
/// reference is read stat-first (regular file + exact recorded length),
/// missing/truncated/oversized/FIFO sidecars are UNKNOWN (never an empty
/// success), a record without a sidecar answers its inline text (which for a
/// legacy pre-OPT-02 record IS the full tail), and an underivable workdir
/// makes a referenced sidecar untrustworthy outright.
pub fn resolve_stream_evidence(
    sidecar_workdir: Option<&Path>,
    inline: Option<&str>,
    sidecar: Option<&str>,
    sidecar_bytes: Option<u64>,
) -> StreamEvidence {
    let resolved = match (sidecar_workdir, sidecar) {
        (Some(dir), Some(rel)) => {
            rule_logs::resolve_full_tail_nofollow(dir, inline, Some(rel), sidecar_bytes)
        }
        (None, Some(_)) => FullTail::Unknown,
        (_, None) => FullTail::Inline(inline.unwrap_or("").to_string()),
    };
    match resolved {
        FullTail::Sidecar(text) => StreamEvidence {
            text: Some(text),
            degraded: false,
        },
        FullTail::Inline(text) if text.is_empty() => StreamEvidence {
            text: None,
            degraded: false,
        },
        FullTail::Inline(text) => StreamEvidence {
            text: Some(text),
            degraded: false,
        },
        FullTail::Unknown => StreamEvidence {
            text: inline.map(str::to_string),
            degraded: true,
        },
    }
}

/// The run-level `exit_code` for the chosen node, honestly scoped:
///
/// - `COMPLETE` → `0`: the executor attributes the terminal `completed`
///   status from the CLI wrapper's exit code 0, so a completed run implies
///   exit 0 by the engine's own contract.
/// - `EXECUTOR_ERROR` → the chosen failing attempt's recorded exit code when
///   one exists; otherwise the CLI wrapper's `.exit-code` record (the
///   executor's own hardened read: regular file, bounded, mtime-guarded
///   against the run's start), covering a failure before any rule recorded
///   an attempt or an attempt killed by a signal; absent when neither is
///   known (unknown is never rendered as 0).
/// - every other state → absent: no program exit is known yet (live) or the
///   run was cancelled without a recorded exit (the engine's cancel path
///   writes a terminal status, not an exit code).
pub fn run_exit_code(
    state: WesState,
    selected: Option<&SelectedNodeLog>,
    wrapper_exit: Option<i32>,
) -> Option<i32> {
    match state {
        WesState::Complete => Some(0),
        WesState::ExecutorError => selected.and_then(|s| s.record.exit_code).or(wrapper_exit),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::execution::types::RunStatus;
    use oxo_flow_core::executor::CheckpointState;
    use oxo_flow_core::executor::checkpoint::RuleRunRecord;

    /// THE mapping table: every variant of the core `RunStatus` enum, mapped
    /// and asserted — not an example, the complete domain (the "don't mirror
    /// semantics — share them" invariant). The exhaustive `match` makes a
    /// future variant a compile error; this test pins the VALUES.
    #[test]
    fn wes_state_maps_every_core_run_status_variant() {
        let table = [
            (RunStatus::Queued, WesState::Queued),
            (RunStatus::Running, WesState::Running),
            (RunStatus::Paused, WesState::Paused),
            (RunStatus::Completed, WesState::Complete),
            (RunStatus::Failed, WesState::ExecutorError),
            (RunStatus::Cancelled, WesState::Canceled),
        ];
        for (core, wes) in &table {
            assert_eq!(wes_state(core.clone()), *wes, "{core:?} must map to {wes}");
        }
        // The four never-emitted states stay unreachable from the six core
        // statuses.
        for (core, _) in &table {
            assert!(
                !matches!(
                    wes_state(core.clone()),
                    WesState::Unknown
                        | WesState::Initializing
                        | WesState::SystemError
                        | WesState::Canceling
                        | WesState::Preempted
                ),
                "{core:?} must never map to a never-emitted state"
            );
        }
    }

    /// Every status string the server writes parses through the serde
    /// contract and lands on the same value [`wes_state`] gives the variant.
    #[test]
    fn row_status_strings_map_exactly_like_the_variants() {
        let table = [
            ("queued", RunStatus::Queued, WesState::Queued),
            ("running", RunStatus::Running, WesState::Running),
            ("paused", RunStatus::Paused, WesState::Paused),
            ("completed", RunStatus::Completed, WesState::Complete),
            ("failed", RunStatus::Failed, WesState::ExecutorError),
            ("cancelled", RunStatus::Cancelled, WesState::Canceled),
        ];
        for (text, variant, expected) in &table {
            assert_eq!(wes_state_from_row_status(text), *expected, "{text}");
            assert_eq!(
                wes_state(variant.clone()),
                *expected,
                "{text} ↔ {variant:?}"
            );
        }
    }

    /// A status string the server never writes answers UNKNOWN — the spec's
    /// safe default — never a plausible-looking QUEUED.
    #[test]
    fn unknown_row_status_answers_unknown_not_a_guess() {
        assert_eq!(wes_state_from_row_status("preempted"), WesState::Unknown);
        assert_eq!(wes_state_from_row_status(""), WesState::Unknown);
        assert_eq!(wes_state_from_row_status("Queued"), WesState::Unknown);
    }

    fn record(
        status: Option<&str>,
        exit_code: Option<i32>,
        finished: Option<i64>,
    ) -> RuleRunRecord {
        RuleRunRecord {
            status: status.map(str::to_string),
            exit_code,
            finished_at: finished
                .map(|secs| chrono::DateTime::from_timestamp(secs, 0).expect("test timestamp")),
            ..RuleRunRecord::default()
        }
    }

    fn map(entries: &[(&str, RuleRunRecord)]) -> BTreeMap<String, RuleRunRecord> {
        entries
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    // ------------------------------------------------------- selection

    #[test]
    fn selection_prefers_the_latest_failing_attempt() {
        let records = map(&[
            ("a_good", record(Some("success"), Some(0), Some(100))),
            ("b_bad_old", record(Some("failed"), Some(1), Some(200))),
            ("c_bad_new", record(Some("failed"), Some(2), Some(300))),
            ("d_good_after", record(Some("success"), Some(0), Some(400))),
        ]);
        let picked = select_run_log_node(&records).expect("a terminal record exists");
        // The failing class wins over any later success: the run FAILED, so
        // the evidence a client needs is the failure, not the newest output.
        assert_eq!(picked.instance, "c_bad_new");
        assert_eq!(picked.record.exit_code, Some(2));
    }

    #[test]
    fn selection_tie_breaks_by_instance_name() {
        let records = map(&[
            ("beta", record(Some("failed"), Some(1), Some(300))),
            ("alpha", record(Some("failed"), Some(1), Some(300))),
        ]);
        let picked = select_run_log_node(&records).expect("pick");
        assert_eq!(picked.instance, "beta", "latest time ties break by name");
    }

    #[test]
    fn successful_run_selects_the_latest_completed_attempt() {
        let records = map(&[
            ("first", record(Some("success"), Some(0), Some(100))),
            ("second", record(Some("skipped"), None, Some(150))),
            ("third", record(Some("success"), Some(0), Some(200))),
        ]);
        let picked = select_run_log_node(&records).expect("pick");
        assert_eq!(picked.instance, "third");
    }

    #[test]
    fn legacy_exit_code_records_are_classified_without_a_status() {
        let records = map(&[
            ("legacy_ok", record(None, Some(0), Some(100))),
            ("legacy_bad", record(None, Some(9), Some(50))),
        ]);
        let picked = select_run_log_node(&records).expect("pick");
        assert_eq!(picked.instance, "legacy_bad", "non-zero legacy exit is bad");
    }

    #[test]
    fn a_run_with_no_terminal_record_selects_nothing() {
        let records = map(&[("running_now", record(None, None, None))]);
        assert!(select_run_log_node(&records).is_none());
        assert!(select_run_log_node(&BTreeMap::new()).is_none());
    }

    // ------------------------------------------------ stream evidence

    /// Write a real sidecar + checkpoint record and resolve both streams
    /// through the actual files (the resolver's contract is file behavior).
    #[test]
    fn stream_evidence_reads_a_trusted_sidecar_and_degrades_on_truncation() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rel = rule_logs::sidecar_rel_path("trim_S1", rule_logs::SidecarStream::Stderr);
        let path = tmp.path().join(&rel);
        std::fs::create_dir_all(path.parent().unwrap()).expect("mkdir");
        std::fs::write(&path, "the full recorded tail\n").expect("sidecar");

        let trusted = resolve_stream_evidence(
            Some(tmp.path()),
            Some("excerpt"),
            Some(rel.as_str()),
            Some("the full recorded tail\n".len() as u64),
        );
        assert_eq!(trusted.text.as_deref(), Some("the full recorded tail\n"));
        assert!(!trusted.degraded);

        // Truncated behind the checkpoint's back: length mismatch → unknown
        // → the inline excerpt ships with the degradation marker, never an
        // empty success.
        let truncated = resolve_stream_evidence(
            Some(tmp.path()),
            Some("excerpt"),
            Some(rel.as_str()),
            Some("the full recorded tail\n".len() as u64 + 5),
        );
        assert_eq!(truncated.text.as_deref(), Some("excerpt"));
        assert!(truncated.degraded);
    }

    #[test]
    fn stream_evidence_answers_inline_for_records_without_a_sidecar() {
        let inline =
            resolve_stream_evidence(Some(Path::new("/unused")), Some("inline tail"), None, None);
        assert_eq!(inline.text.as_deref(), Some("inline tail"));
        assert!(!inline.degraded);

        // Nothing recorded at all: absent, never an empty string.
        let empty = resolve_stream_evidence(Some(Path::new("/unused")), None, None, None);
        assert_eq!(empty.text, None);
        assert!(!empty.degraded);

        // A referenced sidecar with no derivable workdir is untrusted.
        let foreign = resolve_stream_evidence(None, Some("excerpt"), Some("x.tail"), Some(3));
        assert_eq!(foreign.text.as_deref(), Some("excerpt"));
        assert!(foreign.degraded);
    }

    // ------------------------------------------------------ exit codes

    #[test]
    fn run_exit_code_is_honest_per_state() {
        let failed = SelectedNodeLog {
            instance: "x".into(),
            record: record(Some("failed"), Some(3), Some(1)),
        };
        assert_eq!(run_exit_code(WesState::Complete, None, None), Some(0));
        assert_eq!(
            run_exit_code(WesState::ExecutorError, Some(&failed), None),
            Some(3)
        );
        // A failure recorded with only a signal has NO exit code of its own —
        // the CLI wrapper's .exit-code record (when the executor recorded
        // one) is the fallback; with neither, the value stays absent, never 0.
        let signalled = SelectedNodeLog {
            instance: "x".into(),
            record: record(Some("failed"), None, Some(1)),
        };
        assert_eq!(
            run_exit_code(WesState::ExecutorError, Some(&signalled), Some(137)),
            Some(137)
        );
        assert_eq!(
            run_exit_code(WesState::ExecutorError, Some(&signalled), None),
            None
        );
        assert_eq!(
            run_exit_code(WesState::ExecutorError, None, Some(2)),
            Some(2),
            "a kill-before-record failure still names the CLI's exit"
        );
        for state in [WesState::Queued, WesState::Running, WesState::Canceled] {
            assert_eq!(
                run_exit_code(state, Some(&failed), Some(1)),
                None,
                "{state}"
            );
        }
    }

    // ----------------------------------------------- request translation

    fn fields_with_attachments(
        url: &str,
        params: Option<&str>,
        attachments: Vec<(&str, &str)>,
    ) -> WesRunFields {
        WesRunFields {
            workflow_url: Some(url.into()),
            workflow_params: params.map(str::to_string),
            workflow_type: Some("OXO-FLOW".into()),
            workflow_type_version: Some("1".into()),
            attachments: attachments
                .into_iter()
                .map(|(n, c)| (n.to_string(), c.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    const TOML: &str = "[workflow]\nname = \"x\"\nversion = \"1.0\"\n";

    #[test]
    fn translation_happy_path_splits_primary_and_includes() {
        let translated = translate_run_request(fields_with_attachments(
            "file://pipeline/workflow.oxoflow",
            Some(r#"{"min_quality": 30, "mode": "fast", "trim": true}"#),
            vec![
                ("pipeline/workflow.oxoflow", TOML),
                ("envs/pixi.toml", "[env]"),
            ],
        ))
        .expect("valid request");
        assert_eq!(translated.toml_content, TOML);
        assert_eq!(
            translated
                .include_files
                .get("envs/pixi.toml")
                .map(String::as_str),
            Some("[env]")
        );
        assert_eq!(
            translated.config_overrides,
            ["min_quality=30", "mode=fast", "trim=true"]
        );
        assert_eq!(
            translated.echo.workflow_url,
            "file://pipeline/workflow.oxoflow"
        );
        assert_eq!(translated.echo.workflow_type, "OXO-FLOW");
    }

    #[test]
    fn cwl_and_wdl_are_refused_with_the_import_refusal_named() {
        for language in ["CWL", "WDL", "cwl", "NEXTFLOW", ""] {
            let mut fields = fields_with_attachments("workflow.oxoflow", Some("{}"), vec![]);
            if language.is_empty() {
                fields.workflow_type = None;
            } else {
                fields.workflow_type = Some(language.into());
            }
            let err = translate_run_request(fields).expect_err("refused");
            assert_eq!(
                err.code,
                if language.is_empty() {
                    "MISSING_WORKFLOW_TYPE"
                } else {
                    "UNSUPPORTED_WORKFLOW_TYPE"
                }
            );
            if !language.is_empty() {
                assert!(
                    err.suggestion
                        .as_deref()
                        .is_some_and(|s| s.contains("not imported")),
                    "the refusal must name the no-import policy: {err:?}"
                );
            }
        }
    }

    #[test]
    fn external_workflow_urls_are_refused_without_a_fetch() {
        for url in [
            "https://example.com/wf.oxoflow",
            "http://example.com/wf.oxoflow",
            "s3://bucket/wf.oxoflow",
        ] {
            let err = translate_run_request(fields_with_attachments(
                url,
                Some("{}"),
                vec![("workflow.oxoflow", TOML)],
            ))
            .expect_err("refused");
            assert_eq!(err.code, "UNSUPPORTED_WORKFLOW_URL", "{url}");
        }
    }

    #[test]
    fn workflow_url_must_name_an_attachment() {
        let err = translate_run_request(fields_with_attachments(
            "missing.oxoflow",
            Some("{}"),
            vec![("workflow.oxoflow", TOML)],
        ))
        .expect_err("refused");
        assert_eq!(err.code, "WORKFLOW_URL_UNRESOLVED");
        assert!(
            err.suggestion
                .as_deref()
                .is_some_and(|s| s.contains("workflow.oxoflow")),
            "the suggestion lists the attached names: {err:?}"
        );
    }

    #[test]
    fn workflow_params_is_required_and_scalar_typed() {
        let err = translate_run_request(fields_with_attachments(
            "workflow.oxoflow",
            None,
            vec![("workflow.oxoflow", TOML)],
        ))
        .expect_err("refused");
        assert_eq!(err.code, "MISSING_WORKFLOW_PARAMS");

        for bad in [
            "not json",
            "[1,2]",
            r#"{"nest": {"a": 1}}"#,
            r#"{"list": [1]}"#,
            r#"{"n": null}"#,
        ] {
            let err = translate_run_request(fields_with_attachments(
                "workflow.oxoflow",
                Some(bad),
                vec![("workflow.oxoflow", TOML)],
            ))
            .expect_err("refused");
            assert!(
                matches!(
                    err.code,
                    "INVALID_WORKFLOW_PARAMS" | "INVALID_WORKFLOW_PARAM"
                ),
                "{bad} → {err:?}"
            );
        }

        // The empty object is valid and yields no overrides.
        let ok = translate_run_request(fields_with_attachments(
            "workflow.oxoflow",
            Some("{}"),
            vec![("workflow.oxoflow", TOML)],
        ))
        .expect("valid");
        assert!(ok.config_overrides.is_empty());
    }

    #[test]
    fn version_engine_and_shapes_are_validated() {
        let mut fields = fields_with_attachments(
            "workflow.oxoflow",
            Some("{}"),
            vec![("workflow.oxoflow", TOML)],
        );
        fields.workflow_type_version = Some("v1.0".into());
        assert_eq!(
            translate_run_request(fields).expect_err("refused").code,
            "UNSUPPORTED_WORKFLOW_TYPE_VERSION"
        );

        let mut fields = fields_with_attachments(
            "workflow.oxoflow",
            Some("{}"),
            vec![("workflow.oxoflow", TOML)],
        );
        fields.workflow_engine = Some("cromwell".into());
        assert_eq!(
            translate_run_request(fields).expect_err("refused").code,
            "UNSUPPORTED_WORKFLOW_ENGINE"
        );

        let mut fields = fields_with_attachments(
            "workflow.oxoflow",
            Some("{}"),
            vec![("workflow.oxoflow", TOML)],
        );
        fields.tags = Some(r#"{"run": 5}"#.into());
        assert_eq!(
            translate_run_request(fields).expect_err("refused").code,
            "INVALID_TAGS"
        );

        let mut fields = fields_with_attachments(
            "workflow.oxoflow",
            Some("{}"),
            vec![("workflow.oxoflow", TOML)],
        );
        fields.workflow_engine_parameters = Some("[]".into());
        assert_eq!(
            translate_run_request(fields).expect_err("refused").code,
            "INVALID_WORKFLOW_ENGINE_PARAMETERS"
        );
    }

    #[test]
    fn duplicate_attachments_are_refused() {
        let err = translate_run_request(fields_with_attachments(
            "workflow.oxoflow",
            Some("{}"),
            vec![("workflow.oxoflow", TOML), ("workflow.oxoflow", TOML)],
        ))
        .expect_err("refused");
        assert_eq!(err.code, "DUPLICATE_ATTACHMENT");
    }

    /// The translated include map feeds create_run's hardened include gate;
    /// this pins that non-primary attachments — and ONLY those — land there,
    /// so a malicious primary NAME never reaches the filesystem staging path
    /// (the primary's content is written as `workflow.oxoflow` regardless of
    /// its attachment name).
    #[test]
    fn the_primary_document_never_enters_the_include_map() {
        let translated = translate_run_request(fields_with_attachments(
            "weird name with spaces.oxoflow",
            Some("{}"),
            vec![
                ("weird name with spaces.oxoflow", TOML),
                (
                    "sub/dir/helper.oxoflow",
                    "[[rules]]\nname=\"h\"\noutput=[\"h.txt\"]\nshell=\"echo h > {output}\"\n",
                ),
            ],
        ))
        .expect("valid");
        assert_eq!(translated.toml_content, TOML);
        assert!(
            !translated
                .include_files
                .contains_key("weird name with spaces.oxoflow")
        );
        assert!(
            translated
                .include_files
                .contains_key("sub/dir/helper.oxoflow")
        );
    }

    /// The engine's checkpoint record type is what the aggregation walks;
    /// pin the map + save/load round-trip this module relies on.
    #[test]
    fn checkpoint_records_round_trip_through_the_engine_types() {
        let mut ck = CheckpointState::new();
        ck.rule_runs
            .insert("align_S1".into(), record(Some("failed"), Some(1), Some(10)));
        let dir = tempfile::tempdir().expect("tempdir");
        ck.save_to_file(&oxo_flow_core::executor::CheckpointState::default_path(
            dir.path(),
        ))
        .expect("save");
        let loaded = CheckpointState::load_from_file(&CheckpointState::default_path(dir.path()))
            .expect("load");
        let picked = select_run_log_node(&loaded.rule_runs).expect("pick");
        assert_eq!(picked.instance, "align_S1");
    }
}
