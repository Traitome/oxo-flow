//! Rate-limiter scope and configuration contract (issue #1887).
//!
//! The per-IP middleware used to sit over the whole router, so the default
//! 100-request budget was spent by the SPA shell, hashed assets and
//! `/favicon.svg` — after ~100 page-resource requests even `/` answered
//! `429 RATE_LIMITED` JSON. Pinned here:
//!
//! - only `/api` paths are counted and throttled; the SPA shell, `/assets/*`,
//!   static files and deep-link fallback stay 200 after the API budget is
//!   exhausted;
//! - API paths keep the existing `429` + `Retry-After` + structured
//!   `RATE_LIMITED` contract, including unknown `/api/...` paths;
//! - `OXO_FLOW_RATE_LIMIT_MAX` / `OXO_FLOW_RATE_LIMIT_WINDOW_SECS` override
//!   the budget (invalid or zero values warn and fall back to the defaults);
//! - `OXO_FLOW_DISABLE_RATE_LIMIT=1` still disables every limiter.
//!
//! Env mutation is process-global, so every test serializes on [`ENV_LOCK`]
//! and restores the environment it touched (the `ai_pin_config_endpoints.rs`
//! pattern). The sub-path mount contract lives in
//! `rate_limit_base_path_scope.rs` because `set_base_path` is a first-call-
//! wins process static.

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

mod common;

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Every variable these tests touch; unscoped keys are cleared so an
/// operator's ambient shell cannot change the outcome.
const ENV_KEYS: [&str; 5] = [
    "OXO_FLOW_DISABLE_RATE_LIMIT",
    "OXO_FLOW_RATE_LIMIT_MAX",
    "OXO_FLOW_RATE_LIMIT_WINDOW_SECS",
    "OXO_FLOW_TRUSTED_PROXY",
    "OXO_FLOW_FRONTEND_DIR",
];

/// A temp SPA directory whose `index.html` references a real `assets/app.js`,
/// so `/assets/app.js` is served as a static file (the committed
/// `crates/oxo-flow-web/static/` ships no built `assets/` directory).
fn frontend_fixture() -> &'static Path {
    static DIR: OnceLock<TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().expect("frontend fixture tempdir");
        std::fs::create_dir_all(dir.path().join("assets")).expect("create assets dir");
        std::fs::write(
            dir.path().join("index.html"),
            r#"<!doctype html><html><head><script type="module" src="./assets/app.js"></script></head><body><div id="root"></div></body></html>"#,
        )
        .expect("write index.html");
        std::fs::write(dir.path().join("assets/app.js"), "console.log('spa');\n")
            .expect("write assets/app.js");
        dir
    })
    .path()
}

fn fixture_dir() -> PathBuf {
    frontend_fixture().to_path_buf()
}

struct EnvScope {
    prior: Vec<(&'static str, Option<OsString>)>,
}

impl EnvScope {
    fn new(vars: &[(&'static str, Option<&str>)]) -> Self {
        let prior = ENV_KEYS
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();
        // SAFETY: every test in this binary holds ENV_LOCK for its whole
        // body, and Drop restores every variable this scope touches.
        unsafe {
            for key in ENV_KEYS {
                std::env::remove_var(key);
            }
            for (key, value) in vars {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
        Self { prior }
    }

    /// Standard scope: limiter enabled, 3 requests per 60 s, SPA fixture.
    fn small_budget() -> Self {
        let frontend = fixture_dir();
        Self::new(&[
            ("OXO_FLOW_RATE_LIMIT_MAX", Some("3")),
            ("OXO_FLOW_RATE_LIMIT_WINDOW_SECS", Some("60")),
            (
                "OXO_FLOW_FRONTEND_DIR",
                Some(frontend.to_str().expect("utf-8 fixture path")),
            ),
        ])
    }
}

impl Drop for EnvScope {
    fn drop(&mut self) {
        // SAFETY: see EnvScope::new — ENV_LOCK is still held here because
        // the scope is declared after the guard.
        unsafe {
            for (key, value) in &self.prior {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

struct Reply {
    status: StatusCode,
    content_type: String,
    retry_after: Option<String>,
    body: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|e| {
            panic!(
                "expected a JSON body ({e}): {:?}",
                String::from_utf8_lossy(&self.body)
            )
        })
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

async fn get(app: &axum::Router, uri: &str) -> Reply {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .body(Body::empty())
                .expect("build request"),
        )
        .await
        .expect("oneshot");
    let status = resp.status();
    let header_of = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let content_type = header_of("content-type").unwrap_or_default();
    let retry_after = header_of("retry-after");
    let body = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .expect("read body")
        .to_vec();
    Reply {
        status,
        content_type,
        retry_after,
        body,
    }
}

/// The documented middleware 429 contract (web-api.md): 429, numeric
/// `Retry-After`, structured `RATE_LIMITED` JSON body.
fn assert_rate_limited(reply: &Reply, what: &str) {
    assert_eq!(
        reply.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{what}: expected 429, body {:?}",
        reply.text()
    );
    let retry_after = reply
        .retry_after
        .as_deref()
        .unwrap_or_else(|| panic!("{what}: 429 must carry Retry-After"));
    let seconds: u64 = retry_after
        .parse()
        .unwrap_or_else(|e| panic!("{what}: Retry-After {retry_after:?} is not seconds ({e})"));
    assert!(
        (1..=61).contains(&seconds),
        "{what}: Retry-After {seconds}s is not inside the window"
    );
    assert!(
        reply.content_type.starts_with("application/json"),
        "{what}: 429 content-type must be JSON, got {:?}",
        reply.content_type
    );
    let body = reply.json();
    assert_eq!(body["code"], "RATE_LIMITED", "{what}: {body}");
    assert_eq!(body["message"], "Rate limit exceeded", "{what}: {body}");
    let detail = body["detail"].as_str().unwrap_or_default();
    assert!(
        detail.starts_with("retry in ") && detail.ends_with('s'),
        "{what}: detail must carry the countdown, got {detail:?}"
    );
    assert_eq!(
        body["suggestion"], "Wait for the Retry-After window before retrying",
        "{what}: {body}"
    );
}

/// Non-API routes that a browser loads on every navigation: the SPA shell,
/// hashed assets, static SVGs, deep-link fallback, and a path that merely
/// starts with the letters `api` (scope is the `/api` segment, not a raw
/// string prefix).
const NON_API_PATHS: [&str; 9] = [
    "/",
    "/assets/app.js",
    "/favicon.svg",
    "/icons.svg",
    "/logo.svg",
    "/logo-light.svg",
    "/runs/abc123",
    "/apifoo",
    "/editor",
];

async fn assert_non_api_ok(app: &axum::Router, path: &str, what: &str) {
    let reply = get(app, path).await;
    assert_eq!(
        reply.status,
        StatusCode::OK,
        "{what} {path}: must never be rate limited, got body {:?}",
        reply.text()
    );
    assert!(
        !reply.content_type.contains("json"),
        "{what} {path}: non-API route answered JSON ({})",
        reply.content_type
    );
}

#[tokio::test]
async fn non_api_paths_are_never_counted_or_answered_with_429() {
    common::ensure_db().await;
    let _guard = ENV_LOCK.lock().await;
    let _env = EnvScope::small_budget();
    let app = server::build_router("personal");

    // 5 rounds × 9 non-API paths = 45 requests against a 3-request budget:
    // none may 429 and none may consume the API budget.
    for round in 0..5 {
        for path in NON_API_PATHS {
            assert_non_api_ok(&app, path, &format!("pre-budget round {round}")).await;
        }
    }

    // The SPA shell really is the fixture index (not a JSON error page).
    let shell = get(&app, "/").await;
    assert!(
        shell.text().contains(r#"<div id="root">"#),
        "/ must serve the SPA index: {:?}",
        shell.text()
    );

    // The full API budget is still available: 3 × 200, then the 4th 429.
    for attempt in 0..3 {
        let reply = get(&app, "/api/health").await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "allowed API attempt {attempt} must pass: {:?}",
            reply.text()
        );
    }
    let reply = get(&app, "/api/health").await;
    assert_rate_limited(&reply, "4th /api/health");

    // Exhausted API budget: every /api path stays limited (registered,
    // fallback and bare prefix alike)...
    for path in ["/api/health", "/api", "/api/", "/api/does-not-exist"] {
        let reply = get(&app, path).await;
        assert_rate_limited(&reply, path);
    }

    // ...while non-API traffic is still served normally.
    for path in NON_API_PATHS {
        assert_non_api_ok(&app, path, "post-exhaustion").await;
    }
}

#[tokio::test]
async fn unknown_api_paths_share_the_budget_with_real_endpoints() {
    common::ensure_db().await;
    let _guard = ENV_LOCK.lock().await;
    let frontend = fixture_dir();
    let _env = EnvScope::new(&[
        ("OXO_FLOW_RATE_LIMIT_MAX", Some("2")),
        ("OXO_FLOW_RATE_LIMIT_WINDOW_SECS", Some("60")),
        (
            "OXO_FLOW_FRONTEND_DIR",
            Some(frontend.to_str().expect("utf-8 fixture path")),
        ),
    ]);
    let app = server::build_router("personal");

    // An unknown /api path answers the structured JSON 404 (never SPA HTML)
    // and spends one unit of the same per-IP budget.
    let missing = get(&app, "/api/does-not-exist").await;
    assert_eq!(
        missing.status,
        StatusCode::NOT_FOUND,
        "{:?}",
        missing.text()
    );
    assert_eq!(missing.json()["code"], "NOT_FOUND");

    let allowed = get(&app, "/api/health").await;
    assert_eq!(allowed.status, StatusCode::OK, "{:?}", allowed.text());

    let limited = get(&app, "/api/health").await;
    assert_rate_limited(&limited, "budget spent by 404 + health");
}

#[tokio::test]
async fn env_max_and_window_override_the_budget_and_refill() {
    common::ensure_db().await;
    let _guard = ENV_LOCK.lock().await;
    let frontend = fixture_dir();
    let _env = EnvScope::new(&[
        ("OXO_FLOW_RATE_LIMIT_MAX", Some("2")),
        ("OXO_FLOW_RATE_LIMIT_WINDOW_SECS", Some("1")),
        (
            "OXO_FLOW_FRONTEND_DIR",
            Some(frontend.to_str().expect("utf-8 fixture path")),
        ),
    ]);
    let app = server::build_router("personal");

    for attempt in 0..2 {
        let reply = get(&app, "/api/health").await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "configured budget attempt {attempt}: {:?}",
            reply.text()
        );
    }
    let reply = get(&app, "/api/health").await;
    assert_rate_limited(&reply, "third request with MAX=2");
    let retry_after: u64 = reply
        .retry_after
        .as_deref()
        .expect("Retry-After")
        .parse()
        .expect("numeric Retry-After");
    assert!(
        retry_after <= 2,
        "1 s window must report a short retry, got {retry_after}"
    );

    // Past the 1 s window the bucket refills.
    tokio::time::sleep(Duration::from_millis(1200)).await;
    for attempt in 0..2 {
        let reply = get(&app, "/api/health").await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "post-refill attempt {attempt}: {:?}",
            reply.text()
        );
    }
    assert_rate_limited(&get(&app, "/api/health").await, "refilled budget spent");
}

#[derive(Clone, Default)]
struct CapturedLog(Arc<Mutex<Vec<u8>>>);

impl CapturedLog {
    fn text(&self) -> String {
        let buffer = self.0.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&buffer).into_owned()
    }
}

impl Write for CapturedLog {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(buffer);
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

#[tokio::test]
async fn invalid_env_values_warn_and_fall_back_to_the_defaults() {
    common::ensure_db().await;
    let _guard = ENV_LOCK.lock().await;
    let frontend = fixture_dir();
    let _env = EnvScope::new(&[
        ("OXO_FLOW_RATE_LIMIT_MAX", Some("not-a-number")),
        ("OXO_FLOW_RATE_LIMIT_WINDOW_SECS", Some("0")),
        (
            "OXO_FLOW_FRONTEND_DIR",
            Some(frontend.to_str().expect("utf-8 fixture path")),
        ),
    ]);

    let captured = CapturedLog::default();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(captured.clone())
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let app = server::build_router("personal");
    drop(guard);

    let log = captured.text();
    assert!(
        log.contains("OXO_FLOW_RATE_LIMIT_MAX is not a number ('not-a-number')"),
        "invalid max must name the variable and the raw value: {log}"
    );
    assert!(
        log.contains("OXO_FLOW_RATE_LIMIT_WINDOW_SECS out of range"),
        "zero window must warn as out of range: {log}"
    );
    assert_eq!(
        log.matches("falling back to the default").count(),
        2,
        "each invalid knob warns exactly once: {log}"
    );

    // Fallback behaviour: the default 100-request budget is in force.
    for attempt in 0..100 {
        let reply = get(&app, "/api/health").await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "default-budget attempt {attempt}: {:?}",
            reply.text()
        );
    }
    assert_rate_limited(
        &get(&app, "/api/health").await,
        "101st request (default budget)",
    );
}

#[tokio::test]
async fn disable_flag_still_bypasses_the_api_limiter() {
    common::ensure_db().await;
    let _guard = ENV_LOCK.lock().await;
    let frontend = fixture_dir();
    let _env = EnvScope::new(&[
        ("OXO_FLOW_DISABLE_RATE_LIMIT", Some("1")),
        ("OXO_FLOW_RATE_LIMIT_MAX", Some("1")),
        ("OXO_FLOW_RATE_LIMIT_WINDOW_SECS", Some("60")),
        (
            "OXO_FLOW_FRONTEND_DIR",
            Some(frontend.to_str().expect("utf-8 fixture path")),
        ),
    ]);
    let app = server::build_router("personal");

    // A 1-request budget would 429 the second call; the kill switch wins.
    for attempt in 0..10 {
        let reply = get(&app, "/api/health").await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "disabled limiter attempt {attempt}: {:?}",
            reply.text()
        );
    }
    let missing = get(&app, "/api/does-not-exist").await;
    assert_eq!(
        missing.status,
        StatusCode::NOT_FOUND,
        "disabled limiter must reach the API 404 handler: {:?}",
        missing.text()
    );
    assert_eq!(missing.json()["code"], "NOT_FOUND");
    assert_non_api_ok(&app, "/", "disabled limiter").await;
}
