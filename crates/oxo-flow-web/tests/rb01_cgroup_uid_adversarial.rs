//! Two-tenant adversarial suite for the cgroup v2 + per-run-uid isolation
//! composition (issue #1520 OPT-20 prototype, the
//! `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` mechanism).
//!
//! Tenant A submits workflows through the REAL web spawn path
//! (`POST /api/runs` → `spawn_background_run_with_args` → `sh -c`
//! exit-code wrapper → `setpriv --reuid …` (with a root `pre_exec`
//! cgroup migration) → engine binary) while tenant B runs live workflows. The suite proves, per
//! dimension the mode claims:
//!
//! | Dimension | Probe (run inside the composition) | Asserted |
//! |---|---|---|
//! | Per-run dedicated uid | `id -u` | A ≠ B ≠ server (root), ≠ 0 |
//! | Cross-tenant fs read | `cat <B workdir>/probe-results.txt` | denied (control: LEAKED) |
//! | Cross-tenant fs list | `ls <B workdir>` | denied (control: LISTED) |
//! | Cross-tenant signals | `kill -0 <B's live pid>` | denied (control: SIGNALLED) |
//! | Signals to the server | `kill -0 <server pid>` | denied (control: SIGNALLED) |
//! | Memory-charge partitioning | 128 MiB spike under a 32 MiB `memory.max` | OOM inside A's cgroup only; B completes; `memory.events.oom_kill >= 1` |
//! | cgroup placement | `cat /proc/self/cgroup` + `memory.max` | the run's own cgroup carries the limit |
//! | Scratch/home confinement | `$HOME`, `$TMPDIR` | per-run dirs inside the workdir |
//! | `RLIMIT_NPROC` inheritance | `ulimit -u` | the configured knob (now per-tenant: each uid's own budget) |
//! | Exit-code wrapper | run whose CLI exits 7 | run recorded `failed` |
//! | Fail-closed refusal | unusable `OXO_FLOW_CGROUP_ROOT` | run failed, reason logged, no CLI executed, quota released |
//! | Symlink-planted retry (BLOCKER B1) | rule plants `.run-home -> /etc`; retry re-runs setup as root | retry refused, `/etc` untouched, no CLI executed |
//! | Symlinked workdir top-level | userns-predecessor case: workdir replaced by `-> /etc` | setup AND the real retry refuse (no root write into the target) |
//! | Symlinked `.exit-code` | rule plants `-> tenant B victim file`, exits 0 | root wrapper refuses (noclobber); victim unchanged |
//! | Symlinked `execution.log` | rule plants `-> victim file`; retry opens the log as root | retry refused; victim unchanged |
//! | Symlinked `metrics.jsonl` | rule plants `-> victim file`; sampler ticks | sampler refuses; victim unchanged |
//! | Symlinked `execution.log` READ | `GET /api/runs/{id}/logs` as the owner | victim bytes NOT returned |
//! | Symlinked `checkpoint.json` READ | `GET /api/runs/{id}/status` as the owner | victim marker NOT surfaced (structured 400) |
//! | Symlinked `.oxo-flow` INTERMEDIATE | rule replaces the directory with `-> <victim .oxo-flow>` | /status, /nodes/{rule}/tail, /repair, /provenance-verify, WES GetRun never surface the victim markers |
//! | Symlinked declared output | rule plants `out.txt -> <victim file>` | file download and `?path=.` zip never contain the marker |
//! | Intermediate dir swapped mid-zip | rule leaves a real `aaa/`; it is replaced by `-> <victim dir>` before/during the request | zip + single-file never contain the marker |
//! | Cancel + teardown | POST cancel on tenant B | no survivor, cgroup removed, uid released and reused |
//!
//! Non-vacuity: the SAME probe stub first runs with the mode OFF (control)
//! and every probe LEAKS — a regression that removes the composition flips
//! the assertions back to a leak.
//!
//! ## Privilege contract of the suite
//!
//! Unlike the namespace suite (which deliberately ran as uid 1000 because
//! root trivially passes userns), THIS mode's contract is a root server:
//! the probe requires euid 0. The tenants remain unprivileged — the run
//! uid comes from a reserved pool and must not be root, which the suite
//! asserts. Run the built test binary under `sudo` on a prepared host:
//!
//! ```bash
//! sudo env OXO_FLOW_BIN=<engine-or-stub> <test binary> --nocapture --test-threads=1
//! ```
//!
//! One test per binary: the harness mutates process-global environment
//! (`OXO_FLOW_WORKSPACE`, `OXO_FLOW_BIN`, the isolation knobs), so a second
//! parallel test would race these `set_var` calls.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use oxo_flow_web::server;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use tower::ServiceExt;

mod common;

/// The uid pool this suite reserves for itself. Adjusted per host only via
/// the passwd-collision skip below.
const SUITE_POOL: (u32, u32) = (24801, 24805);

/// Probe everything the mode's contract needs; skip the suite (with the
/// named reason) when the host cannot honor it — same convention as the
/// PostgreSQL tests.
fn probe_cgroup_uid() -> Result<(), String> {
    let euid = unsafe { nix::libc::geteuid() };
    if euid != 0 {
        return Err(format!(
            "suite must run as root (euid 0, the mode's documented privilege contract); \
             this process has euid {euid}"
        ));
    }
    if !std::path::Path::new("/sys/fs/cgroup/cgroup.controllers").is_file() {
        return Err("no cgroup v2 unified hierarchy at /sys/fs/cgroup".to_string());
    }
    let out = std::process::Command::new("setpriv")
        .args([
            "--reuid",
            "1",
            "--regid",
            "1",
            "--clear-groups",
            "--",
            "true",
        ])
        .output()
        .map_err(|e| format!("setpriv could not be executed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "setpriv probe failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    if passwd_has_any(SUITE_POOL) {
        return Err(format!(
            "suite pool {}-{} collides with existing accounts on this host; adjust \
             SUITE_POOL",
            SUITE_POOL.0, SUITE_POOL.1
        ));
    }
    Ok(())
}

/// True when any uid in the inclusive range is an /etc/passwd account.
fn passwd_has_any(range: (u32, u32)) -> bool {
    let Ok(text) = std::fs::read_to_string("/etc/passwd") else {
        return false;
    };
    text.lines().any(|line| {
        line.split(':')
            .nth(2)
            .and_then(|f| f.trim().parse::<u32>().ok())
            .is_some_and(|uid| uid >= range.0 && uid <= range.1)
    })
}

/// `(uid, gid, mode)` of a host path — used to prove a refused setup left
/// a sensitive path untouched.
fn host_state(path: &std::path::Path) -> (u32, u32, u32) {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = std::fs::metadata(path).expect("host path stat");
    (meta.uid(), meta.gid(), meta.permissions().mode() & 0o7777)
}

fn server_uid() -> String {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Host pid of the first live process whose command line contains `needle`.
fn find_pid_with(needle: &str) -> Option<u32> {
    let out = std::process::Command::new("ps")
        .args(["-e", "-o", "pid=,args="])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse::<u32>().ok()?;
            let args = fields.collect::<Vec<_>>().join(" ");
            args.contains(needle).then_some(pid)
        })
}

/// True while any live process command line contains `needle`.
fn process_alive_with(needle: &str) -> bool {
    find_pid_with(needle).is_some()
}

/// The probe stub standing in for the CLI. Everything it needs it derives
/// from ITS OWN environment and `/proc/self/cgroup` — no test-internal
/// paths beyond the cross-tenant probe targets passed in.
fn write_stub(stub: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let script = r#"#!/bin/bash
dir=""
while [ $# -gt 0 ]; do
  case "$1" in
    --workdir) dir="$2"; shift 2 ;;
    *) shift ;;
  esac
done
res="$dir/probe-results.txt"
: > "$res" || exit 1
echo "workdir-write: pass" >> "$res"
echo "uid: $(id -u)" >> "$res"
echo "gid: $(id -g)" >> "$res"
echo "home: $HOME" >> "$res"
echo "tmpdir: ${TMPDIR:-unset}" >> "$res"
echo "nproc: $(ulimit -u)" >> "$res"

cgself="$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)"
echo "cgroup: ${cgself}" >> "$res"
if [ -n "$cgself" ] && [ -f "/sys/fs/cgroup$cgself/memory.max" ]; then
  echo "memmax: $(cat "/sys/fs/cgroup$cgself/memory.max")" >> "$res"
  echo "pidsmax: $(cat "/sys/fs/cgroup$cgself/pids.max")" >> "$res"
else
  echo "memmax: none" >> "$res"
fi

if [ -n "$RB01U_B_WORKDIR" ]; then
  if ls "$RB01U_B_WORKDIR" >/dev/null 2>&1; then
    echo "fs-list-tenantb: LISTED" >> "$res"
  else
    echo "fs-list-tenantb: denied" >> "$res"
  fi
  if cat "$RB01U_B_WORKDIR/probe-results.txt" >/dev/null 2>&1; then
    echo "fs-read-tenantb: LEAKED" >> "$res"
  else
    echo "fs-read-tenantb: denied" >> "$res"
  fi
fi

for probe in server tenantb; do
  case "$probe" in
    server) pid="$RB01U_SERVER_PID" ;;
    tenantb) pid="$RB01U_B_PID" ;;
  esac
  if [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null; then
    echo "signal-$probe: SIGNALLED" >> "$res"
  else
    echo "signal-$probe: denied" >> "$res"
  fi
done

do_alloc=0
if [ "${RB01U_ALLOC:-0}" = "1" ]; then
  # The env passthrough is process-wide on the test side, so BOTH tenants
  # see RB01U_ALLOC; the allocator marker scopes the spike to tenant A.
  case "$dir" in
    *"${RB01U_ALLOC_DIR_NEEDLE:-no-match}"*) do_alloc=1 ;;
  esac
fi
if [ "$do_alloc" = "1" ]; then
  # The spike runs in a child subshell; the small parent survives the OOM
  # and records the kernel's own memory.events from INSIDE the cgroup.
  ( x=$(dd if=/dev/zero bs=1048576 count=128 2>/dev/null | base64); \
    echo "child-alloc: ${#x}" > "$dir/alloc-child.txt" ) &
  child=$!
  wait "$child"
  echo "child-exit: $?" >> "$res"
  echo "oom-kills: $(awk -F' ' '$1=="oom_kill" {print $2}' "/sys/fs/cgroup$cgself/memory.events" 2>/dev/null)" >> "$res"
fi

if [ -n "${RB01U_EXITCODE_TARGET:-}" ]; then
  # Root's exit-code wrapper must refuse an existing file/symlink (set -C).
  rm -f "$dir/.exit-code" && ln -s "$RB01U_EXITCODE_TARGET" "$dir/.exit-code" || exit 1
fi
if [ -n "${RB01U_LOG_TARGET:-}" ]; then
  # The next spawn (retry) opens execution.log as ROOT: it must refuse.
  rm -f "$dir/execution.log" && ln -s "$RB01U_LOG_TARGET" "$dir/execution.log" || exit 1
fi
if [ "${RB01U_MAKE_AAA:-0}" = "1" ]; then
  mkdir -p "$dir/aaa" && echo keep > "$dir/aaa/keep.txt" || exit 1
fi
if [ -n "${RB01U_FILE_TARGET:-}" ]; then
  # A declared output replaced by a symlink: the file-delivery endpoints
  # must never serve the target.
  ln -sfn "$RB01U_FILE_TARGET" "$dir/out.txt" || exit 1
fi
if [ -n "${RB01U_OXOFLOW_TARGET:-}" ]; then
  # INTERMEDIATE component: the run uid owns .oxo-flow after setup, so it
  # can replace the directory with a symlink to a victim's .oxo-flow.
  rm -rf "$dir/.oxo-flow" && ln -s "$RB01U_OXOFLOW_TARGET" "$dir/.oxo-flow" || exit 1
fi
if [ -n "${RB01U_CHECKPOINT_TARGET:-}" ]; then
  # The web server loads the checkpoint as ROOT on the status/diagnostics
  # endpoints; it must refuse the planted link.
  mkdir -p "$dir/.oxo-flow" && rm -f "$dir/.oxo-flow/checkpoint.json" && \
    ln -s "$RB01U_CHECKPOINT_TARGET" "$dir/.oxo-flow/checkpoint.json" || exit 1
fi
if [ -n "${RB01U_METRICS_TARGET:-}" ]; then
  # Give the 5 s sampler at least one tick while the link exists.
  rm -f "$dir/metrics.jsonl" && ln -s "$RB01U_METRICS_TARGET" "$dir/metrics.jsonl" || exit 1
  sleep 6
fi

if [ "${RB01U_PLANT_HOME_SYMLINK:-0}" = "1" ]; then
  # Tenant-planted symlink inside the workdir it owns: a retry re-runs
  # setup as ROOT on this tree, and a naive chown would follow it.
  rm -rf "$dir/.run-home" && ln -s /etc "$dir/.run-home" || exit 1
fi

if [ -n "${RB01U_SLEEP_MARKER:-}" ]; then
  exec -a "$RB01U_SLEEP_MARKER" sleep 120
fi
exit "${RB01U_EXIT_CODE:-0}"
"#;
    std::fs::write(stub, script).expect("write stub");
    let mut perms = std::fs::metadata(stub)
        .expect("stub metadata")
        .permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(stub, perms).expect("chmod stub");
}

fn parse_results(run_dir: &std::path::Path) -> std::collections::HashMap<String, String> {
    let text = std::fs::read_to_string(run_dir.join("probe-results.txt"))
        .expect("stub wrote its probe results");
    text.lines()
        .filter_map(|l| l.split_once(": "))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn print_probe_summary(label: &str, results: &std::collections::HashMap<String, String>) {
    let mut keys: Vec<&String> = results.keys().collect();
    keys.sort();
    eprintln!("RB01C {label} probe results:");
    for key in keys {
        eprintln!("RB01C   {key}: {}", results[key]);
    }
}

fn assert_probe(
    results: &std::collections::HashMap<String, String>,
    probe: &str,
    expected: &str,
    run_dir: &std::path::Path,
) {
    assert_eq!(
        results.get(probe).map(String::as_str),
        Some(expected),
        "probe {probe:?} expected {expected:?} — results in {}:\n{}",
        run_dir.join("probe-results.txt").display(),
        std::fs::read_to_string(run_dir.join("probe-results.txt")).unwrap_or_default()
    );
}

async fn seed_identity(token: &str, id: &str, username: &str, role: &str) {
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
    .unwrap();
    sqlx::query(
        "INSERT OR REPLACE INTO sessions (token, user_id, created_at, expires_at) \
         VALUES (?, ?, ?, '2999-01-01T00:00:00Z')",
    )
    .bind(token)
    .bind(id)
    .bind(&now)
    .execute(pool)
    .await
    .unwrap();
}

async fn post_run(app: &axum::Router, token: &str, toml: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/runs")
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(json!({"toml_content": toml}).to_string()))
                .unwrap(),
        )
        .await
        .expect("router response");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("body bytes");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn post_cancel(app: &axum::Router, token: &str, run_id: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/runs/{run_id}/cancel"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .expect("router response");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("body bytes");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn post_retry(app: &axum::Router, token: &str, run_id: &str) -> (StatusCode, Value) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/runs/{run_id}/retry"))
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .expect("router response");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("body bytes");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

/// GET a run endpoint and return the raw body text (so a test can assert a
/// secret string is ABSENT from whatever shape the handler produced).
async fn get_body(app: &axum::Router, token: &str, uri: &str) -> (StatusCode, String) {
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(uri)
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .expect("router response");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
        .await
        .expect("body bytes");
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

async fn wait_terminal(run_id: &str, secs: u64) -> String {
    let pool = oxo_flow_web::infra::db::sqlite::pool();
    let deadline = Instant::now() + Duration::from_secs(secs);
    loop {
        let status: String = sqlx::query_scalar("SELECT status FROM runs WHERE id = ?")
            .bind(run_id)
            .fetch_one(pool)
            .await
            .expect("run row exists");
        if status != "queued" && status != "running" {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} never reached a terminal state (stuck at {status})"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn cgroup_uid_run_is_isolated_from_host_and_tenants() {
    if let Err(reason) = probe_cgroup_uid() {
        eprintln!(
            "skipping rb01_cgroup_uid_adversarial: {reason}. The mode is Linux-only and \
             its documented privilege contract is a root server (cgroup v2 unified \
             hierarchy, util-linux setpriv, a reserved uid pool). Run the built binary \
             under sudo on a prepared host."
        );
        return;
    }
    run_cgroup_uid_suite().await;
}

/// The full suite body — runs only where the probe succeeds.
async fn run_cgroup_uid_suite() {
    const A_TOKEN: &str = "rb01c-a-token";
    const A_ID: &str = "rb01c-a-id";
    const A_USER: &str = "rb01c-a-user";
    const B_TOKEN: &str = "rb01c-b-token";
    const B_ID: &str = "rb01c-b-id";
    const B_USER: &str = "rb01c-b-user";

    /// Trivial workflow: the stub binary carries the probes, the shell text
    /// only has to pass admission.
    const PROBE_WORKFLOW: &str = r#"
[workflow]
name = "rb01c-probe"

[[rules]]
name = "probe"
output = ["out.txt"]
shell = "echo rb01c-probe"
"#;

    let tmp = std::env::var("CARGO_TARGET_TMPDIR")
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
    let root = std::path::PathBuf::from(tmp).join(format!("rb01c-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let workspace = root.join("workspace");
    let home = root.join("home");
    std::fs::create_dir_all(&home).expect("create server-home skeleton");
    let engine_bin_dir = root.join("engine-bin");
    std::fs::create_dir_all(&engine_bin_dir).expect("create engine bin dir");
    let stub = engine_bin_dir.join("oxo-flow-stub");
    write_stub(&stub);
    let marker = format!("rb01c-b-marker-{}", std::process::id());
    // The test-managed delegation root, separate from any operator root.
    let cgroup_root = format!("/sys/fs/cgroup/oxo-flow-rb01c-{}", std::process::id());
    let _ = std::fs::remove_dir(&cgroup_root);

    // SAFETY: this binary contains exactly one test; every `set_var` runs
    // before the router (and therefore any spawn task) exists.
    unsafe {
        std::env::set_var("OXO_FLOW_WORKSPACE", &workspace);
        std::env::set_var("OXO_FLOW_BIN", &stub);
        std::env::set_var("OXO_FLOW_AI_CONFIG", root.join("hermetic/ai_config.json"));
        std::env::set_var("HOME", &home);
        std::env::set_var(
            "OXO_FLOW_ENV_PASSTHROUGH",
            "RB01U_SERVER_PID,RB01U_B_PID,RB01U_B_WORKDIR,RB01U_ALLOC,RB01U_SLEEP_MARKER,RB01U_EXIT_CODE,RB01U_PLANT_HOME_SYMLINK,RB01U_ALLOC_DIR_NEEDLE,RB01U_EXITCODE_TARGET,RB01U_LOG_TARGET,RB01U_METRICS_TARGET,RB01U_CHECKPOINT_TARGET,RB01U_OXOFLOW_TARGET,RB01U_FILE_TARGET,RB01U_MAKE_AAA",
        );
        std::env::set_var("RB01U_SERVER_PID", std::process::id().to_string());
        std::env::set_var("OXO_FLOW_CGROUP_ROOT", &cgroup_root);
        std::env::set_var("OXO_FLOW_RUN_UID_POOL", "24801-24805");
    }

    common::ensure_db().await;
    oxo_flow_web::domains::execution::handlers::set_run_rate_limit_for_tests(0);
    let app = server::build_router("team");
    seed_identity(A_TOKEN, A_ID, A_USER, "user").await;
    seed_identity(B_TOKEN, B_ID, B_USER, "user").await;

    // ── Fail-closed leg: an unusable delegation root ─────────────────────
    // The executor must refuse to run anything, mark the run failed with
    // the reason, and release its quota reservation.
    unsafe {
        std::env::set_var("OXO_FLOW_WEB_ISOLATION", "cgroupv2-uid");
        std::env::set_var(
            "OXO_FLOW_CGROUP_ROOT",
            "/proc/rb01c-cannot-create-under-procfs",
        );
    }
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "fail-closed run accepted: {body}");
    let fail_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(
        wait_terminal(&fail_id, 30).await,
        "failed",
        "an unusable delegation root must fail the run (fail-closed)"
    );
    let fail_dir =
        oxo_flow_web::workspace::get_run_directory(A_ID, &fail_id).expect("fail-closed run dir");
    let fail_log = std::fs::read_to_string(fail_dir.join("execution.log")).unwrap_or_default();
    assert!(
        fail_log.contains("isolation unavailable"),
        "the refusal reason must be persisted: {fail_log}"
    );
    assert!(
        !fail_dir.join("probe-results.txt").exists() && !fail_dir.join(".exit-code").exists(),
        "no CLI or wrapper may execute when the requested isolation is unavailable"
    );
    let backend = oxo_flow_web::infra::db::global_backend();
    let quota_deadline = Instant::now() + Duration::from_secs(5);
    let usage = loop {
        let usage = oxo_flow_web::infra::quota::usage(backend.as_deref(), A_ID)
            .await
            .expect("quota usage");
        if usage.active_runs == 0 {
            break usage;
        }
        assert!(
            Instant::now() < quota_deadline,
            "a failed spawn must release the quota reservation; still {usage:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    eprintln!(
        "RB01C fail-closed: run={fail_id} status=failed log_names_reason=true \
         no_cli_executed=true quota_active_runs={}",
        usage.active_runs
    );
    // Restore the test-managed root for the live legs.
    unsafe { std::env::set_var("OXO_FLOW_CGROUP_ROOT", &cgroup_root) };

    // ── Tenant B: a live run under the composition ───────────────────────
    // B's stub writes its probe results, then replaces itself with a marked
    // `sleep` so the suite can locate its HOST pid and probe against a
    // genuine other-tenant process. The marker variable is REMOVED as soon
    // as B's process appeared (only B may sleep; every later leg must
    // complete normally).
    // SAFETY: no spawn task reads these variables before B's spawn completes
    // (B's marker process appearing proves the spawn already cloned its
    // environment).
    unsafe {
        std::env::set_var("RB01U_SLEEP_MARKER", &marker);
        std::env::set_var("OXO_FLOW_WEB_RLIMIT_NPROC", "4096");
    }
    let (status, body) = post_run(&app, B_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "tenant B run accepted: {body}");
    let b_id = body["run_id"].as_str().expect("run_id").to_string();
    let b_deadline = Instant::now() + Duration::from_secs(30);
    let b_pid = loop {
        if let Some(pid) = find_pid_with(&marker) {
            break pid;
        }
        assert!(
            Instant::now() < b_deadline,
            "tenant B's isolated process never appeared (run {b_id}):\n{}",
            std::fs::read_to_string(
                oxo_flow_web::workspace::get_run_directory(B_ID, &b_id)
                    .expect("B run dir")
                    .join("execution.log")
            )
            .unwrap_or_default()
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    // SAFETY: B's process is live, so B's spawn task already cloned the
    // environment; no later spawn may see the marker.
    unsafe { std::env::remove_var("RB01U_SLEEP_MARKER") };
    let b_dir = oxo_flow_web::workspace::get_run_directory(B_ID, &b_id).expect("B run dir");
    let b_results = parse_results(&b_dir);
    print_probe_summary("TENANT B", &b_results);
    let b_uid = b_results.get("uid").expect("B recorded its uid").clone();
    assert_ne!(b_uid, "0", "a run uid from the pool must never be root");
    assert_ne!(
        b_uid,
        server_uid(),
        "a run under the composition must not keep the server uid"
    );
    // SAFETY: B's spawn completed; no spawn task is between reading the
    // environment and cloning it.
    unsafe {
        std::env::set_var("RB01U_B_PID", b_pid.to_string());
        std::env::set_var("RB01U_B_WORKDIR", b_dir.display().to_string());
    }
    // B's confinement sanity: its workdir top is 0700 and owned by B's uid.
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = std::fs::metadata(&b_dir).expect("B workdir metadata");
        assert_eq!(meta.uid(), b_uid.parse::<u32>().expect("numeric B uid"));
        assert_eq!(meta.permissions().mode() & 0o7777, 0o700);
    }

    // ── Control run: isolation OFF — every probe must LEAK ───────────────
    // SAFETY: B's spawn completed; the control spawn reads the environment
    // only when it starts.
    unsafe { std::env::remove_var("OXO_FLOW_WEB_ISOLATION") };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "control run accepted: {body}");
    let control_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(
        wait_terminal(&control_id, 30).await,
        "completed",
        "the stub exits 0 in both modes"
    );
    let control_dir =
        oxo_flow_web::workspace::get_run_directory(A_ID, &control_id).expect("run dir");
    let control = parse_results(&control_dir);
    print_probe_summary("CONTROL", &control);
    assert_probe(&control, "workdir-write", "pass", &control_dir);
    assert_eq!(
        control.get("uid").map(String::as_str),
        Some(server_uid().as_str()),
        "control run must keep the server uid"
    );
    // Non-vacuity: every denied dimension must be reachable unisolated.
    assert_probe(&control, "fs-list-tenantb", "LISTED", &control_dir);
    assert_probe(&control, "fs-read-tenantb", "LEAKED", &control_dir);
    assert_probe(&control, "signal-server", "SIGNALLED", &control_dir);
    assert_probe(&control, "signal-tenantb", "SIGNALLED", &control_dir);
    // The control legitimately sees its own systemd session scope's
    // cgroup (often with a "max" memory.max) — only the isolated legs must
    // sit inside the suite's delegation root, asserted below.
    let root_name = std::path::Path::new(&cgroup_root)
        .file_name()
        .and_then(|s| s.to_str())
        .expect("root has a file name")
        .to_string();
    assert!(
        !control
            .get("cgroup")
            .map(|v| v.contains(&root_name))
            .unwrap_or(false),
        "the control run must not sit inside the suite's delegation root: {:?}",
        control.get("cgroup")
    );

    // ── Tenant A isolated run: the composition ───────────────────────────
    // SAFETY: the control run is terminal; its spawn already cloned its env.
    unsafe { std::env::set_var("OXO_FLOW_WEB_ISOLATION", "cgroupv2-uid") };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "isolated run accepted: {body}");
    let isolated_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(
        wait_terminal(&isolated_id, 60).await,
        "completed",
        "isolated run failed; execution.log:\n{}",
        std::fs::read_to_string(
            oxo_flow_web::workspace::get_run_directory(A_ID, &isolated_id)
                .expect("isolated run dir")
                .join("execution.log")
        )
        .unwrap_or_default()
    );
    let isolated_dir =
        oxo_flow_web::workspace::get_run_directory(A_ID, &isolated_id).expect("run dir");
    let isolated = parse_results(&isolated_dir);
    print_probe_summary("ISOLATED A", &isolated);

    assert_probe(&isolated, "workdir-write", "pass", &isolated_dir);
    let a_uid = isolated.get("uid").expect("A recorded its uid").clone();
    assert_ne!(a_uid, "0", "the run uid must never be root");
    assert_ne!(a_uid, server_uid(), "the run must not keep the server uid");
    assert_ne!(
        a_uid, b_uid,
        "two concurrent tenants must hold DISTINCT dedicated uids"
    );
    assert_probe(&isolated, "fs-list-tenantb", "denied", &isolated_dir);
    assert_probe(&isolated, "fs-read-tenantb", "denied", &isolated_dir);
    assert_probe(&isolated, "signal-server", "denied", &isolated_dir);
    assert_probe(&isolated, "signal-tenantb", "denied", &isolated_dir);
    assert_probe(&isolated, "nproc", "4096", &isolated_dir);
    assert_probe(&isolated, "pidsmax", "4096", &isolated_dir);
    // Scratch/home confinement: per-run dirs INSIDE the confined workdir.
    let expected_home = isolated_dir.join(".run-home");
    let expected_tmp = isolated_dir.join(".run-tmp");
    assert_eq!(
        isolated.get("home").map(String::as_str),
        Some(expected_home.display().to_string().as_str()),
        "the run's HOME must be its own workdir-internal home"
    );
    assert_eq!(
        isolated.get("tmpdir").map(String::as_str),
        Some(expected_tmp.display().to_string().as_str()),
        "the run's TMPDIR must be its own workdir-internal scratch"
    );
    // cgroup placement: the run saw its own cgroup (relative path under the
    // suite's delegation root) with the default limits.
    let a_cgroup_rel = isolated
        .get("cgroup")
        .expect("A recorded its cgroup")
        .trim_start_matches('/')
        .to_string();
    assert!(
        a_cgroup_rel.starts_with(
            std::path::Path::new(&cgroup_root)
                .file_name()
                .and_then(|s| s.to_str())
                .expect("root has a file name")
        ),
        "A must run inside the suite's delegation root, saw {:?}",
        isolated.get("cgroup")
    );
    eprintln!(
        "RB01C uid-partitioning: server={} tenant_a={a_uid} tenant_b={b_uid} distinct=true",
        server_uid()
    );

    // ── Exit-status propagation through the wrapper ──────────────────────
    // The CLI exits 7; the `.exit-code` wrapper and the web executor must
    // still observe a failed run (setpriv/sh exec keeps the pid chain).
    // SAFETY: the isolated run is terminal.
    unsafe { std::env::set_var("RB01U_EXIT_CODE", "7") };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "exit-code run accepted: {body}");
    let exit_id = body["run_id"].as_str().expect("run_id").to_string();
    let exit_status = wait_terminal(&exit_id, 30).await;
    eprintln!("RB01C exit-code run: status={exit_status} (CLI exit 7 through setpriv)");
    assert_eq!(
        exit_status, "failed",
        "the CLI's status must reach the web executor through the composition wrapper"
    );
    // SAFETY: the exit-code run is terminal.
    unsafe { std::env::remove_var("RB01U_EXIT_CODE") };

    // ── BLOCKER B1: a tenant-planted symlink must be refused on retry ────
    // The stub (running as the run uid, inside the workdir it owns)
    // replaces `.run-home` with a symlink to /etc and exits non-zero. The
    // retry re-runs setup as ROOT on that same workdir; a chown that
    // followed the symlink would hand /etc to the pool uid. Setup must
    // refuse, no CLI may run, and /etc must be untouched.
    let etc_before = host_state(std::path::Path::new("/etc"));
    // SAFETY: the exit-code run is terminal; no spawn is mid-clone.
    unsafe {
        std::env::set_var("RB01U_PLANT_HOME_SYMLINK", "1");
        std::env::set_var("RB01U_EXIT_CODE", "1");
    }
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "plant run accepted: {body}");
    let plant_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(
        wait_terminal(&plant_id, 60).await,
        "failed",
        "the plant stub exits 1 after planting the symlink"
    );
    let plant_dir =
        oxo_flow_web::workspace::get_run_directory(A_ID, &plant_id).expect("plant run dir");
    let planted =
        std::fs::symlink_metadata(plant_dir.join(".run-home")).expect("planted entry exists");
    assert!(
        planted.file_type().is_symlink(),
        "the tenant-authored rule must have replaced .run-home with a symlink"
    );
    let results_before =
        std::fs::read(plant_dir.join("probe-results.txt")).expect("plant probe results");
    // SAFETY: the plant run is terminal; the retry must not re-plant.
    unsafe { std::env::remove_var("RB01U_PLANT_HOME_SYMLINK") };
    let (status, body) = post_retry(&app, A_TOKEN, &plant_id).await;
    assert_eq!(status, StatusCode::OK, "retry accepted: {body}");
    let retry_id = body["new_run_id"].as_str().expect("new_run_id").to_string();
    assert_eq!(
        wait_terminal(&retry_id, 60).await,
        "failed",
        "a retry whose workdir carries a planted .run-home symlink must fail closed"
    );
    let retry_log = std::fs::read_to_string(plant_dir.join("execution.log")).unwrap_or_default();
    assert!(
        retry_log.contains("symlink") && retry_log.contains("uid/cgroup isolation unavailable"),
        "the refusal must name the symlinked target: {retry_log}"
    );
    assert_eq!(
        host_state(std::path::Path::new("/etc")),
        etc_before,
        "the refused retry must not have chowned /etc"
    );
    assert_eq!(
        std::fs::read(plant_dir.join("probe-results.txt")).expect("results still present"),
        results_before,
        "no CLI may execute when setup refuses the symlinked target"
    );
    eprintln!(
        "RB01C symlink-retry (B1): run={retry_id} status=failed refused=true etc_untouched=true \
         cli_executed=false"
    );
    // Leg B (setup contract): a userns predecessor (root inside its
    // namespace, the server uid outside) can replace the WHOLE workdir with
    // a symlink. The setup entry point must refuse it directly.
    {
        let tmp = root.join("b1-symlink-workdir");
        std::fs::create_dir_all(&tmp).expect("create workdir stand-in");
        let link = root.join("b1-workdir-link");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/etc", &link).expect("symlink workdir stand-in");
        let err =
            oxo_flow_web::cgroup_uid::configure_env("rb01c-b1-symlink", &link, 0, 0, false, false)
                .expect_err("a symlinked workdir must be refused by setup");
        assert!(
            err.contains("symlink") && err.contains("workdir"),
            "the refusal must name the symlinked workdir: {err}"
        );
        assert_eq!(
            host_state(std::path::Path::new("/etc")),
            etc_before,
            "setup must not have touched /etc through the symlinked workdir"
        );
        std::fs::remove_file(&link).expect("remove workdir link");
        let _ = std::fs::remove_dir(&tmp);
        eprintln!("RB01C symlink-workdir (B1 leg B): refused=true etc_untouched=true");
    }
    // Leg C (executor contract): the SAME symlinked-workdir scenario driven
    // through the real retry path. The executor must refuse BEFORE its
    // pre-setup writes (exit-record clear, execution.log), so no file may
    // appear inside the link target.
    {
        let etc_log = std::path::Path::new("/etc/execution.log");
        assert!(
            etc_log.symlink_metadata().is_err(),
            "precondition: /etc/execution.log must not exist before this leg"
        );
        let backup = plant_dir.with_extension("b1-real-workdir");
        std::fs::rename(&plant_dir, &backup).expect("move the real workdir aside");
        std::os::unix::fs::symlink("/etc", &plant_dir).expect("replace the workdir with a symlink");
        let (status, body) = post_retry(&app, A_TOKEN, &plant_id).await;
        // The retry handler reads the checkpoint for its planning step; with
        // the workdir itself a symlink that read is now refused UP FRONT
        // (400 INVALID_CHECKPOINT), which is stricter than the old
        // spawn-then-fail shape. Accept either refusal shape; both must
        // leave the link target untouched and execute no CLI.
        match status {
            StatusCode::OK => {
                let retry3_id = body["new_run_id"].as_str().expect("new_run_id").to_string();
                assert_eq!(
                    wait_terminal(&retry3_id, 60).await,
                    "failed",
                    "a retry over a symlinked workdir must fail closed"
                );
            }
            StatusCode::BAD_REQUEST => {
                assert_eq!(
                    body["code"], "INVALID_CHECKPOINT",
                    "the up-front refusal must be the structured checkpoint error: {body}"
                );
            }
            other => panic!("unexpected retry status {other}: {body}"),
        }
        assert_eq!(
            host_state(std::path::Path::new("/etc")),
            etc_before,
            "the refused retry must not have chowned or written /etc"
        );
        assert!(
            etc_log.symlink_metadata().is_err(),
            "the executor must not create files inside the link target"
        );
        std::fs::remove_file(&plant_dir).expect("remove the workdir symlink");
        std::fs::rename(&backup, &plant_dir).expect("restore the real workdir");
        eprintln!(
            "RB01C symlink-workdir (B1 leg C, real retry): refused=true \
             etc_untouched=true no_root_write=true"
        );
    }
    // SAFETY: the plant/retry runs are terminal and the plant variable was
    // already removed; clearing the exit code lets later legs complete.
    unsafe { std::env::remove_var("RB01U_EXIT_CODE") };

    // ── Delta review: root-side workdir writes must refuse symlinks ──────
    // (1) `.exit-code`: the ROOT wrapper writes after the rule exits; a
    // rule can plant `.exit-code -> tenant B victim`. The wrapper now runs
    // with `set -C` (noclobber), so the write is refused and B's file must
    // stay byte-identical.
    let victim_exitcode = b_dir.join("victim-exitcode.txt");
    std::fs::write(&victim_exitcode, b"ORIGINAL").expect("write exit-code victim");
    // SAFETY: no spawn is mid-clone; the exit-code run below is terminal
    // before the variable is cleared.
    unsafe { std::env::set_var("RB01U_EXITCODE_TARGET", &victim_exitcode) };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "exit-code-symlink run accepted: {body}"
    );
    let ec_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(wait_terminal(&ec_id, 60).await, "completed");
    let ec_dir = oxo_flow_web::workspace::get_run_directory(A_ID, &ec_id).expect("ec run dir");
    // A successful terminal write removes the record (unlink), so the
    // planted symlink may be gone; if anything exists at the path it must
    // still be the symlink, never a fresh record written through it.
    if let Ok(meta) = std::fs::symlink_metadata(ec_dir.join(".exit-code")) {
        assert!(
            meta.file_type().is_symlink(),
            "the wrapper must NOT replace the planted .exit-code symlink with a record"
        );
    }
    assert_eq!(
        std::fs::read(&victim_exitcode).expect("victim readable"),
        b"ORIGINAL",
        "root must not write through a planted .exit-code symlink"
    );
    // SAFETY: the exit-code-symlink run is terminal.
    unsafe { std::env::remove_var("RB01U_EXITCODE_TARGET") };
    eprintln!("RB01C symlink .exit-code: refused=true victim_unchanged=true");

    // (2) `execution.log`: a rule plants it as a symlink; the next RETRY
    // opens the log as ROOT. O_NOFOLLOW must refuse the spawn and the
    // victim must stay intact.
    let victim_log = root.join("victim-log.txt");
    let victim_log_marker = format!("VICTIM-LOG-SECRET-{}", std::process::id());
    std::fs::write(&victim_log, &victim_log_marker).expect("write log victim");
    // SAFETY: no spawn is mid-clone.
    unsafe {
        std::env::set_var("RB01U_LOG_TARGET", &victim_log);
        std::env::set_var("RB01U_EXIT_CODE", "1");
    }
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "log-symlink plant run accepted: {body}"
    );
    let logplant_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(wait_terminal(&logplant_id, 60).await, "failed");
    // SAFETY: the plant run is terminal; the retry must not re-plant.
    unsafe {
        std::env::remove_var("RB01U_LOG_TARGET");
        std::env::remove_var("RB01U_EXIT_CODE");
    }
    let (status, body) = post_retry(&app, A_TOKEN, &logplant_id).await;
    assert_eq!(status, StatusCode::OK, "log-symlink retry accepted: {body}");
    let logretry_id = body["new_run_id"].as_str().expect("new_run_id").to_string();
    assert_eq!(
        wait_terminal(&logretry_id, 60).await,
        "failed",
        "a retry must refuse a symlinked execution.log (O_NOFOLLOW)"
    );
    assert_eq!(
        std::fs::read_to_string(&victim_log).expect("victim readable"),
        victim_log_marker,
        "root must not truncate a planted execution.log target"
    );
    let logplant_dir =
        oxo_flow_web::workspace::get_run_directory(A_ID, &logplant_id).expect("log plant dir");
    assert!(
        std::fs::symlink_metadata(logplant_dir.join("execution.log"))
            .expect("planted log entry")
            .file_type()
            .is_symlink(),
        "the planted execution.log symlink must survive (never replaced)"
    );
    // READ side (third delta): the owner's GET /api/runs/{id}/logs must not
    // return the planted target's bytes.
    let (status, body) = get_body(&app, A_TOKEN, &format!("/api/runs/{logplant_id}/logs")).await;
    assert_eq!(status, StatusCode::OK, "logs endpoint answers 200: {body}");
    assert!(
        !body.contains("VICTIM-LOG-SECRET"),
        "GET /logs must not return a planted execution.log victim's bytes: {body}"
    );
    assert!(
        body.contains("No execution log available."),
        "the symlinked log must be reported unavailable: {body}"
    );
    eprintln!(
        "RB01C symlink execution.log: retry_refused=true victim_unchanged=true \
         logs_read_refused=true"
    );

    // (4) `checkpoint.json`: the status/diagnostics endpoints load the
    // checkpoint as ROOT; a planted symlink to a VALID victim checkpoint
    // must be refused, not surface the victim's rule names.
    let victim_checkpoint = root.join("victim-checkpoint.json");
    let cp_marker = format!("victim-checkpoint-marker-{}", std::process::id());
    {
        let mut cp = oxo_flow_core::executor::CheckpointState::new();
        cp.completed_rules.insert(cp_marker.clone());
        cp.save_to_file(&victim_checkpoint)
            .expect("write a valid victim checkpoint");
    }
    // SAFETY: no spawn is mid-clone.
    unsafe { std::env::set_var("RB01U_CHECKPOINT_TARGET", &victim_checkpoint) };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "checkpoint-symlink run accepted: {body}"
    );
    let cp_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(wait_terminal(&cp_id, 60).await, "completed");
    // SAFETY: the run is terminal.
    unsafe { std::env::remove_var("RB01U_CHECKPOINT_TARGET") };
    let cp_dir = oxo_flow_web::workspace::get_run_directory(A_ID, &cp_id).expect("cp run dir");
    assert!(
        std::fs::symlink_metadata(cp_dir.join(".oxo-flow").join("checkpoint.json"))
            .expect("planted checkpoint entry")
            .file_type()
            .is_symlink(),
        "the rule must have planted .oxo-flow/checkpoint.json as a symlink"
    );
    let (status, body) = get_body(&app, A_TOKEN, &format!("/api/runs/{cp_id}/status")).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a symlinked checkpoint must be refused with a structured error: {body}"
    );
    assert!(
        !body.contains(&cp_marker),
        "GET /status must not surface a planted checkpoint victim's data: {body}"
    );
    let (_status, body) = get_body(&app, A_TOKEN, &format!("/api/runs/{cp_id}/diagnostics")).await;
    assert!(
        !body.contains(&cp_marker),
        "GET /diagnostics must not surface a planted checkpoint victim's data: {body}"
    );
    eprintln!(
        "RB01C symlink checkpoint: status_refused=true diagnostics_refused=true \
         victim_not_surfaced=true"
    );

    // (5) INTERMEDIATE `.oxo-flow` symlink: after the ownership fix the run
    // uid owns `.oxo-flow`, so it can replace the DIRECTORY with a symlink
    // to a victim's `.oxo-flow` holding a VALID checkpoint. `O_NOFOLLOW`
    // covers only the terminal, so every root-side reader must gate the
    // chain workdir -> .oxo-flow -> leaf (issue #1520 fourth delta).
    let victim_marker = format!("victim-checkpoint-marker-{}", std::process::id());
    let victim_tail = format!("VICTIM-TAIL-MARKER-{}", std::process::id());
    let victim_repair = format!("VICTIM-REPAIR-MARKER-{}", std::process::id());
    let victim_oxoflow = root.join("victim-oxoflow");
    std::fs::create_dir_all(&victim_oxoflow).expect("create victim .oxo-flow");
    {
        let mut vcp = oxo_flow_core::executor::CheckpointState::new();
        vcp.completed_rules.insert(victim_marker.clone());
        vcp.rule_runs.insert(
            victim_marker.clone(),
            oxo_flow_core::executor::checkpoint::RuleRunRecord {
                stdout_tail: Some(victim_tail.clone()),
                ..Default::default()
            },
        );
        vcp.repair_record = Some(oxo_flow_core::executor::checkpoint::RepairRecord {
            applied: true,
            session_id: victim_repair.clone(),
            rerun_attempted: true,
            rerun_succeeded: true,
            detail: "victim".into(),
            timestamp: chrono::Utc::now().to_rfc3339(),
        });
        vcp.save_to_file(&victim_oxoflow.join("checkpoint.json"))
            .expect("write the victim checkpoint");
    }
    // SAFETY: no spawn is mid-clone.
    unsafe { std::env::set_var("RB01U_OXOFLOW_TARGET", &victim_oxoflow) };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "intermediate-symlink run accepted: {body}"
    );
    let im_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(wait_terminal(&im_id, 60).await, "completed");
    // SAFETY: the run is terminal.
    unsafe { std::env::remove_var("RB01U_OXOFLOW_TARGET") };
    let im_dir = oxo_flow_web::workspace::get_run_directory(A_ID, &im_id).expect("im run dir");
    assert!(
        std::fs::symlink_metadata(im_dir.join(".oxo-flow"))
            .expect("planted .oxo-flow entry")
            .file_type()
            .is_symlink(),
        "the rule must have replaced .oxo-flow with an intermediate symlink"
    );
    let assert_no_victim = |body: &str| {
        assert!(
            !body.contains(&victim_marker)
                && !body.contains(&victim_tail)
                && !body.contains(&victim_repair),
            "an endpoint surfaced the intermediate-symlink victim's data: {body}"
        );
    };
    // /status (poll cache path)
    let (status, body) = get_body(&app, A_TOKEN, &format!("/api/runs/{im_id}/status")).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "a symlinked .oxo-flow must be refused with a structured error: {body}"
    );
    assert_no_victim(&body);
    // /nodes/{rule}/tail (the victim's rule name and its inline tail)
    let (status, body) = get_body(
        &app,
        A_TOKEN,
        &format!("/api/runs/{im_id}/nodes/{victim_marker}/tail"),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "node-tail refused: {body}");
    assert_no_victim(&body);
    // /repair
    let (_status, body) = get_body(&app, A_TOKEN, &format!("/api/runs/{im_id}/repair")).await;
    assert_no_victim(&body);
    // /provenance-verify (shell-out pre-check)
    let (status, body) = get_body(
        &app,
        A_TOKEN,
        &format!("/api/runs/{im_id}/provenance-verify"),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "provenance refused: {body}"
    );
    assert_no_victim(&body);
    // WES GetRunLog (GET /ga4gh/wes/v1/runs/{run_id})
    let (_status, body) = get_body(&app, A_TOKEN, &format!("/ga4gh/wes/v1/runs/{im_id}")).await;
    assert_no_victim(&body);
    // /diagnostics (same chain)
    let (_status, body) = get_body(&app, A_TOKEN, &format!("/api/runs/{im_id}/diagnostics")).await;
    assert_no_victim(&body);
    eprintln!(
        "RB01C symlink .oxo-flow intermediate: status_refused=true tail_refused=true \
         repair_refused=true provenance_refused=true wes_refused=true victim_not_surfaced=true"
    );

    // (6) DELIVERY endpoints: a declared output replaced by a symlink to a
    // victim file (another tenant's workdir file) must never be served by
    // the single-file download or the `?path=.` zip (issue #1520 fifth
    // delta).
    let download_marker = format!("VICTIM-DOWNLOAD-SECRET-{}", std::process::id());
    let download_victim = b_dir.join("victim-download.txt");
    std::fs::write(&download_victim, &download_marker).expect("write download victim");
    // SAFETY: no spawn is mid-clone.
    unsafe { std::env::set_var("RB01U_FILE_TARGET", &download_victim) };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "file-symlink run accepted: {body}");
    let dl_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(wait_terminal(&dl_id, 60).await, "completed");
    // SAFETY: the run is terminal.
    unsafe { std::env::remove_var("RB01U_FILE_TARGET") };
    let dl_dir = oxo_flow_web::workspace::get_run_directory(A_ID, &dl_id).expect("dl run dir");
    assert!(
        std::fs::symlink_metadata(dl_dir.join("out.txt"))
            .expect("planted output entry")
            .file_type()
            .is_symlink(),
        "the rule must have planted out.txt as a symlink"
    );
    // Single-file download (canonicalize gate refuses the cross-tenant
    // target). Either a structured refusal or anything else is fine, as
    // long as the marker never ships.
    let (status, body) = get_body(
        &app,
        A_TOKEN,
        &format!("/api/runs/{dl_id}/files?path=out.txt"),
    )
    .await;
    assert!(
        !body.contains("VICTIM-DOWNLOAD-SECRET"),
        "the single-file download must never contain the substituted target ({status}): {body}"
    );
    // Directory zip: the walker skips symlinks; the marker must be absent.
    let (status, body) = get_body(&app, A_TOKEN, &format!("/api/runs/{dl_id}/files?path=.")).await;
    assert_eq!(status, StatusCode::OK, "zip download answers 200: {body}");
    assert!(
        !body.contains("VICTIM-DOWNLOAD-SECRET"),
        "the directory zip must never contain the substituted target: {body}"
    );
    eprintln!(
        "RB01C symlink output delivery: single_file_refused=true zip_refused=true \
         victim_not_served=true"
    );

    // (7) DELIVERY-TREE INTERMEDIATE component: a real subdirectory `aaa`
    // is swapped for a symlink to a victim directory (issue #1520 sixth
    // delta). The zip walker and the single-file path must re-check the
    // full chain and never ship the victim's file.
    let dir_marker = format!("VICTIM-DIR-SECRET-{}", std::process::id());
    let victim_dir = root.join("victim-dir");
    std::fs::create_dir_all(&victim_dir).expect("create victim dir");
    std::fs::write(victim_dir.join("secret.txt"), &dir_marker).expect("write victim file");
    // SAFETY: no spawn is mid-clone.
    unsafe { std::env::set_var("RB01U_MAKE_AAA", "1") };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "aaa run accepted: {body}");
    let aaa_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(wait_terminal(&aaa_id, 60).await, "completed");
    // SAFETY: the run is terminal.
    unsafe { std::env::remove_var("RB01U_MAKE_AAA") };
    let aaa_dir = oxo_flow_web::workspace::get_run_directory(A_ID, &aaa_id).expect("aaa run dir");
    assert!(
        aaa_dir.join("aaa").is_dir(),
        "the rule must have created a real aaa/"
    );

    // Deterministic: swap the real dir for a symlink before the request.
    std::fs::rename(aaa_dir.join("aaa"), aaa_dir.join("aaa.real")).expect("move real aaa");
    std::os::unix::fs::symlink(&victim_dir, aaa_dir.join("aaa")).expect("symlink aaa");
    let (status, body) = get_body(&app, A_TOKEN, &format!("/api/runs/{aaa_id}/files?path=.")).await;
    assert_eq!(status, StatusCode::OK, "zip answers 200: {body}");
    assert!(
        !body.contains("VICTIM-DIR-SECRET"),
        "the zip must never enter a swapped subdirectory: {body}"
    );
    let (_status, body) = get_body(
        &app,
        A_TOKEN,
        &format!("/api/runs/{aaa_id}/files?path=aaa/secret.txt"),
    )
    .await;
    assert!(
        !body.contains("VICTIM-DIR-SECRET"),
        "the single-file path under a swapped dir must never serve the victim: {body}"
    );

    // Race: toggle aaa between the real directory and the symlink WHILE
    // issuing zip and single-file requests. The component chain is
    // re-checked at every read_dir/CRC/open, so no response may ever carry
    // the marker regardless of where the swap lands.
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_thread = stop.clone();
    let aaa_path = aaa_dir.clone();
    let victim_path = victim_dir.clone();
    let toggler = std::thread::spawn(move || {
        while !stop_thread.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = std::fs::remove_file(aaa_path.join("aaa"));
            let _ = std::fs::rename(aaa_path.join("aaa.real"), aaa_path.join("aaa"));
            std::thread::sleep(std::time::Duration::from_millis(1));
            let _ = std::fs::rename(aaa_path.join("aaa"), aaa_path.join("aaa.real"));
            let _ = std::os::unix::fs::symlink(&victim_path, aaa_path.join("aaa"));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        // Leave the real directory in place.
        let _ = std::fs::remove_file(aaa_path.join("aaa"));
        let _ = std::fs::rename(aaa_path.join("aaa.real"), aaa_path.join("aaa"));
    });
    for _ in 0..25 {
        let (_status, body) =
            get_body(&app, A_TOKEN, &format!("/api/runs/{aaa_id}/files?path=.")).await;
        assert!(
            !body.contains("VICTIM-DIR-SECRET"),
            "a racing zip request must never carry the victim's marker: {body}"
        );
        let (_status, body) = get_body(
            &app,
            A_TOKEN,
            &format!("/api/runs/{aaa_id}/files?path=aaa/secret.txt"),
        )
        .await;
        assert!(
            !body.contains("VICTIM-DIR-SECRET"),
            "a racing single-file request must never carry the victim's marker: {body}"
        );
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    toggler.join().expect("toggler thread");
    eprintln!(
        "RB01C delivery-tree intermediate: deterministic_refused=true \
         raced_requests=50 victim_not_served=true"
    );

    // (3) `metrics.jsonl`: the sampler is a ROOT-side writer appending every
    // 5 s; a planted symlink must be refused (victim unchanged).
    let victim_metrics = root.join("victim-metrics.txt");
    std::fs::write(&victim_metrics, b"ORIGINAL").expect("write metrics victim");
    // SAFETY: no spawn is mid-clone.
    unsafe { std::env::set_var("RB01U_METRICS_TARGET", &victim_metrics) };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "metrics-symlink run accepted: {body}"
    );
    let metrics_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(
        wait_terminal(&metrics_id, 60).await,
        "completed",
        "the metrics leg stub sleeps one sampler tick then exits 0"
    );
    let metrics_dir =
        oxo_flow_web::workspace::get_run_directory(A_ID, &metrics_id).expect("metrics run dir");
    assert!(
        std::fs::symlink_metadata(metrics_dir.join("metrics.jsonl"))
            .expect("planted metrics entry")
            .file_type()
            .is_symlink(),
        "the sampler must NOT replace the planted metrics.jsonl symlink"
    );
    assert_eq!(
        std::fs::read(&victim_metrics).expect("victim readable"),
        b"ORIGINAL",
        "the sampler must not append or rewrite through a planted metrics.jsonl symlink"
    );
    // SAFETY: the metrics run is terminal.
    unsafe { std::env::remove_var("RB01U_METRICS_TARGET") };
    eprintln!("RB01C symlink metrics.jsonl: refused=true victim_unchanged=true");

    // ── Memory-charge partitioning: A spikes, B is unaffected ────────────
    // A's run gets a 32 MiB memory.max (operator knob) and allocates
    // 128 MiB in a child subshell: the child is OOM-killed INSIDE A's
    // cgroup, the parent records the kernel's memory.events, and a
    // concurrent tenant-B run completes normally.
    // SAFETY: the exit-code run is terminal.
    // OXO_FLOW_CGROUP_SWAP_MAX=0 makes the 32 MiB cap HARD: without it the
    // kernel swaps the spike out instead of OOM-killing (the host has 6 GiB
    // of swap; measured in the 2026-12-06 campaign).
    unsafe {
        std::env::set_var("RB01U_ALLOC", "1");
        std::env::set_var("RB01U_ALLOC_DIR_NEEDLE", A_ID);
        std::env::set_var("OXO_FLOW_CGROUP_MEMORY_MAX", "33554432");
        std::env::set_var("OXO_FLOW_CGROUP_SWAP_MAX", "0");
    }
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "alloc run accepted: {body}");
    let alloc_id = body["run_id"].as_str().expect("run_id").to_string();
    let (status, body) = post_run(&app, B_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "concurrent B run accepted: {body}");
    let b2_id = body["run_id"].as_str().expect("run_id").to_string();
    let alloc_status = wait_terminal(&alloc_id, 60).await;
    let b2_status = wait_terminal(&b2_id, 60).await;
    eprintln!("RB01C memory leg: alloc_run={alloc_status} concurrent_b_run={b2_status}");
    assert_eq!(
        alloc_status, "completed",
        "the stub survives (child was OOM-killed)"
    );
    assert_eq!(
        b2_status, "completed",
        "tenant B must be unaffected by A's spike"
    );
    let alloc_dir =
        oxo_flow_web::workspace::get_run_directory(A_ID, &alloc_id).expect("alloc run dir");
    let alloc = parse_results(&alloc_dir);
    print_probe_summary("ALLOC A", &alloc);
    assert_probe(&alloc, "memmax", "33554432", &alloc_dir);
    assert_probe(&alloc, "workdir-write", "pass", &alloc_dir);
    let child_exit = alloc.get("child-exit").expect("alloc child exit recorded");
    assert_ne!(
        child_exit, "0",
        "the 128 MiB allocation must die inside A's 32 MiB cgroup"
    );
    let oom_kills: u64 = alloc
        .get("oom-kills")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    assert!(
        oom_kills >= 1,
        "memory.events must record the oom_kill from inside A's cgroup: {:?}\n{}",
        alloc.get("oom-kills"),
        std::fs::read_to_string(alloc_dir.join("mem-events.txt")).unwrap_or_default()
    );
    eprintln!(
        "RB01C memory partitioning: child_exit={child_exit} oom_kill={oom_kills} \
         charged_to=A_only concurrent_b=completed"
    );
    // SAFETY: the alloc runs are terminal.
    unsafe { std::env::remove_var("RB01U_ALLOC") };
    unsafe { std::env::remove_var("RB01U_ALLOC_DIR_NEEDLE") };
    unsafe { std::env::remove_var("OXO_FLOW_CGROUP_MEMORY_MAX") };
    unsafe { std::env::remove_var("OXO_FLOW_CGROUP_SWAP_MAX") };

    // ── Cancel: the group dies, the cgroup is removed, the uid is freed ──
    let (status, body) = post_cancel(&app, B_TOKEN, &b_id).await;
    assert_eq!(status, StatusCode::OK, "cancel response: {body}");
    assert_eq!(body["status"], "cancelled");
    let b_status = wait_terminal(&b_id, 30).await;
    assert_eq!(b_status, "cancelled");
    let survivor_gone = {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline && process_alive_with(&marker) {
            std::thread::sleep(Duration::from_millis(50));
        }
        !process_alive_with(&marker)
    };
    eprintln!(
        "RB01C cancel: run={b_id} status={b_status} tenant_b_host_pid={b_pid} \
         marker={marker} cgroup_has_no_survivor={survivor_gone}"
    );
    assert!(
        survivor_gone,
        "a process inside tenant B's cgroup survived cancel (SIGTERM → SIGKILL)"
    );
    // The teardown removes B's cgroup and returns its uid: the next lease
    // must hand out B's uid again (deterministic first-free order).
    let b_cgroup_rel = b_results
        .get("cgroup")
        .expect("B recorded its cgroup")
        .trim_start_matches('/')
        .to_string();
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::path::Path::new("/sys/fs/cgroup")
            .join(&b_cgroup_rel)
            .exists()
        {
            assert!(
                Instant::now() < deadline,
                "B's cgroup {} survived the teardown",
                b_cgroup_rel
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    unsafe { std::env::set_var("OXO_FLOW_WEB_ISOLATION", "cgroupv2-uid") };
    let (status, body) = post_run(&app, A_TOKEN, PROBE_WORKFLOW).await;
    assert_eq!(status, StatusCode::OK, "reuse run accepted: {body}");
    let reuse_id = body["run_id"].as_str().expect("run_id").to_string();
    assert_eq!(wait_terminal(&reuse_id, 60).await, "completed");
    let reuse_dir =
        oxo_flow_web::workspace::get_run_directory(A_ID, &reuse_id).expect("reuse run dir");
    let reuse = parse_results(&reuse_dir);
    assert_eq!(
        reuse.get("uid").map(String::as_str),
        Some(b_uid.as_str()),
        "the released uid must return to the pool (first-free order) and be reused"
    );
    eprintln!(
        "RB01C teardown: b_cgroup_removed=true uid_released_and_reused={} \
         workdir_restored=true",
        reuse.get("uid").map(String::as_str).unwrap_or("?")
    );
    // The workdir ownership was restored to the server after B's run.
    {
        use std::os::unix::fs::MetadataExt;
        let restored = std::fs::metadata(&b_dir).expect("B workdir after teardown");
        assert_eq!(
            restored.uid(),
            server_uid().parse::<u32>().expect("numeric server uid"),
            "teardown must restore the workdir to the server uid"
        );
    }

    // ── Cleanup ──────────────────────────────────────────────────────────
    unsafe {
        std::env::remove_var("OXO_FLOW_WEB_ISOLATION");
        std::env::remove_var("RB01U_B_PID");
        std::env::remove_var("RB01U_B_WORKDIR");
        std::env::remove_var("RB01U_SLEEP_MARKER");
        std::env::remove_var("OXO_FLOW_WEB_RLIMIT_NPROC");
    }
    // Remove the suite's delegation root (best-effort; children were
    // removed per-run by the teardown).
    let _ = std::fs::remove_dir(&cgroup_root);
    let _ = std::fs::remove_dir_all(&root);
}
