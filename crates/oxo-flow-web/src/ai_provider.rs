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
    create_provider_from_env, save_ai_config,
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

/// Drop every cached per-user provider (server/env config changed).
pub fn invalidate_provider_cache() {
    if let Ok(mut map) = PER_USER_PROVIDERS.lock() {
        map.clear();
    }
}

/// Drop one user's cached provider (their row changed).
pub fn invalidate_provider_for(user_id: &str) {
    if let Ok(mut map) = PER_USER_PROVIDERS.lock() {
        map.remove(user_id);
    }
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

/// Resolve the provider a user's AI calls must use:
/// 1. their own saved row (provider != "disabled")
/// 2. the shared runtime (server row / env / default)
///
/// A saved row WITHOUT an api key yields a provider carrying an empty key
/// — the call fails loudly instead of silently borrowing the server's
/// key (isolation means no shared-secret leakage, in both directions).
///
/// Returns a sanitized [`oxo_flow_ai::error::AiError`] when the provider's
/// timeout-bearing HTTP client cannot be built (issue #1609); handlers turn
/// that into a structured API error instead of panicking the request task.
pub async fn provider_for(user_id: &str) -> Result<AiProvider, oxo_flow_ai::error::AiError> {
    // An explicit `OXO_FLOW_AI_PROVIDER=disabled` pin outranks every
    // persisted tier — including a per-user row saved before the pin — so
    // no stored key can spend money behind the operator's back.
    if oxo_flow_ai::provider::provider_pinned_disabled() {
        return Ok(AiProvider::Noop);
    }
    if let Some(cached) = PER_USER_PROVIDERS
        .lock()
        .ok()
        .and_then(|map| map.get(user_id).cloned())
    {
        return Ok(cached);
    }

    let mut resolved: Option<AiProvider> = None;
    let row = match crate::infra::db::global_backend() {
        Some(backend) => backend
            .get_ai_provider_config(Some(user_id))
            .await
            .ok()
            .flatten(),
        None => None,
    };
    if let Some(row) = row
        && row.provider != "disabled"
    {
        // Rows are written through infra::crypto::seal, so the stored value
        // may be a `v1:` ciphertext — decrypt before provider creation.
        let key = crate::infra::crypto::open(&row.api_key.unwrap_or_default());
        // A per-user row without a usable key falls back to the shared
        // runtime rather than creating a provider that fails with a cryptic
        // empty-credential builder error.
        if !key.trim().is_empty() {
            // A corrupt provider name must not silently become OpenAI —
            // that would route the user's key to an endpoint they never
            // chose. Skip the row (shared runtime stays in charge) and say
            // so, mirroring the invalid-env-name handling in oxo-flow-ai.
            let kind = match row.provider.parse::<ProviderKind>() {
                Ok(kind) => kind,
                Err(_) => {
                    tracing::warn!(
                        "stored AI provider '{}' for user is not a known provider — ignoring the row; re-save the AI configuration",
                        row.provider
                    );
                    return Ok(AiProviderRegistry::global().get_provider());
                }
            };
            resolved = Some(
                create_provider(kind, Some(key), row.api_url, row.model)?
                    .with_temperature(configured_temperature()),
            );
        }
    }

    // Only per-user ROW hits are cached: the shared-runtime fallback is
    // read live on every call — the global provider can be swapped at
    // runtime (e.g. the scripted test backend reinstalling itself
    // between scenarios), and a cached fallback would serve the STALE
    // provider (chat_agent_integration caught exactly that: "script
    // exhausted" from a cached first install).
    if let Some(provider) = resolved {
        if let Ok(mut map) = PER_USER_PROVIDERS.lock() {
            map.insert(user_id.to_string(), provider.clone());
        }
        return Ok(provider);
    }
    Ok(AiProviderRegistry::global().get_provider())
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
    /// temperature`, issue #1702); `None` keeps the provider default. The
    /// settings endpoints have no temperature field of their own, so they
    /// pass `None`; the platform-config tier forwards its configured value.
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
        let kind_parsed = parse_provider_kind(kind)?;

        let cfg = oxo_flow_ai::config::AiConfig {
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
        };

        oxo_flow_ai::AI.reconfigure(cfg).map_err(|e| e.to_string())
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
        reported_configured, reported_model, reported_provider_name, validate_provider_kind,
    };

    #[test]
    fn provider_names_are_validated_before_durable_writes() {
        assert!(validate_provider_kind("openai").is_ok());
        assert!(validate_provider_kind("claude").is_ok());
        assert!(validate_provider_kind("disabled").is_ok());
        assert!(validate_provider_kind("definitely-not-a-provider").is_err());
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
