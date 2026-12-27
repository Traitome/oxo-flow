//! Issue #1778: startup DB restore reads the literal `"default"` user row in
//! every mode, so in team/hpc a real user named `default`'s private AI config
//! becomes the shared runtime provider on restart.
//!
//! Team mode must read ONLY the server row (`user_id IS NULL`); personal mode
//! keeps its pseudo-user `"default"` preference. This binary seeds both rows
//! in team mode, simulates a restart, and asserts the server row wins.
//!
//! One test in a dedicated binary: env mutation, the running mode, and the
//! AI registry are process-global.

use oxo_flow_web::server;

mod common;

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
         VALUES (?, ?, ?, ?, ?, ?, 1, 1, 0, 3, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(user_id)
    .bind(provider)
    .bind(api_key)
    .bind(api_url)
    .bind(model)
    .execute(oxo_flow_web::infra::db::sqlite::pool())
    .await
    .expect("seed ai_provider_config row");
}

#[tokio::test]
async fn team_mode_restore_reads_only_the_server_row() {
    common::ensure_db().await;

    let home = std::env::temp_dir().join(format!("oxo-flow-restore-team-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("temporary HOME");
    // SAFETY: single test in a dedicated test binary; no other thread reads
    // these variables concurrently. An env provider would outrank the DB
    // tier on restart (`restore_ai_config_from_db` deliberately skips).
    unsafe {
        std::env::set_var("HOME", &home);
        for name in [
            "OXO_FLOW_AI_PROVIDER",
            "OXO_FLOW_AI_MODEL",
            "OXO_FLOW_AI_API_URL",
            "OXO_FLOW_AI_API_KEY",
            "OXO_FLOW_MASTER_KEY",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "CLAUDE_API_KEY",
            "OPENAI_API_KEY",
            "OPENAI_BASE_URL",
            "DEEPSEEK_API_KEY",
            "OLLAMA_HOST",
        ] {
            std::env::remove_var(name);
        }
    }

    let pool = oxo_flow_web::infra::db::sqlite::pool();
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(pool)
        .await
        .expect("clear AI config rows");

    // A team-mode user literally named `default` saved a private AI config...
    seed_row(
        Some("default"),
        "openai",
        "sk-default-user-key",
        "https://user-default.example/v1",
        "user-default-model",
    )
    .await;
    // ...and the admin configured the shared server tier.
    seed_row(
        None,
        "deepseek",
        "sk-server-key",
        "https://server-tier.example/v1",
        "server-tier-model",
    )
    .await;

    // Team mode: `build_router("team")` records the process running mode.
    let _app = server::build_router("team");
    assert_eq!(server::running_mode(), "team");

    // Simulate a restart: the registry loses its runtime state, then the
    // startup restore runs.
    oxo_flow_ai::AI
        .disable()
        .expect("reset the runtime registry");
    assert!(
        !oxo_flow_web::ai_provider::AiProviderRegistry::global()
            .get_config()
            .is_configured,
        "precondition: the simulated restart starts unconfigured"
    );
    oxo_flow_web::domains::ai::handlers::restore_ai_config_from_db().await;

    let restored = oxo_flow_web::ai_provider::AiProviderRegistry::global().get_config();
    assert_eq!(
        restored.provider, "deepseek",
        "team restore must activate the server row, never the `default` user row"
    );
    assert_eq!(
        restored.model.as_deref(),
        Some("server-tier-model"),
        "team restore must use the server row's model"
    );
    assert_eq!(
        restored.api_url.as_deref(),
        Some("https://server-tier.example/v1"),
        "team restore must use the server row's endpoint"
    );

    let _ = std::fs::remove_dir_all(&home);
}
