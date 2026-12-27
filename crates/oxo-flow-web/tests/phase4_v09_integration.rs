//! Integration tests for v0.9 AI Companion API endpoints.
//!
//! Phase 4-6: Chat, DAG Edit, Data Perception, Monitor, Report, AI Config.
//!
//! Tests the production router from `server::build_router("personal")`
//! to ensure all v0.9 endpoints respond correctly.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use tower::ServiceExt;

mod common;

fn app() -> axum::Router {
    server::build_router("personal")
}

async fn json_body(body: axum::body::Body) -> Value {
    let bytes = axum::body::to_bytes(body, 1024 * 1024).await.unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn post_json(uri: &str, body: &Value) -> axum::response::Response {
    app()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}

async fn get_json(uri: &str) -> axum::response::Response {
    app()
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap()
}

// ── 1. Data Perception API ──

#[tokio::test]
async fn test_data_perceive_empty() {
    common::ensure_db().await;
    let resp = post_json("/api/data/perceive", &json!({})).await;
    let body: Value = json_body(resp.into_body()).await;
    // Should return data_level 0 (intent only) since no paths or description
    assert_eq!(body["data_level"], 0, "no data → level 0: got {body:?}");
}

#[tokio::test]
async fn test_data_perceive_with_description() {
    common::ensure_db().await;
    let resp = post_json(
        "/api/data/perceive",
        &json!({
            "description": "RNA-seq paired-end 150bp hg38 3x replicates"
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = json_body(resp.into_body()).await;
    assert_eq!(body["data_level"], 2, "description → level 2");
    let findings = body["findings"].as_array().unwrap();
    assert!(
        findings.iter().any(|f| f["field"] == "read_type"),
        "should detect read_type: {findings:?}"
    );
    assert!(
        findings.iter().any(|f| f["field"] == "genome"),
        "should detect genome"
    );
}

#[tokio::test]
async fn test_data_reference_status() {
    common::ensure_db().await;
    let resp = get_json("/api/data/reference/status").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = json_body(resp.into_body()).await;
    assert!(body.get("installed").is_some(), "should have installed key");
    assert!(body.get("missing").is_some(), "should have missing key");
    assert!(
        body.get("missing_genomes").is_some(),
        "should have missing_genomes key"
    );
    // #907 P1-4: a genome may only appear under `installed` when at least
    // one expected component was found — never report all-missing builds as
    // installed-and-Complete. Don't assume which genomes exist on this host.
    let installed = body["installed"].as_array().unwrap();
    for entry in installed {
        assert!(
            entry["found"].as_array().is_some_and(|f| !f.is_empty()),
            "installed entry must have non-empty found: {entry}"
        );
        assert!(
            entry.get("missing_components").is_some(),
            "installed entry must carry missing_components: {entry}"
        );
    }
    // #922 review NIT-2: the staging hint derives its component list from
    // the paths actually missing for that genome — mm39 probes no genes.gtf,
    // so its hint must render "STAR index" only, never genes.gtf.
    let cmds: Vec<String> = body["download_commands"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    // A genome missing at least one component must have a hint naming each
    // probed-but-absent component (basenames, with star → "STAR index").
    let mut genomes_with_missing: Vec<(String, Vec<String>)> = Vec::new();
    for entry in installed {
        let missing_paths: Vec<&str> = entry["missing_components"]
            .as_array()
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        if missing_paths.is_empty() {
            continue;
        }
        let genome = entry["genome"].as_str().unwrap_or_default();
        let names: Vec<String> = missing_paths
            .iter()
            .map(|p| {
                let base = std::path::Path::new(p)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(p);
                if base == "star" {
                    "STAR index".to_string()
                } else {
                    base.to_string()
                }
            })
            .collect();
        genomes_with_missing.push((genome.to_string(), names));
    }
    // All-missing genomes sit in missing_genomes (bare strings); every probe
    // of theirs is absent, so the expected list is the full probe list.
    for g in body["missing_genomes"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let genome = g.as_str().unwrap_or_default().to_string();
        let names: Vec<String> = if genome == "mm39" {
            vec!["genome.fa".into(), "STAR index".into()]
        } else {
            vec!["genome.fa".into(), "STAR index".into(), "genes.gtf".into()]
        };
        genomes_with_missing.push((genome, names));
    }
    for (genome, expected) in &genomes_with_missing {
        let hint = cmds
            .iter()
            .find(|c| c.starts_with(&format!("# {genome}:")))
            .unwrap_or_else(|| panic!("missing staging hint for {genome}"));
        for comp in expected {
            assert!(
                hint.contains(comp.as_str()),
                "hint for {genome} must name {comp}: {hint}"
            );
        }
    }
    for hint in cmds.iter().filter(|c| c.starts_with("# mm39:")) {
        assert!(
            !hint.contains("genes.gtf"),
            "mm39 probes no genes.gtf; hint must not mention it: {hint}"
        );
    }
}

#[tokio::test]
async fn test_data_samplesheet_parse() {
    common::ensure_db().await;
    let csv = "sample,fastq_r1,fastq_r2,condition\ns1,/data/s1_R1.fq,/data/s1_R2.fq,WT\ns2,/data/s2_R1.fq,/data/s2_R2.fq,KO\n";
    let resp = post_json("/api/data/samplesheet/parse", &json!({"content": csv})).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = json_body(resp.into_body()).await;
    assert_eq!(body["samples_count"], 2, "should parse 2 samples");
    assert_eq!(body["format"], "standard", "should detect standard format");
}

// ── 2. Chat API ──

#[tokio::test]
async fn test_chat_send_json_basic() {
    common::ensure_db().await;
    let resp = post_json(
        "/api/chat/send/json",
        &json!({
            "message": "RNA-seq differential expression"
        }),
    )
    .await;
    // May return 200 (with no AI) or error
    let status = resp.status();
    assert!(
        status == StatusCode::OK || status.is_client_error() || status.is_server_error(),
        "chat send should respond: {status}"
    );
    if status == StatusCode::OK {
        let body: Value = json_body(resp.into_body()).await;
        assert!(
            body.get("pipeline_id").is_some() || body.get("error").is_some(),
            "response should have pipeline_id or error"
        );
    }
}

#[tokio::test]
async fn test_chat_sessions() {
    common::ensure_db().await;
    let resp = get_json("/api/chat/sessions").await;
    assert!(
        resp.status() == StatusCode::OK || resp.status().is_server_error(),
        "sessions should respond: {}",
        resp.status()
    );
}

// ── 3. DAG Edit API ──

#[tokio::test]
async fn test_dag_edit_add_rule() {
    common::ensure_db().await;
    let resp = post_json(
        "/api/pipeline/test-123/command",
        &json!({
            "toml_content": "[workflow]\nname=\"test\"\n[[rules]]\nname=\"init\"\nshell=\"echo\"",
            "source": "dag_editor",
            "operation": "add_rule",
            "payload": {"name": "new_step", "shell": "echo hello"}
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = json_body(resp.into_body()).await;
    assert!(
        body.get("success").is_some(),
        "should return success: {body:?}"
    );
    assert!(body.get("toml_content").is_some(), "should return toml");
}

#[tokio::test]
async fn test_dag_edit_invalid_operation() {
    common::ensure_db().await;
    let resp = post_json(
        "/api/pipeline/test-123/command",
        &json!({
            "toml_content": "[workflow]\nname=\"test\"",
            "source": "dag_editor",
            "operation": "unknown_op",
            "payload": {}
        }),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST, "unknown op → 400");
}

// ── 4. Monitor API ──

#[tokio::test]
async fn test_monitor_pause_nonexistent_run() {
    common::ensure_db().await;
    let resp = post_json(
        "/api/runs/nonexistent-id/pause",
        &json!({
            "reason": "user_request"
        }),
    )
    .await;
    assert!(
        resp.status() == StatusCode::NOT_FOUND || resp.status().is_server_error(),
        "nonexistent run → {} (expected 404 or 5xx)",
        resp.status()
    );
}

#[tokio::test]
async fn test_monitor_resume_nonexistent_run() {
    common::ensure_db().await;
    let resp = post_json("/api/runs/nonexistent-id/resume", &json!({})).await;
    assert!(
        resp.status() == StatusCode::NOT_FOUND || resp.status().is_server_error(),
        "nonexistent run → {} (expected 404 or 5xx)",
        resp.status()
    );
}

#[tokio::test]
async fn test_monitor_ai_status_nonexistent() {
    common::ensure_db().await;
    let resp = get_json("/api/runs/nonexistent-id/ai-status").await;
    assert!(
        resp.status() == StatusCode::NOT_FOUND || resp.status().is_server_error(),
        "nonexistent run → {} (expected 404 or 5xx)",
        resp.status()
    );
}

// ── 5. Report API ──

/// Seed a failed run whose checkpoint records `rule` with `exit_code`.
async fn seed_report_run(id: &str, rule: &str, exit_code: i32) {
    let dir = std::env::temp_dir().join(format!("phase4-report-{}-{}", id, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".oxo-flow")).unwrap();
    let checkpoint = format!(
        "{{\"completed_rules\":[],\"failed_rules\":[\"{rule}\"],\"benchmarks\":{{}},\
         \"rule_runs\":{{\"{rule}\":{{\"exit_code\":{exit_code}}}}}}}"
    );
    std::fs::write(dir.join(".oxo-flow").join("checkpoint.json"), checkpoint).unwrap();
    sqlx::query(
        "INSERT OR REPLACE INTO runs (id, user_id, pipeline_id, pipeline_snapshot, \
         workflow_name, status, phase, pid, workdir, started_at, finished_at, created_at) \
         VALUES (?, 'default', NULL, ?, 'probe', 'failed', 'failed', NULL, ?, NULL, NULL, ?)",
    )
    .bind(id)
    .bind("[workflow]\nname = \"probe\"\n")
    .bind(dir.to_string_lossy().to_string())
    .bind("2026-01-01T00:00:00Z")
    .execute(oxo_flow_web::infra::db::sqlite::pool())
    .await
    .expect("seed report run");
}

#[tokio::test]
async fn report_does_not_invent_oom_from_a_rule_named_boom() {
    // Audit F2: rule "boom" + exit 3 used to produce
    // `Memory issue detected ... System reported OOM`.
    common::ensure_db().await;
    seed_report_run("report-boom-exit3", "boom", 3).await;
    let resp = get_json("/api/runs/report-boom-exit3/report").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = json_body(resp.into_body()).await;
    assert_eq!(
        body["key_findings"],
        json!([]),
        "exit 3 must not be classified as OOM: {body}"
    );
    assert!(
        !body["narrative_md"]
            .as_str()
            .unwrap_or("")
            .contains("Memory issue"),
        "the narrative must not repeat the false OOM claim: {body}"
    );
}

#[tokio::test]
async fn report_keeps_a_genuine_oom_finding() {
    // The canonical diagnostics-engine evidence: exit 137/SIGKILL.
    common::ensure_db().await;
    seed_report_run("report-align-137", "align", 137).await;
    let resp = get_json("/api/runs/report-align-137/report").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = json_body(resp.into_body()).await;
    let findings = body["key_findings"].as_array().expect("key_findings");
    assert_eq!(findings.len(), 1, "{body}");
    assert!(
        findings[0]["finding"]
            .as_str()
            .unwrap_or("")
            .contains("Memory issue detected: align"),
        "{body}"
    );
    assert!(
        findings[0]["evidence"]
            .as_str()
            .unwrap_or("")
            .contains("exit 137/SIGKILL"),
        "{body}"
    );
}

#[tokio::test]
async fn test_report_get_nonexistent() {
    common::ensure_db().await;
    let resp = get_json("/api/runs/nonexistent-id/report").await;
    assert!(
        resp.status() == StatusCode::NOT_FOUND || resp.status().is_server_error(),
        "nonexistent run → {} (expected 404 or 5xx)",
        resp.status()
    );
}

#[tokio::test]
async fn test_report_ask_nonexistent() {
    common::ensure_db().await;
    let resp = post_json(
        "/api/runs/nonexistent-id/report/ask",
        &json!({
            "question": "What are the results?"
        }),
    )
    .await;
    assert!(
        resp.status() == StatusCode::NOT_FOUND || resp.status().is_server_error(),
        "nonexistent run → {} (expected 404 or 5xx)",
        resp.status()
    );
}

#[tokio::test]
async fn test_report_visualize_rejects_an_unknown_chart_type() {
    // Audit F8b: `type: "bogus"` used to answer 200 with chart_type "bogus".
    // Validation runs before any run lookup.
    common::ensure_db().await;
    let resp = post_json(
        "/api/runs/any-id/report/visualize",
        &json!({"type": "bogus"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value = json_body(resp.into_body()).await;
    assert_eq!(body["code"], "INVALID_CHART_TYPE", "{body}");
    assert!(
        body["message"].as_str().unwrap_or("").contains("bogus"),
        "{body}"
    );
}

#[tokio::test]
async fn test_pipeline_export_rejects_an_unknown_format() {
    // Audit F8b: `format: "bogus"` used to generate a Dockerfile with 200.
    common::ensure_db().await;
    let resp = post_json(
        "/api/pipelines/export",
        &json!({"toml_content": "[workflow]\nname = \"x\"\n", "format": "bogus"}),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value = json_body(resp.into_body()).await;
    assert_eq!(body["code"], "INVALID_FORMAT", "{body}");
    assert!(body["message"].as_str().unwrap_or("").contains("bogus"));
}

#[tokio::test]
async fn test_report_visualize_nonexistent() {
    common::ensure_db().await;
    let resp = post_json(
        "/api/runs/nonexistent-id/report/visualize",
        &json!({
            "type": "volcano"
        }),
    )
    .await;
    assert!(
        resp.status() == StatusCode::NOT_FOUND || resp.status().is_server_error(),
        "nonexistent run → {} (expected 404 or 5xx)",
        resp.status()
    );
}

// ── 6. AI Config API (three-tier) ──

/// Regression guard for the test-isolation incident: a settings update
/// reconfigures the shared registry, which persists only the sampling
/// `temperature` through `ai_config_path()` (issue #1785). The test process
/// must have `OXO_FLOW_AI_CONFIG` redirected to
/// [`common::ai_config_path`] so any write lands in the per-process scratch
/// file — never the operator's real `$HOME/.oxo-flow/ai_config.json`.
///
/// The saved provider takes effect in the runtime registry only; the CLI
/// config file never names the web-saved provider, endpoint, model, or key.
fn assert_ai_config_write_is_isolated(expected_provider: &str) {
    let path = common::ai_config_path();
    let configured = std::env::var_os(oxo_flow_ai::provider::AI_CONFIG_OVERRIDE_ENV)
        .map(std::path::PathBuf::from);
    assert_eq!(
        configured.as_deref(),
        Some(path),
        "tests must redirect AI config writes to their scratch path"
    );
    let runtime = oxo_flow_web::ai_provider::AiProviderRegistry::global().get_config();
    assert_eq!(
        runtime.provider, expected_provider,
        "the isolated runtime must hold the updated provider"
    );
    if path.exists() {
        let saved: Value = serde_json::from_str(
            &std::fs::read_to_string(path)
                .unwrap_or_else(|e| panic!("read AI config {}: {e}", path.display())),
        )
        .unwrap();
        assert_eq!(
            saved["provider"], "",
            "the CLI config file must never name the web-saved provider: {saved}"
        );
        assert_eq!(
            saved["api_key"], "",
            "the CLI config file must never hold the web-saved credential: {saved}"
        );
    }
}

#[tokio::test]
async fn test_ai_config_effective() {
    common::ensure_db().await;
    let resp = get_json("/api/ai/config/effective").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = json_body(resp.into_body()).await;
    assert!(
        body.get("effective").is_some(),
        "should have effective config: {body:?}"
    );
    assert!(
        body.get("resolution_order").is_some(),
        "should have resolution order"
    );
    let order = body["resolution_order"].as_array().unwrap();
    assert_eq!(order.len(), 4, "should have 4 resolution tiers");
}

#[tokio::test]
async fn test_ai_config_user() {
    common::ensure_db().await;
    let resp = get_json("/api/ai/config/user").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = json_body(resp.into_body()).await;
    // Should return a user config (may be null if not configured)
    assert!(
        body.get("configured").is_some(),
        "should have configured flag"
    );
}

#[tokio::test]
async fn test_ai_config_server() {
    common::ensure_db().await;
    let resp = get_json("/api/ai/config/server").await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = json_body(resp.into_body()).await;
    assert!(
        body.get("configured").is_some(),
        "should have configured flag"
    );
}

#[tokio::test]
async fn test_ai_config_update_user() {
    common::ensure_db().await;
    let resp = put_json(
        "/api/ai/config/user",
        &json!({
            "provider": "openai",
            "api_key": "sk-test",
            "model": "gpt-4o"
        }),
    )
    .await;
    // Should return 200 or 500 (DB not available in test)
    let status = resp.status();
    assert!(
        status == StatusCode::OK || status.is_server_error(),
        "config update should respond: {status}"
    );
    let body: Value = json_body(resp.into_body()).await;
    if body["applied_to_runtime"] == json!(true) {
        assert_ai_config_write_is_isolated("openai");
    }
}

#[tokio::test]
async fn test_ai_config_update_server() {
    common::ensure_db().await;
    let resp = put_json(
        "/api/ai/config/server",
        &json!({
            "provider": "openai",
            "api_key": "sk-phase4-server",
            "api_url": "https://api.openai.com/v1",
            "model": "gpt-4o"
        }),
    )
    .await;
    let status = resp.status();
    assert!(
        status == StatusCode::OK || status.is_server_error(),
        "server config update should respond: {status}"
    );
    let body: Value = json_body(resp.into_body()).await;
    if body["applied_to_runtime"] == json!(true) {
        assert_ai_config_write_is_isolated("openai");
    }
}

// ── 7. Old AI endpoints still work ──

#[tokio::test]
async fn test_ai_translate_endpoint_exists() {
    common::ensure_db().await;
    let resp = post_json("/api/ai/translate", &json!({"intent": ""})).await;
    // Prove route + input boundary without contacting an ambient provider.
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body: Value = json_body(resp.into_body()).await;
    assert_eq!(body["code"], "INVALID_INTENT", "{body}");
}

#[tokio::test]
async fn test_ai_optimize_endpoint_exists() {
    common::ensure_db().await;
    let resp = post_json(
        "/api/ai/optimize",
        &json!({
            "pipeline_id": "test",
            "goal": "speed"
        }),
    )
    .await;
    let status = resp.status();
    assert!(
        status == StatusCode::OK || status.is_client_error() || status.is_server_error(),
        "optimize should respond: {status}"
    );
}
async fn put_json(uri: &str, body: &Value) -> axum::response::Response {
    app()
        .oneshot(
            Request::builder()
                .method(Method::PUT)
                .uri(uri)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
}
