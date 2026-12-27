//! HTTP handlers for execution domain.
//!
//! Thin adapters: parse HTTP request → call service → serialize response.
//! Zero business logic here — all logic lives in `service.rs`.

use crate::domains::ai::agents::monitor_agent::{self, NodeExecutionStatus, ResourceUsage};
use crate::domains::ai::agents::report_agent;
use crate::domains::ai::agents::types::ReportFile;
use crate::domains::auth::current_user::{self, CurrentUser};
use crate::extract::ApiJson;
use axum::{Extension, Json, extract::Path, http::StatusCode};
use std::sync::Arc;

use crate::extract::ApiQuery;

use super::checkpoint_status;
use super::poll_cache;
use super::run_limit::RunRateLimiter;
use super::service;
use super::types::*;
use crate::domains::workflow::handlers::{
    ApiError, db_err, err, get_backend, load_readable_pipeline, now_iso,
};
use crate::infra::db::models;

type ApiResult<T> = Result<Json<T>, (StatusCode, Json<ApiError>)>;

/// Run a synchronous checkpoint/file-I/O block on the blocking pool
/// (#268 item 4, web minor): `load_node_statuses` / `load_metrics_bounded` /
/// `read_tail_bounded` fully parse checkpoint.json through `std::fs`, and
/// the polling endpoints call them on every request. A `JoinError` here can
/// only mean the closure panicked — resume the original panic instead of
/// fabricating an empty result. Shared with the AI surface (`explain`),
/// which reads the same checkpoint.
pub(crate) async fn blocking_checkpoint_io<T, F>(f: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(value) => value,
        Err(join_err) => std::panic::resume_unwind(join_err.into_panic()),
    }
}

/// Map a checkpoint-load failure into a structured API error (issue #1520
/// OPT-05). A MISSING checkpoint never reaches here — `load_node_statuses`
/// normalizes "run never started" to an empty status — so anything that does
/// is a real, untrustworthy checkpoint (a FIFO/socket/device, an
/// oversized/corrupt file, or a read error) that must surface as a structured
/// failure rather than a misleading empty 200. Shared with the AI surface
/// (`explain`), which answers the same contract.
pub(crate) fn checkpoint_load_err(e: oxo_flow_core::OxoFlowError) -> (StatusCode, Json<ApiError>) {
    err(
        StatusCode::BAD_REQUEST,
        "INVALID_CHECKPOINT",
        format!("run checkpoint could not be read: {e}"),
    )
}

/// The shared checkpoint→diagnostics read block: node statuses, the bounded
/// `execution.log` tail, and benchmark records for one run workdir.
///
/// `/api/runs/{id}/diagnostics`, the report builder, and the AI explain
/// surface all diagnose the SAME way — this helper is the one read (and the
/// one place that pins [`checkpoint_status::DIAGNOSTICS_LOG_TAIL_BYTES`] and
/// the no-follow read gates) so their verdicts cannot drift. Callers keep
/// their own failure policy: diagnostics/explain surface a typed checkpoint
/// error, the report degrades to empty diagnostics.
pub(crate) struct DiagnosticsInput {
    pub node_items: oxo_flow_core::Result<Vec<NodeStatusItem>>,
    pub log: String,
    pub benchmarks:
        std::collections::BTreeMap<String, oxo_flow_core::executor::checkpoint::BenchmarkRecord>,
}

/// Read [`DiagnosticsInput`] synchronously (the caller decides whether to
/// hop to the blocking pool). `workdir: None` — or the empty string, which
/// no persisted run carries — yields an empty log; it never falls back to
/// the process working directory.
pub(crate) fn read_diagnostics_input(workdir: Option<&str>, run_status: &str) -> DiagnosticsInput {
    let dir = workdir.unwrap_or("");
    // A `Some("")` workdir previously formatted to `/execution.log` (the
    // filesystem root); treat it like no workdir instead.
    let log_workdir = workdir.filter(|wd| !wd.is_empty());
    let node_items = checkpoint_status::load_node_statuses(std::path::Path::new(dir), run_status);
    let log = log_workdir.map_or_else(String::new, |wd| {
        checkpoint_status::read_tail_bounded(
            &std::path::Path::new(wd).join("execution.log"),
            checkpoint_status::DIAGNOSTICS_LOG_TAIL_BYTES,
        )
    });
    let benchmarks = checkpoint_status::load_benchmarks(std::path::Path::new(dir));
    DiagnosticsInput {
        node_items,
        log,
        benchmarks,
    }
}

/// Write `content` to `path` through the workspace's single staged-write
/// discipline (`oxo_flow_core::atomic_file`) instead of a bare
/// `tokio::fs::write` (AGENTS.md "Reuse, never retype"). `write_file_atomic`
/// is sync `std::io`, so it runs on the blocking pool; a create-run that is
/// interrupted mid-write therefore leaves either the old file or the new
/// one, never a truncated source the started CLI would read.
async fn write_run_source_atomic(path: std::path::PathBuf, content: String) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || {
        oxo_flow_core::atomic_file::write_file_atomic(&path, &content)
    })
    .await
    .unwrap_or_else(|join_err| Err(std::io::Error::other(join_err.to_string())))
}

/// Byte-exact sibling of [`write_run_source_atomic`]: copies `source` to
/// `dest` through [`oxo_flow_core::atomic_file::copy_file_atomic`] so a
/// staged workflow's bytes (which need not be valid UTF-8) survive verbatim
/// into the run workdir. Runs on the blocking pool for the same reason.
async fn copy_run_source_atomic(
    source: std::path::PathBuf,
    dest: std::path::PathBuf,
) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || {
        oxo_flow_core::atomic_file::copy_file_atomic(&source, &dest)
    })
    .await
    .unwrap_or_else(|join_err| Err(std::io::Error::other(join_err.to_string())))
}

/// Deterministic fault-injection seam for the pre-spawn staging steps
/// (RB-03 / #1131). An integration test sets
/// `OXO_FLOW_TEST_FAIL_PRE_SPAWN=materialize` (or `inputs`) to force the
/// named step to fail, proving `create_run` answers non-2xx and never
/// spawns the CLI. Mirrors `OXO_FLOW_TEST_SPAWN_FAIL` in `executor.rs`;
/// only an exact match on a known stage injects, so a stray value cannot
/// disable either path in production.
fn pre_spawn_stage_fault(stage: &str) -> bool {
    std::env::var("OXO_FLOW_TEST_FAIL_PRE_SPAWN")
        .ok()
        .as_deref()
        == Some(stage)
}

/// Deterministic fault-injection seam that simulates a concurrent finalize
/// landing in the read-then-write window (RB-07 / #1256). An integration test
/// sets `OXO_FLOW_TEST_FINALIZE_BEFORE_CAS=pause` (or `resume`) so the handler
/// records a terminal `cancelled` on the row right after freezing/unfreezing
/// the process and before the guarded compare-and-set. The real CAS then
/// genuinely loses, proving the rollback (SIGCONT after a refused pause,
/// SIGSTOP after a refused resume) runs and the terminal row is never
/// resurrected. Only an exact match on a known site injects, so a stray value
/// cannot alter production behavior.
fn finalize_before_cas_fault(site: &str) -> bool {
    std::env::var("OXO_FLOW_TEST_FINALIZE_BEFORE_CAS")
        .ok()
        .as_deref()
        == Some(site)
}

/// Deterministic fault-injection seam that widens the read-then-write window so
/// two SAME-TARGET requests (both pause, or both resume) reliably overlap: the
/// integration test sets `OXO_FLOW_TEST_CAS_DELAY_MS=pause` (or `resume`) and
/// the handler sleeps that many milliseconds just before the guarded
/// compare-and-set, after the process group was already signalled. Without it
/// the window is a few microseconds and a same-target loser is rarely reached.
/// Only an exact match on a known site injects, and production leaves the env
/// unset, so behavior is unchanged.
async fn cas_delay_fault(site: &str) {
    if std::env::var("OXO_FLOW_TEST_CAS_DELAY_MS").ok().as_deref() == Some(site) {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
}

/// Make parent directories for `path`, mapping a failure to the caller's
/// structured `RUN_ERROR` with `what` (the workflow-relative file name)
/// in the message. Shared by staging and materialization so both surfaces
/// answer the same structured error.
async fn ensure_run_source_parent(
    path: &std::path::Path,
    what: &str,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    if let Some(parent) = path.parent()
        && let Err(e) = tokio::fs::create_dir_all(parent).await
    {
        tracing::error!("Failed to create directory {:?}: {e}", parent);
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "RUN_ERROR",
            format!("Failed to create directory for '{what}'"),
        ));
    }
    Ok(())
}

/// Fetch a run row and enforce ownership (issue #82 P0-4): admins may
/// address any run, everyone else only their own. Foreign and unknown runs
/// both 404 — the resource set itself is private, so existence must not
/// leak through a 403.
pub(crate) async fn load_owned_run(
    backend: &dyn crate::infra::db::StorageBackend,
    user: &CurrentUser,
    id: &str,
) -> Result<models::RunRow, (StatusCode, Json<ApiError>)> {
    let run = backend
        .get_run(id)
        .await
        .map_err(|e| db_err(format!("DB error fetching run {id}: {e}")))?;

    let run = run.ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            format!("Run {id} not found"),
        )
    })?;

    if !user.is_admin() && run.user_id != user.id {
        return Err(err(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            format!("Run {id} not found"),
        ));
    }
    Ok(run)
}

/// Run-mutating endpoints require at least the `user` role (#519): the
/// viewer role is documented read-only. Personal mode has no roles.
pub(crate) fn require_run_mutator(
    user: &current_user::CurrentUser,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    current_user::require_role_outside_personal(
        user,
        "user",
        "Viewer role is read-only — the user role (or admin) is required to mutate runs",
    )
}

/// Pre-flight quota usage (threads, memory MB) of an already-loaded
/// workflow — the single computation shared by create_run, retry, and
/// resume-checkpoint so every spawn path budgets identically (#519). Memory
/// goes through `effective_memory()` so both the deprecated `memory` field
/// and the modern `[rules.resources] memory` count — collecting only the
/// deprecated field let the preferred syntax bypass the quota entirely
/// (issue #738).
fn quota_usage_for_config(wf: &oxo_flow_core::config::WorkflowConfig) -> (u32, u64) {
    // Saturating: a hostile or generated workflow must not overflow the
    // budget arithmetic (the limit comparison would then wrap).
    let threads = wf.rules.iter().fold(0u32, |acc, r| {
        acc.saturating_add(r.effective_threads().max(1))
    });
    let memory_mb = wf.rules.iter().fold(0u64, |acc, r| {
        let declared = r
            .effective_memory()
            .and_then(oxo_flow_core::scheduler::parse_memory_mb)
            .unwrap_or(0);
        acc.saturating_add(declared)
    });
    (threads.max(1), memory_mb)
}

fn quota_usage_for(toml: &str) -> (u32, u64) {
    oxo_flow_core::config::WorkflowConfig::parse(toml)
        .map(|wf| quota_usage_for_config(&wf))
        .unwrap_or((1, 0))
}

/// Quota usage for an EXISTING run — resolved from the workflow it actually
/// executed (see [`load_run_workflow`]), not the host-only snapshot. A
/// staged-include run used to budget 1 thread / 0 MB here because the
/// snapshot does not parse on its own (issue #1152 review, MEDIUM).
fn quota_usage_for_run(run: &models::RunRow) -> (u32, u64) {
    load_run_workflow(&run.pipeline_snapshot, run.workdir.as_deref())
        .map(|wf| quota_usage_for_config(&wf))
        .unwrap_or_else(|| quota_usage_for(&run.pipeline_snapshot))
}

/// DAG construction with `{config.*}` expansion — the same call every
/// run-path derivation makes (issue #707).
pub(crate) fn dag_for_config(
    wf: &oxo_flow_core::config::WorkflowConfig,
) -> Option<oxo_flow_core::dag::WorkflowDag> {
    oxo_flow_core::dag::WorkflowDag::from_config(wf).ok()
}

/// Path of the resolved workflow snapshot [`materialize_run_sources`]
/// persists beside the staged sources.
pub(crate) fn run_resolved_snapshot_path(workdir: &std::path::Path) -> std::path::PathBuf {
    workdir.join(".oxo-flow").join("resolved-workflow.oxoflow")
}

/// Upper bound on the resolved-workflow snapshot read by [`load_run_workflow`]
/// (issue #1520 OPT-05). Same order as the resolved-workflow preview window
/// ([`MAX_PREVIEW_BYTES`]); a snapshot larger than this is not a real workflow
/// and must not be slurped whole on a polled endpoint. The OPT-06 poll cache
/// applies the SAME bound when keying on the snapshot's stat identity.
pub(crate) const RESOLVED_SNAPSHOT_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Load the workflow a run actually executes.
///
/// The run row's `pipeline_snapshot` keeps the host document exactly as
/// submitted, so for a run created from `include_files` it is not
/// self-contained: a rule may `extends` a base that lives in a staged
/// include, and the included rules are absent from the text. Sources, in
/// order:
///
/// 1. the resolved snapshot persisted in the run workdir at create time
///    (includes merged, `extends` resolved) — a pure string parse, safe for
///    polled endpoints (no module-cache access, no network);
/// 2. the host snapshot when it declares no `[[include]]`s — complete and
///    equally pure;
/// 3. `workflow.oxoflow` in the run workdir through the canonical
///    `from_file` path — legacy runs created before the resolved snapshot
///    existed (their staged includes are on disk beside it). Repo-pinned
///    includes are only re-fetched here, never on the polled fast paths
///    above.
pub(crate) fn load_run_workflow(
    snapshot: &str,
    workdir: Option<&str>,
) -> Option<oxo_flow_core::config::WorkflowConfig> {
    load_run_workflow_sourced(snapshot, workdir).map(|(wf, _)| wf)
}

/// WHICH source satisfied [`load_run_workflow`] — the poll cache
/// (issue #1520 OPT-06) keys its entries on the file identities behind
/// `ResolvedSnapshot`/`WorkdirFile` so a rewrite invalidates immediately.
#[derive(Debug, Clone)]
pub(crate) enum WorkflowSource {
    /// The resolved snapshot persisted in the run workdir.
    ResolvedSnapshot,
    /// The run row's host snapshot (no `[[include]]`s — complete on its
    /// own).
    HostSnapshot,
    /// `workflow.oxoflow` in the run workdir (legacy last resort).
    WorkdirFile,
}

/// [`load_run_workflow`] plus the identity of the source it used. The
/// precedence, the stat-first gates, and the parse-failure fall-throughs
/// live ONLY here; the poll cache consumes the pair without re-implementing
/// any of it.
pub(crate) fn load_run_workflow_sourced(
    snapshot: &str,
    workdir: Option<&str>,
) -> Option<(oxo_flow_core::config::WorkflowConfig, WorkflowSource)> {
    let workdir = workdir.map(std::path::Path::new);
    if let Some(wd) = workdir
        && let Some(content) = load_resolved_snapshot(wd)
        && let Ok(wf) = oxo_flow_core::config::WorkflowConfig::parse(&content)
    {
        return Some((wf, WorkflowSource::ResolvedSnapshot));
    }
    if let Ok(wf) = oxo_flow_core::config::WorkflowConfig::parse(snapshot)
        && wf.includes.is_empty()
    {
        return Some((wf, WorkflowSource::HostSnapshot));
    }
    workdir.and_then(|wd| load_workflow_file(wd).map(|wf| (wf, WorkflowSource::WorkdirFile)))
}

/// Read `<workdir>/workflow.oxoflow` through the same no-follow discipline
/// as the checkpoint chain (issue #1520 fourth delta): `WorkflowConfig::
/// from_file` follows symlinks, and the legacy fallback is reachable when
/// the host snapshot and resolved snapshot are both unusable. Gates the
/// workdir and the leaf, then parses the gated text.
fn load_workflow_file(workdir: &std::path::Path) -> Option<oxo_flow_core::config::WorkflowConfig> {
    if !checkpoint_status::run_dir_is_real(workdir) {
        return None;
    }
    let path = workdir.join("workflow.oxoflow");
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    use std::io::Read as _;
    let mut text = String::new();
    oxo_flow_core::result::open_read_nofollow(&path)
        .ok()?
        .take(16 * 1024 * 1024)
        .read_to_string(&mut text)
        .ok()?;
    oxo_flow_core::config::WorkflowConfig::parse(&text).ok()
}

/// Read the resolved-workflow snapshot only when it is a regular file within
/// [`RESOLVED_SNAPSHOT_MAX_BYTES`] (issue #1520 OPT-05).
///
/// Stat first: a pre-planted FIFO at the snapshot path would block
/// `read_to_string` forever, and an oversized file must not be slurped whole
/// on a polled endpoint. One stat serves both the regular-file predicate
/// (the same `Metadata::is_file` test `oxo_flow_core::result::is_regular_file`
/// applies) and the size check. A non-regular or oversized path yields
/// `None`, letting [`load_run_workflow`] fall through to its documented
/// sources. A file swapped in between the stat and the read is the documented
/// residual of stat-then-open readers in this family.
fn load_resolved_snapshot(workdir: &std::path::Path) -> Option<String> {
    let path = run_resolved_snapshot_path(workdir);
    // symlink_metadata + parent gate + O_NOFOLLOW: the snapshot lives in
    // the tenant-writable workdir tree (issue #1520 third delta).
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > RESOLVED_SNAPSHOT_MAX_BYTES
    {
        return None;
    }
    if !path
        .parent()
        .map(|p| {
            std::fs::symlink_metadata(p)
                .map(|m| m.is_dir() && !m.file_type().is_symlink())
                .unwrap_or(false)
        })
        .unwrap_or(false)
    {
        return None;
    }
    use std::io::Read as _;
    let mut text = String::new();
    oxo_flow_core::result::open_read_nofollow(&path)
        .ok()?
        .take(RESOLVED_SNAPSHOT_MAX_BYTES)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// Light shape gate for `config_overrides` (full semantics live in the
/// CLI's `parse_cli_overrides`): each entry must be a non-empty KEY=VALUE
/// string. Mirrors the CLI's `--arg KEY=VALUE` surface, which the executor
/// appends to the spawned argv in equals form (`--arg=KEY=VALUE`).
fn validate_config_overrides(
    req: &CreateRunRequest,
) -> Result<Vec<String>, (StatusCode, Json<ApiError>)> {
    let overrides = req.config_overrides.clone().unwrap_or_default();
    for kv in &overrides {
        if kv.is_empty() {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "INVALID_CONFIG_OVERRIDE",
                "config_overrides entries must be non-empty KEY=VALUE strings".into(),
            ));
        }
        match kv.split_once('=') {
            Some((k, _)) if !k.trim_start_matches('-').is_empty() => {}
            _ => {
                return Err(err(
                    StatusCode::BAD_REQUEST,
                    "INVALID_CONFIG_OVERRIDE",
                    format!("config_overrides entry '{kv}' must be KEY=VALUE"),
                ));
            }
        }
    }
    Ok(overrides)
}

/// Apply the shape-validated `config_overrides` to a workflow BEFORE the plan
/// and admission graph are derived from it (issue #1277, audit ledger RB-04).
///
/// The CLI's preflight applies overrides BEFORE `validate_workflow_types` and
/// the DAG build (`crates/oxo-flow-cli/src/commands/run/preflight.rs`); the
/// web must feed the canonical checker the SAME resolved workflow, or the
/// same workflow + overrides get evaluated on two different graphs. Parsing
/// and application go through the shared `oxo-flow-core` helpers
/// (`parse_config_override_pairs` / `apply_config_overrides`), so a
/// hyphen-spelled key canonicalizes and a declared key validates exactly as
/// the CLI does — never a retyped copy.
fn apply_web_config_overrides(
    wf: &mut oxo_flow_core::config::WorkflowConfig,
    entries: &[String],
) -> Result<(), (StatusCode, Json<ApiError>)> {
    let declared: std::collections::HashSet<String> = wf.config.keys().cloned().collect();
    let overrides = oxo_flow_core::config::parse_config_override_pairs(entries, &declared);
    oxo_flow_core::config::apply_config_overrides(wf, &overrides)
        .map_err(|e| err(StatusCode::BAD_REQUEST, "RUN_ERROR", e))
}

#[cfg(test)]
mod quota_tests {
    use super::*;

    /// The legacy `workflow.oxoflow` fallback must not follow a symlinked
    /// leaf or workdir (issue #1520 fourth delta).
    #[cfg(unix)]
    #[test]
    fn workflow_fallback_refuses_symlinked_file_and_workdir() {
        let dir = tempfile::tempdir().unwrap();
        let workflow = "[workflow]\nname = \"ok\"\n\n[[rules]]\nname = \"r\"\noutput = [\"o.txt\"]\nshell = \"echo hi\"\n";
        let real_wd = dir.path().join("wd");
        std::fs::create_dir(&real_wd).unwrap();
        std::fs::write(real_wd.join("workflow.oxoflow"), workflow).unwrap();
        assert!(
            load_workflow_file(&real_wd).is_some(),
            "a real workflow file must load"
        );

        let victim = dir.path().join("victim.oxoflow");
        std::fs::write(&victim, workflow.replace("ok", "victim")).unwrap();
        std::os::unix::fs::symlink(&victim, real_wd.join("planted.oxoflow")).unwrap();
        // Point the canonical name at the victim: the reader must refuse.
        std::fs::remove_file(real_wd.join("workflow.oxoflow")).unwrap();
        std::os::unix::fs::symlink(&victim, real_wd.join("workflow.oxoflow")).unwrap();
        assert!(
            load_workflow_file(&real_wd).is_none(),
            "a symlinked workflow file must be refused"
        );

        let linked_wd = dir.path().join("wd-link");
        std::os::unix::fs::symlink(&real_wd, &linked_wd).unwrap();
        assert!(
            load_workflow_file(&linked_wd).is_none(),
            "a symlinked workdir must be refused"
        );
    }

    #[test]
    fn quota_counts_resources_memory_not_just_deprecated_field() {
        // #738: the modern [rules.resources] memory declaration must count
        // toward the quota — collecting only the deprecated `memory` field
        // let the preferred syntax bypass the cap entirely.
        let toml = "\
[workflow]
name = \"quota\"
version = \"1.0.0\"
description = \"quota fixture\"
author = \"tests\"

[[rules]]
name = \"modern\"
output = [\"out.txt\"]
shell = \"echo hi\"

[rules.resources]
memory = \"64G\"

[[rules]]
name = \"legacy\"
output = [\"out2.txt\"]
shell = \"echo hi\"
memory = \"1G\"
";
        let (threads, memory_mb) = quota_usage_for(toml);
        assert_eq!(memory_mb, 64 * 1024 + 1024, "resources.memory must count");
        assert_eq!(threads, 2);
    }

    #[test]
    fn quota_memory_field_precedence_matches_effective_memory() {
        // When both fields are set, the deprecated `memory` wins — the same
        // precedence `effective_memory()` (and the run estimator) applies,
        // so the collectors cannot disagree on field selection.
        let toml = "\
[workflow]
name = \"quota\"
version = \"1.0.0\"
description = \"quota fixture\"
author = \"tests\"

[[rules]]
name = \"both\"
output = [\"a.txt\"]
shell = \"echo a\"
memory = \"1G\"

[rules.resources]
memory = \"64G\"
";
        let (_threads, memory_mb) = quota_usage_for(toml);
        assert_eq!(memory_mb, 1024, "deprecated field takes precedence");

        let toml_resources_only = "\
[workflow]
name = \"quota\"
version = \"1.0.0\"
description = \"quota fixture\"
author = \"tests\"

[[rules]]
name = \"modern\"
output = [\"a.txt\"]
shell = \"echo a\"

[rules.resources]
memory = \"64G\"
";
        let (_threads, memory_mb) = quota_usage_for(toml_resources_only);
        assert_eq!(memory_mb, 64 * 1024, "resources-only rules must count");
    }

    /// RB-09 (#1133): included modules can declare their own resources, so
    /// the quota charge and the OS memory ceiling must be derived from the
    /// RESOLVED workflow. Budgeting the host TOML alone under-counts (and,
    /// with enforcement, would install a ceiling below the included rules'
    /// declaration).
    #[test]
    fn resolved_quota_counts_include_declared_resources() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("module.oxoflow"),
            "\
[workflow]
name = \"quota-module\"
version = \"1.0.0\"
description = \"include module\"
author = \"tests\"

[[rules]]
name = \"module_rule\"
output = [\"m.txt\"]
shell = \"echo m\"

[rules.resources]
memory = \"2G\"
threads = 3
",
        )
        .expect("write module");
        let host = "\
[workflow]
name = \"quota-include\"
version = \"1.0.0\"
description = \"include fixture\"
author = \"tests\"

[[include]]
path = \"module.oxoflow\"

[[rules]]
name = \"host_rule\"
output = [\"h.txt\"]
shell = \"echo h\"

[rules.resources]
memory = \"1G\"
threads = 2
";
        let host_path = dir.path().join("workflow.oxoflow");
        std::fs::write(&host_path, host).expect("write host");

        // The host-only parse is what the pre-#1133 budget used; it misses
        // the module's 2 GB / 3 threads entirely.
        assert_eq!(quota_usage_for(host), (2, 1024));

        let resolved =
            oxo_flow_core::config::WorkflowConfig::from_file(&host_path).expect("includes resolve");
        assert_eq!(
            quota_usage_for_config(&resolved),
            (5, 3 * 1024),
            "included rules' declared resources must count"
        );
    }
}

/// Structured 429 for a run-creation budget breach (issue #213).
///
/// An `ApiResult` error tuple cannot carry headers, so the 429 carries the
/// countdown in `message` and deliberately no `Retry-After` header — the
/// documented contract in `docs/guide/src/reference/web-api.md`, pinned at
/// the router level by `tests/run_limiter_composition.rs` (WEB-18).
fn rate_limited_error(wait_secs: u64, limit: u32) -> (StatusCode, Json<ApiError>) {
    (
        StatusCode::TOO_MANY_REQUESTS,
        Json(ApiError {
            code: "RUN_RATE_LIMITED".into(),
            message: format!("Too many runs created recently; retry in {wait_secs}s."),
            detail: Some(format!(
                "Allowance: {limit} runs per minute (override with OXO_FLOW_RUNS_RATE_LIMIT)."
            )),
            suggestion: Some(
                "Wait for the window to reset, or batch work via `oxo-flow batch` \
                 instead of many small runs."
                    .into(),
            ),
        }),
    )
}

/// Apply the #213 per-minute run-creation limiter to a spawn path
/// (create_run, retry, resume-checkpoint — all of them spawn a real run, so
/// all of them must respect the same budgets, #519).
///
/// The limiter instance arrives as a request extension installed by
/// `server::build_router`. A missing instance is a layer-order wiring bug,
/// not a license to skip the budget: fail loud and closed, the same
/// contract as the request-rate middleware (issue #79 P1-04).
///
/// This is deliberately the ONLY budget check that runs before request
/// validation: it is cheap (in-process) and stateless, so burning allowance
/// on a request that later fails validation matches the documented
/// contract. The quota check cannot be split like that — it mutates durable
/// state — so it goes through [`admit_spawn_budget`] immediately before the
/// run row is claimed.
fn check_run_rate_limit(
    limiter: Option<&RunRateLimiter>,
    user_id: &str,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    let Some(limiter) = limiter else {
        tracing::error!(
            "RunRateLimiter missing from request extensions — server::build_router \
             must install the run-limiter extension"
        );
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "INTERNAL_ERROR",
            "Server misconfiguration: run rate limiter unavailable".into(),
        ));
    };
    if let Err(wait_secs) = limiter.check(user_id) {
        return Err(rate_limited_error(wait_secs, limiter.limit()));
    }
    Ok(())
}

/// Atomically admit a spawn against the durable quota (RB-09 / #1133): the
/// limits check and the run's resource reservation are ONE storage
/// operation, so two concurrent requests can never both pass a limit of
/// one. On success the run id owns a reservation that every terminal path
/// releases (idempotently) through `quota::release_and_complete`.
///
/// Callers must release with [`release_spawn_budget`] on any error path
/// after a successful admission but before the run reaches execution.
async fn admit_spawn_budget(
    backend: &dyn crate::infra::db::StorageBackend,
    run_id: &str,
    user_id: &str,
    usage: (u32, u64),
) -> Result<(), (StatusCode, Json<ApiError>)> {
    let admission = crate::infra::quota::admit(Some(backend), run_id, user_id, usage.0, usage.1)
        .await
        .map_err(|e| {
            tracing::error!("Quota admission failed for user {user_id}: {e}");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Server resource quota store unavailable".into(),
            )
        })?;
    if !admission.allowed {
        return Err(err(
            StatusCode::TOO_MANY_REQUESTS,
            "QUOTA_EXCEEDED",
            format!(
                "Quota exceeded: {} — see /api/quota for limits",
                admission.violations.join("; ")
            ),
        ));
    }
    Ok(())
}

/// Give back an admission that will not spawn (a later 4xx/5xx path).
async fn release_spawn_budget(backend: &dyn crate::infra::db::StorageBackend, run_id: &str) {
    if let Err(e) = crate::infra::quota::release(Some(backend), run_id).await {
        tracing::warn!("Failed to release quota reservation for run {run_id}: {e}");
    }
}

/// Override the process-global run-creation budget without mutating the
/// process environment (debug builds only).
///
/// Integration suites that create many runs in one process share one
/// process-wide sliding window; they use this to keep unrelated contract
/// coverage from tripping it. The limiter's real router composition —
/// enabled budget, identity keying, window refill — is pinned at the router
/// level by `tests/run_limiter_composition.rs`, which installs a
/// test-scoped limiter instance instead of using this override. Release
/// builds omit both the function and its override state.
#[doc(hidden)]
#[cfg(debug_assertions)]
pub fn set_run_rate_limit_for_tests(limit: u32) {
    super::run_limit::set_limit_for_tests(limit);
}

/// Atomically admit a queued run row (audit RB-02).
///
/// A saved-pipeline run is serialized on its `pipeline_id`: one live run per
/// saved pipeline, so the pipeline's history is a linear sequence. Ad-hoc
/// runs (and retry/resume of ad-hoc runs) are serialized on their workdir —
/// the CLI's checkpoint lives there, and two CLIs on one checkpoint corrupt
/// it. The helper is shared by create, retry, and resume so all three paths
/// declare the SAME admission policy instead of each hand-rolling one.
///
/// A rejected claim is reported as `Ok(false)` (zero affected rows), the sole
/// input the retry/resume arms map to `409 RUN_NOT_TERMINAL`. Exposed
/// `#[doc(hidden)] pub` so the backend-parity harness
/// (`tests/admission_backend_parity.rs`) can drive the SAME helper against
/// both backends and assert identical verdicts.
#[doc(hidden)]
pub async fn claim_run_row(
    backend: &dyn crate::infra::db::StorageBackend,
    run: &models::RunRow,
) -> Result<bool, String> {
    if run.pipeline_id.is_some() {
        backend.create_run_if_pipeline_idle(run).await
    } else {
        backend.create_run_if_workdir_idle(run).await
    }
}

/// Remove a run directory created for a row that admission then rejected.
/// The directory name is the run's freshly generated id, so nothing else can
/// own it; failures are log-only (a stray empty directory is harmless).
/// Reused by [`compensate_failed_run`] for the same reason.
async fn discard_run_dir(run_dir: &std::path::Path) {
    if let Err(e) = tokio::fs::remove_dir_all(run_dir).await {
        tracing::warn!("Could not remove rejected run directory {:?}: {e}", run_dir);
    }
}

/// Undo a create-run whose pre-spawn work failed after the row was inserted
/// (RB-03 / #1131). Materializing sources onto a mounted filesystem that
/// rejects writes, or mirroring uploads that have vanished, leaves a run
/// that can never start: releasing the admission reservation, deleting the
/// row, and removing the workdir keeps a failure from surviving as a ghost
/// `queued` row the list/cancel endpoints see but nothing spawns. Each step
/// is best-effort and log-only — this runs on an error path, where throwing
/// a fresh failure would mask the original structured error the caller is
/// about to return.
async fn compensate_failed_run(
    backend: &dyn crate::infra::db::StorageBackend,
    run_id: &str,
    run_dir: &std::path::Path,
) {
    if let Err(e) = crate::infra::quota::release(Some(backend), run_id).await {
        tracing::error!("Could not release admission reservation for failed run {run_id}: {e}");
    }
    if let Err(e) = backend.delete_run(run_id).await {
        tracing::error!("Could not delete failed-admission run {run_id}: {e}");
    }
    discard_run_dir(run_dir).await;
}

/// Stage run sources (workflow TOML + `[[include]]` files) into a
/// per-request temp directory. This runs BEFORE the runs row is inserted
/// and before the workdir claim is attempted: include-staging failures
/// answer 500 here without ever leaving a ghost `queued` row behind
/// (PR #930 NIT-3), and a request that loses the claim race has touched
/// nothing the winner (or the active run) depends on.
///
/// The workflow write is fatal too (RB-03 / #1131): a short source tree is
/// unrunnable, and the old log-only write let create-run answer 2xx while
/// the workdir lacked `workflow.oxoflow`. Both writes go through the shared
/// atomic primitive, so no half-written file is ever observed.
async fn stage_run_sources(
    staging_dir: &std::path::Path,
    toml: &str,
    include_paths: &[(String, String)],
) -> Result<std::path::PathBuf, (StatusCode, Json<ApiError>)> {
    // The workflow write is fatal (RB-03 / #1131): a staging failure that
    // leaves the source tree short of `workflow.oxoflow` is unrunnable, so
    // it answers non-2xx before any row exists rather than letting the run
    // reach the executor with a missing workflow. Writes go through the
    // shared atomic primitive so a half-written file is never observed.
    let workflow_path = staging_dir.join("workflow.oxoflow");
    if let Err(e) = write_run_source_atomic(workflow_path.clone(), toml.to_string()).await {
        tracing::error!("Failed to write workflow to {:?}: {e}", workflow_path);
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "RUN_ERROR",
            "Failed to stage workflow source".to_string(),
        ));
    }
    for (rel, content) in include_paths {
        let dest = staging_dir.join(rel);
        ensure_run_source_parent(&dest, rel).await?;
        if let Err(e) = write_run_source_atomic(dest.clone(), content.clone()).await {
            tracing::error!("Failed to write include {rel} to {:?}: {e}", dest);
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "RUN_ERROR",
                format!("Failed to stage include file '{rel}'"),
            ));
        }
    }
    Ok(workflow_path)
}

/// Copy the staged sources into the run's own workdir after the admission
/// claim is won. The ordering is deliberate (claim-then-stage): the
/// artifact tree must not exist before the row that names it, and a 409
/// loser must leave no trace (it also removes its own run dir). RB-03
/// (#1131): a failure here is FATAL — the caller compensates by deleting the
/// just-inserted row, releasing its quota reservation, and removing the
/// workdir, so a run whose sources could not be materialized cannot survive
/// as a ghost `queued` row whose CLI spawn never happens. Copies (not
/// renames) because the per-request temp dir may live on a different
/// filesystem than the workspace. Every write goes through the shared
/// atomic primitive (no half-written source is ever observed).
async fn materialize_run_sources(
    run_dir: &std::path::Path,
    workflow_path: &std::path::Path,
    include_paths: &[(String, String)],
    resolved_snapshot: Option<&str>,
) -> Result<(), (StatusCode, Json<ApiError>)> {
    if pre_spawn_stage_fault("materialize") {
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "RUN_ERROR",
            "Failed to materialize workflow source".to_string(),
        ));
    }
    let dest_workflow = run_dir.join("workflow.oxoflow");
    if let Err(e) = copy_run_source_atomic(workflow_path.to_path_buf(), dest_workflow.clone()).await
    {
        tracing::error!("Failed to write workflow to {:?}: {e}", dest_workflow);
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "RUN_ERROR",
            "Failed to materialize workflow source".to_string(),
        ));
    }
    tracing::info!("Saved workflow to {:?}", dest_workflow);
    for (rel, content) in include_paths {
        let dest = run_dir.join(rel);
        ensure_run_source_parent(&dest, rel).await?;
        if let Err(e) = write_run_source_atomic(dest.clone(), content.clone()).await {
            tracing::error!("Failed to write include {rel} to {:?}: {e}", dest);
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "RUN_ERROR",
                format!("Failed to materialize include file '{rel}'"),
            ));
        }
    }
    // Persist the effective workflow (includes merged, extends resolved)
    // beside the staged sources. Run-lifecycle endpoints (retry, resume,
    // DAG/status, protected-drift) reload it instead of the host-only
    // snapshot, which is not self-contained for staged-include runs (issue
    // #1152 review, MEDIUM). Fatal like the rest of materialization (RB-03 /
    // #1131): a run that cannot persist its resolved snapshot would start
    // with only the host-only view, so the caller compensates instead of
    // proceeding on a short source tree.
    if let Some(snapshot) = resolved_snapshot {
        let dest = run_resolved_snapshot_path(run_dir);
        let Some(parent) = dest.parent() else {
            tracing::error!("resolved snapshot path {:?} has no parent", dest);
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "RUN_ERROR",
                "Failed to materialize resolved workflow snapshot".to_string(),
            ));
        };
        if let Err(e) = tokio::fs::create_dir_all(parent).await {
            tracing::error!(
                "Failed to create resolved-snapshot directory {:?}: {e}",
                parent
            );
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "RUN_ERROR",
                "Failed to materialize resolved workflow snapshot".to_string(),
            ));
        }
        if let Err(e) = write_run_source_atomic(dest.clone(), snapshot.to_string()).await {
            tracing::error!("Failed to write resolved snapshot to {:?}: {e}", dest);
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "RUN_ERROR",
                "Failed to materialize resolved workflow snapshot".to_string(),
            ));
        }
    }
    if !include_paths.is_empty() {
        tracing::info!(
            "Staged {} into {:?}",
            oxo_flow_core::plural(include_paths.len(), "include file", "include files"),
            run_dir
        );
    }
    Ok(())
}

#[utoipa::path(
    post,
    path = "/api/runs",
    tag = "runs",
    request_body = CreateRunRequest,
    responses(
        (status = 200, description = "Success", body = CreateRunResponse),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs
pub async fn create_run(
    authenticated: Option<Extension<CurrentUser>>,
    limiter: Option<Extension<Arc<RunRateLimiter>>>,
    ApiJson(body): ApiJson<serde_json::Value>,
) -> ApiResult<CreateRunResponse> {
    // Parse through the typed contract (issue #324 F-4) so the type is the
    // single source of truth — but keep the stable MISSING error for a
    // missing `toml_content` instead of a bare serde message.
    //
    // Classification uses the serde error's field path, not message text:
    // `missing_field` errors carry the field name structurally, so a serde
    // wording change across versions cannot silently degrade the stable
    // MISSING code to INVALID_BODY (issue #335 finding 2).
    let req: CreateRunRequest = serde_json::from_value(body).map_err(|e| {
        // `missing field` is a Category::Data error whose Display embeds the
        // field path (`missing field \`toml_content\``); requiring Data rules
        // out Io/Eof/Syntax mismatches and the backtick-quoted path rules out
        // a coincidental mention in an unrelated message.
        let missing_toml = e.classify() == serde_json::error::Category::Data
            && e.to_string().contains("missing field `toml_content`");
        if missing_toml {
            err(
                StatusCode::BAD_REQUEST,
                "MISSING",
                "toml_content required".into(),
            )
        } else {
            err(
                StatusCode::BAD_REQUEST,
                "INVALID_BODY",
                format!("invalid create-run body: {e}"),
            )
        }
    })?;
    let user = current_user::resolve(authenticated.as_ref());
    require_run_mutator(&user)?;
    let toml = req.toml_content.as_str();
    // Issue #213: dedicated budget for expensive run creation — separate
    // from the global per-minute request limiter so health checks / reads
    // cannot crowd it out (and vice versa). Checked through the same
    // `check_run_rate_limit` the retry/resume paths use: a hand-rolled copy
    // here keyed every personal-mode call into an "anonymous" bucket while
    // retry/resume keyed the user id, so the per-minute limits stacked.
    // The quota admission (durable, mutating) runs later — see
    // `admit_spawn_budget` right before the run-row claim.
    // Quota is derived later from the single canonical effective config,
    // after includes and overrides have been resolved.
    check_run_rate_limit(limiter.as_ref().map(|Extension(l)| &**l), &user.id)?;
    let max_jobs = req.max_jobs.unwrap_or(4);
    let config = RunConfig {
        max_jobs: Some(max_jobs),
        dry_run: req.dry_run,
        keep_going: req.keep_going,
    };

    // Optional remote execution: a configured SSH cluster connection makes
    // the run execute on that host (staged over tar-over-ssh, results
    // pulled back — domains/clusters/remote.rs).
    let cluster_id: Option<String> = req
        .cluster_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(String::from);

    // Optional saved-pipeline linkage (issue #69): `pipeline_id` associates
    // the run with a saved pipeline for permissions, listing, and admission
    // ordering. It is NOT a workdir (issue #1130 / audit RB-02): each run
    // still executes in its own `runs/<run_id>/` directory.
    let pipeline_id: Option<String> = req
        .pipeline_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(String::from);
    // Boundary validation: pipeline_id becomes a path component and must be a
    // well-formed UUID (the save_pipeline id format).
    if let Some(pid) = pipeline_id.as_ref()
        && uuid::Uuid::parse_str(pid).is_err()
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_PIPELINE_ID",
            format!("pipeline_id must be a UUID, got: {pid}"),
        ));
    }

    // Read permission, not just existence (#519): executing a private
    // pipeline by id exposes its name/DAG/products through the run's own
    // status endpoints. Foreign and unknown ids both answer
    // PIPELINE_NOT_FOUND (no oracle). Checked here — before any IO — because
    // source staging and the resolved load path below can touch the module
    // cache (repo-pinned [[include]]s clone on load), so an unreadable id
    // must be rejected first.
    if let Some(pid) = pipeline_id.as_ref()
        && let Some(backend) = crate::infra::db::global_backend()
    {
        // Shared read loader: foreign and missing both answer the
        // documented PIPELINE_NOT_FOUND (web-api.md, Create Run).
        load_readable_pipeline(backend.as_ref(), &user, pid, "PIPELINE_NOT_FOUND").await?;
    }

    // Quota enforcement (issue #82 P1-9) is the atomic admission right
    // before the workdir claim below (RB-09 / #1133); its charge is derived
    // from the resolved config (see below).

    // Validate BEFORE anything is persisted: `validate_config_overrides`
    // and the two pure include-key gates below answer 400s, and a 400 must
    // never leave a ghost `queued` runs row behind (PR #930 NIT-3). IO
    // staging (mkdir/write) runs into a per-request temp directory, also
    // before the row exists — the shared workdir is only touched after the
    // workdir claim below is won.
    let validated_overrides = validate_config_overrides(&req)?;
    let mut include_paths = Vec::new();
    let mut canonical_keys = std::collections::BTreeSet::new();
    for (raw, content) in req.include_files.iter().flat_map(|files| files.iter()) {
        let rel = crate::workspace::canonicalize_relative_path(raw).map_err(|reason| {
            err(
                StatusCode::BAD_REQUEST,
                "INVALID_INCLUDE_PATH",
                format!("include_files key '{raw}' is not a valid relative path: {reason}"),
            )
        })?;
        if rel.eq_ignore_ascii_case("workflow.oxoflow") {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "INVALID_INCLUDE_PATH",
                format!(
                    "include_files key '{raw}' resolves to 'workflow.oxoflow' and would overwrite the main workflow"
                ),
            ));
        }
        if !canonical_keys.insert(rel.to_ascii_lowercase()) {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "INVALID_INCLUDE_PATH",
                format!(
                    "include_files contains multiple keys that resolve to the same path or case-insensitive path alias '{rel}'"
                ),
            ));
        }
        include_paths.push((rel, content.clone()));
    }

    // Stage the sources BEFORE the plan is derived: `include_files` land
    // beside `workflow.oxoflow` in a per-request temp dir, so only the
    // canonical `from_file` load path can see the rules they contribute.
    // Deriving the plan from the host string used to report fewer rules than
    // the spawned CLI executes, and rejected a valid `extends` chain that
    // reached an included base rule outright (issue #1152, ledger WF-01).
    //
    // The sources are NOT written into the run workdir here: a saved
    // pipeline reuses its persistent workdir, so a request that loses the
    // concurrent-run race below (409 RUN_NOT_TERMINAL) must not have
    // already clobbered the winner's on-disk files. Stage into a temp dir
    // instead; the claim's Ok(true) arm copies them into the workdir
    // (claim-then-stage).
    let staging = tempfile::tempdir().map_err(|e| {
        tracing::error!("Failed to create staging directory: {e}");
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "RUN_ERROR",
            "Failed to create staging directory".to_string(),
        )
    })?;
    let workflow_path = stage_run_sources(staging.path(), toml, &include_paths).await?;

    // One canonical effective config for every create-run derivation. Always
    // resolve from the staged file: even a workflow with no uploaded
    // include_files can have a local/repo [[include]] providing a rule named
    // by `extends`. Parsing the host TOML first would reject that valid graph
    // before `from_file` can merge its source. Apply overrides once afterward;
    // plan, quota, admission/DAG, snapshot, and spawned argv share this value.
    let needs_staged_includes = !include_paths.is_empty();
    let path = workflow_path.clone();
    let mut effective_config = tokio::task::spawn_blocking(move || {
        oxo_flow_core::config::WorkflowConfig::from_file(&path)
    })
    .await
    .map_err(|e| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "RUN_ERROR",
            format!("workflow load task failed: {e}"),
        )
    })?
    .map_err(|e| {
        err(
            StatusCode::BAD_REQUEST,
            "RUN_ERROR",
            format!("resolved workflow parse failed: {e}"),
        )
    })?;
    apply_web_config_overrides(&mut effective_config, &validated_overrides)?;

    let resp = service::create_run_from_config(&effective_config, &config).map_err(|e| {
        match (needs_staged_includes, e) {
            (true, service::CreateRunError::TypeContract(message)) => {
                err(StatusCode::BAD_REQUEST, "TYPE_CONTRACT_VIOLATION", message)
            }
            (_, service::CreateRunError::TypeContract(message))
            | (_, service::CreateRunError::Other(message)) => {
                err(StatusCode::BAD_REQUEST, "RUN_ERROR", message)
            }
        }
    })?;

    // Serialize the override-applied effective workflow (includes merged,
    // extends resolved) for retry, resume, DAG/status, and protected-drift.
    // Keep staged sources as the materialization fallback, not as a second
    // config derivation path.
    let resolved_snapshot = match service::resolved_snapshot_toml(&effective_config) {
        Ok(text) => Some(text),
        Err(e) => {
            tracing::warn!("could not serialize the resolved workflow snapshot: {e}");
            None
        }
    };

    // Persist run to database. Ad-hoc runs (no pipeline_id) keep a NULL
    // pipeline_id (the column is an FK only when a pipeline exists).
    if let Some(backend) = crate::infra::db::global_backend() {
        // The canonical effective config carries the include-merged name and
        // already-applied override values.
        let workflow_name = effective_config.workflow.name.clone();

        // Read permission was checked before any IO above (pre-IO hoist) —
        // re-checking here would retype the same gate with no new information
        // between the two points (review of #1216: dead code, never retype).

        // Config-override passthrough: shape-validated above, before the
        // row was persisted (PR #930 NIT-3); full semantics stay inside
        // the CLI, which warns on unknown keys and hard-fails on invalid
        // values for declared keys.

        // The effective config is already resolved and override-applied once;
        // derive quota and all admission checks from it without re-parsing or
        // re-applying overrides.
        let quota_usage = quota_usage_for_config(&effective_config);

        let e005 = oxo_flow_core::format::undefined_config_findings(&effective_config);
        if !e005.is_empty() {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "RUN_ERROR",
                format!(
                    "workflow references undefined config variables — fix before running:\n  {}",
                    e005.join("\n  ")
                ),
            ));
        }

        // E024 parity with the CLI plan-time gate (issue #1463 F1): an
        // engine-reserved placeholder that can never be bound on its
        // surface fails the spawned run anyway; reject it at admission with
        // the same words. The `strict_placeholders` escape hatch is honored
        // exactly as the CLI honors it, except for bare reserved tokens in
        // output paths (the output-path gate is unconditional).
        let gate_on = oxo_flow_core::config::resolve_placeholder_gate(
            effective_config
                .engine
                .as_ref()
                .and_then(|engine| engine.strict_placeholders),
        );
        let reserved = oxo_flow_core::format::reserved_placeholder_findings(&effective_config);
        let unconditional =
            oxo_flow_core::format::unconditional_reserved_placeholder_findings(&effective_config);
        if !unconditional.is_empty() {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "RUN_ERROR",
                format!(
                    "workflow references engine-reserved placeholders that can never be \
                     executed — output paths are never placeholder-rendered, so the \
                     strict_placeholders escape hatch cannot make this run succeed; fix \
                     before running:\n  {}",
                    unconditional.join("\n  ")
                ),
            ));
        }
        if gate_on && !reserved.is_empty() {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "RUN_ERROR",
                format!(
                    "workflow references engine-reserved placeholders with no binding — fix \
                     before running (or set [engine] strict_placeholders = false to execute \
                     with the literal tokens):\n  {}",
                    reserved.join("\n  ")
                ),
            ));
        }

        let resolved_dag = oxo_flow_core::dag::WorkflowDag::from_config(&effective_config)
            .map_err(|e| {
                err(
                    StatusCode::BAD_REQUEST,
                    "RUN_ERROR",
                    format!("resolved workflow DAG failed: {e}"),
                )
            })?;
        if let Err(type_errors) =
            oxo_flow_core::types::validate_workflow_types(&effective_config, &resolved_dag)
        {
            // Shared core formatter (issue #1352 F1): the marker phrase is
            // ONE constant owned by the gate, never retyped — the CLI repair
            // loop greps the exact phrase.
            return Err(err(
                StatusCode::BAD_REQUEST,
                if needs_staged_includes {
                    "TYPE_CONTRACT_VIOLATION"
                } else {
                    "RUN_ERROR"
                },
                oxo_flow_core::types::type_admission_error_message(&type_errors),
            ));
        }

        // Metadata-contract admission parity (issue #1368, #1520 OPT-08): the
        // SAME core evaluator the CLI `validate` / `dry-run` / `run` preflight
        // uses, on the SAME resolved, override-applied config, as-authored
        // (admission has no `--samples` filter — exactly the point the CLI
        // preflight documents). Error findings refuse the run BEFORE any row,
        // quota reservation, or workdir exists — the fail-before-row principle
        // the E005/E024/BioType gates already follow — instead of consuming
        // quota and spawning a CLI that fails at its own gate. Warnings are
        // logged and the run proceeds, like the CLI. There is no separate
        // "metadata file unresolvable at admission" skip branch: an unstaged
        // or unreadable `metadata_file` never reaches this gate, because the
        // `from_file` load above already fails closed with
        // `400 RUN_ERROR` naming the file — the table this function judges is
        // always the complete one.
        let metadata = service::metadata_admission_verdict(&effective_config);
        if !metadata.findings.is_empty() {
            tracing::warn!(
                "metadata contract findings at admission for run {}: {} — {}",
                resp.run_id,
                oxo_flow_core::plural(metadata.findings.len(), "finding", "findings"),
                service::metadata_findings_detail(&metadata.findings)
            );
        }
        if metadata.has_errors() {
            let (message, detail, suggestion) = service::metadata_refusal_payload(
                &metadata,
                effective_config.workflow.metadata_schema.is_some(),
            );
            return Err((
                StatusCode::BAD_REQUEST,
                Json(ApiError {
                    code: "RUN_ERROR".into(),
                    message,
                    detail: Some(detail),
                    suggestion: Some(suggestion),
                }),
            ));
        }

        // Allocate the run's workdir only AFTER every 400-producing gate
        // (parse, include resolution, DAG, BioType admission, metadata
        // contract) has passed: a validation-rejected request must leave
        // neither a run row nor an orphan `runs/<uuid>/` directory (review
        // finding F2 on #1130).
        //
        // Every create-run — ad-hoc or from a saved pipeline — executes in
        // its own `runs/<run_id>/` directory (audit RB-02). A saved-pipeline
        // run used to share `pipelines/<pipeline_id>/`, so a later run
        // overwrote the earlier run's workflow, checkpoint, logs, and
        // outputs in place. The row's `pipeline_snapshot` plus this
        // directory keep the run's exact inputs and artifacts immutable;
        // `pipeline_id` is an association (listing, permission, admission),
        // never a workdir.
        let run_dir = crate::workspace::setup_run_directory(&user.id, &resp.run_id)
            .map_err(|e| err(StatusCode::BAD_REQUEST, "RUN_ERROR", e.to_string()))?;

        let run = models::RunRow {
            id: resp.run_id.clone(),
            user_id: user.id.clone(),
            pipeline_id: pipeline_id.clone(),
            // RB-02: the row keeps the EXACT submitted host document so run
            // identity, retry replay and config-override replay stay
            // byte-stable. The override-applied effective workflow is
            // materialized beside the staged sources instead
            // (`.oxo-flow/resolved-workflow.oxoflow`, via `resolved_snapshot`
            // below) and is what DAG/status/protected-drift load.
            pipeline_snapshot: toml.to_string(),
            status: "queued".to_string(),
            phase: "parsing".to_string(),
            dry_run: config.dry_run.unwrap_or(false),
            pid: None,
            workdir: Some(run_dir.to_string_lossy().to_string()),
            // Order-preserving JSON array (serde_json Vec serialization)
            // so retry can replay the exact argv the client sent.
            config_overrides: Some(serde_json::to_string(&validated_overrides).unwrap_or_default()),
            artifacts_incomplete: None,
            cluster_id: cluster_id.clone(),
            started_at: None,
            finished_at: None,
            created_at: now_iso(),
            workflow_name: Some(workflow_name),
        };
        // RB-09 (#1133): the quota check and the reservation are ONE atomic
        // storage operation, placed after every validation so a 4xx never
        // has to undo an admission, and before the workdir claim so the
        // admitted run id is known. A rejected request answers 429 here —
        // and compensates the already-allocated workdir, so a quota-rejected
        // create does not accumulate an empty `runs/<uuid>/` tree (review on
        // RB-02 F2: the 400 gates were covered; this path was not).
        if let Err(resp) =
            admit_spawn_budget(backend.as_ref(), &resp.run_id, &user.id, quota_usage).await
        {
            discard_run_dir(&run_dir).await;
            return Err(resp);
        }

        // Admission is one atomic guarded insert: a saved pipeline admits
        // one live run at a time (keyed on pipeline_id — two concurrent
        // "run again" clicks would otherwise produce two `queued` rows and
        // two CLIs on one checkpoint), while ad-hoc runs are isolated by
        // their unique workdir. A loser answers 409 without ever touching
        // an admitted run's files — the sources still wait in the
        // per-request temp dir above. An insert failure also stops the
        // spawn here; swallowing it (the old behavior) launched a ghost run
        // the list endpoints could never see or cancel.
        let claim = claim_run_row(backend.as_ref(), &run).await;
        match claim {
            Ok(true) => {}
            Ok(false) => {
                // The run never starts; give the reservation back now.
                release_spawn_budget(backend.as_ref(), &run.id).await;
                discard_run_dir(&run_dir).await;
                let scope = if run.pipeline_id.is_some() {
                    "another run of this saved pipeline is already active"
                } else {
                    "another run is already active in this workdir"
                };
                return Err(err(
                    StatusCode::CONFLICT,
                    "RUN_NOT_TERMINAL",
                    format!(
                        "{scope} — wait for it to finish (or cancel it) before starting \
                         run {}",
                        run.id
                    ),
                ));
            }
            Err(e) => {
                discard_run_dir(&run_dir).await;
                release_spawn_budget(backend.as_ref(), &run.id).await;
                return Err(db_err(format!("DB error inserting run {}: {e}", run.id)));
            }
        }

        // The row is durably queued. Register its lease heartbeat NOW —
        // before materialization and input staging, both of which can take
        // longer than the lease TTL on a large uploads volume — and carry
        // the guard through to the spawn task (issue #1402 review, HIGH).
        // Every compensation path below returns, dropping the guard.
        let run_monitor = crate::infra::run_lease::RunMonitorGuard::new(run.id.clone());

        // RB-03 (#1131): the sources are materialized only after the claim
        // inserts the row. If that fails the run is unrunnable —
        // compensate (release the reservation, delete the row, remove the
        // workdir) and answer the structured error here, rather than
        // leaving a ghost `queued` row whose CLI spawn never happens.
        if let Err(resp) = materialize_run_sources(
            &run_dir,
            &workflow_path,
            &include_paths,
            resolved_snapshot.as_deref(),
        )
        .await
        {
            compensate_failed_run(backend.as_ref(), &run.id, &run_dir).await;
            return Err(resp);
        }

        // Test seam (issue #1402 review): block the pre-spawn staging window
        // so an integration test can prove the claim-time lease heartbeat
        // covers it. Inert unless the variable is set.
        if let Some(wait_file) = std::env::var_os("OXO_FLOW_TEST_STAGE_WAIT_FILE") {
            let wait_file = std::path::PathBuf::from(wait_file);
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(120);
            while !wait_file.exists() && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }

        // Stage the acting user's uploaded inputs into the run workspace
        // (issue #276 L1): `POST /api/files` writes to
        // `workspace/users/<u>/inputs/`, but the CLI executes in
        // `runs/<id>/` and could never
        // see them — every `metadata_file`/data-referencing workflow failed
        // pre-execution for web-only users. Mirroring the whole tree keeps
        // declared relative paths (`data/meta.tsv`) intact. RB-03 (#1131):
        // a staging failure is now FATAL (it used to fail open and let the
        // run start with missing uploads); the error path below
        // compensates and answers non-2xx.
        // The whole-tree mirror can walk a large uploads volume; keep the
        // blocking IO off the async worker.
        let staging_user = user.id.clone();
        let staging_dir = run_dir.clone();
        let staged = tokio::task::spawn_blocking(move || {
            crate::workspace::stage_user_inputs(&staging_user, &staging_dir)
        })
        .await
        .unwrap_or_else(|e| {
            Err(anyhow::Error::msg(format!(
                "input staging task failed: {e}"
            )))
        });
        let staged = if pre_spawn_stage_fault("inputs") {
            Err(anyhow::Error::msg("injected input staging failure"))
        } else {
            staged
        };
        match staged {
            Ok(0) => {}
            Ok(n) => tracing::info!(
                "Staged {} into {:?}",
                oxo_flow_core::plural(n, "uploaded input file", "uploaded input files"),
                run_dir
            ),
            Err(e) => {
                // RB-03 (#1131): input staging no longer fails open. A run
                // whose declared uploads could not be mirrored would start
                // with missing `metadata_file`/data inputs — the exact
                // silent-success the audit flagged. Compensate (release the
                // reservation, delete the row, remove the workdir) and
                // answer non-2xx so no ghost `queued` row survives.
                tracing::error!("Could not stage user inputs for run {}: {e}", resp.run_id);
                compensate_failed_run(backend.as_ref(), &resp.run_id, &run_dir).await;
                return Err(err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "RUN_ERROR",
                    format!("Failed to stage uploaded inputs for run {}", resp.run_id),
                ));
            }
        }

        // The run's resources were recorded atomically with the admission
        // above; every terminal path releases them (RB-09 / #1133).

        // Remote execution: the local workdir is the staging area; the
        // remote host runs the CLI and its results are pulled back.
        if let Some(cid) = cluster_id.as_deref() {
            let cluster_row: Option<models::ClusterRow> = match backend.get_cluster(cid).await {
                Ok(row) => row.filter(|c| c.enabled),
                Err(e) => {
                    // Same ghost-claim hazard as the CLUSTER_NOT_FOUND path
                    // below: the run row exists but nothing will execute.
                    // Route through the shared compensation so the row and
                    // its workdir do not survive as an unreachable `queued`
                    // ghost (RB-03 / #1131) — the same guarantee every other
                    // pre-spawn failure gives.
                    tracing::error!(
                        "DB error loading cluster {cid} for run {}: {e}",
                        resp.run_id
                    );
                    compensate_failed_run(backend.as_ref(), &resp.run_id, &run_dir).await;
                    return Err(db_err(format!("DB error loading cluster {cid}: {e}")));
                }
            };
            let Some(cluster_row) = cluster_row else {
                // The run row exists but nothing will execute: compensate so
                // the 404 does not leave a ghost claim behind (RB-03 / #1131).
                compensate_failed_run(backend.as_ref(), &resp.run_id, &run_dir).await;
                return Err(err(
                    StatusCode::NOT_FOUND,
                    "CLUSTER_NOT_FOUND",
                    format!("Cluster {cid} not found or disabled"),
                ));
            };
            crate::domains::clusters::remote::spawn_remote_run(
                resp.run_id.clone(),
                user.id.clone(),
                cluster_row,
                crate::domains::clusters::remote::RunStaging {
                    local_workdir: run_dir,
                    // Issue #1744: the resolved default (4) — an omitted
                    // `max_jobs` must spawn `-j 4`, matching the resource
                    // estimate and the docs, not the CLI's `-j 1` fallback.
                    max_jobs: Some(max_jobs),
                    config_overrides: validated_overrides,
                    allow_protected_drift: req.allow_protected_drift.unwrap_or(false),
                    provenance: req.provenance.unwrap_or(false),
                    // Issue #1093 follow-up: the failure policy rides the
                    // remote wrapper command exactly like a local run.
                    keep_going: req.keep_going.unwrap_or(false),
                    // Issue #1744: the preview flag and sample/target
                    // filters ride the remote wrapper command like the local
                    // argv (the dry-run remote command carries no run-only
                    // flags).
                    dry_run: req.dry_run.unwrap_or(false),
                    samples: req.samples.unwrap_or_default(),
                    targets: req.targets.unwrap_or_default(),
                    // Issue #1221: forward the declared ceilings the web
                    // admitted the run against so the cluster engine's
                    // scheduler pool + budget gate enforce the same totals.
                    // The local process-tree RLIMIT_DATA cannot travel to
                    // the cluster host, so these flags are the remote
                    // equivalent of that enforcement.
                    max_memory_mb: quota_usage.1,
                    max_threads: quota_usage.0,
                },
                run_monitor,
            );
            return Ok(Json(resp));
        }

        crate::executor::spawn_background_run(
            resp.run_id.clone(),
            user.id.clone(),
            "none".to_string(),
            "local".to_string(),
            Some(run_dir),
            crate::executor::RunFlags {
                resume_failed: false,
                rerun: false,
                dry_run: req.dry_run.unwrap_or(false),
                keep_going: req.keep_going.unwrap_or(false),
                // Issue #1744: the resolved default (4), not the raw
                // request field — an omitted `max_jobs` spawns `-j 4`.
                max_jobs: Some(max_jobs),
                samples: req.samples.unwrap_or_default(),
                targets: req.targets.unwrap_or_default(),
                config_overrides: validated_overrides,
                allow_protected_drift: req.allow_protected_drift.unwrap_or(false),
                provenance: req.provenance.unwrap_or(false),
                // Create is a plain `run`, not a continuation: it keeps the
                // historical size+mtime freshness gate by design (issue
                // #1426). Strict manifest verification belongs to the retry
                // path, which reuses another run's checkpoint.
                verify_outputs: false,
                // Create never carries a from-rule origin: a fresh run has
                // no checkpoint to invalidate. Mid-chain re-entry lives on
                // the retry path only (issue #1017).
                from_rule: None,
                // RB-09 (#1133): the declared total is the OS ceiling the
                // executor enforces on the spawned tree.
                memory_limit_mb: quota_usage.1,
            },
            run_monitor,
        );
    }

    Ok(Json(resp))
}

/// GET /api/runs — cursor-paginated run list (issue #82 P1-3/P1-13).
///
/// Query: `limit` (default 100, max 500), `cursor` (created_at of the last
/// row of the previous page), `status` filter, `q` search (workflow name
/// or run id prefix). Response envelope: `{items, next_cursor, total}` —
/// `next_cursor: null` means the last page.
///
/// Pagination is cursor-based by design: `created_at` is not unique, but a
/// cursor plus the `ORDER BY created_at DESC` scan is stable, and the
/// `idx_runs_created_at` index keeps it bounded. A `page` parameter is
/// therefore rejected with 400 rather than ignored.
#[derive(serde::Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListRunsQuery {
    pub limit: Option<usize>,
    pub cursor: Option<String>,
    pub status: Option<String>,
    pub q: Option<String>,
    /// Rejected: this endpoint paginates with `cursor`, never by page number.
    pub page: Option<String>,
}

#[utoipa::path(
    get,
    path = "/api/runs",
    tag = "runs",
    params(ListRunsQuery),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
pub async fn list_runs(
    authenticated: Option<Extension<CurrentUser>>,
    ApiQuery(params): ApiQuery<ListRunsQuery>,
) -> ApiResult<serde_json::Value> {
    // A `page` parameter means the caller expects offset pagination and would
    // silently read the FIRST page forever (the cursor is what actually
    // advances) — fail loudly instead.
    if params.page.is_some() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "PAGE_NOT_SUPPORTED",
            "This endpoint paginates with `cursor`, not `page`".into(),
        ));
    }
    let user = current_user::resolve(authenticated.as_ref());
    let backend = get_backend()?;
    let limit = params.limit.unwrap_or(100).clamp(1, 500) as i64;

    // Ownership scoping (issue #82 P0-4): non-admins see their own runs
    // only; admins see the whole fleet. Filters compose on top.
    let filters = models::RunFilters {
        user_id: if user.is_admin() {
            None
        } else {
            Some(user.id.clone())
        },
        status: params.status.clone(),
        q: params.q.clone(),
        cursor: params.cursor.clone(),
        limit,
    };
    let page = backend
        .list_runs_cursor(&filters)
        .await
        .map_err(|e| db_err(format!("DB error listing runs: {e}")))?;

    let items: Vec<serde_json::Value> = page
        .items
        .iter()
        .map(service::run_row_to_list_item)
        .collect();

    Ok(Json(serde_json::json!({
        "items": items,
        "next_cursor": page.next_cursor,
        "total": page.total as i64,
    })))
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}
pub async fn get_run(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;
    // Same derivation the list items use — the detail used to omit
    // `workflow_name`/`duration_secs`, forcing consumers to join against
    // the list or parse `pipeline_snapshot` (journey-power P8).
    let duration_secs = service::run_duration_secs(&run);

    Ok(Json(serde_json::json!({
        "id": run.id,
        "user_id": run.user_id,
        "pipeline_id": run.pipeline_id,
        "workflow_name": run.workflow_name,
        "pipeline_snapshot": run.pipeline_snapshot,
        "duration_secs": duration_secs,
        "status": run.status,
        "phase": run.phase,
        "dry_run": run.dry_run,
        // No `pid` — same reason as the list endpoint: the host process id
        // stays engine-internal.
        "workdir": run.workdir,
        // Non-null when a remote result pull failed and the run's artifacts
        // may be missing (issue #1112 / audit RB-05). `status` alone cannot
        // express an incomplete-while-terminal run, so the reason travels
        // alongside it.
        "artifacts_incomplete": run.artifacts_incomplete,
        // Durable cluster routing fact, persisted at dispatch (issue #1257 /
        // audit RB-05): lets a client discover which cluster a restart-orphaned
        // remote run was routed to, exactly the fact cancellation resolves from.
        "cluster_id": run.cluster_id,
        "started_at": run.started_at,
        "finished_at": run.finished_at,
        "created_at": run.created_at,
    })))
}

/// Query parameters shared by the polled checkpoint-derived status endpoints
/// (`/status`, `/dag-status`, `/instances`) — issue #1520 OPT-07.
///
/// `include=tails` opts the caller back INTO the per-node
/// `stdout_tail`/`stderr_tail` excerpts the default payload omits. The value
/// is a comma-separated token list (mirroring `?include=a,b` conventions) so
/// future opt-in fields do not need a second parameter; any other token is
/// ignored rather than rejected, because the endpoint has nothing else to
/// opt into today and a strict list would break forward-compatible clients.
#[derive(serde::Deserialize, Default, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct StatusIncludeQuery {
    /// Comma-separated opt-in fields. `tails` re-adds the bounded
    /// stdout/stderr excerpts on failed nodes; the default payload omits
    /// them. The full recorded tail is served per node by
    /// `GET /api/runs/{id}/nodes/{rule}/tail`.
    pub include: Option<String>,
}

/// `true` when the caller opted into the tails token (issue #1520 OPT-07).
fn include_tails(params: &StatusIncludeQuery) -> bool {
    params.include.as_deref().is_some_and(|v| {
        v.split(',')
            .any(|tok| tok.trim().eq_ignore_ascii_case("tails"))
    })
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/status",
    tag = "runs",
    params(StatusIncludeQuery),
    responses(
        (status = 200, description = "Success", body = RunStatusResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/status
pub async fn get_run_status(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
    ApiQuery(params): ApiQuery<StatusIncludeQuery>,
) -> ApiResult<RunStatusResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // Node status comes from the engine's checkpoint state (single source of
    // truth), merged with the full rule list so unrun rules show as pending.
    // Config expansion matches `run` (issue #707): {config.*}-routed
    // producer/consumer pairs only match after placeholder expansion.
    // The checkpoint reads are synchronous file I/O and this endpoint is
    // polled — run the combined block on the blocking pool (#268 item 4).
    // Issue #1520 OPT-06: the parse/merge work is cached behind the files'
    // stat identities, so an unchanged checkpoint answers from memory
    // (`poll_cache`); a rewrite is visible on the next poll.
    let workdir = run.workdir.clone().unwrap_or_default();
    // Optional form for the workflow loader: a run without a workdir must
    // not resolve relative paths against the server's cwd.
    let workflow_workdir = run.workdir.clone();
    let run_status = run.status.clone();
    let snapshot = run.pipeline_snapshot.clone();
    let (node_items, metrics) = blocking_checkpoint_io(move || {
        let node_items = poll_cache::cached_merged_nodes(
            std::path::Path::new(&workdir),
            &run_status,
            &snapshot,
            workflow_workdir.as_deref(),
        );
        let metrics = poll_cache::cached_metrics(std::path::Path::new(&workdir));
        (node_items, metrics)
    })
    .await;
    let merged_items = node_items.map_err(checkpoint_load_err)?;
    // Issue #1520 OPT-07: the polled default payload omits the per-node
    // tails (no SPA component reads them here); `?include=tails` ships the
    // bounded excerpts. Internal consumers are untouched — the strip below
    // happens only on the response path, and `diagnose_run` classifies from
    // execution.log + exit codes, never from these fields. The cached
    // vector is shared, so both shapes build the response vec from the
    // borrowed items (issue #1520 OPT-06).
    let tails_requested = include_tails(&params);
    let node_items = if tails_requested {
        (*merged_items).clone()
    } else {
        checkpoint_status::strip_tails(&merged_items)
    };

    let overall = service::compute_overall_status(&node_items, Some(&run.status));

    // Real telemetry timeline (issue #82 P1-2): the executor's per-run
    // sampler appends to workdir/metrics.jsonl; an absent file yields an
    // empty timeline (never fabricated numbers). Bounded read: this
    // endpoint is polled, so only the newest window is returned.
    let last = metrics.last();
    let resources = ResourceSnapshot {
        cpu_pct: last.and_then(|m| m["cpu_pct"].as_f64()).unwrap_or(0.0),
        memory_mb: last.and_then(|m| m["memory_mb"].as_f64()).unwrap_or(0.0) as u64,
        disk_mb: 0,
    };
    let timeline: Vec<TimelineEvent> = metrics
        .iter()
        .map(|m| TimelineEvent {
            timestamp: m["ts"].as_str().unwrap_or("").to_string(),
            event: "metrics".to_string(),
            node: None,
            message: Some(format!(
                "{:.0} MB RAM · {:.0}% CPU",
                m["memory_mb"].as_f64().unwrap_or(0.0),
                m["cpu_pct"].as_f64().unwrap_or(0.0)
            )),
        })
        .collect();

    Ok(Json(RunStatusResponse {
        status: overall,
        phase: run.phase,
        nodes: node_items,
        timeline,
        resources,
    }))
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/dag-status",
    tag = "runs",
    params(StatusIncludeQuery),
    responses(
        (status = 200, description = "Success", body = DagStatusResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/dag-status
pub async fn get_dag_status(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
    ApiQuery(params): ApiQuery<StatusIncludeQuery>,
) -> ApiResult<DagStatusResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // Load the workflow the run executed to build the DAG (config-expanded,
    // issue #707) and the per-rule environment labels (issue #1149). ONE
    // load feeds both — a second parse could disagree with the first. The
    // host-only snapshot omitted include-contributed rules (issue #1152
    // review, MEDIUM). Issue #1520 OPT-06: the parsed workflow/DAG state is
    // cached behind the snapshot files' stat identities, so an unchanged
    // run answers from memory; the cached products are the same folds the
    // uncached path performed (env labels via `apply_defaults`, DAG from
    // the as-parsed config).
    let workdir = run.workdir.clone().unwrap_or_default();
    let run_status = run.status.clone();
    let snapshot = run.pipeline_snapshot.clone();
    let workflow_workdir = run.workdir.clone();
    let (node_items, dag_state) = blocking_checkpoint_io(move || {
        let node_items = poll_cache::cached_merged_nodes(
            std::path::Path::new(&workdir),
            &run_status,
            &snapshot,
            workflow_workdir.as_deref(),
        );
        let dag_state = poll_cache::dag_state_cached(&snapshot, workflow_workdir.as_deref());
        (node_items, dag_state)
    })
    .await;
    let node_items = node_items.map_err(checkpoint_load_err)?;
    // Per-rule environment from the run's own snapshot (issue #1149),
    // mirroring the RUN path exactly rather than a prettier intent: the
    // shared `WorkflowConfig::apply_defaults` (the same call `run`/
    // `dry-run` make) folds the documented precedence onto every rule —
    // `env_group` → the rule's inline environment → `[defaults]
    // environment` (issue #1210) — and the executor wraps each rule with
    // `rule.environment.kind()`. Because this is the SAME fold, the label
    // cannot claim a wrapping the run never performs. Node names are base
    // rule names (`with_all_rules` aggregates instance statuses), so this
    // map covers every normal node; an orphan keeps `None` instead of a
    // fabricated `system`.
    let env_by_rule: std::collections::HashMap<String, String> = dag_state
        .as_ref()
        .map(|state| (*state.env_by_rule).clone())
        .unwrap_or_default();

    let dag_nodes: Vec<DagNode> = node_items
        .iter()
        .map(|n| {
            let color = match n.status {
                NodeStatus::Success => "green",
                NodeStatus::Running => "blue",
                NodeStatus::Failed => "red",
                // Cancellation is a terminal non-failure state — same gray
                // as skipped, never the failure red (report finding P-F4).
                NodeStatus::Cancelled | NodeStatus::Skipped => "gray",
                NodeStatus::Pending => "lightgray",
            };
            // Issue #1520 OPT-07: the tails ride only on an explicit
            // `?include=tails` request — the polled DAG canvas payload
            // omits them by default.
            let (stderr_tail, stdout_tail) = if include_tails(&params) {
                (n.stderr_tail.clone(), n.stdout_tail.clone())
            } else {
                (None, None)
            };
            DagNode {
                id: n.rule.clone(),
                label: n.rule.clone(),
                status: n.status.to_string(),
                color: color.to_string(),
                started_at: n.started_at.clone(),
                duration_ms: n.duration_ms,
                exit_code: n.exit_code,
                stderr_tail,
                stdout_tail,
                environment: env_by_rule.get(&n.rule).cloned(),
            }
        })
        .collect();

    // Issue #1520 OPT-06: the edges/groups/path products come from the
    // cached DAG state (same computation, built once per snapshot).
    let (edges, parallel_groups, critical_path) = dag_state
        .as_ref()
        .map(|state| {
            (
                (*state.edges).clone(),
                (*state.parallel_groups).clone(),
                (*state.critical_path).clone(),
            )
        })
        .unwrap_or_default();

    // Compute metrics before moving dag_nodes into the response (no clone of
    // the full node vec). The counters partition `total_nodes`: every node
    // lands in exactly one bucket.
    let failed_nodes = dag_nodes.iter().filter(|n| n.status == "failed").count();
    let running_nodes = dag_nodes.iter().filter(|n| n.status == "running").count();
    let pending_nodes = dag_nodes.iter().filter(|n| n.status == "pending").count();
    let skipped_nodes = dag_nodes.iter().filter(|n| n.status == "skipped").count();
    // Cancelled nodes get their own bucket (report finding P-F4): counting
    // them as failed misreported a cancelled run's failure tally, and
    // folding them into skipped would contradict the node's own status.
    let cancelled_nodes = dag_nodes.iter().filter(|n| n.status == "cancelled").count();

    // ETA based on SUCCESSFUL node durations only (issue #907 P1-2): failed
    // and skipped nodes must not inflate the average, and the remaining-work
    // count must be the nodes still to do (pending + running) — counting
    // failed/skipped as remaining pinned a positive ETA on terminal-failed
    // runs (review finding on #908).
    let completed_duration: u64 = dag_nodes
        .iter()
        .filter(|n| n.status == "success")
        .filter_map(|n| n.duration_ms)
        .sum();
    let completed_count = dag_nodes.iter().filter(|n| n.status == "success").count();
    let eta_ms = if completed_count > 0 {
        let avg_per_node = completed_duration / completed_count as u64;
        let remaining = (pending_nodes + running_nodes) as u64;
        Some(avg_per_node * remaining)
    } else {
        None
    };

    Ok(Json(DagStatusResponse {
        nodes: dag_nodes,
        edges,
        parallel_groups,
        critical_path,
        metrics: DagMetrics {
            total_nodes: failed_nodes
                + running_nodes
                + pending_nodes
                + skipped_nodes
                + cancelled_nodes
                + completed_count,
            completed_nodes: completed_count,
            failed_nodes,
            running_nodes,
            pending_nodes,
            skipped_nodes,
            cancelled_nodes,
            eta_ms,
        },
    }))
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/instances",
    tag = "runs",
    params(StatusIncludeQuery),
    responses(
        (status = 200, description = "Success", body = Vec<serde_json::Value>),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/instances — the sample×rule instance table
/// (issue #82 P1-1): which concrete sample under which rule failed, ran,
/// or is still pending. The checkpoint stores EXPANDED instance names
/// (`qc_S1`); the base rule is recovered by longest-prefix matching
/// against the DAG, the same attribution `with_all_rules` uses.
pub async fn get_run_instances(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
    ApiQuery(params): ApiQuery<StatusIncludeQuery>,
) -> ApiResult<Vec<serde_json::Value>> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // The checkpoint read is synchronous file I/O and this endpoint is
    // polled — run it on the blocking pool (#268 item 4). Issue #1520
    // OPT-06: the derived node vector and the workflow order come from the
    // poll cache; the attribution below is unchanged.
    let workdir = run.workdir.clone().unwrap_or_default();
    let run_status = run.status.clone();
    let snapshot = run.pipeline_snapshot.clone();
    let workflow_workdir = run.workdir.clone();
    let (items, dag_state) = blocking_checkpoint_io(move || {
        let items = poll_cache::cached_node_statuses(std::path::Path::new(&workdir), &run_status);
        let dag_state = poll_cache::dag_state_cached(&snapshot, workflow_workdir.as_deref());
        (items, dag_state)
    })
    .await;
    let items = items.map_err(checkpoint_load_err)?.items;
    // Instance attribution uses the rules the run actually executed —
    // include-contributed rules were missing from the host-only snapshot
    // (issue #1152 review, MEDIUM).
    let rules: Vec<String> = dag_state
        .map(|state| (*state.order).clone())
        .unwrap_or_default();
    // Base-name prefixes allocated once per rule (issue #1520 OPT-06) —
    // the per-(item, rule) `format!("{r}_")` allocated O(items × rules)
    // strings on a 1000-instance run; comparison semantics unchanged.
    let prefixes: Vec<(&str, String)> = rules
        .iter()
        .map(|r| (r.as_str(), format!("{r}_")))
        .collect();

    let instances: Vec<serde_json::Value> = items
        .iter()
        .map(|n| {
            let base = prefixes
                .iter()
                .filter(|(name, prefix)| n.rule == *name || n.rule.starts_with(prefix.as_str()))
                .map(|(name, _)| name)
                .max_by_key(|name| name.len())
                .copied()
                .map(str::to_string)
                .unwrap_or_else(|| n.rule.clone());
            // Instance names embed the sample group:
            // `qc_auto-discovered_S1` → base `qc`, sample `S1`. The sample
            // is the LAST underscore-separated segment of the remainder
            // (group names may contain hyphens but samples are the trailing
            // identifier; anything before it is the group).
            let remainder = n.rule.strip_prefix(&format!("{base}_"));
            let (group, sample) = match remainder {
                Some(rest) => match rest.rsplit_once('_') {
                    Some((group_part, sample_part)) => {
                        (Some(group_part.to_string()), Some(sample_part.to_string()))
                    }
                    None => (None, Some(rest.to_string())),
                },
                None => (None, None),
            };
            // Issue #1520 OPT-07: tails are opt-in on the polled instance
            // table too — `?include=tails` re-adds them.
            let mut row = serde_json::json!({
                "instance": n.rule,
                "rule": base,
                "sample": sample,
                "group": group,
                "status": n.status.to_string(),
                "started_at": n.started_at,
                "duration_ms": n.duration_ms,
                "exit_code": n.exit_code,
            });
            if include_tails(&params) {
                // Match the typed /status response's omission contract: a
                // non-failed node carries no tail keys at all (never null).
                if let Some(stderr) = &n.stderr_tail {
                    row["stderr_tail"] = serde_json::json!(stderr);
                }
                if let Some(stdout) = &n.stdout_tail {
                    row["stdout_tail"] = serde_json::json!(stdout);
                }
            }
            row
        })
        .collect();

    Ok(Json(instances))
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/diagnostics",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = DiagnosticsResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/diagnostics
pub async fn get_diagnostics(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<DiagnosticsResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // The checkpoint/log reads are synchronous file I/O — run the shared
    // diagnostics read on the blocking pool (#268 item 4, web minor).
    let workdir = run.workdir.clone();
    let run_status = run.status.clone();
    let input =
        blocking_checkpoint_io(move || read_diagnostics_input(workdir.as_deref(), &run_status))
            .await;
    let node_items = input.node_items.map_err(checkpoint_load_err)?;

    let diagnostics = service::diagnose_run(&node_items, &input.log, &input.benchmarks);
    Ok(Json(diagnostics))
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/logs",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = String),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/logs
pub async fn get_run_logs(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<String> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // Bounded tail (issue #734): the endpoint's contract is the log text,
    // but buffering a multi-GB log per request is a memory-amplification
    // surface — the newest 8 MiB covers any reasonable viewer, with an
    // explicit truncation marker so nothing is silently missing.
    const MAX_LOG_ENDPOINT_BYTES: u64 = 8 * 1024 * 1024;
    let log_content = match run.workdir.as_ref() {
        Some(wd) => {
            let workdir_path = std::path::PathBuf::from(wd);
            tokio::task::spawn_blocking(move || {
                // The workdir is tenant-writable: gate the workdir itself
                // and the log leaf with symlink_metadata (O_NOFOLLOW covers
                // the terminal component, the gate covers the parent), so a
                // planted `execution.log ->` victim is never read for the
                // run owner (issue #1520 third delta).
                let workdir_ok = std::fs::symlink_metadata(&workdir_path)
                    .map(|m| m.is_dir() && !m.file_type().is_symlink())
                    .unwrap_or(false);
                if !workdir_ok {
                    return "No execution log available.".to_string();
                }
                let log_path = workdir_path.join("execution.log");
                match std::fs::symlink_metadata(&log_path)
                    .ok()
                    .filter(|m| m.is_file() && !m.file_type().is_symlink())
                    .map(|m| m.len())
                {
                    Some(len) if len > MAX_LOG_ENDPOINT_BYTES => {
                        let tail =
                            checkpoint_status::read_tail_bounded(&log_path, MAX_LOG_ENDPOINT_BYTES);
                        format!(
                            "[log truncated — showing the newest {MAX_LOG_ENDPOINT_BYTES} of {len} bytes; read the full file from the run workdir]\n{tail}"
                        )
                    }
                    Some(_) => {
                        checkpoint_status::read_tail_bounded(&log_path, MAX_LOG_ENDPOINT_BYTES)
                    }
                    None => "No execution log available.".to_string(),
                }
            })
            .await
            .unwrap_or_else(|e| format!("Log read failed: {e}"))
        }
        None => "No execution log available.".to_string(),
    };

    Ok(Json(log_content))
}

/// Query parameters of `GET /api/runs/{id}/nodes/{rule}/tail`.
#[derive(serde::Deserialize, Default, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct NodeTailQuery {
    /// Which captured stream to read: `stderr` (default) or `stdout`.
    pub stream: Option<String>,
}

/// Outcome of a per-node tail read: either the response, or a rule the
/// checkpoint simply has no execution record for (a distinct 404 from the
/// INVALID_CHECKPOINT mapping — the checkpoint itself was fine).
enum NodeTailOutcome {
    Response(NodeTailResponse),
    RuleNotRecorded,
}

/// One captured stream of a rule record, keyed the way the checkpoint
/// stores it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TailStream {
    Stderr,
    Stdout,
}

impl TailStream {
    fn parse(raw: Option<&str>) -> Result<Self, (StatusCode, Json<ApiError>)> {
        match raw.map(str::trim).unwrap_or("stderr") {
            s if s.eq_ignore_ascii_case("stderr") => Ok(Self::Stderr),
            s if s.eq_ignore_ascii_case("stdout") => Ok(Self::Stdout),
            other => Err(err(
                StatusCode::BAD_REQUEST,
                "INVALID_TAIL_STREAM",
                format!("unknown tail stream '{other}'"),
            )),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Stderr => "stderr",
            Self::Stdout => "stdout",
        }
    }

    /// The record's inline text, sidecar reference, and recorded sidecar
    /// byte length for this stream.
    fn refs(
        self,
        record: &oxo_flow_core::executor::checkpoint::RuleRunRecord,
    ) -> (Option<&str>, Option<&str>, Option<u64>) {
        match self {
            Self::Stderr => (
                record.stderr_tail.as_deref(),
                record.stderr_tail_sidecar.as_deref(),
                record.stderr_tail_sidecar_bytes,
            ),
            Self::Stdout => (
                record.stdout_tail.as_deref(),
                record.stdout_tail_sidecar.as_deref(),
                record.stdout_tail_sidecar_bytes,
            ),
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/nodes/{rule}/tail",
    tag = "runs",
    params(NodeTailQuery),
    responses(
        (status = 200, description = "Success", body = NodeTailResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/nodes/{rule}/tail — the full recorded stdout/stderr
/// tail of ONE rule instance (issue #1520 OPT-07).
///
/// The polled status/DAG/instance responses omit the per-node tails by
/// default (OPT-07); this is where an external consumer reads the full
/// evidence instead. The tail is resolved through the OPT-02 gated reader
/// (`oxo_flow_core::executor::rule_logs::resolve_full_tail`): a record with
/// a sidecar reference reads the sidecar (stat-first regular-file + exact
/// length gate), a record without one answers its inline text — which for a
/// legacy pre-OPT-02 checkpoint IS the full tail. An untrusted sidecar
/// (missing, truncated, oversized) degrades to the inline excerpt plus an
/// explicit `note` — unknown is never rendered as an empty success.
pub async fn get_node_tail(
    authenticated: Option<Extension<CurrentUser>>,
    Path((id, rule)): Path<(String, String)>,
    ApiQuery(params): ApiQuery<NodeTailQuery>,
) -> ApiResult<NodeTailResponse> {
    let stream = TailStream::parse(params.stream.as_deref())?;
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    let workdir = run.workdir.clone().ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "NO_WORKDIR",
            "Run has no workdir".into(),
        )
    })?;
    // Same default checkpoint path the provenance-verify endpoint resolves.
    let checkpoint = std::path::Path::new(&workdir)
        .join(".oxo-flow")
        .join("checkpoint.json");
    // The SHARED chain gate (workdir -> .oxo-flow -> leaf) refuses any
    // symlinked component (issue #1520 fourth delta).
    match checkpoint_status::checkpoint_chain_metadata(std::path::Path::new(&workdir)) {
        Ok(None) => {
            return Err(err(
                StatusCode::NOT_FOUND,
                "NO_CHECKPOINT",
                format!("No checkpoint at {}", checkpoint.display()),
            ));
        }
        Ok(Some(_)) => {}
        Err(e) => return Err(checkpoint_load_err(e)),
    }

    // The sidecar read is file I/O on a diagnostic path — keep it off the
    // async workers like every other checkpoint read (#268 item 4).
    let rule_for_closure = rule.clone();
    let workdir_for_closure = workdir.clone();
    let result = blocking_checkpoint_io(move || -> oxo_flow_core::Result<NodeTailOutcome> {
        let rule = rule_for_closure;
        // The SAME chain-gated loader as the gate above (a vanished file
        // between the two is reported as an invalid checkpoint).
        let cp =
            checkpoint_status::load_web_checkpoint(std::path::Path::new(&workdir_for_closure))?
                .ok_or_else(|| oxo_flow_core::OxoFlowError::Config {
                    message: format!("No checkpoint at {}", checkpoint.display()),
                })?;
        let Some(record) = cp.rule_runs.get(&rule) else {
            // Not an untrustworthy checkpoint — the rule simply has no
            // execution record (never ran, or the name does not match an
            // expanded instance). Its own 404 code below.
            return Ok(NodeTailOutcome::RuleNotRecorded);
        };
        let (inline, sidecar, sidecar_bytes) = stream.refs(record);
        // Reuse the core resolver and its workdir derivation — the same
        // precedence (recorded workdir, else derived from the checkpoint
        // path) the CLI report uses (AGENTS.md "Reuse, never retype").
        let sidecar_workdir =
            oxo_flow_core::executor::rule_logs::checkpoint_sidecar_workdir(&cp, Some(&checkpoint));
        let resolved = match (&sidecar_workdir, sidecar) {
            (Some(dir), Some(rel)) => {
                oxo_flow_core::executor::rule_logs::resolve_full_tail_nofollow(
                    dir,
                    inline,
                    Some(rel),
                    sidecar_bytes,
                )
            }
            // No derivable workdir (foreign checkpoint layout): the sidecar
            // cannot be trusted to be what the record says — same verdict
            // the CLI report renders for this shape.
            (None, Some(_)) => oxo_flow_core::executor::rule_logs::FullTail::Unknown,
            (None, None) | (Some(_), None) => oxo_flow_core::executor::rule_logs::FullTail::Inline(
                inline.unwrap_or("").to_string(),
            ),
        };
        use oxo_flow_core::executor::rule_logs::FullTail;
        let (source, tail, note) = match resolved {
            FullTail::Sidecar(text) => ("sidecar", Some(text), None),
            FullTail::Inline(text) if text.is_empty() => ("not_recorded", None, None),
            FullTail::Inline(text) => ("inline", Some(text), None),
            FullTail::Unknown => (
                "excerpt",
                inline.map(str::to_string),
                Some(format!(
                    "the recorded full {} tail could not be read (the sidecar is missing, \
                     truncated, oversized, or not a regular file); showing the inline excerpt \
                     instead",
                    stream.name()
                )),
            ),
        };
        Ok(NodeTailOutcome::Response(NodeTailResponse {
            rule,
            stream: stream.name().to_string(),
            source: source.to_string(),
            tail,
            note,
        }))
    })
    .await;

    match result {
        Ok(NodeTailOutcome::Response(response)) => Ok(Json(response)),
        Ok(NodeTailOutcome::RuleNotRecorded) => Err(err(
            StatusCode::NOT_FOUND,
            "NODE_NOT_FOUND",
            format!("rule '{rule}' has no execution record in this run's checkpoint"),
        )),
        // Every checkpoint-load failure is the structured
        // INVALID_CHECKPOINT mapping the read-gates section documents.
        Err(e) => Err(checkpoint_load_err(e)),
    }
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/results",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = Vec<serde_json::Value>),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/results
pub async fn get_run_results(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<serde_json::Value>> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // List files in the workdir recursively so nested products (e.g.
    // results/sample1/peaks.bed) are visible (issue #79 P1-08). The walk
    // is bounded (500 entries / depth 4) but still synchronous — run it
    // on the blocking pool (#268 item 4, web minor).
    let results: Vec<serde_json::Value> = match run.workdir.as_ref() {
        Some(wd) => {
            let wd = wd.clone();
            tokio::task::spawn_blocking(move || {
                service::list_files_recursive(std::path::Path::new(&wd))
            })
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|f| {
                serde_json::json!({
                    "name": f.name,
                    "path": f.path,
                    "size_bytes": f.size_bytes,
                    "is_dir": f.is_dir,
                })
            })
            .collect()
        }
        None => Vec::new(),
    };

    Ok(Json(results))
}

#[utoipa::path(
    post,
    path = "/api/runs/{id}/retry",
    tag = "runs",
    request_body = RetryRunRequest,
    responses(
        (status = 200, description = "Success", body = RetryResponse),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs/{id}/retry
pub async fn retry_run(
    authenticated: Option<Extension<CurrentUser>>,
    limiter: Option<Extension<Arc<RunRateLimiter>>>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<RetryRunRequest>,
) -> ApiResult<RetryResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    // A retry spawns a real run, so it mutates the run surface — gate it like
    // create/cancel/resume/delete (viewers are read-only).
    require_run_mutator(&user)?;
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // A retry spawns a REAL run — it pays the same limiter + quota
    // pre-flight as create_run (#519); looping retry on a cheap failed run
    // must not buy unbounded process spawns. The quota admission (durable,
    // atomic) runs right before the run-row claim below, budgeted from the
    // workflow the run actually executed, not the host-only snapshot
    // (issue #1152 review, MEDIUM).
    let quota_usage = quota_usage_for_run(&run);
    check_run_rate_limit(limiter.as_ref().map(|Extension(l)| &**l), &user.id)?;

    // The retry re-executes in the SAME workdir; an active run would put
    // two CLIs on one checkpoint concurrently (corrupted state, duplicated
    // work). Only terminal runs can be retried.
    if matches!(run.status.as_str(), "running" | "queued" | "paused") {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_TERMINAL",
            format!(
                "Run {id} is still {} — wait for it to finish (or cancel it) before retrying",
                run.status
            ),
        ));
    }

    // A legacy row with no workdir has nothing to re-execute in, and the
    // workdir admission guard cannot claim it (NULL never matches the
    // guard predicate), so two concurrent retries would both admit and
    // both spawn. Fail the same way `resume_checkpoint` does instead of
    // relying on an unclaimable row (review on RB-02).
    if run.workdir.is_none() {
        return Err(err(
            StatusCode::NOT_FOUND,
            "NO_WORKDIR",
            "Run has no workdir".into(),
        ));
    }

    // Issue #1017: `from_rule` on retry is now supported — the engine
    // computes the transitive-dependent closure of the named rule and
    // invalidates their checkpoint entries, so downstream rules re-execute
    // with the new upstream outputs. The web layer does not need to
    // pre-compute the closure here: the CLI's `--from-rule` flag does the
    // same DAG walk and checkpoint invalidation at run start, one engine,
    // two surfaces. The value is forwarded verbatim to the spawned run.
    let from_rule: Option<String> = req.from_rule;
    let skip_succeeded = req.skip_succeeded.unwrap_or(true);

    // The checkpoint read is synchronous file I/O — run it on the blocking
    // pool (#268 item 4). A missing checkpoint normalizes to empty; a
    // non-regular/corrupt one surfaces as a structured error (issue #1520
    // OPT-05).
    let retry_workdir = run.workdir.clone().unwrap_or_default();
    let retry_status = run.status.clone();
    let node_items = blocking_checkpoint_io(move || {
        checkpoint_status::load_node_statuses(std::path::Path::new(&retry_workdir), &retry_status)
    })
    .await
    .map_err(checkpoint_load_err)?;

    // Reconstruct the DAG from the workflow the run actually executed. The
    // host-only snapshot does not parse for a staged-include run whose rule
    // extends an included base, so this used to answer 500 DAG_ERROR for a
    // run the CLI executes (issue #1152 review, MEDIUM). A run whose
    // sources are all gone fails closed the same way.
    let dag = load_run_workflow(&run.pipeline_snapshot, run.workdir.as_deref())
        .and_then(|wf| dag_for_config(&wf))
        .ok_or_else(|| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DAG_ERROR",
                "Failed to reconstruct DAG from the run's workflow sources".into(),
            )
        })?;

    // Audit F5: reject an unknown `from_rule` BEFORE inserting the run row
    // or spawning the CLI. The old path forwarded the typo verbatim, answered
    // 200 with a `will_rerun: ["typo"]` plan, and left a doomed run behind.
    // Exact membership (not the CLI's prefix target resolution): `from_rule`
    // names one origin rule, and a typo is a client error.
    if let Some(rule) = from_rule.as_deref()
        && !dag.contains_rule(rule)
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "RULE_NOT_FOUND",
            format!(
                "from_rule '{rule}' is not a rule in the workflow this run executed — \
                 nothing was spawned"
            ),
        ));
    }

    let plan = service::compute_retry_plan(&node_items, &dag, skip_succeeded, from_rule.as_deref())
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, "RETRY_ERROR", e))?;

    // Honesty note (issue #760): an empty plan on a FAILED run means the
    // previous run died before executing any rule (e.g. an expansion error
    // at spawn) — the retry re-attempts the same pipeline and re-fails
    // unless the configuration error is fixed. Saying so beats a silent
    // `will_rerun: [] / will_skip: []`.
    let mut plan = plan;
    if plan.will_rerun.is_empty() && plan.will_skip.is_empty() && run.status == "failed" {
        plan.note = Some(format!(
            "previous run failed before executing any rule (phase: {}); the retry \
             re-attempts the same pipeline — fix the reported error first or it will \
             fail identically",
            run.phase
        ));
    }

    // The retry is a REAL run (issue #82 P0-3 — previously the plan was
    // returned with a new_run_id that never existed). Re-executing in the
    // SAME workdir lets the CLI's checkpoint do the work: failed rules have
    // no success record and re-run, and the engine's cascade invalidation
    // marks their downstream dependents dirty too — exactly the computed
    // plan, verified against the same single source of truth.
    let new_run_id = plan.new_run_id.clone();
    let now = now_iso();
    // Replay the original run's config overrides (PR #930 NIT-8): a retry
    // that dropped them would re-execute with default configuration while
    // claiming to redo the same pipeline. Parse errors fall back to no
    // overrides (the value only exists if a pre-check passed at create
    // time, so this is a corrupted-row fallback, not a validation path).
    let retry_overrides: Vec<String> = run
        .config_overrides
        .as_deref()
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    let new_run = models::RunRow {
        id: new_run_id.clone(),
        user_id: user.id.clone(),
        pipeline_id: run.pipeline_id.clone(),
        pipeline_snapshot: run.pipeline_snapshot.clone(),
        workflow_name: run.workflow_name.clone(),
        status: "queued".to_string(),
        phase: "parsing".to_string(),
        dry_run: run.dry_run,
        pid: None,
        workdir: run.workdir.clone(),
        config_overrides: run.config_overrides.clone(),
        // Retry starts a fresh run: the previous run's artifact note does not
        // carry over (issue #1112 / audit RB-05).
        artifacts_incomplete: None,
        // Retry re-executes locally, so the new row carries no cluster
        // routing fact (issue #1257 / audit RB-05).
        cluster_id: None,
        started_at: None,
        finished_at: None,
        created_at: now.clone(),
    };
    // RB-09 (#1133): atomic durable admission before the claim.
    admit_spawn_budget(backend.as_ref(), &new_run_id, &user.id, quota_usage).await?;

    // The terminal-state check above is TOCTOU: two concurrent retries both
    // read the old row as terminal and both spawn into the same workdir.
    // The guarded insert makes the claim atomic — the loser gets 409. A
    // saved-pipeline retry takes the pipeline guard (one live run per saved
    // pipeline); an ad-hoc retry takes the workdir guard.
    let claim = claim_run_row(backend.as_ref(), &new_run).await;
    match claim {
        Ok(true) => {}
        Ok(false) => {
            release_spawn_budget(backend.as_ref(), &new_run_id).await;
            return Err(err(
                StatusCode::CONFLICT,
                "RUN_NOT_TERMINAL",
                format!(
                    "another run is already active for this {} — wait for it to \
                     finish (or cancel it) before retrying run {id}",
                    if new_run.pipeline_id.is_some() {
                        "saved pipeline"
                    } else {
                        "workdir"
                    }
                ),
            ));
        }
        Err(e) => {
            release_spawn_budget(backend.as_ref(), &new_run_id).await;
            return Err(db_err(format!(
                "DB error inserting retry run {new_run_id}: {e}"
            )));
        }
    }

    // Claim-time lease guard (issue #1402 review): covers the window before
    // the spawn task starts; the spawn task takes ownership.
    let run_monitor = crate::infra::run_lease::RunMonitorGuard::new(new_run_id.clone());

    // Issue #1017: when `from_rule` is set the retry semantics change from
    // "re-run the failed set" to "re-run from this rule downstream". The
    // CLI's `--from-rule` flag computes the transitive-dependent closure
    // and invalidates those checkpoint entries, so downstream rules
    // re-execute with the new upstream outputs. `--resume-failed` and
    // `--rerun` are suppressed in this path: the closure invalidation
    // subsumes them (the from-rule itself is always re-executed, and every
    // transitive dependent is invalidated before the freshness gate runs).
    //
    // Without `from_rule`, the spawn must follow the reuse decision
    // `compute_retry_plan` returned: `will_skip` is non-empty exactly when
    // `skip_succeeded` is set, so `--rerun` (which force-re-executes every
    // rule) would silently contradict that skip set — a retry of one failed
    // rule re-ran all succeeded ones too (live-verified). The mapping lives
    // in `retry_spawn_flags` so the plan and the spawn share one decision.
    // The skip set is advisory: the spawn always carries `--verify-outputs`,
    // so strict manifest verification can only expand the executed set.
    let (resume_failed, rerun) = service::retry_spawn_flags(from_rule.is_some(), skip_succeeded);

    // Same workdir → checkpoint-driven partial re-execution.
    crate::executor::spawn_background_run(
        new_run_id.clone(),
        user.id.clone(),
        "none".to_string(),
        "local".to_string(),
        run.workdir.clone().map(std::path::PathBuf::from),
        crate::executor::RunFlags {
            dry_run: false,
            // The failure policy is create-only (mirrors the other
            // execution flags below): retry re-executes under the default
            // abort-on-required-failure policy. The runs row persists no
            // keep_going value, and retry takes no failure-policy input —
            // pass keep_going on a new create request instead.
            keep_going: false,
            max_jobs: None,
            samples: vec![],
            targets: vec![],
            resume_failed,
            rerun,
            config_overrides: retry_overrides,
            // Retry keeps the protection gate (issue #935): only the
            // original create request may relax it, mirroring the CLI's
            // own resume which hardcodes false.
            allow_protected_drift: false,
            // Checksums are recorded by the original create request only;
            // resume inherits whatever the checkpoint carries.
            provenance: false,
            // Issue #1426: a retry is a continuation of the predecessor run
            // in its workdir, so the rules the plan keeps (will_skip) must
            // still have their recorded output manifests verified before
            // reuse — a retry of a run whose output was damaged after
            // completion must not silently reuse it. Unconditional on the
            // path: with --rerun every rule executes (the flag is a no-op),
            // while --resume-failed and --from-rule reuse checkpointed rules.
            verify_outputs: true,
            // Issue #1017: forward the from-rule origin so the CLI's
            // closure invalidation runs before the freshness gate.
            from_rule,
            // RB-09 (#1133): enforce the declared memory of the retried run.
            memory_limit_mb: quota_usage.1,
        },
        run_monitor,
    );

    Ok(Json(plan))
}

#[utoipa::path(
    post,
    path = "/api/runs/{id}/cancel",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs/{id}/cancel
pub async fn cancel_run(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    require_run_mutator(&user)?;
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // Terminal states are final — cancelling a finished run would silently
    // rewrite its result.
    if models::is_terminal_run_status(&run.status) {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_ACTIVE",
            format!("Run {id} is already {0} — cannot cancel", run.status),
        ));
    }

    // Persist the cancellation BEFORE signaling: the storage layer makes the
    // first terminal write win, so the executor's exit path (and the remote
    // launch/poll failure paths) can never flip the status back to
    // completed/failed. A competing finalizer that landed between the check
    // above and this write makes the cancel a no-op — report the truth
    // instead of a 200 the row does not reflect.
    // The quota reservation is released here — the executor's finalize path
    // early-returns for cancelled runs and never reaches its own release.
    crate::infra::quota::release_and_complete(&id).await;
    let now = now_iso();
    let cancelled = backend
        .record_run_terminal(&id, "cancelled", "cancelled", &now)
        .await
        .map_err(|e| db_err(format!("DB error cancelling run {id}: {e}")))?;
    if !cancelled {
        let current = backend
            .get_run(&id)
            .await
            .ok()
            .flatten()
            .map(|r| r.status)
            .unwrap_or_else(|| "terminal".into());
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_ACTIVE",
            format!("Run {id} is already {current} — cannot cancel"),
        ));
    }

    // Issue #1257 / audit RB-05: jobs the cancel path could not confirm dead.
    // Anything pushed here is surfaced in the response so a caller never
    // mistakes a best-effort signal for a confirmed kill.
    let mut unresolved_jobs: Vec<UnresolvedJob> = Vec::new();

    // Signal the live process group: paused groups need SIGCONT first so the
    // SIGTERM can be delivered, then a bounded grace window before SIGKILL.
    //
    // The pgid comes from the in-memory registry, falling back to the pid
    // recorded at spawn (the wrapper's pid doubles as its pgid — see
    // process_control). The registry alone is not enough: finalize_run
    // unregisters the moment the CLI wrapper is reaped, so a cancel landing
    // in that window would otherwise signal nothing and still return 200
    // while orphaned rule processes run on (issue #120). The DB fallback is
    // guarded against pid reuse by liveness + cmdline probes.
    //
    // The fallback must probe the process GROUP, not just the recorded pid
    // (issue #136 tier-2): in exactly the window it exists for — wrapper
    // leader reaped by the executor, registry already unregistered — the
    // wrapper pid probes dead (`probe_alive` answers ESRCH), while
    // `killpg(pgid, 0)` still answers because the orphaned CLI and rule
    // subprocesses keep running under the same pgid. When the leader is
    // gone, the identity guard is applied to the group's surviving members
    // instead, so a recycled pgid belonging to unrelated processes is never
    // signalled.
    let pgid = match crate::process_control::pgid(&id) {
        Some(pgid) => Some(pgid),
        None => {
            let db_pid: Option<i64> = backend.get_run_pid(&id).await.unwrap_or(None);
            match db_pid {
                Some(pid) if pid > 0 => {
                    let pid = pid as i32;
                    // Leader alive: probe + identity guard on the pid itself.
                    // The `ps` probes are async (issue #1610) so a cancel
                    // never blocks a tokio worker thread.
                    if crate::process_control::probe_alive_async(pid).await
                        && crate::process_control::looks_like_oxo_flow_async(pid).await
                    {
                        Some(pid)
                    } else if crate::process_control::group_alive(pid)
                        && crate::process_control::group_looks_like_oxo_flow_async(pid).await
                    {
                        // Leader reaped but the GROUP outlived it: probe group
                        // liveness (the wrapper was the group leader, so pid ==
                        // pgid) and guard against pid reuse by scanning the
                        // surviving members' command lines.
                        Some(pid)
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
    };

    if let Some(pgid) = pgid {
        use crate::process_control::{SIGCONT, SIGKILL, SIGTERM, group_alive, signal_group};
        if run.status == "paused"
            && let Err(e) = signal_group(pgid, SIGCONT)
        {
            tracing::warn!("SIGCONT before cancel failed for run {id} pgid {pgid}: {e}");
        }
        if let Err(e) = signal_group(pgid, SIGTERM) {
            tracing::error!("SIGTERM failed for run {id} pgid {pgid}: {e}");
        }
        // The grace window watches ACTUAL group liveness, not the registry:
        // the registry entry disappears when the CLI wrapper is reaped, which
        // can precede the death of orphaned rule subprocesses — gating the
        // SIGKILL escalation on it let survivors escape (issue #120).
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while group_alive(pgid) && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        if group_alive(pgid) {
            if let Err(e) = signal_group(pgid, SIGKILL) {
                tracing::error!("SIGKILL failed for run {id} pgid {pgid}: {e}");
            }
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
            while group_alive(pgid) && tokio::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            if group_alive(pgid) {
                tracing::error!("run {id}: process group {pgid} still alive after SIGKILL");
                unresolved_jobs.push(UnresolvedJob {
                    run_id: id.clone(),
                    cluster_id: String::new(),
                    reason: format!("local process group {pgid} survived SIGTERM and SIGKILL"),
                });
            }
        }
        crate::process_control::unregister(&id);
    } else if let Some(cluster_id) = remote_cluster_for_cancel(&run, &id) {
        // Remote run: signal the remote wrapper script. The cluster to signal
        // is resolved from the PERSISTED row first (issue #1257 / audit
        // RB-05) — the in-memory registry is only a fast path and does not
        // survive a server restart, so a restart-orphaned remote run is still
        // cancelled against the cluster it was launched on. A job the cancel
        // path cannot confirm dead is surfaced as an unresolved job id in the
        // response instead of being logged and dropped.
        match backend.get_cluster(&cluster_id).await {
            Ok(Some(cluster_row)) => {
                match crate::domains::clusters::remote::cancel_remote(&cluster_row, &id).await {
                    Ok(crate::domains::clusters::remote::RemoteCancelOutcome::Confirmed) => {
                        crate::domains::clusters::remote::unregister_remote(&id);
                    }
                    Ok(crate::domains::clusters::remote::RemoteCancelOutcome::Unresolved) => {
                        crate::domains::clusters::remote::unregister_remote(&id);
                        unresolved_jobs.push(UnresolvedJob {
                            run_id: id.clone(),
                            cluster_id: cluster_id.clone(),
                            reason: "remote cancel returned no confirmation; cannot confirm the job is dead".into(),
                        });
                    }
                    Err(e) => {
                        crate::domains::clusters::remote::unregister_remote(&id);
                        unresolved_jobs.push(UnresolvedJob {
                            run_id: id.clone(),
                            cluster_id: cluster_id.clone(),
                            reason: format!("remote cancel request failed: {e}"),
                        });
                    }
                }
            }
            Ok(None) => {
                crate::domains::clusters::remote::unregister_remote(&id);
                unresolved_jobs.push(UnresolvedJob {
                    run_id: id.clone(),
                    cluster_id: cluster_id.clone(),
                    reason: format!(
                        "cluster configuration {cluster_id} no longer exists; the remote job could not be signalled"
                    ),
                });
            }
            Err(e) => {
                // The response body is client-visible: keep the driver error
                // in the server log and answer a generic reason, never raw
                // SQLx text (audit batch C follow-up).
                tracing::error!(
                    "cancel for run {id}: DB error resolving cluster {cluster_id}: {e}"
                );
                crate::domains::clusters::remote::unregister_remote(&id);
                unresolved_jobs.push(UnresolvedJob {
                    run_id: id.clone(),
                    cluster_id: cluster_id.clone(),
                    reason: "cluster resolution failed; the remote job could not be signalled"
                        .into(),
                });
            }
        }
    } else {
        tracing::warn!(
            "cancel for run {id}: no live process group registered (already finished or server restarted)"
        );
    }

    crate::broadcast_event_for(
        "run_cancelled",
        &serde_json::json!({"run_id": id, "cancelled_at": now}),
        Some(&run.user_id),
    );

    Ok(Json(serde_json::json!({
        "run_id": id,
        "status": "cancelled",
        "cancelled_at": now,
        // Issue #1257 / audit RB-05: exact ids of jobs the cancel path
        // signalled but could not confirm dead. Empty = every target was
        // confirmed gone.
        "unresolved_jobs": unresolved_jobs,
    })))
}

/// A job the cancel path could not confirm dead (issue #1257 / audit RB-05).
#[derive(Debug, Clone, serde::Serialize)]
struct UnresolvedJob {
    run_id: String,
    /// Cluster the job was routed to; empty for a local process-group target
    /// that could not be confirmed dead.
    cluster_id: String,
    /// Human-readable reason the kill could not be confirmed.
    reason: String,
}

/// Resolve the cluster a remote run was routed to when cancelling it.
///
/// The PERSISTED row is authoritative (issue #1257 / audit RB-05): it
/// survives a server restart, whereas the in-memory remote registry does
/// not. The registry is consulted only as a fast path for a run the current
/// process still tracks; it is deliberately not the source of truth.
fn remote_cluster_for_cancel(run: &models::RunRow, run_id: &str) -> Option<String> {
    run.cluster_id
        .clone()
        .or_else(|| crate::domains::clusters::remote::remote_cluster_of(run_id))
}

#[utoipa::path(
    post,
    path = "/api/runs/{id}/pause",
    tag = "runs",
    request_body = Option<PauseRunRequest>,
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs/{id}/pause
pub async fn pause_run(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
    // The body is optional; `Option` exempts an absent body from the JSON
    // content-type demand (issue #324 F-6). `ApiJson` keeps malformed or
    // wrong-typed bodies on the structured `400 INVALID_BODY` contract. The
    // only consumed key is the optional `reason`.
    body: Option<ApiJson<PauseRunRequest>>,
) -> ApiResult<serde_json::Value> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    require_run_mutator(&user)?;
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;
    // Terminal states are final — pausing a finished run would leave a
    // 'paused' row nothing ever finalizes again (ghost run).
    if models::is_terminal_run_status(&run.status) {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_ACTIVE",
            format!("Run {id} is already {} — cannot pause", run.status),
        ));
    }
    let reason = body
        .as_ref()
        .and_then(|ApiJson(v)| v.reason.as_deref())
        .unwrap_or("user_request");

    // Freeze the live process group (the CLI and every rule subprocess).
    // The status flip below is conditional on this succeeding: a queued run
    // has no process group yet, and marking it 'paused' would strand the row
    // (nothing to SIGCONT, and its quota reservation would never be
    // released) — a conflict is the honest answer.
    let Some(pgid) = crate::process_control::pgid(&id) else {
        return Err(err(
            StatusCode::CONFLICT,
            "NO_PROCESS_GROUP",
            format!(
                "Run {id} has no live process group to pause (queued or already detached) — \
                 cancel it instead"
            ),
        ));
    };
    if let Err(e) = crate::process_control::signal_group(pgid, crate::process_control::SIGSTOP) {
        return Err(err(
            StatusCode::CONFLICT,
            "PAUSE_ERROR",
            format!("Failed to pause run {id}: {e}"),
        ));
    }

    let now = now_iso();
    if finalize_before_cas_fault("pause") {
        let _ = backend
            .record_run_terminal(&id, "cancelled", "cancelled", &now)
            .await;
    }
    // Compare-and-set the row: only a still-`running` row may become
    // `paused`. The pre-flight `is_terminal_run_status` check above can race
    // a concurrent cancel/finalize (read-then-write window, RB-07 / #1256),
    // so the guarded transition is the authority. A `false` return means the
    // row left `running` under us — a conflict, never a silent clobber.
    cas_delay_fault("pause").await;
    match backend
        .transition_run_status(&id, &["running"], "paused", &format!("paused: {reason}"))
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            // The CAS lost: the row left `running` under us. That has TWO
            // causes, and conflating them is a bug — (a) a concurrent
            // cancel/finalize moved it terminal, OR (b) a concurrent
            // same-target pause already won and the row is now `paused`.
            // Only (a) warrants unfreezing: blindly SIGCONTing case (b) would
            // leave row=`paused` with a running process and nothing left to
            // re-freeze it (RB-07 / #1256 review). Re-read to tell them apart.
            let observed = backend.get_run(&id).await.ok().flatten().map(|r| r.status);
            if observed.as_deref() != Some("paused") {
                // Terminal (or any non-paused state): this run must not be
                // frozen, so undo the SIGSTOP we already sent.
                let _ = crate::process_control::signal_group(pgid, crate::process_control::SIGCONT);
            }
            return Err(err(
                StatusCode::CONFLICT,
                "RUN_STATE_CHANGED",
                format!(
                    "Run {id} changed state concurrently (now {}) — it is no longer running, so it was not paused",
                    observed.as_deref().unwrap_or("unknown")
                ),
            ));
        }
        Err(e) => {
            // The group is already SIGSTOPped but the DB still says 'running':
            // the row would contradict process state (UI shows executing
            // while the process is frozen, and nothing would ever unfreeze
            // it). Roll the freeze back (best effort) so the two states agree
            // again, then surface the failure instead of pretending the pause
            // succeeded.
            let _ = crate::process_control::signal_group(pgid, crate::process_control::SIGCONT);
            return Err(db_err(format!(
                "DB error pausing run {id}: {e} (process group unfrozen to keep DB and process state consistent)"
            )));
        }
    }

    crate::broadcast_event_for(
        "run_paused",
        &serde_json::json!({"run_id": id, "reason": reason}),
        Some(&run.user_id),
    );

    Ok(Json(serde_json::json!({
        "run_id": id,
        "status": "paused",
        "reason": reason,
        "paused_at": now,
    })))
}

#[utoipa::path(
    post,
    path = "/api/runs/{id}/resume",
    tag = "runs",
    request_body = Option<ResumeRunRequest>,
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs/{id}/resume
pub async fn resume_run(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
    // `Option` exempts an absent body from the JSON content-type demand
    // (issue #324 F-6); `ApiJson` keeps malformed/wrong-typed bodies on the
    // structured `400 INVALID_BODY` contract. The only consumed key is the
    // optional from_rule.
    body: Option<ApiJson<ResumeRunRequest>>,
) -> ApiResult<serde_json::Value> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    require_run_mutator(&user)?;
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;
    // Only a paused run can be resumed; anything else would fabricate a
    // 'running' row with no process behind it (ghost run).
    if run.status != "paused" {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_PAUSED",
            format!(
                "Run {id} is {0} — only paused runs can be resumed",
                run.status
            ),
        ));
    }
    // Resuming a paused process unfreezes it in place — there is no plan to
    // recompute, so a `from_rule` origin cannot be honoured (the engine has
    // no re-run-from-rule mode either; see retry_run). Reject it instead of
    // echoing back a field that changes nothing.
    if body
        .as_ref()
        .and_then(|ApiJson(v)| v.from_rule.as_deref())
        .is_some()
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "UNSUPPORTED_FIELD",
            "from_rule is not supported on resume: a paused run continues in place. To \
             re-execute from a specific rule, cancel the run and retry it."
                .into(),
        ));
    }

    // Unfreeze the live process group. A paused row whose process group is
    // gone (the process exited, or was never registered) cannot be resumed
    // in place: writing 'running'/'executing' below would fabricate a live
    // run with nothing behind it — a ghost run the UI shows as executing
    // while nothing is. First-terminal/consistency intent: the status flip
    // is conditional on there being a process group to unfreeze, exactly
    // mirroring the pause path's NO_PROCESS_GROUP gate.
    let Some(pgid) = crate::process_control::pgid(&id) else {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_RESUMABLE",
            format!(
                "Run {id} has no live process group to resume (process exited or already \
                 detached) — cancel it instead"
            ),
        ));
    };
    if let Err(e) = crate::process_control::signal_group(pgid, crate::process_control::SIGCONT) {
        return Err(err(
            StatusCode::CONFLICT,
            "RESUME_ERROR",
            format!("Failed to resume run {id}: {e}"),
        ));
    }

    let _now = now_iso();
    if finalize_before_cas_fault("resume") {
        let _ = backend
            .record_run_terminal(&id, "cancelled", "cancelled", &_now)
            .await;
    }
    // Compare-and-set: only a still-`paused` row may become `running`. The
    // `run.status != "paused"` check above races a concurrent cancel/finalize
    // (RB-07 / #1256); the guarded transition is the authority. `false` means
    // the row left `paused` — conflict, not a fabricated live run.
    cas_delay_fault("resume").await;
    match backend
        .transition_run_status(&id, &["paused"], "running", "executing")
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            // The CAS lost: the row left `paused` under us. TWO causes — (a) a
            // concurrent cancel/finalize moved it terminal, OR (b) a
            // concurrent same-target resume already won and the row is now
            // `running`. Only (a) warrants re-freezing: blindly SIGSTOPping
            // case (b) would leave row=`running` with a frozen process
            // (SIGSTOP is uncatchable — the run would hang until a manual
            // kill -CONT; RB-07 / #1256 review). Re-read to tell them apart.
            let observed = backend.get_run(&id).await.ok().flatten().map(|r| r.status);
            if observed.as_deref() != Some("running") {
                // Terminal (or any non-running state): this run must stay
                // frozen, so undo the SIGCONT we already sent.
                let _ = crate::process_control::signal_group(pgid, crate::process_control::SIGSTOP);
            }
            return Err(err(
                StatusCode::CONFLICT,
                "RUN_STATE_CHANGED",
                format!(
                    "Run {id} changed state concurrently (now {}) — it is no longer paused, so it was not resumed",
                    observed.as_deref().unwrap_or("unknown")
                ),
            ));
        }
        Err(e) => {
            // Mirror of the pause path: the group is already SIGCONTinued but
            // the DB still says 'paused', so the row would contradict process
            // state (UI shows paused while the run is in fact executing).
            // Re-freeze (best effort) so the two agree again, then surface the
            // failure instead of pretending the resume succeeded.
            let _ = crate::process_control::signal_group(pgid, crate::process_control::SIGSTOP);
            return Err(db_err(format!(
                "DB error resuming run {id}: {e} (process group re-frozen to keep DB and process state consistent)"
            )));
        }
    }

    crate::broadcast_event_for(
        "run_resumed",
        &serde_json::json!({"run_id": id}),
        Some(&run.user_id),
    );

    Ok(Json(serde_json::json!({
        "run_id": id,
        "status": "running",
    })))
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/preview",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/preview — the instance-level dry-run plan
/// (checkpoint_preview + execution_order), persisted by the executor when
/// a dry-run completes (issue #79 P2: the web preview previously showed
/// unexpanded rules and dropped samples/targets).
pub async fn get_run_preview(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;
    let workdir = run.workdir.as_deref().unwrap_or("");
    // The workdir is rule-writable: gate the preview read on a regular
    // file (a planted FIFO would hang the open) and cap it (the preview is
    // server-written and KB-scale — anything larger was not written by
    // finalize_run) (issue #735).
    let preview_path = std::path::Path::new(workdir).join("dry-run-preview.json");
    // The preview is server-written but lives in the tenant-writable
    // workdir: refuse a terminal or parent symlink (issue #1520 third
    // delta) so a planted `dry-run-preview.json ->` victim is never
    // returned to the owner.
    let workdir_ok = tokio::fs::symlink_metadata(std::path::Path::new(workdir))
        .await
        .map(|m| m.is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false);
    if !workdir_ok {
        return Err(err(
            StatusCode::NOT_FOUND,
            "NO_PREVIEW",
            "No dry-run preview for this run".into(),
        ));
    }
    let meta = tokio::fs::symlink_metadata(&preview_path)
        .await
        .map_err(|_| {
            err(
                StatusCode::NOT_FOUND,
                "NO_PREVIEW",
                "No dry-run preview for this run".into(),
            )
        })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(err(
            StatusCode::NOT_FOUND,
            "NO_PREVIEW",
            "No dry-run preview for this run".into(),
        ));
    }
    const MAX_PREVIEW_BYTES: u64 = 16 * 1024 * 1024;
    if meta.len() > MAX_PREVIEW_BYTES {
        return Err(err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "PREVIEW_TOO_LARGE",
            format!(
                "Preview file is {} bytes — larger than the {} byte server-written maximum",
                meta.len(),
                MAX_PREVIEW_BYTES
            ),
        ));
    }
    let content = {
        use tokio::io::AsyncReadExt as _;
        let opened = oxo_flow_core::result::open_read_nofollow(&preview_path).map_err(|_| {
            err(
                StatusCode::NOT_FOUND,
                "NO_PREVIEW",
                "No dry-run preview for this run".into(),
            )
        })?;
        let file = tokio::fs::File::from_std(opened);
        let mut text = String::new();
        file.take(MAX_PREVIEW_BYTES)
            .read_to_string(&mut text)
            .await
            .map_err(|_| {
                err(
                    StatusCode::NOT_FOUND,
                    "NO_PREVIEW",
                    "No dry-run preview for this run".into(),
                )
            })?;
        text
    };
    let value: serde_json::Value = serde_json::from_str(&content).map_err(|e| {
        tracing::error!("Failed to parse preview file: {e}");
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PREVIEW_PARSE_ERROR",
            "Preview file unreadable".to_string(),
        )
    })?;
    Ok(Json(value))
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/protected-drift",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = ProtectedDriftResponse),
        (status = 404, description = "Error", body = ApiError),
        (status = 503, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/protected-drift — read-only protected-tree drift
/// preview (issue #935 CLI→web parity slice 3).
///
/// Diffs every `[engine] protected_data_trees` entry of the run's workflow
/// snapshot against the baseline manifest recorded in the run's checkpoint
/// (`.oxo-flow/checkpoint.json`), reusing the exact core machinery the CLI
/// detector drives (`snapshot_protected_tree` → `manifests_match` /
/// `manifest_changes` → `ManifestChange::describe`). The response shape
/// mirrors the CLI dry-run's `protected_tree_drift` object.
///
/// Read-only by contract: baselines are never persisted here (the CLI's
/// `run` gate adopts them; dry-run previews don't), so repeated calls are
/// stable. Trees without a baseline yet are counted in `new_trees` ("would
/// be baselined"), matching the dry-run narration. Note the preview reads
/// the tree as it exists NOW — like dry-run, it does not reserve the
/// verdict: files can still change between this call and the actual run.
///
/// A corrupt/unreadable checkpoint is surfaced as a `warnings` entry (not a
/// silent all-clear) — absent checkpoint = no baselines yet, corrupt
/// checkpoint = baselines exist but cannot be compared; the two must not
/// look the same.
pub async fn get_run_protected_drift(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<ProtectedDriftResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;
    let workdir = run.workdir.as_deref().unwrap_or("").to_string();

    // The protected trees are declared in the workflow's [engine] section —
    // read them from the workflow the run executed (resolved snapshot /
    // workdir sources; the host-only snapshot omitted staged includes and
    // does not even parse when a rule extends an included base).
    //
    // FAIL CLOSED (issue #1152 review, MEDIUM): an unreadable workflow means
    // the tracker cannot know what is protected, and the old
    // `.ok()`-then-empty path reported a clean `drifted_files: []` — a
    // silent fail-open on the one endpoint whose job is to warn about
    // protected data. Never present "no findings" for "could not read the
    // declaration".
    let Some(config) = load_run_workflow(&run.pipeline_snapshot, run.workdir.as_deref()) else {
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "WORKFLOW_UNREADABLE",
            "The run's workflow sources cannot be loaded, so its declared \
             protected_data_trees cannot be checked — refusing to report a clean \
             result"
                .into(),
        ));
    };
    let trees: Vec<String> = config
        .engine
        .as_ref()
        .map(|e| e.protected_data_trees().to_vec())
        .unwrap_or_default();
    if trees.is_empty() {
        return Ok(Json(ProtectedDriftResponse {
            drifted_files: Vec::new(),
            new_trees: 0,
            warnings: Vec::new(),
        }));
    }

    // Baselines live in the engine's checkpoint. Absent checkpoint (run
    // staged but not started, or a fresh workdir) = no baselines yet —
    // every existing tree then reports as new_trees, exactly the
    // before-first-run preview.
    let workdir_path = std::path::PathBuf::from(workdir);
    let ck_path = oxo_flow_core::executor::CheckpointState::default_path(&workdir_path);

    // Same loop contract as the CLI detector (run_preview.rs
    // `detect_protected_tree_drift`), minus the baseline recording — the
    // detector mutates `ck` on first observation, the web preview reports
    // the adoption instead (dry-run semantics: nothing persisted).
    // BTreeSet: deterministic order across calls regardless of config order.
    // The checkpoint read + full tree walk + hashing is bounded disk work on
    // a tree that can be large — run it on the blocking pool so a big tree
    // cannot stall a tokio worker (#268 item 4 pattern).
    let tree_set: std::collections::BTreeSet<String> = trees.into_iter().collect();
    let outcome = tokio::task::spawn_blocking(move || {
        let mut warnings: Vec<String> = Vec::new();
        // Chain-gated loader (workdir -> .oxo-flow -> leaf; issue #1520
        // fourth delta): a symlinked component refuses the read instead of
        // surfacing a victim's baselines.
        let ck = match checkpoint_status::load_web_checkpoint(std::path::Path::new(&workdir_path)) {
            Ok(Some(ck)) => ck,
            Ok(None) => oxo_flow_core::executor::CheckpointState::new(),
            Err(e) => {
                // Refused/unreadable checkpoint: baselines exist but
                // cannot be compared. Never present this as a clean
                // result — surface it (review finding, PR #941).
                tracing::warn!("checkpoint unreadable at {}: {e}", ck_path.display());
                warnings.push(format!(
                    "checkpoint unreadable ({}), treating as no baselines: {e}",
                    ck_path.display()
                ));
                oxo_flow_core::executor::CheckpointState::new()
            }
        };

        let mut drifted_files: Vec<String> = Vec::new();
        let mut new_trees = 0usize;
        // Belt and braces (issue #1764): never render an escaping baseline
        // key from an old checkpoint — skip it with a warning naming no key
        // (the key itself may be an absolute host path).
        for key in ck.protected_tree_baselines.keys() {
            if oxo_flow_core::config::resolve_protected_tree_path(&workdir_path, key).is_err() {
                warnings.push(
                    "checkpoint baseline with an invalid protected_data_trees key ignored \
                     (must be workdir-relative)"
                        .to_string(),
                );
            }
        }
        for tree in &tree_set {
            let rel = oxo_flow_core::config::normalize_protected_tree_entry(tree);
            if rel.is_empty() {
                warnings.push("protected_data_trees: empty path value ignored".to_string());
                continue;
            }
            let abs = match oxo_flow_core::config::resolve_protected_tree_path(&workdir_path, tree)
            {
                Ok(path) => path,
                Err(reason) => {
                    warnings.push(format!("protected_data_trees: {reason} — skipped"));
                    continue;
                }
            };
            match oxo_flow_core::executor::checkpoint::snapshot_protected_tree(&abs, &workdir_path)
            {
                Ok(Some(current)) => match ck.protected_tree_baselines.get(&rel) {
                    Some(recorded)
                        if oxo_flow_core::executor::checkpoint::manifests_match(
                            recorded, &current,
                        ) =>
                    {
                        // Baseline still matches — nothing to report.
                    }
                    Some(recorded) => {
                        for change in oxo_flow_core::executor::checkpoint::manifest_changes(
                            recorded, &current,
                        ) {
                            drifted_files.push(change.describe());
                        }
                    }
                    None => {
                        // First observation: the run gate would adopt this
                        // baseline; the preview only reports it.
                        new_trees += 1;
                    }
                },
                Ok(None) => {
                    // Tree does not exist yet: adoption deferred, nothing to
                    // preview.
                }
                Err(e) => {
                    warnings.push(format!("protected tree {rel}/ not readable: {e}"));
                }
            }
        }
        ProtectedDriftResponse {
            drifted_files,
            new_trees,
            warnings,
        }
    })
    .await;

    match outcome {
        Ok(response) => Ok(Json(response)),
        Err(e) => {
            tracing::error!("protected-drift preview join failed: {e}");
            Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DRIFT_PREVIEW_FAILED",
                "Protected-drift preview failed".to_string(),
            ))
        }
    }
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/ai-status",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/ai-status
pub async fn get_ai_status(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let _run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // The checkpoint reads are synchronous file I/O and this endpoint is
    // polled every 5s while the monitor tab is visible — run the combined
    // block on the blocking pool (#268 item 4). Issue #1520 OPT-06: the
    // parsed checkpoint / derived node vector and the metrics window come
    // from the poll cache, so the monitor re-runs on a cached parse but
    // still sees fresh data on the next checkpoint rewrite; the tail
    // excerpts stay in the cached items because the failure classification
    // consumes them (OPT-07 boundary).
    let workdir = _run.workdir.clone();
    let run_status = _run.status.clone();
    let (exec_nodes, metrics) = blocking_checkpoint_io(move || {
        let dir = workdir.clone().unwrap_or_default();
        let exec_nodes: oxo_flow_core::Result<Vec<NodeExecutionStatus>> =
            poll_cache::cached_node_statuses(std::path::Path::new(&dir), &run_status).map(
                |nodes| {
                    nodes
                        .items
                        .iter()
                        .map(|n| NodeExecutionStatus {
                            rule: n.rule.clone(),
                            status: n.status.to_string(),
                            duration_ms: n.duration_ms.map(|d| d as i64),
                            exit_code: n.exit_code,
                            started_at: n.started_at.clone(),
                            stderr_tail: n.stderr_tail.clone(),
                            stdout_tail: n.stdout_tail.clone(),
                        })
                        .collect()
                },
            );

        // Real telemetry (issue #82 P1-2): memory/CPU of the run's process
        // tree, sampled by the executor; the trend timeline travels in the
        // response alongside the derived analysis.
        let metrics = poll_cache::cached_metrics(std::path::Path::new(&dir));
        (exec_nodes, metrics)
    })
    .await;
    let exec_nodes = exec_nodes.map_err(checkpoint_load_err)?;
    let last = metrics.last();
    let host = crate::sys::get_host_resources();
    let resources = ResourceUsage {
        cpu_pct: last.and_then(|m| m["cpu_pct"].as_f64()).unwrap_or(0.0),
        memory_mb: last.and_then(|m| m["memory_mb"].as_f64()).unwrap_or(0.0),
        memory_pct: last
            .and_then(|m| m["memory_mb"].as_f64())
            .map(|mb| mb * 100.0 / host.total_memory_mb as f64)
            .unwrap_or(0.0),
        memory_total_mb: host.total_memory_mb as f64,
        disk_pct: 0.0,
        disk_mb: 0.0,
    };
    let status = monitor_agent::analyze_run_status(&exec_nodes, &resources);
    let mut payload = serde_json::json!(status);
    payload["timeline"] = serde_json::json!(metrics);

    Ok(Json(payload))
}

/// GET /api/runs/{id}/report
/// Build the deterministic report data from a run row — shared by the report
/// page, the Q&A, and the visualization endpoints so they all answer from
/// the SAME real data.
async fn build_report_for_run(
    run: &models::RunRow,
) -> crate::domains::ai::agents::types::ReportData {
    let pipeline_name = load_run_workflow(&run.pipeline_snapshot, run.workdir.as_deref())
        .map(|c| c.workflow.name.clone())
        .unwrap_or_else(|| "pipeline".into());

    // Recursive listing: nested products must reach the report page and the
    // AI narrative (issue #79 P1-08 — the narrative claimed "4 output files"
    // while the real products lived in subdirectories). Synchronous but
    // bounded walk → blocking pool (#268 item 4, web minor).
    let files: Vec<ReportFile> = match run.workdir.as_ref() {
        Some(wd) => {
            let wd = wd.clone();
            let workdir = std::path::PathBuf::from(&wd);
            tokio::task::spawn_blocking(move || {
                service::list_files_recursive(std::path::Path::new(&wd))
            })
            .await
            .unwrap_or_default()
            .into_iter()
            // P1-6 (#907): the engine's bookkeeping files sit at the workdir
            // root next to real products — counting `execution.log` /
            // `workflow.oxoflow` as outputs inflated "N output files" in the
            // narrative. (The /results browser still lists them on purpose:
            // users may want to open the log from there.)
            .filter(move |f| {
                let p = std::path::Path::new(&f.path);
                p != workdir.join("execution.log") && p != workdir.join("workflow.oxoflow")
            })
            .map(|f| ReportFile {
                path: f.path,
                name: f.name,
                size_bytes: f.size_bytes,
                is_dir: f.is_dir,
            })
            .collect()
        }
        None => Vec::new(),
    };

    // One shared diagnostics read supplies both the bounded log tail
    // (issue #710: the report agent summarizes trailing error context, not
    // the whole run log) and the checkpoint data behind the diagnostics
    // below — the same block `/diagnostics` and AI explain consume.
    let diagnostics_input = run
        .workdir
        .as_deref()
        .map(|workdir| read_diagnostics_input(Some(workdir), &run.status));
    let log_summary = diagnostics_input
        .as_ref()
        .map(|input| input.log.clone())
        .unwrap_or_default();

    // Failure context (issue #759): the report used to be status-blind —
    // a failed run's headline read "Pipeline completed" and Q&A answered
    // "No unexpected findings reported". Read the checkpoint directly
    // (not a hot path) for the structured failure data.
    let (run_status, failed_rules) = match run.workdir.as_deref() {
        Some(wd) => {
            let dir = std::path::Path::new(wd);
            // The shared chain gate refuses a symlinked workdir/.oxo-flow/
            // leaf (issue #1520 fourth delta).
            let ck = checkpoint_status::load_web_checkpoint(dir).ok().flatten();
            let failed = ck
                .as_ref()
                .map(|ck| {
                    ck.failed_rules
                        .iter()
                        // A stale failed entry whose when-verdict is false
                        // was gated off, not failed (#690) — not a failure
                        // to report.
                        .filter(|name| ck.when_verdicts.get(*name) != Some(&false))
                        .map(|name| {
                            let rec = ck.rule_runs.get(name);
                            crate::domains::ai::agents::types::FailedRuleInfo {
                                rule: name.clone(),
                                exit_code: rec.and_then(|r| r.exit_code),
                                stderr_tail: rec.and_then(|r| r.stderr_tail.clone()),
                                stdout_tail: rec.and_then(|r| r.stdout_tail.clone()),
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            (run.status.clone(), failed)
        }
        None => (run.status.clone(), Vec::new()),
    };

    // Wire the same diagnostics /api/runs/{id}/diagnostics computes
    // (issue #759), keeping the engine's structured pattern id (audit F2:
    // a joined string let the report substring-match rule names for "oom").
    let diagnostics: Vec<crate::domains::ai::agents::types::ReportDiagnostic> =
        match diagnostics_input {
            Some(input) => {
                // Report generation is infallible and already tolerates a
                // bad or missing checkpoint elsewhere in this fn, so a
                // checkpoint load failure degrades to empty diagnostics
                // rather than failing the whole report (issue #1520 OPT-05).
                let node_items = input.node_items.unwrap_or_default();
                let diag = service::diagnose_run(&node_items, &log_summary, &input.benchmarks);
                diag.failed_nodes
                    .iter()
                    .map(|n| crate::domains::ai::agents::types::ReportDiagnostic {
                        rule: n.rule.clone(),
                        error_pattern: n.error_pattern.clone(),
                        likely_cause: n.likely_cause.clone(),
                    })
                    .collect()
            }
            None => Vec::new(),
        };

    report_agent::generate_report(
        &pipeline_name,
        &files,
        &log_summary,
        &diagnostics,
        &run_status,
        failed_rules,
    )
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/report",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 404, description = "Error", body = ApiError),
    )
)]
pub async fn get_run_report(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    let report = build_report_for_run(&run).await;

    Ok(Json(serde_json::json!(report)))
}

#[utoipa::path(
    post,
    path = "/api/runs/{id}/report/ask",
    tag = "runs",
    request_body = ReportAskRequest,
    responses(
        (status = 200, description = "Success", body = String),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs/{id}/report/ask
pub async fn ask_report_question(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<ReportAskRequest>,
) -> ApiResult<String> {
    let question = req.question.as_deref().unwrap_or("what are the results");
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // Answer from the same deterministic report the report page shows.
    let report = build_report_for_run(&run).await;
    let answer = report_agent::answer_question(&report, question);
    Ok(Json(answer))
}

#[utoipa::path(
    post,
    path = "/api/runs/{id}/report/visualize",
    tag = "runs",
    request_body = ReportVisualizeRequest,
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs/{id}/report/visualize
pub async fn visualize_report(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<ReportVisualizeRequest>,
) -> ApiResult<serde_json::Value> {
    let chart_type = req.chart_type.as_deref().unwrap_or("volcano");
    // Audit F8b: an unknown `type` used to be echoed into a 200 chart spec.
    if !service::REPORT_CHART_TYPES.contains(&chart_type) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_CHART_TYPE",
            format!(
                "unknown chart type '{chart_type}' — supported: {}",
                service::REPORT_CHART_TYPES.join(", ")
            ),
        ));
    }
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // Real data sources: the run's file tree, or per-rule timings from the
    // engine's checkpoint. No canned rows.
    let report = build_report_for_run(&run).await;
    let data: Vec<serde_json::Value> = if chart_type == "files" {
        report
            .file_tree
            .iter()
            .map(|f| serde_json::json!({"name": f.name, "size_bytes": f.size_bytes}))
            .collect()
    } else {
        checkpoint_status::load_node_statuses(
            std::path::Path::new(run.workdir.as_deref().unwrap_or("")),
            &run.status,
        )
        .map_err(checkpoint_load_err)?
        .into_iter()
        .map(|n| {
            serde_json::json!({
                "rule": n.rule,
                "duration_secs": n.duration_ms.map(|d| d as f64 / 1000.0).unwrap_or(0.0),
            })
        })
        .collect()
    };

    let plot_json = serde_json::json!({
        "chart_type": chart_type,
        "title": format!("{chart_type} chart"),
        "spec": if chart_type == "files" {
            serde_json::json!({
                "mark": "bar",
                "encoding": {
                    "x": {"field": "name", "type": "nominal", "title": "File"},
                    "y": {"field": "size_bytes", "type": "quantitative", "title": "Bytes"},
                }
            })
        } else {
            serde_json::json!({
                "mark": "bar",
                "encoding": {
                    "x": {"field": "rule", "type": "nominal", "title": "Rule"},
                    "y": {"field": "duration_secs", "type": "quantitative", "title": "Seconds"},
                }
            })
        },
        "data": data,
    });

    Ok(Json(plot_json))
}

// ---------------------------------------------------------------------------
// CLI command exposure (issue #81): clean and checkpoint-resume were CLI
// high-frequency commands with no web equivalent.
// ---------------------------------------------------------------------------

#[utoipa::path(
    post,
    path = "/api/runs/{id}/clean",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 404, description = "Error", body = ApiError),
        (status = 409, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs/{id}/clean — run the CLI's `clean` against the run's
/// workdir (chunk files + stale state). Quick, synchronous, output echoed.
///
/// Terminal-only and never overridable from the web (#1766): a non-terminal
/// run answers `409 RUN_NOT_TERMINAL`, and so does a terminal run whose
/// workdir is currently held by another live run (a retry /
/// resume-checkpoint / apply-repair successor) or by a live non-web
/// `oxo-flow` process (`WorkdirLock`). The spawned CLI still receives
/// `--force` because without it `clean` is a dry-run; the guards above are
/// what make the deletion safe, and a lock refusal the CLI reports anyway
/// (the race between the pre-checks and the spawn) maps to the same `409`.
pub async fn clean_run(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    let user = current_user::resolve(authenticated.as_ref());
    // Clean deletes files in the run workdir — mutator-gate it like
    // cancel/delete; a viewer must never reach `clean`.
    require_run_mutator(&user)?;
    let backend = get_backend()?;
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // A run that is still executing has nothing to clean, and `clean`
    // deletes the workflow's declared outputs — running it on a live run
    // would pull the outputs out from under the executor.
    if !models::is_terminal_run_status(&run.status) {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_TERMINAL",
            format!(
                "Run {id} is still {} — wait for it to finish (or cancel it) before cleaning",
                run.status
            ),
        ));
    }

    let workdir = run.workdir.ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "NO_WORKDIR",
            "Run has no workdir".into(),
        )
    })?;

    // Retry / resume-checkpoint / apply-repair successors reuse the
    // predecessor's workdir, so a terminal run can share its workdir with a
    // LIVE successor. The admission guard allows that (only one live run per
    // workdir), which means the terminal row alone is not enough: ask the
    // storage layer whether another live run occupies the same workdir.
    let live_successor = backend
        .live_run_for_workdir(&workdir, &id)
        .await
        .map_err(|e| db_err(format!("DB error checking live runs for workdir: {e}")))?;
    if let Some(successor) = live_successor {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_TERMINAL",
            format!(
                "another run ({successor}) is still active in run {id}'s workdir — wait for \
                 it to finish (or cancel it) before cleaning"
            ),
        ));
    }

    // The DB check only covers web-created runs. A CLI `oxo-flow run` holds
    // the workdir's advisory flock instead, so probe it too (#1766). Best
    // effort (the lock is advisory and races the spawn); the CLI lock
    // refusal below is the backstop. The probe is blocking `fs2` file I/O,
    // so keep it off the async worker.
    let workdir_for_probe = workdir.clone();
    let locked_by_process = blocking_checkpoint_io(move || {
        oxo_flow_core::executor::WorkdirLock::is_locked(std::path::Path::new(&workdir_for_probe))
    })
    .await;
    if locked_by_process {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_TERMINAL",
            format!(
                "run {id}'s workdir is locked by an active oxo-flow process — wait for it to \
                 finish before cleaning"
            ),
        ));
    }

    let bin = crate::executor::find_oxo_flow_binary();
    let workflow = std::path::Path::new(&workdir).join("workflow.oxoflow");
    let mut cmd = tokio::process::Command::new(bin);
    // `--force` is required: without it the CLI `clean` defaults to a
    // dry-run listing. The pre-checks above are the safety guard.
    cmd.arg("clean")
        .arg(&workflow)
        .arg("--workdir")
        .arg(&workdir)
        .arg("--force");
    let output = run_bounded(cmd, CLEAN_TIMEOUT, CLEAN_OUTPUT_CAP_BYTES)
        .await
        .map_err(|e| {
            tracing::error!("clean subprocess failed for run {id}: {e}");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "CLEAN_ERROR",
                "Failed to run clean".to_string(),
            )
        })?;
    // Backstop for the race between the pre-checks and the spawn: a CLI
    // `run` acquired the workdir lock in that window. The CLI reports the
    // locked workdir on stderr ("another oxo-flow run is active..."); answer
    // the same structured 409 instead of a 200 with a non-zero exit code.
    if output.status != Some(0) && cli_reported_locked_workdir(&output) {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_TERMINAL",
            format!(
                "run {id}'s workdir is locked by an active oxo-flow process — wait for it to \
                 finish before cleaning"
            ),
        ));
    }
    Ok(Json(serde_json::json!({
        "run_id": id,
        "exit_code": output.status,
        "stdout": output.stdout.lines().last().unwrap_or(""),
        "stderr": output.stderr.lines().last().unwrap_or(""),
    })))
}

/// Whether a failed `clean` subprocess refused because the workdir lock is
/// held. The CLI's lock refusal text (`clean.rs` and `OxoFlowError::
/// WorkdirLocked`'s hint) contains this phrase; the check is case-insensitive
/// so a leading label or ANSI coloring cannot hide it.
const CLI_WORKDIR_LOCK_REFUSAL: &str = "another oxo-flow run is active";

fn cli_reported_locked_workdir(output: &BoundedOutput) -> bool {
    let needle = CLI_WORKDIR_LOCK_REFUSAL.to_lowercase();
    output.stderr.to_lowercase().contains(&needle) || output.stdout.to_lowercase().contains(&needle)
}

/// Hard limit on the `clean` subprocess. It walks and deletes a run workdir;
/// a stuck CLI (network filesystem, huge tree) must not hold the request —
/// and its connection — open forever.
const CLEAN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
/// Per-stream capture cap. The response only surfaces the last line, but the
/// pipes were previously unbounded (a chatty CLI could buffer gigabytes).
const CLEAN_OUTPUT_CAP_BYTES: u64 = 64 * 1024;

/// A finished subprocess with its captured (capped) output.
#[derive(Debug)]
struct BoundedOutput {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Read at most `cap` bytes into `sink`, then discard the remainder so a
/// child writing past the cap can never block on a full pipe.
async fn capture_capped<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    cap: u64,
    sink: &mut Vec<u8>,
) -> std::io::Result<()> {
    use tokio::io::AsyncReadExt;

    {
        let mut limited = reader.take(cap);
        limited.read_to_end(sink).await?;
    }
    tokio::io::copy(reader, &mut tokio::io::sink()).await?;
    Ok(())
}

/// Run `cmd` with a hard timeout and a per-stream byte cap.
///
/// Output past the cap is drained and discarded (memory stays bounded), so
/// the child still exits normally and its status is real; on timeout the
/// child is killed (`kill_on_drop`) and the call reports it.
async fn run_bounded(
    mut cmd: tokio::process::Command,
    timeout: std::time::Duration,
    cap: u64,
) -> Result<BoundedOutput, String> {
    cmd.stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    let mut child = cmd.spawn().map_err(|e| format!("failed to start: {e}"))?;
    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| "no stdout pipe".to_string())?;
    let mut stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| "no stderr pipe".to_string())?;

    let run = async move {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let (out_res, err_res, status) = tokio::join!(
            capture_capped(&mut stdout_pipe, cap, &mut out),
            capture_capped(&mut stderr_pipe, cap, &mut err),
            child.wait(),
        );
        out_res.map_err(|e| format!("stdout read failed: {e}"))?;
        err_res.map_err(|e| format!("stderr read failed: {e}"))?;
        let status = status.map_err(|e| format!("wait failed: {e}"))?;
        Ok::<_, String>(BoundedOutput {
            status: status.code(),
            stdout: String::from_utf8_lossy(&out).into_owned(),
            stderr: String::from_utf8_lossy(&err).into_owned(),
        })
    };

    match tokio::time::timeout(timeout, run).await {
        Ok(result) => result,
        Err(_) => Err(format!(
            "timed out after {}s (process killed)",
            timeout.as_secs()
        )),
    }
}

/// Hard limit on the `verify-data` subprocess. Unlike `clean`, the audit
/// streams an md5 over EVERY file in the tree — a multi-GiB delivery on
/// spinning storage plausibly takes minutes; 10 minutes keeps the bound
/// generous without ever wedging a connection forever.
const VERIFY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);
/// Per-stream capture cap for `verify-data --json`. The JSON document is
/// one entry per file; 4 MiB covers ~30k entries and anything beyond it
/// means the caller staged a sidecar far too large for a synchronous
/// request anyway.
const VERIFY_OUTPUT_CAP_BYTES: u64 = 4 * 1024 * 1024;

#[utoipa::path(
    post,
    path = "/api/data/verify",
    tag = "data",
    request_body = VerifyDataRequest,
    responses(
        (status = 200, description = "Audit finished — findings are in the body", body = VerifyDataResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 500, description = "Error", body = ApiError),
    )
)]
/// POST /api/data/verify — audit a workspace-relative data tree against a
/// vendor md5 sidecar (issue #935 P2, web slice of the CLI's
/// `verify-data` command).
///
/// The tree is sandboxed to the acting user's workspace (#521 vocabulary —
/// same containment as `/api/data/analyze`); the sidecar arrives inline and
/// is staged to a temp file for the CLI subprocess. HTTP 200 carries the
/// audit findings (anomalies are data, not errors); 4xx/5xx is reserved for
/// bad requests and infrastructure failures.
pub async fn verify_data(
    authenticated: Option<Extension<CurrentUser>>,
    ApiJson(req): ApiJson<VerifyDataRequest>,
) -> ApiResult<VerifyDataResponse> {
    let user = current_user::resolve(authenticated.as_ref());

    // Containment: the tree must resolve inside the acting user's
    // workspace root (absolute paths, `..`, trailing slash → 400).
    let tree_abs = crate::workspace::resolve_user_scoped_path(&user.id, &req.tree)
        .map_err(|e| err(StatusCode::BAD_REQUEST, "INVALID_TREE", e))?;
    if !tree_abs.is_dir() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_TREE",
            format!("tree '{}' does not exist or is not a directory", req.tree),
        ));
    }
    if req.md5_content.trim().is_empty() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_SIDECAR",
            "md5_content is empty — provide the vendor sidecar text".into(),
        ));
    }

    // Stage the inline sidecar for the CLI (`--from` takes a path, not
    // stdin). The temp file lives OUTSIDE the tree, so the CLI's own
    // sidecar-self exclusion never even triggers.
    let sidecar_dir = tempfile::tempdir().map_err(|e| {
        tracing::error!("failed to stage verify-data sidecar tempdir: {e}");
        internal_verify_error("failed to stage sidecar".to_string())
    })?;
    let sidecar_path = sidecar_dir.path().join("md5.txt");
    tokio::fs::write(&sidecar_path, &req.md5_content)
        .await
        .map_err(|e| {
            tracing::error!("failed to write verify-data sidecar file: {e}");
            internal_verify_error("failed to stage sidecar".to_string())
        })?;

    let bin = crate::executor::find_oxo_flow_binary();
    let mut cmd = tokio::process::Command::new(bin);
    cmd.arg("verify-data")
        .arg(&tree_abs)
        .arg("--from")
        .arg(&sidecar_path)
        .arg("--json");
    let output = run_bounded(cmd, VERIFY_TIMEOUT, VERIFY_OUTPUT_CAP_BYTES)
        .await
        .map_err(|e| {
            tracing::error!("verify-data subprocess failed: {e}");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "VERIFY_ERROR",
                "Failed to run verify-data".to_string(),
            )
        })?;

    // Exit policy mirrors the CLI: 0 = clean, 1 =
    // anomalies found (that is the audit's product, not a failure). An
    // empty sidecar never reaches the CLI (rejected above). Any
    // other exit is an infrastructure error with stderr context. The CLI
    // also exits 1 for hard input errors (e.g. a malformed sidecar line),
    // which it reports on stderr with an EMPTY stdout — distinguish that
    // from a findings document so a client-input error is not masked as a
    // 500 that invites a retry which can never succeed.
    let doc: serde_json::Value = match output.status {
        Some(1) if output.stdout.trim().is_empty() => {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "INVALID_SIDECAR",
                format!(
                    "verify-data rejected the input: {}",
                    output.stderr.lines().last().unwrap_or("unknown error"),
                ),
            ));
        }
        Some(0) | Some(1) => serde_json::from_str(&output.stdout).map_err(|e| {
            tracing::error!(
                "verify-data produced unparseable JSON (exit {:?}): {e} — stderr: {}",
                output.status,
                output.stderr.lines().last().unwrap_or(""),
            );
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "VERIFY_ERROR",
                "verify-data produced unparseable JSON".to_string(),
            )
        })?,
        other => {
            tracing::error!(
                "verify-data exited unexpectedly ({other:?}): {}",
                output.stderr.lines().last().unwrap_or(""),
            );
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "VERIFY_ERROR",
                "verify-data exited unexpectedly".to_string(),
            ));
        }
    };

    // Shape-check the CLI document (args were ours, but the binary can be
    // a stale PATH fallback — degrade loudly, never lie to the caller).
    let entries: Vec<VerifyDataEntry> = doc
        .get("entries")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .ok_or_else(|| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "VERIFY_ERROR",
                "verify-data output missing 'entries' — is OXO_FLOW_BIN pointing at an up-to-date binary?"
                    .to_string(),
            )
        })?;
    let count = |key: &str| -> usize {
        doc.get(key)
            .and_then(|v| v.as_u64())
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0)
    };
    let (matched, mismatched, missing, extra) = (
        count("matched"),
        count("mismatched"),
        count("missing"),
        count("extra"),
    );
    // The CLI guarantees every entry lands in exactly one bucket; a document
    // whose counts do not add up is a stale/incompatible binary, not an
    // audit result. Same degrade-loudly policy as the entries check above.
    if matched + mismatched + missing + extra != entries.len() {
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "VERIFY_ERROR",
            format!(
                "verify-data counts (matched {matched} + mismatched {mismatched} + missing {missing} + extra {extra}) do not sum to entries.len() ({}) — is OXO_FLOW_BIN pointing at an up-to-date binary?",
                entries.len(),
            ),
        ));
    }
    let resp = VerifyDataResponse {
        tree: req.tree,
        matched,
        mismatched,
        missing,
        extra,
        entries,
        note: doc.get("note").and_then(|v| v.as_str()).map(String::from),
    };
    // Temp sidecar is dropped with `sidecar_dir` (it lives outside the
    // tree, so no cleanup inside it is needed).
    drop(sidecar_dir);
    Ok(Json(resp))
}

/// Internal-server-error helper for the verify-data handler (the two
/// error branches above share code/message shape).
fn internal_verify_error(message: String) -> (StatusCode, Json<ApiError>) {
    err(StatusCode::INTERNAL_SERVER_ERROR, "VERIFY_ERROR", message)
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/provenance-verify",
    tag = "runs",
    responses(
        (status = 200, description = "Verification finished — drift findings are in the body", body = ProvenanceVerifyResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Error", body = ApiError),
        (status = 500, description = "Error", body = ApiError),
        (status = 503, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/provenance-verify — re-hash a run's recorded output
/// checksums via the CLI's `provenance verify` (issue #276, web surface).
///
/// Read-only: the CLI subprocess is spawned with the run's checkpoint in
/// read mode only — it never mutates the checkpoint. The response mirrors
/// the CLI's `--json` document with entries flattened to the top level
/// (no `verify` wrapper); `ok` is
/// false exactly when the CLI would exit 1 (mismatched or missing > 0).
/// HTTP 200 carries drift findings — like verify-data, drift is data, not
/// an error; HTTP errors are reserved for a missing run, infrastructure
/// failures, and unparseable CLI output.
///
/// A run spawned without `provenance: true` has no recorded checksums — the
/// CLI reports that as a `note` (with `matched` = 0), which this endpoint
/// forwards verbatim.
pub async fn verify_run_provenance(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<ProvenanceVerifyResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    let workdir = run.workdir.clone().ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "NO_WORKDIR",
            "Run has no workdir".into(),
        )
    })?;
    // The SHARED chain gate (workdir -> .oxo-flow -> leaf) refuses any
    // symlinked component before the path is handed to the CLI subprocess
    // (issue #1520 fourth delta). A stat-then-exec race on a LIVE run
    // remains the documented residual of shell-out readers.
    let checkpoint = std::path::Path::new(&workdir)
        .join(".oxo-flow")
        .join("checkpoint.json");
    match checkpoint_status::checkpoint_chain_metadata(std::path::Path::new(&workdir)) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return Err(err(
                StatusCode::NOT_FOUND,
                "NO_CHECKPOINT",
                format!("No checkpoint at {}", checkpoint.display()),
            ));
        }
        Err(e) => return Err(checkpoint_load_err(e)),
    }

    // Top-level `--json` (a global flag before the subcommand) drives the
    // machine-readable document on stdout; the human report stays on
    // stderr. Checksums are re-hashed over every recorded output — the
    // same bounded-disk-work shape as verify-data, so reuse its timeout and
    // capture cap.
    let bin = crate::executor::find_oxo_flow_binary();
    let mut cmd = tokio::process::Command::new(bin);
    cmd.arg("--json")
        .arg("provenance")
        .arg("verify")
        .arg(&checkpoint);
    let output = run_bounded(cmd, VERIFY_TIMEOUT, VERIFY_OUTPUT_CAP_BYTES)
        .await
        .map_err(|e| {
            tracing::error!("provenance verify subprocess failed: {e}");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "PROVENANCE_VERIFY_ERROR",
                "Failed to run provenance verify".to_string(),
            )
        })?;

    // Exit policy mirrors the CLI: 0 = all matched (or the empty-checksum
    // fallbacks, which print a note document and exit 0), 1 = drift found
    // (mismatched or missing > 0) — that is the finding, not a failure. The
    // CLI also exits 1 for unreadable/unparseable checkpoints with an EMPTY
    // stdout — map that to a 400 so a caller-input problem is not masked as
    // a retryable 500.
    let doc: serde_json::Value = match output.status {
        Some(1) if output.stdout.trim().is_empty() => {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "INVALID_CHECKPOINT",
                format!(
                    "provenance verify rejected the checkpoint: {}",
                    output.stderr.lines().last().unwrap_or("unknown error"),
                ),
            ));
        }
        Some(0) | Some(1) => serde_json::from_str(&output.stdout).map_err(|e| {
            tracing::error!("provenance verify produced unparseable JSON: {e}");
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "PROVENANCE_VERIFY_ERROR",
                "provenance verify produced unparseable JSON".to_string(),
            )
        })?,
        other => {
            tracing::error!(
                "provenance verify exited unexpectedly ({other:?}): {}",
                output.stderr.lines().last().unwrap_or(""),
            );
            return Err(err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "PROVENANCE_VERIFY_ERROR",
                "provenance verify exited unexpectedly".to_string(),
            ));
        }
    };

    // Shape-check the CLI document — entries are NESTED under "verify"
    // (unlike verify-data's flat document). Args were ours, but the binary
    // can be a stale PATH fallback — degrade loudly, never lie.
    let verify = doc.get("verify").ok_or_else(|| {
        err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PROVENANCE_VERIFY_ERROR",
            "provenance verify output missing 'verify' section — is OXO_FLOW_BIN pointing at an up-to-date binary?"
                .to_string(),
        )
    })?;
    let entries: Vec<ProvenanceVerifyEntry> = verify
        .get("entries")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .ok_or_else(|| {
            err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "PROVENANCE_VERIFY_ERROR",
                "provenance verify output missing 'verify.entries' — is OXO_FLOW_BIN pointing at an up-to-date binary?"
                    .to_string(),
            )
        })?;
    let count = |key: &str| -> usize {
        verify
            .get(key)
            .and_then(|v| v.as_u64())
            .and_then(|v| usize::try_from(v).ok())
            .unwrap_or(0)
    };
    let (matched, mismatched, missing, cleaned) = (
        count("matched"),
        count("mismatched"),
        count("missing"),
        count("cleaned"),
    );
    // The CLI guarantees every entry lands in exactly one bucket; a document
    // whose counts do not add up is a stale/incompatible binary, not an
    // audit result. Same degrade-loudly policy as the entries check above.
    if matched + mismatched + missing + cleaned != entries.len() {
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "PROVENANCE_VERIFY_ERROR",
            format!(
                "provenance verify counts (matched {matched} + mismatched {mismatched} + missing {missing} + cleaned {cleaned}) do not sum to entries.len() ({}) — is OXO_FLOW_BIN pointing at an up-to-date binary?",
                entries.len(),
            ),
        ));
    }
    let note = verify
        .get("note")
        .and_then(|v| v.as_str())
        .map(String::from);
    // Workflow-file re-hash verdict (issue #1350): absent (JSON null) for
    // legacy checkpoints that record no content digest. A `changed` verdict
    // is a drift finding on the same footing as output checksum drift —
    // the CLI exits 1 for it, so `ok` must not say otherwise.
    let workflow_content_check: Option<ProvenanceWorkflowContentCheck> = verify
        .get("workflow_content_check")
        .filter(|v| !v.is_null())
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let workflow_content_drift = workflow_content_check
        .as_ref()
        .is_some_and(|c| c.status == "changed");
    Ok(Json(ProvenanceVerifyResponse {
        checkpoint: checkpoint.display().to_string(),
        matched,
        mismatched,
        missing,
        cleaned,
        entries,
        note,
        workflow_content_check,
        // Mirror the CLI exit policy: drift found = not ok.
        ok: mismatched == 0 && missing == 0 && !workflow_content_drift,
    }))
}

#[utoipa::path(
    post,
    path = "/api/runs/{id}/resume-checkpoint",
    tag = "runs",
    request_body = ResumeCheckpointRequest,
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs/{id}/resume-checkpoint — resume an unfinished run from
/// its checkpoint via the CLI's `resume` command, recorded as a NEW run
/// (the same pattern as retry).
pub async fn resume_checkpoint(
    authenticated: Option<Extension<CurrentUser>>,
    limiter: Option<Extension<Arc<RunRateLimiter>>>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<ResumeCheckpointRequest>,
) -> ApiResult<serde_json::Value> {
    let user = current_user::resolve(authenticated.as_ref());
    let backend = get_backend()?;
    require_run_mutator(&user)?;
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // A checkpoint resume spawns a REAL run — same budgets as create_run
    // and retry (#519). The quota admission (durable, atomic) runs right
    // before the run-row claim below, resolved from the workflow the run
    // executed rather than the host-only snapshot (issue #1152 review,
    // MEDIUM).
    let quota_usage = quota_usage_for_run(&run);
    check_run_rate_limit(limiter.as_ref().map(|Extension(l)| &**l), &user.id)?;

    // The resume spawns a second CLI into the SAME workdir; an active run
    // would put two CLIs on one checkpoint concurrently — the exact hazard
    // retry_run guards against. Only terminal runs can be resumed
    // (audit #661).
    if matches!(run.status.as_str(), "running" | "queued" | "paused") {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_TERMINAL",
            format!(
                "Run {id} is still {} — wait for it to finish (or cancel it) before resuming from its checkpoint",
                run.status
            ),
        ));
    }

    let workdir = run.workdir.clone().ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "NO_WORKDIR",
            "Run has no workdir".into(),
        )
    })?;

    let checkpoint = std::path::Path::new(&workdir)
        .join(".oxo-flow")
        .join("checkpoint.json");
    if !checkpoint.exists() {
        return Err(err(
            StatusCode::NOT_FOUND,
            "NO_CHECKPOINT",
            format!("No checkpoint at {}", checkpoint.display()),
        ));
    }
    let jobs = req.max_jobs.unwrap_or(1) as usize;

    // New run row; same workdir so the resume continues in place.
    let new_run_id = uuid::Uuid::new_v4().to_string();
    let now = now_iso();
    let new_run = models::RunRow {
        id: new_run_id.clone(),
        user_id: user.id.clone(),
        pipeline_id: run.pipeline_id.clone(),
        pipeline_snapshot: run.pipeline_snapshot.clone(),
        workflow_name: run.workflow_name.clone(),
        status: "queued".to_string(),
        phase: "resuming".to_string(),
        dry_run: run.dry_run,
        pid: None,
        workdir: Some(workdir.clone()),
        // The resume subcommand has no --arg passthrough surface in
        // spawn_background_run_with_args; the checkpointed workflow in the
        // workdir already carries the original run's baked configuration.
        config_overrides: None,
        artifacts_incomplete: None,
        // The spawned CLI `resume` re-attaches through the checkpoint's
        // recorded cluster profile when one exists (issue #1427), but the web
        // layer itself submits no cluster job, so this row carries no web
        // cluster-domain routing fact (issue #1257 / audit RB-05).
        cluster_id: None,
        started_at: None,
        finished_at: None,
        created_at: now.clone(),
    };
    // RB-09 (#1133): atomic durable admission before the claim.
    admit_spawn_budget(backend.as_ref(), &new_run_id, &user.id, quota_usage).await?;

    // Same TOCTOU as retry_run: claim the admission scope atomically at
    // insert (pipeline for saved-pipeline runs, workdir otherwise).
    let claim = claim_run_row(backend.as_ref(), &new_run).await;
    match claim {
        Ok(true) => {}
        Ok(false) => {
            release_spawn_budget(backend.as_ref(), &new_run_id).await;
            return Err(err(
                StatusCode::CONFLICT,
                "RUN_NOT_TERMINAL",
                format!(
                    "another run is already active for this {} — wait for it to \
                     finish (or cancel it) before resuming run {id}",
                    if new_run.pipeline_id.is_some() {
                        "saved pipeline"
                    } else {
                        "workdir"
                    }
                ),
            ));
        }
        Err(e) => {
            release_spawn_budget(backend.as_ref(), &new_run_id).await;
            return Err(db_err(format!("DB error inserting resume run: {e}")));
        }
    }

    // Claim-time lease guard (issue #1402 review): covers the window before
    // the spawn task starts; the spawn task takes ownership.
    let run_monitor = crate::infra::run_lease::RunMonitorGuard::new(new_run_id.clone());

    let args: Vec<std::ffi::OsString> = vec![
        "resume".into(),
        checkpoint.into_os_string(),
        "--workdir".into(),
        workdir.clone().into(),
        "-j".into(),
        jobs.to_string().into(),
    ];
    crate::executor::spawn_background_run_with_args(
        new_run_id.clone(),
        user.id.clone(),
        "none".to_string(),
        "local".to_string(),
        Some(std::path::PathBuf::from(workdir)),
        crate::executor::RunInvocation {
            cli_args: args,
            memory_limit_mb: quota_usage.1,
            monitor: run_monitor,
        },
    );

    Ok(Json(serde_json::json!({
        "run_id": new_run_id,
        "resumed_from": id,
        "max_jobs": jobs,
    })))
}

#[utoipa::path(
    post,
    path = "/api/runs/{id}/apply-repair",
    tag = "runs",
    request_body = ApplyRepairRequest,
    responses(
        (status = 200, description = "Repair apply-and-verify run created", body = ApplyRepairResponse),
        (status = 400, description = "Error", body = ApiError),
        (status = 404, description = "Error", body = ApiError),
        (status = 409, description = "Error", body = ApiError),
    )
)]
/// POST /api/runs/{id}/apply-repair — apply a REVIEWED repair patch to a
/// failed run's workflow (issue #1302, ROADMAP 12.3 remediation continuity).
///
/// Contract (the smallest honest one):
///
/// - `run_id` must be a terminal FAILED run with a workdir and a checkpoint:
///   the CLI apply path re-attempts the workflow, applies the reviewed patch
///   only when a rule fails again, and verifies it with one bounded
///   `--resume-failed` rerun. On a completed run there is nothing to repair;
///   on an active run a second CLI would race the checkpoint (same hazard
///   retry/resume guard).
/// - `patch` is a WHOLE workflow document (the exact shape the CLI's
///   `apply_fix` writes). The web layer validates it parses as a workflow
///   through the SHARED core parser (`400 INVALID_PATCH` otherwise) but
///   NEVER writes the workflow itself — the patch is staged as a file and
///   the spawned CLI's apply path (`validate_fix` -> archive -> atomic
///   write) is the only workflow mutator, so a patch that would drop rules
///   or sections is refused by the same gate the CLI surface uses, never
///   blind-written.
/// - The spawn is a REAL run and pays the same budgets as create/retry
///   (rate limiter, durable quota admission, atomic workdir/pipeline claim).
///   It reuses the predecessor run's workdir — the checkpoint-driven
///   semantics the CLI apply path expects — exactly like retry and
///   resume-checkpoint, the only two other paths allowed to continue a
///   predecessor's workdir.
/// - The `REPAIR_APPLIED` / `REPAIR_RERUN_*` outcome is produced DURING the
///   spawned run (the verification rerun executes real rules), so this
///   endpoint returns the new run handle; the record itself is read from the
///   checkpoint via `GET /api/runs/{run_id}/repair`.
pub async fn apply_repair_run(
    authenticated: Option<Extension<CurrentUser>>,
    limiter: Option<Extension<Arc<RunRateLimiter>>>,
    Path(id): Path<String>,
    ApiJson(req): ApiJson<ApplyRepairRequest>,
) -> ApiResult<ApplyRepairResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    // Applying a repair rewrites the workflow snapshot and spawns a real
    // run — mutate-gated like create/retry/cancel (viewers are read-only).
    require_run_mutator(&user)?;
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    // An active run would put two CLIs on one checkpoint concurrently (the
    // exact hazard retry_run guards against) — only terminal runs proceed.
    if matches!(run.status.as_str(), "running" | "queued" | "paused") {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_TERMINAL",
            format!(
                "Run {id} is still {} — wait for it to finish (or cancel it) before applying a repair",
                run.status
            ),
        ));
    }
    // The CLI apply path applies the reviewed patch when a rule FAILS during
    // the re-attempt and verifies it with a resume-failed rerun. A completed
    // run has nothing to repair (the re-attempt would skip everything and
    // never reach the apply branch); a cancelled run keeps the user's last
    // word — retry it first if a repair is genuinely wanted.
    if run.status != "failed" {
        return Err(err(
            StatusCode::CONFLICT,
            "RUN_NOT_FAILED",
            format!(
                "apply-repair targets a failed run — run {id} is {} and has nothing to repair",
                run.status
            ),
        ));
    }

    let workdir = run.workdir.clone().ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "NO_WORKDIR",
            "Run has no workdir".into(),
        )
    })?;

    let checkpoint = std::path::Path::new(&workdir)
        .join(".oxo-flow")
        .join("checkpoint.json");
    if !checkpoint.exists() {
        return Err(err(
            StatusCode::NOT_FOUND,
            "NO_CHECKPOINT",
            format!("No checkpoint at {}", checkpoint.display()),
        ));
    }

    // Pre-flight only: the patch must parse as a workflow through the SAME
    // core parser the CLI apply branch runs first. The deeper shape gate
    // (rules/sections must survive) is the CLI's `validate_fix` at apply
    // time — the single source of truth the web layer deliberately does not
    // mirror. A patch that passes here but fails there fails the spawned
    // run visibly instead of mutating the workflow.
    if let Err(e) = oxo_flow_core::config::WorkflowConfig::parse(&req.patch) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_PATCH",
            format!("patch is not a valid workflow document: {e}"),
        ));
    }

    // The apply-and-verify spawn is a REAL run — same budgets as
    // create/retry (#519): rate limiter, durable quota admission, claim.
    let quota_usage = quota_usage_for_run(&run);
    check_run_rate_limit(limiter.as_ref().map(|Extension(l)| &**l), &user.id)?;

    let new_run_id = uuid::Uuid::new_v4().to_string();
    let now = now_iso();
    // The original run's config overrides are replayed (same rule as retry,
    // PR #930 NIT-8): the re-attempt must re-derive the same config — and
    // therefore the same rule fingerprints — or the repair would invalidate
    // every config-referencing rule.
    let repair_overrides: Vec<String> = run
        .config_overrides
        .as_deref()
        .and_then(|json| serde_json::from_str(json).ok())
        .unwrap_or_default();
    let new_run = models::RunRow {
        id: new_run_id.clone(),
        user_id: user.id.clone(),
        pipeline_id: run.pipeline_id.clone(),
        pipeline_snapshot: run.pipeline_snapshot.clone(),
        workflow_name: run.workflow_name.clone(),
        status: "queued".to_string(),
        phase: "repairing".to_string(),
        dry_run: run.dry_run,
        pid: None,
        workdir: Some(workdir.clone()),
        config_overrides: run.config_overrides.clone(),
        artifacts_incomplete: None,
        // The repair re-executes locally, so the new row carries no cluster
        // routing fact (issue #1257 / audit RB-05).
        cluster_id: None,
        started_at: None,
        finished_at: None,
        created_at: now.clone(),
    };
    // RB-09 (#1133): atomic durable admission before the claim.
    admit_spawn_budget(backend.as_ref(), &new_run_id, &user.id, quota_usage).await?;

    // Same TOCTOU as retry/resume: claim the admission scope atomically at
    // insert (pipeline for saved-pipeline runs, workdir otherwise).
    let claim = claim_run_row(backend.as_ref(), &new_run).await;
    match claim {
        Ok(true) => {}
        Ok(false) => {
            release_spawn_budget(backend.as_ref(), &new_run_id).await;
            return Err(err(
                StatusCode::CONFLICT,
                "RUN_NOT_TERMINAL",
                format!(
                    "another run is already active for this {} — wait for it to \
                     finish before applying a repair to run {id}",
                    if new_run.pipeline_id.is_some() {
                        "saved pipeline"
                    } else {
                        "workdir"
                    }
                ),
            ));
        }
        Err(e) => {
            release_spawn_budget(backend.as_ref(), &new_run_id).await;
            return Err(db_err(format!(
                "DB error inserting apply-repair run {new_run_id}: {e}"
            )));
        }
    }

    // Claim-time lease guard (issue #1402 review): covers patch staging and
    // the window before the spawn task starts.
    let run_monitor = crate::infra::run_lease::RunMonitorGuard::new(new_run_id.clone());

    // Stage the reviewed patch into the run workdir (audit evidence beside
    // the workflow it may rewrite; the workdir is the repair's own scope).
    // The shared staged-write discipline keeps a crash from leaving a torn
    // patch file. NOTE: the shared workdir is the PREDECESSOR's — on failure
    // this path must release the budget and delete the NEW row but never
    // remove the workdir (unlike create_run's RB-03 compensation, whose dir
    // is the failing run's own).
    let patch_path = std::path::Path::new(&workdir)
        .join(".oxo-flow")
        .join(format!("reviewed-repair-{new_run_id}.oxoflow"));
    // The reused workdir is tenant-writable: stage the patch only through
    // REAL directories (issue #1520 third delta). A planted
    // `.oxo-flow -> /etc` would redirect this root-side write; a planted
    // symlink at the final path is replaced by the atomic rename, which
    // never follows the terminal component.
    let workdir_path = std::path::Path::new(&workdir);
    let workdir_ok = std::fs::symlink_metadata(workdir_path)
        .map(|m| m.is_dir() && !m.file_type().is_symlink())
        .unwrap_or(false);
    let staging_dir = workdir_path.join(".oxo-flow");
    let staging_ok = workdir_ok
        && match std::fs::create_dir(&staging_dir) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => true,
            Err(e) => {
                tracing::error!("Could not ensure {} exists: {e}", staging_dir.display());
                false
            }
        }
        && std::fs::symlink_metadata(&staging_dir)
            .map(|m| m.is_dir() && !m.file_type().is_symlink())
            .unwrap_or(false);
    if !staging_ok {
        tracing::error!(
            "Refusing to stage the reviewed patch for run {new_run_id}: the workdir or its              .oxo-flow directory is a symlink, not a directory, or unusable"
        );
        release_spawn_budget(backend.as_ref(), &new_run_id).await;
        let _ = backend.delete_run(&new_run_id).await;
        return Err(err(
            StatusCode::BAD_REQUEST,
            "RUN_ERROR",
            format!(
                "Refusing to stage the reviewed patch for run {new_run_id}: the workdir or its                  .oxo-flow staging directory is a symlink or not a directory"
            ),
        ));
    }
    if let Err(e) = write_run_source_atomic(patch_path.clone(), req.patch.clone()).await {
        tracing::error!("Could not stage reviewed patch for run {new_run_id}: {e}");
        release_spawn_budget(backend.as_ref(), &new_run_id).await;
        let _ = backend.delete_run(&new_run_id).await;
        return Err(err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "RUN_ERROR",
            format!("Failed to stage reviewed patch for run {new_run_id}"),
        ));
    }

    // The SAME CLI invocation the extension command and the parity harness
    // run: `run <workflow> --workdir <workdir> --apply-patch <patch>` —
    // one engine, three surfaces. Overrides ride the shared `--arg` flag in
    // equals form (mirrors build_cli_args).
    let workflow_file = std::path::Path::new(&workdir).join("workflow.oxoflow");
    let mut args: Vec<std::ffi::OsString> = vec![
        "run".into(),
        workflow_file.into_os_string(),
        "--workdir".into(),
        workdir.clone().into(),
        "--apply-patch".into(),
        patch_path.clone().into_os_string(),
    ];
    for kv in &repair_overrides {
        args.push(format!("--arg={kv}").into());
    }
    crate::executor::spawn_background_run_with_args(
        new_run_id.clone(),
        user.id.clone(),
        "none".to_string(),
        "local".to_string(),
        Some(std::path::PathBuf::from(&workdir)),
        crate::executor::RunInvocation {
            cli_args: args,
            memory_limit_mb: quota_usage.1,
            monitor: run_monitor,
        },
    );

    Ok(Json(ApplyRepairResponse {
        run_id: new_run_id.clone(),
        repair_source_run: id,
        patch_path: patch_path.display().to_string(),
        note: format!(
            "Run {new_run_id} re-attempts the failed workflow with the reviewed patch: the \
             patch applies only if a rule fails again, then one bounded rerun verifies it. \
             Poll GET /api/runs/{new_run_id}/repair for the REPAIR_* checkpoint record."
        ),
    }))
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/repair",
    tag = "runs",
    responses(
        (status = 200, description = "Success", body = RepairRecordResponse),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/repair — read the checkpoint's `repair_record`
/// (issue #1302): the same `REPAIR_APPLIED` / `REPAIR_RERUN_*` contract the
/// CLI narrates and persists, served verbatim through the engine's own
/// checkpoint loader. Read-only; polls alongside the run-status endpoint
/// after `POST /api/runs/{id}/apply-repair`.
pub async fn get_run_repair(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
) -> ApiResult<RepairRecordResponse> {
    let backend = get_backend()?;
    let user = current_user::resolve(authenticated.as_ref());
    let run = load_owned_run(backend.as_ref(), &user, &id).await?;

    let run_workdir = run.workdir.clone();
    // The checkpoint read is synchronous file I/O on a polled path — same
    // blocking-pool rule as get_run_status (#268 item 4).
    let (checkpoint_present, repair_record) = blocking_checkpoint_io(move || {
        let Some(workdir) = run_workdir else {
            return (false, None);
        };
        // The engine's canonical loader (the same parse every run-lifecycle
        // endpoint reads through): a legacy checkpoint loads with
        // `repair_record: None`; an unreadable one reports honestly as
        // absent rather than fabricating a record.
        // The shared chain gate (workdir -> .oxo-flow -> leaf) refuses a
        // symlinked component (issue #1520 fourth delta).
        match checkpoint_status::load_web_checkpoint(std::path::Path::new(&workdir)) {
            Ok(Some(state)) => {
                // `None` serializes to Value::Null — normalize it back to a
                // real None so the wire contract never carries a null-vs-absent
                // ambiguity.
                let record = match serde_json::to_value(state.repair_record) {
                    Ok(v) if v.is_null() => None,
                    Ok(v) => Some(v),
                    Err(_) => None,
                };
                (true, record)
            }
            Ok(None) | Err(_) => (false, None),
        }
    })
    .await;

    Ok(Json(RepairRecordResponse {
        run_id: id,
        checkpoint_present,
        repair_record,
    }))
}

#[cfg(test)]
mod bounded_subprocess_tests {
    use super::*;

    fn sh(script: &str) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg(script);
        cmd
    }

    /// Output past the cap must not deadlock the wait: the pipes are closed
    /// once the cap is hit, so the writer gets EPIPE and the status arrives.
    #[tokio::test]
    async fn output_is_capped_without_hanging() {
        let out = run_bounded(
            sh("head -c 200000 /dev/zero | tr '\\0' 'x'"),
            std::time::Duration::from_secs(30),
            1024,
        )
        .await
        .expect("bounded run succeeds");
        assert_eq!(out.status, Some(0));
        assert_eq!(
            out.stdout.len(),
            1024,
            "stdout capture must stop at the cap"
        );
    }

    /// A hung subprocess is killed and reported instead of holding the
    /// request open forever.
    #[tokio::test]
    async fn hung_subprocess_is_killed_and_reported() {
        let err = run_bounded(sh("sleep 30"), std::time::Duration::from_millis(200), 1024)
            .await
            .expect_err("timeout must be an error");
        assert!(err.contains("timed out"), "unexpected error: {err}");
    }

    /// Wire-level argv test for `POST /api/data/verify` (issue #935 P2):
    /// the exact CLI invocation the handler must produce, exercised
    /// against a real tree + staged sidecar. Mirrors the handler's
    /// construction: `verify-data <tree> --from <sidecar> --json`.
    #[tokio::test]
    async fn verify_data_argv_produces_json_document() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("delivery");
        std::fs::create_dir_all(tree.join("raw")).unwrap();
        std::fs::write(tree.join("raw/S1.fq"), b"AAAA").unwrap();
        std::fs::write(tree.join("raw/STRAY.txt"), b"stray").unwrap();

        // Stage the sidecar OUTSIDE the tree, exactly like the handler.
        let sidecar_dir = tempfile::tempdir().unwrap();
        let sidecar = sidecar_dir.path().join("md5.txt");
        let digest = {
            use md5::{Digest, Md5};
            let mut h = Md5::new();
            h.update(b"AAAA");
            hex::encode(h.finalize())
        };
        std::fs::write(&sidecar, format!("{digest}  raw/S1.fq\n")).unwrap();

        let mut cmd = tokio::process::Command::new(crate::executor::find_oxo_flow_binary());
        cmd.arg("verify-data")
            .arg(&tree)
            .arg("--from")
            .arg(&sidecar)
            .arg("--json");
        let out = run_bounded(cmd, std::time::Duration::from_secs(120), 1024 * 1024)
            .await
            .expect("verify-data runs");

        // 1 matched + 1 extra → exit 1 (findings, not failure).
        assert_eq!(out.status, Some(1), "stderr: {}", out.stderr);
        let doc: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
        assert_eq!(doc["matched"], 1);
        assert_eq!(doc["extra"], 1);
        assert_eq!(doc["entries"].as_array().unwrap().len(), 2);
        assert_eq!(doc["entries"][0]["file"], "raw/S1.fq");
        assert_eq!(doc["entries"][0]["status"], "matched");
        assert_eq!(doc["entries"][1]["status"], "extra");
    }

    /// The handler maps a hard CLI rejection (exit 1, empty stdout, error on
    /// stderr — e.g. a malformed sidecar line) to 400 INVALID_SIDECAR, not a
    /// 500: this test pins the stdout-empty signal the handler keys on.
    #[tokio::test]
    async fn verify_data_malformed_sidecar_exits_1_with_empty_stdout() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("delivery");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join("S1.fq"), b"AAAA").unwrap();

        let sidecar_dir = tempfile::tempdir().unwrap();
        let sidecar = sidecar_dir.path().join("md5.txt");
        std::fs::write(&sidecar, "not-a-digest  S1.fq\n").unwrap();

        let mut cmd = tokio::process::Command::new(crate::executor::find_oxo_flow_binary());
        cmd.arg("verify-data")
            .arg(&tree)
            .arg("--from")
            .arg(&sidecar)
            .arg("--json");
        let out = run_bounded(cmd, std::time::Duration::from_secs(120), 1024 * 1024)
            .await
            .expect("verify-data runs");

        assert_eq!(out.status, Some(1), "stderr: {}", out.stderr);
        assert!(
            out.stdout.trim().is_empty(),
            "hard input errors print nothing on stdout, got: {}",
            out.stdout
        );
        assert!(
            out.stderr.contains("malformed"),
            "stderr must name the sidecar problem: {}",
            out.stderr
        );
    }

    /// Wire-level test for `GET /api/runs/{id}/protected-drift` (issue #935
    /// slice 3): the core diff machinery the handler drives, exercised
    /// against a real tree + checkpoint, asserting the CLI-mirroring
    /// contract — first observation counts as new_trees (not drift), later
    /// mutations surface as one `describe()` line each, and NOTHING is
    /// persisted (read-only like dry-run).
    #[test]
    fn protected_drift_preview_is_read_only_and_mirrors_cli() {
        use oxo_flow_core::executor::CheckpointState;
        use oxo_flow_core::executor::checkpoint as ckpt;

        let tmp = tempfile::tempdir().unwrap();
        let workdir = tmp.path().join("workdir");
        std::fs::create_dir_all(workdir.join("raw")).unwrap();
        std::fs::write(workdir.join("raw/S1.fq"), b"AAAA").unwrap();
        std::fs::write(workdir.join("raw/S2.fq"), b"BBBB").unwrap();

        // No checkpoint on disk → baselines map empty: first observation is
        // reported as new_trees, never as drift.
        let ck = CheckpointState::load_from_file(&CheckpointState::default_path(&workdir))
            .unwrap_or_else(|_| CheckpointState::new());
        assert!(
            ck.protected_tree_baselines.is_empty(),
            "absent checkpoint = no baselines"
        );

        let current = ckpt::snapshot_protected_tree(&workdir.join("raw"), &workdir)
            .expect("tree readable")
            .expect("tree exists");
        assert!(
            !ck.protected_tree_baselines.contains_key("raw"),
            "no baseline yet → preview reports new_trees, not drift"
        );
        assert!(ckpt::manifests_match(&current, &current));

        // Seed a baseline (what a prior run would have persisted) and
        // confirm the diff path surfaces truncation + removal.
        let mut ck2 = CheckpointState::new();
        ck2.record_protected_tree_baseline("raw", current);
        std::fs::write(workdir.join("raw/S1.fq"), b"").unwrap();
        std::fs::remove_file(workdir.join("raw/S2.fq")).unwrap();

        let recorded = ck2.protected_tree_baselines.get("raw").unwrap();
        assert!(!ckpt::manifests_match(
            recorded,
            &ckpt::snapshot_protected_tree(&workdir.join("raw"), &workdir)
                .unwrap()
                .unwrap()
        ));
        let lines: Vec<String> = ckpt::manifest_changes(
            recorded,
            &ckpt::snapshot_protected_tree(&workdir.join("raw"), &workdir)
                .unwrap()
                .unwrap(),
        )
        .iter()
        .map(|c| c.describe())
        .collect();
        assert_eq!(lines.len(), 2, "one line per drifted file: {lines:?}");
        assert!(
            lines
                .iter()
                .any(|l| l.contains("S1.fq") && l.contains("(TRUNCATED)"))
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("S2.fq") && l.contains("removed"))
        );

        // The read-only contract: no checkpoint file was created by any of
        // the calls above (the run gate, not the preview, persists).
        assert!(
            !CheckpointState::default_path(&workdir).exists(),
            "preview must not persist baselines"
        );
    }
}

/// Regression tests for the claim-then-stage run-source staging (the HIGH
/// fix on this branch): sources are staged into a per-request temp dir
/// before the workdir claim, and only a claim winner's staged files are
/// copied into the real workdir. These tests pin the helper contracts the
/// race fix rests on — byte-identical materialization, and include-staging
/// failures answering 500 before any runs row could exist (PR #930 NIT-3).
#[cfg(test)]
mod staging_tests {
    use super::*;

    /// Materialization copies the staged workflow and both flat and nested
    /// include files byte-identically into the workdir, creating parent
    /// directories as needed.
    #[tokio::test]
    async fn materialization_copies_staged_sources_byte_identically() {
        let staging = tempfile::tempdir().unwrap();
        let run_dir = tempfile::tempdir().unwrap();

        let workflow = "[runner] name = \"staging-test\"\n";
        let includes = vec![
            (
                "flat.oxoflow".to_string(),
                "[[rule]]\nname = \"flat\"\n".to_string(),
            ),
            (
                "modules/trim.oxoflow".to_string(),
                "[[rule]]\nname = \"trim\"\n".to_string(),
            ),
        ];

        let workflow_path = match stage_run_sources(staging.path(), workflow, &includes).await {
            Ok(p) => p,
            Err((status, body)) => panic!(
                "staging succeeds but failed with {status}: {}",
                body.0.message
            ),
        };
        assert_eq!(workflow_path, staging.path().join("workflow.oxoflow"));
        assert_eq!(std::fs::read_to_string(&workflow_path).unwrap(), workflow);

        materialize_run_sources(run_dir.path(), &workflow_path, &includes, None)
            .await
            .unwrap_or_else(|(status, body)| {
                panic!(
                    "materialization succeeds but failed with {status}: {}",
                    body.0.message
                )
            });

        assert_eq!(
            std::fs::read_to_string(run_dir.path().join("workflow.oxoflow")).unwrap(),
            workflow,
            "workflow must be byte-identical in the workdir"
        );
        for (rel, content) in &includes {
            assert_eq!(
                std::fs::read_to_string(run_dir.path().join(rel)).unwrap(),
                *content,
                "include {rel} must be byte-identical in the workdir"
            );
        }
    }

    /// The effective workflow is persisted beside the staged sources, and
    /// the run-lifecycle loader prefers it over the host-only snapshot
    /// (issue #1152 review, MEDIUM).
    #[tokio::test]
    async fn materialization_persists_the_resolved_snapshot() {
        let staging = tempfile::tempdir().unwrap();
        let run_dir = tempfile::tempdir().unwrap();
        let workflow = "[workflow]\nname = \"host\"\n";
        let resolved = "[workflow]\nname = \"resolved\"\n\n[[rules]]\nname = \"merged\"\noutput = [\"x.txt\"]\nshell = \"echo x\"\n";

        let workflow_path = match stage_run_sources(staging.path(), workflow, &[]).await {
            Ok(path) => path,
            Err((status, body)) => panic!("staging failed with {status}: {}", body.0.message),
        };
        materialize_run_sources(run_dir.path(), &workflow_path, &[], Some(resolved))
            .await
            .unwrap_or_else(|(status, body)| {
                panic!(
                    "materialization succeeds but failed with {status}: {}",
                    body.0.message
                )
            });

        let snapshot_path = run_resolved_snapshot_path(run_dir.path());
        assert_eq!(std::fs::read_to_string(&snapshot_path).unwrap(), resolved);

        // The host snapshot alone carries no rules; the persisted resolved
        // snapshot does — and it wins.
        let loaded = load_run_workflow(workflow, Some(run_dir.path().to_str().unwrap()))
            .expect("lifecycle loader must read the resolved snapshot");
        assert_eq!(loaded.rules.len(), 1);
        assert_eq!(loaded.rules[0].name, "merged");
    }

    /// A pre-planted FIFO at the resolved-snapshot path must never hang the
    /// lifecycle loader (issue #1520 OPT-05): the stat-first gate refuses the
    /// non-regular file and the loader falls through to the next source
    /// (here, the in-memory host snapshot) instead of blocking on a
    /// writer-less FIFO `open`.
    #[cfg(unix)]
    #[tokio::test]
    async fn resolved_snapshot_fifo_falls_through_without_hanging() {
        let run_dir = tempfile::tempdir().unwrap();
        let snapshot_path = run_resolved_snapshot_path(run_dir.path());
        std::fs::create_dir_all(snapshot_path.parent().unwrap()).unwrap();
        let status = std::process::Command::new("mkfifo")
            .arg(&snapshot_path)
            .status()
            .expect("mkfifo available on unix");
        assert!(status.success());

        // Host snapshot parses standalone; the FIFO snapshot must be skipped
        // (not opened) and the loader must return the in-memory workflow.
        let host = "[workflow]\nname = \"host\"\n";
        let loaded = load_run_workflow(host, Some(run_dir.path().to_str().unwrap()))
            .expect("loader must fall through the FIFO to the in-memory snapshot");
        assert_eq!(loaded.workflow.name, "host");
        assert!(loaded.rules.is_empty());
    }

    /// Retry/resume budget from the workflow the run executed, not the
    /// host-only snapshot: this run's snapshot cannot be parsed on its own
    /// (an `extends` base lives in a staged include), and the old fallback
    /// silently budgeted 1 thread / 0 MB.
    #[test]
    fn quota_usage_for_run_reads_the_resolved_snapshot() {
        let run_dir = tempfile::tempdir().unwrap();
        let resolved = "[workflow]\nname = \"resolved\"\n\n\
             [[rules]]\nname = \"a\"\nthreads = 5\nmemory = \"6G\"\noutput = [\"a.txt\"]\nshell = \"echo a\"\n\n\
             [[rules]]\nname = \"b\"\nthreads = 3\nmemory = \"2G\"\noutput = [\"b.txt\"]\nshell = \"echo b\"\n";
        let path = run_resolved_snapshot_path(run_dir.path());
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, resolved).unwrap();

        let run = models::RunRow {
            id: "run-1".into(),
            user_id: "default".into(),
            pipeline_id: None,
            // Not loadable on its own: the extended base is not in this
            // document (the pre-review code returned (1, 0) here).
            pipeline_snapshot:
                "[workflow]\nname = \"host\"\n\n[[rules]]\nname = \"b\"\nextends = \"a\"\noutput = [\"b.txt\"]\nshell = \"echo b\"\n"
                    .into(),
            workflow_name: None,
            status: "failed".into(),
            phase: "parsing".into(),
            dry_run: true,
            pid: None,
            workdir: Some(run_dir.path().to_string_lossy().to_string()),
            config_overrides: None,
            artifacts_incomplete: None,
            cluster_id: None,
            started_at: None,
            finished_at: None,
            created_at: "2026-11-18T00:00:00Z".into(),
        };
        assert_eq!(quota_usage_for_run(&run), (8, 6 * 1024 + 2 * 1024));
    }

    /// An include whose parent path collides with an existing file cannot
    /// be staged: the handler answers 500 (which `create_run` returns
    /// before any runs row exists — the no-ghost-row property), naming the
    /// offending include in the message.
    #[tokio::test]
    async fn include_staging_failure_surfaces_as_500() {
        let staging = tempfile::tempdir().unwrap();
        // Occupy the include's parent directory slot with a regular file so
        // create_dir_all must fail.
        std::fs::write(staging.path().join("modules"), b"not a directory").unwrap();

        let (status, body) = match stage_run_sources(
            staging.path(),
            "[runner]\nname = \"x\"\n",
            &[("modules/inc.oxoflow".to_string(), "[[rule]]\n".to_string())],
        )
        .await
        {
            Ok(_) => panic!("blocked include parent must fail staging"),
            Err(e) => e,
        };

        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body.0.code, "RUN_ERROR");
        assert!(
            body.0.message.contains("modules/inc.oxoflow"),
            "message names the failed include: {}",
            body.0.message
        );
    }

    /// RB-03 (#1131): materialization is fallible, and a missing staged
    /// workflow is FATAL rather than a silent copy failure. `create_run`
    /// turns this `Err` into compensation (release + delete + remove dir)
    /// plus a non-2xx response, so a run whose sources cannot be
    /// materialized never reaches the spawn with a missing workflow.
    #[tokio::test]
    async fn materialization_failure_is_fatal() {
        let run_dir = tempfile::tempdir().unwrap();
        let absent = run_dir.path().join("does-not-exist.oxoflow");

        let (status, body) = match materialize_run_sources(run_dir.path(), &absent, &[], None).await
        {
            Ok(()) => panic!("a missing workflow source must not materialize silently"),
            Err(e) => e,
        };
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body.0.code, "RUN_ERROR");
    }
}

/// Audit batch C (R6): the diagnostics/report/AI-explain read block is one
/// helper. These tests pin its two load-bearing properties — the shared
/// bounded log window (never the whole `execution.log`) and empty inputs for
/// a run without a workdir (no cwd fallback).
#[cfg(test)]
mod diagnostics_input_tests {
    use super::*;

    #[test]
    fn shared_read_uses_the_bounded_diagnostics_window() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = String::from("header line\n");
        log.push_str(&"x".repeat(checkpoint_status::DIAGNOSTICS_LOG_TAIL_BYTES as usize + 4096));
        log.push_str("\nEND-OF-LOG\n");
        std::fs::write(dir.path().join("execution.log"), log).unwrap();

        let input = read_diagnostics_input(Some(dir.path().to_str().unwrap()), "completed");
        assert!(
            input.node_items.is_ok(),
            "a missing checkpoint normalizes to Ok(empty), never a fabricated error"
        );
        assert!(
            input.log.len() as u64 <= checkpoint_status::DIAGNOSTICS_LOG_TAIL_BYTES,
            "the shared read must cap at DIAGNOSTICS_LOG_TAIL_BYTES, got {}",
            input.log.len()
        );
        assert!(
            input.log.ends_with("END-OF-LOG\n"),
            "the newest tail must survive the cap: {} bytes",
            input.log.len()
        );
        assert!(input.benchmarks.is_empty());
    }

    #[test]
    fn no_workdir_yields_empty_inputs() {
        let input = read_diagnostics_input(None, "completed");
        assert!(input.node_items.is_ok());
        assert!(input.log.is_empty());
        assert!(input.benchmarks.is_empty());
    }
}
