//! HTTP handlers for Chat domain — SSE streaming conversational AI.
//!
//! Thin adapters: parse HTTP request → call service → stream SSE response.

use crate::extract::ApiJson;
use axum::Extension;
use axum::Json;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use std::convert::Infallible;

use super::intent::{ChatMode, classify_message};
use super::service;
use super::types::*;
use crate::domains::ai::handlers::provider_init_error;
use crate::domains::auth::current_user::{CurrentUser, resolve};
use crate::domains::workflow::handlers::{ApiError, ai_not_configured_error, err, error_event};

/// SSE keep-alive cadence: a comment frame every 15 s keeps proxies from
/// reaping a stream that looks idle between long provider rounds.
const SSE_KEEPALIVE_SECS: u64 = 15;

/// Advertised client inactivity budget. Three missed keep-alives mean the
/// connection is silently dead (the 14-minute "planning forever" case in
/// issue #1040 B1); the browser aborts the stream and offers a retry.
const SSE_CLIENT_IDLE_TIMEOUT_SECS: u64 = 3 * SSE_KEEPALIVE_SECS;

type ApiResult<T> = Result<Json<T>, (StatusCode, Json<ApiError>)>;

/// The viewer gate's remediation text — one definition so the SSE and JSON
/// chat routes answer the same 403 body.
const CHAT_VIEWER_MESSAGE: &str =
    "Viewer role is read-only — the user role (or admin) is required to send chat messages";

/// Acting user + request identity shared by `POST /api/chat/send` (SSE) and
/// `POST /api/chat/send/json`. The empty-message verdict is returned rather
/// than enforced here because the two transports report it differently: the
/// SSE route emits an `error` event (HTTP 200), the JSON route answers HTTP
/// 400. Everything else — role gate, session id minting, trimming — is one
/// implementation, so the routes cannot drift.
struct PreparedChat {
    user: CurrentUser,
    session_id: String,
    empty_message: bool,
}

fn prepare_chat(
    authenticated: Option<&Extension<CurrentUser>>,
    req: &ChatRequest,
) -> Result<PreparedChat, (StatusCode, Json<ApiError>)> {
    let user = resolve(authenticated);
    crate::domains::auth::current_user::require_role_outside_personal(
        &user,
        "user",
        CHAT_VIEWER_MESSAGE,
    )?;
    Ok(PreparedChat {
        user,
        session_id: req
            .session_id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
        // Boundary check before any I/O: an empty message must fail cheaply
        // instead of writing junk history rows and paying for a hallucinated
        // pipeline.
        empty_message: req.message.trim().is_empty(),
    })
}

/// The terminal SSE `done` payload every chat error path emits. The
/// documented `{session_id, mode}` shape is identical across the empty-
/// message, unconfigured-provider, and chat-failure branches; the success
/// branches extend it with their own fields.
fn chat_done_event(session_id: &str, mode: ChatMode) -> Event {
    Event::default().event("done").data(
        serde_json::json!({
            "session_id": session_id,
            "mode": mode.as_str(),
        })
        .to_string(),
    )
}

/// Server-side chat persistence (issue #81): upsert the session row and
/// append the user's message. Best-effort — chat works without a DB.
async fn persist_user_message(user: &CurrentUser, session_id: &str, message: &str) {
    let title: String = message.chars().take(60).collect();
    if let Some(backend) = crate::infra::db::global_backend()
        && let Err(error) = backend
            .save_chat_user_message(session_id, &user.id, &title, message)
            .await
    {
        tracing::warn!(
            session_id,
            user_id = %user.id,
            error = %error,
            "user chat message could not be persisted"
        );
    }
}

/// Append the assistant's final answer to the session.
async fn persist_assistant_message(user: &CurrentUser, session_id: &str, content: &str) {
    if let Some(backend) = crate::infra::db::global_backend()
        && let Err(error) = backend
            .save_chat_assistant_message(session_id, &user.id, content)
            .await
    {
        tracing::warn!(
            session_id,
            user_id = %user.id,
            error = %error,
            "assistant chat message could not be persisted"
        );
    }
}

#[utoipa::path(
    post,
    path = "/api/chat/send",
    tag = "chat",
    request_body = ChatRequest,
    responses(
        (status = 200, description = "Success", content_type = "text/event-stream"),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/chat/send — SSE streaming chat endpoint.
///
/// Runs the REAL agent loop (oxo-flow-ai Orchestrator with the web tool
/// registry) and forwards its events as typed SSE:
/// `status` → `tool_call` → `tool_result` → `text` → `action` → `done` | `error`.
pub async fn chat_send(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<ChatRequest>,
) -> Result<
    Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>>,
    (StatusCode, Json<ApiError>),
> {
    let prepared = prepare_chat(authenticated.as_ref(), &req)?;
    let user = prepared.user;
    let session_id = prepared.session_id;
    let empty_message = prepared.empty_message;
    let message = req.message.clone();
    let context = req.context.clone();

    // Route before spending anything (issue #1040 P2-4): conversational
    // turns answer with one text completion; pipeline turns run the agent.
    let mode = classify_message(&message, context.as_ref(), req.run_id.is_some());

    // Server-side persistence (issue #81): the session + user message are
    // recorded up front; the assistant's answer is appended on completion.
    if !empty_message {
        persist_user_message(&user, &session_id, &message).await;
    }

    // Chat runs on the acting user's own AI provider (isolation fix). The
    // usability check is on the RESOLVED provider — the caller's own key
    // counts even when the shared runtime is unconfigured, and a disabled
    // instance still reports AI_NOT_CONFIGURED.
    let provider = if empty_message {
        crate::ai_provider::AiProvider::Noop
    } else {
        crate::ai_provider::provider_for(&user.id)
            .await
            .map_err(|error| provider_init_error(&error))?
    };

    let stream = async_stream::stream! {
        if empty_message {
            yield Ok::<_, Infallible>(error_event(&err(
                axum::http::StatusCode::BAD_REQUEST,
                "EMPTY_MESSAGE",
                "Message must not be empty".into(),
            ).1));
            // The terminal payload keeps the documented `{session_id, mode}`
            // shape on error paths too (review wave 2 LOW-2): a client that
            // reads `mode` from `done` must not get `undefined` here.
            yield Ok::<_, Infallible>(chat_done_event(&session_id, mode));
            return;
        }

        if !provider.is_usable() {
            yield Ok::<_, Infallible>(error_event(&crate::domains::workflow::handlers::ai_not_configured_error()));
            yield Ok::<_, Infallible>(chat_done_event(&session_id, mode));
            return;
        }

        // Stream contract for the browser: the cadence of keep-alive frames
        // and the inactivity budget it should enforce. Sent before the first
        // provider call so a dead connection is detected even when the
        // generation itself is slow (8–14 minute runs are normal).
        yield Ok::<_, Infallible>(Event::default()
            .event("ready")
            .data(serde_json::json!({
                "keepalive_secs": SSE_KEEPALIVE_SECS,
                "idle_timeout_secs": SSE_CLIENT_IDLE_TIMEOUT_SECS,
                // Classification is deterministic and known before the
                // first provider call, so the client can pick its renderer
                // (text vs pipeline cards) up front.
                "mode": mode.as_str(),
            }).to_string()));

        // Conversational intent (issue #1040 P2-4): one plain-text
        // completion, no agent loop, no pipeline. The reply travels as a
        // `text` event and is repeated in the terminal `done` payload so
        // non-streaming consumers still receive it. `ChatError`'s Display is
        // already sanitized (provider + attribution category) so the `error`
        // event never carries the raw provider URL or upstream body.
        if mode == ChatMode::Chat {
            match service::run_chat_reply(&provider, &message).await {
                Ok(reply) => {
                    yield Ok::<_, Infallible>(Event::default()
                        .event("text")
                        .data(serde_json::json!({"chunk": reply}).to_string()));
                    persist_assistant_message(&user, &session_id, &reply).await;
                    yield Ok::<_, Infallible>(Event::default()
                        .event("done")
                        .data(serde_json::json!({
                            "session_id": session_id,
                            "mode": mode.as_str(),
                            "message": reply,
                        }).to_string()));
                }
                Err(error) => {
                    yield Ok::<_, Infallible>(error_event(&err(
                        axum::http::StatusCode::BAD_REQUEST,
                        "CHAT_ERROR",
                        error.to_string(),
                    ).1));
                    yield Ok::<_, Infallible>(chat_done_event(&session_id, mode));
                }
            }
            return;
        }

        let run = service::spawn_chat_agent(
            message,
            session_id.clone(),
            context,
            req.run_id,
            user.id.clone(),
            user.is_admin(),
            provider,
        );

        let mut events = run.events;
        while let Some(event) = events.recv().await {
            match event {
                service::ChatStreamEvent::Agent(oxo_flow_ai::agent::events::AgentEvent::Status(msg)) => {
                    yield Ok::<_, Infallible>(Event::default()
                        .event("status")
                        .data(serde_json::json!({"message": msg}).to_string()));
                }
                service::ChatStreamEvent::Agent(oxo_flow_ai::agent::events::AgentEvent::Progress(progress)) => {
                    yield Ok::<_, Infallible>(Event::default()
                        .event("progress")
                        .data(serde_json::json!({
                            "round": progress.round,
                            "max_rounds": progress.max_rounds,
                            "step": progress.step,
                            "tool": progress.tool,
                            "elapsed_ms": progress.elapsed_ms,
                            "prompt_tokens": progress.prompt_tokens,
                            "completion_tokens": progress.completion_tokens,
                        }).to_string()));
                }
                service::ChatStreamEvent::Agent(oxo_flow_ai::agent::events::AgentEvent::ToolCall { name, args }) => {
                    yield Ok::<_, Infallible>(Event::default()
                        .event("tool_call")
                        .data(serde_json::json!({"name": name, "args": args}).to_string()));
                }
                service::ChatStreamEvent::Agent(oxo_flow_ai::agent::events::AgentEvent::ToolResult { name, summary }) => {
                    yield Ok::<_, Infallible>(Event::default()
                        .event("tool_result")
                        .data(serde_json::json!({"name": name, "summary": summary}).to_string()));
                }
                service::ChatStreamEvent::Agent(oxo_flow_ai::agent::events::AgentEvent::Text(text)) => {
                    yield Ok::<_, Infallible>(Event::default()
                        .event("text")
                        .data(serde_json::json!({"chunk": text}).to_string()));
                }
                service::ChatStreamEvent::Agent(other) => {
                    yield Ok::<_, Infallible>(Event::default()
                        .event("status")
                        .data(serde_json::json!({"message": format!("{other:?}")}).to_string()));
                }
                service::ChatStreamEvent::Outcome(boxed) => {
                    let outcome = match *boxed {
                        Ok(o) => o,
                        Err(e) => {
                            yield Ok::<_, Infallible>(Event::default()
                                .event("error")
                                .data(serde_json::json!({
                                    "code": "CHAT_ERROR",
                                    "message": e
                                }).to_string()));
                            continue;
                        }
                    };
                    if let Some(toml) = outcome.content.as_deref() {
                        let validation = crate::domains::workflow::service::validate_pipeline(toml, None)
                            .map(|v| serde_json::json!({
                                "valid": v.valid,
                                "errors": v.errors.iter().map(|e| serde_json::json!({
                                    "code": e.code, "message": e.message, "suggestion": e.suggestion
                                })).collect::<Vec<_>>()
                            }))
                            .unwrap_or(serde_json::json!({"valid": false, "errors": []}));
                        yield Ok::<_, Infallible>(Event::default()
                            .event("action")
                            .data(serde_json::json!({
                                "action_type": "pipeline_ready",
                                "data": {
                                    "toml_content": toml,
                                    "validation": validation,
                                }
                            }).to_string()));
                    }
                    yield Ok::<_, Infallible>(Event::default()
                        .event("done")
                        .data(serde_json::json!({
                            "session_id": session_id,
                            "mode": mode.as_str(),
                            "rounds": outcome.rounds,
                            "prompt_tokens": outcome.session.total_usage.prompt_tokens,
                            "completion_tokens": outcome.session.total_usage.completion_tokens,
                        }).to_string()));
                    if let Some(content) = outcome.content.as_deref() {
                        persist_assistant_message(&user, &session_id, content).await;
                    }
                }
            }
        }
    };

    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(std::time::Duration::from_secs(SSE_KEEPALIVE_SECS))
            .text("ping"),
    ))
}

#[utoipa::path(
    post,
    path = "/api/chat/send/json",
    tag = "chat",
    request_body = ChatRequest,
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
        (status = 504, description = "AI generation exceeded OXO_FLOW_AI_TIMEOUT_SECS", body = ApiError),
    )
)]
/// POST /api/chat/send/json — non-streaming JSON response.
///
/// The whole generation (all tool and validation rounds) is bounded by
/// `OXO_FLOW_AI_TIMEOUT_SECS`; expiry answers `504 AI_TIMEOUT` instead of
/// letting a reverse proxy kill the connection with no structured answer
/// (issue #1040 P3-5).
pub async fn chat_send_json(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<ChatRequest>,
) -> ApiResult<serde_json::Value> {
    // Shared role gate + session-id minting with the SSE route; the JSON
    // transport reports an empty message as HTTP 400 (SSE emits an event).
    let prepared = prepare_chat(authenticated.as_ref(), &req)?;
    if prepared.empty_message {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "EMPTY_MESSAGE",
            "Message must not be empty".into(),
        ));
    }
    let user = prepared.user;
    let session_id = prepared.session_id;

    let templates = crate::domains::workflow::handlers::top_template_names().await;

    persist_user_message(&user, &session_id, &req.message).await;

    // Chat runs on the acting user's own AI provider (isolation fix).
    // Usability is judged on the RESOLVED provider: the caller's own key
    // counts even when the shared runtime is unconfigured, and a disabled
    // instance still reports AI_NOT_CONFIGURED.
    let provider = crate::ai_provider::provider_for(&user.id)
        .await
        .map_err(|error| provider_init_error(&error))?;
    if !provider.is_usable() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(ai_not_configured_error()),
        ));
    }

    let invocation = service::ChatInvocation {
        run_id: req.run_id.as_deref(),
        user_id: &user.id,
        is_admin: user.is_admin(),
    };
    let budget = crate::domains::ai::timeout::json_route_timeout();
    let started = std::time::Instant::now();
    let generated = match crate::domains::ai::timeout::with_budget(
        budget,
        service::process_chat(
            &req.message,
            req.context.as_ref(),
            &templates,
            &provider,
            &invocation,
        ),
    )
    .await
    {
        Some(result) => result,
        None => {
            // The dropped orchestrator future never reaches its own
            // archive: persist the timeout failure here so the documented
            // "every agent-loop run is archived" contract holds on the 504
            // path (review wave 3 LOW-3).
            service::archive_route_timeout(&provider, budget);
            tracing::warn!(
                endpoint = "/api/chat/send/json",
                budget_secs = budget.as_secs(),
                "AI JSON route exceeded its total timeout budget"
            );
            return Err(crate::domains::ai::timeout::timeout_response(budget));
        }
    };
    match generated {
        Ok((text, data)) => {
            persist_assistant_message(&user, &session_id, &text).await;
            Ok(Json(data))
        }
        // The provider client's own timeout can fire before the route timer
        // (same knob, equal deadlines): classify it into the DOCUMENTED
        // answer instead of a generic chat error (review wave 2 HIGH-1).
        Err(service::ChatError::TimedOut) => {
            tracing::warn!(
                endpoint = "/api/chat/send/json",
                budget_secs = budget.as_secs(),
                "AI provider request timed out inside the route budget"
            );
            Err(crate::domains::ai::timeout::timeout_response(budget))
        }
        Err(service::ChatError::Failed(message)) => {
            // A spent route budget takes precedence over whichever error the
            // LAST fallback candidate produced: the 504 describes the stall
            // the client should retry, not the tail of the fallback chain
            // (review wave 2 HIGH-1).
            if started.elapsed() >= budget {
                tracing::warn!(
                    endpoint = "/api/chat/send/json",
                    budget_secs = budget.as_secs(),
                    "AI JSON route spent its total budget before answering"
                );
                return Err(crate::domains::ai::timeout::timeout_response(budget));
            }
            Err(err(StatusCode::BAD_REQUEST, "CHAT_ERROR", message))
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/chat/sessions",
    tag = "chat",
    responses(
        (status = 200, description = "Success", body = Vec<ChatSession>),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// GET /api/chat/sessions — list the acting user's chat sessions
/// (issue #81: server-side persistence + per-user scoping).
pub async fn list_sessions(
    authenticated: Option<Extension<CurrentUser>>,
) -> ApiResult<Vec<ChatSession>> {
    let user = resolve(authenticated.as_ref());
    let sessions = if let Some(backend) = crate::infra::db::global_backend() {
        let rows = match backend.list_chat_sessions(&user.id, 20).await {
            Ok(rows) => rows,
            Err(error) => {
                // The documented contract is a best-effort 200 `[]`, but a
                // failed read must not vanish without a trace: the operator
                // sees empty history in the UI and needs the log line to
                // know storage failed (issue #1784; same class as the chat
                // write path's WARN).
                tracing::warn!(
                    user_id = %user.id,
                    error = %error,
                    "listing chat sessions failed; returning an empty list"
                );
                vec![]
            }
        };
        rows.into_iter()
            .map(|r| ChatSession {
                id: r.id,
                title: r.title,
                created_at: r.created_at,
                updated_at: r.updated_at,
            })
            .collect()
    } else {
        vec![]
    };
    Ok(Json(sessions))
}

/// Audit batch C (R10): both chat transports prepare the request through
/// `prepare_chat`, so session-id minting and the empty-message verdict are
/// identical; only the transport-specific reporting differs.
#[cfg(test)]
mod prepare_chat_tests {
    use super::*;

    fn request(session_id: Option<&str>, message: &str) -> ChatRequest {
        ChatRequest {
            session_id: session_id.map(str::to_string),
            message: message.to_string(),
            context: None,
            run_id: None,
        }
    }

    #[test]
    fn prepare_chat_shares_session_minting_and_empty_detection() {
        // Personal mode (no roles): the viewer gate passes. `ApiError` has
        // no Debug impl (it is a wire type), so match instead of `expect`.
        let minted = match prepare_chat(None, &request(None, "  \n ")) {
            Ok(prepared) => prepared,
            Err((status, body)) => {
                panic!("personal mode must pass, got {status}: {}", body.0.message)
            }
        };
        assert!(minted.empty_message, "whitespace-only is empty");
        assert_eq!(minted.user.id, "default");
        assert!(
            uuid::Uuid::parse_str(&minted.session_id).is_ok(),
            "a missing session id is minted as a UUID: {}",
            minted.session_id
        );

        let supplied = match prepare_chat(None, &request(Some("session-1"), "hello")) {
            Ok(prepared) => prepared,
            Err((status, body)) => {
                panic!("personal mode must pass, got {status}: {}", body.0.message)
            }
        };
        assert!(!supplied.empty_message);
        assert_eq!(supplied.session_id, "session-1");
    }
}
