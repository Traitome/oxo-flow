//! Issue #1789: a remote-run launch that reports failure must best-effort
//! cancel the remote wrapper before the run row goes terminal.
//!
//! The remote wrapper is started detached (`setsid`/`nohup`) by the launch
//! command *before* ssh prints `launched`, so a non-zero exit or an ssh
//! transport error on the launch call does not mean the remote `oxo-flow
//! run` is absent. Both failure branches must issue the cancel command
//! (same script as `cancel_remote`) before `mark_failed` writes the terminal
//! row — otherwise a retry reuses `remote_dir` and collides with the
//! still-running wrapper.
//!
//! Process-global `PATH` and `FAKE_SSH_LOG` are set once in this dedicated
//! binary (the `chat_provider_stall.rs` pattern), so the fake `ssh` script is
//! what every SSH call resolves to. `PATH` is limited to the fake bin plus a
//! tool bin (symlinks to `tar`, `cat`, `rm`), so a scenario that removes the
//! fake ssh to force a spawn `io::Error` cannot fall through to the host's
//! real `/usr/bin/ssh` the way `execvp` does on `EACCES`.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use oxo_flow_web::domains::clusters::remote::{RunStaging, spawn_remote_run};
use oxo_flow_web::infra::db::models::ClusterRow;
use oxo_flow_web::infra::run_lease::RunMonitorGuard;

mod common;

/// Fake `ssh` script:
/// - logs the remote command (last argv) as one line into `$FAKE_SSH_LOG`;
/// - drains stdin only for the staging call (`tar -C … -xf -`, whose stdin is
///   a piped tar stream that closes when the copy is done); launch/cancel use
///   `Command::output()` which inherits stdin, so an unconditional `cat`
///   would hang when stdin never reaches EOF;
/// - for a `run-spawn-fail-*` run, the staging call deletes this script so
///   the *launch* `ssh` invocation fails to spawn with a genuine `io::Error`
///   (the `Err(e)` branch of `remote_exec`). The test restores the script
///   afterwards.
/// - for a cancel call (the remote command names `pkill`) prints the
///   confirmed marker and exits 0;
/// - for a launch call, prints `launched` and exits non-zero — exit 1 by
///   default, or 255 (ssh transport failure) when the run id carries
///   `ssh-transport-fail` — simulating a dropped channel after the detached
///   wrapper started.
const FAKE_SSH: &str = r#"#!/bin/sh
for last; do :; done
printf '%s\n' "$last" >> "$FAKE_SSH_LOG"
case "$last" in
  *"tar -C"*" -xf -"*)
    cat >/dev/null 2>/dev/null
    case "$last" in
      *run-spawn-fail-*) rm -f "$0" 2>/dev/null ;;
    esac
    exit 0
    ;;
esac
case "$last" in
  *pkill*) printf '%s\n' '__OXO_CANCEL_CONFIRMED__'; exit 0 ;;
esac
case "$last" in
  *run-ssh-transport-fail-*)
    printf '%s\n' launched
    printf '%s\n' 'ssh: connect to host hpc.invalid port 22: Connection reset by peer' >&2
    exit 255
    ;;
  *run-run-*)
    printf '%s\n' launched
    exit 1
    ;;
esac
exit 0
"#;

struct FakeSsh {
    scratch: tempfile::TempDir,
    ssh_log: PathBuf,
    ssh_path: PathBuf,
}

/// Locate an executable by name on the original `PATH`.
fn find_in_path(name: &str, path: &str) -> PathBuf {
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
        .unwrap_or_else(|| panic!("{name} must exist on the test PATH"))
}

fn fake_ssh() -> &'static FakeSsh {
    static FAKE: OnceLock<FakeSsh> = OnceLock::new();
    FAKE.get_or_init(|| {
        let scratch = tempfile::tempdir().expect("scratch tempdir");
        let fake_bin = scratch.path().join("bin");
        let tool_bin = scratch.path().join("toolbin");
        std::fs::create_dir_all(&fake_bin).expect("fake bin dir");
        std::fs::create_dir_all(&tool_bin).expect("tool bin dir");
        let ssh_path = fake_bin.join("ssh");
        std::fs::write(&ssh_path, FAKE_SSH).expect("write fake ssh");
        set_executable(&ssh_path);

        let original_path = std::env::var("PATH").unwrap_or_default();
        // The remote-run flow shells out only to `ssh` and `tar`; the fake
        // script itself needs `cat` and `rm`.
        for tool in ["tar", "cat", "rm"] {
            let target = find_in_path(tool, &original_path);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, tool_bin.join(tool)).expect("tool symlink");
            #[cfg(not(unix))]
            let _ = target;
        }

        let ssh_log = scratch.path().join("ssh.log");
        std::fs::write(&ssh_log, "").expect("create ssh log");
        let patched_path = format!("{}:{}", fake_bin.display(), tool_bin.display());
        // SAFETY: called once via OnceLock before any ssh subprocess is
        // spawned; the single test in this binary reads these variables only
        // through child processes after this point.
        unsafe {
            std::env::set_var("PATH", &patched_path);
            std::env::set_var("FAKE_SSH_LOG", &ssh_log);
        }
        FakeSsh {
            scratch,
            ssh_log,
            ssh_path,
        }
    })
}

fn set_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake ssh");
    }
}

/// Insert a queued run row for the remote dispatch.
async fn insert_queued_run(run_id: &str, workdir: &Path) {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    sqlx::query(
        "INSERT INTO runs (id, user_id, pipeline_snapshot, workflow_name, status, phase, pid, workdir, cluster_id, started_at, created_at)
         VALUES (?, 'default', '', 'remote-launch-cancel', 'queued', 'parsing', NULL, ?, 'cluster-1', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(run_id)
    .bind(workdir.to_string_lossy().to_string())
    .execute(pool)
    .await
    .unwrap();
}

async fn wait_for_terminal(run_id: &str) -> String {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    for _ in 0..200 {
        let status: Option<String> = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?")
            .bind(run_id)
            .fetch_optional(pool)
            .await
            .unwrap();
        if let Some(status) = status
            && matches!(status.as_str(), "failed" | "completed" | "cancelled")
        {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("run {run_id} never reached a terminal state");
}

/// Build a `ClusterRow` pointing at a synthetic host; the fake ssh never
/// resolves it.
fn cluster_row() -> ClusterRow {
    ClusterRow {
        id: "cluster-1".into(),
        name: "test".into(),
        ssh_host: "hpc.invalid".into(),
        ssh_port: 22,
        ssh_user: Some("bioinf".into()),
        ssh_key: None,
        scheduler: Some("slurm".into()),
        remote_dir: Some("oxo-flow-runs".into()),
        enabled: true,
        created_at: "2026-01-01T00:00:00Z".into(),
    }
}

fn staging(local_workdir: PathBuf) -> RunStaging {
    RunStaging {
        local_workdir,
        max_jobs: Some(1),
        config_overrides: Vec::new(),
        allow_protected_drift: false,
        provenance: false,
        keep_going: false,
        dry_run: false,
        samples: Vec::new(),
        targets: Vec::new(),
        max_memory_mb: 0,
        max_threads: 0,
    }
}

/// Run one launch-failure scenario and return (terminal status, the ssh log
/// lines that mention `run_id`, the `run_failed` event error).
async fn run_launch_failure(run_id: &str) -> (String, Vec<String>, String) {
    let fake = fake_ssh();
    let workdir = fake.scratch.path().join(format!("workdir-{run_id}"));
    std::fs::create_dir_all(&workdir).expect("workdir");
    std::fs::write(
        workdir.join("workflow.oxoflow"),
        "[workflow]\nname = \"t\"\n",
    )
    .expect("write workflow");

    common::ensure_db().await;
    insert_queued_run(run_id, &workdir).await;

    // Subscribe before spawning so the run_failed event is observed.
    let mut events = oxo_flow_web::sse::event_tx().subscribe();

    spawn_remote_run(
        run_id.to_string(),
        "default".to_string(),
        cluster_row(),
        staging(workdir),
        RunMonitorGuard::new(run_id),
    );

    let status = wait_for_terminal(run_id).await;

    let log = std::fs::read_to_string(&fake.ssh_log).expect("read ssh log");
    let lines: Vec<String> = log
        .lines()
        .filter(|l| l.contains(run_id))
        .map(str::to_string)
        .collect();

    let mut seen_failed_error: Option<String> = None;
    for _ in 0..50 {
        match events.try_recv() {
            Ok(ev) => {
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&ev.payload)
                    && v["type"] == "run_failed"
                    && v["data"]["run_id"] == run_id
                {
                    seen_failed_error = v["data"]["error"].as_str().map(str::to_string);
                    break;
                }
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    let error = seen_failed_error.expect("run_failed event must be broadcast");
    (status, lines, error)
}

#[test]
fn launch_failures_cancel_the_remote_wrapper_before_mark_failed() {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");

    // Scenario 1: the launch call prints `launched` then exits 1 (ssh channel
    // dropped after the detached wrapper started).
    let (status, lines, error) = rt.block_on(run_launch_failure("run-launch-cancel-1"));
    assert_eq!(status, "failed", "launch failure must fail the row");
    assert!(
        lines.iter().any(|l| l.contains("pkill")),
        "a launch failure must issue the remote cancel script: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("run-run-launch-cancel-1.sh")),
        "the launch call itself must have been attempted: {lines:?}"
    );
    let cancel_pos = lines
        .iter()
        .position(|l| l.contains("pkill"))
        .expect("cancel command logged");
    let launch_pos = lines
        .iter()
        .position(|l| l.contains("setsid"))
        .expect("launch command logged");
    assert!(
        cancel_pos > launch_pos,
        "cancel must follow the launch attempt: {lines:?}"
    );
    assert!(
        error.contains("remote launch failed (1)"),
        "the original launch failure message must be kept: {error}"
    );

    // Scenario 2: the ssh transport fails (exit 255) during launch.
    let (status, lines, error) = rt.block_on(run_launch_failure("run-ssh-transport-fail-1"));
    assert_eq!(status, "failed");
    assert!(
        lines.iter().any(|l| l.contains("pkill")),
        "an ssh transport failure at launch must still cancel: {lines:?}"
    );
    assert!(
        error.contains("remote launch failed (255)"),
        "the original launch failure message must be kept: {error}"
    );

    // Scenario 3: the launch `ssh` cannot even spawn (an I/O error on the
    // `Err(e)` branch): the fake ssh deleted itself during staging, and the
    // restricted PATH holds no other ssh. The best-effort cancel cannot spawn
    // either (logged and ignored), and the row still carries the original
    // launch failure message.
    let (status, lines, error) = rt.block_on(run_launch_failure("run-spawn-fail-1"));
    let fake = fake_ssh();
    std::fs::write(&fake.ssh_path, FAKE_SSH).expect("restore fake ssh");
    set_executable(&fake.ssh_path);
    assert_eq!(status, "failed");
    assert!(
        error.contains("remote launch ssh failed"),
        "the original launch failure message must be kept: {error}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("setsid")),
        "the launch ssh never spawned in this scenario: {lines:?}"
    );
}
