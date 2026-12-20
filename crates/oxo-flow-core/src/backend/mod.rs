//! Executor-agnostic static plan (issue #78): one plan, many executors.
//!
//! The engine's static parts (wildcard expansion, DAG, invalidation) stay
//! single-implementation; execution backends map the plan onto a scheduler
//! API without re-understanding the DAG.

use crate::config::WorkflowConfig;
use crate::dag::WorkflowDag;
use crate::environment::{EnvironmentResolver, SingularitySifMemo};
use crate::error::{OxoFlowError, Result};
use crate::executor::process::build_execution_command_with_pre_exec;
use crate::rule::Rule;
use crate::scheduler::DispatchKeys;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub mod aws_batch;
pub mod cluster;
pub mod driver;
pub mod gcp_batch;
pub mod k8s;
pub mod tencent_batch;

/// Sanitize a free-form name into a DNS-1123 / RFC-1035 compatible label.
///
/// Shared by the Kubernetes and GCP Batch generators (both enforce a 63-char
/// lowercase alphanumeric-plus-dash label). Pass `max_len` to relax the cap
/// (AWS Batch allows 128) and `lowercase = false` to preserve case.
/// `extra_allowed` may contain additional characters that are passed through
/// verbatim (e.g. `'_'` for AWS Batch job names).
pub fn sanitize_cloud_name(
    name: &str,
    max_len: usize,
    lowercase: bool,
    extra_allowed: &str,
) -> String {
    let mut s = if lowercase {
        name.to_lowercase()
    } else {
        name.to_string()
    };
    s = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || extra_allowed.contains(c) {
                c
            } else {
                '-'
            }
        })
        .collect();
    while s.contains("--") {
        s = s.replace("--", "-");
    }
    s = s.trim_matches('-').to_string();
    if s.len() > max_len {
        s.truncate(max_len);
        s = s.trim_matches('-').to_string();
    }
    if s.is_empty() {
        s = "job".to_string();
    }
    s
}

/// Scheduler-facing resource sizing shared by the cloud job generators
/// (Kubernetes, AWS Batch, GCP Batch): at least one thread, and memory from
/// the rule's effective declaration with the scheduler-default 1024 MiB
/// fallback floored at 256 MiB.
pub fn scheduled_resources(rule: &Rule) -> (u32, u64) {
    (
        rule.resources.threads.max(1),
        crate::scheduler::effective_memory_mb(rule, 1024).max(256),
    )
}

/// Prefix the run's scratch-directory exports (#907) onto a cluster job
/// shell command (#1013 C2). Shared by the run driver
/// ([`ScheduledPlan::build_with_scratch`]) and the standalone
/// `cluster submit` script renderer so the two paths cannot drift — the
/// tx-ubuntu user-sim caught `cluster submit` scripts silently missing the
/// exports.
pub fn with_tmp_dir_exports(cmd: &str, tmp_dir: &Path) -> String {
    let quoted = crate::environment::escape_for_sh_single_quote(&tmp_dir.display().to_string());
    let exports = format!("export TMPDIR='{q}' TMP='{q}' TEMP='{q}' && ", q = quoted);
    match cmd.split_once(" && ") {
        // The run driver's shell_cmd opens with the `cd '<workdir>'` guard
        // from build_rule — splice after it so a failed cd still aborts
        // before the scratch redirection.
        Some((head, tail)) if head.starts_with("cd ") => {
            format!("{head} && {exports}{tail}")
        }
        // Standalone `cluster submit` rendering carries no guard yet (the
        // backend pins the working directory separately) — the exports lead
        // the command.
        _ => format!("{exports}{cmd}"),
    }
}

/// Apply the run's scratch-directory exports (#907 / #1013 C2) to one
/// scheduled rule's job shell, bare rendered shell and wrapper-free container
/// command. Shared by [`ScheduledPlan::build_with_scratch_and_sensitive`] and
/// [`ScheduledPlan::merge_new_instances`] so a runtime-discovered instance
/// (issue #1588) gets the same exports as the initial plan.
fn apply_tmp_dir_exports(rule: &mut ScheduledRule, tmp_dir: Option<&Path>) {
    let Some(tmp) = tmp_dir else {
        return;
    };
    rule.shell_cmd = with_tmp_dir_exports(&rule.shell_cmd, tmp);
    // The unwrapped sibling and wrapper-free container command must carry
    // the same scratch exports — shell-safety validation and an image-rendered
    // pod both start from the same clean scheduler environment (issue #1388).
    rule.unwrapped_shell_cmd = with_tmp_dir_exports(&rule.unwrapped_shell_cmd, tmp);
    if let Some(render) = &mut rule.container_image {
        render.command = with_tmp_dir_exports(&render.command, tmp);
    }
}

/// File name of the private env file an HPC job shell sources for routed
/// `sensitive = true` values (issue #1120 / ledger RB-12).
///
/// One name for the driver's run directory and `cluster submit`'s output
/// directory, so an operator (or a cleanup script) recognizes the artifact
/// on both paths.
pub const SENSITIVE_ENV_FILE_NAME: &str = "secrets.env";

/// Contents of the private env file that carries routed `sensitive = true`
/// values to an HPC job (issue #1120 / ledger RB-12).
///
/// `bindings` is the run's shared `VAR -> value` table
/// ([`crate::executor::process::sensitive_bindings`]); `refs` are the names a
/// job's commands actually reference, so an env file never carries a value
/// that job has no use for. `env_kind` mirrors the local routing: a
/// `singularity`/`apptainer` job also gets the `APPTAINERENV_`/
/// `SINGULARITYENV_` aliases its runtime reads from the CLI environment.
///
/// Values are single-quote escaped for POSIX `sh`; the file is sourced by the
/// job shell — never embedded in a scheduler script or a command line.
pub fn sensitive_env_file_contents(
    bindings: &[(String, String)],
    refs: &[String],
    env_kind: &str,
) -> String {
    let mut lines = String::new();
    for (var, value) in bindings {
        if !refs.iter().any(|used| used == var) {
            continue;
        }
        let quoted = crate::environment::escape_for_sh_single_quote(value);
        lines.push_str(&format!("export {var}='{quoted}'\n"));
        for alias in crate::executor::process::sensitive_env_aliases(var, env_kind) {
            lines.push_str(&format!("export {alias}='{quoted}'\n"));
        }
    }
    lines
}

/// Write [`sensitive_env_file_contents`] to `path` with `0o600` permissions.
///
/// Shared by the cluster driver (run directory) and `cluster submit`
/// (operator output directory) so both write the same file with the same
/// mode — a hand-rolled writer on either path would drift.
pub fn write_sensitive_env_file(
    path: &Path,
    bindings: &[(String, String)],
    refs: &[String],
    env_kind: &str,
) -> Result<()> {
    let contents = sensitive_env_file_contents(bindings, refs, env_kind);
    write_private(path, contents.as_bytes())
}

/// The operator's secret-reference mapping for cloud job bodies
/// (`OXO_FLOW_SECRET_REFS`, issue #1120 / ledger RB-12).
///
/// GCP Batch resolves a routed `OXO_FLOW_SENSITIVE_<n>` through
/// `taskSpec.environment.secretVariables`, whose value must be a Secret
/// Manager resource path — the engine cannot invent the project, so the
/// operator states it here. Syntax: `NAME=REFERENCE` pairs separated by `;`
/// (`,` and newlines also split). AWS Batch's `SubmitJob` has no secrets
/// field, so an AWS operator maps the same names on the job definition
/// instead; the map is ignored for that backend.
pub fn secret_refs_from_env() -> std::collections::BTreeMap<String, String> {
    secret_refs_from(std::env::var("OXO_FLOW_SECRET_REFS").ok().as_deref())
}

/// Parse the `OXO_FLOW_SECRET_REFS` syntax (see [`secret_refs_from_env`]).
///
/// A malformed pair is skipped with a warning: guessing a reference for a
/// secret would route it somewhere the operator did not name.
pub fn secret_refs_from(raw: Option<&str>) -> std::collections::BTreeMap<String, String> {
    let mut refs = std::collections::BTreeMap::new();
    let Some(raw) = raw else {
        return refs;
    };
    for entry in raw.split([';', ',', '\n']) {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((name, reference)) = entry.split_once('=') else {
            tracing::warn!(
                entry,
                "ignoring OXO_FLOW_SECRET_REFS entry without '=' — expected NAME=REFERENCE"
            );
            continue;
        };
        let (name, reference) = (name.trim(), reference.trim());
        let valid_name = !name.is_empty()
            && name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid_name || reference.is_empty() {
            tracing::warn!(
                entry,
                "ignoring malformed OXO_FLOW_SECRET_REFS entry — expected NAME=REFERENCE"
            );
            continue;
        }
        refs.insert(name.to_string(), reference.to_string());
    }
    refs
}

/// The shell fragment that loads a private secret env file: POSIX `.`
/// (source) with the path shell-quoted. Prepended to an HPC job command
/// *inside* the `env -i` isolation, so the isolated shell exports the routed
/// values itself and the allowlist never has to carry them.
pub fn source_sensitive_env_file(path: &Path) -> String {
    format!(
        ". '{}'",
        crate::environment::escape_for_sh_single_quote(&path.display().to_string())
    )
}

/// Return the expanded parent directory of a rule's `{log}` path, relative to
/// the rule workdir, when the directory must be created before the rule runs.
///
/// Uses the same expansion as the local executor's runtime log-directory
/// creation (`expand_config_in_path` with the instance's resolved wildcard
/// values). Returns `None` when the rule declares no log, when the expanded
/// path has no parent directory (or only `.`), or when the parent still
/// carries an unresolved placeholder that will be substituted later.
pub fn rule_log_parent_dir(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
) -> Option<String> {
    let log_pattern = rule.log.as_deref()?.trim();
    if log_pattern.is_empty() {
        return None;
    }
    let expanded = crate::executor::checkpoint::expand_config_in_path(log_pattern, wildcard_values);
    if expanded.contains('{') {
        return None;
    }
    let parent = Path::new(&expanded).parent()?;
    let parent = parent.to_string_lossy();
    if parent.is_empty() || parent == "." {
        return None;
    }
    Some(parent.into_owned())
}

/// Inject a `mkdir -p '<parent>'` guard for the rule instance's expanded
/// `{log}` parent directory into a job command (issue #1582).
///
/// The local executor creates the rule's log parent at spawn time; on the
/// cluster path a rule writing to `{log}` with a nested path (e.g.
/// `logs/samtools/foo.log`) failed on the compute node because only the
/// scheduler's own `logs/` directory is created. The guard is inserted after
/// any leading `cd '<workdir>' &&` (and after a leading `. '<env file>' &&`
/// secret-file source) so a relative path resolves in the workdir and cloud
/// workdir rewriting still sees the leading `cd`. A command without a leading
/// `cd` gets the guard prepended; the scheduler's cwd pin then supplies the
/// directory context. The command is returned unchanged when the rule has no
/// log parent to create, keeping no-log scripts byte-identical.
pub fn inject_log_parent_mkdir(
    command: &str,
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
) -> String {
    let Some(parent) = rule_log_parent_dir(rule, wildcard_values) else {
        return command.to_string();
    };
    let guard = format!(
        "mkdir -p '{}'",
        crate::environment::escape_for_sh_single_quote(&parent)
    );
    // Leading `. '<env file>' && ` (secret env source) precedes the `cd`.
    let (env_prefix, rest) = if command.starts_with(". '") {
        match command.find("' && ") {
            Some(end) => (&command[..end + 5], &command[end + 5..]),
            None => ("", command),
        }
    } else {
        ("", command)
    };
    if let Some(after_cd) = rest.strip_prefix("cd '")
        && let Some(end) = after_cd.find("' && ")
    {
        let cd_prefix = &rest[..4 + end + 5];
        let body = &after_cd[end + 5..];
        return format!("{env_prefix}{cd_prefix}{guard} && {body}");
    }
    format!("{env_prefix}{guard} && {rest}")
}

/// Write `contents` to `path` with `0o600` permissions (owner read/write).
///
/// The run directory holds scheduler scripts, job ids, status records and —
/// for HPC backends — the private secret env file. Everything the driver
/// writes goes through this one writer so the permission can never differ
/// per artifact (issue #136, RB-12).
pub(crate) fn write_private(path: &Path, contents: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| OxoFlowError::Config {
        message: format!("cannot open {}: {e}", path.display()),
    })?;
    file.write_all(contents).map_err(|e| OxoFlowError::Config {
        message: format!("cannot write {}: {e}", path.display()),
    })?;
    file.sync_all().map_err(|e| OxoFlowError::Config {
        message: format!("cannot sync {}: {e}", path.display()),
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
            OxoFlowError::Config {
                message: format!("cannot set private permissions on {}: {e}", path.display()),
            }
        })?;
    }
    Ok(())
}

/// Scheduler-agnostic job state, mapped from each backend's native codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackendJobStatus {
    /// Queued, waiting to start.
    Pending,
    /// Currently executing.
    Running,
    /// Finished successfully.
    Completed,
    /// Finished with an error.
    Failed,
    /// Cancelled by the driver or a user.
    Cancelled,
    /// Status could not be determined.
    #[default]
    Unknown,
}

impl BackendJobStatus {
    /// Lower-case name for machine-readable output (the `cluster status`
    /// table) — the same vocabulary the driver writes into `events.jsonl`.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Unknown => "unknown",
        }
    }
}

/// What a scheduler's accounting store knows about a job that has left the
/// live queue: the terminal state, plus whatever the store measured.
///
/// Everything but `status` is optional on purpose. Accounting is a per-site
/// deployment choice — a SLURM cluster without `slurmdbd` answers `sacct`
/// with nothing, and PBS/SGE/LSF each expose a different subset — so a
/// backend reports what it can prove and leaves the rest `None` rather than
/// inventing a number that would land in a checkpoint as fact.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TerminalRecord {
    /// Terminal state, mapped from the store's native vocabulary.
    pub status: BackendJobStatus,
    /// Process exit code. A job killed by a signal reports the shell's
    /// `128 + signum` rather than the exit component, which is `0` for a
    /// signalled job and would otherwise read as success.
    pub exit_code: Option<i32>,
    /// Wall-clock seconds the job spent RUNNING, excluding queue wait.
    /// Separating the two is the whole point of reading accounting: the
    /// driver only ever observes submit-to-settle, which on a busy queue is
    /// mostly waiting.
    pub elapsed_secs: Option<u64>,
    /// Peak resident set size over every step of the job, in MB.
    pub max_rss_mb: Option<u64>,
    /// Total CPU seconds consumed across all cores.
    pub cpu_seconds: Option<u64>,
    /// Everything else the store proved (issue #1371): I/O bytes, submit→start
    /// wait, node/core allocation, and the provenance of every number.
    /// `None` for a store that reports state and nothing else — the driver
    /// substitutes a source-only record naming the backend.
    pub resources: Option<crate::resource_ledger::ResourceUsage>,
}

impl TerminalRecord {
    /// A record from a store that reports state and nothing else.
    pub fn status_only(status: BackendJobStatus) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }
}

/// Maps a static plan onto a scheduler API.
///
/// Implementations must not re-derive execution order or invalidation: they
/// receive fully resolved [`ScheduledRule`]s and translate them into
/// submissions. Script-based schedulers (SLURM/PBS/SGE/LSF) get one submit
/// call per rendered script; the driver composes fragments (waves).
#[async_trait::async_trait]
pub trait ExecutorBackend: Send + Sync {
    /// Human-readable backend name for logging / diagnostics.
    fn name(&self) -> &'static str;

    /// Render a scheduler submit script for one scheduled rule.
    fn render_script(&self, rule: &ScheduledRule) -> Result<String>;

    /// True when this backend's job artifacts must receive routed
    /// `sensitive = true` values through a private (`0o600`) env file the job
    /// shell sources (issue #1120 / ledger RB-12).
    ///
    /// Script-based HPC schedulers copy the script into scheduler-visible
    /// storage, so the literal can never be part of it; the env file lives on
    /// the run directory's shared filesystem and is removed when the driver
    /// observes the job terminal. Cloud backends return `false` — their bodies
    /// carry an `OXO_FLOW_SENSITIVE_<n>` reference that resolves through the
    /// backend's own secret channel instead.
    /// The in-pod path a submit-host directory maps to when the backend
    /// renders jobs against a shared volume (`[cluster.volume]`,
    /// issue #1387), or `None` when commands keep their submit-host paths.
    /// The driver rewrites the per-index array command files' folded `cd`
    /// through this (the manifest generator rewrites its own rendered
    /// command; the files are driver-written text it never sees).
    fn map_workdir_to_pod(&self, _workdir: &std::path::Path) -> Option<String> {
        None
    }

    /// Whether this backend runs a rule's container environment as the job's
    /// own image (issue #1388) instead of executing the local
    /// `docker run`/`singularity exec` wrapper inside the job.
    ///
    /// [`Self::submitted_cmd`] consults this together with
    /// [`ScheduledRule::container_image`]; a backend that returns `true` must
    /// also render the image into its job artifact. Default: `false` — every
    /// existing backend keeps the wrapper.
    fn renders_container_image(&self, _rule: &ScheduledRule) -> bool {
        false
    }

    /// The command text a job for `rule` executes (issue #1388).
    ///
    /// A backend that renders the rule's container environment as the job's
    /// own image submits the wrapper-free
    /// [`ScheduledRule::container_image`] command — the job image IS the
    /// environment, so a folded `docker run` would try to start a container
    /// runtime inside the job container. Every other backend keeps the
    /// historical wrapper-folded `shell_cmd`.
    fn submitted_cmd<'a>(&self, rule: &'a ScheduledRule) -> &'a str {
        // Latent-invariant guard (issue #1388 review M6): an image-rendering
        // backend derives its pod image from the rule's environment, so a
        // ScheduledRule built WITHOUT the wrapper-free descriptor would render
        // an image-mode pod whose args still fold `docker run …`. Every
        // production constructor pairs them; fail loudly in debug/test builds
        // rather than emit a manifest that cannot start.
        debug_assert!(
            !self.renders_container_image(rule) || rule.container_image.is_some(),
            "image-rendering backend received rule '{}' without a wrapper-free command",
            rule.rule.name
        );
        match &rule.container_image {
            Some(render) if self.renders_container_image(rule) => &render.command,
            _ => &rule.shell_cmd,
        }
    }

    fn uses_secret_env_file(&self) -> bool {
        false
    }

    /// Submit one rendered script; returns the scheduler-assigned job id.
    async fn submit(&self, script_path: &Path) -> Result<String>;

    /// Whether this backend has an opt-in placement policy configured
    /// (`[cluster.placement]`, issue #1663). Feature-off backends run no
    /// probe and render/submit exactly as before.
    fn has_placement(&self) -> bool {
        false
    }

    /// Choose (and reserve, when a node is pinned) the placement for one
    /// submission: one decision per plain job or per array chunk, with
    /// `elements` instances sharing it. Backends without placement policy
    /// return `None`. The returned decision carries any serialized fields
    /// the driver records on `status.json` and `events.jsonl`.
    async fn choose_placement(
        &self,
        _rule: &Rule,
        _elements: usize,
    ) -> Result<Option<crate::placement::PlacementDecision>> {
        Ok(None)
    }

    /// Release one array element (or a plain job) from a placement
    /// reservation when it reaches a terminal state. Array chunks share one
    /// reservation id; the backend refcounts remaining elements and frees the
    /// reservation only after the last one settles. Idempotent.
    async fn release_placement(&self, _decision: &crate::placement::PlacementDecision) {}
    /// Release a placement reservation entirely after a submission failed
    /// before any element reached the scheduler. Default delegates to the
    /// per-element release (sufficient for backends without shared
    /// array-chunk reservations).
    async fn release_placement_all(&self, decision: &crate::placement::PlacementDecision) {
        self.release_placement(decision).await;
    }
    /// Backwards-compatible alias for [`Self::release_placement`].
    async fn release_placement_element(&self, decision: &crate::placement::PlacementDecision) {
        self.release_placement(decision).await;
    }
    /// [`Self::submit`] with an optional placement decision so the backend
    /// can add scheduler-native override flags (partition + node pin)
    /// without rewriting the rendered script. The default delegates to
    /// [`Self::submit`] unchanged (feature-off parity).
    async fn submit_with_placement(
        &self,
        script_path: &Path,
        _placement: Option<&crate::placement::PlacementDecision>,
    ) -> Result<String> {
        self.submit(script_path).await
    }

    /// Scheduler pending reason for waiting jobs, where supported
    /// (`squeue %r` on SLURM; tolerant of unsupported/missing). Missing ids
    /// or reasons are simply absent.
    async fn pending_reasons(&self, _job_ids: &[String]) -> HashMap<String, String> {
        HashMap::new()
    }

    /// Poll statuses for the given job ids; missing ids are simply absent.
    async fn poll(&self, job_ids: &[String]) -> Result<HashMap<String, BackendJobStatus>>;

    /// Cancel a submitted job.
    async fn cancel(&self, job_id: &str) -> Result<()>;

    /// Render an ARRAY submit script for `count` same-rule instances whose
    /// per-index commands live in `cmd_dir` (issue #74 phase 3). Backends
    /// without array support return an error — the driver then falls back
    /// to per-job submission via the chunk-of-one path.
    fn render_array_script(
        &self,
        _rule: &crate::rule::Rule,
        _cmd_dir: &str,
        _count: usize,
        _sensitive_refs: &[String],
        _workdir: Option<&str>,
        _selected_backend: Option<&str>,
    ) -> Result<String> {
        Err(OxoFlowError::Config {
            message: format!("backend '{}' does not support job arrays", self.name()),
        })
    }

    /// Fetch job logs / accounting output (raw text).
    async fn logs(&self, job_id: &str) -> Result<String>;

    /// Terminal record for a job that has left the live queue, read from the
    /// scheduler's accounting store. `None` means "no terminal record" —
    /// the driver keeps the job in flight. Backends without an accounting
    /// store keep the default and rely on their poller.
    async fn terminal_status(&self, _job_id: &str) -> Option<TerminalRecord> {
        None
    }

    /// True when `poll` can answer for individual ARRAY ELEMENTS by the ids
    /// [`array_element_id`](Self::array_element_id) mints — SLURM's squeue
    /// lists `{jobid}_{index}`, a Kubernetes Indexed Job reports its
    /// completed/failed indexes, and AWS Batch / GCP Batch expose one child
    /// job or task per element. The driver then settles each element on its
    /// own verdict.
    ///
    /// Schedulers this adapter only ever queries by the array's base id
    /// (PBS/LSF/SGE, issue #136 H4) return false — the driver polls and
    /// cancels by base id, expands the aggregate verdict to every element,
    /// and marks each record with that provenance instead of presenting the
    /// aggregate as an independently observed outcome (issue #1132 / RB-06).
    fn polls_elements_directly(&self) -> bool {
        false
    }

    /// The scheduler id of one array element, derived from the id qsub
    /// echoed for the array submission. The default is SLURM's
    /// `{base}_{index}`; OpenPBS prints the array id as `38[]` and
    /// addresses elements as `38[2]`, so that base swaps the brackets
    /// instead (found live, issue #356).
    fn array_element_id(&self, base: &str, index: usize) -> String {
        format!("{}_{}", base, index)
    }
}

/// One rule's container environment resolved for image-based cluster
/// rendering (issue #1388).
///
/// Kubernetes runs each rule in a pod: rendering the rule's docker image (or
/// a singularity `docker://` URI's underlying image) as that pod's own image
/// removes the local `docker run` / `singularity exec` wrapper — and with it
/// the node-daemon dependency the opt-in `OXO_FLOW_K8S_DOCKER_SOCKET` channel
/// used to paper over. The wrapper-free [`Self::command`] is what makes that
/// possible: by the time a backend sees `ScheduledRule::shell_cmd` the
/// wrapper is opaque text, so it cannot be removed reliably at render time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerImageRender {
    /// Backend kind that supplied the image: `"docker"`, or `"singularity"`
    /// for a `docker://` pull URI.
    pub kind: &'static str,
    /// The workflow-declared image reference — without the `docker://`
    /// transport prefix and WITHOUT `OXO_REGISTRY_MIRRORS` rewriting. This is
    /// the identity key shared with the environment cache and provenance;
    /// mirrors are applied at render time only.
    pub spec: String,
    /// The rule command with the folded `cd` guard, shell prelude, routed
    /// sensitive references and scratch exports, but WITHOUT the local
    /// container wrapper.
    pub command: String,
}

/// Pair a rule's renderable container environment with its wrapper-free
/// command (issue #1388). `command` must be the full job command the wrapped
/// `shell_cmd` was built around (the `cd` guard included); `None` when the
/// environment has no renderable image reference
/// ([`crate::environment::renderable_container_image`]).
#[must_use]
pub fn container_image_render(rule: &Rule, command: &str) -> Option<ContainerImageRender> {
    let image = crate::environment::renderable_container_image(&rule.environment)?;
    Some(ContainerImageRender {
        kind: image.kind,
        spec: image.spec,
        command: command.to_string(),
    })
}

/// [`container_image_render`] under the run's resolver selection (issue
/// #1605): an operator preference or `prefer` order that selects a
/// non-container backend keeps the rule un-renderable even when a
/// docker/singularity field is also declared.
pub fn container_image_render_with_resolver(
    rule: &Rule,
    command: &str,
    env_resolver: &EnvironmentResolver,
) -> Option<ContainerImageRender> {
    let selected =
        env_resolver.selected_backend_or_offline_with_env(&rule.environment, &rule.envvars);
    let image = crate::environment::renderable_container_image_for(&rule.environment, selected)?;
    Some(ContainerImageRender {
        kind: image.kind,
        spec: image.spec,
        command: command.to_string(),
    })
}

/// Options for resolving singularity SIFs on the cluster path (issue #1600).
#[derive(Debug, Clone, Copy)]
pub struct SingularitySifOptions<'a> {
    pub cache_dir: &'a Path,
    pub mapping: &'a std::collections::BTreeMap<String, String>,
    pub dry_run: bool,
    pub allow_pull: bool,
}

/// Outcome of resolving one rule's singularity environment for the cluster path
/// (issue #1600).
#[derive(Debug, Clone)]
pub struct SingularitySifResolution {
    pub path: std::path::PathBuf,
    pub pull_uri: Option<String>,
    /// True when this call performed the pull (false for cache hit/mapping/dry-run).
    pub pulled: bool,
    pub from_mapping: bool,
}

/// Resolve one scheduled rule's singularity environment (issue #1600).
/// Only acts when the resolver's selected backend is `singularity` (issue
/// #1605: `prefer` / operator override / host capability decide; a rule with
/// both docker and singularity set uses whichever is selected). A pull URI is
/// resolved via `resolve_singularity_target`, pulled (unless `dry_run` or
/// `allow_pull` is false), and the rule's `shell_cmd` wrapper is rewritten to
/// the local SIF path. A local SIF path (no `://`) is verified to exist on the
/// submit host (relative paths checked against `scheduled.workdir`) and fails
/// closed with a clear Config error when missing. A missing cache SIF with
/// `allow_pull == false` (e.g. `--skip-env-setup`) fails closed with an
/// actionable error instead of pulling. Returns `Ok(None)` for non-singularity
/// environments and for an existing local SIF path.
pub fn resolve_rule_singularity_sif(
    scheduled: &mut ScheduledRule,
    env_resolver: &EnvironmentResolver,
    options: SingularitySifOptions<'_>,
    memo: &mut SingularitySifMemo,
) -> Result<Option<SingularitySifResolution>> {
    let selected = env_resolver
        .selected_backend_or_offline_with_env(&scheduled.rule.environment, &scheduled.rule.envvars);
    resolve_rule_singularity_sif_with_binary(
        scheduled,
        env_resolver.singularity_binary(),
        selected,
        options,
        memo,
    )
}

/// [`resolve_rule_singularity_sif`] with an explicit binary name, so core
/// tests can drive a fake pull executable.
fn resolve_rule_singularity_sif_with_binary(
    scheduled: &mut ScheduledRule,
    binary: &str,
    selected_backend: &str,
    options: SingularitySifOptions<'_>,
    memo: &mut SingularitySifMemo,
) -> Result<Option<SingularitySifResolution>> {
    if selected_backend != "singularity" {
        return Ok(None);
    }
    let Some(spec) = scheduled.rule.environment.singularity.clone() else {
        return Ok(None);
    };
    if !spec.contains("://") {
        let raw = Path::new(&spec);
        let resolved = if raw.is_absolute() {
            raw.to_path_buf()
        } else {
            scheduled.workdir.join(raw)
        };
        if !resolved.is_file() {
            return Err(OxoFlowError::Config {
                message: format!(
                    "singularity local SIF path '{spec}' for rule '{}' does not exist on the \
                     submit host (resolved to '{}') — stage the SIF on a filesystem shared with \
                     the compute nodes, or use a pull URI / [cluster.singularity_sifs] mapping",
                    scheduled.rule.name,
                    resolved.display()
                ),
            });
        }
        return Ok(None);
    }
    let target = match crate::environment::resolve_singularity_target_shared(
        &spec,
        options.cache_dir,
        options.mapping,
        memo,
    ) {
        Ok(Some(target)) => target,
        Ok(None) => return Ok(None),
        Err(e) => return Err(with_rule_context(&scheduled.rule.name, e)),
    };
    if target.pull_uri.is_some() && !options.allow_pull && !options.dry_run {
        return Err(OxoFlowError::Config {
            message: format!(
                "singularity image '{spec}' for rule '{}' is not present in the SIF cache at \
                 '{}' and pulling on the submit host is disabled (--skip-env-setup) — pre-stage \
                 the SIF there, map it with [cluster.singularity_sifs], or drop \
                 --skip-env-setup",
                scheduled.rule.name,
                target.path.display()
            ),
        });
    }
    let pulled = match crate::environment::pull_singularity_sif(binary, &target, options.dry_run) {
        Ok(pulled) => pulled,
        Err(e) => return Err(with_rule_context(&scheduled.rule.name, e)),
    };
    if pulled {
        // Later instances in this submission skip re-hashing the file we
        // just published and hashed.
        memo.mark_verified(&target.path, &spec);
    }
    scheduled.shell_cmd = crate::environment::rewrite_singularity_wrapper_spec(
        &scheduled.shell_cmd,
        &spec,
        &target.path,
    )
    .map_err(|e| with_rule_context(&scheduled.rule.name, e))?;
    Ok(Some(SingularitySifResolution {
        path: target.path,
        pull_uri: target.pull_uri,
        pulled,
        from_mapping: target.from_mapping,
    }))
}

/// Prefix a rule's name onto a Config error so a multi-rule submit names
/// the offending rule (issue #1600). Other variants pass through unchanged.
fn with_rule_context(rule: &str, err: OxoFlowError) -> OxoFlowError {
    match err {
        OxoFlowError::Config { message } => OxoFlowError::Config {
            message: format!("rule '{rule}': {message}"),
        },
        other => other,
    }
}

/// Resolve every named rule's singularity environment (issue #1600).
/// Ignores names not in `plan.rules`. Returns per-rule resolutions keyed by
/// rule instance name (only URI-resolved rules appear).
///
/// `memo` is shared across the submission's initial plan, merge-discovered
/// rules, and `cluster submit`: a cached SIF is verified once per unique
/// `(path, declared spec)`, and distinct declared specs resolving to one path
/// (including mapped paths) fail closed across all of those resolutions.
pub fn resolve_plan_singularity_sifs(
    plan: &mut ScheduledPlan,
    rules: &[String],
    env_resolver: &EnvironmentResolver,
    options: SingularitySifOptions<'_>,
    memo: &mut SingularitySifMemo,
) -> Result<std::collections::BTreeMap<String, SingularitySifResolution>> {
    let mut resolutions = std::collections::BTreeMap::new();
    for name in rules {
        let Some(scheduled) = plan.rules.get_mut(name) else {
            continue;
        };
        let Some(resolution) =
            resolve_rule_singularity_sif(scheduled, env_resolver, options, memo)?
        else {
            continue;
        };
        resolutions.insert(name.clone(), resolution);
    }
    Ok(resolutions)
}

/// Per-rule container-image provenance for a cluster run (issue #1388),
/// keyed by rule instance.
///
/// `rules` names the instances the run PLANS to submit. The record is written
/// before submission (so a crashed driver still leaves the identity); if the
/// run aborts before a job leaves, the record still names what that job would
/// have run as, not a job that ran. A rule the run skipped is not recorded.
///
/// The digest resolves through `container_digest` (production:
/// [`crate::env_lock::local_container_digest`], offline and never pulling) —
/// `None` means "this submit host could not resolve one", never an invented
/// digest, and never proof of what a compute node pulled.
///
/// `image_rendering` mirrors the renderer's decision
/// ([`crate::backend::k8s::image_rendering_enabled`]): when off, a renderable
/// environment is recorded as the wrapper fallback it will actually use.
pub fn cluster_image_records(
    plan: &ScheduledPlan,
    rules: &[String],
) -> std::collections::BTreeMap<String, crate::executor::checkpoint::ClusterImageRecord> {
    cluster_image_records_with(
        plan,
        rules,
        crate::backend::k8s::image_rendering_enabled(),
        &crate::env_lock::local_container_digest,
    )
}

fn cluster_image_records_with(
    plan: &ScheduledPlan,
    rules: &[String],
    image_rendering: bool,
    container_digest: &dyn Fn(&str, &str) -> Option<String>,
) -> std::collections::BTreeMap<String, crate::executor::checkpoint::ClusterImageRecord> {
    use crate::executor::checkpoint::ClusterImageRecord;
    // One offline inspect per unique rendered image, not per instance: an
    // array fan-out shares one image across every element (issue #1388
    // review M11).
    let mut digests: std::collections::BTreeMap<String, Option<String>> =
        std::collections::BTreeMap::new();
    let mut out = std::collections::BTreeMap::new();
    for name in rules {
        let Some(scheduled) = plan.rules.get(name) else {
            continue;
        };
        let env = &scheduled.rule.environment;
        let record = match &scheduled.container_image {
            Some(render) if image_rendering => {
                let image = crate::environment::mirrored_spec(&render.spec);
                // The rendered pod image is a docker reference whichever
                // backend declared it, so the offline inspect asks the
                // docker daemon; a missing image is `None`, never a guess.
                let digest = digests
                    .entry(image.clone())
                    .or_insert_with(|| container_digest("docker", &image))
                    .clone();
                ClusterImageRecord {
                    render: ClusterImageRecord::IMAGE.to_string(),
                    kind: render.kind.to_string(),
                    spec: render.spec.clone(),
                    resolved_digest: digest,
                    image,
                }
            }
            _ => {
                let kind = scheduled.selected_backend_or_offline();
                ClusterImageRecord {
                    // A `system` rule has no wrapper at all; naming it a
                    // fallback would be a false claim about what executed.
                    render: if kind == "system" {
                        ClusterImageRecord::SYSTEM.to_string()
                    } else {
                        ClusterImageRecord::WRAPPER_FALLBACK.to_string()
                    },
                    kind: kind.to_string(),
                    // A fallback whose base image comes from a docker spec
                    // still names an image; the folded wrapper — not that
                    // image — is the environment that actually executes.
                    spec: env.docker.clone().unwrap_or_default(),
                    image: crate::environment::mirrored_spec(
                        env.docker.as_deref().unwrap_or("ubuntu:latest"),
                    ),
                    resolved_digest: None,
                }
            }
        };
        out.insert(name.clone(), record);
    }
    out
}

/// One executable unit of the static plan: a fully resolved rule instance.
#[derive(Debug, Clone)]
pub struct ScheduledRule {
    /// Expanded rule instance (post `expand_wildcards`): the single source
    /// for script rendering and resource directives.
    pub rule: Rule,
    /// Template rule name this instance was expanded from (issue #74 phase
    /// 3) — the array-grouping key. Equals the instance name for rules
    /// that never fanned out.
    pub template: String,
    /// Environment-wrapped command with `cd <workdir>` folded in.
    pub shell_cmd: String,
    /// Bare rendered rule shell with `cd <workdir>` folded in and NO
    /// environment wrapper — the wrapper-free sibling of [`Self::shell_cmd`]
    /// used by shell-safety validation, whose user content appears identically
    /// but without the engine's conda/pixi/docker escaping. Equal to
    /// [`Self::container_image`]'s `command` before scratch exports for
    /// image-renderable environments (issue #1603).
    pub unwrapped_shell_cmd: String,
    /// Image-based environment rendering (issue #1388): `Some` when the
    /// rule's container environment resolves to an image a cluster backend
    /// can run directly; `command` is then the SAME command without the
    /// local container wrapper. `None` keeps the historical wrapper-folded
    /// `shell_cmd`.
    pub container_image: Option<ContainerImageRender>,
    /// Backend the resolver selected for this instance at plan time
    /// (issue #1605): `None` when the rule declares no environment.
    pub selected_backend: Option<String>,
    /// Working directory the command runs in.
    pub workdir: PathBuf,
    /// Instance-level dependencies (DAG edges + resolved `depends_on`).
    pub dependencies: Vec<String>,
    /// `{config.x}`-style bindings for late path expansion.
    pub wildcard_values: HashMap<String, String>,
}

impl ScheduledRule {
    /// The backend selected for this instance (issue #1605): the plan
    /// builder's resolver selection when present, else the offline
    /// attribution (`prefer` order, legacy dispatch order, or `system` for a
    /// rule declaring no environment). Used for labels and sensitive-env-file
    /// routing; the wrapper was built from the same selection.
    #[must_use]
    pub fn selected_backend_or_offline(&self) -> &str {
        self.selected_backend
            .as_deref()
            .unwrap_or_else(|| self.rule.environment.selected_backend_offline(None))
    }
}

/// The executor-agnostic static plan: topological order, parallel groups,
/// and one [`ScheduledRule`] per schedulable instance.
#[derive(Debug, Clone)]
pub struct ScheduledPlan {
    pub order: Vec<String>,
    pub groups: Vec<Vec<String>>,
    pub rules: HashMap<String, ScheduledRule>,
    /// Ready-rule tie-break policy and per-instance keys (`[engine]
    /// dispatch_order`, issue #1089). The default keeps the historical
    /// name ordering, so plans built outside [`ScheduledPlan::build`] are
    /// unaffected.
    pub dispatch: DispatchKeys,
}

impl ScheduledPlan {
    /// Build the plan from an expanded config + DAG.
    pub fn build(
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        workdir: &Path,
        env_resolver: &EnvironmentResolver,
        wildcard_values: &HashMap<String, String>,
    ) -> Result<Self> {
        Self::build_with_sensitive(config, dag, workdir, env_resolver, wildcard_values, &[])
    }

    /// [`Self::build`] with `sensitive = true` config values routed out of
    /// every rule command BEFORE the environment wrapper is built (issue
    /// #1120 / ledger RB-12).
    ///
    /// Ordering is load-bearing: the local executor routes the raw command
    /// first ([`crate::executor::process`]), so the docker/singularity
    /// wrappers see the `OXO_FLOW_SENSITIVE_<n>` reference and forward the
    /// value by name (`docker run -e NAME`, `SINGULARITYENV_NAME`) instead of
    /// re-expanding the literal into the container argv. Routing the wrapped
    /// text afterwards left the cluster path with the pre-#1176 leak: the
    /// value was re-materialized on the compute node. One binding table per
    /// plan keeps every rule and array element on the same variable names.
    pub fn build_with_sensitive(
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        workdir: &Path,
        env_resolver: &EnvironmentResolver,
        wildcard_values: &HashMap<String, String>,
        sensitive_values: &[String],
    ) -> Result<Self> {
        Self::build_with_sensitive_token(
            config,
            dag,
            workdir,
            env_resolver,
            wildcard_values,
            sensitive_values,
            "default",
        )
    }

    /// [`Self::build_with_sensitive`] with the per-submission pre_exec marker
    /// token threaded into every rule command (issue #1599 review finding:
    /// markers are namespaced per submission so a stale marker from an
    /// earlier run or a standalone `cluster submit` cannot collide).
    pub fn build_with_sensitive_token(
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        workdir: &Path,
        env_resolver: &EnvironmentResolver,
        wildcard_values: &HashMap<String, String>,
        sensitive_values: &[String],
        pre_exec_token: &str,
    ) -> Result<Self> {
        let order = dag.execution_order()?;
        let groups = dag.parallel_groups()?;
        let bindings = crate::executor::process::sensitive_bindings(sensitive_values);
        let mut rules = HashMap::new();
        for name in &order {
            if let Some(sr) = build_rule(
                name,
                config,
                dag,
                workdir,
                env_resolver,
                wildcard_values,
                &bindings,
                pre_exec_token,
            )? {
                rules.insert(name.clone(), sr);
            }
        }
        Ok(Self {
            order,
            groups,
            rules,
            dispatch: DispatchKeys::from_config(config),
        })
    }

    /// Build the plan with the run's scratch directory exported into every
    /// job shell (`[engine] tmp_dir` / `OXO_FLOW_TMPDIR`, issues #907 +
    /// #1013 C2). Cluster jobs do not inherit the submit host's `TMPDIR`
    /// (the generated job script admits only the env allowlist — issue
    /// #1108, RB-15), so the scratch exports must be part of the rendered
    /// command itself — placed after the `cd` guard and OUTSIDE the
    /// environment wrapper so wrapped child processes (conda/pixi/venv
    /// run, containers with host mounts) inherit `TMPDIR`. The local
    /// executor instead injects `TMPDIR`/`TMP`/`TEMP` into the process
    /// env directly (`insert_tmpdir_vars`) and must keep using
    /// [`ScheduledPlan::build`].
    pub fn build_with_scratch(
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        workdir: &Path,
        env_resolver: &EnvironmentResolver,
        wildcard_values: &HashMap<String, String>,
        tmp_dir: Option<&Path>,
    ) -> Result<Self> {
        Self::build_with_scratch_and_sensitive(
            config,
            dag,
            workdir,
            env_resolver,
            wildcard_values,
            tmp_dir,
            &[],
        )
    }

    /// [`Self::build_with_scratch`] plus pre-wrapper sensitive-value routing
    /// (issue #1120 / ledger RB-12) — the production cluster-run entry point.
    pub fn build_with_scratch_and_sensitive(
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        workdir: &Path,
        env_resolver: &EnvironmentResolver,
        wildcard_values: &HashMap<String, String>,
        tmp_dir: Option<&Path>,
        sensitive_values: &[String],
    ) -> Result<Self> {
        Self::build_with_scratch_and_sensitive_token(
            config,
            dag,
            workdir,
            env_resolver,
            wildcard_values,
            tmp_dir,
            sensitive_values,
            "default",
        )
    }

    /// [`Self::build_with_scratch_and_sensitive`] with the per-submission
    /// pre_exec marker token (issue #1599 review finding) — the production
    /// cluster-run entry point.
    #[allow(clippy::too_many_arguments)]
    pub fn build_with_scratch_and_sensitive_token(
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        workdir: &Path,
        env_resolver: &EnvironmentResolver,
        wildcard_values: &HashMap<String, String>,
        tmp_dir: Option<&Path>,
        sensitive_values: &[String],
        pre_exec_token: &str,
    ) -> Result<Self> {
        let mut plan = Self::build_with_sensitive_token(
            config,
            dag,
            workdir,
            env_resolver,
            wildcard_values,
            sensitive_values,
            pre_exec_token,
        )?;
        for rule in plan.rules.values_mut() {
            apply_tmp_dir_exports(rule, tmp_dir);
        }
        Ok(plan)
    }

    /// Route `sensitive = true` config values out of every already-wrapped
    /// job shell (issue #1120 / ledger RB-12).
    ///
    /// This is the post-wrapper safety net for plans built by
    /// [`Self::build`]: the production cluster path pre-routes the raw
    /// command through [`Self::build_with_sensitive`], which is the only
    /// ordering that lets the docker/singularity wrappers forward the value
    /// by name. Calling this on a plan that has no literal left is a no-op;
    /// on a plan that still carries one, the reference replaces it before any
    /// manifest/spec is rendered.
    ///
    /// Returns the routed `VAR -> value` bindings, sorted key order, for
    /// callers that must hand the values to an actual injection channel.
    pub fn route_sensitive_values(
        &mut self,
        values: &[String],
    ) -> std::collections::BTreeMap<String, String> {
        let mut env = std::collections::BTreeMap::new();
        if values.is_empty() {
            return env;
        }
        // One binding table for the WHOLE plan: every instance of every rule
        // must agree on which `OXO_FLOW_SENSITIVE_<n>` name carries which
        // value — cloud backends project those names into a secret channel
        // shared by every element of an array job.
        let bindings = crate::executor::process::sensitive_bindings(values);
        for sr in self.rules.values_mut() {
            let (cmd, refs) = crate::executor::process::route_sensitive_values_with_bindings(
                &sr.shell_cmd,
                &bindings,
            );
            sr.shell_cmd = cmd;
            // The bare rendered sibling carries the same user text, so route
            // it with the same binding table (issue #1603).
            let (unwrapped, unwrapped_refs) =
                crate::executor::process::route_sensitive_values_with_bindings(
                    &sr.unwrapped_shell_cmd,
                    &bindings,
                );
            sr.unwrapped_shell_cmd = unwrapped;
            env.extend(refs);
            env.extend(unwrapped_refs);
        }
        env
    }

    /// Append newly created instances after a checkpoint re-entry (P3) or
    /// runtime-discovered `output_pattern` fan-out (issue #1581).
    ///
    /// `tmp_dir` carries the run's scratch directory (`[engine] tmp_dir` /
    /// `OXO_FLOW_TMPDIR`) so a runtime-discovered instance gets the same
    /// `TMPDIR`/`TMP`/`TEMP` exports as every rule in the initial plan
    /// (issue #1588): the cluster job script starts from the scheduler's
    /// clean environment, exactly like the initial submission.
    ///
    /// `pre_exec_token` is the per-submission marker token the initial plan
    /// was built with (issue #1599 review finding): the hook guard embeds it
    /// in the marker path, so runtime-discovered instances must use the same
    /// token for settle to find and clean their markers.
    #[allow(clippy::too_many_arguments)]
    pub fn merge_new_instances(
        &mut self,
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        workdir: &Path,
        env_resolver: &EnvironmentResolver,
        wildcard_values: &HashMap<String, String>,
        tmp_dir: Option<&Path>,
        new_names: &[String],
        sensitive_bindings: &[(String, String)],
    ) -> Result<()> {
        self.merge_new_instances_token(
            config,
            dag,
            workdir,
            env_resolver,
            wildcard_values,
            tmp_dir,
            new_names,
            sensitive_bindings,
            "default",
        )
    }

    /// [`Self::merge_new_instances`] with the run's pre_exec marker token
    /// (issue #1599 review finding): runtime-discovered instances must write
    /// their hook markers under the same per-submission namespace the
    /// initial plan used, or settle cannot clean/suppress them.
    #[allow(clippy::too_many_arguments)]
    pub fn merge_new_instances_token(
        &mut self,
        config: &WorkflowConfig,
        dag: &WorkflowDag,
        workdir: &Path,
        env_resolver: &EnvironmentResolver,
        wildcard_values: &HashMap<String, String>,
        tmp_dir: Option<&Path>,
        new_names: &[String],
        sensitive_bindings: &[(String, String)],
        pre_exec_token: &str,
    ) -> Result<()> {
        for name in new_names {
            if let Some(mut sr) = build_rule(
                name,
                config,
                dag,
                workdir,
                env_resolver,
                wildcard_values,
                sensitive_bindings,
                pre_exec_token,
            )? {
                apply_tmp_dir_exports(&mut sr, tmp_dir);
                self.rules.insert(name.clone(), sr);
                self.order.push(name.clone());
            }
        }
        self.groups = dag.parallel_groups()?;
        // Rebuild the dispatch keys: checkpoint re-entry can create new
        // instances, and their expansion provenance is only known now.
        self.dispatch = DispatchKeys::from_config(config);
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)] // threads the plan-builder context plus the per-submission token once
fn build_rule(
    name: &str,
    config: &WorkflowConfig,
    dag: &WorkflowDag,
    workdir: &Path,
    env_resolver: &EnvironmentResolver,
    wildcard_values: &HashMap<String, String>,
    sensitive_bindings: &[(String, String)],
    pre_exec_token: &str,
) -> Result<Option<ScheduledRule>> {
    let rule = config.get_rule(name).ok_or_else(|| OxoFlowError::Config {
        message: format!("rule '{name}' not found in workflow"),
    })?;
    // Issue #1631: the scheduler pins the job's working directory with an
    // ABSOLUTE path (`#SBATCH --chdir`, `-wd`, `-cwd`, or a PBS body `cd`).
    // A relative workdir folded into the `cd` guard would run AFTER that
    // change and point at a child that does not exist. Resolve once here
    // lexically so the guard, `ScheduledRule::workdir`, and every derived
    // path consumer (`[cluster.volume]` roots, Kubernetes hostPath mounts,
    // container bind checks) keep the authored absolute/symlink spelling;
    // canonicalizing here broke symlinked volume-root comparisons (issue
    // #1637 review). Lexical resolution never fails for a workdir the run
    // has not created yet.
    let workdir = crate::backend::cluster::lexical_absolute_workdir(workdir);
    // Merge this instance's own fan-out bindings exactly as the local
    // executor's `execute_rule_with_bindings` does (issue #1470 review):
    // a transform-generated map/combine stage keeps the authored text, so
    // its `{log}`-style tokens resolve from the carried combo — the same
    // scope the new dry-run preview and the runtime gate see. Without it
    // the cluster pre-submit placeholder gate rejected jobs the local path
    // executes successfully.
    let mut rendering_values = wildcard_values.clone();
    for (key, value) in config.instance_bindings(name) {
        rendering_values.insert(key, value);
    }
    // Cluster jobs carry the rule's `pre_exec` inside the job script
    // (issue #1599): the scheduler path never enters the local executor
    // that runs the hook separately, so the shared builder renders it
    // after the envvar exports and before the rule body with a fail-fast
    // guard. `container_image.command` is built from the same command
    // below, so Kubernetes-style image rendering keeps the hook too.
    let Some(cmd) = build_execution_command_with_pre_exec(
        rule,
        &rendering_values,
        &config.workflow.interpreter_map,
        crate::scheduler::detect_system_limits(),
        name,
        pre_exec_token,
    )?
    else {
        return Ok(None); // no shell/script — not schedulable
    };
    // The prelude goes INSIDE the environment wrapper, matching the local
    // executor (issue #92): prepending outside would leave the wrapped
    // command (conda run / docker run bash -c) without fail-fast semantics.
    let cmd = config.defaults.apply_shell_prelude(&cmd);
    // Issue #1177/#1120: container backends discover their automatic host
    // bind mounts from the PRE-routing text, and the wrapper itself must see
    // the routed reference so docker forwards by name (`-e NAME`) instead of
    // re-expanding the literal on the compute node — the same ordering the
    // local executor uses.
    // Issue #1605: selection follows the resolver (`prefer` / operator
    // override / host capability), never the legacy first-declared field.
    let selected_backend = if rule.environment.is_empty() {
        None
    } else {
        Some(
            env_resolver
                .selected_backend_or_offline_with_env(&rule.environment, &rule.envvars)
                .to_string(),
        )
    };
    let external_mounts =
        if selected_backend.as_deref() == Some("docker") && !sensitive_bindings.is_empty() {
            Some(crate::environment::external_bind_mounts_for(
                &cmd,
                &workdir,
                sensitive_bindings,
            ))
        } else {
            None
        };
    let cmd = if sensitive_bindings.is_empty() {
        cmd
    } else {
        crate::executor::process::route_sensitive_values_with_bindings(&cmd, sensitive_bindings).0
    };
    let wrapped = env_resolver
        .wrap_command_with_external_mounts_env(
            &cmd,
            &rule.environment,
            &rule.envvars,
            Some(&rule.resources),
            &workdir,
            external_mounts.as_deref(),
        )
        .map_err(|e| OxoFlowError::Config {
            message: format!("environment wrapping failed for '{name}': {e}"),
        })?;
    let dependencies = dag.dependencies(name).unwrap_or_default();
    // #534: the run dir is a host path — quote it like environment.rs
    // quotes the identical path elsewhere (a `'` in the path broke out of
    // the quoting and injected).
    let quoted_workdir =
        crate::environment::escape_for_sh_single_quote(&workdir.display().to_string());
    // Issue #1603: keep the bare rendered rule shell beside the wrapped one.
    // `cmd` at this point carries the prelude and the routed sensitive
    // references — the same text the wrapper received.
    let unwrapped_shell_cmd = format!("cd '{quoted_workdir}' && {cmd}");
    let shell_cmd = format!("cd '{quoted_workdir}' && {wrapped}");
    // Issue #1388: keep the wrapper-free command beside the wrapped one, so an
    // image-rendering backend (Kubernetes) can run the environment as the
    // job's own image instead of starting a container runtime inside the job.
    let container_image =
        container_image_render_with_resolver(rule, &unwrapped_shell_cmd, env_resolver);
    let template = config
        .template_of(name)
        .map(str::to_string)
        .unwrap_or_else(|| name.to_string());
    Ok(Some(ScheduledRule {
        rule: rule.clone(),
        template,
        shell_cmd,
        unwrapped_shell_cmd,
        container_image,
        selected_backend,
        workdir,
        dependencies,
        wildcard_values: rendering_values,
    }))
}

/// Re-exec the test binary with sentinel ambient credentials exported and
/// assert that `backend`'s generated job bodies carry none of them (issue
/// #1171).
///
/// The cloud generators build their body from the rule and the rendered
/// command only — the job's environment is the image ENV plus what the
/// engine writes into the manifest, never the submit host's ambient
/// environment. This probe pins that boundary per backend.
///
/// A child process is required because `std::env::set_var` is unsafe in
/// edition 2024 and this crate is `#![forbid(unsafe_code)]`, so the test
/// cannot inject the sentinels into its own environment. The child is
/// re-executed with `--ignored --exact` and runs
/// [`tests::submit_host_ambient_probe_child`].
#[cfg(test)]
pub(crate) fn assert_tencent_env_id_probe() {
    // The child carries TENCENTBATCH_ENV_ID (set_var is unsafe in edition
    // 2024) and asserts the generated task references the named env with
    // no inline ComputeEnv.
    let exe = std::env::current_exe().expect("test binary path");
    let output = std::process::Command::new(exe)
        .args([
            "--exact",
            "backend::tencent_batch::tests::tencent_env_id_probe_child",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("TENCENTBATCH_ENV_ID", "env-i247hzxa")
        .output()
        .expect("failed to re-exec the test binary for the env-id probe");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the tencent env-id probe failed\n--- child stdout ---\n{stdout}\n--- child stderr ---\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("TENCENT_ENV_ID_PROBE_OK"),
        "the env-id probe child did not run\n--- child stdout ---\n{stdout}"
    );
}

#[cfg(test)]
pub(crate) fn assert_cloud_body_ignores_submit_host_env(backend: &str) {
    let exe = std::env::current_exe().expect("test binary path");
    let output = std::process::Command::new(exe)
        .args([
            "--exact",
            "backend::tests::submit_host_ambient_probe_child",
            "--ignored",
            "--test-threads=1",
            "--nocapture",
        ])
        .env("PROBE_CLOUD_BACKEND", backend)
        .env("SENTINEL_AMBIENT", "leak-canary")
        .env("ANTHROPIC_AUTH_TOKEN", "leak-token")
        .env("OXO_FLOW_MASTER_KEY", "leak-key")
        .output()
        .expect("failed to re-exec the test binary for the ambient-leak probe");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the {backend} job body leaked submit-host ambient state\n\
         --- child stdout ---\n{stdout}\n--- child stderr ---\n{}",
        String::from_utf8_lossy(&output.stderr),
    );
    // A filter that matches no test exits 0, so the handshake is what proves
    // the probe actually ran (a renamed child must not make this vacuous).
    assert!(
        stdout.contains(&format!("CLOUD_AMBIENT_PROBE_OK {backend}")),
        "the ambient-leak probe child did not run for {backend}\n--- child stdout ---\n{stdout}"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::WorkflowConfig;
    use crate::dag::WorkflowDag;
    use crate::environment::EnvironmentResolver;
    use crate::executor::process::build_execution_command;
    use std::collections::HashMap;

    fn demo_config(dir: &std::path::Path) -> WorkflowConfig {
        let toml = r#"
            [workflow]
            name = "demo"
            [config]
            ref = "/data/ref.fa"
            [[sample_groups]]
            name = "batch"
            samples = ["S1", "S2"]
            [[rules]]
            name = "preprocess"
            shell = "cp {config.ref} ref.bak"
            output = ["ref.bak"]
            [[rules]]
            name = "analyze"
            input = ["ref.bak"]
            output = ["out/{sample}.txt"]
            shell = "touch out/{sample}.txt"
        "#;
        let path = dir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        WorkflowConfig::from_file(&path).unwrap()
    }

    fn values() -> HashMap<String, String> {
        HashMap::from([("config.ref".to_string(), "/data/ref.fa".to_string())])
    }

    #[test]
    fn build_prepends_shell_prelude_before_cd_guard() {
        // issue #92: the cluster plan applies the prelude to the WHOLE
        // script — before the cd guard — so set -e also aborts on a failed
        // cd, and the command line stays guarded.
        let dir = tempfile::tempdir().unwrap();
        let mut config = demo_config(dir.path());
        config.defaults.shell_prelude = Some("set -euo pipefail".to_string());
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            std::path::Path::new("/tmp/wf"),
            &EnvironmentResolver::new(),
            &values(),
        )
        .unwrap();
        let r = &plan.rules["preprocess"];
        assert!(
            r.shell_cmd
                .starts_with("cd '/tmp/wf' && set -euo pipefail\n"),
            "prelude must sit inside the wrapped command, after the cd guard: {}",
            r.shell_cmd
        );
    }

    #[test]
    fn scheduled_plan_resolves_a_relative_workdir_for_the_cd_guard() {
        // Issue #1631: the scheduler pins `#SBATCH --chdir` with an absolute
        // path; a relative `cd '<workdir>'` guard would run after it and point
        // at a child that does not exist. The plan resolves the workdir once
        // (even before the directory exists) and matches an absolute input.
        let dir = tempfile::tempdir().unwrap();
        let mut config = demo_config(dir.path());
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let relative =
            std::path::PathBuf::from(format!("oxo-relative-workdir-probe-{}", std::process::id()));
        let expected = std::env::current_dir().unwrap().join(&relative);
        assert!(!expected.exists(), "probe path must not exist yet");
        let from_relative = ScheduledPlan::build(
            &config,
            &dag,
            &relative,
            &EnvironmentResolver::new(),
            &values(),
        )
        .unwrap();
        let from_absolute = ScheduledPlan::build(
            &config,
            &dag,
            &expected,
            &EnvironmentResolver::new(),
            &values(),
        )
        .unwrap();
        let quoted =
            crate::environment::escape_for_sh_single_quote(&expected.display().to_string());
        let guard = format!("cd '{quoted}' && ");
        assert!(!from_relative.rules.is_empty());
        for (name, rule) in &from_relative.rules {
            assert_eq!(rule.workdir, expected, "{name}: workdir must be absolute");
            assert!(
                rule.shell_cmd.starts_with(&guard),
                "{name}: wrapped guard must be absolute: {}",
                rule.shell_cmd
            );
            assert!(
                rule.unwrapped_shell_cmd.starts_with(&guard),
                "{name}: unwrapped guard must be absolute: {}",
                rule.unwrapped_shell_cmd
            );
            let absolute_peer = &from_absolute.rules[name];
            assert_eq!(rule.workdir, absolute_peer.workdir, "{name}");
            assert_eq!(rule.shell_cmd, absolute_peer.shell_cmd, "{name}");
            assert_eq!(
                rule.unwrapped_shell_cmd, absolute_peer.unwrapped_shell_cmd,
                "{name}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn scheduled_plan_preserves_authored_symlink_workdir_spelling() {
        // Issue #1637 review: canonicalizing the plan workdir rewrites a
        // symlinked workdir to its target and breaks `[cluster.volume]` /
        // hostPath / bind-path consumers that compare the authored path.
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        let proj = real.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let authored = link.join("proj");
        let canonical = std::fs::canonicalize(&proj).unwrap();
        assert_eq!(
            std::fs::canonicalize(&authored).unwrap(),
            canonical,
            "authored path must resolve to the real directory"
        );

        let mut config = demo_config(dir.path());
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            &authored,
            &EnvironmentResolver::new(),
            &values(),
        )
        .unwrap();
        let quoted =
            crate::environment::escape_for_sh_single_quote(&authored.display().to_string());
        let guard = format!("cd '{quoted}' && ");
        for (name, rule) in &plan.rules {
            assert_eq!(
                rule.workdir, authored,
                "{name}: plan must keep the authored symlink spelling"
            );
            assert!(
                rule.shell_cmd.starts_with(&guard),
                "{name}: guard must keep the authored symlink spelling: {}",
                rule.shell_cmd
            );
            assert!(
                rule.unwrapped_shell_cmd.starts_with(&guard),
                "{name}: unwrapped guard must keep the authored spelling: {}",
                rule.unwrapped_shell_cmd
            );
        }
    }

    #[test]
    fn build_with_scratch_exports_tmpdir_after_cd_guard() {
        // issue #1013 C2: cluster job shells start from the scheduler's
        // clean environment, so the run's scratch directory (issue #907)
        // must be exported into every job script — after the cd guard and
        // OUTSIDE the environment wrapper, so wrapped child processes
        // (conda/pixi/venv run) inherit TMPDIR. `build` (no scratch) must
        // stay byte-identical to the pre-#1013 output.
        let dir = tempfile::tempdir().unwrap();
        let mut config = demo_config(dir.path());
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build_with_scratch(
            &config,
            &dag,
            std::path::Path::new("/tmp/wf"),
            &EnvironmentResolver::new(),
            &values(),
            Some(std::path::Path::new("/scratch/oxo")),
        )
        .unwrap();
        let r = &plan.rules["preprocess"];
        assert!(
            r.shell_cmd.starts_with(
                "cd '/tmp/wf' && export TMPDIR='/scratch/oxo' TMP='/scratch/oxo' \
                 TEMP='/scratch/oxo' && "
            ),
            "exports must follow the cd guard and precede the wrapped command: {}",
            r.shell_cmd
        );
        // Issue #1603: the bare rendered sibling carries the same splice.
        assert!(
            r.unwrapped_shell_cmd.starts_with(
                "cd '/tmp/wf' && export TMPDIR='/scratch/oxo' TMP='/scratch/oxo' \
                 TEMP='/scratch/oxo' && "
            ),
            "the unwrapped shell must carry the same exports after the cd guard: {}",
            r.unwrapped_shell_cmd
        );
        if let Some(render) = &r.container_image {
            assert_eq!(
                render.command, r.unwrapped_shell_cmd,
                "the wrapper-free container command and unwrapped shell must agree"
            );
        }
        let plain = ScheduledPlan::build(
            &config,
            &dag,
            std::path::Path::new("/tmp/wf"),
            &EnvironmentResolver::new(),
            &values(),
        )
        .unwrap();
        assert!(
            !plain.rules["preprocess"].shell_cmd.contains("TMPDIR"),
            "no-scratch build must leave the ambient environment untouched: {}",
            plain.rules["preprocess"].shell_cmd
        );
        assert!(
            !plain.rules["preprocess"]
                .unwrapped_shell_cmd
                .contains("TMPDIR"),
            "no-scratch build must leave the unwrapped shell untouched: {}",
            plain.rules["preprocess"].unwrapped_shell_cmd
        );
    }

    #[test]
    fn merge_new_instances_applies_tmp_dir_exports_and_none_stays_plain() {
        // Issue #1588: runtime-discovered output_pattern consumers are
        // merged into the plan mid-run, AFTER the initial scratch-export
        // pass. They must receive the same TMPDIR/TMP/TEMP exports as every
        // rule in the initial plan (job shell AND wrapper-free container
        // command), and a merge with `None` must stay byte-identical to an
        // ordinary no-scratch plan.
        let build_plan = |scratch: Option<&Path>| -> ScheduledPlan {
            let dir = tempfile::tempdir().unwrap();
            let toml = r#"
[workflow]
name = "discover-tmpdir"

[[rules]]
name = "split"
output_pattern = "chunks/{i}.txt"
shell = "mkdir -p chunks && for i in 1 2; do echo $i > chunks/$i.txt; done"

[[rules]]
name = "collect"
input = ["chunks/{i}.txt"]
output = ["merged/{i}.txt"]
shell = "mkdir -p merged && cp {input} {output}"

[[rules]]
name = "viz"
input = ["chunks/{i}.txt"]
output = ["viz/{i}.txt"]
shell = "mkdir -p viz && cp {input} {output}"
environment = { docker = "busybox:1.36" }
"#;
            let path = dir.path().join("wf.oxoflow");
            std::fs::write(&path, toml).unwrap();
            let mut config = WorkflowConfig::from_file(&path).unwrap();
            config.apply_defaults();
            config.expand_wildcards().unwrap();
            assert!(config.get_rule("collect").is_none(), "consumer deferred");
            for i in [1, 2] {
                let f = dir.path().join(format!("chunks/{i}.txt"));
                std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                std::fs::write(&f, i.to_string()).unwrap();
            }
            let split = config.get_rule("split").cloned().unwrap();
            let combos = config
                .discover_output_pattern_files(&split, dir.path())
                .unwrap();
            let added = config.contribute_output_pattern_domain("split", combos);
            assert_eq!(added, 2);
            // Initial plan built BEFORE the deferred consumers exist — the
            // exact state the cluster driver has when discovery fires.
            let initial_dag = WorkflowDag::from_rules(&config.rules).unwrap();
            let mut plan = ScheduledPlan::build_with_scratch(
                &config,
                &initial_dag,
                std::path::Path::new("/tmp/wf"),
                &EnvironmentResolver::new(),
                &HashMap::new(),
                scratch,
            )
            .unwrap();
            assert!(!plan.rules.contains_key("collect_1"));
            assert!(!plan.rules.contains_key("viz_1"));

            let new_names = config.expand_output_pattern_consumers().unwrap();
            assert!(
                new_names.contains(&"collect_1".to_string())
                    && new_names.contains(&"viz_1".to_string()),
                "discovered: {new_names:?}"
            );
            let dag = WorkflowDag::from_rules(&config.rules).unwrap();
            plan.merge_new_instances(
                &config,
                &dag,
                std::path::Path::new("/tmp/wf"),
                &EnvironmentResolver::new(),
                &HashMap::new(),
                scratch,
                &new_names,
                &[],
            )
            .unwrap();
            plan
        };

        let scratch = Path::new("/scratch/oxo");
        let with_tmp = build_plan(Some(scratch));
        let exports = "export TMPDIR='/scratch/oxo' TMP='/scratch/oxo' TEMP='/scratch/oxo' && ";
        for name in ["collect_1", "collect_2", "viz_1", "viz_2"] {
            let r = &with_tmp.rules[name];
            assert!(
                r.shell_cmd
                    .starts_with(&format!("cd '/tmp/wf' && {exports}")),
                "{name} shell_cmd must carry the scratch exports: {}",
                r.shell_cmd
            );
        }
        let viz = with_tmp.rules["viz_1"]
            .container_image
            .as_ref()
            .expect("docker environment is renderable");
        assert!(
            viz.command
                .starts_with(&format!("cd '/tmp/wf' && {exports}")),
            "wrapper-free command must carry the scratch exports: {}",
            viz.command
        );

        // `None` tmp_dir: merged instances carry no exports at all.
        let plain = build_plan(None);
        for name in ["collect_1", "collect_2", "viz_1", "viz_2"] {
            let r = &plain.rules[name];
            assert!(
                !r.shell_cmd.contains("TMPDIR"),
                "no-scratch merge must stay plain for {name}: {}",
                r.shell_cmd
            );
        }
        // And the initial plan's rule is identical in both scratch
        // dispositions apart from the export prefix.
        assert!(!plain.rules["split"].shell_cmd.contains("TMPDIR"));
        assert!(
            with_tmp.rules["split"]
                .shell_cmd
                .starts_with(&format!("cd '/tmp/wf' && {exports}"))
        );
    }

    /// A one-rule plan whose rule declares `environment` (issue #1388
    /// fixtures), built through the canonical TOML/plan path.
    fn environment_plan(environment: &str) -> ScheduledPlan {
        environment_plan_with(environment, &EnvironmentResolver::new())
    }

    fn environment_plan_with(environment: &str, resolver: &EnvironmentResolver) -> ScheduledPlan {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            "[workflow]\nname = \"env\"\n[[rules]]\nname = \"align\"\n\
             shell = \"bwa mem ref.fa in.fq > out.bam\"\noutput = [\"out.bam\"]\n\
             environment = {{ {environment} }}\n"
        );
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        ScheduledPlan::build(
            &config,
            &dag,
            std::path::Path::new("/tmp/wf"),
            resolver,
            &HashMap::new(),
        )
        .unwrap()
    }

    /// Issue #1388: the plan keeps the wrapper-free command beside the
    /// wrapped one for a renderable container environment — and applies the
    /// scratch exports to BOTH forms, because an image-rendered pod starts
    /// from the same clean scheduler environment.
    #[test]
    fn plan_keeps_the_wrapper_free_command_for_image_rendering() {
        let plan = environment_plan("docker = \"busybox:1.36\"");
        let r = &plan.rules["align"];
        let render = r
            .container_image
            .as_ref()
            .expect("a docker spec must resolve for image rendering");
        assert_eq!(render.kind, "docker");
        assert_eq!(render.spec, "busybox:1.36");
        assert!(
            !render.command.contains("docker run"),
            "the wrapper-free command must not carry the local wrapper: {}",
            render.command
        );
        assert!(
            r.shell_cmd.contains("docker run"),
            "the wrapped command keeps the local wrapper: {}",
            r.shell_cmd
        );
        assert!(
            render.command.starts_with("cd '/tmp/wf' && bwa mem"),
            "the cd guard and the rule command must survive: {}",
            render.command
        );

        // Only a renderable environment gets a descriptor.
        for environment in [
            "conda = \"envs/align.yaml\"",
            "venv = \"venv/\"",
            "singularity = \"/shared/bwa.sif\"",
        ] {
            let plan = environment_plan(environment);
            assert!(
                plan.rules["align"].container_image.is_none(),
                "{environment} must not resolve to an image"
            );
        }
    }

    #[test]
    fn plan_scratch_exports_reach_the_wrapper_free_command() {
        let plan = {
            let dir = tempfile::tempdir().unwrap();
            let toml = "[workflow]\nname = \"env\"\n[[rules]]\nname = \"align\"\n\
                        shell = \"true\"\noutput = [\"out.txt\"]\n\
                        environment = { docker = \"busybox:1.36\" }\n";
            let path = dir.path().join("wf.oxoflow");
            std::fs::write(&path, toml).unwrap();
            let mut config = WorkflowConfig::from_file(&path).unwrap();
            config.apply_defaults();
            config.expand_wildcards().unwrap();
            let dag = WorkflowDag::from_rules(&config.rules).unwrap();
            ScheduledPlan::build_with_scratch(
                &config,
                &dag,
                std::path::Path::new("/tmp/wf"),
                &EnvironmentResolver::new(),
                &HashMap::new(),
                Some(std::path::Path::new("/scratch/oxo")),
            )
            .unwrap()
        };
        let render = plan.rules["align"]
            .container_image
            .as_ref()
            .expect("descriptor");
        let exports = "export TMPDIR='/scratch/oxo' TMP='/scratch/oxo' TEMP='/scratch/oxo' && ";
        assert!(
            render
                .command
                .starts_with(&format!("cd '/tmp/wf' && {exports}")),
            "the wrapper-free command must carry the scratch exports: {}",
            render.command
        );
        assert_eq!(
            render.command, plan.rules["align"].unwrapped_shell_cmd,
            "the wrapper-free container command must match the unwrapped shell"
        );
        assert!(
            !render.command.contains("docker run"),
            "and still no wrapper: {}",
            render.command
        );
    }

    /// Issue #1388: the checkpoint record names each submitted rule's image
    /// (or its explicit fallback), and a digest is recorded only when the
    /// injected offline resolver reports one — never invented.
    #[test]
    fn cluster_image_records_record_image_and_fallback_without_inventing_digests() {
        let plan = {
            let dir = tempfile::tempdir().unwrap();
            let toml = "[workflow]\nname = \"env\"\n\
                        [[rules]]\nname = \"aligned\"\n\
                        shell = \"bwa mem ref.fa in.fq > out.bam\"\noutput = [\"out.bam\"]\n\
                        environment = { docker = \"busybox:1.36\" }\n\
                        [[rules]]\nname = \"aligned2\"\n\
                        shell = \"bwa mem ref2.fa in.fq > out2.bam\"\noutput = [\"out2.bam\"]\n\
                        environment = { docker = \"busybox:1.36\" }\n\
                        [[rules]]\nname = \"qc\"\n\
                        shell = \"fastqc in.fq\"\noutput = [\"qc.html\"]\n\
                        environment = { conda = \"envs/qc.yaml\" }\n\
                        [[rules]]\nname = \"report\"\n\
                        shell = \"echo done\"\noutput = [\"report.txt\"]\n";
            let path = dir.path().join("wf.oxoflow");
            std::fs::write(&path, toml).unwrap();
            let mut config = WorkflowConfig::from_file(&path).unwrap();
            config.apply_defaults();
            config.expand_wildcards().unwrap();
            let dag = WorkflowDag::from_rules(&config.rules).unwrap();
            ScheduledPlan::build(
                &config,
                &dag,
                std::path::Path::new("/tmp/wf"),
                &EnvironmentResolver::new(),
                &HashMap::new(),
            )
            .unwrap()
        };
        let calls = std::cell::Cell::new(0usize);
        let resolve = |kind: &str, spec: &str| -> Option<String> {
            calls.set(calls.get() + 1);
            (kind == "docker" && spec.contains("busybox"))
                .then(|| "busybox@sha256:feedface".to_string())
        };
        let rules = [
            "aligned".to_string(),
            "aligned2".to_string(),
            "qc".to_string(),
            "report".to_string(),
        ];
        let records = cluster_image_records_with(&plan, &rules, true, &resolve);

        let aligned = &records["aligned"];
        assert_eq!(
            aligned.render,
            crate::executor::checkpoint::ClusterImageRecord::IMAGE
        );
        assert_eq!(aligned.kind, "docker");
        assert_eq!(aligned.spec, "busybox:1.36");
        assert_eq!(
            aligned.resolved_digest.as_deref(),
            Some("busybox@sha256:feedface")
        );
        // The second instance shares the image: one offline inspect, not two.
        assert_eq!(
            records["aligned2"].resolved_digest, aligned.resolved_digest,
            "instances sharing one image must share the resolved digest"
        );
        assert_eq!(
            calls.get(),
            1,
            "the digest must be resolved once per unique image"
        );

        let qc = &records["qc"];
        assert_eq!(
            qc.render,
            crate::executor::checkpoint::ClusterImageRecord::WRAPPER_FALLBACK
        );
        assert_eq!(qc.kind, "conda");
        assert_eq!(qc.spec, "");
        assert_eq!(qc.image, crate::environment::mirrored_spec("ubuntu:latest"));
        assert_eq!(qc.resolved_digest, None);

        // A system rule has no wrapper at all; it is not a fallback.
        assert_eq!(
            records["report"].render,
            crate::executor::checkpoint::ClusterImageRecord::SYSTEM
        );
        assert_eq!(records["report"].kind, "system");

        // `OXO_FLOW_K8S_IMAGE_RENDER=0`: a renderable environment is recorded
        // as the wrapper fallback the manifest will actually use.
        let forced =
            cluster_image_records_with(&plan, &["aligned".to_string()], false, &|_,
                                                                                 _|
             -> Option<
                String,
            > {
                Some("should-not-be-asked".to_string())
            });
        assert_eq!(
            forced["aligned"].render,
            crate::executor::checkpoint::ClusterImageRecord::WRAPPER_FALLBACK
        );
        assert_eq!(forced["aligned"].kind, "docker");
        assert_eq!(forced["aligned"].image, "busybox:1.36");
        assert_eq!(forced["aligned"].resolved_digest, None);

        // No digest anywhere: the field stays absent, not fabricated.
        let unresolved =
            cluster_image_records_with(&plan, &["aligned".to_string()], true, &|_,
                                                                                _|
             -> Option<
                String,
            > {
                None
            });
        assert_eq!(unresolved["aligned"].resolved_digest, None);
    }

    #[test]
    fn with_tmp_dir_exports_leads_unchanged_commands() {
        // The standalone `cluster submit` renderer carries no `cd` guard
        // (the backend pins the working directory separately), so the
        // exports lead the command — and a command whose own body contains
        // `&&` must never have the exports spliced into the middle of it.
        let out = with_tmp_dir_exports(
            "conda run python train.py --seed 1 && python eval.py",
            std::path::Path::new("/scratch/oxo"),
        );
        assert!(
            out.starts_with(
                "export TMPDIR='/scratch/oxo' TMP='/scratch/oxo' TEMP='/scratch/oxo' && "
            ),
            "exports must lead a command without a cd guard: {out}"
        );
        assert!(
            out.ends_with("conda run python train.py --seed 1 && python eval.py"),
            "the command body must survive verbatim: {out}"
        );
        // A guarded command keeps the splice after the cd.
        let guarded = with_tmp_dir_exports("cd '/wf' && make", std::path::Path::new("/s"));
        assert_eq!(
            guarded,
            "cd '/wf' && export TMPDIR='/s' TMP='/s' TEMP='/s' && make"
        );
    }

    #[test]
    fn build_produces_order_groups_and_deps() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = demo_config(dir.path());
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            std::path::Path::new("/tmp/wf"),
            &EnvironmentResolver::new(),
            &values(),
        )
        .unwrap();
        assert_eq!(plan.order, dag.execution_order().unwrap());
        assert_eq!(plan.groups, dag.parallel_groups().unwrap());
        // analyze instances depend on preprocess
        for name in ["analyze_batch_S1", "analyze_batch_S2"] {
            let r = &plan.rules[name];
            assert_eq!(r.dependencies, vec!["preprocess".to_string()]);
            assert!(r.shell_cmd.contains("cd '/tmp/wf'"), "{}", r.shell_cmd);
            assert!(
                r.shell_cmd.contains("out/S1.txt") || r.shell_cmd.contains("out/S2.txt"),
                "{}",
                r.shell_cmd
            );
        }
    }

    #[test]
    fn build_skips_rules_without_shell() {
        let dir = tempfile::tempdir().unwrap();
        let toml = r#"
            [workflow]
            name = "noop-wf"
            [[rules]]
            name = "noop"
            input = ["x.txt"]
        "#;
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plan = ScheduledPlan::build(
            &config,
            &dag,
            std::path::Path::new("/tmp/wf"),
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap();
        assert!(plan.rules.is_empty());
        assert_eq!(plan.order, vec!["noop".to_string()]);
    }

    /// Cloud job bodies are rendered from `shell_cmd`, and an array job's
    /// elements share one secret channel — so the routing table must be
    /// shared across the WHOLE plan. Two rules that use different subsets of
    /// the declared values still agree on every variable name (issue #1120 /
    /// RB-12; review D4).
    #[test]
    fn plan_sensitive_routing_shares_one_binding_table_across_rules() {
        let mk = |cmd: &str| ScheduledRule {
            rule: crate::rule::Rule::default(),
            template: "t".to_string(),
            shell_cmd: cmd.to_string(),
            unwrapped_shell_cmd: cmd.to_string(),
            container_image: None,
            selected_backend: None,
            workdir: std::path::PathBuf::from("/tmp/wf"),
            dependencies: Vec::new(),
            wildcard_values: HashMap::new(),
        };
        let mut plan = ScheduledPlan {
            order: vec!["a".to_string(), "b".to_string()],
            groups: Vec::new(),
            rules: HashMap::from([
                // Rule `a` uses only the shorter value; rule `b` only the
                // longer one. Per-command numbering would bind index 0 to
                // two different values.
                ("a".to_string(), mk("tool --short SHORTVALUE-7")),
                ("b".to_string(), mk("tool --long A-MUCH-LONGER-VALUE-9")),
            ]),
            dispatch: crate::scheduler::DispatchKeys::default(),
        };

        let env = plan.route_sensitive_values(&[
            "SHORTVALUE-7".to_string(),
            "A-MUCH-LONGER-VALUE-9".to_string(),
        ]);

        // Longest-first binding: index 0 = the longer value.
        assert_eq!(
            plan.rules["a"].shell_cmd,
            "tool --short ${OXO_FLOW_SENSITIVE_1}"
        );
        assert_eq!(
            plan.rules["b"].shell_cmd,
            "tool --long ${OXO_FLOW_SENSITIVE_0}"
        );
        // Issue #1603: the unwrapped sibling gets the same shared references.
        assert_eq!(
            plan.rules["a"].unwrapped_shell_cmd,
            "tool --short ${OXO_FLOW_SENSITIVE_1}"
        );
        assert_eq!(
            plan.rules["b"].unwrapped_shell_cmd,
            "tool --long ${OXO_FLOW_SENSITIVE_0}"
        );
        assert_eq!(env.len(), 2);
        assert_eq!(env["OXO_FLOW_SENSITIVE_0"], "A-MUCH-LONGER-VALUE-9");
        assert_eq!(env["OXO_FLOW_SENSITIVE_1"], "SHORTVALUE-7");
        // No literal survives in either command.
        for rule in plan.rules.values() {
            assert!(!rule.shell_cmd.contains("SHORTVALUE-7"));
            assert!(!rule.shell_cmd.contains("A-MUCH-LONGER-VALUE-9"));
            assert!(!rule.unwrapped_shell_cmd.contains("SHORTVALUE-7"));
            assert!(!rule.unwrapped_shell_cmd.contains("A-MUCH-LONGER-VALUE-9"));
        }
    }

    /// Build a one-rule plan whose command embeds a `sensitive = true`
    /// config value, routing it before the environment wrapper (issue #1120
    /// / RB-12).
    fn sensitive_plan(
        workdir: &std::path::Path,
        sentinel: &str,
        shell: &str,
        environment: &str,
    ) -> ScheduledPlan {
        let toml =
            String::from("[workflow]\nname = \"secrets\"\n[[rules]]\nname = \"leak_probe\"\n")
                + &format!("shell = \"{shell}\"\noutput = [\"out.txt\"]\n")
                + environment;
        let path = workdir.join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        ScheduledPlan::build_with_sensitive(
            &config,
            &dag,
            workdir,
            &EnvironmentResolver::new(),
            &HashMap::from([("config.api_token".to_string(), sentinel.to_string())]),
            &[sentinel.to_string()],
        )
        .unwrap()
    }

    /// Routing must happen BEFORE the environment wrapper is built: the
    /// docker wrapper then forwards the routed name (`-e NAME`) instead of
    /// re-expanding the literal into the container argv on the compute node.
    /// Routing the wrapped text (the pre-#1120 cluster ordering) leaves the
    /// literal in `shell_cmd`'s container command — this fails on that
    /// behavior.
    #[test]
    fn build_with_sensitive_routes_before_the_container_wrapper() {
        let sentinel = "SENTINEL_SECRET_VALUE_C3X";
        let dir = tempfile::tempdir().unwrap();
        let plan = sensitive_plan(
            dir.path(),
            sentinel,
            "curl -H 'Authorization: {config.api_token}' https://example.invalid",
            "environment = { docker = \"ubuntu:24.04\" }\n",
        );
        let cmd = &plan.rules["leak_probe"].shell_cmd;
        assert!(
            !cmd.contains(sentinel),
            "the sentinel must not survive routing: {cmd}"
        );
        assert!(
            cmd.contains("-e OXO_FLOW_SENSITIVE_0"),
            "the docker wrapper must forward the routed var by name: {cmd}"
        );
        assert!(
            cmd.contains("${OXO_FLOW_SENSITIVE_0}"),
            "the command must reference the routed var: {cmd}"
        );
        // Issue #1603: the unwrapped sibling is routed identically and stays
        // wrapper-free.
        let unwrapped = &plan.rules["leak_probe"].unwrapped_shell_cmd;
        assert!(
            !unwrapped.contains(sentinel),
            "the sentinel must not survive routing in the unwrapped shell: {unwrapped}"
        );
        assert!(
            unwrapped.contains("${OXO_FLOW_SENSITIVE_0}"),
            "the unwrapped shell must carry the routed reference: {unwrapped}"
        );
        assert!(
            !unwrapped.contains("docker run"),
            "the unwrapped shell must not contain the container wrapper: {unwrapped}"
        );
        // Issue #1388: the wrapper-free sibling carries the SAME reference —
        // on an image-rendered pod the `-e NAME` forwarding is gone, so the
        // reference must resolve through the manifest's secretKeyRef instead.
        let render = plan.rules["leak_probe"]
            .container_image
            .as_ref()
            .expect("the docker environment is renderable");
        assert!(
            !render.command.contains(sentinel),
            "the sentinel must not survive routing in the wrapper-free command: {}",
            render.command
        );
        assert!(
            render.command.contains("${OXO_FLOW_SENSITIVE_0}"),
            "the wrapper-free command must carry the routed reference: {}",
            render.command
        );
        assert!(
            !render.command.contains("docker run"),
            "the wrapper-free command must not start a container runtime: {}",
            render.command
        );

        // Contrast: the pre-routing build path still carries the literal
        // (the documented historical behavior; callers that need routing
        // use the `_with_sensitive` entry points).
        let toml = std::fs::read_to_string(dir.path().join("wf.oxoflow")).unwrap();
        let wf = dir.path().join("plain.oxoflow");
        std::fs::write(&wf, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&wf).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        let plain = ScheduledPlan::build(
            &config,
            &dag,
            dir.path(),
            &EnvironmentResolver::new(),
            &HashMap::from([("config.api_token".to_string(), sentinel.to_string())]),
        )
        .unwrap();
        assert!(
            plain.rules["leak_probe"].shell_cmd.contains(sentinel),
            "build() is the unrouted path; the regression contrast is real"
        );
    }

    #[test]
    fn sensitive_env_file_carries_only_used_refs_and_quotes_values() {
        let bindings = crate::executor::process::sensitive_bindings(&[
            "SENTINEL_USED_VALUE_A1".to_string(),
            "SENTINEL_UNUSED_VALUE_B2".to_string(),
        ]);
        assert_eq!(bindings.len(), 2);
        // Numbering is longest-first, so look the name up by its value.
        let used = bindings
            .iter()
            .find(|(_, value)| value == "SENTINEL_USED_VALUE_A1")
            .expect("binding exists")
            .0
            .clone();
        let contents =
            sensitive_env_file_contents(&bindings, std::slice::from_ref(&used), "system");
        assert!(
            contents.contains(&format!("export {used}='SENTINEL_USED_VALUE_A1'")),
            "the used ref must be exported: {contents}"
        );
        assert!(
            !contents.contains("SENTINEL_UNUSED_VALUE_B2"),
            "an unused value must never enter the env file: {contents}"
        );

        // POSIX single-quote escaping: a quote in the value must not break
        // out of the assignment.
        let hostile = "it's-a-secret";
        let bindings = crate::executor::process::sensitive_bindings(&[hostile.to_string()]);
        let contents = sensitive_env_file_contents(&bindings, &[bindings[0].0.clone()], "system");
        assert!(
            contents.contains(r#"'it'\''s-a-secret'"#),
            "the value must be safely single-quoted: {contents}"
        );
    }

    /// Singularity/apptainer read the container-side value from the
    /// `*ENV_` aliases in the CLI environment — the cluster env file must
    /// spell exactly the aliases the local spawn path exports.
    #[test]
    fn sensitive_env_file_adds_singularity_aliases_only_for_singularity() {
        let bindings =
            crate::executor::process::sensitive_bindings(&["SENTINEL_VALUE_S9".to_string()]);
        let refs = vec![bindings[0].0.clone()];
        let singularity = sensitive_env_file_contents(&bindings, &refs, "singularity");
        assert!(
            singularity.contains("export APPTAINERENV_OXO_FLOW_SENSITIVE_0='SENTINEL_VALUE_S9'")
        );
        assert!(
            singularity.contains("export SINGULARITYENV_OXO_FLOW_SENSITIVE_0='SENTINEL_VALUE_S9'")
        );

        let docker = sensitive_env_file_contents(&bindings, &refs, "docker");
        assert!(!docker.contains("SINGULARITYENV_"));
        assert!(!docker.contains("APPTAINERENV_"));
    }

    #[cfg(unix)]
    #[test]
    fn write_sensitive_env_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SENSITIVE_ENV_FILE_NAME);
        let bindings =
            crate::executor::process::sensitive_bindings(&["SENTINEL_MODE_VALUE_M4".to_string()]);
        write_sensitive_env_file(&path, &bindings, &[bindings[0].0.clone()], "system").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "the secret env file must stay owner-only");
    }

    #[test]
    fn secret_refs_env_parses_name_reference_pairs_and_skips_malformed() {
        let refs = secret_refs_from(Some(
            "OXO_FLOW_SENSITIVE_0=projects/p/secrets/s/versions/latest;\
             OXO_FLOW_SENSITIVE_1 = projects/p/secrets/t/versions/3\n\
             broken-entry, =missing-name, OXO_FLOW_SENSITIVE_2=",
        ));
        assert_eq!(
            refs.get("OXO_FLOW_SENSITIVE_0").map(String::as_str),
            Some("projects/p/secrets/s/versions/latest")
        );
        assert_eq!(
            refs.get("OXO_FLOW_SENSITIVE_1").map(String::as_str),
            Some("projects/p/secrets/t/versions/3")
        );
        assert!(!refs.contains_key("broken-entry"));
        assert!(!refs.contains_key("OXO_FLOW_SENSITIVE_2"));
        assert!(secret_refs_from(None).is_empty());
    }

    /// Whether an `env` entry is the engine's own routed sensitive
    /// reference (issue #1120 / #1176): the ONLY legitimate `env` channel a
    /// generated cloud body may carry. Deployment credentials never look
    /// like this.
    fn is_routed_secret_env_entry(entry: &serde_json::Value) -> bool {
        let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
            return false;
        };
        let Some(suffix) = name.strip_prefix(crate::executor::process::SENSITIVE_ENV_BASE) else {
            return false;
        };
        let suffix = suffix.strip_prefix('_').unwrap_or("");
        !suffix.is_empty()
            && suffix.bytes().all(|b| b.is_ascii_digit())
            && entry.pointer("/valueFrom/secretKeyRef").is_some()
    }

    /// The first environment channel in `value` that is NOT an engine-routed
    /// sensitive reference, if any. A cloud job's environment is the image
    /// ENV plus what the engine writes — and the engine writes no submit-host
    /// state (issue #1171); the one channel it does write is the
    /// `OXO_FLOW_SENSITIVE_<n>` secret reference.
    fn env_channel_violation(value: &serde_json::Value) -> Option<String> {
        match value {
            serde_json::Value::Object(map) => {
                for (key, child) in map {
                    if key == "env" {
                        let routed = child.as_array().is_some_and(|items| {
                            !items.is_empty() && items.iter().all(is_routed_secret_env_entry)
                        });
                        if !routed {
                            return Some(format!(
                                "'env' carries something other than OXO_FLOW_SENSITIVE_<n> secretKeyRef entries: {child}"
                            ));
                        }
                        continue;
                    }
                    if key == "environment" {
                        if is_gcp_secret_variables_environment(child) {
                            continue;
                        }
                        return Some(format!("an 'environment' channel: {child}"));
                    }
                    if let Some(violation) = env_channel_violation(child) {
                        return Some(violation);
                    }
                }
                None
            }
            serde_json::Value::Array(items) => items.iter().find_map(env_channel_violation),
            _ => None,
        }
    }

    /// True for the one legitimate GCP Batch environment block: a
    /// `secretVariables` map whose every entry is an `OXO_FLOW_SENSITIVE_<n>`
    /// name pointing at a Secret Manager resource path. Anything else —
    /// plaintext `variables`, a literal value under `secretVariables`, an
    /// extra key — is a leak channel and must fail the boundary test.
    fn is_gcp_secret_variables_environment(value: &serde_json::Value) -> bool {
        let Some(map) = value.as_object() else {
            return false;
        };
        if map.len() != 1 {
            return false;
        }
        let Some(vars) = map
            .get("secretVariables")
            .and_then(serde_json::Value::as_object)
        else {
            return false;
        };
        !vars.is_empty()
            && vars.iter().all(|(name, reference)| {
                name.starts_with("OXO_FLOW_SENSITIVE_")
                    && reference.as_str().is_some_and(is_gcp_secret_resource)
            })
    }

    /// A Secret Manager resource name, not a value: `projects/<p>/secrets/<s>/
    /// versions/<v>` (the `/locations/<l>/` variant keeps the same `/secrets/`
    /// and `/versions/` markers).
    fn is_gcp_secret_resource(reference: &str) -> bool {
        reference.starts_with("projects/")
            && reference.contains("/secrets/")
            && reference.contains("/versions/")
            && !reference.contains(char::is_whitespace)
    }

    /// Fail when a generated cloud job body carries a submit-host environment
    /// channel. The engine's own routed sensitive references are the single
    /// allowed `env` channel.
    fn assert_no_env_channel(value: &serde_json::Value, backend: &str, shape: &str) {
        if let Some(violation) = env_channel_violation(value) {
            panic!(
                "{backend} {shape} body must carry no submit-host environment channel — {violation}"
            );
        }
    }

    /// The detector must accept the legitimate #1176 secret-reference block
    /// and reject every other environment channel — pinning the predicate so
    /// a future relaxation cannot silently reopen the leak.
    #[test]
    fn env_channel_detector_accepts_only_routed_secret_refs() {
        let routed = serde_json::json!({
            "spec": {"containers": [{"env": [{
                "name": "OXO_FLOW_SENSITIVE_0",
                "valueFrom": {"secretKeyRef": {
                    "name": "oxoflow-secrets",
                    "key": "OXO_FLOW_SENSITIVE_0"
                }}
            }]}]}
        });
        assert_eq!(env_channel_violation(&routed), None);

        let ambient = serde_json::json!({"env": [{"name": "USER", "value": "wsx"}]});
        assert!(env_channel_violation(&ambient).is_some());

        let mixed = serde_json::json!({"env": [
            {"name": "OXO_FLOW_SENSITIVE_0",
             "valueFrom": {"secretKeyRef": {"name": "s", "key": "OXO_FLOW_SENSITIVE_0"}}},
            {"name": "AWS_ACCESS_KEY_ID", "value": "x"}
        ]});
        assert!(env_channel_violation(&mixed).is_some());

        // The routed NAME with a plaintext value is still a leak.
        let plaintext = serde_json::json!({"env": [{
            "name": "OXO_FLOW_SENSITIVE_0", "value": "literal-secret"
        }]});
        assert!(env_channel_violation(&plaintext).is_some());

        let environment = serde_json::json!({"environment": {"variables": {"A": "b"}}});
        assert!(env_channel_violation(&environment).is_some());

        // GCP Batch's submission-time secret references are the other
        // legitimate channel — but only as `secretVariables` resource paths.
        let gcp_routed = serde_json::json!({"taskSpec": {"environment": {
            "secretVariables": {
                "OXO_FLOW_SENSITIVE_0": "projects/p/secrets/s/versions/latest"
            }
        }}});
        assert_eq!(env_channel_violation(&gcp_routed), None);

        let gcp_literal = serde_json::json!({"taskSpec": {"environment": {
            "secretVariables": {"OXO_FLOW_SENSITIVE_0": "literal-secret"}
        }}});
        assert!(env_channel_violation(&gcp_literal).is_some());

        let gcp_mixed = serde_json::json!({"taskSpec": {"environment": {
            "secretVariables": {
                "OXO_FLOW_SENSITIVE_0": "projects/p/secrets/s/versions/latest"
            },
            "variables": {"AWS_ACCESS_KEY_ID": "x"}
        }}});
        assert!(env_channel_violation(&gcp_mixed).is_some());

        let unrelated = serde_json::json!({"args": ["echo hi"], "nested": [{"x": 1}]});
        assert_eq!(env_channel_violation(&unrelated), None);
    }

    /// Child half of [`assert_cloud_body_ignores_submit_host_env`]: runs in a
    /// process that carries sentinel ambient credentials and builds the real
    /// cloud job bodies from a rule whose command prints them. Nothing the
    /// submit host carries may appear in the body, while declared `envvars`
    /// must still reach it through the documented command channel
    /// (`export K='V'`).
    #[test]
    #[ignore = "child process of assert_cloud_body_ignores_submit_host_env"]
    fn submit_host_ambient_probe_child() {
        let backend_name = std::env::var("PROBE_CLOUD_BACKEND")
            .expect("the probe child must be started by assert_cloud_body_ignores_submit_host_env");
        let sentinels = [
            ("SENTINEL_AMBIENT", "leak-canary"),
            ("ANTHROPIC_AUTH_TOKEN", "leak-token"),
            ("OXO_FLOW_MASTER_KEY", "leak-key"),
        ];
        for (name, value) in sentinels {
            assert_eq!(
                std::env::var(name).as_deref(),
                Ok(value),
                "the probe child must inherit the ambient sentinel {name}"
            );
        }

        let rule = Rule {
            name: "ambient_probe".to_string(),
            shell: Some(
                "echo $SENTINEL_AMBIENT $ANTHROPIC_AUTH_TOKEN $OXO_FLOW_MASTER_KEY $DECLARED_VAR"
                    .to_string(),
            ),
            envvars: HashMap::from([("DECLARED_VAR".to_string(), "declared-value".to_string())]),
            resources: crate::rule::Resources {
                threads: 2,
                memory: Some("4G".to_string()),
                ..Default::default()
            },
            environment: crate::rule::EnvironmentSpec {
                docker: Some("ubuntu:latest".to_string()),
                ..Default::default()
            },
            ..Default::default()
        };
        let shell_cmd = build_execution_command(
            &rule,
            &HashMap::new(),
            &HashMap::new(),
            crate::scheduler::detect_system_limits(),
        )
        .expect("the probe rule's command must render")
        .expect("a shell rule must render a command");
        let config = crate::cluster::ClusterJobConfig {
            backend: match backend_name.as_str() {
                "kubernetes" => crate::cluster::ClusterBackend::Kubernetes,
                "aws-batch" => crate::cluster::ClusterBackend::AwsBatch,
                "gcp-batch" => crate::cluster::ClusterBackend::GcpBatch,
                "tencent-batch" => crate::cluster::ClusterBackend::TencentBatch,
                other => panic!("unknown probe backend {other}"),
            },
            queue: None,
            account: None,
            walltime: None,
            extra_args: Vec::new(),
            name_scope: None,
            volume: None,
        };

        let (single, array) = match backend_name.as_str() {
            "kubernetes" => (
                crate::backend::k8s::generate_k8s_job_manifest(&rule, &shell_cmd, &config)
                    .expect("k8s manifest"),
                crate::backend::k8s::generate_k8s_array_job_manifest(
                    &rule,
                    "run/cmds",
                    3,
                    &[],
                    None,
                    &config,
                )
                .expect("k8s array manifest"),
            ),
            "aws-batch" => (
                crate::backend::aws_batch::generate_aws_batch_job_spec(&rule, &shell_cmd, &config)
                    .expect("aws batch spec"),
                crate::backend::aws_batch::generate_aws_batch_array_spec(
                    &rule, "run/cmds", 3, &config,
                )
                .expect("aws batch array spec"),
            ),
            "gcp-batch" => (
                crate::backend::gcp_batch::generate_gcp_batch_job_spec(&rule, &shell_cmd, &config)
                    .expect("gcp batch spec"),
                crate::backend::gcp_batch::generate_gcp_batch_array_spec(
                    &rule, "run/cmds", 3, &config,
                )
                .expect("gcp batch array spec"),
            ),
            "tencent-batch" => (
                crate::backend::tencent_batch::generate_tencent_batch_job_spec(
                    &rule, &shell_cmd, &config,
                )
                .expect("tencent batch spec"),
                crate::backend::tencent_batch::generate_tencent_batch_array_spec(
                    &rule, "run/cmds", 3, &config,
                )
                .expect("tencent batch array spec"),
            ),
            other => panic!("unknown probe backend {other}"),
        };

        for (shape, body) in [("single", &single), ("array", &array)] {
            for (name, value) in sentinels {
                assert!(
                    !body.contains(value),
                    "{backend_name} {shape} body carries the ambient {name} value: {body}"
                );
            }
            let val: serde_json::Value =
                serde_json::from_str(body).expect("job body must be valid json");
            assert_no_env_channel(&val, &backend_name, shape);
        }

        // Declared `envvars` travel in the rendered command, not in an env
        // array: the body must still carry them (issue #1171 check).
        assert!(
            single.contains("export DECLARED_VAR='declared-value'"),
            "declared envvars must reach the {backend_name} job body through the command channel: {single}"
        );
        // Handshake so the parent can tell a real run from an empty filter
        // match (a renamed child would otherwise make the probe vacuous).
        println!("CLOUD_AMBIENT_PROBE_OK {backend_name}");
    }

    /// A one-rule plan declaring a singularity environment (issue #1600).
    fn singularity_plan(spec: &str) -> ScheduledPlan {
        environment_plan(&format!("singularity = \"{spec}\""))
    }

    fn sif_options<'a>(
        cache: &'a Path,
        mapping: &'a std::collections::BTreeMap<String, String>,
        dry_run: bool,
        allow_pull: bool,
    ) -> SingularitySifOptions<'a> {
        SingularitySifOptions {
            cache_dir: cache,
            mapping,
            dry_run,
            allow_pull,
        }
    }

    #[test]
    fn singularity_sif_plan_resolves_uri_through_mapping_and_rewrites_the_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        let sif = dir.path().join("site-bwa.sif");
        std::fs::write(&sif, "sif").unwrap();
        let spec = "docker://quay.io/biocontainers/bwa:0.7.17";
        let mut plan = singularity_plan(spec);
        let cache = dir.path().join("env-cache");
        let mapping =
            std::collections::BTreeMap::from([(spec.to_string(), sif.display().to_string())]);
        let resolutions = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string(), "not-a-rule".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &mapping, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap();
        let res = resolutions.get("align").expect("URI rule resolves");
        assert_eq!(res.path, sif);
        assert!(res.from_mapping);
        assert!(!res.pulled);
        assert_eq!(res.pull_uri, None);
        assert_eq!(resolutions.len(), 1, "unknown names are ignored");
        let cmd = &plan.rules["align"].shell_cmd;
        assert!(
            cmd.contains(&format!("'{}' sh -c '", sif.display())),
            "wrapper must exec the mapped SIF: {cmd}"
        );
        assert!(
            !cmd.contains(spec) && !cmd.contains("docker://"),
            "the registry URI must not survive in the job command: {cmd}"
        );
        assert!(
            !cache.join("bwa_0.7.17.sif").exists(),
            "a mapping must not trigger a cache pull"
        );
        // Review finding 9: the job command the driver submits — including
        // per-index array command files, which are written from
        // `submitted_cmd` — and the rendered script both carry the SIF path.
        let exec = crate::backend::cluster::ClusterExecutor::new(
            crate::cluster::ClusterBackend::Slurm,
            crate::cluster::ClusterJobConfig {
                backend: crate::cluster::ClusterBackend::Slurm,
                queue: None,
                account: None,
                walltime: None,
                extra_args: Vec::new(),
                name_scope: None,
                volume: None,
            },
        );
        let submitted = exec.submitted_cmd(&plan.rules["align"]);
        assert!(
            submitted.contains(&sif.display().to_string()) && !submitted.contains(spec),
            "submitted command (array cmd source) must carry the SIF path: {submitted}"
        );
        let script = exec
            .render_script(&plan.rules["align"])
            .expect("slurm script renders");
        assert!(
            script.contains(&sif.display().to_string()) && !script.contains(spec),
            "rendered script must carry the SIF path: {script}"
        );
    }

    #[test]
    fn singularity_sif_plan_accepts_a_pre_staged_cache_hit_without_pulling() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let cached = cache.join("tool_1.2.3--h1a2b3c4.sif");
        std::fs::write(&cached, "sif").unwrap();
        let spec = "docker://quay.io/biocontainers/tool%3A1.2.3--h1a2b3c4";
        let mut plan = singularity_plan(spec);
        let empty = std::collections::BTreeMap::new();
        let res = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap()
        .remove("align")
        .expect("cache hit resolves");
        assert_eq!(res.path, cached);
        assert_eq!(res.pull_uri, None);
        assert!(!res.pulled);
        assert!(!res.from_mapping);
        assert!(
            plan.rules["align"]
                .shell_cmd
                .contains(&format!("'{}' sh -c '", cached.display()))
        );
    }

    #[test]
    fn singularity_sif_dry_run_rewrites_the_path_without_pulling() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        let spec = "docker://quay.io/biocontainers/dry:1.0";
        let mut plan = singularity_plan(spec);
        let empty = std::collections::BTreeMap::new();
        let res = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, true, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap()
        .remove("align")
        .expect("URI rule resolves");
        assert_eq!(res.path, cache.join("dry_1.0.sif"));
        let expected_uri = crate::environment::mirrored_spec(spec);
        assert_eq!(res.pull_uri.as_deref(), Some(expected_uri.as_str()));
        assert!(!res.pulled);
        assert!(!res.path.exists(), "dry run must not pull");
        let cmd = &plan.rules["align"].shell_cmd;
        assert!(
            cmd.contains(&format!("'{}' sh -c '", res.path.display())),
            "dry run must still render the resolved path: {cmd}"
        );
        assert!(!cmd.contains(spec));
    }

    #[test]
    fn singularity_sif_resolution_leaves_non_singularity_and_docker_priority_rules_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        let empty = std::collections::BTreeMap::new();

        let mut docker_plan = environment_plan("docker = \"busybox:1.36\"");
        let before = docker_plan.rules["align"].shell_cmd.clone();
        let res = resolve_plan_singularity_sifs(
            &mut docker_plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap();
        assert!(res.is_empty());
        assert_eq!(docker_plan.rules["align"].shell_cmd, before);

        // Both keys set: the explicit `prefer` order (docker first) selects
        // docker, so nothing is resolved or rewritten for the singularity
        // spec. Pin the operator's view to docker so the assertion does not
        // depend on which container binary the host happens to have.
        let docker_first =
            EnvironmentResolver::new().with_operator_prefer(Some(vec!["docker".to_string()]));
        let mut mixed = environment_plan_with(
            "docker = \"busybox:1.36\", singularity = \"docker://quay.io/x/y:1\", \
             prefer = [\"docker\", \"singularity\"]",
            &docker_first,
        );
        let before = mixed.rules["align"].shell_cmd.clone();
        let res = resolve_plan_singularity_sifs(
            &mut mixed,
            &["align".to_string()],
            &docker_first,
            sif_options(&cache, &empty, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap();
        assert!(res.is_empty());
        assert_eq!(mixed.rules["align"].shell_cmd, before);
        assert!(before.contains("docker run"), "{before}");
    }

    #[test]
    fn singularity_sif_resolution_fails_closed_for_missing_local_sifs() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        let empty = std::collections::BTreeMap::new();

        let missing = dir.path().join("absent.sif");
        let mut plan = singularity_plan(&missing.display().to_string());
        let err = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("align") && err.contains("absent.sif"),
            "the error must name the rule and missing SIF path: {err}"
        );

        // Existing local SIF: accepted as-is, untouched (Ok(None)).
        std::fs::write(&missing, "sif").unwrap();
        let mut plan = singularity_plan(&missing.display().to_string());
        let before = plan.rules["align"].shell_cmd.clone();
        let res = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap();
        assert!(res.is_empty());
        assert_eq!(plan.rules["align"].shell_cmd, before);

        // Relative local SIF paths resolve against the scheduled workdir
        // (`/tmp/wf`, as environment_plan builds it).
        let mut plan = singularity_plan("images/relative-missing.sif");
        let err = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("/tmp/wf/images/relative-missing.sif"),
            "a relative local path must report its workdir-resolved location: {err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn singularity_sif_resolution_pulls_through_the_resolver_binary() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        let fake = dir.path().join("fake-apptainer");
        std::fs::write(&fake, "#!/bin/sh\nprintf 'pulled' > \"$3\"\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let spec = "docker://quay.io/biocontainers/realpull:1.0";
        let mut plan = singularity_plan(spec);
        let empty = std::collections::BTreeMap::new();
        let mut memo = SingularitySifMemo::default();
        let res = {
            let scheduled = plan.rules.get_mut("align").expect("align in plan");
            resolve_rule_singularity_sif_with_binary(
                scheduled,
                &fake.display().to_string(),
                "singularity",
                sif_options(&cache, &empty, false, true),
                &mut memo,
            )
            .unwrap()
            .expect("URI rule resolves")
        };
        assert!(res.pulled);
        assert_eq!(res.path, cache.join("realpull_1.0.sif"));
        assert_eq!(std::fs::read_to_string(&res.path).unwrap(), "pulled");
        let submitted = &plan.rules["align"].shell_cmd;
        assert!(submitted.contains(&format!("'{}' sh -c '", res.path.display())));
        assert!(!submitted.contains(spec));

        // The successful pull is recorded in the memo, so a later instance
        // sharing the memo skips re-hashing the just-published file: tamper
        // it and resolve a fresh plan with the same memo.
        std::fs::write(&res.path, "tampered-after-pull").unwrap();
        let mut plan2 = singularity_plan(spec);
        let res2 = {
            let scheduled2 = plan2.rules.get_mut("align").expect("align in plan");
            resolve_rule_singularity_sif_with_binary(
                scheduled2,
                &fake.display().to_string(),
                "singularity",
                sif_options(&cache, &empty, false, true),
                &mut memo,
            )
            .unwrap()
            .expect("memoized cache hit resolves")
        };
        assert!(!res2.pulled);
        assert_eq!(res2.path, res.path);
    }

    #[test]
    fn singularity_sif_resolution_honors_allow_pull_false() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        let spec = "docker://quay.io/biocontainers/skip:1.0";
        let empty = std::collections::BTreeMap::new();

        // Missing cache SIF with pulling disabled fails with the actionable
        // --skip-env-setup message.
        let mut plan = singularity_plan(spec);
        let err = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, false),
            &mut SingularitySifMemo::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("singularity image")
                && err.contains(spec)
                && err.contains("align")
                && err.contains("--skip-env-setup")
                && err.contains("pre-stage")
                && err.contains("singularity_sifs"),
            "{err}"
        );

        // Cache hit succeeds with pulling disabled.
        std::fs::create_dir_all(&cache).unwrap();
        let cached = cache.join("skip_1.0.sif");
        std::fs::write(&cached, "sif").unwrap();
        let mut plan = singularity_plan(spec);
        let res = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, false),
            &mut SingularitySifMemo::default(),
        )
        .unwrap();
        assert_eq!(res["align"].path, cached);

        // Mapping succeeds with pulling disabled.
        let dir2 = tempfile::tempdir().unwrap();
        let mapped = dir2.path().join("mapped.sif");
        std::fs::write(&mapped, "sif").unwrap();
        let map =
            std::collections::BTreeMap::from([(spec.to_string(), mapped.display().to_string())]);
        let mut plan = singularity_plan(spec);
        let res = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &map, false, false),
            &mut SingularitySifMemo::default(),
        )
        .unwrap();
        assert_eq!(res["align"].path, mapped);

        // Dry run still previews without pulling even when pulling is disabled.
        let dir3 = tempfile::tempdir().unwrap();
        let fresh_cache = dir3.path().join("env-cache");
        let mut plan = singularity_plan(spec);
        let res = resolve_plan_singularity_sifs(
            &mut plan,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&fresh_cache, &empty, true, false),
            &mut SingularitySifMemo::default(),
        )
        .unwrap();
        assert!(res["align"].pull_uri.is_some());
        assert!(!res["align"].pulled);
    }

    fn singular_two_rule_plan(spec_a: &str, spec_b: &str) -> ScheduledPlan {
        let dir = tempfile::tempdir().unwrap();
        let toml = format!(
            "[workflow]\nname = \"env\"\n\
             [[rules]]\nname = \"a\"\nshell = \"true\"\noutput = [\"a.out\"]\n\
             environment = {{ singularity = \"{spec_a}\" }}\n\
             [[rules]]\nname = \"b\"\nshell = \"true\"\noutput = [\"b.out\"]\n\
             environment = {{ singularity = \"{spec_b}\" }}\n"
        );
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let mut config = WorkflowConfig::from_file(&path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let dag = WorkflowDag::from_rules(&config.rules).unwrap();
        ScheduledPlan::build(
            &config,
            &dag,
            std::path::Path::new("/tmp/wf"),
            &EnvironmentResolver::new(),
            &HashMap::new(),
        )
        .unwrap()
    }

    #[test]
    fn singularity_sif_plan_rejects_two_uris_colliding_on_one_cache_path() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        std::fs::create_dir_all(&cache).unwrap();
        // A pre-staged SIF with no sidecar: both rules resolve the cache
        // hit, then the memo collision check fails closed.
        std::fs::write(cache.join("tool_1.sif"), "sif").unwrap();
        let spec_a = "docker://quay.io/a/tool:1";
        let spec_b = "docker://quay.io/b/tool:1";
        let mut plan = singular_two_rule_plan(spec_a, spec_b);
        let empty = std::collections::BTreeMap::new();
        let err = resolve_plan_singularity_sifs(
            &mut plan,
            &["a".to_string(), "b".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(spec_a)
                && err.contains(spec_b)
                && err.contains("tool_1.sif")
                && err.contains("singularity_sifs")
                && err.contains("in this submission"),
            "{err}"
        );

        // The same spec on multiple rules is fine.
        let mut plan = singular_two_rule_plan(spec_a, spec_a);
        let res = resolve_plan_singularity_sifs(
            &mut plan,
            &["a".to_string(), "b".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap();
        assert_eq!(res.len(), 2);
    }

    #[test]
    fn singularity_sif_memo_rejects_collision_across_initial_and_merge_calls() {
        // Issue #1600 delta review: the memo is shared across the initial
        // plan and merge-discovered rules, so a collision spanning two
        // resolve_plan calls still fails closed.
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("tool_1.sif"), "sif").unwrap();
        let spec_a = "docker://quay.io/a/tool:1";
        let spec_b = "docker://quay.io/b/tool:1";
        let empty = std::collections::BTreeMap::new();
        let mut memo = SingularitySifMemo::default();

        let mut initial = singularity_plan(spec_a);
        resolve_plan_singularity_sifs(
            &mut initial,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, true),
            &mut memo,
        )
        .unwrap();

        let mut merged = singularity_plan(spec_b);
        let err = resolve_plan_singularity_sifs(
            &mut merged,
            &["align".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &empty, false, true),
            &mut memo,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(spec_a)
                && err.contains(spec_b)
                && err.contains("tool_1.sif")
                && err.contains("in this submission"),
            "{err}"
        );
    }

    #[test]
    fn singularity_sif_memo_rejects_mapping_vs_cache_collision() {
        // Issue #1600 delta review: mapped paths participate in collision
        // detection, so a mapping and a cache-derived resolution for a
        // different declared spec fail closed in one submission.
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let staged = cache.join("tool_1.sif");
        std::fs::write(&staged, "sif").unwrap();
        let mapped_spec = "docker://quay.io/x/mapped:1";
        let cache_spec = "docker://quay.io/y/tool:1";
        let mapping = std::collections::BTreeMap::from([(
            mapped_spec.to_string(),
            staged.display().to_string(),
        )]);
        let mut plan = singular_two_rule_plan(mapped_spec, cache_spec);
        let err = resolve_plan_singularity_sifs(
            &mut plan,
            &["a".to_string(), "b".to_string()],
            &EnvironmentResolver::new(),
            sif_options(&cache, &mapping, false, true),
            &mut SingularitySifMemo::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains(mapped_spec)
                && err.contains(cache_spec)
                && err.contains("tool_1.sif")
                && err.contains("in this submission"),
            "{err}"
        );
    }
}
