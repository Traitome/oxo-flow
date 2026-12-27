//! `OXO_FLOW_AI_CONFIG` redirects the AI config file to an explicit path.
//!
//! Regression for the test-isolation incident: an in-process web integration
//! test triggered `AiRegistry::reconfigure`, which persisted through
//! `ai_config_path()` and overwrote the operator's real
//! `$HOME/.oxo-flow/ai_config.json` with placeholder values. The override is
//! the hermetic knob tests and CI use so no save can touch the real home.
//!
//! One test function drives every scenario sequentially: the environment is
//! process-global, so splitting these into parallel tests in this binary
//! would race on the override itself.

use oxo_flow_ai::provider::{
    AI_CONFIG_OVERRIDE_ENV, ai_config_path, load_ai_config, resolved_ai_config_path, save_ai_config,
};
use serde_json::Value;

fn read_json(path: &std::path::Path) -> Value {
    let text =
        std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {}: {e}", path.display()))
}

#[test]
fn override_redirects_config_io_and_default_stays_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let default_path = home.join(".oxo-flow").join("ai_config.json");
    let legacy_path = home.join(".config").join("oxo-flow").join("ai_config.json");
    std::fs::create_dir_all(default_path.parent().unwrap()).unwrap();
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();

    // SAFETY: this integration-test binary contains exactly one test, so no
    // other thread reads or writes the environment concurrently.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::remove_var(AI_CONFIG_OVERRIDE_ENV);
    }

    // ── Default resolution with no override (unchanged behavior) ──
    assert_eq!(
        ai_config_path(),
        default_path,
        "without the override the canonical $HOME path must not change"
    );

    // ── Override set: saves land at the override, home stays untouched ──
    let override_path = dir.path().join("scratch").join("ai_config.json");
    // SAFETY: see above.
    unsafe { std::env::set_var(AI_CONFIG_OVERRIDE_ENV, &override_path) };
    assert_eq!(ai_config_path(), override_path);

    save_ai_config(
        "openai",
        Some("sk-override-key"),
        Some("https://api.example.invalid/v1"),
        Some("gpt-test"),
        Some(0.7),
    );
    let saved = read_json(&override_path);
    assert_eq!(saved["provider"], "openai");
    assert_eq!(saved["api_key"], "sk-override-key");
    assert_eq!(saved["api_url"], "https://api.example.invalid/v1");
    assert_eq!(saved["model"], "gpt-test");
    assert_eq!(saved["temperature"], 0.7);
    assert!(
        !default_path.exists(),
        "the $HOME config must stay untouched while the override is set: {}",
        default_path.display()
    );
    assert_eq!(
        load_ai_config().map(|saved| saved.provider),
        Some("openai".to_string()),
        "reads must resolve the override file too"
    );
    let loaded = load_ai_config().expect("saved config loads");
    assert_eq!(loaded.temperature, Some(0.7));
    let global = oxo_flow_ai::config::AiConfig::from_global_file()
        .expect("from_global_file reads the override file");
    assert_eq!(global.provider, oxo_flow_ai::provider::ProviderKind::OpenAi);
    assert_eq!(global.model.as_deref(), Some("gpt-test"));
    assert_eq!(global.api_key.as_deref(), Some("sk-override-key"));
    assert_eq!(
        global.api_url.as_deref(),
        Some("https://api.example.invalid/v1")
    );
    assert_eq!(
        global.temperature,
        Some(0.7),
        "from_global_file must carry the saved temperature"
    );

    // ── Override is authoritative: no legacy $HOME fallback ──
    std::fs::write(
        &legacy_path,
        r#"{"provider":"claude","api_key":"sk-legacy","api_url":"","model":""}"#,
    )
    .unwrap();
    let missing_override = dir.path().join("does-not-exist.json");
    // SAFETY: see above.
    unsafe { std::env::set_var(AI_CONFIG_OVERRIDE_ENV, &missing_override) };
    assert_eq!(
        resolved_ai_config_path(),
        None,
        "a redirected caller must never pick up a $HOME-scoped legacy file"
    );
    assert_eq!(load_ai_config(), None);

    // ── Registry reconfiguration persists only the sampling temperature (#1785) ──
    let cli_path = dir.path().join("cli-preserved.json");
    std::fs::write(
        &cli_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "provider": "claude",
            "api_key": "sk-cli-key",
            "api_url": "https://cli.example/v1",
            "model": "cli-model",
            "temperature": null,
        }))
        .unwrap(),
    )
    .unwrap();
    // SAFETY: see above.
    unsafe { std::env::set_var(AI_CONFIG_OVERRIDE_ENV, &cli_path) };
    let registry = oxo_flow_ai::AiRegistry::new();
    registry
        .reconfigure(oxo_flow_ai::config::AiConfig {
            enabled: true,
            provider: oxo_flow_ai::provider::ProviderKind::OpenAi,
            provider_explicit: true,
            model: Some("gpt-settings".into()),
            api_key: Some("sk-settings".into()),
            api_url: Some("https://settings.example/v1".into()),
            temperature: Some(0.45),
            ..Default::default()
        })
        .expect("reconfigure registry");
    let after = read_json(&cli_path);
    assert_eq!(after["temperature"], 0.45);
    assert_eq!(
        after["provider"], "claude",
        "reconfigure must not rewrite the CLI file's provider"
    );
    assert_eq!(
        after["api_key"], "sk-cli-key",
        "reconfigure must not wipe the CLI file's key"
    );
    assert_eq!(after["api_url"], "https://cli.example/v1");
    assert_eq!(after["model"], "cli-model");
    let loaded = load_ai_config().expect("CLI config still loads");
    assert_eq!(loaded.provider, "claude");
    assert_eq!(loaded.api_key, "sk-cli-key");
    assert_eq!(loaded.temperature, Some(0.45));

    // A missing file becomes temperature-only and reads back as no saved tier.
    let fresh_path = dir.path().join("fresh-temperature-only.json");
    // SAFETY: see above.
    unsafe { std::env::set_var(AI_CONFIG_OVERRIDE_ENV, &fresh_path) };
    let fresh = oxo_flow_ai::AiRegistry::new();
    fresh
        .reconfigure(oxo_flow_ai::config::AiConfig {
            enabled: true,
            provider: oxo_flow_ai::provider::ProviderKind::DeepSeek,
            provider_explicit: true,
            model: Some("m".into()),
            api_key: Some("sk-fresh".into()),
            temperature: Some(0.6),
            ..Default::default()
        })
        .expect("reconfigure fresh registry");
    let created = read_json(&fresh_path);
    assert_eq!(created["provider"], "");
    assert_eq!(created["api_key"], "");
    assert_eq!(created["api_url"], "");
    assert_eq!(created["model"], "");
    assert_eq!(created["temperature"], 0.6);
    assert!(
        oxo_flow_ai::config::AiConfig::from_global_file().is_none(),
        "a temperature-only file must read back as no saved provider tier"
    );

    // ── Override unset: default path resolves and saves as before ──
    // SAFETY: see above.
    unsafe { std::env::remove_var(AI_CONFIG_OVERRIDE_ENV) };
    assert_eq!(ai_config_path(), default_path);
    save_ai_config(
        "deepseek",
        Some("sk-default-key"),
        None,
        Some("deepseek-chat"),
        None,
    );
    let saved = read_json(&default_path);
    assert_eq!(saved["provider"], "deepseek");
    assert_eq!(saved["api_key"], "sk-default-key");
    assert_eq!(
        load_ai_config().map(|saved| saved.provider),
        Some("deepseek".to_string())
    );

    // ── An empty override value is treated as unset ──
    // SAFETY: see above.
    unsafe { std::env::set_var(AI_CONFIG_OVERRIDE_ENV, "") };
    assert_eq!(ai_config_path(), default_path);
}
