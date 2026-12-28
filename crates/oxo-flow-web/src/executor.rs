use chrono::Utc;
use regex::Regex;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::OnceLock;
use tokio::process::Command;
use tracing::{error, info, warn};

use crate::broadcast_user_event;
use crate::domains::execution::checkpoint_status;
use crate::workspace::get_run_directory;

/// Consecutive storage-error budget for the background status pollers
/// (log tailer, resource sampler) before they give up (#1797). A transient
/// error is logged and retried; a permanently dead store must not spin
/// forever.
const MAX_STATUS_POLL_ERRORS: u32 = 10;

/// Locate the `oxo-flow` CLI binary.
///
/// Search order:
///   1. `OXO_FLOW_BIN` environment variable (explicit override)
///   2. `CARGO_BIN_EXE_oxo-flow` (set by cargo test when oxo-flow-cli is a dependency)
///   3. Next to the current executable (same target dir)
///   4. One level above the current executable (cargo test places test binaries in `deps/`)
///   5. Fall back to `"oxo-flow"` (PATH lookup)
pub(crate) fn find_oxo_flow_binary() -> PathBuf {
    if let Ok(path) = std::env::var("OXO_FLOW_BIN") {
        return PathBuf::from(path);
    }
    if let Ok(path) = std::env::var("CARGO_BIN_EXE_oxo-flow")
        && std::path::Path::new(&path).exists()
    {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(exe_dir) = exe.parent()
    {
        let sibling = exe_dir.join("oxo-flow");
        if sibling.exists() {
            return sibling;
        }
        // When running under `cargo test`, the test binary lives in
        // `target/debug/deps/`, so the actual binary is one level up.
        if let Some(parent) = exe_dir.parent() {
            let in_parent = parent.join("oxo-flow");
            if in_parent.exists() {
                return in_parent;
            }
        }
    }
    PathBuf::from("oxo-flow")
}

/// How the engine binary was located — carried alongside the probed version
/// so operators can tell a deliberate `OXO_FLOW_BIN` pin from a stale PATH
/// fallback without reading the startup log again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BinarySource {
    /// `OXO_FLOW_BIN` — explicit operator override.
    EnvOverride,
    /// Any of the target-dir locations (CARGO_BIN_EXE, sibling, parent).
    TargetDir,
    /// Bare `"oxo-flow"` resolved through PATH — the silently-stale case.
    PathLookup,
}

/// One-shot result of the startup `--version` probe (issue #579).
#[derive(Debug, Clone)]
pub(crate) struct EngineProbe {
    /// Version string the engine itself reported (e.g. `"0.20.1"`).
    pub version: String,
    /// Absolute (or PATH-bare) path of the binary that was probed.
    pub binary: String,
    pub source: BinarySource,
}

impl EngineProbe {
    /// Whether the engine's major.minor differs from the server's — the
    /// mismatch class the issue flags as silent semantic drift.
    pub fn major_minor_mismatch(&self, server_version: &str) -> bool {
        let major_minor = |v: &str| -> (u64, u64) {
            let mut parts = v.split('.');
            (
                parts.next().and_then(|p| p.parse().ok()).unwrap_or(0),
                parts.next().and_then(|p| p.parse().ok()).unwrap_or(0),
            )
        };
        major_minor(&self.version) != major_minor(server_version)
    }
}

static ENGINE_PROBE: OnceLock<Option<EngineProbe>> = OnceLock::new();

/// Run `<binary> --version` once and cache the result (issue #579).
///
/// Returns `None` when the binary cannot be spawned or prints nothing
/// parseable — the probe must never block serving; the run log header is
/// the remaining version record in that case.
pub(crate) fn probe_engine_binary(binary: &std::path::Path) -> Option<EngineProbe> {
    let source = if std::env::var_os("OXO_FLOW_BIN").is_some() {
        BinarySource::EnvOverride
    } else if binary.file_name().is_some_and(|n| n == "oxo-flow")
        && binary.parent().is_some_and(|p| !p.as_os_str().is_empty())
    {
        // A path with a real parent directory is one of the target-dir
        // candidates; the bare PATH fallback is the file name alone.
        BinarySource::TargetDir
    } else {
        BinarySource::PathLookup
    };

    let output = std::process::Command::new(binary)
        .arg("--version")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    // The CLI prints `oxo-flow 0.20.1`; take the last whitespace token of
    // the first line so a renamed binary still parses.
    let version: String = text.lines().next()?.split_whitespace().next_back()?.into();
    let looks_like_version = version
        .split('.')
        .take(2)
        .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()));
    if !looks_like_version || version == "version" {
        return None;
    }
    Some(EngineProbe {
        version,
        binary: binary.to_string_lossy().into_owned(),
        source,
    })
}

/// Probe once at startup and log the (server, engine) pair.
///
/// Called from `start_background_tasks`, so both serving entry points get
/// it and tests that never call that stay probe-free. Warnings per issue
/// #579: any parse failure, and a PATH-fallback binary older than the
/// server (the resolved-v0.18.0-under-v0.20.1 case) even when the
/// major.minor happens to match.
pub(crate) fn init_engine_version_probe() {
    let server_version = env!("CARGO_PKG_VERSION");
    let binary = find_oxo_flow_binary();
    let probe = ENGINE_PROBE.get_or_init(|| {
        let probed = probe_engine_binary(&binary);
        match &probed {
            Some(p) => {
                info!(
                    server = server_version,
                    engine = %p.version,
                    binary = %p.binary,
                    "engine CLI resolved for run execution"
                );
                let stale_path_fallback = p.source == BinarySource::PathLookup
                    && version_less_than(&p.version, server_version);
                if p.major_minor_mismatch(server_version) || stale_path_fallback {
                    warn!(
                        server = server_version,
                        engine = %p.version,
                        binary = %p.binary,
                        "engine/server version drift: pipelines will run under the engine's semantics — set OXO_FLOW_BIN to pin the expected binary"
                    );
                }
            }
            None => warn!(
                binary = %binary.display(),
                "could not determine engine CLI version (`--version` failed); /api/health will not report engine_version"
            ),
        }
        probed
    });
    // Tests call this with OXO_FLOW_BIN pointing at an echo stub; the probe
    // result was already logged inside get_or_init, nothing more to do.
    let _ = probe;
}

/// Whether version `a` is strictly older than `b` (plain release triples,
/// non-numeric tails ignored) — mirrors the min_version gate semantics.
fn version_less_than(a: &str, b: &str) -> bool {
    fn triple(v: &str) -> [u64; 3] {
        let mut out = [0u64; 3];
        for (i, part) in v.split('.').take(3).enumerate() {
            let digits: String = part.chars().take_while(|c| c.is_ascii_digit()).collect();
            out[i] = digits.parse().unwrap_or(0);
        }
        out
    }
    triple(a) < triple(b)
}

/// The cached startup probe, for `/api/health` and `/api/system`.
///
/// `None` before `init_engine_version_probe` ran or when the probe failed.
pub(crate) fn engine_version_probe() -> Option<&'static EngineProbe> {
    ENGINE_PROBE.get().and_then(|probed| probed.as_ref())
}

/// Extract the invalidation summary lines the CLI writes into execution.log
/// (issue #69): the config-change block, input-manifest invalidation lines,
/// and baseline adoption notes. Returns `None` when the log shows no
/// invalidation activity.
///
/// Substring matching is ANSI-escape tolerant: the colored prefixes wrap
/// whole words, so the literal text stays contiguous.
fn extract_invalidation_summary(log: &str) -> Option<String> {
    let mut summary: Vec<&str> = Vec::new();
    let mut in_config_block = false;
    for line in log.lines() {
        if line.contains("Config change:") {
            in_config_block = true;
            summary.push(line);
        } else if in_config_block {
            if line.contains("re-running") {
                // Final line of the block ("→ invalidated N …, re-running …").
                summary.push(line);
                in_config_block = false;
            } else if line.trim().is_empty() {
                // The block ended without a summary line.
                in_config_block = false;
            } else {
                // Key-level lines ("  key: old → new", "(new key)",
                // "rule definition changed: …", "→ invalidated N …").
                summary.push(line);
            }
        } else if line.contains("input changes invalidated")
            || line.contains("recorded baseline input manifests")
        {
            summary.push(line);
        }
    }
    if summary.is_empty() {
        None
    } else {
        Some(summary.join("\n"))
    }
}

/// Extract the CLI dry-run's machine-readable preview from the mixed
/// stdout/stderr log. The banner and human sections interleave with the
/// JSON — scan from the first occurrence of `checkpoint_preview`, back up
/// to the enclosing `{`, and grow the slice until the document parses.
pub fn extract_dry_run_preview(log: &str) -> Option<serde_json::Value> {
    let start = log.find("\"checkpoint_preview\"")?;
    // Back up to the enclosing '{' of the JSON document.
    let object_start = log[..start].rfind('{')?;
    let tail = &log[object_start..];
    // Grow the slice until serde accepts it (handles nested braces). Only
    // slice at char boundaries: the growing index crosses multi-byte UTF-8
    // characters inside the document, and `&tail[..end]` mid-char panics
    // (issue #1534). A non-boundary parse could never succeed anyway, so
    // skipping it keeps the contract — the preview is a prefix of `tail`,
    // just shortened by up to three bytes.
    let mut end = 1;
    while end <= tail.len() {
        if tail.is_char_boundary(end)
            && let Ok(value) = serde_json::from_str::<serde_json::Value>(&tail[..end])
            && value.get("checkpoint_preview").is_some()
        {
            return Some(value);
        }
        end += 1;
    }
    None
}

/// Map a subprocess exit status to the run status vocabulary.
///
/// The single definition of "did this exit code succeed" — shared by the
/// local finalizer and the remote pull decision, so a cluster run's
/// terminal status can never drift from a local one's (issue #1112).
pub(crate) fn final_status_from_exit(success: bool) -> &'static str {
    if success { "completed" } else { "failed" }
}

/// Wrapper script the CLI runs inside: `f="$1"; shift; "$@"; rc=$?;
/// printf '%s' "$rc" > "$f"; exit "$rc"`.
///
/// `$0` is a dummy, `$1` the exit-record path, and the remaining positional
/// parameters form the real command line. The record lets startup recovery
/// attribute a run honestly after a web-server crash — the same pattern
/// Nextflow uses (`.exitcode` files). Positional forwarding avoids any
/// shell-quoting of user-controlled arguments.
///
/// `pub` so the process-control integration tests can compose the exact
/// same invocation (and the identity guard can recognize it).
pub const EXIT_CODE_WRAPPER_SCRIPT: &str =
    r#"set -C; f="$1"; shift; "$@"; rc=$?; printf '%s' "$rc" > "$f"; exit "$rc""#;

/// Lowest data-segment ceiling the executor will install for a web-run
/// workflow (RB-09 / issue #1133).
///
/// The declared memory is a budget for the workflow's *rules*, but the same
/// rlimit is inherited by the `oxo-flow` CLI process itself (thread stacks,
/// DAG/checkpoint state). A declaration below this floor is therefore
/// enforced at the floor: still a hard, observable ceiling, just one wide
/// enough for the engine to run. Declarations at or above it are enforced
/// exactly as declared.
pub const MIN_ENFORCED_MEMORY_MB: u64 = 512;

/// Operator knob (RB-01a / issue #1129): wall-of-CPU ceiling in seconds for
/// a web-spawned run's process tree, installed as `RLIMIT_CPU`.
///
/// Unset (or `0`) installs nothing — today's behavior. A positive value
/// sends `SIGXCPU` (then `SIGKILL` if that is ignored) once the tree has
/// burned that many CPU-seconds, so a runaway rule cannot pin a core of the
/// server forever. This is an operator-wide ceiling, deliberately not a
/// per-workflow declaration: it bounds *any* run a tenant submits.
pub const RLIMIT_CPU_ENV: &str = "OXO_FLOW_WEB_RLIMIT_CPU_SECS";

/// Operator knob (RB-01a / issue #1129): maximum process count for a
/// web-spawned run, installed as `RLIMIT_NPROC`. Unset (or `0`) installs
/// nothing.
///
/// CAVEAT (documented in the web API reference): `RLIMIT_NPROC` counts
/// every process of the child's *real user id*, not just this subtree. When
/// the server runs as a shared account, a low value also caps unrelated
/// processes of that account — set it only on a per-run account, and above
/// the account's steady-state process count.
pub const RLIMIT_NPROC_ENV: &str = "OXO_FLOW_WEB_RLIMIT_NPROC";

/// Engine configuration knobs the web-spawned CLI is allowed to inherit
/// (RB-01a / issue #1129).
///
/// The CLI and core engine read these from their own environment while a run
/// executes (scratch dirs, module cache, hook timeout, disk-pressure knobs,
/// wildcard relaxation, container-registry mirrors, cloud storage, secret
/// references). The tenant of a web run never sets them, so re-admitting the
/// ones the *server operator* exported preserves existing engine behavior
/// across the spawn — none of them carry a server credential. Every entry is
/// an `OXO_*` variable the CLI/core actually reads; `PATH`/`HOME`/`LANG`/
/// `LC_*` and `OXO_FLOW_ENV_PASSTHROUGH` come from the shared rule-env
/// policy and are deliberately absent here.
///
/// Deliberately EXCLUDED (would defeat the isolation): `DATABASE_URL`,
/// `OXO_FLOW_MASTER_KEY`, `ANTHROPIC_*`/`OPENAI_*`/`OLLAMA_*`/`DEEPSEEK_*`
/// provider credentials, `OXO_FLOW_AI_API_KEY`, `OXO_FLOW_MCP_TOKEN*`, and
/// `OXO_FLOW_ADMIN_PASSWORD`/`*_USER_PASSWORD`/`*_VIEWER_PASSWORD`.
const WEB_SPAWN_ENV_ALLOWLIST: &[&str] = &[
    // Scratch space + module cache.
    "OXO_FLOW_TMPDIR",
    "OXO_FLOW_MODULE_CACHE",
    "OXO_FLOW_ENV_STORE",
    // Execution-time limits the operator may have tuned.
    "OXO_FLOW_HOOK_TIMEOUT_SECS",
    "OXO_FLOW_OUTPUT_TAIL_BYTES",
    // Inline tail-excerpt cap (#1520 OPT-02) — the sidecar/inline split must
    // resolve identically on web-spawned runs and direct CLI runs, the same
    // contract the full-tail cap above is forwarded for.
    "OXO_FLOW_TAIL_EXCERPT_BYTES",
    "OXO_FLOW_STRICT_PLACEHOLDERS",
    "OXO_FLOW_DISK_TICK_SECS",
    "OXO_FLOW_DISK_HOLD_ROUNDS",
    // Paired local spawn-watchdog knobs (#685/#872): both must reach a
    // web-spawned CLI so its watchdog threshold and requeue escalation match
    // a direct CLI run (#1619).
    "OXO_FLOW_SPAWN_WATCHDOG_SECS",
    "OXO_FLOW_SPAWN_WATCHDOG_REQUEUE_FIRES",
    "OXO_ENV_LOCK_TIMEOUT_SECS",
    // Operator-tuned content-hash cap for the per-rule output manifest
    // (#1426). Forwarding keeps web-spawned runs and retries consistent
    // with direct CLI runs; it is a size cap, not a credential, and does
    // not defeat the spawn isolation.
    "OXO_FLOW_MANIFEST_HASH_MAX_BYTES",
    // Capacity-level local GPU concurrency cap (#1486 D1). Forwarding it
    // makes a web-spawned local run honor the operator's GPU limit exactly
    // like a direct CLI run; it is a scheduler capacity knob whose
    // reservations derive best-effort CUDA_VISIBLE_DEVICES/
    // HIP_VISIBLE_DEVICES pinning (no device-memory/compute isolation) and
    // it carries no credential. Cluster runs execute on another host and
    // ignore it.
    "OXO_FLOW_MAX_GPUS",
    // Operator passthrough for RULE shells: the CLI child re-reads this
    // variable when building its own allowlist, so without forwarding it
    // an operator's passthrough names reach rule shells on direct CLI runs
    // but silently NOT on web-spawned runs (review of RB-01a, #1241).
    "OXO_FLOW_ENV_PASSTHROUGH",
    // Operator backend preference (issue #1605): forwarding keeps a
    // web-spawned run's backend selection identical to a direct CLI run's.
    "OXO_FLOW_ENV_PREFER",
    // HPC module probe configuration (issue #1656): the explicit init-script
    // override and probe timeout must reach a web-spawned CLI so its module
    // verification matches a direct CLI run. Both are host paths/limits, not
    // credentials; custom init paths also need to be readable under the
    // Landlock sandbox (`OXO_FLOW_SANDBOX_READ_PATHS`).
    "OXO_FLOW_MODULE_INIT_PATHS",
    "OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS",
    // Wildcard relaxation + registry/cloud mirrors (operator-set policy).
    "OXO_FLOW_UNSAFE_WILDCARDS",
    "OXO_REGISTRY_MIRRORS",
    "OXO_S3_FORCE_PATH_STYLE",
    // The S3 storage stack reads endpoint+region as a pair — forwarding
    // only the endpoint strands region-scoped setups on web-spawned runs.
    "AWS_ENDPOINT_URL",
    "AWS_REGION",
    "AWS_DEFAULT_REGION",
    // Secret references + the sandbox binary pin the CLI resolves by name.
    "OXO_FLOW_SECRET_REFS",
    "OXO_FLOW_BIN",
];

/// Build the child environment forwarded to a web-spawned CLI: the allowlisted
/// engine knobs plus any variables named by `OXO_FLOW_ENV_PASSTHROUGH` (the
/// CLI re-reads that list from its own ambient when building rule shells).
fn forwarded_spawn_env(
    ambient: &dyn Fn(&str) -> Option<String>,
) -> std::collections::HashMap<String, String> {
    let mut spawn_envs = std::collections::HashMap::new();
    for name in WEB_SPAWN_ENV_ALLOWLIST {
        if let Some(value) = ambient(name) {
            spawn_envs.insert((*name).to_string(), value);
        }
    }
    if let Some(passthrough) = ambient("OXO_FLOW_ENV_PASSTHROUGH") {
        for name in oxo_flow_core::executor::parse_env_passthrough(Some(&passthrough)) {
            if let Some(value) = ambient(&name) {
                spawn_envs.insert(name, value);
            }
        }
    }
    spawn_envs
}

/// Parse an operator rlimit knob. Unset, empty, unparseable, or `0` all mean
/// "unset — install nothing" (today's behavior, the default for both knobs).
/// A malformed value warns and falls back to `0` rather than guessing.
fn parse_rlimit_knob(raw: Option<&str>, name: &str) -> u64 {
    let Some(raw) = raw.map(str::trim).filter(|v| !v.is_empty()) else {
        return 0;
    };
    match raw.parse::<u64>() {
        Ok(n) => n,
        Err(_) => {
            warn!("{name} value {raw:?} is not a number — ignoring it (no rlimit installed)");
            0
        }
    }
}

/// The operator's `RLIMIT_CPU` ceiling in CPU-seconds (`0` = unset).
pub fn cpu_limit_secs() -> u64 {
    parse_rlimit_knob(
        std::env::var(RLIMIT_CPU_ENV).ok().as_deref(),
        RLIMIT_CPU_ENV,
    )
}

/// The operator's `RLIMIT_NPROC` process ceiling (`0` = unset).
pub fn nproc_limit() -> u64 {
    parse_rlimit_knob(
        std::env::var(RLIMIT_NPROC_ENV).ok().as_deref(),
        RLIMIT_NPROC_ENV,
    )
}

/// Enforce OS resource ceilings on the spawned CLI and every process it
/// spawns (RB-09 / issue #1133; RB-01a / issue #1129).
///
/// A single `pre_exec` installs up to three rlimits, each only when its
/// value is nonzero (so the default — every knob unset — installs nothing
/// and behavior is unchanged):
///
/// - `RLIMIT_DATA` from the run's declared memory (`memory_limit_mb`,
///   floored at [`MIN_ENFORCED_MEMORY_MB`]): bounds the data segment plus
///   anonymous mappings — the memory rules actually allocate — while leaving
///   file-backed mappings (reference/BAM mmaps) alone. Exceeding it makes
///   the allocation fail, so the offending rule dies with a real error
///   instead of the overage being silently counted.
/// - `RLIMIT_CPU` from [`RLIMIT_CPU_ENV`]: caps cumulative CPU-seconds.
/// - `RLIMIT_NPROC` from [`RLIMIT_NPROC_ENV`]: caps process count.
///
/// Linux only: Darwin rejects `RLIMIT_DATA`/`RLIMIT_AS` changes with EINVAL,
/// so there the ceilings remain advisory and this is a no-op (documented in
/// the web API reference). A declared memory of `0` means the workflow
/// claims no memory and nothing is enforced for that dimension.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)] // pre_exec is the only way to install a rlimit before exec
fn apply_run_rlimits(cmd: &mut Command, memory_limit_mb: u64, cpu_secs: u64, nproc: u64) {
    let memory_bytes = (memory_limit_mb > 0).then(|| {
        memory_limit_mb
            .max(MIN_ENFORCED_MEMORY_MB)
            .saturating_mul(1024 * 1024)
    });
    if memory_bytes.is_none() && cpu_secs == 0 && nproc == 0 {
        return; // nothing opted in — install no pre_exec hook at all
    }
    // SAFETY: the closure runs in the child between fork and exec; it only
    // calls setrlimit (async-signal-safe) and touches no shared state. A
    // failure (e.g. an unexpected kernel restriction) must not abort the
    // spawn — the run proceeds with the ceiling unapplied rather than
    // failing for a reason the user cannot act on.
    unsafe {
        cmd.pre_exec(move || {
            if let Some(bytes) = memory_bytes {
                let limit = nix::libc::rlimit {
                    rlim_cur: bytes as nix::libc::rlim_t,
                    rlim_max: bytes as nix::libc::rlim_t,
                };
                let _ = nix::libc::setrlimit(nix::libc::RLIMIT_DATA, &limit);
            }
            if cpu_secs > 0 {
                let limit = nix::libc::rlimit {
                    rlim_cur: cpu_secs as nix::libc::rlim_t,
                    rlim_max: cpu_secs as nix::libc::rlim_t,
                };
                let _ = nix::libc::setrlimit(nix::libc::RLIMIT_CPU, &limit);
            }
            if nproc > 0 {
                let limit = nix::libc::rlimit {
                    rlim_cur: nproc as nix::libc::rlim_t,
                    rlim_max: nproc as nix::libc::rlim_t,
                };
                let _ = nix::libc::setrlimit(nix::libc::RLIMIT_NPROC, &limit);
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn apply_run_rlimits(_cmd: &mut Command, _memory_limit_mb: u64, _cpu_secs: u64, _nproc: u64) {}

/// Execution options carried from the run request to the CLI subprocess.
#[derive(Debug, Clone, Default)]
pub struct RunFlags {
    /// Preview mode: spawns `oxo-flow dry-run` instead of executing anything.
    pub dry_run: bool,
    /// Continue executing independent rules when one fails (`-k`).
    pub keep_going: bool,
    /// Explicitly requested parallelism (`-j`); `None` keeps the CLI default.
    pub max_jobs: Option<usize>,
    /// Sample filters (`--samples` filter semantics) — restrict execution
    /// to these samples. Supports names, `first:N`, and `ready`, matching
    /// the CLI. Unknown names warn; a selection matching nothing fails the
    /// run instead of executing a phantom sample. Empty = all samples.
    pub samples: Vec<String>,
    /// Explicit target rules (`-t <name>` each). Empty = engine default.
    pub targets: Vec<String>,
    /// Re-run only rules that failed in the previous run (`--resume-failed`).
    /// Used by the web retry path (issue #82 P0-3): plain `run` would skip
    /// failed rules as already-attempted and the retry would be a no-op.
    pub resume_failed: bool,
    /// Force execution ignoring up-to-date checks (`--rerun`). Paired with
    /// resume_failed, this makes the retry actually execute the failed set
    /// (their outputs exist, so freshness alone would skip them again).
    pub rerun: bool,
    /// CLI config overrides appended verbatim as trailing `KEY=VALUE` argv
    /// entries — all override semantics (declared-key gate, canonicalization,
    /// unknown-key warnings) live inside the CLI. Empty = none.
    pub config_overrides: Vec<String>,
    /// Forward `--allow-protected-drift` (issue #935): proceed despite
    /// protected data tree drift instead of refusing at the CLI gate.
    /// Run-only — the dry-run branch never carries it (there is no gate
    /// to bypass in preview). Web retry/resume keep the gate.
    pub allow_protected_drift: bool,
    /// Forward `--provenance`: record output checksums into the checkpoint
    /// so `provenance verify` (and `GET /api/runs/{id}/provenance-verify`)
    /// can later audit output integrity. Run-only — the dry-run branch
    /// never carries it (the CLI rejects the flag for dry-run).
    pub provenance: bool,
    /// Forward `--verify-outputs` (issue #1426): verify each completed
    /// rule's recorded output manifest before reusing it, re-running a rule
    /// whose output is missing, resized, content-changed, or unhashed (plus
    /// its completed downstream). Set by the web retry path — a retry is a
    /// continuation of an existing run, so it adopts the strict-resume
    /// behavior instead of the historical size+mtime freshness gate. Harmless
    /// with `--rerun` (every rule executes anyway). Run-only, like the other
    /// execution flags; `false` for create (a fresh `run` keeps the
    /// historical gate by design).
    pub verify_outputs: bool,
    /// Forward `--from-rule <RULE>` (issue #1017): re-run from RULE
    /// downstream, invalidating the transitive-dependent closure so stale
    /// downstream outputs cannot silently pass the freshness gate. When
    /// set, the engine computes the closure in the DAG and forces
    /// re-execution of the whole downstream chain. `None` = full run.
    pub from_rule: Option<String>,
    /// The run's peak concurrent declared memory in MB (the peak concurrent
    /// demand of issue #1720, NOT the sum of every rule's `memory`: an
    /// unclamped ceiling so a single rule's declaration is never clamped
    /// below what it needs; `0` = none declared).
    ///
    /// RB-09 (#1133): this is the ceiling the web executor enforces with an
    /// OS rlimit on the spawned CLI's process tree — the number was
    /// previously only counted against the user's quota and never enforced.
    pub memory_limit_mb: u64,
}

/// Build the CLI argument vector for a run (pure — unit-tested).
pub fn build_cli_args(
    workflow_file: &std::path::Path,
    run_dir: &std::path::Path,
    flags: &RunFlags,
) -> Vec<std::ffi::OsString> {
    let mut args: Vec<std::ffi::OsString> = Vec::new();
    if flags.dry_run {
        // dry-run shares --samples/-t semantics with run (issue #79 P2:
        // the web preview dropped them) and emits a machine-readable
        // instance-level preview via --json.
        args.push("dry-run".into());
        args.push("--json".into());
    } else {
        args.push("run".into());
    }
    args.push(workflow_file.as_os_str().to_owned());
    args.push("--workdir".into());
    args.push(run_dir.as_os_str().to_owned());
    if flags.dry_run {
        if !flags.samples.is_empty() {
            // --samples filters to the named subset (the CLI also accepts
            // first:N / ready). --sample would APPEND phantom samples —
            // the issue #79 P1-07 mis-wiring.
            args.push("--samples".into());
            args.push(flags.samples.join(",").into());
        }
        for target in &flags.targets {
            args.push("-t".into());
            args.push(target.into());
        }
        // dry-run shares the --arg KEY=VALUE surface with run (main.rs).
        // Equals form keeps hyphen-leading VALUES out of clap's flag
        // parser — a space-form `--arg -x` would be eaten as a flag and
        // kill the spawn at argv level instead of reaching the CLI's
        // targeted declared-key gate.
        for kv in &flags.config_overrides {
            args.push(format!("--arg={kv}").into());
        }
    } else {
        if flags.keep_going {
            args.push("--keep-going".into());
        }
        if flags.resume_failed {
            args.push("--resume-failed".into());
        }
        if flags.rerun {
            args.push("--rerun".into());
        }
        if flags.verify_outputs {
            // Issue #1426: a retry continues an existing run, so it verifies
            // the checkpoint's recorded output manifests before reusing a
            // completed rule — the same strict check `resume` applies. The
            // CLI accepts it alongside --resume-failed/--rerun/--from-rule;
            // with --rerun it is a no-op because every rule executes.
            args.push("--verify-outputs".into());
        }
        if flags.allow_protected_drift {
            // Issue #935: the CLI's run gate refuses protected-tree drift;
            // this is the web escape hatch (create requests only — retry
            // and resume keep the gate, matching the CLI's own resume).
            args.push("--allow-protected-drift".into());
        }
        if flags.provenance {
            // Record output checksums into the checkpoint (issue #276) so
            // `provenance verify` (web: GET .../provenance-verify) can later
            // audit output integrity.
            args.push("--provenance".into());
        }
        if let Some(jobs) = flags.max_jobs {
            args.push("-j".into());
            args.push(jobs.to_string().into());
        }
        if !flags.samples.is_empty() {
            args.push("--samples".into());
            args.push(flags.samples.join(",").into());
        }
        for target in &flags.targets {
            args.push("-t".into());
            args.push(target.into());
        }
        if let Some(ref from_rule) = flags.from_rule {
            // Issue #1017: the CLI computes the transitive-dependent closure
            // and invalidates their checkpoint entries, so downstream rules
            // re-execute with the new upstream outputs. This is the same
            // closure computation the CLI's own `--from-rule` path runs —
            // one engine, two surfaces.
            args.push("--from-rule".into());
            args.push(from_rule.into());
        }
        // Config overrides ride the shared `--arg KEY=VALUE` flag in
        // equals form (mirrors the CLI's own flag/positional merge in
        // main.rs); equals form survives hyphen-leading values, and the
        // CLI's declared-key gate and canonicalization still apply.
        for kv in &flags.config_overrides {
            args.push(format!("--arg={kv}").into());
        }
    }
    args
}

/// The exact CLI invocation and the lease guard that monitors it.
///
/// Bundled because the executor entry point is already wide (task identity
/// plus workdir); adding the vector, the memory ceiling, and the guard as
/// three more parameters exceeds clippy's arity bound. The guard is the one
/// created at **claim time** by the request handler.
pub struct RunInvocation {
    /// The complete CLI argument vector (after the binary).
    pub cli_args: Vec<std::ffi::OsString>,
    /// The run's peak concurrent declared memory in MB (0 = none,
    /// unclamped; issue #1720): the executor turns it into an OS ceiling on
    /// the spawned process tree where the platform supports one
    /// (RB-09 / issue #1133).
    pub memory_limit_mb: u64,
    /// Claim-time lease guard, moved into the spawn task.
    pub monitor: crate::infra::run_lease::RunMonitorGuard,
}

/// Spawns a background task to execute the workflow in a sandboxed workspace.
///
/// `workdir` is the directory the CLI executes in: a persistent per-pipeline
/// directory for saved-pipeline runs (so checkpoint-driven invalidation
/// applies across re-runs, issue #69) or the per-run sandbox for ad-hoc runs.
/// The caller must have already written `workflow.oxoflow` there.
pub fn spawn_background_run(
    run_id: String,
    username: String,
    auth_type: String,
    os_user: String,
    workdir: Option<PathBuf>,
    flags: RunFlags,
    monitor: crate::infra::run_lease::RunMonitorGuard,
) {
    // The CLI invocation is derived from RunFlags + the workflow file the
    // caller wrote into the workdir.
    let run_dir = match workdir.clone() {
        Some(w) => w,
        None => match get_run_directory(&username, &run_id) {
            Ok(d) => d,
            Err(e) => {
                error!("Invalid run directory for {run_id}: {e}");
                return;
            }
        },
    };
    let args = build_cli_args(&run_dir.join("workflow.oxoflow"), &run_dir, &flags);
    let memory_limit_mb = flags.memory_limit_mb;
    // RB-01a (#1129): the CPU/process ceilings are operator-wide knobs, not
    // per-workflow declarations — the spawn body resolves them from the
    // environment, so the argument vector and the caller stay unchanged.
    spawn_background_run_with_args(
        run_id,
        username,
        auth_type,
        os_user,
        workdir,
        RunInvocation {
            cli_args: args,
            memory_limit_mb,
            monitor,
        },
    );
}

/// Open a workdir file for a ROOT-side write WITHOUT following a terminal
/// symlink (issue #1520 delta review). The run workdir is tenant-writable
/// (and retry/resume reuse it), so a rule can plant `execution.log` or
/// `metrics.jsonl` as a symlink to a victim file; a plain create/append
/// would truncate the target as the server uid. `O_NOFOLLOW` fails with
/// ELOOP instead. `O_NONBLOCK` keeps a raced FIFO from blocking the open.
#[cfg(unix)]
fn open_write_nofollow(path: &std::path::Path, append: bool) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true);
    if append {
        opts.append(true);
    } else {
        opts.truncate(true);
    }
    opts.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_write_nofollow(path: &std::path::Path, append: bool) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true);
    if append {
        opts.append(true);
    } else {
        opts.truncate(true);
    }
    opts.open(path)
}

/// Best-effort diagnostic write into the workdir, symlink-refusing. A
/// refusal (planted symlink) is logged and otherwise ignored — the
/// diagnostic must never fail or redirect the run.
fn write_diag_nofollow(path: &std::path::Path, text: &str) {
    use std::io::Write as _;
    match open_write_nofollow(path, false) {
        Ok(mut file) => {
            let _ = file.write_all(text.as_bytes());
        }
        Err(e) => warn!(
            "refusing to write diagnostic {} (symlink or unusable path): {e}",
            path.display()
        ),
    }
}

/// Open a workdir file for a ROOT-side read without following a terminal
/// symlink (the SSE log tailer must not read a planted target).
#[cfg(unix)]
fn open_read_nofollow(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
fn open_read_nofollow(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// Spawn a background CLI run with an explicit argument vector (used by
/// the checkpoint-resume path, issue #81 web exposure).
///
/// The operator-wide `RLIMIT_CPU` / `RLIMIT_NPROC` ceilings are resolved
/// from the environment inside the spawn body (0 = install nothing; RB-01a
/// / issue #1129).
pub fn spawn_background_run_with_args(
    run_id: String,
    username: String,
    auth_type: String,
    os_user: String,
    workdir: Option<PathBuf>,
    invocation: RunInvocation,
) {
    tokio::spawn(async move {
        let RunInvocation {
            cli_args,
            memory_limit_mb,
            monitor,
        } = invocation;
        info!("Starting background run {} for user {}", run_id, username);

        // The lease guard was created at claim time (before the handler's
        // pre-spawn staging) and moved here. Taking ownership keeps the
        // run heartbeated for this task's lifetime; dropping it — normal
        // return, early error, cancellation, or panic — stops the
        // heartbeat and leaves the row to the lease TTL.
        let _monitor = monitor;

        let Some(backend) = crate::infra::db::global_backend() else {
            error!(
                "Storage backend unavailable — cannot run workflow '{run_id}' in background; \
                 marking as failed is impossible so it stays 'queued' for manual cleanup"
            );
            return;
        };

        let now = Utc::now();
        let now_str = now.to_rfc3339();
        match backend.mark_run_running(&run_id, &now_str).await {
            Ok(false) => {
                info!(
                    "Run {run_id} left 'queued' before spawn — honouring the earlier terminal state"
                );
                return;
            }
            Err(e) => {
                error!("Failed to update status to running for {run_id}: {e}");
                // Best effort: finalize now so quota is released. If the
                // database is still unreachable this also fails; the lease
                // is no longer renewed (the guard drops on return), so the
                // reaper finalizes the queued row once the TTL expires.
                mark_run_failed(&run_id, Some(&username)).await;
                return;
            }
            Ok(true) => {}
        }

        // Broadcast run start event, scoped to the run owner (issue #82
        // P0-5: SSE subscribers only receive their own runs' events).
        //
        // Wire-shape note (#914 review NIT): the `data.username` field
        // predates the canonical user model and actually carries the
        // canonical users.id — identical to the envelope-level `user`
        // field. It is kept for wire compatibility; new consumers should
        // read the envelope `user` instead.
        broadcast_user_event(
            "run_started",
            &serde_json::json!({
                "run_id": run_id,
                "username": username,
                "status": "running",
                "started_at": now.to_rfc3339(),
            }),
            &username,
        );

        let run_dir = match workdir {
            Some(w) => w,
            None => match get_run_directory(&username, &run_id) {
                Ok(d) => d,
                Err(e) => {
                    error!("Invalid run directory for {run_id}: {e}");
                    mark_run_failed(&run_id, Some(&username)).await;
                    return;
                }
            },
        };

        // OPT-20 (review B1, issue #1520): resolve the isolation knob BEFORE
        // the first file operation on the workdir. The cgroupv2-uid mode
        // runs a privileged (root) server and retry/resume reuse a
        // tenant-writable workdir; a workdir replaced by a symlink (a userns
        // predecessor can do that — root inside its namespace, the server
        // uid outside) would redirect the pre-setup writes (exit-record
        // clear, execution.log) at a root-controlled target. Refuse it
        // before touching the tree; setup/teardown re-check with
        // no-follow descriptors.
        let isolation_mode = match crate::userns::resolve_mode_env() {
            Ok(mode) => mode,
            Err(e) => {
                error!(
                    "Isolation mode knob invalid for run {run_id} — refusing to spawn \
                     (fail-closed): {e}"
                );
                write_diag_nofollow(
                    &run_dir.join("execution.log"),
                    &format!("run failed before spawn: isolation knob invalid: {e}\n"),
                );
                mark_run_failed(&run_id, Some(&username)).await;
                return;
            }
        };
        if isolation_mode == crate::userns::IsolationMode::CgroupUid {
            match std::fs::symlink_metadata(&run_dir) {
                Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                    error!(
                        "Run workdir {} is a symlink or not a directory — refusing to \
                         spawn under cgroupv2-uid (fail-closed): a tenant-replaceable \
                         workdir may not receive privileged pre-setup writes",
                        run_dir.display()
                    );
                    mark_run_failed(&run_id, Some(&username)).await;
                    return;
                }
                // A missing dir is not this guard's concern: the normal
                // staging paths fail closed on their own.
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    error!(
                        "Cannot stat run workdir {} — refusing to spawn (fail-closed): {e}",
                        run_dir.display()
                    );
                    mark_run_failed(&run_id, Some(&username)).await;
                    return;
                }
            }
        }

        // A retried/resumed run may reuse the predecessor's workdir; a
        // leftover `.exit-code` from that predecessor must never attribute
        // this execution (issue #1402 review, HIGH). The mtime check in
        // `read_exit_record_after` is the second line of defence (the
        // record predates this row's `started_at`).
        clear_exit_record(&run_dir);

        // Validate OS username to prevent injection in sudo mode
        let os_user_regex = Regex::new(r"^[a-z_][a-z0-9_-]*[$]?$")
            .expect("Static regex pattern should always compile");
        if auth_type == "sudo" && !os_user_regex.is_match(&os_user) {
            error!("Invalid OS username format: {os_user}");
            mark_run_failed(&run_id, Some(&username)).await;
            return;
        }

        let oxo_bin = find_oxo_flow_binary();

        // The caller supplies the exact CLI arguments: normal runs build
        // them from RunFlags + the workflow file; checkpoint resumes pass
        // `resume <checkpoint>` directly (issue #81 web exposure).
        let oxo_args = cli_args;

        // Inner command: the CLI itself, optionally through sudo.
        let mut payload: Vec<std::ffi::OsString> = Vec::new();
        if auth_type == "sudo" && os_user != "oxo-flow" {
            payload.push("sudo".into());
            payload.push("-n".into());
            payload.push("-u".into());
            payload.push(os_user.into());
        }
        // Cloned so the sandbox configuration below can still read the
        // resolved binary path (grants + self-binary injection).
        payload.push(oxo_bin.clone().into_os_string());
        payload.extend(oxo_args);

        // Wrap the payload in `sh -c` so the CLI's exit code is persisted to
        // `<workdir>/.exit-code`. If the web server crashes before reaping
        // the child, startup recovery reads that record instead of blindly
        // marking the run failed (issue #79 P1-02).
        let exit_file = run_dir.join(".exit-code");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(EXIT_CODE_WRAPPER_SCRIPT);
        cmd.arg("sh");
        cmd.arg(&exit_file);
        // The payload is appended after the isolation decision below: with
        // OXO_FLOW_WEB_ISOLATION=userns it is wrapped in `unshare … --`, so
        // the CLI runs inside the namespace while the `.exit-code` wrapper
        // still records the CLI's status (unshare propagates it).

        // Capture output to files in the run directory
        let log_file_path = run_dir.join("execution.log");
        // O_NOFOLLOW: a rule from a predecessor run can plant
        // execution.log as a symlink; root must refuse it, never truncate
        // the target (issue #1520 delta review).
        let log_file = match open_write_nofollow(&log_file_path, false) {
            Ok(f) => f,
            Err(e) => {
                error!("Failed to create log file for run {run_id}: {e}");
                mark_run_failed(&run_id, Some(&username)).await;
                return;
            }
        };
        let err_file = match log_file.try_clone() {
            Ok(f) => f,
            Err(e) => {
                error!("Failed to clone log file handle for run {run_id}: {e}");
                mark_run_failed(&run_id, Some(&username)).await;
                return;
            }
        };

        // New process group: signals from cancel/pause/resume handlers reach
        // the CLI and every rule subprocess it spawns (see process_control).
        #[cfg(unix)]
        cmd.process_group(0);

        cmd.stdout(Stdio::from(log_file));
        cmd.stderr(Stdio::from(err_file));

        // RB-01a (#1129): the child must NOT inherit the server's full
        // environment. `DATABASE_URL`, `OXO_FLOW_MASTER_KEY`, provider
        // credentials and MCP tokens would otherwise sit in the `environ` of
        // a process whose rule shells are authored by the requesting tenant.
        // Reuse the engine's rule-shell policy verbatim (clear_env +
        // PATH/HOME/LANG/LC_* + OXO_FLOW_ENV_PASSTHROUGH), re-admitting only
        // the engine's own non-secret configuration knobs so an
        // operator-configured server spawns the CLI identically.
        let mut spawn_envs = forwarded_spawn_env(&|name| std::env::var(name).ok());

        // RB-01 (#1129): the opt-in OS-level tenant boundary. The sandbox may
        // inject per-run defaults into `spawn_envs` (per-run scratch dir,
        // self-binary pin) and, when enabled, installs a Landlock ruleset in
        // a pre_exec hook so the CLI and every rule shell it spawns can only
        // reach the granted paths. Fail-closed: a configuration or kernel
        // error refuses the spawn — a run never proceeds unsandboxed when the
        // operator asked for the sandbox.
        let sandbox_plan = match crate::sandbox::configure(
            &run_dir,
            &mut spawn_envs,
            auth_type == "sudo",
            &oxo_bin,
        ) {
            Ok(plan) => plan,
            Err(e) => {
                error!(
                    "Sandbox configuration failed for run {run_id} — refusing to spawn \
                     (fail-closed): {e}"
                );
                write_diag_nofollow(
                    &run_dir.join("execution.log"),
                    &format!("run failed before spawn: sandbox unavailable: {e}\n"),
                );
                mark_run_failed(&run_id, Some(&username)).await;
                return;
            }
        };
        // RB-01 residual (#1401) + OPT-20 (#1520): the opt-in per-run
        // isolation modes. One knob grammar (`OXO_FLOW_WEB_ISOLATION`),
        // resolved above (before any workdir write) and dispatched here at
        // the single spawn choke point. Fail-closed: a requested-but-
        // unavailable mode (or a mode combination that cannot compose)
        // refuses the spawn instead of silently degrading to an unisolated
        // run.
        let userns_plan = match isolation_mode {
            crate::userns::IsolationMode::UserNamespace => {
                match crate::userns::configure_env(auth_type == "sudo", sandbox_plan.is_some()) {
                    Ok(plan) => plan,
                    Err(e) => {
                        error!(
                            "Namespace isolation configuration failed for run {run_id} — \
                         refusing to spawn (fail-closed): {e}"
                        );
                        write_diag_nofollow(
                            &run_dir.join("execution.log"),
                            &format!(
                                "run failed before spawn: namespace isolation unavailable: {e}\n"
                            ),
                        );
                        mark_run_failed(&run_id, Some(&username)).await;
                        return;
                    }
                }
            }
            _ => None,
        };
        // The `nproc` ceiling feeds both `RLIMIT_NPROC` and the cgroup
        // `pids.max` fallback, so the two mechanisms agree on one value.
        let nproc = nproc_limit();
        let cgroup_plan = match isolation_mode {
            crate::userns::IsolationMode::CgroupUid => {
                match crate::cgroup_uid::configure_env(
                    &run_id,
                    &run_dir,
                    memory_limit_mb,
                    nproc,
                    auth_type == "sudo",
                    sandbox_plan.is_some(),
                ) {
                    Ok(plan) => {
                        // Confinement overrides: the run uid's HOME and
                        // scratch live inside the workdir it now owns.
                        // `put_envs` applies these after the ambient
                        // allowlist, so the CLI process and every rule
                        // shell it spawns see the confined values.
                        spawn_envs.insert("HOME".into(), plan.run_home().display().to_string());
                        spawn_envs.insert("TMPDIR".into(), plan.run_tmp().display().to_string());
                        spawn_envs.insert("TMP".into(), plan.run_tmp().display().to_string());
                        spawn_envs.insert("TEMP".into(), plan.run_tmp().display().to_string());
                        spawn_envs.insert(
                            "OXO_FLOW_TMPDIR".into(),
                            plan.run_tmp().display().to_string(),
                        );
                        Some(plan)
                    }
                    Err(e) => {
                        error!(
                            "uid/cgroup isolation configuration failed for run {run_id} — \
                         refusing to spawn (fail-closed): {e}"
                        );
                        write_diag_nofollow(
                            &run_dir.join("execution.log"),
                            &format!(
                                "run failed before spawn: uid/cgroup isolation unavailable: {e}\n"
                            ),
                        );
                        mark_run_failed(&run_id, Some(&username)).await;
                        return;
                    }
                }
            }
            _ => None,
        };
        // The lease guard: held for the rest of the task, so EVERY exit
        // path (terminal write, cancel fallout, spawn failure, cancelled
        // mid-retry) drains the cgroup, restores the workdir, and returns
        // the uid. Teardown is idempotent.
        let _cgroup_lease = cgroup_plan.as_ref().map(|p| p.lease_guard());

        oxo_flow_core::executor::apply_rule_env_allowlist(&mut cmd, &spawn_envs, false);

        let payload = match (userns_plan, &cgroup_plan) {
            (Some(plan), _) => plan.wrap_payload(payload),
            (None, Some(plan)) => plan.wrap_payload(payload),
            (None, None) => payload,
        };
        cmd.args(payload);

        // RB-09 (#1133) + RB-01a (#1129): enforce the run's declared memory
        // as an OS ceiling on the CLI and every rule subprocess it spawns,
        // plus the operator's CPU/process ceilings. Applied before the spawn
        // below; a no-op off Linux (see the helper).
        apply_run_rlimits(&mut cmd, memory_limit_mb, cpu_limit_secs(), nproc);

        // RB-01 (#1129): attach the opt-in Landlock sandbox (filesystem +
        // TCP network) to the same pre-exec chain. Off by default; a no-op
        // when `configure` returned None.
        if let Some(plan) = &sandbox_plan {
            plan.attach(&mut cmd);
        }

        // OPT-20 (#1520): the cgroupv2-uid migration hook — the child (still
        // the privileged server uid at that point) writes its pid into the
        // run cgroup before the first exec, so the setpriv/CLI chain and
        // every descendant is born inside the cgroup. Fail-closed.
        if let Some(plan) = &cgroup_plan {
            plan.attach(&mut cmd);
        }

        // Transient fork failures (EAGAIN/ENOMEM under full-workspace
        // parallel test load, issue #120) must not permanently fail the run
        // — retry briefly before giving up. While retrying, the run row is
        // 'running' with a NULL pid: a cancel landing in that window must
        // win — abort the spawn rather than executing a workflow the user
        // already stopped (issue #136 tier-2: without the check, the retry
        // would eventually spawn and a cancelled run would silently execute).
        //
        // Test seam: OXO_FLOW_TEST_SPAWN_FAIL deterministically fails the
        // first N spawn attempts (synthetic EAGAIN) so the retry contract
        // is exercisable without inducing fork pressure.
        let fail_first: u32 = std::env::var("OXO_FLOW_TEST_SPAWN_FAIL")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut spawn_attempts = 0u32;
        let spawn_result = loop {
            match run_is_cancelled(&run_id).await {
                Ok(true) => {
                    warn!("Run {run_id} cancelled during spawn retries — aborting spawn");
                    return;
                }
                // Cancel state unknown (#1799): never spawn a run whose
                // cancel state cannot be confirmed. Do not fabricate a
                // terminal state — the lease reaper reconciles the row.
                Err(e) => {
                    error!(
                        "Run {run_id}: cancel state unknown during spawn retries ({e}) — \
                         aborting spawn"
                    );
                    return;
                }
                Ok(false) => {}
            }
            let spawned = if spawn_attempts < fail_first {
                Err(std::io::Error::from_raw_os_error(nix::libc::EAGAIN))
            } else {
                cmd.spawn()
            };
            match spawned {
                Err(e)
                    if matches!(
                        e.raw_os_error(),
                        Some(nix::libc::EAGAIN) | Some(nix::libc::ENOMEM)
                    ) && spawn_attempts < 3 =>
                {
                    spawn_attempts += 1;
                    warn!(
                        "Transient spawn failure for run {run_id} ({e}); \
                         retrying ({spawn_attempts}/3)"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                }
                other => break other,
            }
        };
        match spawn_result {
            Ok(mut child) => {
                // Register the process group FIRST so a cancel racing the
                // spawn can signal it, then persist the pid for crash
                // recovery.
                if let Some(pid) = child.id() {
                    crate::process_control::register(&run_id, pid as i32);
                }
                match run_is_cancelled(&run_id).await {
                    Ok(true) => {
                        // The cancel won the race against the final spawn
                        // attempt: nothing was registered at cancel time, so
                        // the group was never signalled — kill it here. A
                        // cancelled run must not execute (issue #136 tier-2).
                        kill_late_spawned_group(&run_id, child.id(), "cancelled while spawning")
                            .await;
                    }
                    // Unknown cancel state (#1799): fail safe by terminating
                    // the freshly spawned group — a run the user may have
                    // cancelled must not keep executing.
                    Err(e) => {
                        error!(
                            "Run {run_id}: cancel state unknown after spawn ({e}) — \
                             terminating the spawned group"
                        );
                        kill_late_spawned_group(&run_id, child.id(), "has unknown cancel state")
                            .await;
                    }
                    Ok(false) => {}
                }
                if let Some(pid) = child.id()
                    && let Some(backend) = crate::infra::db::global_backend()
                    && let Err(e) = backend.update_run_pid(&run_id, pid as i64).await
                {
                    warn!("Failed to record PID for run {run_id}: {e}");
                }

                // Real resource telemetry (issue #82 P1-2): sample the
                // CLI's process tree every 5s into workdir/metrics.jsonl so
                // the monitor cards show measured memory/CPU, not defaults.
                if let Some(pid) = child.id() {
                    spawn_resource_sampler(run_id.clone(), pid, run_dir.clone());
                }
                spawn_log_tailer(run_id.clone(), run_dir.clone(), username.clone());

                // Wait for process completion
                match child.wait().await {
                    Ok(status) => {
                        // Keep `.exit-code` until the terminal write succeeds:
                        // if the database is unavailable, the reaper retries
                        // from the record instead of losing the true outcome.
                        finalize_run(&run_id, status.code(), &log_file_path, Some(&username)).await;
                    }
                    Err(e) => {
                        crate::process_control::unregister(&run_id);
                        error!("Failed to wait on child process for run {run_id}: {e}");
                        mark_run_failed(&run_id, Some(&username)).await;
                    }
                }
            }
            Err(e) => {
                error!(
                    "Failed to spawn child process for run {run_id} \
                     after {spawn_attempts} retries: {e}"
                );
                // A pre_exec sandbox failure occurs before the child can
                // write to stdout/stderr. Persist the spawn error in the run
                // log so operators can diagnose fail-closed startup failures.
                if let Ok(mut log) = open_write_nofollow(&log_file_path, true) {
                    use std::io::Write as _;
                    let _ = writeln!(log, "run failed before child execution: {e}");
                }
                // A cancel that landed during the retry window is the
                // terminal truth — never overwrite 'cancelled' with a
                // fabricated 'failed' (issue #136 tier-2). When the cancel
                // state is unknown (#1799) write nothing either: the CAS
                // would protect a cancelled row, but the reaper is the
                // right owner of an unconfirmed outcome.
                match run_is_cancelled(&run_id).await {
                    Ok(true) => {}
                    Ok(false) => mark_run_failed(&run_id, Some(&username)).await,
                    Err(e) => {
                        error!(
                            "Run {run_id}: cancel state unknown after spawn failure ({e}) — \
                             leaving the run for lease reconciliation"
                        );
                    }
                }
            }
        }
    });
}

/// Terminate a just-spawned process group whose run was cancelled (or whose
/// cancel state is unknown, #1799): SIGTERM, a short grace window, then
/// SIGKILL. Shared by the `Ok(true)` and `Err` branches of the post-spawn
/// cancel check.
async fn kill_late_spawned_group(run_id: &str, pid: Option<u32>, why: &str) {
    info!("Run {run_id} {why} — killing the late-spawned group");
    let Some(pid) = pid else {
        return;
    };
    let _ = crate::process_control::signal_group(pid as i32, crate::process_control::SIGTERM);
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let _ = crate::process_control::signal_group(pid as i32, crate::process_control::SIGKILL);
}

/// True when the run row has been cancelled — the terminal state that must
/// never be overwritten nor executed past (a cancel is the user's last
/// word; the kill fallout must not rewrite it).
///
/// A storage failure is `Err`, never "not cancelled" (#1799): every caller
/// fails safe on `Err` (abort the spawn, kill the spawned group, cancel a
/// remote wrapper). Without a backend no cancel can have been recorded,
/// so that case is `Ok(false)`.
async fn run_is_cancelled(run_id: &str) -> Result<bool, String> {
    match crate::infra::db::global_backend() {
        Some(backend) => backend.is_run_cancelled(run_id).await,
        None => Ok(false),
    }
}

/// Resolve the owner id for a run-scoped SSE broadcast (#1797).
///
/// Returns the caller-known owner without a query when available. Otherwise
/// the row is read explicitly: `Err(e)` is logged and yields `None`, which
/// makes the caller SKIP the broadcast. A run event must never fall back to
/// `user: None` (system-wide, delivered to every tenant).
///
/// `#[doc(hidden)] pub` so the fault-wrapper integration test can drive the
/// unknown-owner path directly.
#[doc(hidden)]
pub async fn resolve_broadcast_owner(
    backend: &dyn crate::infra::db::StorageBackend,
    run_id: &str,
    known: Option<&str>,
) -> Option<String> {
    if let Some(owner) = known {
        return Some(owner.to_string());
    }
    match backend.get_run(run_id).await {
        Ok(Some(row)) => Some(row.user_id),
        Ok(None) => {
            warn!("Run {run_id}: row missing while resolving broadcast owner");
            None
        }
        Err(e) => {
            error!("Run {run_id}: DB error resolving broadcast owner: {e}");
            None
        }
    }
}

/// Maximum accepted size of a wrapper `.exit-code` record.
///
/// The workdir is rule-writable; a rule could leave a huge or special file
/// at the path. A valid record is an exit code and a newline.
const EXIT_RECORD_MAX_BYTES: u64 = 64;

/// Filesystem mtime granularity allowance when comparing an exit record to
/// the run's `started_at` (the wrapper can write in the same clock tick the
/// run started).
const EXIT_RECORD_MTIME_TOLERANCE_MS: i64 = 2_000;

/// Bound on the finalization-time log read and preview write.
///
/// Both steps precede the terminal DB commit (the dry-run preview must exist
/// before the run is observable as terminal), so a hung workdir must not be
/// able to park the run forever. A 16 MiB local read and a KB-scale write
/// are well under a second; on expiry the preview and invalidation summary
/// are skipped with a warning and the terminal write proceeds.
const FINALIZE_PREVIEW_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Atomically persist the dry-run preview in `dir`.
///
/// Writes a uniquely named temp file in the same directory, then renames it
/// over `dry-run-preview.json`. Readers therefore observe either the old
/// document or the complete new one, never a truncated write — which matters
/// because the preview write precedes the terminal commit and a competing
/// finalizer may write the same path. The unique temp name also keeps a
/// planted symlink or FIFO in the rule-writable workdir from being opened.
///
/// A caller-side timeout may drop this future mid-write, leaving the hidden
/// temp file behind; it is never renamed into place, so the endpoint still
/// sees the previous complete document or none at all.
async fn persist_preview_atomically(run_id: &str, dir: &std::path::Path, json: String) {
    let final_path = dir.join("dry-run-preview.json");
    let tmp_path = dir.join(format!(
        ".dry-run-preview.json.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    if let Err(e) = tokio::fs::write(&tmp_path, json).await {
        // Not fatal: the run's state and log are unaffected, but the
        // preview endpoint will answer NO_PREVIEW for this run.
        tracing::warn!(
            "Run {run_id}: failed to write dry-run preview temp file {}: {e}",
            tmp_path.display()
        );
        // `fs::write` can fail after creating the file (partial write).
        let _ = tokio::fs::remove_file(&tmp_path).await;
        return;
    }
    if let Err(e) = tokio::fs::rename(&tmp_path, &final_path).await {
        tracing::warn!("Run {run_id}: failed to persist dry-run preview: {e}");
        let _ = tokio::fs::remove_file(&tmp_path).await;
    }
}

/// Read the wrapper's `.exit-code` record, accepting it only when it is a
/// regular file written for **this** execution.
///
/// The record is a stale artefact when a retried/resumed run reuses a
/// predecessor's workdir: the old `.exit-code` would otherwise attribute a
/// never-executed run as `completed`. Three guards:
///
/// - the run must have a `started_at` (a `queued` row never ran, so it is
///   never attributed from a file);
/// - the record's mtime must not predate `started_at` (2 s tolerance for
///   filesystem granularity);
/// - the path must be a regular file of bounded size — checked with
///   `symlink_metadata` (no-follow) before a capped read. A writer-less FIFO
///   would block a plain read (issue #735); a symlink is rejected.
///
/// This is a read-only check: the record is removed only after a terminal
/// write succeeds (`finalize_run`), so a competing reaper or a transient
/// database error cannot discard the outcome. Callers on a hot async path
/// (the reaper) wrap it in `spawn_blocking` because the workdir may be on a
/// slow shared filesystem; startup recovery runs it synchronously before
/// serving.
pub(crate) fn read_exit_record_after(workdir: &std::path::Path, started_at: &str) -> Option<i32> {
    let started_ms = chrono::DateTime::parse_from_rfc3339(started_at)
        .ok()?
        .timestamp_millis();
    let path = workdir.join(".exit-code");
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() || meta.len() > EXIT_RECORD_MAX_BYTES {
        return None;
    }
    let modified_ms = meta
        .modified()
        .ok()?
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .ok()?
        .as_millis() as i64;
    if modified_ms + EXIT_RECORD_MTIME_TOLERANCE_MS < started_ms {
        return None;
    }
    use std::io::Read as _;
    let mut text = String::new();
    std::fs::File::open(&path)
        .ok()?
        .take(EXIT_RECORD_MAX_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    text.trim().parse().ok()
}

/// Delete the wrapper's `.exit-code` record (best-effort).
///
/// Called before every spawn (a reused workdir must not carry a predecessor
/// record into the new execution) and by `finalize_run` after a terminal
/// write succeeds.
pub(crate) fn clear_exit_record(workdir: &std::path::Path) {
    let path = workdir.join(".exit-code");
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => warn!(
            "Failed to clear stale .exit-code at {}: {e}",
            path.display()
        ),
    }
}

/// Persist the terminal state of a finished run and broadcast the SSE event
/// to its owner (#1797).
///
/// The owner-scoped broadcast is skipped (and the error logged) when the
/// owner is unknown — a run event is never downgraded to a userless one.
///
/// `#[doc(hidden)] pub` so the fault-wrapper integration test can exercise
/// the unknown-owner path directly.
#[doc(hidden)]
pub async fn finalize_run(
    run_id: &str,
    exit_code: Option<i32>,
    log_path: &std::path::Path,
    owner: Option<&str>,
) {
    crate::infra::run_lease::unregister_monitored(run_id);
    crate::process_control::unregister(run_id);
    let success = exit_code == Some(0);
    let final_state = final_status_from_exit(success);
    // The wrapper record lives beside the log; remove it only after a
    // terminal write succeeds (or the row is already terminal). A failed
    // write leaves it for the reaper's next attempt.
    let exit_dir = log_path.parent().map(std::path::Path::to_path_buf);

    // Release the run's quota reservation on EVERY terminal path — the
    // cancelled early-return below must not leak the reservation (issue:
    // cancelled runs burned active_runs/threads/memory until restart).
    crate::infra::quota::release_and_complete(run_id).await;

    match run_is_cancelled(run_id).await {
        Ok(true) => {
            info!("Run {run_id} exited after cancel; keeping 'cancelled'");
            if let Some(dir) = &exit_dir {
                clear_exit_record(dir);
            }
            return;
        }
        // Cancel state unknown (#1799): proceed with the terminal write.
        // It is CAS-guarded (`record_run_terminal` keeps any existing
        // terminal state), so a cancelled row is still preserved, while a
        // genuinely finished run with a transient read failure still
        // finalizes.
        Err(e) => {
            error!(
                "finalize_run: cancel state unknown for run {run_id}: {e} — \
                 proceeding with terminal write"
            );
        }
        Ok(false) => {}
    }

    let end = Utc::now();
    let end_str = end.to_rfc3339();
    // One backend for the whole helper: the terminal write and the owner
    // lookup below would otherwise re-enter global_backend() and re-derive
    // the same value (OnceLock makes it cheap, but the dual paths forced a
    // success flag just to tell "backend missing" from "write failed").
    let Some(backend) = crate::infra::db::global_backend() else {
        error!(
            "Storage backend unavailable — cannot finalize \
             run {run_id} state in the database"
        );
        return;
    };
    // Test seam: force the terminal write to fail so a test can prove the
    // wrapper record survives for the reaper's retry (issue #1402 review).
    if std::env::var("OXO_FLOW_TEST_FINALIZE_TERMINAL_FAIL").is_ok_and(|v| v == "1") {
        error!("Run {run_id}: forced terminal write failure (test seam)");
        return;
    }
    // Read the log once, bounded to the head window: both consumers below
    // (dry-run preview JSON, invalidation summary) print at run start,
    // before any rule executes — a tail window would miss them, and the
    // old whole-file read buffered a multi-GB log at every run's terminal
    // path (issue #734). The read now precedes the terminal commit (so the
    // preview exists before the run is observable as terminal), which makes
    // a pathological workdir able to delay the commit — bound the wait and
    // proceed without the preview/summary instead of parking the run.
    let head_path = log_path.to_path_buf();
    let log_content = match tokio::time::timeout(
        FINALIZE_PREVIEW_TIMEOUT,
        tokio::task::spawn_blocking(move || {
            checkpoint_status::read_head_bounded(&head_path, 16 * 1024 * 1024)
        }),
    )
    .await
    {
        Ok(joined) => joined.unwrap_or_default(),
        Err(_) => {
            tracing::warn!(
                "Run {run_id}: timed out after {}s reading the log head; \
                 the dry-run preview and invalidation summary are unavailable",
                FINALIZE_PREVIEW_TIMEOUT.as_secs()
            );
            String::new()
        }
    };
    let log = (!log_content.is_empty()).then_some(log_content);
    // Persist the dry-run preview (instance-level plan) next to the log so
    // /api/runs/{id}/preview can serve it without re-parsing the log.
    //
    // Written BEFORE the terminal row is committed: a client that observes
    // the run as terminal must be able to read the preview immediately.
    // The reverse order raced — the terminal row was visible while the
    // preview file was still being written, so an immediate GET could
    // answer NO_PREVIEW for a completed dry-run under load.
    //
    // The write is an atomic temp-file replace: a losing finalizer (the
    // already-terminal `Ok(false)` path) or a concurrent GET must never
    // observe a truncated document, and rename replaces a planted symlink
    // instead of writing through it.
    if let Some(dir) = log_path.parent()
        && let Some(preview) = log.as_deref().and_then(extract_dry_run_preview)
    {
        match serde_json::to_string_pretty(&preview) {
            Ok(json) => {
                if tokio::time::timeout(
                    FINALIZE_PREVIEW_TIMEOUT,
                    persist_preview_atomically(run_id, dir, json),
                )
                .await
                .is_err()
                {
                    tracing::warn!(
                        "Run {run_id}: timed out persisting the dry-run preview; \
                         the terminal write proceeds"
                    );
                }
            }
            Err(e) => {
                tracing::warn!("Run {run_id}: failed to serialize dry-run preview: {e}");
            }
        }
    }
    match backend
        .record_run_terminal(run_id, final_state, final_state, &end_str)
        .await
    {
        Ok(true) => {
            if let Some(dir) = &exit_dir {
                clear_exit_record(dir);
            }
        }
        Ok(false) => {
            // A terminal state (cancel, or a competing finalizer) landed
            // first. Broadcasting a completion/failure for it would lie.
            // The record is no longer needed: the row is terminal.
            info!("Run {run_id} is already terminal; keeping its persisted state");
            if let Some(dir) = &exit_dir {
                clear_exit_record(dir);
            }
            return;
        }
        Err(e) => {
            // Write failure is logged but not fatal: the run's output is
            // done, so the remaining terminal bookkeeping (broadcast,
            // webhook) still runs — only the DB row is stale. The wrapper
            // record is deliberately left in place so the reaper can
            // attribute the true outcome on its next sweep.
            error!("Failed to update final status for run {run_id} via backend: {e}");
        }
    }
    info!("Run {run_id} finished: {final_state}");

    // Broadcast the terminal event (documented in the SSE API):
    // run_completed on success, run_failed otherwise.
    let event = if success {
        "run_completed"
    } else {
        "run_failed"
    };
    // Surfacing the CLI's invalidation summary (issue #69): config changes,
    // rule-definition edits, and input-set changes that invalidated
    // checkpoint records this run.
    let summary = log.as_deref().and_then(extract_invalidation_summary);
    // Scope the terminal event to the run owner (issue #82 P0-5). The owner
    // is known at every live caller; if it is absent (a recovery path that
    // lost the row), resolve it explicitly and skip the broadcast on error
    // — never degrade a run event into a userless, all-tenant broadcast
    // (#1797).
    match resolve_broadcast_owner(backend.as_ref(), run_id, owner).await {
        Some(user_id) => broadcast_user_event(
            event,
            &serde_json::json!({
                "run_id": run_id,
                "status": final_state,
                "finished_at": end.to_rfc3339(),
                "summary": summary,
            }),
            &user_id,
        ),
        None => error!(
            "Run {run_id}: owner unknown — skipping the {event} broadcast \
             instead of emitting a userless event"
        ),
    }

    // Configured webhooks fire on terminal states (issue #82 P1-12).
    crate::domains::observability::webhook::notify_terminal(run_id, final_state).await;
}

/// Monitor a run that was re-attached after a server restart (crash
/// recovery, issue #79 P1-02).
///
/// The web server is no longer the CLI's parent, so completion is detected
/// by polling the `.exit-code` record (written by the wrapper shell the
/// moment the CLI exits — the primary signal) and process liveness (the
/// fallback for a process killed without a record). Finalization goes
/// through `finalize_run` so semantics match the live wait path exactly.
pub fn resume_monitoring(
    run_id: String,
    pid: i32,
    workdir: PathBuf,
    started_at: Option<String>,
    owner: String,
) {
    // Crash-recovery re-attach also samples resources and tails the log
    // (issue #82 P1-2 / P1-18).
    if pid > 0 {
        spawn_resource_sampler(run_id.clone(), pid as u32, workdir.clone());
    }
    spawn_log_tailer(run_id.clone(), workdir.clone(), owner.clone());
    tokio::spawn(async move {
        // Re-attached runs are monitored by this task, so they heartbeat
        // (issue #1402 review, MEDIUM); the guard unregisters on exit.
        let _monitor = crate::infra::run_lease::RunMonitorGuard::new(run_id.clone());
        let log_path = workdir.join("execution.log");
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            // Use the same hardened reader as the reaper: no-follow
            // metadata, size cap, and the mtime-vs-`started_at` check. A
            // predecessor's stale record in a reused workdir is ignored
            // (the live CLI will overwrite it when it exits); never blindly
            // delete the file — the CLI may have just written the live
            // execution's true outcome (issue #1402 review, LOW).
            let code = match started_at.as_deref() {
                Some(started) => {
                    let workdir = workdir.clone();
                    let started = started.to_string();
                    tokio::task::spawn_blocking(move || read_exit_record_after(&workdir, &started))
                        .await
                        .ok()
                        .flatten()
                }
                None => None,
            };
            if let Some(code) = code {
                finalize_run(&run_id, Some(code), &log_path, Some(&owner)).await;
                break;
            }
            if !crate::process_control::probe_alive_async(pid).await {
                // Killed without leaving a record (SIGKILL to the group).
                finalize_run(&run_id, None, &log_path, Some(&owner)).await;
                break;
            }
        }
    });
}

/// Tail `workdir/execution.log` and broadcast per-rule SSE events
/// (issue #82 P1-18: previously only terminal events existed and the
/// frontend polled to fill the gap). Parses the CLI's stable log lines:
/// `Running: <rule>` / `✓ <rule>` / `✗ rule '<rule>' failed` /
/// `⊝ <rule>` (skipped).
///
/// The owner id is required (#1797): rule events are always user-scoped,
/// so a missing owner can never widen them to every tenant.
fn spawn_log_tailer(run_id: String, workdir: PathBuf, user_id: String) {
    tokio::spawn(async move {
        let backend = match crate::infra::db::global_backend() {
            Some(backend) => backend,
            None => {
                warn!("Storage backend unavailable — log tailer disabled for run {run_id}");
                return;
            }
        };
        let log_path = workdir.join("execution.log");
        let mut offset: u64 = 0;
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(1500));
        ticker.tick().await; // fire immediately
        let mut status_errors: u32 = 0;
        loop {
            ticker.tick().await;
            // The backend was resolved once at spawn; per-tick re-entry would
            // re-read the OnceLock every 1.5 s for the same value.
            //
            // A storage error is logged and retried (bounded), never a silent
            // break that drops the rest of the run's rule events (#1797).
            match backend.get_run(&run_id).await {
                Ok(Some(row)) => {
                    status_errors = 0;
                    match row.status.as_str() {
                        "running" | "paused" | "queued" => {}
                        _ => break,
                    }
                }
                // Row deleted — nothing left to tail for.
                Ok(None) => break,
                Err(e) => {
                    status_errors += 1;
                    if status_errors >= MAX_STATUS_POLL_ERRORS {
                        error!(
                            "Log tailer for run {run_id}: status poll failed \
                             {status_errors} times in a row ({e}) — stopping"
                        );
                        break;
                    }
                    warn!(
                        "Log tailer for run {run_id}: status poll failed \
                         ({status_errors}/{MAX_STATUS_POLL_ERRORS}): {e}"
                    );
                }
            }
            drain_log_events(&log_path, &mut offset, &run_id, &user_id).await;
        }
        // The run just reached a terminal state, but the CLI may have
        // narrated rule completions after the final 1.5 s poll (the live
        // check showed the last rule_completed dropped when the tailer
        // exited on the status flip). Drain once more before exiting.
        drain_log_events(&log_path, &mut offset, &run_id, &user_id).await;
    });
}

/// Read the run log from `offset` and broadcast any rule events found.
async fn drain_log_events(
    log_path: &std::path::Path,
    offset: &mut u64,
    run_id: &str,
    user_id: &str,
) {
    // symlink_metadata + O_NOFOLLOW: a rule can plant execution.log as a
    // symlink; the root-side tailer must neither read nor stat through it
    // (issue #1520 delta review).
    let Ok(meta) = tokio::fs::symlink_metadata(log_path).await else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return;
    }
    let len = meta.len();
    if len < *offset {
        *offset = 0; // log rotated/truncated
    }
    if len == *offset {
        return;
    }
    let Ok(std_file) = open_read_nofollow(log_path) else {
        return;
    };
    let mut file = tokio::fs::File::from_std(std_file);
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    if file.seek(std::io::SeekFrom::Start(*offset)).await.is_err() {
        return;
    }
    // Bound the per-tick delta: a rule that emitted hundreds of MB
    // between ticks must not buffer all of it for SSE parsing
    // (issue #734). Anything past the cap is skipped — the next
    // tick resumes from the new offset.
    const MAX_TAILER_TICK_BYTES: u64 = 4 * 1024 * 1024;
    let mut buf = String::new();
    if file
        .take(MAX_TAILER_TICK_BYTES)
        .read_to_string(&mut buf)
        .await
        .is_err()
    {
        return;
    }
    *offset = len;
    for line in buf.lines() {
        let event = parse_rule_event(line);
        if let Some((event_type, rule)) = event
            && !rule.is_empty()
        {
            broadcast_user_event(
                event_type,
                &serde_json::json!({"run_id": run_id, "rule": rule}),
                user_id,
            );
        }
    }
}

/// Map one run-log line to an SSE rule event.
///
/// Mirrors the exact formats `progress_narrate` writes into the run log
/// (crates/oxo-flow-cli/src/commands/run/task.rs and scheduler_loop.rs):
/// the lines carry a two-space indent, a rule-completion line is always
/// `✓ {rule} ({:.1}s)`, and `✗ rule '<name>' failed: …` wraps the rule in
/// quotes — all ANSI-stripped by the CLI before the line reaches the log.
fn parse_rule_event(line: &str) -> Option<(&'static str, String)> {
    let line = line.trim_start();
    if let Some(rest) = line.strip_prefix("Running: ") {
        return Some(("rule_started", rest.trim().to_string()));
    }
    if let Some(rest) = line.strip_prefix('✓') {
        // The duration suffix is always present on rule completion; other
        // ✓ narrations (report snapshot written, output files verified) are
        // not rules and must not become rule_completed events.
        let rest = rest.trim();
        if let Some((name, duration)) = rest.rsplit_once(" (")
            && duration
                .strip_suffix("s)")
                .and_then(|d| d.trim().parse::<f64>().ok())
                .is_some()
        {
            return Some(("rule_completed", name.trim().to_string()));
        }
        return None;
    }
    if line.starts_with('⊝') {
        return Some((
            "rule_skipped",
            line.trim_start_matches('⊝').trim().to_string(),
        ));
    }
    line.strip_prefix("✗ rule '")
        .and_then(|l| l.split_once("'"))
        .map(|(rule, _)| ("rule_failed", rule.to_string()))
}

/// Sample the run's process-tree memory/CPU every 5 seconds into
/// `workdir/metrics.jsonl` (issue #82 P1-2: real telemetry behind the
/// monitor trend cards, replacing the fabricated defaults). Stops when the
/// run reaches a terminal DB state.
fn spawn_resource_sampler(run_id: String, cli_pid: u32, workdir: PathBuf) {
    tokio::spawn(async move {
        let backend = match crate::infra::db::global_backend() {
            Some(backend) => backend,
            None => {
                warn!("Storage backend unavailable — resource sampler disabled for run {run_id}");
                return;
            }
        };
        let mut ticker = tokio::time::interval(std::time::Duration::from_secs(5));
        ticker.tick().await; // fire immediately, then every 5s
        // The workdir is rule-writable: a pre-planted FIFO at metrics.jsonl
        // must not hang the sampler's reads/opens below (issue #735) — the
        // file is only ever written by this sampler, so stat it FIRST and
        // bail if it exists as a non-regular file. This gate must precede the
        // line-count read below, which would itself block on a writer-less
        // FIFO (issue #1520 OPT-05).
        if tokio::fs::symlink_metadata(workdir.join("metrics.jsonl"))
            .await
            .map(|m| !m.is_file() || m.file_type().is_symlink())
            .unwrap_or(false)
        {
            warn!(
                "metrics.jsonl in run workdir {workdir:?} is not a regular file — resource sampling disabled for run {run_id}"
            );
            return;
        }
        // The sampler is the only writer of metrics.jsonl, so counting the
        // pre-existing lines once lets append_metrics skip the O(file)
        // read+rewrite on every tick and only trim at the 2000-line cap.
        // The stat gate above already screened out non-regular files; the
        // size check here bounds the read (issue #1520 OPT-05): a retry
        // deliberately reuses the predecessor workdir, so a rule-planted
        // oversized *regular* metrics.jsonl must not be slurped whole at
        // startup. Anything larger than the trim window is counted at-cap,
        // which sends the first append straight down the bounded trim path
        // (newest MAX_METRICS_LINES lines inside the window) instead.
        let metrics_path = workdir.join("metrics.jsonl");
        let mut metrics_lines: usize = match tokio::fs::symlink_metadata(&metrics_path).await {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => 0,
            Ok(meta) if meta.len() > METRICS_WINDOW_BYTES => MAX_METRICS_LINES,
            _ => {
                let path_for_read = metrics_path.clone();
                let content = tokio::task::spawn_blocking(move || {
                    use std::io::Read as _;
                    let mut text = String::new();
                    match open_read_nofollow(&path_for_read) {
                        Ok(file) => {
                            let _ = file.take(METRICS_WINDOW_BYTES).read_to_string(&mut text);
                        }
                        Err(_) => return String::new(),
                    }
                    text
                })
                .await
                .unwrap_or_default();
                content.lines().count()
            }
        };
        let mut status_errors: u32 = 0;
        loop {
            ticker.tick().await;
            // Resolved once at spawn (same backend as the log tailer).
            // Mirrors the tailer's bounded retry: a transient storage error
            // is logged and retried instead of silently stopping sampling
            // (#1797).
            match backend.get_run(&run_id).await {
                Ok(Some(row)) => {
                    status_errors = 0;
                    match row.status.as_str() {
                        "running" | "paused" | "queued" => {}
                        _ => break,
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    status_errors += 1;
                    if status_errors >= MAX_STATUS_POLL_ERRORS {
                        error!(
                            "Resource sampler for run {run_id}: status poll failed \
                             {status_errors} times in a row ({e}) — stopping"
                        );
                        break;
                    }
                    warn!(
                        "Resource sampler for run {run_id}: status poll failed \
                         ({status_errors}/{MAX_STATUS_POLL_ERRORS}): {e}"
                    );
                    continue;
                }
            }
            if let Some((memory_mb, cpu_pct, processes)) = crate::sys::process_tree_usage(cli_pid) {
                let line = format!(
                    r#"{{"ts":"{}","memory_mb":{:.1},"cpu_pct":{:.1},"processes":{}}}"#,
                    Utc::now().to_rfc3339(),
                    memory_mb,
                    cpu_pct,
                    processes
                );
                metrics_lines = append_metrics(&workdir, &line, metrics_lines).await;
            }
        }
    });
}

/// Sampler cap: at most the newest 2000 samples (≈2.7 h at 5 s ticks) are
/// kept in `metrics.jsonl` so long runs cannot grow the file unboundedly.
const MAX_METRICS_LINES: usize = 2000;

/// Read bound for `metrics.jsonl` (issue #1520 OPT-05): the tail window
/// [`append_metrics`] trims from, and the startup line-count read bound in
/// [`spawn_resource_sampler`]. Far larger than [`MAX_METRICS_LINES`] sample
/// lines (~90 B each) can occupy, so the newest [`MAX_METRICS_LINES`] lines
/// are always inside it.
const METRICS_WINDOW_BYTES: u64 = 4 * 1024 * 1024;

/// Append one sample to `workdir/metrics.jsonl`, keeping at most the last
/// [`MAX_METRICS_LINES`] lines (≈2.7 h at 5 s ticks) so long runs cannot grow
/// the file unboundedly. Returns the number of lines now in the file.
///
/// `existing_lines` is the caller's running count (the sampler is the sole
/// writer): below the cap this is an O(1) append; the read +
/// truncate-rewrite only runs once the cap is actually reached.
async fn append_metrics(workdir: &std::path::Path, line: &str, existing_lines: usize) -> usize {
    let path = workdir.join("metrics.jsonl");

    // Gate every tick, not just sampler startup: a rule could swap a
    // non-regular file (or a symlink to a victim file) in between the stat
    // and the open (issues #735, #1520 delta review). symlink_metadata so
    // the gate itself does not follow the link.
    if tokio::fs::symlink_metadata(&path)
        .await
        .map(|m| !m.is_file() || m.file_type().is_symlink())
        .unwrap_or(false)
    {
        return existing_lines;
    }

    if existing_lines < MAX_METRICS_LINES {
        use tokio::io::AsyncWriteExt;
        // One retry absorbs transient open failures under parallel load
        // (CI flake: append_metrics_appends_below_cap saw the second
        // append silently dropped — the old code swallowed open errors).
        for attempt in 0..2 {
            let Ok(std_file) = open_write_nofollow(&path, true) else {
                if attempt == 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    continue;
                }
                tracing::warn!(
                    "failed to open metrics file {} for append — dropping one metrics line",
                    path.display()
                );
                return existing_lines;
            };
            let mut file = tokio::fs::File::from_std(std_file);
            return if file.write_all(format!("{line}\n").as_bytes()).await.is_ok() {
                existing_lines + 1
            } else {
                existing_lines
            };
        }
        unreachable!("the loop always returns");
    }

    // Over the cap: trim to the newest MAX_METRICS_LINES and rewrite once.
    // Bound the read (issue #1520 OPT-05): the workdir is rule-writable, so a
    // pre-planted oversized regular file at metrics.jsonl must not be
    // buffered whole here. The METRICS_WINDOW_BYTES tail window is far
    // larger than MAX_METRICS_LINES sample lines (~90 B each) can occupy, so
    // the newest MAX_METRICS_LINES are always inside it. A non-regular file
    // (FIFO/socket/device) or a symlink was already screened out by the
    // symlink_metadata gate above; the shared web tail reader additionally
    // refuses a symlinked leaf and a symlinked parent (issue #1520 third
    // delta). The rewrite below opens O_NOFOLLOW for the same reason.
    let content = checkpoint_status::read_tail_bounded(&path, METRICS_WINDOW_BYTES);
    let mut lines: Vec<&str> = content.lines().collect();
    lines.push(line);
    let keep = if lines.len() > MAX_METRICS_LINES {
        &lines[lines.len() - MAX_METRICS_LINES..]
    } else {
        &lines[..]
    };
    if let Ok(std_file) = open_write_nofollow(&path, false) {
        use tokio::io::AsyncWriteExt as _;
        let mut file = tokio::fs::File::from_std(std_file);
        let _ = file
            .write_all(format!("{}\n", keep.join("\n")).as_bytes())
            .await;
    }
    keep.len()
}

/// Mark a run as failed with the current timestamp.
///
/// `owner` is the user id known at the spawn site; when absent it is
/// resolved explicitly and a failed lookup skips the broadcast rather than
/// emitting a userless event (#1797).
async fn mark_run_failed(run_id: &str, owner: Option<&str>) {
    let end = Utc::now();
    let end_str = end.to_rfc3339();
    // One backend for the whole helper, mirroring finalize_run: the
    // unavailable path still releases the in-memory quota reservation so a
    // missing pool can't pin resources until restart.
    let Some(backend) = crate::infra::db::global_backend() else {
        error!("Storage backend unavailable — cannot mark run {run_id} failed");
        crate::infra::quota::release_and_complete(run_id).await;
        return;
    };

    match backend
        .record_run_terminal(run_id, "failed", "failed", &end_str)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            // The run already reached a terminal state (e.g. the user's
            // cancel won the race) — broadcasting a failure would lie.
            info!("Run {run_id} is already terminal; not marking it failed");
            crate::infra::quota::release_and_complete(run_id).await;
            return;
        }
        Err(e) => {
            // Write failure is logged but not fatal — the broadcast below
            // still tells the owner the run died.
            error!("Failed to mark run {run_id} as failed via backend: {e}");
        }
    }

    // Broadcast run failure event, scoped to the run owner (issue #82 P0-5).
    match resolve_broadcast_owner(backend.as_ref(), run_id, owner).await {
        Some(user_id) => broadcast_user_event(
            "run_failed",
            &serde_json::json!({
                "run_id": run_id,
                "status": "failed",
                "finished_at": end.to_rfc3339(),
            }),
            &user_id,
        ),
        None => error!(
            "Run {run_id}: owner unknown — skipping the run_failed broadcast \
             instead of emitting a userless event"
        ),
    }

    crate::infra::quota::release_and_complete(run_id).await;
    crate::domains::observability::webhook::notify_terminal(run_id, "failed").await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A reused workdir carries its predecessor's `.exit-code`: the record
    /// predates this run's `started_at` and must not attribute it.
    #[test]
    fn exit_record_predating_the_run_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join(".exit-code"), "0").expect("stale record");
        let started_at = (Utc::now() + chrono::Duration::minutes(5)).to_rfc3339();
        assert_eq!(
            read_exit_record_after(dir.path(), &started_at),
            None,
            "a record older than the run start belongs to a previous execution"
        );
    }

    #[test]
    fn exit_record_after_start_is_accepted_and_consumed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let record = dir.path().join(".exit-code");
        std::fs::write(&record, "0").expect("fresh record");
        let started_at = (Utc::now() - chrono::Duration::minutes(1)).to_rfc3339();
        assert_eq!(read_exit_record_after(dir.path(), &started_at), Some(0));
        assert!(
            record.exists(),
            "attribution is read-only; the record is cleared only after a terminal write"
        );

        clear_exit_record(dir.path());
        assert!(
            !record.exists(),
            "clearing removes the record so a later run cannot reuse it"
        );
    }

    #[test]
    fn exit_record_rejects_oversized_and_non_regular_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let record = dir.path().join(".exit-code");
        let started_at = (Utc::now() - chrono::Duration::minutes(1)).to_rfc3339();

        // A 100-byte record parses as 0 after trim but exceeds the size cap.
        std::fs::write(&record, format!("0{}", " ".repeat(120))).expect("oversized record");
        assert_eq!(read_exit_record_after(dir.path(), &started_at), None);

        // A symlink is rejected by the no-follow metadata check (unix).
        #[cfg(unix)]
        {
            let target = dir.path().join("real-exit");
            std::fs::write(&target, "0").expect("target");
            std::fs::remove_file(&record).expect("remove oversized record");
            std::os::unix::fs::symlink(&target, &record).expect("symlink");
            assert_eq!(
                read_exit_record_after(dir.path(), &started_at),
                None,
                "a symlink must not be followed"
            );
        }
    }

    #[tokio::test]
    async fn wrapper_script_records_exit_code() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exit_file = dir.path().join(".exit-code");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(EXIT_CODE_WRAPPER_SCRIPT);
        cmd.arg("sh");
        cmd.arg(&exit_file);
        cmd.arg("/bin/sh").arg("-c").arg("exit 3");
        let status = cmd.status().await.expect("wrapper runs");
        assert_eq!(status.code(), Some(3));
        assert_eq!(
            std::fs::read_to_string(&exit_file).unwrap().trim(),
            "3",
            "exit record must carry the CLI's exit code"
        );
    }

    /// The exit-code write must refuse a planted symlink: the wrapper runs
    /// as ROOT and the workdir is tenant-writable, so following a link
    /// would truncate a victim as the server (review #1520 delta).
    #[cfg(unix)]
    #[tokio::test]
    async fn wrapper_script_refuses_to_write_through_a_symlink() {
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, "ORIGINAL").expect("victim");
        let exit_file = dir.path().join(".exit-code");
        std::os::unix::fs::symlink(&victim, &exit_file).expect("planted symlink");

        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(EXIT_CODE_WRAPPER_SCRIPT);
        cmd.arg("sh");
        cmd.arg(&exit_file);
        cmd.arg("/bin/sh").arg("-c").arg("exit 0");
        let status = cmd.status().await.expect("wrapper runs");

        assert_eq!(status.code(), Some(0), "the CLI status still propagates");
        assert_eq!(
            std::fs::read_to_string(&victim).expect("victim readable"),
            "ORIGINAL",
            "the wrapper must not truncate the symlink target"
        );
        assert!(
            std::fs::symlink_metadata(&exit_file)
                .expect("record entry")
                .file_type()
                .is_symlink(),
            "the planted symlink must not be replaced by a fresh record"
        );
    }

    /// The root-side workdir writes (execution.log, metrics.jsonl) must
    /// refuse a terminal symlink; a plain create/append would follow it.
    #[cfg(unix)]
    #[test]
    fn nofollow_open_helpers_refuse_symlinks() {
        let dir = tempfile::tempdir().expect("tempdir");
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, "ORIGINAL").expect("victim");
        let link = dir.path().join("planted.log");
        std::os::unix::fs::symlink(&victim, &link).expect("planted symlink");

        assert!(
            open_write_nofollow(&link, false).is_err(),
            "a truncating write must refuse a symlink (ELOOP)"
        );
        assert!(
            open_write_nofollow(&link, true).is_err(),
            "an append must refuse a symlink (ELOOP)"
        );
        assert!(
            open_read_nofollow(&link).is_err(),
            "a root-side read must refuse a symlink (ELOOP)"
        );
        assert_eq!(
            std::fs::read_to_string(&victim).expect("victim readable"),
            "ORIGINAL",
            "no helper may touch the target"
        );

        // A real file still opens and round-trips.
        let real = dir.path().join("real.log");
        {
            use std::io::Write as _;
            let mut file = open_write_nofollow(&real, false).expect("fresh file opens");
            file.write_all(b"ok").expect("write");
        }
        assert_eq!(std::fs::read_to_string(&real).expect("real readable"), "ok");
        assert!(open_read_nofollow(&real).is_ok());
    }

    #[tokio::test]
    async fn wrapper_script_forwards_arguments_positionally() {
        // Metacharacters must survive the wrapper untouched — that is the
        // point of positional ("$@") forwarding.
        let dir = tempfile::tempdir().expect("tempdir");
        let exit_file = dir.path().join(".exit-code");
        let value = "a b'c\"d $HOME; rm -rf /";
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(EXIT_CODE_WRAPPER_SCRIPT);
        cmd.arg("sh");
        cmd.arg(&exit_file);
        cmd.arg("/bin/echo").arg(value);
        let out = cmd.output().await.expect("wrapper runs");
        assert_eq!(out.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), value);
        assert_eq!(std::fs::read_to_string(&exit_file).unwrap().trim(), "0");
    }

    #[test]
    fn build_cli_args_includes_samples_and_targets() {
        let flags = RunFlags {
            dry_run: false,
            resume_failed: false,
            rerun: false,
            keep_going: true,
            max_jobs: Some(4),
            samples: vec!["S1".into(), "S2".into()],
            targets: vec!["align".into()],
            config_overrides: vec!["min_quality=30".into()],
            allow_protected_drift: false,
            provenance: false,
            verify_outputs: false,
            from_rule: None,
            memory_limit_mb: 0,
        };
        let args = build_cli_args(
            std::path::Path::new("wf.oxoflow"),
            std::path::Path::new("dir"),
            &flags,
        );
        let strs: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(strs[0], "run");
        assert!(strs.contains(&"--keep-going".to_string()));
        assert!(strs.contains(&"--samples".to_string()));
        assert!(
            strs.contains(&"S1,S2".to_string()),
            "samples join into one --samples value: {strs:?}"
        );
        assert!(strs.contains(&"-t".to_string()));
        assert!(strs.contains(&"align".to_string()));
        // Config overrides ride the shared `--arg KEY=VALUE` flag in equals
        // form in both branches — the CLI's declared-key gate still applies
        // at run time, and equals form survives hyphen-leading values.
        assert!(strs.contains(&"--arg=min_quality=30".to_string()));
        // dry-run shares --samples/-t (issue #79 P2: the preview dropped
        // them) and asks for the machine-readable instance-level plan,
        // but omits execution-only flags (-j / --keep-going).
        let dry = RunFlags {
            dry_run: true,
            resume_failed: false,
            rerun: false,
            ..flags
        };
        let args = build_cli_args(std::path::Path::new("w"), std::path::Path::new("d"), &dry);
        let strs: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(strs[0], "dry-run");
        assert!(strs.contains(&"--json".to_string()));
        assert!(strs.contains(&"--samples".to_string()));
        assert!(strs.contains(&"S1,S2".to_string()));
        assert!(strs.contains(&"-t".to_string()));
        assert!(strs.contains(&"align".to_string()));
        assert!(!strs.contains(&"--keep-going".to_string()));
        assert!(!strs.contains(&"-j".to_string()));
        // dry-run also carries --arg passthrough (main.rs dry-run shares
        // the --arg flag), so the override reaches the preview too.
        assert!(strs.contains(&"--arg=min_quality=30".to_string()));
    }

    #[test]
    fn build_cli_args_empty_overrides_emit_nothing() {
        let flags = RunFlags {
            config_overrides: vec![],
            ..RunFlags::default()
        };
        let args = build_cli_args(
            std::path::Path::new("wf.oxoflow"),
            std::path::Path::new("dir"),
            &flags,
        );
        assert!(
            !args
                .iter()
                .any(|a| a.to_string_lossy().starts_with("--arg")),
            "empty overrides must not emit --arg: {args:?}"
        );
    }

    #[test]
    fn build_cli_args_allow_protected_drift_run_only() {
        // Issue #935: the flag forwards only on the run branch; dry-run has
        // no gate to bypass, and Default keeps it off for retry/resume.
        let flags = RunFlags {
            allow_protected_drift: true,
            ..RunFlags::default()
        };
        let args = build_cli_args(
            std::path::Path::new("wf.oxoflow"),
            std::path::Path::new("dir"),
            &flags,
        );
        let strs: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(strs[0], "run");
        assert!(strs.contains(&"--allow-protected-drift".to_string()));

        let dry = RunFlags {
            dry_run: true,
            ..flags
        };
        let args = build_cli_args(std::path::Path::new("w"), std::path::Path::new("d"), &dry);
        assert!(
            !args
                .iter()
                .any(|a| a.to_string_lossy() == "--allow-protected-drift"),
            "dry-run must not carry --allow-protected-drift: {args:?}"
        );

        let off = RunFlags::default();
        let args = build_cli_args(
            std::path::Path::new("wf.oxoflow"),
            std::path::Path::new("dir"),
            &off,
        );
        assert!(
            !args
                .iter()
                .any(|a| a.to_string_lossy() == "--allow-protected-drift"),
            "default must not emit --allow-protected-drift: {args:?}"
        );
    }

    #[test]
    fn build_cli_args_provenance_run_only() {
        // Issue #276: the flag forwards only on the run branch; dry-run
        // rejects it inside the CLI ("not supported by dry-run"), and
        // Default keeps it off for retry/resume.
        let flags = RunFlags {
            provenance: true,
            ..RunFlags::default()
        };
        let args = build_cli_args(
            std::path::Path::new("wf.oxoflow"),
            std::path::Path::new("dir"),
            &flags,
        );
        let strs: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(strs[0], "run");
        assert!(strs.contains(&"--provenance".to_string()));

        let dry = RunFlags {
            dry_run: true,
            ..flags
        };
        let args = build_cli_args(std::path::Path::new("w"), std::path::Path::new("d"), &dry);
        assert!(
            !args.iter().any(|a| a.to_string_lossy() == "--provenance"),
            "dry-run must not carry --provenance: {args:?}"
        );

        let off = RunFlags::default();
        let args = build_cli_args(
            std::path::Path::new("wf.oxoflow"),
            std::path::Path::new("dir"),
            &off,
        );
        assert!(
            !args.iter().any(|a| a.to_string_lossy() == "--provenance"),
            "default must not emit --provenance: {args:?}"
        );
    }

    #[test]
    fn build_cli_args_verify_outputs_run_only() {
        // Issue #1426: the web retry path opts into the strict manifest
        // check `resume` applies. The flag rides the run branch only
        // (dry-run rejects execution-only flags), and Default keeps it off
        // so a plain create keeps the historical size+mtime gate.
        let flags = RunFlags {
            verify_outputs: true,
            ..RunFlags::default()
        };
        let args = build_cli_args(
            std::path::Path::new("wf.oxoflow"),
            std::path::Path::new("dir"),
            &flags,
        );
        let strs: Vec<String> = args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(strs[0], "run");
        assert!(strs.contains(&"--verify-outputs".to_string()), "{strs:?}");

        let dry = RunFlags {
            dry_run: true,
            ..flags
        };
        let args = build_cli_args(std::path::Path::new("w"), std::path::Path::new("d"), &dry);
        assert!(
            !args
                .iter()
                .any(|a| a.to_string_lossy() == "--verify-outputs"),
            "dry-run must not carry --verify-outputs: {args:?}"
        );

        let off = RunFlags::default();
        let args = build_cli_args(
            std::path::Path::new("wf.oxoflow"),
            std::path::Path::new("dir"),
            &off,
        );
        assert!(
            !args
                .iter()
                .any(|a| a.to_string_lossy() == "--verify-outputs"),
            "default (plain create) must not emit --verify-outputs: {args:?}"
        );
    }

    #[test]
    fn web_spawn_env_allowlist_forwards_manifest_hash_cap() {
        // Issue #1426: an operator-tuned output-manifest hash cap must reach
        // the spawned CLI. Otherwise a web-spawned run/retry would hash with
        // the 64 MiB default while a direct CLI run honors the operator's
        // value — the same workflow verified differently on two surfaces.
        assert!(
            WEB_SPAWN_ENV_ALLOWLIST.contains(&"OXO_FLOW_MANIFEST_HASH_MAX_BYTES"),
            "the web spawn allowlist must forward the output-manifest hash cap"
        );
        // It is a size cap, not a credential: the allowlist promises every
        // entry is an OXO_* engine knob the CLI/core reads.
        assert!(
            WEB_SPAWN_ENV_ALLOWLIST
                .iter()
                .all(|name| name.starts_with("OXO_") || name.starts_with("AWS_")),
            "every forwarded name must be an engine knob or an S3 endpoint pair"
        );
    }

    #[test]
    fn web_spawn_env_allowlist_forwards_module_probe_settings() {
        // Issue #1656 review: a web-spawned CLI must verify HPC modules with
        // the operator's init-script override and timeout, exactly like a
        // direct CLI run. Verify the forwarding path itself, not just the
        // allowlist constant.
        let ambient = |name: &str| match name {
            "OXO_FLOW_MODULE_INIT_PATHS" => Some("/opt/site/modules.sh".to_string()),
            "OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS" => Some("45".to_string()),
            "DATABASE_URL" => Some("postgres://secret".to_string()),
            _ => None,
        };
        let forwarded = forwarded_spawn_env(&ambient);
        assert_eq!(
            forwarded
                .get("OXO_FLOW_MODULE_INIT_PATHS")
                .map(String::as_str),
            Some("/opt/site/modules.sh")
        );
        assert_eq!(
            forwarded
                .get("OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS")
                .map(String::as_str),
            Some("45")
        );
        assert!(!forwarded.contains_key("DATABASE_URL"));
    }

    #[test]
    fn web_spawn_env_allowlist_forwards_max_gpus() {
        // Issue #1486 D1: a web-spawned LOCAL run must enforce the same
        // capacity-level GPU pool as a direct CLI run. The allowlist entry is
        // the only per-variable wiring: the spawn loop forwards every listed
        // name (proven for OXO_FLOW_MANIFEST_HASH_MAX_BYTES by the retry
        // spawn harness), and the CLI resolves the value itself.
        assert!(
            WEB_SPAWN_ENV_ALLOWLIST.contains(&"OXO_FLOW_MAX_GPUS"),
            "the web spawn allowlist must forward the local GPU capacity"
        );
    }

    #[test]
    fn web_spawn_env_allowlist_forwards_both_tail_caps() {
        // Issue #1520 OPT-02: the full-tail cap and the inline-excerpt cap
        // must resolve identically on a web-spawned run and a direct CLI
        // run — otherwise the same noisy workflow produces a different
        // checkpoint/sidecar split on the two surfaces.
        assert!(
            WEB_SPAWN_ENV_ALLOWLIST.contains(&"OXO_FLOW_OUTPUT_TAIL_BYTES"),
            "the web spawn allowlist must forward the full-tail (sidecar) cap"
        );
        assert!(
            WEB_SPAWN_ENV_ALLOWLIST.contains(&"OXO_FLOW_TAIL_EXCERPT_BYTES"),
            "the web spawn allowlist must forward the inline-excerpt cap"
        );
    }

    #[test]
    fn web_spawn_env_allowlist_forwards_both_watchdog_knobs() {
        // Issue #1619: the paired local spawn-watchdog knobs (#685/#872) must
        // resolve identically on a web-spawned CLI run and a direct CLI run —
        // forwarding only the threshold would leave an operator's tuned
        // requeue fire count at the default on the web surface.
        assert!(
            WEB_SPAWN_ENV_ALLOWLIST.contains(&"OXO_FLOW_SPAWN_WATCHDOG_SECS"),
            "the web spawn allowlist must forward the watchdog threshold"
        );
        assert!(
            WEB_SPAWN_ENV_ALLOWLIST.contains(&"OXO_FLOW_SPAWN_WATCHDOG_REQUEUE_FIRES"),
            "the web spawn allowlist must forward the watchdog requeue fire count"
        );
    }

    #[test]
    fn exit_success_maps_to_completed() {
        assert_eq!(final_status_from_exit(true), "completed");
        assert_eq!(final_status_from_exit(false), "failed");
    }

    #[test]
    fn summary_extracts_config_change_block() {
        let log = "DAG: 2 rules in dependency order\n\
                   Config change:\n\
                   \x20 min_quality: 20 → 30\n\
                   \x20 → invalidated 1 (1 directly affected), re-running 1/2 this run, skipping 1\n\
                   \x20 Running: affected\n\
                   \x20 ✓ affected (0.1s)\n";
        let summary = extract_invalidation_summary(log).expect("config change must be found");
        assert!(summary.contains("Config change:"));
        assert!(summary.contains("min_quality: 20 → 30"));
        assert!(summary.contains("re-running 1/2 this run, skipping 1"));
        assert!(!summary.contains("Running: affected"));
        assert!(!summary.contains("✓ affected"));
    }

    #[test]
    fn summary_extracts_input_manifest_invalidations() {
        let log = "  ↻ input changes invalidated 2 rules: gather, report\n\
                   Note: checkpoint predates input tracking: recorded baseline input manifests for 1 completed rule; future input changes will invalidate them automatically\n";
        let summary = extract_invalidation_summary(log).expect("invalidation lines must be found");
        assert!(summary.contains("input changes invalidated 2 rules: gather, report"));
        assert!(summary.contains("recorded baseline input manifests"));
    }

    #[test]
    fn summary_handles_ansi_colored_output() {
        // The CLI colors "Config change:" and the "↻" marker when stderr is a
        // tty; substring matching must survive the escape wrappers.
        let log = "\u{1b}[1;36mConfig change:\u{1b}[0m\n\
                   \x20 n_threads: 4 → 8\n\
                   \x20 → invalidated 2 (1 directly affected), re-running 2/3 this run, skipping 1\n\
                   \u{1b}[33m↻\u{1b}[0m input changes invalidated 1 rule: align\n";
        let summary = extract_invalidation_summary(log).expect("must parse ANSI-wrapped lines");
        assert!(summary.contains("Config change:"));
        assert!(summary.contains("n_threads: 4 → 8"));
        assert!(summary.contains("input changes invalidated 1 rule: align"));
    }

    #[test]
    fn summary_returns_none_without_invalidation_activity() {
        let log = "DAG: 2 rules in dependency order\nRunning: a\n✓ a (0.1s)\nDone: 2 succeeded\n";
        assert_eq!(extract_invalidation_summary(log), None);
    }

    /// The SSE log tailer must recognize the exact lines the CLI narrates
    /// into the run log — including the two-space indent every
    /// `progress_narrate` line carries. The bare-prefix matching used to
    /// drop every rule event (live user-sim finding: /api/events emitted
    /// only run_started/run_completed).
    #[test]
    fn parse_rule_event_matches_indented_run_log_lines() {
        // Verbatim shapes from a real execution.log (ANSI already stripped
        // by the CLI before the line is written).
        assert_eq!(
            parse_rule_event("  Running: slow_make"),
            Some(("rule_started", "slow_make".to_string()))
        );
        assert_eq!(
            parse_rule_event("  ✓ slow_make (2.0s)"),
            Some(("rule_completed", "slow_make".to_string()))
        );
        assert_eq!(
            parse_rule_event("  ⊝ make_* (already completed)"),
            Some(("rule_skipped", "make_* (already completed)".to_string()))
        );
        assert_eq!(
            parse_rule_event("  ✗ rule 'slow_b' failed: exit status 1"),
            Some(("rule_failed", "slow_b".to_string()))
        );
        // Unindented variants keep parsing (historical logs).
        assert_eq!(
            parse_rule_event("Running: a"),
            Some(("rule_started", "a".to_string()))
        );
        assert_eq!(
            parse_rule_event("✓ a (0.1s)"),
            Some(("rule_completed", "a".to_string()))
        );
        // Non-event lines return None.
        assert_eq!(parse_rule_event("DAG: 2 rules in dependency order"), None);
        assert_eq!(parse_rule_event("Done: 2 succeeded, 0 failed"), None);
        assert_eq!(
            parse_rule_event("  ✓ Report snapshot: .oxo-flow/reports/r.json"),
            None
        );
        assert_eq!(
            parse_rule_event("  ✓ 2 output files verified (22B total)"),
            None
        );
    }

    #[test]
    fn sudo_username_regex_accepts_valid() {
        let re = Regex::new(r"^[a-z_][a-z0-9_-]*[$]?$").unwrap();
        assert!(re.is_match("admin"));
        assert!(re.is_match("user_001"));
        assert!(re.is_match("test-user"));
        assert!(re.is_match("bioinfo$"));
    }

    #[test]
    fn sudo_username_regex_rejects_injection() {
        let re = Regex::new(r"^[a-z_][a-z0-9_-]*[$]?$").unwrap();
        assert!(!re.is_match("admin; rm -rf /"));
        assert!(!re.is_match("user$(whoami)"));
        assert!(!re.is_match("root /etc/passwd"));
        assert!(!re.is_match(""));
        assert!(!re.is_match("UPPERCASE"));
    }

    #[tokio::test]
    async fn append_metrics_appends_below_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lines = append_metrics(dir.path(), "l1", 0).await;
        lines = append_metrics(dir.path(), "l2", lines).await;
        assert_eq!(lines, 2);
        let content = tokio::fs::read_to_string(dir.path().join("metrics.jsonl"))
            .await
            .unwrap();
        assert_eq!(content, "l1\nl2\n");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn append_metrics_skips_non_regular_file() {
        // #735: a FIFO planted at metrics.jsonl (the workdir is
        // rule-writable) must not be opened for append — write-open blocks
        // until a reader appears. The test hangs if the gate regresses.
        let dir = tempfile::tempdir().expect("tempdir");
        let fifo = dir.path().join("metrics.jsonl");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo available on unix");
        assert!(status.success());

        let lines = append_metrics(dir.path(), "l1", 7).await;
        assert_eq!(lines, 7, "FIFO target must be skipped, count unchanged");
    }

    #[tokio::test]
    async fn append_metrics_trims_at_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("metrics.jsonl");
        let body: String = (0..2005).map(|i| format!("old{i}\n")).collect();
        tokio::fs::write(&path, body).await.unwrap();
        let lines = append_metrics(dir.path(), "new", 2005).await;
        assert_eq!(lines, 2000);
        let content = tokio::fs::read_to_string(&path).await.unwrap();
        let kept: Vec<&str> = content.lines().collect();
        assert_eq!(kept.len(), 2000);
        assert_eq!(kept.last(), Some(&"new"));
        assert!(!kept.contains(&"old5"), "oldest lines are trimmed first");
    }

    #[test]
    fn probe_parses_cli_version_output() {
        let dir = tempfile::tempdir().expect("tempdir");
        let stub = dir.path().join("oxo-flow");
        std::fs::write(&stub, "#!/bin/sh\necho 'oxo-flow 0.20.1'\n").unwrap();
        make_executable(&stub);

        let probe = probe_engine_binary(&stub).expect("probe must parse the stub output");
        assert_eq!(probe.version, "0.20.1");
        assert_eq!(probe.binary, stub.to_string_lossy());
        // An explicit path with a parent directory counts as a target-dir hit.
        assert_eq!(probe.source, BinarySource::TargetDir);
    }

    #[test]
    fn probe_rejects_non_version_output() {
        let dir = tempfile::tempdir().expect("tempdir");
        let stub = dir.path().join("oxo-flow");
        std::fs::write(&stub, "#!/bin/sh\necho 'usage: oxo-flow <cmd>'\nexit 1\n").unwrap();
        make_executable(&stub);

        assert!(
            probe_engine_binary(&stub).is_none(),
            "non-numeric output must not become a version"
        );
    }

    #[test]
    fn probe_fails_soft_on_missing_binary() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert!(probe_engine_binary(&dir.path().join("no-such-binary")).is_none());
    }

    #[test]
    fn major_minor_mismatch_ignores_patch_and_tails() {
        let probe = EngineProbe {
            version: "0.20.9".into(),
            binary: String::new(),
            source: BinarySource::TargetDir,
        };
        assert!(!probe.major_minor_mismatch("0.20.1"));
        assert!(probe.major_minor_mismatch("0.18.0"));
        assert!(probe.major_minor_mismatch("1.0.0"));

        // Malformed server versions degrade to (0, 0) rather than panicking.
        assert!(probe.major_minor_mismatch(""));
        assert!(!probe.major_minor_mismatch("0.20"));
    }

    #[test]
    fn version_less_than_compares_release_triples() {
        assert!(version_less_than("0.18.0", "0.20.1"));
        assert!(!version_less_than("0.20.1", "0.20.1"));
        assert!(!version_less_than("0.21.0", "0.20.1"));
        // Non-numeric tails are ignored, not errors.
        assert!(version_less_than("0.20.0-rc1", "0.20.1"));
        assert!(!version_less_than("garbage", "0.20.1") || version_less_than("0.1", "0.20.1"));
    }

    /// Mark a stub script executable (ignore on filesystems without modes).
    fn make_executable(path: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;

    #[test]
    fn extracts_preview_from_mixed_log() {
        // Banner + human lines interleave with the JSON document (the real
        // execution.log shape).
        let log = "oxo-flow v0.11.0 — banner line\n\
                   Plan: would run: 2 | skip: 0 | completed: 0 (DAG size: 2)\n\
                   {\"checkpoint_preview\":{\"summary\":{\"will_run\":2,\"will_skip\":0},\"plan\":[{\"name\":\"gather_cohort_S1\",\"status\":\"run-never-completed\"},{\"name\":\"gather_cohort_S2\",\"status\":\"run-never-completed\"}]},\"execution_order\":[\"gather_cohort_S1\",\"gather_cohort_S2\"]}\n";
        let preview = extract_dry_run_preview(log).expect("preview must parse");
        assert_eq!(preview["checkpoint_preview"]["summary"]["will_run"], 2);
        let plan = preview["checkpoint_preview"]["plan"].as_array().unwrap();
        assert_eq!(plan.len(), 2);
        assert_eq!(plan[0]["name"], "gather_cohort_S1");
    }

    #[test]
    fn returns_none_for_run_logs_without_preview() {
        let log = "DAG: 2 rules in dependency order\nRunning: a\n✓ a (0.1s)\nDone: 2 succeeded\n";
        assert_eq!(extract_dry_run_preview(log), None);
    }

    #[test]
    fn handles_nested_objects_until_parse_succeeds() {
        let log = "{\"checkpoint_preview\":{\"summary\":{\"will_run\":1,\"will_skip\":0,\"protected_outside\":0},\"plan\":[{\"name\":\"a\",\"status\":\"run-never-completed\",\"cascaded_from\":null}],\"cascade_chains\":[]},\"command\":\"dry-run\",\"execution_order\":[\"a\"]}";
        let preview = extract_dry_run_preview(log).expect("nested preview must parse");
        assert_eq!(preview["command"], "dry-run");
    }

    #[test]
    fn handles_multibyte_characters_inside_the_preview_window() {
        // Issue #1534: a warn-class metadata finding whose suggestion
        // carries an em-dash (3 UTF-8 bytes) lands inside the scanned
        // document; the byte-by-byte growth crossed the middle of the char
        // and panicked on `&tail[..end]` — on the terminal-row write path.
        // The slice must only be taken at char boundaries, so the preview
        // survives with its content intact.
        let log = "{\"checkpoint_preview\":{\"summary\":{\"will_run\":1,\"will_skip\":0},\"plan\":[],\"findings\":[{\"code\":\"META-002\",\"message\":\"duplicate row\",\"suggestion\":\"merge or remove the duplicate row — the last one silently wins\"}]},\"execution_order\":[\"a\"]}\n";
        let preview =
            extract_dry_run_preview(log).expect("preview with multi-byte char must parse");
        assert_eq!(
            preview["checkpoint_preview"]["findings"][0]["suggestion"],
            "merge or remove the duplicate row — the last one silently wins"
        );
        // JSON string escapes stay decoded: the returned text is valid
        // UTF-8 carrying the original em-dash.
        let suggestion = preview["checkpoint_preview"]["findings"][0]["suggestion"]
            .as_str()
            .unwrap();
        assert!(suggestion.contains('\u{2014}'));
    }

    /// The workdir is rule-writable: a planted symlink at the final preview
    /// path must be replaced, not written through, and no temp file may
    /// linger after a successful persist.
    #[cfg(unix)]
    #[tokio::test]
    async fn persists_preview_atomically_replacing_a_planted_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim.txt");
        std::fs::write(&victim, "keep me").unwrap();
        let final_path = dir.path().join("dry-run-preview.json");
        std::os::unix::fs::symlink(&victim, &final_path).unwrap();

        persist_preview_atomically("run-test", dir.path(), "{\"ok\":true}".to_string()).await;

        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
        assert!(
            std::fs::symlink_metadata(&final_path)
                .unwrap()
                .file_type()
                .is_file()
        );
        assert_eq!(
            std::fs::read_to_string(&final_path).unwrap(),
            "{\"ok\":true}"
        );
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }
}
