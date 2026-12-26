//! Regression test for issue #634: the documented `[ai]` activation path
//! must round-trip. The E017 known-keys whitelist used to reject the
//! section outright, so `oxo-flow validate` failed on every workflow that
//! followed the docs' one-line enable (`[ai] enabled = true`) and the
//! settings never reached `AiConfig::from_workflow_toml`.
//!
//! Both halves of the documented contract are asserted:
//!
//! - `WorkflowConfig::parse` accepts the section (no E017), and
//! - the same TOML table yields an `AiConfig` carrying the settings
//!   through (`enabled`, provider, retries, skills, team profile).
//!
//! This file lives in oxo-flow-cli because it is the only crate that
//! depends on both oxo-flow-core (whitelist) and oxo-flow-ai (reader).

use oxo_flow_ai::config::AiConfig;
use oxo_flow_ai::provider::ProviderKind;

/// A minimal workflow carrying the full documented `[ai]` section.
const WORKFLOW: &str = r#"
[workflow]
name = "ai-activation"
version = "1.0.0"

[ai]
enabled = true
provider = "deepseek"
model = "deepseek-chat"
max_retries = 6
auto_fix = "ask"
temperature = 0.2
skills = ["my-skill"]
team_profile = "compact"

[[rules]]
name = "step1"
output = ["r/out1.txt"]
shell = "mkdir -p r && echo done > {output[0]}"
"#;

#[test]
fn parse_accepts_the_documented_ai_section() {
    oxo_flow_core::WorkflowConfig::parse(WORKFLOW).expect("[ai] section must not fail parsing");
}

#[test]
fn ai_section_reaches_aiconfig() {
    let table: toml::Table = toml::from_str(WORKFLOW).unwrap();
    let config = AiConfig::from_workflow_toml(&table).expect("[ai] section yields an AiConfig");
    assert!(config.enabled);
    assert_eq!(config.provider, ProviderKind::DeepSeek);
    assert_eq!(config.model.as_deref(), Some("deepseek-chat"));
    assert_eq!(config.max_retries, 6);
    assert_eq!(config.temperature, Some(0.2));
    assert_eq!(config.skills, vec!["my-skill".to_string()]);
    assert_eq!(
        config.team_profile,
        Some(oxo_flow_ai::agent::team::TeamProfile::Compact)
    );
    // Credentials never come from workflow files, whatever the section says.
    assert!(config.api_key.is_none());
    assert!(config.api_url.is_none());
}

#[test]
fn max_retries_bounds_agree_between_parser_and_schema_validator() {
    // `oxo-flow-core` (E027 at parse) and `oxo-flow-ai` (the project-config
    // tier clamp) each own a copy of the bound because core does not depend
    // on the AI crate; CI keeps them equal.
    assert_eq!(
        oxo_flow_core::config::MAX_AI_MAX_RETRIES,
        oxo_flow_ai::config::MAX_AI_MAX_RETRIES
    );
    assert_eq!(oxo_flow_core::config::MAX_AI_MAX_RETRIES, 100);
}

#[test]
fn temperature_bounds_agree_between_parser_and_ai_crate() {
    assert_eq!(
        oxo_flow_core::config::MIN_AI_TEMPERATURE,
        oxo_flow_ai::config::MIN_AI_TEMPERATURE
    );
    assert_eq!(
        oxo_flow_core::config::MAX_AI_TEMPERATURE,
        oxo_flow_ai::config::MAX_AI_TEMPERATURE
    );
    assert_eq!(oxo_flow_core::config::MIN_AI_TEMPERATURE, 0.0);
    assert_eq!(oxo_flow_core::config::MAX_AI_TEMPERATURE, 2.0);
}

#[test]
fn validate_cli_rejects_invalid_temperature() {
    // Same provider scrub as the max_retries test: validate probes AI before
    // parsing when a provider resolves.
    const AI_ENV_VARS: &[&str] = &[
        "OXO_FLOW_AI_PROVIDER",
        "OXO_FLOW_AI_API_KEY",
        "OXO_FLOW_AI_API_URL",
        "OXO_FLOW_AI_MODEL",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        "CLAUDE_API_KEY",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_MODEL",
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "OPENAI_MODEL",
        "DEEPSEEK_API_KEY",
        "DEEPSEEK_BASE_URL",
        "OLLAMA_HOST",
        "OLLAMA_MODEL",
    ];
    let cases = [
        ("nan", "out of range"),
        ("inf", "out of range"),
        ("-inf", "out of range"),
        ("-0.1", "out of range"),
        ("2.5", "out of range"),
        ("\"hot\"", "finite number"),
    ];
    for (value, needle) in cases {
        let dir = tempfile::tempdir().unwrap();
        let workflow = dir.path().join("w.oxoflow");
        let content = WORKFLOW.replace("temperature = 0.2", &format!("temperature = {value}"));
        std::fs::write(&workflow, &content).unwrap();

        let run = |extra: &[&str]| {
            let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_oxo-flow"));
            command
                .arg("validate")
                .arg(&workflow)
                .args(extra)
                .env("HOME", dir.path())
                .env("OXO_FLOW_AI_CONFIG", dir.path().join("no-saved-ai.json"))
                .env("OXO_FLOW_AI_SESSION_DIR", dir.path().join("sessions"));
            for var in AI_ENV_VARS {
                command.env_remove(var);
            }
            command.output().expect("oxo-flow validate spawns")
        };

        let text = run(&[]);
        let stderr = String::from_utf8_lossy(&text.stderr);
        assert!(
            !text.status.success(),
            "temperature = {value} must fail validation; stderr: {stderr}"
        );
        assert!(
            stderr.contains("E027") && stderr.contains(needle),
            "temperature = {value} must surface E027 ({needle}); stderr: {stderr}"
        );

        let json = run(&["--json"]);
        assert!(
            !json.status.success(),
            "temperature = {value} must fail validation --json"
        );
        let report: serde_json::Value =
            serde_json::from_slice(&json.stdout).expect("validate --json emits one JSON document");
        assert_eq!(report["valid"], serde_json::json!(false), "{report}");
        let message = report["errors"][0]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("E027") && message.contains(needle),
            "validate --json must carry E027 ({needle}); errors: {}",
            report["errors"]
        );
    }
}

#[test]
fn validate_cli_rejects_out_of_range_max_retries() {
    // The workflow has `[ai] enabled = true`, and `validate` probes AI
    // before parsing when a provider resolves — scrub every provider source
    // so this test can never reach a live endpoint from an operator shell.
    const AI_ENV_VARS: &[&str] = &[
        "OXO_FLOW_AI_PROVIDER",
        "OXO_FLOW_AI_API_KEY",
        "OXO_FLOW_AI_API_URL",
        "OXO_FLOW_AI_MODEL",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        "CLAUDE_API_KEY",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_MODEL",
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "OPENAI_MODEL",
        "DEEPSEEK_API_KEY",
        "DEEPSEEK_BASE_URL",
        "OLLAMA_HOST",
        "OLLAMA_MODEL",
    ];
    let cases = [
        ("-1", "out of range"),
        ("101", "out of range"),
        ("\"many\"", "must be an integer"),
    ];
    for (value, needle) in cases {
        let dir = tempfile::tempdir().unwrap();
        let workflow = dir.path().join("w.oxoflow");
        let content = WORKFLOW.replace("max_retries = 6", &format!("max_retries = {value}"));
        std::fs::write(&workflow, &content).unwrap();

        // Text mode renders the parse error on stderr; `--json` suppresses
        // the AI analysis and carries it in the machine-readable `errors[]`.
        let run = |extra: &[&str]| {
            let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_oxo-flow"));
            command
                .arg("validate")
                .arg(&workflow)
                .args(extra)
                .env("HOME", dir.path())
                .env("OXO_FLOW_AI_CONFIG", dir.path().join("no-saved-ai.json"))
                .env("OXO_FLOW_AI_SESSION_DIR", dir.path().join("sessions"));
            for var in AI_ENV_VARS {
                command.env_remove(var);
            }
            command.output().expect("oxo-flow validate spawns")
        };

        let text = run(&[]);
        let stderr = String::from_utf8_lossy(&text.stderr);
        assert!(
            !text.status.success(),
            "max_retries = {value} must fail validation; stderr: {stderr}"
        );
        assert!(
            stderr.contains("E027") && stderr.contains(needle),
            "max_retries = {value} must surface E027 ({needle}); stderr: {stderr}"
        );

        let json = run(&["--json"]);
        assert!(
            !json.status.success(),
            "max_retries = {value} must fail validation --json"
        );
        let report: serde_json::Value =
            serde_json::from_slice(&json.stdout).expect("validate --json emits one JSON document");
        assert_eq!(report["valid"], serde_json::json!(false), "{report}");
        let message = report["errors"][0]["message"].as_str().unwrap_or_default();
        assert!(
            message.contains("E027") && message.contains(needle),
            "validate --json must carry E027 ({needle}); errors: {}",
            report["errors"]
        );
    }
}

#[test]
fn validate_cli_passes_on_an_ai_enabled_workflow() {
    let dir = tempfile::tempdir().unwrap();
    let workflow = dir.path().join("w.oxoflow");
    std::fs::write(&workflow, WORKFLOW).unwrap();

    let output = std::process::Command::new(env!("CARGO_BIN_EXE_oxo-flow"))
        .args(["validate", workflow.to_str().unwrap(), "--json"])
        .output()
        .expect("oxo-flow validate spawns");
    assert!(
        output.status.success(),
        "validate failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["valid"], serde_json::json!(true));
}
