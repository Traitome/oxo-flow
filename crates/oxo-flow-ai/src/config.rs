//! AI configuration system.
//!
//! Configuration is resolved from multiple sources in priority order
//! (later overrides earlier):
//!
//! 1. Hardcoded defaults
//! 2. Global config file (`~/.oxo-flow/ai_config.json`)
//! 3. Environment variables (`OXO_FLOW_AI_*`, `DEEPSEEK_API_KEY`, etc.)
//! 4. Project `.oxo-flow/ai.toml`
//! 5. Workflow `[ai]` section in `.oxoflow` file
//! 6. CLI flags (`--ai`, `--ai-recover`, `--ai-max-retries N`)
//!
//! `OXO_FLOW_AI_PROVIDER=disabled` is a hard pin that outranks every tier
//! (see [`crate::provider::provider_pinned_disabled`]).

use serde::{Deserialize, Serialize};

use crate::provider::ProviderKind;

// ── AiConfig ───────────────────────────────────────────────────────────────

/// AI configuration resolved from all sources.
#[derive(Clone, Serialize, Deserialize)]
pub struct AiConfig {
    /// Whether AI features are enabled for this scope.
    #[serde(default)]
    pub enabled: bool,

    /// Which AI provider to use.
    #[serde(default)]
    pub provider: ProviderKind,

    /// Whether a merged tier explicitly set [`Self::provider`].
    ///
    /// The field is not optional, so an absent `provider` key parses to the
    /// default (DeepSeek) — indistinguishable from an explicit
    /// `provider = "deepseek"`. This flag restores the distinction the
    /// provider resolver needs: only an explicitly selected provider may
    /// override the environment tier / zero-config auto-detection (RB-14).
    #[serde(skip)]
    pub provider_explicit: bool,

    /// Model name override (uses provider default if None).
    #[serde(default)]
    pub model: Option<String>,

    /// API key — NEVER serialized to logs. `skip_serializing` scrubs serde
    /// output only, so `Debug` is deliberately manual: the derived impl would
    /// print the key verbatim and a one-line log statement becomes a leak.
    #[serde(default, skip_serializing)]
    pub api_key: Option<String>,

    /// Custom API endpoint URL.
    #[serde(default)]
    pub api_url: Option<String>,

    /// Maximum correction/retry rounds for agent loops.
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,

    /// When the AI can auto-apply modifications.
    #[serde(default)]
    pub auto_fix: AutoFixMode,

    /// Model temperature (0.0 = deterministic, 1.0 = creative).
    #[serde(default)]
    pub temperature: Option<f64>,

    /// Names of user-defined skills to activate (discovered from
    /// `~/.oxo-flow/skills` and `<project>/.oxo-flow/skills`). Discovery
    /// alone never activates — each name here is an explicit opt-in.
    #[serde(default)]
    pub skills: Vec<String>,

    /// Generation team profile: `compact` (one agent + gates, default) or
    /// `full` (adds the task contract, the deterministic Curator brief, and
    /// an independent review pass). `None` = compact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_profile: Option<crate::agent::team::TeamProfile>,
}

impl std::fmt::Debug for AiConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiConfig")
            .field("enabled", &self.enabled)
            .field("provider", &self.provider)
            .field("provider_explicit", &self.provider_explicit)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("api_url", &self.api_url)
            .field("max_retries", &self.max_retries)
            .field("auto_fix", &self.auto_fix)
            .field("temperature", &self.temperature)
            .field("skills", &self.skills)
            .field("team_profile", &self.team_profile)
            .finish()
    }
}

/// The shipped round-budget default. Single source for every consumer that
/// sizes an agent loop without explicit user configuration — the CLI config
/// chain, the web surfaces' chat budget, and config writes (a reconfigure
/// that persisted a starved default would quietly reintroduce it).
pub fn default_max_retries() -> u32 {
    // Rounds are shared between knowledge-tool lookups and validation-feedback
    // corrections: tool-heavy intents routinely spend 2-3 rounds querying the
    // embedded databases before writing any TOML, and a correction pass needs
    // 1-2 more. A budget of 3 starved those intents into a failed run whose
    // only remedy was paying for a full re-generation (the web surfaces
    // already run 6 for exactly this reason). The model-axis benchmark
    // (eval/frontier/results/model-axis-csu3) showed exploration-heavy models
    // like GLM spend 7-10 rounds all-tool-call before drafting — 6 exhausted
    // on every run while 10 went 5/5 on the same archetypes. The loop stops
    // as soon as a draft validates, so the extra headroom is only paid when
    // a run would otherwise fail.
    10
}

/// Upper bound for `[ai] max_retries` (issue #1703). Mirrors
/// `oxo_flow_core::config::MAX_AI_MAX_RETRIES` (this crate does not depend on
/// core); the CLI test `ai_activation` pins the two equal. A negative or
/// wildly large value is rejected by workflow validation (`E027`) and falls
/// back to the default in the unvalidated project/platform config tiers.
pub const MAX_AI_MAX_RETRIES: u32 = 100;

/// Inclusive bounds for `[ai] temperature` (issue #1702). Mirrors
/// `oxo_flow_core::config::{MIN,MAX}_AI_TEMPERATURE`; the CLI test
/// `ai_activation` pins the pairs equal. Non-finite or out-of-range values
/// are rejected by workflow validation (`E027`) and ignored in the
/// unvalidated project/platform tiers.
pub const MIN_AI_TEMPERATURE: f64 = 0.0;
pub const MAX_AI_TEMPERATURE: f64 = 2.0;

/// Whether a sampling temperature is finite and inside
/// `MIN_AI_TEMPERATURE..=MAX_AI_TEMPERATURE`. Single predicate shared by
/// the config readers, provider builders, and persisted-config loader.
pub fn is_valid_temperature(value: f64) -> bool {
    value.is_finite() && (MIN_AI_TEMPERATURE..=MAX_AI_TEMPERATURE).contains(&value)
}

/// Trim whitespace and treat a blank value as `None`.
///
/// Every configuration source shares the "empty means unset" contract: a shell
/// export like `OXO_FLOW_AI_MODEL=` or a blank saved field names no override
/// and must fall through to the provider default instead of becoming a blank
/// model or a relative endpoint URL (issue #1700).
pub(crate) fn trimmed_non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Fields parsed identically by every `[ai]` content scope (workflow `[ai]`
/// and project `.oxo-flow/ai.toml`): `max_retries` (integer within
/// `0..=MAX_AI_MAX_RETRIES`, falling back to the shipped round-budget default
/// when absent or invalid) and `auto_fix` (string enum, falling back to its
/// default). `enabled` is intentionally NOT shared — the caller owns that
/// default.
fn parse_common_ai_fields(ai_table: &toml::Table) -> (u32, AutoFixMode) {
    let max_retries = match ai_table.get("max_retries") {
        None => default_max_retries(),
        Some(value) => value
            .as_integer()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| *n <= MAX_AI_MAX_RETRIES)
            .unwrap_or_else(|| {
                // Validated workflows never reach this arm (core rejects the
                // value with E027 first); the project `.oxo-flow/ai.toml`
                // tier is unvalidated, so surface the ignored value.
                tracing::warn!(
                    "[ai] max_retries must be an integer between 0 and {MAX_AI_MAX_RETRIES}; \
                     using the default of {}",
                    default_max_retries()
                );
                default_max_retries()
            }),
    };
    let auto_fix = ai_table
        .get("auto_fix")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse().ok())
        .unwrap_or_default();
    (max_retries, auto_fix)
}

/// Parse `[ai] temperature` from a TOML table, accepting an integer as its
/// exact float value (`temperature = 1`). A non-finite, out-of-range, or
/// non-numeric value is ignored (the provider default applies) with a
/// warning: validated workflows never reach this with an invalid value
/// (core rejects it with E027 first), while the unvalidated project
/// `.oxo-flow/ai.toml` tier does.
fn parse_ai_temperature(ai_table: &toml::Table) -> Option<f64> {
    let value = ai_table.get("temperature")?;
    let parsed = value
        .as_float()
        .or_else(|| value.as_integer().map(|n| n as f64));
    match parsed {
        Some(t) if is_valid_temperature(t) => Some(t),
        Some(t) => {
            tracing::warn!(
                "[ai] temperature = {t} is out of range; it must be a finite number between \
                 {MIN_AI_TEMPERATURE} and {MAX_AI_TEMPERATURE}; using the provider default"
            );
            None
        }
        None => {
            tracing::warn!(
                "[ai] temperature must be a finite number between {MIN_AI_TEMPERATURE} and \
                 {MAX_AI_TEMPERATURE}, got {value}; using the provider default"
            );
            None
        }
    }
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: ProviderKind::DeepSeek,
            provider_explicit: false,
            model: None,
            api_key: None,
            api_url: None,
            max_retries: default_max_retries(),
            auto_fix: AutoFixMode::default(),
            temperature: None,
            team_profile: None,
            skills: Vec::new(),
        }
    }
}

impl AiConfig {
    /// Merge another config into this one, overwriting non-None fields.
    pub fn merge(&mut self, other: &AiConfig) {
        if other.enabled {
            self.enabled = true;
        }
        // Provider only changes when the tier explicitly selected one
        // (`provider_explicit`, set by the TOML/JSON parsers) or carries a
        // non-default value (hand-built `AiConfig` literals). Taking
        // `other.provider` unconditionally let a workflow
        // `[ai] enabled = true` (no provider key) reset a global
        // `provider = "claude"` back to DeepSeek; the flag closes the old
        // remaining cost where an explicit `provider = "deepseek"` could
        // not override a non-default lower tier.
        if other.provider_explicit || other.provider != ProviderKind::default() {
            // Switching the provider invalidates the provider-specific
            // fields inherited from lower tiers: a saved config's endpoint,
            // model, and key belong to ITS provider and must never be sent
            // to a different provider a higher tier selected (a mismatched
            // saved origin would receive another provider's credential —
            // RB-14 review). The switching tier's own values are applied
            // below, so an explicit model/url/key at this tier survives.
            if other.provider != self.provider {
                if other.api_url.is_none() {
                    self.api_url = None;
                }
                if other.model.is_none() {
                    self.model = None;
                }
                if other.api_key.is_none() {
                    self.api_key = None;
                }
            }
            self.provider = other.provider;
            self.provider_explicit = true;
        }
        if other.model.is_some() {
            self.model = other.model.clone();
        }
        if other.api_key.is_some() {
            self.api_key = other.api_key.clone();
        }
        if other.api_url.is_some() {
            self.api_url = other.api_url.clone();
        }
        // Same sentinel idiom as provider: a default-valued max_retries is
        // treated as "unset" so an absent key in a higher tier can't shrink a
        // lower tier's explicit budget. The cost is that an explicit
        // `max_retries = <default>` in a higher tier cannot override a lower
        // tier's non-default value — acceptable, since the lower tier's value
        // is at least deliberate.
        if other.max_retries != default_max_retries() {
            self.max_retries = other.max_retries;
        }
        if other.auto_fix != AutoFixMode::default() {
            self.auto_fix = other.auto_fix;
        }
        if other.temperature.is_some() {
            self.temperature = other.temperature;
        }
        if !other.skills.is_empty() {
            self.skills = other.skills.clone();
        }
        if other.team_profile.is_some() {
            self.team_profile = other.team_profile;
        }
    }

    /// Create a config parsed from the global config file (`~/.oxo-flow/ai_config.json`).
    pub fn from_global_file() -> Option<Self> {
        let saved = crate::provider::load_ai_config()?;
        Self::from_saved_config(&saved)
    }

    /// Parse a [`crate::provider::SavedAiConfig`] into an `AiConfig` tier.
    ///
    /// An empty provider means "no saved provider tier": a temperature-only
    /// file the web server created (issue #1785) reads back silently as
    /// absent rather than warning about an unknown provider name. A non-empty
    /// unknown name still warns.
    pub(crate) fn from_saved_config(saved: &crate::provider::SavedAiConfig) -> Option<Self> {
        if saved.provider.trim().is_empty() {
            return None;
        }
        let provider: ProviderKind = match saved.provider.parse() {
            Ok(provider) => provider,
            // An empty or typo'd name must not silently drop the whole
            // saved tier — say what was ignored and why.
            Err(_) => {
                tracing::warn!(
                    "AI config file names provider '{}' which is not a known provider \
                     (expected claude, openai, openai-responses, deepseek, or ollama); ignoring the saved \
                     config — re-run 'oxo-flow ai setup' to fix it",
                    saved.provider
                );
                return None;
            }
        };
        Some(Self {
            enabled: true,
            provider,
            // A saved config file always names its provider explicitly.
            provider_explicit: true,
            model: trimmed_non_empty(&saved.model),
            api_key: trimmed_non_empty(&saved.api_key),
            api_url: trimmed_non_empty(&saved.api_url),
            // Persisted sampling temperature (issue #1702); validated when
            // loaded so a hand-edited bad value is ignored with a warning.
            temperature: saved.temperature,
            ..Default::default()
        })
    }

    /// Create a config from environment variables.
    pub fn from_env() -> Self {
        let provider_raw = std::env::var("OXO_FLOW_AI_PROVIDER").unwrap_or_default();
        // Whitespace around the provider name is ignored, matching the
        // "empty means unset" contract (issue #1700): a padded `disabled`
        // must still switch AI off, and a blank value selects nothing.
        let provider_str = provider_raw.trim();
        let enabled =
            !provider_str.is_empty() && !crate::provider::provider_name_is_disabled(provider_str);

        // An unparseable (typo'd) or `disabled` value selects nothing — the
        // documented fall-through to the saved config / detection tiers.
        let parsed = enabled
            .then(|| provider_str.parse::<ProviderKind>().ok())
            .flatten();
        let provider = parsed.unwrap_or(ProviderKind::DeepSeek);

        // Blank ("empty means unset", issue #1700): an exported-but-empty
        // `OXO_FLOW_AI_MODEL=` / `OXO_FLOW_AI_API_URL=` must name no override,
        // not a blank model or a relative endpoint.
        let model = std::env::var("OXO_FLOW_AI_MODEL")
            .ok()
            .as_deref()
            .and_then(trimmed_non_empty);
        let api_url = std::env::var("OXO_FLOW_AI_API_URL")
            .ok()
            .as_deref()
            .and_then(trimmed_non_empty);
        // Canonical credential chain (#948 P2-3) — used to be a private
        // retype here (`resolve_api_key_from_env`) with no trim and no
        // blank-as-absent contract.
        let api_key = crate::provider::env_api_key(provider);

        Self {
            enabled,
            provider,
            provider_explicit: parsed.is_some(),
            model,
            api_key,
            api_url,
            max_retries: default_max_retries(),
            auto_fix: AutoFixMode::default(),
            temperature: None,
            skills: Vec::new(),
            team_profile: None,
        }
    }

    /// Create a config parsed from a workflow `[ai]` TOML section.
    pub fn from_workflow_toml(table: &toml::Table) -> Option<Self> {
        let ai_table = table.get("ai")?.as_table()?;
        let (max_retries, auto_fix) = parse_common_ai_fields(ai_table);
        let enabled = ai_table
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let parsed_provider = ai_table
            .get("provider")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse().ok());
        let provider = parsed_provider.unwrap_or(ProviderKind::DeepSeek);
        let model = ai_table
            .get("model")
            .and_then(|v| v.as_str())
            .and_then(trimmed_non_empty);
        let temperature = parse_ai_temperature(ai_table);

        let skills = ai_table
            .get("skills")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();

        let team_profile = ai_table
            .get("team_profile")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse().ok());

        Some(Self {
            enabled,
            provider,
            provider_explicit: parsed_provider.is_some(),
            model,
            api_key: None, // API key never comes from workflow files
            api_url: None,
            max_retries,
            auto_fix,
            temperature,
            skills,
            team_profile,
        })
    }

    /// Create a config parsed from a project-level `.oxo-flow/ai.toml`.
    pub fn from_project_file(project_dir: &std::path::Path) -> Option<Self> {
        let path = project_dir.join(".oxo-flow").join("ai.toml");
        let content = std::fs::read_to_string(&path).ok()?;
        let table: toml::Table = toml::from_str(&content).ok()?;
        Self::from_workflow_toml(&table)
    }

    /// Resolve configuration across all scope levels.
    ///
    /// Priority (later overrides earlier):
    /// 1. Hardcoded defaults
    /// 2. Global config file
    /// 3. Project `.oxo-flow/ai.toml`
    /// 4. Workflow `[ai]` section
    /// 5. CLI flags
    ///
    /// This is the file/flag chain. Use
    /// [`resolve_chain_with_env`](Self::resolve_chain_with_env) when the
    /// process environment is also a tier (the full documented order).
    pub fn resolve_chain(
        global: Option<&Self>,
        project: Option<&Self>,
        workflow: Option<&Self>,
        cli_overrides: Option<&Self>,
    ) -> Self {
        Self::resolve_chain_with_env(global, None, project, workflow, cli_overrides)
    }

    /// Resolve configuration across every documented tier, including the
    /// environment (`AiConfig::from_env`).
    ///
    /// Priority (later overrides earlier): defaults → global config file →
    /// environment variables → project `.oxo-flow/ai.toml` → workflow `[ai]`
    /// → CLI flags. `OXO_FLOW_AI_PROVIDER=disabled` remains a hard pin above
    /// all of them; it is enforced when the provider is built, not by this
    /// merge.
    pub fn resolve_chain_with_env(
        global: Option<&Self>,
        env: Option<&Self>,
        project: Option<&Self>,
        workflow: Option<&Self>,
        cli_overrides: Option<&Self>,
    ) -> Self {
        let mut resolved = Self::default();
        for tier in [global, env, project, workflow, cli_overrides]
            .into_iter()
            .flatten()
        {
            resolved.merge(tier);
        }
        resolved
    }
}

// ── AutoFixMode ────────────────────────────────────────────────────────────

/// Controls whether the AI agent can automatically apply modifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum AutoFixMode {
    /// Propose changes, wait for user confirmation.
    #[default]
    Ask,
    /// Automatically apply safe changes and continue.
    Always,
    /// Only report issues, never modify anything.
    Never,
}

impl std::str::FromStr for AutoFixMode {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "ask" => Ok(Self::Ask),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            _ => Err(format!(
                "Invalid auto_fix mode '{s}'. Use 'ask', 'always', or 'never'"
            )),
        }
    }
}

// ── Helpers ────────────────────────────────────────────────────────────────

// Credential resolution lives in `provider::env_api_key` (the canonical
// chain, #948 P2-3) — nothing provider-specific is retyped here anymore.

// ── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_disabled() {
        let config = AiConfig::default();
        assert!(!config.enabled);
        assert_eq!(config.team_profile, None, "compact is the shipped default");
    }

    #[test]
    fn debug_output_redacts_api_key() {
        // P3-8: the derived Debug would have printed the API key verbatim —
        // one log statement away from leaking it into archived output.
        let config = AiConfig {
            api_key: Some("sk-super-secret".into()),
            ..AiConfig::default()
        };
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("sk-super-secret"), "leaked: {rendered}");
        assert!(rendered.contains("[redacted]"), "must redact: {rendered}");
    }

    #[test]
    fn team_profile_parses_from_workflow_toml_and_merges() {
        // Arrange — a workflow opting into the full Scientist Team profile.
        let workflow = AiConfig::from_workflow_toml(
            &toml::from_str::<toml::Table>("[ai]\nenabled = true\nteam_profile = \"full\"\n")
                .unwrap(),
        )
        .unwrap();
        assert_eq!(
            workflow.team_profile,
            Some(crate::agent::team::TeamProfile::Full)
        );

        // Act — merging a compact workflow over the full one must take.
        let mut resolved = workflow.clone();
        let compact = AiConfig::from_workflow_toml(
            &toml::from_str::<toml::Table>("[ai]\nenabled = true\nteam_profile = \"compact\"\n")
                .unwrap(),
        )
        .unwrap();
        resolved.merge(&compact);

        // Assert
        assert_eq!(
            resolved.team_profile,
            Some(crate::agent::team::TeamProfile::Compact)
        );

        // A workflow with no team_profile key never overrides.
        let mut resolved = workflow;
        resolved.merge(
            &AiConfig::from_workflow_toml(
                &toml::from_str::<toml::Table>("[ai]\nenabled = true\n").unwrap(),
            )
            .unwrap(),
        );
        assert_eq!(
            resolved.team_profile,
            Some(crate::agent::team::TeamProfile::Full)
        );
    }

    #[test]
    fn team_profile_rejects_unknown_values() {
        assert!(
            "\"turbo\""
                .parse::<crate::agent::team::TeamProfile>()
                .is_err()
        );
    }

    #[test]
    fn default_provider_is_deepseek() {
        let config = AiConfig::default();
        assert_eq!(config.provider, ProviderKind::DeepSeek);
    }

    #[test]
    fn default_auto_fix_is_ask() {
        let config = AiConfig::default();
        assert_eq!(config.auto_fix, AutoFixMode::Ask);
    }

    #[test]
    fn merge_enables_and_overrides() {
        let mut base = AiConfig::default();
        let override_config = AiConfig {
            enabled: true,
            model: Some("deepseek-v4-flash".into()),
            max_retries: 5,
            ..AiConfig::default()
        };
        base.merge(&override_config);
        assert!(base.enabled);
        assert_eq!(base.model.as_deref(), Some("deepseek-v4-flash"));
        assert_eq!(base.max_retries, 5);
    }

    #[test]
    fn merge_does_not_reset_provider_to_default() {
        // Regression: `merge` copied `other.provider` unconditionally, so a
        // workflow `[ai] enabled = true` (no provider key — parsed as the
        // DeepSeek default) reset a global `provider = "claude"`.
        let global = AiConfig {
            enabled: true,
            provider: ProviderKind::Claude,
            ..AiConfig::default()
        };
        let workflow = AiConfig::from_workflow_toml(
            &toml::from_str::<toml::Table>("[ai]\nenabled = true\n").unwrap(),
        )
        .unwrap();
        assert_eq!(
            workflow.provider,
            ProviderKind::DeepSeek,
            "an absent provider key parses as the default"
        );

        let mut resolved = AiConfig::default();
        resolved.merge(&global);
        resolved.merge(&workflow);
        assert_eq!(
            resolved.provider,
            ProviderKind::Claude,
            "a workflow without a provider key must not reset the global provider"
        );

        // An explicit non-default provider still overrides.
        let explicit = AiConfig::from_workflow_toml(
            &toml::from_str::<toml::Table>("[ai]\nprovider = \"openai\"\n").unwrap(),
        )
        .unwrap();
        resolved.merge(&explicit);
        assert_eq!(resolved.provider, ProviderKind::OpenAi);
    }

    #[test]
    fn auto_fix_mode_parse() {
        assert_eq!("ask".parse::<AutoFixMode>().unwrap(), AutoFixMode::Ask);
        assert_eq!(
            "always".parse::<AutoFixMode>().unwrap(),
            AutoFixMode::Always
        );
        assert_eq!("never".parse::<AutoFixMode>().unwrap(), AutoFixMode::Never);
        assert!("invalid".parse::<AutoFixMode>().is_err());
    }

    #[test]
    fn from_workflow_toml_parses_section() {
        let toml_str = r#"
[ai]
enabled = true
model = "deepseek-v4-flash"
max_retries = 5
auto_fix = "always"
temperature = 0.2
"#;
        let table: toml::Table = toml::from_str(toml_str).unwrap();
        let config = AiConfig::from_workflow_toml(&table).unwrap();
        assert!(config.enabled);
        assert_eq!(config.model.as_deref(), Some("deepseek-v4-flash"));
        assert_eq!(config.max_retries, 5);
        assert_eq!(config.auto_fix, AutoFixMode::Always);
        assert_eq!(config.temperature, Some(0.2));
    }

    #[test]
    fn from_workflow_toml_missing_section_returns_none() {
        let toml_str = r#"
[workflow]
name = "test"
"#;
        let table: toml::Table = toml::from_str(toml_str).unwrap();
        assert!(AiConfig::from_workflow_toml(&table).is_none());
    }

    #[test]
    fn resolve_chain_workflow_overrides_global() {
        let global = AiConfig {
            enabled: true,
            max_retries: 3,
            ..AiConfig::default()
        };

        let workflow = AiConfig {
            enabled: true,
            max_retries: 5,
            ..AiConfig::default()
        };

        let resolved = AiConfig::resolve_chain(Some(&global), None, Some(&workflow), None);
        assert!(resolved.enabled);
        assert_eq!(resolved.max_retries, 5); // workflow overrides global
    }

    #[test]
    fn resolve_chain_enabled_is_sticky() {
        let global = AiConfig {
            enabled: true,
            ..AiConfig::default()
        };

        let workflow = AiConfig {
            enabled: false,
            ..AiConfig::default()
        };

        let resolved = AiConfig::resolve_chain(Some(&global), None, Some(&workflow), None);
        assert!(resolved.enabled); // merge doesn't disable — enabled is sticky
    }

    #[test]
    fn resolve_chain_cli_overrides_all() {
        let global = AiConfig {
            max_retries: 3,
            ..AiConfig::default()
        };
        let cli = AiConfig {
            max_retries: 12,
            ..Default::default()
        };
        let resolved = AiConfig::resolve_chain(Some(&global), None, None, Some(&cli));
        assert_eq!(resolved.max_retries, 12);
    }

    #[test]
    fn resolve_chain_default_valued_tier_is_treated_as_unset() {
        // merge() uses default_max_retries() as the "unset" sentinel (same
        // idiom as provider), so a higher tier still carrying the shipped
        // default cannot override a lower tier's explicit budget. Pin that
        // cost at the new default: workflow's explicit 4 survives a CLI tier
        // left at 10.
        let workflow = AiConfig {
            max_retries: 4,
            ..AiConfig::default()
        };
        let cli = AiConfig::default();
        let resolved = AiConfig::resolve_chain(None, None, Some(&workflow), Some(&cli));
        assert_eq!(resolved.max_retries, 4);
    }

    #[test]
    fn provider_explicit_distinguishes_absent_from_an_explicit_default() {
        // `provider` is non-optional, so the key's absence parses as the
        // DeepSeek default. The explicit flag is what lets the provider
        // resolver tell "a tier selected DeepSeek" apart from "nobody
        // selected a provider" (RB-14).
        let absent = AiConfig::from_workflow_toml(
            &toml::from_str::<toml::Table>("[ai]\nenabled = true\n").unwrap(),
        )
        .unwrap();
        assert_eq!(absent.provider, ProviderKind::DeepSeek);
        assert!(!absent.provider_explicit);

        let explicit = AiConfig::from_workflow_toml(
            &toml::from_str::<toml::Table>("[ai]\nprovider = \"deepseek\"\n").unwrap(),
        )
        .unwrap();
        assert_eq!(explicit.provider, ProviderKind::DeepSeek);
        assert!(explicit.provider_explicit);

        // An explicit `provider = "deepseek"` in a higher tier now overrides
        // a non-default lower tier (the old sentinel idiom could not).
        let mut resolved = AiConfig::resolve_chain(
            Some(&AiConfig {
                enabled: true,
                provider: ProviderKind::Claude,
                ..AiConfig::default()
            }),
            None,
            Some(&explicit),
            None,
        );
        assert_eq!(resolved.provider, ProviderKind::DeepSeek);
        assert!(resolved.provider_explicit);

        // An absent key still never resets the lower tier.
        resolved = AiConfig::resolve_chain(
            Some(&AiConfig {
                enabled: true,
                provider: ProviderKind::Claude,
                ..AiConfig::default()
            }),
            None,
            Some(&absent),
            None,
        );
        assert_eq!(resolved.provider, ProviderKind::Claude);
        assert!(resolved.provider_explicit);
    }

    #[test]
    fn merge_provider_switch_drops_inherited_provider_specific_fields() {
        // RB-14 review (HIGH): a saved global config names DeepSeek plus
        // ITS endpoint, model, and key. When a higher tier switches the
        // provider to Claude (env here), none of those DeepSeek-specific
        // values may survive — otherwise the Claude credential is sent to
        // the saved DeepSeek origin and DeepSeek's model is requested from
        // Anthropic.
        let global = AiConfig {
            enabled: true,
            provider: ProviderKind::DeepSeek,
            provider_explicit: true,
            api_url: Some("http://127.0.0.1:9/deepseek".into()),
            model: Some("saved-deepseek-model".into()),
            api_key: Some("sk-saved-deepseek".into()),
            ..AiConfig::default()
        };
        let env = AiConfig {
            enabled: true,
            provider: ProviderKind::Claude,
            provider_explicit: true,
            ..AiConfig::default()
        };
        let resolved =
            AiConfig::resolve_chain_with_env(Some(&global), Some(&env), None, None, None);
        assert_eq!(resolved.provider, ProviderKind::Claude);
        assert_eq!(resolved.api_url, None, "saved endpoint must not leak");
        assert_eq!(resolved.model, None, "saved model must not leak");
        assert_eq!(resolved.api_key, None, "saved key must not leak");

        // A provider-specific value supplied by the SWITCHING tier survives.
        let env_with_overrides = AiConfig {
            enabled: true,
            provider: ProviderKind::Claude,
            provider_explicit: true,
            model: Some("claude-env-model".into()),
            api_url: Some("https://anthropic.example.com".into()),
            api_key: Some("sk-env-claude".into()),
            ..AiConfig::default()
        };
        let resolved = AiConfig::resolve_chain_with_env(
            Some(&global),
            Some(&env_with_overrides),
            None,
            None,
            None,
        );
        assert_eq!(resolved.model.as_deref(), Some("claude-env-model"));
        assert_eq!(
            resolved.api_url.as_deref(),
            Some("https://anthropic.example.com")
        );
        assert_eq!(resolved.api_key.as_deref(), Some("sk-env-claude"));

        // Same-provider merges keep the saved values (no false clearing).
        let same = AiConfig {
            enabled: true,
            provider: ProviderKind::DeepSeek,
            provider_explicit: true,
            model: Some("workflow-model".into()),
            ..AiConfig::default()
        };
        let resolved =
            AiConfig::resolve_chain_with_env(Some(&global), Some(&same), None, None, None);
        assert_eq!(resolved.provider, ProviderKind::DeepSeek);
        assert_eq!(resolved.model.as_deref(), Some("workflow-model"));
        assert_eq!(
            resolved.api_url.as_deref(),
            Some("http://127.0.0.1:9/deepseek")
        );
        assert_eq!(resolved.api_key.as_deref(), Some("sk-saved-deepseek"));
    }

    #[test]
    fn resolve_chain_with_env_orders_global_env_project_workflow_cli() {
        let tier = |provider, model: &str| AiConfig {
            enabled: true,
            provider,
            provider_explicit: true,
            model: Some(model.to_string()),
            ..AiConfig::default()
        };
        let global = tier(ProviderKind::Claude, "global-model");
        let env = tier(ProviderKind::DeepSeek, "env-model");
        let project = tier(ProviderKind::OpenAi, "project-model");
        let workflow = tier(ProviderKind::Ollama, "workflow-model");
        let cli = tier(ProviderKind::OpenAi, "cli-model");

        // Each tier in the documented order beats the one below it.
        let resolved = AiConfig::resolve_chain_with_env(
            Some(&global),
            Some(&env),
            Some(&project),
            Some(&workflow),
            Some(&cli),
        );
        assert_eq!(resolved.provider, ProviderKind::OpenAi);
        assert_eq!(resolved.model.as_deref(), Some("cli-model"));

        // Without the CLI and workflow tiers, the project wins over env.
        let resolved =
            AiConfig::resolve_chain_with_env(Some(&global), Some(&env), Some(&project), None, None);
        assert_eq!(resolved.provider, ProviderKind::OpenAi);
        assert_eq!(resolved.model.as_deref(), Some("project-model"));

        // Env wins over the global file.
        let resolved =
            AiConfig::resolve_chain_with_env(Some(&global), Some(&env), None, None, None);
        assert_eq!(resolved.provider, ProviderKind::DeepSeek);
        assert_eq!(resolved.model.as_deref(), Some("env-model"));

        // Workflow wins over project/env.
        let resolved = AiConfig::resolve_chain_with_env(
            Some(&global),
            Some(&env),
            Some(&project),
            Some(&workflow),
            None,
        );
        assert_eq!(resolved.provider, ProviderKind::Ollama);
        assert_eq!(resolved.model.as_deref(), Some("workflow-model"));
    }

    #[test]
    fn parse_common_ai_fields_accepts_the_documented_max_retries_range() {
        for value in [0, 1, MAX_AI_MAX_RETRIES] {
            let table: toml::Table =
                toml::from_str(&format!("[ai]\nmax_retries = {value}\n")).unwrap();
            let config = AiConfig::from_workflow_toml(&table).unwrap();
            assert_eq!(config.max_retries, value);
        }
    }

    #[test]
    fn parse_common_ai_fields_rejects_negative_and_oversized_max_retries() {
        // Issue #1703: `-1` used to wrap through `n as u32` to u32::MAX.
        for text in [
            "[ai]\nmax_retries = -1\n",
            &format!("[ai]\nmax_retries = {}\n", MAX_AI_MAX_RETRIES + 1),
            "[ai]\nmax_retries = \"many\"\n",
            "[ai]\nmax_retries = 1.5\n",
        ] {
            let table: toml::Table = toml::from_str(text).unwrap();
            let config = AiConfig::from_workflow_toml(&table).unwrap();
            assert_eq!(
                config.max_retries,
                default_max_retries(),
                "invalid value in {text:?} must fall back to the default"
            );
        }
    }

    #[test]
    fn trimmed_non_empty_treats_blank_as_unset() {
        assert_eq!(trimmed_non_empty(""), None);
        assert_eq!(trimmed_non_empty("   \t "), None);
        assert_eq!(trimmed_non_empty("  gpt-4o  "), Some("gpt-4o".to_string()));
    }

    #[test]
    fn from_workflow_toml_trims_model_and_ignores_invalid_temperature() {
        for (text, expected_model) in [
            ("[ai]\nmodel = \"   \"\n", None),
            ("[ai]\nmodel = \"  llama3  \"\n", Some("llama3")),
        ] {
            let table: toml::Table = toml::from_str(text).unwrap();
            let config = AiConfig::from_workflow_toml(&table).unwrap();
            assert_eq!(config.model.as_deref(), expected_model);
        }
        for text in [
            "[ai]\ntemperature = nan\n",
            "[ai]\ntemperature = inf\n",
            "[ai]\ntemperature = -0.1\n",
            "[ai]\ntemperature = 2.5\n",
            "[ai]\ntemperature = \"hot\"\n",
        ] {
            let table: toml::Table = toml::from_str(text).unwrap();
            let config = AiConfig::from_workflow_toml(&table).unwrap();
            assert_eq!(
                config.temperature, None,
                "invalid temperature in {text:?} must fall back to the provider default"
            );
        }
        // Integer temperatures are accepted as their exact float value.
        let table: toml::Table = toml::from_str("[ai]\ntemperature = 1\n").unwrap();
        assert_eq!(
            AiConfig::from_workflow_toml(&table).unwrap().temperature,
            Some(1.0)
        );
    }

    #[test]
    fn temperature_predicate_accepts_only_finite_values_in_range() {
        for value in [0.0, 0.2, 1.0, MAX_AI_TEMPERATURE] {
            assert!(is_valid_temperature(value), "{value}");
        }
        for value in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            -0.01,
            MAX_AI_TEMPERATURE + 0.01,
        ] {
            assert!(!is_valid_temperature(value), "{value}");
        }
    }

    #[test]
    fn round_budget_default_covers_exploration_heavy_models() {
        // Model-axis benchmark (eval/frontier/results/model-axis-csu3): GLM's
        // explore-then-write style needs 7-10 rounds; at the old default of 6
        // every one of its 29 benchmark runs died of round exhaustion despite
        // sound tool choices, while 10 rounds went 5/5 on the same archetypes.
        // Arrange + Act: read the shipped default.
        // Assert: it is the calibrated budget.
        assert_eq!(default_max_retries(), 10);
    }

    #[test]
    fn from_global_file_returns_none_or_valid_config() {
        // When no config file exists or when one exists, from_global_file()
        // must not panic and must return an AiConfig with matching provider.
        if let Some(config) = AiConfig::from_global_file() {
            assert!(config.enabled);
        }
    }

    #[test]
    fn from_saved_config_treats_empty_provider_as_no_saved_tier() {
        // A temperature-only file the web server creates (issue #1785) has
        // an empty provider: it must read back as absent, not as an unknown
        // provider. A non-empty unknown name still yields None.
        for saved in [
            crate::provider::SavedAiConfig {
                provider: String::new(),
                temperature: Some(0.4),
                ..Default::default()
            },
            crate::provider::SavedAiConfig {
                provider: "   ".to_string(),
                temperature: Some(0.4),
                ..Default::default()
            },
            crate::provider::SavedAiConfig {
                provider: "not-a-provider".to_string(),
                ..Default::default()
            },
        ] {
            assert!(AiConfig::from_saved_config(&saved).is_none());
        }
        let valid = crate::provider::SavedAiConfig {
            provider: "openai".to_string(),
            api_key: "sk-test".to_string(),
            model: "gpt-test".to_string(),
            temperature: Some(0.4),
            ..Default::default()
        };
        let config = AiConfig::from_saved_config(&valid).expect("valid saved provider");
        assert_eq!(config.provider, ProviderKind::OpenAi);
        assert_eq!(config.temperature, Some(0.4));
        assert_eq!(config.api_key.as_deref(), Some("sk-test"));
    }

    #[test]
    fn openai_responses_provider_survives_saved_config_and_workflow_toml() {
        // Issue #1888: the persisted Settings provider name and the workflow
        // `[ai] provider = "openai-responses"` spelling must both resolve to
        // the Responses kind (not be dropped as unknown, and not fall back to
        // the default DeepSeek kind).
        let saved = crate::provider::SavedAiConfig {
            provider: "openai-responses".to_string(),
            api_key: "sk-test".to_string(),
            model: "qwen3.8-flash-next".to_string(),
            api_url: "https://gw.example/v1".to_string(),
            temperature: Some(0.2),
        };
        let config = AiConfig::from_saved_config(&saved).expect("valid saved Responses provider");
        assert_eq!(config.provider, ProviderKind::OpenAiResponses);
        assert_eq!(config.model.as_deref(), Some("qwen3.8-flash-next"));
        assert_eq!(config.api_url.as_deref(), Some("https://gw.example/v1"));
        assert_eq!(config.temperature, Some(0.2));

        let table: toml::Table = toml::from_str(
            "[ai]\nprovider = \"openai-responses\"\nmodel = \"qwen3.8-flash-next\"\n",
        )
        .unwrap();
        let workflow = AiConfig::from_workflow_toml(&table).expect("[ai] section");
        assert_eq!(workflow.provider, ProviderKind::OpenAiResponses);
        assert!(
            workflow.provider_explicit,
            "naming the provider makes it explicit"
        );
        assert_eq!(workflow.model.as_deref(), Some("qwen3.8-flash-next"));
    }
}
