//! `oxo-flow-web --frontend-dir DIR` serves the SPA from `DIR` (issue #1889).
//!
//! The flag was parsed by clap and silently dropped: only the
//! `OXO_FLOW_FRONTEND_DIR` / `FRONTEND_DIR` env vars influenced resolution.
//! These black-box tests spawn the real `oxo-flow-web` binary and check:
//!
//! 1. `--frontend-dir` wins over a *different* `OXO_FLOW_FRONTEND_DIR`
//!    (index HTML and `/assets/<file>` both come from the flag directory);
//! 2. a missing/unbuilt directory logs a warning naming the resolved path
//!    and the `make frontend-build` / `npm run build` remedy instead of
//!    serving the fallback page silently;
//! 3. a `/assets/...` miss logs a warning naming the resolved assets dir.

mod common;

use common::{WebServer, free_port, spawn_web_server_with_args, workspace_bin};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Write a minimal built SPA into `dir`, tagged so tests can tell which
/// directory served it.
fn write_built_spa(dir: &Path, marker: &str) {
    std::fs::create_dir_all(dir.join("assets")).expect("mkdir assets");
    let html = format!(
        "<!doctype html><html><head><script type=\"module\" src=\"./assets/app.js\"></script></head><body>{marker}</body></html>"
    );
    std::fs::write(dir.join("index.html"), html).expect("write index.html");
    std::fs::write(
        dir.join("assets/app.js"),
        format!("console.log({marker:?});"),
    )
    .expect("write asset");
}

fn log_contains(server: &WebServer, needle: &str) -> bool {
    std::fs::read_to_string(&server.log_path)
        .map(|log| log.contains(needle))
        .unwrap_or(false)
}

/// Poll the server log until `needle` appears (the SPA index is loaded
/// lazily on the first `/` request, so the warning lands after that).
async fn wait_for_log(server: &WebServer, needle: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if log_contains(server, needle) {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// `--frontend-dir` outranks `OXO_FLOW_FRONTEND_DIR` for both the index HTML
/// and `/assets` serving.
#[tokio::test]
async fn frontend_dir_flag_beats_env_for_index_and_assets() {
    let root = tempfile::tempdir().expect("tempdir");
    let flag_dir = root.path().join("flag-frontend");
    let env_dir = root.path().join("env-frontend");
    write_built_spa(&flag_dir, "FROM_FLAG_DIR");
    write_built_spa(&env_dir, "FROM_ENV_DIR");

    let port = free_port();
    let server = spawn_web_server_with_args(
        root.path(),
        port,
        &[
            ("OXO_FLOW_FRONTEND_DIR", env_dir.to_str().unwrap()),
            ("OXO_FLOW_DISABLE_RATE_LIMIT", "1"),
        ],
        &["--frontend-dir", flag_dir.to_str().unwrap()],
    );
    let client = reqwest::Client::new();

    let index = client
        .get(format!("{}/", server.base))
        .send()
        .await
        .expect("GET /")
        .text()
        .await
        .expect("index body");
    assert!(
        index.contains("FROM_FLAG_DIR"),
        "--frontend-dir must win over OXO_FLOW_FRONTEND_DIR; got: {index}"
    );
    assert!(
        !index.contains("FROM_ENV_DIR"),
        "env frontend dir must not shadow the flag; got: {index}"
    );

    let asset = client
        .get(format!("{}/assets/app.js", server.base))
        .send()
        .await
        .expect("GET /assets/app.js");
    assert_eq!(asset.status(), reqwest::StatusCode::OK);
    let asset_body = asset.text().await.expect("asset body");
    assert!(
        asset_body.contains("FROM_FLAG_DIR"),
        "assets must come from the flag directory: {asset_body}"
    );
}

/// A `/assets/...` request for a file missing from a valid build logs a
/// warning naming the request path, the resolved assets directory, and the
/// build remedy, and still answers 404.
#[tokio::test]
async fn missing_asset_request_logs_warning_with_resolved_path_and_remedy() {
    let root = tempfile::tempdir().expect("tempdir");
    let flag_dir = root.path().join("flag-frontend");
    write_built_spa(&flag_dir, "FROM_FLAG_DIR");

    let port = free_port();
    let server = spawn_web_server_with_args(
        root.path(),
        port,
        &[("OXO_FLOW_DISABLE_RATE_LIMIT", "1")],
        &["--frontend-dir", flag_dir.to_str().unwrap()],
    );
    let client = reqwest::Client::new();

    // Prime the index so the (lazy, once-per-process) index load has run.
    let _ = client.get(format!("{}/", server.base)).send().await;

    let resp = client
        .get(format!("{}/assets/does-not-exist-HASH.js", server.base))
        .send()
        .await
        .expect("GET missing asset");
    assert_eq!(resp.status(), reqwest::StatusCode::NOT_FOUND);

    let resolved = flag_dir.join("assets/does-not-exist-HASH.js");
    let saw_warning = wait_for_log(
        &server,
        &resolved.display().to_string(),
        Duration::from_secs(5),
    )
    .await;
    let log = std::fs::read_to_string(&server.log_path).unwrap_or_default();
    assert!(
        saw_warning && log.contains("make frontend-build") && log.contains("npm run build"),
        "missing asset must log the resolved file path and the remedy; log: {log}"
    );
}

/// When no usable build exists anywhere (flag/env point at a missing dir and
/// no compile-time assets), the server serves the `SPA not built` fallback
/// AND logs a warning naming the resolved path, the source, and the remedy.
#[tokio::test]
async fn missing_frontend_dir_logs_warning_and_serves_fallback() {
    let root = tempfile::tempdir().expect("tempdir");
    let missing_dir = root.path().join("no-such-frontend");

    let port = free_port();
    let server = spawn_web_server_with_args(
        root.path(),
        port,
        &[("OXO_FLOW_DISABLE_RATE_LIMIT", "1")],
        &["--frontend-dir", missing_dir.to_str().unwrap()],
    );
    let client = reqwest::Client::new();

    let index = client
        .get(format!("{}/", server.base))
        .send()
        .await
        .expect("GET /")
        .text()
        .await
        .expect("index body");
    assert!(
        index.contains("SPA not built"),
        "a missing frontend dir serves the actionable fallback: {index}"
    );

    let expected_index = missing_dir.join("index.html");
    let saw = wait_for_log(
        &server,
        &expected_index.display().to_string(),
        Duration::from_secs(5),
    )
    .await;
    let log = std::fs::read_to_string(&server.log_path).unwrap_or_default();
    assert!(
        saw,
        "warning must name the resolved index path {}; log: {log}",
        expected_index.display()
    );
    assert!(
        log.contains("make frontend-build") || log.contains("npm run build"),
        "warning must name the remedy; log: {log}"
    );
    assert!(
        log.contains("--frontend-dir"),
        "warning must name the resolution source; log: {log}"
    );
}

/// The legacy `FRONTEND_DIR` env var still works when neither the flag nor
/// `OXO_FLOW_FRONTEND_DIR` is set.
#[tokio::test]
async fn legacy_frontend_dir_env_still_serves_the_spa() {
    // `spawn_web_server` always pins OXO_FLOW_FRONTEND_DIR to a missing dir;
    // the legacy var only applies with OXO_FLOW_FRONTEND_DIR truly unset, so
    // spawn directly here (mirroring the harness's env isolation).
    let root = tempfile::tempdir().expect("tempdir");
    let legacy_dir = root.path().join("legacy-frontend");
    write_built_spa(&legacy_dir, "FROM_LEGACY_ENV");

    let port = free_port();
    let log_path = root.path().join("legacy-web.log");
    let log_file = std::fs::File::create(&log_path).expect("create log");
    let child = Command::new(workspace_bin("oxo-flow-web"))
        .current_dir(root.path())
        .env("OXO_FLOW_BIN", workspace_bin("oxo-flow"))
        .env("OXO_FLOW_HOST", "127.0.0.1")
        .env("OXO_FLOW_PORT", port.to_string())
        .env("OXO_FLOW_DISABLE_RATE_LIMIT", "1")
        .env("FRONTEND_DIR", legacy_dir.to_str().unwrap())
        .env_remove("OXO_FLOW_FRONTEND_DIR")
        .env_remove("RUST_LOG")
        .stdout(Stdio::from(log_file.try_clone().unwrap()))
        .stderr(Stdio::from(log_file))
        .spawn()
        .expect("spawn oxo-flow-web");
    // Kills and reaps the child no matter how this test exits.
    let _guard = ChildGuard(child);

    let base = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(60);
    let client = reqwest::Client::new();
    loop {
        if client
            .get(format!("{base}/api/health"))
            .send()
            .await
            .is_ok()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "server did not become ready; log: {}",
            std::fs::read_to_string(&log_path).unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    let index = client
        .get(format!("{base}/"))
        .send()
        .await
        .expect("GET /")
        .text()
        .await
        .expect("index body");
    assert!(
        index.contains("FROM_LEGACY_ENV"),
        "FRONTEND_DIR must serve the SPA when OXO_FLOW_FRONTEND_DIR is unset: {index}"
    );
}

/// RAII wrapper that kills the spawned child on drop (test-local so the
/// shared harness is untouched).
struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
