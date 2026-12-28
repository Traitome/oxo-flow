// RB-09 (#1133): unsafe code is denied by default. A small, audited set of
// scoped `#[allow(unsafe_code)]` sites exists only for Linux kernel bindings
// with no safe API: RLIMIT installation through `Command::pre_exec`
// (executor.rs); Landlock ABI probing, ruleset construction, the post-fork
// restriction hook, and its test-only raw fork/waitpid/rlimit/exit_group
// helpers (sandbox.rs); and cgroup/uid composition — cgroup setup, uid
// leasing, and the `pre_exec` migration (cgroup_uid.rs). Each site carries
// its own `#[allow(unsafe_code)]` plus a SAFETY comment; any new unsafe block
// anywhere else fails the build. This list names categories, not a fixed
// count — add a category here when a new binding family lands.
#![deny(unsafe_code)]
//! oxo-flow-web — Web interface for the oxo-flow pipeline engine.
//!
//! Provides a REST API and web UI for building, running, and monitoring
//! bioinformatics workflows.  Includes session-based authentication,
//! role-based access control, and dual-license verification via
//! [`oxo_license`].

pub mod ai_provider;
pub mod audit;
pub mod cgroup_uid;
pub mod config;
pub mod db;
pub mod domains;
pub mod executor;
pub mod extract;
pub mod hpc;
pub mod infra;
pub mod openapi;
pub mod openapi_docs;
pub mod process_control;
pub mod rate_limit;
pub mod sandbox;
pub mod server;
pub mod sse;
pub mod sys;
pub mod userns;
pub mod workspace;

use serde::{Deserialize, Serialize};
use std::net::ToSocketAddrs;

// ---------------------------------------------------------------------------
// License configuration (oxo-dual-licenser integration)
// ---------------------------------------------------------------------------

/// Static license configuration for oxo-flow-web.
///
/// Uses the same Ed25519 public key as other Traitome products.  The license
/// file is discovered via (in order):
///   1. `OXO_FLOW_LICENSE` env var
///   2. Platform config directory (`io.traitome.oxo-flow/license.oxo.json`)
///   3. Legacy `~/.config/oxo-flow/license.oxo.json`
///   4. Embedded academic license (fallback)
pub static OXO_FLOW_CONFIG: oxo_license::LicenseConfig = oxo_license::LicenseConfig {
    schema_version: "oxo-flow-license-v1",
    public_key_base64: "SOTbyPWS8fSF+XS9dqEg9cFyag0wPO/YMA5LhI4PXw4=",
    license_env_var: "OXO_FLOW_LICENSE",
    app_qualifier: "io",
    app_org: "traitome",
    app_name: "oxo-flow",
    license_filename: "license.oxo.json",
};

/// Embedded academic license for default non-commercial use.
const EMBEDDED_ACADEMIC_LICENSE: &str = r#"{
  "schema": "oxo-flow-license-v1",
  "license_id": "6548e181-e352-402a-ab72-4da51f49e7b5",
  "issued_to_org": "Public Academic Test License (any academic user)",
  "license_type": "academic",
  "scope": "org",
  "perpetual": true,
  "issued_at": "2026-03-12",
  "signature": "duKJcISYPdyZkw1PbyVil5zTjvLhAYsmbzRpH0n6eRYJET90p1b0rYiHO0cJ7IGR6NLEJWqkY1wBXUkfvUvECw=="
}"#;

// ---------------------------------------------------------------------------
// Embedded frontend
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Rate limiting
// ---------------------------------------------------------------------------

/// License status response.
#[derive(Serialize, Deserialize)]
pub struct LicenseStatus {
    pub valid: bool,
    pub license_type: Option<String>,
    pub issued_to: Option<String>,
    pub schema: Option<String>,
    pub message: String,
}

pub fn check_license() -> LicenseStatus {
    // 1. Try external license file first (commercial or custom)
    match oxo_license::load_and_verify(None, &OXO_FLOW_CONFIG) {
        Ok(license) => {
            return LicenseStatus {
                valid: true,
                license_type: Some(license.payload.license_type.clone()),
                issued_to: Some(license.payload.issued_to_org.clone()),
                schema: Some(license.payload.schema.clone()),
                message: format!("License verified: {}", license.payload.license_type),
            };
        }
        Err(_) => {
            // 2. Fallback: try embedded academic license
        }
    }

    // 2. Fallback: embedded academic license (trusted, not signature-verified)
    match serde_json::from_str::<oxo_license::LicenseFile>(EMBEDDED_ACADEMIC_LICENSE) {
        Ok(embedded) => LicenseStatus {
            valid: true,
            license_type: Some(embedded.payload.license_type.clone()),
            issued_to: Some(embedded.payload.issued_to_org.clone()),
            schema: Some(embedded.payload.schema.clone()),
            message: "Academic license active - free for non-commercial use. Commercial use requires a paid license file.".to_string(),
        },
        Err(e) => LicenseStatus {
            valid: false,
            license_type: None,
            issued_to: None,
            schema: None,
            message: format!("License system error: {e}"),
        },
    }
}

use std::sync::OnceLock;

/// Broadcast a system-wide SSE event (user = null) on the active SSE channel.
pub fn broadcast_event(event_type: &str, data: &serde_json::Value) {
    crate::sse::broadcast_event(event_type, data);
}

/// Broadcast an SSE event scoped to one user's run (issue #82 P0-5) on the
/// active SSE channel.
pub fn broadcast_event_for(event_type: &str, data: &serde_json::Value, user: Option<&str>) {
    crate::sse::broadcast_event_for(event_type, data, user);
}

/// Broadcast an SSE event that is always scoped to an owning user (#1797).
pub fn broadcast_user_event(event_type: &str, data: &serde_json::Value, user: &str) {
    crate::sse::broadcast_user_event(event_type, data, user);
}

/// The host a server should actually bind, given the requested mode and
/// host. Single source of truth for both entry points (`oxo-flow serve`
/// and the standalone web binary):
///
/// - **Personal mode has no sign-in** — a non-loopback bind would expose
///   unauthenticated management endpoints to the network, so the bind is
///   forced to `127.0.0.1` with a loud warning.
/// - **`OXO_FLOW_DEV_MODE=1`** accepts `password == username` logins for
///   any user — team/hpc modes refuse a non-loopback bind; personal mode is
///   already forced to loopback by the branch above.
pub fn effective_bind_host(mode: &str, host: &str) -> anyhow::Result<String> {
    let dev_mode = std::env::var("OXO_FLOW_DEV_MODE").as_deref() == Ok("1");
    effective_bind_host_with(mode, host, dev_mode)
}

/// Pure core of [`effective_bind_host`] — `dev_mode` is passed in so tests
/// need no environment mutation.
fn effective_bind_host_with(mode: &str, host: &str, dev_mode: bool) -> anyhow::Result<String> {
    fn is_loopback_host(host: &str) -> bool {
        matches!(host, "127.0.0.1" | "::1" | "localhost")
    }
    if mode == "personal" {
        if is_loopback_host(host) {
            return Ok(host.to_string());
        }
        tracing::warn!(
            "personal mode requires sign-in credentials that are not \
             enforced, forcing loopback bind instead of '{host}'"
        );
        return Ok("127.0.0.1".to_string());
    }
    if dev_mode && !is_loopback_host(host) {
        anyhow::bail!(
            "OXO_FLOW_DEV_MODE=1 accepts password==username logins for \
             any user and is only safe on a loopback bind; refusing to \
             start on '{host}'. Unset OXO_FLOW_DEV_MODE or bind to 127.0.0.1."
        );
    }
    Ok(host.to_string())
}

/// Whether at least one sign-in credential is configured.
///
/// Single source of truth for the startup warning below: the standalone
/// `oxo-flow-web` binary and `oxo-flow serve` must agree on what "no
/// credentials" means. `OXO_FLOW_DEV_MODE=1` deliberately does not count —
/// it bypasses the password check instead of configuring one, and is refused
/// on a network bind.
pub fn sign_in_credentials_configured() -> bool {
    sign_in_credentials_configured_from(
        std::env::var("OXO_FLOW_ADMIN_PASSWORD").ok().as_deref(),
        std::env::var("OXO_FLOW_USER_PASSWORD").ok().as_deref(),
        std::env::var("OXO_FLOW_VIEWER_PASSWORD").ok().as_deref(),
    )
}

/// Pure core of [`sign_in_credentials_configured`] — values are passed in so
/// tests need no environment mutation.
fn sign_in_credentials_configured_from(
    admin: Option<&str>,
    user: Option<&str>,
    viewer: Option<&str>,
) -> bool {
    admin.is_some() || user.is_some() || viewer.is_some()
}

/// Warn loudly at startup when no sign-in credentials are configured.
///
/// Without one of the three env-var passwords the server still starts, but
/// every login is rejected (team/hpc modes) — an opaque 401 wall unless the
/// operator is told why. Shared by both serving entry points (issue #79
/// P1-06 originally emitted it only in the standalone binary, leaving the
/// documented `oxo-flow serve` path silent).
pub fn warn_if_no_sign_in_credentials() {
    if sign_in_credentials_configured() {
        return;
    }
    tracing::warn!(
        "No sign-in credentials configured (OXO_FLOW_ADMIN_PASSWORD / \
         OXO_FLOW_USER_PASSWORD / OXO_FLOW_VIEWER_PASSWORD). Every login \
         will be rejected until one is set; personal mode does not \
         require sign-in for daily use."
    );
}

/// Resolve the effective host into a concrete [`std::net::SocketAddr`].
///
/// `oxo-flow serve` binds `TcpListener::bind(format!("{host}:{port}"))`,
/// which accepts hostnames ("localhost") as-is; the standalone binary
/// instead needs a `SocketAddr`, and a bare `IpAddr` parse rejects the
/// "localhost" that `effective_bind_host` deliberately passes through
/// (issue #573). IPs parse directly; anything else resolves via
/// `ToSocketAddrs`, preferring IPv4 so the bind stays deterministic —
/// Linux resolves "localhost" to `::1` first, which silently locks out
/// IPv4 clients (and the IPv4-based integration checks); unresolvable
/// hosts fail with an actionable message.
pub fn resolve_bind_addr(host: &str, port: u16) -> anyhow::Result<std::net::SocketAddr> {
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return Ok(std::net::SocketAddr::new(ip, port));
    }
    let mut addrs = (host, port).to_socket_addrs().map_err(|e| {
        anyhow::anyhow!(
            "failed to resolve bind host {host:?}: {e} — use an IP address \
             such as 127.0.0.1 or 0.0.0.0, or a hostname resolvable on this \
             machine"
        )
    })?;
    let pick = addrs.find(|addr| addr.is_ipv4()).or_else(|| addrs.next());
    pick.ok_or_else(|| {
        anyhow::anyhow!(
            "bind host {host:?} resolved to no addresses — \
             use an IP address such as 127.0.0.1 or 0.0.0.0"
        )
    })
}

/// Capability matrix advertised at startup when `DATABASE_URL` selects
/// PostgreSQL.
///
/// It must describe what this build actually serves: every web domain
/// handler routes through `StorageBackend`, so the same surfaces are
/// available on SQLite and PostgreSQL; only the `/api/runs*` domain gates on
/// an initialized backend (either kind passes).
pub const PG_CAPABILITY_MATRIX: &str = "PostgreSQL deployment capability matrix:\n  \
     available: /api/health · /api/license · /api/openapi.json · SPA assets; \
     storage-backed users, login sessions, API keys, OAuth CSRF state, credential cascades, \
     pipelines, revisions, templates, shares, run records, cluster inventory and mutations, \
     chat sessions and messages, audit logging, webhook configuration, and AI provider configuration\n  \
     unavailable: none (all web domain handlers decoupled through unified StorageBackend)\n  \
     gated 503 RUNS_REQUIRE_STORAGE_BACKEND: every /api/runs* endpoint when NO backend is initialized \
     (record metadata and execution are storage-backed on either backend)";

/// Whether a database URL selects the PostgreSQL backend.
pub fn is_postgres_url(url: &str) -> bool {
    url.starts_with("postgres://") || url.starts_with("postgresql://")
}

/// Initialize the database layer from `DATABASE_URL` — shared startup step
/// for every serving entry point (standalone binary, `oxo-flow serve`,
/// desktop shell).
///
/// A `postgres://`/`postgresql://` URL selects the PostgreSQL backend on
/// builds with the `postgres` feature (issue #207's capability matrix is
/// logged so operators see the served/gated split before the first 503);
/// anything else is treated as a SQLite URL, defaulting to
/// `sqlite://oxo-flow.db` in the working directory.
pub async fn init_database() -> anyhow::Result<()> {
    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://oxo-flow.db".to_string());

    if is_postgres_url(&database_url) {
        #[cfg(feature = "postgres")]
        {
            tracing::info!("Initializing PostgreSQL backend");
            if let Err(e) = crate::infra::db::postgres::init_pool(&database_url).await {
                anyhow::bail!("PostgreSQL init failed: {e}");
            }
            tracing::warn!("{}", PG_CAPABILITY_MATRIX);
        }
        #[cfg(not(feature = "postgres"))]
        {
            let _ = database_url;
            tracing::error!(
                "DATABASE_URL is a PostgreSQL URL but the 'postgres' feature is not enabled. \
                 Rebuild with: cargo build --features postgres"
            );
            anyhow::bail!("PostgreSQL support not compiled in — rebuild with --features postgres");
        }
    } else {
        // One schema, one pool: init_db delegates to the canonical sqlite
        // backend and layers the web-boot template seed on top of it.
        crate::db::init_db(&database_url).await?;
        crate::db::recover_orphaned_runs().await?;
    }

    // RB-09 (#1133): release durable quota reservations whose run row is
    // terminal or gone. A crash between admission and the run-row insert (or
    // between a terminal write and its release) would otherwise pin the
    // user's counters across restarts. Runs that `recover_orphaned_runs`
    // just finalized release themselves; this sweep is the backstop.
    if let Some(backend) = crate::infra::db::global_backend() {
        match crate::infra::quota::reconcile_stale(backend.as_ref()).await {
            Ok(0) => {}
            Ok(n) => tracing::info!("Released {n} stale quota reservation(s) at startup"),
            Err(e) => tracing::warn!("Quota reservation reconciliation failed: {e}"),
        }
    }
    Ok(())
}

/// Initialize the AI provider stack — shared startup step.
///
/// Tier order: at-rest-encryption notice → environment registry init →
/// platform config file `[ai]` defaults → DB-persisted settings (highest
/// durable tier; secrets in the file stay in env vars referenced by
/// `api_key_env`, never inline). An explicit `OXO_FLOW_AI_PROVIDER` wins over
/// both persisted tiers. Issue #569: this sequence was previously
/// standalone-binary-only, so `oxo-flow serve` and the desktop shell lost
/// saved provider keys on every restart.
///
/// The platform tier is applied BEFORE the DB restore: the DB has no
/// temperature column and reconfigures with `temperature: None`, which
/// preserves the already-active platform/runtime temperature (issue #1702),
/// while the DB row still outranks the file for provider, endpoint, model,
/// and credential. Auto-detected shell credentials are not an explicit env
/// selection, so they no longer prevent the platform provider/model/temperature
/// from applying (the bug fixed here); an explicit `OXO_FLOW_AI_PROVIDER`
/// still wins over both persisted tiers.
///
/// The platform tier owns the sampling temperature: removing `[ai]` (or its
/// `temperature` key) resets the runtime and persisted temperature to the
/// provider default instead of resurrecting the previous value (issue #1702
/// review).
///
/// `OXO_FLOW_AI_PROVIDER=disabled` is pinned before any persisted tier
/// runs: the DB and platform-config tiers may reconfigure credentials for
/// every other value, but they must not resurrect a disabled registry.
pub async fn init_ai_provider(platform_config: Option<&crate::config::WebConfig>) {
    // Snapshot the operator's explicit off switch BEFORE any config tier
    // runs — see the doc comment above.
    let pinned_disabled = oxo_flow_ai::provider::provider_pinned_disabled();
    crate::ai_provider::AiProviderRegistry::global().init_from_env();
    // Issue #205: at-rest encryption is opt-in. The shared notice lives in
    // infra::crypto so every entry point emits the same warning.
    crate::infra::crypto::warn_if_plaintext_key();
    if !pinned_disabled {
        // Platform file defaults apply first so a higher DB tier can override
        // provider/endpoint/model while preserving the platform temperature.
        apply_platform_ai_config_tier(platform_config);
        // Restore the DB-persisted tier (settings UI) when env did not
        // configure a provider — otherwise a saved key would be lost on
        // restart.
        crate::domains::ai::handlers::restore_ai_config_from_db().await;
    }
    tracing::info!(
        "AI provider: {}",
        crate::ai_provider::AiProviderRegistry::global()
            .get_config()
            .provider
    );
}

/// Apply the platform config file's `[ai]` defaults as a runtime tier.
///
/// Skipped when `OXO_FLOW_AI_PROVIDER` explicitly names a provider (or the
/// pinned `disabled`, already guarded by the caller). Blank values follow
/// the "empty means unset" contract (issue #1700): a whitespace-only
/// `api_key_env` name is ignored, an unset/blank env value supplies no key,
/// and blank `api_url`/`model` fields become `None`.
///
/// - `[ai] provider` set: that provider is configured with the file's
///   endpoint, model, credential env, and authoritative temperature.
/// - `[ai]` present without `provider`: the file's `api_key_env`, `api_url`,
///   `model`, and authoritative temperature are applied on top of whichever
///   provider the environment, saved-config, or auto-detection tiers
///   selected (nothing is built when none is active).
/// - no `[ai]` section at all: the previously applied platform temperature
///   is cleared so resolution returns to the provider default.
fn apply_platform_ai_config_tier(platform_config: Option<&crate::config::WebConfig>) {
    if oxo_flow_ai::provider::explicit_env_provider().is_some() {
        return;
    }
    let registry = crate::ai_provider::AiProviderRegistry::global();
    let Some(ai) = platform_config.and_then(|cfg| cfg.ai.as_ref()) else {
        if let Err(e) = registry.clear_temperature() {
            tracing::warn!("AI config file tier temperature reset rejected: {e}");
        } else {
            // The temperature reset reconfigured sampling: cached translate
            // results were sampled under the old value (issue #1783).
            crate::ai_provider::invalidate_provider_cache();
        }
        return;
    };
    let api_key = ai
        .api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .and_then(|key_env| std::env::var(key_env).ok())
        .and_then(|value| {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        });
    let trimmed_optional = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(String::from)
    };
    let api_url = trimmed_optional(&ai.api_url);
    let model = trimmed_optional(&ai.model);
    let provider = ai
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|provider| !provider.is_empty());
    let applied = match provider {
        Some(provider) => registry
            .reconfigure_authoritative(provider, api_key, api_url, model, ai.temperature)
            .map(|()| true),
        None => registry.override_active_provider(api_key, api_url, model, ai.temperature),
    };
    match applied {
        Ok(false) => tracing::info!(
            "AI config file tier has no provider and no provider is active — [ai] endpoint/model/temperature overrides were not applied"
        ),
        Ok(true) => {
            // The platform tier reconfigured the shared runtime: cached
            // translate results reflect the previous provider (issue #1783).
            crate::ai_provider::invalidate_provider_cache();
        }
        Err(e) => tracing::warn!("AI config file tier rejected: {e}"),
    }
}

pub async fn start_server_with_mode(
    mode: &str,
    host: &str,
    port: u16,
    base_path: &str,
) -> anyhow::Result<()> {
    // Auth-boundary enforcement (shared with the standalone binary).
    let host = effective_bind_host(mode, host)?;
    // Credential visibility (issue #79 P1-06): one shared check so the
    // documented `oxo-flow serve` entry point cannot be silent while the
    // standalone binary warns (report finding T-F1).
    warn_if_no_sign_in_credentials();
    crate::init_database().await?;

    // Cluster definitions from the platform config file are imported by both
    // serving entry points (this one and the standalone web binary), each
    // calling the same idempotent import — existing DB rows win.
    let platform_config = crate::config::load();
    if let Some(cfg) = &platform_config {
        crate::domains::clusters::handlers::import_from_config(&cfg.clusters).await;
    }

    // Initialize structured logging
    let log_dir = std::path::PathBuf::from("logs");
    if let Err(e) = crate::domains::observability::logging::init_logging(&log_dir) {
        tracing::warn!("Failed to initialize structured logging: {e}");
    }

    // Initialize AI provider (env → platform config file → DB tiers; shared
    // with the standalone binary via the hoisted helper — issue #569).
    crate::init_ai_provider(platform_config.as_ref()).await;

    // Normalize defensively: axum's nest() panics on a mount path without a
    // leading slash, so whatever the caller passed must become "/x" or "".
    let normalized = crate::server::normalize_base_path(base_path);
    crate::server::set_base_path(&normalized);
    let app = crate::server::build_router(mode);
    // See main.rs: the shared mount helper routes the trailing-slash mount
    // root (nest leaves it unrouted) with the same security headers as the
    // nested app (issue #957).
    let app = crate::server::mount_with_base_path(app, &normalized);

    let addr = format!("{host}:{port}");
    tracing::info!("Starting oxo-flow web server in {mode} mode on {addr}");

    // Background maintenance every serving entry point needs (idempotent).
    start_background_tasks();

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    // Share URLs report the real bound port (issue #82 P0-6): with port 0
    // or an already-taken port the requested number is not what we got.
    let bound = listener.local_addr()?.port();
    crate::server::set_bound_port(bound);
    // The connect-info service feeds the rate limiter's peer-address key;
    // without it the limiter can only fall back to one shared bucket.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    Ok(())
}

/// Start the background maintenance tasks every serving entry point needs.
///
/// Idempotent — a second call is a no-op — so both `oxo-flow serve` (this
/// library) and the standalone `oxo-flow-web` binary can call it without
/// double-spawning. The daily quota reset is the load-bearing one for the
/// no-backend fallback: without it `runs_today` only ever grows and every
/// `POST /api/runs` answers 429 until the process restarts. Durable quota
/// rows (RB-09 / #1133) do not depend on this loop — their rolling 24 h
/// window is normalized at admission and read time.
pub fn start_background_tasks() {
    if BACKGROUND_TASKS_STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    // One-time engine-binary version probe (issue #579): log the
    // (server, engine) pair and warn on drift before the first run spawns.
    executor::init_engine_version_probe();
    spawn_daily_quota_reset();
    spawn_session_cleanup();
    // Owner leases (issue #1402): renew the heartbeats of this process's
    // live runs, and finalize runs whose owning process died without
    // attributing them (the kill -9 ghost row).
    crate::infra::run_lease::spawn_background_tasks();
}

static BACKGROUND_TASKS_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether [`start_background_tasks`] has run in this process (test seam).
#[cfg(test)]
fn background_tasks_started() -> bool {
    BACKGROUND_TASKS_STARTED.load(std::sync::atomic::Ordering::SeqCst)
}

/// Reset the daily run quota once per UTC day (at minute 1, so DST and
/// scheduler races on the hour mark don't skip or double-fire it).
fn spawn_daily_quota_reset() {
    tokio::spawn(async {
        loop {
            let now = chrono::Utc::now();
            let next = (now + chrono::Duration::days(1))
                .date_naive()
                .and_hms_opt(0, 1, 0)
                .expect("00:01:00 is a valid time")
                .and_utc();
            let wait = (next - now)
                .to_std()
                .unwrap_or(std::time::Duration::from_secs(60));
            tokio::time::sleep(wait).await;
            crate::infra::quota::global_quota_tracker().reset_daily();
        }
    });
}

/// Prune expired `sessions` rows and stale `oauth_states` rows once per
/// UTC day. The cleaner existed but had no production caller, so both
/// tables grew without bound on long-lived team servers (audit #664).
/// SQLite-backed like the auth middleware itself; a PostgreSQL deployment
/// runs the same pruning as a follow-up through the backend trait.
fn spawn_session_cleanup() {
    tokio::spawn(async {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(24 * 60 * 60)).await;
            let Some(backend) = crate::infra::db::global_backend() else {
                continue;
            };
            let cutoff = (chrono::Utc::now() - chrono::Duration::hours(24)).to_rfc3339();
            match backend.cleanup_expired_sessions().await {
                Ok(n) if n > 0 => {
                    tracing::info!("session cleanup: pruned {n} expired rows");
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("session cleanup failed: {e}"),
            }
            if let Err(e) = backend.cleanup_stale_oauth_states(&cutoff).await {
                tracing::warn!("oauth state cleanup failed: {e}");
            }
        }
    });
}

/// Process-global shutdown broadcast: fired once when [`shutdown_signal`]
/// resolves (SIGTERM/Ctrl+C), before the axum graceful drain begins.
///
/// Endpoints holding a connection open indefinitely — the `/api/events`
/// SSE stream — must end on shutdown, otherwise `.with_graceful_shutdown`
/// waits for them forever and the process only dies when the supervisor
/// SIGKILLs it after its grace period (issue #572).
static SHUTDOWN_TX: OnceLock<tokio::sync::watch::Sender<bool>> = OnceLock::new();

/// Subscribe to the process shutdown signal.
pub fn shutdown_rx() -> tokio::sync::watch::Receiver<bool> {
    SHUTDOWN_TX
        .get_or_init(|| tokio::sync::watch::channel(false).0)
        .subscribe()
}

fn fire_shutdown() {
    // `send` only fails with no receivers — nothing to notify then.
    let _ = SHUTDOWN_TX
        .get_or_init(|| tokio::sync::watch::channel(false).0)
        .send(true);
}

/// Wait for a shutdown signal (Ctrl+C or SIGTERM on Unix).
pub async fn shutdown_signal() {
    let ctrl_c = async {
        match tokio::signal::ctrl_c().await {
            Ok(()) => {}
            Err(e) => {
                tracing::error!("Failed to listen for Ctrl+C shutdown signal: {e}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                let _ = signal.recv().await;
            }
            Err(e) => {
                tracing::error!("Failed to install SIGTERM shutdown handler: {e}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {
            tracing::info!("Received Ctrl+C, shutting down gracefully...");
        },
        () = terminate => {
            tracing::info!("Received SIGTERM, shutting down gracefully...");
        },
    }
    // Release long-lived connections before the drain starts, so
    // `.with_graceful_shutdown` can actually finish (#572).
    fire_shutdown();
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------
#[cfg(test)]
mod effective_bind_host_tests {
    use super::*;

    /// The PG capability log is the operator-facing contract; it must
    /// distinguish migrated storage surfaces from the backend-agnostic runs
    /// gate.
    #[test]
    fn pg_capability_matrix_is_truthful_about_storage_migration() {
        let line = |prefix: &str| {
            PG_CAPABILITY_MATRIX
                .lines()
                .find(|l| l.trim_start().starts_with(prefix))
                .unwrap_or_else(|| panic!("matrix lacks a '{prefix}' line: {PG_CAPABILITY_MATRIX}"))
        };

        let available = line("available:");
        assert!(
            available.contains("login sessions")
                && available.contains("API keys")
                && available.contains("OAuth CSRF state")
                && available.contains("credential cascades")
                && available.contains("AI provider")
                && available.contains("chat sessions")
                && available.contains("audit logging")
                && available.contains("webhook configuration")
                && available.contains("cluster inventory"),
            "storage-backed auth, API keys, OAuth, AI, chat, audit, webhook, and cluster surfaces must be advertised: {available}"
        );
        let unavailable = line("unavailable");
        assert!(
            unavailable.contains("none"),
            "storage-backed full domain parity must be reflected: {unavailable}"
        );
        assert!(
            PG_CAPABILITY_MATRIX.contains("RUNS_REQUIRE_STORAGE_BACKEND"),
            "the runs gate must stay in the matrix"
        );
    }

    /// Both serving entry points call `start_background_tasks`; a second
    /// call must not double-spawn the quota-reset, session-cleanup, or
    /// run-lease loops.
    #[tokio::test]
    async fn background_tasks_start_exactly_once() {
        assert!(!background_tasks_started());
        start_background_tasks();
        assert!(background_tasks_started());
        start_background_tasks();
        assert!(background_tasks_started());
    }

    #[cfg(unix)]
    #[test]
    fn unix_terminate_shutdown_kind_is_sigterm() {
        let kind = tokio::signal::unix::SignalKind::terminate();
        assert_eq!(kind.as_raw_value(), nix::libc::SIGTERM);
    }

    #[test]
    fn personal_mode_forces_loopback_for_non_loopback_hosts() {
        assert_eq!(
            effective_bind_host_with("personal", "0.0.0.0", false).unwrap(),
            "127.0.0.1"
        );
        assert_eq!(
            effective_bind_host_with("personal", "192.168.1.5", false).unwrap(),
            "127.0.0.1"
        );
        // Loopback hosts pass through untouched.
        assert_eq!(
            effective_bind_host_with("personal", "127.0.0.1", false).unwrap(),
            "127.0.0.1"
        );
        assert_eq!(
            effective_bind_host_with("personal", "localhost", false).unwrap(),
            "localhost"
        );
    }

    #[test]
    fn team_mode_binds_any_host_and_dev_mode_refuses_non_loopback() {
        assert_eq!(
            effective_bind_host_with("team", "0.0.0.0", false).unwrap(),
            "0.0.0.0"
        );
        assert!(effective_bind_host_with("team", "0.0.0.0", true).is_err());
        assert!(effective_bind_host_with("team", "127.0.0.1", true).is_ok());
    }

    /// Report finding T-F1: both serving entry points now call the same
    /// predicate. Any single configured password is enough; a set-but-empty
    /// variable still counts because the login comparison accepts it.
    #[test]
    fn sign_in_credential_predicate_accepts_any_configured_password() {
        assert!(!sign_in_credentials_configured_from(None, None, None));
        assert!(sign_in_credentials_configured_from(Some("a"), None, None));
        assert!(sign_in_credentials_configured_from(None, Some("u"), None));
        assert!(sign_in_credentials_configured_from(None, None, Some("v")));
        assert!(sign_in_credentials_configured_from(Some(""), None, None));
    }

    /// Both prefixes accepted by the postgres gate; anything else —
    /// including URLs that merely mention postgres — stays SQLite.
    /// Bare `"postgres://"` matches the prefix and routes to PG, same as
    /// the standalone binary's gate this helper mirrors.
    #[test]
    fn postgres_url_detection_matches_standalone_gate() {
        assert!(is_postgres_url("postgres://u:p@db:5432/oxo"));
        assert!(is_postgres_url("postgresql://u:p@db:5432/oxo"));
        assert!(is_postgres_url("postgres://"));
        assert!(!is_postgres_url("sqlite://oxo-flow.db"));
        assert!(!is_postgres_url("sqlite::memory:"));
        // A SQLite file named like postgres must not be misrouted.
        assert!(!is_postgres_url("sqlite:postgres://weird.db"));
    }

    /// `resolve_bind_addr` must accept what `effective_bind_host` passes
    /// through: IPs parse directly, and "localhost" — deliberately not
    /// rewritten — resolves via `ToSocketAddrs` with IPv4 preferred, so
    /// the loopback bind is deterministic even where Linux resolves
    /// "localhost" to `::1` first (issue #573, parity with `oxo-flow serve`).
    #[test]
    fn resolve_bind_addr_accepts_ips_and_localhost() {
        assert_eq!(
            resolve_bind_addr("127.0.0.1", 8080).unwrap(),
            std::net::SocketAddr::from(([127, 0, 0, 1], 8080))
        );
        assert_eq!(
            resolve_bind_addr("0.0.0.0", 3000).unwrap(),
            std::net::SocketAddr::from(([0, 0, 0, 0], 3000))
        );
        assert_eq!(
            resolve_bind_addr("::1", 8080).unwrap(),
            std::net::SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], 8080))
        );
        // The regression: "localhost" must resolve, not fail an IP parse,
        // and prefer the IPv4 loopback over a `::1` first-hit.
        assert_eq!(
            resolve_bind_addr("localhost", 8080).unwrap(),
            std::net::SocketAddr::from(([127, 0, 0, 1], 8080))
        );
    }

    /// Unresolvable hosts fail with the actionable message the issue
    /// asks for, not a bare parse error. An empty host is rejected by
    /// getaddrinfo itself, so the assertion holds on machines whose DNS
    /// wildcard-resolves bogus names (fake-ip VPN tunnels).
    #[test]
    fn resolve_bind_addr_names_unresolvable_hosts_actionably() {
        let err = resolve_bind_addr("", 8080).expect_err("empty host must fail");
        let msg = err.to_string();
        assert!(msg.contains("resolve"), "message should say why: {msg}");
        assert!(
            msg.contains("127.0.0.1") && msg.contains("0.0.0.0"),
            "message must point at usable alternatives: {msg}"
        );
    }
}
