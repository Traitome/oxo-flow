//! Pure logic of the GA4GH WES 1.1.0 surface (stages 1-2).
//!
//! Everything here is a projection of data the engine already produced —
//! state mapping (run-level and per-task), request translation onto the
//! existing create-run contract, the run-level log aggregation, the
//! per-task log projection, task pagination, and the recorded output
//! manifest projection. No business logic is invented: the WES handler
//! delegates run creation to the SAME `create_run` handler the SPA uses, so
//! admission (`claim_run_row`), quota, rate limiting, staging, and the
//! spawned CLI pipeline are byte-identical.

use std::collections::BTreeMap;
use std::path::Path;

use crate::domains::execution::checkpoint_status;
use crate::domains::execution::types::{NodeStatus, RunStatus};
use crate::domains::ga4gh::types::{
    StreamEvidence, WesOutputEntry, WesRunRequestEcho, WesState, WesTaskLog,
};
use oxo_flow_core::executor::CheckpointState;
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

/// THE per-rule state mapping: the web's [`NodeStatus`] → the WES `State`
/// enum as one `#[must_use]` function, exhaustive over the enum by
/// construction (adding a `NodeStatus` variant fails to compile here instead
/// of silently misreporting). Documented contract:
///
/// - `Pending → QUEUED`, `Running → RUNNING`, `Success → COMPLETE`,
///   `Failed → EXECUTOR_ERROR`, `Cancelled → CANCELED`
/// - `Skipped → UNKNOWN`: the web's skipped bucket conflates two outcomes
///   that are NOT successes — a `when` gate that never fired, and
///   fail-fast-abort collateral (a sibling killed after a required rule
///   failed). Mapping it to `COMPLETE` would claim a killed rule succeeded.
///   Consumers must call [`task_state_with_evidence`], which classifies the
///   skip from checkpoint evidence; this total mapping is the safe fallback
///   for a caller with no evidence.
/// - `INITIALIZING` / `PAUSED` / `CANCELING` / `PREEMPTED` are never
///   emitted from a per-rule status: the engine has no per-task
///   initializing/pausing/preempting phase, and cancellation is persisted as
///   a single terminal write (no observable `CANCELING` window).
///   `SYSTEM_ERROR` is emitted only for abort collateral (via
///   [`task_state_with_evidence`]); a genuine rule failure is
///   `EXECUTOR_ERROR`.
#[must_use]
pub fn wes_state_for_node(status: NodeStatus) -> WesState {
    match status {
        NodeStatus::Pending => WesState::Queued,
        NodeStatus::Running => WesState::Running,
        NodeStatus::Success => WesState::Complete,
        NodeStatus::Failed => WesState::ExecutorError,
        NodeStatus::Cancelled => WesState::Canceled,
        NodeStatus::Skipped => WesState::Unknown,
    }
}

/// Map a checkpoint-derived per-rule status onto the WES state. A
/// `rule_runs` record whose rule the checkpoint's status sets do not
/// account for answers `UNKNOWN` (the spec's designed safe default) — never
/// a guessed `COMPLETE`.
#[must_use]
pub fn task_state(status: Option<NodeStatus>) -> WesState {
    status.map_or(WesState::Unknown, wes_state_for_node)
}

/// Map a recorded attempt's own outcome onto the WES state — the fallback
/// for a `rule_runs` record the checkpoint's status sets do not account for,
/// such as a stale in-flight entry after the run was paused or a terminal
/// row was finalized by the lease reaper (neither touches the checkpoint).
///
/// The record's own terminal status is the evidence: `success → COMPLETE`,
/// `failed`/`timed_out → EXECUTOR_ERROR`, `cancelled → CANCELED`, and the
/// legacy exit-code-only shape maps by its code. A `running`/`pending`/absent
/// outcome answers `UNKNOWN` — never a live-state claim from a stale record.
#[must_use]
pub fn record_state(record: &RuleRunRecord) -> WesState {
    match record.status.as_deref() {
        Some("success") => WesState::Complete,
        Some("failed") | Some("timed_out") => WesState::ExecutorError,
        Some("cancelled") => WesState::Canceled,
        // "running"/"pending"/"skipped"/an unknown string: no terminal
        // outcome to claim.
        Some(_) => WesState::Unknown,
        None => match record.exit_code {
            Some(0) => WesState::Complete,
            Some(_) => WesState::ExecutorError,
            None => WesState::Unknown,
        },
    }
}

/// Map a checkpoint-derived per-rule status onto the WES state, resolving
/// [`NodeStatus::Skipped`] from checkpoint evidence instead of pretending
/// the rule succeeded.
///
/// The shared [`checkpoint_status::skip_class`] classification (the same
/// predicates the SPA derivation uses) decides:
///
/// - abort collateral (the run's fail-fast abort killed the rule) →
///   `SYSTEM_ERROR`, with a `system_logs` note carrying the engine's
///   recorded `skip_reason` verbatim — the rule never completed;
/// - a `when`-gated rule → `UNKNOWN`, with a note saying it never executed
///   (WES has no SKIPPED value, and neither COMPLETE nor EXECUTOR_ERROR is
///   true);
/// - an unclassified skip → `UNKNOWN`, never a fabricated success.
///
/// A genuine up-to-date resume completion derives `Success` and therefore
/// maps to `COMPLETE` through the ordinary path.
///
/// With NO derived status, the rule is one the checkpoint's status sets do
/// not account for (a stale in-flight entry after a pause or a reaped
/// terminal row, or an inconsistent checkpoint): render the recorded
/// attempt's own outcome through [`record_state`] — never a live-state
/// claim. When the stale in-flight markers are present, a neutral note says
/// the record predates the current invocation and is shown as recorded
/// (never that the task is executing).
#[must_use]
pub fn task_state_with_evidence(
    status: Option<NodeStatus>,
    checkpoint: &CheckpointState,
    rule: &str,
    run_status: &str,
) -> (WesState, Option<String>) {
    match status {
        Some(NodeStatus::Skipped) => {
            match checkpoint_status::skip_class(checkpoint, rule, run_status) {
                Some(checkpoint_status::SkipClass::AbortCollateral) => {
                    let reason = checkpoint
                        .rule_runs
                        .get(rule)
                        .and_then(|record| record.skip_reason.as_deref())
                        .unwrap_or("the engine recorded no skip reason");
                    (
                        WesState::SystemError,
                        Some(format!(
                            "the rule did not complete: the run's fail-fast abort killed it before \
                         it finished (recorded skip reason: {reason})"
                        )),
                    )
                }
                Some(checkpoint_status::SkipClass::WhenGated) => (
                    WesState::Unknown,
                    Some("the rule never executed: its `when` gate evaluated false".to_string()),
                ),
                None => (
                    WesState::Unknown,
                    Some("the rule did not execute in this run".to_string()),
                ),
            }
        }
        Some(node) => (wes_state_for_node(node), None),
        None => match checkpoint.rule_runs.get(rule) {
            Some(record) => {
                // The checkpoint's in-flight set is stale once the run is
                // paused or terminal; the LAST RECORDED ATTEMPT is the
                // evidence to render, with no claim that it is executing.
                // The provenance wording mirrors `record_is_preserved`'s
                // record-status gate: a `status:"running"` record is a
                // CURRENT submit placeholder (`begin_execution_pass` leaves
                // its marker set, and a pause freezes the checkpoint), so
                // calling it a predating attempt would be false.
                let note = if run_status == "running" {
                    None
                } else if record.status.as_deref() == Some("running") {
                    Some(
                        "a cluster submit placeholder is recorded; the run is not executing"
                            .to_string(),
                    )
                } else if checkpoint.running.contains(rule)
                    && checkpoint.skipped_attempts.contains_key(rule)
                {
                    Some(
                        "the recorded attempt predates the current invocation; the run is not \
                         executing, so the attempt is shown as recorded"
                            .to_string(),
                    )
                } else {
                    None
                };
                (record_state(record), note)
            }
            None => (WesState::Unknown, None),
        },
    }
}

/// Whether a checkpoint record describes an attempt from an EARLIER
/// invocation of the same workdir rather than the current one.
///
/// A resumed/re-attempted rule is in the persisted in-flight set while its
/// previous invocation's `rule_runs` record is still present and marked in
/// `skipped_attempts` (`begin_execution_pass`); presenting that preserved
/// record's logs/exit code as the current attempt would be false. A fresh
/// cluster submit-time placeholder (`status == "running"`) is this
/// invocation's own record even while the marker is still set, so it is not
/// treated as preserved.
///
/// Suppression requires ACTUAL liveness: the run ROW must say `running`. The
/// checkpoint's in-flight set goes stale when the user pauses a run (the row
/// becomes `paused`, the process is stopped) or when the lease reaper
/// finalizes a row after a server crash — neither touches the checkpoint, so
/// a paused/terminal row must render the last recorded attempt instead of
/// claiming the old attempt is executing now.
#[must_use]
pub fn record_is_preserved(checkpoint: &CheckpointState, rule: &str, run_status: &str) -> bool {
    run_status == "running"
        && checkpoint.running.contains(rule)
        && checkpoint.skipped_attempts.contains_key(rule)
        && checkpoint
            .rule_runs
            .get(rule)
            .is_some_and(|record| record.status.as_deref() != Some("running"))
}

/// Prefix of the opaque `ListTasks` continuation token. The payload is the
/// last task id served, hex-encoded so an arbitrary rule-instance name
/// (spaces, `:`, `/`, non-ASCII) survives query-string transport; the
/// scheme is versioned so a future encoding change is distinguishable.
const TASK_PAGE_TOKEN_PREFIX: &str = "t1:";

/// Encode the opaque continuation token for a task page: the last task id
/// served, hex-encoded under the versioned prefix. Stable and deterministic
/// — the same page always mints the same token.
#[must_use]
pub fn encode_task_page_token(last_task_id: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(TASK_PAGE_TOKEN_PREFIX.len() + last_task_id.len() * 2);
    out.push_str(TASK_PAGE_TOKEN_PREFIX);
    for byte in last_task_id.as_bytes() {
        // Writing into a String cannot fail.
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Decode a `ListTasks` `page_token` into the last task id of the previous
/// page. An absent or empty token starts at the first page (`Ok(None)`); a
/// token this server did not mint is a structured `INVALID_PAGE_TOKEN`
/// (400), never silently treated as "first page" (which would loop a
/// client forever on a typo).
pub fn decode_task_page_token(raw: Option<&str>) -> Result<Option<String>, WesFieldError> {
    let Some(raw) = raw.map(str::trim).filter(|token| !token.is_empty()) else {
        return Ok(None);
    };
    let invalid = |detail: &str| {
        WesFieldError::new(
            "INVALID_PAGE_TOKEN",
            format!("page_token '{raw}' is not a task-list continuation token this server minted ({detail})"),
        )
        .with_suggestion(
            "Pass the next_page_token value from the previous ListTasks response verbatim; \
             an absent or empty token starts at the first page.",
        )
    };
    let Some(hex) = raw.strip_prefix(TASK_PAGE_TOKEN_PREFIX) else {
        return Err(invalid("unrecognized token scheme"));
    };
    if hex.is_empty() {
        return Err(invalid("empty token payload"));
    }
    if hex.len() % 2 != 0 {
        return Err(invalid("odd-length hex payload"));
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    let chars: Vec<char> = hex.chars().collect();
    for pair in chars.chunks(2) {
        let hi = pair[0].to_digit(16);
        let lo = pair.get(1).and_then(|c| c.to_digit(16));
        match (hi, lo) {
            (Some(hi), Some(lo)) => bytes.push((hi * 16 + lo) as u8),
            _ => return Err(invalid("non-hex payload")),
        }
    }
    let id = String::from_utf8(bytes).map_err(|_| invalid("payload is not UTF-8"))?;
    Ok(Some(id))
}

/// Slice one page of task ids in the checkpoint's stable key order
/// (ascending `rule_runs` key — the ordering `ListTasks` promises). `after`
/// is the last id of the previous page (exclusive); the returned token is
/// `None` when this page is the last. A `page_size` of 0 is treated as 1
/// (the handler clamps anyway).
#[must_use]
pub fn paginate_task_ids<'a, I>(
    ids: I,
    after: Option<&str>,
    page_size: usize,
) -> (Vec<&'a str>, Option<String>)
where
    I: IntoIterator<Item = &'a str>,
{
    let page_size = page_size.max(1);
    let mut selected: Vec<&'a str> = Vec::new();
    let mut more = false;
    for id in ids {
        if after.is_some_and(|cursor| id <= cursor) {
            continue;
        }
        if selected.len() == page_size {
            more = true;
            break;
        }
        selected.push(id);
    }
    let next = if more {
        selected.last().copied().map(encode_task_page_token)
    } else {
        None
    };
    (selected, next)
}

/// Resolve the spec's `page_size` query parameter for `ListTasks`.
///
/// The 1.1.0 schema says the implementation "must not return more items
/// than `page_size`", so a zero page size cannot make progress and is
/// refused with a structured 400 `INVALID_PAGE_SIZE` (the literal
/// empty-page reading would return an empty page AND an empty continuation
/// token, falsely telling the client the walk ended). A negative value is
/// refused the same way; an oversized value is capped at 500 (returning
/// fewer items than requested is allowed). An absent value defaults to 50.
pub fn resolve_task_page_size(raw: Option<i64>) -> Result<usize, WesFieldError> {
    match raw {
        None => Ok(50),
        Some(size) if size <= 0 => Err(WesFieldError::new(
            "INVALID_PAGE_SIZE",
            format!("page_size {size} cannot make progress; it must be a positive integer"),
        )
        .with_suggestion(
            "Omit page_size (default 50) or send a positive value; the server caps a page \
             at 500 items.",
        )),
        Some(size) => Ok(size.min(500) as usize),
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
///   persisted (explicitly documented non-behavior).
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

/// `workflow_params` is REQUIRED by this mapping (the issue's acceptance
/// names it explicitly) and must be a JSON object of scalars.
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

/// Format a checkpoint timestamp the way the WES spec spells ISO 8601
/// (`%Y-%m-%dT%H:%M:%SZ`): second precision, `Z` suffix.
fn wes_timestamp(ts: chrono::DateTime<chrono::Utc>) -> String {
    ts.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Build the WES `TaskLog` for one checkpoint rule record.
///
/// Reuse, never retype: stdout/stderr resolve through
/// [`resolve_stream_evidence`] — the SAME OPT-02 gated reader the run-level
/// log uses (stat-first regular file + exact recorded length,
/// no-follow semantics). A missing/truncated/oversized/FIFO sidecar
/// degrades to the inline excerpt AND adds a `system_logs` note; nothing
/// recorded stays absent (never an empty success). `exit_code` is the
/// record's own value, absent when the engine recorded none (never
/// fabricated as 0). `state` comes from the shared per-rule mapping.
#[must_use]
pub fn build_task_log(
    task_id: &str,
    record: &RuleRunRecord,
    sidecar_workdir: Option<&Path>,
    state: WesState,
    state_note: Option<String>,
    preserved_attempt: bool,
) -> WesTaskLog {
    let mut system_logs = Vec::new();
    if let Some(note) = state_note {
        system_logs.push(note);
    }

    // A preserved record belongs to an earlier invocation: its command,
    // logs, timings, and exit code describe work that is not this task's
    // current execution. Show none of it — unknown is never evidence — and
    // say why.
    if preserved_attempt {
        system_logs.push(
            "the recorded attempt for this rule predates the current invocation; the task is \
             executing now — the previous attempt's command, logs, timings, and exit code are \
             not shown"
                .to_string(),
        );
        return WesTaskLog {
            id: task_id.to_string(),
            name: task_id.to_string(),
            state,
            cmd: None,
            start_time: None,
            end_time: None,
            stdout: None,
            stderr: None,
            exit_code: None,
            system_logs: Some(system_logs),
        };
    }

    let stderr = resolve_stream_evidence(
        sidecar_workdir,
        record.stderr_tail.as_deref(),
        record.stderr_tail_sidecar.as_deref(),
        record.stderr_tail_sidecar_bytes,
    );
    let stdout = resolve_stream_evidence(
        sidecar_workdir,
        record.stdout_tail.as_deref(),
        record.stdout_tail_sidecar.as_deref(),
        record.stdout_tail_sidecar_bytes,
    );
    if stderr.degraded {
        system_logs.push(format!(
            "the recorded full stderr tail of task '{task_id}' could not be read (the \
             sidecar is missing, truncated, oversized, or not a regular file); the inline \
             excerpt is shown instead"
        ));
    }
    if stdout.degraded {
        system_logs.push(format!(
            "the recorded full stdout tail of task '{task_id}' could not be read (the \
             sidecar is missing, truncated, oversized, or not a regular file); the inline \
             excerpt is shown instead"
        ));
    }
    WesTaskLog {
        id: task_id.to_string(),
        // The checkpoint persists no separate display name for an expanded
        // instance; the instance key IS the engine's task name.
        name: task_id.to_string(),
        state,
        cmd: record.command.clone().map(|command| vec![command]),
        start_time: record.started_at.map(wes_timestamp),
        end_time: record.finished_at.map(wes_timestamp),
        stdout: stdout.text,
        stderr: stderr.text,
        exit_code: record.exit_code,
        system_logs: if system_logs.is_empty() {
            None
        } else {
            Some(system_logs)
        },
    }
}

/// Project the checkpoint's recorded output manifests onto the WES
/// `RunLog.outputs` object (the spec leaves the object's shape
/// implementation-defined).
///
/// `None` when the checkpoint records no manifests (a legacy checkpoint, or
/// a run that produced no recorded outputs) — never `{}`, which would claim
/// the workflow produced no outputs. Entries are reported exactly as
/// recorded: a missing `sha256` stays absent, and file existence is NOT
/// re-checked here (that is `provenance verify`'s job, not the log
/// endpoint's).
#[must_use]
pub fn project_outputs(
    checkpoint: &CheckpointState,
) -> Option<BTreeMap<String, Vec<WesOutputEntry>>> {
    if checkpoint.output_manifests.is_empty() {
        return None;
    }
    Some(
        checkpoint
            .output_manifests
            .iter()
            .map(|(rule, entries)| {
                let projected = entries
                    .iter()
                    .map(|entry| WesOutputEntry {
                        path: entry.path.clone(),
                        size: entry.size,
                        sha256: entry.sha256.clone(),
                    })
                    .collect();
                (rule.clone(), projected)
            })
            .collect(),
    )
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
        // The five never-emitted states stay unreachable from the six core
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

    // ------------------------------------------------- per-task states

    /// THE per-rule mapping table: every variant of `NodeStatus`, mapped and
    /// asserted — the complete domain, not an example. The exhaustive
    /// `match` makes a future variant a compile error; this test pins the
    /// VALUES.
    #[test]
    fn node_state_mapping_covers_every_node_status_variant() {
        let table = [
            (NodeStatus::Pending, WesState::Queued),
            (NodeStatus::Running, WesState::Running),
            (NodeStatus::Success, WesState::Complete),
            (NodeStatus::Failed, WesState::ExecutorError),
            (NodeStatus::Cancelled, WesState::Canceled),
            // WES has no SKIPPED, and the web's skipped bucket holds abort
            // collateral (a rule killed by the run's fail-fast abort) as
            // well as when-gates — mapping it to COMPLETE would claim the
            // rule succeeded. The total mapping is the safe UNKNOWN;
            // `task_state_with_evidence` classifies abort collateral to
            // SYSTEM_ERROR with the recorded reason.
            (NodeStatus::Skipped, WesState::Unknown),
        ];
        for (node, wes) in &table {
            assert_eq!(
                wes_state_for_node(node.clone()),
                *wes,
                "{node:?} must map to {wes}"
            );
        }
        // The never-emitted states stay unreachable from every per-rule
        // status other than the documented skip fallback.
        for (node, _) in &table {
            if *node == NodeStatus::Skipped {
                continue;
            }
            assert!(
                !matches!(
                    wes_state_for_node(node.clone()),
                    WesState::Unknown
                        | WesState::Initializing
                        | WesState::Paused
                        | WesState::SystemError
                        | WesState::Canceling
                        | WesState::Preempted
                ),
                "{node:?} must never map to a never-emitted state"
            );
        }
        assert_eq!(task_state(None), WesState::Unknown);
        assert_eq!(task_state(Some(NodeStatus::Success)), WesState::Complete);
    }

    /// `Skipped` is evidence-dependent: abort collateral is `SYSTEM_ERROR`
    /// with the engine's skip reason verbatim, a when-gate is `UNKNOWN`,
    /// and a genuine up-to-date reuse is `COMPLETE` through Success.
    #[test]
    fn skipped_tasks_are_classified_from_checkpoint_evidence() {
        let mut ck = CheckpointState::new();
        ck.failed_rules.insert("beta_S1".into());
        ck.rule_runs.insert(
            "beta_S1".into(),
            RuleRunRecord {
                status: Some("failed".into()),
                exit_code: Some(1),
                ..RuleRunRecord::default()
            },
        );
        let reason = "run aborted before this rule finished — required rule 'beta_S1' failed";
        ck.rule_runs.insert(
            "gamma_S1".into(),
            RuleRunRecord {
                status: Some("cancelled".into()),
                skip_reason: Some(reason.into()),
                ..RuleRunRecord::default()
            },
        );
        ck.when_verdicts.insert("gated_S1".into(), false);
        ck.completed_rules.insert("reused_S1".into());
        ck.rule_runs.insert(
            "reused_S1".into(),
            RuleRunRecord {
                status: Some("success".into()),
                exit_code: Some(0),
                ..RuleRunRecord::default()
            },
        );

        // Abort collateral: not COMPLETE, and the note carries the recorded
        // reason verbatim.
        let (state, note) =
            task_state_with_evidence(Some(NodeStatus::Skipped), &ck, "gamma_S1", "failed");
        assert_eq!(state, WesState::SystemError);
        assert!(
            note.as_deref().is_some_and(|n| n.contains(reason)),
            "{note:?}"
        );

        // A when-gated rule never executed: UNKNOWN, never a success.
        let (state, note) =
            task_state_with_evidence(Some(NodeStatus::Skipped), &ck, "gated_S1", "completed");
        assert_eq!(state, WesState::Unknown);
        assert!(
            note.as_deref().is_some_and(|n| n.contains("`when` gate")),
            "{note:?}"
        );

        // Up-to-date reuse derives Success, so it is COMPLETE with no note.
        let (state, note) =
            task_state_with_evidence(Some(NodeStatus::Success), &ck, "reused_S1", "completed");
        assert_eq!(state, WesState::Complete);
        assert_eq!(note, None);

        // Unknown status: UNKNOWN, never a guess.
        assert_eq!(
            task_state_with_evidence(None, &ck, "whatever", "completed"),
            (WesState::Unknown, None)
        );
    }

    /// A preserved `rule_runs` record from an earlier invocation is not the
    /// current attempt; a fresh cluster submit placeholder is.
    #[test]
    fn preserved_records_are_detected_only_for_earlier_attempts() {
        let mut ck = CheckpointState::new();
        ck.running.insert("resumed_S1".into());
        ck.skipped_attempts
            .insert("resumed_S1".into(), "preserved".into());
        ck.rule_runs.insert(
            "resumed_S1".into(),
            RuleRunRecord {
                status: Some("failed".into()),
                exit_code: Some(7),
                ..RuleRunRecord::default()
            },
        );
        assert!(record_is_preserved(&ck, "resumed_S1", "running"));

        // Suppression requires ACTUAL liveness: the checkpoint's in-flight
        // set is stale once the run row is paused or terminal (the process
        // is stopped, or the lease reaper finalized the row) — the last
        // recorded attempt must be rendered, not hidden as "executing now".
        for stale_row in ["paused", "failed", "completed", "cancelled", "queued"] {
            assert!(
                !record_is_preserved(&ck, "resumed_S1", stale_row),
                "a {stale_row} row must not suppress the recorded attempt"
            );
        }

        // A cluster submit-time placeholder is THIS invocation's record even
        // though the pass marker is still set.
        ck.rule_runs.insert(
            "submitted_S1".into(),
            RuleRunRecord {
                status: Some("running".into()),
                ..RuleRunRecord::default()
            },
        );
        ck.running.insert("submitted_S1".into());
        ck.skipped_attempts
            .insert("submitted_S1".into(), "preserved".into());
        assert!(!record_is_preserved(&ck, "submitted_S1", "running"));

        // No marker / not in flight: ordinary current evidence.
        assert!(!record_is_preserved(&ck, "other_S1", "running"));
        ck.running.insert("fresh_S1".into());
        ck.rule_runs
            .insert("fresh_S1".into(), RuleRunRecord::default());
        assert!(!record_is_preserved(&ck, "fresh_S1", "running"));
    }

    /// A stale in-flight record on a PAUSED or terminal row renders the
    /// recorded attempt's own outcome with a neutral note — never the live
    /// "executing now" claim. `record_state` maps every recorded outcome.
    #[test]
    fn stale_in_flight_records_on_non_running_rows_render_recorded_outcomes() {
        let mut ck = CheckpointState::new();
        ck.running.insert("re_S1".into());
        ck.skipped_attempts
            .insert("re_S1".into(), "preserved".into());
        ck.rule_runs.insert(
            "re_S1".into(),
            RuleRunRecord {
                status: Some("failed".into()),
                exit_code: Some(4),
                stderr_tail: Some("PREVIOUS-ATTEMPT-EVIDENCE".into()),
                ..RuleRunRecord::default()
            },
        );
        for row in ["paused", "failed"] {
            let (state, note) = task_state_with_evidence(None, &ck, "re_S1", row);
            assert_eq!(
                state,
                WesState::ExecutorError,
                "a recorded failure on a {row} row is EXECUTOR_ERROR, not a live state"
            );
            let note = note.expect("neutral preservation note");
            assert!(
                note.contains("predates the current invocation"),
                "{row}: {note}"
            );
            assert!(
                !note.contains("executing now") && !note.contains("is executing"),
                "a {row} row must not claim the task is executing: {note}"
            );
        }

        // A `status:"running"` record is a CURRENT cluster submit
        // placeholder, not a predating attempt — even though
        // `begin_execution_pass` leaves its marker set and a pause freezes
        // the checkpoint. The note must say what is true.
        let mut submit = CheckpointState::new();
        submit.running.insert("sub_S1".into());
        submit
            .skipped_attempts
            .insert("sub_S1".into(), "preserved".into());
        submit.rule_runs.insert(
            "sub_S1".into(),
            RuleRunRecord {
                status: Some("running".into()),
                command: Some("CURRENT-SUBMIT cmd".into()),
                ..RuleRunRecord::default()
            },
        );
        for row in ["paused", "failed"] {
            let (state, note) = task_state_with_evidence(None, &submit, "sub_S1", row);
            assert_eq!(state, WesState::Unknown, "{row}");
            let note = note.expect("placeholder note");
            assert!(note.contains("submit placeholder"), "{row}: {note}");
            assert!(
                !note.contains("predates the current invocation"),
                "a current submit placeholder must not be called a predating attempt: {note}"
            );
            assert!(
                !note.contains("executing now") && !note.contains("is executing"),
                "{row}: {note}"
            );
        }

        // Every recorded outcome maps honestly; a stale running placeholder
        // never claims RUNNING.
        let rec = |status: Option<&str>, exit: Option<i32>| RuleRunRecord {
            status: status.map(str::to_string),
            exit_code: exit,
            ..RuleRunRecord::default()
        };
        assert_eq!(
            record_state(&rec(Some("success"), Some(0))),
            WesState::Complete
        );
        assert_eq!(
            record_state(&rec(Some("failed"), Some(1))),
            WesState::ExecutorError
        );
        assert_eq!(
            record_state(&rec(Some("timed_out"), None)),
            WesState::ExecutorError
        );
        assert_eq!(
            record_state(&rec(Some("cancelled"), None)),
            WesState::Canceled
        );
        assert_eq!(record_state(&rec(Some("skipped"), None)), WesState::Unknown);
        assert_eq!(record_state(&rec(Some("running"), None)), WesState::Unknown);
        assert_eq!(record_state(&rec(None, Some(0))), WesState::Complete);
        assert_eq!(record_state(&rec(None, Some(3))), WesState::ExecutorError);
        assert_eq!(record_state(&rec(None, None)), WesState::Unknown);
    }

    // -------------------------------------------------------- pagination

    /// The token is opaque but decodable by this server alone; every
    /// payload shape an instance name can take survives the round trip, and
    /// a token this server did not mint is a structured rejection (never a
    /// silent first-page restart).
    #[test]
    fn task_page_tokens_round_trip_and_reject_foreign_tokens() {
        for id in [
            "a",
            "align_S1",
            "trim:fastq_S1",
            "样本_S1",
            "with space / slash",
        ] {
            let token = encode_task_page_token(id);
            assert!(token.starts_with("t1:"), "{token}");
            assert_eq!(
                decode_task_page_token(Some(&token))
                    .expect("minted token decodes")
                    .as_deref(),
                Some(id),
                "{token}"
            );
            assert_eq!(
                decode_task_page_token(Some(&format!(" {token} ")))
                    .expect("surrounding whitespace is trimmed")
                    .as_deref(),
                Some(id)
            );
        }
        assert_eq!(decode_task_page_token(None).unwrap(), None);
        assert_eq!(decode_task_page_token(Some("")).unwrap(), None);
        assert_eq!(decode_task_page_token(Some("   ")).unwrap(), None);
        for bad in [
            "garbage", "t1", "t1:", "t1:abc", "t1:zz", "t2:61",
            "t1:ff", // valid hex, invalid UTF-8
        ] {
            let err = decode_task_page_token(Some(bad)).expect_err(bad);
            assert_eq!(err.code, "INVALID_PAGE_TOKEN", "{bad}");
            assert!(err.suggestion.is_some(), "{bad}");
        }
    }

    /// Pagination walks the stable key order exactly once, honours the
    /// exclusive cursor, clamps a zero page size, and terminates with no
    /// token.
    #[test]
    fn task_pagination_is_stable_complete_and_exclusive() {
        let ids = ["alpha_S1", "beta_S1", "delta_S1", "gamma_S1", "omega_S1"];
        let (page1, token1) = paginate_task_ids(ids, None, 2);
        assert_eq!(page1, ["alpha_S1", "beta_S1"]);
        let token1 = token1.expect("more pages remain");
        assert_eq!(
            decode_task_page_token(Some(&token1)).unwrap().as_deref(),
            Some("beta_S1"),
            "the token names the last id served"
        );

        let (page2, token2) = paginate_task_ids(ids, Some("beta_S1"), 2);
        assert_eq!(page2, ["delta_S1", "gamma_S1"]);
        assert!(token2.is_some(), "the last fixture has not been served");

        let (page3, token3) = paginate_task_ids(ids, Some("gamma_S1"), 2);
        assert_eq!(page3, ["omega_S1"]);
        assert!(token3.is_none(), "the walk terminates");

        // A cursor from outside the set is still exclusive, not a reset.
        let (unknown_cursor, _) = paginate_task_ids(ids, Some("aaa"), 10);
        assert_eq!(unknown_cursor, ids);
        let (empty, token) = paginate_task_ids(ids, Some("zzz"), 2);
        assert!(empty.is_empty(), "past-the-end answers an empty page");
        assert!(token.is_none());
    }

    /// `page_size` validation: absent defaults to 50, an oversized value is
    /// capped, and a zero/negative value is a structured 400 — a zero-sized
    /// page cannot satisfy a meaningful walk.
    #[test]
    fn task_page_size_rejects_values_that_cannot_make_progress() {
        assert_eq!(resolve_task_page_size(None).unwrap(), 50);
        assert_eq!(resolve_task_page_size(Some(1)).unwrap(), 1);
        assert_eq!(resolve_task_page_size(Some(250)).unwrap(), 250);
        assert_eq!(resolve_task_page_size(Some(9999)).unwrap(), 500);
        for bad in [0, -1, -500] {
            let err = resolve_task_page_size(Some(bad)).expect_err("must reject");
            assert_eq!(err.code, "INVALID_PAGE_SIZE", "{bad}");
            assert!(err.suggestion.is_some(), "{bad}");
        }
    }

    // ---------------------------------------------- task logs / outputs

    #[test]
    fn task_log_reads_the_shared_sidecar_reader_and_never_fabricates() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let rel = rule_logs::sidecar_rel_path("align_S1", rule_logs::SidecarStream::Stderr);
        let path = tmp.path().join(&rel);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        let full = "the full recorded tail\n";
        std::fs::write(&path, full).expect("sidecar");

        let record = RuleRunRecord {
            status: Some("failed".into()),
            exit_code: Some(1),
            command: Some("align in > out".into()),
            started_at: chrono::DateTime::from_timestamp(10, 0),
            finished_at: chrono::DateTime::from_timestamp(20, 0),
            stderr_tail: Some("inline excerpt".into()),
            stderr_tail_sidecar: Some(rel.clone()),
            stderr_tail_sidecar_bytes: Some(full.len() as u64),
            ..RuleRunRecord::default()
        };
        let log = build_task_log(
            "align_S1",
            &record,
            Some(tmp.path()),
            WesState::ExecutorError,
            None,
            false,
        );
        assert_eq!(log.id, "align_S1");
        assert_eq!(log.name, "align_S1", "name is the instance key verbatim");
        assert_eq!(log.state, WesState::ExecutorError);
        assert_eq!(log.stderr.as_deref(), Some(full));
        assert_eq!(log.stdout, None, "nothing recorded is absent, never empty");
        assert_eq!(log.exit_code, Some(1));
        assert_eq!(log.cmd, Some(vec!["align in > out".to_string()]));
        assert_eq!(log.start_time.as_deref(), Some("1970-01-01T00:00:10Z"));
        assert_eq!(log.end_time.as_deref(), Some("1970-01-01T00:00:20Z"));
        assert!(log.system_logs.is_none());

        // Truncated behind the checkpoint's back: excerpt + an explicit
        // note, never the untrusted partial bytes.
        std::fs::write(&path, "short").expect("truncate");
        let degraded = build_task_log(
            "align_S1",
            &record,
            Some(tmp.path()),
            WesState::ExecutorError,
            None,
            false,
        );
        assert_eq!(degraded.stderr.as_deref(), Some("inline excerpt"));
        let notes = degraded.system_logs.expect("degradation note");
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("could not be read"), "{notes:?}");
        assert!(notes[0].contains("align_S1"), "{notes:?}");

        // Missing sidecar: the same unknown verdict, never an empty stream.
        std::fs::remove_file(&path).expect("remove sidecar");
        let missing = build_task_log(
            "align_S1",
            &record,
            Some(tmp.path()),
            WesState::ExecutorError,
            None,
            false,
        );
        assert_eq!(missing.stderr.as_deref(), Some("inline excerpt"));
        assert!(
            missing
                .system_logs
                .as_deref()
                .is_some_and(|notes| notes[0].contains("could not be read"))
        );

        // Foreign reference with no derivable workdir: untrusted outright
        // (the same verdict the CLI report renders for this shape).
        let foreign = build_task_log(
            "align_S1",
            &record,
            None,
            WesState::ExecutorError,
            None,
            false,
        );
        assert_eq!(foreign.stderr.as_deref(), Some("inline excerpt"));
        assert!(foreign.system_logs.is_some());
    }

    /// A preserved record describes an EARLIER invocation: its command,
    /// logs, timings, and exit code are suppressed (never presented as the
    /// current attempt's evidence) and the log says why.
    #[test]
    fn preserved_attempt_evidence_is_suppressed_not_rendered() {
        let record = RuleRunRecord {
            status: Some("failed".into()),
            exit_code: Some(7),
            command: Some("old command".into()),
            started_at: chrono::DateTime::from_timestamp(10, 0),
            finished_at: chrono::DateTime::from_timestamp(20, 0),
            stderr_tail: Some("OLD ATTEMPT stderr".into()),
            ..RuleRunRecord::default()
        };
        let log = build_task_log(
            "align_S1",
            &record,
            Some(Path::new("/unused")),
            WesState::Running,
            None,
            true,
        );
        assert_eq!(log.state, WesState::Running);
        assert_eq!(log.cmd, None);
        assert_eq!(log.start_time, None);
        assert_eq!(log.end_time, None);
        assert_eq!(log.stdout, None);
        assert_eq!(log.stderr, None);
        assert_eq!(log.exit_code, None);
        let notes = log.system_logs.expect("preservation note");
        assert_eq!(notes.len(), 1);
        assert!(
            notes[0].contains("predates the current invocation"),
            "{notes:?}"
        );
    }

    /// The output projection is the checkpoint's recorded manifest, exactly:
    /// absent when nothing was recorded, and a missing hash stays absent.
    #[test]
    fn outputs_projection_reports_recorded_manifests_only() {
        use oxo_flow_core::executor::checkpoint::OutputManifestEntry;

        let mut ck = CheckpointState::new();
        assert!(
            project_outputs(&ck).is_none(),
            "no manifests must omit outputs entirely, never {{}}"
        );

        ck.record_output_manifest(
            "align_S1",
            vec![
                OutputManifestEntry {
                    path: "aligned.bam".into(),
                    size: 4096,
                    sha256: Some("sha256:abc".into()),
                },
                OutputManifestEntry {
                    path: "very-large.bam".into(),
                    size: 99_999_999,
                    sha256: None,
                },
            ],
        );
        let outputs = project_outputs(&ck).expect("manifests recorded");
        let entries = outputs.get("align_S1").expect("rule-instance key");
        assert_eq!(entries[0].path, "aligned.bam");
        assert_eq!(entries[0].size, 4096);
        assert_eq!(entries[0].sha256.as_deref(), Some("sha256:abc"));
        assert_eq!(entries[1].sha256, None, "an unhashed output stays unknown");
        let doc = serde_json::to_value(entries).unwrap();
        assert!(
            doc[1].get("sha256").is_none(),
            "unknown hash must be absent, never null or empty: {doc}"
        );
    }
}
