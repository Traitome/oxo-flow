//! HTTP handlers for AI domain.
//!
//! Thin adapters: parse HTTP request -> call service -> serialize response.
//! Zero business logic here — all logic lives in `service.rs`.

use crate::extract::ApiJson;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::{Extension, Json, http::StatusCode};

use crate::domains::ai::types::*;
use crate::domains::auth::current_user;
use crate::domains::auth::current_user::{CurrentUser, resolve};
use crate::domains::execution::types::DiagnosticsResponse;
use crate::domains::workflow::handlers::{
    ApiError, ai_not_configured_error, db_err, err, error_event, get_backend,
    load_readable_pipeline,
};
use crate::infra::db::{global_backend, models};

type ApiResult<T> = Result<Json<T>, (StatusCode, Json<ApiError>)>;

/// Shared-provider writes are admin-only outside personal mode (issue #82
/// P0-5): reconfiguring the runtime AI provider affects every user's AI
/// calls and their cost.
fn require_ai_admin(user: &CurrentUser) -> Result<(), (StatusCode, Json<ApiError>)> {
    current_user::require_role_outside_personal(
        user,
        "admin",
        "Admin role required to change the server AI provider",
    )
}

/// Interactive/billable AI invocations require the `user` role or above
/// outside personal mode (issue #1510): `viewer` is read-only.
fn require_ai_writer(user: &CurrentUser) -> Result<(), (StatusCode, Json<ApiError>)> {
    current_user::require_role_outside_personal(
        user,
        "user",
        "Viewer role is read-only — the user role (or admin) is required to run AI actions",
    )
}

/// Whether the caller may see provider endpoint/model metadata.
///
/// Personal mode is loopback single-user (no roles), so its local operator
/// sees everything. Outside personal mode this is admin-only: the endpoint
/// URL identifies the internal AI proxy/gateway and the model id discloses
/// the provider's shape and version — exactly the reconnaissance input a
/// hardened team deployment must not hand to `user`/`viewer` accounts
/// (WEB-15 / issue #1140). Non-admins still learn the provider NAME and the
/// enabled state so Settings can render honestly; endpoint, model id, and
/// any credential-shape fields are redacted.
fn may_read_provider_metadata(user: &CurrentUser) -> bool {
    crate::server::running_mode() == "personal" || user.is_admin()
}

/// The one `TranslateError` → HTTP contract shared by the JSON and SSE
/// translate routes: JSON routes pair the `ApiError` with its status code,
/// the SSE route serializes the same `ApiError` into its terminal `error`
/// event so clients can branch on `code` on both surfaces.
fn translate_error_parts(
    error: &super::service::TranslateError,
    budget: std::time::Duration,
) -> (StatusCode, Json<ApiError>) {
    match error {
        super::service::TranslateError::Unavailable => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ai_not_configured_error()),
        ),
        // The provider client's own timeout can fire before the route timer
        // (both read the same knob): classify it into the documented 504
        // instead of a generic 400 (review wave 2 HIGH-1). The last
        // attempted provider is named in `detail` (never a key/endpoint).
        super::service::TranslateError::TimedOut { provider, model } => (
            StatusCode::GATEWAY_TIMEOUT,
            Json(super::timeout::ai_timeout_error_with_last_provider(
                budget,
                provider.as_deref(),
                model.as_deref(),
            )),
        ),
        super::service::TranslateError::Failed(message) => (
            StatusCode::BAD_REQUEST,
            Json(ApiError {
                code: "AI_TRANSLATE_ERROR".into(),
                message: message.clone(),
                detail: None,
                suggestion: None,
            }),
        ),
    }
}

/// Run a single-provider AI action (explain/interpret/optimize) under the
/// non-streaming route budget.
///
/// Shares the translate/chat JSON timeout contract: a spent route budget or
/// a timeout-class provider error answers `504 AI_TIMEOUT`; any other failure
/// answers `400` with the service's already sanitized message (provider name
/// and attribution category, never an endpoint URL, upstream body, or
/// credential). The full provider error stays on the server log at DEBUG
/// (already key-masked where the provider builds it).
async fn run_ai_action<T, F>(
    endpoint: &'static str,
    error_code: &'static str,
    budget: std::time::Duration,
    future: F,
) -> ApiResult<T>
where
    F: std::future::Future<Output = Result<T, super::service::AiActionError>>,
{
    let started = std::time::Instant::now();
    match super::timeout::with_budget(budget, future).await {
        None => {
            tracing::warn!(
                endpoint,
                budget_secs = budget.as_secs(),
                "AI JSON route exceeded its total timeout budget"
            );
            Err(super::timeout::timeout_response(budget))
        }
        Some(Ok(response)) => Ok(Json(response)),
        Some(Err(super::service::AiActionError::TimedOut { provider, model })) => {
            tracing::warn!(
                endpoint,
                budget_secs = budget.as_secs(),
                "AI provider request timed out inside the route budget"
            );
            Err((
                StatusCode::GATEWAY_TIMEOUT,
                Json(super::timeout::ai_timeout_error_with_last_provider(
                    budget,
                    Some(provider.as_str()),
                    model.as_deref(),
                )),
            ))
        }
        Some(Err(super::service::AiActionError::Failed(_))) if started.elapsed() >= budget => {
            // A spent route budget takes precedence over whichever failure
            // the provider produced last (same rule as translate/chat JSON).
            tracing::warn!(
                endpoint,
                budget_secs = budget.as_secs(),
                "AI JSON route spent its total budget before answering"
            );
            Err(super::timeout::timeout_response(budget))
        }
        Some(Err(super::service::AiActionError::Failed(message))) => {
            Err(err(StatusCode::BAD_REQUEST, error_code, message))
        }
    }
}

/// Structured answer when a provider's timeout-bearing HTTP client cannot be
/// constructed (issue #1609). Provider construction runs on the request path,
/// so a TLS/client initialization failure must surface here rather than
/// panicking the handler task.
///
/// The detail uses [`oxo_flow_ai::error::AiError::attribution_reason`], a
/// category-only summary: endpoint URLs and credentials never enter the
/// response.
pub(crate) fn provider_init_error(
    error: &oxo_flow_ai::error::AiError,
) -> (StatusCode, Json<ApiError>) {
    tracing::error!(
        "AI provider initialization failed: {}",
        error.attribution_reason()
    );
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(ApiError {
            code: "AI_PROVIDER_INIT_FAILED".into(),
            message: "AI provider HTTP client could not be initialized".into(),
            detail: Some(format!(
                "The provider client could not be built with timeouts: {}",
                error.attribution_reason()
            )),
            suggestion: Some(
                "Check the server's HTTP/TLS client runtime and restart the server.".into(),
            ),
        }),
    )
}

/// One owner for every AI-provider storage failure so logs and HTTP errors
/// cannot drift between config endpoints. Delegates to the shared
/// storage-failure mapper: `500 DB_ERROR` with the generic message (a missing
/// backend is the `503 DB_ERROR` gate in [`get_backend`]).
fn ai_db_error(operation: &'static str, error: String) -> (StatusCode, Json<ApiError>) {
    db_err(format!("DB error {operation}: {error}"))
}

/// The four shared AI-config fields, normalized once for the server-tier
/// (`AiConfigRequest`) and user-tier (`UserAiConfigRequest`) handlers.
struct AiConfigFields {
    provider: String,
    api_url: String,
    model: String,
    api_key: String,
}

/// Single normalization of an AI config body: missing provider → `disabled`,
/// provider lowercased, otherwise empty strings (the documented defaults).
/// Both persistence handlers call this instead of repeating the same
/// `as_deref().unwrap_or(...)` extraction.
fn ai_config_fields(
    provider: Option<&str>,
    api_url: Option<&str>,
    model: Option<&str>,
    api_key: Option<&str>,
) -> AiConfigFields {
    AiConfigFields {
        provider: provider.unwrap_or("disabled").trim().to_ascii_lowercase(),
        api_url: api_url.unwrap_or("").to_string(),
        model: model.unwrap_or("").to_string(),
        api_key: api_key.unwrap_or("").to_string(),
    }
}

/// Structured answer for an `api_url` rejected by the SSRF screen (issue
/// #1779). `reason` is the shared screen's caller-facing text — it names a
/// host or IP literal only, never the raw URL (which may embed credentials).
///
/// The suggestion names both escape hatches: `OXO_FLOW_AI_FETCH_ALLOW` for an
/// operator-approved internal endpoint, and the personal-mode rule that
/// keeps loopback reachable in the single-user local deployment.
fn invalid_ai_api_url_error(reason: String) -> (StatusCode, Json<ApiError>) {
    (
        StatusCode::BAD_REQUEST,
        Json(ApiError {
            code: "INVALID_AI_API_URL".into(),
            message: "AI API URL is not allowed".into(),
            detail: Some(format!("The provider api_url was rejected: {reason}")),
            suggestion: Some(
                "Use a public http(s) endpoint. For an approved internal endpoint, list its \
                 host in OXO_FLOW_AI_FETCH_ALLOW; loopback targets (localhost, 127.0.0.1, \
                 ::1) are allowed only in personal mode or when allowlisted."
                    .into(),
            ),
        }),
    )
}

/// Run the shared SSRF screen for a submitted `api_url` in the current
/// deployment mode: loopback is allowed only in personal mode (the local
/// single-user deployment with a documented local Ollama endpoint), and an
/// allowlisted host is always accepted (inside the screen).
fn screen_api_url_for_mode(api_url: &str) -> Result<(), String> {
    oxo_flow_ai::tools::builtin::screen_provider_api_url(
        api_url,
        crate::server::running_mode() == "personal",
    )
}

/// The documented answer when a row was persisted but the runtime registry
/// rejected it — shared by the server- and user-tier writers so the status,
/// code, and message cannot drift.
fn ai_reconfigure_failed_error() -> (StatusCode, Json<ApiError>) {
    err(
        StatusCode::INTERNAL_SERVER_ERROR,
        "AI_RECONFIGURE_FAILED",
        "AI configuration was saved but could not be activated; correct the provider \
         settings or restart the server."
            .into(),
    )
}

fn runtime_optional(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}

fn runtime_api_key(stored: Option<&str>) -> Option<String> {
    crate::infra::crypto::usable_plaintext(stored)
}

use crate::ai_provider::{provider_requires_api_key, provider_row_is_configured};
use crate::infra::crypto::stored_key_is_usable;

/// Whether an existing persisted row names the same provider as a request
/// (case-insensitive). The blank-key "keep stored" contract only applies
/// within one provider: a provider switch without a new key must never
/// reuse the old vendor's credential.
fn existing_matches_provider(
    existing: Option<&models::AiProviderConfigRow>,
    provider: &str,
) -> bool {
    existing.is_some_and(|row| row.provider.eq_ignore_ascii_case(provider))
}

/// The structured refusal for a shared-tier save that would leave a
/// key-requiring provider without a usable key.
///
/// A blank request key means "keep the stored server key"; when no usable
/// server key exists there is nothing to keep, and a keyless row is skipped
/// by `restore_ai_config_from_db` on the next start (the original I1
/// symptom). Personal mode may instead promote the acting user's existing
/// key for the same provider; team mode requires the administrator to type
/// one.
fn ai_key_required_error(provider: &str) -> (StatusCode, Json<ApiError>) {
    (
        StatusCode::BAD_REQUEST,
        Json(ApiError {
            code: "AI_KEY_REQUIRED".into(),
            message: format!("An API key is required to save the shared '{provider}' provider"),
            detail: Some(
                "No usable key is stored in the shared tier and the request left \
                 api_key blank. A blank key only means \"keep the stored server key\"."
                    .into(),
            ),
            suggestion: Some(
                "Enter the API key (or choose the keyless Ollama provider or disabled) \
                 and save again."
                    .into(),
            ),
        }),
    )
}

/// The structured refusal for a user-tier save that would leave a
/// key-requiring provider without a usable key.
///
/// A blank request key means "keep my stored key for the same provider";
/// when no such usable key exists there is nothing to keep, and the keyless
/// row would fail closed as `AI_NOT_CONFIGURED` (it never borrows the shared
/// server key). Applies in personal and team mode alike.
fn user_ai_key_required_error(provider: &str) -> (StatusCode, Json<ApiError>) {
    (
        StatusCode::BAD_REQUEST,
        Json(ApiError {
            code: "AI_KEY_REQUIRED".into(),
            message: format!("An API key is required to save your '{provider}' provider"),
            detail: Some(
                "No usable key is stored for your account on this provider and the \
                 request left api_key blank. A blank key only means \"keep my stored \
                 key\" when the stored row names the same provider."
                    .into(),
            ),
            suggestion: Some(
                "Enter the API key (or choose the keyless Ollama provider or disabled) \
                 and save again."
                    .into(),
            ),
        }),
    )
}

/// Fail fast with the same structured `AI_NOT_CONFIGURED` chat and translate
/// answer when the acting user resolves to no usable provider — an explicit
/// `OXO_FLOW_AI_PROVIDER=disabled` pin, a disabled settings row, or an
/// unconfigured instance. No outbound HTTP is attempted in that state.
fn require_usable_provider(
    provider: &crate::ai_provider::AiProvider,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    if provider.is_usable() {
        Ok(())
    } else {
        Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ai_not_configured_error()),
        ))
    }
}

/// The structured refusal for the runtime-only AI configuration endpoint
/// (`POST /api/ai/config`) while `OXO_FLOW_AI_PROVIDER=disabled` pins the
/// process off.
///
/// That endpoint has no durable settings row — applying to the live registry
/// is its only effect (it persists only the sampling temperature, never the
/// CLI config file's provider/endpoint/model/credential, issue #1785) — so
/// under the pin there is nothing meaningful to do but refuse. The persisted
/// PUT server/user tiers instead save normally and suppress only activation
/// (`applied_to_runtime: false`); see their handlers. `pinned_disabled` is
/// injected so the contract is unit-testable without process-global env
/// mutation (mirrors `provider_candidates_for` in the AI service).
fn reject_config_update_when_pinned(
    pinned_disabled: bool,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    if !pinned_disabled {
        return Ok(());
    }
    Err((
        StatusCode::CONFLICT,
        Json(ApiError {
            code: "AI_DISABLED_BY_ENV".into(),
            message: "AI is disabled by OXO_FLOW_AI_PROVIDER=disabled".into(),
            detail: Some(
                "The server was started with the explicit AI off switch; configuration \
                 updates cannot take effect while it is set."
                    .into(),
            ),
            suggestion: Some(
                "Unset OXO_FLOW_AI_PROVIDER (or set it to a provider) and restart the \
                 server, then save the AI configuration."
                    .into(),
            ),
        }),
    ))
}

/// The honest `/api/ai/test` answer while pinned: no provider is resolved
/// and no HTTP client is constructed, so the probe cannot dial out. The
/// shape matches the endpoint's ordinary failure response (200,
/// `success: false`) and names the same state `/api/health` reports
/// (`disabled`).
fn pinned_test_response(pinned_disabled: bool) -> Option<AiTestResponse> {
    pinned_disabled.then(|| AiTestResponse {
        success: false,
        message: "AI is disabled by OXO_FLOW_AI_PROVIDER=disabled — no connection attempted".into(),
        provider: "disabled".into(),
        model: None,
    })
}

#[utoipa::path(
    post,
    path = "/api/ai/translate",
    tag = "ai",
    request_body = TranslateRequest,
    responses(
        (status = 200, description = "Success", body = TranslateResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 504, description = "AI generation exceeded OXO_FLOW_AI_TIMEOUT_SECS", body = ApiError),
    )
)]
/// POST /api/ai/translate — standard JSON response.
///
/// The whole generation (all tool and validation rounds) is bounded by
/// `OXO_FLOW_AI_TIMEOUT_SECS`; expiry answers `504 AI_TIMEOUT` instead of
/// letting a reverse proxy kill the connection with no structured answer
/// (issue #1040 P3-5).
pub async fn translate(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<TranslateRequest>,
) -> ApiResult<TranslateResponse> {
    let user = resolve(authenticated.as_ref());
    require_ai_writer(&user)?;
    // Boundary checks before any I/O: an empty intent would otherwise come
    // back as a fully hallucinated pipeline.
    if req.intent.trim().is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_INTENT",
            "Intent must not be empty".into(),
        ));
    }

    let resolved = crate::ai_provider::resolve_provider_for(&user.id)
        .await
        .map_err(|error| provider_init_error(&error))?;
    let provider = resolved.provider;
    let templates = super::super::workflow::handlers::top_template_names().await;

    let budget = super::timeout::json_route_timeout();
    let started = std::time::Instant::now();
    let translated = match super::timeout::with_budget(
        budget,
        super::service::translate_intent(
            &provider,
            resolved.allow_shared_fallback,
            &user.id,
            &req.intent,
            None,
            &templates,
            // No cancel flag: the JSON route is bounded by the whole-route
            // budget, and its expiry path archives the timeout itself
            // (`archive_route_timeout`) — passing a flag here would
            // double-archive (#1782).
            None,
        ),
    )
    .await
    {
        Some(result) => result,
        None => {
            // The dropped orchestrator future never reaches its own
            // archive: persist the timeout failure here (review wave 3
            // LOW-3).
            super::service::archive_route_timeout(&provider, budget);
            tracing::warn!(
                endpoint = "/api/ai/translate",
                budget_secs = budget.as_secs(),
                "AI JSON route exceeded its total timeout budget"
            );
            return Err(super::timeout::timeout_response(budget));
        }
    };
    translated.map(Json).map_err(|error| {
        // A spent route budget takes precedence over whichever error the
        // LAST fallback candidate produced: the 504 describes the stall the
        // client should retry, not the tail of the fallback chain (review
        // wave 2 HIGH-1).
        if started.elapsed() >= budget {
            tracing::warn!(
                endpoint = "/api/ai/translate",
                budget_secs = budget.as_secs(),
                "AI JSON route spent its total budget before answering"
            );
            return super::timeout::timeout_response(budget);
        }
        translate_error_parts(&error, budget)
    })
}

#[utoipa::path(
    post,
    path = "/api/ai/translate/stream",
    tag = "ai",
    request_body = TranslateRequest,
    responses(
        (status = 200, description = "Success", content_type = "text/event-stream"),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/ai/translate?stream=true — SSE streaming response.
///
/// Streams named SSE events (`event:` field plus a JSON `data:` payload):
/// - `progress` with `{step, message, ...}` for the `intent`, `match`,
///   `generate`, and `validate` steps;
/// - `done` carrying the full `TranslateResponse` as JSON (or `{}` after an
///   error);
/// - `error` carrying the structured `{code, message, detail, suggestion}`
///   envelope when the intent is empty or generation fails.
///
/// An error always terminates with `done`, so an SSE client can branch on
/// the envelope `code` and never hangs waiting for a terminal event.
///
/// The generation runs on its own task with a cancel flag the stream holds
/// through a drop guard (#1782): a client disconnect drops the stream, flips
/// the flag, and the orchestrator stops at its next cancel point and archives
/// the aborted run (`outcome: "Failed"`, `cancelled by caller`) exactly once
/// — the streaming counterpart of the chat route's disconnect handling.
pub async fn translate_sse(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<TranslateRequest>,
) -> Result<
    Sse<impl tokio_stream::Stream<Item = Result<Event, std::convert::Infallible>>>,
    (StatusCode, Json<ApiError>),
> {
    use std::convert::Infallible;

    let user = resolve(authenticated.as_ref());
    require_ai_writer(&user)?;
    // Boundary check before any I/O: an empty intent must fail cheaply
    // instead of paying for a hallucinated pipeline.
    let invalid_intent = req.intent.trim().is_empty();

    let resolved = if invalid_intent {
        None
    } else {
        Some(
            crate::ai_provider::resolve_provider_for(&user.id)
                .await
                .map_err(|error| provider_init_error(&error))?,
        )
    };

    let templates = if invalid_intent {
        vec![]
    } else {
        super::super::workflow::handlers::top_template_names().await
    };

    let intent = req.intent.clone();
    let stream = async_stream::stream! {
        if invalid_intent {
            yield Ok::<_, Infallible>(error_event(&err(
                StatusCode::BAD_REQUEST,
                "INVALID_INTENT",
                "Intent must not be empty".into(),
            ).1));
            // Terminal marker: the documented contract says every error path
            // also terminates with `done`, so an SSE client can stop reading
            // instead of waiting forever for a terminal event.
            yield Ok::<_, Infallible>(Event::default().event("done").data("{}"));
            return;
        }
        let resolved = resolved.expect("provider resolved for non-empty intent");
        let provider = resolved.provider;
        let allow_shared_fallback = resolved.allow_shared_fallback;

        // Step 3: AI generation (with fallback chain) — spawned before the
        // first progress yield so a client disconnect always has a live
        // generation to cancel: the stream's drop guard flips `cancel`, the
        // orchestrator stops at its next cancel point and archives
        // `cancelled by caller`, and the task keeps running to that archive
        // even after the stream is gone (#1782).
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task_cancel = cancel.clone();
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let task_user_id = user.id.clone();
        let task_intent = intent.clone();
        let task_templates = templates.clone();
        tokio::spawn(async move {
            let result = super::service::translate_intent(
                &provider,
                allow_shared_fallback,
                &task_user_id,
                &task_intent,
                None,
                &task_templates,
                Some(task_cancel.as_ref()),
            )
            .await;
            // A disconnected client dropped the receiver; the orchestrator
            // archived the cancelled run, so the failed send is expected.
            let _ = result_tx.send(result);
        });

        // Drop guard: when the SSE stream is dropped (client disconnect),
        // flip the task's cancel flag. A completed stream drops the guard
        // after the oneshot result arrived — the task has already finished
        // by then, so setting the flag is a no-op.
        struct CancelOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let _cancel_guard = CancelOnDrop(cancel);

        // Step 1: intent received
        yield Ok::<_, Infallible>(Event::default()
            .event("progress")
            .data(serde_json::json!({"step": "intent", "message": "Intent received", "intent": &intent}).to_string()));

        // Step 2: matching templates
        yield Ok::<_, Infallible>(Event::default()
            .event("progress")
            .data(serde_json::json!({"step": "match", "message": "Matching templates...", "templates_count": templates.len()}).to_string()));

        yield Ok::<_, Infallible>(Event::default()
            .event("progress")
            .data(serde_json::json!({"step": "generate", "message": "Generating pipeline via AI..."}).to_string()));

        let result = match result_rx.await {
            Ok(result) => result,
            Err(_) => Err(super::service::TranslateError::Failed(
                "AI generation task ended without a result".into(),
            )),
        };

        // Step 4: validate + done. Errors share the JSON routes' shape and
        // always terminate with `done`, so an SSE client can branch on
        // `code` and never hangs waiting for a terminal event.
        match result {
            Ok(response) => {
                let json = serde_json::to_string(&response).unwrap_or_default();
                yield Ok::<_, Infallible>(Event::default()
                    .event("progress")
                    .data(serde_json::json!({"step": "validate", "message": "Pipeline validated", "pipeline_id": &response.pipeline_id}).to_string()));
                yield Ok::<_, Infallible>(Event::default()
                    .event("done")
                    .data(json));
            }
            Err(e) => {
                // The SSE route is not bounded by the JSON total budget, but
                // a provider-side timeout maps to the same AI_TIMEOUT error
                // shape; the budget only supplies the message text.
                let (_, Json(error)) =
                    translate_error_parts(&e, super::timeout::json_route_timeout());
                yield Ok::<_, Infallible>(error_event(&error));
                yield Ok::<_, Infallible>(Event::default().event("done").data("{}"));
            }
        }
    };

    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(std::time::Duration::from_secs(15))
            .text("ping"),
    ))
}

#[utoipa::path(
    post,
    path = "/api/ai/explain",
    tag = "ai",
    request_body = ExplainRequest,
    responses(
        (status = 200, description = "Success", body = ExplainResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 504, description = "AI generation exceeded OXO_FLOW_AI_TIMEOUT_SECS", body = ApiError),
    )
)]
/// POST /api/ai/explain
///
/// Looks up the run from the database to get real diagnostics data. The
/// provider call is bounded by the non-streaming route budget
/// (`OXO_FLOW_AI_TIMEOUT_SECS`); expiry answers `504 AI_TIMEOUT`.
pub async fn explain(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<ExplainRequest>,
) -> ApiResult<ExplainResponse> {
    let user = resolve(authenticated.as_ref());
    require_ai_writer(&user)?;
    let provider = crate::ai_provider::provider_for(&user.id)
        .await
        .map_err(|error| provider_init_error(&error))?;

    // Try to look up run diagnostics from DB. Ownership is enforced exactly
    // like the execution handlers (#515): foreign and unknown runs both 404
    // — the run's execution log must not be readable through the AI surface.
    let (diagnostics, log_output) = if let Some(backend) = crate::infra::db::global_backend() {
        let run = crate::domains::execution::handlers::load_owned_run(
            backend.as_ref(),
            &user,
            &req.run_id,
        )
        .await?;

        // Node status comes from the engine's checkpoint state. The shared
        // diagnostics read (same bounded log window and no-follow gates as
        // `/diagnostics` and the report) is synchronous file I/O — run it on
        // the blocking pool (#268 item 4, web minor).
        let workdir = run.workdir.clone();
        let run_status = run.status.clone();
        use crate::domains::execution::handlers::{
            blocking_checkpoint_io, checkpoint_load_err, read_diagnostics_input,
        };
        let input =
            blocking_checkpoint_io(move || read_diagnostics_input(workdir.as_deref(), &run_status))
                .await;
        // A missing checkpoint normalizes to empty; a non-regular/corrupt one
        // surfaces as a structured error (issue #1520 OPT-05).
        let node_items = input.node_items.map_err(checkpoint_load_err)?;
        let diagnostics = crate::domains::execution::service::diagnose_run(
            &node_items,
            &input.log,
            &input.benchmarks,
        );
        (diagnostics, input.log)
    } else {
        (
            DiagnosticsResponse {
                failed_nodes: vec![],
                warnings: vec![],
                resource_bottlenecks: vec![],
            },
            String::new(),
        )
    };

    require_usable_provider(&provider)?;
    run_ai_action(
        "/api/ai/explain",
        "AI_EXPLAIN_ERROR",
        super::timeout::json_route_timeout(),
        super::service::explain_failure(
            &provider,
            &diagnostics,
            &log_output,
            req.language.as_deref().unwrap_or("en"),
        ),
    )
    .await
}

/// Run a blocking filesystem walk off the async worker thread.
///
/// `block_in_place` tells the multi-threaded runtime this worker is about
/// to block so it can move other tasks elsewhere — but it PANICS on a
/// current-thread runtime (unit tests, embedded callers), so the flavor is
/// checked first and the walk runs inline there (same contract as
/// `auth::service::blocking_crypto`; issue #297 item 5).
fn blocking_dir_walk<T>(op: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(op)
        }
        _ => op(),
    }
}

#[utoipa::path(
    post,
    path = "/api/ai/interpret",
    tag = "ai",
    request_body = InterpretRequest,
    responses(
        (status = 200, description = "Success", body = InterpretResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 504, description = "AI generation exceeded OXO_FLOW_AI_TIMEOUT_SECS", body = ApiError),
    )
)]
/// POST /api/ai/interpret
///
/// Looks up run results from DB and workdir for real data. The provider
/// call is bounded by the non-streaming route budget
/// (`OXO_FLOW_AI_TIMEOUT_SECS`); expiry answers `504 AI_TIMEOUT`.
pub async fn interpret(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<InterpretRequest>,
) -> ApiResult<InterpretResponse> {
    let user = resolve(authenticated.as_ref());
    require_ai_writer(&user)?;
    let provider = crate::ai_provider::provider_for(&user.id)
        .await
        .map_err(|error| provider_init_error(&error))?;

    // Try to get output summary from run. Ownership is enforced exactly
    // like the execution handlers (#515): foreign and unknown runs both 404
    // — the workdir file listing must not be readable through the AI surface.
    let output_summary = if let Some(backend) = crate::infra::db::global_backend() {
        let run = crate::domains::execution::handlers::load_owned_run(
            backend.as_ref(),
            &user,
            &req.run_id,
        )
        .await?;

        run.workdir
            .as_ref()
            .and_then(|wd| {
                // Read result files for summary — synchronous directory
                // walk, kept off the async runtime (#268 item 4, web
                // minor). The blocking-pool hop is only worth it when a
                // workdir exists; otherwise stay on the cheap path.
                let wd = wd.to_string();
                blocking_dir_walk(|| {
                    let mut summary = String::new();
                    if let Ok(entries) = std::fs::read_dir(&wd) {
                        for entry in entries.filter_map(|e| e.ok()) {
                            let name = entry.file_name().to_string_lossy().to_string();
                            if let Ok(meta) = entry.metadata() {
                                summary.push_str(&format!("{} ({} bytes)\n", name, meta.len()));
                            }
                        }
                    }
                    if summary.is_empty() {
                        None
                    } else {
                        Some(summary)
                    }
                })
            })
            .unwrap_or_default()
    } else {
        String::new()
    };

    require_usable_provider(&provider)?;
    run_ai_action(
        "/api/ai/interpret",
        "AI_INTERPRET_ERROR",
        super::timeout::json_route_timeout(),
        super::service::interpret_results(
            &provider,
            &req.run_id,
            req.result_type.as_deref().unwrap_or("general"),
            &output_summary,
        ),
    )
    .await
}

#[utoipa::path(
    post,
    path = "/api/ai/optimize",
    tag = "ai",
    request_body = OptimizeRequest,
    responses(
        (status = 200, description = "Success", body = OptimizeResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 504, description = "AI generation exceeded OXO_FLOW_AI_TIMEOUT_SECS", body = ApiError),
    )
)]
/// POST /api/ai/optimize
///
/// Accepts TOML directly or loads from DB by pipeline_id. The provider call
/// is bounded by the non-streaming route budget (`OXO_FLOW_AI_TIMEOUT_SECS`);
/// expiry answers `504 AI_TIMEOUT`.
pub async fn optimize(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<OptimizeRequest>,
) -> ApiResult<OptimizeResponse> {
    let user = resolve(authenticated.as_ref());
    require_ai_writer(&user)?;
    let provider = crate::ai_provider::provider_for(&user.id)
        .await
        .map_err(|error| provider_init_error(&error))?;

    // Use provided TOML, or load from DB. A `pipeline_id` lookup enforces
    // the same read permission as the pipeline library (#515): private
    // pipelines must not be exfiltrated through the AI surface. Foreign and
    // unknown ids both 404 to avoid existence probing.
    let toml_content = if let Some(ref toml) = req.toml_content {
        toml.clone()
    } else {
        // Shared read loader: a storage failure is a `500 DB_ERROR` (the
        // old `unwrap_or(None)` silently turned it into a 404), and a
        // missing/foreign pipeline both answer the no-oracle 404.
        let backend = get_backend()?;
        load_readable_pipeline(backend.as_ref(), &user, &req.pipeline_id, "NOT_FOUND")
            .await?
            .toml_content
    };

    require_usable_provider(&provider)?;
    run_ai_action(
        "/api/ai/optimize",
        "AI_OPTIMIZE_ERROR",
        super::timeout::json_route_timeout(),
        super::service::optimize_pipeline(&provider, &toml_content, &req.goal, req.constraints),
    )
    .await
}

#[utoipa::path(
    get,
    path = "/api/ai/config",
    tag = "ai",
    responses(
        (status = 200, description = "Success", body = AiConfigResponse),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// GET /api/ai/config
pub async fn get_ai_config(
    authenticated: Option<Extension<CurrentUser>>,
) -> ApiResult<AiConfigResponse> {
    let config = crate::ai_provider::AiProviderRegistry::global().get_config();
    // Anonymous discoverability stays public, but the deployment's internal
    // AI endpoint and model are not world-readable: outside personal mode
    // (loopback, single local user) only `is_configured` is returned unless
    // the caller is an authenticated admin (WEB-15 / issue #1140). The
    // public surface is deliberately the strictest mask — not even the
    // provider name — because this route answers unauthenticated callers.
    let user = current_user::resolve(authenticated.as_ref());
    if !may_read_provider_metadata(&user) {
        return Ok(Json(AiConfigResponse {
            provider: String::new(),
            model: None,
            api_url: None,
            is_configured: config.is_configured,
        }));
    }
    Ok(Json(AiConfigResponse {
        provider: config.provider,
        model: config.model,
        api_url: config.api_url,
        is_configured: config.is_configured,
    }))
}

#[utoipa::path(
    post,
    path = "/api/ai/config",
    tag = "ai",
    request_body = AiConfigRequest,
    responses(
        (status = 200, description = "Success", body = AiConfigResponse),
        (status = 403, description = "Error", body = ApiError),
    )
)]
/// POST /api/ai/config
pub async fn update_ai_config(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<AiConfigRequest>,
) -> ApiResult<AiConfigResponse> {
    let user = resolve(authenticated.as_ref());
    require_ai_admin(&user)?;
    reject_config_update_when_pinned(oxo_flow_ai::provider::provider_pinned_disabled())?;
    // Syntax-only SSRF screen before touching the runtime (issue #1779).
    if let Some(api_url) = req.api_url.as_deref() {
        screen_api_url_for_mode(api_url).map_err(invalid_ai_api_url_error)?;
    }
    // The shared runtime changed — every cached per-user fallback is stale.
    crate::ai_provider::invalidate_provider_cache();
    crate::ai_provider::AiProviderRegistry::global()
        .reconfigure(
            req.provider.as_deref().unwrap_or("noop"),
            req.api_key.clone(),
            req.api_url.clone(),
            req.model.clone(),
            // The settings request has no temperature field; the platform
            // config tier forwards `[ai] temperature` (issue #1702).
            None,
        )
        .map_err(|e| err(StatusCode::BAD_REQUEST, "AI_CONFIG_ERROR", e))?;
    let config = crate::ai_provider::AiProviderRegistry::global().get_config();
    Ok(Json(AiConfigResponse {
        provider: config.provider,
        model: config.model,
        api_url: config.api_url,
        is_configured: config.is_configured,
    }))
}

/// `/api/ai/test` probe de-duplication window (issue #1040 B3).
///
/// Concurrent callers share one outbound provider round-trip (single-flight:
/// the async mutex is held across the probe, so queued callers then read the
/// fresh result) and any result younger than this window is reused. A
/// settings page left open, or a concurrent scripted poller, can no longer
/// emit a burst of paid probes that trips the provider's rate limiter and
/// spams the session archive.
const AI_TEST_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(10);

struct AiTestProbeCache {
    at: std::time::Instant,
    provider: String,
    model: Option<String>,
    response: AiTestResponse,
}

static AI_TEST_PROBE_CACHE: tokio::sync::Mutex<Option<AiTestProbeCache>> =
    tokio::sync::Mutex::const_new(None);

/// One outbound connectivity probe (the only paid call in this module).
///
/// The response names the resolved backend AND its model — the operator
/// needs to know which model was actually tested (the live campaign saw
/// `model: null` while a model was configured). No credential, key prefix,
/// or endpoint URL is ever included.
async fn probe_ai_provider(provider: &crate::ai_provider::AiProvider) -> AiTestResponse {
    let model = provider.model();
    match provider
        .chat("You are a helpful assistant.", "Reply with exactly: OK")
        .await
    {
        Ok(response) => AiTestResponse {
            success: true,
            message: format!("Test successful: {response}"),
            provider: provider.name().to_string(),
            model,
        },
        Err(e) => AiTestResponse {
            success: false,
            // `AiError`'s Display can embed the request URL and upstream
            // response text; the probe contract is that neither is returned
            // (task-7c M-1). `attribution_reason` keeps the actionable
            // category (auth, timeout, HTTP status) and drops the rest.
            message: format!("Test failed: {}", e.attribution_reason()),
            provider: provider.name().to_string(),
            model,
        },
    }
}

#[utoipa::path(
    post,
    path = "/api/ai/test",
    tag = "ai",
    request_body = AiConfigRequest,
    responses(
        (status = 200, description = "Success", body = AiTestResponse),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/ai/test
///
/// Single-flight: concurrent probes collapse into one provider call and a
/// result younger than `AI_TEST_CACHE_TTL` is reused. The probe never
/// writes an `ai_sessions` archive — only agent-loop runs do — so repeated
/// settings checks cannot pollute the audit trail.
pub async fn test_ai_config(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(_req): ApiJson<AiConfigRequest>,
) -> ApiResult<AiTestResponse> {
    let user = resolve(authenticated.as_ref());
    // Testing hits the real provider (costs money; also a DoS vector) —
    // admin-only outside personal mode.
    require_ai_admin(&user)?;
    // Return before resolving a provider: a pinned process must answer
    // "disabled" without constructing an HTTP client, let alone dialing out.
    if let Some(response) = pinned_test_response(oxo_flow_ai::provider::provider_pinned_disabled())
    {
        return Ok(Json(response));
    }
    let provider = crate::ai_provider::AiProviderRegistry::global().get_provider();
    let provider_name = provider.name().to_string();
    let provider_model = provider.model();

    let mut cache = AI_TEST_PROBE_CACHE.lock().await;
    if let Some(cached) = cache.as_ref()
        && cached.at.elapsed() < AI_TEST_CACHE_TTL
        && cached.provider == provider_name
        && cached.model == provider_model
    {
        return Ok(Json(cached.response.clone()));
    }

    let response = probe_ai_provider(&provider).await;
    *cache = Some(AiTestProbeCache {
        at: std::time::Instant::now(),
        provider: provider_name,
        model: provider_model,
        response: response.clone(),
    });
    Ok(Json(response))
}

// ---------------------------------------------------------------------------
// AI Config - Three-tier priority
// ---------------------------------------------------------------------------

/// Pick the row the startup restore activates (issue #1778).
///
/// Only personal mode has the pseudo-user `"default"` row whose private AI
/// config IS the single-user runtime configuration; there the row outranks
/// the server tier (falling back to the server row when absent). Every
/// other mode (team/hpc) reads ONLY the server row (`user_id IS NULL`): a
/// real user literally named `default` must never become the shared runtime
/// provider after a restart.
fn choose_restore_row(
    mode: &str,
    default_row: Option<models::AiProviderConfigRow>,
    server_row: Option<models::AiProviderConfigRow>,
) -> Option<models::AiProviderConfigRow> {
    if mode == "personal" {
        default_row.or(server_row)
    } else {
        server_row
    }
}

/// Restore the AI registry from the DB-persisted config at startup.
///
/// Env vars (via `init_from_env`) take precedence; the DB tier fills in
/// when env did not configure a provider. Without this, a key saved through
/// the settings UI would be lost on restart. Personal mode prefers the
/// pseudo-user `"default"` row (then the server row); team/hpc modes read
/// only the server row (`user_id IS NULL`) — see `choose_restore_row`.
pub async fn restore_ai_config_from_db() {
    // Startup restoration is best-effort: an uninitialized database leaves
    // env/default resolution in control rather than blocking server boot.
    let Some(backend) = global_backend() else {
        return;
    };
    // Env explicitly configured a provider and remains the top tier. A blank
    // export (`OXO_FLOW_AI_PROVIDER=""`, "empty means unset", issue #1700)
    // must not block the DB restore.
    let env_provider = std::env::var("OXO_FLOW_AI_PROVIDER").ok();
    if oxo_flow_ai::provider::env_value_is_set(env_provider.as_deref()) {
        return;
    }
    // Issue #1778: only personal mode reads the pseudo-user `"default"` row;
    // team/hpc modes read the server row alone.
    let mode = crate::server::running_mode();
    let default_row = if mode == "personal" {
        match backend.get_ai_provider_config(Some("default")).await {
            Ok(row) => row,
            Err(e) => {
                // Log the storage error only — never a row value (key/URL).
                tracing::warn!("AI config restore: failed to read default provider row: {e}");
                None
            }
        }
    } else {
        None
    };
    let server_row = if default_row.is_none() {
        match backend.get_ai_provider_config(None).await {
            Ok(row) => row,
            Err(e) => {
                tracing::warn!("AI config restore: failed to read server provider row: {e}");
                None
            }
        }
    } else {
        None
    };
    let Some(row) = choose_restore_row(mode, default_row, server_row) else {
        return;
    };
    // Defense in depth (issue #1779): a row seeded before the save-time
    // screen must not become a live SSRF target on startup. A rejected URL
    // leaves env/default resolution in control and is logged without the URL.
    if let Some(api_url) = row.api_url.as_deref()
        && let Err(reason) = screen_api_url_for_mode(api_url)
    {
        tracing::warn!(
            provider = %row.provider,
            reason = %reason,
            "stored AI configuration has a disallowed api_url — skipping DB restore"
        );
        return;
    }
    let stored_key = row.api_key.clone().unwrap_or_default();
    // Keyless providers (Ollama/disabled) restore without a credential and
    // IGNORE any residual key — it may be a stale other-vendor credential or
    // an unreadable ciphertext, and sending it anywhere would be wrong.
    // Key-requiring providers use the SAME `stored_key_is_usable` predicate
    // as the save path, so a `v1:` ciphertext of an empty key is correctly
    // treated as unusable rather than non-empty text.
    let runtime_key = if provider_requires_api_key(&row.provider) {
        if !stored_key_is_usable(Some(&stored_key)) {
            // A sealed credential that cannot be read back (missing or
            // rotated OXO_FLOW_MASTER_KEY) must not be registered as an
            // empty-key provider: the config would look configured while
            // every AI call fails. Leaving it unset keeps the "needs
            // re-entry" state visible.
            if !stored_key.trim().is_empty() && !crate::infra::crypto::is_recoverable(&stored_key) {
                tracing::error!(
                    "AI provider '{}' is saved but its credential cannot be decrypted \
                     with the current OXO_FLOW_MASTER_KEY; re-enter the API key in the \
                     settings UI to restore AI features",
                    row.provider
                );
            }
            return;
        }
        runtime_api_key(Some(&stored_key))
    } else {
        None
    };
    if let Err(error) = crate::ai_provider::AiProviderRegistry::global().reconfigure(
        &row.provider,
        runtime_key,
        Some(row.api_url.unwrap_or_default()),
        Some(row.model.unwrap_or_default()),
        None,
    ) {
        tracing::error!(
            provider = %row.provider,
            error = %error,
            "stored AI configuration could not be restored into the runtime registry"
        );
    } else {
        // A DB restore reconfigures the shared runtime: any cached translate
        // result reflects the previous provider (issue #1783).
        crate::ai_provider::invalidate_provider_cache();
        tracing::info!(
            "AI registry restored from DB tier: provider={}",
            row.provider
        );
    }
}

#[utoipa::path(
    get,
    path = "/api/ai/config/effective",
    tag = "ai",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// GET /api/ai/config/effective
///
/// Reports the documented resolution chain as FIELD-LEVEL provenance:
/// `effective` is the SHARED runtime — the fallback a caller uses when they
/// have no private row; a caller with a per-user row resolves that row
/// instead (`provider_for`) — while each `tiers.*` entry is read from its own
/// source — the user row,
/// the server (`user_id IS NULL`) row, and the environment. The server tier
/// used to be filled from the active runtime, so an env or per-user value
/// was misattributed to the server row; the env tier read only
/// `OXO_FLOW_AI_MODEL`, missing the provider-specific variables the runtime
/// honours (Task 7b / I2).
pub async fn get_ai_config_effective(
    authenticated: Option<Extension<CurrentUser>>,
) -> ApiResult<serde_json::Value> {
    use crate::ai_provider::AiProviderRegistry;

    let user = resolve(authenticated.as_ref());
    let registry = AiProviderRegistry::global();
    let config = registry.get_config();
    let backend = get_backend()?;
    let user_row = backend
        .get_ai_provider_config(Some(&user.id))
        .await
        .map_err(|e| ai_db_error("loading effective AI provider config", e))?;
    let server_row = backend
        .get_ai_provider_config(None)
        .await
        .map_err(|e| ai_db_error("loading effective server AI provider config", e))?;
    let non_blank = |value: Option<String>| {
        value
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let (user_provider, user_model, user_url) = match user_row {
        Some(row) => (
            Some(row.provider),
            non_blank(row.model),
            non_blank(row.api_url),
        ),
        None => (None, None, None),
    };
    let (server_provider, server_model, server_url) = match server_row {
        Some(row) => (
            Some(row.provider),
            non_blank(row.model),
            non_blank(row.api_url),
        ),
        None => (None, None, None),
    };
    // The environment tier is resolved with the SAME provider-specific
    // variables the runtime factory reads (OPENAI_MODEL, ANTHROPIC_MODEL,
    // OLLAMA_MODEL, the generic OXO_FLOW_AI_MODEL/_API_URL overrides, and
    // the standard credential auto-detection). It reports only values the
    // environment supplies — never a provider's built-in default.
    let env_tier = oxo_flow_ai::provider::env_provider_tier();
    let (env_provider, env_model, env_url) = match env_tier {
        Some(tier) => (Some(tier.provider), tier.model, tier.api_url),
        None => (None, None, None),
    };

    // WEB-15 / issue #1140: outside personal mode a non-admin sees the
    // resolution chain's provider NAMES and enabled state but not the
    // endpoint URLs or model ids — those identify the internal AI
    // proxy/gateway and the provider version. Admins keep the full view.
    let detail_visible = may_read_provider_metadata(&user);
    let visible = |value: Option<String>| detail_visible.then_some(value).flatten();
    let effective_model = visible(config.model.clone());
    let effective_url = visible(config.api_url.clone());
    let server_model = visible(server_model);
    let server_url = visible(server_url);
    let env_model = visible(env_model);
    let env_url = visible(env_url);
    let user_model = visible(user_model);
    let user_url = visible(user_url);

    Ok(Json(serde_json::json!({
        "effective": {
            "provider": config.provider,
            "model": effective_model,
            "api_url": effective_url,
            "is_configured": config.is_configured,
        },
        "disabled_by_env": oxo_flow_ai::provider::provider_pinned_disabled(),
        "tiers": {
            "env_provider": env_provider,
            "env_model": env_model,
            "env_url": env_url,
            "server_provider": server_provider,
            "server_model": server_model,
            "server_api_url": server_url,
            "user_provider": user_provider,
            "user_model": user_model,
            "user_api_url": user_url,
        },
        "resolution_order": ["user_settings", "server_config", "environment", "defaults"],
    })))
}

#[utoipa::path(
    get,
    path = "/api/ai/config/server",
    tag = "ai",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
        (status = 403, description = "Error", body = ApiError),
    )
)]
/// GET /api/ai/config/server
pub async fn get_server_ai_config(
    authenticated: Option<Extension<CurrentUser>>,
) -> ApiResult<serde_json::Value> {
    // The server read is admin-only outside personal mode (web-api.md's
    // contract): the configured endpoint URL identifies the internal AI
    // proxy/gateway — exactly the reconnaissance input a hardened team
    // deployment must not expose to unauthenticated callers.
    let user = resolve(authenticated.as_ref());
    current_user::require_role_outside_personal(
        &user,
        "admin",
        "Admin role required to read the server AI provider config",
    )?;
    let row = get_backend()?
        .get_ai_provider_config(None)
        .await
        .map_err(|e| ai_db_error("loading server AI provider config", e))?;
    // Split "a row exists" from "that row is usable": a key-requiring row
    // needs a stored key that decrypts to a non-blank value; keyless Ollama
    // is usable by design; disabled selects nothing. A key rotation leaves
    // the ciphertext in place but unreadable.
    let (stored_configured, requires_reauth, reauth_message) = match row.as_ref() {
        None => (false, false, None),
        Some(row) => {
            let configured = provider_row_is_configured(&row.provider, row.api_key.as_deref());
            if configured {
                (true, false, None)
            } else if !provider_requires_api_key(&row.provider) {
                // `disabled` row (Ollama is configured above).
                (false, false, None)
            } else if crate::ai_provider::validate_provider_kind(&row.provider).is_err() {
                (
                    false,
                    true,
                    Some(
                        "The stored AI provider is not supported — re-save the AI \
                         configuration.",
                    ),
                )
            } else {
                let stored = row.api_key.as_deref().unwrap_or_default();
                let message =
                    if !stored.trim().is_empty() && !crate::infra::crypto::is_recoverable(stored) {
                        "The stored AI credential cannot be decrypted with the current \
                     OXO_FLOW_MASTER_KEY — re-enter the API key to restore AI features."
                    } else {
                        "No usable AI credential is stored for this provider — re-enter \
                     the API key to restore AI features."
                    };
                (false, true, Some(message))
            }
        }
    };
    // `configured` is the effective runtime state, not just "a row exists
    // and is readable": a pinned process answers providers with nothing.
    let pinned_disabled = oxo_flow_ai::provider::provider_pinned_disabled();
    let configured = stored_configured && !pinned_disabled;
    let server_config = row.map(|row| {
        serde_json::json!({
            "provider": row.provider,
            "api_url": row.api_url.unwrap_or_default(),
            "model": row.model.unwrap_or_default(),
            "search_enabled": row.search_enabled != 0,
        })
    });

    let mut body = serde_json::json!({
        "server_config": server_config,
        "configured": configured,
        "disabled_by_env": pinned_disabled,
        "requires_reauth": requires_reauth,
    });
    if let Some(message) = reauth_message {
        body["message"] = serde_json::json!(message);
    }

    Ok(Json(body))
}

#[utoipa::path(
    put,
    path = "/api/ai/config/server",
    tag = "ai",
    request_body = AiConfigRequest,
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 403, description = "Error", body = ApiError),
    )
)]
/// PUT /api/ai/config/server
pub async fn update_server_ai_config(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<AiConfigRequest>,
) -> ApiResult<serde_json::Value> {
    let user = resolve(authenticated.as_ref());
    require_ai_admin(&user)?;
    // Contract (issue #1040 follow-up): under `OXO_FLOW_AI_PROVIDER=disabled`
    // the save still persists — Settings must stay usable, and the stored
    // config applies after an unpinned restart — but the runtime is NEVER
    // reconfigured, so a pinned process cannot be resurrected by an API call.
    let pinned_disabled = oxo_flow_ai::provider::provider_pinned_disabled();
    let backend = get_backend()?;
    let existing = backend
        .get_ai_provider_config(None)
        .await
        .map_err(|e| ai_db_error("loading server AI provider config", e))?;

    let AiConfigFields {
        provider,
        api_url,
        model,
        api_key,
    } = ai_config_fields(
        req.provider.as_deref(),
        req.api_url.as_deref(),
        req.model.as_deref(),
        req.api_key.as_deref(),
    );
    crate::ai_provider::validate_provider_kind(&provider).map_err(|error| {
        err(
            StatusCode::BAD_REQUEST,
            "INVALID_AI_PROVIDER",
            format!("AI provider '{provider}' is not supported: {error}"),
        )
    })?;
    // Syntax-only SSRF screen before any row is written (issue #1779):
    // team/hpc reject loopback and internal targets unless the host is in
    // OXO_FLOW_AI_FETCH_ALLOW.
    screen_api_url_for_mode(&api_url).map_err(invalid_ai_api_url_error)?;
    // Blank-key contract (review round 2, Important 1): a blank request key
    // means "keep the stored server key". When no usable server key exists a
    // key-requiring provider cannot be made usable by this save — personal
    // mode may promote the acting pseudo-user's key for the SAME provider;
    // otherwise refuse instead of persisting a keyless row that startup
    // restore skips (the original I1 symptom).
    let request_key = api_key.trim();
    let request_key_blank = request_key.is_empty();
    // The stored server key may only be reused when the request names the
    // SAME provider: a blank-key provider switch must not send one vendor's
    // credential to another vendor's endpoint (review round 3, M1).
    let existing_matches_provider = existing_matches_provider(existing.as_ref(), &provider);
    let existing_server_key_usable = existing_matches_provider
        && stored_key_is_usable(existing.as_ref().and_then(|row| row.api_key.as_deref()));
    let mut promoted_key: Option<String> = None;
    if request_key_blank && provider_requires_api_key(&provider) && !existing_server_key_usable {
        if crate::server::running_mode() == "personal" {
            let user_row = backend
                .get_ai_provider_config(Some(&user.id))
                .await
                .map_err(|e| ai_db_error("loading personal AI key for promotion", e))?;
            if let Some(user_row) = user_row
                && user_row.provider.eq_ignore_ascii_case(&provider)
                && stored_key_is_usable(user_row.api_key.as_deref())
            {
                promoted_key = user_row.api_key;
            }
        }
        if promoted_key.is_none() {
            return Err(ai_key_required_error(&provider));
        }
    }
    let keep_stored_server_key =
        request_key_blank && provider_requires_api_key(&provider) && existing_server_key_usable;
    let stored_api_key = if !provider_requires_api_key(&provider) {
        // Keyless Ollama / disabled never keep a credential — even when the
        // request carries one (the Settings form may still hold a key typed
        // for a previous provider). The row is persisted with an empty key.
        String::new()
    } else if !request_key_blank {
        crate::infra::crypto::seal(request_key)
    } else if keep_stored_server_key {
        // Placeholder; the backend keeps the stored row's key.
        crate::infra::crypto::seal("")
    } else {
        // Only reachable when a personal-mode save promoted the acting
        // user's key (already in stored form).
        promoted_key.clone().unwrap_or_default()
    };
    let now = chrono::Utc::now().to_rfc3339();
    let row = models::AiProviderConfigRow {
        id: uuid::Uuid::new_v4().to_string(),
        user_id: None,
        provider: provider.clone(),
        api_key: Some(stored_api_key),
        api_url: Some(api_url.to_string()),
        model: Some(model.to_string()),
        search_enabled: existing.as_ref().map_or(1, |row| row.search_enabled),
        monitor_enabled: existing.as_ref().map_or(1, |row| row.monitor_enabled),
        auto_retry_enabled: existing.as_ref().map_or(0, |row| row.auto_retry_enabled),
        max_correction_rounds: existing.as_ref().map_or(3, |row| row.max_correction_rounds),
        created_at: existing
            .as_ref()
            .map_or_else(|| now.clone(), |row| row.created_at.clone()),
        updated_at: now,
    };
    let saved = backend
        .save_ai_provider_config(&row, keep_stored_server_key)
        .await
        .map_err(|e| ai_db_error("saving server AI provider config", e))?;

    // Sync the acting user's private row with the persisted shared tier:
    //  - personal mode's pseudo-user `"default"` row, which BOTH
    //    provider_for() and restore_ai_config_from_db() prefer; and
    //  - a team admin's private row, which provider_for() prefers for that
    //    admin's own calls (and which the admin SPA user PUT would otherwise
    //    let reconfigure the shared runtime with a stale private key).
    // Preserve the row's advanced toggles; the mirrored credential follows
    // the shared tier exactly (a keyless shared provider clears any stale
    // private key instead of keeping it). Partial-failure contract:
    // the server tier is already durable if this mirror write fails — the
    // handler returns 500 and the next Save rewrites both tiers; there is no
    // rollback of the primary write.
    if crate::server::running_mode() == "personal" || user.is_admin() {
        let existing_user = backend
            .get_ai_provider_config(Some(&user.id))
            .await
            .map_err(|e| ai_db_error("loading acting-user AI provider mirror", e))?;
        let server_key = saved.api_key.clone().unwrap_or_default();
        let mirror_key = if provider_requires_api_key(&saved.provider)
            && stored_key_is_usable(Some(&server_key))
        {
            Some(server_key)
        } else {
            Some(String::new())
        };
        let mirror = models::AiProviderConfigRow {
            id: existing_user
                .as_ref()
                .map_or_else(|| uuid::Uuid::new_v4().to_string(), |row| row.id.clone()),
            user_id: Some(user.id.clone()),
            provider: saved.provider.clone(),
            api_key: mirror_key.clone(),
            api_url: saved.api_url.clone(),
            model: saved.model.clone(),
            search_enabled: existing_user.as_ref().map_or(1, |row| row.search_enabled),
            monitor_enabled: existing_user.as_ref().map_or(1, |row| row.monitor_enabled),
            auto_retry_enabled: existing_user
                .as_ref()
                .map_or(0, |row| row.auto_retry_enabled),
            max_correction_rounds: existing_user
                .as_ref()
                .map_or(3, |row| row.max_correction_rounds),
            created_at: existing_user
                .as_ref()
                .map_or_else(|| saved.created_at.clone(), |row| row.created_at.clone()),
            updated_at: saved.updated_at.clone(),
        };
        backend
            .save_ai_provider_config(&mirror, false)
            .await
            .map_err(|e| ai_db_error("saving acting-user AI provider mirror", e))?;
        crate::ai_provider::invalidate_provider_for(&user.id);
    }

    // Apply only after durable persistence so a failed save cannot leave the
    // runtime pointing at a configuration that disappears on restart.
    if pinned_disabled {
        tracing::warn!(
            "server AI configuration persisted but not activated: \
             OXO_FLOW_AI_PROVIDER=disabled pins this process off"
        );
    } else {
        crate::ai_provider::invalidate_provider_cache();
        if let Err(error) = crate::ai_provider::AiProviderRegistry::global().reconfigure(
            &saved.provider,
            runtime_api_key(saved.api_key.as_deref()),
            runtime_optional(saved.api_url.as_deref().unwrap_or_default()),
            runtime_optional(saved.model.as_deref().unwrap_or_default()),
            None,
        ) {
            tracing::error!(
                provider = %saved.provider,
                error = %error,
                "server AI configuration was persisted but could not be activated"
            );
            return Err(ai_reconfigure_failed_error());
        }
    }

    Ok(Json(serde_json::json!({
        "status": "updated",
        "provider": saved.provider,
        "applied_to_runtime": !pinned_disabled,
        "disabled_by_env": pinned_disabled,
    })))
}

#[utoipa::path(
    get,
    path = "/api/ai/config/user",
    tag = "ai",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// GET /api/ai/config/user
///
/// Returns the ACTING USER's stored row (#545): the four advanced fields
/// PUT persists must round-trip, or the Settings form silently reverted
/// them and the next save wiped the stored values. The API key never
/// leaves the server — only `api_key_set` travels.
pub async fn get_user_ai_config(
    authenticated: Option<Extension<CurrentUser>>,
) -> ApiResult<serde_json::Value> {
    let user = resolve(authenticated.as_ref());
    let row = get_backend()?
        .get_ai_provider_config(Some(&user.id))
        .await
        .map_err(|e| ai_db_error("loading user AI provider config", e))?;

    let user_config = match row {
        Some(row) => {
            let key_present = stored_key_is_usable(row.api_key.as_deref());
            let is_configured = provider_row_is_configured(&row.provider, row.api_key.as_deref());
            serde_json::json!({
                "provider": row.provider,
                "api_url": row.api_url.unwrap_or_default(),
                "model": row.model.unwrap_or_default(),
                "api_key_set": key_present,
                "is_configured": is_configured,
                "search_enabled": row.search_enabled != 0,
                "monitor_enabled": row.monitor_enabled != 0,
                "auto_retry_enabled": row.auto_retry_enabled != 0,
                "max_correction_rounds": row.max_correction_rounds,
            })
        }
        None => {
            // No per-user row yet — mirror the shared runtime and the PUT
            // defaults so a first save does not surprise. The mirrored
            // values are the SHARED provider's metadata: outside personal
            // mode a non-admin gets the provider name and enabled state
            // only, never the server endpoint or model id (WEB-15 /
            // issue #1140). A row the user saved themselves is their own
            // data and is returned as stored above.
            let config = crate::ai_provider::AiProviderRegistry::global().get_config();
            let detail_visible = may_read_provider_metadata(&user);
            serde_json::json!({
                "provider": config.provider,
                "api_url": if detail_visible { config.api_url } else { None },
                "model": if detail_visible { config.model } else { None },
                "api_key_set": false,
                "is_configured": config.is_configured,
                "search_enabled": true,
                "monitor_enabled": true,
                "auto_retry_enabled": false,
                "max_correction_rounds": 3,
            })
        }
    };
    // The stored row is reported as stored, but `configured` describes the
    // stored-row state: a pinned process runs no provider regardless of what
    // the row says, and must say so the way /api/health does.
    let pinned_disabled = oxo_flow_ai::provider::provider_pinned_disabled();
    let configured = !pinned_disabled && user_config["is_configured"].as_bool().unwrap_or(false);
    // `effective_configured` answers the question the SPA actually asks —
    // "would this caller's chat request reach a usable provider right now?"
    // — by running the same per-user resolution chat uses (`provider_for`):
    // the caller's own usable row, else the shared fallback, else Noop
    // (pinned disabled, fail-closed keyless row, unknown provider, or no
    // row with no shared provider). `configured` cannot answer it: a
    // `disabled` row reports `false` yet falls back to a working shared
    // runtime, and a non-admin's own key reports `configured: true` while
    // the shared runtime stays unconfigured.
    let effective_configured = match crate::ai_provider::resolve_provider_for(&user.id).await {
        Ok(resolved) => resolved.provider.is_usable(),
        Err(error) => {
            tracing::warn!(
                user_id = %user.id,
                reason = %error.attribution_reason(),
                "could not resolve the acting user's AI provider; reporting effective_configured=false"
            );
            false
        }
    };
    Ok(Json(serde_json::json!({
        "user_config": user_config,
        "configured": configured,
        "effective_configured": effective_configured,
        "disabled_by_env": pinned_disabled,
    })))
}

#[utoipa::path(
    put,
    path = "/api/ai/config/user",
    tag = "ai",
    request_body = UserAiConfigRequest,
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// PUT /api/ai/config/user
pub async fn update_user_ai_config(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<UserAiConfigRequest>,
) -> ApiResult<serde_json::Value> {
    let user = resolve(authenticated.as_ref());
    // Same contract as the server tier: persist the row (Settings stays
    // usable; GET reports `disabled_by_env` so the effective state is never
    // misrepresented), but never reconfigure the runtime under the pin.
    let pinned_disabled = oxo_flow_ai::provider::provider_pinned_disabled();
    let backend = get_backend()?;

    let AiConfigFields {
        provider,
        api_url,
        model,
        api_key,
    } = ai_config_fields(
        req.provider.as_deref(),
        req.api_url.as_deref(),
        req.model.as_deref(),
        req.api_key.as_deref(),
    );
    crate::ai_provider::validate_provider_kind(&provider).map_err(|error| {
        err(
            StatusCode::BAD_REQUEST,
            "INVALID_AI_PROVIDER",
            format!("AI provider '{provider}' is not supported: {error}"),
        )
    })?;
    // Syntax-only SSRF screen before any row is written (issue #1779): a
    // team-mode `user` must not persist a private api_url pointing at an
    // internal/loopback target. Personal mode keeps its local Ollama flow.
    screen_api_url_for_mode(&api_url).map_err(invalid_ai_api_url_error)?;
    let existing = backend
        .get_ai_provider_config(Some(&user.id))
        .await
        .map_err(|e| ai_db_error("loading user AI provider config", e))?;
    // Blank-key contract, same shape as the shared tier: a blank request
    // key only means "keep my stored key" when the stored row names the SAME
    // provider and holds a usable (decrypted, non-blank) credential. Every
    // other blank-key save for a key-requiring provider is refused instead
    // of persisting a keyless row that would fail closed as
    // `AI_NOT_CONFIGURED` (it never borrows the shared server key). Personal
    // and team mode share this guard: in personal mode the runtime would
    // otherwise borrow the environment's shared credential while the account
    // reports unconfigured (issue #1695).
    let request_key = api_key.trim();
    let request_key_blank = request_key.is_empty();
    let existing_same_provider = existing_matches_provider(existing.as_ref(), &provider);
    let existing_user_key_usable = existing_same_provider
        && stored_key_is_usable(existing.as_ref().and_then(|row| row.api_key.as_deref()));
    if request_key_blank && provider_requires_api_key(&provider) && !existing_user_key_usable {
        return Err(user_ai_key_required_error(&provider));
    }
    let keep_stored_user_key =
        request_key_blank && provider_requires_api_key(&provider) && existing_user_key_usable;
    let stored_api_key = if !provider_requires_api_key(&provider) {
        // Keyless Ollama / disabled store no credential — a stale one from a
        // previous provider is cleared rather than kept, and a non-blank key
        // sent with the request is discarded (never persisted at rest).
        String::new()
    } else if !request_key_blank {
        crate::infra::crypto::seal(request_key)
    } else if keep_stored_user_key {
        // Placeholder; the backend keeps the stored row's key (only when the
        // durable row still names the same provider).
        crate::infra::crypto::seal("")
    } else {
        // Unreachable: the blank-key guard above refuses every other blank
        // save for a key-requiring provider.
        String::new()
    };
    let search_enabled = req.search_enabled.unwrap_or(true);
    let monitor_enabled = req.monitor_enabled.unwrap_or(true);
    let auto_retry_enabled = req.auto_retry_enabled.unwrap_or(false);
    let max_correction_rounds = req.max_correction_rounds.unwrap_or(3);
    let now = chrono::Utc::now().to_rfc3339();
    let row = models::AiProviderConfigRow {
        id: existing
            .as_ref()
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), |row| row.id.clone()),
        user_id: Some(user.id.clone()),
        provider: provider.clone(),
        api_key: Some(stored_api_key),
        api_url: Some(api_url.to_string()),
        model: Some(model.to_string()),
        search_enabled: i64::from(search_enabled),
        monitor_enabled: i64::from(monitor_enabled),
        auto_retry_enabled: i64::from(auto_retry_enabled),
        max_correction_rounds,
        created_at: existing
            .as_ref()
            .map_or_else(|| now.clone(), |row| row.created_at.clone()),
        updated_at: now,
    };
    let saved = backend
        .save_ai_provider_config(&row, keep_stored_user_key)
        .await
        .map_err(|e| ai_db_error("saving user AI provider config", e))?;

    // The runtime serves ONE provider registry per process: in personal
    // mode (or for admins) applying it immediately is expected. Non-admin
    // team users' rows are resolved per user by provider_for(). The pin
    // overrides all of it: never apply while `OXO_FLOW_AI_PROVIDER=disabled`.
    let applied =
        !pinned_disabled && (crate::server::running_mode() == "personal" || user.is_admin());
    if applied {
        // Personal mode / admin: this save reconfigures the shared runtime,
        // so every cached translate result (any user) is stale (issue #1783).
        crate::ai_provider::invalidate_provider_cache();
    } else {
        crate::ai_provider::invalidate_provider_for(&user.id);
    }
    if applied
        && let Err(error) = crate::ai_provider::AiProviderRegistry::global().reconfigure(
            &saved.provider,
            runtime_api_key(saved.api_key.as_deref()),
            runtime_optional(saved.api_url.as_deref().unwrap_or_default()),
            runtime_optional(saved.model.as_deref().unwrap_or_default()),
            None,
        )
    {
        tracing::error!(
            provider = %saved.provider,
            user_id = %user.id,
            error = %error,
            "user AI configuration was persisted but could not be activated"
        );
        return Err(ai_reconfigure_failed_error());
    }

    Ok(Json(serde_json::json!({
        "status": "updated",
        "provider": saved.provider,
        "applied_to_runtime": applied,
        "disabled_by_env": pinned_disabled,
    })))
}

// ---------------------------------------------------------------------------
// Knowledge search — the editor palette's grounded tool source
// ---------------------------------------------------------------------------

/// Query parameters for the knowledge search endpoints.
#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct KnowledgeQuery {
    #[serde(default)]
    pub q: String,
    pub limit: Option<usize>,
}

#[utoipa::path(
    get,
    path = "/api/knowledge/tools",
    tag = "ai",
    params(KnowledgeQuery),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// GET /api/knowledge/tools — search the embedded Bioconda tool database.
pub async fn knowledge_tools(
    crate::extract::ApiQuery(params): crate::extract::ApiQuery<KnowledgeQuery>,
) -> ApiResult<serde_json::Value> {
    let limit = params.limit.unwrap_or(20).clamp(1, 50);
    let tools = oxo_flow_ai::knowledge::bioconda::search_tools(&params.q, limit);
    Ok(Json(serde_json::json!({
        "total": oxo_flow_ai::knowledge::bioconda::tool_count(),
        "tools": tools.iter().map(|t| serde_json::json!({
            "name": t.name,
            "version": t.version,
            "summary": t.summary,
            "platforms": t.platforms,
        })).collect::<Vec<_>>(),
    })))
}

#[utoipa::path(
    get,
    path = "/api/knowledge/skills",
    tag = "ai",
    params(KnowledgeQuery),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// GET /api/knowledge/skills — search the embedded bioSkills database.
pub async fn knowledge_skills(
    crate::extract::ApiQuery(params): crate::extract::ApiQuery<KnowledgeQuery>,
) -> ApiResult<serde_json::Value> {
    let limit = params.limit.unwrap_or(20).clamp(1, 50);
    let skills = oxo_flow_ai::knowledge::skills::search_skills(&params.q, limit);
    Ok(Json(serde_json::json!({
        "total": oxo_flow_ai::knowledge::skills::skill_count(),
        "skills": skills.iter().map(|s| serde_json::json!({
            "name": s.name,
            "description": s.description,
            "domain": s.domain,
            "primary_tool": s.primary_tool,
        })).collect::<Vec<_>>(),
    })))
}

#[cfg(test)]
mod tests {
    use super::{
        ai_config_fields, ai_reconfigure_failed_error, choose_restore_row, pinned_test_response,
        probe_ai_provider, provider_init_error, reject_config_update_when_pinned, runtime_api_key,
        runtime_optional,
    };
    use axum::http::StatusCode;

    fn restore_row(provider: &str, user_id: Option<&str>) -> super::models::AiProviderConfigRow {
        super::models::AiProviderConfigRow {
            id: format!("row-{provider}"),
            user_id: user_id.map(str::to_string),
            provider: provider.to_string(),
            api_key: None,
            api_url: None,
            model: None,
            search_enabled: 1,
            monitor_enabled: 0,
            auto_retry_enabled: 0,
            max_correction_rounds: 0,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
        }
    }

    #[test]
    fn choose_restore_row_reads_the_default_row_only_in_personal_mode() {
        // Issue #1778: a team-mode user literally named `default` owns a
        // private row that must never become the shared runtime provider on
        // restart; team/hpc restore reads only the server (`user_id IS NULL`)
        // row. Personal mode keeps its `"default"` preference.
        let default_row = || Some(restore_row("openai", Some("default")));
        let server_row = || Some(restore_row("claude", None));

        // Team with both rows → the server row wins.
        let picked =
            choose_restore_row("team", default_row(), server_row()).expect("server row selected");
        assert_eq!(picked.provider, "claude");
        assert_eq!(picked.user_id, None);

        // HPC behaves like team.
        let picked =
            choose_restore_row("hpc", default_row(), server_row()).expect("server row selected");
        assert_eq!(picked.provider, "claude");

        // Team with only the user row → nothing restores.
        assert!(choose_restore_row("team", default_row(), None).is_none());

        // Personal with both rows → the `"default"` row wins.
        let picked = choose_restore_row("personal", default_row(), server_row())
            .expect("default row selected");
        assert_eq!(picked.provider, "openai");
        assert_eq!(picked.user_id.as_deref(), Some("default"));

        // Personal with only the server row → the server fallback stays.
        let picked =
            choose_restore_row("personal", None, server_row()).expect("server fallback selected");
        assert_eq!(picked.provider, "claude");
        assert!(choose_restore_row("personal", None, None).is_none());
    }

    /// Task-7c M-1: the probe's documented contract is that no endpoint URL
    /// (or upstream body) is ever returned. `AiError`'s Display carries both
    /// (reqwest embeds the request URL), so the failure message must be
    /// built from the sanitized attribution reason.
    #[tokio::test]
    async fn provider_probe_failure_drops_endpoint_urls_and_body_text() {
        use oxo_flow_ai::scripted::{ScriptedTurn, scripted_provider};

        let provider = scripted_provider(vec![ScriptedTurn::error(
            "provider: error sending request for url \
             (https://internal.example.com/v1/chat/completions): upstream body secret",
        )]);
        let response = probe_ai_provider(&provider).await;
        assert!(!response.success);
        assert!(
            response.message.contains("Test failed"),
            "{}",
            response.message
        );
        for leaked in ["https://", "internal.example.com", "upstream body secret"] {
            assert!(
                !response.message.contains(leaked),
                "probe message leaked {leaked:?}: {}",
                response.message
            );
        }
    }

    #[test]
    fn pinned_runtime_config_endpoint_is_refused_with_a_structured_conflict() {
        // Unpinned: the endpoint proceeds to its normal reconfigure path.
        assert!(reject_config_update_when_pinned(false).is_ok());

        let (status, body) = reject_config_update_when_pinned(true).expect_err("pin must refuse");
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body.0.code, "AI_DISABLED_BY_ENV");
        assert!(body.0.message.contains("OXO_FLOW_AI_PROVIDER=disabled"));
        assert!(body.0.detail.is_some(), "structured error carries detail");
        assert!(
            body.0.suggestion.is_some(),
            "structured error carries a remedy"
        );
    }

    #[test]
    fn pinned_test_probe_answers_disabled_without_a_provider() {
        // Regression: after a config update under the pin, this endpoint
        // used to run a real chat round-trip (3 outbound connections). The
        // pinned answer is produced before any provider/client is built.
        assert!(pinned_test_response(false).is_none());
        let response = pinned_test_response(true).expect("pinned answer");
        assert!(!response.success);
        assert_eq!(response.provider, "disabled");
        assert!(response.message.contains("no connection attempted"));
    }

    #[test]
    fn provider_init_error_is_a_sanitized_structured_error() {
        // Issue #1609: provider HTTP client construction runs on the request
        // path and must surface a structured error, never a panic or a raw
        // reqwest message that could carry URLs/credentials.
        let error = oxo_flow_ai::error::AiError::Config {
            message: "failed to initialize the AI HTTP client with timeouts \
                      (TLS/transport initialization failed)"
                .into(),
        };
        let (status, body) = provider_init_error(&error);
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body.0.code, "AI_PROVIDER_INIT_FAILED");
        let detail = body.0.detail.unwrap_or_default();
        assert!(!detail.contains("http"), "{detail}");
        assert!(!detail.contains("sk-"), "{detail}");
        assert!(body.0.suggestion.is_some());
    }

    /// Audit batch C (R5): both config writers normalize the body through
    /// the same helper — absent provider → `disabled`, provider lowercased,
    /// every other field an empty string.
    #[test]
    fn ai_config_fields_normalizes_both_tiers_identically() {
        let absent = ai_config_fields(None, None, None, None);
        assert_eq!(absent.provider, "disabled");
        assert_eq!(absent.api_url, "");
        assert_eq!(absent.model, "");
        assert_eq!(absent.api_key, "");

        let present = ai_config_fields(
            Some("  Ollama "),
            Some("http://localhost:11434"),
            Some("qwen3"),
            Some("secret"),
        );
        assert_eq!(present.provider, "ollama");
        assert_eq!(present.api_url, "http://localhost:11434");
        assert_eq!(present.model, "qwen3");
        assert_eq!(present.api_key, "secret");
    }

    /// The persisted-but-not-activated answer is one contract: 500,
    /// `AI_RECONFIGURE_FAILED`, and an actionable message.
    #[test]
    fn reconfigure_failure_has_one_documented_shape() {
        let (status, axum::Json(error)) = ai_reconfigure_failed_error();
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(error.code, "AI_RECONFIGURE_FAILED");
        assert!(error.message.contains("could not be activated"));
        assert!(
            error.message.contains("restart the server"),
            "the message must name the remedy: {}",
            error.message
        );
    }

    #[test]
    fn runtime_config_omits_blank_overrides() {
        assert_eq!(runtime_optional("  "), None);
        assert_eq!(runtime_optional(" gpt-5 "), Some("gpt-5".to_string()));
        assert_eq!(runtime_api_key(None), None);
        assert_eq!(runtime_api_key(Some("  ")), None);
        assert_eq!(
            runtime_api_key(Some(" sk-stored ")),
            Some("sk-stored".to_string())
        );
    }
}
