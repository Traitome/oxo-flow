//! Router-level tests for the cluster upsert SSH-key contract (issue #1769):
//! omitting `ssh_key` on an update preserves the stored (sealed) key,
//! `ssh_key: ""` is treated the same, a replacement replaces it,
//! `clear_ssh_key: true` removes it, and combining `clear_ssh_key` with a
//! non-empty `ssh_key` answers `400 INVALID_CLUSTER`.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

fn app() -> axum::Router {
    server::build_router("personal")
}

fn pool() -> &'static sqlx::SqlitePool {
    oxo_flow_web::infra::db::sqlite::pool()
}

async fn request(method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    let value: Value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|e| panic!("{method} {uri}: body is not JSON ({e}): {bytes:?}"));
    (status, value)
}

async fn stored_ssh_key(id: &str) -> Option<String> {
    sqlx::query_scalar::<_, Option<String>>("SELECT ssh_key FROM clusters WHERE id = ?")
        .bind(id)
        .fetch_one(pool())
        .await
        .expect("read stored ssh_key")
}

#[tokio::test]
async fn cluster_upsert_preserves_replaces_and_clears_the_ssh_key() {
    common::ensure_db().await;

    // Seed via the API: create with a key (personal mode is admin-free).
    let (status, created) = request(
        "POST",
        "/api/clusters",
        json!({
            "id": "key-preserve",
            "name": "Keyed cluster",
            "ssh_host": "hpc.example.org",
            "ssh_port": 22,
            "ssh_user": "bioinf",
            "ssh_key": "~/.ssh/id_ed25519",
            "scheduler": "slurm",
            "enabled": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["ssh_key_set"], true, "{created}");
    assert!(
        created.get("ssh_key").is_none(),
        "the key itself must never be echoed: {created}"
    );
    let stored = stored_ssh_key("key-preserve").await;
    assert_eq!(stored.as_deref(), Some("~/.ssh/id_ed25519"));

    // Update the endpoint WITHOUT `ssh_key` — the stored key must survive.
    let (status, updated) = request(
        "POST",
        "/api/clusters",
        json!({
            "id": "key-preserve",
            "name": "Renamed cluster",
            "ssh_host": "hpc2.example.org",
            "ssh_port": 2222,
            "ssh_user": "bioinf",
            "scheduler": "slurm",
            "enabled": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], "Renamed cluster", "{updated}");
    assert_eq!(updated["ssh_host"], "hpc2.example.org", "{updated}");
    assert_eq!(
        updated["ssh_key_set"], true,
        "an update that omitted ssh_key must keep reporting the stored key: {updated}"
    );
    assert_eq!(
        stored_ssh_key("key-preserve").await.as_deref(),
        Some("~/.ssh/id_ed25519"),
        "omitting ssh_key must not wipe the stored key"
    );

    // A blank string (the SPA form's `trim() || undefined` sends undefined,
    // but a hand-written client may send "") also means "unchanged".
    let (status, blank) = request(
        "POST",
        "/api/clusters",
        json!({
            "id": "key-preserve",
            "name": "Renamed cluster",
            "ssh_host": "hpc2.example.org",
            "ssh_port": 2222,
            "ssh_user": "bioinf",
            "ssh_key": "   ",
            "enabled": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{blank}");
    assert_eq!(blank["ssh_key_set"], true, "{blank}");
    assert_eq!(
        stored_ssh_key("key-preserve").await.as_deref(),
        Some("~/.ssh/id_ed25519"),
        "a blank ssh_key must not wipe the stored key"
    );

    // A new key replaces the stored one.
    let (status, replaced) = request(
        "POST",
        "/api/clusters",
        json!({
            "id": "key-preserve",
            "name": "Renamed cluster",
            "ssh_host": "hpc2.example.org",
            "ssh_port": 2222,
            "ssh_user": "bioinf",
            "ssh_key": "~/.ssh/id_ed25519_new",
            "enabled": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    assert_eq!(replaced["ssh_key_set"], true, "{replaced}");
    assert_eq!(
        stored_ssh_key("key-preserve").await.as_deref(),
        Some("~/.ssh/id_ed25519_new")
    );

    // `clear_ssh_key: true` removes the stored key.
    let (status, cleared) = request(
        "POST",
        "/api/clusters",
        json!({
            "id": "key-preserve",
            "name": "Renamed cluster",
            "ssh_host": "hpc2.example.org",
            "ssh_port": 2222,
            "ssh_user": "bioinf",
            "clear_ssh_key": true,
            "enabled": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(
        cleared["ssh_key_set"], false,
        "clear_ssh_key must report the key as gone: {cleared}"
    );
    assert_eq!(stored_ssh_key("key-preserve").await, None);

    // A later keyless update keeps it cleared (no resurrection).
    let (status, again) = request(
        "POST",
        "/api/clusters",
        json!({
            "id": "key-preserve",
            "name": "Still keyless",
            "ssh_host": "hpc2.example.org",
            "ssh_port": 2222,
            "ssh_user": "bioinf",
            "enabled": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["ssh_key_set"], false, "{again}");
    assert_eq!(stored_ssh_key("key-preserve").await, None);

    // `clear_ssh_key: true` combined with a non-empty `ssh_key` is a 400.
    let (status, conflict) = request(
        "POST",
        "/api/clusters",
        json!({
            "id": "key-preserve",
            "name": "Conflicted",
            "ssh_host": "hpc2.example.org",
            "ssh_port": 2222,
            "ssh_user": "bioinf",
            "ssh_key": "~/.ssh/id_ed25519",
            "clear_ssh_key": true,
            "enabled": true
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{conflict}");
    assert_eq!(conflict["code"], "INVALID_CLUSTER", "{conflict}");
    assert!(
        conflict["message"]
            .as_str()
            .is_some_and(|m| m.contains("clear_ssh_key")),
        "{conflict}"
    );
    assert_eq!(
        stored_ssh_key("key-preserve").await,
        None,
        "a rejected request must not mutate the stored row"
    );

    // Cleanup so reruns against a persistent test DB start clean.
    let (status, _) = request("DELETE", "/api/clusters/key-preserve", json!({})).await;
    assert_eq!(status, StatusCode::OK);
}

/// The generated OpenAPI schema advertises the new request field so
/// generated clients can send it.
#[test]
fn openapi_cluster_upsert_schema_advertises_clear_ssh_key() {
    let spec: Value = serde_json::from_str(&oxo_flow_web::openapi::spec_json("personal"))
        .expect("generated spec must parse as JSON");
    let schema = &spec["components"]["schemas"]["ClusterUpsertRequest"];
    assert!(
        schema["properties"]["clear_ssh_key"].is_object(),
        "ClusterUpsertRequest must document clear_ssh_key: {schema}"
    );
    let required = schema["required"].as_array().cloned().unwrap_or_default();
    assert!(
        !required.iter().any(|r| r == "clear_ssh_key"),
        "clear_ssh_key is optional (serde default): {schema}"
    );
}
