//! Environment management for oxo-flow.
//!
//! Provides a trait-based abstraction for different software environment
//! managers (conda, pixi, docker, singularity, venv) and a resolver that
//! selects the appropriate backend for each rule.

use std::collections::{
    BTreeMap, BTreeSet, {HashMap, HashSet},
};
use std::sync::Arc;

use tokio::sync::Mutex;

use crate::error::{OxoFlowError, Result};
use crate::executor::process::sensitive_env_refs;
use crate::module_probe::{
    DEFAULT_MODULE_PROBE_TIMEOUT, MODULES_UNAVAILABLE_REASON, ModuleInitSpec, ModuleProbeCache,
    ModuleProbeContext, module_command_prologue, module_probe_timeout_from_ambient,
    parse_module_probe_timeout_secs, render_module_init_script,
};
use crate::rule::EnvironmentSpec;

/// Trait for environment backends.
///
/// Each backend (conda, docker, etc.) implements this trait to provide
/// environment detection, creation, command wrapping, and lifecycle management.
pub trait EnvironmentBackend: Send + Sync {
    /// Returns the name of this environment type.
    fn name(&self) -> &str;

    /// Check if this environment backend is available on the system.
    fn is_available(&self) -> bool;

    /// Wrap a shell command to run inside this environment.
    ///
    /// `workdir` is the executor's working directory — used by container
    /// backends for bind-mount paths. Other backends may ignore it.
    fn wrap_command(
        &self,
        command: &str,
        spec: &str,
        _resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
    ) -> Result<String>;

    /// Return the shell command to set up / create this environment.
    fn setup_command(&self, spec: &str) -> Result<String>;

    /// Return the shell command to tear down / remove this environment,
    /// or `None` if no cleanup is needed.
    fn teardown_command(&self, spec: &str) -> Result<Option<String>>;

    /// Return a shell command that verifies the environment is actually
    /// usable after setup, or `None` when setup success is sufficient proof.
    ///
    /// Needed because conda/mamba's create/update can exit 0 while leaving
    /// a broken env behind (interrupted transactions on loaded machines;
    /// prefixes that exist but are not complete environments — live evidence:
    /// tx-ubuntu, where `conda env update --prune` left an env with no
    /// `bin/` and the engine marked it ready on exit code alone).
    fn verify_command(&self, spec: &str) -> Result<Option<String>>;

    /// Return a cache key that uniquely identifies this environment
    /// configuration so it can be reused across rules.
    fn cache_key(&self, spec: &str) -> String;
}

/// Read a conda YAML spec and extract the `name:` field, falling back to
/// file stem. The name is interpolated into a shell command string
/// (`conda run -n <name>`), so it must be validated: an untrusted YAML
/// `name:` could otherwise break out of the quoting and run arbitrary
/// shell (issue #136). Fail fast with a clear error instead of emitting
/// a command that does not do what it says. `kind` names the backend
/// (conda/mamba) in the error.
///
/// When the spec is a readable file, the name gets a short content-hash
/// suffix (`name-<hash8>`): two workflows that ship DIFFERENT yamls with
/// the same name then build into distinct envs instead of silently
/// sharing one prefix (live evidence: rnaseq vs rnaseq-star-deseq2
/// deseq2 collision, issue #159). Same content → same name, so
/// identical specs keep deduplicating. Non-file specs (inline strings)
/// keep the plain name.
pub(crate) fn conda_env_name_from_spec(kind: &str, spec: &str) -> Result<String> {
    conda_env_name_parts(kind, spec).map(|(_, full)| full)
}

/// `(plain name, name with content-hash suffix)` for a file-backed conda
/// spec — the split form of [`conda_env_name_from_spec`], exposed so the
/// missing-env diagnosis (issue #300) can name both the derivation and the
/// plain name an older env may have been created under.
fn conda_env_name_parts(kind: &str, spec: &str) -> Result<(String, String)> {
    // Inline package lists (`bioconda::fastp=0.23.4 bioconda::samtools=1.24`)
    // get a content-addressed name derived from their first package, so two
    // rules sharing the exact package set share one env while a changed set
    // builds a fresh one — the same property file-backed specs get from
    // their hash suffix (issue #159).
    if let Some(packages) = crate::rule::EnvironmentSpec::inline_conda_packages(spec) {
        let first = packages[0].rsplit("::").next().unwrap_or(&packages[0]);
        let stem: String = first
            .split('=')
            .next()
            .unwrap_or(first)
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        use sha2::Digest as _;
        let digest = sha2::Sha256::digest(spec.as_bytes());
        let hash8: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
        let name = format!("{stem}-{hash8}");
        return Ok((name.clone(), name));
    }

    // Try reading the YAML file to extract `name:` field. Stat-first
    // regular-file gate (issue #714, pattern from #695/#706): read() on a
    // writer-less FIFO blocks forever; a non-file spec falls through to the
    // same fallback as an unreadable one.
    let file_content = match std::fs::metadata(spec) {
        Ok(m) if m.is_file() => std::fs::read(spec).ok(),
        _ => None,
    };
    let from_yaml = file_content
        .as_deref()
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .and_then(|content| {
            content.lines().find_map(|line| {
                let trimmed = line.trim();
                if trimmed.starts_with("name:") || trimmed.starts_with("name :") {
                    let name = trimmed
                        .split_once(':')
                        .map(|(_, v)| v)
                        .unwrap_or("")
                        .trim()
                        .trim_matches('"')
                        .trim_matches('\'');
                    (!name.is_empty()).then(|| name.to_string())
                } else {
                    None
                }
            })
        });
    // Fall back to file stem
    let mut name = from_yaml.unwrap_or_else(|| {
        std::path::Path::new(spec)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(spec)
            .to_string()
    });
    let base_name = name.clone();
    // Content-hash suffix for file-backed specs (issue #159).
    if let Some(bytes) = file_content {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(bytes);
        let hash8: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
        name.push('-');
        name.push_str(&hash8);
    }
    if name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        Ok((base_name, name))
    } else {
        Err(OxoFlowError::Environment {
            kind: kind.to_string(),
            message: format!(
                "invalid environment name '{name}' derived from spec '{spec}': names may contain only alphanumerics, '_' and '-'"
            ),
        })
    }
}

/// Missing-file check for a conda/mamba environment spec (see
/// [`EnvironmentResolver::validate_spec`], which calls this for both).
///
/// A file-backed spec (`environment.conda = "envs/qc.yaml"`, or any path
/// carrying a directory component) is consumed by `conda env create -f
/// <spec>`; when the file is absent the run fails with conda's
/// `EnvironmentFileNotFound` only after `env check` had already reported the
/// rule ready (audit finding). Inline package lists
/// (`bioconda::fastp=0.23.4`) and bare environment names need no file, and
/// remote definitions (`https://…/environment.yaml`) are fetched by conda
/// itself — only local file-backed specs are stat-checked.
///
/// Callers pass the spec after [`crate::rule::EnvironmentSpec::resolve_relative_paths`],
/// which joins only RAW file-backed local specs; bare names, inline lists, and
/// remote definitions therefore reach this gate unchanged and are classified
/// correctly instead of being stat-checked as `<workflow-dir>/base` or
/// `<workflow-dir>/https:/…` (round-2 B2).
pub fn validate_conda_spec_file(kind: &str, spec: &str) -> Result<()> {
    if crate::rule::EnvironmentSpec::inline_conda_packages(spec).is_some()
        || !crate::rule::EnvironmentSpec::spec_is_file_backed(spec)
        || crate::rule::EnvironmentSpec::spec_is_remote(spec)
    {
        return Ok(());
    }
    if std::path::Path::new(spec).is_file() {
        return Ok(());
    }
    Err(OxoFlowError::Environment {
        kind: kind.to_string(),
        message: format!(
            "environment file '{spec}' not found — the rule declares it via \
             `{kind} = \"{spec}\"` (resolved relative to the workflow directory), \
             so the backend cannot create the environment"
        ),
    })
}

/// Missing-manifest check for pixi manifest specs (see
/// [`EnvironmentResolver::validate_spec`], which calls this for pixi).
///
/// The workflow contract names the manifest FILE (`pixi = "envs/pixi.toml"`,
/// consumed as `pixi run --manifest-path <spec>`), so validate the declared
/// path — a hardcoded CWD `pixi.toml` reports "ok" for a workflow whose
/// manifest is missing and fails for one that keeps it anywhere else.
/// Pure (no pixi probe) so a test can cover both branches without pixi.
/// Also exported for the CLI's validate/dry-run preflight (issue #848) so
/// both surfaces share this exact check instead of retyping it.
pub fn validate_pixi_manifest(spec: &str) -> Result<()> {
    if std::path::Path::new(spec).exists() {
        return Ok(());
    }
    Err(OxoFlowError::Environment {
        kind: "pixi".to_string(),
        message: format!(
            "pixi manifest '{spec}' not found — the rule declares it via \
             `pixi = \"{spec}\"` (resolved relative to the workflow directory)"
        ),
    })
}

/// A static spec-file defect for one candidate backend (issue #1649).
///
/// Produced only for the candidate(s) in contention for selection on this
/// host (see [`EnvironmentResolver::static_spec_issue`]); an eligible
/// fallback that would never be selected is never reported here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaticSpecIssue {
    /// Candidate backend whose spec failed the check (`conda`, `mamba`,
    /// `pixi`).
    pub backend: &'static str,
    /// Declared spec path (already resolved against the workflow directory
    /// by the caller).
    pub spec: String,
    /// Actionable diagnosis shared with the resolver's run preflight.
    pub message: String,
}

/// The spec field backing a static-checkable backend, for issue reporting.
fn static_spec_field_for_backend<'a>(
    env_spec: &'a EnvironmentSpec,
    backend: &str,
) -> Option<&'a str> {
    match backend {
        "conda" => env_spec.conda.as_deref(),
        "mamba" => env_spec.mamba.as_deref(),
        "pixi" => env_spec.pixi.as_deref(),
        _ => None,
    }
}

/// True when a conda/mamba spec is a local file-backed definition whose
/// existence and dependency list can be checked statically. Inline package
/// lists, bare environment names, and remote URLs are consumed by the
/// backend without a local file and are not stat-checked.
fn conda_spec_is_statically_checkable(spec: &str) -> bool {
    EnvironmentSpec::inline_conda_packages(spec).is_none()
        && EnvironmentSpec::spec_is_file_backed(spec)
        && !EnvironmentSpec::spec_is_remote(spec)
}

/// True when `backend`'s declared spec for `env_spec` can fail a static
/// file check (`conda`/`mamba` local YAML, `pixi` manifest). Docker,
/// singularity, venv, modules, system, and inline/named/remote conda specs
/// have no locally stat-checkable file.
fn backend_has_static_spec_check(env_spec: &EnvironmentSpec, backend: &str) -> bool {
    match backend {
        "conda" => env_spec
            .conda
            .as_deref()
            .is_some_and(conda_spec_is_statically_checkable),
        "mamba" => env_spec
            .mamba
            .as_deref()
            .is_some_and(conda_spec_is_statically_checkable),
        "pixi" => env_spec.pixi.is_some(),
        _ => false,
    }
}

/// True when `env_spec` has an eligible candidate whose declared spec can
/// fail a static file check (local conda/mamba YAML or pixi manifest).
///
/// Callers use this to skip building/probing an [`EnvironmentResolver`] for
/// workflows with nothing to stat-check (environmentless, container-only,
/// venv/modules, or inline/named/remote conda), and structural selection
/// errors (E026 / operator exclusion) return `false` because dedicated gates
/// report them.
#[must_use]
pub fn has_statically_checkable_spec(
    env_spec: &EnvironmentSpec,
    operator_prefer: Option<&[String]>,
) -> bool {
    if env_spec.is_empty() || ensure_no_backend_conflict(env_spec).is_err() {
        return false;
    }
    env_spec
        .candidate_backends(operator_prefer)
        .into_iter()
        .any(|backend| backend_has_static_spec_check(env_spec, backend))
}

/// Static spec-file validation for ONE candidate backend (issue #1649): the
/// conda/mamba YAML dependency + existence checks and the pixi manifest
/// existence check. Other backends have no locally stat-checkable spec file.
///
/// Callers apply this only to the candidate(s) actually in contention for
/// selection; applying it to every eligible fallback rejected a usable
/// primary because an unused fallback's file was missing.
fn validate_spec_file_for_backend(env_spec: &EnvironmentSpec, backend: &str) -> Result<()> {
    match backend {
        "conda" => {
            if let Some(ref conda) = env_spec.conda {
                ensure_conda_dependencies_nonempty("conda", conda)?;
                validate_conda_spec_file("conda", conda)?;
            }
            Ok(())
        }
        "mamba" => {
            if let Some(ref mamba) = env_spec.mamba {
                ensure_conda_dependencies_nonempty("mamba", mamba)?;
                validate_conda_spec_file("mamba", mamba)?;
            }
            Ok(())
        }
        "pixi" => {
            if let Some(ref pixi) = env_spec.pixi {
                validate_pixi_manifest(pixi)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Static spec-file issue for ONE candidate already known to be in
/// contention (issue #1649). Pure: no host probing. Returns `None` when the
/// candidate has no statically checkable spec or its spec passes.
#[must_use]
pub fn static_spec_issue_for_candidate(
    env_spec: &EnvironmentSpec,
    backend: &'static str,
) -> Option<StaticSpecIssue> {
    if !backend_has_static_spec_check(env_spec, backend) {
        return None;
    }
    match validate_spec_file_for_backend(env_spec, backend) {
        Ok(()) => None,
        Err(err) => {
            let message = match err {
                OxoFlowError::Environment { message, .. } => message,
                other => other.to_string(),
            };
            Some(StaticSpecIssue {
                backend,
                spec: static_spec_field_for_backend(env_spec, backend)
                    .unwrap_or_default()
                    .to_string(),
                message,
            })
        }
    }
}

/// Parse `conda env list` output into the set of NAMED environments. Named
/// rows lead with the env name; unnamed prefix installs lead with an
/// absolute path (contains `/`) and are excluded — they are not reachable
/// via `-n` anyway.
fn parse_conda_env_list(output: &str) -> HashSet<String> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| !name.contains('/') && *name != "*")
        .map(str::to_string)
        .collect()
}

/// The #300 diagnosis for a missing hash-suffixed env: `None` when there is
/// nothing useful to say (plain-name spec, or the suffixed env exists),
/// otherwise the full advice text. Pure so the decision stays unit-tested.
fn missing_env_advice(
    base: &str,
    full: &str,
    spec: &str,
    existing: &HashSet<String>,
) -> Option<String> {
    if base == full || existing.contains(full) {
        return None;
    }
    let hash8 = full.strip_prefix(base)?.strip_prefix('-')?;
    if existing.contains(base) {
        Some(format!(
            "conda env '{full}' does not exist, but env '{base}' does — it was \
             likely created from the same spec before the content-hash suffix \
             (issue #159). Either symlink it (ln -s …/envs/{base} …/envs/{full}), \
             rename it, or drop --skip-env-setup so the engine builds '{full}' itself"
        ))
    } else {
        // #534: the spec path is quoted like the generated setup command.
        let quoted = escape_for_sh_single_quote(spec);
        Some(format!(
            "create it with `conda env create -n {full} -f '{quoted}'` or drop \
             --skip-env-setup (content hash {hash8} derives from '{spec}')"
        ))
    }
}

/// Warn once per env when `--skip-env-setup` is set but the hash-suffixed
/// env the rendered commands reference does not exist (issue #300): without
/// this, the rule dies much later inside conda with a bare
/// `EnvironmentLocationNotFound` that never explains how the name was
/// derived or that a plain-name env may already hold the same content.
/// One `conda env list` per process; one warning per env name.
pub fn diagnose_skipped_conda_env(kind: &str, spec: &str) {
    static ENV_LIST: std::sync::OnceLock<Option<HashSet<String>>> = std::sync::OnceLock::new();
    static DIAGNOSED: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
        std::sync::OnceLock::new();

    // The hash suffix is a conda/mamba file-spec scheme; the env inventory
    // command is conda's (mamba-only boxes may not have it — skip silently).
    if kind != "conda" {
        return;
    }
    let Ok((base, full)) = conda_env_name_parts(kind, spec) else {
        return;
    };
    if base == full {
        return; // inline spec — no suffix, nothing to diagnose
    }

    let diagnosed = DIAGNOSED.get_or_init(|| std::sync::Mutex::new(HashSet::new()));
    if !diagnosed
        .lock()
        .expect("env diagnosis mutex poisoned")
        .insert(full.clone())
    {
        return; // already warned for this env
    }

    let envs = ENV_LIST.get_or_init(|| {
        std::process::Command::new("conda")
            .args(["env", "list"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| parse_conda_env_list(&String::from_utf8_lossy(&o.stdout)))
    });
    let Some(envs) = envs.as_ref() else {
        return;
    };
    if let Some(advice) = missing_env_advice(&base, &full, spec, envs) {
        // `tracing::warn!`, not `eprintln!`: this runs inside spawned rule tasks,
        // where a raw stderr write panics on a closed pipe (broken-pipe reader)
        // and the panic poisons the checkpoint with a Failed entry for a healthy
        // rule. The tracing `Tee` writer already tolerates stderr errors.
        tracing::warn!("env setup skipped: {advice}");
    }
}

/// Conda environment backend.
#[derive(Debug, Default)]
pub struct CondaBackend;

impl EnvironmentBackend for CondaBackend {
    fn name(&self) -> &str {
        "conda"
    }

    fn is_available(&self) -> bool {
        std::process::Command::new("conda")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn wrap_command(
        &self,
        command: &str,
        spec: &str,
        _resources: Option<&crate::rule::Resources>,
        _workdir: &std::path::Path,
    ) -> Result<String> {
        conda_family_wrap("conda", "conda", command, spec, None)
    }

    fn setup_command(&self, spec: &str) -> Result<String> {
        conda_family_setup("conda", "conda", spec, None)
    }

    fn teardown_command(&self, spec: &str) -> Result<Option<String>> {
        conda_family_teardown("conda", "conda", spec, None)
    }

    fn verify_command(&self, spec: &str) -> Result<Option<String>> {
        conda_family_verify("conda", "conda", spec, None)
    }

    fn cache_key(&self, spec: &str) -> String {
        // File-backed specs carry their YAML content hash (#532): the prefix
        // verify only checks the directory exists, so editing the file behind
        // the path must produce a fresh key or every later rule silently
        // reuses the stale environment.
        format!("conda:{spec}{}", spec_content_tag(spec))
    }
}

impl CondaBackend {
    /// Setup command with optional project-local prefix.
    ///
    /// When `prefix` is `Some`, uses `-p <prefix>` (install to the given
    /// directory). When `None`, uses the default name-based `-n <name>`
    /// (install to the system conda directory).
    pub fn setup_command_with_opts(&self, spec: &str, prefix: Option<&str>) -> Result<String> {
        conda_family_setup("conda", "conda", spec, prefix)
    }

    /// Wrap command with optional project-local prefix.
    pub fn wrap_command_with_opts(
        &self,
        command: &str,
        spec: &str,
        prefix: Option<&str>,
    ) -> Result<String> {
        conda_family_wrap("conda", "conda", command, spec, prefix)
    }

    /// Teardown command with optional project-local prefix.
    pub fn teardown_command_with_opts(
        &self,
        spec: &str,
        prefix: Option<&str>,
    ) -> Result<Option<String>> {
        conda_family_teardown("conda", "conda", spec, prefix)
    }

    /// Verify command with optional project-local prefix.
    pub fn verify_command_with_opts(
        &self,
        spec: &str,
        prefix: Option<&str>,
    ) -> Result<Option<String>> {
        conda_family_verify("conda", "conda", spec, prefix)
    }

    /// Cache key with optional project-local prefix.
    pub fn cache_key_with_opts(&self, spec: &str, prefix: Option<&str>) -> String {
        conda_family_cache_key("conda:", spec, prefix)
    }
}

// ---------------------------------------------------------------------------
// Shared conda-family command builders
// ---------------------------------------------------------------------------

/// Render the environment selector for the conda family: `-p '<prefix>'` for
/// project-local installs, `-n <derived-name>` otherwise.
///
/// Quoting the prefix here (rather than at each call site) is what keeps a
/// prefix containing a quote/space from escaping into the surrounding shell
/// command; the derived name is validated alphanumeric/`_`/`-`, so it needs
/// no quoting.
fn conda_family_target(kind: &str, spec: &str, prefix: Option<&str>) -> Result<String> {
    match prefix {
        Some(prefix) => Ok(format!("-p '{}'", escape_for_sh_single_quote(prefix))),
        None => Ok(format!("-n {}", conda_env_name_from_spec(kind, spec)?)),
    }
}

/// `create || update` for a YAML spec, or `create || install` for an inline
/// package list.
///
/// `-c conda-forge` stands in for the channels block a YAML spec would
/// declare: bioconda packages' transitive dependencies (libdeflate, htspop,
/// ...) live on conda-forge, and without it the solver fails with "missing
/// channel" (live evidence: fastp=1.3.6 lifecycle run). Inline tokens were
/// allowlist-validated by `inline_conda_packages`, so interpolation is
/// argv-safe.
///
/// The inline create/install forms also pass `--override-channels` (issue
/// #1890): with it `-c conda-forge` is the ONLY channel consulted, so a
/// conda-forge-only inline spec never touches the Anaconda default channels
/// (`repo.anaconda.com` `pkgs/main`/`pkgs/r`) whose Terms of Service recent
/// conda (26.1+) enforces with `CondaToSNonInteractiveError`. The YAML path
/// stays `env create -f`: conda's `env create` has no `--override-channels`
/// option and always consults the defaults (the ToS failure there is
/// classified into an actionable hint by `env_setup_hint`).
///
/// No `--prune` (issue #429): update --prune re-resolves every dependency and
/// deletes packages the new spec no longer pins — live evidence: it removed
/// `lib/R/bin/exec/R` from pre-built bioconda R 4.4 envs (deseq2,
/// summarizedexperiment), breaking every R call in the env.
fn conda_family_setup(
    binary: &str,
    kind: &str,
    spec: &str,
    prefix: Option<&str>,
) -> Result<String> {
    let target = conda_family_target(kind, spec, prefix)?;
    if let Some(packages) = crate::rule::EnvironmentSpec::inline_conda_packages(spec) {
        let joined = packages.join(" ");
        return Ok(format!(
            "{binary} create {target} -y -c conda-forge --override-channels {joined} || {binary} install {target} -y -c conda-forge --override-channels {joined}"
        ));
    }
    let quoted_spec = escape_for_sh_single_quote(spec);
    Ok(format!(
        "{binary} env create {target} -f '{quoted_spec}' || {binary} env update {target} -f '{quoted_spec}'"
    ))
}

/// Wrap a rule command in a conda-family environment.
///
/// `--no-capture-output` is conda >= 4.13 only (mamba/micromamba reject it).
/// Without it, `conda run` buffers through its own pipes and polls for EOF —
/// when the wrapped command's grandchildren inherit those write-ends (forked
/// helpers, gzip/pigz workers, sra-tools daemons) the poll never sees EOF and
/// the rule parks for 30+ minutes (live: auto-sra fasterq-dump rules). The
/// wrapped bash re-prepends `$CONDA_PREFIX/bin` because on conda+pixi hybrid
/// boxes the host PATH can precede the env's bin (live: a pinned gatk 4.4.0.0
/// was bypassed by a user pixi env with 4.6.2.0 + JDK 25 → Spark crash).
fn conda_family_wrap(
    binary: &str,
    kind: &str,
    command: &str,
    spec: &str,
    prefix: Option<&str>,
) -> Result<String> {
    let target = conda_family_target(kind, spec, prefix)?;
    Ok(conda_run_with_target(binary, command, &target))
}

/// Wrap `command` for an environment the caller names VERBATIM (the legacy
/// `batch -e "<name>"` form, issue #1155 review D2). The spec never goes
/// through `conda_env_name_from_spec` — that derives a file-stem/hash name
/// and would truncate a legal dotted conda name (`r-4.4` -> `r-4`).
pub fn conda_wrap_named_env(binary: &str, command: &str, name: &str) -> String {
    let target = format!("-n '{}'", escape_for_sh_single_quote(name));
    conda_run_with_target(binary, command, &target)
}

/// The one `run`-shell body shared by spec-derived and name-verbatim
/// environments (execution happens inside the env's own shell, so shell
/// operators cannot escape to the host PATH).
fn conda_run_with_target(binary: &str, command: &str, target: &str) -> String {
    let escaped = escape_for_sh_single_quote(command);
    let capture = if binary == "conda" {
        " --no-capture-output"
    } else {
        ""
    };
    format!(
        "{binary} run{capture} {target} bash -c 'export PATH=\"$CONDA_PREFIX/bin:$PATH\"; {escaped}'"
    )
}

fn conda_family_teardown(
    binary: &str,
    kind: &str,
    spec: &str,
    prefix: Option<&str>,
) -> Result<Option<String>> {
    let target = conda_family_target(kind, spec, prefix)?;
    Ok(Some(format!("{binary} env remove {target} -y")))
}

/// Verify an env is usable.
///
/// `conda run` succeeds even when the env's own bin/ is missing (tools then
/// resolve from the system PATH), so the check targets the env prefix itself
/// — CONDA_PREFIX is set by `run`. A present-but-empty bin/ (interrupted
/// transaction) is just as broken, so require at least one entry. A prefix
/// install creates no named env: verifying it with `-n {name}` checks a
/// different env and always fails, which sent the executor down the
/// teardown-and-recreate path and deleted the user's own env (issue #136).
fn conda_family_verify(
    binary: &str,
    kind: &str,
    spec: &str,
    prefix: Option<&str>,
) -> Result<Option<String>> {
    let target = conda_family_target(kind, spec, prefix)?;
    Ok(Some(format!(
        "{binary} run {target} bash -c 'test -d \"$CONDA_PREFIX/bin\" && ls \"$CONDA_PREFIX/bin\" | head -1 | grep -q .'"
    )))
}

/// Cache key with the YAML content hash for file-backed specs (#532).
///
/// The prefix verify only checks the directory exists, so editing the file
/// behind the path must produce a fresh cache entry or every later rule
/// silently reuses the stale environment.
fn conda_family_cache_key(key_prefix: &str, spec: &str, prefix: Option<&str>) -> String {
    let content_tag = spec_content_tag(spec);
    match prefix {
        Some(prefix) => format!("{key_prefix}{spec}:{prefix}{content_tag}"),
        None => format!("{key_prefix}{spec}{content_tag}"),
    }
}

/// Short content tag for a file-backed spec, for cache keys (#532) and
/// rule fingerprints (environment content).
///
/// Empty when the spec is not a readable file (inline package specifiers,
/// named envs — their identity already rides elsewhere). The named-env
/// conda path is the precedent: its content hash lives in the derived
/// env name, so its cache-hit verify catches edits.
/// True when a file-backed conda/mamba YAML declares no packages.
///
/// `false` for anything that is not a readable regular `.yaml`/`.yml` file:
/// the scanner only judges the standard conda environment format. Inline
/// package lists, named environments, and conda-lock files carry their
/// dependencies elsewhere and are left to conda.
///
/// The format is simple enough to scan line-wise (the same approach
/// `conda_env_name_from_spec` uses for `name:`): a top-level `dependencies:`
/// key followed by an indented `- <package>` block or an inline flow list.
/// Comments and blank lines do not count as items. A missing key also means
/// "no dependencies" — conda creates an empty prefix either way.
fn conda_yaml_dependencies_empty(spec: &str) -> bool {
    if !(spec.ends_with(".yaml") || spec.ends_with(".yml")) {
        return false;
    }
    let Ok(meta) = std::fs::metadata(spec) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(content) = std::fs::read_to_string(spec) else {
        return false;
    };

    let mut in_dependencies = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if !in_dependencies {
            if !(line.starts_with("dependencies:") || line.starts_with("dependencies :")) {
                continue;
            }
            let rest = trimmed.split_once(':').map_or("", |(_, v)| v).trim();
            // Drop an inline `# comment` before judging the scalar.
            let rest = rest.split('#').next().unwrap_or("").trim();
            if rest.starts_with('[') {
                // Flow list: `[]` / `[ ]` are empty, `[pkg]` is not.
                return rest.trim_start_matches('[').trim_start().starts_with(']')
                    || rest.trim_start_matches('[').trim().is_empty();
            }
            if !rest.is_empty() {
                // Mapping or scalar value — not the conda list form; do not
                // guess.
                return false;
            }
            in_dependencies = true;
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // A non-indented line ends the block (the next top-level key).
        if !line.starts_with(' ') && !line.starts_with('\t') {
            break;
        }
        if let Some(item) = trimmed.strip_prefix('-') {
            let item = item.trim();
            if !item.is_empty() && !item.starts_with('#') {
                return false;
            }
        }
    }
    // No `dependencies:` key, or a key with no items: empty either way.
    true
}

/// Reject a file-backed conda/mamba YAML whose resolved dependency set is
/// empty before any solve starts (journey-power P4).
///
/// `conda env create` accepts `dependencies: []`, exits 0, and leaves a
/// prefix with no `bin/`; verification then fails after a full (expensive)
/// solve and the error blames an interrupted creation. The spec itself is
/// the problem, so name it here — `env check` and run preflight go through
/// [`EnvironmentResolver::validate_spec`], and [`EnvironmentResolver::setup_command`]
/// calls this too so no engine path can start the solve.
fn ensure_conda_dependencies_nonempty(kind: &str, spec: &str) -> Result<()> {
    if !conda_yaml_dependencies_empty(spec) {
        return Ok(());
    }
    Err(OxoFlowError::Environment {
        kind: kind.to_string(),
        message: format!(
            "environment file '{spec}' declares no dependencies (`dependencies:` is empty \
             or missing) — conda would create an environment with no packages, fail \
             verification after a full solve, and leave a broken prefix. Add at least one \
             package (for example a `- python=3.11` item under `dependencies:`) or remove \
             the rule's environment declaration"
        ),
    })
}

pub(crate) fn spec_content_tag(spec: &str) -> String {
    // Stat-first regular-file gate (issue #714): read() on a writer-less
    // FIFO blocks forever; non-regular specs keep the empty tag.
    let Ok(meta) = std::fs::metadata(spec) else {
        return String::new();
    };
    if !meta.is_file() {
        return String::new();
    }
    let Ok(bytes) = std::fs::read(spec) else {
        return String::new();
    };
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(&bytes);
    let hash8: String = digest[..4].iter().map(|b| format!("{b:02x}")).collect();
    format!(":{hash8}")
}

/// Container-internal shell shim: re-exec the user script under `bash -c`
/// when the image provides bash, otherwise run it with the container `sh`
/// (the previous behaviour).
///
/// The container default `sh` is often dash/busybox, while nf-core-derived
/// images ship bash and their scripts rely on bash features (`set -o
/// pipefail`, `[[ ]]`); eager 2.5.3 (`set: Illegal option -o pipefail`) and
/// the nanoseq qcat `[[ ]]` failures were both this mismatch. The script is
/// passed as `$1` so it is never re-escaped into the shim text.
///
/// Public because image-based cluster rendering (issue #1388) removes the
/// container wrapper but must preserve ITS shell contract: a pod running an
/// image directly has the same bash-vs-sh uncertainty as a wrapped container.
pub const CONTAINER_BASH_SHIM: &str = "if command -v bash >/dev/null 2>&1; \
then exec bash -c \"$1\"; else exec sh -c \"$1\"; fi";

/// File-level counterpart of [`CONTAINER_BASH_SHIM`]: run the script FILE
/// named by `$1` with bash when the image has it, else `sh`.
///
/// The per-index command files of a Kubernetes Indexed Job are scripts, not a
/// command string, so the shim execs the file interpreter instead of
/// re-wrapping the text — the same bash-preferred contract as the local
/// container wrapper (`bash cmd.N.sh` instead of dash reading it).
pub const CONTAINER_BASH_FILE_SHIM: &str =
    "if command -v bash >/dev/null 2>&1; then exec bash \"$1\"; else exec sh \"$1\"; fi";

/// Escape a string for safe embedding inside a `sh -c '...'` invocation.
///
/// Replaces every `'` with `'\''` (close quote, escaped literal quote, reopen quote)
/// so the value is safe regardless of what shell interprets the outer wrapper.
pub fn escape_for_sh_single_quote(s: &str) -> String {
    s.replace('\'', "'\\''")
}

/// Reject container image references that could alter the meaning of the
/// rendered wrapper line (`docker run {spec} ...`, `{binary} exec {spec}`).
///
/// Validation (E016) catches this at workflow level; this is the backend
/// boundary guard so nothing reaches the shell even when a caller skips
/// validation. Image references never legitimately contain shell-active
/// characters (see [`crate::rule::EnvironmentSpec::shell_risk`]).
fn ensure_container_spec_safe(spec: &str) -> Result<()> {
    const RISKY: &[char] = &[
        ';', '&', '|', '$', '`', '(', ')', '<', '>', '\'', '"', '\\', ' ', '\t', '\n', '\r', '{',
        '}', '~', '*', '?', '[', ']', '!', '#', ',',
    ];
    if let Some(c) = spec.chars().find(|c| RISKY.contains(c) || c.is_control()) {
        return Err(OxoFlowError::Config {
            message: format!(
                "container image reference contains shell-unsafe character {c:?}: {spec:?} — \
                 image specs may only contain [A-Za-z0-9._:/@-]"
            ),
        });
    }
    Ok(())
}

/// Absolute host path for container bind mounts: docker's `-v`/`-w` and
/// singularity's `--bind` reject relative sources ("the working directory
/// '.' is invalid"). Resolves relative paths against the process CWD;
/// falls back to the path as given when the CWD is unavailable.
fn absolute_host_path(path: &std::path::Path) -> String {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    // Lexically drop CurDir components so `cwd/.` renders as `cwd` (docker
    // accepts either, but a clean mount string reads better in the plan).
    let mut clean = std::path::PathBuf::new();
    for component in joined.components() {
        if !matches!(component, std::path::Component::CurDir) {
            clean.push(component.as_os_str());
        }
    }
    clean.display().to_string()
}

/// Host prefixes that must never be bind-mounted into a container: they
/// carry the container's own toolchain (a mount there shadows the very
/// binaries the wrapper is about to run) or are kernel pseudo-filesystems.
const PROTECTED_BIND_PREFIXES: &[&str] = &[
    "/bin",
    "/sbin",
    "/usr",
    "/etc",
    "/dev",
    "/proc",
    "/sys",
    "/lib",
    "/lib32",
    "/lib64",
    "/run",
    "/boot",
    "/snap",
    "/var",
    "/tmp",
    "/root",
    "/opt/conda",
];

/// Characters that end a word in a rendered shell command line.
const SHELL_WORD_BREAKS: &[char] = &[
    ' ', '\t', '\n', '\r', ';', '|', '&', '(', ')', '<', '>', '\'', '"', '`',
];

/// Whether a host path may be bind-mounted read-only into a container.
///
/// Refuses the path literally under the workdir that is actually mounted
/// read-write (component-aware lexical comparison), the protected
/// toolchain prefixes, paths that do not exist on the host — docker
/// silently creates a directory for a missing `-v` source, which would
/// paper over a typo as an empty mount — and root-normalized paths (`/`,
/// `//`, `///`): a token like the `//` produced by `sed 's/^prefix //'`
/// is shell syntax residue, not a real host path, and mounting it fails
/// with "destination can't be '/'".
///
/// A path spelling the workdir through a symlink (canonical vs authored) is
/// deliberately NOT skipped: docker only mounts the workdir under the
/// lexical path the wrapper passes, so the alternate spelling must still
/// receive its own read-only bind or the command inside the container cannot
/// reach it (issue #1637 re-review). Protected prefixes still refuse every
/// spelling under `/tmp`, `/var`, the toolchain roots, and device/kernel
/// paths — that policy is intentional.
fn is_bindable_host_path(path: &std::path::Path, workdir: &str) -> bool {
    let is_only_root = path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::RootDir));
    if is_only_root {
        return false;
    }
    let workdir = std::path::Path::new(workdir);
    // `Path::starts_with` compares whole components (`/wf2/x` is not under
    // `/wf`), matching the lexical path the wrapper mounts.
    if path == workdir || path.starts_with(workdir) {
        return false;
    }
    if PROTECTED_BIND_PREFIXES
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        return false;
    }
    path.exists()
}

/// One host path the container wrapper must bind-mount.
///
/// `sensitive_var` is `Some` when the path IS a `sensitive = true` config
/// value: that value was routed out of the command into
/// `OXO_FLOW_SENSITIVE_<n>` (issue #1120 / RB-12), so the mount must be
/// rendered through that reference instead of the literal — otherwise the
/// value would re-enter the wrapper string and the child argv (issue #1177).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ExternalBindMount {
    /// Absolute host path as it appears in the PRE-routing command.
    pub path: String,
    /// The routed variable carrying exactly this path, if it is sensitive.
    pub sensitive_var: Option<String>,
}

/// [`external_bind_mounts_with_bindings`] for a command whose sensitive
/// values (if any) were never routed out — every path is still literal.
fn external_bind_mounts(command: &str, workdir: &str) -> Vec<ExternalBindMount> {
    external_bind_mounts_with_bindings(command, workdir, &[])
}

/// Absolute host paths a rendered command references that the workdir mount
/// does not already make visible inside the container.
///
/// Only the workdir is bind-mounted, so a rule consuming a `[config]`
/// reference genome or index outside it failed with "No such file" inside
/// the container while the same command ran fine on the host. Paths come
/// back deduplicated and sorted, so the rendered wrapper is deterministic.
///
/// `command` must be the PRE-routing text when sensitive routing ran
/// (the executor replaces each `sensitive = true` value with an
/// `OXO_FLOW_SENSITIVE_<n>` reference before wrapping): the routed text no
/// longer carries the path, and scanning it silently dropped the mount
/// (issue #1177). `sensitive_bindings` is the run's stable variable/value
/// table; an exactly matching path is tagged with its variable so the
/// wrapper can expand the mount host-side without the literal entering the
/// wrapper string.
pub(crate) fn external_bind_mounts_with_bindings(
    command: &str,
    workdir: &str,
    sensitive_bindings: &[(String, String)],
) -> Vec<ExternalBindMount> {
    command
        .split(|c: char| SHELL_WORD_BREAKS.contains(&c))
        .filter(|token| {
            token.starts_with('/') && is_bindable_host_path(std::path::Path::new(token), workdir)
        })
        .filter_map(|token| {
            if let Some((var, _)) = sensitive_bindings
                .iter()
                .find(|(_, value)| value.as_str() == token)
            {
                return Some(ExternalBindMount {
                    path: token.to_string(),
                    sensitive_var: Some(var.clone()),
                });
            }
            if sensitive_bindings
                .iter()
                .any(|(_, value)| token.contains(value.as_str()))
            {
                // A secret embedded in a LONGER host path: mounting the
                // literal would put the value back on the wrapper argv, and
                // no routed variable expands to the whole path. Skipping the
                // mount (the rule then fails with a missing file inside the
                // container) is safer than re-exposing the value; the masked
                // path in the warning points at the culprit.
                let masked = sensitive_bindings
                    .iter()
                    .fold(token.to_string(), |text, (_, value)| {
                        text.replace(value.as_str(), "***")
                    });
                tracing::warn!(
                    path = %masked,
                    "a declared sensitive value is embedded in an absolute host path — \
                     skipping its container bind mount rather than putting the value back \
                     on the command line; declare the whole path as the sensitive value"
                );
                return None;
            }
            Some(ExternalBindMount {
                path: token.to_string(),
                sensitive_var: None,
            })
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// [`external_bind_mounts_with_bindings`] for callers holding a `Path`:
/// normalizes the workdir exactly like the container wrappers do, so mount
/// discovery and the wrapper's workdir mount agree on the same path (issue
/// #1177).
pub(crate) fn external_bind_mounts_for(
    command: &str,
    workdir: &std::path::Path,
    sensitive_bindings: &[(String, String)],
) -> Vec<ExternalBindMount> {
    external_bind_mounts_with_bindings(command, &absolute_host_path(workdir), sensitive_bindings)
}

/// Render one automatic bind mount as a `docker run` argument.
///
/// A sensitive path is expanded from its routed variable by the host shell
/// (`-v "${VAR}":"${VAR}":ro`): docker still receives a real host path, but
/// the literal never appears in the wrapper string or the rule shell's argv
/// (issue #1177 / RB-12). Non-sensitive paths keep the historical
/// single-quoted literal form.
fn render_external_bind_mount(mount: &ExternalBindMount) -> String {
    match &mount.sensitive_var {
        // Double quotes (not single): the reference must expand host-side,
        // and expansion inside double quotes is not word-split — a path with
        // spaces stays one mount argument.
        Some(var) => format!(" -v \"${{{var}}}\":\"${{{var}}}\":ro"),
        None => {
            let quoted = escape_for_sh_single_quote(&mount.path);
            format!(" -v '{quoted}':'{quoted}':ro")
        }
    }
}

/// Whether a container image reference is registry-unqualified.
///
/// A spec like `bwa:0.7.17` or `biocontainers/bwa:0.7.17` carries no
/// registry host, so `docker run` resolves it against docker.io (plus this
/// engine's single `quay.io/biocontainers` fallback retry) — never against
/// the registry the author may have meant. Backends accept it silently, so
/// validate/lint is the place to say it; this predicate is that check.
///
/// Scheme-prefixed (`docker://…`, `library://…`) and local SIF paths are
/// never unqualified: they name their transport or a file, not a registry
/// namespace.
pub fn is_unqualified_image_spec(spec: &str) -> bool {
    match spec.split_once("://") {
        // Only a docker:// URI can hide a bare docker.io name.
        Some(("docker", rest)) => is_unqualified_image_spec(rest),
        Some(_) => false,
        None => {
            if spec.starts_with('/') || spec.starts_with('.') {
                return false; // local SIF path
            }
            if std::path::Path::new(spec)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sif"))
            {
                return false; // a deployed SIF file, not a registry namespace
            }
            let image = spec.split('@').next().unwrap_or(spec);
            // Strip the tag, but only when the colon starts one — a colon
            // whose suffix contains '/' belongs to a host:port registry.
            let name = match image.rsplit_once(':') {
                Some((head, tail)) if !tail.is_empty() && !tail.contains('/') => head,
                _ => image,
            };
            match name.split('/').next() {
                Some(host) => !host.contains('.') && !host.contains(':'),
                None => false,
            }
        }
    }
}

/// A rule environment resolved to the container image a cluster backend can
/// run as its own job image (issue #1388).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerImageSpec {
    /// Backend that supplied the reference: `"docker"`, or `"singularity"`
    /// for a `docker://` pull URI.
    pub kind: &'static str,
    /// The image reference WITHOUT the `docker://` transport prefix and
    /// WITHOUT `OXO_REGISTRY_MIRRORS` rewriting. This is the identity key
    /// shared with the environment cache and provenance; apply the registry
    /// mirror mapping at render/pull time only.
    pub spec: String,
}

/// The image a cluster backend can render a rule's environment onto, or
/// `None` when the environment cannot be rendered as an image (issue #1388).
///
/// Renderable:
///
/// - `environment.docker = "<spec>"` → `<spec>`.
/// - `environment.singularity = "docker://<spec>"` → `<spec>`.
///
/// Not renderable: a local SIF path, any non-`docker://` singularity URI, and
/// every other backend (conda/mamba/pixi/venv/system/modules) — materializing
/// a conda environment into an image needs an explicit bake step, which is out
/// of scope. The selected backend (issue #1605: `prefer` order, then the
/// legacy dispatch order) decides, so a rule that declares several backends
/// resolves the same one the local executor would wrap.
#[must_use]
pub fn renderable_container_image(env_spec: &EnvironmentSpec) -> Option<ContainerImageSpec> {
    renderable_container_image_for(env_spec, env_spec.selected_backend_offline(None))
}

/// [`renderable_container_image`] for an explicit selected backend — the
/// resolver's `selected_backend_or_offline` when an operator preference or
/// host capability is in play (issue #1605).
#[must_use]
pub fn renderable_container_image_for(
    env_spec: &EnvironmentSpec,
    selected_backend: &str,
) -> Option<ContainerImageSpec> {
    match selected_backend {
        "docker" => env_spec.docker.as_deref().map(|spec| ContainerImageSpec {
            kind: "docker",
            spec: spec.to_string(),
        }),
        "singularity" => env_spec
            .singularity
            .as_deref()
            .and_then(|spec| spec.strip_prefix("docker://"))
            .filter(|spec| !spec.is_empty())
            .map(|spec| ContainerImageSpec {
                kind: "singularity",
                spec: spec.to_string(),
            }),
        _ => None,
    }
}

/// Whether an input pattern is a directory reference or a glob.
///
/// Producer edges are inferred by exact string match between a producer's
/// output pattern and a consumer's input pattern, so `results/bam/` or
/// `*.bam` can never form one — the consumer silently ends up with no
/// producer and runs too early (or reads a half-written tree). `validate`
/// can now warn about it; this predicate is that check. Wildcard
/// placeholders (`{sample}`, `{config.x}`) are engine-expanded to exact
/// strings and are not globs.
#[cfg(test)]
pub(crate) fn dir_glob_input_pattern(pattern: &str) -> bool {
    pattern.ends_with('/') || pattern.contains(['*', '?', '['])
}

/// Reject a spec that names HPC `modules` alongside another backend.
///
/// [`EnvironmentResolver`] resolves exactly one backend per rule (conda →
/// pixi → docker → … → modules), so a mixed spec executed the first arm and
/// silently dropped the `module load`s — the rule then died with
/// "command not found" far from the cause. Combining them is not supported
/// (a container has no module system, and conda/mamba/pixi ignore module
/// environment), so fail loudly instead.
fn ensure_no_backend_conflict(env_spec: &EnvironmentSpec) -> Result<()> {
    // Issue #1605: an invalid/duplicate `prefer` list, a modules combination,
    // or a spec declaring more than one runnable backend without an explicit
    // `prefer` order must fail at every resolver entry point. `validate`
    // reports these as E026; the resolver failing closed here means a caller
    // that skips `validate` (run, dry-run, cluster submit, web admission) can
    // never silently pick one backend by source order.
    if let Some(message) = env_spec.modules_conflict_message() {
        return Err(OxoFlowError::Environment {
            kind: "modules".to_string(),
            message,
        });
    }
    let kind = env_spec.selected_backend_offline(None);
    if let Err(err) = env_spec.validate_prefer() {
        return Err(OxoFlowError::Environment {
            kind: kind.to_string(),
            message: err.to_string(),
        });
    }
    if let Some((message, suggestion)) = env_spec.backend_conflict_message() {
        return Err(OxoFlowError::Environment {
            kind: kind.to_string(),
            // The message is the problem only; append the fix once (issue #1842).
            message: format!("{message} ({suggestion})"),
        });
    }
    Ok(())
}

/// Mamba / micromamba environment backend.
///
/// Auto-detects the installed binary, preferring `mamba` (fast solver)
/// over `micromamba` (standalone) over `conda` as a last-resort fallback.
/// CLI interface is compatible with conda — command templates are shared.
#[derive(Debug)]
pub struct MambaBackend {
    binary: String,
}

impl Default for MambaBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MambaBackend {
    /// Create a new backend, auto-detecting the available binary.
    ///
    /// Detection priority: `mamba` → `micromamba` → `conda` (fallback).
    pub fn new() -> Self {
        let binary = if std::process::Command::new("mamba")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            "mamba"
        } else if std::process::Command::new("micromamba")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            "micromamba"
        } else {
            "conda"
        };
        Self {
            binary: binary.to_string(),
        }
    }

    /// Setup command with optional project-local prefix.
    pub fn setup_command_with_opts(&self, spec: &str, prefix: Option<&str>) -> Result<String> {
        conda_family_setup(&self.binary, "mamba", spec, prefix)
    }

    /// Wrap command with optional project-local prefix.
    pub fn wrap_command_with_opts(
        &self,
        command: &str,
        spec: &str,
        prefix: Option<&str>,
    ) -> Result<String> {
        conda_family_wrap(&self.binary, "mamba", command, spec, prefix)
    }

    /// Teardown command with optional project-local prefix.
    pub fn teardown_command_with_opts(
        &self,
        spec: &str,
        prefix: Option<&str>,
    ) -> Result<Option<String>> {
        conda_family_teardown(&self.binary, "mamba", spec, prefix)
    }

    /// Verify command with optional project-local prefix — same
    /// prefix-vs-named-env rationale as [`CondaBackend::verify_command_with_opts`].
    pub fn verify_command_with_opts(
        &self,
        spec: &str,
        prefix: Option<&str>,
    ) -> Result<Option<String>> {
        conda_family_verify(&self.binary, "mamba", spec, prefix)
    }

    /// Cache key with optional project-local prefix.
    pub fn cache_key_with_opts(&self, spec: &str, prefix: Option<&str>) -> String {
        conda_family_cache_key(&format!("mamba:{}:", self.binary), spec, prefix)
    }

    /// The resolved conda-family binary (`mamba`, `micromamba`, or `conda`)
    /// this backend will actually invoke — diagnostics surface it so a run
    /// on a box with several conda installs is debuggable (issue #433).
    pub fn resolved_binary(&self) -> &str {
        &self.binary
    }
}

impl EnvironmentBackend for MambaBackend {
    fn name(&self) -> &str {
        "mamba"
    }

    fn is_available(&self) -> bool {
        std::process::Command::new(&self.binary)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn wrap_command(
        &self,
        command: &str,
        spec: &str,
        _resources: Option<&crate::rule::Resources>,
        _workdir: &std::path::Path,
    ) -> Result<String> {
        conda_family_wrap(&self.binary, "mamba", command, spec, None)
    }

    fn setup_command(&self, spec: &str) -> Result<String> {
        conda_family_setup(&self.binary, "mamba", spec, None)
    }

    fn teardown_command(&self, spec: &str) -> Result<Option<String>> {
        conda_family_teardown(&self.binary, "mamba", spec, None)
    }

    fn verify_command(&self, spec: &str) -> Result<Option<String>> {
        conda_family_verify(&self.binary, "mamba", spec, None)
    }

    fn cache_key(&self, spec: &str) -> String {
        conda_family_cache_key(&format!("mamba:{}:", self.binary), spec, None)
    }
}

/// Docker environment backend.
#[derive(Debug, Default)]
pub struct DockerBackend;

/// Rewrite registry hosts through box-local mirror configuration.
///
/// `OXO_REGISTRY_MIRRORS` maps upstream registry hosts to local mirror
/// endpoints, `;`-separated: `"docker.io=mirror.example.com;ghcr.io=mirror-ghcr.example.com"`.
/// Applied to `docker://<host>/<path>` URIs (singularity/apptainer) and to
/// registry-qualified docker specs (`<host>/<path>`). A first path segment
/// without a dot or colon (`uhrigs/arriba`) is the docker.io namespace and
/// follows the docker.io mapping. This is box-local *transport*
/// configuration only — workflow files never change (mirror neutrality),
/// and cache keys keep the original spec so an image keeps one identity
/// across boxes.
pub(crate) fn mirrored_spec(spec: &str) -> String {
    mirrored_spec_with(spec, std::env::var("OXO_REGISTRY_MIRRORS").ok().as_deref())
}

fn mirrored_spec_with(spec: &str, mirrors_env: Option<&str>) -> String {
    let Some(mirrors) = mirrors_env.filter(|v| !v.trim().is_empty()) else {
        return spec.to_string();
    };
    let map: Vec<(String, String)> = mirrors
        .split(';')
        .filter_map(|pair| {
            let (k, v) = pair.trim().split_once('=')?;
            Some((k.trim().to_ascii_lowercase(), v.trim().to_string()))
        })
        .collect();
    // Only docker:// URIs are rewritten; other schemes (https:// depot
    // links, library://, oras://) pass through untouched — their scheme
    // prefix must never be mistaken for a docker.io namespace.
    let (scheme, rest) = match spec.split_once("://") {
        Some(("docker", r)) => ("docker://", r),
        Some(_) => return spec.to_string(),
        None => ("", spec),
    };
    let Some((host, path)) = rest.split_once('/') else {
        return spec.to_string();
    };
    let host_key = host.split(':').next().unwrap_or(host);
    // A first segment without a dot/colon (`uhrigs/arriba`) is a docker.io
    // NAMESPACE, not a registry — the mirror must keep the full original
    // path so the namespace survives the rewrite.
    let is_namespace = !host_key.contains('.') && !host_key.contains(':');
    let lookup = if is_namespace { "docker.io" } else { host_key };
    match map.iter().find(|(k, _)| k == &lookup.to_ascii_lowercase()) {
        Some((_, mirror)) => {
            let rewritten_path = if is_namespace { rest } else { path };
            format!("{scheme}{mirror}/{rewritten_path}")
        }
        None => spec.to_string(),
    }
}

/// The quay.io retry target for a bare Docker image name, if any.
///
/// Biocontainers publishes on quay.io, not Docker Hub, so the common
/// patterns `biocontainers/<tool>:<tag>` and bare `<tool>:<tag>` 404 on
/// Docker Hub. The retry only fires after a failed `docker pull` — an
/// explicitly registry-qualified spec (quay.io/…, docker.io/…,
/// localhost:5000/…) or a multi-segment path is pulled verbatim.
fn quay_biocontainers_fallback(spec: &str) -> Option<String> {
    let image = spec.split('@').next().unwrap_or(spec); // strip digest: name@sha256:…
    // Strip the tag, but only when the colon starts a tag — a colon whose
    // suffix contains '/' belongs to a host:port registry prefix
    // (localhost:5000/team/tool:1.0), which must be left intact.
    let name = match image.rsplit_once(':') {
        Some((head, tail)) if !tail.is_empty() && !tail.contains('/') => head,
        _ => image,
    };
    let segments: Vec<&str> = name.split('/').collect();
    if segments
        .first()
        .is_some_and(|s| s.contains('.') || s.contains(':'))
    {
        return None; // registry-qualified: quay.io/…, docker.io/…, host:port/…
    }
    match segments.as_slice() {
        [_single] => Some(format!("quay.io/biocontainers/{spec}")),
        ["biocontainers", _rest] => Some(format!("quay.io/{spec}")),
        _ => None,
    }
}

/// Clamp a declared CPU count to a hard limit (issue #315 F1). Docker
/// rejects `--cpus` above the daemon's CPU count with a hard error, so
/// oversubscribed declarations degrade gracefully instead of failing.
fn clamp_cpus(declared: u32, limit: u32) -> u32 {
    if declared > limit { limit } else { declared }
}

/// Whether a completed `docker info --format "{{.ServerVersion}}"` probe
/// proves a reachable daemon (issue #1632).
///
/// Exit status alone is not enough: Docker 26.1.3 exits 0 with empty stdout
/// when the daemon socket is unreachable or permission-denied. A reachable
/// daemon reports a non-empty server version; empty/whitespace-only output
/// (or non-UTF-8 garbage) is treated as unreachable, so an explicit fallback
/// is selected instead of failing later at `docker run`.
fn docker_daemon_probe_reachable(success: bool, stdout: &[u8]) -> bool {
    success && std::str::from_utf8(stdout).is_ok_and(|version| !version.trim().is_empty())
}

/// Probe a docker CLI binary for both CLI availability (`--version`) and a
/// reachable daemon (`info --format "{{.ServerVersion}}"`, whose trimmed
/// stdout must be non-empty).
///
/// `binary` is the executable to run — `docker` on the production path; tests
/// pass a fake script path so the full subprocess behavior is covered without
/// mutating `PATH` (`std::env::set_var` is unsafe in edition 2024 and this
/// crate forbids unsafe code).
fn docker_backend_available_from(binary: &std::path::Path) -> bool {
    let cli = std::process::Command::new(binary)
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    cli && std::process::Command::new(binary)
        .args(["info", "--format", "{{.ServerVersion}}"])
        .output()
        .is_ok_and(|o| docker_daemon_probe_reachable(o.status.success(), &o.stdout))
}

/// CPUs the docker daemon reports (`docker info`), cached per process.
/// `None` when the daemon is unreachable or its output is unparseable.
fn docker_daemon_cpus() -> Option<u32> {
    static CACHE: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| -> Option<u32> {
        let out = std::process::Command::new("docker")
            .args(["info", "--format", "{{.NCPU}}"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        std::str::from_utf8(&out.stdout).ok()?.trim().parse().ok()
    })
}

/// Pure form of [`effective_cpu_limit`] for tests: `daemon` is the docker
/// daemon's CPU count (or `None` when unreachable), `host` the local
/// parallelism fallback.
fn effective_cpu_limit_with(declared: u32, daemon: Option<u32>, host: u32) -> u32 {
    let limit = daemon.unwrap_or(host);
    clamp_cpus(declared, limit)
}

/// The `--cpus` limit for the docker run path: the daemon's own CPU count
/// when reachable — the only limit docker actually validates (Docker
/// Desktop quotas and remote `DOCKER_HOST` targets report fewer CPUs than
/// the local machine) — with local parallelism as a conservative fallback.
fn effective_cpu_limit(declared: u32) -> u32 {
    let host = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(declared);
    effective_cpu_limit_with(declared, docker_daemon_cpus(), host)
}

impl DockerBackend {
    /// Like [`EnvironmentBackend::wrap_command`], with GPU passthrough:
    /// `gpus` maps to docker's `--gpus <value>` (e.g. `"all"`, `"0"`),
    /// requiring nvidia-container-toolkit on the host.
    fn wrap_command_with_gpus(
        &self,
        command: &str,
        spec: &str,
        resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
        gpus: Option<&str>,
    ) -> Result<String> {
        self.wrap_command_with_gpus_and_mounts(command, spec, resources, workdir, gpus, None)
    }

    /// [`Self::wrap_command_with_gpus`] taking the automatic bind mounts the
    /// caller computed from its PRE-routing command (issue #1177).
    ///
    /// `None` scans `command` — correct when no sensitive-value routing ran,
    /// because the routed and unrouted texts are then identical. The explicit
    /// list exists because `sensitive = true` values are replaced by
    /// `OXO_FLOW_SENSITIVE_<n>` references before wrapping: rescanning the
    /// routed text silently dropped the mount of a path-valued secret.
    fn wrap_command_with_gpus_and_mounts(
        &self,
        command: &str,
        spec: &str,
        resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
        gpus: Option<&str>,
        external_mounts: Option<&[ExternalBindMount]>,
    ) -> Result<String> {
        // Docker requires absolute paths for -v/-w: a relative workdir
        // ("." when running from the workflow dir) is rejected by the
        // daemon ("the working directory '.' is invalid").
        // The spec is validated (no shell metacharacters) and single-quoted
        // so it is parsed as one word, never as command syntax (audit C1).
        ensure_container_spec_safe(spec)?;
        let workdir = absolute_host_path(workdir);
        // Inputs referenced by absolute host path are invisible inside the
        // container unless they are mounted — only the workdir is. Read-only:
        // the container consumes these files, it does not own them.
        //
        // Every host path is single-quoted: a workdir or input under a
        // directory with a space (`/Users/john doe/run`) would otherwise
        // split the `-v`/`-w` value into two shell words and mount the
        // wrong source (docker: "invalid mode: doe/run").
        let quoted_workdir = escape_for_sh_single_quote(&workdir);
        let scanned_mounts;
        let mounts = match external_mounts {
            Some(mounts) => mounts,
            None => {
                scanned_mounts = external_bind_mounts(command, &workdir);
                &scanned_mounts
            }
        };
        let mounts = mounts
            .iter()
            .map(render_external_bind_mount)
            .collect::<String>();
        let escaped_cmd = escape_for_sh_single_quote(command);
        let spec = escape_for_sh_single_quote(&mirrored_spec(spec));

        let mut mem_arg = String::new();
        if let Some(res) = resources
            && let Some(mem) = &res.memory
        {
            mem_arg = format!(" --memory {mem}");
        }
        let gpus_arg = gpus.map(|g| format!(" --gpus {g}")).unwrap_or_default();
        // CPU limit (issue #315 F1): threads == 1 is the documented
        // "unset" sentinel, so an unset rule stays unlimited. Clamp to the
        // docker daemon's CPU count — the daemon hard-rejects `--cpus`
        // above its own view, so oversubscription degrades gracefully.
        let cpu_arg = match resources {
            Some(res) if res.threads > 1 => {
                let cpus = effective_cpu_limit(res.threads);
                if cpus < res.threads {
                    tracing::warn!(
                        declared = res.threads,
                        clamped = cpus,
                        "docker --cpus clamped to the docker daemon's CPU count"
                    );
                }
                format!(" --cpus {cpus}")
            }
            _ => String::new(),
        };

        // Sensitive-value routing (issue #1120, audit RB-12). A
        // `sensitive = true` config value is spliced out of the command on
        // the host side and replaced by a `${OXO_FLOW_SENSITIVE_n}`
        // reference (see `route_sensitive_values_through_env`), with the
        // real value placed in the child environment. Inside the container
        // the reference expands to empty unless we forward the value, so a
        // bare `-e VAR` is emitted for each referenced name: the docker
        // client reads the value from its own environment (populated by
        // `spawn_rule_shell`'s `.envs(rule_envs)`) and passes it through —
        // the value never appears on the command line.
        let sensitive_args = sensitive_env_refs(command)
            .iter()
            .map(|name| format!(" -e {name}"))
            .collect::<String>();

        Ok(format!(
            "docker run --rm --user $(id -u):$(id -g){mem_arg}{gpus_arg}{cpu_arg}{sensitive_args} -v '{quoted_workdir}':'{quoted_workdir}'{mounts} -w '{quoted_workdir}' '{spec}' sh -c '{CONTAINER_BASH_SHIM}' sh '{escaped_cmd}'"
        ))
    }
}

impl EnvironmentBackend for DockerBackend {
    fn name(&self) -> &str {
        "docker"
    }

    fn is_available(&self) -> bool {
        // Issue #1605: a usable container runtime needs both the CLI and a
        // reachable daemon — `docker --version` succeeds with the daemon down
        // or inaccessible, which made selection pick docker and fail at setup
        // instead of following an explicit fallback.
        // Issue #1632: `docker info --format "{{.ServerVersion}}"` can also
        // exit 0 with empty stdout on a permission-denied socket, so the
        // daemon probe additionally requires a non-empty trimmed version.
        docker_backend_available_from(std::path::Path::new("docker"))
    }

    fn wrap_command(
        &self,
        command: &str,
        spec: &str,
        resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
    ) -> Result<String> {
        self.wrap_command_with_gpus(command, spec, resources, workdir, None)
    }

    fn setup_command(&self, spec: &str) -> Result<String> {
        // Pull only when the image is absent: two rules sharing one
        // image run their setup concurrently, and simultaneous
        // `docker pull`s of the same image race in the daemon (live:
        // fastqc x2 -> "failed to lease content: NotFound"). The
        // per-key env lock serializes the truly-missing case.
        //
        // Bare image names that 404 on Docker Hub get one quay.io
        // retry (biocontainers publishes there, not on Docker Hub —
        // see quay_biocontainers_fallback). Explicit registries are
        // never shadowed.
        //
        // A successful fallback pull is re-tagged with the original
        // spec: `docker run` re-resolves bare names against docker.io
        // even when the quay image exists locally, so without the tag
        // the run step would fail with the same 404 (live-verified on
        // tx-ubuntu).
        ensure_container_spec_safe(spec)?;
        let spec = mirrored_spec(spec);
        let quoted = escape_for_sh_single_quote(&spec);
        let mut pull = format!("docker pull '{quoted}'");
        if let Some(fallback) = quay_biocontainers_fallback(&spec) {
            let fallback = escape_for_sh_single_quote(&fallback);
            pull.push_str(&format!(
                " || (docker pull '{fallback}' && docker tag '{fallback}' '{quoted}')"
            ));
        }
        Ok(format!(
            "docker image inspect '{quoted}' >/dev/null 2>&1 || {pull}"
        ))
    }

    fn teardown_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn verify_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn cache_key(&self, spec: &str) -> String {
        format!("docker:{spec}")
    }
}

/// Singularity/Apptainer environment backend.
///
/// Auto-detects the installed binary (preferring `apptainer` over
/// `singularity`) and uses it for all operations.
#[derive(Debug)]
pub struct SingularityBackend {
    binary: String,
}

impl Default for SingularityBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl SingularityBackend {
    /// Create a new backend, auto-detecting the available binary.
    pub fn new() -> Self {
        let binary = if std::process::Command::new("apptainer")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            "apptainer"
        } else {
            "singularity"
        };
        Self {
            binary: binary.to_string(),
        }
    }

    /// Render the singularity `exec` wrapper with an explicit mirrors value.
    /// `wrap_command` passes the process environment; tests pass an explicit
    /// value so the rendered fragment does not depend on `OXO_REGISTRY_MIRRORS`
    /// being unset in the developer environment (issue #1600 delta review).
    fn wrap_command_with_mirrors(
        &self,
        command: &str,
        spec: &str,
        workdir: &std::path::Path,
        mirrors_env: Option<&str>,
    ) -> Result<String> {
        // Same as docker: --bind sources must be absolute host paths.
        // URI-form specs are validated as image references; a bare local
        // SIF path keeps path semantics, so only quote it (no whitelist).
        let spec = mirrored_spec_with(spec, mirrors_env);
        if spec.contains("://") {
            ensure_container_spec_safe(&spec)?;
        }
        let workdir = absolute_host_path(workdir);
        // Single-quoted bind source/destination: a workdir under a path
        // with a space would otherwise split `--bind` into two words.
        let quoted_workdir = escape_for_sh_single_quote(&workdir);
        let escaped_cmd = escape_for_sh_single_quote(command);
        let quoted_spec = escape_for_sh_single_quote(&spec);

        Ok(format!(
            "{} exec --bind '{quoted_workdir}':'{quoted_workdir}' '{quoted_spec}' sh -c '{CONTAINER_BASH_SHIM}' sh '{escaped_cmd}'",
            self.binary
        ))
    }
}

impl EnvironmentBackend for SingularityBackend {
    fn name(&self) -> &str {
        "singularity"
    }

    fn is_available(&self) -> bool {
        std::process::Command::new(&self.binary)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn wrap_command(
        &self,
        command: &str,
        spec: &str,
        _resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
    ) -> Result<String> {
        self.wrap_command_with_mirrors(
            command,
            spec,
            workdir,
            std::env::var("OXO_REGISTRY_MIRRORS").ok().as_deref(),
        )
    }

    fn setup_command(&self, spec: &str) -> Result<String> {
        // Two spec shapes:
        // - a pull URI (docker://, library://, oras://, https://): pull
        //   when the derived SIF is absent — `pull` refuses to overwrite
        //   an existing SIF, and pulling per rule would rebuild the image
        //   every time. The SIF name derives from the ORIGINAL spec's final
        //   segment (the registry host is not part of it), so the local-cache
        //   guard keeps matching across mirrored and direct boxes; only the
        //   pull target is rewritten through the box's mirrors.
        // - a local SIF path: already deployed (e.g. a shared site image
        //   store) — nothing to pull. `{binary} pull` accepts only URIs,
        //   so a path must bypass it entirely; a missing local file fails
        //   with a clear diagnostic instead of pull's URI parse error.
        // The SIF name is computed here by the shared
        // [`singularity_sif_name`] so the local setup path and submit-host
        // resolution (issue #1600) can never derive different artifact
        // names; an https URI whose final segment already ends in `.sif`
        // must not get a second `.sif` appended (issue #136), and
        // URI-encoded colons (%3A/%3a) are decoded before the colon
        // substitution (issue #162).
        // #534: the backend boundary guard (ensure_container_spec_safe)
        // ran only on docker's setup and singularity's WRAP — the setup
        // interpolated {spec} raw into a shell case statement. Guard here
        // too, so nothing reaches the shell even when a caller skips
        // workflow-level validation (E016).
        //
        // Escape the interpolated occurrences as well (docker/conda
        // pattern): E016/shell_risk rejects quotes at workflow level, but
        // this builder is the backend boundary — escaping keeps a quoted
        // spec from breaking out of the case word / test / message even
        // when validation is skipped upstream. `{pull_spec}` only executes
        // in the URI arm, which the guard above already cleared of quotes.
        let escaped_spec = escape_for_sh_single_quote(spec);
        // pull_spec only EXECUTES in the URI arm (pre-guarded above, so it
        // can never carry a quote), but the shell parses the entire case
        // statement before choosing an arm — a raw `'` in a local-path spec
        // would re-pair quote contexts at parse time and restructure the
        // command. Escape it like every other interpolation.
        let pull_spec = escape_for_sh_single_quote(&mirrored_spec(spec));
        let escaped_img = if spec.contains("://") {
            ensure_container_spec_safe(spec)?;
            let img = singularity_sif_name(spec).ok_or_else(|| OxoFlowError::Config {
                message: format!(
                    "cannot derive a local SIF file name from singularity spec '{spec}'"
                ),
            })?;
            escape_for_sh_single_quote(&img)
        } else {
            // The URI arm is dead for a local path (the case pattern cannot
            // match); keep its IMG assignment syntactically valid with the
            // derived name when there is one. The local arm never executes it.
            singularity_sif_name(spec)
                .map(|name| escape_for_sh_single_quote(&name))
                .unwrap_or_default()
        };
        Ok(format!(
            "case '{escaped_spec}' in *://*) IMG='{escaped_img}'; [ -f \"$IMG\" ] || {b} pull \"$IMG\" {pull_spec} ;; *) [ -f '{escaped_spec}' ] || {{ echo \"singularity spec '{escaped_spec}' is neither a pull URI nor an existing file\" >&2; exit 1; }} ;; esac",
            b = self.binary,
        ))
    }

    fn teardown_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn verify_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn cache_key(&self, spec: &str) -> String {
        format!("singularity:{spec}")
    }
}

/// Derive the local SIF file name for a singularity pull URI (issue #1600).
/// Strip a leading `docker://`, take the final `/` segment, decode `%3A`/`%3a`
/// to `:`, replace every `:` with `_`, and append `.sif` unless already
/// present. `None` when no usable file name remains (e.g. `docker://`).
pub fn singularity_sif_name(spec: &str) -> Option<String> {
    let stripped = spec.strip_prefix("docker://").unwrap_or(spec);
    let last = stripped.rsplit('/').next().unwrap_or(stripped);
    let decoded = last.replace("%3A", ":").replace("%3a", ":");
    let underscored = decoded.replace(':', "_");
    if underscored.is_empty() {
        return None;
    }
    if underscored.ends_with(".sif") {
        Some(underscored)
    } else {
        Some(format!("{underscored}.sif"))
    }
}

/// A singularity pull URI resolved for cluster execution (issue #1600).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingularitySifTarget {
    /// Local SIF path rendered into the job wrapper (absolute for cache/mapping).
    pub path: std::path::PathBuf,
    /// Mirror-rewritten pull URI when the SIF must be pulled on the submit host;
    /// `None` when the file already exists (cache hit, pre-staged, or mapped).
    pub pull_uri: Option<String>,
    /// True when the path came from `[cluster.singularity_sifs]`.
    pub from_mapping: bool,
    /// The workflow-declared spec (not the mirror-rewritten `pull_uri`),
    /// recorded in the sidecar beside a pulled SIF.
    pub source_spec: String,
}

/// Per-submission memo for submit-host singularity SIF resolution (issue #1600):
/// a scatter's expanded instances verify one cached SIF once, and distinct
/// declared specs resolving to one path fail closed across initial, merge, and
/// cluster-submit resolution.
#[derive(Debug, Default)]
pub struct SingularitySifMemo {
    /// Cache-derived path -> declared spec already verified this submission.
    verified: std::collections::BTreeMap<std::path::PathBuf, String>,
    /// Resolved path -> declared spec for collision detection (all resolutions,
    /// including operator mappings).
    sources: std::collections::BTreeMap<std::path::PathBuf, String>,
}

impl SingularitySifMemo {
    /// Record a resolved path for collision detection. A different declared
    /// spec on the same path in one submission fails closed.
    fn record_resolution(&mut self, path: &std::path::Path, declared_spec: &str) -> Result<()> {
        match self.sources.get(path) {
            Some(first) if first != declared_spec => Err(OxoFlowError::Config {
                message: format!(
                    "singularity URIs '{first}' and '{declared_spec}' both resolve to the SIF \
                     path '{}' in this submission — use distinct paths via \
                     [cluster.singularity_sifs], distinct/digest-pinned URIs, or remove the \
                     stale cache file",
                    path.display()
                ),
            }),
            Some(_) => Ok(()),
            None => {
                self.sources
                    .insert(path.to_path_buf(), declared_spec.to_string());
                Ok(())
            }
        }
    }

    /// Mark a cache-derived SIF as verified for `declared_spec` this submission.
    pub(crate) fn mark_verified(&mut self, path: &std::path::Path, declared_spec: &str) {
        self.verified
            .insert(path.to_path_buf(), declared_spec.to_string());
    }
}

/// Source-identity record written beside a pulled SIF (issue #1600 review).
///
/// Locks a pulled SIF to the workflow-declared spec that produced it and to
/// its exact bytes, so a later plan cannot silently exec a tag-mutated image
/// or a file another URI overwrote under the same derived name.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SingularitySourceRecord {
    source: String,
    sif_size: u64,
    sif_sha256: String,
}

/// Sidecar path for a SIF's source record: append `.source.json` to the
/// SIF file name (`bwa.sif` -> `bwa.sif.source.json`).
fn singularity_sif_sidecar_path(sif: &std::path::Path) -> std::path::PathBuf {
    let mut sidecar = sif.as_os_str().to_os_string();
    sidecar.push(".source.json");
    std::path::PathBuf::from(sidecar)
}

/// Stream `path` through SHA-256 in 1 MiB chunks and return lowercase hex.
pub fn singularity_sif_sha256(path: &std::path::Path) -> Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path).map_err(|e| OxoFlowError::Config {
        message: format!(
            "cannot open singularity SIF '{}' for SHA-256 hashing: {e}",
            path.display()
        ),
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| OxoFlowError::Config {
            message: format!(
                "cannot read singularity SIF '{}' for SHA-256 hashing: {e}",
                path.display()
            ),
        })?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Publish a SIF's source record atomically: same-directory temp + rename.
fn write_singularity_source_record(
    sif: &std::path::Path,
    record: &SingularitySourceRecord,
) -> Result<()> {
    let sidecar = singularity_sif_sidecar_path(sif);
    let bytes = serde_json::to_vec(record).map_err(|e| OxoFlowError::Config {
        message: format!(
            "cannot serialize singularity source record '{}': {e}",
            sidecar.display()
        ),
    })?;
    let counter = SIF_TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let file_name = sidecar
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("singularity.source.json");
    let tmp = sidecar.with_file_name(format!(".{file_name}.{}.{counter}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, &bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(OxoFlowError::Config {
            message: format!(
                "cannot write singularity source record '{}': {e}",
                sidecar.display()
            ),
        });
    }
    if let Err(e) = std::fs::rename(&tmp, &sidecar) {
        let _ = std::fs::remove_file(&tmp);
        return Err(OxoFlowError::Config {
            message: format!(
                "cannot publish singularity source record '{}': {e}",
                sidecar.display()
            ),
        });
    }
    Ok(())
}

/// Verify a cache-derived SIF against its source record (issue #1600 review).
///
/// A missing sidecar means the operator pre-staged the file: accepted with a
/// log note. A present sidecar pins the declared spec, size, and SHA-256; any
/// mismatch fails closed with the remediation named.
fn verify_cached_singularity_sif(path: &std::path::Path, declared_spec: &str) -> Result<()> {
    let sidecar = singularity_sif_sidecar_path(path);
    if !sidecar.exists() {
        tracing::info!(
            path = %path.display(),
            "accepting pre-staged singularity SIF with no source record"
        );
        return Ok(());
    }
    let bytes = std::fs::read(&sidecar).map_err(|e| OxoFlowError::Config {
        message: format!(
            "cannot read singularity source record '{}' for SIF '{}': {e} — remove the SIF and \
             its .source.json sidecar to re-pull",
            sidecar.display(),
            path.display()
        ),
    })?;
    let record: SingularitySourceRecord =
        serde_json::from_slice(&bytes).map_err(|e| OxoFlowError::Config {
            message: format!(
                "corrupt singularity source record '{}' for SIF '{}': {e} — remove the SIF and \
                 its .source.json sidecar to re-pull",
                sidecar.display(),
                path.display()
            ),
        })?;
    if record.source != declared_spec {
        return Err(OxoFlowError::Config {
            message: format!(
                "singularity SIF '{}' was pulled for a different declared spec: cached for '{}' \
                 but this workflow declares '{}' (two distinct URIs can derive the same file \
                 name) — remove the stale cache entry (SIF + .source.json), use distinct paths \
                 via [cluster.singularity_sifs], or use distinct/digest-pinned URIs",
                path.display(),
                record.source,
                declared_spec
            ),
        });
    }
    let actual_size = std::fs::metadata(path)
        .map_err(|e| OxoFlowError::Config {
            message: format!(
                "cannot stat cached singularity SIF '{}': {e}",
                path.display()
            ),
        })?
        .len();
    if actual_size != record.sif_size {
        return Err(OxoFlowError::Config {
            message: format!(
                "singularity SIF '{}' size mismatch against its source record: expected {} \
                 bytes, found {} bytes — remove the file and its .source.json sidecar to re-pull",
                path.display(),
                record.sif_size,
                actual_size
            ),
        });
    }
    let actual_sha256 = singularity_sif_sha256(path)?;
    if actual_sha256 != record.sif_sha256 {
        return Err(OxoFlowError::Config {
            message: format!(
                "singularity SIF '{}' SHA-256 mismatch against its source record: expected {}, \
                 found {} — remove the file and its .source.json sidecar to re-pull",
                path.display(),
                record.sif_sha256,
                actual_sha256
            ),
        });
    }
    Ok(())
}

/// Shared temp-file counter for SIF pulls and source-record writes.
static SIF_TMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Verify a cache-derived SIF once per submission for a given `(path, spec)`.
///
/// The memo skips the sidecar/size/SHA-256 check (and the pre-staged info log)
/// after the first verification, so a scatter expanded to N instances hashes
/// the SIF once.
fn verify_cached_singularity_sif_memo(
    path: &std::path::Path,
    declared_spec: &str,
    memo: &mut SingularitySifMemo,
) -> Result<()> {
    if memo.verified.get(path).map(String::as_str) == Some(declared_spec) {
        return Ok(());
    }
    verify_cached_singularity_sif(path, declared_spec)?;
    memo.mark_verified(path, declared_spec);
    Ok(())
}

/// Resolve one singularity spec to a local SIF path (issue #1600).
///
/// Returns `Ok(None)` for a local SIF path (no `://`). For a pull URI:
/// 1. an exact key match in `mapping` wins — mapped path must be non-empty,
///    absolute, and an existing file (`OxoFlowError::Config` otherwise);
/// 2. else derive the SIF name with [`singularity_sif_name`] under
///    `cache_dir` (made absolute via `absolute_host_path`); an existing file
///    is accepted as-is; otherwise `pull_uri = Some(mirrored_spec(spec))`.
///
/// Pull URIs are validated with `ensure_container_spec_safe`.
pub fn resolve_singularity_target(
    spec: &str,
    cache_dir: &std::path::Path,
    mapping: &std::collections::BTreeMap<String, String>,
) -> Result<Option<SingularitySifTarget>> {
    resolve_singularity_target_shared(spec, cache_dir, mapping, &mut SingularitySifMemo::default())
}

/// [`resolve_singularity_target`] with a submission-scoped memo (issue #1600
/// delta review): verification runs once per unique `(path, declared spec)`
/// and collisions are detected across every resolution sharing the memo.
pub(crate) fn resolve_singularity_target_shared(
    spec: &str,
    cache_dir: &std::path::Path,
    mapping: &std::collections::BTreeMap<String, String>,
    memo: &mut SingularitySifMemo,
) -> Result<Option<SingularitySifTarget>> {
    resolve_singularity_target_with(
        spec,
        cache_dir,
        mapping,
        std::env::var("OXO_REGISTRY_MIRRORS").ok().as_deref(),
        memo,
    )
}

fn resolve_singularity_target_with(
    spec: &str,
    cache_dir: &std::path::Path,
    mapping: &std::collections::BTreeMap<String, String>,
    mirrors_env: Option<&str>,
    memo: &mut SingularitySifMemo,
) -> Result<Option<SingularitySifTarget>> {
    if !spec.contains("://") {
        return Ok(None);
    }
    ensure_container_spec_safe(spec)?;
    if let Some(raw) = mapping.get(spec) {
        if raw.is_empty() {
            return Err(OxoFlowError::Config {
                message: format!(
                    "[cluster.singularity_sifs] entry for '{spec}' must be a non-empty absolute \
                     path to a pre-staged SIF"
                ),
            });
        }
        let mapped = std::path::Path::new(raw);
        if !mapped.is_absolute() {
            return Err(OxoFlowError::Config {
                message: format!(
                    "[cluster.singularity_sifs] entry for '{spec}' must be an absolute path, \
                     got '{raw}' — compute nodes resolve the SIF from their own filesystem"
                ),
            });
        }
        if !mapped.is_file() {
            return Err(OxoFlowError::Config {
                message: format!(
                    "[cluster.singularity_sifs] entry for '{spec}' points to '{raw}', which \
                     does not exist as a file on the submit host — pre-stage the SIF on a \
                     filesystem shared with compute nodes or fix the mapping"
                ),
            });
        }
        let path = mapped.to_path_buf();
        memo.record_resolution(&path, spec)?;
        return Ok(Some(SingularitySifTarget {
            path,
            pull_uri: None,
            from_mapping: true,
            source_spec: spec.to_string(),
        }));
    }
    let name = singularity_sif_name(spec).ok_or_else(|| OxoFlowError::Config {
        message: format!("cannot derive a local SIF file name from singularity spec '{spec}'"),
    })?;
    let abs_cache = std::path::PathBuf::from(absolute_host_path(cache_dir));
    let path = abs_cache.join(&name);
    memo.record_resolution(&path, spec)?;
    if path.is_file() {
        verify_cached_singularity_sif_memo(&path, spec, memo)?;
        return Ok(Some(SingularitySifTarget {
            path,
            pull_uri: None,
            from_mapping: false,
            source_spec: spec.to_string(),
        }));
    }
    Ok(Some(SingularitySifTarget {
        path,
        pull_uri: Some(mirrored_spec_with(spec, mirrors_env)),
        from_mapping: false,
        source_spec: spec.to_string(),
    }))
}

/// Pull a resolved SIF on the submit host with `<binary> pull <tmp> <pull_uri>`,
/// publishing atomically at `target.path` (temp name in the same directory,
/// rename on success, cleanup on failure). `Ok(false)` when `pull_uri` is
/// `None` or `dry_run`; `Ok(true)` when a pull ran. Error messages must be
/// actionable: missing binary, non-zero exit with captured stderr tail, and a
/// hint to pre-stage the SIF or add a `[cluster.singularity_sifs]` mapping.
pub fn pull_singularity_sif(
    binary: &str,
    target: &SingularitySifTarget,
    dry_run: bool,
) -> Result<bool> {
    let Some(uri) = target.pull_uri.as_deref() else {
        return Ok(false);
    };
    if dry_run {
        return Ok(false);
    }
    let Some(parent) = target.path.parent() else {
        return Err(OxoFlowError::Config {
            message: format!(
                "cannot pull singularity image '{uri}': resolved SIF path '{}' has no parent \
                 directory",
                target.path.display()
            ),
        });
    };
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent).map_err(|e| OxoFlowError::Config {
            message: format!(
                "cannot create SIF cache directory '{}' for '{uri}': {e}",
                parent.display()
            ),
        })?;
    }
    let file_name = target
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("image.sif");
    let counter = SIF_TMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // Apptainer decides the output format from the destination suffix, so
    // the temp name must end in `.sif` or `pull` writes a sandbox directory.
    let tmp = target.path.with_file_name(format!(
        ".{file_name}.{}.{counter}.tmp.sif",
        std::process::id()
    ));
    let output = match std::process::Command::new(binary)
        .arg("pull")
        .arg("--force")
        .arg(&tmp)
        .arg(uri)
        .output()
    {
        Ok(output) => output,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(OxoFlowError::Config {
                message: format!(
                    "cannot pull singularity image '{uri}' to '{}': failed to run '{binary} \
                     pull': {e} — install apptainer/singularity on the submit host, pre-stage \
                     the SIF at that path, or add a [cluster.singularity_sifs] mapping",
                    target.path.display()
                ),
            });
        }
    };
    if !output.status.success() {
        let _ = std::fs::remove_file(&tmp);
        let tail = output_tail(&output.stderr);
        let status = output.status.code().map_or_else(
            || "terminated by signal".to_string(),
            |c| format!("exit {c}"),
        );
        return Err(OxoFlowError::Config {
            message: format!(
                "singularity pull failed for '{uri}' to '{}' ({status}): {tail} — pre-stage the \
                 SIF at that path, add a [cluster.singularity_sifs] mapping, or check registry \
                 access / OXO_REGISTRY_MIRRORS",
                target.path.display()
            ),
        });
    }
    let sif_size = match std::fs::metadata(&tmp) {
        Ok(meta) => meta.len(),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(OxoFlowError::Config {
                message: format!(
                    "pulled singularity image '{uri}' but cannot stat temporary SIF '{}': {e}",
                    tmp.display()
                ),
            });
        }
    };
    let sif_sha256 = match singularity_sif_sha256(&tmp) {
        Ok(hash) => hash,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    };
    let record = SingularitySourceRecord {
        source: target.source_spec.clone(),
        sif_size,
        sif_sha256: sif_sha256.clone(),
    };
    // Publish the source record BEFORE renaming the SIF into place: a reader
    // only treats a SIF as present when `target.path.is_file()`, so a dangling
    // sidecar from a crash between the two renames is ignored and the next
    // pull overwrites it. On failure only the temp SIF is removed — never
    // `target.path`, which may belong to another process (delta review).
    if let Err(e) = write_singularity_source_record(&target.path, &record) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, &target.path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(OxoFlowError::Config {
            message: format!(
                "pulled singularity image '{uri}' but could not publish it at '{}': {e}",
                target.path.display()
            ),
        });
    }
    tracing::info!(
        path = %target.path.display(),
        source = %target.source_spec,
        sha256 = %sif_sha256,
        "pulled singularity image to a local SIF on the submit host"
    );
    Ok(true)
}

/// Last non-empty lines of captured stderr, bounded so a failed pull's
/// diagnostic stays readable in a terminal.
fn output_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty())
        .collect();
    let skip = lines.len().saturating_sub(8);
    let tail = lines
        .iter()
        .skip(skip)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    if tail.is_empty() {
        "(no stderr output)".to_string()
    } else if tail.chars().count() > 600 {
        let drop = tail.chars().count() - 600;
        format!("…{}", tail.chars().skip(drop).collect::<String>())
    } else {
        tail
    }
}

/// Rewrite a rendered singularity wrapper command so it execs `resolved_sif`
/// instead of `declared_spec`'s (mirrored) URI (issue #1600). `shell_cmd` must
/// contain the exact wrapper fragment `'<escaped-mirrored-spec>' sh -c '`
/// emitted by `SingularityBackend::wrap_command`; returns a Config error when
/// the fragment is missing (fail closed, never silently leave the URI).
/// Only the first occurrence is replaced.
pub fn rewrite_singularity_wrapper_spec(
    shell_cmd: &str,
    declared_spec: &str,
    resolved_sif: &std::path::Path,
) -> Result<String> {
    rewrite_singularity_wrapper_spec_with(
        shell_cmd,
        declared_spec,
        resolved_sif,
        std::env::var("OXO_REGISTRY_MIRRORS").ok().as_deref(),
    )
}

fn rewrite_singularity_wrapper_spec_with(
    shell_cmd: &str,
    declared_spec: &str,
    resolved_sif: &std::path::Path,
    mirrors_env: Option<&str>,
) -> Result<String> {
    let expected = format!(
        "'{}' sh -c '",
        escape_for_sh_single_quote(&mirrored_spec_with(declared_spec, mirrors_env))
    );
    let replacement = format!(
        "'{}' sh -c '",
        escape_for_sh_single_quote(&resolved_sif.display().to_string())
    );
    if !shell_cmd.contains(&expected) {
        return Err(OxoFlowError::Config {
            message: format!(
                "cannot rewrite singularity wrapper for spec '{declared_spec}': expected \
                 {expected} in the rendered command; refusing to leave the registry URI in the \
                 cluster job script"
            ),
        });
    }
    Ok(shell_cmd.replacen(&expected, &replacement, 1))
}

/// Python venv environment backend.
#[derive(Debug, Default)]
pub struct VenvBackend;

impl EnvironmentBackend for VenvBackend {
    fn name(&self) -> &str {
        "venv"
    }

    fn is_available(&self) -> bool {
        // The venv setup path needs `python3 -m venv` AND pip install, so
        // probe the modules behind them — stock Debian/Ubuntu ships python3
        // without python3-venv/ensurepip (issue #315 review): advertising
        // "venv available" while every setup fails is a lie.
        std::process::Command::new("python3")
            .args(["-c", "import ensurepip, venv"])
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn wrap_command(
        &self,
        command: &str,
        spec: &str,
        _resources: Option<&crate::rule::Resources>,
        _workdir: &std::path::Path,
    ) -> Result<String> {
        let quoted = escape_for_sh_single_quote(spec);
        Ok(format!("source '{quoted}'/bin/activate && {command}"))
    }

    fn setup_command(&self, spec: &str) -> Result<String> {
        // POSIX `.` (not `source` — a bashism): setup commands run under
        // `sh` (process.rs), where dash has no `source` builtin.
        // #534: the spec is a client-controlled path — quote it (a space
        // used to split into two command targets).
        let quoted = escape_for_sh_single_quote(spec);
        Ok(format!(
            "python3 -m venv '{quoted}' && . '{quoted}'/bin/activate && pip install -r requirements.txt"
        ))
    }

    fn teardown_command(&self, spec: &str) -> Result<Option<String>> {
        // Guard against dangerous paths — only allow relative, simple venv dirs.
        if spec.is_empty() || spec.contains("..") || spec.starts_with('/') {
            return Err(OxoFlowError::Environment {
                kind: "venv".to_string(),
                message: format!("refusing to remove unsafe path: {spec}"),
            });
        }
        // #534: `rm -rf {spec}` with a space in the spec deleted two
        // unrelated paths; single-quote it.
        let quoted = escape_for_sh_single_quote(spec);
        Ok(Some(format!("rm -rf '{quoted}'")))
    }

    fn verify_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn cache_key(&self, spec: &str) -> String {
        self.cache_key_with_reqs(spec, None)
    }
}

impl VenvBackend {
    /// Cache key folding in the requirements-file content hash (#532).
    ///
    /// `requirements` is the RESOLVED requirements path. `None` means the
    /// caller did not resolve the spec against a workflow base, so the file
    /// identity is unknown and the key degrades to the plain venv path
    /// (same policy as an unreadable file).
    pub fn cache_key_with_reqs(&self, spec: &str, requirements: Option<&str>) -> String {
        // Editing requirements.txt must invalidate the cached env: the venv
        // backend has no verify command, so a stale cache hit silently
        // serves every subsequent rule (#532).
        let tag = requirements.map(spec_content_tag).unwrap_or_default();
        format!("venv:{spec}{tag}")
    }

    /// Setup command with configurable requirements file.
    ///
    /// `requirements` is the RESOLVED pip requirements path (see
    /// [`EnvironmentSpec::resolve_relative_paths`]). A missing file skips
    /// the `pip install` leg with a warning naming the expected path
    /// (#1040): declaring `venv` on an existing environment must not fail
    /// the rule inside pip with "Could not open requirements file".
    /// `None` — an unresolved default — keeps the legacy literal
    /// `requirements.txt` command, whose resolution is the shell's cwd.
    pub fn setup_command_with_reqs(
        &self,
        spec: &str,
        requirements: Option<&str>,
    ) -> Result<String> {
        // POSIX `.` (not `source` — a bashism): setup commands run under sh.
        // #534: quote the client-controlled spec like setup_command does.
        let quoted = escape_for_sh_single_quote(spec);
        let Some(reqs) = requirements else {
            return Ok(format!(
                "python3 -m venv '{quoted}' && . '{quoted}'/bin/activate && pip install -r requirements.txt"
            ));
        };
        if !std::path::Path::new(reqs).is_file() {
            tracing::warn!(
                venv = spec,
                requirements = reqs,
                "venv requirements file not found — creating/reusing the venv without \
                 `pip install`; add the file or declare `environment.venv_requirements`"
            );
            return Ok(format!(
                "python3 -m venv '{quoted}' && . '{quoted}'/bin/activate"
            ));
        }
        // The requirements path is client-controlled too — same escape-only
        // treatment as the spec (backend boundary; E016/shell_risk already
        // rejects quotes at workflow level, and the escaper is a no-op for
        // every legal quote-free path).
        let escaped_reqs = escape_for_sh_single_quote(reqs);
        Ok(format!(
            "python3 -m venv '{quoted}' && . '{quoted}'/bin/activate && pip install -r {escaped_reqs}"
        ))
    }
}

/// Pixi environment backend.
#[derive(Debug, Default)]
pub struct PixiBackend;

impl PixiBackend {
    /// Wrap `command` for execution inside the pixi environment described by
    /// `spec` (the manifest FILE — see the contract notes in
    /// [`EnvironmentBackend::wrap_command`]).
    ///
    /// `as_is` selects `pixi run --as-is`: solve nothing and, critically,
    /// skip re-validating the lockfile against the upstream channels.
    /// Issue #1011: after the stale-lock fallback the committed lock is
    /// restored byte-identical, so the default wrap would refetch the
    /// vanished pinned build and fail the rule; `--as-is` runs against the
    /// installed (re-solved) environment. Only the degraded-fallback path
    /// may set it (see [`EnvironmentResolver::pixi_mark_degraded`]).
    fn wrap_shell(&self, command: &str, spec: &str, as_is: bool) -> Result<String> {
        let escaped_cmd = escape_for_sh_single_quote(command);
        // Backend boundary: the manifest path is client-controlled. E016
        // already rejects quotes at workflow level; escaping keeps a quoted
        // spec from opening a shell-quoting context even when validation is
        // skipped upstream (docker/conda pattern — escape-only, so every
        // quote-free spec renders byte-identical).
        let escaped_spec = escape_for_sh_single_quote(spec);
        let mode = if as_is {
            "pixi run --as-is"
        } else {
            "pixi run"
        };
        Ok(format!(
            "{mode} --manifest-path {escaped_spec} bash -c '{escaped_cmd}'"
        ))
    }
}

impl EnvironmentBackend for PixiBackend {
    fn name(&self) -> &str {
        "pixi"
    }

    fn is_available(&self) -> bool {
        std::process::Command::new("pixi")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn wrap_command(
        &self,
        command: &str,
        spec: &str,
        _resources: Option<&crate::rule::Resources>,
        _workdir: &std::path::Path,
    ) -> Result<String> {
        // The workflow contract names the manifest FILE (`pixi =
        // "envs/pixi.toml"`) — `-e` selects an environment NAME inside a
        // pixi.toml already discovered from the CWD, which fails when the
        // manifest lives anywhere else (live-caught on tx-ubuntu).
        //
        // The whole command must travel INSIDE `pixi run`: the executor
        // prepends a `mkdir -p out` line, so a bare prefix wrap ran only
        // the mkdir inside the env and left the rule's own shell on the
        // host PATH. `pixi run` is a child-process env (like docker), not
        // a PATH-mutating one (like modules/venv), so shell operators and
        // continuation lines escape a prefix wrap (issue #354, live-caught
        // on the workq cluster).
        self.wrap_shell(command, spec, false)
    }

    fn setup_command(&self, spec: &str) -> Result<String> {
        // Backend boundary: escape the client-controlled manifest path
        // (see wrap_shell — escape-only, quote-free specs render
        // byte-identical).
        let escaped_spec = escape_for_sh_single_quote(spec);
        Ok(format!("pixi install --manifest-path {escaped_spec}"))
    }

    fn teardown_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn verify_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn cache_key(&self, spec: &str) -> String {
        // #532: same content-hash discipline as venv — the pixi manifest
        // must invalidate the cache when edited. The sibling `pixi.lock`
        // rides in the key too: pixi resolves exact versions from the
        // lockfile (`pixi install` materializes what the lock says), so an
        // in-place lock edit — e.g. a reproducibility pin committed to the
        // repo — is an environment change just like a manifest edit.
        let lock_tag = spec_content_tag(
            &std::path::Path::new(spec)
                .parent()
                .unwrap_or(std::path::Path::new("."))
                .join("pixi.lock")
                .to_string_lossy(),
        );
        format!("pixi:{spec}{}{lock_tag}", spec_content_tag(spec))
    }
}

/// System (no-op) environment backend for rules without environment specs.
#[derive(Debug, Default)]
pub struct SystemBackend;

impl EnvironmentBackend for SystemBackend {
    fn name(&self) -> &str {
        "system"
    }

    fn is_available(&self) -> bool {
        true
    }

    fn wrap_command(
        &self,
        command: &str,
        _spec: &str,
        _resources: Option<&crate::rule::Resources>,
        _workdir: &std::path::Path,
    ) -> Result<String> {
        Ok(command.to_string())
    }

    fn setup_command(&self, _spec: &str) -> Result<String> {
        // No setup needed for the system backend.
        Ok("true".to_string())
    }

    fn teardown_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn verify_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn cache_key(&self, _spec: &str) -> String {
        "system".to_string()
    }
}

/// HPC Modules environment backend.
#[derive(Debug, Default)]
pub struct ModulesBackend;

/// Split and validate a module spec into module names. Commas and whitespace
/// are separators; each name may contain only `[A-Za-z0-9._/-]`
/// (issue #534). Invalid characters are rejected before any shell renders
/// them (issue #1656).
fn parse_module_tokens(spec: &str) -> Result<Vec<String>> {
    let modules = spec.replace(',', " ");
    if let Some(c) = modules
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ' ')))
    {
        return Err(OxoFlowError::Environment {
            kind: "modules".to_string(),
            message: format!(
                "module spec contains invalid character {c:?}: {spec:?} — module names may only contain [A-Za-z0-9._/-] separated by commas or spaces"
            ),
        });
    }
    let tokens: Vec<String> = modules.split_whitespace().map(str::to_string).collect();
    if let Some(token) = tokens.iter().find(|token| token.starts_with('-')) {
        return Err(OxoFlowError::Environment {
            kind: "modules".to_string(),
            message: format!(
                "module spec contains invalid module name {token:?} (option-like): {spec:?} — module names may not start with '-'"
            ),
        });
    }
    Ok(tokens)
}

/// Deduplicate module tokens preserving declared order (deterministic probe
/// script and error output even when a list repeats a name).
fn unique_module_tokens(tokens: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for token in tokens {
        if seen.insert(token.as_str()) {
            unique.push(token.clone());
        }
    }
    unique
}

fn render_module_names(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|token| format!("'{token}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

impl ModulesBackend {
    /// Render the rule-shell module wrapper with an explicit init-script
    /// selection. Used by [`EnvironmentResolver`] so tests can isolate init
    /// scripts via `OXO_FLOW_MODULE_INIT_PATHS` and the wrapper sources the
    /// same block the probes source.
    fn wrap_command_with_init(
        &self,
        command: &str,
        spec: &str,
        _resources: Option<&crate::rule::Resources>,
        _workdir: &std::path::Path,
        init: &ModuleInitSpec,
    ) -> Result<String> {
        // #534: `module load {modules}` had no validation anywhere —
        // shell-active characters in the spec (from a workflow's
        // environment.modules) reached the generated script verbatim.
        // Module names legitimately contain [A-Za-z0-9._/-] and
        // comma/whitespace separators; anything else is rejected.
        let modules = parse_module_tokens(spec)?.join(" ");
        Ok(format!(
            "{}{}module load {modules} && {command}",
            render_module_init_script(init),
            module_command_prologue(false)
        ))
    }
}

impl EnvironmentBackend for ModulesBackend {
    fn name(&self) -> &str {
        "modules"
    }

    fn is_available(&self) -> bool {
        // Issue #1656: a mere successful spawn is not proof of a working
        // module system — a broken wrapper that exits nonzero, prints
        // nothing, or prints error-like output must not be advertised.
        let context = ModuleProbeContext::from_process_env(&HashMap::new());
        let timeout = module_probe_timeout_from_ambient(&|name| std::env::var_os(name));
        ModuleProbeCache::default()
            .check_availability(&context, timeout)
            .is_ok()
    }

    fn wrap_command(
        &self,
        command: &str,
        spec: &str,
        resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
    ) -> Result<String> {
        let init = ModuleInitSpec::from_ambient(&|name| std::env::var_os(name));
        self.wrap_command_with_init(command, spec, resources, workdir, &init)
    }

    fn setup_command(&self, _spec: &str) -> Result<String> {
        Ok("true".to_string())
    }

    fn teardown_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn verify_command(&self, _spec: &str) -> Result<Option<String>> {
        Ok(None)
    }

    fn cache_key(&self, spec: &str) -> String {
        format!("modules:{spec}")
    }
}

/// Tracks which environments have already been set up so duplicate
/// setup work can be avoided across rules sharing the same environment.
#[derive(Debug, Default)]
pub struct EnvironmentCache {
    /// BTreeSet: the cache file is persisted, and HashSet element order is
    /// process-random — the on-disk file must not shuffle across restarts
    /// (issue #471).
    ready: BTreeSet<String>,
    /// Path to the cache file for persistence (optional).
    cache_file: Option<std::path::PathBuf>,
}

impl EnvironmentCache {
    /// Create a new, empty cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a cache with file persistence.
    pub fn with_cache_dir(cache_dir: &std::path::Path) -> Self {
        Self::with_file(cache_dir.join("environment_cache.json"))
    }

    /// Create a cache with file persistence at an explicit path.
    /// `with_cache_dir` derives the standard ready-cache path from a
    /// directory; issue #1011 additionally points this at the
    /// degraded-pixi sidecar (`pixi_degraded.json`), whose entries carry
    /// different semantics from "ready" and must never ride the ready file
    /// (its loader would read them back as ready environments).
    fn with_file(cache_file: std::path::PathBuf) -> Self {
        let mut cache = Self {
            ready: BTreeSet::new(),
            cache_file: Some(cache_file),
        };

        // Try to load existing cache — a missing or unreadable file leaves
        // the set empty (degraded wrapping is then simply not applied this
        // process, same stance as the ready cache).
        if let Err(e) = cache.load() {
            tracing::debug!("could not load environment cache: {}", e);
        }

        cache
    }

    /// Returns `true` if the environment identified by `key` has been set up.
    pub fn is_ready(&self, key: &str) -> bool {
        self.ready.contains(key)
    }

    /// Mark the environment identified by `key` as ready.
    pub fn mark_ready(&mut self, key: &str) {
        self.ready.insert(key.to_string());
        // Persist to file if configured
        if let Err(e) = self.save() {
            tracing::warn!("could not save environment cache: {}", e);
        }
    }

    /// Remove the entry for `key` — the cached environment no longer exists
    /// on disk (migrated, deleted, or failed mid-setup). The next readiness
    /// check misses and the setup path rebuilds it.
    pub fn invalidate(&mut self, key: &str) {
        if self.ready.remove(key) {
            // Persist to file if configured
            if let Err(e) = self.save() {
                tracing::warn!("could not save environment cache: {}", e);
            }
        }
    }

    /// Load cache from file.
    fn load(&mut self) -> Result<()> {
        if let Some(ref path) = self.cache_file
            && path.exists()
        {
            let content = std::fs::read_to_string(path).map_err(|e| OxoFlowError::Config {
                message: format!("failed to read cache file: {}", e),
            })?;
            let entries: Vec<String> =
                serde_json::from_str(&content).map_err(|e| OxoFlowError::Config {
                    message: format!("failed to parse cache file: {}", e),
                })?;
            self.ready = entries.into_iter().collect();
            tracing::debug!(
                "loaded {} cached environments from {}",
                self.ready.len(),
                path.display()
            );
        }
        Ok(())
    }

    /// Save cache to file.
    fn save(&self) -> Result<()> {
        if let Some(ref path) = self.cache_file {
            // Ensure parent directory exists
            let parent = crate::parent_dir(path);
            if parent != std::path::Path::new(".") {
                std::fs::create_dir_all(parent).map_err(|e| OxoFlowError::Config {
                    message: format!("failed to create cache directory: {}", e),
                })?;
            }

            let entries: Vec<String> = self.ready.iter().cloned().collect();
            let content = serde_json::to_string(&entries).map_err(|e| OxoFlowError::Config {
                message: format!("failed to serialize cache: {}", e),
            })?;

            std::fs::write(path, content).map_err(|e| OxoFlowError::Config {
                message: format!("failed to write cache file: {}", e),
            })?;

            tracing::trace!(
                "saved {} cached environments to {}",
                self.ready.len(),
                path.display()
            );
        }
        Ok(())
    }
}

/// Resolves the appropriate environment backend for a rule's environment spec.
pub struct EnvironmentResolver {
    mamba: MambaBackend,
    conda: CondaBackend,
    docker: DockerBackend,
    singularity: SingularityBackend,
    venv: VenvBackend,
    pixi: PixiBackend,
    modules: ModulesBackend,
    system: SystemBackend,
    cache: Arc<Mutex<EnvironmentCache>>,
    /// Per-cache-key setup mutexes (see [`Self::setup_lock`]).
    setup_locks: std::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Per-cache-key record of environments this resolver issued a setup
    /// for, with whether the env pre-existed before the setup (true = the
    /// env was NOT created by this run). Teardown refuses to remove such
    /// envs — a failed verify must never destroy a pre-existing prefix env
    /// the user owns (issue #136). The resolver lives for one run, so this
    /// is exactly "created this run".
    setup_origins: std::sync::Mutex<HashMap<String, bool>>,
    /// Wall-clock start of every setup this resolver issued, keyed by cache
    /// key. [`Self::cache_mark_ready`] turns it into one bootstrap-duration
    /// log line: without it the environment's cost is silently billed to
    /// whichever rule happened to trigger the setup first (a cold conda
    /// bootstrap is minutes, all of it spent inside the first rule).
    setup_started: std::sync::Mutex<HashMap<String, std::time::Instant>>,
    /// Issue #1011: pixi environments (by cache key) whose setup completed
    /// through the stale-lock fallback — usable, but not reproducible, so
    /// rule commands wrap with `pixi run --as-is` and every run touching
    /// one re-flips the one-way `env_repro_degraded` checkpoint disclosure.
    /// Persists in its own sidecar file next to the ready cache (a degraded
    /// entry must never be read back as cache-ready). Backed by the same
    /// [`EnvironmentCache`] type — persistence is identical, only the entry
    /// semantics differ (see [`Self::pixi_mark_degraded`]).
    pixi_degraded: std::sync::Mutex<EnvironmentCache>,
    /// Operator-level backend preference (issue #1605): a host/cluster
    /// profile or `OXO_FLOW_ENV_PREFER` list that replaces a workflow's
    /// `environment.prefer` and restricts eligibility to the listed backends.
    /// `None` (the default) leaves selection entirely to the workflow.
    operator_prefer: Option<Vec<String>>,
    /// Per-resolver cache of backend availability probes (issue #1605):
    /// `select_backend` runs on every rule's wrap/cache-key/setup path and
    /// each probe spawns a `--version` subprocess. Probing once per backend
    /// per resolver keeps a 1,000-rule workflow from spawning thousands of
    /// processes.
    availability: std::sync::Mutex<HashMap<&'static str, bool>>,
    /// Per-resolver module probe cache + timeout (issue #1656 review): keyed
    /// by the full rule-shell-derived probe environment, init-script
    /// selection, and canonical module list so `env check`, run preflight,
    /// and bootstrap never re-spawn the module system per repeated rule.
    module_probe_cache: Arc<ModuleProbeCache>,
    module_probe_timeout: std::time::Duration,
    /// Isolated ambient environment for module probes (tests only;
    /// production reads the process environment). Core tests cannot mutate
    /// the process environment safely in edition 2024, and isolation keeps
    /// developer-host init scripts/`MODULEPATH` out of test outcomes.
    module_test_ambient: Option<BTreeMap<String, std::ffi::OsString>>,
}

impl Default for EnvironmentResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl EnvironmentResolver {
    /// Create a new environment resolver.
    pub fn new() -> Self {
        Self::with_cache_impl(EnvironmentCache::new(), EnvironmentCache::new())
    }

    /// Create a new environment resolver with persistent cache directory.
    pub fn with_cache_dir(cache_dir: &std::path::Path) -> Self {
        Self::with_cache_impl(
            EnvironmentCache::with_cache_dir(cache_dir),
            // Issue #1011 sidecar: degraded-pixi markers persist here, never
            // in the ready cache (whose loader treats every entry as ready —
            // the opposite of what a degraded entry means).
            EnvironmentCache::with_file(cache_dir.join("pixi_degraded.json")),
        )
    }

    /// One constructor body: the eight backends and four bookkeeping fields
    /// are identical for every resolver; only the two caches differ.
    fn with_cache_impl(cache: EnvironmentCache, degraded: EnvironmentCache) -> Self {
        Self {
            mamba: MambaBackend::new(),
            conda: CondaBackend,
            docker: DockerBackend,
            singularity: SingularityBackend::new(),
            venv: VenvBackend,
            pixi: PixiBackend,
            modules: ModulesBackend,
            system: SystemBackend,
            cache: Arc::new(Mutex::new(cache)),
            pixi_degraded: std::sync::Mutex::new(degraded),
            setup_locks: std::sync::Mutex::new(HashMap::new()),
            setup_origins: std::sync::Mutex::new(HashMap::new()),
            setup_started: std::sync::Mutex::new(HashMap::new()),
            operator_prefer: None,
            availability: std::sync::Mutex::new(HashMap::new()),
            module_probe_cache: Arc::new(ModuleProbeCache::default()),
            module_probe_timeout: DEFAULT_MODULE_PROBE_TIMEOUT,
            module_test_ambient: None,
        }
    }

    /// Apply an operator-level backend preference (issue #1605): a non-empty
    /// list replaces any workflow `environment.prefer` and restricts
    /// eligibility to the listed backends (`system` always stays eligible).
    /// `None` or an empty list leaves selection to the workflow.
    pub fn with_operator_prefer(mut self, prefer: Option<Vec<String>>) -> Self {
        self.operator_prefer = prefer.filter(|p| !p.is_empty());
        self
    }

    /// The operator-level preference currently applied to this resolver.
    pub fn operator_prefer(&self) -> Option<&[String]> {
        self.operator_prefer.as_deref()
    }

    /// Ambient value lookup for module probes: tests inject an isolated map,
    /// production reads the process environment.
    fn module_ambient_var(&self, name: &str) -> Option<std::ffi::OsString> {
        match &self.module_test_ambient {
            Some(ambient) => ambient.get(name).cloned(),
            None => std::env::var_os(name),
        }
    }

    fn module_probe_context(&self, envvars: &HashMap<String, String>) -> ModuleProbeContext {
        let ambient = |name: &str| self.module_ambient_var(name);
        ModuleProbeContext::new(envvars, &ambient)
    }

    fn module_init_spec(&self) -> ModuleInitSpec {
        let ambient = |name: &str| self.module_ambient_var(name);
        ModuleInitSpec::from_ambient(&ambient)
    }

    /// Timeout for module availability/load probes: the ambient
    /// `OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS` (positive whole seconds, capped at
    /// [`MAX_MODULE_PROBE_TIMEOUT_SECS`]) when set and valid, else the
    /// resolver default (30 s; tests may override with
    /// `with_module_probe_timeout`).
    fn module_probe_timeout(&self) -> std::time::Duration {
        if let Some(raw) = self.module_ambient_var("OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS")
            && let Some(secs) = parse_module_probe_timeout_secs(&raw.to_string_lossy())
        {
            return std::time::Duration::from_secs(secs);
        }
        self.module_probe_timeout
    }

    /// Whether `backend` is usable under `module_context` (modules) or the
    /// process-probed cache (other backends). `system` is always usable.
    fn backend_available_for(&self, backend: &str, module_context: &ModuleProbeContext) -> bool {
        if backend == "system" {
            return true;
        }
        if backend == "modules" {
            return self
                .module_probe_cache
                .check_availability(module_context, self.module_probe_timeout())
                .is_ok();
        }
        self.backend_available_non_modules(backend)
    }

    fn backend_available_non_modules(&self, backend: &str) -> bool {
        if backend == "system" {
            return true;
        }
        if let Ok(cache) = self.availability.lock()
            && let Some(&cached) = cache.get(backend)
        {
            return cached;
        }
        let available = match backend {
            "mamba" => self.mamba.is_available(),
            "conda" => self.conda.is_available(),
            "pixi" => self.pixi.is_available(),
            "docker" => self.docker.is_available(),
            "singularity" => self.singularity.is_available(),
            "venv" => self.venv.is_available(),
            _ => false,
        };
        if let Some(key) = crate::rule::EnvironmentSpec::BACKEND_NAMES
            .iter()
            .find(|b| **b == backend)
            && let Ok(mut cache) = self.availability.lock()
        {
            cache.insert(key, available);
        }
        available
    }

    /// The operator-facing reason a module command was rejected under
    /// `context` (not-found vs broken-wrapper diagnosis from the probe).
    fn modules_unavailable_reason_for(&self, context: &ModuleProbeContext) -> String {
        self.module_probe_cache
            .check_availability(context, self.module_probe_timeout())
            .err()
            .unwrap_or_else(|| MODULES_UNAVAILABLE_REASON.to_string())
    }

    /// The operator-facing reason a candidate backend was rejected.
    fn backend_unavailable_reason(&self, backend: &str) -> String {
        match backend {
            "mamba" => "neither mamba nor micromamba is installed or in PATH".to_string(),
            "conda" => "conda is not installed or not in PATH".to_string(),
            "pixi" => "pixi is not installed or not in PATH".to_string(),
            "docker" => {
                "docker is not installed or not in PATH, or its daemon is not reachable".to_string()
            }
            "singularity" => "singularity/apptainer is not installed or not in PATH".to_string(),
            "venv" => {
                "python3 venv support is missing (install python3-venv / ensurepip)".to_string()
            }
            "modules" => {
                let context = self.module_probe_context(&HashMap::new());
                self.modules_unavailable_reason_for(&context)
            }
            _ => format!("unknown environment backend {backend:?}"),
        }
    }

    /// Probe every declared module through the host module system (issue
    /// #1656), cached per rule-shell environment + module list. Returns the
    /// fail-closed diagnosis naming any unresolvable modules.
    fn probe_module_tokens_with_context(
        &self,
        tokens: &[String],
        context: &ModuleProbeContext,
    ) -> Result<()> {
        let unique = unique_module_tokens(tokens);
        if unique.is_empty() {
            return Ok(());
        }
        if let Err(reason) = self
            .module_probe_cache
            .check_availability(context, self.module_probe_timeout())
        {
            return Err(OxoFlowError::Environment {
                kind: "modules".to_string(),
                message: format!(
                    "{reason} — cannot verify module(s): {}",
                    render_module_names(&unique)
                ),
            });
        }
        self.module_probe_cache
            .check_modules(&unique, context, self.module_probe_timeout())
            .map_err(|message| OxoFlowError::Environment {
                kind: "modules".to_string(),
                message,
            })
    }

    fn probe_module_spec_with_env(
        &self,
        spec: &str,
        envvars: &HashMap<String, String>,
    ) -> Result<()> {
        let tokens = parse_module_tokens(spec)?;
        let context = self.module_probe_context(envvars);
        self.probe_module_tokens_with_context(&tokens, &context)
    }

    /// Candidate backends when a module probe is applicable: modules are
    /// declared, no spec conflict exists, and `modules` is eligible and not
    /// preempted by a leading `system` preference.
    fn module_probe_candidates(&self, env_spec: &EnvironmentSpec) -> Option<Vec<&'static str>> {
        if env_spec.modules.is_empty() || ensure_no_backend_conflict(env_spec).is_err() {
            return None;
        }
        let candidates = env_spec.candidate_backends(self.operator_prefer.as_deref());
        if !candidates.contains(&"modules") || candidates.first() == Some(&"system") {
            // Modules are not eligible/selected (e.g. `prefer = ["system"]`).
            return None;
        }
        Some(candidates)
    }

    /// Async bootstrap/preflight preparation (issue #1656 review F6): run
    /// module availability + sequential-load probes on Tokio's blocking pool
    /// (the probe itself is also timeout-bounded) and populate the resolver
    /// caches so the subsequent synchronous verify/setup calls do not spawn.
    pub async fn prepare_module_probe_async(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> Result<()> {
        let Some(candidates) = self.module_probe_candidates(env_spec) else {
            return Ok(());
        };
        let has_system_fallback = candidates.contains(&"system");
        let tokens = parse_module_tokens(&env_spec.modules.join(","))?;
        let unique = unique_module_tokens(&tokens);
        if unique.is_empty() {
            return Ok(());
        }
        let context = self.module_probe_context(envvars);
        let cache = Arc::clone(&self.module_probe_cache);
        let timeout = self.module_probe_timeout();
        let outcome = tokio::task::spawn_blocking(move || {
            if let Err(reason) = cache.check_availability(&context, timeout) {
                if has_system_fallback {
                    return Ok(());
                }
                return Err(format!(
                    "{reason} — cannot verify module(s): {}",
                    render_module_names(&unique)
                ));
            }
            cache.check_modules(&unique, &context, timeout)
        })
        .await
        .map_err(|error| OxoFlowError::Environment {
            kind: "modules".to_string(),
            message: format!("module verification task failed: {error}"),
        })?;
        outcome.map_err(|message| OxoFlowError::Environment {
            kind: "modules".to_string(),
            message,
        })
    }

    /// Async availability-only preparation (issue #1656 review): dry-run and
    /// listing previews only need the backend availability decision, so warm
    /// just that cache entry on Tokio's blocking pool instead of triggering
    /// full module-load probes.
    pub async fn prepare_module_availability_async(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> Result<()> {
        if self.module_probe_candidates(env_spec).is_none() {
            return Ok(());
        }
        let context = self.module_probe_context(envvars);
        let cache = Arc::clone(&self.module_probe_cache);
        let timeout = self.module_probe_timeout();
        let outcome =
            tokio::task::spawn_blocking(move || cache.check_availability(&context, timeout))
                .await
                .map_err(|error| OxoFlowError::Environment {
                    kind: "modules".to_string(),
                    message: format!("module availability probe task failed: {error}"),
                })?;
        outcome.map_err(|message| OxoFlowError::Environment {
            kind: "modules".to_string(),
            message,
        })
    }

    /// Test-only PATH override for module-system probes (see
    /// `module_test_ambient`); production always inherits the process PATH.
    /// Also isolates module init scripts (`OXO_FLOW_MODULE_INIT_PATHS=""`) so
    /// developer-host `/etc/profile.d/modules.sh` cannot affect tests.
    #[cfg(test)]
    pub(crate) fn with_module_probe_path(mut self, path: impl Into<std::ffi::OsString>) -> Self {
        let mut ambient = BTreeMap::new();
        ambient.insert("PATH".to_string(), path.into());
        ambient.insert("HOME".to_string(), std::env::temp_dir().into_os_string());
        ambient.insert("LANG".to_string(), std::ffi::OsString::from("C"));
        ambient.insert(
            "OXO_FLOW_MODULE_INIT_PATHS".to_string(),
            std::ffi::OsString::new(),
        );
        self.module_test_ambient = Some(ambient);
        self
    }

    /// Test-only isolated ambient environment map for module probes.
    #[cfg(test)]
    pub(crate) fn with_module_probe_ambient(
        mut self,
        ambient: BTreeMap<String, std::ffi::OsString>,
    ) -> Self {
        self.module_test_ambient = Some(ambient);
        self
    }

    /// Test-only probe timeout override.
    #[cfg(test)]
    pub(crate) fn with_module_probe_timeout(mut self, timeout: std::time::Duration) -> Self {
        self.module_probe_timeout = timeout;
        self
    }

    /// Test-only probe of pending bootstrap timers: `0` means no
    /// `environment ready` report can be pending.
    #[cfg(test)]
    pub(crate) fn pending_bootstrap_count(&self) -> usize {
        self.setup_started
            .lock()
            .expect("environment cache mutex poisoned")
            .len()
    }

    /// Which candidates are in contention for STATIC spec-file validation
    /// (issue #1649): the first host-usable candidate is the only one that
    /// can be selected, so later fallbacks are ignored; when no candidate is
    /// usable, every candidate stays in contention so an actionable static
    /// defect still wins over a bare "backend missing" (preserving the
    /// single-backend host-independent diagnosis).
    fn static_contention_with_context(
        &self,
        candidates: &[&'static str],
        context: &ModuleProbeContext,
    ) -> (Option<&'static str>, Vec<&'static str>) {
        if let Some(selected) = candidates
            .iter()
            .copied()
            .find(|candidate| self.backend_available_for(candidate, context))
        {
            (Some(selected), vec![selected])
        } else {
            (None, candidates.to_vec())
        }
    }

    fn static_contention(
        &self,
        candidates: &[&'static str],
    ) -> (Option<&'static str>, Vec<&'static str>) {
        let context = self.module_probe_context(&HashMap::new());
        self.static_contention_with_context(candidates, &context)
    }

    /// The backend this host attributes `env_spec` to: the first usable
    /// candidate under [`Self::select_backend`], or — when every candidate
    /// is unusable — the offline attribution (issue #1605). Callers use this
    /// for labelling and command shaping; the fail-closed gate is
    /// [`Self::select_backend`].
    #[must_use]
    pub fn selected_backend_or_offline(&self, env_spec: &EnvironmentSpec) -> &'static str {
        self.selected_backend_or_offline_with_env(env_spec, &HashMap::new())
    }

    /// [`Self::selected_backend_or_offline`] under the rule shell's declared
    /// `envvars` (issue #1656). Single-candidate specs can never fall back,
    /// so no availability probe runs for them.
    #[must_use]
    pub fn selected_backend_or_offline_with_env(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> &'static str {
        if env_spec.is_empty() {
            return "system";
        }
        if ensure_no_backend_conflict(env_spec).is_ok() {
            let candidates = env_spec.candidate_backends(self.operator_prefer.as_deref());
            if candidates.len() == 1 {
                return candidates[0];
            }
        }
        self.select_backend_with_env(env_spec, envvars)
            .unwrap_or_else(|_| env_spec.selected_backend_offline(self.operator_prefer.as_deref()))
    }

    /// Select the backend this host will run for `env_spec` (issue #1605).
    ///
    /// Walks `env_spec.candidate_backends(operator_prefer)` in priority order
    /// and returns the first candidate usable on this host. A single-backend
    /// spec never falls back; only an author `prefer` list or an operator
    /// override that names several backends allows trying the next one. Fails
    /// closed when no candidate is usable, listing every candidate tried and
    /// why it was rejected.
    /// Candidate backends under the configured author/operator preference;
    /// fails closed when none is eligible (issue #1605).
    fn candidates_or_error(&self, env_spec: &EnvironmentSpec) -> Result<Vec<&'static str>> {
        let candidates = env_spec.candidate_backends(self.operator_prefer.as_deref());
        if candidates.is_empty() {
            let declared = env_spec.declared_backends();
            let declared_list = if declared.is_empty() {
                "none (system)".to_string()
            } else {
                declared.join(", ")
            };
            let message = match self.operator_prefer.as_deref() {
                Some(over) => format!(
                    "operator backend preference [{}] excludes every backend this rule declares \
                     ({declared_list}) — no backend was selected",
                    over.join(", ")
                ),
                None => format!(
                    "`prefer = [{}]` names no backend this rule declares ({declared_list}) — no \
                     backend was selected",
                    env_spec.prefer.join(", ")
                ),
            };
            return Err(OxoFlowError::Environment {
                kind: env_spec
                    .selected_backend_offline(self.operator_prefer.as_deref())
                    .to_string(),
                message,
            });
        }
        Ok(candidates)
    }

    pub fn select_backend(&self, env_spec: &EnvironmentSpec) -> Result<&'static str> {
        self.select_backend_with_env(env_spec, &HashMap::new())
    }

    /// [`Self::select_backend`] evaluated under the rule shell's declared
    /// `envvars` (issue #1656): module availability is probed under the same
    /// environment the rule will execute with.
    pub fn select_backend_with_env(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> Result<&'static str> {
        if env_spec.is_empty() {
            return Ok("system");
        }
        ensure_no_backend_conflict(env_spec)?;
        let candidates = self.candidates_or_error(env_spec)?;
        let context = self.module_probe_context(envvars);
        let mut rejected: Vec<String> = Vec::new();
        for candidate in &candidates {
            if self.backend_available_for(candidate, &context) {
                return Ok(candidate);
            }
            let reason = if *candidate == "modules" {
                self.modules_unavailable_reason_for(&context)
            } else {
                self.backend_unavailable_reason(candidate)
            };
            rejected.push(format!("{candidate}: {reason}"));
        }
        Err(OxoFlowError::Environment {
            kind: candidates[0].to_string(),
            message: format!(
                "no usable environment backend among [{}]: {}",
                candidates.join(", "),
                rejected.join("; ")
            ),
        })
    }

    /// Resolve the backend for command shaping and static labels under the
    /// configured priority (issue #1605): configuration errors (ambiguous
    /// spec, modules conflict, invalid/empty-selection `prefer`, operator
    /// preference excluding every declared backend) fail closed, while a host
    /// with none of the candidates installed falls back to the first eligible
    /// candidate — cluster job scripts execute on compute nodes whose
    /// capability may differ from the submit host, and local `run` preflight
    /// is the host-capability fail-closed gate.
    pub fn configured_backend_or_offline(
        &self,
        env_spec: &EnvironmentSpec,
    ) -> Result<&'static str> {
        self.configured_backend_or_offline_with_env(env_spec, &HashMap::new())
    }

    /// [`Self::configured_backend_or_offline`] under rule `envvars`.
    pub fn configured_backend_or_offline_with_env(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> Result<&'static str> {
        if env_spec.is_empty() {
            return Ok("system");
        }
        ensure_no_backend_conflict(env_spec)?;
        let candidates = self.candidates_or_error(env_spec)?;
        if candidates.len() == 1 {
            return Ok(candidates[0]);
        }
        let context = self.module_probe_context(envvars);
        for candidate in &candidates {
            if self.backend_available_for(candidate, &context) {
                return Ok(candidate);
            }
        }
        Ok(candidates[0])
    }

    /// Fail closed when any rule or reference environment spec is
    /// configuration-invalid under the current operator preference (E026
    /// multi-backend ambiguity, modules conflict, invalid/empty-selection
    /// `prefer`, operator preference excluding every declared backend).
    /// Host availability is ignored (command-shaping fallback semantics), so
    /// offline lock generation/check works on hosts without the backend but
    /// never on a spec the resolver could not legally select.
    pub fn validate_configuration(&self, config: &crate::config::WorkflowConfig) -> Result<()> {
        for rule in &config.rules {
            if let Some(env) = config.resolve_environment(rule) {
                self.configured_backend_or_offline_with_env(&env, &rule.envvars)?;
            }
        }
        for reference in &config.references {
            if let Some(env) = reference.environment.as_ref() {
                self.configured_backend_or_offline(env)?;
            }
        }
        Ok(())
    }

    /// The singularity binary this resolver would invoke (`apptainer` when
    /// available, else `singularity`), exposed for submit-host SIF resolution
    /// (issue #1600).
    pub(crate) fn singularity_binary(&self) -> &str {
        &self.singularity.binary
    }

    /// Return a reference to the environment cache (async).
    pub async fn cache_is_ready(&self, key: &str) -> bool {
        let cache = self.cache.lock().await;
        cache.is_ready(key)
    }

    /// Mark an environment as ready in the cache (async).
    pub async fn cache_mark_ready(&self, key: &str) {
        // One report per bootstrap: the timer only exists when this resolver
        // issued a setup, so the "already present and verified" path stays
        // silent and rules sharing the env log it exactly once.
        let bootstrap = {
            let mut started = self
                .setup_started
                .lock()
                .expect("environment cache mutex poisoned");
            started.remove(key)
        };
        {
            let mut cache = self.cache.lock().await;
            cache.mark_ready(key);
        }
        if let Some(started_at) = bootstrap {
            tracing::info!(
                env = %key,
                elapsed_secs = started_at.elapsed().as_secs_f32(),
                "environment ready — bootstrap (setup + verification) complete; \
                 this time was billed to the first rule that needed the environment"
            );
        }
    }

    /// Invalidate a cache entry (the cached environment vanished on disk).
    pub async fn cache_invalidate(&self, key: &str) {
        let mut cache = self.cache.lock().await;
        cache.invalidate(key);
    }

    /// Mark a pixi environment (by cache key) as degraded after a successful
    /// stale-lock fallback (issue #1011): usable, but not reproducible.
    /// Persists to the sidecar so later processes keep wrapping rule
    /// commands with `pixi run --as-is`; the entry expires once the parked
    /// `pixi.lock.new` is adopted as `pixi.lock`, because the cache key
    /// folds the lock content and the stale key stops matching.
    pub(crate) fn pixi_mark_degraded(&self, key: &str) {
        let mut degraded = self
            .pixi_degraded
            .lock()
            .expect("environment cache mutex poisoned");
        degraded.mark_ready(key);
    }

    /// Whether the environment identified by `key` is a degraded pixi
    /// environment (issue #1011) — its setup completed through the
    /// stale-lock fallback, so rule commands must wrap with
    /// `pixi run --as-is`: re-validating the restored committed lock would
    /// fail on the vanished upstream build.
    pub(crate) fn pixi_degraded_contains(&self, key: &str) -> bool {
        self.pixi_degraded
            .lock()
            .expect("environment cache mutex poisoned")
            .is_ready(key)
    }

    /// Wrap a command using the appropriate environment backend.
    pub fn wrap_command(
        &self,
        command: &str,
        env_spec: &EnvironmentSpec,
        resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
    ) -> Result<String> {
        self.wrap_command_with_external_mounts(command, env_spec, resources, workdir, None)
    }

    /// [`Self::wrap_command`] with the container backend's automatic bind
    /// mounts supplied explicitly (issue #1177).
    ///
    /// The caller computes them from the command BEFORE sensitive-value
    /// routing replaces a `sensitive = true` value with an
    /// `OXO_FLOW_SENSITIVE_<n>` reference — the routed text no longer carries
    /// a path-valued secret, so rescanning it inside the docker wrapper
    /// dropped the mount and the rule failed with a missing file inside the
    /// container. Non-container backends ignore the list.
    pub(crate) fn wrap_command_with_external_mounts(
        &self,
        command: &str,
        env_spec: &EnvironmentSpec,
        resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
        external_mounts: Option<&[ExternalBindMount]>,
    ) -> Result<String> {
        self.wrap_command_with_external_mounts_env(
            command,
            env_spec,
            &HashMap::new(),
            resources,
            workdir,
            external_mounts,
        )
    }

    /// [`Self::wrap_command`] under the rule shell's declared `envvars`
    /// (issue #1656 review): backend selection (author/operator `prefer`
    /// fallback + host capability) must see the same rule environment as
    /// preflight/verification, or a `modules`/`system` fallback can verify
    /// modules and then wrap the rule as `system` (or vice versa).
    pub fn wrap_command_with_env(
        &self,
        command: &str,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
        resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
    ) -> Result<String> {
        self.wrap_command_with_external_mounts_env(
            command, env_spec, envvars, resources, workdir, None,
        )
    }

    /// [`Self::wrap_command_with_external_mounts`] under rule `envvars`.
    pub(crate) fn wrap_command_with_external_mounts_env(
        &self,
        command: &str,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
        resources: Option<&crate::rule::Resources>,
        workdir: &std::path::Path,
        external_mounts: Option<&[ExternalBindMount]>,
    ) -> Result<String> {
        let backend = self.configured_backend_or_offline_with_env(env_spec, envvars)?;
        match backend {
            "mamba" => {
                if let Some(ref mamba) = env_spec.mamba {
                    return self.mamba.wrap_command_with_opts(
                        command,
                        mamba,
                        env_spec.mamba_prefix.as_deref(),
                    );
                }
            }
            "conda" => {
                if let Some(ref conda) = env_spec.conda {
                    return self.conda.wrap_command_with_opts(
                        command,
                        conda,
                        env_spec.conda_prefix.as_deref(),
                    );
                }
            }
            "pixi" => {
                if let Some(ref pixi) = env_spec.pixi {
                    // Issue #1011: a degraded environment (stale-lock fallback)
                    // wraps with `--as-is` — the committed lock was restored
                    // byte-identical and re-validating it would fail on the
                    // vanished upstream build.
                    if self.pixi_degraded_contains(&self.pixi.cache_key(pixi)) {
                        return self.pixi.wrap_shell(command, pixi, true);
                    }
                    return self.pixi.wrap_command(command, pixi, resources, workdir);
                }
            }
            "docker" => {
                if let Some(ref docker) = env_spec.docker {
                    return self.docker.wrap_command_with_gpus_and_mounts(
                        command,
                        docker,
                        resources,
                        workdir,
                        env_spec.gpus.as_deref(),
                        external_mounts,
                    );
                }
            }
            "singularity" => {
                if let Some(ref singularity) = env_spec.singularity {
                    return self
                        .singularity
                        .wrap_command(command, singularity, resources, workdir);
                }
            }
            "venv" => {
                if let Some(ref venv) = env_spec.venv {
                    return self.venv.wrap_command(command, venv, resources, workdir);
                }
            }
            "modules" if !env_spec.modules.is_empty() => {
                let spec = env_spec.modules.join(",");
                let init = self.module_init_spec();
                return self
                    .modules
                    .wrap_command_with_init(command, &spec, resources, workdir, &init);
            }
            _ => {}
        }
        self.system.wrap_command(command, "", resources, workdir)
    }

    /// Get the cache key for an environment specification.
    /// Used to track whether an environment has already been set up.
    pub fn cache_key(&self, env_spec: &EnvironmentSpec) -> String {
        self.cache_key_with_env(env_spec, &HashMap::new())
    }

    /// [`Self::cache_key`] under the rule shell's declared `envvars`
    /// (issue #1656 review): backend selection for `env_spec` must match
    /// wrapping/verification or the ready cache keys diverge.
    pub fn cache_key_with_env(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> String {
        let backend = self.selected_backend_or_offline_with_env(env_spec, envvars);
        match backend {
            "mamba" => {
                if let Some(ref mamba) = env_spec.mamba {
                    return self
                        .mamba
                        .cache_key_with_opts(mamba, env_spec.mamba_prefix.as_deref());
                }
            }
            "conda" => {
                if let Some(ref conda) = env_spec.conda {
                    return self
                        .conda
                        .cache_key_with_opts(conda, env_spec.conda_prefix.as_deref());
                }
            }
            "pixi" => {
                if let Some(ref pixi) = env_spec.pixi {
                    return self.pixi.cache_key(pixi);
                }
            }
            "docker" => {
                if let Some(ref docker) = env_spec.docker {
                    return self.docker.cache_key(docker);
                }
            }
            "singularity" => {
                if let Some(ref singularity) = env_spec.singularity {
                    return self.singularity.cache_key(singularity);
                }
            }
            "venv" => {
                if let Some(ref venv) = env_spec.venv {
                    return self
                        .venv
                        .cache_key_with_reqs(venv, env_spec.venv_requirements.as_deref());
                }
            }
            "modules" if !env_spec.modules.is_empty() => {
                return self.modules.cache_key(&env_spec.modules.join(","));
            }
            _ => {}
        }
        self.system.cache_key("")
    }

    /// Get the setup command for an environment specification.
    /// This command creates/pulls the environment before first use.
    ///
    /// Records the setup origin per cache key (see `setup_origins`): for
    /// prefix installs the snapshot is whether the prefix directory already
    /// existed (relative prefixes resolve against the process CWD — the
    /// executor runs conda in the workflow dir, and the standard invocation
    /// runs from there too).
    pub fn setup_command(&self, env_spec: &EnvironmentSpec) -> Result<String> {
        self.setup_command_with_env(env_spec, &HashMap::new())
    }

    /// [`Self::setup_command`] under the rule shell's declared `envvars`
    /// (issue #1656): HPC module verification runs in the same environment
    /// the rule will execute with, and fails closed before the bootstrap is
    /// announced or `cache_mark_ready` can log `environment ready`.
    pub fn setup_command_with_env(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> Result<String> {
        let backend = self.configured_backend_or_offline_with_env(env_spec, envvars)?;
        // Defense in depth for callers that skip preflight (journey-power
        // P4): refuse an empty dependency set before any solve is spawned.
        if backend == "conda"
            && let Some(ref conda) = env_spec.conda
        {
            ensure_conda_dependencies_nonempty("conda", conda)?;
        }
        if backend == "mamba"
            && let Some(ref mamba) = env_spec.mamba
        {
            ensure_conda_dependencies_nonempty("mamba", mamba)?;
        }
        // Announce the bootstrap and start its timer: this is the single
        // choke point right before the executor runs the setup command, and
        // `cache_mark_ready` reports the duration from here. Backends with
        // no environment (system) are not a bootstrap — logging one for
        // them would be noise on every rule of a plain workflow.
        let key = self.cache_key_with_env(env_spec, envvars);
        if backend == "modules" && !env_spec.modules.is_empty() {
            // Issue #1656: fail closed before announcing the bootstrap or
            // running setup — and before `cache_mark_ready` can log
            // "environment ready" — when a declared module does not resolve
            // on this host.
            self.probe_module_spec_with_env(&env_spec.modules.join(","), envvars)?;
        }
        if backend != "system" {
            tracing::info!(
                env = %key,
                backend = backend,
                "environment not ready — running setup (a cold bootstrap can take several minutes; \
                 conda's own progress is captured and reported if the setup fails)"
            );
            self.setup_started
                .lock()
                .expect("environment cache mutex poisoned")
                .insert(key.clone(), std::time::Instant::now());
        }
        match self.setup_command_for_backend(backend, env_spec, Some(&key)) {
            Some(result) => result,
            None => self.system.setup_command(""),
        }
    }

    /// Command-shaping-only setup command for preview surfaces (web
    /// `/api/pipelines/prepare`): renders the command without running
    /// host module probes or failing a preview for unresolved modules
    /// (issue #1656 review F11).
    pub fn setup_command_display(&self, env_spec: &EnvironmentSpec) -> Result<String> {
        let backend = if env_spec.modules.is_empty() {
            self.configured_backend_or_offline(env_spec)?
        } else {
            if env_spec.is_empty() {
                return Ok("system".to_string());
            }
            ensure_no_backend_conflict(env_spec)?;
            let candidates = self.candidates_or_error(env_spec)?;
            candidates[0]
        };
        match self.setup_command_for_backend(backend, env_spec, None) {
            Some(result) => result,
            None => self.system.setup_command(""),
        }
    }

    fn setup_command_for_backend(
        &self,
        backend: &str,
        env_spec: &EnvironmentSpec,
        origin_key: Option<&str>,
    ) -> Option<Result<String>> {
        match backend {
            "mamba" => env_spec.mamba.as_ref().map(|mamba| {
                if let Some(key) = origin_key {
                    let pre_existed = env_spec
                        .mamba_prefix
                        .as_deref()
                        .map(|p| std::path::Path::new(p).exists())
                        .unwrap_or(false);
                    self.record_setup(key, pre_existed);
                }
                self.mamba
                    .setup_command_with_opts(mamba, env_spec.mamba_prefix.as_deref())
            }),
            "conda" => env_spec.conda.as_ref().map(|conda| {
                if let Some(key) = origin_key {
                    let pre_existed = env_spec
                        .conda_prefix
                        .as_deref()
                        .map(|p| std::path::Path::new(p).exists())
                        .unwrap_or(false);
                    self.record_setup(key, pre_existed);
                }
                self.conda
                    .setup_command_with_opts(conda, env_spec.conda_prefix.as_deref())
            }),
            "pixi" => env_spec
                .pixi
                .as_ref()
                .map(|pixi| self.pixi.setup_command(pixi)),
            "docker" => env_spec
                .docker
                .as_ref()
                .map(|docker| self.docker.setup_command(docker)),
            "singularity" => env_spec
                .singularity
                .as_ref()
                .map(|singularity| self.singularity.setup_command(singularity)),
            "venv" => env_spec.venv.as_ref().map(|venv| {
                self.venv
                    .setup_command_with_reqs(venv, env_spec.venv_requirements.as_deref())
            }),
            "modules" if !env_spec.modules.is_empty() => {
                Some(self.modules.setup_command(&env_spec.modules.join(",")))
            }
            _ => None,
        }
    }

    /// Per-environment setup mutex: concurrent rule instances that share an
    /// env must not run `conda env create` simultaneously — the loser's
    /// create transaction removes the winner's just-installed packages
    /// (live evidence: rnaseq S1/S2 race left `-fq` right after `+fq` in
    /// the env history and an empty env marked ready).
    pub fn setup_lock(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .setup_locks
            .lock()
            .expect("environment cache mutex poisoned");
        locks.entry(key.to_string()).or_default().clone()
    }

    /// Post-setup usability check for the environment (conda/mamba verify
    /// the env's `bin/` exists; other backends return `None`). Prefix
    /// installs are verified against the prefix (`-p`), never the named-env
    /// form — `conda env create -p` creates no named env, so the `-n` check
    /// would always fail and drive the executor into the teardown path that
    /// deletes the user's own pre-existing prefix env (issue #136).
    pub fn verify_command(&self, env_spec: &EnvironmentSpec) -> Result<Option<String>> {
        self.verify_command_with_env(env_spec, &HashMap::new())
    }

    /// [`Self::verify_command`] under the rule shell's declared `envvars`
    /// (issue #1656): cache-hit paths verify modules in the rule's actual
    /// environment before trusting a persisted ready entry.
    pub fn verify_command_with_env(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> Result<Option<String>> {
        let backend = self.configured_backend_or_offline_with_env(env_spec, envvars)?;
        match backend {
            "mamba" => {
                if let Some(ref mamba) = env_spec.mamba {
                    return self
                        .mamba
                        .verify_command_with_opts(mamba, env_spec.mamba_prefix.as_deref());
                }
            }
            "conda" => {
                if let Some(ref conda) = env_spec.conda {
                    return self
                        .conda
                        .verify_command_with_opts(conda, env_spec.conda_prefix.as_deref());
                }
            }
            "modules" if !env_spec.modules.is_empty() => {
                // Host-aware verification (issue #1656): cache-hit paths call
                // this before trusting a persisted ready entry, and the probe
                // cache keeps repeated rules from re-spawning the module
                // system.
                self.probe_module_spec_with_env(&env_spec.modules.join(","), envvars)?;
                return Ok(None);
            }
            _ => {}
        }
        Ok(None)
    }

    /// Get the teardown command for an environment specification
    /// (removes the env so a broken one can be recreated cleanly).
    ///
    /// Refuses to tear down anything this run did not create: an env whose
    /// setup was never issued (verify failed before any setup) or whose
    /// prefix directory pre-existed when setup was issued is the user's
    /// own, and a failed verify must not destroy it. Returns `Ok(None)` in
    /// those cases; the executor treats that as "no teardown" and skips the
    /// recreate-retry.
    pub fn teardown_command(&self, env_spec: &EnvironmentSpec) -> Result<Option<String>> {
        self.teardown_command_with_env(env_spec, &HashMap::new())
    }

    /// [`Self::teardown_command`] under the rule shell's declared `envvars`
    /// (issue #1656): setup origins and backend selection must use the same
    /// rule environment as setup/verification.
    pub fn teardown_command_with_env(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> Result<Option<String>> {
        let key = self.cache_key_with_env(env_spec, envvars);
        let origins = self
            .setup_origins
            .lock()
            .expect("environment cache mutex poisoned");
        match origins.get(&key) {
            None => {
                tracing::warn!(
                    env = %key,
                    "teardown skipped: no setup was issued for this environment in this run"
                );
                return Ok(None);
            }
            Some(true) => {
                tracing::warn!(
                    env = %key,
                    "teardown skipped: the environment pre-existed before this run's setup — refusing to remove it"
                );
                return Ok(None);
            }
            Some(false) => {}
        }
        match self.selected_backend_or_offline_with_env(env_spec, envvars) {
            "mamba" => {
                if let Some(ref mamba) = env_spec.mamba {
                    return self
                        .mamba
                        .teardown_command_with_opts(mamba, env_spec.mamba_prefix.as_deref());
                }
            }
            "conda" => {
                if let Some(ref conda) = env_spec.conda {
                    return self
                        .conda
                        .teardown_command_with_opts(conda, env_spec.conda_prefix.as_deref());
                }
            }
            _ => {}
        }
        Ok(None)
    }

    /// Record that this run issued a setup for `key`, and whether the
    /// target env pre-existed (see `setup_origins`).
    fn record_setup(&self, key: &str, pre_existed: bool) {
        self.setup_origins
            .lock()
            .expect("environment cache mutex poisoned")
            .insert(key.to_string(), pre_existed);
    }

    /// Check which environment backends are available on the system.
    pub fn available_backends(&self) -> Vec<&str> {
        let mut available = vec!["system"];
        if self.mamba.is_available() {
            available.push("mamba");
        }
        if self.conda.is_available() {
            available.push("conda");
        }
        if self.pixi.is_available() {
            available.push("pixi");
        }
        if self.docker.is_available() {
            available.push("docker");
        }
        if self.singularity.is_available() {
            available.push("singularity");
        }
        if self.venv.is_available() {
            available.push("venv");
        }
        {
            let context = self.module_probe_context(&HashMap::new());
            if self
                .module_probe_cache
                .check_availability(&context, self.module_probe_timeout())
                .is_ok()
            {
                available.push("modules");
            }
        }
        available
    }

    /// Returns the names of all supported (non-system) environment backends,
    /// regardless of whether they are installed on the current system.
    ///
    /// Use this as the authoritative list when iterating over backends, so that
    /// user-facing code stays in sync with the resolver implementation.
    pub fn all_known_backends() -> &'static [&'static str] {
        &[
            "mamba",
            "conda",
            "pixi",
            "docker",
            "singularity",
            "venv",
            "modules",
        ]
    }

    /// Resolve a backend name to the concrete binary the resolver would
    /// invoke, when that binary is discoverable. Diagnostics (`env check`)
    /// surface this so "conda available ✓" becomes debuggable on machines
    /// with several conda-family installs (issue #433).
    pub fn resolved_backend_binary(&self, backend: &str) -> Option<String> {
        match backend {
            "mamba" if self.mamba.is_available() => Some(self.mamba.resolved_binary().to_string()),
            "conda" if self.conda.is_available() => Some("conda".to_string()),
            "pixi" if self.pixi.is_available() => Some("pixi".to_string()),
            _ => None,
        }
    }

    /// Validate the environment spec against this host (issue #1605).
    ///
    /// Structural checks first (modules conflict, invalid/multi-backend
    /// preference, operator exclusion), then capability resolution: every
    /// candidate in `candidate_backends(operator_prefer)` is probed in
    /// priority order and the first usable one is selected. Static spec-file
    /// checks (conda/mamba YAML existence + non-empty dependencies, pixi
    /// manifest existence) apply ONLY to the candidate(s) in contention for
    /// selection (issue #1649): the first host-usable candidate, or every
    /// eligible candidate in priority order when none is usable (so a host
    /// without the backend still reports the actionable missing-file
    /// diagnosis). A selected candidate with a missing/invalid manifest fails
    /// closed; an unused fallback's manifest defect never fails the run.
    ///
    /// A single-backend spec never falls back; a `prefer` list or operator
    /// override that names several backends allows trying the next when an
    /// earlier one is unusable. Fails closed when no candidate is usable,
    /// preserving the exact per-backend diagnosis for a single candidate and
    /// listing every candidate tried for several.
    pub fn validate_spec(&self, env_spec: &EnvironmentSpec) -> Result<()> {
        self.validate_spec_with_env(env_spec, &HashMap::new())
    }

    /// [`Self::validate_spec`] under the rule shell's declared `envvars`
    /// (issue #1656): module availability and resolution are probed under the
    /// same environment policy the rule shell uses (`env_clear` + allowlist +
    /// `OXO_FLOW_ENV_PASSTHROUGH` + declared `envvars`).
    pub fn validate_spec_with_env(
        &self,
        env_spec: &EnvironmentSpec,
        envvars: &HashMap<String, String>,
    ) -> Result<()> {
        if env_spec.is_empty() {
            return Ok(());
        }
        ensure_no_backend_conflict(env_spec)?;
        let candidates = self.candidates_or_error(env_spec)?;
        let context = self.module_probe_context(envvars);
        let (selected, contention) = self.static_contention_with_context(&candidates, &context);
        for candidate in contention {
            validate_spec_file_for_backend(env_spec, candidate)?;
        }
        if selected.is_some() {
            if selected == Some("modules") && !env_spec.modules.is_empty() {
                let tokens = parse_module_tokens(&env_spec.modules.join(","))?;
                self.probe_module_tokens_with_context(&tokens, &context)?;
            }
            return Ok(());
        }
        let reason_for = |candidate: &'static str| -> String {
            if candidate == "modules" {
                self.modules_unavailable_reason_for(&context)
            } else {
                self.backend_unavailable_reason(candidate)
            }
        };
        let rejected: Vec<String> = candidates
            .iter()
            .map(|candidate| format!("{candidate}: {}", reason_for(candidate)))
            .collect();
        if candidates.len() == 1 {
            return Err(OxoFlowError::Environment {
                kind: candidates[0].to_string(),
                message: reason_for(candidates[0]),
            });
        }
        Err(OxoFlowError::Environment {
            kind: candidates[0].to_string(),
            message: format!(
                "no usable environment backend among [{}]: {}",
                candidates.join(", "),
                rejected.join("; ")
            ),
        })
    }

    /// Candidate backends whose static spec files are in contention for
    /// selection on this host (issue #1649): the first host-usable candidate
    /// (the only one that can be selected), or every eligible candidate in
    /// priority order when none is usable (so an actionable static defect
    /// still surfaces instead of a bare "backend missing"). Returns `None`
    /// for an empty spec or a structurally invalid selection (E026 / operator
    /// exclusion), which dedicated gates report.
    ///
    /// A single eligible candidate is host-independent (it is the only
    /// contender whether or not its backend is installed), so no availability
    /// probe runs for it.
    #[must_use]
    pub fn contending_spec_candidates(
        &self,
        env_spec: &EnvironmentSpec,
    ) -> Option<Vec<&'static str>> {
        if env_spec.is_empty() || ensure_no_backend_conflict(env_spec).is_err() {
            return None;
        }
        let candidates = env_spec.candidate_backends(self.operator_prefer.as_deref());
        if candidates.is_empty() {
            return None;
        }
        if candidates.len() == 1 {
            return Some(candidates);
        }
        let (_, contention) = self.static_contention(&candidates);
        Some(contention)
    }

    /// The first static spec-file issue (if any) for the candidate(s) in
    /// contention for selection on this host (issue #1649), using the same
    /// contention rule as [`Self::validate_spec`].
    ///
    /// Returns `None` without host probing when the spec has no statically
    /// checkable candidate (container/venv/modules/system, or inline/named/
    /// remote conda), and for a single-candidate spec never probes at all
    /// (the sole candidate is the only contender). `validate` and `dry-run`
    /// preflight share this method so their static spec checks agree with
    /// `run`/`env check`; an unused fallback is never checked.
    #[must_use]
    pub fn static_spec_issue(&self, env_spec: &EnvironmentSpec) -> Option<StaticSpecIssue> {
        if !has_statically_checkable_spec(env_spec, self.operator_prefer.as_deref()) {
            return None;
        }
        let candidates = env_spec.candidate_backends(self.operator_prefer.as_deref());
        let contention: Vec<&'static str> = if candidates.len() == 1 {
            candidates
        } else {
            self.static_contention(&candidates).1
        };
        for candidate in contention {
            if let Some(issue) = static_spec_issue_for_candidate(env_spec, candidate) {
                return Some(issue);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hostile_specs_cannot_break_out_of_generated_shell() {
        // #534: every client-controlled path/spec interpolated into a
        // generated command must be quoted or rejected — the classic
        // payloads are a quote in a workdir and a shell-active char in a
        // container spec.
        let evil_dir = "/data/o'brien run";
        let quoted = escape_for_sh_single_quote(evil_dir);
        let line = format!("cd '{quoted}' && echo hi");
        assert_eq!(line, "cd '/data/o'\\''brien run' && echo hi");

        // venv teardown quotes the spec: a space no longer splits rm -rf
        // into two targets.
        let teardown = VenvBackend
            .teardown_command("envs/my venv")
            .unwrap()
            .unwrap();
        assert_eq!(teardown, "rm -rf 'envs/my venv'");

        // Singularity setup rejects shell-active container specs at the
        // backend boundary (not just in workflow-level E016 validation).
        let singularity = crate::environment::SingularityBackend::default();
        let err = singularity
            .setup_command("docker://alpine'; rm -rf ~; '")
            .unwrap_err();
        assert!(
            err.to_string().contains("shell-unsafe"),
            "singularity setup must reject hostile specs: {err}"
        );

        // Modules: semicolons never reach `module load`.
        let err = crate::environment::ModulesBackend
            .wrap_command("true", "gcc; rm -rf ~", None, std::path::Path::new("."))
            .unwrap_err();
        assert!(
            err.to_string().contains("invalid character"),
            "modules must reject shell-active names: {err}"
        );
    }

    #[test]
    fn file_backed_cache_keys_track_content() {
        // #532: editing the file behind a file-backed spec must change the
        // cache key — a path-only key made every later rule reuse the
        // stale environment (venv/pixi have no verify command; the conda
        // prefix verify only checks the directory exists).
        let dir = tempfile::tempdir().unwrap();
        let reqs = dir.path().join("requirements.txt");
        std::fs::write(&reqs, "numpy==1.26\n").unwrap();
        let spec = reqs.to_str().unwrap();

        let k1 = VenvBackend.cache_key_with_reqs(".venv", Some(spec));
        std::fs::write(&reqs, "numpy==2.0\n").unwrap();
        let k2 = VenvBackend.cache_key_with_reqs(".venv", Some(spec));
        assert_ne!(k1, k2, "edited requirements must change the venv cache key");

        let c1 = CondaBackend.cache_key_with_opts(spec, Some(".oxo-conda"));
        std::fs::write(&reqs, "numpy==2.1\n").unwrap();
        let c2 = CondaBackend.cache_key_with_opts(spec, Some(".oxo-conda"));
        assert_ne!(c1, c2, "edited YAML must change the conda prefix cache key");

        // Inline (non-file) specs keep their old shape — the tag is empty.
        assert_eq!(
            CondaBackend.cache_key("bioconda::fastp=0.23.4"),
            "conda:bioconda::fastp=0.23.4"
        );
        // A missing requirements file (or an unresolved spec) degrades to
        // the plain venv-path key — same policy as every other file-backed
        // backend.
        assert_eq!(
            VenvBackend.cache_key_with_reqs(".venv", Some("/no/such/requirements.txt")),
            "venv:.venv"
        );
        assert_eq!(VenvBackend.cache_key(".venv"), "venv:.venv");
    }

    /// WF-05 evidence (issue #1155): conda and mamba are one command builder,
    /// not two copies. The shared `conda_family_*` helpers generate the whole
    /// lifecycle (create/verify/wrap/teardown); the backends contribute only
    /// the binary token (plus the documented conda-only
    /// `--no-capture-output` on the wrap). If a future change re-inlines a
    /// mamba branch, one of these assertions fails.
    #[test]
    fn conda_and_mamba_share_one_lifecycle_command_builder() {
        let dir = tempfile::tempdir().unwrap();
        let yaml = dir.path().join("tools.yaml");
        std::fs::write(&yaml, "name: tools\ndependencies:\n  - python=3.11\n").unwrap();
        let spec = yaml.to_str().unwrap();

        let conda = CondaBackend;
        // The binary token is the only per-backend input; pin the fast-solver
        // binary so the test does not depend on what is installed.
        let mamba = MambaBackend {
            binary: "mamba".to_string(),
        };
        // The builder emits the binary token at every command position
        // (including the `|| <binary> env update` fallback), so normalizing
        // the mamba side to the conda token must reproduce the conda command
        // byte-for-byte. The fixture path/spec contains neither word.
        let as_conda = |cmd: &str| cmd.replace("mamba", "conda");

        // create / verify / teardown: byte-identical once the binary token
        // is normalized.
        assert_eq!(
            as_conda(&mamba.setup_command(spec).unwrap()),
            conda.setup_command(spec).unwrap(),
            "conda and mamba setup must be one builder (WF-05)"
        );
        assert_eq!(
            as_conda(&mamba.verify_command(spec).unwrap().unwrap()),
            conda.verify_command(spec).unwrap().unwrap(),
            "conda and mamba verify must be one builder (WF-05)"
        );
        assert_eq!(
            as_conda(&mamba.teardown_command(spec).unwrap().unwrap()),
            conda.teardown_command(spec).unwrap().unwrap(),
            "conda and mamba teardown must be one builder (WF-05)"
        );

        // wrap: only the documented conda-only flag differs (conda >= 4.13;
        // mamba/micromamba reject it).
        let workdir = std::path::Path::new(".");
        let conda_wrap = conda.wrap_command("echo hi", spec, None, workdir).unwrap();
        let mamba_wrap = as_conda(&mamba.wrap_command("echo hi", spec, None, workdir).unwrap());
        assert!(
            conda_wrap.starts_with("conda run --no-capture-output "),
            "{conda_wrap}"
        );
        assert_eq!(
            conda_wrap.replacen("run --no-capture-output ", "run ", 1),
            mamba_wrap,
            "conda and mamba wrap must be one builder modulo the conda-only flag (WF-05)"
        );

        // Project-local prefixes take the same shared `-p` path.
        let prefix = "/tmp/prefix with space";
        let conda_prefix = conda.setup_command_with_opts(spec, Some(prefix)).unwrap();
        assert_eq!(
            conda_prefix,
            as_conda(&mamba.setup_command_with_opts(spec, Some(prefix)).unwrap())
        );
        assert!(
            conda_prefix.contains("-p '/tmp/prefix with space'"),
            "the shared target must quote the prefix: {conda_prefix}"
        );

        // The resolver is the single dispatch point used by the executor:
        // it must emit exactly the backend's commands, not a third copy.
        let resolver = EnvironmentResolver::new();
        let conda_spec = EnvironmentSpec {
            conda: Some(spec.to_string()),
            ..Default::default()
        };
        assert_eq!(
            resolver.setup_command(&conda_spec).unwrap(),
            conda.setup_command(spec).unwrap()
        );
        assert_eq!(
            resolver.verify_command(&conda_spec).unwrap(),
            conda.verify_command(spec).unwrap()
        );
        let mamba_spec = EnvironmentSpec {
            mamba: Some(spec.to_string()),
            ..Default::default()
        };
        // The mamba backend auto-detects its binary on the host
        // (mamba -> micromamba -> conda), so mirror the resolver's own
        // resolution — the assertion is about dispatch, not which solver
        // this machine ships.
        let resolved = MambaBackend {
            binary: resolver.mamba.resolved_binary().to_string(),
        };
        assert_eq!(
            resolver.setup_command(&mamba_spec).unwrap(),
            resolved.setup_command(spec).unwrap()
        );
        assert_eq!(
            resolver.teardown_command(&mamba_spec).unwrap(),
            resolved.teardown_command(spec).unwrap()
        );
    }

    #[test]
    fn conda_yaml_dependencies_empty_detects_empty_and_missing_lists() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, body: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, body).unwrap();
            path
        };
        let empty_flow = write("empty_flow.yaml", "name: demo\ndependencies: []\n");
        assert!(conda_yaml_dependencies_empty(empty_flow.to_str().unwrap()));
        let empty_block = write(
            "empty_block.yaml",
            "name: demo\ndependencies:\n  # nothing pinned yet\n\nchannels:\n  - conda-forge\n",
        );
        assert!(conda_yaml_dependencies_empty(empty_block.to_str().unwrap()));
        let missing = write("missing.yaml", "name: demo\n");
        assert!(conda_yaml_dependencies_empty(missing.to_str().unwrap()));
        let filled = write(
            "filled.yaml",
            "name: demo\ndependencies:\n  - python=3.11\n  - pip:\n      - numpy\n",
        );
        assert!(!conda_yaml_dependencies_empty(filled.to_str().unwrap()));
        // Non-environment specs are never judged: named envs, lock files,
        // inline package lists.
        let lock = write("x.lock", "dependencies: []\n");
        assert!(!conda_yaml_dependencies_empty(lock.to_str().unwrap()));
        assert!(!conda_yaml_dependencies_empty("bioconda::fastp=0.23.4"));
    }

    #[test]
    fn empty_conda_dependency_file_is_rejected_before_setup() {
        let dir = tempfile::tempdir().unwrap();
        let yaml = dir.path().join("empty.yaml");
        std::fs::write(&yaml, "name: demo\ndependencies: []\n").unwrap();
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            conda: Some(yaml.to_string_lossy().into_owned()),
            ..EnvironmentSpec::default()
        };
        // Preflight (`env check`, `run` admission) rejects the spec...
        let err = resolver.validate_spec(&spec).unwrap_err().to_string();
        assert!(err.contains("declares no dependencies"), "{err}");
        assert!(err.contains("empty.yaml"), "{err}");
        // ...and the setup choke point refuses before spawning a solve.
        let err = resolver.setup_command(&spec).unwrap_err().to_string();
        assert!(err.contains("declares no dependencies"), "{err}");
    }

    use super::*;
    use std::ffi::OsString;

    // ── Missing-env diagnosis (issue #300) ─────────────────────────

    #[test]
    fn conda_env_name_parts_splits_base_and_hash_suffix() {
        // File-backed spec: `name:` field + content-hash suffix.
        let dir = tempfile::tempdir().unwrap();
        let spec = dir.path().join("checkm2.yaml");
        std::fs::write(&spec, "name: checkm2\ndependencies:\n  - checkm2\n").unwrap();
        let (base, full) = conda_env_name_parts("conda", spec.to_str().unwrap()).unwrap();
        assert_eq!(base, "checkm2");
        assert!(full.starts_with("checkm2-") && full.len() == base.len() + 9);
        // Same content → same suffix; different content → different suffix.
        let (_, full_again) = conda_env_name_parts("conda", spec.to_str().unwrap()).unwrap();
        assert_eq!(full, full_again);
        std::fs::write(&spec, "name: checkm2\ndependencies:\n  - checkm2==1.1\n").unwrap();
        let (_, full_other) = conda_env_name_parts("conda", spec.to_str().unwrap()).unwrap();
        assert_ne!(full, full_other);
    }

    #[test]
    fn conda_env_name_parts_inline_spec_has_no_suffix() {
        // An inline string (not a readable file) keeps the plain name —
        // nothing for the missing-env diagnosis to explain.
        let (base, full) = conda_env_name_parts("conda", "some-env").unwrap();
        assert_eq!(base, full);
    }

    #[test]
    fn parse_conda_env_list_keeps_named_envs_only() {
        let output = "# conda environments:\n#\nbase                  *  /opt/conda\ncheckm2                  /opt/conda/envs/checkm2\n/opt/conda/envs/unnamed-prefix\n\n";
        let envs = parse_conda_env_list(output);
        assert!(envs.contains("base") && envs.contains("checkm2"));
        assert!(
            !envs.iter().any(|e| e.contains('/')),
            "prefix paths excluded: {envs:?}"
        );
        assert!(!envs.contains("*"));
    }

    #[test]
    fn missing_env_advice_covers_both_fallbacks_and_silence() {
        let envs: HashSet<String> = ["checkm2", "base"].into_iter().map(String::from).collect();
        // Plain-name env exists → symlink/rename advice.
        let advice =
            missing_env_advice("checkm2", "checkm2-08dc2a29", "envs/checkm2.yaml", &envs).unwrap();
        assert!(advice.contains("symlink") && advice.contains("checkm2-08dc2a29"));
        // Plain-name env missing → create advice naming the derivation.
        let empty: HashSet<String> = HashSet::new();
        let advice =
            missing_env_advice("checkm2", "checkm2-08dc2a29", "envs/checkm2.yaml", &empty).unwrap();
        assert!(advice.contains("conda env create -n checkm2-08dc2a29 -f 'envs/checkm2.yaml'"));
        // Suffixed env exists → silent.
        let with_full: HashSet<String> = ["checkm2-08dc2a29".to_string()].into();
        assert_eq!(
            missing_env_advice(
                "checkm2",
                "checkm2-08dc2a29",
                "envs/checkm2.yaml",
                &with_full
            ),
            None
        );
        // Inline spec (no suffix) → silent.
        assert_eq!(missing_env_advice("qc", "qc", "qc", &empty), None);
    }

    // ── Container workdir absolutization ───────────────────────────

    #[test]
    fn container_wrappers_absolutize_relative_workdir() {
        // docker -v/-w and singularity --bind reject relative paths;
        // wrap_command must resolve them against the process CWD.
        let cwd = std::env::current_dir().unwrap();
        let expected = cwd.display().to_string();
        let docker = DockerBackend
            .wrap_command("echo hi", "ubuntu:24.04", None, std::path::Path::new("."))
            .unwrap();
        assert!(
            docker.contains(&format!("-v '{expected}':'{expected}'")),
            "{docker}"
        );
        let sing = SingularityBackend::new()
            .wrap_command("echo hi", "ubuntu:24.04", None, std::path::Path::new("."))
            .unwrap();
        assert!(
            sing.contains(&format!("--bind '{expected}':'{expected}'")),
            "{sing}"
        );
    }

    #[test]
    fn container_wrappers_quote_workdir_paths_with_spaces() {
        // A workdir under a directory with a space (`/Users/john doe/run`)
        // must survive shell word-splitting: unquoted, the `-v` value splits
        // into `-v /Users/john` + `doe/run:...` and docker mounts the wrong
        // source (or rejects the mode).
        let dir = tempfile::Builder::new()
            .prefix("oxo bind test")
            .tempdir_in(std::env::current_dir().unwrap())
            .unwrap();
        let expected = dir.path().display().to_string();
        assert!(
            expected.contains(' '),
            "fixture must contain a space: {expected}"
        );

        let docker = DockerBackend
            .wrap_command("echo hi", "ubuntu:24.04", None, dir.path())
            .unwrap();
        assert!(
            docker.contains(&format!("-v '{expected}':'{expected}'")),
            "{docker}"
        );
        assert!(docker.contains(&format!("-w '{expected}'")), "{docker}");

        let sing = SingularityBackend::new()
            .wrap_command("echo hi", "ubuntu:24.04", None, dir.path())
            .unwrap();
        assert!(
            sing.contains(&format!("--bind '{expected}':'{expected}'")),
            "{sing}"
        );
    }

    #[test]
    fn container_wrappers_keep_absolute_workdir_unchanged() {
        let abs = std::env::temp_dir().join("oxo-abs-test");
        let docker = DockerBackend
            .wrap_command("echo hi", "ubuntu:24.04", None, &abs)
            .unwrap();
        assert!(docker.contains(&format!("-v '{}':'{}'", abs.display(), abs.display())));
    }

    // ── Container bash re-exec shim ─────────────────────────────────

    #[test]
    fn container_wrappers_reexec_under_bash_when_available() {
        // nf-core-derived containers ship bash; their scripts need it
        // (`set -o pipefail` is rejected by dash/busybox `sh`).
        let workdir = std::path::Path::new("/tmp/oxo-shim-test");
        let docker = DockerBackend
            .wrap_command("echo hi", "ubuntu:24.04", None, workdir)
            .unwrap();
        assert!(
            docker.contains("sh -c 'if command -v bash >/dev/null 2>&1; then exec bash -c \"$1\"; else exec sh -c \"$1\"; fi' sh 'echo hi'"),
            "{docker}"
        );
        let sing = SingularityBackend::new()
            .wrap_command("echo hi", "ubuntu:24.04", None, workdir)
            .unwrap();
        assert!(
            sing.contains("sh -c 'if command -v bash >/dev/null 2>&1; then exec bash -c \"$1\"; else exec sh -c \"$1\"; fi' sh 'echo hi'"),
            "{sing}"
        );
    }

    #[test]
    fn container_shim_keeps_user_script_out_of_shim_text() {
        // The user script travels as the `$1` argument (single-quote-escaped
        // for the host shell) — it is never interpolated into the shim, so
        // scripts containing quotes or shim-like tokens survive intact.
        let script = "echo 'a b'; grep \" sh -c '\" x";
        let docker = DockerBackend
            .wrap_command(script, "ubuntu:24.04", None, std::path::Path::new("/tmp/x"))
            .unwrap();
        let shim_marker = format!("sh -c '{CONTAINER_BASH_SHIM}' sh '");
        assert!(docker.contains(&shim_marker), "{docker}");
        // everything after the shim marker is the escaped script…
        let rest = docker.split(&shim_marker).nth(1).unwrap();
        assert!(rest.contains("grep"), "{docker}");
        assert!(rest.contains("sh -c"), "{docker}"); // script content preserved verbatim
    }

    // ── SystemBackend ──────────────────────────────────────────────

    #[test]
    fn system_backend_always_available() {
        let backend = SystemBackend;
        assert!(backend.is_available());
        assert_eq!(backend.name(), "system");
    }

    #[test]
    fn system_backend_passthrough() {
        let backend = SystemBackend;
        let result = backend
            .wrap_command("echo hello", "", None, std::path::Path::new("."))
            .unwrap();
        assert_eq!(result, "echo hello");
    }

    #[test]
    fn system_setup_command() {
        let backend = SystemBackend;
        assert_eq!(backend.setup_command("").unwrap(), "true");
    }

    #[test]
    fn system_teardown_command() {
        let backend = SystemBackend;
        assert!(backend.teardown_command("").unwrap().is_none());
    }

    #[test]
    fn system_cache_key() {
        let backend = SystemBackend;
        assert_eq!(backend.cache_key("anything"), "system");
    }

    // ── CondaBackend ───────────────────────────────────────────────

    #[test]
    fn conda_setup_command() {
        let backend = CondaBackend;
        let cmd = backend.setup_command("envs/qc.yaml").unwrap();
        // `-n <stem>` keeps setup consistent with `conda run -n <stem>`
        // wrapping — nameless YAMLs (nf-core style) no longer fail setup
        // with "Unable to determine environment" (conda 25+). No `--prune`
        // on the update fallback (issue #429): pruning re-resolves the
        // whole dependency graph and deleted `lib/R/bin/exec/R` from
        // pre-built bioconda R envs.
        assert!(cmd.contains("conda env create -n qc -f 'envs/qc.yaml'"));
        assert!(cmd.contains("conda env update -n qc -f 'envs/qc.yaml'"));
        assert!(!cmd.contains("--prune"));
    }

    /// Issue #1890: inline package specs must pin the channel set with
    /// `--override-channels`, so a conda-forge-only inline spec never
    /// consults the Anaconda default channels (whose ToS gate recent conda
    /// enforces with `CondaToSNonInteractiveError`). The YAML path cannot
    /// take the flag (`conda env create` lacks it) and stays unchanged.
    #[test]
    fn conda_inline_package_setup_overrides_channels() {
        let backend = CondaBackend;
        let cmd = backend.setup_command("bioconda::fastp=0.23.4").unwrap();
        assert_eq!(
            cmd,
            "conda create -n fastp-3e75c5d2 -y -c conda-forge --override-channels bioconda::fastp=0.23.4 \
             || conda install -n fastp-3e75c5d2 -y -c conda-forge --override-channels bioconda::fastp=0.23.4",
            "both inline legs must override channels: {cmd}"
        );
        assert_eq!(
            cmd.matches("--override-channels").count(),
            2,
            "create and install fallbacks both carry the flag: {cmd}"
        );
        // Prefix arm renders `-p` but carries the same flag on both legs.
        let prefixed = backend
            .setup_command_with_opts("bioconda::fastp=0.23.4", Some(".oxo-conda"))
            .unwrap();
        assert_eq!(
            prefixed,
            "conda create -p '.oxo-conda' -y -c conda-forge --override-channels bioconda::fastp=0.23.4 \
             || conda install -p '.oxo-conda' -y -c conda-forge --override-channels bioconda::fastp=0.23.4",
            "prefix inline form must override channels too: {prefixed}"
        );
        // The YAML path is untouched: `conda env create` has no such option.
        let yaml = backend.setup_command("envs/qc.yaml").unwrap();
        assert!(
            !yaml.contains("--override-channels"),
            "YAML path must not pass an option conda env create lacks: {yaml}"
        );
        assert_eq!(
            yaml,
            "conda env create -n qc -f 'envs/qc.yaml' || conda env update -n qc -f 'envs/qc.yaml'"
        );
    }

    #[test]
    fn conda_teardown_command() {
        let backend = CondaBackend;
        let cmd = backend.teardown_command("envs/qc.yaml").unwrap().unwrap();
        assert_eq!(cmd, "conda env remove -n qc -y");
    }

    #[test]
    fn conda_teardown_bare_name() {
        let backend = CondaBackend;
        let cmd = backend.teardown_command("myenv").unwrap().unwrap();
        assert_eq!(cmd, "conda env remove -n myenv -y");
    }

    #[test]
    fn conda_cache_key() {
        let backend = CondaBackend;
        assert_eq!(backend.cache_key("envs/qc.yaml"), "conda:envs/qc.yaml");
    }

    #[test]
    fn conda_env_name_carries_content_hash_for_file_specs() {
        // issue #159: same stem, different content → different env names,
        // so two workflows' `deseq2.yaml` variants never share a prefix.
        let dir = tempfile::tempdir().unwrap();
        // Distinct directories so both specs share the STEM `deseq2` while
        // carrying different content — the exact cross-workflow collision
        // shape from the live incident.
        let a = dir.path().join("wf-a").join("deseq2.yaml");
        let b = dir.path().join("wf-b").join("deseq2.yaml");
        std::fs::create_dir_all(a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(b.parent().unwrap()).unwrap();
        std::fs::write(&a, "channels: [bioconda]\ndependencies: [r-deseq2]\n").unwrap();
        let name_a = CondaBackend.setup_command(a.to_str().unwrap()).unwrap();
        std::fs::write(
            &b,
            "channels: [bioconda]\ndependencies: [r-deseq2, r-optparse=1.7.5]\n",
        )
        .unwrap();
        let name_b = CondaBackend.setup_command(b.to_str().unwrap()).unwrap();
        let extract = |cmd: String| {
            let start = cmd.find(" -n ").unwrap() + 4;
            let rest = &cmd[start..];
            rest.split_whitespace().next().unwrap().to_string()
        };
        let na = extract(name_a);
        let nb = extract(name_b);
        assert_ne!(na, nb, "different content must derive different env names");
        assert!(
            na.starts_with("deseq2-"),
            "file specs carry a hash suffix: {na}"
        );
        assert!(nb.starts_with("deseq2-"));
        // Same content → same name (dedup preserved).
        let c = dir.path().join("other-dir").join("deseq2.yaml");
        std::fs::create_dir_all(c.parent().unwrap()).unwrap();
        std::fs::copy(&a, &c).unwrap();
        let name_c = CondaBackend.setup_command(c.to_str().unwrap()).unwrap();
        assert_eq!(
            extract(name_c),
            na,
            "identical content must keep the same env name"
        );
    }

    #[test]
    fn conda_env_name_bare_name_has_no_hash() {
        // Non-file specs (plain names) keep the plain name — no suffix.
        let backend = CondaBackend;
        let cmd = backend.setup_command("myenv").unwrap();
        assert!(cmd.contains("conda env create -n myenv -f 'myenv'"));
    }

    #[test]
    fn conda_env_name_validation_rejects_untrusted_yaml_names() {
        // The env name is interpolated into `conda run -n <name>` inside a
        // shell string, so an untrusted YAML `name:` could break out of the
        // quoting and run arbitrary shell (issue #136). The derived name is
        // validated and the failure is a clear environment error, not a
        // silently emitted command that does not do what it says.
        let dir = tempfile::tempdir().unwrap();
        let evil = dir.path().join("evil.yaml");
        std::fs::write(&evil, "name: \"x'; rm -rf ~ ;'\"\n").unwrap();
        match conda_env_name_from_spec("conda", evil.to_str().unwrap()) {
            Err(OxoFlowError::Environment { kind, message }) => {
                assert_eq!(kind, "conda");
                assert!(
                    message.contains("invalid environment name"),
                    "message must explain the rejection: {message}"
                );
                assert!(
                    message.contains("alphanumerics"),
                    "message must state the allowed alphabet: {message}"
                );
            }
            other => panic!("expected an Environment error, got: {other:?}"),
        }
        // The mamba kind is surfaced through the same check.
        assert!(matches!(
            conda_env_name_from_spec("mamba", evil.to_str().unwrap()),
            Err(OxoFlowError::Environment { kind, .. }) if kind == "mamba"
        ));
    }

    #[test]
    fn conda_env_name_validation_accepts_plain_names() {
        let dir = tempfile::tempdir().unwrap();
        let yaml = dir.path().join("env.yaml");
        std::fs::write(&yaml, "name: rnaseq_2\nchannels: [bioconda]\n").unwrap();
        let derived = conda_env_name_from_spec("conda", yaml.to_str().unwrap()).unwrap();
        assert!(
            derived.starts_with("rnaseq_2-") && derived.len() == "rnaseq_2-".len() + 8,
            "file specs keep the YAML name and gain the 8-hex content-hash suffix: {derived}"
        );
        assert_eq!(
            conda_env_name_from_spec("conda", "envs/qc.yaml").unwrap(),
            "qc",
            "the file-stem fallback passes for plain stems (no file on disk → no suffix)"
        );
        assert_eq!(
            conda_env_name_from_spec("conda", "my-env_1").unwrap(),
            "my-env_1",
            "a bare name spec passes"
        );
    }

    // ── DockerBackend ──────────────────────────────────────────────

    #[test]
    fn docker_wrap_command() {
        let backend = DockerBackend;
        let result = backend
            .wrap_command(
                "bwa mem ref.fa reads.fq",
                "biocontainers/bwa:0.7.17",
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        assert!(result.contains("docker run"));
        assert!(result.contains("--user $(id -u):$(id -g)"));
        assert!(result.contains("biocontainers/bwa:0.7.17"));
    }

    #[test]
    fn docker_wrap_command_with_gpus() {
        let backend = DockerBackend;
        let result = backend
            .wrap_command_with_gpus(
                "nvidia-smi",
                "nvidia/cuda:12.6.3-base-ubuntu24.04",
                None,
                std::path::Path::new("."),
                Some("all"),
            )
            .unwrap();
        assert!(result.contains("docker run"));
        assert!(result.contains("--gpus all"));
        // No gpus requested → no --gpus flag at all.
        let plain = backend
            .wrap_command_with_gpus("echo hi", "alpine:3", None, std::path::Path::new("."), None)
            .unwrap();
        assert!(!plain.contains("--gpus"));
    }

    #[test]
    fn docker_setup_command() {
        let backend = DockerBackend;
        let cmd = backend.setup_command("biocontainers/bwa:0.7.17").unwrap();
        // Specs are single-quoted so a reference that slipped past E016 is
        // still parsed as one shell word, never as command syntax.
        assert_eq!(
            cmd,
            "docker image inspect 'biocontainers/bwa:0.7.17' >/dev/null 2>&1 || \
             docker pull 'biocontainers/bwa:0.7.17' || \
             (docker pull 'quay.io/biocontainers/bwa:0.7.17' && \
             docker tag 'quay.io/biocontainers/bwa:0.7.17' 'biocontainers/bwa:0.7.17')"
        );
    }

    #[test]
    fn docker_fallback_pull_is_retagged_with_the_original_spec() {
        // `docker run` re-resolves bare names against docker.io even when
        // the quay image exists locally — the fallback pull must re-tag so
        // the run step finds the image under the original spec.
        let backend = DockerBackend;
        let cmd = backend.setup_command("bwa:0.7.19").unwrap();
        assert!(
            cmd.contains(
                "docker pull 'quay.io/biocontainers/bwa:0.7.19' \
                 && docker tag 'quay.io/biocontainers/bwa:0.7.19' 'bwa:0.7.19'"
            ),
            "fallback pull must be re-tagged with the original spec: {cmd}"
        );
    }

    #[test]
    fn docker_setup_command_falls_back_to_quay_for_bare_names() {
        let backend = DockerBackend;
        // Bare single-name specs (a common bioinformatics pattern) retry
        // against quay.io/biocontainers after a docker.io failure.
        let cmd = backend.setup_command("bwa:0.7.19").unwrap();
        assert!(
            cmd.contains(
                "docker pull 'bwa:0.7.19' || (docker pull 'quay.io/biocontainers/bwa:0.7.19'"
            ),
            "bare name must get the quay.io/biocontainers fallback: {cmd}"
        );
    }

    #[test]
    fn docker_setup_command_has_no_fallback_for_registry_qualified_specs() {
        let backend = DockerBackend;
        // Explicit registries must never be shadowed by a fallback.
        let cmd = backend
            .setup_command("quay.io/nf-core/cellranger:7.1.0")
            .unwrap();
        assert_eq!(
            cmd.matches("docker pull").count(),
            1,
            "explicit quay spec must not get a second (fallback) pull: {cmd}"
        );
        assert!(
            cmd.ends_with("docker pull 'quay.io/nf-core/cellranger:7.1.0'"),
            "explicit quay spec must be pulled verbatim: {cmd}"
        );
        // Local registries (host:port) and multi-segment paths also stay verbatim.
        let cmd = backend
            .setup_command("localhost:5000/team/tool:1.0")
            .unwrap();
        assert!(
            !cmd.contains("quay.io/biocontainers"),
            "local registry: {cmd}"
        );
        let cmd = backend
            .setup_command("docker.io/library/ubuntu:22.04")
            .unwrap();
        assert!(
            !cmd.contains("quay.io/biocontainers"),
            "docker.io explicit: {cmd}"
        );
    }

    /// A scratch directory the bind-mount logic is allowed to mount: the
    /// default temp root (/var/folders on macOS, /tmp on Linux) sits under
    /// one of the protected prefixes, so these tests need somewhere else.
    fn mountable_scratch_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("oxo-bind-test")
            .tempdir_in(std::env::current_dir().unwrap())
            .unwrap()
    }

    #[test]
    fn docker_wrap_mounts_external_absolute_paths() {
        // Absolute inputs outside the workdir are invisible inside the
        // container — only the workdir is bind-mounted. validate steers
        // users to `[config]` absolute paths, so the wrapper must carry
        // them (read-only: the container is a consumer of these files).
        let dir = mountable_scratch_dir();
        let reference = dir.path().join("hg38.fa");
        std::fs::write(&reference, b"ACGT").unwrap();
        let reference = reference.display().to_string();
        let workdir = mountable_scratch_dir();

        let wrapped = DockerBackend
            .wrap_command(
                &format!("bwa mem {reference} reads.fq > out.sam"),
                "quay.io/biocontainers/bwa:0.7.17",
                None,
                workdir.path(),
            )
            .unwrap();
        assert!(
            wrapped.contains(&format!(" -v '{reference}':'{reference}':ro ")),
            "the referenced absolute input must be bind-mounted read-only: {wrapped}"
        );
    }

    #[test]
    fn docker_wrap_does_not_remount_paths_inside_the_workdir() {
        let dir = mountable_scratch_dir();
        let inner = dir.path().join("reads.fq");
        std::fs::write(&inner, b"ACGT").unwrap();
        let inner = inner.display().to_string();

        let wrapped = DockerBackend
            .wrap_command(&format!("cat {inner}"), "ubuntu:24.04", None, dir.path())
            .unwrap();
        assert!(
            !wrapped.contains(":ro"),
            "workdir contents are already visible through the rw workdir mount: {wrapped}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn docker_wrap_mounts_alternate_symlink_spelling_paths() {
        // Issue #1637 re-review: the wrapper mounts the workdir at its
        // authored lexical path, so a command path naming the same directory
        // through the canonical spelling must get its own read-only bind or
        // it is unreachable inside the container (and vice versa).
        let dir = mountable_scratch_dir();
        let real = dir.path().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let inner = real.join("reads.fq");
        std::fs::write(&inner, b"ACGT").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink("real", &link).unwrap();
        let link_inner = link.join("reads.fq");

        let canonical_wrapped = DockerBackend
            .wrap_command(
                &format!("cat {}", inner.display()),
                "ubuntu:24.04",
                None,
                &link,
            )
            .unwrap();
        assert!(
            canonical_wrapped.contains(&format!("-v '{}':'{}'", link.display(), link.display())),
            "workdir must mount at its lexical path: {canonical_wrapped}"
        );
        assert!(
            canonical_wrapped.contains(&format!(
                " -v '{}':'{}':ro ",
                inner.display(),
                inner.display()
            )),
            "canonical-spelling input must be bind-mounted read-only: {canonical_wrapped}"
        );

        let lexical_in_link_wrapped = DockerBackend
            .wrap_command(
                &format!("cat {}", link_inner.display()),
                "ubuntu:24.04",
                None,
                &link,
            )
            .unwrap();
        assert!(
            !lexical_in_link_wrapped.contains(":ro"),
            "literal path under the mounted lexical workdir is already visible: {lexical_in_link_wrapped}"
        );

        let lexical_wrapped = DockerBackend
            .wrap_command(
                &format!("cat {}", link_inner.display()),
                "ubuntu:24.04",
                None,
                &real,
            )
            .unwrap();
        assert!(
            lexical_wrapped.contains(&format!("-v '{}':'{}'", real.display(), real.display())),
            "workdir must mount at its canonical path: {lexical_wrapped}"
        );
        assert!(
            lexical_wrapped.contains(&format!(
                " -v '{}':'{}':ro ",
                link_inner.display(),
                link_inner.display()
            )),
            "lexical-spelling input must be bind-mounted read-only: {lexical_wrapped}"
        );
    }

    #[test]
    fn docker_wrap_skips_system_pseudo_and_missing_paths() {
        // Mounting a toolchain or kernel path shadows what the container
        // needs to run; mounting a nonexistent host path makes docker
        // create an empty directory there. All three must be left alone.
        let workdir = mountable_scratch_dir();
        let wrapped = DockerBackend
            .wrap_command(
                "/usr/bin/env samtools view /dev/null 2>/tmp/oxo-nope/x || /oxo-does-not-exist/x",
                "ubuntu:24.04",
                None,
                workdir.path(),
            )
            .unwrap();
        assert!(!wrapped.contains(":ro"), "{wrapped}");
    }

    #[test]
    fn docker_wrap_mounts_a_repeated_external_path_once() {
        let dir = mountable_scratch_dir();
        let db = dir.path().join("blast.db");
        std::fs::write(&db, b"x").unwrap();
        let db = db.display().to_string();
        let workdir = mountable_scratch_dir();

        let wrapped = DockerBackend
            .wrap_command(
                &format!("blastp -db {db} -query a.fa; blastn -db {db} -query b.fa"),
                "ubuntu:24.04",
                None,
                workdir.path(),
            )
            .unwrap();
        assert_eq!(
            wrapped.matches(&format!("-v '{db}':'{db}':ro")).count(),
            1,
            "one mount per distinct path: {wrapped}"
        );
    }

    #[test]
    fn docker_wrap_does_not_mount_shell_syntax_residue_as_root() {
        // The chipseq workflow's engine-version probe uses the sed idiom
        // `sed 's/^oxo-flow //'`; word-splitting the raw command yields a
        // standalone `//` token that stat()s as root and used to be
        // bind-mounted as `-v '//':'//':ro`, which the daemon rejects
        // ("destination can't be '/'") and so killed the whole rule.
        let workdir = mountable_scratch_dir();
        let wrapped = DockerBackend
            .wrap_command(
                "oxo-flow --version | sed 's/^oxo-flow //' > ver.txt",
                "ubuntu:24.04",
                None,
                workdir.path(),
            )
            .unwrap();
        assert!(
            !wrapped.contains("'//'"),
            "shell-residue tokens must not become mounts: {wrapped}"
        );
    }

    #[test]
    fn docker_wrap_adds_cpus_for_multi_thread_rules() {
        // Export parity: `export -f docker` renders --cpus, so the run path
        // must too (threads == 1 is the documented "unset" sentinel).
        let threads = crate::rule::Resources {
            threads: 4,
            ..Default::default()
        };
        let wrapped = DockerBackend
            .wrap_command(
                "echo hi",
                "ubuntu:24.04",
                Some(&threads),
                std::path::Path::new("/tmp/oxo-cpus"),
            )
            .unwrap();
        assert!(wrapped.contains(" --cpus 4 "), "{wrapped}");

        let unset = crate::rule::Resources::default();
        let wrapped = DockerBackend
            .wrap_command(
                "echo hi",
                "ubuntu:24.04",
                Some(&unset),
                std::path::Path::new("/tmp/oxo-cpus"),
            )
            .unwrap();
        assert!(
            !wrapped.contains("--cpus"),
            "threads=1 means unset: {wrapped}"
        );
    }

    #[test]
    fn docker_teardown_is_noop() {
        let backend = DockerBackend;
        assert!(
            backend
                .teardown_command("biocontainers/bwa:0.7.17")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn docker_cache_key() {
        let backend = DockerBackend;
        assert_eq!(
            backend.cache_key("biocontainers/bwa:0.7.17"),
            "docker:biocontainers/bwa:0.7.17"
        );
    }

    #[test]
    fn docker_daemon_probe_requires_nonempty_server_version() {
        // Issue #1632: Docker 26.1.3 exits 0 with empty stdout when the
        // daemon socket is permission-denied; exit status alone is not proof
        // of a reachable daemon.
        assert!(docker_daemon_probe_reachable(true, b"26.1.3\n"));
        assert!(docker_daemon_probe_reachable(true, b" 26.1.3 "));
        assert!(!docker_daemon_probe_reachable(true, b""));
        assert!(!docker_daemon_probe_reachable(true, b"\n"));
        assert!(!docker_daemon_probe_reachable(true, b" \t\r\n"));
        assert!(!docker_daemon_probe_reachable(false, b"26.1.3\n"));
        assert!(!docker_daemon_probe_reachable(true, &[0xff, 0xfe]));
    }

    #[cfg(unix)]
    #[test]
    fn docker_availability_requires_cli_and_nonempty_daemon_version() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let fake_docker = |name: &str, script: &str| {
            let sub = dir.path().join(name);
            std::fs::create_dir_all(&sub).unwrap();
            let path = sub.join("docker");
            std::fs::write(&path, script).unwrap();
            let mut perms = std::fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&path, perms).unwrap();
            path
        };

        // rc=0 + non-empty ServerVersion → available.
        let reachable = fake_docker(
            "reachable",
            "#!/bin/sh\ncase \"$1\" in\n  --version) echo 'Docker version 26.1.3' ;;\n  info) echo '26.1.3' ;;\nesac\nexit 0\n",
        );
        assert!(docker_backend_available_from(&reachable));

        // rc=0 + empty stdout (Docker 26.1.3 permission-denied socket) →
        // unavailable.
        let empty = fake_docker(
            "empty",
            "#!/bin/sh\ncase \"$1\" in\n  --version) echo 'Docker version 26.1.3' ;;\n  info) : ;;\nesac\nexit 0\n",
        );
        assert!(!docker_backend_available_from(&empty));

        // rc=0 + whitespace-only stdout → unavailable.
        let whitespace = fake_docker(
            "whitespace",
            "#!/bin/sh\ncase \"$1\" in\n  --version) echo 'Docker version 26.1.3' ;;\n  info) printf '  \\n\\t\\n' ;;\nesac\nexit 0\n",
        );
        assert!(!docker_backend_available_from(&whitespace));

        // rc!=0 even with a version on stdout → unavailable.
        let failed = fake_docker(
            "failed",
            "#!/bin/sh\ncase \"$1\" in\n  --version) echo 'Docker version 26.1.3' ;;\n  info) echo '26.1.3'; exit 1 ;;\nesac\nexit 0\n",
        );
        assert!(!docker_backend_available_from(&failed));

        // A failing CLI probe is unavailable regardless of the daemon probe.
        let cli_missing = fake_docker(
            "cli-missing",
            "#!/bin/sh\nif [ \"$1\" = \"info\" ]; then echo '26.1.3'; exit 0; fi\nexit 1\n",
        );
        assert!(!docker_backend_available_from(&cli_missing));

        // Missing binary → unavailable.
        assert!(!docker_backend_available_from(
            &dir.path().join("does-not-exist")
        ));
    }

    // ── SingularityBackend ─────────────────────────────────────────

    #[test]
    fn singularity_wrap_command() {
        let backend = SingularityBackend::new();
        let result = backend
            .wrap_command(
                "samtools sort input.bam",
                "image.sif",
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        assert!(result.contains(" exec "));
        assert!(!result.contains("--memory"));
        assert!(result.contains("image.sif"));
    }

    #[test]
    fn singularity_setup_command() {
        let backend = SingularityBackend::new();
        let cmd = backend.setup_command("docker://ubuntu:22.04").unwrap();
        assert!(cmd.contains(r#" pull "$IMG" docker://ubuntu:22.04"#));
        // inspect-first guard for the SIF naming, computed at build time by
        // the shared helper (issue #1600)
        assert!(cmd.starts_with("case 'docker://ubuntu:22.04' in *://*)"));
        assert!(cmd.contains("IMG='ubuntu_22.04.sif'"));
        assert!(cmd.contains("[ -f \"$IMG\" ] || "));
        assert!(!cmd.contains("sed '"), "no runtime SIF-name sed: {cmd}");
    }

    #[test]
    fn singularity_setup_https_uri_derives_final_segment_without_double_sif() {
        let backend = SingularityBackend::new();
        let cmd = backend
            .setup_command("https://example.com/images/foo.sif")
            .unwrap();
        // The derived name is the final URI segment — `foo.sif`, not
        // `foo.sif.sif`: the old unconditional `.sif` append made the
        // existence guard look for the wrong artifact, so every rule
        // re-pulled (issue #136).
        assert!(
            cmd.contains("IMG='foo.sif'"),
            "the URI arm must derive the name from the spec: {cmd}"
        );
        assert!(
            !cmd.contains("foo.sif.sif"),
            "a final segment already ending in .sif must not get a second .sif: {cmd}"
        );
        assert!(cmd.contains("[ -f \"$IMG\" ] || "));
    }

    #[test]
    fn singularity_setup_pulls_into_the_derived_artifact_name() {
        // %-encoded HTTP URIs (issue #185): apptainer writes the URI's
        // raw final segment (delly%3A1.7.2--h4d20210_0, no .sif) when
        // pulling without an output argument, so the derived-name
        // existence guard never matches and a second rule re-pulls —
        // and apptainer refuses to overwrite the stale artifact, killing
        // the run (live: clindet SV_delly_mini on tx-ubuntu). The pull
        // must write into the shared derived name explicitly so check and
        // artifact agree.
        let backend = SingularityBackend::new();
        let cmd = backend
            .setup_command("https://depot.galaxyproject.org/singularity/delly%3A1.7.2--h4d20210_0")
            .unwrap();
        assert!(
            cmd.contains("IMG='delly_1.7.2--h4d20210_0.sif'")
                && cmd.contains(r#"[ -f "$IMG" ] || "#)
                && cmd.contains(r#" pull "$IMG" https://depot.galaxyproject.org/singularity/delly%3A1.7.2--h4d20210_0"#),
            "the pull must write into the derived $IMG name: {cmd}"
        );
    }

    #[test]
    fn singularity_setup_decodes_uri_encoded_colons_before_img_naming() {
        // %3A-encoded colons must be decoded before the colon-to-underscore
        // substitution, or the derived IMG name never matches the file a
        // previous pull produced and every rule re-pulls (issue #162 —
        // live evidence: clindet's lofreq URI on tx-ubuntu).
        let backend = SingularityBackend::new();
        let cmd = backend
            .setup_command("docker://quay.io/biocontainers/tool%3A1.2.3--h1a2b3c4")
            .unwrap();
        assert!(
            cmd.contains("IMG='tool_1.2.3--h1a2b3c4.sif'"),
            "the URI arm must decode %3A before the colon substitution: {cmd}"
        );
    }

    #[test]
    fn singularity_setup_local_sif_needs_no_pull() {
        let backend = SingularityBackend::new();
        let cmd = backend
            .setup_command("/data/images/bwa_0.7.17.sif")
            .unwrap();
        // A local SIF is already deployed: the local branch is an
        // existence check with a clear failure for the missing case —
        // pull only ever appears in the URI arm of the case.
        assert!(cmd.contains("case '/data/images/bwa_0.7.17.sif' in"));
        assert!(cmd.contains("*) [ -f '/data/images/bwa_0.7.17.sif' ] ||"));
        assert!(cmd.contains("neither a pull URI nor an existing file"));
        assert!(cmd.contains("IMG='bwa_0.7.17.sif'"));
    }

    #[test]
    fn singularity_setup_escapes_quoted_local_path() {
        // Backend boundary: a local SIF path with a `'` must not close the
        // case word / `[ -f ]` test early (E016 rejects quotes at workflow
        // level; the builder is the last line of defense).
        let backend = SingularityBackend::new();
        let evil = "/data/images/bw'; touch pwn; #.sif";
        let cmd = backend.setup_command(evil).unwrap();
        let escaped = evil.replace('\'', "'\\''");
        assert!(
            cmd.contains(&format!("case '{escaped}' in")),
            "case word must be escaped: {cmd}"
        );
        assert!(
            cmd.contains(&format!("[ -f '{escaped}' ]")),
            "existence test must be escaped: {cmd}"
        );
        assert!(
            !cmd.contains(evil),
            "raw spec must never reach the shell: {cmd}"
        );
    }

    #[test]
    fn singularity_sif_name_derives_pull_artifact_names() {
        assert_eq!(
            singularity_sif_name("docker://ubuntu:22.04").as_deref(),
            Some("ubuntu_22.04.sif")
        );
        assert_eq!(
            singularity_sif_name("https://example.com/images/foo.sif").as_deref(),
            Some("foo.sif")
        );
        assert_eq!(
            singularity_sif_name(
                "https://depot.galaxyproject.org/singularity/delly%3A1.7.2--h4d20210_0"
            )
            .as_deref(),
            Some("delly_1.7.2--h4d20210_0.sif")
        );
        assert_eq!(
            singularity_sif_name("docker://quay.io/biocontainers/tool%3A1.2.3--h1a2b3c4")
                .as_deref(),
            Some("tool_1.2.3--h1a2b3c4.sif")
        );
        assert_eq!(
            singularity_sif_name("docker://quay.io/x/tool%3atag").as_deref(),
            Some("tool_tag.sif")
        );
        assert_eq!(singularity_sif_name("docker://"), None);
        assert_eq!(
            singularity_sif_name("image.sif").as_deref(),
            Some("image.sif")
        );
    }

    #[test]
    fn resolve_singularity_target_handles_local_cache_mapping_and_errors() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let empty = std::collections::BTreeMap::new();

        // Local paths (no `://`) are not resolved — used as-is.
        assert!(
            resolve_singularity_target("image.sif", &cache, &empty)
                .unwrap()
                .is_none()
        );
        assert!(
            resolve_singularity_target("/data/images/image.sif", &cache, &empty)
                .unwrap()
                .is_none()
        );

        // Cache hit: an existing derived SIF is accepted without a pull.
        let cached = cache.join("tool_1.2.3.sif");
        std::fs::write(&cached, "sif").unwrap();
        let hit = resolve_singularity_target(
            "docker://quay.io/biocontainers/tool%3A1.2.3",
            &cache,
            &empty,
        )
        .unwrap()
        .expect("pull URI resolves");
        assert_eq!(hit.path, cached);
        assert_eq!(hit.pull_uri, None);
        assert!(!hit.from_mapping);
        assert_eq!(
            hit.source_spec,
            "docker://quay.io/biocontainers/tool%3A1.2.3"
        );

        // Cache miss rewrites through the box's registry mirrors and asks
        // for a pull.
        let miss = resolve_singularity_target_with(
            "docker://quay.io/biocontainers/missing:1.0",
            &cache,
            &empty,
            Some("docker.io=m.example.com;quay.io=m-quay.example.com"),
            &mut SingularitySifMemo::default(),
        )
        .unwrap()
        .expect("pull URI resolves");
        assert_eq!(miss.path, cache.join("missing_1.0.sif"));
        assert_eq!(
            miss.pull_uri.as_deref(),
            Some("docker://m-quay.example.com/biocontainers/missing:1.0")
        );
        assert!(!miss.from_mapping);
        assert_eq!(
            miss.source_spec,
            "docker://quay.io/biocontainers/missing:1.0"
        );

        // Review finding 9: mirror rewrite end-to-end for a simple host map.
        let mirrored = resolve_singularity_target_with(
            "docker://quay.io/x/tool:1",
            &cache,
            &empty,
            Some("quay.io=mirror.example"),
            &mut SingularitySifMemo::default(),
        )
        .unwrap()
        .expect("pull URI resolves");
        assert_eq!(
            mirrored.pull_uri.as_deref(),
            Some("docker://mirror.example/x/tool:1")
        );
        assert_eq!(mirrored.source_spec, "docker://quay.io/x/tool:1");

        // Mapping wins over both the cache file and a pull.
        let mapped_file = dir.path().join("site-staged.sif");
        std::fs::write(&mapped_file, "sif").unwrap();
        let mapping = std::collections::BTreeMap::from([(
            "docker://quay.io/biocontainers/tool%3A1.2.3".to_string(),
            mapped_file.display().to_string(),
        )]);
        let mapped = resolve_singularity_target(
            "docker://quay.io/biocontainers/tool%3A1.2.3",
            &cache,
            &mapping,
        )
        .unwrap()
        .expect("mapped URI resolves");
        assert_eq!(mapped.path, mapped_file);
        assert_eq!(mapped.pull_uri, None);
        assert!(mapped.from_mapping);
        assert_eq!(
            mapped.source_spec,
            "docker://quay.io/biocontainers/tool%3A1.2.3"
        );

        // Missing mapped file fails closed, naming the entry and path.
        let missing_map = std::collections::BTreeMap::from([(
            "docker://x/y:1".to_string(),
            dir.path().join("absent.sif").display().to_string(),
        )]);
        let err = resolve_singularity_target("docker://x/y:1", &cache, &missing_map)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("docker://x/y:1") && err.contains("absent.sif"),
            "{err}"
        );

        // Relative mapping path rejected.
        let relative = std::collections::BTreeMap::from([(
            "docker://x/y:1".to_string(),
            "images/y.sif".to_string(),
        )]);
        let err = resolve_singularity_target("docker://x/y:1", &cache, &relative)
            .unwrap_err()
            .to_string();
        assert!(err.contains("absolute"), "{err}");

        // Unsafe URI rejected at the backend boundary.
        let err = resolve_singularity_target("docker://evil;rm", &cache, &empty)
            .unwrap_err()
            .to_string();
        assert!(err.contains("shell-unsafe"), "{err}");
    }

    fn write_test_source_record(sif: &std::path::Path, source: &str) {
        let sif_sha256 = singularity_sif_sha256(sif).unwrap();
        let sif_size = std::fs::metadata(sif).unwrap().len();
        write_singularity_source_record(
            sif,
            &SingularitySourceRecord {
                source: source.to_string(),
                sif_size,
                sif_sha256,
            },
        )
        .unwrap();
    }

    #[test]
    fn resolve_singularity_target_enforces_source_record_lock() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let empty = std::collections::BTreeMap::new();
        let spec = "docker://quay.io/x/tool:1.0";
        let sif = cache.join("tool_1.0.sif");
        std::fs::write(&sif, "good-sif-bytes").unwrap();

        // Matching sidecar (source + size + SHA-256) is accepted.
        write_test_source_record(&sif, spec);
        let hit = resolve_singularity_target(spec, &cache, &empty)
            .unwrap()
            .expect("locked cache hit resolves");
        assert_eq!(hit.path, sif);
        assert_eq!(hit.pull_uri, None);
        assert_eq!(hit.source_spec, spec);
        assert!(singularity_sif_sidecar_path(&sif).is_file());

        // Source mismatch: another URI derived the same file name.
        write_test_source_record(&sif, "docker://quay.io/other/tool:1.0");
        let err = resolve_singularity_target(spec, &cache, &empty)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("docker://quay.io/other/tool:1.0")
                && err.contains(spec)
                && err.contains("tool_1.0.sif"),
            "{err}"
        );

        // Size mismatch (tamper bytes after writing a matching record).
        std::fs::write(&sif, "good-sif-bytes").unwrap();
        write_test_source_record(&sif, spec);
        std::fs::write(&sif, "tampered-longer-bytes").unwrap();
        let err = resolve_singularity_target(spec, &cache, &empty)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("size mismatch") && err.contains("remove"),
            "{err}"
        );

        // Same-size SHA-256 mismatch.
        std::fs::write(&sif, "0123456789abcde").unwrap();
        write_test_source_record(&sif, spec);
        std::fs::write(&sif, "fedcba987654321").unwrap();
        let err = resolve_singularity_target(spec, &cache, &empty)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("SHA-256 mismatch") && err.contains("remove"),
            "{err}"
        );

        // Corrupt sidecar is rejected rather than ignored.
        std::fs::write(&sif, "good-sif-bytes").unwrap();
        std::fs::write(singularity_sif_sidecar_path(&sif), "{not json").unwrap();
        let err = resolve_singularity_target(spec, &cache, &empty)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("corrupt") && err.contains("source.json") && err.contains("remove"),
            "{err}"
        );

        // Pre-staged SIF with no sidecar is accepted.
        std::fs::remove_file(singularity_sif_sidecar_path(&sif)).unwrap();
        let hit = resolve_singularity_target(spec, &cache, &empty)
            .unwrap()
            .expect("pre-staged SIF resolves");
        assert_eq!(hit.pull_uri, None);
    }

    #[test]
    fn singularity_sif_memo_verifies_each_path_spec_once() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let empty = std::collections::BTreeMap::new();
        let spec = "docker://quay.io/x/memo:1";
        let sif = cache.join("memo_1.sif");
        std::fs::write(&sif, "good-sif-bytes").unwrap();
        write_test_source_record(&sif, spec);

        let mut memo = SingularitySifMemo::default();
        let first = resolve_singularity_target_with(spec, &cache, &empty, None, &mut memo)
            .unwrap()
            .expect("first resolve verifies and succeeds");
        assert_eq!(first.path, sif);
        assert_eq!(memo.verified.get(&sif).map(String::as_str), Some(spec));

        // Tamper the file between calls: the memoized second call skips
        // verification (no hashing) and still succeeds, while a fresh memo
        // rejects the tampered bytes.
        std::fs::write(&sif, "tampered-bytes").unwrap();
        let second = resolve_singularity_target_with(spec, &cache, &empty, None, &mut memo)
            .unwrap()
            .expect("memoized second resolve skips re-hashing");
        assert_eq!(second.path, sif);
        let err = resolve_singularity_target_with(
            spec,
            &cache,
            &empty,
            None,
            &mut SingularitySifMemo::default(),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("mismatch"), "{err}");
    }

    #[cfg(unix)]
    fn fake_singularity_script(dir: &std::path::Path, name: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.display().to_string()
    }

    #[cfg(unix)]
    #[test]
    fn pull_singularity_sif_publishes_atomically_and_cleans_up_failures() {
        let dir = tempfile::tempdir().unwrap();
        let declared = "docker://example.com/tool:1.0";
        let target = SingularitySifTarget {
            path: dir.path().join("cache").join("tool_1.0.sif"),
            pull_uri: Some("docker://mirror.example/tool:1.0".to_string()),
            from_mapping: false,
            source_spec: declared.to_string(),
        };
        // Fake binary: `pull --force <tmp> <uri>` writes the destination (`$3`).
        let ok_bin = fake_singularity_script(
            dir.path(),
            "fake-singularity-ok",
            r#"[ "$2" = "--force" ] || { echo 'missing --force' >&2; exit 9; }
printf 'sif-bytes' > "$3""#,
        );
        assert!(pull_singularity_sif(&ok_bin, &target, false).unwrap());
        assert_eq!(std::fs::read_to_string(&target.path).unwrap(), "sif-bytes");
        let sidecar_path = singularity_sif_sidecar_path(&target.path);
        assert!(sidecar_path.is_file(), "source sidecar must be published");
        let sidecar: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&sidecar_path).unwrap()).unwrap();
        assert_eq!(sidecar["source"], declared, "declared spec, not pull_uri");
        assert_eq!(sidecar["sif_size"], 9);
        assert_eq!(
            sidecar["sif_sha256"],
            singularity_sif_sha256(&target.path).unwrap()
        );
        let leftovers: Vec<_> = std::fs::read_dir(target.path.parent().unwrap())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );

        // dry-run never pulls and reports false even with a pull_uri.
        let dry_target = SingularitySifTarget {
            path: dir.path().join("cache").join("dry.sif"),
            pull_uri: Some("docker://example.com/dry:1".to_string()),
            from_mapping: false,
            source_spec: "docker://example.com/dry:1".to_string(),
        };
        assert!(!pull_singularity_sif(&ok_bin, &dry_target, true).unwrap());
        assert!(!dry_target.path.exists());
        assert!(!singularity_sif_sidecar_path(&dry_target.path).exists());
        // No pull_uri -> nothing to do.
        let mapped = SingularitySifTarget {
            pull_uri: None,
            ..target.clone()
        };
        assert!(!pull_singularity_sif(&ok_bin, &mapped, false).unwrap());

        // Failing pull: error carries exit code, stderr tail and the
        // pre-stage/mapping hint; the temp file is cleaned up.
        let fail_bin = fake_singularity_script(
            dir.path(),
            "fake-singularity-fail",
            "echo 'registry unreachable' >&2; exit 3",
        );
        let fail_target = SingularitySifTarget {
            path: dir.path().join("cache").join("fail.sif"),
            pull_uri: Some("docker://example.com/fail:1".to_string()),
            from_mapping: false,
            source_spec: "docker://example.com/fail:1".to_string(),
        };
        let err = pull_singularity_sif(&fail_bin, &fail_target, false)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("registry unreachable")
                && err.contains("exit 3")
                && err.contains("singularity_sifs")
                && err.contains("pre-stage"),
            "{err}"
        );
        assert!(!fail_target.path.exists());
        let leftovers: Vec<_> = std::fs::read_dir(fail_target.path.parent().unwrap())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains("fail.sif"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "failed pull must clean up its temp file: {leftovers:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn pull_overwrites_dangling_sidecar_and_fresh_resolution_verifies() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let spec = "docker://example.com/dangling:1";
        let sif = cache.join("dangling_1.sif");
        // Crash artifact: stale sidecar present, SIF absent.
        std::fs::write(
            singularity_sif_sidecar_path(&sif),
            r#"{"source":"docker://old/x:1","sif_size":1,"sif_sha256":"00"}"#,
        )
        .unwrap();
        let empty = std::collections::BTreeMap::new();
        let mut memo = SingularitySifMemo::default();
        let target = resolve_singularity_target_with(spec, &cache, &empty, None, &mut memo)
            .unwrap()
            .expect("missing SIF ignores a dangling sidecar");
        assert_eq!(target.path, sif);
        assert!(target.pull_uri.is_some());

        let bin = fake_singularity_script(
            dir.path(),
            "fake-singularity-dangling",
            r#"printf 'fresh-sif' > "$3""#,
        );
        assert!(pull_singularity_sif(&bin, &target, false).unwrap());
        assert_eq!(std::fs::read_to_string(&sif).unwrap(), "fresh-sif");
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(singularity_sif_sidecar_path(&sif)).unwrap())
                .unwrap();
        assert_eq!(record["source"], spec);
        assert_eq!(record["sif_size"], 9);
        assert_eq!(record["sif_sha256"], singularity_sif_sha256(&sif).unwrap());
        // A fresh resolution accepts the rewritten SIF + sidecar.
        let hit = resolve_singularity_target(spec, &cache, &empty)
            .unwrap()
            .expect("fresh resolution verifies the rewritten cache entry");
        assert_eq!(hit.path, sif);
        assert_eq!(hit.pull_uri, None);
    }

    #[cfg(unix)]
    #[test]
    fn pull_sidecar_failure_never_deletes_existing_target_or_leaves_temp() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("env-cache");
        std::fs::create_dir_all(&cache).unwrap();
        let sif = cache.join("existing.sif");
        std::fs::write(&sif, "existing-bytes").unwrap();
        // A directory at the sidecar path makes the atomic sidecar rename fail.
        let sidecar_dir = singularity_sif_sidecar_path(&sif);
        std::fs::create_dir_all(&sidecar_dir).unwrap();
        std::fs::write(sidecar_dir.join("blocker"), "x").unwrap();
        let target = SingularitySifTarget {
            path: sif.clone(),
            pull_uri: Some("docker://example.com/existing:1".to_string()),
            from_mapping: false,
            source_spec: "docker://example.com/existing:1".to_string(),
        };
        let bin = fake_singularity_script(
            dir.path(),
            "fake-singularity-sidecar-fail",
            "printf 'new-bytes' > \"$3\"",
        );
        let err = pull_singularity_sif(&bin, &target, false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("source record"), "{err}");
        assert_eq!(
            std::fs::read_to_string(&sif).unwrap(),
            "existing-bytes",
            "a sidecar failure must never delete target.path"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&cache)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn pull_singularity_sif_missing_binary_is_actionable() {
        let dir = tempfile::tempdir().unwrap();
        let target = SingularitySifTarget {
            path: dir.path().join("x.sif"),
            pull_uri: Some("docker://example.com/x:1".to_string()),
            from_mapping: false,
            source_spec: "docker://example.com/x:1".to_string(),
        };
        let err = pull_singularity_sif(
            "oxo-flow-definitely-missing-singularity-binary",
            &target,
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("oxo-flow-definitely-missing-singularity-binary"),
            "{err}"
        );
        assert!(
            err.contains("singularity_sifs") && err.contains("pre-stage"),
            "the missing-binary error must offer the pre-stage/mapping escape hatch: {err}"
        );
    }

    #[test]
    fn rewrite_singularity_wrapper_spec_swaps_only_the_spec_fragment() {
        let spec = "docker://quay.io/biocontainers/bwa:0.7.17";
        let backend = SingularityBackend::new();
        let wrapper = backend
            .wrap_command_with_mirrors("bwa mem ref.fa", spec, std::path::Path::new("/work"), None)
            .unwrap();
        let resolved = std::path::Path::new("/shared/sifs/bwa_0.7.17.sif");
        let rewritten =
            rewrite_singularity_wrapper_spec_with(&wrapper, spec, resolved, None).unwrap();
        assert!(
            rewritten.contains("'/shared/sifs/bwa_0.7.17.sif' sh -c '"),
            "{rewritten}"
        );
        assert!(
            !rewritten.contains(spec),
            "the registry URI must not survive in the wrapper: {rewritten}"
        );
        assert!(rewritten.contains("bwa mem ref.fa"), "{rewritten}");
        assert!(
            rewritten.contains("--bind '/work':'/work'"),
            "the bind mount must survive: {rewritten}"
        );

        // Review finding 9: the wrapper carries the MIRRORED spec when mirrors
        // are configured, and the rewrite matches that fragment. Both sides
        // use explicit mirrors so the test is independent of the process
        // environment's OXO_REGISTRY_MIRRORS.
        let mirrored_wrapper = backend
            .wrap_command_with_mirrors(
                "bwa mem ref.fa",
                spec,
                std::path::Path::new("/work"),
                Some("quay.io=mirror.example"),
            )
            .unwrap();
        assert!(mirrored_wrapper.contains("docker://mirror.example/biocontainers/bwa:0.7.17"));
        let mirrored = rewrite_singularity_wrapper_spec_with(
            &mirrored_wrapper,
            spec,
            resolved,
            Some("quay.io=mirror.example"),
        )
        .unwrap();
        assert!(
            mirrored.contains("'/shared/sifs/bwa_0.7.17.sif' sh -c '"),
            "{mirrored}"
        );
        assert!(
            !mirrored.contains("mirror.example"),
            "the mirrored URI must not survive in the wrapper: {mirrored}"
        );

        // Missing fragment fails closed instead of leaving the URI in place.
        let err = rewrite_singularity_wrapper_spec_with(
            "apptainer exec 'other.sif' sh -c 'echo hi'",
            "docker://quay.io/x/y:1",
            resolved,
            None,
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("cannot rewrite singularity wrapper"), "{err}");
    }

    #[test]
    fn singularity_teardown_is_noop() {
        let backend = SingularityBackend::new();
        assert!(backend.teardown_command("image.sif").unwrap().is_none());
    }

    #[test]
    fn singularity_cache_key() {
        let backend = SingularityBackend::new();
        assert_eq!(backend.cache_key("image.sif"), "singularity:image.sif");
    }

    // ── Registry mirror rewriting ────────────────────────────────────

    /// The image a cluster backend can render (issue #1388): docker specs
    /// verbatim, singularity `docker://` URIs reduced to the underlying
    /// image, and everything that names a file or another transport left
    /// un-renderable. The spec stays mirror-neutral — a mirrored transport
    /// ref is derived at render time, never stored as the identity.
    #[test]
    fn renderable_container_image_resolves_only_image_references() {
        let docker = EnvironmentSpec {
            docker: Some("biocontainers/bwa:0.7.17".to_string()),
            ..Default::default()
        };
        assert_eq!(
            renderable_container_image(&docker),
            Some(ContainerImageSpec {
                kind: "docker",
                spec: "biocontainers/bwa:0.7.17".to_string(),
            })
        );

        let singularity_uri = EnvironmentSpec {
            singularity: Some("docker://quay.io/biocontainers/bwa:0.7.17".to_string()),
            ..Default::default()
        };
        assert_eq!(
            renderable_container_image(&singularity_uri),
            Some(ContainerImageSpec {
                kind: "singularity",
                spec: "quay.io/biocontainers/bwa:0.7.17".to_string(),
            })
        );

        // A local SIF and any non-docker transport name no pullable image.
        for spec in [
            "/shared/containers/bwa-0.7.17.sif",
            "./bwa.sif",
            "library://sylabsed/examples/lolcow",
            "https://depot.galaxyproject.org/singularity/bwa%3A0.7.17",
            "docker://",
        ] {
            let env = EnvironmentSpec {
                singularity: Some(spec.to_string()),
                ..Default::default()
            };
            assert_eq!(
                renderable_container_image(&env),
                None,
                "{spec} must not be renderable as an image"
            );
        }

        // No container backend: conda/pixi/venv/system need an explicit bake.
        for env in [
            EnvironmentSpec {
                conda: Some("envs/align.yaml".to_string()),
                ..Default::default()
            },
            EnvironmentSpec {
                pixi: Some("pixi.toml".to_string()),
                ..Default::default()
            },
            EnvironmentSpec {
                venv: Some("venv/".to_string()),
                ..Default::default()
            },
            EnvironmentSpec::default(),
        ] {
            assert_eq!(renderable_container_image(&env), None, "{env:?}");
        }

        // The primary kind decides: a docker spec wins over a singularity one,
        // matching the wrapper the local executor would build.
        let both = EnvironmentSpec {
            docker: Some("ubuntu:22.04".to_string()),
            singularity: Some("docker://quay.io/x/y:1".to_string()),
            ..Default::default()
        };
        assert_eq!(
            renderable_container_image(&both).map(|image| image.spec),
            Some("ubuntu:22.04".to_string())
        );
    }

    #[test]
    fn mirrored_spec_rewrites_docker_uri_hosts() {
        let mirrors = Some(
            "docker.io=m.example.com;registry-1.docker.io=m.example.com;ghcr.io=m-ghcr.example.com;quay.io=m-quay.example.com",
        );
        assert_eq!(
            mirrored_spec_with("docker://uhrigs/arriba:2.4.0", mirrors),
            "docker://m.example.com/uhrigs/arriba:2.4.0"
        );
        assert_eq!(
            mirrored_spec_with("docker://registry-1.docker.io/uhrigs/arriba:2.4.0", mirrors),
            "docker://m.example.com/uhrigs/arriba:2.4.0"
        );
        assert_eq!(
            mirrored_spec_with("docker://ghcr.io/nf-core/tool:1.0", mirrors),
            "docker://m-ghcr.example.com/nf-core/tool:1.0"
        );
        assert_eq!(
            mirrored_spec_with("docker://quay.io/biocontainers/fastqc:0.12.1", mirrors),
            "docker://m-quay.example.com/biocontainers/fastqc:0.12.1"
        );
    }

    #[test]
    fn mirrored_spec_rewrites_registry_qualified_docker_specs() {
        let mirrors = Some("docker.io=m.example.com;ghcr.io=m-ghcr.example.com");
        assert_eq!(
            mirrored_spec_with("docker.io/uhrigs/arriba:2.4.0", mirrors),
            "m.example.com/uhrigs/arriba:2.4.0"
        );
        assert_eq!(
            mirrored_spec_with("ghcr.io/nf-core/tool:1.0", mirrors),
            "m-ghcr.example.com/nf-core/tool:1.0"
        );
        // Bare docker names are the docker.io namespace and follow its mapping.
        assert_eq!(
            mirrored_spec_with("biocontainers/fastqc:0.12.1", mirrors),
            "m.example.com/biocontainers/fastqc:0.12.1"
        );
    }

    #[test]
    fn mirrored_spec_leaves_unknown_hosts_and_disabled_config_alone() {
        let mirrors = Some("docker.io=m.example.com");
        assert_eq!(
            mirrored_spec_with("docker://docker.elastic.co/beats/filebeat:8.0", mirrors),
            "docker://docker.elastic.co/beats/filebeat:8.0"
        );
        assert_eq!(
            mirrored_spec_with("docker://quay.io/biocontainers/fastqc:0.12.1", None),
            "docker://quay.io/biocontainers/fastqc:0.12.1"
        );
        assert_eq!(
            mirrored_spec_with("docker://uhrigs/arriba:2.4.0", Some("")),
            "docker://uhrigs/arriba:2.4.0"
        );
        // Non-docker schemes pass through — their scheme prefix must never
        // be treated as a docker.io namespace (live: https depot URIs).
        assert_eq!(
            mirrored_spec_with(
                "https://depot.galaxyproject.org/singularity/gatk4%3A4.6.2.0--py310hdfd78af_1",
                mirrors
            ),
            "https://depot.galaxyproject.org/singularity/gatk4%3A4.6.2.0--py310hdfd78af_1"
        );
        assert_eq!(
            mirrored_spec_with("library://sylabsed/examples/lolcow", mirrors),
            "library://sylabsed/examples/lolcow"
        );
    }

    // ── VenvBackend ────────────────────────────────────────────────

    #[test]
    fn venv_setup_command() {
        let backend = VenvBackend;
        let cmd = backend.setup_command(".venv").unwrap();
        assert!(cmd.contains("python3 -m venv '.venv'"));
        assert!(cmd.contains("pip install -r requirements.txt"));
        // Setup runs under `sh` (process.rs), where `source` does not exist
        // — POSIX `.` is the activation builtin.
        assert!(
            !cmd.contains("source "),
            "setup must not use the bashism `source`: {cmd}"
        );
        assert!(cmd.contains(". '.venv'/bin/activate"));
    }

    #[test]
    fn venv_setup_with_requirements_installs_packages() {
        let dir = tempfile::tempdir().unwrap();
        let reqs = dir.path().join("requirements.txt");
        std::fs::write(&reqs, "numpy==1.26\n").unwrap();
        let cmd = VenvBackend
            .setup_command_with_reqs(".venv", Some(reqs.to_str().unwrap()))
            .unwrap();
        assert!(cmd.contains("python3 -m venv '.venv'"));
        assert!(
            cmd.contains(&format!("pip install -r {}", reqs.display())),
            "a present requirements file must be installed: {cmd}"
        );
    }

    #[test]
    fn venv_setup_missing_requirements_skips_pip() {
        // #1040: declaring `venv` on an existing environment without a
        // requirements file must not fail inside pip — create/reuse the
        // venv and warn instead.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("requirements.txt");
        let cmd = VenvBackend
            .setup_command_with_reqs(".venv", Some(missing.to_str().unwrap()))
            .unwrap();
        assert!(cmd.contains("python3 -m venv '.venv'"));
        assert!(cmd.contains(". '.venv'/bin/activate"));
        assert!(
            !cmd.contains("pip install"),
            "missing requirements must skip the install: {cmd}"
        );
    }

    #[test]
    fn venv_setup_unresolved_requirements_keeps_legacy_command() {
        // Unresolved spec (no workflow base): the shell's cwd decides the
        // default file — keep the historical command byte-identical.
        let cmd = VenvBackend.setup_command_with_reqs(".venv", None).unwrap();
        assert!(cmd.contains("pip install -r requirements.txt"));
    }

    #[test]
    fn venv_teardown_command() {
        let backend = VenvBackend;
        let cmd = backend.teardown_command(".venv").unwrap().unwrap();
        assert_eq!(cmd, "rm -rf '.venv'");
    }

    #[test]
    fn venv_teardown_rejects_absolute_path() {
        let backend = VenvBackend;
        assert!(backend.teardown_command("/usr").is_err());
    }

    #[test]
    fn venv_teardown_rejects_traversal() {
        let backend = VenvBackend;
        assert!(backend.teardown_command("../escape").is_err());
    }

    #[test]
    fn venv_cache_key() {
        let backend = VenvBackend;
        assert_eq!(backend.cache_key(".venv"), "venv:.venv");
        // A resolved, readable requirements file contributes its content
        // hash. The venv path alone never does — it names a directory, not
        // a file.
        let dir = tempfile::tempdir().unwrap();
        let reqs = dir.path().join("requirements.txt");
        std::fs::write(&reqs, "numpy==1.26\n").unwrap();
        let with_reqs = backend.cache_key_with_reqs(".venv", Some(reqs.to_str().unwrap()));
        assert!(
            with_reqs.starts_with("venv:.venv:") && with_reqs.len() > "venv:.venv:".len(),
            "requirements content must ride in the key: {with_reqs}"
        );
    }

    // ── PixiBackend ────────────────────────────────────────────────

    #[test]
    fn pixi_setup_command() {
        let backend = PixiBackend;
        // The workflow spec names the manifest FILE; -e (environment
        // name) fails whenever the manifest is not in the CWD.
        let cmd = backend.setup_command("envs/pixi.toml").unwrap();
        assert_eq!(cmd, "pixi install --manifest-path envs/pixi.toml");
    }

    #[test]
    fn pixi_setup_escapes_quoted_manifest_path() {
        // Backend boundary (see venv_setup_escapes_quoted_requirements_path).
        let backend = PixiBackend;
        let evil = "envs/pix'; touch pwn; #.toml";
        let cmd = backend.setup_command(evil).unwrap();
        let escaped = evil.replace('\'', "'\\''");
        assert!(
            cmd.contains(&escaped),
            "manifest path must be escaped: {cmd}"
        );
        assert!(
            !cmd.contains(evil),
            "raw manifest path must never reach the shell: {cmd}"
        );
    }

    #[test]
    fn pixi_wrap_escapes_quoted_manifest_path() {
        let backend = PixiBackend;
        let evil = "envs/pix'; rm -rf ~; #.toml";
        let cmd = backend.wrap_shell("python main.py", evil, false).unwrap();
        let escaped = evil.replace('\'', "'\\''");
        assert!(
            cmd.contains(&escaped),
            "manifest path must be escaped: {cmd}"
        );
        assert!(
            !cmd.contains(evil),
            "raw manifest path must never reach the shell: {cmd}"
        );
    }

    #[test]
    fn pixi_teardown_is_noop() {
        let backend = PixiBackend;
        assert!(backend.teardown_command("default").unwrap().is_none());
    }

    #[test]
    fn pixi_cache_key() {
        let backend = PixiBackend;
        assert_eq!(backend.cache_key("default"), "pixi:default");
    }

    #[test]
    fn pixi_cache_key_tracks_manifest_and_sibling_lock_content() {
        // Same #532 discipline as venv: the key must move when the manifest
        // is edited in place, and the sibling `pixi.lock` rides in the key
        // too — a lock re-pin changes what "the environment" means, so a
        // cached ready-env must not be reused across it.
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("pixi.toml");
        std::fs::write(&manifest, "[dependencies]\npython = \"3.12\"\n").unwrap();
        let spec = manifest.to_str().unwrap();
        let key = PixiBackend.cache_key(spec);

        std::fs::write(&manifest, "[dependencies]\npython = \"3.13\"\n").unwrap();
        assert_ne!(
            PixiBackend.cache_key(spec),
            key,
            "a manifest edit must change the cache key"
        );

        let lock = dir.path().join("pixi.lock");
        std::fs::write(&lock, "version: 1\n").unwrap();
        let key_with_lock = PixiBackend.cache_key(spec);
        assert_ne!(
            key_with_lock, key,
            "a lockfile that appears IS an environment change"
        );
        std::fs::write(&lock, "version: 6\n").unwrap();
        assert_ne!(
            PixiBackend.cache_key(spec),
            key_with_lock,
            "an in-place lock re-pin must change the cache key"
        );
    }

    // ── EnvironmentCache ───────────────────────────────────────────

    #[test]
    fn cache_initially_empty() {
        let cache = EnvironmentCache::new();
        assert!(!cache.is_ready("conda:envs/qc.yaml"));
    }

    #[test]
    fn cache_mark_and_query() {
        let mut cache = EnvironmentCache::new();
        cache.mark_ready("docker:ubuntu:22.04");
        assert!(cache.is_ready("docker:ubuntu:22.04"));
        assert!(!cache.is_ready("docker:alpine:3.18"));
    }

    #[test]
    fn cache_multiple_entries() {
        let mut cache = EnvironmentCache::new();
        cache.mark_ready("conda:envs/qc.yaml");
        cache.mark_ready("docker:ubuntu:22.04");
        cache.mark_ready("venv:.venv");
        assert!(cache.is_ready("conda:envs/qc.yaml"));
        assert!(cache.is_ready("docker:ubuntu:22.04"));
        assert!(cache.is_ready("venv:.venv"));
        assert!(!cache.is_ready("pixi:default"));
    }

    #[test]
    fn cache_idempotent_mark() {
        let mut cache = EnvironmentCache::new();
        cache.mark_ready("system");
        cache.mark_ready("system");
        assert!(cache.is_ready("system"));
    }

    #[test]
    fn cache_invalidate_removes_entry() {
        let mut cache = EnvironmentCache::new();
        cache.mark_ready("conda:envs/qc.yaml");
        cache.mark_ready("docker:ubuntu:22.04");
        cache.invalidate("conda:envs/qc.yaml");
        assert!(!cache.is_ready("conda:envs/qc.yaml"));
        assert!(cache.is_ready("docker:ubuntu:22.04"));
        // Invalidating an unknown key is a no-op, not an error.
        cache.invalidate("pixi:default");
    }

    // ── EnvironmentResolver ────────────────────────────────────────

    #[test]
    fn resolver_empty_spec_uses_system() {
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec::default();
        let result = resolver
            .wrap_command("echo test", &spec, None, std::path::Path::new("."))
            .unwrap();
        assert_eq!(result, "echo test");
    }

    #[test]
    fn resolver_docker_spec() {
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            docker: Some("ubuntu:22.04".to_string()),
            ..Default::default()
        };
        let result = resolver
            .wrap_command("echo test", &spec, None, std::path::Path::new("."))
            .unwrap();
        assert!(result.contains("docker run"));
        assert!(result.contains("ubuntu:22.04"));
    }

    #[test]
    fn resolver_available_backends() {
        let resolver = EnvironmentResolver::new();
        let available = resolver.available_backends();
        assert!(available.contains(&"system"));
    }

    // ── Resolved-backend-binary transparency (issue #433) ──────────

    #[test]
    fn resolved_backend_binary_covers_conda_family_when_available() {
        let resolver = EnvironmentResolver::new();
        let available = resolver.available_backends();
        // conda-family backends resolve to the concrete binary when the
        // backend is usable.
        if available.contains(&"mamba") {
            let bin = resolver.resolved_backend_binary("mamba").unwrap();
            assert!(
                matches!(bin.as_str(), "mamba" | "micromamba" | "conda"),
                "unexpected conda-family binary: {bin}"
            );
        }
        if available.contains(&"conda") {
            assert_eq!(
                resolver.resolved_backend_binary("conda").as_deref(),
                Some("conda")
            );
        }
        if available.contains(&"pixi") {
            assert_eq!(
                resolver.resolved_backend_binary("pixi").as_deref(),
                Some("pixi")
            );
        }
    }

    #[test]
    fn resolved_backend_binary_is_none_for_non_cli_backends() {
        let resolver = EnvironmentResolver::new();
        // docker/singularity/venv/modules and unknown names have no single
        // binary worth surfacing — None by design, regardless of availability.
        assert_eq!(resolver.resolved_backend_binary("docker"), None);
        assert_eq!(resolver.resolved_backend_binary("singularity"), None);
        assert_eq!(resolver.resolved_backend_binary("venv"), None);
        assert_eq!(resolver.resolved_backend_binary("modules"), None);
        assert_eq!(resolver.resolved_backend_binary("system"), None);
        assert_eq!(resolver.resolved_backend_binary("nonsense"), None);
    }

    #[test]
    fn resolved_backend_binary_none_when_backend_unavailable() {
        let resolver = EnvironmentResolver::new();
        let available = resolver.available_backends();
        // Whatever this machine lacks, an unavailable conda-family backend
        // must not fabricate a binary name.
        if !available.contains(&"mamba") {
            assert_eq!(resolver.resolved_backend_binary("mamba"), None);
        }
        if !available.contains(&"conda") {
            assert_eq!(resolver.resolved_backend_binary("conda"), None);
        }
        if !available.contains(&"pixi") {
            assert_eq!(resolver.resolved_backend_binary("pixi"), None);
        }
    }

    #[tokio::test]
    async fn resolver_cache_integration() {
        let resolver = EnvironmentResolver::new();
        let key = CondaBackend.cache_key("envs/qc.yaml");
        assert!(!resolver.cache_is_ready(&key).await);
        resolver.cache_mark_ready(&key).await;
        assert!(resolver.cache_is_ready(&key).await);
    }

    // ── Additional wrap_command tests ──────────────────────────────

    #[test]
    fn conda_wrap_command() {
        let backend = CondaBackend;
        let result = backend
            .wrap_command(
                "fastqc reads.fq",
                "envs/qc.yaml",
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        assert!(
            result.contains("conda run"),
            "expected 'conda run' in: {result}"
        );
        assert!(result.contains("fastqc reads.fq"));
    }

    #[test]
    fn mamba_backend_name() {
        let backend = MambaBackend::new();
        assert_eq!(backend.name(), "mamba");
    }

    #[test]
    fn mamba_wrap_command() {
        let backend = MambaBackend::new();
        let result = backend
            .wrap_command(
                "fastqc reads.fq",
                "envs/qc.yaml",
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        // Binary-dependent rendering (conda fallback interleaves
        // --no-capture-output), so assert on the detected binary + `-n`.
        assert!(
            result.contains(&format!("{} run", backend.binary)) && result.contains(" -n "),
            "expected '{binary} run … -n' in: {result}",
            binary = backend.binary
        );
        // Hybrid-box PATH guard (parity with CondaBackend): the env's own bin
        // must win over the host PATH regardless of which conda-family
        // binary was detected.
        assert!(
            result.contains("export PATH=\"$CONDA_PREFIX/bin:$PATH\""),
            "expected CONDA_PREFIX PATH re-export in: {result}"
        );
    }

    #[test]
    fn mamba_wrap_conda_fallback_adds_no_capture_output() {
        // On a mamba/micromamba-less box the backend falls back to conda;
        // the wrap must then carry conda's --no-capture-output EOF-park fix
        // (same as CondaBackend::wrap_command).
        let backend = MambaBackend {
            binary: "conda".to_string(),
        };
        let result = backend
            .wrap_command(
                "fastqc reads.fq",
                "envs/qc.yaml",
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        assert!(
            result.contains("conda run --no-capture-output -n"),
            "expected conda-fallback to add --no-capture-output: {result}"
        );
        assert!(result.contains("export PATH=\"$CONDA_PREFIX/bin:$PATH\""));
    }

    #[test]
    fn mamba_conda_fallback_keeps_mamba_logical_kind() {
        // The executable fallback is conda, but the selected backend is still
        // mamba. Environment-name diagnostics must name the logical backend,
        // not the executable that happens to implement it.
        let dir = tempfile::tempdir().unwrap();
        let evil = dir.path().join("evil.yaml");
        std::fs::write(&evil, "name: \"x'; touch /tmp/pwn; '\"\n").unwrap();
        let backend = MambaBackend {
            binary: "conda".to_string(),
        };
        assert!(matches!(
            backend.setup_command(evil.to_str().unwrap()),
            Err(OxoFlowError::Environment { kind, .. }) if kind == "mamba"
        ));
    }

    #[test]
    fn mamba_wrap_native_binary_omits_no_capture_output() {
        // Native mamba rejects --no-capture-output (conda >= 4.13 flag).
        let backend = MambaBackend {
            binary: "mamba".to_string(),
        };
        let result = backend
            .wrap_command("echo test", "envs/qc.yaml", None, std::path::Path::new("."))
            .unwrap();
        assert!(
            !result.contains("--no-capture-output"),
            "native mamba must not get conda's flag: {result}"
        );
        assert!(result.starts_with("mamba run -n"));
    }

    #[test]
    fn mamba_setup_command() {
        let backend = MambaBackend::new();
        let result = backend.setup_command("envs/qc.yaml").unwrap();
        assert!(result.contains("env create"));
        assert!(result.contains("env update"));
    }

    #[test]
    fn mamba_teardown_command() {
        let backend = MambaBackend::new();
        let result = backend.teardown_command("envs/qc.yaml").unwrap();
        assert!(result.unwrap().contains("env remove"));
    }

    #[test]
    fn conda_verify_command_checks_env_bin_directory() {
        let backend = CondaBackend;
        let cmd = backend.verify_command("envs/qc.yaml").unwrap().unwrap();
        assert!(cmd.contains("conda run -n qc"));
        // The check must target the env's own prefix (CONDA_PREFIX), not a
        // tool lookup — a broken env with no bin/ still lets `true` resolve
        // from the system PATH.
        assert!(cmd.contains("test -d"));
        assert!(cmd.contains("CONDA_PREFIX/bin"));
    }

    #[test]
    fn mamba_verify_command_uses_binary() {
        let backend = MambaBackend::new();
        let cmd = backend.verify_command("envs/qc.yaml").unwrap().unwrap();
        // The detection chain picks mamba → micromamba → conda; assert on
        // the backend's actual binary, not a hardcoded name.
        assert!(cmd.contains(&format!("{} run -n qc", backend.binary)));
        assert!(cmd.contains("CONDA_PREFIX/bin"));
    }

    #[test]
    fn docker_verify_command_is_none() {
        let backend = DockerBackend;
        assert!(backend.verify_command("image:tag").unwrap().is_none());
    }

    #[test]
    fn mamba_cache_key() {
        let backend = MambaBackend::new();
        let key = backend.cache_key("envs/qc.yaml");
        assert!(key.starts_with("mamba:"), "expected 'mamba:' prefix: {key}");
        assert!(key.contains("envs/qc.yaml"));
    }

    #[test]
    fn mamba_setup_command_with_prefix() {
        let backend = MambaBackend::new();
        let result = backend
            .setup_command_with_opts("envs/qc.yaml", Some(".oxo-conda"))
            .unwrap();
        assert!(result.contains("-p '.oxo-conda'"));
    }

    #[test]
    fn mamba_wrap_command_with_prefix() {
        let backend = MambaBackend::new();
        let result = backend
            .wrap_command_with_opts("fastqc reads.fq", "envs/qc.yaml", Some(".oxo-conda"))
            .unwrap();
        assert!(result.contains("-p '.oxo-conda'"));
        assert!(result.contains("fastqc reads.fq"));
        // Prefix arm carries the same hybrid-box PATH guard.
        assert!(result.contains("export PATH=\"$CONDA_PREFIX/bin:$PATH\""));
    }

    #[test]
    fn mamba_cache_key_with_prefix() {
        let backend = MambaBackend::new();
        let key = backend.cache_key_with_opts("envs/qc.yaml", Some(".oxo-conda"));
        assert!(key.contains(".oxo-conda"));
    }

    /// Regression: `mamba = "bioconda::fastp=0.23.4"` is a documented inline
    /// package form (the AI generation prompt emits it), but the mamba setup
    /// path used to pass the spec to `env create -f`, which treats it as a
    /// YAML path and fails. Inline lists must render as argv packages.
    #[test]
    fn mamba_inline_package_setup_does_not_treat_spec_as_yaml() {
        let backend = MambaBackend::new();
        let cmd = backend.setup_command("bioconda::fastp=0.23.4").unwrap();
        assert!(
            cmd.contains("bioconda::fastp=0.23.4") && cmd.contains(" -c conda-forge "),
            "inline packages must be installed from argv: {cmd}"
        );
        assert!(
            !cmd.contains(" -f "),
            "an inline package list is not a YAML path: {cmd}"
        );
        // Issue #1890: both inline legs override channels, so the
        // conda-forge-only spec never consults the Anaconda defaults (and
        // mamba/micromamba accept the flag on create and install).
        assert_eq!(
            cmd.matches("--override-channels").count(),
            2,
            "mamba create and install fallbacks both override channels: {cmd}"
        );
        // `MambaBackend::new()` auto-detects the binary (mamba -> micromamba
        // -> conda fallback), so assert against the resolved binary instead
        // of assuming `mamba`: CI runners have conda but no mamba in PATH.
        let binary = backend.resolved_binary();
        assert!(
            cmd.starts_with(&format!(
                "{binary} create -n fastp-3e75c5d2 -y -c conda-forge --override-channels "
            )),
            "mamba create leg must carry --override-channels: {cmd}"
        );
        // Same rationale for the prefix arm.
        let prefixed = backend
            .setup_command_with_opts("bioconda::fastp=0.23.4", Some(".oxo-conda"))
            .unwrap();
        assert!(prefixed.contains("-p '.oxo-conda'"), "{prefixed}");
        assert!(!prefixed.contains(" -f "), "{prefixed}");
        assert_eq!(
            prefixed.matches("--override-channels").count(),
            2,
            "{prefixed}"
        );
        // YAML path unchanged for the mamba binary too.
        let yaml = backend.setup_command("envs/qc.yaml").unwrap();
        assert!(!yaml.contains("--override-channels"), "{yaml}");
    }

    /// Regression: the mamba builders interpolated `spec`/`prefix` raw while
    /// the conda builders quoted them. A prefix or spec path containing a
    /// single quote could break out of the command.
    #[test]
    fn mamba_commands_quote_user_paths() {
        let backend = MambaBackend::new();
        let prefix = "x'; touch /tmp/pwn; '";
        let escaped = "x'\\''; touch /tmp/pwn; '\\''";
        for cmd in [
            backend
                .setup_command_with_opts("envs/qc.yaml", Some(prefix))
                .unwrap(),
            backend
                .wrap_command_with_opts("echo hi", "envs/qc.yaml", Some(prefix))
                .unwrap(),
            backend
                .teardown_command_with_opts("envs/qc.yaml", Some(prefix))
                .unwrap()
                .unwrap(),
            backend
                .verify_command_with_opts("envs/qc.yaml", Some(prefix))
                .unwrap()
                .unwrap(),
        ] {
            assert!(
                cmd.contains(escaped),
                "prefix must be single-quote-escaped, got: {cmd}"
            );
            assert!(
                !cmd.contains(prefix),
                "raw prefix must never reach the shell: {cmd}"
            );
        }
        // Keep the YAML name valid so this case exercises path quoting rather
        // than the independent environment-name validation.
        let dir = tempfile::tempdir().unwrap();
        let spec_path = dir.path().join("q'; touch pwn; '.yaml");
        std::fs::write(&spec_path, "name: qc\ndependencies:\n  - fastp\n").unwrap();
        let spec = spec_path.to_str().unwrap();
        let escaped_spec = spec.replace('\'', "'\\''");
        let cmd = backend.setup_command(spec).unwrap();
        assert!(cmd.contains(&escaped_spec), "spec must be escaped: {cmd}");
        assert!(
            !cmd.contains(spec),
            "raw spec must never reach the shell: {cmd}"
        );
    }

    /// Regression: the mamba cache key ignored the YAML content hash, so
    /// editing a spec file behind an unchanged path reused the stale env
    /// bookkeeping (conda has carried the #532 fix for this).
    #[test]
    fn mamba_cache_key_tracks_spec_content() {
        let backend = MambaBackend::new();
        let dir = tempfile::tempdir().unwrap();
        let yaml = dir.path().join("qc.yaml");
        let spec = yaml.to_str().unwrap();
        std::fs::write(&yaml, "name: qc\ndependencies:\n  - fastp=0.23.4\n").unwrap();
        let before = backend.cache_key_with_opts(spec, Some(".oxo-conda"));
        std::fs::write(&yaml, "name: qc\ndependencies:\n  - fastp=1.0.0\n").unwrap();
        let after = backend.cache_key_with_opts(spec, Some(".oxo-conda"));
        assert_ne!(
            before, after,
            "editing a file-backed spec must change the cache key"
        );
        // Named-env (no prefix) keys get the same treatment.
        let named_before = backend.cache_key(spec);
        std::fs::write(&yaml, "name: qc\ndependencies:\n  - fastp=1.1.0\n").unwrap();
        assert_ne!(named_before, backend.cache_key(spec));
    }

    #[test]
    fn resolver_wraps_mamba_spec() {
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            mamba: Some("envs/qc.yaml".to_string()),
            ..Default::default()
        };
        let result = resolver
            .wrap_command("fastqc reads.fq", &spec, None, std::path::Path::new("."))
            .unwrap();
        assert!(
            result.contains(" -n ") && result.contains("fastqc reads.fq"),
            "expected wrapped mamba command: {result}"
        );
    }

    #[test]
    fn resolver_mamba_preferred_over_conda() {
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            mamba: Some("envs/qc.yaml".to_string()),
            conda: Some("envs/other.yaml".to_string()),
            // Issue #1605: the legacy source-order preference is now an
            // explicit author opt-in (`prefer`), not implicit field order.
            prefer: vec!["mamba".to_string(), "conda".to_string()],
            ..Default::default()
        };
        let wrapped = resolver
            .wrap_command("echo test", &spec, None, std::path::Path::new("."))
            .unwrap();
        // Deterministic on any host: the resolver must pick the MAMBA backend
        // for a `mamba = ...` spec. Which binary that backend ends up using
        // is host-dependent by design (`mamba` → `micromamba` → `conda`
        // fallback), so assert against the detected binary instead of a
        // hardcoded "mamba" — the old `contains("run -n")` was satisfied by
        // the conda fallback too (audit finding).
        let binary = MambaBackend::new().binary.clone();
        // The conda-fallback binary interleaves --no-capture-output before
        // -n, so assert `{binary} run` and ` -n ` separately.
        assert!(
            wrapped.contains(&format!("{binary} run")) && wrapped.contains(" -n "),
            "expected the mamba wrapper (binary {binary}): {wrapped}"
        );
        let cache_key = resolver.cache_key(&spec);
        assert!(
            cache_key.starts_with(&format!("mamba:{binary}:")),
            "the mamba backend must win over conda: {cache_key}"
        );

        // And the rendering itself prefers mamba when that binary exists,
        // independent of what this host has installed.
        let stubbed = MambaBackend {
            binary: "mamba".to_string(),
        };
        let rendered = stubbed
            .wrap_command("echo test", "envs/qc.yaml", None, std::path::Path::new("."))
            .unwrap();
        assert!(
            rendered.contains("mamba run -n"),
            "a mamba binary must render a mamba wrapper: {rendered}"
        );
    }

    #[test]
    fn venv_wrap_command() {
        let backend = VenvBackend;
        let result = backend
            .wrap_command("pip list", ".venv", None, std::path::Path::new("."))
            .unwrap();
        assert!(result.contains("source '.venv'/bin/activate"));
        assert!(result.contains("pip list"));
    }

    #[test]
    fn pixi_wrap_command() {
        let backend = PixiBackend;
        let result = backend
            .wrap_command(
                "python main.py",
                "envs/pixi.toml",
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        assert_eq!(
            result,
            "pixi run --manifest-path envs/pixi.toml bash -c 'python main.py'"
        );
    }

    #[test]
    fn pixi_wrap_keeps_multiline_command_inside_the_env() {
        // The executor prepends `mkdir -p out` to every rule command; a
        // prefix-style wrap would leave the rule's own line on the host
        // PATH (issue #354).
        let backend = PixiBackend;
        let result = backend
            .wrap_command(
                "mkdir -p out\ncommand -v curl > out/pixi.txt",
                "envs/pixi.toml",
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        assert!(result.starts_with("pixi run --manifest-path envs/pixi.toml bash -c '"));
        // Both lines — including the rule's own — travel inside the env.
        assert!(result.contains("mkdir -p out\ncommand -v curl"));
        assert!(result.ends_with('\''));
    }

    #[test]
    fn pixi_wrap_uses_as_is_when_marked_degraded() {
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            pixi: Some("envs/pixi.toml".to_string()),
            ..Default::default()
        };
        let workdir = std::path::Path::new(".");

        // Unmarked: the default wrap re-validates the committed lock.
        let plain = resolver
            .wrap_command("python main.py", &spec, None, workdir)
            .unwrap();
        assert_eq!(
            plain,
            "pixi run --manifest-path envs/pixi.toml bash -c 'python main.py'"
        );

        // Issue #1011: after the stale-lock fallback the environment is
        // usable but not reproducible — wrap with `--as-is` so the restored
        // committed lock is not re-validated (the vanished upstream build
        // would fail the rule).
        resolver.pixi_mark_degraded(&resolver.cache_key(&spec));
        let degraded = resolver
            .wrap_command("python main.py", &spec, None, workdir)
            .unwrap();
        assert_eq!(
            degraded,
            "pixi run --as-is --manifest-path envs/pixi.toml bash -c 'python main.py'"
        );

        // A different pixi environment keeps the default wrap.
        let other = EnvironmentSpec {
            pixi: Some("envs/other.toml".to_string()),
            ..Default::default()
        };
        let other_wrapped = resolver
            .wrap_command("python main.py", &other, None, workdir)
            .unwrap();
        assert_eq!(
            other_wrapped,
            "pixi run --manifest-path envs/other.toml bash -c 'python main.py'"
        );
    }

    #[test]
    fn degraded_pixi_marks_persist_across_resolver_reloads() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = EnvironmentSpec {
            pixi: Some("envs/pixi.toml".to_string()),
            ..Default::default()
        };
        let key = EnvironmentResolver::new().cache_key(&spec);

        {
            let resolver = EnvironmentResolver::with_cache_dir(tmp.path());
            resolver.pixi_mark_degraded(&key);
        }

        // A later process reloading the same cache dir must keep wrapping
        // the environment with `--as-is` — warm-cache runs skip setup
        // entirely, so the marker has to survive cross-process.
        let reloaded = EnvironmentResolver::with_cache_dir(tmp.path());
        let wrapped = reloaded
            .wrap_command("python main.py", &spec, None, std::path::Path::new("."))
            .unwrap();
        assert_eq!(
            wrapped,
            "pixi run --as-is --manifest-path envs/pixi.toml bash -c 'python main.py'"
        );
        // The marker rides its own sidecar — never the ready cache, whose
        // loader would resurrect it as a cache-ready environment.
        assert!(tmp.path().join("pixi_degraded.json").is_file());
        if let Ok(raw) = std::fs::read_to_string(tmp.path().join("environment_cache.json")) {
            assert!(
                !raw.contains(&key),
                "degraded keys must never ride the ready cache: {raw}"
            );
        }
    }

    #[test]
    fn resolver_wraps_conda_spec() {
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            conda: Some("envs/qc.yaml".to_string()),
            ..Default::default()
        };
        let result = resolver
            .wrap_command("fastqc reads.fq", &spec, None, std::path::Path::new("."))
            .unwrap();
        assert!(
            result.contains("conda run"),
            "expected conda wrapping, got: {result}"
        );
    }

    #[test]
    fn resolver_wraps_docker_spec() {
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            docker: Some("biocontainers/bwa:0.7.17".to_string()),
            ..Default::default()
        };
        let result = resolver
            .wrap_command(
                "bwa mem ref.fa reads.fq",
                &spec,
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        assert!(result.contains("docker run"));
        assert!(result.contains("biocontainers/bwa:0.7.17"));
        assert!(result.contains("bwa mem ref.fa reads.fq"));
    }

    #[test]
    fn venv_teardown_guards_unsafe_paths() {
        let backend = VenvBackend;
        // Absolute paths must be rejected
        assert!(backend.teardown_command("/usr/local").is_err());
        assert!(backend.teardown_command("/home/user/.venv").is_err());
        // Traversal paths must be rejected
        assert!(backend.teardown_command("../escape").is_err());
        assert!(backend.teardown_command("foo/../bar").is_err());
        // Empty spec must be rejected
        assert!(backend.teardown_command("").is_err());
        // Relative, safe paths must succeed
        assert!(backend.teardown_command(".venv").is_ok());
        assert!(backend.teardown_command("my_env").is_ok());
    }

    #[test]
    fn environment_cache_operations() {
        let mut cache = EnvironmentCache::new();

        // Initially nothing is ready
        assert!(!cache.is_ready("conda:envs/qc.yaml"));
        assert!(!cache.is_ready("docker:ubuntu:22.04"));

        // Mark one ready and verify
        cache.mark_ready("conda:envs/qc.yaml");
        assert!(cache.is_ready("conda:envs/qc.yaml"));
        assert!(!cache.is_ready("docker:ubuntu:22.04"));

        // Mark another and verify both
        cache.mark_ready("docker:ubuntu:22.04");
        assert!(cache.is_ready("conda:envs/qc.yaml"));
        assert!(cache.is_ready("docker:ubuntu:22.04"));

        // Idempotent — marking twice doesn't break anything
        cache.mark_ready("conda:envs/qc.yaml");
        assert!(cache.is_ready("conda:envs/qc.yaml"));
    }

    // --- ModulesBackend tests -------------------------------------------------

    #[test]
    fn modules_backend_name() {
        assert_eq!(ModulesBackend.name(), "modules");
    }

    #[test]
    fn modules_setup_command() {
        let backend = ModulesBackend;
        let result = backend.setup_command("java/11,gatk/4.2");
        assert!(result.is_ok());
        assert_eq!(result.unwrap(), "true");
    }

    #[test]
    fn modules_teardown_is_noop() {
        let backend = ModulesBackend;
        assert!(backend.teardown_command("java/11").unwrap().is_none());
    }

    #[test]
    fn modules_wrap_command() {
        let backend = ModulesBackend;
        let cmd = backend
            .wrap_command(
                "java -jar gatk.jar",
                "java/11,gatk/4.2",
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        assert!(cmd.contains("module load java/11 gatk/4.2"));
        assert!(cmd.contains("java -jar gatk.jar"));
    }

    #[test]
    fn modules_cache_key() {
        let backend = ModulesBackend;
        assert_eq!(
            backend.cache_key("java/11,gatk/4.2"),
            "modules:java/11,gatk/4.2"
        );
    }

    // --- cache file persistence test -----------------------------------------

    #[test]
    fn setup_lock_is_shared_per_key() {
        let resolver = EnvironmentResolver::new();
        let a = resolver.setup_lock("conda:envs/fq.yaml");
        let b = resolver.setup_lock("conda:envs/fq.yaml");
        let other = resolver.setup_lock("conda:envs/star.yaml");
        // Same key → same mutex (concurrent rule instances serialize their
        // env setup); different keys → independent mutexes.
        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &other));
    }

    #[test]
    fn environment_cache_dir_initialization() {
        let dir = tempfile::tempdir().unwrap();
        let cache_path = dir.path().join("cache.json");

        // with_cache_dir creates a fresh cache backed by the file
        let mut cache = EnvironmentCache::with_cache_dir(&cache_path);
        assert!(!cache.is_ready("conda:envs/qc.yaml"));
        cache.mark_ready("conda:envs/qc.yaml");
        assert!(cache.is_ready("conda:envs/qc.yaml"));
    }

    // --- conda prefix tests ---------------------------------------------------

    #[test]
    fn conda_setup_command_with_prefix() {
        let backend = CondaBackend;
        let cmd = backend
            .setup_command_with_opts("envs/qc.yaml", Some(".oxo-conda"))
            .unwrap();
        assert!(
            cmd.contains("conda env create -p '.oxo-conda' -f 'envs/qc.yaml'"),
            "expected -p prefix form, got: {cmd}"
        );
        assert!(cmd.contains("conda env update -p '.oxo-conda' -f 'envs/qc.yaml'"));
        assert!(!cmd.contains("--prune"), "issue #429: no --prune: {cmd}");
    }

    #[test]
    fn conda_setup_command_without_prefix() {
        let backend = CondaBackend;
        let cmd = backend
            .setup_command_with_opts("envs/qc.yaml", None)
            .unwrap();
        assert!(cmd.contains("conda env create -n qc -f 'envs/qc.yaml'"));
        // Should NOT contain -p
        assert!(!cmd.contains(" -p "));
    }

    #[test]
    fn conda_wrap_command_with_prefix() {
        let backend = CondaBackend;
        let result = backend
            .wrap_command_with_opts("echo hi", "envs/qc.yaml", Some(".oxo-conda"))
            .unwrap();
        assert!(
            result.contains("conda run --no-capture-output -p '.oxo-conda' bash -c 'export PATH=\"$CONDA_PREFIX/bin:$PATH\"; echo hi'"),
            "expected -p prefix form, got: {result}"
        );
        assert!(result.contains("echo hi"));
    }

    #[test]
    fn conda_wrap_command_without_prefix() {
        let backend = CondaBackend;
        let result = backend
            .wrap_command_with_opts("echo hi", "envs/qc.yaml", None)
            .unwrap();
        assert!(result.contains("conda run --no-capture-output -n qc bash -c 'export PATH=\"$CONDA_PREFIX/bin:$PATH\"; echo hi'"));
        assert!(!result.contains(" -p "));
    }

    #[test]
    fn conda_teardown_command_with_prefix() {
        let backend = CondaBackend;
        let cmd = backend
            .teardown_command_with_opts("envs/qc.yaml", Some(".oxo-conda"))
            .unwrap()
            .unwrap();
        assert_eq!(cmd, "conda env remove -p '.oxo-conda' -y");
    }

    #[test]
    fn conda_teardown_command_without_prefix() {
        let backend = CondaBackend;
        let cmd = backend
            .teardown_command_with_opts("envs/qc.yaml", None)
            .unwrap()
            .unwrap();
        assert_eq!(cmd, "conda env remove -n qc -y");
    }

    #[test]
    fn conda_cache_key_with_prefix() {
        let backend = CondaBackend;
        let key = backend.cache_key_with_opts("envs/qc.yaml", Some(".oxo-conda"));
        assert_eq!(key, "conda:envs/qc.yaml:.oxo-conda");
    }

    #[test]
    fn conda_cache_key_without_prefix() {
        let backend = CondaBackend;
        let key = backend.cache_key_with_opts("envs/qc.yaml", None);
        assert_eq!(key, "conda:envs/qc.yaml");
    }

    // --- venv custom requirements tests ---------------------------------------

    #[test]
    fn venv_setup_command_with_custom_requirements() {
        let dir = tempfile::tempdir().unwrap();
        let reqs = dir.path().join("requirements-dev.txt");
        std::fs::write(&reqs, "").unwrap();
        let backend = VenvBackend;
        let cmd = backend
            .setup_command_with_reqs(".venv", Some(reqs.to_str().unwrap()))
            .unwrap();
        assert!(cmd.contains("python3 -m venv '.venv'"));
        assert!(cmd.contains(&format!("pip install -r {}", reqs.display())));
    }

    #[test]
    fn venv_setup_command_defaults_to_requirements_txt() {
        let backend = VenvBackend;
        let cmd = backend.setup_command_with_reqs(".venv", None).unwrap();
        assert!(cmd.contains("pip install -r requirements.txt"));
    }

    #[test]
    fn venv_setup_escapes_quoted_requirements_path() {
        // Backend boundary: E016/shell_risk rejects quotes at workflow
        // level, but the builder must not hand a raw `'` to the shell even
        // when a caller skips validation (#534 pattern — escape-only, so a
        // quoted path cannot close the `-r` token early).
        let dir = tempfile::tempdir().unwrap();
        let evil_name = "reqs'; touch pwn; #.txt";
        let evil = dir.path().join(evil_name);
        std::fs::write(&evil, "").unwrap();
        let evil = evil.to_str().unwrap();
        let backend = VenvBackend;
        let cmd = backend
            .setup_command_with_reqs(".venv", Some(evil))
            .unwrap();
        let escaped = evil.replace('\'', "'\\''");
        assert!(cmd.contains(&escaped), "reqs must be escaped: {cmd}");
        assert!(
            !cmd.contains(evil),
            "raw reqs must never reach the shell: {cmd}"
        );
    }

    // --- modules init guard test ----------------------------------------------

    #[test]
    fn modules_wrap_command_has_init_error_guard() {
        let backend = ModulesBackend;
        let cmd = backend
            .wrap_command("echo test", "gcc/11.2", None, std::path::Path::new("."))
            .unwrap();
        assert!(
            cmd.contains("command -v module"),
            "expected init guard, got: {cmd}"
        );
        assert!(cmd.contains("module load gcc/11.2"));
    }

    // --- resolver integration tests -------------------------------------------

    #[test]
    fn resolver_conda_prefix_integration() {
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            conda: Some("envs/qc.yaml".to_string()),
            conda_prefix: Some(".oxo-conda".to_string()),
            ..Default::default()
        };
        let result = resolver
            .wrap_command("fastqc reads.fq", &spec, None, std::path::Path::new("."))
            .unwrap();
        assert!(result.contains("conda run --no-capture-output -p '.oxo-conda' bash -c 'export PATH=\"$CONDA_PREFIX/bin:$PATH\"; fastqc reads.fq'"));
        assert!(!result.contains(" -n "));
    }

    #[test]
    fn conda_verify_command_with_prefix() {
        let backend = CondaBackend;
        let cmd = backend
            .verify_command_with_opts("envs/qc.yaml", Some(".oxo-conda"))
            .unwrap()
            .unwrap();
        assert!(
            cmd.contains("conda run -p '.oxo-conda' bash -c 'test -d \"$CONDA_PREFIX/bin\" && ls \"$CONDA_PREFIX/bin\" | head -1 | grep -q .'"),
            "a prefix env must be verified with -p (the -n form checks a \
             named env that `conda env create -p` never creates) and the \
             check must require at least one entry in bin/, got: {cmd}"
        );
        assert!(!cmd.contains(" -n "));
    }

    #[test]
    fn conda_verify_command_without_prefix() {
        let backend = CondaBackend;
        let cmd = backend.verify_command("envs/qc.yaml").unwrap().unwrap();
        assert!(
            cmd.contains("conda run -n qc bash -c 'test -d \"$CONDA_PREFIX/bin\" && ls \"$CONDA_PREFIX/bin\" | head -1 | grep -q .'"),
            "the named-env verify must also require at least one entry in bin/ \
             (an empty bin/ is a broken env), got: {cmd}"
        );
        assert!(!cmd.contains(" -p "));
    }

    #[test]
    fn mamba_verify_command_with_prefix() {
        let backend = MambaBackend::new();
        let cmd = backend
            .verify_command_with_opts("envs/qc.yaml", Some(".oxo-conda"))
            .unwrap()
            .unwrap();
        assert!(
            cmd.contains(&format!(
                "{} run -p '.oxo-conda' bash -c 'test -d \"$CONDA_PREFIX/bin\" && ls \"$CONDA_PREFIX/bin\" | head -1 | grep -q .'",
                backend.binary
            )),
            "expected -p prefix form with a non-empty bin/ check, got: {cmd}"
        );
        assert!(!cmd.contains(" -n "));
    }

    #[test]
    fn resolver_verify_command_uses_prefix_for_conda_prefix_env() {
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            conda: Some("envs/qc.yaml".to_string()),
            conda_prefix: Some(".oxo-conda".to_string()),
            ..Default::default()
        };
        let cmd = resolver.verify_command(&spec).unwrap().unwrap();
        assert!(
            cmd.contains("conda run -p '.oxo-conda' bash -c 'test -d \"$CONDA_PREFIX/bin\" && ls \"$CONDA_PREFIX/bin\" | head -1 | grep -q .'"),
            "the named-env verify checks the WRONG env for a prefix install, got: {cmd}"
        );
        assert!(!cmd.contains(" -n "));
    }

    #[test]
    fn teardown_skips_preexisting_prefix_env() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path().join("env");
        std::fs::create_dir_all(&prefix).unwrap();
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            conda: Some("envs/qc.yaml".to_string()),
            conda_prefix: Some(prefix.to_string_lossy().into_owned()),
            ..Default::default()
        };
        // The cold-cache flow: verify failed, setup was issued (its update
        // fallback exits 0), verify failed again — teardown must refuse to
        // remove an env that pre-existed before this run's setup.
        let _setup = resolver.setup_command(&spec).unwrap();
        assert!(
            resolver.teardown_command(&spec).unwrap().is_none(),
            "a pre-existing prefix env (the user's own) must never be torn down"
        );
        assert!(
            prefix.exists(),
            "the user's pre-existing prefix env must survive"
        );
    }

    #[test]
    fn teardown_skips_when_verify_failed_before_any_setup() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path().join("env");
        std::fs::create_dir_all(&prefix).unwrap();
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            conda: Some("envs/qc.yaml".to_string()),
            conda_prefix: Some(prefix.to_string_lossy().into_owned()),
            ..Default::default()
        };
        // Verify failed before any setup was issued this run — teardown must
        // not remove the env.
        assert!(resolver.teardown_command(&spec).unwrap().is_none());
        assert!(prefix.exists());
    }

    #[test]
    fn teardown_removes_env_created_this_run() {
        let dir = tempfile::tempdir().unwrap();
        let prefix = dir.path().join("env"); // does not exist before setup
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            conda: Some("envs/qc.yaml".to_string()),
            conda_prefix: Some(prefix.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let _setup = resolver.setup_command(&spec).unwrap();
        let cmd = resolver
            .teardown_command(&spec)
            .unwrap()
            .expect("an env this run created may be torn down");
        assert!(cmd.contains("conda env remove -p"));
        assert!(cmd.contains(&prefix.to_string_lossy().into_owned()));
    }

    #[test]
    fn resolver_venv_custom_requirements_integration() {
        let dir = tempfile::tempdir().unwrap();
        let reqs = dir.path().join("requirements-test.txt");
        std::fs::write(&reqs, "pandas==2.2\n").unwrap();
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            venv: Some(".venv".to_string()),
            venv_requirements: Some(reqs.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let cmd = resolver.setup_command(&spec).unwrap();
        assert!(
            cmd.contains(&format!("pip install -r {}", reqs.display())),
            "custom requirements file must be installed: {cmd}"
        );
    }

    #[test]
    fn resolver_venv_missing_requirements_resolves_to_skip_branch() {
        // #1040 end to end at the resolver boundary: resolving the spec
        // against a workflow base materializes the default requirements
        // path, the missing file keeps the key at the plain venv path, and
        // setup skips pip. When the file appears, the key moves (content
        // tag) so the next run installs.
        let dir = tempfile::tempdir().unwrap();
        let spec = EnvironmentSpec {
            venv: Some(".venv".to_string()),
            ..Default::default()
        };
        let resolved = spec.resolve_relative_paths(Some(dir.path()));
        assert_eq!(
            resolved.venv_requirements.as_deref(),
            Some(dir.path().join("requirements.txt").to_str().unwrap())
        );

        let resolver = EnvironmentResolver::new();
        assert_eq!(resolver.cache_key(&resolved), "venv:.venv");
        let cmd = resolver.setup_command(&resolved).unwrap();
        assert!(
            !cmd.contains("pip install"),
            "missing file skips pip: {cmd}"
        );

        std::fs::write(dir.path().join("requirements.txt"), "numpy==1.26\n").unwrap();
        let key_with_file = resolver.cache_key(&resolved);
        assert_ne!(key_with_file, "venv:.venv", "file content must key the env");
        let cmd = resolver.setup_command(&resolved).unwrap();
        assert!(
            cmd.contains("pip install -r"),
            "present file installs: {cmd}"
        );
    }

    #[test]
    fn singularity_no_memory_flag() {
        let backend = SingularityBackend::new();
        let resources = crate::rule::Resources {
            memory: Some("32g".to_string()),
            ..Default::default()
        };
        let result = backend
            .wrap_command(
                "bwa mem ref.fa reads.fq",
                "image.sif",
                Some(&resources),
                std::path::Path::new("."),
            )
            .unwrap();
        assert!(!result.contains("--memory"));
    }

    // ── Multi-backend specs must not drop a backend silently ───────

    #[test]
    fn resolver_rejects_modules_combined_with_another_backend() {
        // wrap_command resolves ONE backend per rule, so a spec carrying
        // both `modules` and `conda` ran the conda arm and silently dropped
        // the module loads — the tool then failed with "command not found"
        // far away from the cause.
        let resolver = EnvironmentResolver::new();
        for other in [
            EnvironmentSpec {
                modules: vec!["gcc/11.2".into()],
                conda: Some("envs/qc.yaml".into()),
                ..Default::default()
            },
            EnvironmentSpec {
                modules: vec!["gcc/11.2".into()],
                docker: Some("ubuntu:24.04".into()),
                ..Default::default()
            },
            EnvironmentSpec {
                modules: vec!["gcc/11.2".into()],
                singularity: Some("img.sif".into()),
                ..Default::default()
            },
            EnvironmentSpec {
                modules: vec!["gcc/11.2".into()],
                pixi: Some("pixi.toml".into()),
                ..Default::default()
            },
            EnvironmentSpec {
                modules: vec!["gcc/11.2".into()],
                venv: Some(".venv".into()),
                ..Default::default()
            },
            EnvironmentSpec {
                modules: vec!["gcc/11.2".into()],
                mamba: Some("envs/qc.yaml".into()),
                ..Default::default()
            },
        ] {
            let err = resolver
                .wrap_command("echo hi", &other, None, std::path::Path::new("."))
                .unwrap_err();
            assert!(
                err.to_string().contains("modules"),
                "the error must name the dropped backend: {err}"
            );
            assert!(
                resolver.setup_command(&other).is_err(),
                "setup must refuse the same combination"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn resolver_accepts_modules_alone() {
        // Issue #1656: setup now verifies the declared modules through the
        // host module system, so the test supplies a fake `module` shim.
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("calls.log");
        write_module_shim(dir.path(), "module", &fake_module_body(&log, "missing/"));
        let resolver = EnvironmentResolver::new().with_module_probe_path(fake_path(dir.path()));
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into(), "cuda/11.7".into()],
            ..Default::default()
        };
        let wrapped = resolver
            .wrap_command("echo hi", &spec, None, std::path::Path::new("."))
            .unwrap();
        assert!(
            wrapped.contains("module load gcc/11.2 cuda/11.7"),
            "{wrapped}"
        );
        assert!(resolver.setup_command(&spec).is_ok());
    }

    #[test]
    fn validate_spec_rejects_modules_combined_with_another_backend() {
        // `env check` walks this per rule, so a mixed spec is reported
        // before a run rather than mid-execution.
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            conda: Some("envs/qc.yaml".into()),
            ..Default::default()
        };
        assert!(resolver.validate_spec(&spec).is_err());
    }

    #[test]
    fn validate_pixi_manifest_checks_the_declared_spec_path() {
        // `env check` used to require a hardcoded `pixi.toml` in the CWD,
        // contradicting the wrapper contract (`pixi = "envs/pixi.toml"` →
        // `pixi run --manifest-path <spec>`): a workflow keeping its
        // manifest anywhere else was rejected.
        let dir = tempfile::tempdir().unwrap();
        let envs = dir.path().join("envs");
        std::fs::create_dir_all(&envs).unwrap();
        let manifest = envs.join("pixi.toml");
        std::fs::write(&manifest, "[project]\nname = \"x\"\n").unwrap();

        assert!(
            validate_pixi_manifest(manifest.to_str().unwrap()).is_ok(),
            "a declared manifest outside the CWD must validate"
        );

        let missing = envs.join("absent.toml");
        let err = validate_pixi_manifest(missing.to_str().unwrap()).unwrap_err();
        assert!(
            err.to_string().contains("absent.toml"),
            "the diagnosis must name the declared path: {err}"
        );
    }

    #[test]
    fn validate_spec_rejects_a_missing_conda_or_mamba_spec_file() {
        // Audit C3: `env check` reported ✓ for a declared-but-absent
        // conda/venv environment file, then `run` died with conda's
        // EnvironmentFileNotFound. A single-backend spec's sole candidate is
        // the only possible contender, so when the backend is absent
        // `validate_spec` still applies the static check to that candidate
        // and reports the missing file — keeping this test host-independent.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("envs/nope.yaml");
        let resolver = EnvironmentResolver::new();

        for (kind, spec) in [
            (
                "conda",
                EnvironmentSpec {
                    conda: Some(missing.to_string_lossy().into_owned()),
                    ..EnvironmentSpec::default()
                },
            ),
            (
                "mamba",
                EnvironmentSpec {
                    mamba: Some(missing.to_string_lossy().into_owned()),
                    ..EnvironmentSpec::default()
                },
            ),
        ] {
            let err = resolver.validate_spec(&spec).unwrap_err().to_string();
            assert!(
                err.contains("environment file") && err.contains("nope.yaml"),
                "{kind}: the diagnosis must name the missing file, got: {err}"
            );
            assert!(
                err.contains(kind),
                "{kind}: the diagnosis must name the backend, got: {err}"
            );
        }

        // The present-file path stays clean through the file gate.
        let present = dir.path().join("envs/present.yaml");
        std::fs::create_dir_all(present.parent().unwrap()).unwrap();
        std::fs::write(&present, "name: x\ndependencies:\n  - python=3.11\n").unwrap();
        assert!(
            validate_conda_spec_file("conda", present.to_str().unwrap()).is_ok(),
            "an existing YAML spec must pass the file gate"
        );
    }

    /// Resolver with deterministic host availability so issue #1649 tests do
    /// not depend on which backends happen to be installed on the test host.
    fn resolver_with_availability(pairs: &[(&'static str, bool)]) -> EnvironmentResolver {
        let resolver = EnvironmentResolver::new();
        {
            let mut cache = resolver
                .availability
                .lock()
                .expect("availability cache lock");
            for (backend, available) in pairs {
                cache.insert(backend, *available);
            }
        }
        resolver
    }

    #[test]
    fn validate_spec_skips_unselected_conda_fallback_when_system_wins() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("envs/missing.yaml");
        let spec = EnvironmentSpec {
            conda: Some(missing.to_string_lossy().into_owned()),
            prefer: vec!["conda".into(), "system".into()],
            ..Default::default()
        };

        // Conda unavailable: system is the first host-usable candidate, so
        // the missing conda YAML is an unused fallback and must not fail.
        let fallback_resolver = resolver_with_availability(&[("conda", false)]);
        assert_eq!(fallback_resolver.select_backend(&spec).unwrap(), "system");
        assert_eq!(
            fallback_resolver.contending_spec_candidates(&spec),
            Some(vec!["system"])
        );
        assert!(fallback_resolver.validate_spec(&spec).is_ok());

        // Conda usable: it IS selected, so its missing file fails closed
        // instead of silently falling through to system.
        let conda_resolver = resolver_with_availability(&[("conda", true)]);
        assert_eq!(conda_resolver.select_backend(&spec).unwrap(), "conda");
        assert_eq!(
            conda_resolver.contending_spec_candidates(&spec),
            Some(vec!["conda"])
        );
        let err = conda_resolver.validate_spec(&spec).unwrap_err().to_string();
        assert!(
            err.contains("environment file") && err.contains("missing.yaml"),
            "{err}"
        );
    }

    #[test]
    fn validate_spec_checks_conda_fallback_only_after_conda_is_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("envs/missing.yaml");
        let present = dir.path().join("envs/present.yaml");
        std::fs::create_dir_all(present.parent().unwrap()).unwrap();
        std::fs::write(&present, "name: x\ndependencies:\n  - python=3.11\n").unwrap();
        let spec = EnvironmentSpec {
            conda: Some(missing.to_string_lossy().into_owned()),
            mamba: Some(present.to_string_lossy().into_owned()),
            prefer: vec!["conda".into(), "mamba".into()],
            ..Default::default()
        };

        // Conda unavailable, mamba usable: mamba is selected and its present
        // YAML validates; the skipped conda manifest is irrelevant.
        let mamba_resolver = resolver_with_availability(&[("conda", false), ("mamba", true)]);
        assert_eq!(mamba_resolver.select_backend(&spec).unwrap(), "mamba");
        assert_eq!(
            mamba_resolver.contending_spec_candidates(&spec),
            Some(vec!["mamba"])
        );
        assert!(mamba_resolver.validate_spec(&spec).is_ok());

        // Conda usable: conda is selected and its missing YAML fails closed
        // even though the mamba fallback is valid.
        let conda_resolver = resolver_with_availability(&[("conda", true), ("mamba", true)]);
        assert_eq!(conda_resolver.select_backend(&spec).unwrap(), "conda");
        assert_eq!(
            conda_resolver.contending_spec_candidates(&spec),
            Some(vec!["conda"])
        );
        let err = conda_resolver.validate_spec(&spec).unwrap_err().to_string();
        assert!(err.contains("missing.yaml"), "{err}");
    }

    #[test]
    fn validate_spec_reports_static_defect_when_no_candidate_is_usable() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("envs/missing.yaml");
        let no_fallback = EnvironmentSpec {
            conda: Some(missing.to_string_lossy().into_owned()),
            mamba: Some(
                dir.path()
                    .join("envs/other.yaml")
                    .to_string_lossy()
                    .into_owned(),
            ),
            prefer: vec!["conda".into(), "mamba".into()],
            ..Default::default()
        };
        let resolver = resolver_with_availability(&[("conda", false), ("mamba", false)]);

        // No candidate usable: still name the static defect (not just the
        // missing backend binaries).
        let err = resolver
            .validate_spec(&no_fallback)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("environment file") && err.contains("missing.yaml"),
            "{err}"
        );
        assert_eq!(
            resolver.contending_spec_candidates(&no_fallback),
            Some(vec!["conda", "mamba"]),
            "with no usable candidate every eligible candidate stays in contention"
        );

        // Single-backend behavior is unchanged: the missing file fails even
        // when the backend binary is absent.
        let single = EnvironmentSpec {
            conda: Some(missing.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let err = resolver.validate_spec(&single).unwrap_err().to_string();
        assert!(
            err.contains("environment file") && err.contains("missing.yaml"),
            "{err}"
        );
    }

    #[test]
    fn validate_spec_honors_operator_override_excluding_bad_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("envs/missing.yaml");
        let present = dir.path().join("envs/present.yaml");
        std::fs::create_dir_all(present.parent().unwrap()).unwrap();
        std::fs::write(&present, "name: x\ndependencies:\n  - python=3.11\n").unwrap();
        let spec = EnvironmentSpec {
            conda: Some(missing.to_string_lossy().into_owned()),
            mamba: Some(present.to_string_lossy().into_owned()),
            prefer: vec!["conda".into(), "mamba".into()],
            ..Default::default()
        };

        // Operator forces mamba: the bad conda candidate is excluded even
        // though conda is usable on this host.
        let mamba_override = resolver_with_availability(&[("conda", true), ("mamba", true)])
            .with_operator_prefer(Some(vec!["mamba".to_string()]));
        assert_eq!(mamba_override.select_backend(&spec).unwrap(), "mamba");
        assert_eq!(
            mamba_override.contending_spec_candidates(&spec),
            Some(vec!["mamba"])
        );
        assert!(mamba_override.validate_spec(&spec).is_ok());

        // Operator forces system: no declared backend is in contention, so
        // the bad conda manifest cannot fail validation either.
        let system_override = resolver_with_availability(&[("conda", true), ("mamba", true)])
            .with_operator_prefer(Some(vec!["system".to_string()]));
        assert_eq!(system_override.select_backend(&spec).unwrap(), "system");
        assert_eq!(
            system_override.contending_spec_candidates(&spec),
            Some(vec!["system"])
        );
        assert!(system_override.validate_spec(&spec).is_ok());
    }

    #[test]
    fn env_file_gate_classifies_specs_through_rule_resolution() {
        // Round-2 B2: `env check` resolves `rule.environment` via
        // `resolve_relative_paths` before validating it. Exercise that
        // production path end to end: a bare named env, an inline package
        // list, and a remote URL must stay raw (never `<wf>/base` or
        // `<wf>/https:/...`); only a genuinely missing local file fails.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("envs")).unwrap();
        std::fs::write(
            dir.path().join("envs/ok.yaml"),
            "name: x\ndependencies:\n  - python=3.11\n",
        )
        .unwrap();
        let parse = |spec: &str| {
            crate::config::WorkflowConfig::parse(&format!(
                r#"
[workflow]
name = "env-gate"

[[rules]]
name = "r"
output = ["o.txt"]
shell = "touch o.txt"
environment = {{ conda = "{spec}" }}
"#
            ))
            .unwrap()
        };

        for spec in [
            "base",
            "my-shared-env",
            "python=3.11 numpy",
            "https://example.com/envs/qc.yaml",
        ] {
            let config = parse(spec);
            let resolved = config.rules[0]
                .environment
                .resolve_relative_paths(Some(dir.path()));
            let joined = resolved.conda.as_deref().expect("conda spec");
            assert_eq!(joined, spec, "'{spec}' must reach the backend verbatim");
            assert!(
                validate_conda_spec_file("conda", joined).is_ok(),
                "'{spec}' must pass the file gate"
            );
        }

        let config = parse("envs/ok.yaml");
        let resolved = config.rules[0]
            .environment
            .resolve_relative_paths(Some(dir.path()));
        let joined = resolved.conda.as_deref().expect("conda spec");
        assert_eq!(joined, dir.path().join("envs/ok.yaml").to_string_lossy());
        assert!(
            validate_conda_spec_file("conda", joined).is_ok(),
            "an existing workflow-relative YAML must pass"
        );

        let config = parse("envs/nope.yaml");
        let resolved = config.rules[0]
            .environment
            .resolve_relative_paths(Some(dir.path()));
        let joined = resolved.conda.as_deref().expect("conda spec");
        let err = validate_conda_spec_file("conda", joined)
            .expect_err("a missing workflow-relative YAML must fail");
        assert!(err.to_string().contains("nope.yaml"), "{err}");
    }

    #[test]
    fn conda_spec_file_gate_skips_inline_names_and_remote_urls() {
        // Inline package lists need no file; bare env names are legacy
        // non-file specs; remote definitions are fetched by conda itself —
        // none of these may become a local existence failure.
        for spec in [
            "bioconda::fastp=0.23.4 bioconda::samtools=1.24",
            "my-shared-env",
            "https://example.com/envs/qc.yaml",
            "s3://bucket/envs/qc.yaml",
        ] {
            assert!(
                validate_conda_spec_file("conda", spec).is_ok(),
                "'{spec}' must not be treated as a local file"
            );
        }
    }

    // ── Bootstrap progress (conda/mamba setup no longer self-mutes) ──

    #[test]
    fn conda_setup_keeps_solver_progress_visible() {
        // `2>/dev/null` on the create arm threw away conda's own progress
        // AND the root-cause error: when create failed, only the fallback
        // `env update` error reached the engine's captured stderr.
        let backend = CondaBackend;
        let cmd = backend.setup_command("envs/qc.yaml").unwrap();
        assert!(
            !cmd.contains("2>/dev/null"),
            "conda's progress must reach the engine's capture: {cmd}"
        );
        let cmd = backend
            .setup_command_with_opts("envs/qc.yaml", Some(".oxo-conda"))
            .unwrap();
        assert!(!cmd.contains("2>/dev/null"), "{cmd}");
        let backend = MambaBackend::new();
        assert!(
            !backend
                .setup_command("envs/qc.yaml")
                .unwrap()
                .contains("2>/dev/null"),
            "{}",
            backend.setup_command("envs/qc.yaml").unwrap()
        );
    }

    #[tokio::test]
    async fn bootstrap_duration_is_reported_once_per_setup() {
        // The bootstrap cost was invisible: it landed inside the first
        // rule's benchmark with no record of its own. The resolver now
        // times the setup it issues and reports it when the env is ready.
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec {
            conda: Some("envs/qc.yaml".into()),
            ..Default::default()
        };
        let key = resolver.cache_key(&spec);
        let _ = resolver.setup_command(&spec).unwrap();
        assert!(
            resolver.setup_started.lock().unwrap().contains_key(&key),
            "issuing a setup must start the bootstrap timer"
        );
        resolver.cache_mark_ready(&key).await;
        assert!(
            resolver.setup_started.lock().unwrap().is_empty(),
            "the timer is consumed by the ready report (reported once, not on every rule)"
        );
    }

    #[test]
    fn system_backend_never_counts_as_a_bootstrap() {
        // "no environment" rules run `true` — logging a bootstrap for them
        // would be noise on every rule of every plain workflow.
        let resolver = EnvironmentResolver::new();
        let spec = EnvironmentSpec::default();
        let _ = resolver.setup_command(&spec).unwrap();
        assert!(resolver.setup_started.lock().unwrap().is_empty());
    }

    // ── Diagnostics helpers for validate/lint integration ──────────

    #[test]
    fn unqualified_image_specs_are_detected() {
        // Docker resolves these against docker.io (plus the engine's single
        // quay.io/biocontainers retry) — the author's registry is never
        // consulted, so validate must be able to flag them.
        for spec in [
            "bwa",
            "bwa:0.7.17",
            "biocontainers/bwa:0.7.17",
            "bwa@sha256:abc123",
            "docker://bwa:0.7.17",
        ] {
            assert!(
                is_unqualified_image_spec(spec),
                "{spec} is registry-unqualified"
            );
        }
        for spec in [
            "quay.io/biocontainers/bwa:0.7.17",
            "ghcr.io/org/tool:1.0",
            "docker.io/library/ubuntu:22.04",
            "localhost:5000/team/tool:1.0",
            "quay.io/biocontainers/bwa@sha256:abc123",
            "docker://quay.io/biocontainers/bwa:0.7.17",
            "library://default/tool:1.0",
            "images/tool.sif",
            "./images/tool.sif",
        ] {
            assert!(
                !is_unqualified_image_spec(spec),
                "{spec} names its registry (or is a local path)"
            );
        }
    }

    #[test]
    fn dir_glob_input_patterns_are_detected() {
        // These input forms can never match a producer's exact output
        // string, so they form no producer edge — validate should say so.
        for pattern in [
            "results/bam/",
            "*.bam",
            "data/{sample}/*.fq",
            "s3://b/prefix/",
        ] {
            assert!(dir_glob_input_pattern(pattern), "{pattern} has no edge");
        }
        for pattern in [
            "ref/hg38.fa",
            "data/{sample}/reads.fq",
            "results/{config.ref}.fa",
            "",
        ] {
            assert!(!dir_glob_input_pattern(pattern), "{pattern} is exact");
        }
    }

    #[test]
    fn cpu_limit_clamps_to_daemon_when_reachable() {
        // issue #315 F1: the docker daemon validates --cpus against ITS
        // CPU count (Docker Desktop quotas, remote DOCKER_HOST) — not the
        // local machine's.
        assert_eq!(effective_cpu_limit_with(8, Some(4), 16), 4);
        assert_eq!(effective_cpu_limit_with(2, Some(4), 16), 2);
    }

    #[test]
    fn cpu_limit_falls_back_to_local_parallelism() {
        assert_eq!(effective_cpu_limit_with(8, None, 4), 4);
        assert_eq!(effective_cpu_limit_with(2, None, 4), 2);
        // Unknown limits never clamp.
        assert_eq!(effective_cpu_limit_with(8, None, u32::MAX), 8);
    }

    #[cfg(unix)]
    #[test]
    fn fifo_spec_does_not_block_content_tag_or_name_probe() {
        // #714: both file-backed spec readers stat before opening — a
        // writer-less FIFO would otherwise hang the caller. The test hangs
        // (until the harness kills it) if either reader opens the pipe.
        let dir = std::env::temp_dir().join("oxo-env-fifo");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("env.yaml");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo available on unix");
        assert!(status.success());

        assert_eq!(spec_content_tag(&fifo.to_string_lossy()), "");
        // The name probe falls back to the file stem — plain name, no
        // content-hash suffix, and crucially no hang.
        let name = conda_env_name_from_spec("conda", &fifo.to_string_lossy()).unwrap();
        assert_eq!(name, "env");

        std::fs::remove_dir_all(&dir).ok();
    }

    // ── Sensitive-value routing through the container runtime (#1120) ──

    /// Sentinel regression (ledger RB-12): a `sensitive = true` config value
    /// must never reach the container argv — it is exported into the child
    /// environment and referenced by name (`docker run -e VAR`).
    #[test]
    fn docker_wrap_hands_sensitive_values_through_environment_not_argv() {
        let sentinel = "SENTINEL_SECRET_VALUE_A1";
        let (routed, env) = crate::executor::process::route_sensitive_values_through_env(
            &format!("curl -H 'Authorization: {sentinel}' https://example.invalid"),
            &[sentinel.to_string()],
        );
        assert!(
            routed.contains("${OXO_FLOW_SENSITIVE_0}"),
            "routed command must carry the env reference: {routed}"
        );
        assert_eq!(
            env.get("OXO_FLOW_SENSITIVE_0").map(String::as_str),
            Some(sentinel)
        );

        let workdir = mountable_scratch_dir();
        let wrapped = DockerBackend
            .wrap_command(&routed, "ubuntu:24.04", None, workdir.path())
            .unwrap();
        assert!(
            !wrapped.contains(sentinel),
            "sentinel leaked into the docker argv: {wrapped}"
        );
        assert!(
            wrapped.contains("-e OXO_FLOW_SENSITIVE_0"),
            "docker wrapper must forward the sensitive var by name: {wrapped}"
        );
    }

    /// Sentinel regression (ledger RB-12) for singularity/apptainer: the value
    /// rides `APPTAINERENV_`/`SINGULARITYENV_` in the child environment, never
    /// the argv.
    #[test]
    fn singularity_wrap_hands_sensitive_values_through_environment_not_argv() {
        let sentinel = "SENTINEL_SECRET_VALUE_B2";
        let (routed, env) = crate::executor::process::route_sensitive_values_through_env(
            &format!("tool --token {sentinel}"),
            &[sentinel.to_string()],
        );
        assert!(routed.contains("${OXO_FLOW_SENSITIVE_0}"));
        assert_eq!(
            env.get("OXO_FLOW_SENSITIVE_0").map(String::as_str),
            Some(sentinel)
        );

        let backend = SingularityBackend::new();
        let wrapped = backend
            .wrap_command(&routed, "image.sif", None, std::path::Path::new("."))
            .unwrap();
        assert!(
            !wrapped.contains(sentinel),
            "sentinel leaked into the singularity argv: {wrapped}"
        );
        // The wrapper must NOT start with a shell assignment: `numactl … --
        // <cmd>` execs the first word directly, and an assignment sent to
        // execve fails with ENOENT (issue #1120 review, D2). The prefixed
        // variables are exported through the child environment instead
        // (pinned by the executor-side test in `executor::process`).
        assert!(
            wrapped.starts_with(backend.binary.as_str()),
            "wrapper must begin with the runtime binary: {wrapped}"
        );
        assert!(
            !wrapped.contains("ENV_OXO_FLOW_SENSITIVE_0="),
            "no inline assignment may precede the runtime: {wrapped}"
        );
    }

    /// Issue #1177 (RB-12 residual): a `sensitive = true` value that IS an
    /// absolute host path must keep its automatic bind mount, while the
    /// literal stays out of the wrapper string — the mount is expanded from
    /// the routed variable by the host shell.
    #[test]
    fn docker_wrap_mounts_sensitive_path_through_routed_variable() {
        let dir = mountable_scratch_dir();
        let reference = dir.path().join("hg38.fa");
        std::fs::write(&reference, b"ACGT").unwrap();
        let reference = reference.display().to_string();
        let workdir = mountable_scratch_dir();

        let unrouted = format!("bwa mem {reference} reads.fq > out.sam");
        let (routed, env) = crate::executor::process::route_sensitive_values_through_env(
            &unrouted,
            std::slice::from_ref(&reference),
        );
        assert!(routed.contains("${OXO_FLOW_SENSITIVE_0}"));
        assert_eq!(
            env.get("OXO_FLOW_SENSITIVE_0").map(String::as_str),
            Some(reference.as_str())
        );

        // The routed text alone no longer carries the path — scanning it is
        // exactly the regression this test pins: no mount is discovered.
        assert!(
            external_bind_mounts(&routed, &absolute_host_path(workdir.path())).is_empty(),
            "the routed text must be treated as path-free (that was the bug)"
        );

        // The pre-routing text is the mount source; the path is tagged with
        // the variable that carries it.
        let mounts = external_bind_mounts_for(
            &unrouted,
            workdir.path(),
            &crate::executor::process::sensitive_bindings(std::slice::from_ref(&reference)),
        );
        assert_eq!(mounts.len(), 1, "{mounts:?}");
        assert_eq!(mounts[0].path, reference);
        assert_eq!(
            mounts[0].sensitive_var.as_deref(),
            Some("OXO_FLOW_SENSITIVE_0")
        );

        let spec = EnvironmentSpec {
            docker: Some("ubuntu:24.04".to_string()),
            ..Default::default()
        };
        let wrapped = EnvironmentResolver::new()
            .wrap_command_with_external_mounts(&routed, &spec, None, workdir.path(), Some(&mounts))
            .unwrap();
        assert!(
            wrapped.contains(r#"-v "${OXO_FLOW_SENSITIVE_0}":"${OXO_FLOW_SENSITIVE_0}":ro"#),
            "the sensitive path lost its bind mount: {wrapped}"
        );
        // The in-container reference still needs the value forwarded.
        assert!(
            wrapped.contains("-e OXO_FLOW_SENSITIVE_0"),
            "docker must forward the routed variable into the container: {wrapped}"
        );
        assert!(
            !wrapped.contains(&reference),
            "the sensitive literal must not re-enter the wrapper string: {wrapped}"
        );
    }

    /// Issue #1177: explicit mount discovery changes nothing for
    /// non-sensitive paths — they keep the historical single-quoted literal
    /// `-v` argument, and a command with no routed values behaves exactly
    /// like the old rescan-the-command path.
    #[test]
    fn docker_wrap_explicit_mounts_keep_non_sensitive_paths_literal() {
        let secret_dir = mountable_scratch_dir();
        let secret = secret_dir.path().join("token-ref.fa");
        std::fs::write(&secret, b"ACGT").unwrap();
        let secret = secret.display().to_string();
        let public_dir = mountable_scratch_dir();
        let public = public_dir.path().join("hg38.fa");
        std::fs::write(&public, b"ACGT").unwrap();
        let public = public.display().to_string();
        let workdir = mountable_scratch_dir();

        let unrouted = format!("tool --secret {secret} --ref {public}");
        let (routed, _env) = crate::executor::process::route_sensitive_values_through_env(
            &unrouted,
            std::slice::from_ref(&secret),
        );
        let mounts = external_bind_mounts_for(
            &unrouted,
            workdir.path(),
            &crate::executor::process::sensitive_bindings(std::slice::from_ref(&secret)),
        );
        let spec = EnvironmentSpec {
            docker: Some("ubuntu:24.04".to_string()),
            ..Default::default()
        };
        let wrapped = EnvironmentResolver::new()
            .wrap_command_with_external_mounts(&routed, &spec, None, workdir.path(), Some(&mounts))
            .unwrap();

        assert!(
            wrapped.contains(&format!("-v '{public}':'{public}':ro")),
            "a non-sensitive path keeps its literal mount: {wrapped}"
        );
        assert!(
            wrapped.contains(r#"-v "${OXO_FLOW_SENSITIVE_0}":"${OXO_FLOW_SENSITIVE_0}":ro"#),
            "the sensitive path is mounted through its variable: {wrapped}"
        );
        assert!(!wrapped.contains(&secret), "{wrapped}");
    }

    /// Issue #1177, safety edge: a sensitive value embedded in a LONGER host
    /// path has no variable that expands to the whole path — mounting the
    /// literal would put the value back on the wrapper argv, so the mount is
    /// skipped instead (the rule fails with a missing file, not a leak).
    #[test]
    fn docker_wrap_skips_mount_for_path_embedding_a_sensitive_value() {
        let dir = mountable_scratch_dir();
        let token = "SUPER_SECRET_COMPONENT";
        let reference = dir.path().join(token).join("hg38.fa");
        std::fs::create_dir_all(reference.parent().unwrap()).unwrap();
        std::fs::write(&reference, b"ACGT").unwrap();
        let reference = reference.display().to_string();
        let workdir = mountable_scratch_dir();

        let command = format!("bwa mem {reference} reads.fq");
        let mounts = external_bind_mounts_for(
            &command,
            workdir.path(),
            &crate::executor::process::sensitive_bindings(&[token.to_string()]),
        );
        assert!(
            mounts.is_empty(),
            "a path embedding the secret must not be mounted literally: {mounts:?}"
        );
    }

    /// Issue #1177: singularity discovers no automatic external mounts, so
    /// the routing behavior is unchanged — the value rides
    /// APPTAINERENV_/SINGULARITYENV_ and the argv carries only the reference.
    #[test]
    fn singularity_wrap_unchanged_by_external_mount_threading() {
        let sentinel = "SENTINEL_SECRET_VALUE_C3";
        let (routed, _env) = crate::executor::process::route_sensitive_values_through_env(
            &format!("tool --token {sentinel}"),
            &[sentinel.to_string()],
        );
        let spec = EnvironmentSpec {
            singularity: Some("image.sif".to_string()),
            ..Default::default()
        };
        let wrapped = EnvironmentResolver::new()
            .wrap_command(&routed, &spec, None, std::path::Path::new("."))
            .unwrap();
        assert!(!wrapped.contains(sentinel), "{wrapped}");
        assert!(wrapped.contains("${OXO_FLOW_SENSITIVE_0}"), "{wrapped}");
    }

    #[test]
    fn resolver_selection_prefers_explicit_order_and_fails_closed() {
        // Author opt-in to the host-shell fallback is always usable.
        let env: EnvironmentSpec =
            toml::from_str("conda = \"bioconda::samtools\"\nprefer = [\"system\"]").unwrap();
        let resolver = EnvironmentResolver::new();
        assert_eq!(resolver.select_backend(&env).unwrap(), "system");
        assert_eq!(resolver.selected_backend_or_offline(&env), "system");

        // The operator preference replaces the author's and restricts
        // eligibility; an override that excludes every declared backend
        // fails closed with an actionable message.
        let restricted =
            EnvironmentResolver::new().with_operator_prefer(Some(vec!["pixi".to_string()]));
        let err = restricted.select_backend(&env).unwrap_err().to_string();
        assert!(err.contains("operator backend preference"), "{err}");
        assert!(restricted.validate_spec(&env).is_err());
        // Command-shaping entry points fail closed on the same configuration
        // error (cluster/web paths never silently wrap an excluded spec).
        assert!(
            restricted
                .wrap_command("echo hi", &env, None, std::path::Path::new("."))
                .is_err()
        );
        assert!(restricted.setup_command(&env).is_err());

        // `system` is always eligible under an operator override.
        let sys_override =
            EnvironmentResolver::new().with_operator_prefer(Some(vec!["system".to_string()]));
        assert_eq!(sys_override.select_backend(&env).unwrap(), "system");

        // An ambiguous multi-backend spec without `prefer` fails closed at
        // every resolver entry point (E026 parity).
        let ambiguous: EnvironmentSpec =
            toml::from_str("conda = \"bioconda::samtools\"\ndocker = \"ubuntu:22.04\"").unwrap();
        let err = resolver.select_backend(&ambiguous).unwrap_err().to_string();
        assert!(err.contains("multiple backends"), "{err}");
        assert!(resolver.validate_spec(&ambiguous).is_err());
        assert!(
            resolver
                .wrap_command("echo hi", &ambiguous, None, std::path::Path::new("."))
                .is_err()
        );
    }

    // ── HPC module verification probes (issue #1656) ───────────────

    #[cfg(unix)]
    fn write_module_shim(dir: &std::path::Path, name: &str, body: &str) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    }

    #[cfg(unix)]
    fn fake_path(dir: &std::path::Path) -> std::ffi::OsString {
        std::env::join_paths([
            dir,
            std::path::Path::new("/usr/bin"),
            std::path::Path::new("/bin"),
        ])
        .expect("test PATH is joinable")
    }

    #[cfg(unix)]
    fn fake_module_body(log: &std::path::Path, reject: &str) -> String {
        format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)'; exit 0; fi\n\
             if [ \"$1\" = \"show\" ] || [ \"$1\" = \"load\" ]; then\n\
               shift\n\
               for m in \"$@\"; do\n\
                 case \"$m\" in *{reject}*) echo \"Unable to locate a modulefile for '$m'\" >&2; exit 1;; esac\n\
               done\n\
               exit 0\n\
             fi\n\
             exit 1\n",
            log.display()
        )
    }

    #[cfg(unix)]
    fn fake_modulecmd_shell_first_body(log: &std::path::Path, reject: &str) -> String {
        format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             if [ \"$1\" = \"bash\" ]; then shift; fi\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)' >&2; exit 0; fi\n\
             if [ \"$1\" = \"show\" ] || [ \"$1\" = \"load\" ]; then\n\
               shift\n\
               for m in \"$@\"; do\n\
                 case \"$m\" in *{reject}*) echo \"Unable to locate a modulefile for '$m'\" >&2; exit 1;; esac\n\
               done\n\
               exit 0\n\
             fi\n\
             exit 1\n",
            log.display()
        )
    }

    #[cfg(unix)]
    fn fake_modulecmd_direct_body(log: &std::path::Path, reject: &str) -> String {
        format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$*\" >> '{}'\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)'; exit 0; fi\n\
             if [ \"$1\" = \"show\" ] || [ \"$1\" = \"load\" ]; then\n\
               shift\n\
               for m in \"$@\"; do\n\
                 case \"$m\" in *{reject}*) echo \"Unable to locate a modulefile for '$m'\" >&2; exit 1;; esac\n\
               done\n\
               exit 0\n\
             fi\n\
             exit 1\n",
            log.display()
        )
    }

    #[test]
    fn modules_spec_parser_handles_lists_and_rejects_shell_metacharacters() {
        assert_eq!(
            parse_module_tokens(" gcc/11.2 , cuda/11.7 ").unwrap(),
            vec!["gcc/11.2", "cuda/11.7"]
        );
        assert_eq!(
            parse_module_tokens("gcc/11.2 cuda/11.7,gcc/11.2").unwrap(),
            vec!["gcc/11.2", "cuda/11.7", "gcc/11.2"]
        );
        assert_eq!(
            unique_module_tokens(&parse_module_tokens("b/2,gcc/11,b/2").unwrap()),
            vec!["b/2", "gcc/11"]
        );
        for payload in [
            "gcc/11; touch pwn",
            "gcc/11\nrm -rf /",
            "gcc/$(id)",
            "gcc/11'",
            "gcc/11 &",
            "--version",
        ] {
            let err = parse_module_tokens(payload).unwrap_err().to_string();
            assert!(
                err.contains("invalid character") || err.contains("invalid module name"),
                "{payload:?} must be rejected: {err}"
            );
        }
        let wrapped = ModulesBackend
            .wrap_command(
                "true",
                "gcc/11.2, cuda/11.7",
                None,
                std::path::Path::new("."),
            )
            .unwrap();
        assert!(
            wrapped.contains("module load gcc/11.2 cuda/11.7"),
            "{wrapped}"
        );
        assert!(
            wrapped.contains("command -v modulecmd"),
            "the wrapper must keep a modulecmd fallback when init scripts are absent: {wrapped}"
        );
    }

    #[cfg(unix)]
    fn ambient_map(path: &std::ffi::OsStr, extra: &[(&str, &str)]) -> BTreeMap<String, OsString> {
        let mut map = BTreeMap::new();
        map.insert("PATH".to_string(), path.to_os_string());
        map.insert("HOME".to_string(), std::env::temp_dir().into_os_string());
        map.insert("LANG".to_string(), OsString::from("C"));
        map.insert("OXO_FLOW_MODULE_INIT_PATHS".to_string(), OsString::new());
        for (key, value) in extra {
            map.insert((*key).to_string(), OsString::from(value));
        }
        map
    }

    #[cfg(unix)]
    fn isolated_resolver(path: &std::path::Path, extra: &[(&str, &str)]) -> EnvironmentResolver {
        EnvironmentResolver::new().with_module_probe_ambient(ambient_map(&fake_path(path), extra))
    }

    /// PATH containing a `bash` symlink and no module/modulecmd binaries at
    /// all (for Lmod-only / init-function discovery tests).
    #[cfg(unix)]
    fn bash_only_path(dir: &std::path::Path) -> OsString {
        let bash = ["/bin/bash", "/usr/bin/bash"]
            .into_iter()
            .find(|candidate| std::path::Path::new(candidate).is_file())
            .expect("a bash binary exists for probe tests");
        let link = dir.join("bash");
        if !link.exists() {
            std::os::unix::fs::symlink(bash, &link).unwrap();
        }
        dir.as_os_str().to_os_string()
    }

    #[cfg(unix)]
    #[test]
    fn modules_availability_requires_successful_meaningful_version_probe() {
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };

        let cases: [(&str, &str, bool); 7] = [
            (
                "module",
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)'; exit 0; fi\nexit 1\n",
                true,
            ),
            (
                "shell-first modulecmd",
                "#!/bin/sh\nif [ \"$1\" = \"bash\" ]; then shift; fi\nif [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0' >&2; exit 0; fi\nexit 1\n",
                true,
            ),
            (
                "direct modulecmd",
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; exit 0; fi\nexit 1\n",
                true,
            ),
            (
                "nonzero exit with output",
                "#!/bin/sh\necho 'Modules Release 5.0 (broken)'\nexit 1\n",
                false,
            ),
            ("empty output", "#!/bin/sh\nexit 0\n", false),
            (
                "error-like version output",
                "#!/bin/sh\necho \"Unknown shell type '(--version)'\"\nexit 0\n",
                false,
            ),
            (
                "non-version banner",
                "#!/bin/sh\necho 'broken wrapper'\nexit 0\n",
                false,
            ),
        ];
        for (label, body, expected) in cases {
            let dir = tempfile::tempdir().unwrap();
            // Pick the binary name by label: `module` for the module case,
            // `modulecmd` otherwise.
            let binary = if label == "module" {
                "module"
            } else {
                "modulecmd"
            };
            write_module_shim(dir.path(), binary, body);
            let resolver = isolated_resolver(dir.path(), &[]);
            let available = resolver.available_backends().contains(&"modules");
            assert_eq!(available, expected, "{label}");
            if !expected {
                let err = resolver
                    .validate_spec_with_env(&spec, &HashMap::new())
                    .unwrap_err()
                    .to_string();
                assert!(
                    !err.contains("not installed"),
                    "{label}: found-but-broken must not read as missing: {err}"
                );
            }
        }

        // Host without modulecmd/module and no init script: old diagnosis.
        let empty = tempfile::tempdir().unwrap();
        let resolver = isolated_resolver(empty.path(), &[]);
        assert!(!resolver.available_backends().contains(&"modules"));
        let err = resolver
            .validate_spec_with_env(&spec, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("modulecmd") && err.contains("not installed"),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_verifies_sequentially_and_cache_keys_on_list_and_env() {
        let dir = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let log = work.path().join("calls.log");
        write_module_shim(dir.path(), "module", &fake_module_body(&log, "missing/"));
        let resolver = isolated_resolver(dir.path(), &[]);

        let valid = EnvironmentSpec {
            modules: vec!["gcc/11.2".into(), "cuda/11.7".into()],
            ..Default::default()
        };
        resolver
            .validate_spec_with_env(&valid, &HashMap::new())
            .unwrap();
        let calls_after_first = std::fs::read_to_string(&log).unwrap();
        let loads: Vec<&str> = calls_after_first
            .lines()
            .filter(|line| line.starts_with("load "))
            .collect();
        assert_eq!(
            loads,
            vec!["load gcc/11.2", "load cuda/11.7"],
            "modules load sequentially in declared order: {calls_after_first}"
        );
        resolver
            .validate_spec_with_env(&valid, &HashMap::new())
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            calls_after_first,
            "a repeated module list reuses the cached probe"
        );

        let bad = EnvironmentSpec {
            modules: vec!["gcc/11.2".into(), "missing/1".into()],
            ..Default::default()
        };
        let err = resolver
            .validate_spec_with_env(&bad, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing/1"), "{err}");
        assert!(err.contains("unresolvable"), "{err}");
        assert!(!err.contains("gcc/11.2"), "{err}");
        let calls_after_bad = std::fs::read_to_string(&log).unwrap();
        let err_again = resolver
            .validate_spec_with_env(&bad, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert_eq!(err, err_again, "cached diagnosis is deterministic");
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            calls_after_bad,
            "the failed probe is cached too"
        );

        let setup_err = resolver
            .setup_command_with_env(&bad, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(setup_err.contains("missing/1"), "{setup_err}");
        assert!(
            resolver.pending_bootstrap_count() == 0,
            "a failed module probe must not start a bootstrap timer / ready report"
        );
        let verify_err = resolver
            .verify_command_with_env(&bad, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(verify_err.contains("missing/1"), "{verify_err}");
        assert!(
            resolver
                .verify_command_with_env(&valid, &HashMap::new())
                .unwrap()
                .is_none()
        );
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_fails_on_legacy_zero_exit_error_output() {
        // Environment Modules <5.5 / Lmod quiet can exit 0 while printing the
        // "Unable to locate a modulefile" diagnostic; output must be checked
        // regardless of exit status (issue #1656 review F1).
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "module",
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 4.8'; exit 0; fi\n\
             if [ \"$1\" = \"load\" ]; then\n\
               echo \"Unable to locate a modulefile for 'missing/1'\" >&2\n\
               exit 0\n\
             fi\n\
             exit 1\n",
        );
        let resolver = isolated_resolver(dir.path(), &[]);
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into(), "missing/1".into()],
            ..Default::default()
        };
        let err = resolver
            .validate_spec_with_env(&spec, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing/1"), "{err}");
        assert!(err.contains("unresolvable"), "{err}");
        assert!(err.contains("Unable to locate"), "{err}");
        assert!(err.contains("despite exit 0"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_fails_on_legacy_zero_exit_conflict_prereq_and_broken_diagnostics() {
        // Issue #1656 review: legacy Environment Modules and broken wrappers
        // can exit 0 while printing conflict/Tcl/prerequisite/generic-broken
        // diagnostics. Every signature must fail closed even though exit=0.
        let cases = [
            (
                "conflict",
                "ERROR:150: Module 'gcc/11.2' conflicts with the currently loaded module(s) 'clang/14'",
                &["ERROR:150", "conflict", "despite exit 0"][..],
            ),
            (
                "tcl failure",
                "ERROR:102: Tcl command execution failed: setenv(FOO,,)",
                &[
                    "ERROR:102",
                    "Tcl command execution failed",
                    "despite exit 0",
                ][..],
            ),
            (
                "prerequisite",
                "ERROR:151: Module 'gcc/11.2' depends on one of the module(s) 'dep/1'",
                &["ERROR:151", "depends on", "despite exit 0"][..],
            ),
            (
                "generic broken wrapper",
                "module system broken",
                &["broken", "despite exit 0"][..],
            ),
            (
                "bare conflicts with",
                "Module gcc/11.2 conflicts with clang/14",
                &["conflicts with", "despite exit 0"][..],
            ),
            (
                "bare depends on",
                "Module gcc/11.2 depends on dep/1",
                &["depends on", "despite exit 0"][..],
            ),
            (
                "10 errors",
                "Failed: 10 errors loading gcc/11.2",
                &["10 errors", "despite exit 0"][..],
            ),
            (
                "2 failures",
                "load failed with 2 failures",
                &["2 failures", "despite exit 0"][..],
            ),
            (
                "command not found",
                "modulecmd: command not found",
                &["command not found", "despite exit 0"][..],
            ),
            (
                "not found",
                "modulecmd: not found",
                &["not found", "despite exit 0"][..],
            ),
            (
                "no such file",
                "modulecmd: no such file or directory",
                &["no such", "despite exit 0"][..],
            ),
            (
                "bad shell",
                "modulecmd: bad shell",
                &["bad shell", "despite exit 0"][..],
            ),
            (
                "bad option",
                "modulecmd: bad option '--foo'",
                &["bad option", "despite exit 0"][..],
            ),
            (
                "not loaded",
                "gcc/11.2 not loaded",
                &["not loaded", "despite exit 0"][..],
            ),
            (
                "missing",
                "gcc/11.2 missing",
                &["missing", "despite exit 0"][..],
            ),
            (
                "unavailable",
                "gcc/11.2 unavailable",
                &["unavailable", "despite exit 0"][..],
            ),
        ];
        for (label, diagnostic, expected) in cases {
            let dir = tempfile::tempdir().unwrap();
            let body = format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 4.8'; exit 0; fi\n\
                 if [ \"$1\" = \"load\" ]; then\n\
                   printf '%s\\n' \"{diagnostic}\" >&2\n\
                   exit 0\n\
                 fi\n\
                 exit 1\n"
            );
            write_module_shim(dir.path(), "module", &body);
            let resolver = isolated_resolver(dir.path(), &[]);
            let spec = EnvironmentSpec {
                modules: vec!["gcc/11.2".into()],
                ..Default::default()
            };
            let err = resolver
                .validate_spec_with_env(&spec, &HashMap::new())
                .unwrap_err()
                .to_string();
            assert!(err.contains("unresolvable module"), "{label}: {err}");
            assert!(err.contains("gcc/11.2"), "{label}: {err}");
            for needle in expected {
                assert!(err.contains(needle), "{label}: missing {needle:?} in {err}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_rejects_command_not_found_exit_zero() {
        // A healthy-looking version probe followed by a load that exits 0 while
        // printing a canonical wrapper diagnostic must still fail closed.
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "modulecmd",
            "#!/bin/sh\n\
             if [ \"$1\" = \"bash\" ]; then shift; fi\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)' >&2; exit 0; fi\n\
             if [ \"$1\" = \"load\" ]; then echo 'modulecmd: command not found' >&2; exit 0; fi\n\
             exit 1\n",
        );
        let resolver = isolated_resolver(dir.path(), &[]);
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        let err = resolver
            .validate_spec_with_env(&spec, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("unresolvable module"), "{err}");
        assert!(err.contains("command not found"), "{err}");
        assert!(err.contains("despite exit 0"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_accepts_legacy_modules_3_version_exit_one() {
        // Environment Modules 3.x `module --version` exits 1 while printing a
        // valid VERSION=... body; that must not be classified as a broken
        // wrapper (issue #1656 review).
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "modulecmd",
            "#!/bin/sh\n\
             if [ \"$1\" != \"bash\" ]; then exit 1; fi\n\
             shift\n\
             if [ \"$1\" = \"--version\" ]; then echo 'VERSION=3.2.10'; exit 1; fi\n\
             if [ \"$1\" = \"load\" ]; then exit 0; fi\n\
             exit 1\n",
        );
        let resolver = isolated_resolver(dir.path(), &[]);
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        assert!(
            resolver.available_backends().contains(&"modules"),
            "VERSION=3.2.10 exit 1 is a valid legacy version response"
        );
        resolver
            .validate_spec_with_env(&spec, &HashMap::new())
            .expect("legacy version response must verify modules normally");
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_supports_modulecmd_shell_first_and_direct_shims() {
        let work = tempfile::tempdir().unwrap();
        let log = work.path().join("calls.log");
        for (name, body) in [
            (
                "shell-first",
                fake_modulecmd_shell_first_body(&log, "missing/"),
            ),
            ("direct", fake_modulecmd_direct_body(&log, "missing/")),
        ] {
            let dir = tempfile::tempdir().unwrap();
            write_module_shim(dir.path(), "modulecmd", &body);
            let resolver = isolated_resolver(dir.path(), &[]);
            let ok = EnvironmentSpec {
                modules: vec!["gcc/11.2".into()],
                ..Default::default()
            };
            resolver
                .validate_spec_with_env(&ok, &HashMap::new())
                .unwrap_or_else(|e| panic!("{name}: valid module must resolve: {e}"));
            let bad = EnvironmentSpec {
                modules: vec!["gcc/11.2".into(), "missing/2".into()],
                ..Default::default()
            };
            let err = resolver
                .validate_spec_with_env(&bad, &HashMap::new())
                .unwrap_err()
                .to_string();
            assert!(err.contains("missing/2"), "{name}: {err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_matches_rule_shell_env_policy_and_envvars() {
        // The fake module only resolves when MODULEPATH is /custom/modules.
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "module",
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; exit 0; fi\n\
             if [ \"$1\" = \"load\" ]; then\n\
               if [ \"$2\" = \"gcc/11.2\" ] && [ \"${MODULEPATH:-}\" = \"/custom/modules\" ]; then exit 0; fi\n\
               echo \"Unable to locate a modulefile for '${2:-}'\" >&2\n\
               exit 1\n\
             fi\n\
             exit 1\n",
        );
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };

        // Ambient MODULEPATH is NOT visible to rule shells (env_clear).
        let ambient = isolated_resolver(dir.path(), &[("MODULEPATH", "/custom/modules")]);
        let err = ambient
            .validate_spec_with_env(&spec, &HashMap::new())
            .unwrap_err()
            .to_string();
        assert!(err.contains("gcc/11.2"), "{err}");

        // Declared rule envvars MODULEPATH is visible to both probe and rule.
        let envvars = HashMap::from([("MODULEPATH".to_string(), "/custom/modules".to_string())]);
        ambient
            .validate_spec_with_env(&spec, &envvars)
            .expect("declared MODULEPATH must let the module resolve");
        ambient
            .verify_command_with_env(&spec, &envvars)
            .expect("verify uses the rule environment");

        // OXO_FLOW_ENV_PASSTHROUGH re-admits the ambient value to rule shells.
        let passthrough = isolated_resolver(
            dir.path(),
            &[
                ("MODULEPATH", "/custom/modules"),
                ("OXO_FLOW_ENV_PASSTHROUGH", "MODULEPATH"),
            ],
        );
        passthrough
            .validate_spec_with_env(&spec, &HashMap::new())
            .expect("passthrough MODULEPATH must let the module resolve");
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_supports_lmod_only_init_and_lmod_cmd() {
        let work = tempfile::tempdir().unwrap();
        let log = work.path().join("lmod.log");
        let fake_lmod = write_module_shim(
            work.path(),
            "lmod",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"bash\" ]; then shift; fi\nif [ \"$1\" = \"--version\" ]; then echo 'Modules based on Lua: Version 8.7.55' >&2; exit 0; fi\nif [ \"$1\" = \"load\" ]; then\n  case \"$2\" in *missing/*) echo \"Unable to locate a modulefile for '$2'\" >&2; exit 1;; esac\n  exit 0\nfi\nexit 1\n",
                log.display()
            ),
        );
        let init = work.path().join("lmod-init.sh");
        std::fs::write(
            &init,
            format!(
                "export LMOD_CMD='{}'\nmodule() {{ _oxo_o=\"$(\"$LMOD_CMD\" bash \"$@\")\"; _oxo_r=$?; if [ -n \"$_oxo_o\" ]; then eval \"$_oxo_o\"; return $?; fi; return $_oxo_r; }}\n",
                fake_lmod.display()
            ),
        )
        .unwrap();
        let bin = tempfile::tempdir().unwrap();
        let path = bash_only_path(bin.path());
        let ambient = ambient_map(
            &path,
            &[("OXO_FLOW_MODULE_INIT_PATHS", init.to_str().unwrap())],
        );
        let resolver = EnvironmentResolver::new().with_module_probe_ambient(ambient);
        let ok = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        assert!(resolver.available_backends().contains(&"modules"));
        resolver.validate_spec(&ok).unwrap();
        let bad = EnvironmentSpec {
            modules: vec!["missing/1".into()],
            ..Default::default()
        };
        assert!(resolver.validate_spec(&bad).is_err());

        // `$LMOD_CMD` alone (passed via rule envvars, no init script/function)
        // is also accepted as a module command fallback.
        let empty_init = ambient_map(&path, &[]);
        let resolver = EnvironmentResolver::new().with_module_probe_ambient(empty_init);
        assert!(!resolver.available_backends().contains(&"modules"));
        let envvars = HashMap::from([(
            "LMOD_CMD".to_string(),
            fake_lmod.to_string_lossy().into_owned(),
        )]);
        resolver
            .validate_spec_with_env(&ok, &envvars)
            .expect("LMOD_CMD from rule env must work");
        assert!(resolver.validate_spec_with_env(&bad, &envvars).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_sources_all_init_paths_in_order_so_last_wins() {
        // Issue #1656 review: dual-install hosts must source every matching
        // init script (not stop at the first), so a later Lmod script wins
        // over an earlier Environment Modules script.
        let work = tempfile::tempdir().unwrap();
        let first_source = work.path().join("first-source.log");
        let second_source = work.path().join("second-source.log");
        let first_load = work.path().join("first-load.log");
        let second_load = work.path().join("second-load.log");
        let first = work.path().join("modules.sh");
        std::fs::write(
            &first,
            format!(
                "echo first > '{}'\n\
                 module() {{\n\
                   if [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; return 0; fi\n\
                   if [ \"$1\" = \"load\" ]; then echo \"$2\" >> '{}'; return 1; fi\n\
                   return 1\n\
                 }}\n",
                first_source.display(),
                first_load.display()
            ),
        )
        .unwrap();
        let second = work.path().join("z00_lmod.sh");
        std::fs::write(
            &second,
            format!(
                "echo second > '{}'\n\
                 module() {{\n\
                   if [ \"$1\" = \"--version\" ]; then echo 'Modules based on Lua: Version 8.7'; return 0; fi\n\
                   if [ \"$1\" = \"load\" ]; then echo \"$2\" >> '{}'; return 0; fi\n\
                   return 1\n\
                 }}\n",
                second_source.display(),
                second_load.display()
            ),
        )
        .unwrap();
        let bin = tempfile::tempdir().unwrap();
        let init_paths = format!("{}:{}", first.display(), second.display());
        let ambient = ambient_map(
            &bash_only_path(bin.path()),
            &[("OXO_FLOW_MODULE_INIT_PATHS", init_paths.as_str())],
        );
        let resolver = EnvironmentResolver::new().with_module_probe_ambient(ambient);
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        resolver
            .validate_spec(&spec)
            .expect("the later init script's module function must win");
        assert!(first_source.exists(), "first init script must be sourced");
        assert!(
            second_source.exists(),
            "second init script must also be sourced"
        );
        assert!(
            !first_load.exists(),
            "the namespace must come from the last-sourced init script"
        );
        let loaded = std::fs::read_to_string(&second_load).unwrap();
        assert!(loaded.contains("gcc/11.2"), "{loaded}");
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_prefers_init_defined_module_function_over_path_binary() {
        let work = tempfile::tempdir().unwrap();
        let init_log = work.path().join("init.log");
        let path_log = work.path().join("path.log");
        let init_tool = write_module_shim(
            work.path(),
            "init-modulecmd",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"bash\" ]; then shift; fi\nif [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0' >&2; exit 0; fi\nif [ \"$1\" = \"load\" ]; then case \"$2\" in *missing/*) exit 1;; esac; exit 0; fi\nexit 1\n",
                init_log.display()
            ),
        );
        let init = work.path().join("modules.sh");
        std::fs::write(
            &init,
            format!(
                "module() {{ _oxo_o=\"$('{}' bash \"$@\")\"; _oxo_r=$?; if [ -n \"$_oxo_o\" ]; then eval \"$_oxo_o\"; return $?; fi; return $_oxo_r; }}\n",
                init_tool.display()
            ),
        )
        .unwrap();
        let bin = tempfile::tempdir().unwrap();
        // Conflicting PATH binary that rejects every load: the sourced init
        // function shadows it, matching the rule wrapper's `command -v module`.
        write_module_shim(
            bin.path(),
            "module",
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; exit 0; fi\nexit 1\n",
                path_log.display()
            ),
        );
        let ambient = ambient_map(
            &bash_only_path(bin.path()),
            &[("OXO_FLOW_MODULE_INIT_PATHS", init.to_str().unwrap())],
        );
        let resolver = EnvironmentResolver::new().with_module_probe_ambient(ambient);
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        resolver
            .validate_spec(&spec)
            .expect("init-defined module function must win over PATH binary");
        let init_calls = std::fs::read_to_string(&init_log).unwrap();
        assert!(init_calls.contains("load gcc/11.2"), "{init_calls}");
        assert!(
            !path_log.exists(),
            "the shadowed PATH module binary must not be invoked"
        );
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_verifies_declared_load_order_and_prerequisites() {
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "modulecmd",
            "#!/bin/sh\n\
             if [ \"$1\" = \"bash\" ]; then shift; fi\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; exit 0; fi\n\
             if [ \"$1\" = \"load\" ]; then\n\
               shift\n\
               case \"$1\" in\n\
                 dep/1) printf 'export OXO_LOADED=\"${OXO_LOADED:-}:dep/1\"\\n'; exit 0;;\n\
                 app/1)\n\
                   case \"${OXO_LOADED:-}\" in\n\
                     *:dep/1*) printf 'export OXO_APP=1\\n'; exit 0;;\n\
                     *) echo 'ERROR: dependency dep/1 not loaded' >&2; exit 1;;\n\
                   esac;;\n\
                 *) echo \"Unable to locate a modulefile for '$1'\" >&2; exit 1;;\n\
               esac\n\
             fi\n\
             exit 1\n",
        );
        let resolver = isolated_resolver(dir.path(), &[]);
        let ordered = EnvironmentSpec {
            modules: vec!["dep/1".into(), "app/1".into()],
            ..Default::default()
        };
        resolver
            .validate_spec(&ordered)
            .expect("sequential load must let app/1 see dep/1's emitted env");
        let reversed = EnvironmentSpec {
            modules: vec!["app/1".into(), "dep/1".into()],
            ..Default::default()
        };
        let err = resolver.validate_spec(&reversed).unwrap_err().to_string();
        assert!(err.contains("app/1"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn module_probe_timeout_honors_env_var_and_rejects_invalid_values() {
        let dir = tempfile::tempdir().unwrap();
        let default = isolated_resolver(dir.path(), &[]);
        assert_eq!(
            default.module_probe_timeout(),
            std::time::Duration::from_secs(30)
        );
        let custom = isolated_resolver(dir.path(), &[("OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS", "45")]);
        assert_eq!(
            custom.module_probe_timeout(),
            std::time::Duration::from_secs(45)
        );
        for invalid in ["0", "", "not-a-number", "18446744073709551616"] {
            let resolver = isolated_resolver(
                dir.path(),
                &[("OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS", invalid)],
            );
            assert_eq!(
                resolver.module_probe_timeout(),
                std::time::Duration::from_secs(30),
                "invalid value {invalid:?} must fall back to the default"
            );
        }
        // Oversized positive values are capped so deadline arithmetic can
        // never overflow (issue #1656 review).
        let max_secs = u64::MAX.to_string();
        let trillion = "1000000000000".to_string();
        for huge in [max_secs.as_str(), trillion.as_str()] {
            let resolver =
                isolated_resolver(dir.path(), &[("OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS", huge)]);
            assert_eq!(
                resolver.module_probe_timeout(),
                std::time::Duration::from_secs(crate::module_probe::MAX_MODULE_PROBE_TIMEOUT_SECS),
                "oversized timeout {huge} must be capped"
            );
        }

        // Fully exercise a probe under the overflowing value: the cached
        // timeout and the probe deadline must not panic.
        write_module_shim(
            dir.path(),
            "module",
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)'; exit 0; fi\n\
             if [ \"$1\" = \"load\" ]; then exit 0; fi\n\
             exit 1\n",
        );
        let huge_resolver = isolated_resolver(
            dir.path(),
            &[("OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS", max_secs.as_str())],
        );
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        huge_resolver
            .validate_spec(&spec)
            .expect("capped timeout must not overflow or poison the probe cache");
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_times_out_instead_of_blocking_forever() {
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "module",
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; exit 0; fi\nsleep 5\nexit 0\n",
        );
        let resolver = isolated_resolver(dir.path(), &[])
            .with_module_probe_timeout(std::time::Duration::from_millis(150));
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let err = resolver.validate_spec(&spec).unwrap_err().to_string();
        assert!(err.contains("timed out"), "{err}");
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "timeout must bound the probe: {:?}",
            start.elapsed()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn modules_probe_async_prepare_times_out_without_blocking_worker() {
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "module",
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; exit 0; fi\nsleep 5\nexit 0\n",
        );
        let resolver = isolated_resolver(dir.path(), &[])
            .with_module_probe_timeout(std::time::Duration::from_millis(150));
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let err = resolver
            .prepare_module_probe_async(&spec, &HashMap::new())
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("timed out"), "{err}");
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn modules_probe_async_prepare_uses_blocking_pool_and_caches() {
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "module",
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'Modules 5.0'; exit 0; fi\nif [ \"$1\" = \"load\" ]; then exit 0; fi\nexit 1\n",
        );
        let resolver = isolated_resolver(dir.path(), &[]);
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        resolver
            .prepare_module_probe_async(&spec, &HashMap::new())
            .await
            .unwrap();
        assert!(resolver.validate_spec(&spec).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_distinguishes_not_found_from_broken_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "modulecmd",
            "#!/bin/sh\necho 'Modules Release 5.0 (broken)' >&2\nexit 1\n",
        );
        let resolver = isolated_resolver(dir.path(), &[]);
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        let err = resolver.validate_spec(&spec).unwrap_err().to_string();
        assert!(err.contains("modulecmd"), "{err}");
        assert!(err.contains("found"), "{err}");
        assert!(err.contains("version probe"), "{err}");
        assert!(!err.contains("not installed"), "{err}");

        let empty = tempfile::tempdir().unwrap();
        write_module_shim(empty.path(), "modulecmd", "#!/bin/sh\nexit 0\n");
        let resolver = isolated_resolver(empty.path(), &[]);
        let err = resolver.validate_spec(&spec).unwrap_err().to_string();
        assert!(err.contains("found"), "{err}");
        assert!(err.contains("no version output"), "{err}");
        assert!(!err.contains("not installed"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn module_system_error_banner_exit_zero_is_rejected() {
        // A wrapper printing a bare ending "error" word (not "error:") must
        // not pass the version or load checks just because it contains
        // "module" (issue #1656 review).
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "module",
            "#!/bin/sh\n\
             if [ \"$1\" = \"--version\" ]; then echo 'module system error'; exit 0; fi\n\
             if [ \"$1\" = \"load\" ]; then echo 'module system error'; exit 0; fi\n\
             exit 1\n",
        );
        let resolver = isolated_resolver(dir.path(), &[]);
        assert!(!resolver.available_backends().contains(&"modules"));
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        let err = resolver.validate_spec(&spec).unwrap_err().to_string();
        assert!(err.contains("version probe failed"), "{err}");
        assert!(err.contains("error-like"), "{err}");
        assert!(!err.contains("not installed"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn direct_only_modulecmd_with_shell_probe_error_is_detected() {
        // A direct-only wrapper rejects the shell-first form with a non-version
        // error; style detection must fall back to direct invocation instead
        // of treating the error text as a shell-first version response.
        let dir = tempfile::tempdir().unwrap();
        write_module_shim(
            dir.path(),
            "modulecmd",
            "#!/bin/sh\n\
             if [ \"$1\" = \"bash\" ]; then echo 'modulecmd: bad shell' >&2; exit 2; fi\n\
             if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)'; exit 0; fi\n\
             if [ \"$1\" = \"load\" ]; then exit 0; fi\n\
             exit 1\n",
        );
        let resolver = isolated_resolver(dir.path(), &[]);
        assert!(resolver.available_backends().contains(&"modules"));
        let spec = EnvironmentSpec {
            modules: vec!["gcc/11.2".into()],
            ..Default::default()
        };
        resolver
            .validate_spec(&spec)
            .expect("direct-only modulecmd must be invoked without the shell argument");
    }

    #[cfg(unix)]
    #[test]
    fn modules_probe_accepts_benign_exit_zero_load_banners() {
        for banner in [
            "Loaded gcc/11.2 (requires glibc/2.28)",
            "gcc/11.2 loaded (depends on glibc/2.28)",
            "gcc loaded with no failures (depends on glibc/2.28)",
            "gcc/11.2 (depends on glibc/2.28) loaded",
            "gcc/11.2 loaded with no error",
            "No error loading module gcc/11.2",
            "conflict resolved; gcc/11.2 loaded",
            "gcc/11.2 loaded (no conflicts)",
            "gcc/11.2 loaded (conflicts resolved)",
            "gcc/11.2 loaded (conflict has been resolved)",
            "gcc/11.2 loaded (conflicts have been resolved)",
            "gcc/11.2 loaded (fail-safe mode)",
            "gcc/11.2 loaded (errors: 0)",
            "gcc/11.2 loaded (failures: 0)",
            "gcc/11.2 loaded (prerequisites satisfied)",
            "gcc/11.2 loaded (prerequisites have been satisfied)",
        ] {
            let dir = tempfile::tempdir().unwrap();
            write_module_shim(
                dir.path(),
                "modulecmd",
                &format!(
                    "#!/bin/sh\n\
                     if [ \"$1\" = \"bash\" ]; then shift; fi\n\
                     if [ \"$1\" = \"--version\" ]; then echo 'Modules Release 5.0 (fake)' >&2; exit 0; fi\n\
                     if [ \"$1\" = \"load\" ]; then echo '{banner}' >&2; exit 0; fi\n\
                     exit 1\n"
                ),
            );
            let resolver = isolated_resolver(dir.path(), &[]);
            let spec = EnvironmentSpec {
                modules: vec!["gcc/11.2".into()],
                ..Default::default()
            };
            resolver
                .validate_spec(&spec)
                .unwrap_or_else(|error| panic!("benign banner {banner:?} rejected: {error}"));
        }
    }
}
