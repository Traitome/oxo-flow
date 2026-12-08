//! Session-expiry contract (round-2 audit X3).
//!
//! Storage filters sessions with `expires_at > now`, so an already-expired
//! token is indistinguishable from an unknown one and answers the stable
//! `401 INVALID_TOKEN`. `TOKEN_EXPIRED` is reserved for the race where a
//! session crosses expiry between the storage lookup and the handler's
//! comparison. This test pins the client-visible behavior clients can rely
//! on: expired → `INVALID_TOKEN`, never a missing/plain-text rejection.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::Value;
use tower::ServiceExt;

mod common;

const USER_ID: &str = "session-expiry-user-id";
const USERNAME: &str = "session-expiry-user";
const VALID_TOKEN: &str = "session-expiry-valid-token";
const EXPIRED_TOKEN: &str = "session-expiry-expired-token";

async fn seed_identity() {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR REPLACE INTO users (id, username, role, auth_type, created_at) \
         VALUES (?, ?, 'user', 'password', ?)",
    )
    .bind(USER_ID)
    .bind(USERNAME)
    .bind(&now)
    .execute(pool)
    .await
    .expect("seed user");
    for (token, expires_at) in [
        (VALID_TOKEN, "2999-01-01T00:00:00Z"),
        // The storage query (`expires_at > now`) filters this row out.
        (EXPIRED_TOKEN, "2000-01-01T00:00:00Z"),
    ] {
        sqlx::query(
            "INSERT OR REPLACE INTO sessions (token, user_id, created_at, expires_at) \
             VALUES (?, ?, ?, ?)",
        )
        .bind(token)
        .bind(USER_ID)
        .bind(&now)
        .bind(expires_at)
        .execute(pool)
        .await
        .expect("seed session");
    }
}

async fn get_with_token(token: &str) -> (StatusCode, Value) {
    let app = server::build_router("team");
    let response = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/api/runs")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

#[tokio::test]
async fn expired_session_answers_the_structured_invalid_token_error() {
    common::ensure_db().await;
    seed_identity().await;

    // Control: a live session reaches the protected route.
    let (status, body) = get_with_token(VALID_TOKEN).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a live session must authenticate: {body}"
    );

    let (status, body) = get_with_token(EXPIRED_TOKEN).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "INVALID_TOKEN", "{body}");
    assert_eq!(
        body["message"], "Invalid or expired session token",
        "{body}"
    );
    assert!(body.get("detail").is_some(), "{body}");
    assert!(body.get("suggestion").is_some(), "{body}");
}
