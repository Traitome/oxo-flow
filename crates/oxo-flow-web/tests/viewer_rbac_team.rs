//! Team-mode RBAC for read-only `viewer` accounts across every mutating and
//! billable AI surface (issue #1510).
//!
//! `viewer` is documented as read-only: execution mutations were gated, while
//! pipeline/template CRUD, collaboration (fork/share/import), file uploads,
//! and billable AI/chat invocations lacked `require_role_outside_personal`.
//! One test per binary because `build_router` fixes the process mode.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

const USER_TOKEN: &str = "viewer-rbac-user-token";
const VIEWER_TOKEN: &str = "viewer-rbac-viewer-token";

async fn seed_identity(id: &str, username: &str, role: &str, token: &str) {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query(
        "INSERT OR REPLACE INTO users (id, username, role, auth_type, created_at) \
         VALUES (?, ?, ?, 'password', ?)",
    )
    .bind(id)
    .bind(username)
    .bind(role)
    .bind(&now)
    .execute(pool)
    .await
    .expect("seed user");
    sqlx::query(
        "INSERT OR REPLACE INTO sessions (token, user_id, created_at, expires_at) \
         VALUES (?, ?, ?, '2999-01-01T00:00:00Z')",
    )
    .bind(token)
    .bind(id)
    .bind(&now)
    .execute(pool)
    .await
    .expect("seed session");
}

async fn send_json(
    app: &axum::Router,
    method: Method,
    uri: &str,
    token: &str,
    payload: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"));
    let body = match payload {
        Some(v) => {
            builder = builder.header("content-type", "application/json");
            Body::from(v.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(builder.body(body).unwrap())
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
async fn viewer_is_read_only_across_mutating_and_ai_routes() {
    common::ensure_db().await;
    seed_identity("vrbac-user", "vrbac-user", "user", USER_TOKEN).await;
    seed_identity("vrbac-viewer", "vrbac-viewer", "viewer", VIEWER_TOKEN).await;

    let app = server::build_router("team");

    let minimal_wf = r#"[workflow]
name = "rbac-test"
[[rules]]
name = "r1"
output = ["out/a.txt"]
shell = "echo hi > {output[0]}"
"#;

    // Seed a workspace-visible pipeline as `user` so fork/update/delete/share
    // have a real target id.
    let (status, created) = send_json(
        &app,
        Method::POST,
        "/api/pipelines",
        USER_TOKEN,
        Some(json!({
            "name": "team-pipe",
            "visibility": "workspace",
            "toml_content": minimal_wf
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "user create pipeline: {created}");
    let pid = created["id"].as_str().expect("pipeline id").to_string();

    // Seed a user template as `user` so delete_template has a real target.
    let (status, tpl) = send_json(
        &app,
        Method::POST,
        "/api/templates",
        USER_TOKEN,
        Some(json!({
            "name": "team-tpl",
            "toml_content": minimal_wf
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "user create template: {tpl}");
    let tid = tpl["id"].as_str().expect("template id").to_string();

    let denied_cases: Vec<(Method, String, Option<Value>)> = vec![
        (
            Method::POST,
            "/api/pipelines".into(),
            Some(json!({"name": "v", "toml_content": minimal_wf})),
        ),
        (
            Method::PUT,
            format!("/api/pipelines/{pid}"),
            Some(json!({"name": "v2", "toml_content": minimal_wf})),
        ),
        (Method::DELETE, format!("/api/pipelines/{pid}"), None),
        (
            Method::POST,
            format!("/api/pipelines/{pid}/rollback"),
            Some(json!({"revision_id": "nonexistent"})),
        ),
        (
            Method::POST,
            "/api/templates".into(),
            Some(json!({"name": "vtpl", "toml_content": minimal_wf})),
        ),
        (Method::DELETE, format!("/api/templates/{tid}"), None),
        (Method::POST, format!("/api/pipelines/{pid}/fork"), None),
        (
            Method::POST,
            format!("/api/pipelines/{pid}/share"),
            Some(json!({"visibility": "public"})),
        ),
        (
            Method::POST,
            "/api/pipelines/import".into(),
            Some(json!({"url": "oxo+http://localhost:3000/share/abc"})),
        ),
        (
            Method::POST,
            "/api/ai/translate".into(),
            Some(json!({"intent": "RNA-seq QC"})),
        ),
        (
            Method::POST,
            "/api/ai/translate/stream".into(),
            Some(json!({"intent": "RNA-seq QC"})),
        ),
        (
            Method::POST,
            "/api/ai/explain".into(),
            Some(json!({"run_id": "nonexistent"})),
        ),
        (
            Method::POST,
            "/api/ai/interpret".into(),
            Some(json!({"run_id": "nonexistent"})),
        ),
        (
            Method::POST,
            "/api/ai/optimize".into(),
            Some(json!({"pipeline_id": pid, "toml_content": minimal_wf, "goal": "speed"})),
        ),
        (
            Method::POST,
            "/api/chat/send".into(),
            Some(json!({"message": "hello"})),
        ),
        (
            Method::POST,
            "/api/chat/send/json".into(),
            Some(json!({"message": "hello"})),
        ),
    ];

    for (method, uri, body) in denied_cases {
        let (st, resp) = send_json(&app, method.clone(), &uri, VIEWER_TOKEN, body).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "viewer {method} {uri} must be 403, got {st}: {resp}"
        );
        assert_eq!(resp["code"], "ACCESS_DENIED", "{method} {uri}: {resp}");
    }

    // Multipart upload on POST /api/files must also deny `viewer`.
    let boundary = "----oxoboundary";
    let multipart_body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nhi\r\n--{boundary}--\r\n"
    );
    let upload_req = Request::builder()
        .method(Method::POST)
        .uri("/api/files")
        .header("authorization", format!("Bearer {VIEWER_TOKEN}"))
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(Body::from(multipart_body))
        .unwrap();
    let upload_resp = app.clone().oneshot(upload_req).await.unwrap();
    assert_eq!(upload_resp.status(), StatusCode::FORBIDDEN);
    let upload_bytes = axum::body::to_bytes(upload_resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let upload_json: Value = serde_json::from_slice(&upload_bytes).unwrap();
    assert_eq!(upload_json["code"], "ACCESS_DENIED");

    // Viewer can still read workspace-visible pipelines and templates.
    let (st, _) = send_json(
        &app,
        Method::GET,
        &format!("/api/pipelines/{pid}"),
        VIEWER_TOKEN,
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = send_json(&app, Method::GET, "/api/templates", VIEWER_TOKEN, None).await;
    assert_eq!(st, StatusCode::OK);
}
