//! Audit batch C (R4): ONE documented DB-error contract.
//!
//! No storage backend is initialized in this binary (it deliberately never
//! calls `common::ensure_db`), so every storage-backed surface must answer
//! the same `503 DB_ERROR "Database not available"` — the shared
//! `get_backend()` gate. Surfaces that used to hand-roll a 500 "Internal
//! database error" for this state (auth) or a 503 in their own words
//! (observability) are pinned here.
//!
//! The operation-failure half of the contract (`500 DB_ERROR "Internal
//! database error"`) is unit-tested at the mapper (`workflow::handlers::
//! db_err`), because a live driver failure cannot be induced from here.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let resp = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn missing_backend_is_503_database_not_available_on_every_surface() {
    // Personal mode: no auth middleware, so each handler's own storage gate
    // is what answers.
    let app = server::build_router("personal");
    let surfaces: &[(&str, &str, Option<Value>)] = &[
        // auth handler gate
        ("GET", "/api/users", None),
        ("POST", "/api/auth/keys", Some(json!({"name": "k"}))),
        (
            "POST",
            "/api/auth/login",
            Some(json!({"username": "alice", "password": "pw"})),
        ),
        // observability storage gates
        ("GET", "/api/audit/chain/export", None),
        ("GET", "/api/audit/chain/verify", None),
        ("GET", "/api/webhook", None),
    ];

    for (method, uri, body) in surfaces {
        let (status, response) = call(&app, method, uri, body.clone()).await;
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{method} {uri} must answer the shared missing-backend status: {response}"
        );
        assert_eq!(response["code"], "DB_ERROR", "{method} {uri}: {response}");
        assert_eq!(
            response["message"], "Database not available",
            "{method} {uri} must use the shared message: {response}"
        );
    }

    // Regression (audit batch C follow-up): AI optimize with a saved-pipeline
    // id resolves through the same shared backend gate. Before the shared
    // loader it fell through to the optimizer with an EMPTY document when no
    // backend existed; it must answer the documented 503 instead.
    let pipeline_id = uuid::Uuid::new_v4().to_string();
    let (status, response) = call(
        &app,
        "POST",
        "/api/ai/optimize",
        Some(json!({"pipeline_id": pipeline_id, "goal": "speed"})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "AI optimize must not run without storage: {response}"
    );
    assert_eq!(response["code"], "DB_ERROR", "{response}");
    assert_eq!(response["message"], "Database not available", "{response}");
}
