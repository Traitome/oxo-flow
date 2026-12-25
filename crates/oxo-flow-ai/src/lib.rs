#![forbid(unsafe_code)]
//! oxo-flow-ai — AI provider abstraction, agent framework, and knowledge system.
//!
//! This crate is the shared AI foundation for all oxo-flow tools:
//! CLI, web server, IDE plugins, and third-party integrations.
//!
//! # Architecture
//!
//! ```text
//! ┌─────────────────────────────────────────┐
//! │  AiRegistry (global singleton)          │
//! │  AI::init() → AI::is_enabled() gate     │
//! ├─────────────────────────────────────────┤
//! │  provider  │  config  │  session        │
//! │  multi-    │  chain   │  audit +        │
//! │  backend   │  resolve │  archive        │
//! └─────────────────────────────────────────┘
//! ```
//!
//! # Quick start
//!
//! ```rust,ignore
//! // Initialize at startup
//! oxo_flow_ai::AI.init(None).ok();
//!
//! // Gate: skip AI if not configured
//! if oxo_flow_ai::AI.is_enabled() {
//!     let provider = oxo_flow_ai::AI.provider().unwrap();
//!     // let response = provider.chat("You are helpful.", "Hello!").await?;
//! }
//! ```

pub mod agent;
pub mod config;
pub mod error;
pub mod knowledge;
pub mod mcp;
pub mod plugin;
pub mod provider;
pub mod scripted;
pub mod session;
pub mod skill;
pub mod tools;
pub mod types;

use std::sync::RwLock;

use config::{AiConfig, is_valid_temperature};
use error::AiError;
use provider::{
    AiProvider, ProviderKind, create_provider, create_provider_from_env, provider_pinned_disabled,
};

// RB-14 surfaces: the CLI builds its provider from the resolved config
// chain and reports a structured degraded-mode reason when AI is enabled
// but unusable.
pub use provider::{
    AI_DEGRADED_CREDENTIAL_MISSING, AI_DEGRADED_DISABLED_BY_ENV, AI_DEGRADED_NOT_CONFIGURED,
    AI_DEGRADED_PROVIDER_INVALID, AiDegradedReason, create_provider_from_config_chain,
    degraded_reason,
};
use session::AiSession;

// ── Global registry ────────────────────────────────────────────────────────

/// Global AI registry — initialized once at process startup.
///
/// # Example
///
/// ```rust,ignore
/// oxo_flow_ai::AI.init(None).ok();
/// ```
pub struct AiRegistry {
    provider: RwLock<Option<AiProvider>>,
    config: RwLock<AiConfig>,
}

impl Default for AiRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl AiRegistry {
    pub fn new() -> Self {
        Self {
            provider: RwLock::new(None),
            config: RwLock::new(AiConfig::default()),
        }
    }

    /// Initialize the registry from environment variables + config file.
    ///
    /// Call once at process startup. If `overrides` is provided, it
    /// takes highest priority.
    pub fn init(&self, overrides: Option<AiConfig>) -> Result<(), AiError> {
        // Start with env-based config
        let mut config = AiConfig::from_env();

        // Apply explicit overrides
        if let Some(overrides) = overrides {
            config.merge(&overrides);
        }

        // Create the provider
        let mut provider = if config.enabled {
            create_provider(
                config.provider,
                config.api_key.clone(),
                config.api_url.clone(),
                config.model.clone(),
            )?
            .with_temperature(config.temperature)
        } else {
            AiProvider::Noop
        };
        // When the env tier (and any overrides) resolved to nothing, fall
        // through to the documented resolution chain — the persisted config
        // file written by `oxo-flow ai setup`, then auto-detection — the
        // same chain `create_provider_from_env` implements. Without this,
        // config-file-only setups resolved to Noop here after a restart
        // (audit #648).
        if matches!(provider, AiProvider::Noop) {
            let fallback = create_provider_from_env()?;
            provider = match config.temperature {
                Some(temperature) => fallback.with_temperature(Some(temperature)),
                None => fallback,
            };
            // Carry the temperature the fallback tier actually applied (the
            // saved-config tier reads its persisted value) into the config
            // snapshot so a later field-less reconfigure preserves it.
            if config.temperature.is_none() {
                config.temperature = provider.temperature();
            }
            config.enabled = !matches!(provider, AiProvider::Noop);
            if let Ok(kind) = provider.name().parse::<ProviderKind>() {
                config.provider = kind;
            }
        }

        let name = provider.name().to_string();
        let model = provider.model();

        // Store on THIS registry — the readers below read `self`, and
        // writing the global `AI` instead would let a non-global instance
        // silently flip process-global state while staying unconfigured
        // itself (audit #648).
        if let Ok(mut p) = self.provider.write() {
            *p = Some(provider);
        }
        if let Ok(mut c) = self.config.write() {
            *c = config;
        }

        tracing::info!(
            "AI registry initialized: provider={name}, model={}, enabled={}",
            model.as_deref().unwrap_or("default"),
            self.is_enabled()
        );
        Ok(())
    }

    /// Replace the active provider directly (test support — e.g. injecting
    /// a `ScriptedBackend` for deterministic runs without network access).
    pub fn set_provider(&self, provider: AiProvider) {
        if let Ok(mut p) = self.provider.write() {
            *p = Some(provider);
        }
    }

    /// Check if AI features are enabled.
    ///
    /// Returns `false` if AI is disabled or not configured. All AI code
    /// paths should check this before making any calls.
    pub fn is_enabled(&self) -> bool {
        self.config.read().map(|c| c.enabled).unwrap_or(false)
    }

    /// Get the current AI provider instance.
    ///
    /// Returns an error if AI is not configured.
    pub fn provider(&self) -> Result<AiProvider, AiError> {
        self.provider
            .read()
            .map_err(|_| AiError::Config {
                message: "AI registry lock poisoned".into(),
            })?
            .clone()
            .ok_or(AiError::NotConfigured)
    }

    /// Get the current configuration snapshot.
    pub fn config(&self) -> Result<AiConfig, AiError> {
        self.config
            .read()
            .map(|c| c.clone())
            .map_err(|_| AiError::Config {
                message: "AI registry lock poisoned".into(),
            })
    }

    /// Reconfigure the provider at runtime.
    ///
    /// Useful for web-based settings pages that persist AI config.
    ///
    /// An explicit `OXO_FLOW_AI_PROVIDER=disabled` pin outranks every
    /// runtime tier, so reconfiguration is refused while it is set — no
    /// settings save, startup tier, or future caller can resurrect a
    /// disabled registry (and the refusal happens before
    /// `~/.oxo-flow/ai_config.json` is rewritten).
    pub fn reconfigure(&self, config: AiConfig) -> Result<(), AiError> {
        self.reconfigure_with_pin(config, provider_pinned_disabled())
    }

    /// [`reconfigure`](Self::reconfigure) against an explicit pin state —
    /// the testable core. `oxo-flow-ai` forbids `unsafe`, so the pin is
    /// injected instead of mutating the process environment in tests.
    fn reconfigure_with_pin(
        &self,
        mut config: AiConfig,
        pinned_disabled: bool,
    ) -> Result<(), AiError> {
        if pinned_disabled {
            return Err(AiError::DisabledByEnv);
        }
        // Validate at the configuration boundary: a non-finite or
        // out-of-range temperature must never reach a provider request.
        if let Some(temperature) = config.temperature {
            if !is_valid_temperature(temperature) {
                return Err(AiError::Config {
                    message: format!(
                        "AI temperature {temperature} must be a finite number between {} and {}",
                        config::MIN_AI_TEMPERATURE,
                        config::MAX_AI_TEMPERATURE
                    ),
                });
            }
        } else {
            // Web settings/DB restore reconfigure with no temperature field
            // (issue #1702). Preserve the active runtime value, falling back
            // to the persisted config file when this registry has none yet
            // (e.g. a fresh registry reconfigured directly).
            let previous = self.config().ok().and_then(|current| current.temperature);
            config.temperature =
                previous.or_else(|| provider::load_ai_config().and_then(|saved| saved.temperature));
        }
        let provider = if config.enabled {
            create_provider(
                config.provider,
                config.api_key.clone(),
                config.api_url.clone(),
                config.model.clone(),
            )?
            .with_temperature(config.temperature)
        } else {
            AiProvider::Noop
        };

        if let Ok(mut p) = self.provider.write() {
            *p = Some(provider);
        }
        if let Ok(mut c) = self.config.write() {
            *c = config;
        }

        // Persist to disk for survival across restarts
        if let Ok(cfg) = self.config() {
            provider::save_ai_config(
                &format!("{:?}", cfg.provider).to_lowercase(),
                // `None` keeps the key already on disk: runtime reconfiguration
                // must not destroy a credential the user saved earlier.
                None,
                cfg.api_url.as_deref(),
                cfg.model.as_deref(),
                cfg.temperature,
            );
        }

        Ok(())
    }

    /// Disable AI for this running process without rewriting the persisted
    /// CLI config file. Durable settings remain the caller's responsibility;
    /// the web settings API stores them in its database.
    pub fn disable(&self) -> Result<(), AiError> {
        let mut provider = self.provider.write().map_err(|_| AiError::Config {
            message: "AI provider lock poisoned".into(),
        })?;
        let mut config = self.config.write().map_err(|_| AiError::Config {
            message: "AI config lock poisoned".into(),
        })?;
        *provider = Some(AiProvider::Noop);
        config.enabled = false;
        Ok(())
    }

    /// Create a new session for tracking an AI interaction.
    pub fn new_session(&self, command: &str, user_intent: &str) -> AiSession {
        let provider = self.provider().unwrap_or(AiProvider::Noop);
        AiSession::new(
            command,
            user_intent,
            provider.name(),
            &provider.model().unwrap_or_default(),
        )
    }
}

/// Global AI registry singleton.
pub static AI: std::sync::LazyLock<AiRegistry> = std::sync::LazyLock::new(AiRegistry::new);

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_default_is_disabled() {
        let reg = AiRegistry::new();
        assert!(!reg.is_enabled());
    }

    #[test]
    fn registry_default_provider_is_noop() {
        let reg = AiRegistry::new();
        let provider = reg.provider().unwrap_or(AiProvider::Noop);
        assert_eq!(provider.name(), "disabled");
    }

    #[test]
    fn global_is_disabled_by_default() {
        assert!(!AI.is_enabled());
    }

    #[test]
    fn new_session_has_command() {
        let reg = AiRegistry::new();
        let session = reg.new_session("template", "RNA-seq");
        assert_eq!(session.command, "template");
        assert_eq!(session.user_intent, "RNA-seq");
    }

    #[test]
    fn disable_switches_the_runtime_to_noop() {
        let reg = AiRegistry::new();
        reg.disable().expect("disable registry");
        assert!(!reg.is_enabled());
        assert_eq!(
            reg.provider().unwrap_or(AiProvider::Noop).name(),
            "disabled"
        );
    }

    #[test]
    fn pinned_reconfigure_is_refused_and_leaves_the_registry_disabled() {
        // Regression: POST /api/ai/config (and the PUT server/user variants)
        // called `reconfigure` directly, resurrecting a real provider on a
        // process started with OXO_FLOW_AI_PROVIDER=disabled — the next
        // /api/ai/test then dialed out. The guard must run before any state
        // change or ai_config.json write.
        let reg = AiRegistry::new();
        let config = AiConfig {
            enabled: true,
            provider: ProviderKind::OpenAi,
            model: Some("gpt-4o".into()),
            api_key: Some("sk-must-not-activate".into()),
            api_url: Some("http://127.0.0.1:9/v1".into()),
            ..AiConfig::default()
        };
        assert!(matches!(
            reg.reconfigure_with_pin(config, true),
            Err(AiError::DisabledByEnv)
        ));
        assert!(!reg.is_enabled());
        assert_eq!(
            reg.provider().unwrap_or(AiProvider::Noop).name(),
            "disabled"
        );
    }
}
