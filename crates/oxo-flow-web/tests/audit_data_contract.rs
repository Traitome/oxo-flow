//! Audit F3/F4/F6/F8c: the data endpoints must describe real files.
//!
//! - `POST /api/data/perceive` and `/api/data/analyze` share one scanner:
//!   globs expand, directories recurse to `max_depth`, and a nonexistent
//!   path or empty glob is a structured 400 — never a fabricated level-3
//!   report with a "Scanned N files" claim.
//! - `POST /api/data/samplesheet/parse` detects CSV vs TSV and rejects
//!   malformed input with a structured 400.
//! - A request that is not a readable multipart body answers the structured
//!   error envelope, not axum's plain-text rejection.
//!
//! `OXO_FLOW_WORKSPACE` is process-global; the fixture root is created once
//! and tests use distinct paths inside it.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

fn fixture_root() -> &'static std::path::Path {
    static ROOT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("oxo-audit-data-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("users").join("default").join("data");
        std::fs::create_dir_all(data.join("sub")).unwrap();
        std::fs::write(data.join("S1_R1.fastq.gz"), b"x").unwrap();
        std::fs::write(data.join("S1_R2.fastq.gz"), b"x").unwrap();
        std::fs::write(data.join("sub").join("S2_R1.fastq.gz"), b"y").unwrap();
        std::fs::write(data.join("notes.txt"), b"z").unwrap();
        // SAFETY: set exactly once, before any request reads the workspace.
        unsafe { std::env::set_var("OXO_FLOW_WORKSPACE", &root) };
        root
    })
}

async fn post(uri: &str, body: Value) -> (StatusCode, Value, axum::http::HeaderMap) {
    let resp = server::build_router("personal")
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, value, headers)
}

#[tokio::test]
async fn perceive_fails_closed_on_a_nonexistent_path() {
    fixture_root();
    common::ensure_db().await;
    let (status, body, _) = post(
        "/api/data/perceive",
        json!({"paths": ["missing/sample.fastq.gz"]}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "DATA_ERROR", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or("")
            .contains("missing/sample.fastq.gz"),
        "the error must name the path: {body}"
    );
    assert!(
        body.get("findings").is_none(),
        "a failed scan must not return perception findings: {body}"
    );
}

#[tokio::test]
async fn perceive_rejects_an_absolute_path_without_a_scan_claim() {
    fixture_root();
    common::ensure_db().await;
    let (status, body, _) = post("/api/data/perceive", json!({"paths": ["/etc"]})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["code"], "DATA_ERROR", "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or("")
            .contains("absolute path"),
        "{body}"
    );
}

#[tokio::test]
async fn perceive_a_real_directory_reports_honest_counts() {
    fixture_root();
    common::ensure_db().await;
    let (status, body, _) = post("/api/data/perceive", json!({"paths": ["data"]})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data_level"], 3, "{body}");
    let findings = body["findings"].as_array().expect("findings");
    let count = findings
        .iter()
        .find(|f| f["field"] == "files_count")
        .expect("files_count");
    // data/ holds 3 files; data/sub holds 1 more within the default depth.
    assert_eq!(count["value"], 4, "{count}");
    assert_eq!(count["evidence"], "Scanned 4 files", "{count}");
    let size = findings
        .iter()
        .find(|f| f["field"] == "total_size")
        .expect("total_size");
    assert_eq!(size["value"], 4, "real byte counts only: {size}");
}

#[tokio::test]
async fn analyze_expands_globs_and_recurses_directories() {
    fixture_root();
    common::ensure_db().await;

    // Glob: two real files, real sizes — not one row for the pattern text.
    let (status, body, _) = post("/api/data/analyze", json!({"paths": ["data/*.fastq.gz"]})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let files = body["files"].as_array().expect("files");
    assert_eq!(files.len(), 2, "{body}");
    assert!(
        files.iter().all(|f| f["size"] == 1),
        "real file sizes: {body}"
    );
    let r1 = files
        .iter()
        .find(|f| f["path"] == "data/S1_R1.fastq.gz")
        .expect("S1_R1 row");
    assert_eq!(r1["paired_with"], "data/S1_R2.fastq.gz", "{body}");

    // Directory + max_depth: 0 = direct files only; 1 = one subdir level.
    let (status, body, _) = post(
        "/api/data/analyze",
        json!({"paths": ["data"], "max_depth": 0}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let mut shallow: Vec<String> = body["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .collect();
    shallow.sort();
    assert_eq!(
        shallow,
        vec![
            "data/S1_R1.fastq.gz",
            "data/S1_R2.fastq.gz",
            "data/notes.txt"
        ],
        "{body}"
    );

    let (status, body, _) = post(
        "/api/data/analyze",
        json!({"paths": ["data"], "max_depth": 1}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["files"].as_array().unwrap().len(),
        4,
        "one subdirectory level adds sub/S2_R1.fastq.gz: {body}"
    );
}

#[tokio::test]
async fn analyze_fails_closed_on_missing_paths_and_empty_globs() {
    fixture_root();
    common::ensure_db().await;
    for paths in [
        json!(["data/nope.fastq.gz"]),
        json!(["data/*.bam"]),
        json!(["/absolute/path.fastq.gz"]),
    ] {
        let (status, body, _) = post("/api/data/analyze", json!({"paths": paths})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{paths}: {body}");
        assert_eq!(body["code"], "DATA_ERROR", "{paths}: {body}");
    }
}

#[tokio::test]
async fn samplesheet_tsv_is_parsed_by_detected_delimiter() {
    fixture_root();
    common::ensure_db().await;
    let content = "sample\tfastq_r1\tfastq_r2\nS1\ta_R1.fastq.gz\ta_R2.fastq.gz\n";
    let (status, body, _) = post("/api/data/samplesheet/parse", json!({"content": content})).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["samples_count"], 1, "{body}");
    assert_eq!(body["samples"][0]["sample"], "S1", "{body}");
    assert_eq!(body["samples"][0]["fastq_r1"], "a_R1.fastq.gz", "{body}");
    assert_eq!(body["samples"][0]["fastq_r2"], "a_R2.fastq.gz", "{body}");
    assert_eq!(
        body["detected_headers"],
        json!(["sample", "fastq_r1", "fastq_r2"]),
        "{body}"
    );
}

#[tokio::test]
async fn samplesheet_malformed_content_is_a_structured_400() {
    fixture_root();
    common::ensure_db().await;
    for content in [
        "",
        "foo,bar\n1,2\n",
        "sample;fastq_r1\nS1;a\n",
        "sample,fastq_r1\nS1,a\nS2\n",
    ] {
        let (status, body, _) =
            post("/api/data/samplesheet/parse", json!({"content": content})).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "content {content:?}: {body}"
        );
        assert_eq!(body["code"], "INVALID_SAMPLESHEET", "{body}");
    }
}

#[tokio::test]
async fn malformed_multipart_answers_the_structured_envelope() {
    fixture_root();
    common::ensure_db().await;
    let resp = server::build_router("personal")
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/files")
                .header("content-type", "application/json")
                .body(Body::from("{\"not\":\"multipart\"}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/json"),
        "the rejection must use the structured envelope, not text/plain"
    );
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).expect("structured JSON body");
    assert_eq!(body["code"], "INVALID_MULTIPART", "{body}");
}
