//! Default OAuth redirect URI follows the bound port (issue #1893).
//!
//! `oxo-flow serve` defaults to port 8080 while `oxo-flow-web` defaults to
//! 3000, yet the redirect URI fell back to a hardcoded
//! `http://localhost:3000/api/auth/oauth/callback` — a stock team-mode
//! `oxo-flow serve` therefore sent the browser to a port nothing listened on.
//! The unbound fallback stays 3000 (library callers / unit tests), but once
//! the server has bound its listener the default is derived from that port,
//! and the redirect allowlist includes the bound default's origin.
//!
//! This is its own test binary: `server::set_bound_port` is a first-call-wins
//! `OnceLock` shared for the whole process, so the bound-port scenario must
//! not share a process with tests asserting the unbound 3000 fallback.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::domains::auth::service;
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

const BOUND_PORT: u16 = 8080;
const BOUND_DEFAULT: &str = "http://localhost:8080/api/auth/oauth/callback";

/// POST `/api/auth/oauth/authorize`, returning status and JSON body.
async fn post_authorize(body: Value) -> (StatusCode, Value) {
    let response = server::build_router("team")
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/oauth/authorize")
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .expect("router response");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("response body");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(json!(null)),
    )
}

#[tokio::test]
async fn default_redirect_and_allowlist_follow_the_bound_port() {
    common::ensure_db().await;

    // Pin the mock provider and clear any ambient redirect override; the
    // bound-port default is what is under test. SAFETY: single test in this
    // binary, so no other thread reads the environment concurrently.
    unsafe {
        std::env::set_var("ORCID_CLIENT_ID", "mock-client");
        std::env::set_var("ORCID_CLIENT_SECRET", "mock-secret");
        std::env::remove_var("OXO_FLOW_OAUTH_REDIRECT_URI");
        std::env::remove_var("OXO_FLOW_ALLOWED_ORIGINS");
        std::env::remove_var("OXO_FLOW_PUBLIC_URL");
        std::env::remove_var("ORCID_SANDBOX");
    }

    // Simulate the post-bind startup step (`start_server_with_mode` and the
    // `oxo-flow-web` binary both call this with the real listener port).
    server::set_bound_port(BOUND_PORT);

    // The default URI derives from the bound port, not the 3000 constant.
    assert_eq!(service::oauth_redirect_uri(None), BOUND_DEFAULT);
    assert_eq!(
        service::default_oauth_redirect_uri(Some(BOUND_PORT)),
        BOUND_DEFAULT
    );

    // The bound default's origin is on the OAuth redirect allowlist — a
    // deployment must always be able to use its own default callback.
    let allowlist = service::oauth_redirect_allowlist();
    assert!(
        allowlist.contains(&"http://localhost:8080".to_string()),
        "allowlist must contain the bound default origin: {allowlist:?}"
    );
    assert!(
        service::oauth_redirect_allowed(BOUND_DEFAULT),
        "the bound default must be allowed"
    );

    // The authorize endpoint advertises the bound-port callback by default.
    let (status, body) = post_authorize(json!({"provider": "orcid"})).await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    let authorize_url = body["authorize_url"].as_str().expect("authorize_url");
    assert!(
        authorize_url.contains(&format!(
            "redirect_uri={}",
            urlencoding::encode(BOUND_DEFAULT)
        )),
        "authorize URL must carry the bound-port default: {authorize_url}"
    );
    assert!(
        !authorize_url.contains("localhost%3A3000"),
        "the fixed 3000 default must not shadow the bound port: {authorize_url}"
    );

    // An explicit request value still wins over the dynamic default, as long
    // as its origin is on the allowlist (localhost:5173 is a built-in one).
    let explicit = "http://localhost:5173/api/auth/oauth/callback";
    let (status, body) = post_authorize(json!({
        "provider": "orcid",
        "redirect_uri": explicit,
    }))
    .await;
    assert_eq!(status, StatusCode::OK, "{body:?}");
    let authorize_url = body["authorize_url"].as_str().expect("authorize_url");
    assert!(
        authorize_url.contains(&format!("redirect_uri={}", urlencoding::encode(explicit))),
        "explicit redirect URI must win over the bound-port default: {authorize_url}"
    );

    // OXO_FLOW_OAUTH_REDIRECT_URI still beats the dynamic default too.
    let env_redirect = "https://flows.example.com/oxo-flow/api/auth/oauth/callback";
    // SAFETY: single test in this binary.
    unsafe { std::env::set_var("OXO_FLOW_OAUTH_REDIRECT_URI", env_redirect) };
    assert_eq!(service::oauth_redirect_uri(None), env_redirect);
    // SAFETY: single test in this binary.
    unsafe { std::env::remove_var("OXO_FLOW_OAUTH_REDIRECT_URI") };
    assert_eq!(service::oauth_redirect_uri(None), BOUND_DEFAULT);
}
