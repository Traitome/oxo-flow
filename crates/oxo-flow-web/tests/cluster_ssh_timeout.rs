//! Issue #1790: every web cluster SSH call has an overall wall-clock deadline,
//! not just the TCP `ConnectTimeout`.
//!
//! A fake `ssh` on `PATH` records its pid and then `exec sleep 60`. The
//! `_with_timeout` entry points are called with a 300 ms deadline and must
//! return promptly with the structured timeout outcome while the fake ssh
//! child is gone.
//!
//! Process-global `PATH` and `FAKE_SSH_PIDLOG` are set once in this dedicated
//! binary (the `chat_provider_stall.rs` / `remote_launch_cancel.rs` pattern)
//! so the fake `ssh` is what every SSH call resolves to.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use oxo_flow_web::domains::clusters::remote::{
    pull_directory_with_timeout, remote_exec_with_timeout,
};
use oxo_flow_web::domains::clusters::service::probe_with_timeout;
use oxo_flow_web::domains::clusters::types::ClusterInfo;
use oxo_flow_web::infra::db::models::ClusterRow;
use oxo_flow_web::process_control::probe_alive;

/// Deadline used by every timeout assertion. Generous enough for the blocking
/// spawn task to start the fake ssh under a parallel test load, tiny next to
/// the production deadlines (30–600 s) so a missing timeout is unmistakable.
const DEADLINE: Duration = Duration::from_millis(1500);

/// The fake ssh logs `<pid> <remote command>` and then sleeps until killed.
const FAKE_SSH: &str = r#"#!/bin/sh
for last; do :; done
printf '%s %s\n' "$$" "$last" >> "$FAKE_SSH_PIDLOG"
exec sleep 60
"#;

struct FakeSsh {
    _scratch: tempfile::TempDir,
    pid_log: PathBuf,
}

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
        // The fake script uses `sleep` after `exec`; the liveness probe shells
        // out to `ps`. Restricting PATH keeps the host ssh unreachable.
        for tool in ["sleep", "ps"] {
            let target = find_in_path(tool, &original_path);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, tool_bin.join(tool)).expect("tool symlink");
            #[cfg(not(unix))]
            let _ = target;
        }

        let pid_log = scratch.path().join("ssh-pids.log");
        std::fs::write(&pid_log, "").expect("create pid log");
        let patched_path = format!("{}:{}", fake_bin.display(), tool_bin.display());
        // SAFETY: called once via OnceLock before any ssh subprocess is
        // spawned; tests in this binary read these variables only through
        // child processes after this point.
        unsafe {
            std::env::set_var("PATH", &patched_path);
            std::env::set_var("FAKE_SSH_PIDLOG", &pid_log);
        }
        FakeSsh {
            _scratch: scratch,
            pid_log,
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

/// The pid of the fake ssh invocation whose remote command contains `marker`.
fn fake_ssh_pid(marker: &str) -> i32 {
    let contents = std::fs::read_to_string(&fake_ssh().pid_log).expect("read pid log");
    contents
        .lines()
        .find_map(|line| {
            let (pid, cmd) = line.split_once(' ')?;
            cmd.contains(marker).then(|| pid.parse::<i32>().ok())?
        })
        .unwrap_or_else(|| panic!("no fake ssh pid logged for {marker:?}: {contents}"))
}

/// Wait until the process is gone (or a zombie, which `probe_alive` counts
/// as dead — the killed child may sit unreaped briefly on the tokio orphan
/// queue).
fn wait_until_dead(pid: i32) {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if !probe_alive(pid) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("fake ssh pid {pid} is still alive after the deadline");
}

fn cluster_row() -> ClusterRow {
    ClusterRow {
        id: "timeout-cluster".into(),
        name: "Timeout".into(),
        ssh_host: "fake.invalid".into(),
        ssh_port: 22,
        ssh_user: Some("bioinf".into()),
        ssh_key: None,
        scheduler: None,
        remote_dir: Some("/tmp/oxo-flow-runs".into()),
        enabled: true,
        created_at: String::new(),
    }
}

fn cluster_info() -> ClusterInfo {
    ClusterInfo {
        id: "timeout-cluster".into(),
        name: "Timeout".into(),
        ssh_host: "fake.invalid".into(),
        ssh_port: 22,
        ssh_user: Some("bioinf".into()),
        ssh_key: None,
        ssh_key_set: false,
        scheduler: None,
        remote_dir: None,
        enabled: true,
        created_at: String::new(),
    }
}

#[tokio::test]
async fn probe_times_out_with_a_structured_failure_and_kills_ssh() {
    // Arrange
    let _ = fake_ssh();
    let started = Instant::now();

    // Act
    let result = probe_with_timeout(&cluster_info(), DEADLINE).await;

    // Assert — fixed, sanitized message, no hostname, promptly returned.
    assert!(!result.ok);
    assert_eq!(result.error.as_deref(), Some("SSH probe timed out"));
    assert_eq!(result.hostname, None);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "probe must honour the deadline, took {:?}",
        started.elapsed()
    );
    wait_until_dead(fake_ssh_pid("hostname;"));
}

#[tokio::test]
async fn remote_exec_times_out_with_timed_out_and_kills_ssh() {
    // Arrange
    let _ = fake_ssh();
    let started = Instant::now();

    // Act
    let err = remote_exec_with_timeout(&cluster_row(), "marker-remote-exec", DEADLINE)
        .await
        .expect_err("a stalled ssh command must time out");

    // Assert
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "got: {err}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "remote_exec must honour the deadline, took {:?}",
        started.elapsed()
    );
    wait_until_dead(fake_ssh_pid("marker-remote-exec"));
}

#[tokio::test]
async fn pull_directory_times_out_and_kills_ssh() {
    // Arrange
    let _ = fake_ssh();
    let workdir = tempfile::tempdir().expect("workdir");
    let started = Instant::now();

    // Act
    let err = pull_directory_with_timeout(
        &cluster_row(),
        "/tmp/oxo-flow-runs/runs/run-timeout",
        workdir.path(),
        "run-timeout",
        DEADLINE,
    )
    .await
    .expect_err("a stalled result pull must time out");

    // Assert
    assert_eq!(err.kind(), std::io::ErrorKind::TimedOut, "got: {err}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "pull_directory must honour the deadline, took {:?}",
        started.elapsed()
    );
    wait_until_dead(fake_ssh_pid("mktemp -d"));
}
