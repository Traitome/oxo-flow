//! AI provider abstraction — multi-backend chat + tool calling.
//!
//! Supports: Claude (Anthropic), OpenAI-compatible (DeepSeek, Groq, Azure, etc.),
//! Ollama (local), and a Noop fallback.
//!
//! # Tool calling
//!
//! All backends expose `chat_with_tools()` which accepts `[Message]` and
//! `[ToolDef]`, returning `AiResponse` with optional `tool_calls`.

use crate::config::{is_valid_temperature, trimmed_non_empty};
use crate::error::AiError;
use crate::types::{
    AiResponse, Message, MessageRole, ToolCall, ToolDef, Usage, tool_calls_to_openai,
    truncate_utf8_from_start,
};
use serde::{Deserialize, Serialize};

// ── Provider kind ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProviderKind {
    #[default]
    DeepSeek,
    Claude,
    OpenAi,
    /// OpenAI Responses API (`POST /v1/responses`) — a distinct wire
    /// protocol from the Chat Completions API the `OpenAi` kind speaks
    /// (issue #1888).
    #[serde(rename = "openai-responses")]
    OpenAiResponses,
    Ollama,
}

impl ProviderKind {
    /// Canonical lower-case name (the spelling `OXO_FLOW_AI_PROVIDER` and
    /// the saved config file carry).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::OpenAi => "openai",
            Self::OpenAiResponses => "openai-responses",
            Self::DeepSeek => "deepseek",
            Self::Ollama => "ollama",
        }
    }

    /// The environment variable that carries this provider's credential
    /// (Ollama is keyless; `OLLAMA_HOST` is its opt-in endpoint signal).
    /// Single source for degraded-mode suggestions — reusing the same names
    /// the credential chain reads keeps diagnostics from drifting.
    pub fn credential_env_hint(self) -> &'static str {
        match self {
            Self::Claude => "ANTHROPIC_AUTH_TOKEN",
            Self::OpenAi | Self::OpenAiResponses => "OPENAI_API_KEY",
            Self::DeepSeek => "DEEPSEEK_API_KEY",
            Self::Ollama => "OLLAMA_HOST",
        }
    }
}

impl std::fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for ProviderKind {
    type Err = AiError;
    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "claude" => Ok(Self::Claude),
            "openai" | "open-ai" => Ok(Self::OpenAi),
            "openai-responses" => Ok(Self::OpenAiResponses),
            "deepseek" => Ok(Self::DeepSeek),
            "ollama" => Ok(Self::Ollama),
            _ => Err(AiError::Config {
                message: format!(
                    "Unknown AI provider '{s}'. Use 'claude', 'openai', 'openai-responses', \
                     'deepseek', or 'ollama'"
                ),
            }),
        }
    }
}

// ── Provider defaults ──────────────────────────────────────────────────────

const CLAUDE_DEFAULT_MODEL: &str = "claude-sonnet-4-20250514";
const CLAUDE_API_URL: &str = "https://api.anthropic.com/v1/messages";
const OPENAI_DEFAULT_MODEL: &str = "gpt-4o";
const OPENAI_API_URL: &str = "https://api.openai.com/v1/chat/completions";
/// OpenAI Responses API endpoint (default model: [`OPENAI_DEFAULT_MODEL`]).
const OPENAI_RESPONSES_API_URL: &str = "https://api.openai.com/v1/responses";
const DEEPSEEK_DEFAULT_MODEL: &str = "deepseek-v4-pro";
const DEEPSEEK_API_URL: &str = "https://api.deepseek.com/v1/chat/completions";
const OLLAMA_DEFAULT_MODEL: &str = "llama3";
/// Default local daemon endpoint; overridden by an explicit OXO_FLOW_AI_API_URL
/// or by OLLAMA_HOST when it is set (the standard Ollama endpoint variable).
const OLLAMA_API_URL: &str = "http://localhost:11434/api/chat";

/// Connect timeout for every provider HTTP client.
const PROVIDER_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Sanitized text for a provider HTTP client that cannot be built with
/// timeouts. Constant so reqwest's builder error (which may name a proxy/TLS
/// path or host) never reaches a caller or HTTP response (issue #1609).
const PROVIDER_CLIENT_INIT_ERROR: &str =
    "failed to initialize the AI HTTP client with timeouts (TLS/transport initialization failed)";

/// Shared HTTP client for all provider backends. Without explicit timeouts a
/// hung endpoint would block the agent loop indefinitely; the request timeout
/// (default 300s, `OXO_FLOW_AI_TIMEOUT_SECS`) must also cover slow long-form
/// completions — a single thinking round routinely runs past two minutes (a
/// measured GLM round on a thinking backend took 145s), and a mid-body
/// timeout surfaces as a confusing "error decoding response body". The 10s
/// connect timeout still fails fast on dead endpoints, so the longer wall
/// only binds while a server is actively generating.
///
/// Returns a sanitized [`AiError::Config`] when both build attempts fail.
/// Construction runs on the web request path (per-user providers and runtime
/// reconfiguration), so a TLS/client initialization failure must surface as
/// an error instead of panicking the handler/task (issue #1609).
fn provider_http_client() -> Result<reqwest::Client, AiError> {
    let request_timeout = std::time::Duration::from_secs(request_timeout_secs());
    provider_http_client_with(|| {
        reqwest::Client::builder()
            .connect_timeout(PROVIDER_CONNECT_TIMEOUT)
            .timeout(request_timeout)
            // Never follow a redirect (issue #1779): a public endpoint
            // answering 3xx must not turn a provider POST into a same-origin
            // probe of an internal/loopback target. Mirrors the fetch_url
            // client (`fetch_client`), which screens redirects manually.
            .redirect(reqwest::redirect::Policy::none())
            .build()
    })
}

/// Core of [`provider_http_client`]: build with the timeout-bearing closure
/// and retry once on failure. Both attempts keep the timeouts (M-13: the old
/// fallback installed `reqwest::Client::default()`, which has NO timeout,
/// voiding the "a hung endpoint must not stall the agent loop forever"
/// guarantee). A second failure returns a sanitized error rather than
/// panicking.
///
/// The closure is the test seam: unit tests inject a factory that fails both
/// attempts and prove the error path (issue #1609).
fn provider_http_client_with<E: std::fmt::Display>(
    mut build: impl FnMut() -> Result<reqwest::Client, E>,
) -> Result<reqwest::Client, AiError> {
    match build() {
        Ok(client) => Ok(client),
        Err(first_error) => {
            tracing::error!(
                "failed to build the AI HTTP client with timeouts ({first_error}); retrying with a fresh timeout-bearing client"
            );
            build().map_err(|retry_error| {
                tracing::error!(
                    "failed to build the AI HTTP client on retry ({retry_error}); returning an error instead of installing a timeout-less client"
                );
                AiError::Config {
                    message: PROVIDER_CLIENT_INIT_ERROR.to_string(),
                }
            })
        }
    }
}

/// Per-provider-request timeout from `OXO_FLOW_AI_TIMEOUT_SECS` (default
/// 300 s). Web surfaces ALSO use it as the total budget for the non-streaming
/// AI JSON routes (issue #1040 P3-5), so a multi-round generation cannot
/// outlive the documented knob while a reverse proxy is holding the
/// connection.
pub fn request_timeout_secs() -> u64 {
    parse_timeout_secs(std::env::var("OXO_FLOW_AI_TIMEOUT_SECS").ok().as_deref())
}

fn parse_timeout_secs(value: Option<&str>) -> u64 {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|n| *n > 0)
        .unwrap_or(300)
}

// ── Transport retry ────────────────────────────────────────────────────────

/// Backoff between transient-transport retries: one after 2s, one after 5s.
/// The benchmark's dominant flake class is a single dropped request out of
/// a healthy session, so two quick retries absorb it without turning a
/// genuinely dead endpoint into a minute of hanging.
const TRANSPORT_BACKOFFS: &[std::time::Duration] = &[
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(5),
];

/// Whether a [`reqwest::Error`] is a transient transport failure worth
/// retrying: connection setup/reset, mid-transfer failures ("error sending
/// request" was the observed benchmark flake), and response-body read/decode
/// errors (`is_body` / `is_decode` — reqwest wraps a truncated or reset body
/// read as `is_decode`, e.g. a non-2xx body read via `response.text()`).
///
/// A 2xx body failure never reaches this predicate: [`send_with_retry`]
/// intercepts it as `SuccessBodyDecode` before retry classification, because
/// a 2xx response proves the provider may already have generated and billed a
/// completion; replaying identical request bytes would pay twice (issue
/// #1607). Non-2xx body read/decode failures stay retryable here.
///
/// Timeouts are deliberately excluded — the request timeout has its own
/// documented knob (`OXO_FLOW_AI_TIMEOUT_SECS`), and a retry would
/// deterministically re-timeout against the same slow completion.
fn is_transient_transport_error(e: &reqwest::Error) -> bool {
    !e.is_timeout() && (e.is_connect() || e.is_request() || e.is_body() || e.is_decode())
}

/// Upstream statuses worth replaying when the response body is empty:
/// the reverse-proxy outage signature (an observed 502 with a zero-byte
/// body carries nothing the caller could classify). A body that does
/// parse keeps its immediate path — a 503 `model_not_found` JSON is a
/// provider decision, not a flake.
fn is_transient_http_status(status: reqwest::StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 502 | 503 | 504 | 522 | 524)
}

/// Send a request produced by `build_request` and hand the response to
/// `decode` inside the retry scope, so a transient transport failure in the
/// send half — or a transient failure before a response arrives — replays the
/// whole attempt with `backoffs` pauses between tries (see
/// [`is_transient_transport_error`]). A failure while the `decode` closure
/// reads or decodes a 2xx body is deliberately NOT replayed: the provider
/// already answered 2xx, so it may have completed and billed the request
/// (issue #1607).
///
/// The request is built FRESH on every attempt instead of being cloned:
/// `reqwest::RequestBuilder::try_clone` cannot clone a streaming body, and
/// the old clone-inside-the-loop shape made a transient failure fatal with
/// "request body is not replayable for retry" (issue #1040 B8). JSON callers
/// go through [`json_post`], which serializes the payload to bytes once, so
/// every attempt transmits the identical body.
///
/// HTTP error statuses carry provider semantics (429 back-off, auth,
/// context overflow) that the caller classifies from the returned status
/// and body, so they are *not* retried — except a transient status (see
/// [`is_transient_http_status`]) answering with an empty body, the
/// gateway-outage signature, which is replayed. When the failure stays
/// transient after every retry, [`AiError::RetryExhausted`] reports the
/// total attempt count.
async fn send_with_retry<T, Fut, F>(
    build_request: F,
    provider: &str,
    secret: Option<&str>,
    backoffs: &[std::time::Duration],
    decode: impl Fn(reqwest::Response) -> Fut,
) -> Result<(reqwest::StatusCode, reqwest::header::HeaderMap, T), AiError>
where
    Fut: std::future::Future<Output = Result<T, reqwest::Error>>,
    F: Fn() -> reqwest::RequestBuilder,
{
    enum StepFailure {
        Transport(reqwest::Error),
        /// A decode failure on a non-2xx response: the status carries
        /// provider semantics (429 back-off, auth), so the request must not
        /// be replayed — surface the status instead of masking it as a flaky
        /// parse.
        HttpErrorBody(reqwest::StatusCode, reqwest::Error),
        /// A read/decode failure on a 2xx response body: the provider
        /// already accepted and processed the request, so a non-timeout
        /// attempt may have been completed and billed. Replaying the
        /// identical request would risk paying for the same generation twice
        /// (issue #1607), so this is terminal; non-timeout failures classify
        /// as a billed `InvalidResponse`, while a body-read timeout preserves
        /// [`AiError::Timeout`] (504 `AI_TIMEOUT` semantics).
        SuccessBodyDecode(reqwest::Error),
        /// A transient HTTP status answering with an empty body: nothing
        /// for the caller to classify, characteristic of a gateway or
        /// proxy outage — replay the request.
        EmptyGatewayError(reqwest::StatusCode),
    }

    let mask = |message: String| match secret {
        Some(key) => mask_secret(&message, key),
        None => message,
    };
    // Decode failures keep the callers' familiar "response parse failed"
    // prefix; plain transport errors render as reqwest names them. A timeout
    // is called out explicitly — reqwest's Display drops the cause, leaving
    // "error sending request for url (...)" with no hint that the endpoint
    // stalled (issue #1040 B1: the chat error state must say why). A body
    // read that times out sets BOTH is_timeout() and is_decode(), so check
    // is_timeout() first to keep its message timeout-framed.
    let describe = |e: reqwest::Error| {
        if e.is_timeout() {
            format!("request timed out: {e}")
        } else if e.is_decode() {
            format!("response parse failed: {e}")
        } else {
            e.to_string()
        }
    };
    let mut attempt = 0usize;
    loop {
        let result = async {
            let response = build_request()
                .send()
                .await
                .map_err(StepFailure::Transport)?;
            let status = response.status();
            let headers = response.headers().clone();
            // Buffer the error body once so an empty body on a transient
            // status can be distinguished from a provider error payload;
            // success bodies stream straight to the decoder.
            let response = if status.is_success() {
                response
            } else {
                let body = response.text().await.map_err(StepFailure::Transport)?;
                if is_transient_http_status(status) && body.trim().is_empty() {
                    return Err(StepFailure::EmptyGatewayError(status));
                }
                // Hand the buffered body back so every caller — including
                // the streaming pass-through — sees the original payload.
                http::Response::builder()
                    .status(status)
                    .body(body)
                    .map(reqwest::Response::from)
                    .expect("rebuilding a received response cannot fail")
            };
            let decoded = decode(response).await.map_err(|e| {
                if status.is_success() {
                    // A 2xx response whose body fails to read or decode may
                    // belong to a completion the provider already generated
                    // and billed. Never retry it: retrying replays identical
                    // request bytes and can pay for the same generation twice
                    // (issue #1607). Classify it as a billed invalid response
                    // below, not as transient transport noise.
                    StepFailure::SuccessBodyDecode(e)
                } else {
                    StepFailure::HttpErrorBody(status, e)
                }
            })?;
            Ok((status, headers, decoded))
        }
        .await;
        match result {
            Ok(decoded) => return Ok(decoded),
            Err(StepFailure::Transport(e)) if !is_transient_transport_error(&e) => {
                // A timeout is its own failure class: HTTP surfaces map it
                // to the documented 504 AI_TIMEOUT, so it must not be
                // flattened into the generic provider error (review HIGH-1).
                if e.is_timeout() {
                    return Err(AiError::Timeout {
                        provider: provider.into(),
                        message: mask(describe(e)),
                    });
                }
                return Err(AiError::Provider {
                    provider: provider.into(),
                    message: mask(describe(e)),
                });
            }
            Err(StepFailure::HttpErrorBody(status, e)) => {
                // The body failed to decode (HTML gateway page, empty
                // body), but the STATUS still carries provider semantics:
                // a 429/401 must surface as RateLimited/Auth so the
                // orchestrator's Retry-After behavior engages, instead of
                // a generic parse failure that hides the real cause.
                return Err(classify_http_error_with_retry_after(
                    provider,
                    status.as_u16(),
                    &describe(e),
                    secret,
                    None,
                ));
            }
            Err(StepFailure::SuccessBodyDecode(e)) => {
                // A 2xx body that failed to read/decode is terminal. A
                // body-read timeout is flagged by reqwest as BOTH is_timeout()
                // and is_decode(); preserve the documented Timeout class
                // (504 AI_TIMEOUT / fallthrough semantics) and its timeout
                // message, while still never retrying it.
                if e.is_timeout() {
                    return Err(AiError::Timeout {
                        provider: provider.into(),
                        message: mask(describe(e)),
                    });
                }
                // A non-timeout 2xx body failure means the provider already
                // answered the request and may have generated (and charged
                // for) a completion whose response was garbled or truncated
                // in transit. InvalidResponse carries `may_have_billed() ==
                // true`, keeping this class terminal for the web fallback
                // spend guard and never replayed by this retry loop (issue
                // #1607).
                return Err(AiError::InvalidResponse {
                    message: mask(describe(e)),
                });
            }
            Err(StepFailure::EmptyGatewayError(status)) if attempt >= backoffs.len() => {
                return Err(AiError::RetryExhausted {
                    attempts: attempt as u32 + 1,
                    message: mask(format!(
                        "HTTP {status} returned an empty body on every attempt — the gateway \
                         looks persistently unhealthy; check the AI endpoint URL \
                         (ANTHROPIC_BASE_URL / OXO_FLOW_AI_API_URL) or switch model/provider \
                         (ANTHROPIC_MODEL / OXO_FLOW_AI_PROVIDER)"
                    )),
                });
            }
            Err(StepFailure::EmptyGatewayError(status)) => {
                let backoff = backoffs[attempt];
                tracing::warn!(
                    provider,
                    attempt = attempt + 1,
                    status = %status,
                    backoff_secs = backoff.as_secs(),
                    "transient gateway error (empty body) — retrying"
                );
                attempt += 1;
                tokio::time::sleep(backoff).await;
            }
            Err(StepFailure::Transport(e)) if attempt >= backoffs.len() => {
                return Err(AiError::RetryExhausted {
                    attempts: attempt as u32 + 1,
                    message: mask(describe(e)),
                });
            }
            Err(StepFailure::Transport(e)) => {
                let backoff = backoffs[attempt];
                // reqwest's Display embeds the request URL; the WARN log
                // must not carry the endpoint (issue #1777).
                tracing::warn!(
                    provider,
                    attempt = attempt + 1,
                    backoff_secs = backoff.as_secs(),
                    error = mask(e.without_url().to_string()),
                    "transient transport error — retrying"
                );
                attempt += 1;
                tokio::time::sleep(backoff).await;
            }
        }
    }
}

/// Build the per-attempt request factory consumed by [`send_with_retry`] for
/// a JSON POST.
///
/// The body is serialized to bytes ONCE, before the retry loop; every
/// attempt clones those bytes into a fresh request. This is the structural
/// guarantee behind transport replay: a body attached as a stream cannot be
/// cloned by reqwest, and the retry used to die with "request body is not
/// replayable for retry" (issue #1040 B8). The Claude/Anthropic-compatible,
/// OpenAI-compatible, and Ollama backends all build their request here so
/// the guarantee cannot drift between them.
fn json_post<'a>(
    client: &'a reqwest::Client,
    url: &'a str,
    headers: &[(&'static str, String)],
    body: &serde_json::Value,
    provider: &str,
) -> Result<impl Fn() -> reqwest::RequestBuilder + 'a, AiError> {
    let bytes = serde_json::to_vec(body).map_err(|error| AiError::Provider {
        provider: provider.into(),
        message: format!("request body serialization failed: {error}"),
    })?;
    let headers: Vec<(&'static str, String)> = headers.to_vec();
    Ok(move || {
        let mut request = client
            .post(url)
            .header("content-type", "application/json")
            .body(bytes.clone());
        for (name, value) in &headers {
            request = request.header(*name, value.as_str());
        }
        request
    })
}

/// Send a JSON POST through the OpenAI-family transport and return the
/// decoded success body: `Authorization: Bearer`, the shared replay-capable
/// [`json_post`] + [`send_with_retry`] backoff loop, and non-success
/// classification (status + `Retry-After` + masked gateway error text) into
/// [`AiError`]. Shared by the Chat Completions (`openai`/`deepseek`) and
/// Responses (`openai-responses`) backends so retry, timeout, and error
/// sanitization cannot drift between them (issue #1888).
async fn post_openai_json(
    client: &reqwest::Client,
    api_url: &str,
    api_key: &str,
    body: &serde_json::Value,
    label: &str,
) -> Result<serde_json::Value, AiError> {
    let request = json_post(
        client,
        api_url,
        &[("Authorization", format!("Bearer {api_key}"))],
        body,
        label,
    )?;
    let (status, headers, json) =
        send_with_retry(request, label, Some(api_key), TRANSPORT_BACKOFFS, |resp| {
            resp.json::<serde_json::Value>()
        })
        .await?;

    if !status.is_success() {
        let err_msg = gateway_error_message(&json);
        return Err(classify_http_error_with_retry_after(
            label,
            status.as_u16(),
            &err_msg,
            Some(api_key),
            retry_after_header(&headers),
        ));
    }

    Ok(json)
}

// ── AiProvider enum ────────────────────────────────────────────────────────

/// A configured AI provider instance. Dispatch via the convenience methods
/// [`AiProvider::chat`] and [`AiProvider::chat_with_tools`].
#[derive(Clone)]
pub enum AiProvider {
    Claude(ClaudeBackend),
    OpenAi(OpenAiBackend),
    /// OpenAI Responses API (`POST /v1/responses`) — a distinct protocol
    /// from Chat Completions, not a relabeled [`OpenAiBackend`] (issue #1888).
    OpenAiResponses(OpenAiResponsesBackend),
    DeepSeek(OpenAiBackend), // Reuses OpenAI-compatible backend
    Ollama(OllamaBackend),
    /// Offline replay provider for tests and evaluation (issue #73).
    Scripted(crate::scripted::ScriptedBackend),
    Noop,
}

impl AiProvider {
    pub fn api_url(&self) -> Option<String> {
        match self {
            Self::Claude(p) => Some(p.api_url.clone()),
            Self::OpenAi(p) | Self::DeepSeek(p) => Some(p.api_url.clone()),
            Self::OpenAiResponses(p) => Some(p.api_url.clone()),
            Self::Ollama(p) => Some(p.api_url.clone()),
            Self::Scripted(_) | Self::Noop => None,
        }
    }

    pub fn model(&self) -> Option<String> {
        match self {
            Self::Claude(p) => Some(p.model.clone()),
            Self::OpenAi(p) | Self::DeepSeek(p) => Some(p.model.clone()),
            Self::OpenAiResponses(p) => Some(p.model.clone()),
            Self::Ollama(p) => Some(p.model.clone()),
            Self::Scripted(p) => Some(p.model_name()),
            Self::Noop => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Claude(_) => "claude",
            Self::OpenAi(_) => "openai",
            Self::OpenAiResponses(_) => "openai-responses",
            Self::DeepSeek(_) => "deepseek",
            Self::Ollama(_) => "ollama",
            Self::Scripted(_) => "scripted",
            Self::Noop => "disabled",
        }
    }

    /// Whether calls on this provider can possibly succeed. `Noop` is the
    /// resolved nothing-configured state; every other variant carries the
    /// backend it needs. Surfaces gate their AI_NOT_CONFIGURED responses on
    /// this instead of pattern-matching the variant by hand.
    pub fn is_usable(&self) -> bool {
        !matches!(self, Self::Noop)
    }

    /// Whether `other` is the very same provider configuration — name,
    /// model, endpoint, AND credential. Fallback chains use this to skip a
    /// candidate that duplicates an already-attempted one; two rows that
    /// differ only by API key are NOT the same (a gateway deployment may
    /// serve the same URL/model to a user key and a server key).
    pub fn same_configuration(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Claude(a), Self::Claude(b)) => {
                a.model == b.model && a.api_url == b.api_url && a.api_key == b.api_key
            }
            (Self::OpenAi(a), Self::OpenAi(b))
            | (Self::DeepSeek(a), Self::DeepSeek(b))
            | (Self::OpenAi(a), Self::DeepSeek(b))
            | (Self::DeepSeek(a), Self::OpenAi(b)) => {
                a.model == b.model && a.api_url == b.api_url && a.api_key == b.api_key
            }
            // Responses is a distinct protocol: never dedup it against a
            // Chat Completions backend even when URL/model/key coincide.
            (Self::OpenAiResponses(a), Self::OpenAiResponses(b)) => {
                a.model == b.model && a.api_url == b.api_url && a.api_key == b.api_key
            }
            (Self::Ollama(a), Self::Ollama(b)) => a.model == b.model && a.api_url == b.api_url,
            // Scripted backends are per-test instances — never dedup them.
            _ => false,
        }
    }

    /// Apply a configured sampling temperature to the underlying backend
    /// (no-op for backends that do not take one: scripted/noop).
    pub fn with_temperature(self, temperature: Option<f64>) -> Self {
        match self {
            Self::Claude(p) => Self::Claude(p.with_temperature(temperature)),
            Self::OpenAi(p) => Self::OpenAi(p.with_temperature(temperature)),
            Self::OpenAiResponses(p) => Self::OpenAiResponses(p.with_temperature(temperature)),
            Self::DeepSeek(p) => Self::DeepSeek(p.with_temperature(temperature)),
            Self::Ollama(p) => Self::Ollama(p.with_temperature(temperature)),
            other => other,
        }
    }

    /// Apply resolved overrides to an already-built backend: the config-chain
    /// model / endpoint overrides (issue #1702) and the web platform tier's
    /// `api_key_env` / `api_url` / `model` overrides on a provider selected
    /// by environment detection or the saved config file. `None` keeps the
    /// backend's current value (the env-tier default), so an absent config
    /// key never clobbers a working environment setting. Blank/whitespace
    /// overrides are treated as absent ("empty means unset", issue #1700) so
    /// a whitespace `[ai] model` cannot leak verbatim into the request body.
    /// Ollama is keyless and ignores `api_key`.
    pub(crate) fn with_config_overrides(
        self,
        api_key: Option<String>,
        api_url: Option<String>,
        model: Option<String>,
    ) -> Result<Self, AiError> {
        let api_key = api_key.and_then(|value| trimmed_non_empty(&value));
        let api_url = api_url.and_then(|value| trimmed_non_empty(&value));
        let model = model.and_then(|value| trimmed_non_empty(&value));
        Ok(match self {
            Self::Claude(p) => {
                let temperature = p.temperature;
                Self::Claude(
                    ClaudeBackend::new(
                        api_key.unwrap_or(p.api_key),
                        model.or(Some(p.model)),
                        api_url.or(Some(p.api_url)),
                    )?
                    .with_temperature(temperature),
                )
            }
            Self::OpenAi(p) => {
                let temperature = p.temperature;
                Self::OpenAi(
                    OpenAiBackend::new_labeled(
                        api_key.unwrap_or(p.api_key),
                        model.or(Some(p.model)),
                        api_url.or(Some(p.api_url)),
                        &p.label,
                    )?
                    .with_temperature(temperature),
                )
            }
            Self::OpenAiResponses(p) => {
                let temperature = p.temperature;
                Self::OpenAiResponses(
                    OpenAiResponsesBackend::new(
                        api_key.unwrap_or(p.api_key),
                        model.or(Some(p.model)),
                        api_url.or(Some(p.api_url)),
                    )?
                    .with_temperature(temperature),
                )
            }
            Self::DeepSeek(p) => {
                let temperature = p.temperature;
                Self::DeepSeek(
                    OpenAiBackend::new_labeled(
                        api_key.unwrap_or(p.api_key),
                        model.or(Some(p.model)),
                        api_url.or(Some(p.api_url)),
                        &p.label,
                    )?
                    .with_temperature(temperature),
                )
            }
            Self::Ollama(p) => {
                let temperature = p.temperature;
                Self::Ollama(
                    OllamaBackend::new(model.or(Some(p.model)), api_url.or(Some(p.api_url)))?
                        .with_temperature(temperature),
                )
            }
            other => other,
        })
    }

    /// Sampling temperature currently configured on the backend, if any.
    /// Used by the registry to carry a persisted/default temperature into
    /// its config snapshot after the fallback resolution tier, and by
    /// surfaces/tests that verify the configured value reached the backend.
    pub fn temperature(&self) -> Option<f64> {
        match self {
            Self::Claude(p) => p.temperature,
            Self::OpenAi(p) => p.temperature,
            Self::OpenAiResponses(p) => p.temperature,
            Self::DeepSeek(p) => p.temperature,
            Self::Ollama(p) => p.temperature,
            _ => None,
        }
    }

    /// Simple chat — convenience wrapper for single-turn messaging.
    pub async fn chat(&self, system: &str, user: &str) -> Result<String, AiError> {
        let messages = vec![Message::system(system), Message::user(user)];
        let response = self.chat_with_tools(&messages, &[]).await?;
        response.content.ok_or(AiError::EmptyResponse)
    }

    /// Multi-turn chat with optional tool definitions.
    ///
    /// When `tools` is non-empty, the model may respond with `tool_calls`
    /// instead of text content. The caller should execute the requested
    /// tools and feed results back via subsequent `Message::tool(...)` messages.
    pub async fn chat_with_tools(
        &self,
        messages: &[Message],
        tools: &[ToolDef],
    ) -> Result<AiResponse, AiError> {
        match self {
            Self::Claude(p) => p.chat_with_tools(messages, tools).await,
            Self::OpenAi(p) | Self::DeepSeek(p) => p.chat_with_tools(messages, tools).await,
            Self::OpenAiResponses(p) => p.chat_with_tools(messages, tools).await,
            Self::Ollama(p) => p.chat_with_tools(messages, tools).await,
            Self::Scripted(p) => p.chat_with_tools(messages, tools).await,
            Self::Noop => Err(AiError::NotConfigured),
        }
    }

    /// Chat with automatic context-overflow recovery (issue #73): on
    /// [`AiError::ContextOverflow`] the transcript is compressed
    /// ([`compress_transcript`]) and the request retried ONCE. A second
    /// overflow surfaces a readable error instead of wasting quota.
    pub async fn chat_with_tools_overflow_safe(
        &self,
        messages: &[Message],
        tools: &[ToolDef],
    ) -> Result<AiResponse, AiError> {
        match self.chat_with_tools(messages, tools).await {
            Err(AiError::ContextOverflow { provider, message }) => {
                // The upstream body can echo the endpoint URL or prompt text;
                // the WARN keeps the category and the full message is DEBUG.
                tracing::warn!(
                    provider,
                    "context overflow — compressing transcript and retrying once"
                );
                tracing::debug!(provider, message, "context overflow detail");
                const GUIDANCE: &str = "reduce the grounding data you send: fewer \
                                        rules/skills, smaller tool results, or a \
                                        shorter workflow";
                match compress_transcript(messages) {
                    Some(compressed) => match self.chat_with_tools(&compressed, tools).await {
                        Err(AiError::ContextOverflow {
                            provider,
                            message: retry_message,
                        }) => Err(AiError::ContextOverflow {
                            provider,
                            message: format!(
                                "{retry_message} (still overflowing after transcript \
                                 compression — {GUIDANCE})"
                            ),
                        }),
                        other => other,
                    },
                    None => Err(AiError::ContextOverflow {
                        provider,
                        message: format!(
                            "{message} (the transcript has no removable turns — {GUIDANCE})"
                        ),
                    }),
                }
            }
            other => other,
        }
    }
}

/// How many non-system messages the tail keeps when compressing after a
/// context overflow.
pub const COMPRESS_KEEP_TAIL: usize = 6;

/// Compress a transcript for a context-overflow retry: keep every system
/// message and the last [`COMPRESS_KEEP_TAIL`] non-system messages, replace
/// everything dropped in between with a single marker turn.
///
/// The kept tail never begins on a tool result whose declaring assistant
/// turn was dropped: Anthropic rejects `tool_result` blocks whose
/// `tool_use_id` was never declared, so such a transcript would turn a
/// recoverable overflow into a hard 400. Dropping the unpaired results
/// (rather than pulling the cut back) also shrinks the retry request.
///
/// Returns `None` when there is nothing to drop (compression cannot help).
pub fn compress_transcript(messages: &[Message]) -> Option<Vec<Message>> {
    let non_system = messages
        .iter()
        .filter(|m| m.role != MessageRole::System)
        .collect::<Vec<_>>();
    if non_system.len() <= COMPRESS_KEEP_TAIL {
        return None;
    }
    let mut dropped = non_system.len() - COMPRESS_KEEP_TAIL;
    while dropped < non_system.len() && non_system[dropped].role == MessageRole::Tool {
        dropped += 1;
    }
    let mut out: Vec<Message> = messages
        .iter()
        .filter(|m| m.role == MessageRole::System)
        .cloned()
        .collect();
    out.push(Message::user(&format!(
        "[... {dropped} earlier turns omitted: the context window was exceeded ...]"
    )));
    out.extend(non_system[dropped..].iter().map(|m| (*m).clone()));
    Some(out)
}

/// Placeholder written over a leaked API key in provider error text.
const MASKED_KEY: &str = "sk-***";

/// Keys shorter than this are passed through unmasked: masking a 3-character
/// string would corrupt unrelated error text without protecting anything.
const MASK_MIN_KEY_LEN: usize = 8;

/// Replace every occurrence of `secret` in `text` with [`MASKED_KEY`].
///
/// Provider error bodies reflect request material — openai-compatible
/// endpoints have been observed echoing the bearer token back inside a 401
/// body — and those messages reach the terminal and the session log. The
/// masking is applied where the error text is built, so no caller can print
/// an unmasked key by forgetting to scrub it.
fn mask_secret(text: &str, secret: &str) -> String {
    if secret.len() < MASK_MIN_KEY_LEN {
        return text.to_string();
    }
    text.replace(secret, MASKED_KEY)
}

/// The `Retry-After` value of a failed response, if the endpoint sent one.
///
/// Only the delay-seconds form is read; the HTTP-date form is left as
/// `None` rather than guessed (the caller's retry policy is seconds-based).
fn retry_after_header(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|v| v.parse::<u64>().ok())
}

/// Classify a non-success HTTP status + error body into an [`AiError`].
///
/// Body matching is keyword-based: context-window markers map to
/// [`AiError::ContextOverflow`] (retrying the same transcript is
/// pointless), output-size markers to [`AiError::OutputLimit`].
/// Best-effort error text out of a non-2xx JSON body: the standard
/// `error.message` shape, then the bare-string / `message` / `detail`
/// shapes third-party gateways (new-api/one-api class, FastAPI) actually
/// answer with, then a truncated raw body — a non-standard gateway must
/// never degrade the user's only clue to "unknown error".
fn gateway_error_message(json: &serde_json::Value) -> String {
    json["error"]["message"]
        .as_str()
        .or_else(|| json["error"].as_str())
        .or_else(|| json["message"].as_str())
        .or_else(|| json["detail"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| truncate_utf8_from_start(&json.to_string(), 300).to_string())
}

pub fn classify_http_error(
    provider: &str,
    status: u16,
    body: &str,
    api_key: Option<&str>,
) -> AiError {
    classify_http_error_with_retry_after(provider, status, body, api_key, None)
}

/// [`classify_http_error`] carrying the response's `Retry-After` value (as
/// extracted by the private `retry_after_header` helper) so callers can
/// honor the endpoint's back-off instead of guessing.
pub fn classify_http_error_with_retry_after(
    provider: &str,
    status: u16,
    body: &str,
    api_key: Option<&str>,
    retry_after: Option<u64>,
) -> AiError {
    // Single masking choke point (audit L-6): every variant built from the
    // body carries masked text, so no backend has to remember to scrub —
    // the per-call-site mask_secret calls this replaced were exactly the
    // discipline the next backend forgets. `None` passes through unchanged
    // (mask_secret leaves short/empty secrets alone).
    let body = &mask_secret(body, api_key.unwrap_or(""));
    let body_lower = body.to_lowercase();
    if status == 429 {
        return AiError::RateLimited {
            provider: provider.into(),
            retry_after,
        };
    }
    if status == 401 || status == 403 {
        return AiError::Auth {
            provider: provider.into(),
            message: body.to_string(),
        };
    }
    const OVERFLOW_MARKERS: &[&str] = &[
        "context length",
        "context window",
        "maximum context",
        "context_length_exceeded",
        "input length",
        "input too long",
        "too many tokens",
        "maximum prompt",
        "prompt too long",
    ];
    const OUTPUT_MARKERS: &[&str] = &[
        "max_tokens",
        "maximum output",
        "output too long",
        "completion tokens",
    ];
    if status == 413
        || (status == 400 || status == 422)
            && OVERFLOW_MARKERS.iter().any(|m| body_lower.contains(m))
    {
        return AiError::ContextOverflow {
            provider: provider.into(),
            message: body.to_string(),
        };
    }
    if (status == 400 || status == 422) && OUTPUT_MARKERS.iter().any(|m| body_lower.contains(m)) {
        return AiError::OutputLimit {
            provider: provider.into(),
            message: body.to_string(),
        };
    }
    // Gateway/proxy statuses carrying an unreadable body: a reverse proxy (or
    // its upstream) cut the request — the observed real-world case is a
    // long-thinking model exceeding the proxy's own request timeout and the
    // gateway answering 504 with an HTML/truncated body. A bare
    // "HTTP 504: response parse failed" hides that; name the likely cause and
    // the knobs. The raw parse noise is omitted when the body is our own
    // decode-failure description rather than upstream text.
    if matches!(status, 502 | 503 | 504 | 522 | 524) {
        let detail = if body_lower.contains("response parse failed") {
            String::new()
        } else {
            format!(" Upstream body: {body}")
        };
        return AiError::Provider {
            provider: provider.into(),
            message: format!(
                "HTTP {status} from the AI gateway — the endpoint timed out or cut the \
                 response before the model finished (common with long-thinking models or a \
                 proxy request timeout). Try a faster/less-thinking model, a smaller request, \
                 or raise OXO_FLOW_AI_TIMEOUT_SECS / the proxy's own timeout.{detail}",
            ),
        };
    }
    AiError::Provider {
        provider: provider.into(),
        message: format!("HTTP {status}: {body}"),
    }
}

// ── Shared wire-format helpers (openai-compatible + ollama) ────────────────

/// Wire string for a message role — identical across the openai-compatible
/// and ollama backends.
fn role_str(role: &MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

/// One tool definition in the openai-compatible wire shape, shared verbatim
/// by the openai-compatible and ollama backends.
fn tool_def_json(t: &ToolDef) -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "function": {
            "name": t.name,
            "description": t.description,
            "parameters": t.parameters,
        }
    })
}

/// DeepSeek reports cache traffic natively: `prompt_tokens` is already the
/// full bill (hit + miss), and the split arrives as
/// `prompt_cache_hit_tokens` (native DeepSeek) or
/// `prompt_tokens_details.cached_tokens` (openai-compatible shape). Returns
/// the hit count when either field is present, so below-rate billing stays
/// honest on DeepSeek (PR #960 wired only the Anthropic counters, leaving
/// this dead on real DeepSeek traffic). Endpoints without the fields read
/// as absent.
fn cache_read_tokens_from_usage(usage: &serde_json::Value) -> Option<u64> {
    usage["prompt_cache_hit_tokens"]
        .as_u64()
        .or(usage["prompt_tokens_details"]["cached_tokens"].as_u64())
}

// ── Claude backend ─────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct ClaudeBackend {
    pub client: reqwest::Client,
    pub api_key: String,
    pub model: String,
    pub api_url: String,
    /// Sampling temperature sent as the request's `temperature` field;
    /// `None` omits the field and lets the endpoint apply its default.
    pub temperature: Option<f64>,
}

impl ClaudeBackend {
    pub fn new(
        api_key: String,
        model: Option<String>,
        api_url: Option<String>,
    ) -> Result<Self, AiError> {
        Ok(Self {
            client: provider_http_client()?,
            api_key,
            model: model.unwrap_or_else(|| CLAUDE_DEFAULT_MODEL.to_string()),
            api_url: crate::endpoint::normalize_claude_url(
                &api_url.unwrap_or_else(|| CLAUDE_API_URL.to_string()),
            ),
            temperature: None,
        })
    }

    /// Set the sampling temperature for every request from this backend.
    /// Non-finite and out-of-range values are ignored (the backend keeps no
    /// temperature) so a hand-built value cannot reach the wire as `null`
    /// or an invalid number.
    pub fn with_temperature(mut self, temperature: Option<f64>) -> Self {
        self.temperature = temperature.filter(|value| is_valid_temperature(*value));
        self
    }

    /// Build the Anthropic `/v1/messages` body (extracted so the request
    /// shape — including `temperature` — is unit-testable without network).
    fn build_body(&self, messages: &[Message], tools: &[ToolDef]) -> serde_json::Value {
        self.build_body_with_budget(
            messages,
            tools,
            max_tokens_from_env(),
            context_tokens_from_env(),
        )
    }

    /// Testable core of [`ClaudeBackend::build_body`]: the same request body
    /// against an explicit output budget and context window, so the clamp
    /// contract is provable without reading the process environment.
    fn build_body_with_budget(
        &self,
        messages: &[Message],
        tools: &[ToolDef],
        max_tokens: u32,
        context_limit: Option<u32>,
    ) -> serde_json::Value {
        let (system, anthropic_msgs) = to_anthropic_messages(messages);

        let mut body = serde_json::json!({
            "model": self.model,
            "system": system,
            "messages": anthropic_msgs,
        });

        if let Some(temperature) = self.temperature {
            body["temperature"] = serde_json::json!(temperature);
        }

        // Add tools in Anthropic format if provided
        if !tools.is_empty() {
            let anthropic_tools: Vec<serde_json::Value> = tools
                .iter()
                .map(|t| {
                    serde_json::json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    })
                })
                .collect();
            body["tools"] = serde_json::json!(anthropic_tools);
        }

        // Adaptive output budget, LAST so the estimate covers everything
        // actually sent (system, transcript, tool schemas): a fixed
        // `max_tokens` pushed input + output past a third-party model's
        // window (99073 input + 32000 requested > 131072) and the request
        // died with HTTP 400 before the overflow-recovery path could help.
        body["max_tokens"] = serde_json::json!(clamp_max_tokens(
            max_tokens,
            estimate_request_tokens(&body),
            context_limit,
        ));

        body
    }

    async fn chat_with_tools(
        &self,
        messages: &[Message],
        tools: &[ToolDef],
    ) -> Result<AiResponse, AiError> {
        let body = self.build_body(messages, tools);

        // Both credential headers: the official API reads x-api-key, while
        // many Anthropic-compatible gateways (Bearer-only deployments) read
        // Authorization — sending both is what Claude Code itself does.
        let request = json_post(
            &self.client,
            &self.api_url,
            &[
                ("x-api-key", self.api_key.clone()),
                ("Authorization", format!("Bearer {}", self.api_key)),
                ("anthropic-version", "2023-06-01".to_string()),
            ],
            &body,
            "claude",
        )?;
        let (status, headers, json) = send_with_retry(
            request,
            "claude",
            Some(&self.api_key),
            TRANSPORT_BACKOFFS,
            |resp| resp.json::<serde_json::Value>(),
        )
        .await?;
        let retry_after = retry_after_header(&headers);

        if !status.is_success() {
            let err_msg = gateway_error_message(&json);
            return Err(classify_http_error_with_retry_after(
                "claude",
                status.as_u16(),
                &err_msg,
                Some(&self.api_key),
                retry_after,
            ));
        }

        parse_claude_response(&json)
    }
}

/// Append a block to the last message when it already has `role` and its
/// content is a block array; otherwise start a new array-content message.
///
/// Anthropic requires every `tool_result` block to lead the user turn
/// (immediately after the assistant's `tool_use` blocks), so a `tool_result`
/// merges after existing `tool_result` blocks and before any text block, and
/// promoting a plain-string user message puts the `tool_result` first
/// (issue #1735).
fn append_block_to_last_or_push(
    anthropic_msgs: &mut Vec<serde_json::Value>,
    role: &str,
    block: serde_json::Value,
) {
    let is_tool_result = block["type"] == "tool_result";
    if let Some(last) = anthropic_msgs.last_mut()
        && last["role"] == role
    {
        match last["content"].as_array_mut() {
            Some(blocks) => {
                if is_tool_result {
                    let insert_at = blocks
                        .iter()
                        .position(|b| b["type"] != "tool_result")
                        .unwrap_or(blocks.len());
                    blocks.insert(insert_at, block);
                } else {
                    blocks.push(block);
                }
                return;
            }
            None => {
                // A plain string-content message of the same role: promote it
                // to a text block so the blocks can share one turn.
                let text = last["content"].as_str().unwrap_or("").to_string();
                let has_text = !text.trim().is_empty();
                let text_block = serde_json::json!({"type": "text", "text": text});
                let promoted = if is_tool_result {
                    let mut blocks = vec![block];
                    if has_text {
                        blocks.push(text_block);
                    }
                    blocks
                } else if has_text {
                    vec![text_block, block]
                } else {
                    vec![block]
                };
                last["content"] = serde_json::Value::Array(promoted);
                return;
            }
        }
    }
    anthropic_msgs.push(serde_json::json!({
        "role": role,
        "content": [block],
    }));
}

/// Merge a plain text turn into the last message of the same role.
///
/// Anthropic requires strictly alternating `user` / `assistant` roles and
/// rejects consecutive turns of the same role with HTTP 400 — and an empty
/// text block is rejected too. Any transcript the CLI builds may carry
/// consecutive user turns (a retry directive pushed after a failed
/// extraction) or consecutive assistant turns (an echoed reply then a
/// tool-call round); this is the single wire-level guard that turns them
/// into one valid message instead of failing the request.
fn push_text_turn(anthropic_msgs: &mut Vec<serde_json::Value>, role: &str, text: &str) {
    if text.trim().is_empty() {
        // Nothing to say — an empty text block is a protocol error.
        return;
    }
    if let Some(last) = anthropic_msgs.last_mut()
        && last["role"] == role
    {
        match last["content"].as_array_mut() {
            Some(blocks) => {
                if let Some(block) = blocks.iter_mut().find(|b| b["type"] == "text") {
                    if let Some(existing) = block["text"].as_str() {
                        block["text"] = serde_json::json!(format!("{existing}\n\n{text}"));
                    }
                } else {
                    blocks.push(serde_json::json!({"type": "text", "text": text}));
                }
            }
            None => {
                let existing = last["content"].as_str().unwrap_or("");
                last["content"] = serde_json::json!(format!("{existing}\n\n{text}"));
            }
        }
        return;
    }
    anthropic_msgs.push(serde_json::json!({"role": role, "content": text}));
}

/// Convert internal messages to Anthropic's wire format.
///
/// Returns (system, messages). Assistant turns that carry tool calls emit
/// explicit `tool_use` blocks, and `tool_result` blocks whose `tool_use_id`
/// was never declared are dropped — Anthropic rejects such a request
/// outright (400), so a transcript that lost its declaring turn (compressed
/// or otherwise) must not be sent verbatim. Consecutive turns of the same
/// role are merged and empty text turns are skipped so the emitted roles
/// always alternate (issue #1696).
fn to_anthropic_messages(messages: &[Message]) -> (String, Vec<serde_json::Value>) {
    let system = messages
        .iter()
        .find(|m| m.role == MessageRole::System)
        .map(|m| m.content.clone())
        .unwrap_or_default();

    // Convert internal messages to Anthropic's wire format. Consecutive tool
    // results coalesce into ONE user message: Anthropic requires ALL
    // tool_result blocks for an assistant turn's tool_use blocks to appear in
    // the message that immediately follows it.
    let mut anthropic_msgs: Vec<serde_json::Value> = Vec::new();
    let mut declared_tool_use_ids: std::collections::HashSet<&str> =
        std::collections::HashSet::new();
    for m in messages.iter().filter(|m| m.role != MessageRole::System) {
        // Assistant messages with tool calls must emit the tool_use
        // blocks — Anthropic rejects tool_result blocks whose
        // tool_use_id was never declared in a prior assistant turn.
        if m.role == MessageRole::Assistant
            && let Some(tool_calls) = &m.tool_calls
            && !tool_calls.is_empty()
        {
            let mut blocks: Vec<serde_json::Value> = Vec::new();
            if !m.content.trim().is_empty() {
                blocks.push(serde_json::json!({"type": "text", "text": m.content}));
            }
            for tc in tool_calls {
                // Wire echo of the model's own tool_use request (audit F4 /
                // AI-07): Anthropic requires `input` to be a JSON object, so
                // a malformed argument string falls back to `{}` here. This
                // is protocol echo only — execution is blocked upstream by
                // the orchestrator's JSON-validity gate before any tool runs.
                let input: serde_json::Value =
                    serde_json::from_str(&tc.arguments).unwrap_or(serde_json::json!({}));
                blocks.push(serde_json::json!({
                    "type": "tool_use",
                    "id": tc.id,
                    "name": tc.name,
                    "input": input,
                }));
                declared_tool_use_ids.insert(tc.id.as_str());
            }
            // A tool_use turn after a plain assistant turn (or an echoed
            // reply) is the same role: merge the blocks into one assistant
            // message so the roles alternate.
            if let Some(last) = anthropic_msgs.last_mut()
                && last["role"] == "assistant"
            {
                match last["content"].as_array_mut() {
                    Some(existing) => existing.extend(blocks),
                    None => {
                        let text = last["content"].as_str().unwrap_or("").to_string();
                        let mut merged = Vec::with_capacity(blocks.len() + 1);
                        if !text.trim().is_empty() {
                            merged.push(serde_json::json!({"type": "text", "text": text}));
                        }
                        merged.extend(blocks);
                        last["content"] = serde_json::Value::Array(merged);
                    }
                }
            } else {
                anthropic_msgs.push(serde_json::json!({
                    "role": "assistant",
                    "content": blocks,
                }));
            }
            continue;
        }
        // Tool result: append to the previous user message when it is a
        // tool-result message (coalescing), else start a new one.
        if m.role == MessageRole::Tool {
            let block = match &m.tool_call_id {
                Some(tc_id) if declared_tool_use_ids.contains(tc_id.as_str()) => {
                    serde_json::json!({
                        "type": "tool_result",
                        "tool_use_id": tc_id,
                        "content": m.content,
                    })
                }
                Some(tc_id) => {
                    tracing::warn!(
                        tool_use_id = tc_id.as_str(),
                        "dropping tool_result whose tool_use was never declared"
                    );
                    continue;
                }
                None => serde_json::json!({
                    "type": "text",
                    "text": m.content,
                }),
            };
            append_block_to_last_or_push(&mut anthropic_msgs, "user", block);
            continue;
        }
        push_text_turn(
            &mut anthropic_msgs,
            match m.role {
                MessageRole::User => "user",
                MessageRole::Assistant => "assistant",
                MessageRole::System => unreachable!("filtered above"),
                MessageRole::Tool => unreachable!("handled above"),
            },
            &m.content,
        );
    }

    (system, anthropic_msgs)
}

/// Output-token ceiling for the Anthropic Messages backend.
///
/// Defaults to 16384 but is overridable via `OXO_FLOW_AI_MAX_TOKENS`.
/// Thinking-style backends (e.g. DeepSeek or GLM served behind an
/// Anthropic-compatible endpoint) emit `thinking` blocks whose tokens count
/// against `max_tokens`; the old hard 4096 there was consumed by reasoning
/// before any text was produced (GLM returned empty content on every round),
/// so pipeline generation silently lost its TOML. 16384 clears the thinking
/// budget with room for the TOML (model-axis calibration, 5/5 archetypes).
fn max_tokens_from_env() -> u32 {
    parse_max_tokens(std::env::var("OXO_FLOW_AI_MAX_TOKENS").ok().as_deref())
}

fn parse_max_tokens(value: Option<&str>) -> u32 {
    parse_positive_tokens(value).unwrap_or(16384)
}

/// Explicit output budget for OpenAI-compatible requests.
///
/// Unlike the Claude backend (which always sends a `max_tokens` field,
/// default 16384), the OpenAI-compatible wire contract leaves the field
/// optional and endpoints apply their own defaults. Only an explicit, valid
/// `OXO_FLOW_AI_MAX_TOKENS` makes the engine send it — unset keeps the
/// historical "omit the field" behavior so existing deployments are
/// unchanged. An invalid value warns once and stays omitted: a typo must
/// never silently impose a budget the operator did not choose.
fn explicit_max_tokens_from_env() -> Option<u32> {
    let raw = std::env::var("OXO_FLOW_AI_MAX_TOKENS").ok()?;
    if raw.trim().is_empty() {
        return None;
    }
    match parse_positive_tokens(Some(&raw)) {
        Some(value) => Some(value),
        None => {
            static WARNED: std::sync::Once = std::sync::Once::new();
            WARNED.call_once(|| {
                tracing::warn!(
                    env = "OXO_FLOW_AI_MAX_TOKENS",
                    value = %raw.trim(),
                    "ignoring invalid OXO_FLOW_AI_MAX_TOKENS (expected a positive integer); \
                     no max_tokens field is sent on this OpenAI-compatible request"
                );
            });
            None
        }
    }
}

/// Full-window token budget for Anthropic-compatible third-party models
/// (and the clamp input for an explicit OpenAI-compatible budget),
/// overridable via `OXO_FLOW_AI_CONTEXT_TOKENS`. Unset → `None` = clamping
/// disabled (real Anthropic models size their window server-side; the knob
/// exists for proxies that front a smaller model and reject the overflow
/// with HTTP 400 instead).
fn context_tokens_from_env() -> Option<u32> {
    parse_context_tokens(std::env::var("OXO_FLOW_AI_CONTEXT_TOKENS").ok().as_deref())
}

fn parse_context_tokens(value: Option<&str>) -> Option<u32> {
    parse_positive_tokens(value)
}

/// A token knob value only counts when it is a clean positive integer;
/// surrounding whitespace is accepted, everything else is absent.
fn parse_positive_tokens(value: Option<&str>) -> Option<u32> {
    value
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|n| *n > 0)
}

// ── Ollama token-knob warning (audit F7, narrowed) ────────────────────────

/// `OXO_FLOW_AI_MAX_TOKENS` / `OXO_FLOW_AI_CONTEXT_TOKENS` are honored by
/// the Claude backend and (when the max-token knob is explicitly set) by
/// OpenAI-compatible requests. Ollama keeps its own model/daemon budget and
/// reads neither, so warn once when a user carries the knobs over to it.
fn warn_ollama_ignores_token_knobs_once() {
    // Keyed by knob so each fires once; the function is called from every
    // Ollama backend construction (a process may build several).
    static WARNED: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<&'static str>>> =
        std::sync::OnceLock::new();
    let warned = WARNED.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    // A poisoned mutex (a prior holder panicked) recovers its data — the
    // guarded set is plain diagnostics bookkeeping.
    let mut warned = warned.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(value) = std::env::var("OXO_FLOW_AI_MAX_TOKENS")
        && !value.trim().is_empty()
        && warned.insert("max_tokens")
    {
        tracing::warn!(
            provider = "ollama",
            env = "OXO_FLOW_AI_MAX_TOKENS",
            "OXO_FLOW_AI_MAX_TOKENS applies to the Claude/Anthropic backend and to \
             OpenAI-compatible requests (when explicitly set); it is not applied to \
             Ollama, which uses the model's own output budget"
        );
    }
    if let Ok(value) = std::env::var("OXO_FLOW_AI_CONTEXT_TOKENS")
        && !value.trim().is_empty()
        && warned.insert("context_tokens")
    {
        tracing::warn!(
            provider = "ollama",
            env = "OXO_FLOW_AI_CONTEXT_TOKENS",
            "OXO_FLOW_AI_CONTEXT_TOKENS clamps Claude requests and OpenAI-compatible \
             requests with an explicit OXO_FLOW_AI_MAX_TOKENS; it is not applied to Ollama"
        );
    }
}

/// Upper bound on how badly the chars→tokens estimate can undershoot a
/// CJK-heavy prompt (GLM's tokenizer emits ~1 token per 1.5 chars for CJK,
/// versus ~4 chars/token for English) — reserved before the clamp fires.
const TOKEN_ESTIMATE_SAFETY: f64 = 1.5;

/// Headroom subtracted from `context_limit` before clamping: reasoning
/// models consume window on both sides, and the chars→tokens estimate is a
/// heuristic, not a measurement.
const CONTEXT_CLAMP_MARGIN_TOKENS: u32 = 4096;

/// Clamp the configured output budget so `estimated input + max_tokens`
/// stays inside the declared context window. Keeps the full configured
/// budget when there is room; floors at 1024 so a request is still
/// well-formed (the server-side overflow error then drives the existing
/// compress-and-retry recovery) when even 1024 does not fit.
fn clamp_max_tokens(
    configured: u32,
    estimated_input_tokens: u64,
    context_limit: Option<u32>,
) -> u32 {
    let Some(limit) = context_limit else {
        return configured;
    };
    let used = estimated_input_tokens as f64 * TOKEN_ESTIMATE_SAFETY;
    let available = limit as f64 - CONTEXT_CLAMP_MARGIN_TOKENS as f64 - used;
    if available >= configured as f64 {
        return configured;
    }
    (available.max(1024.0)) as u32
}

/// Rough pre-send token estimate for an already-serialized body: ~4 chars
/// per token on English text, and every number counts as at least one
/// token. Deliberately a heuristic — the safety factor and margin above
/// absorb its error, and the env knob's docs promise no precision.
fn estimate_request_tokens(body: &serde_json::Value) -> u64 {
    estimate_json_value_tokens(body)
}

fn estimate_json_value_tokens(value: &serde_json::Value) -> u64 {
    match value {
        serde_json::Value::Null => 1,
        serde_json::Value::Bool(_) => 1,
        serde_json::Value::Number(n) => n.to_string().len() as u64,
        serde_json::Value::String(s) => estimate_text_tokens(s),
        serde_json::Value::Array(items) => {
            1 + items.iter().map(estimate_json_value_tokens).sum::<u64>()
        }
        serde_json::Value::Object(map) => map
            .iter()
            .map(|(k, v)| estimate_text_tokens(k) + estimate_json_value_tokens(v))
            .sum(),
    }
}

fn estimate_text_tokens(s: &str) -> u64 {
    // Count UTF-16 code units like real tokenizers report lengths: CJK
    // chars cost one unit each and tokenize densely, so weighting them by
    // UTF-16 length keeps the estimate honest for GLM/Qwen/DeepSeek input.
    let units = s
        .chars()
        .map(char::len_utf16 as fn(char) -> usize)
        .sum::<usize>();
    (units as u64).div_ceil(4).max(1)
}

fn parse_claude_response(json: &serde_json::Value) -> Result<AiResponse, AiError> {
    let mut content: Option<String> = None;
    let mut tool_calls: Vec<ToolCall> = Vec::new();

    if let Some(arr) = json["content"].as_array() {
        for block in arr {
            match block["type"].as_str() {
                Some("text") => {
                    // A Claude response can carry several text blocks (text,
                    // tool_use, text) — appending keeps all assistant prose;
                    // overwriting silently dropped every block but the last.
                    if let Some(text) = block["text"].as_str() {
                        content.get_or_insert_with(String::new).push_str(text);
                    }
                }
                Some("tool_use") => {
                    tool_calls.push(ToolCall {
                        id: block["id"].as_str().unwrap_or("").to_string(),
                        name: block["name"].as_str().unwrap_or("").to_string(),
                        arguments: serde_json::to_string(&block["input"]).unwrap_or_default(),
                    });
                }
                _ => {}
            }
        }
    }

    // Anthropic splits the prompt bill three ways: `input_tokens` excludes
    // cache traffic, which arrives as `cache_read_input_tokens` (billed
    // below input rate) and `cache_creation_input_tokens` (billed above it).
    // Dropping them undercounted real spend on caching-enabled endpoints.
    let usage = Usage {
        prompt_tokens: json["usage"]["input_tokens"].as_u64().unwrap_or(0)
            + json["usage"]["cache_read_input_tokens"]
                .as_u64()
                .unwrap_or(0)
            + json["usage"]["cache_creation_input_tokens"]
                .as_u64()
                .unwrap_or(0),
        completion_tokens: json["usage"]["output_tokens"].as_u64().unwrap_or(0),
        cache_read_tokens: json["usage"]["cache_read_input_tokens"]
            .as_u64()
            .unwrap_or(0),
        cache_creation_tokens: json["usage"]["cache_creation_input_tokens"]
            .as_u64()
            .unwrap_or(0),
    };

    let finish_reason = if !tool_calls.is_empty() {
        "tool_calls"
    } else {
        json["stop_reason"].as_str().unwrap_or("stop")
    };

    Ok(AiResponse {
        content,
        reasoning_content: None,
        tool_calls: if tool_calls.is_empty() {
            None
        } else {
            Some(tool_calls)
        },
        usage,
        finish_reason: finish_reason.to_string(),
    })
}

// ── OpenAI-compatible backend (DeepSeek, OpenAI, Groq, Azure, etc.) ────────

#[derive(Clone)]
pub struct OpenAiBackend {
    pub client: reqwest::Client,
    pub api_key: String,
    pub model: String,
    pub api_url: String,
    /// Provider name carried in error messages — the openai-compatible
    /// backend also serves DeepSeek, whose errors must not claim "openai".
    pub label: String,
    /// Sampling temperature sent as the request's `temperature` field;
    /// `None` omits the field and lets the endpoint apply its default.
    pub temperature: Option<f64>,
}

impl OpenAiBackend {
    pub fn new(
        api_key: String,
        model: Option<String>,
        api_url: Option<String>,
    ) -> Result<Self, AiError> {
        Self::new_labeled(api_key, model, api_url, "openai")
    }

    /// Same protocol, different identity: DeepSeek (and other
    /// openai-compatible endpoints) reuse this backend with their own
    /// label so error messages name the provider the user configured.
    pub fn new_labeled(
        api_key: String,
        model: Option<String>,
        api_url: Option<String>,
        label: &str,
    ) -> Result<Self, AiError> {
        let api_url = crate::endpoint::normalize_openai_url(
            &api_url.unwrap_or_else(|| OPENAI_API_URL.to_string()),
        )
        .map_err(|message| AiError::Config { message })?;
        Ok(Self {
            client: provider_http_client()?,
            api_key,
            label: label.to_string(),
            model: model.unwrap_or_else(|| OPENAI_DEFAULT_MODEL.to_string()),
            api_url,
            temperature: None,
        })
    }

    /// Set the sampling temperature for every request from this backend.
    /// Non-finite and out-of-range values are ignored (the backend keeps no
    /// temperature) so a hand-built value cannot reach the wire as `null`
    /// or an invalid number.
    pub fn with_temperature(mut self, temperature: Option<f64>) -> Self {
        self.temperature = temperature.filter(|value| is_valid_temperature(*value));
        self
    }

    /// Build the base request body shared by chat() and chat_with_tools().
    ///
    /// `max_tokens` is sent only when `OXO_FLOW_AI_MAX_TOKENS` is explicitly
    /// set: OpenAI-compatible endpoints have provider-specific defaults, and
    /// omitting the field is the pre-existing contract for unconfigured
    /// deployments. When present, the shared estimator/clamp keeps
    /// `estimated input + max_tokens` inside an operator-declared
    /// `OXO_FLOW_AI_CONTEXT_TOKENS` window.
    fn build_body(&self, messages: &[Message], tools: &[ToolDef]) -> serde_json::Value {
        self.build_body_with_budget(
            messages,
            tools,
            explicit_max_tokens_from_env(),
            context_tokens_from_env(),
        )
    }

    /// Testable core of [`OpenAiBackend::build_body`] against an explicit
    /// output budget and context window (`None` = omit the field / no
    /// clamping), so the wire contract is provable without process env.
    fn build_body_with_budget(
        &self,
        messages: &[Message],
        tools: &[ToolDef],
        max_tokens: Option<u32>,
        context_limit: Option<u32>,
    ) -> serde_json::Value {
        let openai_msgs: Vec<serde_json::Value> = messages
            .iter()
            .map(|m| {
                let mut obj = serde_json::json!({
                    "role": role_str(&m.role),
                    "content": m.content,
                });
                // DeepSeek reasoning models require the assistant's reasoning
                // content to be echoed back verbatim on subsequent calls. An
                // EMPTY string is not "reasoning content": transcripts built
                // by the agent loop default it to `Some("")` for every
                // assistant turn, and some openai-compatible endpoints reject
                // an empty `reasoning_content` field outright — omit it.
                if let Some(rc) = &m.reasoning_content
                    && !rc.is_empty()
                {
                    obj["reasoning_content"] = serde_json::Value::String(rc.clone());
                }
                if let Some(ref tc) = m.tool_calls {
                    obj["tool_calls"] = tool_calls_to_openai(tc);
                }
                if let Some(ref tcid) = m.tool_call_id {
                    obj["tool_call_id"] = serde_json::Value::String(tcid.clone());
                }
                if let Some(ref name) = m.name {
                    obj["name"] = serde_json::Value::String(name.clone());
                }
                obj
            })
            .collect();

        let mut body = serde_json::json!({
            "model": self.model,
            "messages": openai_msgs,
        });

        if let Some(temperature) = self.temperature {
            body["temperature"] = serde_json::json!(temperature);
        }

        if !tools.is_empty() {
            let openai_tools: Vec<serde_json::Value> = tools.iter().map(tool_def_json).collect();
            body["tools"] = serde_json::json!(openai_tools);
            body["tool_choice"] = serde_json::json!("auto");
        }

        // LAST so the estimate covers every field actually sent. The field
        // is `max_tokens` (the shape every tested OpenAI-compatible gateway
        // accepts); endpoints that demand `max_completion_tokens` are not
        // auto-mapped — documented in the AI CLI reference.
        if let Some(configured) = max_tokens {
            body["max_tokens"] = serde_json::json!(clamp_max_tokens(
                configured,
                estimate_request_tokens(&body),
                context_limit,
            ));
        }

        body
    }

    async fn chat_with_tools(
        &self,
        messages: &[Message],
        tools: &[ToolDef],
    ) -> Result<AiResponse, AiError> {
        let body = self.build_body(messages, tools);
        let json = post_openai_json(
            &self.client,
            &self.api_url,
            &self.api_key,
            &body,
            &self.label,
        )
        .await?;
        parse_openai_response(&json, &self.label)
    }
}

fn parse_openai_response(json: &serde_json::Value, label: &str) -> Result<AiResponse, AiError> {
    let choice = json["choices"]
        .as_array()
        .and_then(|a| a.first())
        .ok_or(AiError::Provider {
            provider: label.into(),
            message: "no choices in response".into(),
        })?;

    let message = &choice["message"];
    let content = message["content"].as_str().map(String::from);
    let reasoning_content = message["reasoning_content"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(String::from);
    let finish_reason = choice["finish_reason"]
        .as_str()
        .unwrap_or("stop")
        .to_string();

    let tool_calls = if let Some(tc_json) = message["tool_calls"].as_array() {
        Some(parse_tool_calls_strict(tc_json)?)
    } else {
        None
    };

    // Mapping the hit count into `cache_read_tokens` keeps below-rate
    // billing honest on DeepSeek; endpoints without the fields default to
    // zero, so OpenAI/Groq/Azure parsing is unchanged.
    let cache_read_tokens = cache_read_tokens_from_usage(&json["usage"]).unwrap_or(0);

    let usage = Usage {
        prompt_tokens: json["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
        completion_tokens: json["usage"]["completion_tokens"].as_u64().unwrap_or(0),
        cache_read_tokens,
        ..Usage::default()
    };

    Ok(AiResponse {
        content,
        reasoning_content,
        tool_calls,
        usage,
        finish_reason,
    })
}

/// Parse OpenAI tool calls strictly (issue #73).
///
/// Structurally broken calls (missing `function`, `name`, or `id`) are an
/// error — silently dropping them hides a model failure from the caller.
/// Broken *arguments* JSON passes through raw (audit F4 / AI-07): the
/// orchestrator's JSON-validity gate rejects it with a tool-result message
/// before any tool runs. "Repairing" truncations to `{}` used to execute
/// tools with arguments the model never wrote.
fn parse_tool_calls_strict(arr: &[serde_json::Value]) -> Result<Vec<ToolCall>, AiError> {
    arr.iter()
        .map(|tc| {
            let func = tc.get("function").ok_or_else(|| AiError::ToolError {
                tool: "<unknown>".into(),
                message: "tool call missing 'function' block".into(),
            })?;
            let name =
                func.get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| AiError::ToolError {
                        tool: "<unknown>".into(),
                        message: "tool call missing function name".into(),
                    })?;
            let id = tc
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| AiError::ToolError {
                    tool: name.into(),
                    message: "tool call missing id".into(),
                })?;
            // Missing `arguments` field yields an empty string (never `{}`):
            // an empty payload also fails the orchestrator's JSON gate, so a
            // call whose arguments the model never sent cannot execute with
            // fabricated arguments.
            let arguments = func
                .get("arguments")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            Ok(ToolCall {
                id: id.to_string(),
                name: name.to_string(),
                arguments: arguments.to_string(),
            })
        })
        .collect()
}

// ── OpenAI Responses backend (POST /v1/responses, issue #1888) ─────────────

/// OpenAI Responses API backend (`POST <base>/responses`).
///
/// A distinct wire protocol from the Chat Completions backend
/// ([`OpenAiBackend`]): the request sends `instructions` + an `input` item
/// array with flat `tools`, and the response carries `output` items rather
/// than `choices`. Transport (HTTP client, `Authorization: Bearer`, retry and
/// backoff, `Retry-After`, error classification and key masking) is the
/// shared `post_openai_json` path; token clamping shares `clamp_max_tokens` /
/// `estimate_request_tokens` with the chat backend.
#[derive(Clone)]
pub struct OpenAiResponsesBackend {
    pub client: reqwest::Client,
    pub api_key: String,
    pub model: String,
    pub api_url: String,
    /// Sampling temperature sent as the request's `temperature` field;
    /// `None` omits the field and lets the endpoint apply its default.
    pub temperature: Option<f64>,
}

/// Provider label carried in error messages and usage attribution.
const OPENAI_RESPONSES_LABEL: &str = "openai-responses";

impl OpenAiResponsesBackend {
    pub fn new(
        api_key: String,
        model: Option<String>,
        api_url: Option<String>,
    ) -> Result<Self, AiError> {
        let api_url = crate::endpoint::normalize_openai_responses_url(
            &api_url.unwrap_or_else(|| OPENAI_RESPONSES_API_URL.to_string()),
        )
        .map_err(|message| AiError::Config { message })?;
        Ok(Self {
            client: provider_http_client()?,
            api_key,
            model: model.unwrap_or_else(|| OPENAI_DEFAULT_MODEL.to_string()),
            api_url,
            temperature: None,
        })
    }

    /// Set the sampling temperature for every request from this backend.
    /// Non-finite and out-of-range values are ignored (the backend keeps no
    /// temperature) so a hand-built value cannot reach the wire as `null`
    /// or an invalid number.
    pub fn with_temperature(mut self, temperature: Option<f64>) -> Self {
        self.temperature = temperature.filter(|value| is_valid_temperature(*value));
        self
    }

    /// Build the request body shared by `chat()` and `chat_with_tools()`.
    ///
    /// `max_output_tokens` is sent only when `OXO_FLOW_AI_MAX_TOKENS` is
    /// explicitly set — the same contract as the chat-completions backend:
    /// endpoints apply their own default when the field is absent.
    fn build_body(&self, messages: &[Message], tools: &[ToolDef]) -> serde_json::Value {
        self.build_body_with_budget(
            messages,
            tools,
            explicit_max_tokens_from_env(),
            context_tokens_from_env(),
        )
    }

    /// Testable core of [`OpenAiResponsesBackend::build_body`] against an
    /// explicit output budget and context window (`None` = omit the field /
    /// no clamping), so the wire contract is provable without process env.
    fn build_body_with_budget(
        &self,
        messages: &[Message],
        tools: &[ToolDef],
        max_output_tokens: Option<u32>,
        context_limit: Option<u32>,
    ) -> serde_json::Value {
        let (instructions, input) = responses_input_items(messages);
        let mut body = serde_json::json!({
            "model": self.model,
            "input": input,
        });

        if let Some(instructions) = instructions {
            body["instructions"] = serde_json::Value::String(instructions);
        }

        if let Some(temperature) = self.temperature {
            body["temperature"] = serde_json::json!(temperature);
        }

        if !tools.is_empty() {
            let flat_tools: Vec<serde_json::Value> =
                tools.iter().map(responses_tool_def_json).collect();
            body["tools"] = serde_json::json!(flat_tools);
            body["tool_choice"] = serde_json::json!("auto");
        }

        // LAST so the estimate covers every field actually sent; the field
        // name is the Responses API's `max_output_tokens` (never the chat
        // backend's `max_tokens`).
        if let Some(configured) = max_output_tokens {
            body["max_output_tokens"] = serde_json::json!(clamp_max_tokens(
                configured,
                estimate_request_tokens(&body),
                context_limit,
            ));
        }

        body
    }

    async fn chat_with_tools(
        &self,
        messages: &[Message],
        tools: &[ToolDef],
    ) -> Result<AiResponse, AiError> {
        let body = self.build_body(messages, tools);
        let json = post_openai_json(
            &self.client,
            &self.api_url,
            &self.api_key,
            &body,
            OPENAI_RESPONSES_LABEL,
        )
        .await?;
        parse_openai_responses_response(&json, OPENAI_RESPONSES_LABEL)
    }
}

/// Map the shared transcript onto the Responses API's `(instructions, input)`
/// pair: system messages collapse into the top-level `instructions` string
/// (the Responses API's dedicated slot; omitted when there are none), user
/// and assistant prose become `{role, content}` items, prior assistant tool
/// calls become `function_call` items (`call_id`, `name`, `arguments`), and
/// tool results become `function_call_output` items (`call_id`, `output`).
/// Chat-only fields (`reasoning_content`, `tool_call_id`, `name`, nested
/// `function` tool wrappers) are never emitted.
fn responses_input_items(messages: &[Message]) -> (Option<String>, Vec<serde_json::Value>) {
    let instructions: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == MessageRole::System)
        .map(|m| m.content.as_str())
        .filter(|content| !content.is_empty())
        .collect();
    let instructions = (!instructions.is_empty()).then(|| instructions.join("\n\n"));

    let mut input: Vec<serde_json::Value> = Vec::new();
    for m in messages {
        match m.role {
            MessageRole::System => {}
            MessageRole::User => input.push(serde_json::json!({
                "role": "user",
                "content": m.content,
            })),
            MessageRole::Assistant => {
                let tool_calls = m.tool_calls.as_deref().unwrap_or(&[]);
                if tool_calls.is_empty() {
                    input.push(serde_json::json!({
                        "role": "assistant",
                        "content": m.content,
                    }));
                    continue;
                }
                // Prose beside a tool-call turn is kept as an assistant
                // message (an empty one is omitted: the turn is represented
                // by its function_call items).
                if !m.content.is_empty() {
                    input.push(serde_json::json!({
                        "role": "assistant",
                        "content": m.content,
                    }));
                }
                for tc in tool_calls {
                    input.push(serde_json::json!({
                        "type": "function_call",
                        "call_id": tc.id,
                        "name": tc.name,
                        "arguments": tc.arguments,
                    }));
                }
            }
            MessageRole::Tool => input.push(serde_json::json!({
                "type": "function_call_output",
                "call_id": m.tool_call_id.as_deref().unwrap_or_default(),
                "output": m.content,
            })),
        }
    }

    (instructions, input)
}

/// One Responses API tool definition: flat (`type`, `name`, `description`,
/// `parameters`) — NOT the chat-completions nested `function` wrapper.
fn responses_tool_def_json(t: &ToolDef) -> serde_json::Value {
    serde_json::json!({
        "type": "function",
        "name": t.name,
        "description": t.description,
        "parameters": t.parameters,
    })
}

/// Adapt a Responses `function_call` output item to the chat-completions
/// tool-call JSON shape so [`parse_tool_calls_strict`] enforces the same
/// contract: missing name/`call_id` is a `ToolError`, missing arguments is
/// an empty string, malformed arguments pass through raw.
fn responses_function_call_as_chat(item: &serde_json::Value) -> serde_json::Value {
    let mut function = serde_json::Map::new();
    if let Some(name) = item.get("name") {
        function.insert("name".into(), name.clone());
    }
    if let Some(arguments) = item.get("arguments") {
        function.insert("arguments".into(), arguments.clone());
    }
    let mut adapted = serde_json::Map::new();
    if let Some(call_id) = item.get("call_id") {
        adapted.insert("id".into(), call_id.clone());
    }
    adapted.insert("function".into(), serde_json::Value::Object(function));
    serde_json::Value::Object(adapted)
}

/// Responses-API cache accounting: `input_tokens_details.cached_tokens`
/// (nullable on gateways that do not report cache traffic), falling back to
/// the chat-completions fields [`cache_read_tokens_from_usage`] reads.
fn responses_cache_read_tokens(usage: &serde_json::Value) -> Option<u64> {
    usage["input_tokens_details"]["cached_tokens"]
        .as_u64()
        .or_else(|| cache_read_tokens_from_usage(usage))
}

/// Parse an OpenAI Responses API body into the shared [`AiResponse`].
///
/// Text is the concatenation of every `output_text` content part across the
/// `output[]` `message` items; tool calls come from `function_call` items
/// (`call_id` → tool-call id, `name`, `arguments`). A response with no
/// `output` array, or an empty one, is a provider error rather than a silent
/// empty reply. `status: "incomplete"` with reason `max_output_tokens` maps
/// to finish reason `length` so the orchestrator's truncation guard fires.
fn parse_openai_responses_response(
    json: &serde_json::Value,
    label: &str,
) -> Result<AiResponse, AiError> {
    let output = json["output"].as_array().ok_or_else(|| AiError::Provider {
        provider: label.into(),
        message: "response has no 'output' array".into(),
    })?;
    if output.is_empty() {
        return Err(AiError::Provider {
            provider: label.into(),
            message: "response 'output' array is empty".into(),
        });
    }

    let mut content = String::new();
    let mut has_text = false;
    let mut raw_tool_calls: Vec<serde_json::Value> = Vec::new();
    for item in output {
        match item["type"].as_str() {
            Some("message") => match &item["content"] {
                serde_json::Value::String(text) => {
                    content.push_str(text);
                    has_text = true;
                }
                value => {
                    for part in value.as_array().map(Vec::as_slice).unwrap_or(&[]) {
                        if part["type"].as_str() == Some("output_text")
                            && let Some(text) = part["text"].as_str()
                        {
                            content.push_str(text);
                            has_text = true;
                        }
                    }
                }
            },
            Some("function_call") => {
                raw_tool_calls.push(responses_function_call_as_chat(item));
            }
            _ => {}
        }
    }

    let tool_calls = if raw_tool_calls.is_empty() {
        None
    } else {
        Some(parse_tool_calls_strict(&raw_tool_calls)?)
    };

    let usage_json = &json["usage"];
    let usage = Usage {
        prompt_tokens: usage_json["input_tokens"]
            .as_u64()
            .or_else(|| usage_json["prompt_tokens"].as_u64())
            .unwrap_or(0),
        completion_tokens: usage_json["output_tokens"]
            .as_u64()
            .or_else(|| usage_json["completion_tokens"].as_u64())
            .unwrap_or(0),
        cache_read_tokens: responses_cache_read_tokens(usage_json).unwrap_or(0),
        ..Usage::default()
    };

    let finish_reason = if json["status"].as_str() == Some("incomplete") {
        // The truncation signature the orchestrator's #543 guard keys on:
        // the output-token ceiling cut the reply short.
        match json["incomplete_details"]["reason"].as_str() {
            Some("max_output_tokens") | None => "length",
            Some(other) => other,
        }
    } else if tool_calls.is_some() {
        "tool_calls"
    } else {
        "stop"
    };

    Ok(AiResponse {
        content: has_text.then_some(content),
        reasoning_content: None,
        tool_calls,
        usage,
        finish_reason: finish_reason.to_string(),
    })
}

// ── Ollama backend ─────────────────────────────────────────────────────────

#[derive(Clone)]
pub struct OllamaBackend {
    pub client: reqwest::Client,
    pub model: String,
    pub api_url: String,
    /// Sampling temperature sent in the request's `options.temperature`;
    /// `None` omits it and lets the model's own default apply.
    pub temperature: Option<f64>,
}

impl OllamaBackend {
    pub fn new(model: Option<String>, api_url: Option<String>) -> Result<Self, AiError> {
        // The token knobs are honored by Claude and OpenAI-compatible
        // backends, not by Ollama; say so once.
        warn_ollama_ignores_token_knobs_once();
        Ok(Self {
            client: provider_http_client()?,
            model: model.unwrap_or_else(|| OLLAMA_DEFAULT_MODEL.to_string()),
            api_url: crate::endpoint::normalize_ollama_url(
                &api_url.unwrap_or_else(|| OLLAMA_API_URL.to_string()),
            ),
            temperature: None,
        })
    }

    /// Set the sampling temperature for every request from this backend.
    /// Non-finite and out-of-range values are ignored (the backend keeps no
    /// temperature) so a hand-built value cannot reach the wire as `null`
    /// or an invalid number.
    pub fn with_temperature(mut self, temperature: Option<f64>) -> Self {
        self.temperature = temperature.filter(|value| is_valid_temperature(*value));
        self
    }

    async fn chat_with_tools(
        &self,
        messages: &[Message],
        tools: &[ToolDef],
    ) -> Result<AiResponse, AiError> {
        let body = build_ollama_body(messages, tools, &self.model, self.temperature);

        let request = json_post(&self.client, &self.api_url, &[], &body, "ollama")?;
        let (status, headers, json) =
            send_with_retry(request, "ollama", None, TRANSPORT_BACKOFFS, |resp| {
                resp.json::<serde_json::Value>()
            })
            .await?;

        if !status.is_success() {
            // Ollama error bodies are a top-level `{"error": "..."}` object,
            // not the openai `{"error": {"message": ...}}` shape.
            let err_msg = json["error"]
                .as_str()
                .or_else(|| json["error"]["message"].as_str())
                .unwrap_or("unknown error");
            return Err(classify_http_error_with_retry_after(
                "ollama",
                status.as_u16(),
                err_msg,
                None,
                retry_after_header(&headers),
            ));
        }

        let response = parse_ollama_response(&json)?;
        Ok(response)
    }
}

/// Parse an Ollama `/api/chat` response into the shared [`AiResponse`].
///
/// Ollama's native tool-call shape carries no call ids (synthesized
/// positionally) and returns `arguments` as a JSON object (string on some
/// older versions); token counts live under `prompt_eval_count`/`eval_count`.
/// A structurally broken tool call (missing `function.name`) is propagated
/// as a `ToolError` — same strictness as the OpenAI parser — instead of
/// being silently dropped into a max-rounds spin.
fn parse_ollama_response(json: &serde_json::Value) -> Result<AiResponse, AiError> {
    let content = json["message"]["content"].as_str().map(String::from);
    let done = json["done"].as_bool().unwrap_or(true);

    let tool_calls = match json["message"]["tool_calls"].as_array() {
        Some(arr) if !arr.is_empty() => Some(parse_ollama_tool_calls(arr)?),
        _ => None,
    };

    let usage = Usage {
        prompt_tokens: json["prompt_eval_count"].as_u64().unwrap_or(0),
        completion_tokens: json["eval_count"].as_u64().unwrap_or(0),
        ..Usage::default()
    };

    // Ollama reports truncation via `done_reason: "length"` while `done`
    // stays true — keep the #543 truncation guard working on this backend.
    let finish_reason = if tool_calls.is_some() {
        "tool_calls"
    } else if json["done_reason"].as_str() == Some("length") {
        "length"
    } else if done {
        "stop"
    } else {
        "length"
    };

    Ok(AiResponse {
        content,
        reasoning_content: None,
        tool_calls,
        usage,
        finish_reason: finish_reason.into(),
    })
}

/// Parse Ollama tool-call entries into the shared [`ToolCall`] shape.
///
/// Mirrors the strictness of the OpenAI parser: a structurally broken call
/// (missing `function`/name) is an error instead of being silently dropped.
/// Broken *arguments* pass through raw (audit F4 / AI-07) — the
/// orchestrator's JSON-validity gate rejects them before any tool runs;
/// nothing is repaired to `{}`.
fn parse_ollama_tool_calls(arr: &[serde_json::Value]) -> Result<Vec<ToolCall>, AiError> {
    arr.iter()
        .enumerate()
        .map(|(i, tc)| {
            let name = tc["function"]["name"]
                .as_str()
                .ok_or_else(|| AiError::ToolError {
                    tool: "<unknown>".into(),
                    message: "ollama tool call missing function name".into(),
                })?;
            let arguments = match &tc["function"]["arguments"] {
                // Newer Ollama emits a JSON object; older versions a string.
                // Either way the model's payload is kept verbatim — the
                // orchestrator gate rejects it when it is not valid JSON.
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Null => String::new(),
                other => serde_json::to_string(other).unwrap_or_default(),
            };
            Ok(ToolCall {
                id: format!("ollama-call-{i}"),
                name: name.to_string(),
                arguments,
            })
        })
        .collect()
}

fn build_ollama_body(
    messages: &[Message],
    tools: &[ToolDef],
    model: &str,
    temperature: Option<f64>,
) -> serde_json::Value {
    let ollama_msgs: Vec<serde_json::Value> = messages
        .iter()
        .map(|m| {
            let mut msg = serde_json::json!({
                "role": role_str(&m.role),
                "content": m.content,
            });
            // Echo the assistant's tool-call request back so Ollama can
            // correlate the following tool result with its request. The
            // arguments echo is wire-format only (Ollama expects an object)
            // — a malformed string falls back to `{}`; execution is blocked
            // upstream by the orchestrator's JSON-validity gate (audit F4).
            if let Some(calls) = &m.tool_calls {
                msg["tool_calls"] = serde_json::json!(calls.iter().map(|tc| {
                    serde_json::json!({
                        "function": {
                            "name": tc.name,
                            "arguments": serde_json::from_str::<serde_json::Value>(&tc.arguments)
                                .unwrap_or_else(|_| serde_json::json!({})),
                        }
                    })
                })
                .collect::<Vec<_>>());
            }
            if m.role == MessageRole::Tool
                && let Some(id) = &m.tool_call_id
            {
                msg["tool_call_id"] = serde_json::json!(id);
            }
            msg
        })
        .collect();

    let mut body = serde_json::json!({
        "model": model,
        "messages": ollama_msgs,
        "stream": false,
    });

    if let Some(temperature) = temperature {
        body["options"] = serde_json::json!({"temperature": temperature});
    }

    // Ollama supports tools in newer versions; include if provided
    if !tools.is_empty() {
        let ollama_tools: Vec<serde_json::Value> = tools.iter().map(tool_def_json).collect();
        body["tools"] = serde_json::json!(ollama_tools);
    }

    body
}

// ── Degraded mode ──────────────────────────────────────────────────────────

/// Stable code: AI is switched off by the `OXO_FLOW_AI_PROVIDER=disabled`
/// hard pin.
pub const AI_DEGRADED_DISABLED_BY_ENV: &str = "AI_DISABLED_BY_ENV";
/// Stable code: `OXO_FLOW_AI_PROVIDER` names something no provider kind
/// parses to (a typo, typically).
pub const AI_DEGRADED_PROVIDER_INVALID: &str = "AI_PROVIDER_INVALID";
/// Stable code: a provider was selected but no usable credential resolved
/// for it (missing, empty, or whitespace-only — the unfinished-setup case).
pub const AI_DEGRADED_CREDENTIAL_MISSING: &str = "AI_CREDENTIAL_MISSING";
/// Stable code: nothing selected a provider and no credential was found.
pub const AI_DEGRADED_NOT_CONFIGURED: &str = "AI_NOT_CONFIGURED";

/// Structured reason why enabled AI degraded to [`AiProvider::Noop`]
/// (RB-14 / AI-09).
///
/// A free-text error cannot be consumed programmatically; this carries a
/// stable machine-readable `code` plus the human `message` and the
/// actionable `suggestion`. It implements [`std::error::Error`], so a
/// command that cannot run without a provider surfaces it through its
/// normal error path, and surfaces that can degrade (report analysis,
/// `dry-run --ai`, …) print it instead of silently continuing without AI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AiDegradedReason {
    /// Stable code: one of [`AI_DEGRADED_DISABLED_BY_ENV`],
    /// [`AI_DEGRADED_PROVIDER_INVALID`], [`AI_DEGRADED_CREDENTIAL_MISSING`],
    /// [`AI_DEGRADED_NOT_CONFIGURED`].
    pub code: &'static str,
    /// One-line explanation of why AI is unavailable.
    pub message: String,
    /// What the operator can do to restore AI.
    pub suggestion: String,
}

impl std::fmt::Display for AiDegradedReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // One renderable line for both paths: a command error's `Error: …`
        // output and the degrade-and-continue stderr note.
        write!(
            f,
            "AI degraded [{}]: {} — {}",
            self.code, self.message, self.suggestion
        )
    }
}

impl std::error::Error for AiDegradedReason {}

/// Build the structured degraded-mode reason for a resolution that ended in
/// [`AiProvider::Noop`].
///
/// `selected` is the provider kind an explicit tier selected (the resolved
/// config chain), if any. Reads the process environment for the `disabled`
/// pin and an invalid `OXO_FLOW_AI_PROVIDER` value.
pub fn degraded_reason(selected: Option<ProviderKind>) -> AiDegradedReason {
    degraded_reason_in(
        selected,
        &std::env::var("OXO_FLOW_AI_PROVIDER").unwrap_or_default(),
    )
}

/// Testable core of [`degraded_reason`].
fn degraded_reason_in(selected: Option<ProviderKind>, provider_env: &str) -> AiDegradedReason {
    let provider_env = provider_env.trim();
    if provider_name_is_disabled(provider_env) {
        return AiDegradedReason {
            code: AI_DEGRADED_DISABLED_BY_ENV,
            message: "AI is switched off by OXO_FLOW_AI_PROVIDER=disabled".to_string(),
            suggestion:
                "Unset OXO_FLOW_AI_PROVIDER (or set it to claude, openai, openai-responses, \
                         deepseek, or ollama) to re-enable AI"
                    .to_string(),
        };
    }
    if let Some(kind) = selected {
        let hint = kind.credential_env_hint();
        return AiDegradedReason {
            code: AI_DEGRADED_CREDENTIAL_MISSING,
            message: format!(
                "provider '{}' is selected but no usable credential was found",
                kind.as_str()
            ),
            suggestion: if matches!(kind, ProviderKind::Ollama) {
                format!("Set {hint} (Ollama is keyless; the variable is its opt-in endpoint)")
            } else {
                format!(
                    "Set {hint} (or OXO_FLOW_AI_API_KEY), or run 'oxo-flow ai setup' to save one"
                )
            },
        };
    }
    if !provider_env.is_empty() {
        return AiDegradedReason {
            code: AI_DEGRADED_PROVIDER_INVALID,
            message: format!(
                "OXO_FLOW_AI_PROVIDER='{provider_env}' is not a known provider \
                 (expected claude, openai, openai-responses, deepseek, or ollama)"
            ),
            suggestion: "Fix or unset OXO_FLOW_AI_PROVIDER, or run 'oxo-flow ai setup'".to_string(),
        };
    }
    AiDegradedReason {
        code: AI_DEGRADED_NOT_CONFIGURED,
        message: "no AI provider is configured and no standard credential was found".to_string(),
        suggestion: "Set OXO_FLOW_AI_PROVIDER plus its API key, or run 'oxo-flow ai setup'"
            .to_string(),
    }
}

// ── Factory functions ──────────────────────────────────────────────────────

/// Create an AI provider from kind and optional overrides.
/// Override parameters take precedence over environment variables.
///
/// Returns a sanitized [`AiError::Config`] when the provider HTTP client
/// cannot be built with timeouts (issue #1609).
pub fn create_provider(
    kind: ProviderKind,
    api_key: Option<String>,
    api_url: Option<String>,
    model: Option<String>,
) -> Result<AiProvider, AiError> {
    create_provider_in(
        kind,
        api_key,
        api_url,
        model,
        &EnvSnapshot::from_process_env(),
    )
}

/// `create_provider` against an explicit env snapshot — the testable core.
/// All environment lookups (generic `OXO_FLOW_AI_*` plus per-provider
/// variables) read from `env` instead of the process, so resolution
/// behaves identically in tests and in production.
fn create_provider_in(
    kind: ProviderKind,
    api_key: Option<String>,
    api_url: Option<String>,
    model: Option<String>,
    env: &EnvSnapshot,
) -> Result<AiProvider, AiError> {
    // "Empty means unset" — the factory is its single owner. Persisted
    // tiers (DB rows, saved files) store blank Settings form fields
    // verbatim, and shell profiles export variables empty
    // (`OXO_FLOW_AI_MODEL=`, `OPENAI_BASE_URL=`); a blank value must name
    // no override, otherwise it builds a relative endpoint
    // (`/v1/messages`) that fails on every call while status still reports
    // the provider configured (issue #1700). Normalize BOTH the explicit
    // arguments and every environment-snapshot fallback through
    // `trimmed_non_empty`.
    let api_url = api_url.as_deref().and_then(trimmed_non_empty);
    let model = model.as_deref().and_then(trimmed_non_empty);
    let url = api_url.or_else(|| usable_value(&env.oxo_flow_api_url));
    let mdl = model.or_else(|| usable_value(&env.oxo_flow_model));

    match kind {
        ProviderKind::Claude => {
            // Credential chain + precedence live in `env_credential`
            // (single-sourced since #948 P2-3 — it used to be retyped in
            // config.rs and the web fallback constructors).
            let Some(api_key) = env_credential(kind, api_key, env) else {
                // An env-tier provider with no credential is an unfinished
                // setup, not a working backend — same rule as the
                // saved-config tier. Returning Noop keeps status probes
                // and fallback chains from firing real (guaranteed-401)
                // network calls on an empty key.
                tracing::info!(
                    "claude provider selected but no API key found (set ANTHROPIC_AUTH_TOKEN) — treated as unconfigured"
                );
                return Ok(AiProvider::Noop);
            };
            let api_url = url
                .or_else(|| usable_value(&env.anthropic_base_url))
                .unwrap_or_else(|| CLAUDE_API_URL.to_string());
            let model_name = mdl.or_else(|| usable_value(&env.anthropic_model));
            Ok(AiProvider::Claude(ClaudeBackend::new(
                api_key,
                model_name,
                Some(api_url),
            )?))
        }
        ProviderKind::OpenAi => {
            // Specific before generic — see the claude arm above (#645).
            let Some(api_key) = env_credential(kind, api_key, env) else {
                // Same no-credential guard as the claude tier (above) and
                // the saved-config tier (below): an empty key means
                // unfinished setup, not a working backend.
                tracing::info!(
                    "openai provider selected but no API key found (set OPENAI_API_KEY) — treated as unconfigured"
                );
                return Ok(AiProvider::Noop);
            };
            let api_url = url.or_else(|| usable_value(&env.openai_base_url));
            let model_name = mdl.or_else(|| usable_value(&env.openai_model));
            Ok(AiProvider::OpenAi(OpenAiBackend::new(
                api_key, model_name, api_url,
            )?))
        }
        ProviderKind::OpenAiResponses => {
            // Same credential/endpoint/model env names as `openai`
            // (OPENAI_API_KEY / OPENAI_BASE_URL / OPENAI_MODEL): one OpenAI
            // account, two wire protocols (issue #1888).
            let Some(api_key) = env_credential(kind, api_key, env) else {
                tracing::info!(
                    "openai-responses provider selected but no API key found (set OPENAI_API_KEY) — treated as unconfigured"
                );
                return Ok(AiProvider::Noop);
            };
            let api_url = url.or_else(|| usable_value(&env.openai_base_url));
            let model_name = mdl.or_else(|| usable_value(&env.openai_model));
            Ok(AiProvider::OpenAiResponses(OpenAiResponsesBackend::new(
                api_key, model_name, api_url,
            )?))
        }
        ProviderKind::DeepSeek => {
            // Specific before generic — see the claude arm above (#645).
            let Some(api_key) = env_credential(kind, api_key, env) else {
                // Same no-credential guard as the claude/openai tiers: an
                // empty key means unfinished setup, not a working backend.
                tracing::info!(
                    "deepseek provider selected but no API key found (set DEEPSEEK_API_KEY) — treated as unconfigured"
                );
                return Ok(AiProvider::Noop);
            };
            let api_url = url
                .or_else(|| usable_value(&env.deepseek_base_url))
                .unwrap_or_else(|| DEEPSEEK_API_URL.to_string());
            let model_name = mdl.or_else(|| Some(DEEPSEEK_DEFAULT_MODEL.to_string()));
            Ok(AiProvider::DeepSeek(OpenAiBackend::new_labeled(
                api_key,
                model_name,
                Some(api_url),
                "deepseek",
            )?))
        }
        ProviderKind::Ollama => {
            // Ollama is keyless by design; OLLAMA_HOST is its opt-in signal
            // (mirrors the web fallback chain's phantom-localhost guard —
            // never auto-select a localhost daemon that may not exist).
            // OLLAMA_HOST also carries the endpoint when the user set it
            // (e.g. a remote daemon); without this fallback a remote host
            // was detected but requests still went to localhost:11434
            // (live-observed).
            let url = url.or_else(|| usable_value(&env.ollama_host));
            // OLLAMA_MODEL rides the same tier as ANTHROPIC_MODEL /
            // OPENAI_MODEL (#948 P2-3: the web fallback used to read it
            // out-of-chain; now every provider's model override is
            // resolved through the one snapshot).
            let model_name = mdl.or_else(|| usable_value(&env.ollama_model));
            Ok(AiProvider::Ollama(OllamaBackend::new(model_name, url)?))
        }
    }
}

/// Trim a snapshot value and treat blank as unset — the shared
/// "empty means unset" rule (`oxo_flow_ai::config::trimmed_non_empty`) for
/// every environment fallback in [`create_provider_in`] and
/// [`env_provider_tier_from`].
fn usable_value(v: &Option<String>) -> Option<String> {
    v.as_deref().and_then(trimmed_non_empty)
}

/// A credential only counts when it survives a trim (mirrors
/// `detect_provider_from_env`): a whitespace-only export is an unfinished
/// setup, not a working backend, so it must not shadow a usable tier
/// further down the chain.
fn usable_key(v: &Option<String>) -> Option<String> {
    usable_value(v)
}

/// Resolve a provider's API key from the environment snapshot — THE single
/// canonical credential chain (#948 P2-3). It used to be retyped in
/// `config.rs` (`resolve_api_key_from_env`) and the web fallback
/// constructors, and the copies drifted: no trim, no blank-as-absent, and
/// the web claude tier lacked the `OXO_FLOW_AI_API_KEY` generic tier.
///
/// `explicit` (an already-resolved key, e.g. from saved config or a caller
/// that resolved the key itself) beats every environment tier. Otherwise
/// per-provider credential variables beat the generic fallback — the
/// documented contract is that e.g. `ANTHROPIC_AUTH_TOKEN` OVERRIDES
/// `OXO_FLOW_AI_API_KEY`, so the generic tier sits last (audit #645: it
/// used to sit first and shadow every specific variable).
///
/// A whitespace-only key (shell-profile leftover like
/// `ANTHROPIC_AUTH_TOKEN=" "`) is the same unfinished setup as an empty
/// one, and padding would leak into the Authorization header — trim, then
/// treat blank as absent.
///
/// Returns `None` when no credential survives; callers decide what
/// "unconfigured" means (the engine tier returns `Noop`, the CLI config
/// tier returns `None`, the web fallback tier returns `Err`).
fn env_credential(
    kind: ProviderKind,
    explicit: Option<String>,
    env: &EnvSnapshot,
) -> Option<String> {
    let from_env = match kind {
        ProviderKind::Claude => usable_key(&env.anthropic_auth_token)
            .or_else(|| usable_key(&env.anthropic_api_key))
            .or_else(|| usable_key(&env.claude_api_key))
            .or_else(|| usable_key(&env.oxo_flow_api_key)),
        ProviderKind::OpenAi | ProviderKind::OpenAiResponses => {
            usable_key(&env.openai_api_key).or_else(|| usable_key(&env.oxo_flow_api_key))
        }
        ProviderKind::DeepSeek => {
            usable_key(&env.deepseek_api_key).or_else(|| usable_key(&env.oxo_flow_api_key))
        }
        // Ollama is keyless by design.
        ProviderKind::Ollama => None,
    };
    let key = explicit.or(from_env)?;
    let trimmed = key.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Environment-tier key lookup for callers outside this module (#948
/// P2-3): the same canonical chain as `create_provider_in`, exposed so
/// config resolution no longer retypes the per-provider variable lists.
///
/// Returns `None` for Ollama (keyless by design) and when no credential
/// survives the trim-blank contract.
pub fn env_api_key(kind: ProviderKind) -> Option<String> {
    env_credential(kind, None, &EnvSnapshot::from_process_env())
}

/// Create a provider from environment variables or persisted config.
pub fn create_provider_from_env() -> Result<AiProvider, AiError> {
    create_provider_from_env_in(&EnvSnapshot::from_process_env())
}

/// [`create_provider_from_env`] against an explicit environment snapshot.
fn create_provider_from_env_in(env: &EnvSnapshot) -> Result<AiProvider, AiError> {
    let provider_str = env.oxo_flow_provider.clone().unwrap_or_default();
    let saved = load_ai_config();
    let saved_tuple = saved.as_ref().map(|saved| {
        (
            saved.provider.as_str(),
            saved.api_key.as_str(),
            saved.api_url.as_str(),
            saved.model.as_str(),
        )
    });
    let saved_temperature = saved.as_ref().and_then(|saved| saved.temperature);
    resolve_provider_with_temperature(&provider_str, saved_tuple, saved_temperature, env)
}

/// Create a provider from a resolved AI config chain.
///
/// This is the RB-14 fix seam: the CLI resolves the documented chain
/// (`AiConfig::resolve_chain_with_env` — defaults → global file → env →
/// project → workflow → CLI) FIRST and then builds the provider from the
/// resolved [`ProviderKind`] and model, instead of constructing the provider
/// from the environment before the chain is known.
///
/// Precedence contract:
///
/// - A tier that explicitly selected a provider (`config.provider_explicit`)
///   wins over `OXO_FLOW_AI_PROVIDER`, the saved config file, and
///   auto-detection. `OXO_FLOW_AI_PROVIDER=disabled` is still a hard pin.
/// - With no explicit provider selection, the canonical environment → saved
///   config → auto-detection chain chooses the backend (zero-config setups
///   keep working) and the resolved `model` / `api_url` are applied on top.
/// - The credential is always resolved for the FINAL kind: a saved key is
///   reused only when the saved provider matches the selected kind, so a
///   workflow that switches provider cannot send another provider's key to a
///   different origin.
pub fn create_provider_from_config_chain(
    config: &crate::config::AiConfig,
    saved: Option<&crate::config::AiConfig>,
) -> Result<AiProvider, AiError> {
    create_provider_from_config_in(config, saved, &EnvSnapshot::from_process_env())
}

/// Testable core of [`create_provider_from_config_chain`].
fn create_provider_from_config_in(
    config: &crate::config::AiConfig,
    saved: Option<&crate::config::AiConfig>,
    env: &EnvSnapshot,
) -> Result<AiProvider, AiError> {
    let provider_env = env.oxo_flow_provider.as_deref().unwrap_or_default().trim();
    // The explicit off switch outranks every tier, including a workflow
    // that names a provider.
    if provider_name_is_disabled(provider_env) {
        return Ok(AiProvider::Noop);
    }
    // An explicit workflow/project selection wins over a typo'd env value,
    // but the typo must not be silent (RB-14 review).
    warn_if_provider_env_invalid(provider_env);
    if config.provider_explicit {
        // Credential precedence mirrors the config tiers: an environment
        // credential for the final kind outranks the saved one (global file
        // is the lowest tier). A saved key is reused only when it belongs to
        // the same provider — never for a kind a higher tier switched to.
        let saved_key = saved
            .filter(|s| s.provider == config.provider)
            .and_then(|s| s.api_key.clone());
        let credential = env_credential(config.provider, None, env).or(saved_key);
        return create_provider_in(
            config.provider,
            credential,
            config.api_url.clone(),
            config.model.clone(),
            env,
        )
        .map(|provider| provider.with_temperature(config.temperature));
    }
    // No tier selected a provider: let the canonical env → saved →
    // detection chain decide, then apply the chain's model/endpoint and
    // sampling temperature. The saved-config tier carries its persisted
    // temperature; an explicit chain temperature overrides it.
    let saved_tuple = saved.map(|s| {
        (
            s.provider.as_str(),
            s.api_key.as_deref().unwrap_or(""),
            s.api_url.as_deref().unwrap_or(""),
            s.model.as_deref().unwrap_or(""),
        )
    });
    let saved_temperature = saved.and_then(|s| s.temperature);
    let provider =
        resolve_provider_with_temperature(provider_env, saved_tuple, saved_temperature, env)?
            .with_config_overrides(None, config.api_url.clone(), config.model.clone())?;
    Ok(match config.temperature {
        Some(temperature) => provider.with_temperature(Some(temperature)),
        None => provider,
    })
}

/// Whether an `OXO_FLOW_AI_PROVIDER` value is the explicit off switch
/// (case-insensitive, matching the provider-kind parse).
///
/// One predicate for every tier: the provider-resolution core pins on it,
/// [`provider_pinned_disabled`] exposes the process-level pin to surfaces
/// that load persisted config afterwards, and `AiConfig::from_env` derives
/// `enabled` from it.
pub fn provider_name_is_disabled(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("disabled")
}

/// Whether an environment variable value counts as set under the "empty
/// means unset" contract (issue #1700): `None`, `""`, and whitespace-only
/// all mean unset. Web tier gates use this instead of raw `is_ok()` so a
/// blank `OLLAMA_HOST=` or `OXO_FLOW_AI_PROVIDER=""` export is treated as
/// unset.
pub fn env_value_is_set(value: Option<&str>) -> bool {
    value.is_some_and(|value| !value.trim().is_empty())
}

/// Trimmed, non-blank `OXO_FLOW_AI_PROVIDER` from the process environment.
fn provider_env_from_process() -> Option<String> {
    std::env::var("OXO_FLOW_AI_PROVIDER")
        .ok()
        .and_then(|value| trimmed_non_empty(&value))
}

/// The provider kind explicitly selected by `OXO_FLOW_AI_PROVIDER`, when
/// the variable names a real provider. Blank, padded-blank, `disabled`, and
/// typo values return `None`. Used by the web platform config tier to yield
/// to an explicit environment provider without being blocked by an
/// auto-detected credential (which is not an explicit selection).
pub fn explicit_env_provider() -> Option<ProviderKind> {
    let value = provider_env_from_process()?;
    if provider_name_is_disabled(&value) {
        return None;
    }
    value.parse::<ProviderKind>().ok()
}

/// Whether this process was started with `OXO_FLOW_AI_PROVIDER=disabled`
/// (trimmed/case-insensitive).
///
/// The pin outranks every persisted tier — `~/.oxo-flow/ai_config.json`,
/// the web platform config file, and DB-persisted settings. Those tiers may
/// reconfigure credentials/endpoint/model for any other provider value, but
/// they must never resurrect AI the operator explicitly turned off.
pub fn provider_pinned_disabled() -> bool {
    provider_env_from_process().is_some_and(|value| provider_name_is_disabled(&value))
}

/// Whether `OXO_FLOW_AI_PROVIDER` is non-empty, is not the off switch, and
/// names no provider kind (a typo like `cluade`). The single predicate both
/// resolution paths use, so a typo is never silently treated as unset.
fn provider_env_is_invalid(value: &str) -> bool {
    let value = value.trim();
    !value.is_empty() && !provider_name_is_disabled(value) && value.parse::<ProviderKind>().is_err()
}

/// Warn when the env provider value is a typo while an explicit
/// workflow/project selection wins. Shared with the env/saved/detection
/// fallback so a higher-tier selection cannot make the misconfiguration
/// silent (RB-14 review). The value is still ignored.
fn warn_if_provider_env_invalid(provider_env: &str) {
    let provider_env = provider_env.trim();
    if provider_env_is_invalid(provider_env) {
        tracing::warn!(
            "OXO_FLOW_AI_PROVIDER='{}' is not a known provider (expected claude, openai, openai-responses, deepseek, or ollama) — ignoring it",
            provider_env
        );
    }
}

/// Test-only wrapper preserving the historical four-field signature; the
/// production paths call [`resolve_provider_with_temperature`].
#[cfg(test)]
fn resolve_provider(
    provider_env: &str,
    saved: Option<(&str, &str, &str, &str)>,
    env: &EnvSnapshot,
) -> Result<AiProvider, AiError> {
    resolve_provider_with_temperature(provider_env, saved, None, env)
}

/// Pure provider-resolution core: the env provider string, an optional
/// persisted config, and an environment-variable snapshot.
///
/// Split from the env/file I/O so the precedence contract is unit-testable
/// without process-global env mutation (this crate forbids unsafe, and
/// edition-2024 env mutation requires it). Precedence:
///
/// 1. `OXO_FLOW_AI_PROVIDER=disabled` — explicit opt-out, wins over
///    everything (issue #142 M10).
/// 2. Non-empty `OXO_FLOW_AI_PROVIDER` naming a known provider.
/// 3. Persisted config (`ai_config.json`) with a stored key.
/// 4. **Auto-detection** from the standard per-provider credential
///    variables — zero-config setup for users whose shell already exports
///    e.g. `ANTHROPIC_AUTH_TOKEN` + `ANTHROPIC_BASE_URL` (gateway
///    deployments) or `OPENAI_API_KEY` + `OPENAI_BASE_URL`
///    (openai-compatible endpoints).
/// 5. Noop — nothing usable found.
///
/// Claude wins detection ties because Anthropic-shaped gateways
/// (`ANTHROPIC_BASE_URL`) are the dominant oxo-flow deployment shape.
///
/// `saved_temperature` is applied only when tier 3 (saved config) wins;
/// env-selected and auto-detected providers ignore it (issue #1702).
fn resolve_provider_with_temperature(
    provider_env: &str,
    saved: Option<(&str, &str, &str, &str)>,
    saved_temperature: Option<f64>,
    env: &EnvSnapshot,
) -> Result<AiProvider, AiError> {
    let provider_env = provider_env.trim();
    if provider_name_is_disabled(provider_env) {
        tracing::info!("AI provider disabled via OXO_FLOW_AI_PROVIDER=disabled");
        return Ok(AiProvider::Noop);
    }

    if !provider_env.is_empty()
        && let Ok(kind) = provider_env.parse::<ProviderKind>()
    {
        let provider = create_provider_in(kind, None, None, None, env)?;
        tracing::info!(
            "AI provider from env: {} (model: {})",
            provider.name(),
            provider.model().unwrap_or_else(|| "default".into())
        );
        return Ok(provider);
    }

    // A non-empty value that did not parse is almost certainly a typo
    // (`cluade`, `open-ai2`): say so instead of silently running the
    // detection/auto tiers as if the variable were unset (live-observed
    // confusion: an invalid name produced no signal at all). "disabled"
    // and parseable names never reach this point (early-returned above).
    if provider_env_is_invalid(provider_env) {
        tracing::warn!(
            "OXO_FLOW_AI_PROVIDER='{}' is not a known provider (expected claude, openai, openai-responses, deepseek, or ollama) — ignoring it and falling back to detection/config",
            provider_env
        );
    }

    // Fall back to persisted config
    if let Some((kind_str, api_key, api_url, model)) = saved
        && !kind_str.is_empty()
        && kind_str != "disabled"
        && let Ok(kind) = kind_str.parse::<ProviderKind>()
    {
        // A saved config with no key is an unfinished setup, not a working
        // provider: treat it as unconfigured so status probes do not fire
        // real (and guaranteed-failing) network calls on an empty key. The
        // env-detection tier below still gets a chance, so a half-saved
        // Settings experiment does not bury a working shell credential.
        if api_key.trim().is_empty() {
            tracing::info!(
                "AI provider {} saved without an API key — checking environment credentials",
                kind_str
            );
        } else {
            // Empty url/model fields normalize inside the factory itself
            // ("empty means unset"); no per-tier hand-copy here. Resolve
            // against the caller's captured `env` — the process-global
            // factory would make this tier depend on the operator's shell
            // (and made `make ci` fail when ANTHROPIC_BASE_URL was set).
            let provider = create_provider_in(
                kind,
                Some(api_key.to_string()),
                Some(api_url.to_string()),
                Some(model.to_string()),
                env,
            )?
            .with_temperature(saved_temperature);
            tracing::info!("AI provider from saved config: {}", provider.name());
            return Ok(provider);
        }
    }

    if let Some(provider) = detect_provider_from_env(env)? {
        return Ok(provider);
    }

    tracing::info!("AI provider disabled (set OXO_FLOW_AI_PROVIDER or configure via Settings)");
    Ok(AiProvider::Noop)
}

/// The provider kind the standard credential variables select, if any.
///
/// This is the detection order the runtime uses (Claude first, because
/// Anthropic-shaped gateways are the dominant deployment shape). Split out
/// from [`detect_provider_from_env`] so status surfaces that report the
/// ENVIRONMENT tier resolve the same kind without constructing a backend
/// or emitting auto-detection logs on every request.
fn detect_env_provider_kind(env: &EnvSnapshot) -> Option<ProviderKind> {
    // A credential only counts when it survives a trim: a whitespace-only
    // export is an unfinished setup, not a working backend, and letting it
    // win detection would bury a real credential for another provider.
    // Same trim-blank semantics as `usable_key` — call it so the two
    // cannot drift (the inline closure used to be a hand-copied mirror).
    let has_credential = |v: &Option<String>| usable_key(v).is_some();
    if has_credential(&env.anthropic_auth_token)
        || has_credential(&env.anthropic_api_key)
        || has_credential(&env.claude_api_key)
    {
        Some(ProviderKind::Claude)
    } else if has_credential(&env.openai_api_key) {
        Some(ProviderKind::OpenAi)
    } else if has_credential(&env.deepseek_api_key) {
        Some(ProviderKind::DeepSeek)
    } else if has_credential(&env.ollama_host) {
        Some(ProviderKind::Ollama)
    } else {
        None
    }
}

/// Zero-config detection tier: derive a provider from the standard
/// credential variables users (and gateway setups) already export in
/// their shell. Mirrors the web fallback chain's philosophy — never
/// invent a configuration the user did not signal (no phantom
/// localhost:11434 unless OLLAMA_HOST says otherwise).
fn detect_provider_from_env(env: &EnvSnapshot) -> Result<Option<AiProvider>, AiError> {
    let Some(kind) = detect_env_provider_kind(env) else {
        return Ok(None);
    };
    let provider = create_provider_in(kind, None, None, None, env)?;
    match kind {
        ProviderKind::Claude => tracing::info!(
            "AI provider auto-detected from ANTHROPIC_* env: {} (endpoint: {})",
            provider.name(),
            provider.api_url().unwrap_or_default()
        ),
        ProviderKind::OpenAi => tracing::info!(
            "AI provider auto-detected from OPENAI_API_KEY: {} (endpoint: {})",
            provider.name(),
            provider.api_url().unwrap_or_default()
        ),
        // Explicit-only: OPENAI_API_KEY auto-detects the Chat Completions
        // protocol (the historical default); the Responses API is selected
        // by naming `openai-responses` explicitly.
        ProviderKind::OpenAiResponses => tracing::info!(
            "AI provider auto-detected from OPENAI_API_KEY: {} (endpoint: {})",
            provider.name(),
            provider.api_url().unwrap_or_default()
        ),
        ProviderKind::DeepSeek => tracing::info!(
            "AI provider auto-detected from DEEPSEEK_API_KEY: {}",
            provider.name()
        ),
        ProviderKind::Ollama => tracing::info!(
            "AI provider auto-detected from OLLAMA_HOST: {} (endpoint: {})",
            provider.name(),
            provider.api_url().unwrap_or_default()
        ),
    }
    Ok(Some(provider))
}

/// The environment tier's provider metadata: which provider the process
/// environment selects and the model/endpoint overrides it supplies.
///
/// This deliberately reports only ENV-SUPPLIED values — never a provider's
/// built-in default model or endpoint — so a status surface cannot
/// misattribute a default to the environment. Persisted tiers are out of
/// scope here: callers combine this with DB rows to show the documented
/// user → server → environment chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvProviderTier {
    pub provider: String,
    pub model: Option<String>,
    pub api_url: Option<String>,
}

/// Resolve [`EnvProviderTier`] from the live process environment.
///
/// Precedence matches the runtime factory's `create_provider_in`: an explicit
/// `OXO_FLOW_AI_PROVIDER` wins (a typo falls through to credential
/// detection, exactly like the runtime), otherwise the standard credential
/// variables auto-detect a provider. `OXO_FLOW_AI_PROVIDER=disabled`
/// reports the pin as `provider: "disabled"`. `None` means the environment
/// supplies no provider selection at all (an invalid explicit name with no
/// detectable credentials also resolves to `None`).
pub fn env_provider_tier() -> Option<EnvProviderTier> {
    env_provider_tier_from(&EnvSnapshot::from_process_env())
}

/// [`env_provider_tier`] against an explicit environment snapshot (the
/// testable core; env mutation is process-global otherwise).
fn env_provider_tier_from(env: &EnvSnapshot) -> Option<EnvProviderTier> {
    let provider_env = env.oxo_flow_provider.as_deref().unwrap_or_default().trim();
    if provider_name_is_disabled(provider_env) {
        return Some(EnvProviderTier {
            provider: "disabled".to_string(),
            model: None,
            api_url: None,
        });
    }
    // `create_provider_in` applies `OXO_FLOW_AI_MODEL`/`_API_URL` before the
    // provider-specific variable, so the reported tier uses the same order.
    let kind = provider_env
        .parse::<ProviderKind>()
        .ok()
        .or_else(|| detect_env_provider_kind(env))?;
    let model = usable_value(&env.oxo_flow_model).or_else(|| match kind {
        ProviderKind::Claude => usable_value(&env.anthropic_model),
        ProviderKind::OpenAi | ProviderKind::OpenAiResponses => usable_value(&env.openai_model),
        ProviderKind::DeepSeek => None,
        ProviderKind::Ollama => usable_value(&env.ollama_model),
    });
    let api_url = usable_value(&env.oxo_flow_api_url).or_else(|| match kind {
        ProviderKind::Claude => usable_value(&env.anthropic_base_url),
        ProviderKind::OpenAi | ProviderKind::OpenAiResponses => usable_value(&env.openai_base_url),
        ProviderKind::DeepSeek => usable_value(&env.deepseek_base_url),
        ProviderKind::Ollama => usable_value(&env.ollama_host),
    });
    Some(EnvProviderTier {
        provider: kind.as_str().to_string(),
        model,
        api_url,
    })
}

/// Snapshot of every environment variable the resolution tiers read.
/// Built once by `create_provider_from_env` so tests can drive the pure
/// `resolve_provider` without touching process-global state.
///
/// NOTE: the snapshot itself is private; outside callers use
/// [`env_api_key`] (or `create_provider`), which rebuild it from the
/// process env.
#[derive(Debug, Default, Clone)]
struct EnvSnapshot {
    /// `OXO_FLOW_AI_PROVIDER` — the env tier's provider selection (also the
    /// `disabled` pin). Kept in the snapshot so every precedence decision is
    /// driven by the same captured environment.
    oxo_flow_provider: Option<String>,
    anthropic_auth_token: Option<String>,
    anthropic_api_key: Option<String>,
    claude_api_key: Option<String>,
    anthropic_base_url: Option<String>,
    anthropic_model: Option<String>,
    openai_api_key: Option<String>,
    openai_base_url: Option<String>,
    openai_model: Option<String>,
    deepseek_api_key: Option<String>,
    deepseek_base_url: Option<String>,
    ollama_host: Option<String>,
    ollama_model: Option<String>,
    oxo_flow_api_key: Option<String>,
    oxo_flow_api_url: Option<String>,
    oxo_flow_model: Option<String>,
}

impl EnvSnapshot {
    /// Read the live process environment.
    fn from_process_env() -> Self {
        let get = |k: &str| std::env::var(k).ok();
        Self {
            oxo_flow_provider: get("OXO_FLOW_AI_PROVIDER"),
            anthropic_auth_token: get("ANTHROPIC_AUTH_TOKEN"),
            anthropic_api_key: get("ANTHROPIC_API_KEY"),
            claude_api_key: get("CLAUDE_API_KEY"),
            anthropic_base_url: get("ANTHROPIC_BASE_URL"),
            anthropic_model: get("ANTHROPIC_MODEL"),
            openai_api_key: get("OPENAI_API_KEY"),
            openai_base_url: get("OPENAI_BASE_URL"),
            openai_model: get("OPENAI_MODEL"),
            deepseek_api_key: get("DEEPSEEK_API_KEY"),
            deepseek_base_url: get("DEEPSEEK_BASE_URL"),
            ollama_host: get("OLLAMA_HOST"),
            ollama_model: get("OLLAMA_MODEL"),
            oxo_flow_api_key: get("OXO_FLOW_AI_API_KEY"),
            oxo_flow_api_url: get("OXO_FLOW_AI_API_URL"),
            oxo_flow_model: get("OXO_FLOW_AI_MODEL"),
        }
    }
}

// ── Config persistence ─────────────────────────────────────────────────────

/// Environment variable that redirects the AI config file to an explicit
/// path (`OXO_FLOW_AI_CONFIG`).
///
/// This is the hermetic knob for tests and CI: without it, every save lands
/// in `$HOME/.oxo-flow/ai_config.json`, so an in-process web test that
/// updates AI settings silently overwrites the operator's real credential
/// (the incident this override exists to prevent). An empty value is
/// treated as unset. A relative path anchors to the process cwd.
pub const AI_CONFIG_OVERRIDE_ENV: &str = "OXO_FLOW_AI_CONFIG";

/// The explicit file path from [`AI_CONFIG_OVERRIDE_ENV`], when set.
fn ai_config_override() -> Option<std::path::PathBuf> {
    let value = std::env::var_os(AI_CONFIG_OVERRIDE_ENV)?;
    if value.is_empty() {
        return None;
    }
    Some(std::path::PathBuf::from(value))
}

/// Canonical AI config path — `$HOME/.oxo-flow/ai_config.json` (matches the
/// `AiConfig` loader docs in config.rs and the skills dir convention),
/// unless [`AI_CONFIG_OVERRIDE_ENV`] names an explicit file.
///
/// The override is authoritative: when set, it is used for both reads and
/// writes, and the legacy migration fallback is skipped so a redirected
/// caller can never pick up (or be confused by) a `$HOME`-scoped file.
/// The legacy `~/.config/oxo-flow/ai_config.json` location is still READ
/// as a migration fallback (see `legacy_ai_config_path`) until the
/// user's next `ai setup` rewrites it.
pub fn ai_config_path() -> std::path::PathBuf {
    if let Some(path) = ai_config_override() {
        return path;
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(home)
        .join(".oxo-flow")
        .join("ai_config.json")
}

/// Pre-unification location (v0.12 and earlier): the runtime read
/// `~/.config/oxo-flow/ai_config.json` while the documented path was
/// `~/.oxo-flow/ai_config.json` — providers silently ignored files
/// written to the documented location.
fn legacy_ai_config_path() -> std::path::PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    std::path::PathBuf::from(home)
        .join(".config")
        .join("oxo-flow")
        .join("ai_config.json")
}

/// Persisted AI configuration loaded from `ai_config.json`.
///
/// Empty strings mean the field was absent. `temperature` is `None` when
/// absent or invalid (a hand-edited out-of-range value is ignored with a
/// warning by [`load_ai_config`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SavedAiConfig {
    pub provider: String,
    pub api_key: String,
    pub api_url: String,
    pub model: String,
    pub temperature: Option<f64>,
}

/// Write the CLI AI config file (`oxo-flow ai setup`). Web-originated
/// reconfiguration never calls this — it persists only the sampling
/// `temperature` via `persist_sampling_temperature` (issue #1785).
pub fn save_ai_config(
    kind: &str,
    api_key: Option<&str>,
    api_url: Option<&str>,
    model: Option<&str>,
    temperature: Option<f64>,
) {
    save_ai_config_to(
        &ai_config_path(),
        kind,
        api_key,
        api_url,
        model,
        temperature,
    );
}

/// Persist ONLY the sampling `temperature` field of the CLI AI config file
/// (issue #1785).
///
/// Web-originated registry reconfiguration (settings saves, DB restore, the
/// platform `[ai]` tier) owns the sampling temperature but never the CLI's
/// `provider`, `api_url`, `model`, or `api_key`: this writer never writes or
/// clears any of those fields.
///
/// - `Some(value)`: an existing JSON object keeps every other field as
///   stored and only `"temperature"` is set (an already-equal value leaves
///   the file untouched); a missing file is created atomically as a
///   temperature-only config whose empty `provider` reads back as "no saved
///   provider tier". An invalid temperature warns and leaves the file alone.
/// - `None`: clears a stored non-null temperature to `null` without touching
///   any other field; a missing file is never created.
/// - A file that exists but cannot be read or parsed as a JSON object is
///   logged and left untouched (same policy as [`load_ai_config_from`]).
pub(crate) fn persist_sampling_temperature(temperature: Option<f64>) {
    // Write to the file readers actually resolve: a legacy `~/.config` file
    // must not be shadowed by a freshly created temperature-only canonical
    // file (which would read as "no saved provider tier").
    let path = resolved_ai_config_path().unwrap_or_else(ai_config_path);
    persist_sampling_temperature_at(&path, temperature);
}

/// [`persist_sampling_temperature`] against an explicit path (testable
/// without touching `$HOME`).
fn persist_sampling_temperature_at(path: &std::path::Path, temperature: Option<f64>) {
    if let Some(value) = temperature
        && !is_valid_temperature(value)
    {
        tracing::warn!(
            "Ignoring invalid AI temperature {value} for {} (must be a finite number between {} and {})",
            path.display(),
            crate::config::MIN_AI_TEMPERATURE,
            crate::config::MAX_AI_TEMPERATURE
        );
        return;
    }
    let existing = match std::fs::read_to_string(path) {
        Ok(existing) => existing,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let Some(value) = temperature else {
                return;
            };
            let config = serde_json::json!({
                "provider": "",
                "api_key": "",
                "api_url": "",
                "model": "",
                "temperature": value,
            });
            write_ai_config_json(path, &config);
            return;
        }
        Err(error) => {
            tracing::warn!(
                "AI config file {} exists but cannot be read ({error}); leaving it untouched",
                path.display()
            );
            return;
        }
    };
    let mut json: serde_json::Value = match serde_json::from_str(&existing) {
        Ok(json) => json,
        Err(error) => {
            tracing::warn!(
                "AI config file {} is not valid JSON ({error}); leaving it untouched — re-run 'oxo-flow ai setup' to rewrite it",
                path.display()
            );
            return;
        }
    };
    let Some(object) = json.as_object_mut() else {
        tracing::warn!(
            "AI config file {} is not a JSON object; leaving it untouched",
            path.display()
        );
        return;
    };
    match temperature {
        Some(value) => {
            if object
                .get("temperature")
                .and_then(|current| current.as_f64())
                == Some(value)
            {
                return;
            }
            object.insert("temperature".to_string(), serde_json::json!(value));
        }
        None => {
            if !object
                .get("temperature")
                .is_some_and(|current| !current.is_null())
            {
                return;
            }
            object.insert("temperature".to_string(), serde_json::Value::Null);
        }
    }
    write_ai_config_json(path, &json);
}

/// How a persisted config write treats the stored sampling temperature.
#[derive(Debug, Clone, Copy, PartialEq)]
enum StoredTemperature {
    /// Keep the persisted temperature (a field-less save).
    Keep,
    /// Write this value; `None` clears it (`null`).
    Replace(Option<f64>),
}

/// [`save_ai_config`] against an explicit path (testable without touching
/// `$HOME`).
///
/// `api_key: None` keeps the stored key only while the stored config names
/// the same provider: a runtime reconfiguration (`AI::reconfigure`) that
/// carries no key must not destroy a credential the user saved earlier for
/// that provider, but switching providers must never leave one vendor's
/// credential under another provider's name (issue #1702 review). Pass
/// `Some("")` to clear it deliberately.
///
/// `temperature: None` keeps the stored temperature: a CLI/`ai setup` save
/// has no temperature field and must not reset the platform/workflow value.
/// An invalid temperature is ignored with a warning and also keeps the
/// stored value.
fn save_ai_config_to(
    path: &std::path::Path,
    kind: &str,
    api_key: Option<&str>,
    api_url: Option<&str>,
    model: Option<&str>,
    temperature: Option<f64>,
) {
    let stored_temperature = match temperature {
        Some(value) if is_valid_temperature(value) => StoredTemperature::Replace(Some(value)),
        Some(value) => {
            tracing::warn!(
                "Ignoring invalid AI temperature {value} for {} (must be a finite number between {} and {})",
                path.display(),
                crate::config::MIN_AI_TEMPERATURE,
                crate::config::MAX_AI_TEMPERATURE
            );
            StoredTemperature::Keep
        }
        None => StoredTemperature::Keep,
    };
    save_ai_config_to_with(path, kind, api_key, api_url, model, stored_temperature);
}

/// [`save_ai_config_to`] with an explicit temperature policy.
fn save_ai_config_to_with(
    path: &std::path::Path,
    kind: &str,
    api_key: Option<&str>,
    api_url: Option<&str>,
    model: Option<&str>,
    temperature: StoredTemperature,
) {
    let api_key = match api_key {
        Some(key) => key.to_string(),
        None if stored_provider_matches(path, kind) => read_stored_api_key(path),
        None => String::new(),
    };
    let temperature = match temperature {
        StoredTemperature::Keep => read_stored_temperature(path),
        StoredTemperature::Replace(value) => value.filter(|value| is_valid_temperature(*value)),
    };
    let config = serde_json::json!({
        "provider": kind,
        "api_key": api_key,
        "api_url": api_url.unwrap_or(""),
        "model": model.unwrap_or(""),
        "temperature": temperature,
    });
    write_ai_config_json(path, &config);
}

/// Serialize `config` and atomically replace `path` with it.
///
/// The JSON is written to a sibling temp file created owner-only and
/// exclusively (`O_CREAT|O_EXCL`, so a pre-planted symlink/file is never
/// opened) and then renamed over `path`, so a crash or a concurrent reader
/// never observes a truncated config (the failure mode `load_ai_config`
/// warns about; issue #1703). On Unix the parent directory is fsynced after
/// the rename to make the replacement durable.
fn write_ai_config_json(path: &std::path::Path, config: &serde_json::Value) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let Ok(json) = serde_json::to_string_pretty(config) else {
        tracing::warn!("Failed to serialize AI config for {}", path.display());
        return;
    };

    let tmp = match write_private_temp_config(path, json.as_bytes()) {
        Ok(tmp) => tmp,
        Err(e) => {
            tracing::warn!("Failed to create AI config at {}: {e}", path.display());
            return;
        }
    };
    let renamed = match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        // `std::fs::rename` refuses to replace an existing destination on
        // Windows; remove + retry there only for the replace-conflict error
        // kinds, never for sharing/lock errors (which used to delete a good
        // config before a failed retry).
        #[cfg(windows)]
        Err(error) if path.exists() && rename_conflict_is_replaceable(&error) => {
            replace_existing_config(&tmp, path)
        }
        Err(e) => Err(e),
    };
    match renamed {
        Ok(()) => {
            sync_parent_dir(path);
            tracing::info!("AI config saved to {}", path.display());
        }
        Err(e) => {
            tracing::warn!("Failed to write AI config to {}: {e}", path.display());
            remove_temp_file(&tmp);
        }
    }
}

/// Whether a failed rename over an existing destination is the Windows
/// replace conflict (`AlreadyExists`/`PermissionDenied`), as opposed to a
/// sharing/lock/AV/other error where deleting the destination would risk
/// losing the user's saved config.
#[cfg(any(windows, test))]
fn rename_conflict_is_replaceable(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::PermissionDenied
    )
}

/// Windows fallback for replacing an existing config: back up the previous
/// bytes, remove the destination, rename the temp file into place, and
/// restore the backup if the retry fails.
#[cfg(windows)]
fn replace_existing_config(tmp: &std::path::Path, path: &std::path::Path) -> std::io::Result<()> {
    let previous = std::fs::read(path)?;
    std::fs::remove_file(path)?;
    match std::fs::rename(tmp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            if let Err(restore_error) = restore_config_bytes(path, &previous) {
                tracing::warn!(
                    "Failed to restore previous AI config {} after rename failure: {restore_error}",
                    path.display()
                );
            }
            Err(error)
        }
    }
}

/// Restore `bytes` to `path` after a failed replace: write a fresh owner-only
/// temp file and rename it into place, so a failed write or rename never
/// leaves an empty or truncated config at the destination (issue #1702
/// review). The destination is absent when the Windows fallback calls this
/// (`replace_existing_config` removed it), so the rename lands in one step.
#[cfg(any(windows, test))]
fn restore_config_bytes(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = write_private_temp_config(path, bytes)?;
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            remove_temp_file(&tmp);
            Err(error)
        }
    }
}

/// Fsync the directory entry holding `path` after a rename on Unix, so the
/// replacement survives a crash. Best-effort: a directory fsync failure is
/// reported, never silently swallowed, but the config was already renamed.
#[cfg(unix)]
fn sync_parent_dir(path: &std::path::Path) {
    let Some(parent) = path.parent() else {
        return;
    };
    let dir = if parent.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        parent
    };
    match std::fs::File::open(dir) {
        Ok(handle) => {
            if let Err(error) = handle.sync_all() {
                tracing::warn!(
                    "Failed to fsync AI config directory {}: {error}",
                    dir.display()
                );
            }
        }
        Err(error) => {
            tracing::warn!(
                "Failed to open AI config directory {} for fsync: {error}",
                dir.display()
            );
        }
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &std::path::Path) {}

/// Sibling temp path for the atomic config write — same directory (so the
/// rename stays on one filesystem) and unique per process + call.
fn temp_ai_config_path(path: &std::path::Path) -> std::path::PathBuf {
    static TEMP_CONFIG_SEQUENCE: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("ai_config.json");
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let sequence = TEMP_CONFIG_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_name = format!(".{file_name}.tmp-{}-{nanos}-{sequence}", std::process::id());
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => std::path::PathBuf::from(tmp_name),
    }
}

/// Write `bytes` to a freshly and exclusively created owner-only temp file
/// beside `path`. Retries with a new unique name when a pre-planted file or
/// symlink occupies the generated name (`AlreadyExists`).
fn write_private_temp_config(
    path: &std::path::Path,
    bytes: &[u8],
) -> std::io::Result<std::path::PathBuf> {
    const TEMP_CONFIG_CREATE_ATTEMPTS: usize = 8;
    let mut last_error = None;
    for _ in 0..TEMP_CONFIG_CREATE_ATTEMPTS {
        let tmp = temp_ai_config_path(path);
        match create_private_file(&tmp) {
            Ok(mut file) => {
                let result = write_private_bytes(&mut file, &tmp, bytes);
                drop(file);
                if let Err(error) = result {
                    remove_temp_file(&tmp);
                    return Err(error);
                }
                return Ok(tmp);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_error = Some(error);
            }
            Err(error) => return Err(error),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "failed to create a unique AI config temp file",
        )
    }))
}

/// Write `bytes` to a freshly created owner-only file handle. The file holds
/// a live API key in plaintext, so it is created `0600` (no world-readable
/// window) and narrowed again in case the platform ignored the create mode;
/// a chmod failure is reported rather than swallowed.
fn write_private_bytes(
    file: &mut std::fs::File,
    path: &std::path::Path,
    bytes: &[u8],
) -> std::io::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = file.set_permissions(std::fs::Permissions::from_mode(0o600)) {
            tracing::warn!(
                "Failed to restrict AI config {} to owner-only: {e}",
                path.display()
            );
        }
    }
    file.write_all(bytes)?;
    file.sync_all()
}

fn remove_temp_file(path: &std::path::Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!("Failed to remove temp AI config {}: {e}", path.display());
    }
}

/// Create a fresh config file owner-only on unix (`0600` at creation — a
/// `File::create` + later `chmod` leaves the key world-readable until the
/// chmod lands). Uses `create_new` (`O_CREAT|O_EXCL`) so a pre-planted file
/// or symlink at the predictable temp path is refused, never opened or
/// truncated.
fn create_private_file(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn read_stored_json(path: &std::path::Path) -> Option<serde_json::Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
}

/// The api_key currently stored at `path` (empty when absent/unreadable).
fn read_stored_api_key(path: &std::path::Path) -> String {
    read_stored_json(path)
        .and_then(|json| json["api_key"].as_str().map(String::from))
        .unwrap_or_default()
}

/// The provider name currently stored at `path` (empty when absent/unreadable).
fn read_stored_provider(path: &std::path::Path) -> String {
    read_stored_json(path)
        .and_then(|json| json["provider"].as_str().map(String::from))
        .unwrap_or_default()
}

/// Whether a keyless save may keep the stored key: only when the stored
/// config names the same provider (trimmed, case-insensitive). A provider
/// switch must never persist one vendor's credential under another
/// provider's name (issue #1702 review).
fn stored_provider_matches(path: &std::path::Path, kind: &str) -> bool {
    let stored = read_stored_provider(path);
    let stored = stored.trim();
    !stored.is_empty() && stored.eq_ignore_ascii_case(kind.trim())
}

/// The valid temperature currently stored at `path`, if any.
fn read_stored_temperature(path: &std::path::Path) -> Option<f64> {
    read_stored_json(path)
        .and_then(|json| json.get("temperature").and_then(|value| value.as_f64()))
        .filter(|temperature| is_valid_temperature(*temperature))
}

/// Clear a persisted temperature while leaving provider, credential,
/// endpoint, and model untouched — including in a temperature-only file
/// whose `provider` is empty (`persist_sampling_temperature(Some(..))` on a
/// missing file creates one; issue #1785). A no-op when the file has no
/// temperature (never creates a file just to clear). The platform config
/// tier calls this when its authoritative temperature is unset.
pub(crate) fn clear_persisted_temperature() {
    persist_sampling_temperature(None);
}

/// The config file to read: the canonical path when it exists, else the
/// legacy path when that exists (migration — see [`ai_config_path`] docs).
/// Single source for the fallback so every reader sees the same file.
pub fn resolved_ai_config_path() -> Option<std::path::PathBuf> {
    let path = ai_config_path();
    if path.exists() {
        return Some(path);
    }
    // An explicit override is authoritative: never fall back to a
    // `$HOME`-scoped legacy file the caller redirected away from.
    if ai_config_override().is_some() {
        return None;
    }
    let legacy = legacy_ai_config_path();
    if legacy.exists() {
        tracing::info!(
            "reading legacy AI config at {} (run 'oxo-flow ai setup' to migrate)",
            legacy.display()
        );
        Some(legacy)
    } else {
        None
    }
}

/// Read and parse the persisted AI config at an explicit path.
fn load_ai_config_from(path: &std::path::Path) -> Option<SavedAiConfig> {
    // A file that exists but cannot be read or parsed must say so: a
    // truncated JSON (the exact failure mode the atomic rename in
    // `save_ai_config_to` guards against on the write side) or a typo'd
    // provider name otherwise makes
    // the whole saved-config tier vanish silently and resolution falls
    // through to detection/Noop with no signal.
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) => {
            tracing::warn!(
                "AI config file {} exists but cannot be read ({error}); ignoring it",
                path.display()
            );
            return None;
        }
    };
    let json: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(json) => json,
        Err(error) => {
            tracing::warn!(
                "AI config file {} is not valid JSON ({error}); ignoring it — re-run 'oxo-flow ai setup' to rewrite it",
                path.display()
            );
            return None;
        }
    };
    let temperature = match json.get("temperature") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => match value.as_f64() {
            Some(temperature) if is_valid_temperature(temperature) => Some(temperature),
            Some(temperature) => {
                tracing::warn!(
                    "AI config file {} has temperature {temperature} outside the valid range ({}..={}); ignoring it",
                    path.display(),
                    crate::config::MIN_AI_TEMPERATURE,
                    crate::config::MAX_AI_TEMPERATURE
                );
                None
            }
            None => {
                tracing::warn!(
                    "AI config file {} has non-numeric temperature {value}; ignoring it",
                    path.display()
                );
                None
            }
        },
    };
    Some(SavedAiConfig {
        provider: json["provider"].as_str().unwrap_or("").to_string(),
        api_key: json["api_key"].as_str().unwrap_or("").to_string(),
        api_url: json["api_url"].as_str().unwrap_or("").to_string(),
        model: json["model"].as_str().unwrap_or("").to_string(),
        temperature,
    })
}

/// Read the persisted AI config (`provider`, `api_key`, `api_url`, `model`,
/// and validated `temperature`). Empty strings mean the field was absent.
/// Canonical path first, with the pre-unification location still honored as
/// a migration fallback (see [`ai_config_path`]).
pub fn load_ai_config() -> Option<SavedAiConfig> {
    let path = resolved_ai_config_path()?;
    load_ai_config_from(&path)
}

// ── ProviderConfig ─────────────────────────────────────────────────────────

/// Runtime configuration snapshot (no secrets).
#[derive(Debug, Clone)]
pub struct ProviderConfig {
    pub provider: String,
    pub api_url: Option<String>,
    pub model: Option<String>,
    pub is_configured: bool,
}

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Resolve a provider in tests where a successful client build is
    /// guaranteed; the failure path is tested separately through
    /// [`provider_http_client_with`].
    fn resolve_ok(
        provider_env: &str,
        saved: Option<(&str, &str, &str, &str)>,
        env: &EnvSnapshot,
    ) -> AiProvider {
        resolve_provider(provider_env, saved, env).expect("resolve provider in test")
    }

    /// Config-chain construction for tests (same fallible production core).
    fn config_chain_provider(
        config: &crate::config::AiConfig,
        saved: Option<&crate::config::AiConfig>,
        env: &EnvSnapshot,
    ) -> AiProvider {
        create_provider_from_config_in(config, saved, env).expect("build provider from config")
    }

    /// Adapt a static test request to the factory-based retry API. Test
    /// bodies are byte-reusable, so `try_clone` is total here.
    fn replayable(request: reqwest::RequestBuilder) -> impl Fn() -> reqwest::RequestBuilder {
        move || {
            request
                .try_clone()
                .expect("static test request bodies are replayable")
        }
    }

    /// Read one HTTP/1.1 request off `stream`, returning its body. The retry
    /// tests assert the replay transmits byte-identical payloads.
    fn read_request_body(stream: &mut std::net::TcpStream) -> String {
        use std::io::Read;

        let mut received = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => return String::new(),
                Ok(read) => received.extend_from_slice(&chunk[..read]),
            }
            let Some(head_end) = received.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let head = String::from_utf8_lossy(&received[..head_end]);
            let content_length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let body_start = head_end + 4;
            while received.len() < body_start + content_length {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => received.extend_from_slice(&chunk[..read]),
                }
            }
            return String::from_utf8_lossy(&received[body_start..]).into_owned();
        }
    }

    #[test]
    fn max_tokens_env_override_parses_strictly() {
        // Thinking backends burn the default budget on reasoning blocks and
        // truncate before the answer (GLM produced empty text at 4096); the
        // default is calibrated above that ceiling (16384) and the env
        // override must accept only clean positive integers, otherwise
        // falling back to that default.
        assert_eq!(parse_max_tokens(Some("16384")), 16384);
        assert_eq!(parse_max_tokens(Some(" 8192 ")), 8192);
        assert_eq!(parse_max_tokens(Some("0")), 16384);
        assert_eq!(parse_max_tokens(Some("-1")), 16384);
        assert_eq!(parse_max_tokens(Some("abc")), 16384);
        assert_eq!(parse_max_tokens(Some("")), 16384);
        assert_eq!(parse_max_tokens(None), 16384);
    }

    #[test]
    fn context_tokens_env_parses_strictly() {
        // Same shape as parse_max_tokens but None-on-invalid (clamping
        // disabled), because a mistyped window must never silently shrink
        // the output budget on a model that needs the full ceiling.
        assert_eq!(parse_context_tokens(Some("131072")), Some(131072));
        assert_eq!(parse_context_tokens(Some(" 229376 ")), Some(229376));
        assert_eq!(parse_context_tokens(Some("0")), None);
        assert_eq!(parse_context_tokens(Some("-1")), None);
        assert_eq!(parse_context_tokens(Some("abc")), None);
        assert_eq!(parse_context_tokens(Some("")), None);
        assert_eq!(parse_context_tokens(None), None);
    }

    #[test]
    fn explicit_max_tokens_parse_is_none_unless_positive_and_clean() {
        // The OpenAI-compatible path sends max_tokens only for an explicit,
        // valid value; invalid text is ignored (with a one-time warning) so
        // a typo cannot silently impose a budget.
        assert_eq!(parse_positive_tokens(Some("32000")), Some(32_000));
        assert_eq!(parse_positive_tokens(Some(" 8192 ")), Some(8192));
        assert_eq!(parse_positive_tokens(Some("0")), None);
        assert_eq!(parse_positive_tokens(Some("-1")), None);
        assert_eq!(parse_positive_tokens(Some("abc")), None);
        assert_eq!(parse_positive_tokens(Some("")), None);
        assert_eq!(parse_positive_tokens(None), None);
    }

    #[test]
    fn clamp_keeps_configured_budget_when_room_allows() {
        // ~99000 estimated input inside a 229376 window leaves ample room
        // for the full 32000 configured budget.
        assert_eq!(clamp_max_tokens(32000, 99_073, Some(229376)), 32000);
    }

    #[test]
    fn clamp_reproduces_the_field_incident() {
        // The reported failure: 99073 input tokens estimated, 32000
        // requested, window actually 131072. With the ~1.5× safety factor
        // the estimate reads ~148610 — over the window — so the budget
        // floors at 1024 and the request is at least well-formed; the
        // server-side 400 then drives compress-and-retry. Without a
        // context window declared the configured budget is untouched.
        assert_eq!(clamp_max_tokens(32000, 99_073, Some(131072)), 1024);
        assert_eq!(clamp_max_tokens(32000, 99_073, None), 32000);
    }

    #[test]
    fn clamp_scales_between_floor_and_configured() {
        // available = limit − 4096 margin − 1.5×estimate. Room for 2000
        // after margin+safety → clamped to 2000, not to the floor;
        // room ≥ configured stays at the configured value.
        assert_eq!(clamp_max_tokens(32000, 60_000, Some(96_096)), 2000);
        assert_eq!(clamp_max_tokens(32000, 60_000, Some(126_096)), 32000);
    }

    #[test]
    fn estimate_text_tokens_is_monotone_and_nonzero() {
        assert!(estimate_text_tokens("") >= 1);
        assert!(estimate_text_tokens("hello world") > estimate_text_tokens("hello"));
        // CJK: 5 chars = 5 UTF-16 units → ceil(5/4) = 2 tokens — never 0.
        assert_eq!(estimate_text_tokens("生成工作流"), 2);
        assert!(estimate_text_tokens("生成工作流生成工作流生成工作流生成工作流") > 1);
    }

    #[test]
    fn build_body_clamps_max_tokens_under_declared_window() {
        // End-to-end through build_body: a large transcript inside a small
        // declared window yields a shrunken max_tokens instead of the
        // configured 32000 that would trip the server's 400.
        let backend = ClaudeBackend::new(
            "test-key".to_string(),
            Some("glm-4.7".to_string()),
            Some("http://localhost:1234".to_string()),
        )
        .expect("build claude test backend");
        let filler = "x".repeat(400_000); // ~100k tokens at 4 chars/token
        let messages = vec![
            Message::system("You are a pipeline generator."),
            Message::user(&filler),
        ];
        let tools = vec![ToolDef {
            name: "emit_toml".to_string(),
            description: "emit the pipeline".to_string(),
            parameters: serde_json::json!({"type": "object"}),
        }];
        let body = backend.build_body_with_budget(&messages, &tools, 32_000, Some(131_072));
        let max_tokens = body["max_tokens"].as_u64().unwrap();
        assert!(
            max_tokens < 32_000,
            "expected clamped budget, got {max_tokens}"
        );
        assert!(
            max_tokens >= 1024,
            "budget must stay well-formed, got {max_tokens}"
        );
        assert_eq!(body["tools"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn openai_body_omits_max_tokens_unless_explicitly_configured() {
        // The historical contract: unset OXO_FLOW_AI_MAX_TOKENS means no
        // max_tokens field on an OpenAI-compatible request, even when a
        // context window is declared (there is no budget to clamp).
        let backend = OpenAiBackend::new(
            "test-key".to_string(),
            Some("qwen3.8-flash-next-nothink".to_string()),
            Some("http://localhost:1234/v1".to_string()),
        )
        .expect("build openai test backend");
        let messages = vec![Message::user("generate a pipeline")];
        let body = backend.build_body_with_budget(&messages, &[], None, Some(131_072));
        assert!(
            body.get("max_tokens").is_none(),
            "unset max-token knob must omit the field: {body}"
        );
    }

    #[test]
    fn openai_body_sends_the_explicit_max_tokens_budget() {
        // An explicit OXO_FLOW_AI_MAX_TOKENS is honored on the
        // OpenAI-compatible path instead of being warned away as
        // Claude-only (the live proxy incident).
        let backend = OpenAiBackend::new(
            "test-key".to_string(),
            Some("qwen3.8-flash-next-nothink".to_string()),
            Some("http://localhost:1234/v1".to_string()),
        )
        .expect("build openai test backend");
        let messages = vec![Message::user("generate a pipeline")];
        let body = backend.build_body_with_budget(&messages, &[], Some(32_000), None);
        assert_eq!(
            body["max_tokens"].as_u64(),
            Some(32_000),
            "the configured output budget must reach the wire: {body}"
        );
    }

    #[test]
    fn openai_body_clamps_max_tokens_under_declared_window() {
        // Same estimator/clamp as the Claude path: a large transcript inside
        // a declared 131072 window shrinks the 32000 budget instead of
        // sending a request the endpoint rejects with HTTP 400.
        let backend = OpenAiBackend::new(
            "test-key".to_string(),
            Some("qwen3.8-flash-next-nothink".to_string()),
            Some("http://localhost:1234/v1".to_string()),
        )
        .expect("build openai test backend");
        let filler = "x".repeat(400_000); // ~100k tokens at 4 chars/token
        let messages = vec![Message::user(&filler)];
        let body = backend.build_body_with_budget(&messages, &[], Some(32_000), Some(131_072));
        let max_tokens = body["max_tokens"].as_u64().unwrap();
        assert!(
            max_tokens < 32_000,
            "expected clamped budget, got {max_tokens}"
        );
        assert!(
            max_tokens >= 1024,
            "budget must stay well-formed, got {max_tokens}"
        );
    }

    #[test]
    fn timeout_env_override_parses_strictly() {
        // Same contract as the max_tokens override: clean positive integers
        // only, 300s fallback (a measured thinking round ran 145s).
        assert_eq!(parse_timeout_secs(Some("600")), 600);
        assert_eq!(parse_timeout_secs(Some(" 90 ")), 90);
        assert_eq!(parse_timeout_secs(Some("0")), 300);
        assert_eq!(parse_timeout_secs(Some("x")), 300);
        assert_eq!(parse_timeout_secs(None), 300);
    }

    #[test]
    fn provider_http_client_failure_returns_a_sanitized_error_instead_of_panicking() {
        // Issue #1609: provider construction runs on the web request path.
        // Both timeout-bearing build attempts fail here; the old code
        // panicked. The returned error must be sanitized — no URL and no
        // credential from the underlying builder failure may leak.
        let mut attempts = 0;
        let result: Result<reqwest::Client, AiError> = provider_http_client_with(|| {
            attempts += 1;
            Err::<reqwest::Client, &str>(
                "TLS init failed for https://api.example.com/v1 key=sk-secret",
            )
        });
        assert_eq!(attempts, 2, "the timeout-bearing build is retried once");
        let error = result.expect_err("both attempts failing must return an error, not panic");
        assert!(matches!(error, AiError::Config { .. }), "{error:?}");
        let display = error.to_string();
        let reason = error.attribution_reason();
        for text in [&display, &reason] {
            assert!(!text.contains("api.example.com"), "{text}");
            assert!(!text.contains("sk-secret"), "{text}");
            assert!(!text.contains("http"), "{text}");
        }
        assert!(display.contains("HTTP client"), "{display}");
    }

    #[test]
    fn provider_http_client_success_path_makes_one_attempt() {
        let mut attempts = 0;
        let result = provider_http_client_with(|| -> Result<reqwest::Client, String> {
            attempts += 1;
            reqwest::Client::builder()
                .connect_timeout(PROVIDER_CONNECT_TIMEOUT)
                .timeout(std::time::Duration::from_secs(1))
                .build()
                .map_err(|e| e.to_string())
        });
        assert!(result.is_ok(), "a timeout-bearing client must build");
        assert_eq!(attempts, 1, "success on the first attempt skips retry");
    }

    #[test]
    fn provider_http_client_retries_once_then_returns_the_client() {
        let mut attempts = 0;
        let result = provider_http_client_with(|| -> Result<reqwest::Client, String> {
            attempts += 1;
            if attempts == 1 {
                return Err("transient first build failure".to_string());
            }
            reqwest::Client::builder()
                .connect_timeout(PROVIDER_CONNECT_TIMEOUT)
                .timeout(std::time::Duration::from_secs(1))
                .build()
                .map_err(|e| e.to_string())
        });
        assert_eq!(attempts, 2);
        assert!(
            result.is_ok(),
            "second attempt succeeds with timeouts intact"
        );
    }

    #[tokio::test]
    async fn provider_http_client_never_follows_redirects() {
        // Issue #1779: a public endpoint answering 3xx must not turn a
        // provider POST into a same-origin probe of an internal target.
        // Serve a 302 to a second local listener and assert the provider
        // client returns the 302 itself and the redirect target is never hit.
        use std::io::Write;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let target_port = target.local_addr().unwrap().port();
        let target_hits = Arc::new(AtomicUsize::new(0));
        let hits = target_hits.clone();
        std::thread::spawn(move || {
            for stream in target.incoming() {
                let Ok(mut stream) = stream else { break };
                hits.fetch_add(1, Ordering::SeqCst);
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nOK",
                );
            }
        });

        let front = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let front_port = front.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in front.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut scratch = [0u8; 1024];
                use std::io::Read;
                let _ = stream.read(&mut scratch);
                let response = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{target_port}/admin\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let client = provider_http_client().expect("provider client");
        let response = client
            .post(format!("http://127.0.0.1:{front_port}/v1/chat/completions"))
            .body("{}")
            .send()
            .await
            .expect("request reaches the front listener");
        assert_eq!(
            response.status().as_u16(),
            302,
            "the provider client must surface the redirect response, not follow it"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            target_hits.load(Ordering::SeqCst),
            0,
            "the redirect target must never be contacted"
        );
    }

    #[tokio::test]
    async fn transport_retry_replays_the_identical_json_body() {
        // Issue #1040 B8: the first attempt dies with an empty-body 503 (the
        // gateway-outage signature) and the retry must replay the SAME
        // buffered body bytes. The old clone-inside-the-loop shape surfaced
        // "request body is not replayable for retry" instead of retrying
        // (verified red against a streaming body before this fix).
        use std::io::Write;
        use std::sync::{Arc, Mutex};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let bodies = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen = bodies.clone();
        std::thread::spawn(move || {
            let responses = [
                "HTTP/1.1 503 Service Unavailable\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            ];
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                seen.lock().unwrap().push(read_request_body(&mut stream));
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let url = format!("http://127.0.0.1:{port}/v1/messages");
        let client = reqwest::Client::new();
        let request = json_post(
            &client,
            &url,
            &[("x-test-header", "kept-on-every-attempt".to_string())],
            &serde_json::json!({
                "model": "test-model",
                "messages": [{"role": "user", "content": "hello"}],
            }),
            "test",
        )
        .unwrap();

        let backoffs = [std::time::Duration::from_millis(1)];
        let (status, _, json) = send_with_retry(request, "test", None, &backoffs, |resp| {
            resp.json::<serde_json::Value>()
        })
        .await
        .unwrap();

        assert!(status.is_success());
        assert_eq!(json, serde_json::json!({}));
        let bodies = bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2, "exactly one replay");
        assert_eq!(
            bodies[0], bodies[1],
            "the retry must replay the identical body bytes"
        );
        assert!(bodies[0].contains("\"model\":\"test-model\""));
    }

    #[tokio::test]
    async fn transport_retry_exhausts_connection_failures_into_retry_exhausted() {
        // Connection-refused is the benchmark's observed transport flake
        // class: the send path must retry through the backoff budget and
        // then report the total attempt count, not a bare provider error.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener); // nothing listens now — connects are refused

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        // Pass-through decode, as the streaming site uses: only the send
        // half is under test here.
        let err = send_with_retry(
            replayable(request),
            "test",
            None,
            &backoffs,
            |resp| async move { Ok::<_, reqwest::Error>(resp) },
        )
        .await
        .unwrap_err();

        match err {
            AiError::RetryExhausted { attempts, message } => {
                assert_eq!(attempts, backoffs.len() as u32 + 1);
                assert!(
                    message.contains("error sending request"),
                    "unexpected message: {message}"
                );
            }
            other => panic!("expected RetryExhausted, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn transport_retry_skips_timeouts() {
        // A timed-out request would deterministically re-timeout on retry —
        // the remedy is the documented OXO_FLOW_AI_TIMEOUT_SECS knob — so a
        // timeout must surface as-is instead of burning the retry budget.
        // (reqwest classifies timeouts under is_request(), the same kind as
        // the transient "error sending request" — the exclusion guard is
        // what keeps them apart.)
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            // Accept and hold the connection open without ever responding.
            let (_stream, _) = listener.accept().unwrap();
            std::thread::sleep(std::time::Duration::from_secs(5));
        });

        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(100))
            .build()
            .unwrap();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let err = send_with_retry(
            replayable(request),
            "test",
            None,
            &backoffs,
            |resp| async move { Ok::<_, reqwest::Error>(resp) },
        )
        .await
        .unwrap_err();

        assert!(
            matches!(err, AiError::Timeout { .. }),
            "timeouts must not be retried, got {err:?}"
        );
    }

    /// Tiny local HTTP server answering up to `responses.len()` requests in
    /// order and counting every accepted connection. The non-blocking accept
    /// loop lets a no-retry test stop and join the thread even when later
    /// responses are never requested.
    fn spawn_sequence_server(
        responses: &[&'static str],
        hits: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> (u16, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        use std::sync::atomic::Ordering;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let responses = responses.to_vec();
        let handle = std::thread::spawn(move || {
            for response in responses {
                loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            stream.set_nonblocking(false).unwrap();
                            hits.fetch_add(1, Ordering::SeqCst);
                            let mut buf = [0u8; 1024];
                            let _ = stream.read(&mut buf); // drain the request head
                            let _ = stream.write_all(response.as_bytes());
                            break;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        Err(_) => return,
                    }
                }
            }
        });
        (port, handle)
    }

    /// Knock-off OpenAI Responses API success body carrying a single text
    /// message with the given `output_text` content.
    fn responses_text_body(text: &str) -> String {
        serde_json::json!({
            "id": "resp_test",
            "object": "response",
            "status": "completed",
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": text, "annotations": []}]
            }],
            "usage": {
                "input_tokens": 12,
                "output_tokens": 7,
                "input_tokens_details": {"cached_tokens": 4},
                "output_tokens_details": {"reasoning_tokens": 0}
            }
        })
        .to_string()
    }

    /// One captured HTTP exchange: request head + body and the response the
    /// mock wrote back. Used by the Responses API mock tests, which inspect
    /// both the request line (path) and the JSON payload.
    #[derive(Clone, Debug)]
    struct CapturedExchange {
        request_head: String,
        body: String,
    }

    impl CapturedExchange {
        fn request_path(&self) -> &str {
            self.request_head
                .lines()
                .next()
                .and_then(|line| line.split_whitespace().nth(1))
                .unwrap_or("")
        }
    }

    /// Serve `count` requests, capturing every request head+body and replying
    /// with the matching canned HTTP response (status line + headers + body
    /// already formatted). Unlike `spawn_sequence_server` this reads the FULL
    /// request body before replying, so the caller can assert on the JSON
    /// sent on the wire. Each request is answered sequentially (one at a
    /// time), matching the synchronous two-turn flows under test.
    fn spawn_capturing_server(
        responses: Vec<String>,
    ) -> (u16, std::thread::JoinHandle<Vec<CapturedExchange>>) {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return captured;
                };
                let mut received = Vec::new();
                let mut chunk = [0u8; 1024];
                loop {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => received.extend_from_slice(&chunk[..read]),
                    }
                    let Some(head_end) = received.windows(4).position(|w| w == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&received[..head_end]).into_owned();
                    let content_length = head
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    let body_start = head_end + 4;
                    while received.len() < body_start + content_length {
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(read) => received.extend_from_slice(&chunk[..read]),
                        }
                    }
                    let body = String::from_utf8_lossy(&received[body_start..]).into_owned();
                    captured.push(CapturedExchange {
                        request_head: head,
                        body,
                    });
                    let _ = stream.write_all(response.as_bytes());
                    break;
                }
            }
            captured
        });
        (port, handle)
    }

    /// Format a minimal HTTP/1.1 JSON response for [`spawn_capturing_server`].
    fn http_json_response(status: u16, reason: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    /// Format a 200 JSON response carrying `body`.
    fn http_ok(body: &str) -> String {
        http_json_response(200, "OK", body)
    }

    #[tokio::test]
    async fn garbled_success_body_is_sent_once_and_marked_billed() {
        // Issue #1607: a 200 whose body fails to decode may belong to a
        // completion the provider already generated and billed. The request
        // must be sent exactly once: the second response is valid, so a
        // replay would silently turn this failure into a success and pay
        // twice. It must surface as a billed InvalidResponse keeping the
        // "response parse failed" prefix.
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (port, server) = spawn_sequence_server(
            &[
                // Headers claim JSON; the body is not decodable as JSON.
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 8\r\nconnection: close\r\n\r\nnot-json",
                // A retry would receive this valid response and mask the bug.
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            ],
            hits.clone(),
            stop.clone(),
        );

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let err = send_with_retry(replayable(request), "test", None, &backoffs, |resp| {
            resp.json::<serde_json::Value>()
        })
        .await
        .unwrap_err();

        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "a 2xx decode failure must be sent exactly once, never retried"
        );
        stop.store(true, Ordering::SeqCst);
        server.join().expect("sequence server thread");
        assert!(
            err.may_have_billed(),
            "a 2xx decode failure may have billed: {err:?}"
        );
        match &err {
            AiError::InvalidResponse { message } => {
                assert!(
                    message.contains("response parse failed"),
                    "unexpected message: {message}"
                );
            }
            other => panic!("expected InvalidResponse, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn truncated_success_body_is_sent_once_and_marked_billed() {
        // Issue #1607: a 200 whose declared Content-Length is never satisfied
        // (the connection closes mid-body) surfaces as a body/decode error,
        // not invalid JSON. Receiving 2xx headers means the provider may
        // already have completed and billed, so fail closed: no replay, and
        // the billed InvalidResponse classification.
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (port, server) = spawn_sequence_server(
            &[
                // Content-Length promises 100 bytes; only a prefix is sent.
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\nconnection: close\r\n\r\n{\"partial\":",
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            ],
            hits.clone(),
            stop.clone(),
        );

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let err = send_with_retry(replayable(request), "test", None, &backoffs, |resp| {
            resp.json::<serde_json::Value>()
        })
        .await
        .unwrap_err();

        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "a truncated 2xx body must be sent exactly once, never retried"
        );
        stop.store(true, Ordering::SeqCst);
        server.join().expect("sequence server thread");
        assert!(
            err.may_have_billed(),
            "a truncated 2xx body may have billed: {err:?}"
        );
        assert!(
            matches!(err, AiError::InvalidResponse { .. }),
            "expected InvalidResponse, got {err:?}"
        );
    }

    #[tokio::test]
    async fn success_body_read_timeout_preserves_timeout_classification() {
        // reqwest flags a body-read timeout as BOTH is_timeout() and
        // is_decode(). A 2xx response whose body stalls after the headers must
        // stay in the Timeout class (504 AI_TIMEOUT / fallthrough semantics)
        // with a timeout-framed message — and still must not be retried.
        use std::io::{Read, Write};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let hits_for_server = hits.clone();
        let stop_for_server = stop.clone();
        let server = std::thread::spawn(move || {
            loop {
                if stop_for_server.load(Ordering::SeqCst) {
                    return;
                }
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let mut buf = [0u8; 1024];
                        let _ = stream.read(&mut buf); // drain the request head
                        // Headers + partial body; the connection then stalls
                        // without closing so the client's total timeout fires
                        // while reading the 2xx body.
                        let partial = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100\r\nconnection: close\r\n\r\n{\"partial\":";
                        let _ = stream.write_all(partial.as_bytes());
                        hits_for_server.fetch_add(1, Ordering::SeqCst);
                        while !stop_for_server.load(Ordering::SeqCst) {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        return;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                    Err(_) => return,
                }
            }
        });

        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_millis(300))
            .build()
            .unwrap();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let err = send_with_retry(replayable(request), "test", None, &backoffs, |resp| {
            resp.json::<serde_json::Value>()
        })
        .await
        .unwrap_err();

        stop.store(true, Ordering::SeqCst);
        server.join().expect("stalled-body server thread");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "a timed-out 2xx body must not be retried"
        );
        assert!(
            err.is_timeout(),
            "2xx body-read timeout must preserve Timeout semantics: {err:?}"
        );
        match &err {
            AiError::Timeout { message, .. } => {
                assert!(
                    message.contains("request timed out"),
                    "unexpected message: {message}"
                );
                assert!(
                    !message.contains("response parse failed"),
                    "a timeout must not be framed as a parse failure: {message}"
                );
            }
            other => panic!("expected Timeout, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn truncated_non_2xx_body_is_retried_then_second_response_succeeds() {
        // reqwest reports a truncated error-response body read as a decode
        // error (is_decode, not is_body). Because the status is non-2xx the
        // provider never billed a completion, so the request stays retryable
        // like any transient transport failure (issue #1607).
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (port, server) = spawn_sequence_server(
            &[
                // 502 error body promises 100 bytes; only a prefix is sent.
                "HTTP/1.1 502 Bad Gateway\r\ncontent-type: text/html\r\ncontent-length: 100\r\nconnection: close\r\n\r\n<html>truncated",
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            ],
            hits.clone(),
            stop.clone(),
        );

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let (status, _, json) =
            send_with_retry(replayable(request), "test", None, &backoffs, |resp| {
                resp.json::<serde_json::Value>()
            })
            .await
            .unwrap();

        stop.store(true, Ordering::SeqCst);
        server.join().expect("sequence server thread");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            2,
            "a truncated non-2xx error body must be retried once"
        );
        assert!(status.is_success());
        assert_eq!(json, serde_json::json!({}));
    }

    #[tokio::test]
    async fn http_error_status_with_undecodable_body_is_never_retried() {
        // A 429 (or 401) answering with an empty/HTML body fails .json()
        // with a decode error — but the status carries provider semantics,
        // so the request must not be replayed against the rate-limited
        // endpoint, and the surfaced message must name the real status
        // instead of masking it as a flaky parse.
        use std::io::{Read, Write};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits_for_server = hits.clone();
        std::thread::spawn(move || {
            let response = "HTTP/1.1 429 Too Many Requests\r\ncontent-type: text/html\r\ncontent-length: 5\r\nconnection: close\r\n\r\noops!";
            if let Ok((mut stream, _)) = listener.accept() {
                hits_for_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let err = send_with_retry(replayable(request), "test", None, &backoffs, |resp| {
            resp.json::<serde_json::Value>()
        })
        .await
        .unwrap_err();

        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "the 429 must not be replayed"
        );
        // The status carries provider semantics even when the body is an
        // undecodable HTML page — the surfaced error must be the
        // RateLimited classification (engaging Retry-After handling), not
        // a generic parse failure.
        match err {
            AiError::RateLimited { .. } => {}
            other => panic!("expected RateLimited, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn gateway_empty_502_retries_then_succeeds() {
        // The observed school-proxy flake: a 502 with a zero-byte body.
        // Nothing in it carries provider semantics, so the request is
        // replayed and the next attempt succeeds.
        use std::io::{Read, Write};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits_for_server = hits.clone();
        std::thread::spawn(move || {
            let responses = [
                "HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            ];
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                hits_for_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let (status, _, json) =
            send_with_retry(replayable(request), "test", None, &backoffs, |resp| {
                resp.json::<serde_json::Value>()
            })
            .await
            .unwrap();

        assert_eq!(hits.load(Ordering::SeqCst), 2, "exactly one replay");
        assert!(status.is_success());
        assert_eq!(json, serde_json::json!({}));
    }

    #[tokio::test]
    async fn gateway_empty_502_replays_streaming_pass_through() {
        // The streaming call site hands the raw response to its caller,
        // so the empty-body classification must happen inside the retry
        // scope — not in the decoder, which never sees the error body.
        use std::io::{Read, Write};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits_for_server = hits.clone();
        std::thread::spawn(move || {
            let responses = [
                "HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\ndata: {}\n\n",
            ];
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                hits_for_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let (status, _, resp) = send_with_retry(
            replayable(request),
            "test",
            None,
            &backoffs,
            |resp| async move { Ok::<_, reqwest::Error>(resp) },
        )
        .await
        .unwrap();

        assert_eq!(hits.load(Ordering::SeqCst), 2, "exactly one replay");
        assert!(status.is_success());
        assert_eq!(resp.text().await.unwrap(), "data: {}\n\n");
    }

    #[tokio::test]
    async fn gateway_persistent_empty_502_exhausts_with_user_guidance() {
        // When the gateway stays broken the error must say so in user
        // terms: what failed, how many tries were spent, and which knobs
        // to reach for — not a bare parse failure.
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let response =
                "HTTP/1.1 502 Bad Gateway\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
            while let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let err = send_with_retry(
            replayable(request),
            "test",
            None,
            &backoffs,
            |resp| async move { Ok::<_, reqwest::Error>(resp) },
        )
        .await
        .unwrap_err();

        match err {
            AiError::RetryExhausted { attempts, message } => {
                assert_eq!(attempts, backoffs.len() as u32 + 1);
                assert!(
                    message.contains("HTTP 502 Bad Gateway")
                        && message.contains("empty body")
                        && message.contains("ANTHROPIC_BASE_URL")
                        && message.contains("switch model/provider"),
                    "unexpected guidance: {message}"
                );
            }
            other => panic!("expected RetryExhausted, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn http_401_empty_body_is_not_retried() {
        // Auth failures must surface immediately even with an empty body:
        // replaying cannot fix credentials, and the endpoint may bill or
        // lock out on repeated hits.
        use std::io::{Read, Write};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits_for_server = hits.clone();
        std::thread::spawn(move || {
            let response =
                "HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
            if let Ok((mut stream, _)) = listener.accept() {
                hits_for_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let err = send_with_retry(replayable(request), "test", None, &backoffs, |resp| {
            resp.json::<serde_json::Value>()
        })
        .await
        .unwrap_err();

        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "the 401 must not be replayed"
        );
        // A 401 carries credential semantics even with an undecodable
        // body — the Auth classification is what lets callers print a
        // "check your key" hint instead of a parse failure.
        assert!(matches!(err, AiError::Auth { .. }), "got {err:?}");
    }

    #[tokio::test]
    async fn service_unavailable_with_json_body_is_not_retried() {
        // A 503 with a parseable provider payload (the proxy's
        // model_not_found) is a decision, not an outage — the caller gets
        // the status and body unchanged after a single attempt.
        use std::io::{Read, Write};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = Arc::new(AtomicUsize::new(0));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits_for_server = hits.clone();
        std::thread::spawn(move || {
            let body = r#"{"error":{"type":"model_not_found","message":"unknown model"}}"#;
            let response = format!(
                "HTTP/1.1 503 Service Unavailable\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            if let Ok((mut stream, _)) = listener.accept() {
                hits_for_server.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let _ = stream.write_all(response.as_bytes());
            }
        });

        let client = reqwest::Client::new();
        let request = client
            .post(format!("http://127.0.0.1:{port}/v1/messages"))
            .header("content-type", "application/json")
            .body(r#"{"x":1}"#);

        let backoffs = [std::time::Duration::from_millis(1)];
        let (status, _, json) =
            send_with_retry(replayable(request), "test", None, &backoffs, |resp| {
                resp.json::<serde_json::Value>()
            })
            .await
            .unwrap();

        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "the 503 must not be replayed"
        );
        assert_eq!(status, reqwest::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(json["error"]["type"], "model_not_found");
    }

    #[test]
    fn claude_response_concatenates_multiple_text_blocks() {
        // Claude can interleave blocks (text, tool_use, text). Overwriting
        // dropped every text block but the last — the model's reasoning
        // around a tool call disappeared from the response.
        let json = serde_json::json!({
            "content": [
                {"type": "text", "text": "Let me look at the workflow. "},
                {"type": "tool_use", "id": "tu_1", "name": "read_file",
                 "input": {"path": "main.oxoflow"}},
                {"type": "text", "text": "Then I will patch rule B."}
            ],
            "stop_reason": "tool_use",
            "usage": {"input_tokens": 10, "output_tokens": 20}
        });
        let parsed = parse_claude_response(&json).unwrap();
        assert_eq!(
            parsed.content.as_deref(),
            Some("Let me look at the workflow. Then I will patch rule B.")
        );
        assert_eq!(parsed.tool_calls.as_ref().map(|c| c.len()), Some(1));
    }

    #[test]
    fn provider_kind_parse() {
        assert_eq!(
            "claude".parse::<ProviderKind>().unwrap(),
            ProviderKind::Claude
        );
        assert_eq!(
            "openai".parse::<ProviderKind>().unwrap(),
            ProviderKind::OpenAi
        );
        assert_eq!(
            "openai-responses".parse::<ProviderKind>().unwrap(),
            ProviderKind::OpenAiResponses
        );
        // Canonical-only: no other spelling aliases the Responses provider
        // (only `open-ai` exists, for the chat-completions `openai` kind).
        assert!("openai-responses-api".parse::<ProviderKind>().is_err());
        assert!("responses".parse::<ProviderKind>().is_err());
        assert_eq!(
            "deepseek".parse::<ProviderKind>().unwrap(),
            ProviderKind::DeepSeek
        );
        assert_eq!(
            "ollama".parse::<ProviderKind>().unwrap(),
            ProviderKind::Ollama
        );
        // The wire/serde spelling is the canonical string, not a Rust-style
        // variant name.
        assert_eq!(
            serde_json::to_string(&ProviderKind::OpenAiResponses).unwrap(),
            "\"openai-responses\""
        );
        assert_eq!(
            serde_json::from_str::<ProviderKind>("\"openai-responses\"").unwrap(),
            ProviderKind::OpenAiResponses
        );
        assert_eq!(ProviderKind::OpenAiResponses.as_str(), "openai-responses");
        assert_eq!(
            format!("{}", ProviderKind::OpenAiResponses),
            "openai-responses"
        );
        assert_eq!(
            ProviderKind::OpenAiResponses.credential_env_hint(),
            "OPENAI_API_KEY"
        );
        // F6: the error type is AiError::Config (thiserror), not anyhow —
        // callers type-match instead of string-matching a DoubleError.
        match "invalid".parse::<ProviderKind>() {
            Err(AiError::Config { message }) => {
                assert!(message.contains("invalid"), "{message}");
                assert!(message.contains("Use 'claude'"), "{message}");
                assert!(
                    message.contains("openai-responses"),
                    "accepted names must list the Responses provider: {message}"
                );
            }
            other => panic!("expected AiError::Config, got {other:?}"),
        }
    }

    #[test]
    fn provider_kind_case_insensitive() {
        assert_eq!(
            "DeepSeek".parse::<ProviderKind>().unwrap(),
            ProviderKind::DeepSeek
        );
        assert_eq!(
            "CLAUDE".parse::<ProviderKind>().unwrap(),
            ProviderKind::Claude
        );
        assert_eq!(
            "OpenAI-Responses".parse::<ProviderKind>().unwrap(),
            ProviderKind::OpenAiResponses
        );
        assert_eq!(
            "OPENAI-RESPONSES".parse::<ProviderKind>().unwrap(),
            ProviderKind::OpenAiResponses
        );
    }

    #[test]
    fn mask_secret_redacts_key_echoed_in_error_body() {
        // Regression: openai-compatible endpoints reflect the bearer token
        // back inside the error body, and that text reached the terminal and
        // the session log.
        let key = "sk-fake-51b482c0abcd1234";
        let body = format!(
            r#"{{"error":{{"message":"Incorrect API key provided: {key}. You can find your key at https://api.openai.com."}}}}"#
        );
        let masked = mask_secret(&body, key);
        assert!(!masked.contains(key), "key must not survive: {masked}");
        assert!(masked.contains(MASKED_KEY));
        // Everything around the key stays readable.
        assert!(masked.contains("Incorrect API key provided:"));
        assert!(masked.contains("https://api.openai.com"));
    }

    #[test]
    fn mask_secret_masks_every_occurrence_and_keeps_other_text() {
        let key = "sk-fake-51b482c0abcd1234";
        let text = format!("auth failed for {key} (Bearer {key}) retrying");
        assert_eq!(
            mask_secret(&text, key),
            "auth failed for sk-*** (Bearer sk-***) retrying"
        );
        assert_eq!(
            mask_secret("HTTP 500: upstream unavailable", key),
            "HTTP 500: upstream unavailable"
        );
    }

    #[test]
    fn mask_secret_leaves_short_values_alone() {
        // Below MASK_MIN_KEY_LEN a mask would corrupt unrelated error text
        // while protecting nothing.
        assert_eq!(mask_secret("token abc present", "abc"), "token abc present");
        assert_eq!(mask_secret("any text", ""), "any text");
    }

    #[test]
    fn classified_error_carries_masked_body() {
        // The masking happens before classification, so every variant built
        // from the body (including Auth) carries masked text.
        let key = "sk-fake-51b482c0abcd1234";
        let body = format!("invalid key {key}");
        let err = classify_http_error("openai", 401, &body, Some(key));
        let rendered = err.to_string();
        assert!(!rendered.contains(key));
        assert!(rendered.contains(MASKED_KEY));
    }

    #[test]
    fn noop_provider_returns_error() {
        let provider = AiProvider::Noop;
        assert_eq!(provider.name(), "disabled");
    }

    #[test]
    fn env_disabled_wins_over_persisted_config() {
        // Regression (issue #142 M10): `OXO_FLOW_AI_PROVIDER=disabled`
        // used to skip the env branch and fall through to the persisted
        // provider — the explicit opt-out silently did nothing. The env
        // tier is the highest-precedence tier, so it must be able to turn
        // AI off even when a saved config exists.
        let saved = ("deepseek", "sk-test", "", "");
        let env = EnvSnapshot::default();
        assert!(
            matches!(resolve_ok("disabled", Some(saved), &env), AiProvider::Noop),
            "OXO_FLOW_AI_PROVIDER=disabled must win over a saved config"
        );
        // Case-insensitive, like the ProviderKind parse.
        assert!(
            matches!(resolve_ok("DISABLED", Some(saved), &env), AiProvider::Noop),
            "the disabled spelling must be case-insensitive"
        );
        // ...and over shell credentials too: an explicit opt-out must not
        // be resurrected by the auto-detection tier.
        let env_with_anthropic = EnvSnapshot {
            anthropic_auth_token: Some("sk-anon".into()),
            anthropic_base_url: Some("https://gw.example.com".into()),
            ..EnvSnapshot::default()
        };
        assert!(
            matches!(
                resolve_ok("disabled", None, &env_with_anthropic),
                AiProvider::Noop
            ),
            "disabled must win over auto-detectable credentials"
        );
    }

    #[test]
    fn disabled_predicate_is_case_insensitive_and_trimmed() {
        assert!(provider_name_is_disabled("disabled"));
        assert!(provider_name_is_disabled("DISABLED"));
        assert!(provider_name_is_disabled("Disabled"));
        assert!(provider_name_is_disabled(" disabled "));
        assert!(provider_name_is_disabled("\tdisabled\n"));
        assert!(!provider_name_is_disabled(""));
        assert!(!provider_name_is_disabled("   "));
        assert!(!provider_name_is_disabled("off"));
    }

    #[test]
    fn padded_disabled_env_switches_ai_off_instead_of_falling_through() {
        // Issue #1700: `OXO_FLOW_AI_PROVIDER=" disabled "` used to be
        // reported as an unknown provider and fall through to auto-detection,
        // so an explicit off switch failed open for padded values.
        let env = EnvSnapshot {
            oxo_flow_provider: Some(" disabled ".into()),
            openai_api_key: Some("sk-env-openai".into()),
            ..EnvSnapshot::default()
        };
        assert!(matches!(
            resolve_ok(" disabled ", None, &env),
            AiProvider::Noop
        ));
        let config = chain_config(ProviderKind::OpenAi, "gpt-4o");
        assert!(matches!(
            config_chain_provider(&config, None, &env),
            AiProvider::Noop
        ));
        let tier = env_provider_tier_from(&env).expect("padded disabled tier");
        assert_eq!(tier.provider, "disabled");
        let reason = degraded_reason_in(None, " disabled ");
        assert_eq!(reason.code, AI_DEGRADED_DISABLED_BY_ENV);
    }

    #[test]
    fn disabled_pin_survives_a_fully_valid_config_file() {
        // The operator's explicit off switch is pinned AFTER the saved
        // config tier: a complete, otherwise working provider section
        // (provider + key + endpoint + model) and shell credentials must
        // not resurrect AI.
        let saved = (
            "deepseek",
            "sk-live-config",
            "https://api.deepseek.com/v1",
            "deepseek-v4-pro",
        );
        let env = EnvSnapshot {
            deepseek_api_key: Some("sk-env-deepseek".into()),
            openai_api_key: Some("sk-env-openai".into()),
            anthropic_auth_token: Some("sk-env-anthropic".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("disabled", Some(saved), &env);
        assert!(matches!(provider, AiProvider::Noop));
        assert_eq!(provider.name(), "disabled");
        assert!(!provider.is_usable());
    }

    #[test]
    fn unset_env_applies_the_config_file_section() {
        // No regression: without the pin, the persisted config file still
        // supplies provider, credential, endpoint, and model.
        let saved = (
            "deepseek",
            "sk-saved",
            "http://127.0.0.1:9/v1",
            "saved-model",
        );
        let provider = resolve_ok("", Some(saved), &EnvSnapshot::default());
        assert_eq!(provider.name(), "deepseek");
        // The openai-compatible backend normalizes a /v1 base to its
        // chat-completions endpoint; the saved endpoint is honored.
        assert_eq!(
            provider.api_url().as_deref(),
            Some("http://127.0.0.1:9/v1/chat/completions")
        );
        assert_eq!(provider.model().as_deref(), Some("saved-model"));
    }

    #[test]
    fn env_provider_beats_the_config_file_model() {
        // Documented precedence: the env tier outranks the file, so neither
        // the saved provider kind nor its model/endpoint may leak into an
        // env-selected provider.
        let saved = (
            "claude",
            "sk-saved",
            "https://saved.example.com",
            "saved-model",
        );
        let env = EnvSnapshot {
            deepseek_api_key: Some("sk-env-deepseek".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("deepseek", Some(saved), &env);
        assert_eq!(provider.name(), "deepseek");
        assert_eq!(provider.model().as_deref(), Some(DEEPSEEK_DEFAULT_MODEL));
        assert_eq!(provider.api_url().as_deref(), Some(DEEPSEEK_API_URL));
    }

    #[test]
    fn env_absent_falls_back_to_saved_config() {
        let saved = ("deepseek", "sk-test", "", "");
        let env = EnvSnapshot::default();
        let provider = resolve_ok("", Some(saved), &env);
        assert_eq!(provider.name(), "deepseek");
        // No env, no config → Noop.
        assert!(matches!(resolve_ok("", None, &env), AiProvider::Noop));
    }

    #[test]
    fn empty_env_provider_still_names_provider_tier() {
        // `OXO_FLOW_AI_PROVIDER=""` (exported but empty — the common zshrc
        // leftover) must behave exactly like an unset variable.
        let saved = ("deepseek", "sk-test", "", "");
        let env = EnvSnapshot::default();
        assert_eq!(resolve_ok("", Some(saved), &env).name(), "deepseek");
    }

    #[test]
    fn invalid_env_provider_falls_through_to_detection() {
        // A non-empty but unparseable OXO_FLOW_AI_PROVIDER (a typo like
        // `cluade`) must not select the env tier: it falls through to
        // detection exactly as if unset. Behavior is unchanged; a WARN is
        // now logged so the misconfiguration is visible.
        let env = EnvSnapshot {
            anthropic_auth_token: Some("sk-gw".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(resolve_ok("nonsenseprovider", None, &env).name(), "claude");
        // "disabled" stays special-cased (Noop), not flagged as invalid.
        assert!(matches!(
            resolve_ok("disabled", None, &env),
            AiProvider::Noop
        ));
    }

    #[test]
    fn autodetect_claude_from_anthropic_gateway_shape() {
        // The canonical gateway deployment: shell exports ANTHROPIC_AUTH_TOKEN
        // + ANTHROPIC_BASE_URL (+ optional ANTHROPIC_MODEL). No
        // OXO_FLOW_AI_PROVIDER, no saved config — oxo-flow used to silently
        // disable AI here; it must now auto-detect claude with the gateway
        // URL and model.
        let env = EnvSnapshot {
            anthropic_auth_token: Some("sk-gw".into()),
            anthropic_base_url: Some("https://api.chat.example.edu.cn".into()),
            anthropic_model: Some("glm-4".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("", None, &env);
        assert_eq!(provider.name(), "claude");
        assert_eq!(provider.model().as_deref(), Some("glm-4"));
        let url = provider.api_url().expect("claude always has a url");
        // ClaudeBackend::new normalizes the bare gateway host to the
        // /v1/messages path.
        assert!(url.starts_with("https://api.chat.example.edu.cn"));
        assert!(url.ends_with("/v1/messages"));
    }

    #[test]
    fn autodetect_claude_key_var_fallback_chain() {
        // ANTHROPIC_API_KEY and CLAUDE_API_KEY also count as credentials
        // (parity with the web surface and the config loader).
        for (var, val) in [("anthropic_api_key", "sk-a"), ("claude_api_key", "sk-c")] {
            let env = EnvSnapshot {
                anthropic_api_key: (var == "anthropic_api_key").then(|| val.to_string()),
                claude_api_key: (var == "claude_api_key").then(|| val.to_string()),
                ..EnvSnapshot::default()
            };
            assert_eq!(
                resolve_ok("", None, &env).name(),
                "claude",
                "{var} must trigger claude auto-detection"
            );
        }
    }

    #[test]
    fn autodetect_openai_with_compatible_base_url() {
        let env = EnvSnapshot {
            openai_api_key: Some("sk-o".into()),
            openai_base_url: Some("https://gateway.example.com/v1".into()),
            openai_model: Some("qwen-max".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("", None, &env);
        assert_eq!(provider.name(), "openai");
        assert_eq!(provider.model().as_deref(), Some("qwen-max"));
        let url = provider.api_url().expect("openai url");
        assert!(url.ends_with("/chat/completions"), "got {url}");
    }

    #[test]
    fn autodetect_deepseek_and_ollama() {
        let deepseek = EnvSnapshot {
            deepseek_api_key: Some("sk-ds".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("", None, &deepseek);
        assert_eq!(provider.name(), "deepseek");
        assert_eq!(provider.model().as_deref(), Some(DEEPSEEK_DEFAULT_MODEL));

        // Ollama is keyless; OLLAMA_HOST is the explicit opt-in signal.
        let ollama = EnvSnapshot {
            ollama_host: Some("http://localhost:11434".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("", None, &ollama);
        assert_eq!(provider.name(), "ollama");
        let url = provider.api_url().expect("ollama url");
        assert!(url.ends_with("/api/chat"), "got {url}");

        // No OLLAMA_HOST → no phantom localhost daemon.
        assert!(matches!(
            resolve_ok("", None, &EnvSnapshot::default()),
            AiProvider::Noop
        ));
    }

    // ── OpenAI Responses factory / resolution wiring (issue #1888) ────────

    #[test]
    fn openai_responses_provider_requires_a_key_and_degrades_to_noop() {
        // Explicitly naming the provider with no credential is an unfinished
        // setup: Noop, never a guaranteed-401 backend.
        assert!(matches!(
            resolve_ok("openai-responses", None, &EnvSnapshot::default()),
            AiProvider::Noop
        ));
        // The generic OXO_FLOW_AI_API_KEY credential tier applies too.
        let env = EnvSnapshot {
            oxo_flow_api_key: Some("sk-generic".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("openai-responses", None, &env);
        assert_eq!(provider.name(), "openai-responses");
        match provider {
            AiProvider::OpenAiResponses(p) => assert_eq!(p.api_key, "sk-generic"),
            other => panic!("expected openai-responses, got {}", other.name()),
        }
    }

    #[test]
    fn openai_responses_provider_reads_the_openai_env_family() {
        // One OpenAI account, two protocols: OPENAI_API_KEY /
        // OPENAI_BASE_URL / OPENAI_MODEL feed the Responses backend exactly
        // as they feed the Chat Completions backend.
        let env = EnvSnapshot {
            openai_api_key: Some("sk-openai".into()),
            openai_base_url: Some("https://gw.example/v1".into()),
            openai_model: Some("qwen3.8-flash-next".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("openai-responses", None, &env);
        assert_eq!(provider.name(), "openai-responses");
        assert_eq!(provider.model().as_deref(), Some("qwen3.8-flash-next"));
        assert_eq!(
            provider.api_url().as_deref(),
            Some("https://gw.example/v1/responses"),
            "a /v1 base gains /responses for the Responses protocol"
        );

        // A complete /responses endpoint is kept verbatim.
        let env = EnvSnapshot {
            openai_api_key: Some("sk-openai".into()),
            openai_base_url: Some("https://api.openai.com/v1/responses".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("openai-responses", None, &env);
        assert_eq!(
            provider.api_url().as_deref(),
            Some("https://api.openai.com/v1/responses")
        );

        // Generic overrides outrank the provider-specific variables.
        let env = EnvSnapshot {
            openai_api_key: Some("sk-openai".into()),
            openai_base_url: Some("https://provider.example/v1".into()),
            openai_model: Some("provider-model".into()),
            oxo_flow_api_url: Some("https://generic.example/v1".into()),
            oxo_flow_model: Some("generic-model".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("openai-responses", None, &env);
        assert_eq!(provider.model().as_deref(), Some("generic-model"));
        assert_eq!(
            provider.api_url().as_deref(),
            Some("https://generic.example/v1/responses")
        );
    }

    #[test]
    fn openai_responses_is_explicit_only_in_env_detection() {
        // OPENAI_API_KEY alone keeps auto-detecting the Chat Completions
        // protocol (historical default). Responses requires naming it.
        let env = EnvSnapshot {
            openai_api_key: Some("sk-openai".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(resolve_ok("", None, &env).name(), "openai");
        assert_eq!(
            detect_env_provider_kind(&env),
            Some(ProviderKind::OpenAi),
            "detection order must not change"
        );
        // Through the explicit env var name it resolves to the new backend.
        let env = EnvSnapshot {
            oxo_flow_provider: Some("openai-responses".into()),
            openai_api_key: Some("sk-openai".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            resolve_ok("openai-responses", None, &env).name(),
            "openai-responses"
        );
        let tier = env_provider_tier_from(&env).expect("explicit env tier");
        assert_eq!(tier.provider, "openai-responses");
    }

    #[test]
    fn env_provider_tier_reports_openai_responses_variables() {
        let env = EnvSnapshot {
            oxo_flow_provider: Some("openai-responses".into()),
            openai_model: Some("qwen3.8-flash-next".into()),
            openai_base_url: Some("https://gw.example/v1".into()),
            ..EnvSnapshot::default()
        };
        let tier = env_provider_tier_from(&env).expect("env tier");
        assert_eq!(tier.provider, "openai-responses");
        assert_eq!(tier.model.as_deref(), Some("qwen3.8-flash-next"));
        assert_eq!(tier.api_url.as_deref(), Some("https://gw.example/v1"));
    }

    #[test]
    fn openai_responses_saved_tier_uses_its_own_credential_and_temperature() {
        // The saved tier carries the provider name, key, URL and model; the
        // Responses backend gets them and the saved temperature reaches its
        // build_body.
        let saved = (
            "openai-responses",
            "sk-saved",
            "https://saved.example/v1",
            "resp-model",
        );
        let provider =
            resolve_provider_with_temperature("", Some(saved), Some(0.4), &EnvSnapshot::default())
                .unwrap();
        assert_eq!(provider.name(), "openai-responses");
        assert_eq!(provider.model().as_deref(), Some("resp-model"));
        assert_eq!(
            provider.api_url().as_deref(),
            Some("https://saved.example/v1/responses")
        );
        match &provider {
            AiProvider::OpenAiResponses(backend) => {
                assert_eq!(backend.temperature, Some(0.4));
                assert_eq!(
                    backend.build_body(&[Message::user("hi")], &[])["temperature"],
                    0.4
                );
            }
            other => panic!("expected openai-responses, got {}", other.name()),
        }
    }

    #[test]
    fn openai_responses_and_openai_are_never_the_same_configuration() {
        // Same key/URL/model must not dedup a Responses backend against a
        // Chat Completions backend: they are different protocols (a fallback
        // chain must be free to try both).
        let responses = create_provider(
            ProviderKind::OpenAiResponses,
            Some("sk-test".into()),
            Some("https://gw.example/v1".into()),
            Some("m".into()),
        )
        .expect("build responses provider");
        let chat = create_provider(
            ProviderKind::OpenAi,
            Some("sk-test".into()),
            Some("https://gw.example/v1".into()),
            Some("m".into()),
        )
        .expect("build chat provider");
        assert!(!responses.same_configuration(&chat));
        assert!(!chat.same_configuration(&responses));

        let responses_same = create_provider(
            ProviderKind::OpenAiResponses,
            Some("sk-test".into()),
            Some("https://gw.example/v1".into()),
            Some("m".into()),
        )
        .expect("build second responses provider");
        assert!(responses.same_configuration(&responses_same));

        let responses_other_key = create_provider(
            ProviderKind::OpenAiResponses,
            Some("sk-other".into()),
            Some("https://gw.example/v1".into()),
            Some("m".into()),
        )
        .expect("build responses provider with other key");
        assert!(!responses.same_configuration(&responses_other_key));
    }

    #[test]
    fn openai_responses_with_config_overrides_preserves_protocol_and_temperature() {
        let provider = create_provider(
            ProviderKind::OpenAiResponses,
            Some("sk-env".into()),
            Some("https://env.example/v1".into()),
            Some("env-model".into()),
        )
        .expect("build responses provider")
        .with_temperature(Some(0.2));
        let overridden = provider
            .with_config_overrides(
                Some("sk-override".into()),
                Some("https://override.example/v1".into()),
                Some("override-model".into()),
            )
            .expect("apply overrides");
        match overridden {
            AiProvider::OpenAiResponses(backend) => {
                assert_eq!(backend.api_key, "sk-override");
                assert_eq!(backend.api_url, "https://override.example/v1/responses");
                assert_eq!(backend.model, "override-model");
                assert_eq!(backend.temperature, Some(0.2));
            }
            other => panic!("expected openai-responses, got {}", other.name()),
        }
        // Blank overrides are treated as absent ("empty means unset").
        let provider = create_provider(
            ProviderKind::OpenAiResponses,
            Some("sk-env".into()),
            Some("https://env.example/v1".into()),
            Some("env-model".into()),
        )
        .expect("build responses provider");
        let kept = provider
            .with_config_overrides(Some("  ".into()), Some(" ".into()), Some("".into()))
            .expect("blank overrides are unset");
        match kept {
            AiProvider::OpenAiResponses(backend) => {
                assert_eq!(backend.api_key, "sk-env");
                assert_eq!(backend.api_url, "https://env.example/v1/responses");
                assert_eq!(backend.model, "env-model");
            }
            other => panic!("expected openai-responses, got {}", other.name()),
        }
    }

    #[test]
    fn openai_responses_chain_config_wires_the_provider() {
        let config = chain_config(ProviderKind::OpenAiResponses, "resp-model");
        let env = EnvSnapshot {
            openai_api_key: Some("sk-test-key".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&config, None, &env);
        assert_eq!(provider.name(), "openai-responses");
        assert_eq!(provider.model().as_deref(), Some("resp-model"));
        assert_eq!(
            provider.api_url().as_deref(),
            Some("https://api.openai.com/v1/responses")
        );
    }

    #[test]
    fn degraded_reason_names_openai_responses_and_its_credential() {
        let reason = degraded_reason_in(Some(ProviderKind::OpenAiResponses), "");
        assert_eq!(reason.code, AI_DEGRADED_CREDENTIAL_MISSING);
        assert!(
            reason.message.contains("'openai-responses'"),
            "{}",
            reason.message
        );
        assert!(
            reason.suggestion.contains("OPENAI_API_KEY"),
            "{}",
            reason.suggestion
        );
    }

    #[test]
    fn env_provider_tier_requires_an_environment_signal() {
        assert_eq!(
            env_provider_tier_from(&EnvSnapshot::default()),
            None,
            "an empty environment has no provider tier to report"
        );
    }

    #[test]
    fn env_provider_tier_reports_provider_specific_variables() {
        // Each provider's own model/endpoint variables are the env tier's
        // values — not the provider's built-in defaults.
        let cases = [
            (
                EnvSnapshot {
                    anthropic_auth_token: Some("sk-ant".into()),
                    anthropic_model: Some("claude-env-model".into()),
                    anthropic_base_url: Some("https://anthropic.example/v1".into()),
                    ..EnvSnapshot::default()
                },
                "claude",
                "claude-env-model",
                "https://anthropic.example/v1",
            ),
            (
                EnvSnapshot {
                    openai_api_key: Some("sk-openai".into()),
                    openai_model: Some("openai-env-model".into()),
                    openai_base_url: Some("https://openai.example/v1".into()),
                    ..EnvSnapshot::default()
                },
                "openai",
                "openai-env-model",
                "https://openai.example/v1",
            ),
            (
                EnvSnapshot {
                    deepseek_api_key: Some("sk-deepseek".into()),
                    deepseek_base_url: Some("https://deepseek.example/v1".into()),
                    ..EnvSnapshot::default()
                },
                "deepseek",
                "",
                "https://deepseek.example/v1",
            ),
            (
                EnvSnapshot {
                    ollama_host: Some("http://ollama.example:11434".into()),
                    ollama_model: Some("ollama-env-model".into()),
                    ..EnvSnapshot::default()
                },
                "ollama",
                "ollama-env-model",
                "http://ollama.example:11434",
            ),
        ];
        for (env, provider, model, url) in cases {
            let tier = env_provider_tier_from(&env).expect("env tier");
            assert_eq!(tier.provider, provider, "{env:?}");
            assert_eq!(
                tier.model.as_deref().unwrap_or(""),
                model,
                "{env:?}: a provider default must not masquerade as an env value"
            );
            assert_eq!(tier.api_url.as_deref().unwrap_or(""), url, "{env:?}");
        }
    }

    #[test]
    fn env_provider_tier_prefers_generic_overrides_like_the_factory() {
        // `create_provider_in` applies OXO_FLOW_AI_MODEL / _API_URL BEFORE
        // the provider-specific variable; the reported tier must agree.
        let env = EnvSnapshot {
            openai_api_key: Some("sk-openai".into()),
            openai_model: Some("provider-model".into()),
            openai_base_url: Some("https://provider.example/v1".into()),
            oxo_flow_model: Some("generic-model".into()),
            oxo_flow_api_url: Some("https://generic.example/v1".into()),
            ..EnvSnapshot::default()
        };
        let tier = env_provider_tier_from(&env).expect("env tier");
        assert_eq!(tier.provider, "openai");
        assert_eq!(tier.model.as_deref(), Some("generic-model"));
        assert_eq!(tier.api_url.as_deref(), Some("https://generic.example/v1"));
    }

    #[test]
    fn env_provider_tier_names_the_disabled_pin() {
        let env = EnvSnapshot {
            oxo_flow_provider: Some("disabled".into()),
            openai_api_key: Some("sk-openai".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            env_provider_tier_from(&env),
            Some(EnvProviderTier {
                provider: "disabled".into(),
                model: None,
                api_url: None,
            })
        );
    }

    #[test]
    fn env_provider_tier_falls_back_to_detection_after_a_typo() {
        // A typo'd provider name is ignored by the runtime in favour of
        // credential detection; the reported tier must not claim the typo.
        let env = EnvSnapshot {
            oxo_flow_provider: Some("cluade".into()),
            openai_api_key: Some("sk-openai".into()),
            openai_model: Some("detected-model".into()),
            ..EnvSnapshot::default()
        };
        let tier = env_provider_tier_from(&env).expect("detected tier");
        assert_eq!(tier.provider, "openai");
        assert_eq!(tier.model.as_deref(), Some("detected-model"));
    }

    #[test]
    fn ollama_host_used_as_endpoint_url() {
        // OLLAMA_HOST must not merely gate *detection* — it is the
        // endpoint variable. A user pointing it at a remote daemon used to
        // be detected as ollama while requests still went to
        // localhost:11434 (live-observed).
        let env = EnvSnapshot {
            ollama_host: Some("http://10.1.2.3:11434".into()),
            ..EnvSnapshot::default()
        };
        // OllamaBackend::new normalizes a bare host to {host}/api/chat (its
        // chat endpoint); the key property is the HOST, not the path.
        let provider = resolve_ok("ollama", None, &env);
        let url = provider.api_url().expect("ollama always has a url");
        assert!(url.starts_with("http://10.1.2.3:11434"), "got: {url}");
        assert!(url.ends_with("/api/chat"), "got: {url}");
        // Detection tier gets the same treatment.
        let detected = detect_provider_from_env(&env)
            .expect("detection resolves")
            .expect("detected");
        let url = detected.api_url().expect("url");
        assert!(url.starts_with("http://10.1.2.3:11434"), "got: {url}");
        // Sanity: with no OLLAMA_HOST and no explicit URL, the default
        // localhost daemon endpoint applies.
        let fallback = resolve_ok("ollama", None, &EnvSnapshot::default());
        assert!(
            fallback
                .api_url()
                .expect("url")
                .starts_with("http://localhost:11434")
        );
    }

    #[test]
    fn ollama_url_normalization_matrix() {
        let cases: &[(&str, &str)] = &[
            // Bare host → canonical daemon route (was `/chat`, a 404 on real
            // daemons — the default constant always carried `/api/chat`).
            ("http://10.1.2.3:11434", "http://10.1.2.3:11434/api/chat"),
            ("http://10.1.2.3:11434/", "http://10.1.2.3:11434/api/chat"),
            // An `/api` root means the API root, not a subpath namespace.
            (
                "http://10.1.2.3:11434/api",
                "http://10.1.2.3:11434/api/chat",
            ),
            // Subpath deployments keep their namespace.
            (
                "http://10.1.2.3:11434/ollama",
                "http://10.1.2.3:11434/ollama/api/chat",
            ),
            // Explicit chat endpoints pass through untouched.
            (
                "http://10.1.2.3:11434/api/chat",
                "http://10.1.2.3:11434/api/chat",
            ),
            (
                "http://10.1.2.3:11434/v1/chat/completions",
                "http://10.1.2.3:11434/v1/chat/completions",
            ),
            // Issue #1747: the authority is never matched — a hostname that
            // merely starts with `chat` (or a version-shaped label) gets the
            // canonical daemon route appended, exactly like a bare IP host.
            (
                "http://chat.local:11434",
                "http://chat.local:11434/api/chat",
            ),
            (
                "http://v1-gateway.local:8000",
                "http://v1-gateway.local:8000/api/chat",
            ),
            // A path segment must be exactly `chat`; `/chatbot` is not a
            // chat route.
            (
                "http://10.1.2.3:11434/chatbot",
                "http://10.1.2.3:11434/chatbot/api/chat",
            ),
            // Query/fragment tails are preserved verbatim, after the
            // appended route.
            (
                "http://10.1.2.3:11434/api?x=1",
                "http://10.1.2.3:11434/api/chat?x=1",
            ),
            (
                "http://10.1.2.3:11434/api/chat?x=1",
                "http://10.1.2.3:11434/api/chat?x=1",
            ),
            (
                "http://10.1.2.3:11434/ollama/api/",
                "http://10.1.2.3:11434/ollama/api/chat",
            ),
            ("http://10.1.2.3:11434/chat", "http://10.1.2.3:11434/chat"),
        ];
        for (input, expected) in cases {
            let backend = OllamaBackend::new(None, Some((*input).to_string()))
                .expect("build ollama test backend");
            assert_eq!(backend.api_url, *expected, "input {input}");
        }
    }

    #[test]
    fn openai_url_normalization_matrix() {
        let cases: &[(&str, &str)] = &[
            // Complete endpoint passes through.
            (
                "https://api.openai.com/v1/chat/completions",
                "https://api.openai.com/v1/chat/completions",
            ),
            // A `/v1` base gains only the route suffix.
            (
                "http://127.0.0.1:9/v1",
                "http://127.0.0.1:9/v1/chat/completions",
            ),
            (
                "https://gateway.example.com/v1/",
                "https://gateway.example.com/v1/chat/completions",
            ),
            // A bare host gains the full `/v1/chat/completions` path.
            (
                "https://gateway.example.com",
                "https://gateway.example.com/v1/chat/completions",
            ),
            // Issue #1747: version/chat-shaped hostnames are authority text,
            // never route matches.
            (
                "http://v1-gateway.local:8000",
                "http://v1-gateway.local:8000/v1/chat/completions",
            ),
            (
                "http://v2.example.com",
                "http://v2.example.com/v1/chat/completions",
            ),
            (
                "https://api.chat.example.cn",
                "https://api.chat.example.cn/v1/chat/completions",
            ),
            // Path segments: exact `v1` is a v1 base; a version-shaped
            // segment (`v1beta`, `v4`) gets only `/chat/completions`.
            (
                "https://gw.example/openai/v1",
                "https://gw.example/openai/v1/chat/completions",
            ),
            (
                "https://gw.example/v1beta",
                "https://gw.example/v1beta/chat/completions",
            ),
            (
                "https://open.bigmodel.cn/api/paas/v4",
                "https://open.bigmodel.cn/api/paas/v4/chat/completions",
            ),
            // `/chatbot` is not `/chat/completions` — the full route is
            // appended to the subpath.
            (
                "https://gw.example/chatbot",
                "https://gw.example/chatbot/v1/chat/completions",
            ),
            // Query string preserved after the appended suffix.
            ("http://h/v1?x=1", "http://h/v1/chat/completions?x=1"),
            (
                "http://h/v1/chat/completions?x=1",
                "http://h/v1/chat/completions?x=1",
            ),
        ];
        for (input, expected) in cases {
            let backend =
                OpenAiBackend::new("sk-test".to_string(), None, Some((*input).to_string()))
                    .expect("build openai test backend");
            assert_eq!(backend.api_url, *expected, "input {input}");
        }
    }

    // ── OpenAI Responses backend construction & wire body (issue #1888) ──

    #[test]
    fn openai_responses_url_normalization_matrix() {
        let cases: &[(&str, &str)] = &[
            // Complete endpoint passes through.
            (
                "https://api.openai.com/v1/responses",
                "https://api.openai.com/v1/responses",
            ),
            (
                "https://api.openai.com/v1/responses/",
                "https://api.openai.com/v1/responses/",
            ),
            // A `/v1` base gains only `/responses`.
            ("http://127.0.0.1:9/v1", "http://127.0.0.1:9/v1/responses"),
            (
                "https://gateway.example.com/v1/",
                "https://gateway.example.com/v1/responses",
            ),
            (
                "https://gw.example/openai/v1",
                "https://gw.example/openai/v1/responses",
            ),
            // A bare host gains the full `/v1/responses` path.
            (
                "https://gateway.example.com",
                "https://gateway.example.com/v1/responses",
            ),
            // Hostnames that look like routes are authority text only.
            (
                "http://responses-gateway.local:8000",
                "http://responses-gateway.local:8000/v1/responses",
            ),
            (
                "https://api.responses.example",
                "https://api.responses.example/v1/responses",
            ),
            // Non-v1 versioned bases gain only `/responses`.
            (
                "https://gw.example/v1beta",
                "https://gw.example/v1beta/responses",
            ),
            (
                "https://open.bigmodel.cn/api/paas/v4",
                "https://open.bigmodel.cn/api/paas/v4/responses",
            ),
            // Query string preserved after the appended suffix.
            ("http://h/v1?x=1", "http://h/v1/responses?x=1"),
            ("http://h/v1/responses?x=1", "http://h/v1/responses?x=1"),
        ];
        for (input, expected) in cases {
            let backend = OpenAiResponsesBackend::new(
                "sk-test".to_string(),
                None,
                Some((*input).to_string()),
            )
            .expect("build openai-responses test backend");
            assert_eq!(backend.api_url, *expected, "input {input}");
        }
    }

    #[test]
    fn openai_responses_default_url_and_model_are_the_responses_defaults() {
        let backend = OpenAiResponsesBackend::new("sk-test".to_string(), None, None)
            .expect("build default openai-responses backend");
        assert_eq!(backend.api_url, "https://api.openai.com/v1/responses");
        assert_eq!(backend.model, OPENAI_DEFAULT_MODEL);
    }

    #[test]
    fn openai_chat_backend_rejects_a_responses_url() {
        // The chat provider must never silently turn `/v1/responses` into
        // `/v1/responses/chat/completions` (issue #1888). The configuration
        // error names the offending URL and the provider that speaks it.
        let err = OpenAiBackend::new(
            "sk-test".to_string(),
            None,
            Some("https://api.openai.com/v1/responses".to_string()),
        )
        .err()
        .expect("a /responses URL must fail openai configuration");
        match err {
            AiError::Config { message } => {
                assert!(
                    message.contains("https://api.openai.com/v1/responses"),
                    "{message}"
                );
                assert!(message.contains("openai-responses"), "{message}");
                assert!(
                    !message.contains("/responses/chat/completions"),
                    "{message}"
                );
            }
            other => panic!("expected AiError::Config, got {other:?}"),
        }
    }

    #[test]
    fn openai_responses_backend_rejects_a_chat_completions_url() {
        let err = OpenAiResponsesBackend::new(
            "sk-test".to_string(),
            None,
            Some("https://api.openai.com/v1/chat/completions".to_string()),
        )
        .err()
        .expect("a /chat/completions URL must fail openai-responses configuration");
        match err {
            AiError::Config { message } => {
                assert!(message.contains("chat/completions"), "{message}");
                assert!(message.contains("openai"), "{message}");
            }
            other => panic!("expected AiError::Config, got {other:?}"),
        }
    }

    #[test]
    fn openai_responses_body_maps_messages_into_instructions_and_input_items() {
        let backend = OpenAiResponsesBackend::new(
            "sk-test".to_string(),
            Some("qwen3.8-flash-next".to_string()),
            Some("http://localhost:1234/v1".to_string()),
        )
        .expect("build openai-responses test backend")
        .with_temperature(Some(0.3));
        let messages = vec![
            Message::system("You are a pipeline generator."),
            Message::user("make a pipeline"),
            Message::assistant("sure"),
        ];
        let body = backend.build_body_with_budget(&messages, &[], None, None);

        assert_eq!(body["model"], "qwen3.8-flash-next");
        assert_eq!(body["instructions"], "You are a pipeline generator.");
        assert_eq!(body["temperature"], 0.3);
        let input = body["input"].as_array().expect("input must be an array");
        assert_eq!(
            input.len(),
            2,
            "system message is not an input item: {input:#?}"
        );
        assert_eq!(
            input[0],
            serde_json::json!({"role": "user", "content": "make a pipeline"})
        );
        assert_eq!(
            input[1],
            serde_json::json!({"role": "assistant", "content": "sure"})
        );

        // Chat-only wire fields must never appear on a Responses request.
        assert!(body.get("messages").is_none(), "{body}");
        assert!(body.get("max_tokens").is_none(), "{body}");
        assert!(
            body.get("tools").is_none(),
            "no tools → no tools field: {body}"
        );
        assert!(body.get("tool_choice").is_none(), "{body}");
        assert!(
            body.get("max_output_tokens").is_none(),
            "unset budget omits the field: {body}"
        );
    }

    #[test]
    fn openai_responses_body_joins_multiple_system_messages_and_omits_none() {
        let backend = OpenAiResponsesBackend::new("sk-test".to_string(), None, None)
            .expect("build openai-responses test backend");

        let body = backend.build_body_with_budget(
            &[
                Message::system("first"),
                Message::system("second"),
                Message::user("hi"),
            ],
            &[],
            None,
            None,
        );
        assert_eq!(body["instructions"], "first\n\nsecond");

        let body = backend.build_body_with_budget(&[Message::user("hi")], &[], None, None);
        assert!(
            body.get("instructions").is_none(),
            "no system message → omit instructions: {body}"
        );
        assert_eq!(
            body["input"],
            serde_json::json!([{"role": "user", "content": "hi"}])
        );
    }

    #[test]
    fn openai_responses_body_maps_tool_history_into_flat_items() {
        // Two-turn transcript: the assistant's prior tool call becomes a
        // `function_call` item (call_id/name/arguments) and the tool result a
        // `function_call_output` item (call_id/output), plus the flat tool
        // definition and tool_choice: "auto". The chat-only nested `function`
        // wrapper, `tool_call_id`, `tool_calls` and `reasoning_content` must
        // not appear.
        let backend = OpenAiResponsesBackend::new(
            "sk-test".to_string(),
            Some("qwen3.8-flash-next".to_string()),
            Some("http://localhost:1234/v1".to_string()),
        )
        .expect("build openai-responses test backend");
        let tools = vec![ToolDef {
            name: "lookup_tool".to_string(),
            description: "look up pipeline tools".to_string(),
            parameters: serde_json::json!({"type": "object", "properties": {"query": {"type": "string"}}}),
        }];
        let messages = vec![
            Message::system("sys"),
            Message::user("find fastqc"),
            Message::assistant_with_tools_reasoning_content(
                "Looking it up.",
                vec![ToolCall {
                    id: "call_1".into(),
                    name: "lookup_tool".into(),
                    arguments: r#"{"query":"fastqc"}"#.into(),
                }],
                "hidden reasoning",
            ),
            Message::tool("call_1", "lookup_tool", "found 8"),
        ];
        let body = backend.build_body_with_budget(&messages, &tools, None, None);

        let input = body["input"].as_array().expect("input array");
        assert_eq!(
            input.len(),
            4,
            "user + assistant prose + function_call + function_call_output: {input:#?}"
        );
        assert_eq!(
            input[0],
            serde_json::json!({"role": "user", "content": "find fastqc"})
        );
        assert_eq!(
            input[1],
            serde_json::json!({"role": "assistant", "content": "Looking it up."})
        );
        assert_eq!(
            input[2],
            serde_json::json!({
                "type": "function_call",
                "call_id": "call_1",
                "name": "lookup_tool",
                "arguments": r#"{"query":"fastqc"}"#,
            })
        );
        assert_eq!(
            input[3],
            serde_json::json!({
                "type": "function_call_output",
                "call_id": "call_1",
                "output": "found 8",
            })
        );

        let sent_tools = body["tools"].as_array().expect("tools array");
        assert_eq!(
            sent_tools,
            &vec![serde_json::json!({
                "type": "function",
                "name": "lookup_tool",
                "description": "look up pipeline tools",
                "parameters": {"type": "object", "properties": {"query": {"type": "string"}}},
            })],
            "tools must be the flat Responses shape, not the chat nested wrapper"
        );
        assert_eq!(body["tool_choice"], "auto");

        // No chat-only fields leak through.
        let serialized = body.to_string();
        for forbidden in [
            "\"messages\"",
            "reasoning_content",
            "tool_call_id",
            "\"tool_calls\"",
            "\"function\":{",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "chat-only field {forbidden} leaked into the Responses body: {body}"
            );
        }
    }

    #[test]
    fn openai_responses_body_omits_empty_assistant_prose_beside_tool_calls() {
        // assistant_with_tools stores content "" — the turn is represented
        // by its function_call items alone (no empty assistant message).
        let backend = OpenAiResponsesBackend::new("sk-test".to_string(), None, None)
            .expect("build openai-responses test backend");
        let messages = vec![
            Message::user("go"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "call_1".into(),
                name: "lookup_tool".into(),
                arguments: "{}".into(),
            }]),
            Message::tool("call_1", "lookup_tool", "ok"),
        ];
        let body = backend.build_body_with_budget(&messages, &[], None, None);
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 3, "{input:#?}");
        assert_eq!(input[1]["type"], "function_call");
        assert_eq!(input[2]["type"], "function_call_output");
    }

    #[test]
    fn openai_responses_body_sends_and_clamps_max_output_tokens() {
        let backend = OpenAiResponsesBackend::new(
            "sk-test".to_string(),
            Some("qwen3.8-flash-next".to_string()),
            Some("http://localhost:1234/v1".to_string()),
        )
        .expect("build openai-responses test backend");
        let messages = vec![Message::user("generate a pipeline")];

        // Explicit budget reaches the wire under the Responses field name.
        let body = backend.build_body_with_budget(&messages, &[], Some(32_000), None);
        assert_eq!(body["max_output_tokens"].as_u64(), Some(32_000));
        assert!(body.get("max_tokens").is_none(), "{body}");

        // The same shared clamp shrinks an oversized budget under a declared
        // context window (identical contract to the chat backend).
        let filler = "x".repeat(400_000);
        let body = backend.build_body_with_budget(
            &[Message::user(&filler)],
            &[],
            Some(32_000),
            Some(131_072),
        );
        let budget = body["max_output_tokens"].as_u64().expect("clamped budget");
        assert!(budget < 32_000, "expected clamped budget, got {budget}");
        assert!(budget >= 1024, "budget must stay well-formed, got {budget}");
    }

    #[test]
    fn openai_responses_temperature_is_omitted_when_unset_or_invalid() {
        let backend = OpenAiResponsesBackend::new("sk-test".to_string(), None, None)
            .expect("build openai-responses test backend");
        let messages = vec![Message::user("hi")];
        assert!(
            backend
                .build_body(&messages, &[])
                .get("temperature")
                .is_none()
        );

        let backend = backend.with_temperature(Some(0.0));
        let body = backend.build_body(&messages, &[]);
        assert_eq!(body["temperature"], 0.0, "0.0 is a meaningful temperature");

        // Out-of-range / non-finite values are ignored (no null on the wire).
        let backend = backend.with_temperature(Some(5.5));
        assert!(
            backend
                .build_body(&messages, &[])
                .get("temperature")
                .is_none()
        );
        let backend = backend.with_temperature(Some(f64::NAN));
        assert!(
            backend
                .build_body(&messages, &[])
                .get("temperature")
                .is_none()
        );
    }

    // ── OpenAI Responses mock-server end-to-end (issue #1888) ─────────────

    #[tokio::test]
    async fn openai_responses_chat_sends_responses_request_and_parses_text() {
        let (port, server) = spawn_capturing_server(vec![http_ok(&responses_text_body("OK"))]);
        let provider = AiProvider::OpenAiResponses(
            OpenAiResponsesBackend::new(
                "sk-test-key".to_string(),
                Some("qwen3.8-flash-next".to_string()),
                Some(format!("http://127.0.0.1:{port}/v1")),
            )
            .expect("build mock openai-responses backend"),
        );
        let answer = provider
            .chat("You are helpful.", "Reply with exactly: OK")
            .await
            .expect("mock provider must answer");
        assert_eq!(answer, "OK");

        let captured = server.join().expect("capture server thread");
        assert_eq!(captured.len(), 1);
        let exchange = &captured[0];
        assert_eq!(
            exchange.request_path(),
            "/v1/responses",
            "the /v1 base must gain /responses"
        );
        let request: serde_json::Value =
            serde_json::from_str(&exchange.body).expect("request body is JSON");
        assert_eq!(request["model"], "qwen3.8-flash-next");
        assert_eq!(request["instructions"], "You are helpful.");
        assert_eq!(
            request["input"],
            serde_json::json!([{"role": "user", "content": "Reply with exactly: OK"}])
        );
        assert!(request.get("messages").is_none(), "{request}");
        // The bearer credential is sent in the Authorization header, not the body.
        assert!(
            exchange
                .request_head
                .to_lowercase()
                .contains("authorization: bearer sk-test-key"),
            "Authorization header missing: {}",
            exchange.request_head
        );
        assert!(
            !exchange.body.contains("sk-test-key"),
            "the API key must never be in the request body"
        );
    }

    #[tokio::test]
    async fn openai_responses_chat_with_tools_returns_function_call_items() {
        let response_body = serde_json::json!({
            "status": "completed",
            "output": [{
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_1",
                "name": "lookup_tool",
                "arguments": "{\"tool\": \"STAR\"}"
            }],
            "usage": {"input_tokens": 50, "output_tokens": 20, "input_tokens_details": {"cached_tokens": 5}}
        })
        .to_string();
        let (port, server) = spawn_capturing_server(vec![http_ok(&response_body)]);
        let backend = OpenAiResponsesBackend::new(
            "sk-test-key".to_string(),
            Some("qwen3.8-flash-next".to_string()),
            Some(format!("http://127.0.0.1:{port}/v1/responses")),
        )
        .expect("build mock openai-responses backend");
        let tools = vec![ToolDef {
            name: "lookup_tool".to_string(),
            description: "look up a tool".to_string(),
            parameters: serde_json::json!({"type": "object"}),
        }];
        let messages = vec![Message::system("sys"), Message::user("find fastqc")];
        let response = backend
            .chat_with_tools(&messages, &tools)
            .await
            .expect("mock provider must answer");
        assert!(response.content.is_none());
        assert_eq!(response.finish_reason, "tool_calls");
        assert_eq!(response.usage.prompt_tokens, 50);
        assert_eq!(response.usage.completion_tokens, 20);
        assert_eq!(response.usage.cache_read_tokens, 5);
        let calls = response.tool_calls.expect("tool calls");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "lookup_tool");
        assert_eq!(calls[0].arguments, r#"{"tool": "STAR"}"#);

        let captured = server.join().expect("capture server thread");
        assert_eq!(
            captured[0].request_path(),
            "/v1/responses",
            "complete /responses URL kept"
        );
        let request: serde_json::Value = serde_json::from_str(&captured[0].body).unwrap();
        assert_eq!(request["tools"][0]["type"], "function");
        assert_eq!(request["tools"][0]["name"], "lookup_tool");
        assert!(request["tools"][0].get("function").is_none(), "{request}");
        assert_eq!(request["tool_choice"], "auto");
        assert!(request.get("messages").is_none(), "{request}");
    }

    #[tokio::test]
    async fn openai_responses_two_turn_tool_round_trip_preserves_call_id() {
        // Turn 1: the model asks for a tool call. Turn 2: the transcript
        // (assistant tool call + tool result) is replayed and the second
        // request must carry the matching function_call and
        // function_call_output items with the same call_id the model chose.
        let tool_reply = serde_json::json!({
            "status": "completed",
            "output": [{
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_42",
                "name": "lookup_tool",
                "arguments": "{\"query\":\"fastqc\"}"
            }],
            "usage": {"input_tokens": 10, "output_tokens": 5}
        })
        .to_string();
        let final_reply = responses_text_body("Done: fastqc v0.12.");
        let (port, server) =
            spawn_capturing_server(vec![http_ok(&tool_reply), http_ok(&final_reply)]);
        let backend = AiProvider::OpenAiResponses(
            OpenAiResponsesBackend::new(
                "sk-test-key".to_string(),
                Some("qwen3.8-flash-next".to_string()),
                Some(format!("http://127.0.0.1:{port}/v1")),
            )
            .expect("build mock openai-responses backend"),
        );
        let tools = vec![ToolDef {
            name: "lookup_tool".to_string(),
            description: "look up a tool".to_string(),
            parameters: serde_json::json!({"type": "object"}),
        }];

        let mut messages = vec![Message::system("sys"), Message::user("which fastqc?")];
        let first = backend
            .chat_with_tools(&messages, &tools)
            .await
            .expect("first turn");
        let call = first.tool_calls.expect("first turn asks for a tool")[0].clone();
        assert_eq!(call.id, "call_42");

        messages.push(Message::assistant_with_tools(vec![call.clone()]));
        messages.push(Message::tool(&call.id, &call.name, "fastqc 0.12.1"));
        let second = backend
            .chat_with_tools(&messages, &tools)
            .await
            .expect("second turn");
        assert_eq!(second.content.as_deref(), Some("Done: fastqc v0.12."));

        let captured = server.join().expect("capture server thread");
        assert_eq!(captured.len(), 2);
        let second_request: serde_json::Value = serde_json::from_str(&captured[1].body).unwrap();
        let input = second_request["input"].as_array().expect("input array");
        let function_call = input
            .iter()
            .find(|item| item["type"] == "function_call")
            .expect("second request must carry the prior function_call item");
        assert_eq!(function_call["call_id"], "call_42");
        assert_eq!(function_call["name"], "lookup_tool");
        assert_eq!(function_call["arguments"], r#"{"query":"fastqc"}"#);
        let function_output = input
            .iter()
            .find(|item| item["type"] == "function_call_output")
            .expect("second request must carry the function_call_output item");
        assert_eq!(function_output["call_id"], "call_42");
        assert_eq!(function_output["output"], "fastqc 0.12.1");
        // The chat-only tool-result fields must not appear.
        let serialized = captured[1].body.to_string();
        assert!(!serialized.contains("tool_call_id"), "{serialized}");
        assert!(!serialized.contains("tool_calls"), "{serialized}");
    }

    #[tokio::test]
    async fn openai_responses_incomplete_reply_surfaces_length_finish_reason() {
        let truncated = serde_json::json!({
            "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "partial"}]
            }],
            "usage": {"input_tokens": 3, "output_tokens": 2}
        })
        .to_string();
        let (port, server) = spawn_capturing_server(vec![http_ok(&truncated)]);
        let backend = OpenAiResponsesBackend::new(
            "sk-test-key".to_string(),
            Some("qwen3.8-flash-next".to_string()),
            Some(format!("http://127.0.0.1:{port}/v1")),
        )
        .expect("build mock openai-responses backend");
        let response = backend
            .chat_with_tools(&[Message::user("hi")], &[])
            .await
            .expect("incomplete reply still parses");
        assert_eq!(response.finish_reason, "length");
        assert_eq!(response.content.as_deref(), Some("partial"));
        let _ = server.join();
    }

    #[tokio::test]
    async fn openai_responses_empty_or_malformed_output_surfaces_provider_error() {
        // A 200 with an empty output array or a non-JSON body is a clear
        // provider/invalid-response error, never a silent empty success.
        let (port, server) = spawn_capturing_server(vec![
            http_ok(r#"{"status":"completed","output":[]}"#),
            http_ok("not-json"),
        ]);
        let backend = OpenAiResponsesBackend::new(
            "sk-test-key".to_string(),
            Some("m".to_string()),
            Some(format!("http://127.0.0.1:{port}/v1")),
        )
        .expect("build mock openai-responses backend");

        let err = backend
            .chat_with_tools(&[Message::user("hi")], &[])
            .await
            .expect_err("empty output must fail");
        match err {
            AiError::Provider { provider, message } => {
                assert_eq!(provider, "openai-responses");
                assert!(message.contains("output"), "{message}");
            }
            other => panic!("expected AiError::Provider, got {other:?}"),
        }

        let err = backend
            .chat_with_tools(&[Message::user("hi")], &[])
            .await
            .expect_err("non-JSON body must fail");
        assert!(
            matches!(err, AiError::InvalidResponse { .. }),
            "expected InvalidResponse, got {err:?}"
        );
        let _ = server.join();
    }

    #[tokio::test]
    async fn openai_responses_http_errors_are_classified_with_retry_after_and_masking() {
        // 429 with Retry-After → RateLimited (retry_after carried);
        // 401 echoing the key → Auth with the key masked; the OpenAI-family
        // body shape (`error.message`) is extracted.
        let key = "sk-secret-responses-key";
        let unauthorized = serde_json::json!({
            "error": {"message": format!("Incorrect API key provided: {key}")}
        })
        .to_string();
        let rate_limited = r#"{"error":{"message":"too many requests"}}"#.to_string();
        let (port, server) = spawn_capturing_server(vec![
            http_json_response(401, "Unauthorized", &unauthorized),
            format!(
                "HTTP/1.1 429 Too Many Requests\r\ncontent-type: application/json\r\nretry-after: 17\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{rate_limited}",
                rate_limited.len()
            ),
        ]);
        let backend = OpenAiResponsesBackend::new(
            key.to_string(),
            Some("m".to_string()),
            Some(format!("http://127.0.0.1:{port}/v1")),
        )
        .expect("build mock openai-responses backend");

        let err = backend
            .chat_with_tools(&[Message::user("hi")], &[])
            .await
            .expect_err("401 must fail");
        let rendered = err.to_string();
        assert!(
            !rendered.contains(key),
            "the key must be masked: {rendered}"
        );
        assert!(
            rendered.contains("sk-***"),
            "masked placeholder missing: {rendered}"
        );
        match err {
            AiError::Auth { provider, .. } => assert_eq!(provider, "openai-responses"),
            other => panic!("expected AiError::Auth, got {other:?}"),
        }

        let err = backend
            .chat_with_tools(&[Message::user("hi")], &[])
            .await
            .expect_err("429 must fail");
        match err {
            AiError::RateLimited {
                provider,
                retry_after,
            } => {
                assert_eq!(provider, "openai-responses");
                assert_eq!(retry_after, Some(17));
            }
            other => panic!("expected AiError::RateLimited, got {other:?}"),
        }
        let captured = server.join().expect("capture server thread");
        assert_eq!(captured.len(), 2, "401/429 must not be replayed");
    }

    #[tokio::test]
    async fn openai_responses_context_overflow_400_is_classified() {
        let body = r#"{"error":{"message":"This model's maximum context length is 8192 tokens"}}"#;
        let (port, server) =
            spawn_capturing_server(vec![http_json_response(400, "Bad Request", body)]);
        let backend = OpenAiResponsesBackend::new(
            "sk-test-key".to_string(),
            Some("m".to_string()),
            Some(format!("http://127.0.0.1:{port}/v1")),
        )
        .expect("build mock openai-responses backend");
        let err = backend
            .chat_with_tools(&[Message::user("hi")], &[])
            .await
            .expect_err("400 must fail");
        match err {
            AiError::ContextOverflow { provider, .. } => {
                assert_eq!(provider, "openai-responses");
            }
            other => panic!("expected ContextOverflow, got {other:?}"),
        }
        let _ = server.join();
    }

    #[test]
    fn openai_responses_nonexistent_host_is_never_silently_rewritten() {
        // Pure construction never dials; confirm the config rejects are
        // returned before any HTTP client is built (no network involved).
        let err = OpenAiBackend::new(
            "sk-test".to_string(),
            None,
            Some("http://127.0.0.1:9/v1/responses".to_string()),
        )
        .err()
        .expect("chat backend rejects /responses");
        assert!(err.to_string().contains("openai-responses"));
        let err = OpenAiResponsesBackend::new(
            "sk-test".to_string(),
            None,
            Some("http://127.0.0.1:9/v1/chat/completions".to_string()),
        )
        .err()
        .expect("responses backend rejects /chat/completions");
        assert!(err.to_string().contains("/chat/completions"));
    }

    #[test]
    fn claude_url_normalization_matrix() {
        let cases: &[(&str, &str)] = &[
            (
                "https://api.anthropic.com/v1/messages",
                "https://api.anthropic.com/v1/messages",
            ),
            (
                "https://api.anthropic.com/v1/messages/",
                "https://api.anthropic.com/v1/messages/",
            ),
            // Keep means untouched: the caller's spelling is preserved.
            (
                "https://api.anthropic.com",
                "https://api.anthropic.com/v1/messages",
            ),
            (
                "https://api.anthropic.com/",
                "https://api.anthropic.com/v1/messages",
            ),
            // A subpath gateway keeps its prefix.
            (
                "https://gateway.example/anthropic",
                "https://gateway.example/anthropic/v1/messages",
            ),
            // Issue #1747: a hostname containing `chat` is not a route.
            (
                "https://api.chat.example.cn",
                "https://api.chat.example.cn/v1/messages",
            ),
            // Path suffix check is exact: a longer segment still appends.
            (
                "https://gateway.example/v1/messages-extra",
                "https://gateway.example/v1/messages-extra/v1/messages",
            ),
            // Query string preserved after the appended suffix.
            (
                "https://gateway.example?x=1",
                "https://gateway.example/v1/messages?x=1",
            ),
            (
                "https://gateway.example/v1/messages?x=1",
                "https://gateway.example/v1/messages?x=1",
            ),
        ];
        for (input, expected) in cases {
            let backend =
                ClaudeBackend::new("sk-test".to_string(), None, Some((*input).to_string()))
                    .expect("build claude test backend");
            assert_eq!(backend.api_url, *expected, "input {input}");
        }
    }

    #[test]
    fn ollama_model_env_snapshot_fallback() {
        // OLLAMA_MODEL rides the EnvSnapshot tier (#948 P2-3): an explicit
        // model override wins, otherwise the env var flows into the
        // backend (the CLI used to ignore it entirely).
        let env = EnvSnapshot {
            ollama_model: Some("qwen3:32b".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            resolve_ok("ollama", None, &env).model().as_deref(),
            Some("qwen3:32b")
        );
        // Explicit model beats the snapshot tier (saved-config tuple:
        // kind, key, url, model; the explicit model field wins over the
        // env var even though OLLAMA_MODEL is set).
        let explicit = create_provider(ProviderKind::Ollama, None, None, Some("llama3".into()))
            .expect("build ollama test provider");
        assert_eq!(explicit.model().as_deref(), Some("llama3"));
    }

    #[test]
    fn detection_precedence_claude_over_openai_over_deepseek() {
        // Multiple credentials exported at once: deterministic tie-break in
        // claude > openai > deepseek > ollama order.
        let both = EnvSnapshot {
            anthropic_api_key: Some("sk-a".into()),
            openai_api_key: Some("sk-o".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(resolve_ok("", None, &both).name(), "claude");

        let openai_and_deepseek = EnvSnapshot {
            openai_api_key: Some("sk-o".into()),
            deepseek_api_key: Some("sk-d".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(resolve_ok("", None, &openai_and_deepseek).name(), "openai");
    }

    #[test]
    fn saved_config_beats_autodetection() {
        // A working saved config wins over shell credentials (Settings is
        // the more explicit intent).
        let saved = ("openai", "sk-saved", "", "");
        let env = EnvSnapshot {
            anthropic_auth_token: Some("sk-shell".into()),
            anthropic_base_url: Some("https://api.chat.example.edu.cn".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("", Some(saved), &env);
        assert_eq!(provider.name(), "openai");
    }

    #[test]
    fn saved_config_without_key_falls_through_to_autodetection() {
        // A half-finished Settings save must not bury a working shell
        // credential: empty stored key → keep looking, env tier answers.
        let saved = ("deepseek", "", "", "");
        let env = EnvSnapshot {
            anthropic_auth_token: Some("sk-shell".into()),
            anthropic_base_url: Some("https://api.chat.example.edu.cn".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("", Some(saved), &env);
        assert_eq!(provider.name(), "claude");
        // ...and with no shell credentials either, still Noop.
        assert!(matches!(
            resolve_ok("", Some(saved), &EnvSnapshot::default()),
            AiProvider::Noop
        ));
    }

    #[test]
    fn saved_config_blank_url_and_model_stay_unset() {
        // Persisted tiers (DB rows, saved files) can carry blank url/model
        // fields verbatim. "Empty means unset" must hold at the factory:
        // a `Some("")` used to build a relative endpoint
        // (`/v1/chat/completions`) that failed on every call while status
        // still reported the provider configured.
        let saved = ("deepseek", "sk-test", "", "");
        let provider = resolve_ok("", Some(saved), &EnvSnapshot::default());
        assert_eq!(provider.name(), "deepseek");
        let url = provider.api_url().expect("deepseek always has a url");
        assert_eq!(
            url, DEEPSEEK_API_URL,
            "blank url falls to the provider default"
        );

        // Same contract on the claude tier, with an explicit-but-blank
        // override shape (a whitespace-only field is blank too).
        let saved = ("claude", "sk-test", "  ", "");
        let provider = resolve_ok("", Some(saved), &EnvSnapshot::default());
        let url = provider.api_url().expect("claude always has a url");
        assert_eq!(
            url, CLAUDE_API_URL,
            "blank url falls to the provider default"
        );
    }

    #[test]
    fn saved_config_uses_the_injected_env_snapshot_not_the_process_env() {
        // The saved-config tier must resolve against the captured
        // EnvSnapshot. Reading the process env here made the suite depend on
        // the operator's shell (make ci failed when ANTHROPIC_BASE_URL was
        // exported) and let a saved blank config silently pick up a
        // different environment than the one the resolver was given.
        let env = EnvSnapshot {
            anthropic_base_url: Some("http://snapshot.example/v1/messages".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("", Some(("claude", "sk-test", "", "")), &env);
        assert_eq!(
            provider.api_url().as_deref(),
            Some("http://snapshot.example/v1/messages"),
            "the saved tier must read the injected snapshot, not the process env"
        );
    }

    #[test]
    fn explicit_provider_with_missing_key_is_unconfigured() {
        // Regression (gap b): `OXO_FLOW_AI_PROVIDER=claude` with no
        // ANTHROPIC_AUTH_TOKEN used to build a ClaudeBackend with an empty
        // key — passing is_usable() and firing guaranteed-401 probes. It
        // must resolve to Noop instead. Ollama is the keyless exception.
        let env = EnvSnapshot::default();
        assert!(
            matches!(resolve_ok("claude", None, &env), AiProvider::Noop),
            "explicit claude without a key must be unconfigured"
        );
        assert!(matches!(resolve_ok("openai", None, &env), AiProvider::Noop));
        assert!(matches!(
            resolve_ok("deepseek", None, &env),
            AiProvider::Noop
        ));
        // ...but with a credential present the provider comes alive.
        let env_with_key = EnvSnapshot {
            anthropic_auth_token: Some("sk-gw".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(resolve_ok("claude", None, &env_with_key).name(), "claude");
        // Ollama never needs a key.
        assert_eq!(resolve_ok("ollama", None, &env).name(), "ollama");
    }

    #[test]
    fn specific_credentials_win_over_the_generic_tier() {
        // Audit #645: the generic OXO_FLOW_AI_API_KEY used to sit FIRST in
        // the chain, so a stale generic key shadowed the documented
        // override. A blank generic key + real specific key proves the
        // order: under the old chain this resolved Noop, under the fixed
        // chain the specific credential wins.
        let env = EnvSnapshot {
            anthropic_auth_token: Some("sk-gw".into()),
            oxo_flow_api_key: Some("   ".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            resolve_ok("claude", None, &env).name(),
            "claude",
            "ANTHROPIC_AUTH_TOKEN must win over the generic tier"
        );
        // ...and a whitespace-only specific variable must not shadow a
        // usable generic key further down the chain (mirrors the blank-key
        // semantics of the detection tier).
        let blank_specific = EnvSnapshot {
            openai_api_key: Some(" \t ".into()),
            oxo_flow_api_key: Some("sk-generic".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            resolve_ok("openai", None, &blank_specific).name(),
            "openai",
            "a blank specific key must fall through to the generic tier"
        );
    }

    #[test]
    fn whitespace_only_keys_are_unconfigured() {
        // Live-observed on a gateway box: `ANTHROPIC_AUTH_TOKEN=" "` (a
        // shell-profile leftover) passed the empty-key guards and built a
        // "working" provider that only ever fired doomed 401s. A blank
        // credential must behave exactly like a missing one — in the
        // explicit tier, in detection, and in the saved-config tier.
        let env = EnvSnapshot {
            anthropic_auth_token: Some("   ".into()),
            ..EnvSnapshot::default()
        };
        assert!(
            matches!(resolve_ok("claude", None, &env), AiProvider::Noop),
            "explicit claude with a whitespace-only key must be unconfigured"
        );
        // Detection must also ignore blank credentials...
        assert!(matches!(resolve_ok("", None, &env), AiProvider::Noop));
        // ...including when the blank value would bury a real credential
        // for another provider behind a doomed claude backend.
        let mixed = EnvSnapshot {
            anthropic_auth_token: Some(" \t ".into()),
            openai_api_key: Some("sk-real".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(resolve_ok("", None, &mixed).name(), "openai");
        // Explicit openai/deepseek with blank keys → Noop.
        let ws = |v: &str| Some(v.to_string());
        let openai_env = EnvSnapshot {
            openai_api_key: Some("\t".into()),
            ..EnvSnapshot::default()
        };
        assert!(matches!(
            resolve_ok("openai", None, &openai_env),
            AiProvider::Noop
        ));
        let deepseek_env = EnvSnapshot {
            deepseek_api_key: ws("  "),
            ..EnvSnapshot::default()
        };
        assert!(matches!(
            resolve_ok("deepseek", None, &deepseek_env),
            AiProvider::Noop
        ));
        // Saved config with a blank stored key falls through as unconfigured.
        let saved = ("claude", "   ", "", "");
        assert!(matches!(
            resolve_ok("", Some(saved), &EnvSnapshot::default()),
            AiProvider::Noop
        ));
        // A real key still works after trimming, and a padded key is sent
        // trimmed (no stray whitespace in the Authorization header).
        let padded = EnvSnapshot {
            anthropic_auth_token: Some("  sk-gw  ".into()),
            anthropic_base_url: Some("https://gw.example.com".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(resolve_ok("claude", None, &padded).name(), "claude");
    }

    #[tokio::test]
    async fn noop_chat_returns_not_configured() {
        let result = AiProvider::Noop.chat("system", "user").await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn noop_chat_with_tools_returns_not_configured() {
        let result = AiProvider::Noop.chat_with_tools(&[], &[]).await;
        assert!(result.is_err());
    }

    #[test]
    fn openai_backend_builds_body_with_tools() {
        let backend = OpenAiBackend::new("sk-test".into(), Some("gpt-4o".into()), None)
            .expect("build openai test backend");
        let messages = vec![Message::system("You are helpful."), Message::user("Hello")];
        let tools = vec![ToolDef {
            name: "read_file".into(),
            description: "Read a file".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": {"type": "string"}
                },
                "required": ["path"]
            }),
        }];
        let body = backend.build_body(&messages, &tools);
        assert_eq!(body["model"], "gpt-4o");
        assert_eq!(body["messages"].as_array().unwrap().len(), 2);
        assert!(body["tools"].as_array().is_some());
    }

    #[test]
    fn config_path_is_in_home() {
        // Canonical location: ~/.oxo-flow/ai_config.json (matches the
        // AiConfig docs); the legacy ~/.config location is a read-only
        // migration fallback.
        let path = ai_config_path();
        assert!(path.to_string_lossy().contains(".oxo-flow"));
        assert!(path.to_string_lossy().contains("oxo-flow"));
    }

    #[test]
    fn parse_openai_response_text() {
        let json = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "Hello!"
                },
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 10,
                "completion_tokens": 5
            }
        });
        let response = parse_openai_response(&json, "openai").unwrap();
        assert_eq!(response.content.as_deref(), Some("Hello!"));
        assert_eq!(response.finish_reason, "stop");
        assert_eq!(response.usage.prompt_tokens, 10);
    }

    #[test]
    fn parse_openai_response_tool_calls() {
        let json = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "lookup_tool",
                            "arguments": "{\"tool\": \"STAR\"}"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": {
                "prompt_tokens": 50,
                "completion_tokens": 20
            }
        });
        let response = parse_openai_response(&json, "openai").unwrap();
        assert!(response.content.is_none());
        let tc = response.tool_calls.unwrap();
        assert_eq!(tc.len(), 1);
        assert_eq!(tc[0].name, "lookup_tool");
        assert_eq!(tc[0].arguments, r#"{"tool": "STAR"}"#);
    }

    #[test]
    fn parse_openai_response_keeps_truncated_tool_arguments_raw() {
        // DeepSeek has been observed to truncate long tool-call arguments;
        // the broken JSON passes through RAW (audit F4 / AI-07): the parser
        // must not repair it to "{}" — that used to let the call execute
        // with arguments the model never wrote. The orchestrator's
        // JSON-validity gate rejects it with a tool-result message instead.
        let json = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {
                            "name": "lookup_tool",
                            "arguments": "{\"tool\": \"STA"
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });
        let response = parse_openai_response(&json, "openai").unwrap();
        let calls = response
            .tool_calls
            .expect("malformed call must not be dropped");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "lookup_tool");
        assert_eq!(calls[0].arguments, "{\"tool\": \"STA");
        assert_ne!(calls[0].arguments, "{}");
    }

    #[test]
    fn parse_openai_response_keeps_valid_calls_beside_malformed_ones() {
        let json = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [
                        {
                            "id": "call_1",
                            "type": "function",
                            "function": {"name": "lookup_tool", "arguments": "{\"tool\": \"STAR\"}"}
                        },
                        {
                            "id": "call_2",
                            "type": "function",
                            "function": {"name": "lookup_skill", "arguments": "{\"query\": \"truncated"}
                        }
                    ]
                },
                "finish_reason": "tool_calls"
            }]
        });
        let response = parse_openai_response(&json, "openai").unwrap();
        let calls = response.tool_calls.unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].arguments, r#"{"tool": "STAR"}"#);
        // Malformed JSON passes through raw — never repaired to "{}"
        // (audit F4 / AI-07); the orchestrator gate rejects it.
        assert_eq!(calls[1].arguments, "{\"query\": \"truncated");
        assert_ne!(calls[1].arguments, "{}");
    }

    #[test]
    fn parse_openai_response_missing_arguments_field_is_empty_not_object() {
        // A missing `arguments` field must NOT materialize as executable
        // "{}" (audit F4 / AI-07) — the model never wrote arguments, so the
        // empty string fails the orchestrator's JSON gate instead.
        let json = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": {"name": "lookup_tool"}
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });
        let response = parse_openai_response(&json, "openai").unwrap();
        let calls = response.tool_calls.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].arguments, "");
        assert_ne!(calls[0].arguments, "{}");
    }

    #[test]
    fn parse_openai_response_errors_on_structurally_broken_tool_call() {
        // A tool call without an id/name cannot be represented — the caller
        // must see the error instead of a silently empty response.
        let json = serde_json::json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{
                        "type": "function",
                        "function": {"name": "lookup_tool", "arguments": "{}"}
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        });
        let err = parse_openai_response(&json, "openai").unwrap_err();
        assert!(
            matches!(err, AiError::ToolError { .. }),
            "expected ToolError, got {err:?}"
        );
    }

    #[test]
    fn parse_ollama_response_extracts_tool_calls_and_usage() {
        // Ollama /api/chat emits tool calls without ids and with `arguments`
        // as a JSON *object*; token counts use prompt_eval_count/eval_count
        // (issue #948 P3-3 — the old parser returned None/Usage::default()).
        let json = serde_json::json!({
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "function": {
                        "name": "lookup_tool",
                        "arguments": {"tool": "STAR"}
                    }
                }]
            },
            "done": true,
            "prompt_eval_count": 120,
            "eval_count": 45
        });
        let response = parse_ollama_response(&json).expect("parse succeeds");
        let calls = response
            .tool_calls
            .expect("ollama tool calls must be surfaced, not dropped");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "lookup_tool");
        // Object arguments serialize to a JSON string; id synthesized
        // positionally (Ollama provides none).
        assert_eq!(calls[0].arguments, r#"{"tool":"STAR"}"#);
        assert_eq!(calls[0].id, "ollama-call-0");
        assert_eq!(response.finish_reason, "tool_calls");
        assert_eq!(response.usage.prompt_tokens, 120);
        assert_eq!(response.usage.completion_tokens, 45);
    }

    #[test]
    fn parse_ollama_response_text_and_defaults() {
        // A plain text completion keeps finish_reason "stop" and maps absent
        // counters to zeros — never a silent Usage::default() lie when the
        // daemon DID report counts.
        let json = serde_json::json!({
            "message": {"role": "assistant", "content": "hello"},
            "done": true
        });
        let response = parse_ollama_response(&json).expect("parse succeeds");
        assert_eq!(response.content.as_deref(), Some("hello"));
        assert_eq!(response.finish_reason, "stop");
        assert_eq!(response.usage, Usage::default());
        assert!(response.tool_calls.is_none());
    }

    #[test]
    fn parse_ollama_response_string_arguments_pass_through() {
        // Older Ollama versions emit arguments as a JSON-encoded string.
        let json = serde_json::json!({
            "message": {
                "content": null,
                "tool_calls": [{
                    "function": {
                        "name": "lookup_tool",
                        "arguments": "{\"tool\": \"bwa\"}"
                    }
                }]
            },
            "done": false
        });
        let response = parse_ollama_response(&json).expect("parse succeeds");
        let calls = response.tool_calls.expect("string-argument call kept");
        assert_eq!(calls[0].arguments, r#"{"tool": "bwa"}"#);
        assert_eq!(response.finish_reason, "tool_calls");
    }

    #[test]
    fn parse_ollama_response_errors_on_nameless_tool_call() {
        // Same strictness as the OpenAI parser: a call without a function
        // name is an error propagated out of parse_ollama_response — not a
        // silent drop that would spin the orchestrator into max rounds
        // without ever surfacing the cause (review MINOR-1 composition gap).
        let json = serde_json::json!({
            "message": {
                "role": "assistant",
                "tool_calls": [{"function": {"arguments": {}}}]
            }
        });
        let err = parse_ollama_response(&json).unwrap_err();
        assert!(
            matches!(err, AiError::ToolError { .. }),
            "expected ToolError, got {err:?}"
        );
    }

    #[test]
    fn parse_ollama_response_done_reason_length_maps_to_truncation() {
        // `done_reason: "length"` accompanies a truncated response while
        // `done` stays true — finish_reason must report "length" so the
        // orchestrator's #543 truncation guard fires (review MINOR-2).
        let json = serde_json::json!({
            "message": {"role": "assistant", "content": "partial output"},
            "done": true,
            "done_reason": "length",
            "prompt_eval_count": 30,
            "eval_count": 512
        });
        let response = parse_ollama_response(&json).expect("parse succeeds");
        assert_eq!(response.finish_reason, "length");
    }

    #[test]
    fn ollama_body_echoes_tool_call_and_result_messages() {
        // Multi-turn tool flow: the assistant's request must be echoed back
        // (Ollama correlates the tool result with it) and Tool-role messages
        // must keep role "tool" — they previously degraded to "user", which
        // breaks Ollama's tool-result contract.
        let messages = vec![
            Message::user("list skills"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "ollama-call-0".into(),
                name: "lookup_tool".into(),
                arguments: r#"{"tool":"STAR"}"#.into(),
            }]),
            Message::tool("ollama-call-0", "lookup_tool", "found 3"),
        ];
        let body = build_ollama_body(&messages, &[], "llama3", None);
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs[2]["role"], "tool");
        assert_eq!(msgs[2]["tool_call_id"], "ollama-call-0");
        let echo = &msgs[1]["tool_calls"];
        assert_eq!(echo[0]["function"]["name"], "lookup_tool");
        assert_eq!(
            echo[0]["function"]["arguments"],
            serde_json::json!({"tool": "STAR"})
        );
        // System/User/Assistant roles unchanged.
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[1]["role"], "assistant");
    }

    #[test]
    fn classify_http_errors_by_status_and_body() {
        // Context overflows come back as 400/413 with context markers.
        assert!(matches!(
            classify_http_error(
                "openai",
                400,
                "This model's maximum context length is 65536 tokens.",
                None
            ),
            AiError::ContextOverflow { .. }
        ));
        assert!(matches!(
            classify_http_error("openai", 413, "payload too large", None),
            AiError::ContextOverflow { .. }
        ));
        assert!(matches!(
            classify_http_error(
                "openai",
                400,
                "context_length_exceeded: input exceeds limit",
                None
            ),
            AiError::ContextOverflow { .. }
        ));
        // Output-limit errors mention max_tokens.
        assert!(matches!(
            classify_http_error(
                "openai",
                400,
                "max_tokens is too large: 100000 > 8192",
                None
            ),
            AiError::OutputLimit { .. }
        ));
        // Existing classifications are preserved.
        assert!(matches!(
            classify_http_error("openai", 429, "rate limit", None),
            AiError::RateLimited { .. }
        ));
        assert!(matches!(
            classify_http_error("openai", 401, "bad key", None),
            AiError::Auth { .. }
        ));
        assert!(matches!(
            classify_http_error("openai", 500, "server exploded", None),
            AiError::Provider { .. }
        ));
    }

    #[test]
    fn gateway_timeouts_name_the_likely_cause_and_knobs() {
        // Real-world probe (biotree.top GLM): a long-thinking model exceeds
        // the proxy's request limit, the gateway answers 504 with an
        // unreadable body, and the old message was
        // "HTTP 504: response parse failed: error decoding response body".
        let err = classify_http_error(
            "openai",
            504,
            "response parse failed: error decoding response body",
            None,
        );
        let AiError::Provider { message, .. } = err else {
            panic!("gateway status must stay a provider error: {err:?}");
        };
        assert!(message.contains("gateway"), "{message}");
        assert!(message.contains("timed out"), "{message}");
        assert!(message.contains("OXO_FLOW_AI_TIMEOUT_SECS"), "{message}");
        assert!(
            !message.contains("response parse failed"),
            "the decode noise must not be appended: {message}"
        );

        // A real upstream body is still preserved for diagnosis.
        let err = classify_http_error("openai", 504, "<html>504 Gateway Time-out</html>", None);
        let AiError::Provider { message, .. } = err else {
            panic!("gateway status must stay a provider error: {err:?}");
        };
        assert!(message.contains("504 Gateway Time-out"), "{message}");
    }

    #[test]
    fn compress_transcript_keeps_system_and_tail() {
        let messages = vec![
            Message::system("sys"),
            Message::user("u1"),
            Message::assistant("a1"),
            Message::user("u2"),
            Message::assistant("a2"),
            Message::user("u3"),
            Message::assistant("a3"),
            Message::user("u4"),
            Message::assistant("a4"),
            Message::user("u5"),
            Message::assistant("a5"),
            Message::user("final"),
        ];
        let compressed = compress_transcript(&messages).expect("droppable turns exist");
        // System + marker + last COMPRESS_KEEP_TAIL non-system messages.
        assert!(compressed[0].role == MessageRole::System);
        assert!(compressed[1].content.contains("omitted"));
        assert_eq!(compressed.len(), 2 + COMPRESS_KEEP_TAIL);
        assert_eq!(compressed.last().unwrap().content, "final");
        assert!(
            compressed.iter().any(|m| m.content == "a5"),
            "recent turns must survive"
        );
    }

    #[test]
    fn compress_transcript_returns_none_when_nothing_to_drop() {
        let messages = vec![
            Message::system("sys"),
            Message::user("u1"),
            Message::assistant("a1"),
            Message::user("final"),
        ];
        assert!(compress_transcript(&messages).is_none());
    }

    #[test]
    fn parse_claude_response_text() {
        let json = serde_json::json!({
            "content": [{
                "type": "text",
                "text": "Here is your workflow"
            }],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 100,
                "output_tokens": 50
            }
        });
        let response = parse_claude_response(&json).unwrap();
        assert_eq!(response.content.as_deref(), Some("Here is your workflow"));
    }

    #[test]
    fn parse_claude_response_folds_cache_tokens_into_usage() {
        // Anthropic reports cache traffic as separate counters; dropping
        // them undercounted real spend on caching-enabled endpoints. The
        // full prompt bill (input + cache read + cache creation) rolls into
        // prompt_tokens, with the split preserved for below-rate billing.
        let json = serde_json::json!({
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn",
            "usage": {
                "input_tokens": 100,
                "output_tokens": 50,
                "cache_read_input_tokens": 8000,
                "cache_creation_input_tokens": 2000
            }
        });
        let response = parse_claude_response(&json).unwrap();
        assert_eq!(response.usage.prompt_tokens, 10_100);
        assert_eq!(response.usage.completion_tokens, 50);
        assert_eq!(response.usage.cache_read_tokens, 8_000);
        assert_eq!(response.usage.cache_creation_tokens, 2_000);
    }

    #[test]
    fn parse_claude_response_without_cache_counters_defaults_to_zero() {
        // Endpoints that never enable caching omit the cache counters —
        // the parse must not invent tokens.
        let json = serde_json::json!({
            "content": [{"type": "text", "text": "ok"}],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 100, "output_tokens": 50}
        });
        let response = parse_claude_response(&json).unwrap();
        assert_eq!(response.usage.prompt_tokens, 100);
        assert_eq!(response.usage.cache_read_tokens, 0);
        assert_eq!(response.usage.cache_creation_tokens, 0);
    }

    #[test]
    fn parse_openai_response_folds_deepseek_cache_tokens_into_usage() {
        // DeepSeek reports prompt_cache_hit_tokens / prompt_cache_miss_tokens
        // natively (prompt_tokens = hit + miss). Mapping the hit count into
        // cache_read_tokens keeps below-rate billing honest; before PR #960
        // only the Anthropic counters were wired, leaving this dead on real
        // DeepSeek traffic.
        let json = serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": "ok"},
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 10_100,
                "prompt_cache_hit_tokens": 8_000,
                "prompt_cache_miss_tokens": 2_100,
                "completion_tokens": 50
            }
        });
        let response = parse_openai_response(&json, "deepseek").unwrap();
        assert_eq!(response.usage.prompt_tokens, 10_100);
        assert_eq!(response.usage.cache_read_tokens, 8_000);
        assert_eq!(response.usage.completion_tokens, 50);
    }

    #[test]
    fn parse_openai_response_cached_tokens_fallback() {
        // OpenAI/Groq/Azure omit DeepSeek's native counters; when they do
        // send `prompt_tokens_details.cached_tokens` (OpenAI-compatible
        // shape) the parse honors it as a fallback instead of inventing
        // tokens. Endpoints carrying neither field land at 0 — covered by
        // `parse_openai_response_text`.
        let json = serde_json::json!({
            "choices": [{
                "message": {"role": "assistant", "content": "ok"},
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 100,
                "prompt_tokens_details": {"cached_tokens": 40},
                "completion_tokens": 50
            }
        });
        let response = parse_openai_response(&json, "openai").unwrap();
        assert_eq!(response.usage.prompt_tokens, 100);
        assert_eq!(response.usage.cache_read_tokens, 40);
        assert_eq!(response.usage.cache_creation_tokens, 0);
    }

    // ── OpenAI Responses API parsing (issue #1888) ────────────────────────

    #[test]
    fn parse_responses_text_concatenates_output_text_parts() {
        // Text lives in `output[]` `message` items' `output_text` content
        // parts; every part of every message item is concatenated (the
        // Responses API can split one reply across parts).
        let json = serde_json::json!({
            "id": "resp_1",
            "object": "response",
            "status": "completed",
            "output": [
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [
                        {"type": "output_text", "text": "Hello", "annotations": []},
                        {"type": "output_text", "text": ", world!", "annotations": []}
                    ]
                },
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": " Done.", "annotations": []}]
                }
            ],
            "usage": {
                "input_tokens": 12,
                "output_tokens": 7,
                "input_tokens_details": {"cached_tokens": 4}
            }
        });
        let response = parse_openai_responses_response(&json, "openai-responses").unwrap();
        assert_eq!(response.content.as_deref(), Some("Hello, world! Done."));
        assert!(response.tool_calls.is_none());
        assert_eq!(response.finish_reason, "stop");
        assert_eq!(response.usage.prompt_tokens, 12);
        assert_eq!(response.usage.completion_tokens, 7);
        assert_eq!(response.usage.cache_read_tokens, 4);
        assert_eq!(response.usage.cache_creation_tokens, 0);
    }

    #[test]
    fn parse_responses_tool_calls_use_call_id_as_the_tool_call_id() {
        let json = serde_json::json!({
            "status": "completed",
            "output": [{
                "type": "function_call",
                "id": "fc_1",
                "call_id": "call_1",
                "name": "lookup_tool",
                "arguments": "{\"tool\": \"STAR\"}"
            }],
            "usage": {"input_tokens": 50, "output_tokens": 20}
        });
        let response = parse_openai_responses_response(&json, "openai-responses").unwrap();
        assert!(response.content.is_none());
        assert_eq!(response.finish_reason, "tool_calls");
        let calls = response.tool_calls.expect("function_call item must parse");
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].id, "call_1");
        assert_eq!(calls[0].name, "lookup_tool");
        assert_eq!(calls[0].arguments, r#"{"tool": "STAR"}"#);
    }

    #[test]
    fn parse_responses_keeps_prose_and_tool_calls_together() {
        let json = serde_json::json!({
            "status": "completed",
            "output": [
                {
                    "type": "message",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": "Checking the registry."}]
                },
                {
                    "type": "function_call",
                    "call_id": "call_9",
                    "name": "lookup_tool",
                    "arguments": "{}"
                }
            ]
        });
        let response = parse_openai_responses_response(&json, "openai-responses").unwrap();
        assert_eq!(response.content.as_deref(), Some("Checking the registry."));
        let calls = response.tool_calls.expect("tool call present");
        assert_eq!(calls[0].id, "call_9");
        assert_eq!(response.finish_reason, "tool_calls");
    }

    #[test]
    fn parse_responses_keeps_malformed_arguments_raw_and_missing_as_empty() {
        // Same contract as the chat parser (parse_tool_calls_strict):
        // malformed arguments pass through raw (the orchestrator gate
        // rejects them), a missing `arguments` field is "" never "{}".
        let json = serde_json::json!({
            "status": "completed",
            "output": [
                {"type": "function_call", "call_id": "c1", "name": "lookup_tool", "arguments": "{\"tool\": \"STA"},
                {"type": "function_call", "call_id": "c2", "name": "lookup_skill"}
            ]
        });
        let response = parse_openai_responses_response(&json, "openai-responses").unwrap();
        let calls = response.tool_calls.unwrap();
        assert_eq!(calls[0].arguments, "{\"tool\": \"STA");
        assert_ne!(calls[0].arguments, "{}");
        assert_eq!(calls[1].arguments, "");
        assert_ne!(calls[1].arguments, "{}");
    }

    #[test]
    fn parse_responses_errors_on_structurally_broken_tool_call() {
        // A function_call item without a call_id cannot be represented —
        // surface AiError::ToolError like the chat parser rather than a
        // silently dropped tool call.
        for item in [
            serde_json::json!({"type": "function_call", "name": "lookup_tool", "arguments": "{}"}),
            serde_json::json!({"type": "function_call", "call_id": "call_1", "arguments": "{}"}),
        ] {
            let json = serde_json::json!({"status": "completed", "output": [item]});
            let err = parse_openai_responses_response(&json, "openai-responses").unwrap_err();
            assert!(
                matches!(err, AiError::ToolError { .. }),
                "expected ToolError, got {err:?}"
            );
        }
    }

    #[test]
    fn parse_responses_incomplete_maps_to_length() {
        // status: "incomplete" with reason max_output_tokens is the truncation
        // signature the orchestrator's length guard keys on.
        let json = serde_json::json!({
            "status": "incomplete",
            "incomplete_details": {"reason": "max_output_tokens"},
            "output": [{
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "partial"}]
            }]
        });
        let response = parse_openai_responses_response(&json, "openai-responses").unwrap();
        assert_eq!(response.finish_reason, "length");
        assert_eq!(response.content.as_deref(), Some("partial"));

        // An incomplete status without details also maps to length; an
        // unrelated incomplete reason is preserved verbatim.
        let json = serde_json::json!({
            "status": "incomplete",
            "output": [{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "x"}]}]
        });
        assert_eq!(
            parse_openai_responses_response(&json, "openai-responses")
                .unwrap()
                .finish_reason,
            "length"
        );
        let json = serde_json::json!({
            "status": "incomplete",
            "incomplete_details": {"reason": "content_filter"},
            "output": [{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "x"}]}]
        });
        assert_eq!(
            parse_openai_responses_response(&json, "openai-responses")
                .unwrap()
                .finish_reason,
            "content_filter"
        );
    }

    #[test]
    fn parse_responses_missing_or_empty_output_is_a_provider_error() {
        for json in [
            serde_json::json!({"status": "completed"}),
            serde_json::json!({"status": "completed", "output": []}),
            serde_json::json!({"status": "completed", "output": "not-an-array"}),
        ] {
            let err = parse_openai_responses_response(&json, "openai-responses").unwrap_err();
            match err {
                AiError::Provider { provider, message } => {
                    assert_eq!(provider, "openai-responses");
                    assert!(message.contains("output"), "unexpected message: {message}");
                }
                other => panic!("expected AiError::Provider, got {other:?}"),
            }
        }
    }

    #[test]
    fn parse_responses_usage_handles_null_details_and_missing_usage() {
        // The school proxy returns `input_tokens_details: null` on some
        // models; cached tokens fall back to the chat-completions cache
        // fields, and an absent usage object yields zero rather than a panic.
        let json = serde_json::json!({
            "status": "completed",
            "output": [{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "ok"}]}],
            "usage": {
                "input_tokens": 30,
                "output_tokens": 9,
                "input_tokens_details": null,
                "prompt_tokens_details": {"cached_tokens": 11}
            }
        });
        let response = parse_openai_responses_response(&json, "openai-responses").unwrap();
        assert_eq!(response.usage.prompt_tokens, 30);
        assert_eq!(response.usage.completion_tokens, 9);
        assert_eq!(response.usage.cache_read_tokens, 11);

        let json = serde_json::json!({
            "status": "completed",
            "output": [{"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "ok"}]}]
        });
        let response = parse_openai_responses_response(&json, "openai-responses").unwrap();
        assert_eq!(response.usage.prompt_tokens, 0);
        assert_eq!(response.usage.completion_tokens, 0);
        assert_eq!(response.usage.cache_read_tokens, 0);
    }

    #[test]
    fn parse_responses_ignores_reasoning_and_unknown_output_items() {
        // Reasoning output items (type "reasoning") are not text and must not
        // leak into `content`; only `output_text` parts do.
        let json = serde_json::json!({
            "status": "completed",
            "output": [
                {"type": "reasoning", "id": "rs_1", "summary": []},
                {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "answer"}]}
            ]
        });
        let response = parse_openai_responses_response(&json, "openai-responses").unwrap();
        assert_eq!(response.content.as_deref(), Some("answer"));
        assert!(response.reasoning_content.is_none());
        assert_eq!(response.finish_reason, "stop");
    }

    #[test]
    fn parse_responses_message_content_as_plain_string_is_text() {
        // Some gateways collapse `content` to a bare string.
        let json = serde_json::json!({
            "status": "completed",
            "output": [{"type": "message", "role": "assistant", "content": "plain reply"}]
        });
        let response = parse_openai_responses_response(&json, "openai-responses").unwrap();
        assert_eq!(response.content.as_deref(), Some("plain reply"));
    }

    #[test]
    fn to_anthropic_messages_emits_tool_use_blocks() {
        let messages = vec![
            Message::system("sys"),
            Message::user("do it"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "tc-1".into(),
                name: "lookup_tool".into(),
                arguments: "{\"query\":\"fastqc\"}".into(),
            }]),
            Message::tool("tc-1", "lookup_tool", "found 8"),
        ];
        let (system, msgs) = to_anthropic_messages(&messages);
        assert_eq!(system, "sys");
        // msgs: [user, assistant-with-tool_use, user-with-tool_result]
        let assistant = &msgs[1];
        assert_eq!(assistant["role"], "assistant");
        let blocks = assistant["content"].as_array().unwrap();
        let tool_use = blocks
            .iter()
            .find(|b| b["type"] == "tool_use")
            .expect("assistant turn must carry the tool_use block");
        assert_eq!(tool_use["id"], "tc-1");
        assert_eq!(tool_use["name"], "lookup_tool");
        assert_eq!(tool_use["input"]["query"], "fastqc");
        let result = &msgs[2];
        assert_eq!(result["role"], "user");
        assert_eq!(result["content"][0]["tool_use_id"], "tc-1");
    }

    #[test]
    fn two_round_tool_transcript_pairs_every_tool_use() {
        // Mirror the orchestrator's two-round transcript exactly.
        let messages = vec![
            Message::system("sys"),
            Message::user("make a pipeline"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "call_00".into(),
                name: "lookup_tool".into(),
                arguments: "{\"query\":\"fastqc\"}".into(),
            }]),
            Message::tool("call_00", "lookup_tool", "found 8"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "call_01".into(),
                name: "lookup_skill".into(),
                arguments: "{\"query\":\"fastqc qc\"}".into(),
            }]),
            Message::tool("call_01", "lookup_skill", "no skills"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        // Every tool_use block must be immediately followed by a matching
        // tool_result block in the NEXT message (Anthropic's pairing rule).
        for (i, msg) in msgs.iter().enumerate() {
            if msg["role"] != "assistant" {
                continue;
            }
            let uses: Vec<&serde_json::Value> = msg["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| b["type"] == "tool_use")
                .collect();
            if uses.is_empty() {
                continue;
            }
            let next = &msgs[i + 1];
            assert_eq!(next["role"], "user", "tool_result must follow tool_use");
            let results: Vec<&serde_json::Value> = next["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| b["type"] == "tool_result")
                .collect();
            for u in &uses {
                assert!(
                    results.iter().any(|r| r["tool_use_id"] == u["id"]),
                    "tool_use {} has no immediate tool_result.\nassistant={}\nnext={}",
                    u["id"],
                    msg,
                    next
                );
            }
        }
    }

    #[test]
    fn multi_tool_round_coalesces_results_into_one_message() {
        // A single assistant round may carry MULTIPLE tool_use blocks;
        // Anthropic requires ALL their tool_result blocks in the ONE message
        // that immediately follows.
        let messages = vec![
            Message::system("sys"),
            Message::user("make a pipeline"),
            Message::assistant_with_tools(vec![
                ToolCall {
                    id: "call_00".into(),
                    name: "lookup_tool".into(),
                    arguments: "{}".into(),
                },
                ToolCall {
                    id: "call_01".into(),
                    name: "lookup_skill".into(),
                    arguments: "{}".into(),
                },
            ]),
            Message::tool("call_00", "lookup_tool", "found 8"),
            Message::tool("call_01", "lookup_skill", "none"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        // [user, assistant(2 tool_use), user(2 tool_result)]
        assert_eq!(msgs.len(), 3, "results must coalesce: {msgs:#?}");
        let results = &msgs[2]["content"];
        let results = results.as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert!(results.iter().any(|r| r["tool_use_id"] == "call_00"));
        assert!(results.iter().any(|r| r["tool_use_id"] == "call_01"));
    }

    #[test]
    fn compress_transcript_drops_unpaired_tool_results() {
        // A cut that lands mid tool group would keep tool_result blocks
        // whose declaring assistant turn was dropped — Anthropic rejects
        // those outright, turning a recoverable overflow into a hard 400.
        let messages = vec![
            Message::system("sys"),
            Message::user("u1"),
            Message::assistant("a1"),
            Message::user("u2"),
            Message::assistant_with_tools(vec![
                ToolCall {
                    id: "call_00".into(),
                    name: "lookup_tool".into(),
                    arguments: "{}".into(),
                },
                ToolCall {
                    id: "call_01".into(),
                    name: "lookup_skill".into(),
                    arguments: "{}".into(),
                },
            ]),
            Message::tool("call_00", "lookup_tool", "found 8"),
            Message::tool("call_01", "lookup_skill", "none"),
            Message::user("u3"),
            Message::assistant("a3"),
            Message::user("u4"),
            Message::assistant("a4"),
        ];
        // 10 non-system turns, keep 6 → the cut lands on call_00's result;
        // both of its unpaired results are dropped with the declaring turn.
        let compressed = compress_transcript(&messages).expect("droppable turns exist");
        assert_eq!(compressed.len(), 2 + 4, "got {compressed:#?}");
        assert!(
            compressed.iter().all(|m| m.role != MessageRole::Tool),
            "unpaired tool results must not survive compression: {compressed:#?}"
        );
        assert!(compressed[1].content.contains("6 earlier turns omitted"));
        assert_eq!(compressed.last().unwrap().content, "a4");

        // Whatever survives must still convert to a paired Anthropic
        // transcript (no tool_result without a preceding tool_use).
        let (_system, msgs) = to_anthropic_messages(&compressed);
        let mut declared: Vec<String> = Vec::new();
        for m in &msgs {
            for block in m["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("tool_use") => {
                        declared.push(block["id"].as_str().unwrap_or("").to_string());
                    }
                    Some("tool_result") => assert!(
                        declared.contains(&block["tool_use_id"].as_str().unwrap_or("").to_string()),
                        "tool_result {} without a declared tool_use",
                        block["tool_use_id"]
                    ),
                    _ => {}
                }
            }
        }
        assert!(
            declared.is_empty(),
            "the compressed tail declares no tool_use, so none may remain"
        );

        // A cut that does NOT break a tool group keeps the pairing intact.
        let paired = vec![
            Message::system("sys"),
            Message::user("u1"),
            Message::assistant("a1"),
            Message::user("u2"),
            Message::assistant("a2"),
            Message::user("u3"),
            Message::assistant("a3"),
            Message::user("u4"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "call_09".into(),
                name: "lookup_tool".into(),
                arguments: "{}".into(),
            }]),
            Message::tool("call_09", "lookup_tool", "found 8"),
        ];
        let compressed = compress_transcript(&paired).expect("droppable turns exist");
        assert!(
            compressed.iter().any(|m| m.role == MessageRole::Tool),
            "a tool group inside the kept tail must survive: {compressed:#?}"
        );
        let (_system, msgs) = to_anthropic_messages(&compressed);
        let last = msgs.last().unwrap();
        assert_eq!(last["content"][0]["tool_use_id"], "call_09");
    }

    #[test]
    fn to_anthropic_messages_drops_undeclared_tool_result() {
        // A transcript that lost its declaring assistant turn (compressed,
        // reloaded from a session, or hand-built) must not be sent verbatim:
        // Anthropic rejects a tool_result whose tool_use_id was never
        // declared and the whole request fails with a 400. The two user
        // turns left behind (u1 and u2) coalesce into ONE message, because
        // Anthropic also rejects consecutive same-role turns (issue #1696).
        let messages = vec![
            Message::system("sys"),
            Message::user("u1"),
            Message::tool("call_orphan", "lookup_tool", "found 8"),
            Message::user("u2"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        assert_eq!(
            msgs.len(),
            1,
            "the orphan tool_result turn is dropped and the user turns merge: {msgs:#?}"
        );
        assert!(
            msgs.iter().all(|m| m["content"].as_array().is_none()),
            "no block array may remain: {msgs:#?}"
        );
        assert_eq!(msgs[0]["content"], "u1\n\nu2");

        // A declared result still passes through unchanged.
        let paired = vec![
            Message::system("sys"),
            Message::user("u1"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "call_ok".into(),
                name: "lookup_tool".into(),
                arguments: "{}".into(),
            }]),
            Message::tool("call_ok", "lookup_tool", "found 8"),
        ];
        let (_system, msgs) = to_anthropic_messages(&paired);
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[2]["content"][0]["tool_use_id"], "call_ok");
    }

    #[test]
    fn to_anthropic_messages_merges_consecutive_user_turns() {
        // `ai explain`'s JSON retry used to push a bare user directive after
        // the initial user message; Anthropic rejects non-alternating roles
        // with 400. The wire guard must merge them instead.
        let messages = vec![
            Message::system("sys"),
            Message::user("explain this"),
            Message::user("reply with JSON"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        assert_eq!(msgs.len(), 1, "consecutive user turns merge: {msgs:#?}");
        assert_eq!(msgs[0]["role"], "user");
        assert_eq!(msgs[0]["content"], "explain this\n\nreply with JSON");
    }

    #[test]
    fn to_anthropic_messages_merges_consecutive_assistant_turns() {
        let messages = vec![
            Message::system("sys"),
            Message::user("hi"),
            Message::assistant("part one"),
            Message::assistant("part two"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        assert_eq!(
            msgs.len(),
            2,
            "consecutive assistant turns merge: {msgs:#?}"
        );
        assert_eq!(msgs[1]["role"], "assistant");
        assert_eq!(msgs[1]["content"], "part one\n\npart two");
    }

    #[test]
    fn to_anthropic_messages_merges_text_into_tool_result_user_message() {
        // A plain user turn after a tool_result message is still a `user`
        // turn on the wire — it must join the same message as a text block
        // so roles stay alternating and the tool_result stays paired.
        let messages = vec![
            Message::system("sys"),
            Message::user("hi"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "call_1".into(),
                name: "lookup_tool".into(),
                arguments: "{}".into(),
            }]),
            Message::tool("call_1", "lookup_tool", "found 8"),
            Message::user("now summarize"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        assert_eq!(
            msgs.len(),
            3,
            "text merges into the user message: {msgs:#?}"
        );
        assert_eq!(msgs[2]["role"], "user");
        let blocks = msgs[2]["content"].as_array().expect("block array");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0]["type"], "tool_result");
        assert_eq!(blocks[0]["tool_use_id"], "call_1");
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "now summarize");
    }

    #[test]
    fn to_anthropic_messages_places_a_later_tool_result_before_merged_text() {
        // A user note between two tool results in the same round must not
        // push the second tool_result behind the text block: Anthropic
        // requires every tool_result block to lead the user turn (issue
        // #1735).
        let messages = vec![
            Message::system("sys"),
            Message::user("hi"),
            Message::assistant_with_tools(vec![
                ToolCall {
                    id: "call_1".into(),
                    name: "lookup_tool".into(),
                    arguments: "{}".into(),
                },
                ToolCall {
                    id: "call_2".into(),
                    name: "lookup_skill".into(),
                    arguments: "{}".into(),
                },
            ]),
            Message::tool("call_1", "lookup_tool", "found 8"),
            Message::user("note"),
            Message::tool("call_2", "lookup_skill", "none"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        assert_eq!(msgs.len(), 3, "one merged user turn: {msgs:#?}");
        assert_eq!(msgs[2]["role"], "user");
        let blocks = msgs[2]["content"].as_array().expect("block array");
        assert_eq!(blocks.len(), 3, "two results and the note: {blocks:#?}");
        assert_eq!(blocks[0]["type"], "tool_result");
        assert_eq!(blocks[0]["tool_use_id"], "call_1");
        assert_eq!(blocks[1]["type"], "tool_result");
        assert_eq!(blocks[1]["tool_use_id"], "call_2");
        assert_eq!(blocks[2]["type"], "text");
        assert_eq!(blocks[2]["text"], "note");
    }

    #[test]
    fn to_anthropic_messages_promotes_user_text_after_tool_result_block() {
        // Promoting a plain-string user message because a tool_result
        // follows it must put the tool_result FIRST, with the note as a
        // trailing text block (issue #1735).
        let messages = vec![
            Message::system("sys"),
            Message::user("hi"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "call_1".into(),
                name: "lookup_tool".into(),
                arguments: "{}".into(),
            }]),
            Message::user("note"),
            Message::tool("call_1", "lookup_tool", "found 8"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        assert_eq!(msgs.len(), 3, "one merged user turn: {msgs:#?}");
        assert_eq!(msgs[2]["role"], "user");
        let blocks = msgs[2]["content"].as_array().expect("block array");
        assert_eq!(blocks.len(), 2, "result then note: {blocks:#?}");
        assert_eq!(blocks[0]["type"], "tool_result");
        assert_eq!(blocks[0]["tool_use_id"], "call_1");
        assert_eq!(blocks[1]["type"], "text");
        assert_eq!(blocks[1]["text"], "note");
    }

    #[test]
    fn to_anthropic_messages_skips_empty_assistant_text() {
        // An empty or whitespace-only assistant reply is not prose: emitting
        // an empty text block would be rejected by Anthropic.
        let messages = vec![
            Message::system("sys"),
            Message::user("hi"),
            Message::assistant("   "),
            Message::user("try again"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        assert_eq!(msgs.len(), 1, "empty assistant turn is skipped: {msgs:#?}");
        assert_eq!(msgs[0]["content"], "hi\n\ntry again");
    }

    #[test]
    fn to_anthropic_messages_roles_always_alternate() {
        // Every messy transcript the CLI can build must come out as strictly
        // alternating user/assistant roles (Anthropic 400 guard).
        let messages = vec![
            Message::system("sys"),
            Message::user("u1"),
            Message::user("u2"),
            Message::assistant("a1"),
            Message::assistant("a2"),
            Message::user("u3"),
            Message::assistant_with_tools(vec![ToolCall {
                id: "call_a".into(),
                name: "lookup_tool".into(),
                arguments: "{}".into(),
            }]),
            Message::assistant_with_tools(vec![ToolCall {
                id: "call_b".into(),
                name: "lookup_tool".into(),
                arguments: "{}".into(),
            }]),
            Message::tool("call_a", "lookup_tool", "r1"),
            Message::tool("call_b", "lookup_tool", "r2"),
            Message::user("u4"),
            Message::assistant("a3"),
        ];
        let (_system, msgs) = to_anthropic_messages(&messages);
        for pair in msgs.windows(2) {
            assert_ne!(
                pair[0]["role"], pair[1]["role"],
                "roles must alternate: {msgs:#?}"
            );
        }
        // u1+u2 merge into one user turn, a1+a2 into one assistant turn, u3
        // is a standalone user turn, then the two tool-call rounds merge into
        // ONE assistant turn so their tool_results share the next user turn,
        // and `u4` joins that same user turn as a text block.
        assert_eq!(msgs.len(), 6, "unexpected turn count: {msgs:#?}");
        let assistant = &msgs[3];
        assert_eq!(assistant["role"], "assistant");
        let uses = assistant["content"]
            .as_array()
            .expect("assistant block array")
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .count();
        assert_eq!(
            uses, 2,
            "both tool calls in one assistant turn: {assistant}"
        );
        let results = &msgs[4];
        assert_eq!(results["role"], "user");
        let results = results["content"].as_array().expect("user block array");
        assert_eq!(results[0]["tool_use_id"], "call_a");
        assert_eq!(results[1]["tool_use_id"], "call_b");
        assert_eq!(results[2]["type"], "text");
        assert_eq!(results[2]["text"], "u4");
        assert_eq!(msgs[5]["role"], "assistant");
    }

    #[test]
    fn request_bodies_include_temperature_when_set() {
        let messages = vec![Message::user("hi")];
        // 0.0 is a meaningful value ("deterministic") and must be sent,
        // not treated as unset.
        let claude = ClaudeBackend::new("k".into(), None, None)
            .expect("build claude test backend")
            .with_temperature(Some(0.0));
        assert_eq!(claude.build_body(&messages, &[])["temperature"], 0.0);
        let openai = OpenAiBackend::new("k".into(), None, None)
            .expect("build openai test backend")
            .with_temperature(Some(0.3));
        assert_eq!(openai.build_body(&messages, &[])["temperature"], 0.3);
        let ollama = build_ollama_body(&messages, &[], "llama3", Some(0.7));
        assert_eq!(ollama["options"]["temperature"], 0.7);

        // Unset → the field is omitted and the endpoint default applies.
        let claude = ClaudeBackend::new("k".into(), None, None).expect("build claude test backend");
        assert!(
            claude
                .build_body(&messages, &[])
                .get("temperature")
                .is_none()
        );
        let openai = OpenAiBackend::new("k".into(), None, None).expect("build openai test backend");
        assert!(
            openai
                .build_body(&messages, &[])
                .get("temperature")
                .is_none()
        );
        assert!(
            build_ollama_body(&messages, &[], "llama3", None)
                .get("options")
                .is_none()
        );
    }

    #[test]
    fn rate_limited_carries_retry_after_header() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(reqwest::header::RETRY_AFTER, "30".parse().unwrap());
        assert_eq!(retry_after_header(&headers), Some(30));
        match classify_http_error_with_retry_after(
            "openai",
            429,
            "slow down",
            None,
            retry_after_header(&headers),
        ) {
            AiError::RateLimited { retry_after, .. } => assert_eq!(retry_after, Some(30)),
            other => panic!("expected RateLimited, got {other:?}"),
        }

        // The HTTP-date form is not guessed, and an absent header stays None.
        let mut http_date = reqwest::header::HeaderMap::new();
        http_date.insert(
            reqwest::header::RETRY_AFTER,
            "Wed, 21 Oct 2015 07:28:00 GMT".parse().unwrap(),
        );
        assert!(retry_after_header(&http_date).is_none());
        assert!(retry_after_header(&reqwest::header::HeaderMap::new()).is_none());
        // Callers that classify without a header keep the old behavior.
        assert!(matches!(
            classify_http_error("openai", 429, "rate limit", None),
            AiError::RateLimited {
                retry_after: None,
                ..
            }
        ));
    }

    #[test]
    fn build_body_omits_empty_reasoning_content() {
        // The agent loop builds every assistant turn with
        // `reasoning_content: Some("")` when the model sent none; some
        // openai-compatible endpoints reject an empty reasoning field.
        let messages = vec![
            Message::system("sys"),
            Message::assistant_with_reasoning("answer", ""),
            Message::assistant_with_tools_and_reasoning(
                vec![ToolCall {
                    id: "call_1".into(),
                    name: "lookup_tool".into(),
                    arguments: "{}".into(),
                }],
                "",
            ),
            Message::assistant_with_reasoning("answer", "step by step"),
        ];
        let backend =
            OpenAiBackend::new("k".into(), None, None).expect("build openai test backend");
        let body = backend.build_body(&messages, &[]);
        let msgs = body["messages"].as_array().unwrap();
        assert!(
            msgs[1].get("reasoning_content").is_none(),
            "empty reasoning must be omitted: {}",
            msgs[1]
        );
        assert!(
            msgs[2].get("reasoning_content").is_none(),
            "empty reasoning must be omitted: {}",
            msgs[2]
        );
        assert_eq!(msgs[3]["reasoning_content"], "step by step");
    }

    #[test]
    fn tool_call_turn_keeps_prose_on_all_three_wire_serializers() {
        // Issue #1749: when the model narrates a plan alongside tool calls,
        // every serializer must keep BOTH the assistant prose and the tool
        // call on the assistant turn (Anthropic: a text block before the
        // tool_use blocks; OpenAI/Ollama: `content` plus `tool_calls`).
        let prose = "Checking the knowledge base for exact tool pins.";
        let messages = vec![
            Message::system("sys"),
            Message::user("make a pipeline"),
            Message::assistant_with_tools_reasoning_content(
                prose,
                vec![ToolCall {
                    id: "call_1".into(),
                    name: "lookup_tool".into(),
                    arguments: r#"{"query":"fastqc"}"#.into(),
                }],
                "reasoning step",
            ),
            Message::tool("call_1", "lookup_tool", "found 8"),
        ];

        // Anthropic: text block first, then the tool_use block.
        let (_system, anthropic) = to_anthropic_messages(&messages);
        let assistant = &anthropic[1];
        assert_eq!(assistant["role"], "assistant");
        let blocks = assistant["content"].as_array().unwrap();
        assert_eq!(
            blocks.len(),
            2,
            "one text block + one tool_use block: {blocks:#?}"
        );
        assert_eq!(blocks[0]["type"], "text");
        assert_eq!(blocks[0]["text"], prose);
        assert_eq!(blocks[1]["type"], "tool_use");
        assert_eq!(blocks[1]["id"], "call_1");
        assert_eq!(blocks[1]["name"], "lookup_tool");

        // OpenAI: content and tool_calls on the same assistant message.
        let openai = OpenAiBackend::new("k".into(), None, None)
            .expect("build openai test backend")
            .build_body(&messages, &[]);
        let msgs = openai["messages"].as_array().unwrap();
        assert_eq!(msgs[2]["role"], "assistant");
        assert_eq!(msgs[2]["content"], prose);
        assert_eq!(msgs[2]["tool_calls"][0]["id"], "call_1");
        assert_eq!(msgs[2]["reasoning_content"], "reasoning step");

        // Ollama: content plus tool_calls.
        let ollama = build_ollama_body(&messages, &[], "llama3", None);
        let msgs = ollama["messages"].as_array().unwrap();
        assert_eq!(msgs[2]["role"], "assistant");
        assert_eq!(msgs[2]["content"], prose);
        assert_eq!(msgs[2]["tool_calls"][0]["function"]["name"], "lookup_tool");
    }

    // ── Resolved-config-chain provider construction (RB-14) ───────────────

    /// A resolved chain config with an explicit provider/model selection —
    /// exactly what `AiConfig::resolve_chain_with_env` returns after a
    /// workflow/project tier names them.
    fn chain_config(kind: ProviderKind, model: &str) -> crate::config::AiConfig {
        crate::config::AiConfig {
            enabled: true,
            provider: kind,
            provider_explicit: true,
            model: Some(model.to_string()),
            ..crate::config::AiConfig::default()
        }
    }

    #[test]
    fn chain_provider_and_model_override_the_environment() {
        // The RB-14 bug: the provider was built from the environment before
        // the workflow `[ai]` section was resolved, so the env's DeepSeek
        // selection silently won over `provider = "ollama"` + `model =
        // "qwen3"` in the workflow. With the chain resolved first, the
        // explicit chain selection must win (and the credential resolves for
        // the final kind — here none is needed).
        let config = chain_config(ProviderKind::Ollama, "qwen3");
        let env = EnvSnapshot {
            oxo_flow_provider: Some("deepseek".into()),
            deepseek_api_key: Some("sk-env-deepseek".into()),
            ollama_host: Some("http://10.0.0.5:11434".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&config, None, &env);
        assert_eq!(provider.name(), "ollama");
        assert_eq!(provider.model().as_deref(), Some("qwen3"));
        assert!(
            provider
                .api_url()
                .unwrap()
                .starts_with("http://10.0.0.5:11434"),
            "OLLAMA_HOST remains the endpoint tier for an explicitly selected ollama"
        );
    }

    #[test]
    fn chain_explicit_provider_without_credential_degrades_to_noop() {
        // A workflow switching to claude must never borrow the saved
        // DeepSeek key (a cross-provider credential leak to another origin).
        let config = chain_config(ProviderKind::Claude, "claude-sonnet-4-20250514");
        let saved = crate::config::AiConfig {
            enabled: true,
            provider: ProviderKind::DeepSeek,
            provider_explicit: true,
            api_key: Some("sk-saved-deepseek".into()),
            ..crate::config::AiConfig::default()
        };
        let env = EnvSnapshot {
            deepseek_api_key: Some("sk-env-deepseek".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&config, Some(&saved), &env);
        assert!(
            matches!(provider, AiProvider::Noop),
            "claude selected with no ANTHROPIC credential must degrade, not reuse the DeepSeek key"
        );
    }

    #[test]
    fn chain_saved_key_is_reused_only_for_the_same_provider() {
        let saved = crate::config::AiConfig {
            enabled: true,
            provider: ProviderKind::Claude,
            provider_explicit: true,
            api_key: Some("sk-saved-claude".into()),
            model: Some("saved-model".into()),
            ..crate::config::AiConfig::default()
        };
        let env = EnvSnapshot::default();

        // Same provider: the saved credential applies.
        let same = chain_config(ProviderKind::Claude, "workflow-model");
        let provider = config_chain_provider(&same, Some(&saved), &env);
        assert_eq!(provider.name(), "claude");
        assert_eq!(provider.model().as_deref(), Some("workflow-model"));

        // Environment credential outranks the saved one for the same kind.
        let env_with_key = EnvSnapshot {
            anthropic_auth_token: Some("sk-env-claude".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&same, Some(&saved), &env_with_key);
        match provider {
            AiProvider::Claude(p) => assert_eq!(p.api_key, "sk-env-claude"),
            other => panic!("expected claude, got {}", other.name()),
        }
    }

    #[test]
    fn chain_model_override_applies_without_an_explicit_provider() {
        // A workflow may pin only the model; the env / saved / detection
        // tiers still choose the provider and the pinned model applies.
        let config = crate::config::AiConfig {
            model: Some("qwen3".into()),
            ..crate::config::AiConfig::default()
        };
        assert!(!config.provider_explicit);
        let env = EnvSnapshot {
            ollama_host: Some("http://localhost:11434".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&config, None, &env);
        assert_eq!(provider.name(), "ollama");
        assert_eq!(provider.model().as_deref(), Some("qwen3"));
    }

    #[test]
    fn chain_temperature_reaches_the_provider_used_by_a_request() {
        // Issue #1702: `[ai] temperature` was parsed and validated but never
        // threaded into the provider. Both config-chain branches must apply
        // it, and the resulting backend must serialise it into the request
        // body.
        let messages = vec![Message::user("hi")];

        // Explicit provider branch (workflow/project selected it).
        let config = crate::config::AiConfig {
            temperature: Some(0.35),
            ..chain_config(ProviderKind::OpenAi, "gpt-4o")
        };
        let env = EnvSnapshot {
            openai_api_key: Some("sk-test-key".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&config, None, &env);
        match &provider {
            AiProvider::OpenAi(backend) => {
                assert_eq!(backend.temperature, Some(0.35));
                assert_eq!(backend.build_body(&messages, &[])["temperature"], 0.35);
            }
            other => panic!("expected openai, got {}", other.name()),
        }

        // Fallback branch (no explicit provider; env detection picks the
        // backend and the resolved temperature still applies).
        let config = crate::config::AiConfig {
            temperature: Some(0.4),
            ..crate::config::AiConfig::default()
        };
        assert!(!config.provider_explicit);
        let env = EnvSnapshot {
            ollama_host: Some("http://localhost:11434".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&config, None, &env);
        match &provider {
            AiProvider::Ollama(backend) => assert_eq!(backend.temperature, Some(0.4)),
            other => panic!("expected ollama, got {}", other.name()),
        }

        // Unset temperature stays omitted.
        let config = chain_config(ProviderKind::OpenAi, "gpt-4o");
        let env_with_key = EnvSnapshot {
            openai_api_key: Some("sk-test-key".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&config, None, &env_with_key);
        match &provider {
            AiProvider::OpenAi(backend) => {
                assert_eq!(backend.temperature, None);
                assert!(
                    backend
                        .build_body(&messages, &[])
                        .get("temperature")
                        .is_none()
                );
            }
            other => panic!("expected openai, got {}", other.name()),
        }
    }

    #[test]
    fn blank_env_url_and_model_values_are_treated_as_unset() {
        // Issue #1700: an exported-but-empty `OXO_FLOW_AI_MODEL=` /
        // `OXO_FLOW_AI_API_URL=` (and blank per-provider variables) used to
        // override the provider default with a blank model and a relative
        // `/v1/chat/completions` endpoint that made every call fail with
        // "builder error".
        let env = EnvSnapshot {
            oxo_flow_api_key: Some("sk-test-key".into()),
            oxo_flow_api_url: Some(String::new()),
            oxo_flow_model: Some(String::new()),
            openai_base_url: Some("  ".into()),
            openai_model: Some("\t".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("openai", None, &env);
        assert_eq!(provider.name(), "openai");
        assert_eq!(provider.model().as_deref(), Some(OPENAI_DEFAULT_MODEL));
        assert_eq!(provider.api_url().as_deref(), Some(OPENAI_API_URL));

        let env = EnvSnapshot {
            anthropic_auth_token: Some("sk-test-key".into()),
            oxo_flow_api_url: Some(String::new()),
            oxo_flow_model: Some(String::new()),
            anthropic_base_url: Some(String::new()),
            anthropic_model: Some(String::new()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("claude", None, &env);
        assert_eq!(provider.name(), "claude");
        assert_eq!(provider.model().as_deref(), Some(CLAUDE_DEFAULT_MODEL));
        assert_eq!(provider.api_url().as_deref(), Some(CLAUDE_API_URL));

        let env = EnvSnapshot {
            deepseek_api_key: Some("sk-test-key".into()),
            oxo_flow_api_url: Some(String::new()),
            oxo_flow_model: Some(String::new()),
            deepseek_base_url: Some(String::new()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("deepseek", None, &env);
        assert_eq!(provider.name(), "deepseek");
        assert_eq!(provider.model().as_deref(), Some(DEEPSEEK_DEFAULT_MODEL));
        assert_eq!(provider.api_url().as_deref(), Some(DEEPSEEK_API_URL));

        let env = EnvSnapshot {
            oxo_flow_api_url: Some(String::new()),
            oxo_flow_model: Some(String::new()),
            ollama_host: Some(String::new()),
            ollama_model: Some(String::new()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("ollama", None, &env);
        assert_eq!(provider.name(), "ollama");
        assert_eq!(provider.model().as_deref(), Some(OLLAMA_DEFAULT_MODEL));
        assert_eq!(provider.api_url().as_deref(), Some(OLLAMA_API_URL));

        // Blank values must not shadow a usable per-provider value either.
        let env = EnvSnapshot {
            openai_api_key: Some("sk-test-key".into()),
            oxo_flow_api_url: Some("  ".into()),
            oxo_flow_model: Some(String::new()),
            openai_base_url: Some("http://192.0.2.10:8080/v1".into()),
            openai_model: Some("gpt-4.1".into()),
            ..EnvSnapshot::default()
        };
        let provider = resolve_ok("openai", None, &env);
        assert_eq!(provider.model().as_deref(), Some("gpt-4.1"));
        assert_eq!(
            provider.api_url().as_deref(),
            Some("http://192.0.2.10:8080/v1/chat/completions")
        );

        // The environment tier reports the same blank-as-unset contract.
        let tier = env_provider_tier_from(&env).expect("openai tier");
        assert_eq!(tier.model.as_deref(), Some("gpt-4.1"));
        assert_eq!(tier.api_url.as_deref(), Some("http://192.0.2.10:8080/v1"));
        let blank_tier = env_provider_tier_from(&EnvSnapshot {
            oxo_flow_provider: Some("openai".into()),
            oxo_flow_api_url: Some(String::new()),
            oxo_flow_model: Some("  ".into()),
            openai_api_key: Some("sk-test-key".into()),
            ..EnvSnapshot::default()
        })
        .expect("openai tier");
        assert_eq!(blank_tier.model, None);
        assert_eq!(blank_tier.api_url, None);
    }

    #[test]
    fn chain_disabled_pin_outranks_an_explicit_provider() {
        let config = chain_config(ProviderKind::Ollama, "qwen3");
        let env = EnvSnapshot {
            oxo_flow_provider: Some("disabled".into()),
            ollama_host: Some("http://localhost:11434".into()),
            ..EnvSnapshot::default()
        };
        assert!(matches!(
            config_chain_provider(&config, None, &env),
            AiProvider::Noop
        ));
    }

    #[test]
    fn provider_switch_never_reuses_the_saved_providers_origin_model_or_key() {
        // RB-14 review (HIGH): the resolved chain carries a saved DeepSeek
        // config and the env tier switches to Claude. Neither the saved
        // endpoint, model, nor key may reach the Claude backend — the env
        // credential/endpoint/model are authoritative.
        let saved = crate::config::AiConfig {
            enabled: true,
            provider: ProviderKind::DeepSeek,
            provider_explicit: true,
            api_url: Some("http://127.0.0.1:9/deepseek".into()),
            model: Some("saved-deepseek-model".into()),
            api_key: Some("sk-saved-deepseek".into()),
            ..crate::config::AiConfig::default()
        };
        let env_layer = crate::config::AiConfig {
            enabled: true,
            provider: ProviderKind::Claude,
            provider_explicit: true,
            ..crate::config::AiConfig::default()
        };
        let config = crate::config::AiConfig::resolve_chain_with_env(
            Some(&saved),
            Some(&env_layer),
            None,
            None,
            None,
        );
        let env = EnvSnapshot {
            oxo_flow_provider: Some("claude".into()),
            anthropic_auth_token: Some("sk-env-claude".into()),
            anthropic_base_url: Some("https://claude-origin.example.com".into()),
            anthropic_model: Some("claude-env-model".into()),
            deepseek_api_key: Some("sk-env-deepseek".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&config, Some(&saved), &env);
        match provider {
            AiProvider::Claude(p) => {
                assert_eq!(p.api_key, "sk-env-claude", "the env credential must win");
                assert_eq!(p.model, "claude-env-model", "the saved model must not leak");
                assert!(
                    p.api_url.starts_with("https://claude-origin.example.com"),
                    "the saved endpoint must not leak: {}",
                    p.api_url
                );
                assert!(!p.api_url.contains("127.0.0.1:9"));
            }
            other => panic!("expected claude, got {}", other.name()),
        }
    }

    #[test]
    fn invalid_provider_env_does_not_override_an_explicit_chain_selection() {
        // A typo'd OXO_FLOW_AI_PROVIDER is ignored (with a warning from the
        // shared predicate) rather than silencing the explicit selection.
        let config = chain_config(ProviderKind::Ollama, "qwen3");
        let env = EnvSnapshot {
            oxo_flow_provider: Some("cluade".into()),
            ollama_host: Some("http://localhost:11434".into()),
            ..EnvSnapshot::default()
        };
        let provider = config_chain_provider(&config, None, &env);
        assert_eq!(provider.name(), "ollama");
        assert_eq!(provider.model().as_deref(), Some("qwen3"));
    }

    #[test]
    fn provider_env_is_invalid_recognizes_typos_only() {
        assert!(provider_env_is_invalid("cluade"));
        assert!(provider_env_is_invalid("open-ai2"));
        assert!(provider_env_is_invalid(" cluade "));
        assert!(!provider_env_is_invalid(""));
        assert!(!provider_env_is_invalid("   "));
        assert!(!provider_env_is_invalid("disabled"));
        assert!(!provider_env_is_invalid(" disabled "));
        assert!(!provider_env_is_invalid("claude"));
        assert!(!provider_env_is_invalid(" claude "));
        assert!(!provider_env_is_invalid("open-ai"));
    }

    #[test]
    fn env_value_is_set_treats_blank_as_unset() {
        assert!(!env_value_is_set(None));
        assert!(!env_value_is_set(Some("")));
        assert!(!env_value_is_set(Some(" \t\n")));
        assert!(env_value_is_set(Some("http://localhost:11434")));
        assert!(env_value_is_set(Some(" disabled ")));
    }

    #[test]
    fn degraded_reason_names_the_failure_class() {
        // Explicit off switch.
        let reason = degraded_reason_in(None, "disabled");
        assert_eq!(reason.code, AI_DEGRADED_DISABLED_BY_ENV);
        assert!(reason.message.contains("disabled"));

        // A selected provider with no usable credential carries the
        // machine-readable code and the exact env variable to set.
        let reason = degraded_reason_in(Some(ProviderKind::Claude), "");
        assert_eq!(reason.code, AI_DEGRADED_CREDENTIAL_MISSING);
        assert!(reason.message.contains("'claude'"), "{}", reason.message);
        assert!(reason.suggestion.contains("ANTHROPIC_AUTH_TOKEN"));
        assert!(reason.suggestion.contains("ai setup"));

        // A typo'd OXO_FLOW_AI_PROVIDER is its own class.
        let reason = degraded_reason_in(None, "cluade");
        assert_eq!(reason.code, AI_DEGRADED_PROVIDER_INVALID);
        assert!(reason.message.contains("cluade"));

        // Nothing configured at all.
        let reason = degraded_reason_in(None, "");
        assert_eq!(reason.code, AI_DEGRADED_NOT_CONFIGURED);

        // Structured output is serializable with the stable code.
        let json =
            serde_json::to_value(degraded_reason_in(Some(ProviderKind::OpenAi), "")).unwrap();
        assert_eq!(json["code"], AI_DEGRADED_CREDENTIAL_MISSING);
        assert!(json["message"].as_str().unwrap().contains("openai"));
    }

    #[test]
    fn save_ai_config_none_key_preserves_stored_key_only_for_the_same_provider() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");
        save_ai_config_to(
            &path,
            "claude",
            Some("sk-original"),
            Some("https://x"),
            Some("m1"),
            None,
        );
        let read = |p: &std::path::Path| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
        };
        // Runtime reconfiguration without a key must not wipe the credential
        // while the provider stays the same.
        save_ai_config_to(&path, "claude", None, Some("https://y"), Some("m2"), None);
        let after = read(&path);
        assert_eq!(after["provider"], "claude");
        assert_eq!(
            after["api_key"], "sk-original",
            "stored key must survive a keyless save for the same provider"
        );
        assert_eq!(after["api_url"], "https://y");
        assert_eq!(after["model"], "m2");

        // Switching providers without a key must never leave the old
        // provider's credential under the new provider's name (issue #1702
        // review): a later CLI run would send it to the new endpoint.
        save_ai_config_to(&path, "openai", None, Some("https://gw"), Some("m3"), None);
        let after = read(&path);
        assert_eq!(after["provider"], "openai");
        assert_eq!(
            after["api_key"], "",
            "a keyless save for another provider must clear the stored key"
        );
        assert!(
            !std::fs::read_to_string(&path)
                .unwrap()
                .contains("sk-original")
        );

        // An explicit empty key clears it as well.
        save_ai_config_to(&path, "openai", Some("sk-openai"), None, None, None);
        save_ai_config_to(&path, "openai", Some(""), None, None, None);
        assert_eq!(read(&path)["api_key"], "");
    }

    #[test]
    fn save_ai_config_provider_match_is_trimmed_and_case_insensitive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");
        save_ai_config_to(&path, " Claude ", Some("sk-ant"), None, None, None);
        assert_eq!(read_stored_provider(&path), " Claude ");
        save_ai_config_to(&path, "claude", None, None, None, None);
        assert_eq!(
            read_stored_api_key(&path),
            "sk-ant",
            "case and surrounding whitespace are the same provider"
        );
        // An unreadable/empty stored provider never counts as a match.
        std::fs::write(&path, r#"{"api_key":"sk-orphan"}"#).unwrap();
        assert!(!stored_provider_matches(&path, "openai"));
        save_ai_config_to(&path, "openai", None, None, None, None);
        assert_eq!(read_stored_api_key(&path), "");
        assert_eq!(read_stored_provider(&path), "openai");
    }

    #[test]
    fn save_ai_config_with_replace_temperature_clears_on_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");
        save_ai_config_to(
            &path,
            "deepseek",
            Some("sk-test"),
            Some("https://api.example"),
            Some("model-1"),
            Some(0.25),
        );
        assert_eq!(load_ai_config_from(&path).unwrap().temperature, Some(0.25));

        // Replace(None) clears the persisted temperature and keeps the
        // same-provider credential, endpoint, and model.
        save_ai_config_to_with(
            &path,
            "deepseek",
            None,
            Some("https://api.example"),
            Some("model-1"),
            StoredTemperature::Replace(None),
        );
        let loaded = load_ai_config_from(&path).unwrap();
        assert_eq!(loaded.temperature, None);
        assert_eq!(loaded.api_key, "sk-test");
        assert_eq!(loaded.model, "model-1");
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(json["temperature"].is_null(), "cleared temperature is null");

        // Replace(Some) writes the value.
        save_ai_config_to_with(
            &path,
            "deepseek",
            None,
            None,
            None,
            StoredTemperature::Replace(Some(0.75)),
        );
        assert_eq!(load_ai_config_from(&path).unwrap().temperature, Some(0.75));
    }

    fn read_json(path: &std::path::Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn dir_file_names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("read temp dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn persist_sampling_temperature_creates_a_temperature_only_file_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("ai_config.json");

        persist_sampling_temperature_at(&path, Some(0.35));
        let json = read_json(&path);
        assert_eq!(json["provider"], "");
        assert_eq!(json["api_key"], "");
        assert_eq!(json["api_url"], "");
        assert_eq!(json["model"], "");
        assert_eq!(json["temperature"], 0.35);
        // Temperature-only files read back as "no saved provider tier"
        // without warning (issue #1785).
        let loaded = load_ai_config_from(&path).expect("temperature-only file parses");
        assert_eq!(loaded.provider, "");
        assert_eq!(loaded.temperature, Some(0.35));
        assert!(
            crate::config::AiConfig::from_saved_config(&loaded).is_none(),
            "a temperature-only file must read back as no saved provider tier"
        );

        // Clearing a missing file must never create one.
        let absent = dir.path().join("absent").join("ai_config.json");
        persist_sampling_temperature_at(&absent, None);
        assert!(!absent.exists());
        // No temp files survive a temperature write.
        assert_eq!(dir_file_names(dir.path()), vec!["nested".to_string()]);
        assert_eq!(
            dir_file_names(path.parent().unwrap()),
            vec!["ai_config.json".to_string()]
        );
    }

    #[test]
    fn persist_sampling_temperature_preserves_every_other_field() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");
        let seeded = serde_json::json!({
            "provider": "claude",
            "api_key": "sk-cli-saved",
            "api_url": "https://cli.example/v1",
            "model": "cli-model",
            "temperature": null,
            "extra": {"kept": true},
        });
        std::fs::write(&path, serde_json::to_string_pretty(&seeded).unwrap()).unwrap();

        // Some writes only the temperature.
        persist_sampling_temperature_at(&path, Some(0.4));
        let json = read_json(&path);
        assert_eq!(json["provider"], "claude");
        assert_eq!(json["api_key"], "sk-cli-saved");
        assert_eq!(json["api_url"], "https://cli.example/v1");
        assert_eq!(json["model"], "cli-model");
        assert_eq!(json["temperature"], 0.4);
        assert_eq!(json["extra"]["kept"], true);

        // None clears the temperature to null, leaving everything else as is.
        persist_sampling_temperature_at(&path, None);
        let json = read_json(&path);
        assert!(json["temperature"].is_null());
        assert_eq!(json["provider"], "claude");
        assert_eq!(json["api_key"], "sk-cli-saved");
        assert_eq!(json["api_url"], "https://cli.example/v1");
        assert_eq!(json["model"], "cli-model");

        // Clearing when the temperature is already null does not rewrite.
        let before = std::fs::read_to_string(&path).unwrap();
        persist_sampling_temperature_at(&path, None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

        // A file without a temperature key stays without one on None.
        let no_temperature = serde_json::json!({
            "provider": "openai",
            "api_key": "sk-keep",
            "api_url": "",
            "model": "",
        });
        std::fs::write(&path, serde_json::to_string(&no_temperature).unwrap()).unwrap();
        persist_sampling_temperature_at(&path, None);
        assert_eq!(read_json(&path), no_temperature);
    }

    #[test]
    fn persist_sampling_temperature_leaves_unreadable_or_invalid_files_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");

        // Invalid JSON is never overwritten.
        std::fs::write(&path, "{not json").unwrap();
        persist_sampling_temperature_at(&path, Some(0.5));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");
        persist_sampling_temperature_at(&path, None);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{not json");

        // A non-object JSON document is never overwritten.
        std::fs::write(&path, "[1,2,3]").unwrap();
        persist_sampling_temperature_at(&path, Some(0.5));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1,2,3]");

        // An invalid temperature warns and leaves a valid file untouched.
        std::fs::write(&path, r#"{"provider":"claude","temperature":0.2}"#).unwrap();
        persist_sampling_temperature_at(&path, Some(3.5));
        assert_eq!(read_json(&path)["temperature"], 0.2);
        persist_sampling_temperature_at(&path, Some(f64::NAN));
        assert_eq!(read_json(&path)["temperature"], 0.2);
    }

    #[test]
    fn persist_sampling_temperature_is_owner_only_and_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");
        persist_sampling_temperature_at(&path, Some(0.7));
        assert_eq!(
            dir_file_names(dir.path()),
            vec!["ai_config.json".to_string()]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        persist_sampling_temperature_at(&path, Some(0.8));
        assert_eq!(read_json(&path)["temperature"], 0.8);
        assert_eq!(
            dir_file_names(dir.path()),
            vec!["ai_config.json".to_string()]
        );
    }

    #[test]
    fn restore_config_bytes_round_trips_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");
        let bytes = br#"{"provider":"claude","api_key":"sk-restore"}"#;
        restore_config_bytes(&path, bytes).expect("restore writes the destination");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        let names: Vec<String> = std::fs::read_dir(dir.path())
            .expect("read temp dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(names, vec!["ai_config.json".to_string()]);

        // A failed restore (unwritable location) reports the error and never
        // leaves an empty or partial file at the destination.
        let missing = dir.path().join("no-such-dir").join("ai_config.json");
        assert!(restore_config_bytes(&missing, bytes).is_err());
        assert!(!missing.exists());
    }

    #[cfg(unix)]
    #[test]
    fn save_ai_config_creates_owner_only_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");
        save_ai_config_to(&path, "claude", Some("sk-secret"), None, None, None);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "the config holds an API key and must never be created group/world readable"
        );

        // A pre-existing wider file is narrowed by the next save.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        save_ai_config_to(&path, "claude", Some("sk-secret"), None, None, None);
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "an existing world-readable config must be narrowed"
        );
    }

    #[test]
    fn save_ai_config_writes_atomically_and_leaves_no_temp_files() {
        // Issue #1703: the save used to truncate the destination in place, so
        // a crash or concurrent reader could observe an empty/partial JSON.
        // The atomic sibling-temp + rename path leaves exactly one file and
        // the content is complete after each overwrite.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");

        save_ai_config_to(
            &path,
            "claude",
            Some("sk-first"),
            Some("https://first.example"),
            Some("model-1"),
            None,
        );
        save_ai_config_to(
            &path,
            "claude",
            None,
            Some("https://second.example"),
            Some("model-2"),
            None,
        );

        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .expect("read temp dir")
            .map(|entry| {
                entry
                    .expect("dir entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec!["ai_config.json".to_string()],
            "no temp file may survive an atomic save"
        );
        let json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read config"))
                .expect("saved config is valid JSON");
        assert_eq!(json["provider"], "claude");
        assert_eq!(json["api_key"], "sk-first");
        assert_eq!(json["api_url"], "https://second.example");
        assert_eq!(json["model"], "model-2");
        assert_eq!(
            read_stored_api_key(&path),
            "sk-first",
            "the key-preservation read still sees the final file"
        );
    }

    #[test]
    fn save_ai_config_round_trips_temperature_and_none_preserves_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ai_config.json");
        save_ai_config_to(
            &path,
            "deepseek",
            Some("sk-test"),
            Some("https://api.example"),
            Some("model-1"),
            Some(0.25),
        );
        let loaded = load_ai_config_from(&path).expect("load round-trip config");
        assert_eq!(loaded.temperature, Some(0.25));
        assert_eq!(loaded.provider, "deepseek");
        assert_eq!(loaded.model, "model-1");

        // A field-less reconfigure (web settings / DB restore) keeps the
        // persisted temperature instead of resetting it to the provider default.
        save_ai_config_to(
            &path,
            "openai",
            None,
            Some("https://other.example"),
            Some("model-2"),
            None,
        );
        let loaded = load_ai_config_from(&path).expect("load preserved config");
        assert_eq!(loaded.temperature, Some(0.25));
        assert_eq!(loaded.provider, "openai");

        // A hand-edited out-of-range temperature is ignored on load.
        let bad = serde_json::json!({
            "provider": "openai",
            "api_key": "sk-test",
            "api_url": "",
            "model": "",
            "temperature": 5.5,
        });
        std::fs::write(&path, serde_json::to_string(&bad).unwrap()).unwrap();
        assert_eq!(load_ai_config_from(&path).unwrap().temperature, None);
    }

    #[test]
    fn resolve_provider_applies_saved_temperature_to_saved_tier_only() {
        let saved = ("openai", "sk-saved", "https://saved.example/v1", "m");
        let env = EnvSnapshot::default();
        let provider = resolve_provider_with_temperature("", Some(saved), Some(0.4), &env).unwrap();
        assert!(matches!(
            provider,
            AiProvider::OpenAi(ref backend) if backend.temperature == Some(0.4)
        ));

        // Explicit env provider wins over the saved tier, so the saved
        // temperature must not be applied to it.
        let env = EnvSnapshot {
            openai_api_key: Some("sk-env".into()),
            ..EnvSnapshot::default()
        };
        let provider =
            resolve_provider_with_temperature("openai", Some(saved), Some(0.4), &env).unwrap();
        assert!(matches!(
            provider,
            AiProvider::OpenAi(ref backend) if backend.temperature.is_none()
        ));
    }

    #[test]
    fn config_chain_whitespace_model_falls_back_and_invalid_temperature_is_ignored() {
        let env = EnvSnapshot {
            ollama_host: Some("http://127.0.0.1:11434".into()),
            ..EnvSnapshot::default()
        };
        let config = crate::config::AiConfig {
            enabled: true,
            provider: ProviderKind::Ollama,
            provider_explicit: true,
            model: Some("   ".into()),
            temperature: Some(f64::NAN),
            ..crate::config::AiConfig::default()
        };
        let provider = config_chain_provider(&config, None, &env);
        assert!(matches!(
            provider,
            AiProvider::Ollama(ref backend)
                if backend.model == "llama3"
                    && backend.temperature.is_none()
        ));

        // Fallback branch: whitespace overrides must not reach the backend.
        let config = crate::config::AiConfig {
            enabled: true,
            model: Some("  llama3  ".into()),
            api_url: Some("   ".into()),
            ..crate::config::AiConfig::default()
        };
        let provider = config_chain_provider(&config, None, &env);
        assert!(matches!(
            provider,
            AiProvider::Ollama(ref backend)
                if backend.model == "llama3"
                    && backend.api_url == "http://127.0.0.1:11434/api/chat"
        ));
    }

    #[test]
    fn create_private_file_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing");
        std::fs::write(&existing, "keep-existing").unwrap();
        let error = create_private_file(&existing).expect_err("existing file must be refused");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&existing).unwrap(), "keep-existing");
    }

    #[cfg(unix)]
    #[test]
    fn create_private_file_refuses_pre_planted_symlink() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, "keep-target").unwrap();
        let link = dir.path().join("link");
        symlink(&target, &link).unwrap();
        let error = create_private_file(&link).expect_err("symlink must be refused");
        assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep-target");
    }

    #[test]
    fn temp_ai_config_paths_are_unique_per_call() {
        let path = std::path::Path::new("/tmp/ai_config.json");
        assert_ne!(temp_ai_config_path(path), temp_ai_config_path(path));
    }

    #[test]
    fn windows_replace_fallback_only_matches_conflict_error_kinds() {
        assert!(rename_conflict_is_replaceable(&std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "exists"
        )));
        assert!(rename_conflict_is_replaceable(&std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "denied"
        )));
        assert!(!rename_conflict_is_replaceable(&std::io::Error::other(
            "sharing violation"
        )));
        assert!(!rename_conflict_is_replaceable(&std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "missing"
        )));
    }
}
