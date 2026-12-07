//! HTTP handlers of the GA4GH WES 1.1.0 surface — stages 1-2 (issue #1526).
//!
//! All eight operations mounted under the spec's `{basePath}/{apiVersion}`
//! template (`ga4gh/wes` + `v1`): `GetServiceInfo`, `ListRuns`,
//! `RunWorkflow`, `GetRunLog`, `GetRunStatus`, `ListTasks`, `GetTask`,
//! `CancelRun`. Implementing the full operation surface is NOT a claim of
//! GA4GH conformance (no official conformance suite exists); the documented
//! deviations live in `docs/guide/src/reference/ga4gh-wes.md`.
//!
//! Reuse, never retype: `run_workflow` translates the multipart form onto
//! the web create-run contract and DELEGATES to the same
//! `execution::handlers::create_run` the SPA drives — admission goes through
//! the one guarded `claim_run_row` insert, quota, rate limiting, include
//! staging, and the spawned CLI pipeline are identical.
//! `cancel_run_wes` delegates to `execution::handlers::cancel_run`.
//!
//! Errors keep the house `{code, message, detail, suggestion}` envelope (a
//! documented deviation from the WES spec's optional `{msg, status_code}`
//! ErrorResponse), exactly like every `/api` route — a WES client gets the
//! same structured contract the SPA's `toApiError` understands.

use std::collections::BTreeMap;
use std::path::Path as FsPath;
use std::sync::Arc;

use axum::{
    Extension, Json,
    extract::{FromRequest, Multipart, Path},
    http::StatusCode,
};

use crate::domains::auth::current_user::{self, CurrentUser};
use crate::domains::execution::checkpoint_status;
use crate::domains::execution::handlers as exec_handlers;
use crate::domains::execution::run_limit::RunRateLimiter;
use crate::domains::execution::service as exec_service;
use crate::domains::execution::types::NodeStatus;
use crate::domains::ga4gh::service;
use crate::domains::ga4gh::types::{
    WesLog, WesOrganization, WesOutputEntry, WesRunId, WesRunListResponse, WesRunLog,
    WesRunRequestEcho, WesRunStatus, WesRunSummary, WesServiceInfo, WesServiceType, WesState,
    WesTaskListResponse, WesTaskLog, WesWorkflowEngineVersion, WesWorkflowTypeVersion,
};
use crate::domains::workflow::handlers::{ApiError, db_err, err, get_backend};
use crate::extract::{ApiJson, ApiQuery};
use crate::infra::db::models;

type ApiResult<T> = Result<Json<T>, (StatusCode, Json<ApiError>)>;

/// Map a pure [`service::WesFieldError`] onto the house structured-error
/// envelope at HTTP 400.
fn field_error(e: service::WesFieldError) -> (StatusCode, Json<ApiError>) {
    (
        StatusCode::BAD_REQUEST,
        Json(ApiError {
            code: e.code.to_string(),
            message: e.message,
            detail: e.detail,
            suggestion: e.suggestion,
        }),
    )
}

// ------------------------------------------------------------- service-info

#[utoipa::path(
    get,
    path = "/ga4gh/wes/v1/service-info",
    tag = "ga4gh-wes",
    responses(
        (status = 200, description = "The WES service description", body = WesServiceInfo),
        (status = 400, description = "Error", body = ApiError),
        (status = 503, description = "No storage backend", body = ApiError),
    )
)]
/// GET /ga4gh/wes/v1/service-info — the WES `GetServiceInfo` operation.
///
/// Advertises exactly what this instance does: the OXO-FLOW workflow type
/// (`.oxoflow` format v1 — CWL/WDL are NOT accepted for submission), the
/// attachment-only filesystem surface (external URL fetch is refused), and
/// `system_state_counts` over the caller-visible runs grouped by their mapped
/// WES state.
pub async fn get_service_info(
    authenticated: Option<Extension<CurrentUser>>,
) -> ApiResult<WesServiceInfo> {
    let user = current_user::resolve(authenticated.as_ref());

    let mut system_state_counts: BTreeMap<String, i64> = BTreeMap::new();
    if let Some(backend) = crate::infra::db::global_backend() {
        // Same visibility scoping as ListRuns: non-admins count their own
        // runs; admins see the fleet. Aggregate GROUP BY counts — never a
        // bounded page scan presented as a total.
        let scope = if user.is_admin() {
            None
        } else {
            Some(user.id.as_str())
        };
        let rows = backend
            .count_runs_by_status(scope)
            .await
            .map_err(|e| db_err(format!("DB error counting runs by status: {e}")))?;
        for (status, count) in rows {
            if count <= 0 {
                continue;
            }
            // Absent keys mean zero runs; an unmapped status string (the
            // server never writes one) counts under UNKNOWN — the spec's
            // safe bucket.
            *system_state_counts
                .entry(service::wes_state_from_row_status(&status).to_string())
                .or_insert(0) += count;
        }
    }

    let mut workflow_type_versions = BTreeMap::new();
    workflow_type_versions.insert(
        service::SUPPORTED_WORKFLOW_TYPE.to_string(),
        WesWorkflowTypeVersion {
            workflow_type_version: vec![service::SUPPORTED_WORKFLOW_TYPE_VERSION.to_string()],
        },
    );
    let mut workflow_engine_versions = BTreeMap::new();
    workflow_engine_versions.insert(
        service::SUPPORTED_WORKFLOW_TYPE.to_string(),
        WesWorkflowEngineVersion {
            workflow_engine_version: vec![env!("CARGO_PKG_VERSION").to_string()],
        },
    );
    let mut tags = BTreeMap::new();
    // Honest self-description: the full 1.1.0 OPERATION surface is
    // implemented, but no official conformance suite exists, so the claim
    // is scoped to operations — never "GA4GH-compliant".
    tags.insert(
        "wes_implementation".to_string(),
        "8-of-8-operations".to_string(),
    );
    tags.insert("task_operations".to_string(), "implemented".to_string());
    tags.insert("conformance".to_string(), "no-official-suite".to_string());
    tags.insert("workflow_import".to_string(), "oxo-flow-only".to_string());

    Ok(Json(WesServiceInfo {
        id: "oxo-flow-wes".to_string(),
        name: "oxo-flow WES".to_string(),
        service_type: WesServiceType {
            group: Some("org.ga4gh".to_string()),
            artifact: "wes".to_string(),
            version: "1.1.0".to_string(),
        },
        description: "oxo-flow pipeline engine exposing all eight GA4GH Workflow Execution \
                      Service 1.1.0 operations over .oxoflow workflows. No official GA4GH \
                      conformance suite exists; deviations (never-emitted states, the \
                      deprecated task_logs array omitted in favor of task_logs_url) are \
                      documented in the reference."
            .to_string(),
        organization: WesOrganization {
            name: "oxo-flow".to_string(),
            url: "https://github.com/Traitome/oxo-flow".to_string(),
        },
        documentation_url: Some(
            "https://traitome.github.io/oxo-flow/latest/reference/ga4gh-wes/".to_string(),
        ),
        version: env!("CARGO_PKG_VERSION").to_string(),
        workflow_type_versions,
        supported_wes_versions: vec!["1.1.0".to_string()],
        // `file` is the only protocol a submission can use: workflow_url and
        // parameter paths must reference workflow_attachment files. The
        // server never fetches http(s)/s3/gs documents.
        supported_filesystem_protocols: vec!["file".to_string()],
        workflow_engine_versions,
        default_workflow_engine_parameters: Vec::new(),
        system_state_counts,
        auth_instructions_url: "https://traitome.github.io/oxo-flow/latest/reference/web-api/"
            .to_string(),
        tags,
    }))
}

// ----------------------------------------------------------------- list runs

/// Query parameters of `GET /ga4gh/wes/v1/runs` (the WES `ListRuns` params).
#[derive(serde::Deserialize, Default, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct WesListRunsQuery {
    /// Preferred page size. Optional; the server clamps it into 1..=500 and
    /// may return fewer items than requested.
    pub page_size: Option<i64>,
    /// Continuation token returned by a previous call as `next_page_token`.
    /// Opaque: it is the run-list cursor this server minted, passed back
    /// verbatim. An absent or empty token starts from the first page.
    pub page_token: Option<String>,
}

#[utoipa::path(
    get,
    path = "/ga4gh/wes/v1/runs",
    tag = "ga4gh-wes",
    params(WesListRunsQuery),
    responses(
        (status = 200, description = "One page of the caller-visible runs", body = WesRunListResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 503, description = "No storage backend", body = ApiError),
    )
)]
/// GET /ga4gh/wes/v1/runs — the WES `ListRuns` operation.
///
/// Pagination mapping: `page_size` → the run list's page limit (default 50,
/// clamp 1..=500); `page_token` → the cursor-paginated run list's `cursor`
/// (the `created_at` of the last row of the previous page, minted by this
/// server as `next_page_token` and consumed opaquely; an empty
/// `next_page_token` means no more pages). Ownership scoping matches the SPA
/// run list: non-admins see their own runs only. Item states come from the
/// stored row status (fast); GetRunStatus/GetRunLog derive richer states
/// from the checkpoint.
pub async fn list_runs_wes(
    authenticated: Option<Extension<CurrentUser>>,
    ApiQuery(params): ApiQuery<WesListRunsQuery>,
) -> ApiResult<WesRunListResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let page_size = params.page_size.unwrap_or(50).clamp(1, 500);
    let page_token = params
        .page_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())
        .map(String::from);

    let filters = models::RunFilters {
        user_id: if user.is_admin() {
            None
        } else {
            Some(user.id.clone())
        },
        status: None,
        q: None,
        cursor: page_token,
        limit: page_size,
    };
    let page = backend
        .list_runs_cursor(&filters)
        .await
        .map_err(|e| db_err(format!("DB error listing runs: {e}")))?;

    let runs = page
        .items
        .iter()
        .map(|row| WesRunSummary {
            run_id: row.id.clone(),
            state: service::wes_state_from_row_status(&row.status),
            start_time: row.started_at.clone(),
            end_time: row.finished_at.clone(),
            tags: BTreeMap::new(),
        })
        .collect();

    Ok(Json(WesRunListResponse {
        runs,
        // The spec's convention: an empty string terminates the page walk.
        next_page_token: page.next_cursor.unwrap_or_default(),
        total_runs: Some(page.total as i64),
    }))
}

// ------------------------------------------------------------------ run log

#[utoipa::path(
    get,
    path = "/ga4gh/wes/v1/runs/{run_id}",
    tag = "ga4gh-wes",
    params(("run_id" = String, Path, description = "The run id")),
    responses(
        (status = 200, description = "The run's full log document", body = WesRunLog),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Run not found", body = ApiError),
    )
)]
/// GET /ga4gh/wes/v1/runs/{run_id} — the WES `GetRunLog` operation.
///
/// The run-level `Log` aggregates ONE node's evidence per the documented
/// rule (the last failing attempt when any terminal attempt failed, else the
/// latest completed attempt): stdout/stderr resolve through the OPT-02
/// gated sidecar reader, so a missing/truncated/oversized/FIFO sidecar
/// degrades to the inline excerpt plus an explicit `system_logs` note — never
/// an empty success. `task_logs_url` is an absolute URL of `ListTasks`
/// built from deployment configuration; the deprecated unbounded
/// `task_logs` array is deliberately omitted. `outputs` is the checkpoint's
/// recorded per-rule output manifest, absent when nothing was recorded
/// (never `{}`).
pub async fn get_run_log(
    authenticated: Option<Extension<CurrentUser>>,
    Path(run_id): Path<String>,
) -> ApiResult<WesRunLog> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = exec_handlers::load_owned_run(backend.as_ref(), &user, &run_id).await?;
    let state = derive_wes_state(&run).await?;
    let (log, outputs) = build_run_log(&run, state).await?;
    // The spec types `task_logs_url` as "the complete url". Build it from
    // the deployment configuration (OXO_FLOW_PUBLIC_URL, else bind host +
    // port + --base-path) — never from the request Host header, which a
    // client could spoof.
    let task_logs_url = crate::server::absolute_url(&format!("/ga4gh/wes/v1/runs/{run_id}/tasks"));
    Ok(Json(WesRunLog {
        run_id,
        state,
        request: Some(request_echo(&run)),
        run_log: Some(log),
        task_logs_url,
        outputs,
    }))
}

// -------------------------------------------------------------- run status

#[utoipa::path(
    get,
    path = "/ga4gh/wes/v1/runs/{run_id}/status",
    tag = "ga4gh-wes",
    params(("run_id" = String, Path, description = "The run id")),
    responses(
        (status = 200, description = "The run's state", body = WesRunStatus),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Run not found", body = ApiError),
    )
)]
/// GET /ga4gh/wes/v1/runs/{run_id}/status — the WES `GetRunStatus`
/// operation: `{run_id, state}` and nothing else.
pub async fn get_run_status_wes(
    authenticated: Option<Extension<CurrentUser>>,
    Path(run_id): Path<String>,
) -> ApiResult<WesRunStatus> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = exec_handlers::load_owned_run(backend.as_ref(), &user, &run_id).await?;
    let state = derive_wes_state(&run).await?;
    Ok(Json(WesRunStatus { run_id, state }))
}

// ----------------------------------------------------------------- tasks

/// Query parameters of `GET /ga4gh/wes/v1/runs/{run_id}/tasks` (the WES
/// `ListTasks` params).
#[derive(serde::Deserialize, Default, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct WesListTasksQuery {
    /// Preferred page size. Optional; default 50, capped at 500 (returning
    /// fewer items is allowed). A zero or negative value is a structured
    /// 400 `INVALID_PAGE_SIZE`: the spec forbids returning more than
    /// `page_size`, and a zero-sized page cannot make progress.
    pub page_size: Option<i64>,
    /// Opaque continuation token returned by a previous call as
    /// `next_page_token`. An absent or empty token starts from the first
    /// page; a malformed token is a structured 400, never a silent reset.
    pub page_token: Option<String>,
}

#[utoipa::path(
    get,
    path = "/ga4gh/wes/v1/runs/{run_id}/tasks",
    tag = "ga4gh-wes",
    params(("run_id" = String, Path, description = "The run id"), WesListTasksQuery),
    responses(
        (status = 200, description = "One page of the run's recorded tasks", body = WesTaskListResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Run not found", body = ApiError),
        (status = 503, description = "No storage backend", body = ApiError),
    )
)]
/// GET /ga4gh/wes/v1/runs/{run_id}/tasks — the WES `ListTasks` operation.
///
/// A task is one TERMINAL rule instance recorded in the checkpoint's
/// `rule_runs` map (the engine writes a record when a rule succeeds, fails,
/// is cancelled, or times out; a live rule has no entry until it settles, so
/// this is a recorded-execution view, not a planned-task view). The task id
/// is the checkpoint's rule-instance key verbatim (e.g. `align_S1`); ids are
/// returned in the checkpoint's stable ascending key order and paginated
/// with the opaque `t1:<hex>` cursor from
/// [`service::paginate_task_ids`]. Logs resolve through the SAME gated
/// sidecar reader as `GetRunLog`.
pub async fn list_tasks_wes(
    authenticated: Option<Extension<CurrentUser>>,
    Path(run_id): Path<String>,
    ApiQuery(params): ApiQuery<WesListTasksQuery>,
) -> ApiResult<WesTaskListResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = exec_handlers::load_owned_run(backend.as_ref(), &user, &run_id).await?;

    // Parameter validation is pure — reject a foreign token or a page size
    // that cannot make progress before any I/O.
    let after =
        service::decode_task_page_token(params.page_token.as_deref()).map_err(field_error)?;
    let page_size = service::resolve_task_page_size(params.page_size).map_err(field_error)?;

    // A run that never started has no tasks: an honest empty page, not an
    // error (the operation itself is applicable to every owned run).
    let Some(workdir) = run.workdir.clone() else {
        return Ok(Json(WesTaskListResponse {
            task_logs: Vec::new(),
            next_page_token: String::new(),
        }));
    };
    let run_status = run.status.clone();
    let page = exec_handlers::blocking_checkpoint_io(
        move || -> oxo_flow_core::Result<WesTaskListResponse> {
            let workdir = FsPath::new(&workdir);
            // The SAME chain-gated loader every run-read endpoint uses: a
            // missing checkpoint is "no tasks yet"; an untrustworthy one is
            // surfaced as the structured INVALID_CHECKPOINT below.
            let Some(cp) = checkpoint_status::load_web_checkpoint(workdir)? else {
                return Ok(WesTaskListResponse {
                    task_logs: Vec::new(),
                    next_page_token: String::new(),
                });
            };
            let statuses = task_statuses(&cp, &run_status, workdir)?;
            let ids: Vec<&str> = cp.rule_runs.keys().map(String::as_str).collect();
            let (selected, next) = service::paginate_task_ids(ids, after.as_deref(), page_size);
            let checkpoint_path = oxo_flow_core::executor::CheckpointState::default_path(workdir);
            let sidecar_workdir = oxo_flow_core::executor::rule_logs::checkpoint_sidecar_workdir(
                &cp,
                Some(&checkpoint_path),
            );
            let mut task_logs = Vec::with_capacity(selected.len());
            for id in selected {
                let Some(record) = cp.rule_runs.get(id) else {
                    continue;
                };
                let (state, note) = service::task_state_with_evidence(
                    statuses.get(id).cloned(),
                    &cp,
                    id,
                    &run_status,
                );
                task_logs.push(service::build_task_log(
                    id,
                    record,
                    sidecar_workdir.as_deref(),
                    state,
                    note,
                    service::record_is_preserved(&cp, id, &run_status),
                ));
            }
            Ok(WesTaskListResponse {
                task_logs,
                next_page_token: next.unwrap_or_default(),
            })
        },
    )
    .await;
    page.map(Json).map_err(exec_handlers::checkpoint_load_err)
}

#[utoipa::path(
    get,
    path = "/ga4gh/wes/v1/runs/{run_id}/tasks/{task_id}",
    tag = "ga4gh-wes",
    params(
        ("run_id" = String, Path, description = "The run id"),
        ("task_id" = String, Path, description = "The task id: the checkpoint's rule-instance key, URL-encoded"),
    ),
    responses(
        (status = 200, description = "One task's log", body = WesTaskLog),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Run or task not found", body = ApiError),
    )
)]
/// GET /ga4gh/wes/v1/runs/{run_id}/tasks/{task_id} — the WES `GetTask`
/// operation.
///
/// One spec-shaped `TaskLog` for a recorded rule instance. An unknown run or
/// an unknown task answers the house structured 404 (no existence oracle);
/// an existing-but-untrustworthy checkpoint answers the same structured
/// `INVALID_CHECKPOINT` 400 as every sibling read.
pub async fn get_task_wes(
    authenticated: Option<Extension<CurrentUser>>,
    Path((run_id, task_id)): Path<(String, String)>,
) -> ApiResult<WesTaskLog> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = exec_handlers::load_owned_run(backend.as_ref(), &user, &run_id).await?;

    let Some(workdir) = run.workdir.clone() else {
        return Err(task_not_found(&task_id));
    };
    let run_status = run.status.clone();
    let task_for_closure = task_id.clone();
    let task = exec_handlers::blocking_checkpoint_io(
        move || -> oxo_flow_core::Result<Option<WesTaskLog>> {
            let workdir = FsPath::new(&workdir);
            let Some(cp) = checkpoint_status::load_web_checkpoint(workdir)? else {
                return Ok(None);
            };
            let Some(record) = cp.rule_runs.get(&task_for_closure) else {
                // Not an untrustworthy checkpoint — the task simply has no
                // recorded execution (never ran, or the id does not match an
                // expanded instance).
                return Ok(None);
            };
            let statuses = task_statuses(&cp, &run_status, workdir)?;
            let checkpoint_path = oxo_flow_core::executor::CheckpointState::default_path(workdir);
            let sidecar_workdir = oxo_flow_core::executor::rule_logs::checkpoint_sidecar_workdir(
                &cp,
                Some(&checkpoint_path),
            );
            let (state, note) = service::task_state_with_evidence(
                statuses.get(&task_for_closure).cloned(),
                &cp,
                &task_for_closure,
                &run_status,
            );
            Ok(Some(service::build_task_log(
                &task_for_closure,
                record,
                sidecar_workdir.as_deref(),
                state,
                note,
                service::record_is_preserved(&cp, &task_for_closure, &run_status),
            )))
        },
    )
    .await
    .map_err(exec_handlers::checkpoint_load_err)?;
    task.map(Json).ok_or_else(|| task_not_found(&task_id))
}

/// Derive every recorded rule instance's [`NodeStatus`] from the checkpoint
/// — the SAME derivation the SPA's status/DAG endpoints use, not a second
/// implementation. `node_statuses_from_checkpoint` is documented valid only
/// when the legacy `execution.log` in-flight fallback cannot be needed; in
/// the one shape where it can (a `running` run whose checkpoint predates the
/// persisted in-flight set) take the canonical loader instead, so the
/// derivation is exact in every case.
fn task_statuses(
    cp: &oxo_flow_core::executor::CheckpointState,
    run_status: &str,
    workdir: &FsPath,
) -> oxo_flow_core::Result<BTreeMap<String, NodeStatus>> {
    let items = if run_status != "running" || !cp.running.is_empty() {
        checkpoint_status::node_statuses_from_checkpoint(cp, run_status)
    } else {
        checkpoint_status::load_node_statuses(workdir, run_status)?
    };
    Ok(items
        .into_iter()
        .map(|item| (item.rule, item.status))
        .collect())
}

/// The structured 404 for a task id the run's checkpoint does not record.
fn task_not_found(task_id: &str) -> (StatusCode, Json<ApiError>) {
    err(
        StatusCode::NOT_FOUND,
        "TASK_NOT_FOUND",
        format!("Task '{task_id}' not found in this run"),
    )
}

// ------------------------------------------------------------ run workflow

#[utoipa::path(
    post,
    path = "/ga4gh/wes/v1/runs",
    tag = "ga4gh-wes",
    request_body(content = String, content_type = "multipart/form-data", description = "The WES RunRequest multipart form: workflow_url, workflow_params (JSON object, required), workflow_type = OXO-FLOW, workflow_type_version = 1, workflow_attachment file parts, optional tags/workflow_engine fields"),
    responses(
        (status = 200, description = "The new run id", body = WesRunId),
        (status = 400, description = "Error", body = ApiError),
        (status = 401, description = "Error", body = ApiError),
        (status = 409, description = "Error", body = ApiError),
        (status = 429, description = "Error", body = ApiError),
    )
)]
/// POST /ga4gh/wes/v1/runs — the WES `RunWorkflow` operation.
///
/// The multipart form is translated onto the web create-run contract and
/// handed to the SAME `create_run` handler the SPA uses: the run is admitted
/// through the one guarded `claim_run_row` insert, budgeted by the same
/// limiter + quota, staged through the hardened include path
/// (`INVALID_INCLUDE_PATH` — no absolute paths, no `..`, no
/// `workflow.oxoflow` key), and executed by the same spawned CLI pipeline.
/// WES submissions never carry a `pipeline_id`, so the surface always takes
/// the ad-hoc, workdir-isolated arm of that claim; the pipeline-serialized
/// exactly-one property is the same shared helper, pinned by
/// `tests/admission_backend_parity.rs`.
pub async fn run_workflow(
    authenticated: Option<Extension<CurrentUser>>,
    limiter: Option<Extension<Arc<RunRateLimiter>>>,
    request: axum::extract::Request,
) -> ApiResult<WesRunId> {
    // axum 0.8 has no `Result<T, E>` extractor impl, so the multipart form
    // is built from the request explicitly — this keeps the non-multipart
    // rejection in the house structured envelope (axum's own rejection is a
    // plain-text 400) instead of leaking a bare-text error at the extractor
    // boundary.
    let mut multipart = Multipart::from_request(request, &())
        .await
        .map_err(|rejection| {
            err(
                StatusCode::BAD_REQUEST,
                "INVALID_WES_REQUEST",
                format!(
                    "the request is not a readable multipart/form-data form: {}",
                    rejection.body_text()
                ),
            )
        })?;

    let mut fields = service::WesRunFields::default();
    while let Some(field) = multipart.next_field().await.map_err(|rejection| {
        err(
            StatusCode::BAD_REQUEST,
            "INVALID_WES_REQUEST",
            format!("unreadable multipart field: {}", rejection.body_text()),
        )
    })? {
        let name = field.name().unwrap_or_default().to_string();
        // The Content-Disposition filename must be captured BEFORE the body
        // is consumed (`bytes()` takes the field).
        let filename = field.file_name().unwrap_or_default().to_string();
        // The spec types every non-attachment field as a text form field.
        let bytes = field.bytes().await.map_err(|rejection| {
            err(
                StatusCode::BAD_REQUEST,
                "INVALID_WES_REQUEST",
                format!(
                    "unreadable multipart field '{name}': {}",
                    rejection.body_text()
                ),
            )
        })?;
        let text = String::from_utf8(bytes.to_vec()).map_err(|_| {
            err(
                StatusCode::BAD_REQUEST,
                "INVALID_WES_REQUEST",
                format!("multipart field '{name}' is not valid UTF-8"),
            )
        })?;
        match name.as_str() {
            "workflow_url" => fields.workflow_url = Some(text),
            "workflow_params" => fields.workflow_params = Some(text),
            "workflow_type" => fields.workflow_type = Some(text),
            "workflow_type_version" => fields.workflow_type_version = Some(text),
            "tags" => fields.tags = Some(text),
            "workflow_engine" => fields.workflow_engine = Some(text),
            "workflow_engine_version" => fields.workflow_engine_version = Some(text),
            "workflow_engine_parameters" => fields.workflow_engine_parameters = Some(text),
            "workflow_attachment" => {
                // The spec: every attachment part MUST carry a filename; the
                // filename (subdirectories allowed, `..` refused by the
                // include gate) is the key the workflow_url and relative
                // parameter paths reference.
                if filename.is_empty() {
                    return Err(err(
                        StatusCode::BAD_REQUEST,
                        "ATTACHMENT_NAME_REQUIRED",
                        "a workflow_attachment part is missing its Content-Disposition \
                         filename"
                            .to_string(),
                    ));
                }
                fields.attachments.push((filename, text));
            }
            other => {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "UNKNOWN_WES_FIELD",
                    format!("unknown multipart field '{other}'"),
                ));
            }
        }
    }

    let translated = service::translate_run_request(fields).map_err(field_error)?;

    // Delegate to the canonical create-run handler. The caller's identity is
    // passed through untouched (personal mode resolves its default user
    // inside create_run exactly as the SPA path does), and every structured
    // error below this point (include paths, quota, admission, rate limit)
    // is the SPA surface's own contract, verbatim.
    let body = serde_json::json!({
        "toml_content": translated.toml_content,
        "include_files": translated.include_files,
        "config_overrides": translated.config_overrides,
    });
    let created = exec_handlers::create_run(authenticated, limiter, ApiJson(body)).await?;
    Ok(Json(WesRunId {
        run_id: created.0.run_id,
    }))
}

// ------------------------------------------------------------- cancel run

#[utoipa::path(
    post,
    path = "/ga4gh/wes/v1/runs/{run_id}/cancel",
    tag = "ga4gh-wes",
    params(("run_id" = String, Path, description = "The run id")),
    responses(
        (status = 200, description = "Cancel requested", body = WesRunId),
        (status = 404, description = "Run not found", body = ApiError),
        (status = 409, description = "Run is terminal", body = ApiError),
    )
)]
/// POST /ga4gh/wes/v1/runs/{run_id}/cancel — the WES `CancelRun` operation.
///
/// A pure delegation to the SPA surface's cancel handler: same process-group
/// signalling, same first-terminal-write-wins persistence, same structured
/// errors — only the response body shape differs (the WES `RunId`).
pub async fn cancel_run_wes(
    authenticated: Option<Extension<CurrentUser>>,
    Path(run_id): Path<String>,
) -> ApiResult<WesRunId> {
    // The delegate's JSON body is replaced by the WES `RunId` shape below;
    // the `?` carries every structured error (404, 409, DB failure) through.
    let _cancelled = exec_handlers::cancel_run(authenticated, Path(run_id.clone())).await?;
    Ok(Json(WesRunId { run_id }))
}

// ----------------------------------------------------------------- helpers

/// Derive the WES state of a loaded run row: when the run has a workdir, the
/// checkpoint-derived overall status (the same computation
/// `GET /api/runs/{id}/status` performs) mapped through [`service::wes_state`];
/// otherwise the stored row status through
/// [`service::wes_state_from_row_status`].
async fn derive_wes_state(run: &models::RunRow) -> Result<WesState, (StatusCode, Json<ApiError>)> {
    let Some(workdir) = run.workdir.as_deref() else {
        return Ok(service::wes_state_from_row_status(&run.status));
    };
    let wd = workdir.to_string();
    let row_status = run.status.clone();
    let items = exec_handlers::blocking_checkpoint_io(move || {
        crate::domains::execution::checkpoint_status::load_node_statuses(
            std::path::Path::new(&wd),
            &row_status,
        )
    })
    .await;
    let items = items.map_err(exec_handlers::checkpoint_load_err)?;
    Ok(service::wes_state(exec_service::compute_overall_status(
        &items,
        Some(&run.status),
    )))
}

/// Build the run-level [`WesLog`] for `GetRunLog` — the aggregation point.
///
/// Contract (documented in `docs/guide/src/reference/ga4gh-wes.md`):
/// - the node behind the log is [`service::select_run_log_node`]'s pick;
/// - stdout/stderr resolve through the OPT-02 gated reader; a degraded
///   sidecar ships the inline excerpt AND a `system_logs` entry naming the
///   degradation (unknown is never an empty success, and a run with no
///   terminal record carries no stream text at all);
/// - `exit_code` follows [`service::run_exit_code`];
/// - a missing checkpoint (a run that never started) is NOT an error: the
///   log carries the run's own name/times and no stream text; an existing
///   but untrustworthy checkpoint surfaces as the structured
///   `INVALID_CHECKPOINT` error like every sibling endpoint.
async fn build_run_log(
    run: &models::RunRow,
    state: WesState,
) -> Result<(WesLog, Option<BTreeMap<String, Vec<WesOutputEntry>>>), (StatusCode, Json<ApiError>)> {
    let mut log = WesLog {
        name: Some(run.workflow_name.clone().unwrap_or_else(|| run.id.clone())),
        cmd: None,
        start_time: run.started_at.clone(),
        end_time: run.finished_at.clone(),
        stdout: None,
        stderr: None,
        exit_code: service::run_exit_code(state, None, None),
        system_logs: None,
    };

    let Some(workdir) = run.workdir.clone() else {
        return Ok((log, None));
    };
    // The shared chain gate (workdir -> .oxo-flow -> leaf) refuses any
    // symlinked component (issue #1520 fourth delta).
    let checkpoint = std::path::Path::new(&workdir)
        .join(".oxo-flow")
        .join("checkpoint.json");
    match crate::domains::execution::checkpoint_status::checkpoint_chain_metadata(
        std::path::Path::new(&workdir),
    ) {
        Ok(Some(_)) => {}
        Ok(None) | Err(_) => {
            // Never started (or a stripped/refused workdir): no fabricated
            // streams — but a FAILED run may still carry the CLI wrapper's
            // exit record.
            if state == WesState::ExecutorError {
                log.exit_code = wrapper_exit_record(&workdir, run.started_at.as_deref());
            }
            return Ok((log, None));
        }
    }

    // The checkpoint read is file I/O on a polled-capable path — keep it off
    // the async workers like every other checkpoint read (#268 item 4).
    let needs_wrapper_fallback = state == WesState::ExecutorError;
    let started_at = run.started_at.clone();
    let wd_for_exit = workdir.clone();
    let workdir_for_cp = workdir.clone();
    let (selected, wrapper_exit, outputs) = exec_handlers::blocking_checkpoint_io(move || {
        // The SAME chain-gated loader as the gate above (issue #1520
        // fourth delta); a vanished file between the two is an error.
        let cp = crate::domains::execution::checkpoint_status::load_web_checkpoint(
            std::path::Path::new(&workdir_for_cp),
        )?
        .ok_or_else(|| oxo_flow_core::OxoFlowError::Config {
            message: format!("No checkpoint at {}", checkpoint.display()),
        })?;
        let pick = service::select_run_log_node(&cp.rule_runs);
        let sidecar_workdir =
            oxo_flow_core::executor::rule_logs::checkpoint_sidecar_workdir(&cp, Some(&checkpoint));
        let evidence = pick.map(|pick| {
            let record = &pick.record;
            let stderr = service::resolve_stream_evidence(
                sidecar_workdir.as_deref(),
                record.stderr_tail.as_deref(),
                record.stderr_tail_sidecar.as_deref(),
                record.stderr_tail_sidecar_bytes,
            );
            let stdout = service::resolve_stream_evidence(
                sidecar_workdir.as_deref(),
                record.stdout_tail.as_deref(),
                record.stdout_tail_sidecar.as_deref(),
                record.stdout_tail_sidecar_bytes,
            );
            (
                pick.instance,
                record.command.clone(),
                record.exit_code,
                stdout,
                stderr,
            )
        });
        // `EXECUTOR_ERROR` whose chosen record carries no exit code (a signal
        // or timeout kill, or no terminal record at all): fall back to the
        // executor's own hardened `.exit-code` record — the same read the
        // crash-recovery reaper attributes from.
        let wrapper_exit = if needs_wrapper_fallback
            && evidence
                .as_ref()
                .is_none_or(|(_, _, code, _, _)| code.is_none())
        {
            wrapper_exit_record(&wd_for_exit, started_at.as_deref())
        } else {
            None
        };
        // The recorded output manifests come from the SAME checkpoint read.
        Ok((evidence, wrapper_exit, service::project_outputs(&cp)))
    })
    .await
    .map_err(exec_handlers::checkpoint_load_err)?;

    let Some((instance, command, exit_code, stdout, stderr)) = selected else {
        log.exit_code = service::run_exit_code(state, None, wrapper_exit);
        return Ok((log, outputs));
    };

    let mut system_logs = Vec::new();
    if stderr.degraded {
        system_logs.push(format!(
            "the recorded full stderr tail of rule instance '{instance}' could not be read \
             (the sidecar is missing, truncated, oversized, or not a regular file); the \
             inline excerpt is shown instead"
        ));
    }
    if stdout.degraded {
        system_logs.push(format!(
            "the recorded full stdout tail of rule instance '{instance}' could not be read \
             (the sidecar is missing, truncated, oversized, or not a regular file); the \
             inline excerpt is shown instead"
        ));
    }
    if !system_logs.is_empty() {
        log.system_logs = Some(system_logs);
    }
    if let Some(command) = command {
        log.cmd = Some(vec![command]);
    }
    log.stdout = stdout.text;
    log.stderr = stderr.text;
    // The chosen attempt's own exit code — the record the log aggregates IS
    // the evidence, so its exit code (when recorded) is the run-level value
    // under EXECUTOR_ERROR, falling back to the CLI wrapper's `.exit-code`
    // record when the attempt carries none; COMPLETE stays 0 per the
    // engine's terminal attribution contract (`service::run_exit_code`).
    let selected = service::SelectedNodeLog {
        instance,
        record: oxo_flow_core::executor::checkpoint::RuleRunRecord {
            exit_code,
            ..Default::default()
        },
    };
    log.exit_code = service::run_exit_code(state, Some(&selected), wrapper_exit);
    Ok((log, outputs))
}

/// Read the CLI wrapper's `.exit-code` record through the executor's
/// hardened reader (regular file, bounded, mtime-guarded against the run's
/// start — a stale predecessor record can never attribute this run). Called
/// only for `EXECUTOR_ERROR` runs whose evidence chain has no exit code.
fn wrapper_exit_record(workdir: &str, started_at: Option<&str>) -> Option<i32> {
    let started = started_at?;
    crate::executor::read_exit_record_after(std::path::Path::new(workdir), started)
}

/// The `RunRequest` echo for `GetRunLog`: the staged primary document name
/// every run this server creates executes (`workflow.oxoflow`), the only
/// supported language/version, and the config overrides the run was admitted
/// with re-projected into a params object. WES client tags are not persisted,
/// so `tags` echoes empty — an honest empty, never a fabricated tag set.
fn request_echo(run: &models::RunRow) -> WesRunRequestEcho {
    let mut params = BTreeMap::new();
    if let Some(raw) = run.config_overrides.as_deref()
        && let Ok(entries) = serde_json::from_str::<Vec<String>>(raw)
    {
        for entry in entries {
            if let Some((key, value)) = entry.split_once('=') {
                params.insert(
                    key.to_string(),
                    serde_json::Value::String(value.to_string()),
                );
            }
        }
    }
    WesRunRequestEcho {
        workflow_url: "workflow.oxoflow".to_string(),
        workflow_type: service::SUPPORTED_WORKFLOW_TYPE.to_string(),
        workflow_type_version: service::SUPPORTED_WORKFLOW_TYPE_VERSION.to_string(),
        workflow_params: Some(params),
        tags: BTreeMap::new(),
        workflow_engine: Some(service::SUPPORTED_WORKFLOW_ENGINE.to_string()),
        workflow_engine_version: Some(env!("CARGO_PKG_VERSION").to_string()),
        workflow_engine_parameters: None,
    }
}
