//! Router-level tests for the user-scoped path sandbox (issue #1765):
//! `POST /api/data/verify` and `POST /api/pipelines/validate` (`base_dir`)
//! resolve through `workspace::resolve_user_scoped_path`, which refuses any
//! symlink component under the user root and enforces canonical containment.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

fn app() -> axum::Router {
    server::build_router("personal")
}

async fn post_json(app: &axum::Router, uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

const VALID_TOML: &str = r#"
[workflow]
name = "symlink-sandbox"
version = "1.0.0"

[[rules]]
name = "hello"
input = ["in.txt"]
output = ["out.txt"]
shell = "cat {{input}} > {{output}}"
"#;

/// A symlink planted in the default user's workspace (to a host directory
/// outside it) is refused by both `/api/data/verify` and
/// `/api/pipelines/validate`; regular and non-existent directories still work.
#[cfg(unix)]
#[tokio::test]
async fn symlinked_workspace_paths_are_refused() {
    common::ensure_db().await;
    let app = app();
    let root = oxo_flow_web::workspace::user_root("default").expect("user root");
    std::fs::create_dir_all(root.join("inputs/regular")).unwrap();
    std::fs::write(root.join("inputs/regular/a.txt"), "data").unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("passwd"), "root:x:0:0").unwrap();
    let link = root.join("escape");
    if link.symlink_metadata().is_ok() {
        let _ = std::fs::remove_file(&link);
    }
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();

    // /api/data/verify: symlinked tree → 400 INVALID_TREE; regular dir → 200.
    let (status, body) = post_json(
        &app,
        "/api/data/verify",
        json!({"tree": "escape", "md5_content": "d41d8cd98f00b204e9800998ecf8427e  x"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_TREE", "{body}");

    // /api/pipelines/validate: symlinked base_dir → 400 INVALID_BASE_DIR;
    // non-existent base_dir ("inputs"/"fresh") still validates.
    let (status, body) = post_json(
        &app,
        "/api/pipelines/validate",
        json!({"toml_content": VALID_TOML, "base_dir": "escape"}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "INVALID_BASE_DIR", "{body}");

    let (status, body) = post_json(
        &app,
        "/api/pipelines/validate",
        json!({"toml_content": VALID_TOML, "base_dir": "inputs/regular"}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "regular base_dir must validate: {body}"
    );

    let (status, body) = post_json(
        &app,
        "/api/pipelines/validate",
        json!({"toml_content": VALID_TOML, "base_dir": "inputs/fresh"}),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "non-existent base_dir must still validate: {body}"
    );

    let _ = std::fs::remove_file(&link);
}
