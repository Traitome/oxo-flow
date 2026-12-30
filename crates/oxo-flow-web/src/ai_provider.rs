//! AI provider abstraction layer (compatibility shim over oxo-flow-ai).
//!
//! This module delegates to `oxo_flow_ai` while preserving the original
//! `AiProviderRegistry` API for backward compatibility.

use oxo_flow_ai::config::AutoFixMode;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

// Re-export types unchanged
pub use oxo_flow_ai::provider::{
    AiProvider, ProviderConfig, ProviderKind, ai_config_path, create_provider,
    create_provider_from_env,
};

/// Sampling temperature currently configured on the shared runtime, if any.
/// Per-user and env-fallback providers must honor the configured/platform
/// temperature too (issue #1702).
fn configured_temperature() -> Option<f64> {
    oxo_flow_ai::AI
        .config()
        .ok()
        .and_then(|config| config.temperature)
}

/// Per-user provider cache (issue #82 follow-up): non-admin users' saved
/// AI keys resolve to THEIR provider, never reconfiguring the shared
/// runtime. Entries are invalidated whenever a config write lands.
static PER_USER_PROVIDERS: LazyLock<Mutex<HashMap<String, AiProvider>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Drop every cached per-user provider (server/env config changed) and every
/// cached translate result — a pre-change generation must never keep being
/// served after the runtime provider, endpoint, model, or credential changed
/// (issue #1783).
pub fn invalidate_provider_cache() {
    if let Ok(mut map) = PER_USER_PROVIDERS.lock() {
        map.clear();
    }
    crate::domains::ai::service::clear_translate_cache();
}

/// Drop one user's cached provider (their row changed) and that user's
/// cached translate results (issue #1783).
pub fn invalidate_provider_for(user_id: &str) {
    if let Ok(mut map) = PER_USER_PROVIDERS.lock() {
        map.remove(user_id);
    }
    crate::domains::ai::service::clear_translate_cache_for(user_id);
}

fn parse_provider_kind(kind: &str) -> Result<ProviderKind, String> {
    kind.parse()
        .map_err(|error: oxo_flow_ai::error::AiError| error.to_string())
}

/// Validate durable AI configuration before it is written. The settings API
/// must not persist a provider name that the runtime can never instantiate.
pub(crate) fn validate_provider_kind(kind: &str) -> Result<(), String> {
    if kind.eq_ignore_ascii_case("disabled") {
        return Ok(());
    }
    parse_provider_kind(kind).map(|_| ())
}

/// Whether a provider needs an API key to be usable.
///
/// Ollama is keyless by design and `disabled` selects no provider; every
/// other (validated) kind requires a credential. THE single definition for
/// the save-time key contract, status reporting, and provider resolution.
pub(crate) fn provider_requires_api_key(provider: &str) -> bool {
    !(provider.eq_ignore_ascii_case("ollama") || provider.eq_ignore_ascii_case("disabled"))
}

/// Whether a persisted row for `provider` is usable as stored.
///
/// `disabled` selects no provider and an unknown kind cannot be constructed;
/// keyless Ollama is always usable; every key-requiring kind needs a stored
/// key that decrypts to a non-blank credential (`sealed("")` is not usable).
pub(crate) fn provider_row_is_configured(provider: &str, stored_key: Option<&str>) -> bool {
    if provider.eq_ignore_ascii_case("disabled") || validate_provider_kind(provider).is_err() {
        return false;
    }
    !provider_requires_api_key(provider) || crate::infra::crypto::stored_key_is_usable(stored_key)
}

/// A resolved per-user provider plus whether shared-runtime fallback applies.
///
/// `allow_shared_fallback` is false only when the user has a non-disabled
/// row that cannot be used (a key-requiring row without a usable key, or an
/// unknown provider name): that row is a deliberate per-user configuration
/// and must fail closed as not-configured rather than silently borrowing the
/// shared server key (isolation in both directions).
#[derive(Clone)]
pub struct ResolvedProvider {
    pub provider: AiProvider,
    pub allow_shared_fallback: bool,
}

/// Resolve the acting user's provider and its fallback policy.
///
/// Resolution:
/// 1. `OXO_FLOW_AI_PROVIDER=disabled` pin → Noop (no shared fallback).
/// 2. A per-user row with provider `"disabled"` → the shared runtime (the row
///    is the documented "use the shared tier" reset), no cache.
/// 3. A per-user row for a valid key-requiring provider with a usable
///    (decrypted, non-blank) key → that provider, cached.
/// 4. A per-user row for keyless Ollama → that provider with the row's
///    endpoint/model, cached.
/// 5. A non-disabled row that is unusable — key-requiring without a usable
///    key, or an unknown provider name → Noop with shared fallback
///    DISALLOWED. A saved row without an api key never silently borrows the
///    server's key; callers answer `AI_NOT_CONFIGURED` (503).
/// 6. No per-user row → the shared runtime, read live on every call (the
///    global provider can be swapped at runtime, e.g. the scripted test
///    backend reinstalling itself between scenarios).
///
/// Returns a sanitized [`oxo_flow_ai::error::AiError`] when the provider's
/// timeout-bearing HTTP client cannot be built (issue #1609); handlers turn
/// that into a structured API error instead of panicking the request task.
pub async fn resolve_provider_for(
    user_id: &str,
) -> Result<ResolvedProvider, oxo_flow_ai::error::AiError> {
    // An explicit `OXO_FLOW_AI_PROVIDER=disabled` pin outranks every
    // persisted tier — including a per-user row saved before the pin — so
    // no stored key can spend money behind the operator's back.
    if oxo_flow_ai::provider::provider_pinned_disabled() {
        return Ok(ResolvedProvider {
            provider: AiProvider::Noop,
            allow_shared_fallback: false,
        });
    }
    if let Some(cached) = PER_USER_PROVIDERS
        .lock()
        .ok()
        .and_then(|map| map.get(user_id).cloned())
    {
        return Ok(ResolvedProvider {
            provider: cached,
            allow_shared_fallback: true,
        });
    }

    let shared = || ResolvedProvider {
        provider: AiProviderRegistry::global().get_provider(),
        allow_shared_fallback: true,
    };
    let row = match crate::infra::db::global_backend() {
        Some(backend) => backend
            .get_ai_provider_config(Some(user_id))
            .await
            .ok()
            .flatten(),
        None => None,
    };
    let Some(row) = row else {
        return Ok(shared());
    };
    // An explicit `disabled` row means "fall back to the shared runtime"
    // (the documented reset — there is no DELETE endpoint).
    if row.provider.eq_ignore_ascii_case("disabled") {
        return Ok(shared());
    }
    // Defense in depth (issue #1779): a row persisted before the save-time
    // SSRF screen (or seeded directly) must not become a live request target.
    // Fail closed with no shared fallback rather than dialing the URL.
    if let Some(api_url) = row.api_url.as_deref()
        && let Err(reason) = oxo_flow_ai::tools::builtin::screen_provider_api_url(
            api_url,
            crate::server::running_mode() == "personal",
        )
    {
        tracing::warn!(
            provider = %row.provider,
            reason = %reason,
            "stored AI provider api_url is disallowed — failing closed; re-save the AI configuration"
        );
        return Ok(ResolvedProvider {
            provider: AiProvider::Noop,
            allow_shared_fallback: false,
        });
    }
    let kind = match row.provider.parse::<ProviderKind>() {
        Ok(kind) => kind,
        Err(_) => {
            // A corrupt provider name must not silently become OpenAI — that
            // would route the user's key to an endpoint they never chose —
            // nor borrow the shared server key. Fail closed.
            tracing::warn!(
                provider = %row.provider,
                "stored AI provider for user is not a known provider — failing closed; re-save the AI configuration"
            );
            return Ok(ResolvedProvider {
                provider: AiProvider::Noop,
                allow_shared_fallback: false,
            });
        }
    };
    let key = if provider_requires_api_key(&row.provider) {
        // Rows are written through infra::crypto::seal; the helper decrypts
        // and rejects blank values (including `seal("")` ciphertext).
        match crate::infra::crypto::usable_plaintext(row.api_key.as_deref()) {
            Some(key) => Some(key),
            None => {
                tracing::warn!(
                    provider = %row.provider,
                    "per-user AI row has no usable API key — failing closed instead of borrowing the shared provider"
                );
                return Ok(ResolvedProvider {
                    provider: AiProvider::Noop,
                    allow_shared_fallback: false,
                });
            }
        }
    } else {
        None
    };
    let provider = create_provider(kind, key, row.api_url, row.model)?
        .with_temperature(configured_temperature());
    // Only per-user ROW hits are cached: shared-runtime fallbacks are read
    // live on every call.
    if let Ok(mut map) = PER_USER_PROVIDERS.lock() {
        map.insert(user_id.to_string(), provider.clone());
    }
    Ok(ResolvedProvider {
        provider,
        allow_shared_fallback: true,
    })
}

/// The provider a user's AI calls must use (see [`resolve_provider_for`]).
///
/// Returns a sanitized [`oxo_flow_ai::error::AiError`] when the provider's
/// timeout-bearing HTTP client cannot be built (issue #1609); handlers turn
/// that into a structured API error instead of panicking the request task.
pub async fn provider_for(user_id: &str) -> Result<AiProvider, oxo_flow_ai::error::AiError> {
    Ok(resolve_provider_for(user_id).await?.provider)
}

/// Compatibility wrapper — delegates to `oxo_flow_ai::AiRegistry`.
///
/// All original methods are preserved with the same signatures.
pub struct AiProviderRegistry;

/// The provider name to report for a registry state.
///
/// `AiConfig.provider` is a [`ProviderKind`] and has no "disabled" variant,
/// so a pinned-disabled or unconfigured registry carries a stale default
/// name (`deepseek`). Status surfaces must name what actually executes —
/// otherwise the startup log contradicts itself and `/api/health` masks the
/// disabled state.
fn reported_provider_name(active: &Result<AiProvider, oxo_flow_ai::error::AiError>) -> String {
    match active {
        Ok(provider) if provider.is_usable() => provider.name().to_string(),
        _ => "disabled".to_string(),
    }
}

/// The model to report for a registry state.
///
/// An explicit config model wins; otherwise the ACTIVE BACKEND's resolved
/// model is reported. Env-only deployments (`ANTHROPIC_MODEL` against an
/// Anthropic-compatible endpoint) used to report no model at all, so the
/// Settings status panel showed "Model: default" while every request went
/// to the configured model (issue #1040 B7). The same value now backs
/// `GET /api/ai/config/effective`.
fn reported_model(
    configured: Option<String>,
    active: &Result<AiProvider, oxo_flow_ai::error::AiError>,
) -> Option<String> {
    configured.or_else(|| match active {
        Ok(provider) if provider.is_usable() => provider.model(),
        _ => None,
    })
}

/// Whether a registry state should report `is_configured: true`.
///
/// The decision trusts the ACTIVE provider, not the config snapshot.
/// Status probes (metrics ai_provider component, settings UI) must agree
/// with what actually executes:
/// - Env-only deployments (`ANTHROPIC_AUTH_TOKEN` exported, no key in the
///   registry snapshot) carry their env-discovered credential internally.
/// - Ollama is keyless by design and its endpoint always resolves on the
///   ACTIVE backend (`OLLAMA_HOST`, or the localhost default). The old
///   snapshot-only check (`c.api_url.is_some()`) reported an env-only
///   OLLAMA_HOST deployment as disabled while chat/test succeeded — a
///   B7-class status-vs-executor contradiction.
fn reported_configured(
    enabled: bool,
    provider: &str,
    active: &Result<AiProvider, oxo_flow_ai::error::AiError>,
) -> bool {
    match active {
        // Test/scripted providers are always considered configured; they
        // do not need a real API key.
        Ok(AiProvider::Scripted(_)) => true,
        Ok(AiProvider::Noop) => false,
        // The active provider is real — trust it.
        Ok(_) => enabled && !provider.is_empty(),
        Err(_) => false,
    }
}

fn ai_config_for(
    kind: &str,
    api_key: Option<String>,
    api_url: Option<String>,
    model: Option<String>,
    temperature: Option<f64>,
) -> Result<oxo_flow_ai::config::AiConfig, String> {
    let kind_parsed = parse_provider_kind(kind)?;
    Ok(oxo_flow_ai::config::AiConfig {
        enabled: true,
        provider: kind_parsed,
        // A reconfigure call names its provider explicitly.
        provider_explicit: true,
        model,
        api_key,
        api_url,
        max_retries: oxo_flow_ai::config::default_max_retries(),
        auto_fix: AutoFixMode::Ask,
        temperature,
        skills: Vec::new(),
        team_profile: None,
    })
}

impl AiProviderRegistry {
    pub fn global() -> Self {
        Self
    }

    pub fn init_from_env(&self) {
        if let Err(error) = oxo_flow_ai::AI.init(None) {
            tracing::warn!(
                "AI registry initialization failed: {}",
                error.attribution_reason()
            );
        }
    }

    pub fn get_provider(&self) -> AiProvider {
        oxo_flow_ai::AI.provider().unwrap_or(AiProvider::Noop)
    }

    pub fn get_config(&self) -> ProviderConfig {
        oxo_flow_ai::AI
            .config()
            .map(|c| {
                let active_provider = oxo_flow_ai::AI.provider();
                let provider = reported_provider_name(&active_provider);
                let model = reported_model(c.model, &active_provider);
                let is_configured = reported_configured(c.enabled, &provider, &active_provider);
                ProviderConfig {
                    provider,
                    api_url: c.api_url,
                    model,
                    is_configured,
                }
            })
            .unwrap_or(ProviderConfig {
                provider: "disabled".to_string(),
                api_url: None,
                model: None,
                is_configured: false,
            })
    }

    /// Replace the shared runtime provider.
    ///
    /// `temperature` is the configured sampling temperature (`[ai]
    /// temperature`, issue #1702). `None` preserves the active runtime
    /// temperature (falling back to the persisted config file), because the
    /// settings endpoints have no temperature field of their own and must
    /// not reset the platform value; use [`reconfigure_authoritative`]
    /// when `None` must instead clear it.
    ///
    /// [`reconfigure_authoritative`]: Self::reconfigure_authoritative
    pub fn reconfigure(
        &self,
        kind: &str,
        api_key: Option<String>,
        api_url: Option<String>,
        model: Option<String>,
        temperature: Option<f64>,
    ) -> Result<(), String> {
        if kind.eq_ignore_ascii_case("disabled") {
            return oxo_flow_ai::AI.disable().map_err(|error| error.to_string());
        }
        let cfg = ai_config_for(kind, api_key, api_url, model, temperature)?;
        oxo_flow_ai::AI.reconfigure(cfg).map_err(|e| e.to_string())
    }

    /// [`reconfigure`](Self::reconfigure) with an authoritative temperature:
    /// `Some` sets it and `None` clears the previous and persisted value so
    /// the provider default applies. The platform-config tier uses this so
    /// removing `[ai] temperature` resets the server's sampling temperature
    /// (issue #1702 review).
    pub fn reconfigure_authoritative(
        &self,
        kind: &str,
        api_key: Option<String>,
        api_url: Option<String>,
        model: Option<String>,
        temperature: Option<f64>,
    ) -> Result<(), String> {
        if kind.eq_ignore_ascii_case("disabled") {
            return oxo_flow_ai::AI.disable().map_err(|error| error.to_string());
        }
        let cfg = ai_config_for(kind, api_key, api_url, model, temperature)?;
        oxo_flow_ai::AI
            .reconfigure_authoritative(cfg)
            .map_err(|e| e.to_string())
    }

    /// Apply `[ai] api_key_env` / `api_url` / `model` / `temperature` on top
    /// of the provider chosen by the environment, saved-config, or
    /// auto-detection tiers when the platform file names no provider
    /// (issue #1702 review). Returns whether a provider was overridden.
    pub fn override_active_provider(
        &self,
        api_key: Option<String>,
        api_url: Option<String>,
        model: Option<String>,
        temperature: Option<f64>,
    ) -> Result<bool, String> {
        oxo_flow_ai::AI
            .override_active_provider(api_key, api_url, model, temperature)
            .map_err(|e| e.to_string())
    }

    /// Clear the active provider's sampling temperature and the persisted
    /// temperature so the provider default applies (platform file without an
    /// `[ai]` section).
    pub fn clear_temperature(&self) -> Result<(), String> {
        oxo_flow_ai::AI
            .clear_temperature()
            .map_err(|e| e.to_string())
    }

    pub fn create_claude_from_env() -> Result<AiProvider, anyhow::Error> {
        // Canonical credential chain (#948 P2-3) — the constructors used to
        // hand-read env vars and had drifted (no trim, no blank-as-absent,
        // claude tier missing the OXO_FLOW_AI_API_KEY generic fallback).
        // create_provider applies the same env tiers as the CLI factory;
        // an unconfigured provider is surfaced as Err so the fallback
        // chain in `provider_candidates` skips it.
        let provider = create_provider(ProviderKind::Claude, None, None, None)?
            .with_temperature(configured_temperature());
        if !provider.is_usable() {
            return Err(anyhow::anyhow!(
                "ANTHROPIC_AUTH_TOKEN (or ANTHROPIC_API_KEY) not set"
            ));
        }
        Ok(provider)
    }

    pub fn create_openai_from_env() -> Result<AiProvider, anyhow::Error> {
        let provider = create_provider(ProviderKind::OpenAi, None, None, None)?
            .with_temperature(configured_temperature());
        if !provider.is_usable() {
            return Err(anyhow::anyhow!("OPENAI_API_KEY not set"));
        }
        Ok(provider)
    }

    pub fn create_ollama_from_env() -> Result<AiProvider, anyhow::Error> {
        // Ollama needs no credential: detection is gated on OLLAMA_HOST by
        // the caller (`provider_candidates`). OLLAMA_HOST / OLLAMA_MODEL ride
        // the canonical env snapshot now; only the shared HTTP client build
        // can fail here (issue #1609).
        Ok(create_provider(ProviderKind::Ollama, None, None, None)?
            .with_temperature(configured_temperature()))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        provider_requires_api_key, provider_row_is_configured, reported_configured, reported_model,
        reported_provider_name, validate_provider_kind,
    };

    #[test]
    fn provider_names_are_validated_before_durable_writes() {
        assert!(validate_provider_kind("openai").is_ok());
        assert!(validate_provider_kind("openai-responses").is_ok());
        assert!(validate_provider_kind("OpenAI-Responses").is_ok());
        assert!(validate_provider_kind("claude").is_ok());
        assert!(validate_provider_kind("disabled").is_ok());
        assert!(validate_provider_kind("definitely-not-a-provider").is_err());
    }

    #[test]
    fn openai_responses_is_a_key_requiring_provider() {
        // Issue #1888: the new provider uses the same credential contract as
        // the other keyed providers (and is not treated as keyless Ollama).
        assert!(provider_requires_api_key("openai-responses"));
        assert!(provider_requires_api_key("OpenAI-Responses"));
        assert!(!provider_requires_api_key("ollama"));
        assert!(!provider_requires_api_key("disabled"));

        // A stored row is usable only with a non-blank stored key.
        assert!(!provider_row_is_configured("openai-responses", None));
        assert!(!provider_row_is_configured("openai-responses", Some("")));
        assert!(!provider_row_is_configured("openai-responses", Some("  ")));
        assert!(provider_row_is_configured(
            "openai-responses",
            Some("sk-test")
        ));
        // Unknown names stay unusable regardless of a stored key.
        assert!(!provider_row_is_configured(
            "not-a-provider",
            Some("sk-test")
        ));
    }

    #[test]
    fn openai_responses_reports_its_own_provider_name() {
        use oxo_flow_ai::provider::{AiProvider, ProviderKind, create_provider};

        let responses = create_provider(
            ProviderKind::OpenAiResponses,
            Some("sk-test".into()),
            Some("http://127.0.0.1:9/v1".into()),
            Some("qwen3.8-flash-next".into()),
        )
        .expect("build openai-responses test provider");
        assert_eq!(responses.name(), "openai-responses");
        assert_eq!(
            responses.api_url().as_deref(),
            Some("http://127.0.0.1:9/v1/responses")
        );
        assert_eq!(
            reported_provider_name(&Ok(responses.clone())),
            "openai-responses"
        );
        assert_eq!(
            reported_model(None, &Ok(responses.clone())),
            Some("qwen3.8-flash-next".into())
        );
        assert!(reported_configured(
            true,
            "openai-responses",
            &Ok(responses)
        ));
        // The chat-completions provider keeps its own distinct name/route.
        let chat = create_provider(
            ProviderKind::OpenAi,
            Some("sk-test".into()),
            Some("http://127.0.0.1:9/v1".into()),
            Some("qwen3.8-flash-next".into()),
        )
        .expect("build openai test provider");
        assert_eq!(reported_provider_name(&Ok(chat)), "openai");
        assert_eq!(reported_provider_name(&Ok(AiProvider::Noop)), "disabled");
    }

    #[test]
    fn reported_provider_name_reflects_the_active_backend() {
        use oxo_flow_ai::error::AiError;
        use oxo_flow_ai::provider::{AiProvider, ProviderKind, create_provider};

        // A pinned-disabled (or unconfigured) registry used to report the
        // stale ProviderKind default (`deepseek`) while every AI surface was
        // off; the startup log then printed a contradictory provider story.
        assert_eq!(reported_provider_name(&Ok(AiProvider::Noop)), "disabled");
        assert_eq!(
            reported_provider_name(&Err(AiError::NotConfigured)),
            "disabled"
        );
        let deepseek = create_provider(
            ProviderKind::DeepSeek,
            Some("sk-test".into()),
            Some("http://127.0.0.1:9/v1".into()),
            None,
        )
        .expect("build deepseek test provider");
        assert_eq!(reported_provider_name(&Ok(deepseek)), "deepseek");
    }

    #[test]
    fn reported_model_falls_back_to_the_active_backend() {
        use oxo_flow_ai::error::AiError;
        use oxo_flow_ai::provider::{AiProvider, ProviderKind, create_provider};

        let claude = create_provider(
            ProviderKind::Claude,
            Some("sk-test".into()),
            Some("http://127.0.0.1:9".into()),
            Some("glm-4.6".into()),
        )
        .expect("build claude test provider");
        // An explicit config model always wins.
        assert_eq!(
            reported_model(Some("cli-model".into()), &Ok(claude.clone())),
            Some("cli-model".into())
        );
        // Without one, report the backend's resolved model — it used to be
        // None, which rendered as "Model: default" in Settings (B7).
        assert_eq!(reported_model(None, &Ok(claude)), Some("glm-4.6".into()));
        // Unconfigured registries never claim a model.
        assert_eq!(reported_model(None, &Ok(AiProvider::Noop)), None);
        assert_eq!(reported_model(None, &Err(AiError::NotConfigured)), None);
    }

    #[test]
    fn reported_configured_trusts_the_active_ollama_backend() {
        use oxo_flow_ai::error::AiError;
        use oxo_flow_ai::provider::{AiProvider, ProviderKind, create_provider};

        // Env-only OLLAMA_HOST deployment: the config snapshot carries no
        // api_url, but the active backend always resolves one — status must
        // not report "disabled" while chat/test succeed (B7-class).
        let ollama = create_provider(ProviderKind::Ollama, None, None, None)
            .expect("build ollama test provider");
        assert_eq!(ollama.name(), "ollama");
        assert!(ollama.api_url().is_some());
        assert!(reported_configured(true, "ollama", &Ok(ollama)));

        // Disabled pins and unconfigured registries stay unconfigured.
        assert!(!reported_configured(false, "ollama", &Ok(AiProvider::Noop)));
        assert!(!reported_configured(
            true,
            "ollama",
            &Err(AiError::NotConfigured)
        ));
    }
}
