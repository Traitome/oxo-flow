//! Run-aware state for `cluster status|logs` (issue #1085, relocated by the
//! issue #1490 split).
//!
//! `run --profile <cluster>` records one directory per rule instance under
//! `.oxo-flow/runs/<stamp>/jobs/<instance>/`: `job.id` (scheduler id),
//! `job.sh`, and `status.json` (state + timestamps + accounting figures).
//! The engine also captures each job's stdout/stderr under
//! `<workdir>/logs/<instance>.out/.err`. These helpers read that state so
//! `cluster status|logs` can answer questions about a RUN, not just about
//! raw scheduler ids.

use anyhow::{Context, Result};
use oxo_flow_core::backend::BackendJobStatus;
use oxo_flow_core::cluster::ClusterBackend;
use std::path::{Path, PathBuf};

// ── Run-aware status/logs (issue #1085) ────────────────────────────────
//
// `run --profile <cluster>` records one directory per rule instance under
// `.oxo-flow/runs/<stamp>/jobs/<instance>/`: `job.id` (scheduler id),
// `job.sh`, and `status.json` (state + timestamps + accounting figures).
// The engine also captures each job's stdout/stderr under
// `<workdir>/logs/<instance>.out/.err`. These helpers read that state so
// `cluster status|logs` can answer questions about a RUN, not just about
// raw scheduler ids.

/// One rule instance as recorded in a run directory.
#[derive(Debug, Clone, serde::Serialize)]
pub(super) struct RunInstance {
    pub(super) instance: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) job_id: Option<String>,
    pub(super) state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) submitted_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) finished_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) exit_code: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) elapsed_secs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) cpu_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) max_rss_mb: Option<u64>,
    /// Placement decision recorded at submission (issue #1663), when
    /// `[cluster.placement]` was configured for the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) placement: Option<oxo_flow_core::placement::PlacementDecision>,
}

impl RunInstance {
    /// Parse one `jobs/<instance>/` directory. Missing files degrade to
    /// `unknown` rather than failing the whole report: a run directory is
    /// written incrementally, so a half-created instance is expected.
    fn from_dir(name: String, dir: &Path) -> RunInstance {
        let job_id = std::fs::read_to_string(dir.join("job.id"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let status: Option<serde_json::Value> = std::fs::read_to_string(dir.join("status.json"))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok());
        let text = |key: &str| {
            status
                .as_ref()
                .and_then(|v| v.get(key))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };
        let number = |key: &str| {
            status
                .as_ref()
                .and_then(|v| v.get(key))
                .and_then(|v| v.as_u64())
        };
        RunInstance {
            instance: name,
            job_id: job_id.or_else(|| text("job_id")),
            state: text("state")
                .unwrap_or_else(|| "unknown".to_string())
                .to_ascii_lowercase(),
            submitted_at: text("submitted_at"),
            finished_at: text("finished_at"),
            exit_code: status
                .as_ref()
                .and_then(|v| v.get("exit_code"))
                .and_then(serde_json::Value::as_i64),
            elapsed_secs: number("elapsed_secs"),
            cpu_seconds: status
                .as_ref()
                .and_then(|v| v.get("cpu_seconds"))
                .and_then(serde_json::Value::as_f64),
            max_rss_mb: number("max_rss_mb"),
            placement: status
                .as_ref()
                .and_then(|v| v.get("placement"))
                .and_then(|value| {
                    serde_json::from_value::<oxo_flow_core::placement::PlacementDecision>(
                        value.clone(),
                    )
                    .ok()
                }),
        }
    }

    /// Human elapsed figure: the accounting store's own when present,
    /// otherwise the recorded submit/finish span. `-` when neither exists
    /// (a live job's `status.json` carries no timestamps until it settles).
    pub(super) fn elapsed_label(&self) -> String {
        if let Some(secs) = self.elapsed_secs {
            return format_duration(secs);
        }
        let (Some(submitted), Some(finished)) = (&self.submitted_at, &self.finished_at) else {
            return "-".to_string();
        };
        let parse = |s: &str| chrono::DateTime::parse_from_rfc3339(s).ok();
        match (parse(submitted), parse(finished)) {
            (Some(a), Some(b)) => {
                let secs = (b - a).num_seconds().max(0);
                format_duration(secs as u64)
            }
            _ => "-".to_string(),
        }
    }
}

fn format_duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    format!("{h}:{m:02}:{s:02}")
}

/// Load every instance recorded under `<run-dir>/jobs/`, sorted by name.
pub(super) fn load_run_instances(run_dir: &Path) -> Result<Vec<RunInstance>> {
    let jobs = run_dir.join("jobs");
    let entries = std::fs::read_dir(&jobs)
        .with_context(|| format!("cannot read run directory {}", jobs.display()))?;
    let mut instances = Vec::new();
    for entry in entries {
        let entry = entry.with_context(|| format!("cannot read an entry of {}", jobs.display()))?;
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let dir = entry.path();
        // Array submissions also create `jobs/<template>/chunk-N/` bookkeeping
        // directories. Only real instances carry `job.id` or `status.json`
        // directly; a container without either is not a rule instance.
        if !dir.join("job.id").exists() && !dir.join("status.json").exists() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        instances.push(RunInstance::from_dir(name, &dir));
    }
    instances.sort_by(|a, b| a.instance.cmp(&b.instance));
    Ok(instances)
}

/// The workflow's default run directory: `run --profile` repoints
/// `.oxo-flow/runs/latest` after every invocation. `None` when this
/// directory has never hosted a cluster run.
pub(super) fn default_run_dir() -> Option<PathBuf> {
    let latest = PathBuf::from(".oxo-flow").join("runs").join("latest");
    latest.is_dir().then_some(latest)
}

/// Resolve the directory the run-aware `cluster status` view reads.
///
/// `default` is the caller's single [`default_run_dir`] probe. Re-deriving
/// it here (as the old guard did, then again for the value) lets the newest
/// run directory disappear between the two calls — a concurrent run
/// rotating `runs/latest`, a cleanup — and the `expect` on the second
/// result turned that race into a panic in a status command. Both inputs
/// absent is a caller bug with an actionable operator message, not a crash.
pub(super) fn resolve_run_aware_dir(
    run_dir: Option<PathBuf>,
    default: Option<PathBuf>,
) -> Result<PathBuf> {
    run_dir.or(default).ok_or_else(|| {
        anyhow::anyhow!(
            "run-aware cluster status needs a run directory, but none was given and \
             .oxo-flow/runs does not exist — pass --run-dir <DIR>, or --all for the raw \
             scheduler view"
        )
    })
}

/// The workdir a run directory belongs to (`<workdir>/.oxo-flow/runs/<stamp>`).
pub(super) fn run_workdir(run_dir: &Path) -> Option<PathBuf> {
    let canonical = run_dir.canonicalize().ok()?;
    let runs = canonical.parent()?;
    if runs.file_name()? != "runs" {
        return None;
    }
    let dot_oxo = runs.parent()?;
    if dot_oxo.file_name()? != ".oxo-flow" {
        return None;
    }
    dot_oxo.parent().map(Path::to_path_buf)
}

/// Scheduler log paths declared by a rendered job script.
///
/// Array scripts carry scheduler placeholders (`%A_%a` for SLURM, `%I` for
/// LSF) rather than the instance name, so the per-element file can only be
/// found by substituting this element's ids.
fn declared_log_paths(script: &str, backend: ClusterBackend, element_id: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in script.lines() {
        let trimmed = line.trim_start();
        let value = match backend {
            ClusterBackend::Slurm => trimmed
                .strip_prefix("#SBATCH --output=")
                .or_else(|| trimmed.strip_prefix("#SBATCH --error=")),
            ClusterBackend::Pbs => trimmed
                .strip_prefix("#PBS -o ")
                .or_else(|| trimmed.strip_prefix("#PBS -e ")),
            ClusterBackend::Sge => trimmed
                .strip_prefix("#$ -o ")
                .or_else(|| trimmed.strip_prefix("#$ -e ")),
            ClusterBackend::Lsf => trimmed
                .strip_prefix("#BSUB -o ")
                .or_else(|| trimmed.strip_prefix("#BSUB -e ")),
            _ => None,
        };
        let Some(value) = value else {
            continue;
        };
        paths.push(PathBuf::from(resolve_array_placeholders(
            value.trim(),
            backend,
            element_id,
        )));
    }
    paths
}

/// Substitute the scheduler's array placeholders with one element's ids.
fn resolve_array_placeholders(pattern: &str, backend: ClusterBackend, element_id: &str) -> String {
    match backend {
        // SLURM element ids are `<base>_<index>`; `%A` is the base and `%a`
        // the index.
        ClusterBackend::Slurm => {
            let (base, index) = element_id
                .rsplit_once('_')
                .filter(|(_, index)| index.parse::<u32>().is_ok())
                .unwrap_or((element_id, ""));
            pattern.replace("%A", base).replace("%a", index)
        }
        // LSF element ids are `<base>[<index>]`; `%I` is the index.
        ClusterBackend::Lsf => {
            let index = element_id
                .rsplit_once('[')
                .and_then(|(_, rest)| rest.strip_suffix(']'))
                .unwrap_or("");
            pattern.replace("%I", index)
        }
        // PBS/SGE append their own per-subjob suffixes to a shared path,
        // which cannot be predicted from the directive alone.
        _ => pattern.to_string(),
    }
}

/// One instance's engine-captured stdout/stderr, if the scheduler wrote it.
///
/// Candidates, in order: `logs/<instance>.out/.err` (plain jobs), then the
/// paths declared by this instance's copied `job.sh` (arrays, where the
/// directive carries `%A_%a`/`%I` rather than the instance name). The
/// capture is the primary `cluster logs` source: it exists on every site,
/// including those without Slurm accounting.
pub(super) fn read_captured_logs(
    workdir: &Path,
    instance: &str,
    instance_dir: Option<&Path>,
    backend: ClusterBackend,
) -> Option<String> {
    let logs_dir = workdir.join("logs");
    let mut candidates = vec![
        logs_dir.join(format!("{instance}.out")),
        logs_dir.join(format!("{instance}.err")),
    ];
    if let Some(dir) = instance_dir
        && let Ok(script) = std::fs::read_to_string(dir.join("job.sh"))
    {
        let element_id = std::fs::read_to_string(dir.join("job.id"))
            .unwrap_or_default()
            .trim()
            .to_string();
        for path in declared_log_paths(&script, backend, &element_id) {
            let full = if path.is_absolute() {
                path
            } else {
                workdir.join(path)
            };
            if !candidates.contains(&full) {
                candidates.push(full);
            }
        }
    }
    let mut sections: Vec<String> = Vec::new();
    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(&path)
            && !text.trim().is_empty()
        {
            sections.push(format!("==> {} <==\n{}", path.display(), text));
        }
    }
    (!sections.is_empty()).then(|| sections.join("\n"))
}

/// Apply `--tail N`: keep the last N lines, preserving a trailing newline.
pub(super) fn tail_lines(text: &str, tail: Option<usize>) -> String {
    let Some(n) = tail else {
        return text.to_string();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(n);
    let mut out = lines[start..].join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// The first non-empty candidate in fallback order.
///
/// Pure so the `cluster logs` chain — run-dir capture → accounting →
/// `scontrol` — is unit-testable without a live scheduler. A failed
/// command contributes `None`: the next source is tried, never an error
/// exit before the chain is exhausted (issue #1085 C3).
pub(super) fn first_log_source(
    attempts: Vec<(&'static str, Option<String>)>,
) -> Option<(&'static str, String)> {
    attempts
        .into_iter()
        .find_map(|(source, text)| text.filter(|t| !t.trim().is_empty()).map(|t| (source, t)))
}

/// Overlay live scheduler states onto the run-directory states. The
/// driver writes `PENDING` at submission and updates it only when the job
/// settles, so without this a running job would render as pending.
pub(super) fn overlay_scheduler_states(
    instances: &mut [RunInstance],
    report: &[(String, BackendJobStatus)],
) {
    for instance in instances.iter_mut() {
        let Some(job_id) = instance.job_id.as_deref() else {
            continue;
        };
        let Some((_, status)) = report.iter().find(|(id, _)| id == job_id) else {
            continue;
        };
        if *status != BackendJobStatus::Unknown {
            instance.state = status.label().to_string();
        }
    }
}

/// Per-state counts for the status summary, keyed alphabetically.
pub(super) fn state_counts(instances: &[RunInstance]) -> std::collections::BTreeMap<String, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for instance in instances {
        *counts.entry(instance.state.clone()).or_insert(0) += 1;
    }
    counts
}

/// The scheduler ids for a set of instances (deduplicated, order-preserved).
pub(super) fn instance_job_ids(instances: &[RunInstance]) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in instances.iter().filter_map(|i| i.job_id.clone()) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// One machine-readable status line: the fields a script needs, tab-separated.
pub(super) fn instance_tsv(instance: &RunInstance) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}",
        instance.instance,
        instance.job_id.as_deref().unwrap_or("-"),
        instance.state,
        instance.elapsed_label(),
        instance
            .exit_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "-".to_string())
    )
}
