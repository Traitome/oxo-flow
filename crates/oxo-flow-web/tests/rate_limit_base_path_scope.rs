//! Rate-limiter scope under a configured `base_path` (issue #1887).
//!
//! Under `--base-path /oxoflow` the app is mounted with `Router::nest`,
//! which wraps every nested route in `StripPrefix` OUTSIDE the router's own
//! layers — so `rate_limit_middleware` sees the prefix-stripped path
//! (`/oxoflow/api/health` → `/api/health`, `/oxoflow/assets/app.js` →
//! `/assets/app.js`, `/oxoflow/` → `/`). The API-only path predicate is
//! therefore written against the stripped path and must keep working under
//! the mount: `<base>/api/...` is limited, `<base>/` and `<base>/assets/...`
//! never are.
//!
//! Dedicated binary: `set_base_path` is a process-global first-call-wins
//! static, so the sub-path value must not share a process with the
//! root-mount tests (`csp_gate`, `rate_limit_scope`).

use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::Value;
use tempfile::TempDir;
use tower::ServiceExt;

mod common;

const BASE: &str = "/oxoflow";
const BUDGET: u64 = 3;

fn frontend_fixture() -> PathBuf {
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
    .to_path_buf()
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
    assert!(
        body["detail"]
            .as_str()
            .is_some_and(|d| d.starts_with("retry in ") && d.ends_with('s')),
        "{what}: detail must carry the countdown: {body}"
    );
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
async fn base_path_mount_limits_api_paths_only() {
    common::ensure_db().await;
    let frontend = frontend_fixture();
    let frontend_str = frontend.to_str().expect("utf-8 fixture path");

    // SAFETY: one test in a dedicated test binary; nothing else reads these
    // variables before this point. `set_base_path` is first-call-wins, so
    // this binary owns the `/oxoflow` mount exclusively.
    unsafe {
        std::env::remove_var("OXO_FLOW_DISABLE_RATE_LIMIT");
        std::env::remove_var("OXO_FLOW_TRUSTED_PROXY");
        std::env::set_var("OXO_FLOW_RATE_LIMIT_MAX", BUDGET.to_string());
        std::env::set_var("OXO_FLOW_RATE_LIMIT_WINDOW_SECS", "60");
        std::env::set_var("OXO_FLOW_FRONTEND_DIR", frontend_str);
    }

    server::set_running_mode("personal");
    server::set_base_path(BASE);

    // Capture warnings while the router reads its configuration: a clean
    // base-path build must not fall back to defaults.
    let captured = CapturedLog::default();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(captured.clone())
        .finish();
    let guard = tracing::subscriber::set_default(subscriber);
    let app = server::mount_with_base_path(server::build_router("personal"), BASE);
    drop(guard);
    assert!(
        !captured.text().contains("OXO_FLOW_RATE_LIMIT"),
        "valid rate-limit env values must not warn: {}",
        captured.text()
    );

    // Prefixed, non-API paths — mount root with and without trailing slash,
    // SPA fallback, hashed asset, static favicon, and an `api`-lookalike
    // segment that is not the `/api` route prefix.
    let non_api = [
        format!("{BASE}/"),
        BASE.to_string(),
        format!("{BASE}/assets/app.js"),
        format!("{BASE}/favicon.svg"),
        format!("{BASE}/icons.svg"),
        format!("{BASE}/runs/abc123"),
        format!("{BASE}/apifoo"),
    ];

    // 4 rounds × 7 paths = 28 non-API requests against a 3-request budget:
    // none may 429, and none may consume the API budget.
    for round in 0..4 {
        for path in &non_api {
            let reply = get(&app, path).await;
            assert_eq!(
                reply.status,
                StatusCode::OK,
                "pre-budget round {round} {path}: must never be rate limited, body {:?}",
                reply.text()
            );
            assert!(
                !reply.content_type.contains("json"),
                "pre-budget round {round} {path}: answered JSON ({})",
                reply.content_type
            );
        }
    }
    let shell = get(&app, &format!("{BASE}/")).await;
    assert!(
        shell.text().contains(r#"<div id="root">"#),
        "{BASE}/ must serve the SPA index: {:?}",
        shell.text()
    );

    // The nested API keeps the full budget: 3 × 200, then 4th 429 + Retry-After.
    let api_health = format!("{BASE}/api/health");
    for attempt in 0..BUDGET {
        let reply = get(&app, &api_health).await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "allowed API attempt {attempt} under base path: {:?}",
            reply.text()
        );
    }
    let reply = get(&app, &api_health).await;
    assert_rate_limited(&reply, &format!("4th {api_health}"));

    // Every nested /api shape stays limited once the budget is spent...
    for suffix in ["/api", "/api/", "/api/does-not-exist"] {
        let path = format!("{BASE}{suffix}");
        assert_rate_limited(&get(&app, &path).await, &path);
    }

    // ...while prefixed non-API traffic is still served.
    for path in &non_api {
        let reply = get(&app, path).await;
        assert_eq!(
            reply.status,
            StatusCode::OK,
            "post-exhaustion {path}: must still be 200, body {:?}",
            reply.text()
        );
    }
}
