//! A client disconnect on `POST /api/ai/translate/stream` must cancel the
//! in-flight generation and archive it (issue #1782).
//!
//! The SSE handler used to await `translate_intent` inside the
//! `async_stream::stream!` body: dropping the stream dropped the provider
//! future mid-flight, so the paid multi-round generation left no `ai_sessions`
//! record — unlike the chat SSE route, which cancels and archives. The handler
//! now runs generation on its own task with a cancel flag flipped by a
//! stream drop guard, and the orchestrator archives the cancelled run
//! (`outcome: "Failed"`, `cancelled by caller`) exactly once.
//!
//! Process-global environment + the process-wide AI registry → one test owns
//! them in its own binary. A scripted backend with one delayed turn proves
//! the cancellation path without any network or paid call.

use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures::StreamExt;
use oxo_flow_ai::provider::AiProvider;
use oxo_flow_ai::scripted::{ScriptedBackend, ScriptedTurn};
use oxo_flow_web::server;
use serde_json::json;
use tower::ServiceExt;

/// Valid minimal pipeline so, absent cancellation, the generation would
/// succeed — the archive must still be the cancelled failure, not a success.
const VALID_TOML: &str = "[workflow]\nname = \"cancelled-pipeline\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"fastqc\"\ninput = [\"{sample}.fastq.gz\"]\noutput = [\"qc/{sample}_fastqc.html\"]\nshell = \"fastqc {input} -o qc/\"\n";

fn set_test_env(key: &str, value: &str) {
    // SAFETY: this binary has one test; variables are set before any request
    // handler, provider client, or spawned task reads them.
    unsafe { std::env::set_var(key, value) };
}

/// Remove inherited AI credentials/policy so the scripted backend is the
/// only provider candidate this test can reach.
fn clear_inherited_ai_env() {
    for key in [
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        "CLAUDE_API_KEY",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_MODEL",
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "OPENAI_MODEL",
        "DEEPSEEK_API_KEY",
        "OLLAMA_HOST",
        "OXO_FLOW_AI_PROVIDER",
        "OXO_FLOW_AI_API_KEY",
        "OXO_FLOW_AI_API_URL",
        "OXO_FLOW_AI_MODEL",
        "OXO_FLOW_AI_MAX_TOKENS",
        "OXO_FLOW_AI_CONTEXT_TOKENS",
        "OXO_FLOW_AI_FALLBACK",
    ] {
        // SAFETY: same single-threaded setup window as `set_test_env`.
        unsafe { std::env::remove_var(key) };
    }
}

/// All session archives currently on disk, sorted by path.
fn archives(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .expect("archive dir")
        .filter_map(|entry| entry.ok().map(|e| e.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    paths.sort();
    paths
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_on_translate_sse_cancels_and_archives_exactly_once() {
    clear_inherited_ai_env();
    let scratch = tempfile::tempdir().expect("scratch");
    let sessions = scratch.path().join("sessions");
    std::fs::create_dir_all(&sessions).expect("scratch session dir");
    set_test_env("HOME", &scratch.path().to_string_lossy());
    set_test_env("OXO_FLOW_AI_SESSION_DIR", &sessions.to_string_lossy());

    // One slow turn: the generation is mid-provider-call when the stream is
    // dropped, so the cancel flag is set while the call is in flight.
    let backend = ScriptedBackend::new(vec![ScriptedTurn {
        content: Some(VALID_TOML.to_string()),
        delay_ms: 1500,
        ..Default::default()
    }]);
    oxo_flow_ai::AI.set_provider(AiProvider::Scripted(backend.clone()));

    let response = server::build_router("personal")
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/ai/translate/stream")
                .header("content-type", "application/json")
                .header("accept", "text/event-stream")
                .body(Body::from(
                    json!({"intent": "disconnect-cancel-sentinel pipeline"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .expect("router must answer");
    assert_eq!(response.status(), StatusCode::OK);

    // Read the opening frames, then wait until the provider call is actually
    // in flight (the scripted backend records a call before its delay), then
    // drop the body — the mid-generation client disconnect.
    let mut stream = response.into_body().into_data_stream();
    let first = tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("the SSE stream must emit its opening frames")
        .expect("stream must yield a chunk")
        .expect("chunk must be readable");
    let first_text = String::from_utf8_lossy(&first);
    assert!(
        first_text.contains("event: progress"),
        "expected a progress frame before disconnect, got: {first_text}"
    );
    let call_deadline = Instant::now() + Duration::from_secs(2);
    while backend.observed_calls().await.is_empty() && Instant::now() < call_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        backend.observed_calls().await.len(),
        1,
        "the generation must reach the provider before the test disconnects"
    );
    drop(stream);

    // Bounded poll for the single cancelled archive. The provider call is
    // still sleeping when the stream drops; the orchestrator archives the
    // cancelled run after it returns.
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut found = Vec::new();
    while Instant::now() < deadline {
        // Yield to the runtime so the spawned generation task can progress.
        tokio::time::sleep(Duration::from_millis(50)).await;
        found = archives(&sessions);
        if !found.is_empty() {
            break;
        }
    }
    assert_eq!(
        found.len(),
        1,
        "a disconnected translate stream must archive exactly one cancelled run, got {found:?}"
    );

    let raw = std::fs::read_to_string(&found[0]).expect("read archive");
    let saved: serde_json::Value = serde_json::from_str(&raw).expect("archive must be valid JSON");
    assert_eq!(saved["command"], json!("web-translate"), "archive: {saved}");
    assert_eq!(saved["outcome"], json!("Failed"), "archive: {saved}");
    assert_eq!(
        saved["error"],
        json!("cancelled by caller"),
        "the archive must record the cancellation reason: {saved}"
    );
    assert_eq!(
        saved["provider"],
        json!("scripted"),
        "the archive must name the provider: {saved}"
    );

    // No provider call after cancellation: exactly the one in-flight call.
    assert_eq!(
        backend.observed_calls().await.len(),
        1,
        "no provider call may happen after the client disconnect"
    );

    // Give a would-be double-archive a chance to land, then re-check.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        archives(&sessions).len(),
        1,
        "the cancelled run must be archived exactly once"
    );
}
