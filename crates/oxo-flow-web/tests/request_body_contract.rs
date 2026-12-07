//! Request-body contracts for the operations that previously parsed
//! untyped `serde_json::Value` payloads (audit batch B).
//!
//! Each case proves the documented payload is still accepted after the
//! handler moved to a typed `ToSchema` struct, and that a missing required
//! field still answers the same structured error (`MISSING` /
//! `MISSING_FIELD`) rather than a generic body-deserialization failure.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

async fn ensure_db() {
    common::ensure_db().await;
}

async fn request(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder().method(method).uri(uri);
    let req = match body {
        Some(value) => builder
            .header("content-type", "application/json")
            .body(Body::from(value.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    };
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("{method} {uri}: body is not JSON ({e}): {bytes:?}"));
    (status, value)
}

async fn post(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    request(app, "POST", uri, Some(body)).await
}

/// POST a raw (possibly malformed) JSON body with an explicit content type.
async fn post_raw(app: &axum::Router, uri: &str, raw: &str) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(raw.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("POST {uri}: body is not JSON ({e}): {bytes:?}"));
    (status, value)
}

async fn put(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    request(app, "PUT", uri, Some(body)).await
}

async fn get(app: &axum::Router, uri: &str) -> (StatusCode, Value) {
    request(app, "GET", uri, None).await
}

/// A definition the engine accepts, with exactly one rule.
const VALID_TOML: &str = r#"
[workflow]
name = "request-body-contract"

[[rules]]
name = "hello"
input = ["in.txt"]
output = ["out.txt"]
shell = "cat {input} > {output}"
"#;

// ---------------------------------------------------------------------------
// Workflow authoring endpoints
// ---------------------------------------------------------------------------

#[tokio::test]
async fn validate_prepare_and_dag_accept_toml_and_keep_missing_field_errors() {
    ensure_db().await;
    let app = server::build_router("personal");

    for (path, error_code) in [
        ("/api/pipelines/validate", "MISSING_FIELD"),
        ("/api/pipelines/prepare", "MISSING_FIELD"),
        ("/api/pipelines/dag", "MISSING_FIELD"),
    ] {
        let (status, body) = post(&app, path, json!({"toml_content": VALID_TOML})).await;
        assert_eq!(status, StatusCode::OK, "POST {path}: {body}");

        let (status, body) = post(&app, path, json!({})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "POST {path} empty: {body}");
        assert_eq!(body["code"], error_code, "POST {path} empty: {body}");
    }

    // `base_dir` is the other documented validate input.
    let (status, body) = post(
        &app,
        "/api/pipelines/validate",
        json!({"toml_content": VALID_TOML, "base_dir": "inputs"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn save_update_rollback_pipeline_accepts_documented_payloads() {
    ensure_db().await;
    let app = server::build_router("personal");

    let (status, body) = post(
        &app,
        "/api/pipelines",
        json!({
            "toml_content": VALID_TOML,
            "name": "request-body-contract",
            "visibility": "private",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["id"].as_str().expect("pipeline id").to_string();

    let (status, body) = post(&app, "/api/pipelines", json!({"name": "no-toml"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "MISSING", "{body}");

    // Update with one field (the others keep their stored values).
    let (status, body) = put(
        &app,
        &format!("/api/pipelines/{id}"),
        json!({"name": "renamed-pipeline"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "renamed-pipeline", "{body}");

    let (status, revisions) = get(&app, &format!("/api/pipelines/{id}/revisions")).await;
    assert_eq!(status, StatusCode::OK, "{revisions}");
    let revision_id = revisions[0]["id"]
        .as_str()
        .expect("snapshot revision id")
        .to_string();

    let (status, body) = post(&app, &format!("/api/pipelines/{id}/rollback"), json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "MISSING", "{body}");

    let (status, body) = post(
        &app,
        &format!("/api/pipelines/{id}/rollback"),
        json!({"revision_id": revision_id}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["id"], id, "{body}");
}

#[tokio::test]
async fn templates_accept_documented_payload_and_keep_missing_errors() {
    ensure_db().await;
    let app = server::build_router("personal");

    let (status, body) = post(
        &app,
        "/api/templates",
        json!({
            "name": "contract-template",
            "category": "test",
            "description": "request-body contract",
            "toml_content": VALID_TOML,
            "tags": ["contract"],
            "is_system": false,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "contract-template", "{body}");

    let (status, body) = post(&app, "/api/templates", json!({"toml_content": VALID_TOML})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "MISSING", "{body}");
    assert_eq!(body["message"], "name required", "{body}");

    let (status, body) = post(&app, "/api/templates", json!({"name": "no-toml"})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "MISSING", "{body}");
    assert_eq!(body["message"], "toml_content required", "{body}");
}

#[tokio::test]
async fn data_endpoints_accept_documented_payloads() {
    ensure_db().await;
    let app = server::build_router("personal");

    let (status, body) = post(
        &app,
        "/api/data/samplesheet/parse",
        json!({"content": "sample,fastq_1\nS1,a.fq\n"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["samples_count"], 1, "{body}");

    // An absent `content` parses as an empty sheet and still fails closed.
    let (status, body) = post(&app, "/api/data/samplesheet/parse", json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_SAMPLESHEET", "{body}");

    let (status, body) = post(
        &app,
        "/api/data/perceive",
        json!({"description": "paired-end bulk RNA-seq of human samples"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A minimal payload (no paths, no description) is the documented
    // generic-defaults branch, not a body error.
    let (status, body) = post(&app, "/api/data/perceive", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

// ---------------------------------------------------------------------------
// AI config endpoints
// ---------------------------------------------------------------------------

#[tokio::test]
async fn ai_config_endpoints_accept_documented_and_minimal_payloads() {
    ensure_db().await;
    let app = server::build_router("personal");

    let (status, body) = put(
        &app,
        "/api/ai/config/server",
        json!({"provider": "disabled", "api_url": "", "model": "", "api_key": ""}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "updated", "{body}");

    // Unknown fields are ignored (the typed struct does not deny them).
    let (status, body) = put(
        &app,
        "/api/ai/config/server",
        json!({"provider": "disabled", "unknown_field": 1}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = put(
        &app,
        "/api/ai/config/user",
        json!({
            "provider": "disabled",
            "search_enabled": false,
            "monitor_enabled": false,
            "auto_retry_enabled": true,
            "max_correction_rounds": 5,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = get(&app, "/api/ai/config/user").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["user_config"]["provider"], "disabled", "{body}");
    assert_eq!(body["user_config"]["search_enabled"], false, "{body}");
    assert_eq!(body["user_config"]["max_correction_rounds"], 5, "{body}");

    // Minimal payload: everything defaults.
    let (status, body) = put(&app, "/api/ai/config/user", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

// ---------------------------------------------------------------------------
// Auth, license, webhook
// ---------------------------------------------------------------------------

#[tokio::test]
async fn auth_keys_accept_name_and_keep_the_documented_default() {
    ensure_db().await;
    let app = server::build_router("personal");

    let (status, body) = post(&app, "/api/auth/keys", json!({"name": "ci-bot"})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "ci-bot", "{body}");
    assert!(body["key"].as_str().is_some(), "{body}");

    let (status, body) = post(&app, "/api/auth/keys", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["name"], "unnamed", "{body}");

    let (status, body) = post(&app, "/api/auth/keys", json!({"name": ""})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_NAME", "{body}");
}

#[tokio::test]
async fn license_upload_accepts_the_documented_blob() {
    ensure_db().await;
    let app = server::build_router("personal");

    let (status, body) = post(
        &app,
        "/api/license/upload",
        json!({"license_data": "LICENSE-BLOB"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["license_type"].is_string() || body["license_type"].is_null(),
        "{body}"
    );

    let (status, _body) = post(&app, "/api/license/upload", json!({})).await;
    assert_eq!(status, StatusCode::OK, "a minimal body is accepted");
}

#[tokio::test]
async fn webhook_accepts_documented_payload_and_preserves_scheme_errors() {
    ensure_db().await;
    let app = server::build_router("personal");

    let (status, body) = put(&app, "/api/webhook", json!({"enabled": false})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "saved", "{body}");

    let (status, body) = put(
        &app,
        "/api/webhook",
        json!({"enabled": false, "signature_scheme": "hmac-sha256"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Non-string signature_scheme keeps its dedicated structured error (the
    // field is intentionally free-form at the serde layer). An explicit
    // `null` is a present, non-string value — not omission — so it errors
    // rather than silently preserving the stored scheme.
    for value in [json!(5), Value::Null] {
        let (status, body) = put(
            &app,
            "/api/webhook",
            json!({"enabled": false, "signature_scheme": value}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["code"], "INVALID_SIGNATURE_SCHEME", "{body}");
    }
}

// ---------------------------------------------------------------------------
// Run-scoped endpoints: the typed body must deserialize before the run
// lookup answers 404; a chart-type validation still runs first.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn run_scoped_bodies_deserialize_before_the_run_lookup() {
    ensure_db().await;
    let app = server::build_router("personal");

    for (path, body) in [
        ("/api/runs/does-not-exist/pause", json!({"reason": "audit"})),
        (
            "/api/runs/does-not-exist/resume",
            json!({"from_rule": null}),
        ),
        (
            "/api/runs/does-not-exist/retry",
            json!({"from_rule": "hello", "skip_succeeded": false}),
        ),
        (
            "/api/runs/does-not-exist/resume-checkpoint",
            json!({"max_jobs": 2}),
        ),
        (
            "/api/runs/does-not-exist/report/ask",
            json!({"question": "how many results?"}),
        ),
        (
            "/api/runs/does-not-exist/report/visualize",
            json!({"type": "files"}),
        ),
    ] {
        let (status, response) = post(&app, path, body).await;
        assert_eq!(
            status,
            StatusCode::NOT_FOUND,
            "POST {path} must accept the body and reach the run lookup: {response}"
        );
    }

    // The optional-body contract: an absent body is still accepted.
    for path in [
        "/api/runs/does-not-exist/pause",
        "/api/runs/does-not-exist/resume",
    ] {
        let (status, response) = request(&app, "POST", path, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {response}");
    }

    // Wrong-typed and malformed bodies answer the structured INVALID_BODY
    // envelope (these endpoints use ApiJson, not axum's plain Json).
    for (path, body) in [
        ("/api/runs/does-not-exist/pause", json!({"reason": 5})),
        ("/api/runs/does-not-exist/resume", json!({"from_rule": 5})),
    ] {
        let (status, response) = post(&app, path, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {response}");
        assert_eq!(response["code"], "INVALID_BODY", "{path}: {response}");
    }
    for path in [
        "/api/runs/does-not-exist/pause",
        "/api/runs/does-not-exist/resume",
    ] {
        let (status, response) = post_raw(&app, path, "{").await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {response}");
        assert_eq!(response["code"], "INVALID_BODY", "{path}: {response}");
        assert!(
            response["detail"].as_str().is_some_and(|d| !d.is_empty()),
            "{path}: detail must carry the parser message: {response}"
        );
    }

    // `type` is validated before the run lookup, pinning the serde rename.
    let (status, body) = post(
        &app,
        "/api/runs/does-not-exist/report/visualize",
        json!({"type": "not-a-chart"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_CHART_TYPE", "{body}");
}
