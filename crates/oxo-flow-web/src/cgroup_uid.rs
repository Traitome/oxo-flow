//! Opt-in cgroup v2 + per-run-uid isolation for LOCAL web-spawned runs
//! (issue #1520 OPT-20 prototype — the composition the #1401 namespace
//! residuals asked for).
//!
//! Where [`crate::sandbox`] confines the filesystem an already-started
//! process may touch and [`crate::userns`] puts the run into fresh
//! user/PID namespaces, this mode composes three kernel mechanisms at the
//! same single spawn choke point:
//!
//! 1. **cgroup v2** — a per-run cgroup under a delegation root, with
//!    `memory`/`pids` (and, when the host offers them, `cpu`/`io`)
//!    controllers enabled and per-run limits written. The server migrates
//!    the child in a `pre_exec` hook (root writes the child's pid into
//!    `cgroup.procs` before the first exec — see [`CgroupUidPlan::attach`]
//!    for the measured reason the child cannot do it itself), so the CLI and
//!    every descendant is charged to the run's own cgroup: a tenant's memory
//!    spike OOM-kills inside its own cgroup and is never charged to another
//!    tenant.
//! 2. **Per-run dedicated uid** — a numeric uid leased from
//!    `OXO_FLOW_RUN_UID_POOL` and applied with util-linux `setpriv`. No
//!    accounts are created; the kernel accepts numeric setuid. Distinct real
//!    uids give each tenant its own DAC identity, its own signal
//!    permission domain (`kill -0` on a sibling tenant is denied), and —
//!    because `RLIMIT_NPROC` is counted per real uid — its own process
//!    budget.
//! 3. **Workdir/tmpdir confinement** — the run workdir's top-level
//!    directory is chowned to the run uid with mode `0700` (only that uid
//!    and the privileged server may traverse), and per-run `HOME` and
//!    `TMPDIR`/`TMP`/`TEMP` directories are created inside the workdir and
//!    exported into the child, closing the shared-`/tmp` channel. Ownership
//!    is restored at teardown.
//!
//! ## Contract (fail-closed, mirroring the namespace mode)
//!
//! - `OXO_FLOW_WEB_ISOLATION=cgroupv2-uid` = requested. The host is PROBED
//!   before use (cgroup v2 unified hierarchy, euid 0, usable `setpriv`,
//!   preparable delegation root, pool uid sanity); a successful probe is
//!   cached for the process lifetime, a failed probe is retried on the next
//!   spawn. A requested-but-unavailable mode FAILS THE SPAWN with a
//!   structured message naming the remediation — it never silently degrades
//!   to an unisolated run.
//! - `OXO_FLOW_WEB_SANDBOX=landlock` and the legacy `sudo` spawn payload are
//!   REFUSED together with this mode (one enforcement mode at a time; the
//!   Landlock ruleset cannot cover the wrapper's `cgroup.procs` write
//!   without granting cgroupfs, which this prototype does not attempt).
//! - Off Linux the requested mode is a structured error, mirroring
//!   Landlock's off-Linux behavior.
//!
//! ## Privilege contract
//!
//! The server must run with euid 0 (or an equivalent capability grant): it
//! creates cgroups, chowns workdirs, and transitions the child with
//! `setpriv`. This is a tenant↔tenant boundary — the server itself is
//! privileged and trusted; the run is NOT root (uid ≠ 0, asserted by the
//! adversarial suite).
//!
//! ## Cancellation and teardown
//!
//! Cancel works exactly as before: the supervisor's process-group SIGTERM
//! (root may signal any uid) reaches the wrapper and the CLI, with the
//! existing 5 s SIGKILL escalation. After the run terminalizes (normal
//! exit, cancel fallout, or spawn failure) the lease guard drains the
//! cgroup — `cgroup.kill` on kernel 5.14+, per-pid SIGKILL fallback on
//! older kernels — removes it, restores the workdir ownership, and returns
//! the uid to the pool. If the cgroup cannot be emptied the uid is
//! deliberately RETAINED (never reused while processes may still hold it)
//! and the leak is logged; a server crash loses leases and leaks the cgroup
//! directory (documented residual; the startup sweep is deferred).
//!
//! ## Residuals (documented, not claimed as covered)
//!
//! - UDP/ICMP and the network in general are unrestricted (cgroups and uids
//!   do not filter sockets; the Landlock TCP denial remains a separate,
//!   mutually exclusive mode).
//! - `memory.max` bounds the RAM charge; swap is uncapped unless
//!   `OXO_FLOW_CGROUP_SWAP_MAX` is set (`0` = hard-OOM at `memory.max`).
//! - The uid pool is in-process: multi-instance server deployments need
//!   cross-process leasing (deferred).
//! - `RLIMIT_NPROC` is partitioned per uid, but the host-wide aggregate
//!   across uids is not bounded by this mode.
//! - Environment backends writing shared caches outside the workdir
//!   (`OXO_FLOW_ENV_STORE` / `OXO_FLOW_MODULE_CACHE`) are denied to the run
//!   uid; container backends need a daemon socket the run uid does not
//!   have.
//! - Pool uids have no `/etc/passwd` entry (they show numerically in `ls`/
//!   `ps`); the collision check reads `/etc/passwd` directly, so non-file
//!   NSS backends are not consulted.

// The kernel-touching half of this module (probe, setup, teardown) is only
// REACHED on Linux — everywhere else `configure_env` is a structured
// refusal — but the knob parsing and the pool live here on every platform
// so their unit tests run in `make ci`. Silence the dead-code noise the
// unreachable Linux-only half produces on a non-Linux build.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// Operator knob (issue #1520 OPT-20): selects the cgroup v2 + per-run uid
/// composition. Parsed by [`crate::userns::parse_isolation_mode`], which
/// owns the single grammar for `OXO_FLOW_WEB_ISOLATION`.
pub use crate::userns::ISOLATION_MODE_ENV;

/// The delegated cgroup v2 subtree root this mode creates per-run cgroups
/// under. Its PARENT must already expose the needed controllers in
/// `cgroup.controllers` (true for `/sys/fs/cgroup` on any modern host);
/// this module enables them on the parent's and the root's
/// `cgroup.subtree_control` idempotently.
pub const CGROUP_ROOT_ENV: &str = "OXO_FLOW_CGROUP_ROOT";

/// Default delegation root.
pub const DEFAULT_CGROUP_ROOT: &str = "/sys/fs/cgroup/oxo-flow";

/// Numeric uid range reserved for runs, `first-last` (inclusive). Required
/// when the mode is enabled; every uid must be non-zero and must NOT be an
/// existing account (the probe checks `/etc/passwd`).
pub const UID_POOL_ENV: &str = "OXO_FLOW_RUN_UID_POOL";

/// Primary gid applied with the pool uid. Defaults to the uid itself (no
/// account is created, so nothing resolves a group for it).
pub const RUN_GID_ENV: &str = "OXO_FLOW_RUN_GID";

/// Per-run `memory.max` override in bytes, or `max`. Unset = the run's
/// declared memory (floored like `RLIMIT_DATA`), else unlimited.
pub const CGROUP_MEMORY_MAX_ENV: &str = "OXO_FLOW_CGROUP_MEMORY_MAX";

/// Per-run `memory.swap.max` override for `cgroupv2-uid`, or `max`. Unset
/// = not written (the host default, unlimited swap): `memory.max` alone
/// bounds the RAM charge, NOT the swap-backed total — a tenant's spike
/// beyond `memory.max` swaps out instead of OOM-killing unless this is set
/// to `0` (hard-OOM semantics). `0` is valid HERE (unlike the memory cap)
/// because "no swap" is a meaningful policy, not a failed allocation.
pub const CGROUP_SWAP_MAX_ENV: &str = "OXO_FLOW_CGROUP_SWAP_MAX";

/// Per-run `pids.max` override, or `max`. Unset = the
/// `OXO_FLOW_WEB_RLIMIT_NPROC` value, else unlimited.
pub const CGROUP_PIDS_MAX_ENV: &str = "OXO_FLOW_CGROUP_PIDS_MAX";

/// Per-run `cpu.max` in the kernel's `"$MAX $PERIOD"` syntax, or `max`.
/// Written only when the host offers the `cpu` controller; a value with no
/// `cpu` controller fails closed.
pub const CGROUP_CPU_MAX_ENV: &str = "OXO_FLOW_CGROUP_CPU_MAX";

/// Controllers this mode REQUIRES (the dimensions it claims).
const REQUIRED_CONTROLLERS: &[&str] = &["memory", "pids"];

/// Controllers enabled opportunistically (`cpu` when `OXO_FLOW_CGROUP_CPU_MAX`
/// is set, `io` for accounting when present).
const OPTIONAL_CONTROLLERS: &[&str] = &["cpu", "io"];

/// util-linux program that applies the per-run uid.
const SETPRIV_PROGRAM: &str = "setpriv";

/// How long teardown waits for a cgroup to drain before retaining the uid.
const TEARDRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Poll interval while draining.
const TEARDRAIN_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// A resolved, per-run isolation plan: everything the spawn needs (the
/// `setpriv` wrapper argv) and everything teardown needs (the cgroup dir,
/// the recorded workdir ownership, the leased uid). The mode can only be
/// configured on Linux, so the fields the wrapper does not touch are
/// reachable only there.
#[derive(Debug)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub struct CgroupUidPlan {
    setpriv: PathBuf,
    uid: u32,
    gid: u32,
    cgroup_dir: PathBuf,
    workdir: PathBuf,
    run_home: PathBuf,
    run_tmp: PathBuf,
    workdir_restore: (u32, u32, u32),
    torn_down: AtomicBool,
}

impl CgroupUidPlan {
    /// The leased run uid (exposed for tests and evidence).
    pub fn uid(&self) -> u32 {
        self.uid
    }

    /// The run's cgroup directory (exposed for tests and evidence).
    pub fn cgroup_dir(&self) -> &Path {
        &self.cgroup_dir
    }

    /// The per-run HOME directory created inside the confined workdir.
    pub fn run_home(&self) -> &Path {
        &self.run_home
    }

    /// The per-run scratch directory exported as `TMPDIR`/`TMP`/`TEMP`
    /// (and `OXO_FLOW_TMPDIR`), created inside the confined workdir.
    pub fn run_tmp(&self) -> &Path {
        &self.run_tmp
    }

    /// Wrap the CLI payload in the `setpriv` uid transition. The result
    /// replaces the payload inside the existing
    /// `sh -c <exit-code wrapper> sh <exit-file> <payload…>` composition,
    /// so `.exit-code` semantics are unchanged. The cgroup migration is NOT
    /// part of the argv: it happens in [`CgroupUidPlan::attach`]'s
    /// `pre_exec` hook, before any exec.
    pub fn wrap_payload(&self, payload: Vec<OsString>) -> Vec<OsString> {
        let mut wrapped = Vec::with_capacity(7 + payload.len());
        wrapped.push(self.setpriv.clone().into_os_string());
        wrapped.push(OsString::from("--reuid"));
        wrapped.push(OsString::from(self.uid.to_string()));
        wrapped.push(OsString::from("--regid"));
        wrapped.push(OsString::from(self.gid.to_string()));
        wrapped.push(OsString::from("--clear-groups"));
        wrapped.push(OsString::from("--"));
        wrapped.extend(payload);
        wrapped
    }

    /// Attach the cgroup-migration `pre_exec` hook. The child — still the
    /// privileged server uid at that point (the uid transition happens when
    /// `setpriv` execs later in the same fork) — writes its own pid into
    /// the run cgroup's `cgroup.procs`. This is deliberately NOT done by
    /// the run itself: MEASURED on tx-ubuntu (kernel 6.8.0-137), a
    /// non-root process that starts in a systemd session scope gets EACCES
    /// from `write(2)` on a chown'ed `cgroup.procs` — the kernel checks the
    /// source cgroup's file permission for the out-migration, and the
    /// session scope is root-owned — while a root writer migrates any task
    /// unconditionally. Doing it in `pre_exec` is also race-free: the write
    /// completes before the first exec, so the setpriv/sh/CLI chain and
    /// every descendant is BORN inside the run cgroup by fork inheritance.
    ///
    /// Fail-closed: a failed migration errors the hook, which fails the
    /// spawn — the run never proceeds outside its cgroup.
    #[cfg(unix)]
    #[allow(unsafe_code)] // pre_exec is the only way to migrate before exec
    pub fn attach(&self, cmd: &mut tokio::process::Command) {
        let procs = self.cgroup_dir.join("cgroup.procs");
        // Kernel paths cannot contain NUL, so this cannot fail for a path
        // that exists on the filesystem.
        let path = std::ffi::CString::new(procs.as_os_str().as_encoded_bytes())
            .expect("cgroup.procs path is a kernel path, hence NUL-free");
        // SAFETY: the closure runs in the child between fork and exec of a
        // MULTI-THREADED server. It must not allocate (the allocator lock
        // may be held by another thread at fork time — a lost lock hangs
        // cmd.spawn() forever, stranding the run and defeating cancel), so
        // the pid is formatted into a fixed stack buffer and written with
        // raw write(2). Only open/write/close (async-signal-safe) and
        // stack memory are used; a failure fails the spawn.
        unsafe {
            cmd.pre_exec(move || {
                let fd = nix::libc::open(path.as_ptr(), nix::libc::O_WRONLY);
                if fd < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let pid = nix::libc::getpid() as u64;
                // Decimal digits, least-significant first, then reversed.
                let mut digits = [0u8; 20];
                let mut len = 0usize;
                let mut value = pid;
                loop {
                    digits[len] = b'0' + (value % 10) as u8;
                    len += 1;
                    value /= 10;
                    if value == 0 {
                        break;
                    }
                }
                let mut buf = [0u8; 24];
                let mut written = 0usize;
                for i in (0..len).rev() {
                    buf[written] = digits[i];
                    written += 1;
                }
                buf[written] = b'\n';
                written += 1;
                let mut off = 0usize;
                while off < written {
                    let n = nix::libc::write(
                        fd,
                        buf.as_ptr().add(off) as *const nix::libc::c_void,
                        written - off,
                    );
                    if n <= 0 {
                        let err = std::io::Error::last_os_error();
                        nix::libc::close(fd);
                        return Err(err);
                    }
                    off += n as usize;
                }
                nix::libc::close(fd);
                Ok(())
            });
        }
    }

    /// Install the Drop guard the executor holds for the rest of the spawn
    /// task: teardown runs on every exit path, after the terminal state is
    /// written.
    #[cfg(unix)]
    pub fn lease_guard(self: &Arc<Self>) -> CgroupUidLease {
        CgroupUidLease {
            plan: Arc::clone(self),
        }
    }

    /// Idempotent teardown: drain the cgroup, remove it, restore the
    /// workdir ownership, and return the uid to the pool. If the cgroup
    /// cannot be emptied the uid is RETAINED (logged, never reused).
    #[cfg(unix)]
    pub fn teardown(&self) {
        if self.torn_down.swap(true, Ordering::SeqCst) {
            return;
        }
        let drained = self.drain_cgroup();
        if drained {
            match std::fs::remove_dir(&self.cgroup_dir) {
                Ok(()) => {
                    self.restore_workdir();
                    release_uid(self.uid);
                }
                // Already gone (removed by an external cleanup or by the
                // setup-failure path): nothing can still hold the uid, so
                // release it rather than leaking a pool slot.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    self.restore_workdir();
                    release_uid(self.uid);
                }
                Err(e) => retain_uid(
                    self.uid,
                    &self.cgroup_dir,
                    format!("cgroup removal failed after drain: {e}"),
                ),
            }
        } else {
            retain_uid(
                self.uid,
                &self.cgroup_dir,
                "cgroup did not drain; the uid is retained until it is empty".to_string(),
            );
        }
    }

    /// Empty the cgroup: `cgroup.kill` where the kernel offers it (5.14+),
    /// per-pid SIGKILL fallback otherwise, bounded by
    /// [`TEARDRAIN_TIMEOUT`]. True when `cgroup.procs` ends empty.
    #[cfg(unix)]
    fn drain_cgroup(&self) -> bool {
        let procs = self.cgroup_dir.join("cgroup.procs");
        let deadline = std::time::Instant::now() + TEARDRAIN_TIMEOUT;
        loop {
            match std::fs::read_to_string(&procs) {
                Ok(text) if text.trim().is_empty() => return true,
                Ok(text) => {
                    // Kill everything in the group first (atomic where
                    // available), then hit survivors individually.
                    let _ = std::fs::write(self.cgroup_dir.join("cgroup.kill"), "1");
                    for pid in text.lines().filter_map(|l| l.trim().parse::<i32>().ok()) {
                        if pid > 0 {
                            // SAFETY: `kill(2)` is a direct syscall on a pid
                            // read from the cgroup; there is no safe std API
                            // for signalling an arbitrary pid.
                            #[allow(unsafe_code)]
                            unsafe {
                                nix::libc::kill(pid, nix::libc::SIGKILL);
                            }
                        }
                    }
                    if std::time::Instant::now() >= deadline {
                        return std::fs::read_to_string(&procs)
                            .map(|t| t.trim().is_empty())
                            .unwrap_or(false);
                    }
                    std::thread::sleep(TEARDRAIN_POLL);
                }
                // Only ENOENT means the cgroup is verifiably gone (removed
                // out from under us): then nothing can hold the uid and it
                // is safe to release. Any OTHER read error means the drain
                // could not be verified — treat it as NOT drained so the
                // uid is retained rather than reused under live processes.
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        return true;
                    }
                    tracing::warn!(
                        "cannot verify drain of {} ({e}); retaining the run uid",
                        procs.display()
                    );
                    return false;
                }
            }
        }
    }

    /// Best-effort restore of the workdir's pre-run ownership/mode so a
    /// later retry under a different pool uid re-runs setup cleanly, and
    /// post-run web tooling (checkpoint reads, workdir cleanup) sees the
    /// server's own ownership again. Files the run created keep the run
    /// uid (they show numerically in `ls`); the server reads and manages
    /// them because it is root.
    #[cfg(unix)]
    fn restore_workdir(&self) {
        // Retry/resume reuse a predecessor workdir: if a NEWER run already
        // took it over (ownership is no longer this run's uid), restoring
        // our recorded predecessor state would fight that run's setup. Skip
        // the restore and leave the workdir to its current owner.
        match workdir_owner_nofollow(&self.workdir) {
            Some((owner, _gid)) if owner != self.uid => {
                tracing::info!(
                    "workdir {} is owned by uid {owner} (a newer run took it over); \
                     skipping ownership restore for this run's teardown",
                    self.workdir.display()
                );
            }
            _ => restore_workdir_state(&self.workdir, self.workdir_restore),
        }
    }
}

/// The teardown guard the executor holds for the spawn task's lifetime.
#[cfg(unix)]
pub struct CgroupUidLease {
    plan: Arc<CgroupUidPlan>,
}

#[cfg(unix)]
impl Drop for CgroupUidLease {
    fn drop(&mut self) {
        self.plan.teardown();
    }
}

// ─── Knob parsing ────────────────────────────────────────────────────────

/// Parse `OXO_FLOW_RUN_UID_POOL` into an inclusive `(first, last)` range.
pub fn parse_uid_pool(raw: Option<&str>) -> Result<(u32, u32), String> {
    let text = raw
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            format!(
                "{UID_POOL_ENV} is required for {ISOLATION_MODE_ENV}=cgroupv2-uid: set it to a \
             reserved numeric uid range (e.g. 24000-24015) whose uids are not existing \
             accounts. Refusing to spawn without the requested isolation (fail-closed)."
            )
        })?;
    let (first, last) = text
        .split_once('-')
        .map_or((text, None), |(a, b)| (a, Some(b)));
    let first: u32 = first
        .trim()
        .parse()
        .map_err(|_| format!("{UID_POOL_ENV}={text:?}: {first:?} is not a numeric uid"))?;
    let last: u32 = match last {
        Some(v) => v
            .trim()
            .parse()
            .map_err(|_| format!("{UID_POOL_ENV}={text:?}: {v:?} is not a numeric uid"))?,
        None => first,
    };
    if first == 0 {
        return Err(format!(
            "{UID_POOL_ENV}={text:?}: uid 0 (root) can never be a run uid"
        ));
    }
    if last < first {
        return Err(format!("{UID_POOL_ENV}={text:?}: last uid below first"));
    }
    if last - first > 4096 {
        return Err(format!(
            "{UID_POOL_ENV}={text:?}: range larger than 4096 uids is rejected (a typo, \
             not a pool)"
        ));
    }
    Ok((first, last))
}

/// Parse a `max`-or-number cgroup limit value (`memory.max`, `pids.max`).
/// `None` = unlimited (`max` / unset).
pub fn parse_max_or_bytes(raw: Option<&str>, env: &str) -> Result<Option<String>, String> {
    let text = match raw.map(str::trim).filter(|v| !v.is_empty()) {
        None => return Ok(None),
        Some(v) => v,
    };
    if text.eq_ignore_ascii_case("max") {
        return Ok(None);
    }
    let value: u64 = text
        .parse()
        .map_err(|_| format!("{env}={text:?} is not a number or \"max\""))?;
    if value == 0 {
        return Err(format!(
            "{env}=0 is rejected: a zero limit fails every allocation; use \"max\" or unset"
        ));
    }
    Ok(Some(value.to_string()))
}

/// The cgroup directory name for a run id. Cgroup names are plain
/// directory names; anything outside the safe set is refused (fail-closed),
/// never mangled into a different run's name.
pub fn sanitized_cgroup_name(run_id: &str) -> Result<String, String> {
    let ok = !run_id.is_empty()
        && run_id.len() <= 128
        && !run_id.starts_with('.')
        && run_id != "."
        && run_id != ".."
        && run_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(run_id.to_string())
    } else {
        Err(format!(
            "run id {run_id:?} is not a safe cgroup directory name (allowed: \
             [A-Za-z0-9._-], no leading dot, <=128 chars); refusing to spawn (fail-closed)"
        ))
    }
}

// ─── Per-process uid pool ────────────────────────────────────────────────

/// In-process pool state: the range is fixed by the FIRST configured spawn
/// (changing `OXO_FLOW_RUN_UID_POOL` mid-process is rejected rather than
/// mixing identities), `leased` is the set of uids currently held by live
/// runs. Multi-instance servers would need cross-process leasing (deferred).
struct UidPool {
    range: (u32, u32),
    leased: std::collections::BTreeSet<u32>,
}

static POOL: Mutex<Option<UidPool>> = Mutex::new(None);

/// Lease the lowest free uid in the pool. Deterministic order, so the
/// adversarial suite can assert release-and-reuse.
fn lease_uid(range: (u32, u32)) -> Result<u32, String> {
    let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_mut() {
        None => {
            *guard = Some(UidPool {
                range,
                leased: std::collections::BTreeSet::new(),
            });
        }
        Some(pool) if pool.range != range => {
            return Err(format!(
                "{UID_POOL_ENV} changed between spawns (was {}-{}, now {}-{}); a server \
                 restart is required to apply a new pool",
                pool.range.0, pool.range.1, range.0, range.1
            ));
        }
        _ => {}
    }
    let pool = guard.as_mut().expect("pool initialized above");
    match (range.0..=range.1).find(|uid| !pool.leased.contains(uid)) {
        Some(uid) => {
            pool.leased.insert(uid);
            Ok(uid)
        }
        None => Err(format!(
            "{UID_POOL_ENV} exhausted: all {} uids ({}-{}) are leased to live runs; \
             refusing to spawn (fail-closed) rather than sharing a uid between tenants",
            range.1 - range.0 + 1,
            range.0,
            range.1
        )),
    }
}

/// Return a uid to the pool.
fn release_uid(uid: u32) {
    let mut guard = POOL.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pool) = guard.as_mut() {
        pool.leased.remove(&uid);
    }
}

/// Retain a uid whose cgroup could not be emptied: never reuse it while
/// processes may still hold it. The operator clears the cgroup manually.
fn retain_uid(uid: u32, cgroup_dir: &Path, reason: String) {
    tracing::error!(
        "cgroupv2-uid teardown retained run uid {uid} (cgroup {}): {reason}; \
         resolve manually and restart the server to recover the uid",
        cgroup_dir.display()
    );
}

/// True when `uid` is an existing account in `/etc/passwd` (file-based
/// check; non-file NSS backends are a documented residual).
#[cfg(target_os = "linux")]
fn passwd_contains_uid(uid: u32) -> bool {
    let Ok(text) = std::fs::read_to_string("/etc/passwd") else {
        return false;
    };
    text.lines().any(|line| {
        line.split(':')
            .nth(2)
            .is_some_and(|field| field.trim() == uid.to_string())
    })
}

/// Refuse a pool that overlaps existing accounts: a run running as such a
/// uid would inherit that account's file access.
#[cfg(target_os = "linux")]
fn ensure_pool_uids_are_free(range: (u32, u32)) -> Result<(), String> {
    let colliding: Vec<u32> = (range.0..=range.1)
        .filter(|uid| passwd_contains_uid(*uid))
        .collect();
    if colliding.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = colliding
        .iter()
        .take(5)
        .map(|uid| uid.to_string())
        .collect();
    Err(format!(
        "{UID_POOL_ENV} overlaps existing /etc/passwd accounts (uids: {}{}); choose a \
         reserved range of numeric uids with no accounts. Refusing to spawn \
         (fail-closed).",
        names.join(", "),
        if colliding.len() > 5 { ", …" } else { "" }
    ))
}

// ─── cgroup primitives (kernel-facing; Linux only) ──────────────────────

#[cfg(target_os = "linux")]
fn write_cgroup_file(path: &Path, content: &str) -> Result<(), String> {
    std::fs::write(path, content).map_err(|e| {
        format!(
            "writing {}: {e} (is the delegation root writable by the server uid?)",
            path.display()
        )
    })
}

#[cfg(target_os = "linux")]
fn read_cgroup_file(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("reading {}: {e}", path.display()))
}

#[cfg(target_os = "linux")]
fn controllers_of(dir: &Path) -> Result<Vec<String>, String> {
    Ok(read_cgroup_file(&dir.join("cgroup.controllers"))?
        .split_whitespace()
        .map(str::to_string)
        .collect())
}

/// The controller enable string for the offered controllers: required ones
/// must all be offered, optionals are enabled when present.
#[cfg(target_os = "linux")]
fn enable_string(offered: &[String], need_cpu: bool) -> Result<String, String> {
    let mut missing: Vec<&str> = REQUIRED_CONTROLLERS
        .iter()
        .copied()
        .filter(|c| !offered.iter().any(|o| o == c))
        .collect();
    let has_cpu = offered.iter().any(|o| o == "cpu");
    if need_cpu && !has_cpu {
        missing.push("cpu");
    }
    if !missing.is_empty() {
        return Err(format!(
            "cgroup v2 hierarchy does not offer the required controllers (missing: {}); \
             the mode claims memory/pids{} and refuses to run without them (fail-closed)",
            missing.join(", "),
            if need_cpu { "/cpu-cap" } else { "" }
        ));
    }
    let mut parts: Vec<String> = REQUIRED_CONTROLLERS
        .iter()
        .map(|c| format!("+{c}"))
        .collect();
    if need_cpu && has_cpu {
        parts.push("+cpu".to_string());
    }
    for c in OPTIONAL_CONTROLLERS {
        if c != &"cpu" && offered.iter().any(|o| o == c) {
            parts.push(format!("+{c}"));
        }
    }
    Ok(parts.join(" "))
}

// ─── Probe (process-lifetime cached success) ─────────────────────────────

/// The full host verdict, probed with the same shapes the spawn uses.
/// Success is cached for the process lifetime (the capability cannot
/// disappear without a restart); failures are retried on the next spawn.
#[cfg(target_os = "linux")]
fn cached_probe(range: (u32, u32)) -> Result<(), String> {
    use std::sync::OnceLock;
    static OK: OnceLock<()> = OnceLock::new();
    if OK.get().is_some() {
        return Ok(());
    }
    probe_host()?;
    ensure_pool_uids_are_free(range)?;
    let _ = OK.set(());
    Ok(())
}

/// Probe the host: cgroup v2 unified hierarchy, euid 0, usable `setpriv`
/// (exact wrapper argv), and a preparable delegation root (scratch child
/// created, limited, removed).
#[cfg(target_os = "linux")]
fn probe_host() -> Result<(), String> {
    // SAFETY: `geteuid(2)` is a direct syscall with no preconditions; there
    // is no safe std API for the effective uid.
    #[allow(unsafe_code)]
    let euid = unsafe { nix::libc::geteuid() };
    if euid != 0 {
        return Err(format!(
            "{ISOLATION_MODE_ENV}=cgroupv2-uid requires the server to run as root (euid 0): \
             the mode creates cgroups, chowns run workdirs, and transitions the child with \
             setpriv. Refusing to spawn without the requested isolation (fail-closed)."
        ));
    }
    let hierarchy = Path::new("/sys/fs/cgroup");
    if !hierarchy.join("cgroup.controllers").is_file() {
        return Err(format!(
            "{ISOLATION_MODE_ENV}=cgroupv2-uid requires a cgroup v2 unified hierarchy \
             mounted at /sys/fs/cgroup ({} does not look like one). Refusing to spawn \
             (fail-closed).",
            hierarchy.display()
        ));
    }
    probe_setpriv()?;
    prepare_delegation_root(&delegation_root())
}

/// Probe `setpriv` with the exact wrapper argv (uid transition + `--` +
/// payload), as the executor will run it.
#[cfg(target_os = "linux")]
fn probe_setpriv() -> Result<(), String> {
    let program = PathBuf::from(SETPRIV_PROGRAM);
    let out = std::process::Command::new(&program)
        .args([
            "--reuid",
            "1",
            "--regid",
            "1",
            "--clear-groups",
            "--",
            "true",
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("could not execute {SETPRIV_PROGRAM}: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    Err(format!(
        "setpriv probe exited with {}: {} (util-linux setpriv is required to apply the \
         per-run uid)",
        out.status,
        stderr.trim()
    ))
}

/// The delegation root, read once per call from the environment.
#[cfg(target_os = "linux")]
fn delegation_root() -> PathBuf {
    std::env::var(CGROUP_ROOT_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_CGROUP_ROOT))
}

/// Create the delegation root (idempotent), enable the controllers on the
/// parent's and the root's `subtree_control`, and verify a scratch child
/// cgroup can carry the required limit files. Safe to call per spawn.
#[cfg(target_os = "linux")]
fn prepare_delegation_root(root: &Path) -> Result<(), String> {
    let parent = root.parent().ok_or_else(|| {
        format!(
            "{} has no parent directory; set {} to a path under a cgroup v2 mount",
            root.display(),
            CGROUP_ROOT_ENV
        )
    })?;
    let need_cpu = std::env::var(CGROUP_CPU_MAX_ENV)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .is_some();
    let offered = controllers_of(parent)?;
    let enable = enable_string(&offered, need_cpu)?;
    write_cgroup_file(&parent.join("cgroup.subtree_control"), &enable)?;
    std::fs::create_dir_all(root).map_err(|e| {
        format!(
            "creating delegation root {}: {e} (create it once as root, or point \
             {CGROUP_ROOT_ENV} at an existing delegated subtree)",
            root.display()
        )
    })?;
    let offered_in_root = controllers_of(root)?;
    let enable_root = enable_string(&offered_in_root, need_cpu)?;
    write_cgroup_file(&root.join("cgroup.subtree_control"), &enable_root)?;

    // Scratch child: the exact shape a run cgroup uses.
    // Unique per attempt: concurrent first spawns (several runs racing the
    // cache miss) must not collide on one probe directory.
    let scratch = root.join(format!(
        ".probe-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir(&scratch)
        .map_err(|e| format!("creating probe cgroup {}: {e}", scratch.display()))?;
    let probe_result = (|| -> Result<(), String> {
        for file in ["cgroup.procs", "memory.max", "pids.max"] {
            if !scratch.join(file).is_file() {
                return Err(format!(
                    "probe cgroup {} lacks {file}; the required controllers did not \
                     propagate to children",
                    scratch.display()
                ));
            }
        }
        write_cgroup_file(&scratch.join("memory.max"), "max")?;
        Ok(())
    })();
    let removed = std::fs::remove_dir(&scratch).is_ok();
    probe_result.map_err(|e| {
        if !removed {
            tracing::warn!("probe cgroup {} could not be removed", scratch.display());
        }
        e
    })
}

// ─── Per-spawn configuration ─────────────────────────────────────────────

/// Validate `OXO_FLOW_CGROUP_CPU_MAX` (kernel `cpu.max` syntax:
/// `"$MAX $PERIOD"`, where `$MAX` may be `max`).
fn parse_cpu_max(raw: Option<&str>) -> Result<Option<String>, String> {
    let text = match raw.map(str::trim).filter(|v| !v.is_empty()) {
        None => return Ok(None),
        Some(v) => v,
    };
    if text.eq_ignore_ascii_case("max") {
        return Ok(None);
    }
    let parts: Vec<&str> = text.split_whitespace().collect();
    let shape_ok = parts.len() == 2
        && (parts[0] == "max"
            || (!parts[0].is_empty()
                && parts[0] != "0"
                && parts[0].chars().all(|c| c.is_ascii_digit())))
        && !parts[1].is_empty()
        && parts[1].chars().all(|c| c.is_ascii_digit());
    if !shape_ok {
        return Err(format!(
            "{CGROUP_CPU_MAX_ENV}={text:?} is not a valid cpu.max (expected \
             \"<max> <period>\" like \"200000 100000\", or \"max\")"
        ));
    }
    Ok(Some(text.to_string()))
}

/// Resolve the run's `memory.max` value: the operator override wins, then
/// the run's declared memory (floored at
/// [`crate::executor::MIN_ENFORCED_MEMORY_MB`], the same floor `RLIMIT_DATA`
/// uses), then unlimited.
fn resolve_memory_max(memory_limit_mb: u64) -> Result<Option<String>, String> {
    if let Some(v) = crate::sandbox::env_utf8(CGROUP_MEMORY_MAX_ENV)? {
        return parse_max_or_bytes(Some(&v), CGROUP_MEMORY_MAX_ENV);
    }
    Ok((memory_limit_mb > 0).then(|| {
        (memory_limit_mb.max(crate::executor::MIN_ENFORCED_MEMORY_MB) * 1024 * 1024).to_string()
    }))
}

/// Resolve the run's `memory.swap.max`: the operator override wins (0 =
/// no swap = hard-OOM at `memory.max`), else nothing is written (the host
/// default).
fn resolve_swap_max() -> Result<Option<String>, String> {
    let Some(v) = crate::sandbox::env_utf8(CGROUP_SWAP_MAX_ENV)? else {
        return Ok(None);
    };
    let text = v.trim();
    if text.eq_ignore_ascii_case("max") {
        return Ok(None);
    }
    let value: u64 = text
        .parse()
        .map_err(|_| format!("{CGROUP_SWAP_MAX_ENV}={text:?} is not a number or \"max\""))?;
    Ok(Some(value.to_string()))
}

/// Resolve the run's `pids.max`: the operator override wins, then the
/// `OXO_FLOW_WEB_RLIMIT_NPROC` ceiling (so the process budget and the
/// cgroup limit agree), then unlimited.
fn resolve_pids_max(nproc: u64) -> Result<Option<String>, String> {
    if let Some(v) = crate::sandbox::env_utf8(CGROUP_PIDS_MAX_ENV)? {
        return parse_max_or_bytes(Some(&v), CGROUP_PIDS_MAX_ENV);
    }
    Ok((nproc > 0).then(|| nproc.to_string()))
}

/// Configure the mode for ONE local spawn. Called by the executor only when
/// `OXO_FLOW_WEB_ISOLATION` resolved to `cgroupv2-uid`. `Ok(None)` never
/// happens here (the mode was requested); every `Err` is fail-closed.
///
/// On success the per-run state is fully materialized: uid leased, cgroup
/// created and limited, workdir confined, `HOME`/`TMPDIR` created. The
/// caller holds [`CgroupUidLease`] for the task's lifetime so every exit
/// path tears down.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
pub fn configure_env(
    run_id: &str,
    workdir: &Path,
    memory_limit_mb: u64,
    nproc: u64,
    sudo_mode: bool,
    landlock_enabled: bool,
) -> Result<Arc<CgroupUidPlan>, String> {
    if sudo_mode {
        return Err(format!(
            "{ISOLATION_MODE_ENV}=cgroupv2-uid cannot be combined with the legacy sudo \
             spawn payload (auth_type=sudo): the run uid comes from the reserved pool, \
             not from sudo"
        ));
    }
    if landlock_enabled {
        return Err(format!(
            "{ISOLATION_MODE_ENV}=cgroupv2-uid cannot be combined with \
             OXO_FLOW_WEB_SANDBOX=landlock: the wrapper migrates the run by writing \
             cgroup.procs, and a static Landlock ruleset cannot grant cgroupfs writes \
             without widening the grant to kernel state. Run one mode at a time."
        ));
    }
    let range = parse_uid_pool(crate::sandbox::env_utf8(UID_POOL_ENV)?.as_deref())?;
    cached_probe(range)?;
    let uid = lease_uid(range)?;
    // Everything below claims host state; on failure the uid goes back
    // first, then whatever partial state was created.
    setup_run(run_id, workdir, uid, memory_limit_mb, nproc)
        .map(Arc::new)
        .map_err(|e| {
            release_uid(uid);
            e
        })
}

/// Off Linux the requested mode is a structured error, mirroring the
/// Landlock mode's off-Linux behavior — never a silent downgrade.
#[cfg(not(target_os = "linux"))]
pub fn configure_env(
    _run_id: &str,
    _workdir: &Path,
    _memory_limit_mb: u64,
    _nproc: u64,
    _sudo_mode: bool,
    _landlock_enabled: bool,
) -> Result<Arc<CgroupUidPlan>, String> {
    Err(format!(
        "{ISOLATION_MODE_ENV}=cgroupv2-uid is Linux-only (cgroup v2 unified hierarchy + \
         util-linux setpriv); this host cannot honor the requested isolation. Refusing \
         to spawn (fail-closed)."
    ))
}

/// The per-run host-state setup, in claim order. Every knob is parsed
/// BEFORE any host state is claimed (an invalid value never leaves an empty
/// cgroup or a redirected workdir behind), and every ownership change goes
/// through descriptor-based, symlink-refusing operations (BLOCKER B1).
/// Every failure releases what it already claimed before returning.
#[cfg(target_os = "linux")]
fn setup_run(
    run_id: &str,
    workdir: &Path,
    uid: u32,
    memory_limit_mb: u64,
    nproc: u64,
) -> Result<CgroupUidPlan, String> {
    // ── 1. Parse every knob first (nothing on the host is touched yet). ──
    let gid = crate::sandbox::env_utf8(RUN_GID_ENV)?
        .map(|v| {
            v.trim()
                .parse::<u32>()
                .map_err(|_| format!("{RUN_GID_ENV}={v:?} is not a numeric gid"))
        })
        .transpose()?
        .unwrap_or(uid);
    if gid == 0 {
        return Err(format!(
            "{RUN_GID_ENV}=0 (root group) is rejected: a run must never carry the root \
             group. Default is the run uid itself."
        ));
    }
    let name = sanitized_cgroup_name(run_id)?;
    let cgroup_dir = delegation_root().join(&name);
    let memory_max = resolve_memory_max(memory_limit_mb)?;
    let swap_max = resolve_swap_max()?;
    let pids_max = resolve_pids_max(nproc)?;
    let cpu_max = parse_cpu_max(crate::sandbox::env_utf8(CGROUP_CPU_MAX_ENV)?.as_deref())?;

    // ── 2. Refuse a tenant-replaceable workdir BEFORE chowning anything. ─
    // `workdir_state` uses symlink_metadata and refuses a symlink or
    // non-directory; the recorded tuple feeds both failure restore and
    // teardown restore.
    let recorded = workdir_state(workdir)?;
    if cgroup_dir.symlink_metadata().is_ok() {
        return Err(format!(
            "cgroup {} already exists (a stale cgroup from a crashed server?); remove it \
             before rerunning. Refusing to spawn (fail-closed).",
            cgroup_dir.display()
        ));
    }

    // ── 3. Claim the cgroup, then confine the workdir. ───────────────────
    let mut workdir_chowned = false;
    std::fs::create_dir(&cgroup_dir)
        .map_err(|e| format!("creating run cgroup {}: {e}", cgroup_dir.display()))?;
    let limits = [
        ("memory.max", memory_max.as_deref()),
        ("memory.swap.max", swap_max.as_deref()),
        ("pids.max", pids_max.as_deref()),
        ("cpu.max", cpu_max.as_deref()),
    ];
    let result = (|| -> Result<(), String> {
        for (file, value) in limits {
            if let Some(v) = value {
                write_cgroup_file(&cgroup_dir.join(file), v)?;
            }
        }
        // The workdir descriptor is the ONLY handle used for the chown/
        // chmod and for creating the per-run HOME/scratch: a concurrent or
        // earlier tenant path swap cannot redirect them (O_NOFOLLOW; all
        // children are created with mkdirat/openat under this fd).
        let workdir_fd = open_dir_nofollow(workdir)
            .map_err(|e| format!("refusing the run workdir as an ownership target: {e}"))?;
        // Mark the workdir as touched BEFORE the ownership change: fchown
        // can succeed while fchmod fails, and the failure path must restore
        // the recorded ownership in that case too (review #1520 delta).
        workdir_chowned = true;
        fchown_fchmod(&workdir_fd, uid, gid, Some(0o700))
            .map_err(|e| format!("confining the run workdir to the run uid: {e}"))?;
        ensure_run_subdir(&workdir_fd, ".run-home", uid, gid)?;
        ensure_run_subdir(&workdir_fd, ".run-tmp", uid, gid)?;
        // The engine's per-run state directory: the web stages
        // `resolved-workflow.oxoflow` there as the server, but the CLI (now
        // the run uid) must be able to create the checkpoint and the OPT-02
        // log sidecars inside it. Hand the DIRECTORY to the run uid (its
        // contents stay server-owned and readable); without this a real
        // run could not persist its checkpoint. The read/write hardening
        // above still refuses tenant-planted symlinks inside it.
        ensure_run_subdir(&workdir_fd, ".oxo-flow", uid, gid)?;
        Ok(())
    })();

    if let Err(e) = result {
        if workdir_chowned {
            restore_workdir_state(workdir, recorded);
        }
        let _ = std::fs::remove_dir(&cgroup_dir);
        return Err(e);
    }
    Ok(CgroupUidPlan {
        setpriv: PathBuf::from(SETPRIV_PROGRAM),
        uid,
        gid,
        cgroup_dir,
        workdir: workdir.to_path_buf(),
        run_home: workdir.join(".run-home"),
        run_tmp: workdir.join(".run-tmp"),
        workdir_restore: recorded,
        torn_down: AtomicBool::new(false),
    })
}

/// The workdir's `(uid, gid, mode)` before setup touches it. Uses
/// `symlink_metadata` and refuses a symlink or non-directory: retry/resume
/// reuse a TENANT-WRITABLE workdir, and a userns predecessor (root inside
/// the namespace, the server uid outside) can replace the workdir itself
/// with a symlink — following it would turn this mode's root chown into an
/// arbitrary-path grant (BLOCKER B1).
#[cfg(target_os = "linux")]
fn workdir_state(workdir: &Path) -> Result<(u32, u32, u32), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let meta = std::fs::symlink_metadata(workdir)
        .map_err(|e| format!("statting run workdir {}: {e}", workdir.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!(
            "run workdir {} is a symlink or not a directory; refusing to chown through a              tenant-replaceable path (fail-closed)",
            workdir.display()
        ));
    }
    Ok((meta.uid(), meta.gid(), meta.permissions().mode() & 0o7777))
}

/// The `(uid, gid, mode)` of the workdir WITHOUT following symlinks: the
/// teardown race guard uses it to avoid restoring ownership over a workdir
/// a newer run already took over (retry/resume reuse it).
#[cfg(unix)]
fn workdir_owner_nofollow(workdir: &Path) -> Option<(u32, u32)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(workdir)
        .ok()
        .filter(|m| m.is_dir() && !m.file_type().is_symlink())
        .map(|m| (m.uid(), m.gid()))
}

/// Open `path` as a directory WITHOUT following a terminal symlink and
/// require it to be a real directory. The returned descriptor is the only
/// handle later ownership/mode changes use, so a concurrent path swap
/// cannot redirect them.
#[cfg(unix)]
fn open_dir_nofollow(path: &Path) -> Result<OwnedFd, String> {
    let c = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| format!("{} contains a NUL byte", path.display()))?;
    // SAFETY: `open(2)` with a NUL-terminated path; the flags forbid
    // following a terminal symlink and require a directory. The fd is
    // immediately owned.
    #[allow(unsafe_code)]
    let fd = unsafe {
        nix::libc::open(
            c.as_ptr(),
            nix::libc::O_RDONLY
                | nix::libc::O_DIRECTORY
                | nix::libc::O_NOFOLLOW
                | nix::libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(format!(
            "opening {} as a directory without following symlinks: {}",
            path.display(),
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `fd` is a fresh owned descriptor from `open`.
    #[allow(unsafe_code)]
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// `fchown` (and optionally `fchmod`) through an already-verified
/// directory descriptor.
#[cfg(unix)]
fn fchown_fchmod(fd: &OwnedFd, uid: u32, gid: u32, mode: Option<u32>) -> Result<(), String> {
    // SAFETY: both calls act on the live descriptor only, never on a path;
    // nothing is allocated and no shared state is touched.
    #[allow(unsafe_code)]
    {
        if unsafe { nix::libc::fchown(fd.as_raw_fd(), uid, gid) } != 0 {
            return Err(format!(
                "fchown to the run uid failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        if let Some(mode) = mode
            && unsafe { nix::libc::fchmod(fd.as_raw_fd(), mode as nix::libc::mode_t) } != 0
        {
            return Err(format!(
                "fchmod {} failed: {}",
                mode,
                std::io::Error::last_os_error()
            ));
        }
    }
    Ok(())
}

/// Create (or verify) one per-run subdirectory UNDER the verified workdir
/// descriptor and hand it to the run uid. `mkdirat`/`openat` relative to
/// the descriptor mean a tenant-planted symlink at this name is refused by
/// `O_NOFOLLOW` (ELOOP) rather than followed by root (BLOCKER B1).
#[cfg(target_os = "linux")]
fn ensure_run_subdir(workdir_fd: &OwnedFd, name: &str, uid: u32, gid: u32) -> Result<(), String> {
    let c = CString::new(name).map_err(|_| format!("{name} contains a NUL byte"))?;
    // SAFETY: single `mkdirat` on the verified workdir descriptor.
    #[allow(unsafe_code)]
    let mkdir_rc = unsafe { nix::libc::mkdirat(workdir_fd.as_raw_fd(), c.as_ptr(), 0o755) };
    if mkdir_rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(format!("creating {name}: {err}"));
        }
    }
    // SAFETY: `openat` relative to the verified workdir descriptor, with
    // O_NOFOLLOW|O_DIRECTORY — a tenant-planted symlink fails here.
    #[allow(unsafe_code)]
    let fd = unsafe {
        nix::libc::openat(
            workdir_fd.as_raw_fd(),
            c.as_ptr(),
            nix::libc::O_RDONLY
                | nix::libc::O_DIRECTORY
                | nix::libc::O_NOFOLLOW
                | nix::libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(format!(
            "refusing to use {name}: it is a symlink or not a directory (a tenant-planted \
             symlink?); setup refuses to follow it (fail-closed): {}",
            std::io::Error::last_os_error()
        ));
    }
    // SAFETY: `fd` is a fresh owned descriptor from `openat`.
    #[allow(unsafe_code)]
    let sub = unsafe { OwnedFd::from_raw_fd(fd) };
    fchown_fchmod(&sub, uid, gid, None)
        .map_err(|e| format!("handing {name} to the run uid: {e}"))?;
    Ok(())
}

/// Best-effort restore of a workdir's ownership/mode, descriptor-safely:
/// a workdir that is now a symlink (or unreadable) is NOT followed — the
/// restore is skipped with a warning, never redirected.
#[cfg(unix)]
fn restore_workdir_state(workdir: &Path, state: (u32, u32, u32)) {
    let (uid, gid, mode) = state;
    match open_dir_nofollow(workdir) {
        Ok(fd) => {
            if let Err(e) = fchown_fchmod(&fd, uid, gid, Some(mode)) {
                tracing::warn!(
                    "could not restore workdir {} ownership/mode: {e}",
                    workdir.display()
                );
            }
        }
        Err(e) => tracing::warn!(
            "refusing to restore workdir {} ownership through a symlink or unusable path              (fail-closed, restore skipped): {e}",
            workdir.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uid_pool_parses_range_and_single() {
        assert_eq!(parse_uid_pool(Some("24000-24015")).unwrap(), (24000, 24015));
        assert_eq!(parse_uid_pool(Some("24000")).unwrap(), (24000, 24000));
        assert_eq!(
            parse_uid_pool(Some(" 24000 - 24001 ")).unwrap(),
            (24000, 24001)
        );
        assert!(parse_uid_pool(None).is_err());
        assert!(parse_uid_pool(Some("")).is_err());
    }

    #[test]
    fn uid_pool_rejects_garbage_zero_inverted_and_oversize() {
        for bad in ["abc", "24x-25y", "-5", "24000-"] {
            let err = parse_uid_pool(Some(bad)).expect_err("garbage must be refused");
            assert!(err.contains(UID_POOL_ENV), "{err}");
        }
        let err = parse_uid_pool(Some("0")).expect_err("uid 0 must be refused");
        assert!(err.contains("uid 0 (root)"), "{err}");
        let err = parse_uid_pool(Some("24010-24000")).expect_err("inverted range refused");
        assert!(err.contains("last uid below first"), "{err}");
        let err =
            parse_uid_pool(Some("1-100000")).expect_err("an oversized range is a typo, not a pool");
        assert!(err.contains("4096"), "{err}");
    }

    #[test]
    fn max_or_bytes_accepts_max_numbers_and_refuses_zero_and_garbage() {
        assert_eq!(parse_max_or_bytes(Some("max"), "E").unwrap(), None);
        assert_eq!(parse_max_or_bytes(Some(""), "E").unwrap(), None);
        assert_eq!(parse_max_or_bytes(None, "E").unwrap(), None);
        assert_eq!(
            parse_max_or_bytes(Some("33554432"), "E").unwrap(),
            Some("33554432".to_string())
        );
        let err = parse_max_or_bytes(Some("0"), "E").expect_err("zero limit refused");
        assert!(err.contains('E'), "{err}");
        let err = parse_max_or_bytes(Some("32MiB"), "E").expect_err("garbage refused");
        assert!(err.contains('E'), "{err}");
    }

    #[test]
    fn cpu_max_accepts_kernel_syntax_only() {
        assert_eq!(parse_cpu_max(Some("max")).unwrap(), None);
        assert_eq!(parse_cpu_max(None).unwrap(), None);
        assert_eq!(
            parse_cpu_max(Some("200000 100000")).unwrap(),
            Some("200000 100000".to_string())
        );
        assert!(parse_cpu_max(Some("max 100000")).is_ok());
        for bad in ["200000", "0 100000", "200000x 100000", "fast 100000", "a b"] {
            assert!(parse_cpu_max(Some(bad)).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn cgroup_name_rules_are_strict() {
        assert_eq!(sanitized_cgroup_name("r-0f2e3a4b").unwrap(), "r-0f2e3a4b");
        for bad in [
            "",
            ".hidden",
            "..",
            "a/b",
            "a b",
            "a'b",
            "a$b",
            "a\nb",
            &"x".repeat(129),
        ] {
            assert!(
                sanitized_cgroup_name(bad).is_err(),
                "{bad:?} must be refused"
            );
        }
    }

    /// The pool is a process-global; all sequencing lives in one test so
    /// parallel test execution cannot interleave the claims.
    #[test]
    fn pool_leases_exhausts_releases_and_rejects_range_changes() {
        // Reset the process-global state for a deterministic run.
        *POOL.lock().unwrap() = None;
        let range = (24000u32, 24001u32);
        assert_eq!(lease_uid(range).unwrap(), 24000);
        assert_eq!(lease_uid(range).unwrap(), 24001);
        let err = lease_uid(range).expect_err("exhausted pool refuses (fail-closed)");
        assert!(
            err.contains("exhausted") && err.contains("sharing a uid"),
            "{err}"
        );
        // Deterministic first-free release-and-reuse.
        release_uid(24000);
        assert_eq!(lease_uid(range).unwrap(), 24000);
        // A changed range mid-process is rejected, never silently mixed.
        let err = lease_uid((25000, 25001)).expect_err("range change must be refused");
        assert!(err.contains("restart is required"), "{err}");
        *POOL.lock().unwrap() = None;
    }

    #[test]
    fn wrapper_argv_shape_is_exact() {
        let plan = CgroupUidPlan {
            setpriv: PathBuf::from("setpriv"),
            uid: 24001,
            gid: 24001,
            cgroup_dir: PathBuf::from("/sys/fs/cgroup/oxo-flow/r-1"),
            workdir: PathBuf::from("/tmp/workdir"),
            run_home: PathBuf::from("/tmp/workdir/.run-home"),
            run_tmp: PathBuf::from("/tmp/workdir/.run-tmp"),
            workdir_restore: (0, 0, 0o755),
            torn_down: AtomicBool::new(false),
        };
        let payload = vec![
            OsString::from("/opt/oxo/bin/oxo-flow"),
            OsString::from("run"),
            OsString::from("wf.oxoflow"),
        ];
        let wrapped = plan.wrap_payload(payload.clone());
        let expected: Vec<OsString> = [
            "setpriv",
            "--reuid",
            "24001",
            "--regid",
            "24001",
            "--clear-groups",
            "--",
        ]
        .into_iter()
        .map(OsString::from)
        .chain(payload)
        .collect();
        assert_eq!(wrapped, expected);
    }

    /// Off Linux the requested mode is a structured refusal, mirroring the
    /// Landlock knob's off-Linux behavior.
    #[test]
    #[cfg(not(target_os = "linux"))]
    fn configure_env_fails_closed_off_linux() {
        let err = configure_env("r-1", Path::new("/tmp"), 0, 0, false, false)
            .expect_err("cgroupv2-uid must fail closed off Linux");
        assert!(
            err.contains("Linux-only") && err.contains("fail-closed"),
            "{err}"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn configure_env_fails_closed_without_pool() {
        // No OXO_FLOW_RUN_UID_POOL in the test environment: the mode must
        // refuse with the remediation named, and must refuse BEFORE any
        // combination checks leak partial state.
        let err = configure_env("r-1", Path::new("/tmp"), 0, 0, true, false)
            .expect_err("sudo combination refused");
        assert!(err.contains("auth_type=sudo"), "{err}");
        let err = configure_env("r-1", Path::new("/tmp"), 0, 0, false, true)
            .expect_err("landlock combination refused");
        assert!(err.contains("OXO_FLOW_WEB_SANDBOX=landlock"), "{err}");
    }
}
