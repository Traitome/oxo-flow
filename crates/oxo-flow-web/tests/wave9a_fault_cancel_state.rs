//! Issue #1799: a storage failure on `is_run_cancelled` must fail SAFE —
//! never "not cancelled".
//!
//! - Local executor: unknown cancel state during the spawn-retry loop aborts
//!   the spawn (the CLI is never invoked; the row is left for lease
//!   reconciliation).
//! - Remote dispatch: unknown cancel state after staging refuses to launch
//!   the wrapper; unknown cancel state during polling tears the remote
//!   wrapper down (`pkill` cancel script) instead of continuing to poll.
//!
//! Dedicated binary: the process-global storage backend is a delegating
//! fault wrapper installed once, `OXO_FLOW_BIN` points at a stub CLI, and
//! the remote scenarios use a fake `ssh` on a patched `PATH` (the
//! `remote_launch_cancel.rs` recipe). Knob use is serialized by
//! [`KNOB_LOCK`].

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use oxo_flow_web::domains::clusters::remote::{RunStaging, remote_cluster_of, spawn_remote_run};
use oxo_flow_web::executor::{RunInvocation, spawn_background_run_with_args};
use oxo_flow_web::infra::db::models::ClusterRow;
use oxo_flow_web::infra::run_lease::RunMonitorGuard;

// Only `db_url` is used by fault-wrapper binaries; the wrapper installs
// the backend itself, so the remaining harness helpers are unlinked.
#[allow(dead_code)]
mod common;
#[path = "common/fault_backend.rs"]
mod fault_backend;

use fault_backend::{FAULT_MESSAGE, FailMode};

/// The installed fault backend is process-global; serialize knob use.
static KNOB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Fake `ssh`: logs the remote command (last argv) to `$FAKE_SSH_LOG`;
/// drains stdin for the staging call (`tar -C ... -xf -`); confirms the
/// cancel script; prints `launched` and exits 0 for the launch call.
const FAKE_SSH: &str = r#"#!/bin/sh
for last; do :; done
printf '%s\n' "$last" >> "$FAKE_SSH_LOG"
case "$last" in
  *"tar -C"*" -xf -"*)
    cat >/dev/null 2>/dev/null
    exit 0
    ;;
esac
case "$last" in
  *pkill*) printf '%s\n' '__OXO_CANCEL_CONFIRMED__'; exit 0 ;;
esac
printf '%s\n' launched
exit 0
"#;

struct FakeSsh {
    scratch: tempfile::TempDir,
    ssh_log: PathBuf,
}

fn set_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake ssh");
    }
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
        // The remote flow shells out only to `ssh` and `tar`; the fake
        // script itself needs `cat`. `sh` must stay resolvable because
        // this PATH patch is process-global and outlives `fake_ssh()`: the
        // local-spawn tests in this binary start the wrapper with
        // `Command::new("sh")` and may run after a remote test has already
        // patched PATH (issue #1909).
        for tool in ["tar", "cat", "rm", "sh"] {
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
        // spawned; every test only reaches child processes after this point.
        unsafe {
            std::env::set_var("PATH", &patched_path);
            std::env::set_var("FAKE_SSH_LOG", &ssh_log);
        }
        FakeSsh { scratch, ssh_log }
    })
}

struct StubEnv {
    stub: PathBuf,
    record: PathBuf,
    workdir_root: PathBuf,
}

/// Write the stub CLI and pin `OXO_FLOW_BIN` at it once per process. The
/// stub records its argv and exits 0.
fn stub_env() -> &'static StubEnv {
    static STUB: OnceLock<StubEnv> = OnceLock::new();
    STUB.get_or_init(|| {
        let root =
            std::env::temp_dir().join(format!("oxo-w9a-cancel-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create stub root");
        let stub = root.join("oxo-flow-stub");
        let record = root.join("argv.txt");
        let script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 0\n",
            record.display()
        );
        std::fs::write(&stub, script).expect("write stub");
        set_executable(&stub);
        // SAFETY: called once via OnceLock before any spawn test runs in
        // this dedicated binary; the knob is process-global.
        unsafe {
            std::env::set_var("OXO_FLOW_BIN", &stub);
            for name in [
                "OXO_FLOW_WEB_SANDBOX",
                "OXO_FLOW_WEB_ISOLATION",
                "OXO_FLOW_WEB_RLIMIT_CPU_SECS",
                "OXO_FLOW_WEB_RLIMIT_NPROC",
                "OXO_FLOW_TEST_SPAWN_FAIL",
                "OXO_FLOW_ENV_PASSTHROUGH",
            ] {
                std::env::remove_var(name);
            }
        }
        StubEnv {
            stub,
            record,
            workdir_root: root,
        }
    })
}

/// Thread-local log capture (current-thread `#[tokio::test]` polls the
/// awaited task on this same thread).
#[derive(Clone, Default)]
struct CapturedLog(Arc<Mutex<Vec<u8>>>);

impl CapturedLog {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("log lock")).to_string()
    }
}

impl Write for CapturedLog {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log lock").extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CapturedLog {
    type Writer = CapturedLog;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

fn capture_subscriber(captured: &CapturedLog) -> impl tracing::Subscriber + Send + Sync {
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .with_writer(captured.clone())
        .finish()
}

async fn insert_run_row(pool: &sqlx::SqlitePool, run_id: &str, status: &str, workdir: &Path) {
    sqlx::query(
        "INSERT INTO runs (id, user_id, pipeline_snapshot, workflow_name, status, phase, pid, \
         workdir, started_at, created_at) \
         VALUES (?, 'default', '', 'cancel-state-test', ?, 'executing', NULL, ?, \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(run_id)
    .bind(status)
    .bind(workdir.to_string_lossy().to_string())
    .execute(pool)
    .await
    .expect("insert run row");
}

async fn run_row(pool: &sqlx::SqlitePool, run_id: &str) -> Option<(String, Option<i64>)> {
    sqlx::query_as("SELECT status, pid FROM runs WHERE id = ?")
        .bind(run_id)
        .fetch_optional(pool)
        .await
        .expect("read run row")
}

async fn wait_for_log_text(captured: &CapturedLog, needle: &str, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !captured.text().contains(needle) {
        assert!(
            Instant::now() < deadline,
            "{what}: log never contained {needle:?}: {}",
            captured.text()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn wait_for_status(pool: &sqlx::SqlitePool, run_id: &str, want: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some((status, _pid)) = run_row(pool, run_id).await
            && status == want
        {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} never reached status {want}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn cluster_row() -> ClusterRow {
    ClusterRow {
        id: "w9a-cluster".into(),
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

fn ssh_lines(fake: &FakeSsh, run_id: &str) -> Vec<String> {
    let log = std::fs::read_to_string(&fake.ssh_log).expect("read ssh log");
    log.lines()
        .filter(|line| line.contains(run_id))
        .map(str::to_string)
        .collect()
}

#[tokio::test]
async fn local_spawn_aborts_when_cancel_state_is_unknown() {
    let _lock = KNOB_LOCK.lock().await;
    let stub = stub_env();
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();

    let workdir = stub.workdir_root.join("local-abort");
    std::fs::create_dir_all(&workdir).expect("create workdir");
    // The healthy-control test shares the stub record file; clear it under
    // the lock so its existence only reflects THIS spawn.
    let _ = std::fs::remove_file(&stub.record);
    insert_run_row(pool, "w9a-local-unknown", "queued", &workdir).await;

    // Fault: every cancel-state read errors.
    handle.fail_is_run_cancelled(FailMode::Always);

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    let _ = &stub.stub;
    spawn_background_run_with_args(
        "w9a-local-unknown".to_string(),
        "default".to_string(),
        "none".to_string(),
        "local".to_string(),
        Some(workdir.clone()),
        RunInvocation {
            cli_args: vec!["run".into()],
            memory_limit_mb: 0,
            monitor: RunMonitorGuard::new("w9a-local-unknown"),
        },
    );

    wait_for_log_text(
        &captured,
        "cancel state unknown during spawn retries",
        "local spawn abort",
    )
    .await;
    // Give a late spawn every chance to appear; the abort happened before
    // `cmd.spawn()` so the stub must NEVER have been invoked.
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(
        !stub.record.exists(),
        "the CLI stub was invoked despite unknown cancel state"
    );
    assert!(
        oxo_flow_web::process_control::pgid("w9a-local-unknown").is_none(),
        "no process group may be registered for an aborted spawn"
    );
    let (status, pid) = run_row(pool, "w9a-local-unknown")
        .await
        .expect("run row survives");
    assert_eq!(
        status, "running",
        "the abort must not fabricate a terminal state — the lease reaper reconciles"
    );
    assert!(
        pid.is_none(),
        "no pid may be persisted for an aborted spawn"
    );
    let logged = captured.text();
    assert!(
        logged.contains("aborting spawn"),
        "the abort must be logged: {logged}"
    );
    assert!(
        logged.contains(FAULT_MESSAGE),
        "the storage error detail must be logged: {logged}"
    );

    handle.clear_all();
}

#[tokio::test]
async fn local_spawn_still_runs_when_cancel_state_is_healthy() {
    let _lock = KNOB_LOCK.lock().await;
    let stub = stub_env();
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();

    let workdir = stub.workdir_root.join("local-healthy");
    std::fs::create_dir_all(&workdir).expect("create workdir");
    insert_run_row(pool, "w9a-local-healthy", "queued", &workdir).await;
    let _ = std::fs::remove_file(&stub.record);

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    spawn_background_run_with_args(
        "w9a-local-healthy".to_string(),
        "default".to_string(),
        "none".to_string(),
        "local".to_string(),
        Some(workdir.clone()),
        RunInvocation {
            cli_args: vec!["run".into(), "workflow.oxoflow".into()],
            memory_limit_mb: 0,
            monitor: RunMonitorGuard::new("w9a-local-healthy"),
        },
    );

    wait_for_status(pool, "w9a-local-healthy", "completed").await;
    assert!(
        stub.record.exists(),
        "the stub CLI must be invoked on the healthy path: {}",
        captured.text()
    );
    let argv = std::fs::read_to_string(&stub.record).expect("read stub record");
    assert!(argv.contains("workflow.oxoflow"), "argv recorded: {argv}");
}

#[tokio::test]
async fn remote_dispatch_refuses_to_launch_when_cancel_state_is_unknown_after_staging() {
    let _lock = KNOB_LOCK.lock().await;
    let fake = fake_ssh();
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();

    let workdir = fake.scratch.path().join("remote-stage-unknown");
    std::fs::create_dir_all(&workdir).expect("workdir");
    std::fs::write(
        workdir.join("workflow.oxoflow"),
        "[workflow]\nname = \"t\"\n",
    )
    .expect("write workflow");
    insert_run_row(pool, "w9a-remote-stage", "queued", &workdir).await;

    // Fault: the cancel-state check after staging errors.
    handle.fail_is_run_cancelled(FailMode::Always);

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    spawn_remote_run(
        "w9a-remote-stage".to_string(),
        "default".to_string(),
        cluster_row(),
        staging(workdir),
        RunMonitorGuard::new("w9a-remote-stage"),
    );

    wait_for_log_text(
        &captured,
        "cancel state unknown after staging",
        "remote staging guard",
    )
    .await;
    // Let the unregister happen if it has not already.
    let deadline = Instant::now() + Duration::from_secs(5);
    while remote_cluster_of("w9a-remote-stage").is_some() {
        assert!(
            Instant::now() < deadline,
            "the staging-refuse path must unregister the remote run"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;

    let lines = ssh_lines(fake, "w9a-remote-stage");
    assert!(
        lines.iter().any(|l| l.contains("tar -C")),
        "staging must have happened before the guard: {lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|l| l.contains("setsid") || l.contains("nohup")),
        "unknown cancel state must refuse to launch the wrapper: {lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("pkill")),
        "no wrapper was launched, so no cancel script is expected: {lines:?}"
    );
    let (status, _) = run_row(pool, "w9a-remote-stage")
        .await
        .expect("run row survives");
    assert_eq!(
        status, "running",
        "the refuse path must not fabricate a terminal state"
    );
    let logged = captured.text();
    assert!(
        logged.contains("refusing to launch"),
        "the refusal must be logged: {logged}"
    );
    assert!(
        logged.contains(FAULT_MESSAGE),
        "the storage error detail must be logged: {logged}"
    );

    handle.clear_all();
}

#[tokio::test]
async fn remote_poll_loop_cancels_the_wrapper_when_cancel_state_is_unknown() {
    let _lock = KNOB_LOCK.lock().await;
    let fake = fake_ssh();
    let (handle, pool) = fault_backend::install_once(common::db_url()).await;
    handle.clear_all();

    let workdir = fake.scratch.path().join("remote-poll-unknown");
    std::fs::create_dir_all(&workdir).expect("workdir");
    std::fs::write(
        workdir.join("workflow.oxoflow"),
        "[workflow]\nname = \"t\"\n",
    )
    .expect("write workflow");
    insert_run_row(pool, "w9a-remote-poll", "queued", &workdir).await;

    // Call 1 (after staging) succeeds (row is running → not cancelled);
    // call 2 (top of the poll loop) errors.
    handle.fail_is_run_cancelled(FailMode::Nth(2));

    let captured = CapturedLog::default();
    let subscriber = capture_subscriber(&captured);
    let _guard = tracing::subscriber::set_default(subscriber);

    spawn_remote_run(
        "w9a-remote-poll".to_string(),
        "default".to_string(),
        cluster_row(),
        staging(workdir),
        RunMonitorGuard::new("w9a-remote-poll"),
    );

    wait_for_log_text(
        &captured,
        "cancel state unknown during polling",
        "remote poll guard",
    )
    .await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while remote_cluster_of("w9a-remote-poll").is_some() {
        assert!(
            Instant::now() < deadline,
            "the poll-loop guard must unregister the remote run"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;

    let lines = ssh_lines(fake, "w9a-remote-poll");
    let launch_pos = lines
        .iter()
        .position(|l| l.contains("setsid") || l.contains("nohup"))
        .unwrap_or_else(|| panic!("the wrapper must have been launched: {lines:?}"));
    let cancel_pos = lines
        .iter()
        .position(|l| l.contains("pkill"))
        .unwrap_or_else(|| panic!("unknown cancel state must cancel the wrapper: {lines:?}"));
    assert!(
        cancel_pos > launch_pos,
        "the cancel script must follow the launch: {lines:?}"
    );
    let (status, _) = run_row(pool, "w9a-remote-poll")
        .await
        .expect("run row survives");
    assert_eq!(
        status, "running",
        "cancelling the wrapper must not fabricate a terminal state"
    );
    let logged = captured.text();
    assert!(
        logged.contains("cancelling the remote wrapper"),
        "the cancel outcome must be logged: {logged}"
    );
    assert!(
        logged.contains(FAULT_MESSAGE),
        "the storage error detail must be logged: {logged}"
    );

    handle.clear_all();
}
