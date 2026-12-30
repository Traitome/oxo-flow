//! Platform configuration file — server-tier settings and SSH cluster
//! definitions, editable as a TOML file (lowest precedence) and via the
//! web Settings/Clusters pages (DB tier, wins at runtime).
//!
//! Resolution order for server settings: CLI flag, then env var, then
//! config file, then built-in default. AI provider: an explicit
//! `OXO_FLOW_AI_PROVIDER` pin (env) outranks every persisted tier; otherwise
//! the `[ai]` section applies over auto-detected shell credentials at
//! startup, and DB settings then outrank the file for provider, endpoint,
//! model, and credential while preserving the file's temperature. Clusters:
//! the file is imported into the DB table at startup (idempotent by id),
//! then managed from the UI.

use serde::Deserialize;
use serde::de::{self, Visitor};
use std::fmt;

fn deserialize_temperature<'de, D>(deserializer: D) -> Result<Option<f64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct TemperatureVisitor;

    impl<'de> Visitor<'de> for TemperatureVisitor {
        type Value = Option<f64>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            write!(
                formatter,
                "a finite number between {} and {}",
                oxo_flow_ai::config::MIN_AI_TEMPERATURE,
                oxo_flow_ai::config::MAX_AI_TEMPERATURE
            )
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(None)
        }

        fn visit_some<D2>(self, deserializer: D2) -> Result<Self::Value, D2::Error>
        where
            D2: serde::Deserializer<'de>,
        {
            deserializer.deserialize_any(self)
        }

        fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            if oxo_flow_ai::config::is_valid_temperature(value) {
                Ok(Some(value))
            } else {
                Err(E::custom(format!(
                    "temperature {value} must be a finite number between {} and {}",
                    oxo_flow_ai::config::MIN_AI_TEMPERATURE,
                    oxo_flow_ai::config::MAX_AI_TEMPERATURE
                )))
            }
        }

        fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            self.visit_f64(value as f64)
        }

        fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            self.visit_f64(value as f64)
        }
    }

    deserializer.deserialize_option(TemperatureVisitor)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebConfig {
    #[serde(default)]
    pub server: ServerSection,
    /// The optional `[ai]` platform tier. `None` (section absent) resets any
    /// previously applied platform temperature; `Some` applies its fields.
    #[serde(default)]
    pub ai: Option<AiSection>,
    #[serde(default)]
    pub clusters: Vec<ClusterDefinition>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerSection {
    pub mode: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub base_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AiSection {
    /// claude | openai | openai-responses | deepseek | ollama | disabled.
    /// When absent (or blank), `api_url`, `model`, `temperature`, and
    /// `api_key_env` are applied on top of the provider selected by the
    /// environment, saved-config, or auto-detection tiers instead of
    /// selecting one.
    pub provider: Option<String>,
    pub api_url: Option<String>,
    pub model: Option<String>,
    /// Sampling temperature forwarded to the configured provider (`[ai]
    /// temperature`, issue #1702). Must be a finite number between 0 and 2;
    /// NaN, infinity, and out-of-range values are rejected at config load.
    /// Absent resets a previously applied platform temperature so the
    /// provider default applies (settings saves and DB restore keep it).
    #[serde(default, deserialize_with = "deserialize_temperature")]
    pub temperature: Option<f64>,
    /// Environment variable that holds the API key — secrets are never
    /// stored inline in the config file.
    pub api_key_env: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterDefinition {
    /// Stable identifier — the import key (upsert on startup).
    pub id: String,
    pub name: String,
    pub ssh_host: String,
    #[serde(default = "default_ssh_port")]
    pub ssh_port: u16,
    #[serde(default)]
    pub ssh_user: Option<String>,
    /// Path to an SSH private key (absolute or ~-prefixed).
    #[serde(default)]
    pub ssh_key: Option<String>,
    /// slurm | pbs | lsf | sge | auto
    #[serde(default)]
    pub scheduler: Option<String>,
    /// Remote working directory for submitted jobs.
    #[serde(default)]
    pub remote_dir: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_ssh_port() -> u16 {
    22
}
fn default_true() -> bool {
    true
}

/// Candidate config file locations, first hit wins:
/// 1. `OXO_FLOW_CONFIG` env var
/// 2. `oxo-flow.web.toml` in the current directory
/// 3. `~/.config/oxo-flow/web.toml`
pub fn load() -> Option<WebConfig> {
    let candidates: Vec<std::path::PathBuf> = std::env::var("OXO_FLOW_CONFIG")
        .ok()
        .map(std::path::PathBuf::from)
        .into_iter()
        .chain(std::iter::once(std::path::PathBuf::from(
            "oxo-flow.web.toml",
        )))
        .chain(home_config())
        .collect();

    for path in candidates {
        match std::fs::read_to_string(&path) {
            Ok(content) => match toml::from_str::<WebConfig>(&content) {
                Ok(config) => {
                    tracing::info!("Loaded platform config from {}", path.display());
                    return Some(config);
                }
                Err(e) => {
                    tracing::warn!(
                        "Platform config {} failed to parse ({e}) — ignored",
                        path.display()
                    );
                    return None;
                }
            },
            Err(_) => continue,
        }
    }
    None
}

fn home_config() -> Option<std::path::PathBuf> {
    std::env::var("HOME")
        .ok()
        .map(|home| std::path::PathBuf::from(home).join(".config/oxo-flow/web.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_config_file() {
        let toml_content = r#"
[server]
mode = "team"
port = 9090
base_path = "/oxoflow"

[ai]
provider = "deepseek"
api_url = "https://api.deepseek.com"
model = "deepseek-v4-pro"
temperature = 0.2
api_key_env = "DEEPSEEK_API_KEY"

[[clusters]]
id = "lab-slurm"
name = "Lab SLURM"
ssh_host = "login.lab.example.edu"
ssh_user = "bioinf"
ssh_key = "~/.ssh/id_ed25519"
scheduler = "slurm"
remote_dir = "~/oxo-flow-jobs"
"#;
        let config: WebConfig = toml::from_str(toml_content).expect("valid config");
        assert_eq!(config.server.mode.as_deref(), Some("team"));
        assert_eq!(config.server.port, Some(9090));
        let ai = config.ai.as_ref().expect("ai section parses");
        assert_eq!(ai.provider.as_deref(), Some("deepseek"));
        assert_eq!(ai.temperature, Some(0.2));
        assert_eq!(ai.api_key_env.as_deref(), Some("DEEPSEEK_API_KEY"));
        assert_eq!(config.clusters.len(), 1);
        let cluster = &config.clusters[0];
        assert_eq!(cluster.ssh_port, 22);
        assert_eq!(cluster.scheduler.as_deref(), Some("slurm"));
        assert!(cluster.enabled);
    }

    #[test]
    fn empty_sections_default() {
        let config: WebConfig = toml::from_str("[server]\n").expect("valid");
        assert_eq!(config.server.port, None);
        assert!(config.clusters.is_empty());
        assert!(
            config.ai.is_none(),
            "an absent [ai] section is distinguishable from a present one"
        );
    }

    #[test]
    fn ai_section_with_only_temperature_or_model_parses_without_provider() {
        // The platform tier applies these fields on top of the active
        // provider; a provider key is not required for them to take effect
        // (issue #1702 review).
        let config: WebConfig =
            toml::from_str("[ai]\ntemperature = 0.35\nmodel = \"gpt-4o-mini\"\n")
                .expect("provider-less [ai] parses");
        let ai = config.ai.expect("ai section present");
        assert!(ai.provider.is_none());
        assert_eq!(ai.temperature, Some(0.35));
        assert_eq!(ai.model.as_deref(), Some("gpt-4o-mini"));
    }

    #[test]
    fn unknown_fields_are_rejected_not_silently_ignored() {
        // Config typos must fail loudly, not vanish (issue #79's silent-
        // failure class).
        let result = toml::from_str::<WebConfig>("[server]\nprot = 9999\n");
        assert!(result.is_err());
    }

    #[test]
    fn ai_temperature_accepts_the_bounded_range_and_rejects_invalid_values() {
        for value in ["0", "0.0", "0.5", "1", "2"] {
            let config: WebConfig = toml::from_str(&format!("[ai]\ntemperature = {value}\n"))
                .unwrap_or_else(|error| panic!("temperature {value} must parse: {error}"));
            assert!(config.ai.and_then(|ai| ai.temperature).is_some(), "{value}");
        }
        for value in ["nan", "inf", "-inf", "-0.1", "2.5", "\"hot\"", "true"] {
            let error = toml::from_str::<WebConfig>(&format!("[ai]\ntemperature = {value}\n"))
                .expect_err("invalid temperature must fail config load");
            let message = error.to_string();
            assert!(
                message.contains("temperature") || message.contains("finite number"),
                "temperature {value}: {message}"
            );
        }
    }
}
