//! Pure observability domain logic — zero HTTP dependency.
//!
//! Each function takes plain Rust types and returns `Result<T, String>`.
//! Suitable for reuse from handlers, CLI commands, or tests without
//! coupling to axum or any web framework.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::domains::observability::types::*;

/// Upper bound on the `/api/health` database probe.
///
/// The probe must answer a load balancer before its own health timeout, even
/// when the database is unreachable: a live partition measured 2026-11-26 on
/// `tx-ubuntu` showed `/api/health` taking 30 s (the sqlx pool acquire
/// timeout) before reporting `degraded` (issue #1402). This bound keeps the
/// structured `degraded` body but reports it in seconds, not tens of
/// seconds. It is deliberately shorter than [`crate::infra::db::DB_ACQUIRE_TIMEOUT`]
/// so a hung pool is reported as degraded by the health endpoint even while
/// ordinary queries are still waiting for a connection.
pub const HEALTH_DB_PROBE_TIMEOUT: Duration = Duration::from_secs(4);

/// Run one database health probe under `timeout`.
///
/// Returns `false` on a probe error or a timeout, logging the reason so an
/// operator can tell a slow database from an unreachable one; the caller
/// turns `false` into the documented HTTP 200 `status: "degraded"` body.
/// A timeout is bounded to `timeout` wall-clock: the probe future is dropped
/// and its pool connection returns to the pool through sqlx's drop handling.
pub async fn probe_database<F, E>(probe: F, timeout: Duration) -> bool
where
    F: std::future::Future<Output = Result<bool, E>>,
    E: std::fmt::Display,
{
    match tokio::time::timeout(timeout, probe).await {
        Ok(Ok(healthy)) => healthy,
        Ok(Err(error)) => {
            tracing::warn!("health: database probe failed: {error}");
            false
        }
        Err(_) => {
            tracing::warn!("health: database probe exceeded {timeout:?} — reporting degraded");
            false
        }
    }
}

/// Process start time, initialized on the first observability call so the
/// uptime reported by `/api/health` and `/api/system` is meaningful even if
/// the server startup path does not explicitly seed it.
static START_TIME: OnceLock<Instant> = OnceLock::new();

pub fn uptime_secs() -> u64 {
    START_TIME.get_or_init(Instant::now).elapsed().as_secs()
}

/// Completed HTTP requests handled by the traced application router since
/// process start. `/api/metrics` used to report the total RUN count under
/// `total_requests` (audit F8d); a real counter matches the documented
/// field, and the run count stays available through the runs endpoints. A
/// base-path deployment's outer `GET {base}/` SPA shell route is mounted
/// outside this router and is not counted (documented).
static TOTAL_REQUESTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Count one completed HTTP response. Called by the router middleware.
pub fn note_request() {
    TOTAL_REQUESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Completed HTTP requests handled by the traced application router.
#[must_use]
pub fn total_requests() -> u64 {
    TOTAL_REQUESTS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Build health check response with component status.
pub fn health_check(mode: &str, db_healthy: bool) -> HealthResponse {
    health_check_with(
        mode,
        db_healthy,
        crate::infra::crypto::master_key_configured(),
        scheduler_component(mode),
    )
}

/// Scheduler health for `/api/health`: hpc mode only, from the cached
/// detection probe shared with `/api/hpc` — health must not report
/// `scheduler: null` on a host where `/api/hpc` says a backend is live.
/// `None` when the mode does not manage a scheduler or none is installed.
fn scheduler_component(mode: &str) -> Option<ComponentStatus> {
    if mode != "hpc" {
        return None;
    }
    if crate::hpc::detected_scheduler() == crate::hpc::SchedulerType::None {
        return None;
    }
    Some(ComponentStatus {
        status: "ok".into(),
        latency_ms: None,
    })
}

/// Pure core of [`health_check`] — `encrypted_keys` and `scheduler` are
/// injected so tests need no environment mutation (mirrors
/// `effective_bind_host_with` in lib.rs).
pub fn health_check_with(
    mode: &str,
    db_healthy: bool,
    encrypted_keys: bool,
    scheduler: Option<ComponentStatus>,
) -> HealthResponse {
    build_health(
        mode,
        db_healthy,
        encrypted_keys,
        engine_version_info(),
        scheduler,
    )
}

/// Shared builder — `engine` and `scheduler` are injected so the pure core
/// stays testable without touching the process-global probe caches.
fn build_health(
    mode: &str,
    db_healthy: bool,
    encrypted_keys: bool,
    engine: Option<EngineBinaryInfo>,
    scheduler: Option<ComponentStatus>,
) -> HealthResponse {
    let uptime = uptime_secs();

    HealthResponse {
        status: if db_healthy {
            "ok".into()
        } else {
            "degraded".into()
        },
        version: env!("CARGO_PKG_VERSION").into(),
        mode: mode.into(),
        uptime_secs: uptime,
        components: ComponentHealth {
            database: ComponentStatus {
                status: if db_healthy {
                    "ok".into()
                } else {
                    "error".into()
                },
                latency_ms: None,
            },
            filesystem: ComponentStatus {
                status: "ok".into(),
                latency_ms: None,
            },
            scheduler,
            ai_provider: {
                let config = crate::ai_provider::AiProviderRegistry::global().get_config();
                // Report the state that actually executes: a provider that
                // is not configured is DISABLED, not unknown. The old null
                // could not be told apart from "probe failed" and masked an
                // explicit OXO_FLOW_AI_PROVIDER=disabled pin (that pin now
                // also gates every AI endpoint, so this value and the call
                // behavior agree).
                let status = if config.is_configured {
                    "connected"
                } else {
                    "disabled"
                };
                Some(crate::domains::observability::types::ComponentStatus {
                    status: status.into(),
                    latency_ms: None,
                })
            },
            ai_key_storage: if encrypted_keys {
                "encrypted".into()
            } else {
                "plaintext".into()
            },
            engine,
        },
        resources: {
            let host = crate::sys::get_host_resources();
            let raw_mem = if host.total_memory_mb > 0 {
                ((host.used_memory_mb as f64 / host.total_memory_mb as f64) * 100.0 * 10.0).round()
                    / 10.0
            } else {
                0.0
            };
            let memory_used_pct = if raw_mem.is_finite() {
                raw_mem.clamp(0.0, 100.0)
            } else {
                0.0
            };
            let raw_cpu = ((host.cpu_usage_percent as f64) * 10.0).round() / 10.0;
            let cpu_pct = if raw_cpu.is_finite() {
                raw_cpu.clamp(0.0, 100.0)
            } else {
                0.0
            };
            let disk_used_pct = crate::sys::disk_used_percent(&crate::workspace::base_workspace());
            ResourceInfo {
                cpu_pct,
                memory_used_pct,
                disk_used_pct,
            }
        },
        license: LicenseInfo {
            license_type: "academic".into(),
            valid: true,
            commercial_use: "requires_authorization".into(),
            contact: "w_shixiang@163.com".into(),
            message: "Free for academic use. Commercial use requires authorization.".into(),
        },
    }
}

/// The engine-binary info carried in `/api/health` and `/api/system`
/// (issue #579), from the cached startup probe.
pub fn engine_version_info() -> Option<EngineBinaryInfo> {
    let probe = crate::executor::engine_version_probe()?;
    Some(EngineBinaryInfo {
        version: probe.version.clone(),
        path: probe.binary.clone(),
        version_mismatch: probe.major_minor_mismatch(env!("CARGO_PKG_VERSION")),
    })
}

/// Build system info response.
pub fn system_info() -> SystemInfoResponse {
    SystemInfoResponse {
        version: env!("CARGO_PKG_VERSION").into(),
        rust_version: option_env!("CARGO_PKG_RUST_VERSION")
            .unwrap_or("unknown")
            .into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        pid: std::process::id(),
        uptime_secs: uptime_secs(),
        engine: engine_version_info(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_health_check() {
        let h = health_check("personal", true);
        assert_eq!(h.status, "ok");
        assert_eq!(h.components.database.status, "ok");
        assert_eq!(h.license.license_type, "academic");
    }

    #[test]
    fn test_health_check_degraded() {
        let h = health_check("team", false);
        assert_eq!(h.status, "degraded");
        assert_eq!(h.components.database.status, "error");
    }

    #[test]
    fn request_counter_is_monotonic() {
        // Audit F8d: /api/metrics reports a real request count, not the
        // number of run rows.
        let before = total_requests();
        note_request();
        // Parallel tests may also increment; monotonic is the invariant.
        assert!(total_requests() > before);
    }

    #[test]
    fn test_health_reports_ai_key_storage_flag() {
        // The flag is the only API-visible signal that third-party AI keys
        // are being written to the database unencrypted (issue #205 audit).
        let plaintext = health_check_with("personal", true, false, None);
        assert_eq!(plaintext.components.ai_key_storage, "plaintext");

        let encrypted = health_check_with("personal", true, true, None);
        assert_eq!(encrypted.components.ai_key_storage, "encrypted");
    }

    #[test]
    fn test_system_info() {
        let info = system_info();
        assert!(!info.version.is_empty());
        assert!(!info.os.is_empty());
    }

    #[test]
    fn test_engine_version_info_from_probe_cache() {
        // A probe result injected into the builder surfaces as EngineBinaryInfo
        // with the mismatch flag computed against the server version.
        let engine = EngineBinaryInfo {
            version: "0.18.0".into(),
            path: "/usr/local/bin/oxo-flow".into(),
            version_mismatch: true,
        };
        let h = build_health("personal", true, true, Some(engine.clone()), None);
        assert_eq!(
            h.components.engine.as_ref().expect("engine set").version,
            "0.18.0"
        );

        // system_info always reflects the probe cache; in tests the probe has
        // not run, so it must stay None rather than fabricating a version.
        assert_eq!(system_info().engine, engine_version_info());
        assert_eq!(engine_version_info(), None, "no init in this test binary");
    }

    #[test]
    fn test_build_health_without_engine_probe() {
        let h = build_health("personal", true, true, None, None);
        assert!(h.components.engine.is_none());
        assert_eq!(h.status, "ok");
    }

    #[test]
    fn test_health_reports_detected_scheduler() {
        // Arrange — an injected scheduler component (the real probe is
        // host-dependent and cached per process).
        let scheduler = ComponentStatus {
            status: "ok".into(),
            latency_ms: None,
        };

        // Act
        let h = build_health("hpc", true, true, None, Some(scheduler));

        // Assert — hpc mode no longer reports `scheduler: null` when a
        // backend is live.
        assert_eq!(
            h.components.scheduler.as_ref().map(|s| s.status.as_str()),
            Some("ok")
        );

        // Non-hpc modes and scheduler-less hosts stay None.
        let personal = build_health("personal", true, true, None, None);
        assert!(personal.components.scheduler.is_none());
    }

    #[test]
    fn test_uptime_secs_is_small_for_fresh_process() {
        // The process-relative origin (shared with /api/health and
        // /api/system) must stay far below HOST boot uptime — /api/metrics
        // previously used sysinfo::System::uptime() and reported host boot
        // time (~27 days) for a server up for hours.
        assert!(uptime_secs() < 3600, "test process just started");
    }

    #[tokio::test]
    async fn database_probe_reports_failure_for_error_and_false() {
        assert!(!probe_database(async { Ok::<bool, String>(false) }, Duration::from_secs(1)).await);
        assert!(
            !probe_database(
                async { Err::<bool, String>("connection refused".into()) },
                Duration::from_secs(1)
            )
            .await,
            "a probe error must report degraded, not healthy"
        );
        assert!(probe_database(async { Ok::<bool, String>(true) }, Duration::from_secs(1)).await);
    }

    /// The #1402 defect: a partitioned database held `/api/health` for the
    /// pool's ~30 s acquire timeout. The probe must return `false` within its
    /// own bound instead of waiting for the database to answer. A short
    /// timeout keeps the test instant while still proving the timeout fired.
    #[tokio::test]
    async fn database_probe_times_out_within_its_bound() {
        let slow = async {
            tokio::time::sleep(Duration::from_secs(300)).await;
            Ok::<bool, String>(true)
        };
        let started = Instant::now();
        assert!(
            !probe_database(slow, Duration::from_millis(50)).await,
            "a probe past its bound must report degraded"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the call must not wait for the database timeout"
        );
    }
}
