//! Issue #1808: startup AI config restore must log storage read errors
//! instead of silently treating them as "never configured".
//!
//! Team mode reads only the server row (`user_id IS NULL`). When that read
//! fails, `restore_ai_config_from_db` logs a warning with the storage error
//! (never row values), leaves the runtime unconfigured, and returns cleanly.
//! A healthy read still restores the saved provider.
//!
//! One test in a dedicated binary: the running mode, environment, the global
//! fault backend, and the AI registry are process-global.

use std::io::Write;
use std::sync::{Arc, Mutex};

use oxo_flow_web::server;

// Only `db_url` is used by fault-wrapper binaries; the wrapper installs
// the backend itself, so the remaining harness helpers are unlinked.
#[allow(dead_code)]
mod common;
#[path = "common/fault_backend.rs"]
mod fault_backend;

use fault_backend::{FAULT_MESSAGE, FailMode};

const OLLAMA_URL: &str = "http://ollama.example:11434";
const OLLAMA_MODEL: &str = "llama3-w9a";

#[derive(Clone, Default)]
struct CapturedLog(Arc<Mutex<Vec<u8>>>);

impl CapturedLog {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("log lock")).to_string()
    }
}

impl Write for CapturedLog {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLog {
    type Writer = CapturedLog;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn capture_subscriber(captured: &CapturedLog) -> impl tracing::Subscriber + Send + Sync {
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(captured.clone())
        .finish()
}

async fn seed_server_row(pool: &sqlx::SqlitePool) {
    sqlx::query("DELETE FROM ai_provider_config")
        .execute(pool)
        .await
        .expect("clear AI config rows");
    sqlx::query(
        "INSERT INTO ai_provider_config (id, user_id, provider, api_key, api_url, model, \
         search_enabled, monitor_enabled, auto_retry_enabled, max_correction_rounds, \
         created_at, updated_at) \
         VALUES ('w9a-ai-server-row', NULL, 'ollama', NULL, ?, ?, 1, 1, 0, 3, \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(OLLAMA_URL)
    .bind(OLLAMA_MODEL)
    .execute(pool)
    .await
    .expect("seed server AI row");
}

#[tokio::test]
async fn team_restore_logs_storage_error_and_still_restores_on_a_healthy_read() {
    let scratch = std::env::temp_dir().join(format!("oxo-w9a-ai-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("scratch dir");
    let home = scratch.join("home");
    std::fs::create_dir_all(&home).expect("temporary HOME");
    let config_file = scratch.join("ai_config.json");
    // SAFETY: single test in a dedicated test binary; no other thread reads
    // these variables concurrently. Isolate HOME and the AI config override
    // from the operator's real files, and clear every env provider signal so
    // the DB tier is the only candidate during restore.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var(oxo_flow_ai::provider::AI_CONFIG_OVERRIDE_ENV, &config_file);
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
            "OLLAMA_MODEL",
        ] {
            std::env::remove_var(name);
        }
    }

    // Dedicated fault backend (no `ensure_db`: the wrapper installs the
    // global backend itself, so callers cannot bypass it).
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();
    seed_server_row(pool).await;

    // Team mode: reads ONLY the server row.
    let _app = server::build_router("team");
    assert_eq!(server::running_mode(), "team");

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    // --- Scenario A: the server-row read fails ---------------------------
    handle.fail_get_ai_provider_config(FailMode::Always);
    oxo_flow_ai::AI
        .disable()
        .expect("reset the runtime registry");
    oxo_flow_web::domains::ai::handlers::restore_ai_config_from_db().await;

    let config = oxo_flow_web::ai_provider::AiProviderRegistry::global().get_config();
    assert!(
        !config.is_configured,
        "a failed restore leaves the runtime unconfigured: {config:?}"
    );
    assert_eq!(
        handle.get_ai_provider_config_calls(),
        1,
        "team restore reads only the server row"
    );
    let logged = captured.text();
    assert!(
        logged.contains("AI config restore: failed to read server provider row"),
        "the storage read failure must be logged as a warning: {logged}"
    );
    assert!(
        logged.contains(FAULT_MESSAGE),
        "the warning must carry the storage error string: {logged}"
    );
    assert!(
        !logged.contains(OLLAMA_URL) && !logged.contains(OLLAMA_MODEL),
        "the restore warning must never log row values (url/model): {logged}"
    );

    // --- Scenario B: healthy read restores the saved provider ------------
    handle.clear_all();
    oxo_flow_ai::AI
        .disable()
        .expect("reset the runtime registry");
    oxo_flow_web::domains::ai::handlers::restore_ai_config_from_db().await;

    let restored = oxo_flow_web::ai_provider::AiProviderRegistry::global().get_config();
    assert!(
        restored.is_configured,
        "healthy restore must configure the runtime: {restored:?}"
    );
    assert_eq!(restored.provider, "ollama", "{restored:?}");
    assert_eq!(
        restored.model.as_deref(),
        Some(OLLAMA_MODEL),
        "{restored:?}"
    );
    assert_eq!(
        restored.api_url.as_deref(),
        Some(OLLAMA_URL),
        "{restored:?}"
    );
    assert_eq!(
        handle.get_ai_provider_config_calls(),
        1,
        "team restore reads only the server row on the healthy path too"
    );

    let _ = std::fs::remove_dir_all(&scratch);
}
