//! Platform `[ai]` config tier and sampling-temperature continuity
//! (issue #1702 review findings).
//!
//! The platform file's `[ai]` section must apply when the shell merely
//! auto-detects credentials (`OPENAI_API_KEY`, ...) — only an explicit
//! `OXO_FLOW_AI_PROVIDER` outranks it — and its temperature must survive
//! field-less reconfigurations (settings saves and DB restore) and reach
//! per-user and env-fallback providers. A blank `OXO_FLOW_AI_PROVIDER`
//! export must not block DB restore, and blank platform fields follow the
//! "empty means unset" contract.
//!
//! Review findings pinned by steps 9–12: a provider-less `[ai]` still
//! applies its endpoint/model/temperature/credential over the active
//! provider; removing `[ai] temperature` or the whole `[ai]` section resets
//! the runtime and persisted temperature to the provider default (settings
//! saves never resurrect it).
//!
//! Contract change (issue #1785): web-originated reconfiguration persists
//! ONLY the sampling `temperature` field of the CLI config file. The file's
//! `provider`, `api_url`, `model`, and `api_key` are never written or
//! cleared — a missing file becomes a temperature-only config whose empty
//! provider reads back as "no saved provider tier", and a pre-seeded CLI
//! file keeps every field except `temperature`.
//!
//! One test in a dedicated binary: env mutation, the storage backend, and
//! the AI registry are process-global.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_ai::config::AiConfig;
use oxo_flow_ai::provider::ProviderKind;
use oxo_flow_web::config::WebConfig;
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

/// Serializes the tests in this binary: env vars, the scratch AI config
/// file, the storage backend, and the global AI registry are process-global.
static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Synthetic credential for the CLI-file preservation live-repro.
const CLI_SEEDED_KEY: &str = "cli-seeded-key";

const AI_ENV_VARS: &[&str] = &[
    "OXO_FLOW_AI_PROVIDER",
    "OXO_FLOW_AI_MODEL",
    "OXO_FLOW_AI_API_URL",
    "OXO_FLOW_AI_API_KEY",
    "OXO_FLOW_MASTER_KEY",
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
    "PLATFORM_AI_KEY",
];

async fn request_json(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Value,
) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .expect("request body"),
        )
        .await
        .expect("oneshot request");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("response body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn clear_config_rows() {
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(oxo_flow_web::infra::db::sqlite::pool())
        .await
        .expect("clear ai_provider_config");
}

async fn seed_row(
    user_id: Option<&str>,
    provider: &str,
    api_key: &str,
    api_url: &str,
    model: &str,
) {
    sqlx::query(
        "INSERT INTO ai_provider_config (id, user_id, provider, api_key, api_url, model, \
         search_enabled, monitor_enabled, auto_retry_enabled, max_correction_rounds, \
         created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, 1, 1, 0, 3, '2026-01-01T00:00:00Z', \
                 '2026-01-01T00:00:00Z')",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(user_id)
    .bind(provider)
    .bind(api_key)
    .bind(api_url)
    .bind(model)
    .execute(oxo_flow_web::infra::db::sqlite::pool())
    .await
    .expect("seed ai_provider_config");
}

fn read_persisted_ai_config() -> Value {
    let text = std::fs::read_to_string(common::ai_config_path())
        .expect("platform tier persists ai_config.json");
    serde_json::from_str(&text).expect("persisted ai_config.json is valid JSON")
}

#[tokio::test]
async fn platform_tier_applies_with_env_detected_provider_and_temperature_survives_every_tier() {
    let _serial = TEST_LOCK.lock().await;
    common::ensure_db().await;

    let home = std::env::temp_dir().join(format!("oxo-flow-platform-tier-{}", std::process::id()));
    std::fs::create_dir_all(&home).expect("temporary HOME");
    let _ = std::fs::remove_file(common::ai_config_path());
    clear_config_rows().await;

    // SAFETY: one test in a dedicated test binary; no other thread reads or
    // mutates these variables concurrently.
    unsafe {
        std::env::set_var("HOME", &home);
        for name in AI_ENV_VARS {
            std::env::remove_var(name);
        }
        // Auto-detected shell credentials (NO explicit OXO_FLOW_AI_PROVIDER):
        // the platform [ai] tier must still override provider/model/endpoint
        // and apply its temperature.
        std::env::set_var("OPENAI_API_KEY", "sk-env-detected");
        std::env::set_var("OPENAI_BASE_URL", "https://env-detected.example/v1");
        std::env::set_var("OPENAI_MODEL", "env-detected-model");
        std::env::set_var("PLATFORM_AI_KEY", "  sk-platform-key  ");
    }

    let platform: WebConfig = toml::from_str(
        r#"
[ai]
provider = "deepseek"
api_url = "https://platform.example/v1"
model = "platform-model"
temperature = 0.35
api_key_env = "PLATFORM_AI_KEY"
"#,
    )
    .expect("platform config parses");

    // ── 1. Platform tier outranks auto-detected env credentials ──
    oxo_flow_web::init_ai_provider(Some(&platform)).await;
    let config = oxo_flow_ai::AI.config().expect("registry config");
    assert_eq!(config.provider, ProviderKind::DeepSeek);
    assert_eq!(config.model.as_deref(), Some("platform-model"));
    assert_eq!(
        config.api_url.as_deref(),
        Some("https://platform.example/v1")
    );
    assert_eq!(
        config.api_key.as_deref(),
        Some("sk-platform-key"),
        "platform api_key_env value must be trimmed"
    );
    assert_eq!(config.temperature, Some(0.35));
    let active = oxo_flow_ai::AI.provider().expect("active provider");
    assert_eq!(active.name(), "deepseek");
    assert_eq!(active.model().as_deref(), Some("platform-model"));
    assert_eq!(active.temperature(), Some(0.35));
    let reported = oxo_flow_web::ai_provider::AiProviderRegistry::global().get_config();
    assert_eq!(reported.provider, "deepseek");
    assert_eq!(reported.model.as_deref(), Some("platform-model"));
    assert_eq!(
        reported.api_url.as_deref(),
        Some("https://platform.example/v1")
    );
    assert!(reported.is_configured);
    let persisted = read_persisted_ai_config();
    assert_eq!(persisted["temperature"], 0.35);
    assert_eq!(
        persisted["provider"], "",
        "the platform tier persists only temperature — never the CLI file's provider: {persisted}"
    );
    assert_eq!(persisted["api_key"], "");
    assert_eq!(persisted["api_url"], "");
    assert_eq!(persisted["model"], "");

    // ── 2. Settings save (field-less temperature) preserves it ──
    let app = server::build_router("personal");
    let (status, saved) = request_json(
        &app,
        "PUT",
        "/api/ai/config/server",
        json!({
            "provider": "openai",
            "api_key": "sk-settings",
            "api_url": "https://settings.example/v1",
            "model": "settings-model",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["provider"], "openai", "{saved}");
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after settings save");
    assert_eq!(
        config.temperature,
        Some(0.35),
        "settings save must not reset the configured temperature"
    );
    assert_eq!(
        oxo_flow_ai::AI
            .provider()
            .expect("active provider after settings save")
            .temperature(),
        Some(0.35)
    );
    let persisted = read_persisted_ai_config();
    assert_eq!(persisted["temperature"], 0.35);
    assert_eq!(
        persisted["provider"], "",
        "a settings save must not write the runtime provider into the CLI file: {persisted}"
    );
    assert_eq!(persisted["api_key"], "");
    assert_eq!(persisted["api_url"], "");
    assert_eq!(persisted["model"], "");

    // A fresh registry (simulated restart) with no runtime temperature must
    // recover the persisted value rather than fall back to provider default.
    let fresh = oxo_flow_ai::AiRegistry::new();
    fresh
        .reconfigure(AiConfig {
            enabled: true,
            provider: ProviderKind::DeepSeek,
            provider_explicit: true,
            model: Some("fresh-model".to_string()),
            api_key: Some("sk-fresh".to_string()),
            temperature: None,
            ..Default::default()
        })
        .expect("fresh registry reconfigure");
    assert_eq!(
        fresh.config().expect("fresh config").temperature,
        Some(0.35),
        "field-less reconfigure on a fresh registry must read the persisted temperature"
    );
    assert_eq!(
        fresh.provider().expect("fresh provider").temperature(),
        Some(0.35)
    );

    // ── 3. DB restore (field-less temperature) preserves it ──
    clear_config_rows().await;
    seed_row(
        None,
        "openai",
        "sk-db-restore",
        "https://db-restore.example/v1",
        "db-restore-model",
    )
    .await;
    oxo_flow_web::domains::ai::handlers::restore_ai_config_from_db().await;
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after DB restore");
    assert_eq!(config.provider, ProviderKind::OpenAi);
    assert_eq!(config.model.as_deref(), Some("db-restore-model"));
    assert_eq!(config.temperature, Some(0.35));
    let active = oxo_flow_ai::AI
        .provider()
        .expect("active provider after DB restore");
    assert_eq!(active.name(), "openai");
    assert_eq!(active.model().as_deref(), Some("db-restore-model"));
    assert_eq!(active.temperature(), Some(0.35));

    // ── 4. Per-user rows apply the configured temperature ──
    seed_row(
        Some("alice"),
        "deepseek",
        "sk-alice",
        "https://alice.example/v1",
        "alice-model",
    )
    .await;
    oxo_flow_web::ai_provider::invalidate_provider_for("alice");
    let alice = oxo_flow_web::ai_provider::provider_for("alice")
        .await
        .expect("per-user provider resolves");
    assert_eq!(alice.name(), "deepseek");
    assert_eq!(alice.model().as_deref(), Some("alice-model"));
    assert_eq!(alice.temperature(), Some(0.35));

    // ── 5. Env-fallback candidates apply the configured temperature ──
    // SAFETY: single-threaded test process.
    unsafe {
        std::env::set_var("ANTHROPIC_AUTH_TOKEN", "sk-claude-env");
        std::env::set_var("OLLAMA_HOST", "http://127.0.0.1:11434");
    }
    for (label, provider) in [
        (
            "claude",
            oxo_flow_web::ai_provider::AiProviderRegistry::create_claude_from_env()
                .expect("claude env candidate"),
        ),
        (
            "openai",
            oxo_flow_web::ai_provider::AiProviderRegistry::create_openai_from_env()
                .expect("openai env candidate"),
        ),
        (
            "ollama",
            oxo_flow_web::ai_provider::AiProviderRegistry::create_ollama_from_env()
                .expect("ollama env candidate"),
        ),
    ] {
        assert_eq!(
            provider.temperature(),
            Some(0.35),
            "{label} env-fallback candidate must carry the configured temperature"
        );
    }

    // ── 6. Blank OXO_FLOW_AI_PROVIDER must not block DB restore ──
    clear_config_rows().await;
    seed_row(
        None,
        "ollama",
        "",
        "http://db-ollama.example:11434",
        "db-ollama-model",
    )
    .await;
    // SAFETY: single-threaded test process.
    unsafe { std::env::set_var("OXO_FLOW_AI_PROVIDER", "   ") };
    oxo_flow_web::domains::ai::handlers::restore_ai_config_from_db().await;
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after blank-env restore");
    assert_eq!(
        config.provider,
        ProviderKind::Ollama,
        "a whitespace-only OXO_FLOW_AI_PROVIDER is unset and must not block DB restore"
    );
    assert_eq!(config.model.as_deref(), Some("db-ollama-model"));
    assert_eq!(config.temperature, Some(0.35));
    assert_eq!(
        oxo_flow_ai::AI
            .provider()
            .expect("active provider after blank-env restore")
            .name(),
        "ollama"
    );

    // ── 7. Blank platform fields are unset (provider trimmed, no key) ──
    // Clear the DB row first: DB restore runs after the platform tier and
    // would otherwise supply its own model/endpoint.
    clear_config_rows().await;
    // SAFETY: single-threaded test process.
    unsafe { std::env::remove_var("OXO_FLOW_AI_PROVIDER") };
    let blank_platform: WebConfig = toml::from_str(
        r#"
[ai]
provider = "  ollama  "
api_url = "   "
model = "   "
temperature = 0.5
api_key_env = "   "
"#,
    )
    .expect("blank platform config parses");
    oxo_flow_web::init_ai_provider(Some(&blank_platform)).await;
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after blank platform tier");
    assert_eq!(config.provider, ProviderKind::Ollama);
    assert_eq!(config.model, None, "whitespace model must become None");
    assert_eq!(config.api_url, None, "whitespace api_url must become None");
    assert_eq!(
        config.api_key, None,
        "whitespace api_key_env must supply no key"
    );
    assert_eq!(config.temperature, Some(0.5));
    let active = oxo_flow_ai::AI
        .provider()
        .expect("active provider after blank platform tier");
    assert_eq!(active.name(), "ollama");
    assert_eq!(
        active.temperature(),
        Some(0.5),
        "a later platform temperature replaces the prior value"
    );

    // ── 8. Explicit OXO_FLOW_AI_PROVIDER outranks the platform tier ──
    // SAFETY: single-threaded test process.
    unsafe {
        std::env::set_var("OXO_FLOW_AI_PROVIDER", "deepseek");
        std::env::set_var("DEEPSEEK_API_KEY", "sk-explicit-env");
        std::env::set_var("OXO_FLOW_AI_MODEL", "explicit-env-model");
    }
    let unused_platform: WebConfig = toml::from_str(
        r#"
[ai]
provider = "ollama"
api_url = "http://platform-should-not-apply.example:11434"
model = "platform-should-not-apply"
temperature = 0.9
"#,
    )
    .expect("unused platform config parses");
    oxo_flow_web::init_ai_provider(Some(&unused_platform)).await;
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after explicit env provider");
    assert_eq!(config.provider, ProviderKind::DeepSeek);
    assert_eq!(config.model.as_deref(), Some("explicit-env-model"));
    assert_eq!(
        config.temperature, None,
        "an explicit env provider must not receive the platform temperature"
    );
    let active = oxo_flow_ai::AI
        .provider()
        .expect("active provider after explicit env provider");
    assert_eq!(active.name(), "deepseek");
    assert_eq!(active.model().as_deref(), Some("explicit-env-model"));
    assert_eq!(active.temperature(), None);

    // ── 9. Provider-less [ai] applies over the auto-detected provider ──
    // Review finding: `[ai] temperature` (and api_url/model/api_key_env) used
    // to be silently ignored unless `[ai].provider` was also set.
    // SAFETY: single-threaded test process.
    unsafe {
        std::env::remove_var("OXO_FLOW_AI_PROVIDER");
        std::env::remove_var("DEEPSEEK_API_KEY");
        std::env::remove_var("OXO_FLOW_AI_MODEL");
        std::env::remove_var("ANTHROPIC_AUTH_TOKEN");
        std::env::remove_var("OLLAMA_HOST");
    }
    clear_config_rows().await;
    let providerless: WebConfig = toml::from_str(
        r#"
[ai]
api_url = "https://platform-auto.example/v1"
model = "auto-model"
temperature = 0.4
api_key_env = "PLATFORM_AI_KEY"
"#,
    )
    .expect("provider-less platform config parses");
    oxo_flow_web::init_ai_provider(Some(&providerless)).await;
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after provider-less tier");
    assert_eq!(
        config.provider,
        ProviderKind::OpenAi,
        "the auto-detected OPENAI_API_KEY provider stays selected"
    );
    assert_eq!(config.model.as_deref(), Some("auto-model"));
    assert_eq!(
        config.api_url.as_deref(),
        Some("https://platform-auto.example/v1")
    );
    assert_eq!(config.api_key.as_deref(), Some("sk-platform-key"));
    assert_eq!(
        config.temperature,
        Some(0.4),
        "provider-less [ai] temperature must apply"
    );
    let active = oxo_flow_ai::AI
        .provider()
        .expect("active provider after provider-less tier");
    assert_eq!(active.name(), "openai");
    assert_eq!(active.model().as_deref(), Some("auto-model"));
    assert_eq!(active.temperature(), Some(0.4));
    match &active {
        oxo_flow_ai::provider::AiProvider::OpenAi(backend) => {
            assert_eq!(
                backend.api_key, "sk-platform-key",
                "api_key_env overrides the auto-detected credential"
            );
            assert_eq!(
                backend.api_url, "https://platform-auto.example/v1/chat/completions",
                "provider-less api_url override is normalized to the chat endpoint"
            );
        }
        other => panic!("expected an OpenAI backend, got {}", other.name()),
    }
    let persisted = read_persisted_ai_config();
    assert_eq!(persisted["temperature"], 0.4);
    assert_eq!(
        persisted["provider"], "",
        "a provider-less [ai] override persists only temperature: {persisted}"
    );
    assert_eq!(persisted["api_key"], "");
    assert_eq!(persisted["api_url"], "");
    assert_eq!(persisted["model"], "");

    // ── 10. Removing [ai] temperature clears the persisted temperature ──
    // Review finding: an unset platform temperature used to fall back to the
    // old persisted value, so there was no reset path short of hand-editing
    // the JSON file. A persisted CLI config with its own key + temperature
    // makes the saved tier active on restart (init_from_env).
    std::fs::write(
        common::ai_config_path(),
        serde_json::to_string_pretty(&json!({
            "provider": "openai",
            "api_key": "sk-persisted-cli",
            "api_url": "",
            "model": "cli-model",
            "temperature": 0.35,
        }))
        .expect("serialize persisted config"),
    )
    .expect("seed persisted config");
    let with_temperature: WebConfig =
        toml::from_str("[ai]\ntemperature = 0.6\n").expect("temperature-only [ai] parses");
    oxo_flow_web::init_ai_provider(Some(&with_temperature)).await;
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after temperature-only tier");
    assert_eq!(config.provider, ProviderKind::OpenAi);
    assert_eq!(config.temperature, Some(0.6));
    let active = oxo_flow_ai::AI.provider().expect("active provider");
    assert_eq!(active.temperature(), Some(0.6));
    match &active {
        oxo_flow_ai::provider::AiProvider::OpenAi(backend) => {
            assert_eq!(
                backend.api_key, "sk-persisted-cli",
                "the saved-config credential stays active"
            );
            assert_eq!(backend.model, "cli-model");
        }
        other => panic!("expected an OpenAI backend, got {}", other.name()),
    }
    let persisted = read_persisted_ai_config();
    assert_eq!(persisted["temperature"], 0.6);
    assert_eq!(
        persisted["api_key"], "sk-persisted-cli",
        "the CLI file's key is never rewritten by the platform tier"
    );
    assert_eq!(
        persisted["provider"], "openai",
        "the CLI file's provider is never rewritten by the platform tier: {persisted}"
    );
    assert_eq!(
        persisted["model"], "cli-model",
        "the CLI file's model is never rewritten by the platform tier: {persisted}"
    );

    // Removing the `temperature` key resets runtime and persisted values.
    let provider_only: WebConfig =
        toml::from_str("[ai]\nprovider = \"openai\"\n").expect("provider-only [ai] parses");
    oxo_flow_web::init_ai_provider(Some(&provider_only)).await;
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after reset");
    assert_eq!(
        config.temperature, None,
        "removing [ai] temperature must reset the runtime temperature"
    );
    assert_eq!(
        oxo_flow_ai::AI
            .provider()
            .expect("active provider after reset")
            .temperature(),
        None
    );
    let persisted = read_persisted_ai_config();
    assert!(
        persisted["temperature"].is_null(),
        "removing [ai] temperature must clear the persisted value: {persisted}"
    );
    assert_eq!(
        persisted["api_key"], "sk-persisted-cli",
        "clearing the temperature must leave the CLI key untouched"
    );
    assert_eq!(persisted["provider"], "openai");
    assert_eq!(persisted["model"], "cli-model");
    assert_eq!(persisted["api_url"], "");

    // A later settings save (field-less temperature) must not resurrect it.
    let app = server::build_router("personal");
    let (status, saved) = request_json(
        &app,
        "PUT",
        "/api/ai/config/server",
        json!({
            "provider": "openai",
            "api_key": "sk-settings-after-reset",
            "api_url": "https://reset.example/v1",
            "model": "reset-model",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after settings save");
    assert_eq!(
        config.temperature, None,
        "settings save must not resurrect a cleared temperature"
    );
    assert!(read_persisted_ai_config()["temperature"].is_null());

    // Removing the whole [ai] section clears the temperature too, even when
    // the persisted file (CLI tier) still carries the old value.
    std::fs::write(
        common::ai_config_path(),
        serde_json::to_string_pretty(&json!({
            "provider": "openai",
            "api_key": "sk-persisted-cli",
            "api_url": "",
            "model": "cli-model",
            "temperature": 0.35,
        }))
        .expect("serialize persisted config"),
    )
    .expect("seed persisted config");
    let with_temperature: WebConfig =
        toml::from_str("[ai]\nprovider = \"openai\"\ntemperature = 0.55\n")
            .expect("provider+temperature [ai] parses");
    oxo_flow_web::init_ai_provider(Some(&with_temperature)).await;
    assert_eq!(
        oxo_flow_ai::AI.config().expect("config").temperature,
        Some(0.55)
    );
    let no_ai_section: WebConfig =
        toml::from_str("[server]\nport = 3000\n").expect("server-only config parses");
    oxo_flow_web::init_ai_provider(Some(&no_ai_section)).await;
    assert_eq!(
        oxo_flow_ai::AI.config().expect("config").temperature,
        None,
        "an absent [ai] section resets the platform temperature"
    );
    assert_eq!(
        oxo_flow_ai::AI
            .provider()
            .expect("active provider")
            .temperature(),
        None
    );
    assert!(read_persisted_ai_config()["temperature"].is_null());

    // ── 11. A platform provider switch never rewrites the CLI config file ──
    // Issue #1785: the platform tier persists ONLY temperature. A pre-seeded
    // CLI file keeps its Claude provider, key, endpoint, and model; the
    // runtime is OpenAI from the platform config while the file stays Claude.
    // Clear the DB row saved in step 10 so the platform tier is the only
    // persisted tier for this scenario (DB restore intentionally outranks it).
    clear_config_rows().await;
    std::fs::write(
        common::ai_config_path(),
        serde_json::to_string_pretty(&json!({
            "provider": "claude",
            "api_key": "sk-ant-stored",
            "api_url": "",
            "model": "",
            "temperature": null,
        }))
        .expect("serialize persisted config"),
    )
    .expect("seed persisted config");
    let switched: WebConfig = toml::from_str(
        r#"
[ai]
provider = "openai"
api_url = "https://gateway.example/v1"
api_key_env = "PLATFORM_AI_KEY"
temperature = 0.3
"#,
    )
    .expect("switching platform config parses");
    oxo_flow_web::init_ai_provider(Some(&switched)).await;
    let config = oxo_flow_ai::AI
        .config()
        .expect("registry config after provider switch");
    assert_eq!(config.provider, ProviderKind::OpenAi);
    assert_eq!(
        config.api_key.as_deref(),
        Some("sk-platform-key"),
        "the platform credential comes from api_key_env"
    );
    let active = oxo_flow_ai::AI.provider().expect("active provider");
    match &active {
        oxo_flow_ai::provider::AiProvider::OpenAi(backend) => {
            assert_eq!(backend.api_key, "sk-platform-key");
        }
        other => panic!("expected an OpenAI backend, got {}", other.name()),
    }
    let persisted = read_persisted_ai_config();
    assert_eq!(persisted["temperature"], 0.3);
    assert_eq!(
        persisted["provider"], "claude",
        "a platform provider switch must not rewrite the CLI file's provider: {persisted}"
    );
    assert_eq!(
        persisted["api_key"], "sk-ant-stored",
        "a platform provider switch must not clear the CLI file's key: {persisted}"
    );
    let loaded = oxo_flow_ai::provider::load_ai_config().expect("persisted config loads");
    assert_eq!(loaded.provider, "claude");
    assert_eq!(loaded.api_key, "sk-ant-stored");
    assert_eq!(loaded.temperature, Some(0.3));

    let _ = std::fs::remove_dir_all(&home);
}

/// Live-repro scenario (a) from issue #1785: a pre-seeded CLI config file
/// plus `POST /api/ai/config` (openai, synthetic key, non-loopback endpoint)
/// must answer 200 and leave the file's `provider`, `api_key`, `api_url`,
/// `model`, and `temperature` byte-preserved — the CLI key was erased
/// before the fix.
#[tokio::test]
async fn post_ai_config_preserves_a_pre_seeded_cli_config_file() {
    let _serial = TEST_LOCK.lock().await;
    common::ensure_db().await;

    let home = std::env::temp_dir().join(format!(
        "oxo-flow-post-ai-config-preserve-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&home).expect("temporary HOME");
    clear_config_rows().await;
    // SAFETY: one test in a dedicated test binary; the other test in this
    // binary already finished or holds its own single-test process env
    // contract (this binary runs its `#[tokio::test]`s sequentially).
    unsafe {
        std::env::set_var("HOME", &home);
        for name in AI_ENV_VARS {
            std::env::remove_var(name);
        }
    }
    // Mirror a fresh server: the previous test in this binary left the
    // shared runtime holding a temperature; clear it before seeding.
    let _ = oxo_flow_ai::AI.clear_temperature();
    let seeded = serde_json::to_string_pretty(&json!({
        "provider": "claude",
        "api_key": CLI_SEEDED_KEY,
        "api_url": "http://127.0.0.1:9",
        "model": "m1",
        "temperature": null,
    }))
    .expect("serialize seeded CLI config");
    std::fs::write(common::ai_config_path(), &seeded).expect("seed CLI config");

    let app = server::build_router("personal");
    let (status, saved) = request_json(
        &app,
        "POST",
        "/api/ai/config",
        json!({
            "provider": "openai",
            "api_key": CLI_SEEDED_KEY,
            "api_url": "https://settings.example/v1",
            "model": "gpt-x",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{saved}");
    assert_eq!(saved["provider"], "openai", "{saved}");
    let after = read_persisted_ai_config();
    assert_eq!(
        after["provider"], "claude",
        "POST /api/ai/config must never rewrite the CLI file's provider: {after}"
    );
    assert_eq!(
        after["api_key"], CLI_SEEDED_KEY,
        "POST /api/ai/config must never wipe the CLI file's key: {after}"
    );
    assert_eq!(after["api_url"], "http://127.0.0.1:9");
    assert_eq!(after["model"], "m1");
    assert!(after["temperature"].is_null());

    let _ = std::fs::remove_dir_all(&home);
}

/// Live-repro scenario (b) from issue #1785: startup with a platform
/// `[ai] provider = "openai"` and a pre-seeded CLI config file must run
/// OpenAI from the platform env/endpoint/model while leaving the CLI file
/// untouched (before the fix the startup tier cleared the CLI key, reset
/// `api_url`, and nulled `temperature`).
#[tokio::test]
async fn startup_platform_provider_leaves_a_pre_seeded_cli_config_file_untouched() {
    let _serial = TEST_LOCK.lock().await;
    common::ensure_db().await;

    let home = std::env::temp_dir().join(format!(
        "oxo-flow-startup-platform-preserve-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&home).expect("temporary HOME");
    clear_config_rows().await;
    // SAFETY: one test in a dedicated test binary.
    unsafe {
        std::env::set_var("HOME", &home);
        for name in AI_ENV_VARS {
            std::env::remove_var(name);
        }
        std::env::set_var("PLATFORM_AI_KEY", "sk-platform-startup-key");
    }
    let seeded = serde_json::to_string_pretty(&json!({
        "provider": "claude",
        "api_key": CLI_SEEDED_KEY,
        "api_url": "https://cli.example/v1",
        "model": "cli-model",
        "temperature": 0.25,
    }))
    .expect("serialize seeded CLI config");
    std::fs::write(common::ai_config_path(), &seeded).expect("seed CLI config");
    let before = std::fs::read_to_string(common::ai_config_path()).expect("seeded file");

    let platform: WebConfig = toml::from_str(
        r#"
[ai]
provider = "openai"
api_url = "https://platform.example/v1"
model = "platform-model"
api_key_env = "PLATFORM_AI_KEY"
"#,
    )
    .expect("platform config parses");
    // No temperature in [ai]: the authoritative tier clears the persisted
    // temperature, which is the only field it may touch.
    oxo_flow_web::init_ai_provider(Some(&platform)).await;

    let config = oxo_flow_ai::AI.config().expect("registry config");
    assert_eq!(config.provider, ProviderKind::OpenAi);
    assert_eq!(config.model.as_deref(), Some("platform-model"));
    assert_eq!(
        config.api_url.as_deref(),
        Some("https://platform.example/v1")
    );
    assert_eq!(config.api_key.as_deref(), Some("sk-platform-startup-key"));
    let active = oxo_flow_ai::AI.provider().expect("active provider");
    assert_eq!(active.name(), "openai");
    assert_eq!(active.model().as_deref(), Some("platform-model"));

    let after = std::fs::read_to_string(common::ai_config_path()).expect("config file");
    let after_json: Value = serde_json::from_str(&after).expect("valid JSON");
    assert_eq!(after_json["provider"], "claude", "{after}");
    assert_eq!(after_json["api_key"], CLI_SEEDED_KEY, "{after}");
    assert_eq!(after_json["api_url"], "https://cli.example/v1", "{after}");
    assert_eq!(after_json["model"], "cli-model", "{after}");
    assert!(
        after_json["temperature"].is_null(),
        "only the sampling temperature may change: {after}"
    );
    let before_json: Value = serde_json::from_str(&before).expect("valid JSON");
    for field in ["provider", "api_key", "api_url", "model"] {
        assert_eq!(
            before_json[field], after_json[field],
            "field {field} must be byte-preserved"
        );
    }

    let _ = std::fs::remove_dir_all(&home);
}
