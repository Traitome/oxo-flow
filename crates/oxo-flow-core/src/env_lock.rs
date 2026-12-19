//! Environment-lock identity recorded in run provenance (issue #1274, design
//! bet 4 "cryptographic provenance").
//!
//! ## Why this exists
//!
//! The preregistered cross-architecture contrast (audit
//! `docs/superpowers/audits/cross-arch-provenance-2026-11-19.md`, PR-01 §C4)
//! requires the two observation arms to share an *identical environment lock*
//! before any architecture claim can be made. The first field observation was
//! OS-confounded **by construction**: the `system` environment backend supplies
//! NEITHER an environment-lock hash NOR a container image digest, so nothing
//! was held constant across hosts and the primary result is INVALID as claimed.
//!
//! This module is the in-repo prerequisite that makes a future two-arm re-run
//! possible: it records a per-rule *environment-lock identity* in the run
//! checkpoint, so a re-run can prove or deny environment-lock equality instead
//! of assuming it. **No two-arm measurement is claimed here** — this is the
//! recording layer only.
//!
//! ## Identity, per backend
//!
//! - **container** (`docker`/`singularity`): the resolved image *digest*
//!   (`repo@sha256:...`), not just the tag, when the runtime can report one
//!   offline. When it cannot, the explicit sentinel [`ENV_LOCK_UNRESOLVED`] is
//!   recorded — a digest is **never fabricated**.
//! - **env backends** (`pixi`/`conda`/`mamba`/`venv`): a deterministic
//!   SHA-256 *lock hash* over the resolved environment spec files (the locked
//!   package set / manifest, including the sibling `pixi.lock`). The file set
//!   is key-ordered so the hash is stable across hosts.
//! - **`system`** (and any rule with no lockable environment content): the
//!   explicit sentinel [`ENV_LOCK_UNAVAILABLE`] — a caller can detect it. A
//!   constant hash over an empty fingerprint would be *misleading* evidence of
//!   equality, so we do not manufacture one.
//!
//! Every recorded value is a self-describing `"<kind>|<value>"` string:
//!
//! ```text
//! docker|biocontainers/bwa@sha256:abcd...      resolved container digest
//! docker|unresolved                            container digest not obtainable
//! pixi|sha256:abcd...                          env lock hash
//! system|unavailable                            backend supplies no lock
//! ```
//!
//! Use [`env_lock_is_resolved`] to test whether a recorded value carries real
//! lock content.
//!
//! ## Reuse
//!
//! The spec-file enumeration and the content hashing are NOT retyped here:
//! `crate::config_impact::environment_spec_files` enumerates the same
//! pixi/conda/mamba/venv manifests (and the pixi sibling lockfile) the rule
//! fingerprint already reads, and
//! [`crate::executor::checkpoint::compute_file_checksum`] is the canonical
//! streaming SHA-256 used for output integrity. The NUL-framed hashing loop
//! mirrors `config_impact::rule_fingerprint_impl`.
//!
//! ## Per-pass digest cache (issue #1611)
//!
//! Fan-out turns one shared `conda`/`pixi`/`venv` spec into one rule per
//! sample, so hashing each rule's spec independently reads the same file
//! once per rule; `LockState` then hashed every spec again during declared
//! software collection. `EnvSpecDigestCache` is a bounded, pass-scoped cache
//! threaded through the environment-lock, declared-software, and lock-script
//! paths so each distinct file is read and hashed at most once per
//! observation (the conda/mamba YAML `name:` is parsed from that same read),
//! with identical labels, digests, and sentinels.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Sentinel: the environment lock exists but could not be resolved offline
/// (e.g. a container image whose digest the runtime cannot report without a
/// pull). A caller can test for it rather than trusting a fabricated digest.
pub const ENV_LOCK_UNRESOLVED: &str = "unresolved";

/// Sentinel: the backend supplies no lockable environment content at all (the
/// `system` backend, or a rule with no declared environment). Recorded
/// explicitly so a caller can tell "no lock" apart from "lock not resolved".
pub const ENV_LOCK_UNAVAILABLE: &str = "unavailable";

/// Whether a recorded environment-lock value carries real lock content (a
/// resolved container digest or a lock hash) rather than one of the two
/// explicit sentinels. Cross-arch equality can only be asserted for resolved
/// values.
#[must_use]
pub fn env_lock_is_resolved(value: &str) -> bool {
    !value.ends_with(ENV_LOCK_UNRESOLVED) && !value.ends_with(ENV_LOCK_UNAVAILABLE)
}

/// Maximum number of distinct file paths one [`EnvSpecDigestCache`] retains.
///
/// Real workflows share a handful of manifests/scripts; the ceiling only
/// bounds memory for a pathological workflow naming a distinct file in every
/// rule. Once full, new paths are still hashed correctly but not retained.
const ENV_SPEC_DIGEST_CACHE_MAX_ENTRIES: usize = 4096;

/// One cache entry: the full-file SHA-256 digest when the file was readable,
/// plus the conda/mamba YAML `name:` parsed from that same streamed read
/// (`None` when absent, empty, or the content is not valid UTF-8).
#[derive(Clone, Debug)]
struct CachedEnvSpec {
    digest: Option<String>,
    yaml_name: Option<String>,
}

impl CachedEnvSpec {
    fn unreadable() -> Self {
        Self {
            digest: None,
            yaml_name: None,
        }
    }
}

/// Opens one environment-spec/script file as a buffered regular-file reader
/// for the pass. Production uses [`open_env_spec_file`]; tests wrap it to
/// count actual file opens (issue #1611).
pub(crate) type EnvSpecOpener<'a> =
    &'a dyn Fn(&Path) -> crate::error::Result<std::io::BufReader<std::fs::File>>;

/// Production opener: the canonical stat-gated regular-file open shared with
/// [`crate::executor::checkpoint::compute_file_checksum`] (issue #714 keeps a
/// writer-less FIFO from blocking).
pub(crate) fn open_env_spec_file(
    path: &Path,
) -> crate::error::Result<std::io::BufReader<std::fs::File>> {
    crate::executor::checkpoint::open_buffered_file_for_checksum(path)
}

/// Bounded, per-pass cache of full-file SHA-256 digests (and the YAML `name:`
/// parsed from the same read) for the files a lock/identity observation
/// hashes: environment spec files, declared-software spec files, and
/// lock-pinned scripts (issue #1611).
///
/// Entries are keyed by canonical path when the file resolves, falling back
/// to the exact resolved path when canonicalization fails (e.g. a missing
/// file). A cached failure (`None`) represents "missing/unreadable/non-regular":
/// repeated rules skip the opener and hasher for that path (the path-key
/// canonicalization still runs on every lookup), so an absent path is not
/// re-opened per rule. The cache is created and dropped by one pass; there is
/// no global or static memo.
pub(crate) struct EnvSpecDigestCache<'a> {
    entries: HashMap<PathBuf, CachedEnvSpec>,
    max_entries: usize,
    opener: EnvSpecOpener<'a>,
}

/// Cache key: canonical path when it resolves, else the exact path.
fn env_digest_cache_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl EnvSpecDigestCache<'static> {
    /// A fresh bounded cache using the production opener.
    pub(crate) fn new() -> Self {
        Self::with_opener(&open_env_spec_file)
    }
}

impl<'a> EnvSpecDigestCache<'a> {
    /// A fresh bounded cache with an injected opener (tests wrap
    /// [`open_env_spec_file`] to count actual file reads).
    pub(crate) fn with_opener(opener: EnvSpecOpener<'a>) -> Self {
        Self::with_capacity_and_opener(ENV_SPEC_DIGEST_CACHE_MAX_ENTRIES, opener)
    }

    fn with_capacity_and_opener(max_entries: usize, opener: EnvSpecOpener<'a>) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries,
            opener,
        }
    }

    /// Stream `path` through SHA-256 while parsing a conda/mamba YAML `name:`
    /// from the same chunks. One opener call = one file read for both facts.
    fn load(&self, path: &Path) -> CachedEnvSpec {
        let Ok(reader) = (self.opener)(path) else {
            return CachedEnvSpec::unreadable();
        };
        let mut parser = EnvYamlNameParser::new();
        match crate::executor::checkpoint::hash_reader_with_algorithm(
            reader,
            crate::executor::checkpoint::OutputChecksumAlgorithm::Sha256,
            |chunk| parser.feed(chunk),
        ) {
            Ok(digest) => CachedEnvSpec {
                digest: Some(digest),
                yaml_name: parser.finish(),
            },
            Err(_) => CachedEnvSpec::unreadable(),
        }
    }

    fn probe(&mut self, path: &Path) -> CachedEnvSpec {
        let key = env_digest_cache_key(path);
        if let Some(cached) = self.entries.get(&key) {
            return cached.clone();
        }
        let loaded = self.load(path);
        if self.entries.len() < self.max_entries {
            self.entries.insert(key, loaded.clone());
        }
        loaded
    }

    /// Cached digest of `path`: `Some("sha256:<hex>")` when hashing succeeded,
    /// `None` when it failed (missing, unreadable, or non-regular). Callers
    /// map `None` to their existing sentinel/note, preserving their output.
    pub(crate) fn digest(&mut self, path: &Path) -> Option<String> {
        self.probe(path).digest
    }

    /// Digest plus the YAML `name:` parsed from the same streamed read.
    /// Outer `None` means the file could not be read/hashed (same as
    /// [`Self::digest`]); the inner `Option` is the non-empty `name:` value,
    /// `None` when absent or the content is not valid UTF-8.
    pub(crate) fn digest_and_yaml_name(&mut self, path: &Path) -> Option<(String, Option<String>)> {
        let entry = self.probe(path);
        entry.digest.map(|digest| (digest, entry.yaml_name))
    }

    /// Environment-lock face of [`Self::digest`]: a readable spec yields its
    /// `sha256:<hex>` digest; a missing/unreadable one yields the explicit
    /// [`ENV_LOCK_UNRESOLVED`] sentinel, never a fabricated digest.
    pub(crate) fn digest_or_unresolved(&mut self, path: &Path) -> String {
        self.digest(path)
            .unwrap_or_else(|| ENV_LOCK_UNRESOLVED.to_string())
    }
}

/// Incremental extractor for a conda/mamba env file's YAML `name:` field,
/// fed the same streaming chunks as the SHA-256 hasher (issue #1611).
///
/// Reproduces the previous whole-file derivation byte for byte: the whole
/// file must be valid UTF-8 (any invalid byte discards a name found earlier),
/// and the first line whose trimmed form starts with `name:`/`name :` and
/// carries a non-empty value wins.
struct EnvYamlNameParser {
    line: Vec<u8>,
    name: Option<String>,
    valid_utf8: bool,
}

impl EnvYamlNameParser {
    fn new() -> Self {
        Self {
            line: Vec::new(),
            name: None,
            valid_utf8: true,
        }
    }

    fn feed(&mut self, chunk: &[u8]) {
        if !self.valid_utf8 {
            return;
        }
        for &byte in chunk {
            if byte == b'\n' {
                self.finish_line();
                if !self.valid_utf8 {
                    return;
                }
            } else {
                self.line.push(byte);
            }
        }
    }

    fn finish(mut self) -> Option<String> {
        if self.valid_utf8 {
            self.finish_line();
        }
        if self.valid_utf8 { self.name } else { None }
    }

    fn finish_line(&mut self) {
        let line = std::mem::take(&mut self.line);
        let Ok(line) = std::str::from_utf8(&line) else {
            self.valid_utf8 = false;
            self.name = None;
            return;
        };
        if self.name.is_some() {
            return;
        }
        let trimmed = line.trim();
        let is_name = trimmed.starts_with("name:") || trimmed.starts_with("name :");
        if !is_name {
            return;
        }
        let value = trimmed
            .split_once(':')
            .map(|(_, v)| v)
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_matches('\'');
        if !value.is_empty() {
            self.name = Some(value.to_string());
        }
    }
}

/// Compute the per-rule environment-lock identity for a workflow, keyed by
/// rule name. Runs entirely offline and never fails the caller: a spec file it
/// cannot read, or a container digest it cannot resolve, degrades to an
/// explicit sentinel.
///
/// `workflow_path` is the workflow file; environment spec paths resolve
/// relative to its parent directory (the same base `collect_software_versions`
/// uses). `None` keeps spec strings only — file-backed specs degrade to
/// [`ENV_LOCK_UNRESOLVED`].
#[must_use]
pub fn compute_env_lock_identity(
    config: &crate::config::WorkflowConfig,
    workflow_path: Option<&Path>,
) -> BTreeMap<String, String> {
    compute_env_lock_identity_with_prefer(config, workflow_path, None)
}

/// Operator-preference-aware variant of [`compute_env_lock_identity`] (issue
/// #1605): the identity is attributed to the backend actually selected for
/// each rule by
/// [`crate::rule::EnvironmentSpec::selected_backend_offline`] under
/// `operator_prefer` (`OXO_FLOW_ENV_PREFER` / `[cluster]
/// environment_prefer`), and only that backend's spec files / container image
/// contribute to the lock. Switching the selected backend therefore changes
/// the environment-lock identity, invalidating any lockfile or checkpoint
/// that pinned the previous backend.
#[must_use]
pub fn compute_env_lock_identity_with_prefer(
    config: &crate::config::WorkflowConfig,
    workflow_path: Option<&Path>,
    operator_prefer: Option<&[String]>,
) -> BTreeMap<String, String> {
    compute_env_lock_identity_with(
        config,
        workflow_path,
        &default_container_digest,
        operator_prefer,
    )
}

/// Testable core of [`compute_env_lock_identity`]: the container-digest source
/// is injected so the container branch can be exercised deterministically
/// without a container runtime. Spec-file digests resolve through a fresh
/// pass cache created here.
fn compute_env_lock_identity_with(
    config: &crate::config::WorkflowConfig,
    workflow_path: Option<&Path>,
    container_digest: &dyn Fn(&str, &str) -> String,
    operator_prefer: Option<&[String]>,
) -> BTreeMap<String, String> {
    let mut cache = EnvSpecDigestCache::new();
    compute_env_lock_identity_with_cache(
        config,
        workflow_path,
        container_digest,
        operator_prefer,
        &mut cache,
    )
}

/// [`compute_env_lock_identity_with`] with a caller-owned pass cache (issue
/// #1611), so tests can inject a counting opener and a larger pass can share
/// one cache across observations.
fn compute_env_lock_identity_with_cache(
    config: &crate::config::WorkflowConfig,
    workflow_path: Option<&Path>,
    container_digest: &dyn Fn(&str, &str) -> String,
    operator_prefer: Option<&[String]>,
    cache: &mut EnvSpecDigestCache<'_>,
) -> BTreeMap<String, String> {
    compute_env_lock_identity_pass(
        config,
        workflow_path,
        container_digest,
        operator_prefer,
        |_, _| None,
        cache,
    )
}

/// Shared pass loop for the identity variants: `selected_backend` supplies
/// the resolved backend (`None` = static offline selection), receiving the
/// rule's declared `envvars` so module availability/fallback selection
/// matches execution (issue #1656 review). `cache` memoizes spec-file digests
/// across all rules of the pass.
fn compute_env_lock_identity_pass(
    config: &crate::config::WorkflowConfig,
    workflow_path: Option<&Path>,
    container_digest: &dyn Fn(&str, &str) -> String,
    operator_prefer: Option<&[String]>,
    selected_backend: impl Fn(
        &crate::rule::EnvironmentSpec,
        &std::collections::HashMap<String, String>,
    ) -> Option<&'static str>,
    cache: &mut EnvSpecDigestCache<'_>,
) -> BTreeMap<String, String> {
    let base_dir = workflow_path.map(crate::parent_dir);
    let mut out = BTreeMap::new();
    for rule in &config.rules {
        let env = config.resolve_environment(rule).unwrap_or_default();
        let selected = selected_backend(&env, &rule.envvars);
        out.insert(
            rule.name.clone(),
            rule_env_lock_identity(
                &env,
                base_dir,
                container_digest,
                operator_prefer,
                selected,
                cache,
            ),
        );
    }
    out
}

/// Operator-preference- and host-capability-aware identity (issue #1605):
/// each rule's identity is attributed to the backend the resolver actually
/// selects on this host under `operator_prefer` (author `prefer` + operator
/// preference + availability fallback), and only that backend's spec files /
/// container image contribute. `lock` generation and `run --locked`
/// verification both derive identity here, so a host that would fall back to
/// a different backend than the pinned one observes drift and fails closed
/// instead of silently executing a different environment.
#[must_use]
pub fn compute_env_lock_identity_resolved(
    config: &crate::config::WorkflowConfig,
    workflow_path: Option<&Path>,
    operator_prefer: Option<&[String]>,
) -> BTreeMap<String, String> {
    let mut cache = EnvSpecDigestCache::new();
    compute_env_lock_identity_resolved_with_cache(
        config,
        workflow_path,
        operator_prefer,
        &mut cache,
    )
}

/// Pass-sharing variant of [`compute_env_lock_identity_resolved`] (issue
/// #1611): spec-file digests resolve through `cache`, letting one
/// [`crate::workflow_lock::LockState`] observation hash each shared spec once
/// across environment identity, declared software, and pinned scripts.
pub(crate) fn compute_env_lock_identity_resolved_with_cache(
    config: &crate::config::WorkflowConfig,
    workflow_path: Option<&Path>,
    operator_prefer: Option<&[String]>,
    cache: &mut EnvSpecDigestCache<'_>,
) -> BTreeMap<String, String> {
    let resolver = crate::environment::EnvironmentResolver::new()
        .with_operator_prefer(operator_prefer.map(<[String]>::to_vec));
    compute_env_lock_identity_pass(
        config,
        workflow_path,
        &default_container_digest,
        operator_prefer,
        |env, envvars| Some(resolver.selected_backend_or_offline_with_env(env, envvars)),
        cache,
    )
}

/// Whether an `environment_spec_files` label belongs to the spec-file set
/// of `backend` (issue #1605). Only the SELECTED backend's files contribute
/// to the lock, so flipping `prefer` (or an operator override) changes the
/// identity even when several backends are declared.
fn spec_label_matches_backend(label: &str, backend: &str) -> bool {
    match backend {
        "conda" => label.starts_with("environment_file:conda:"),
        "mamba" => label.starts_with("environment_file:mamba:"),
        "pixi" => {
            label.starts_with("environment_file:pixi:")
                || label.starts_with("environment_file:pixi.lock:")
        }
        "venv" => {
            label.starts_with("environment_file:venv:")
                || label.starts_with("environment_file:venv_requirements:")
        }
        _ => false,
    }
}

fn rule_env_lock_identity(
    env: &crate::rule::EnvironmentSpec,
    base_dir: Option<&Path>,
    container_digest: &dyn Fn(&str, &str) -> String,
    operator_prefer: Option<&[String]>,
    selected_backend: Option<&'static str>,
    cache: &mut EnvSpecDigestCache<'_>,
) -> String {
    let kind = selected_backend.unwrap_or_else(|| env.selected_backend_offline(operator_prefer));
    let mut pairs: Vec<(String, String)> = Vec::new();

    // A spec declaring no backend at all yet carrying a file-backed spec
    // (the legacy venv_requirements-only shape) keeps the pre-#1605 hashing;
    // every declared backend hashes only its own selected spec files.
    let filter_to_selected = !env.declared_backends().is_empty();

    if let Some(base) = base_dir {
        for (label, path) in crate::config_impact::environment_spec_files(env, base) {
            if filter_to_selected && !spec_label_matches_backend(&label, kind) {
                continue;
            }
            let digest = cache.digest_or_unresolved(&path);
            pairs.push((label, digest));
        }
    }
    if kind == "modules" && !env.modules.is_empty() {
        // HPC modules are part of the environment; their declared order is
        // semantic (load order), so it is preserved rather than sorted.
        pairs.push(("modules".to_string(), env.modules.join(",")));
    }

    let container = match kind {
        "docker" => env.docker.as_deref().map(|spec| ("docker", spec)),
        "singularity" => env.singularity.as_deref().map(|spec| ("singularity", spec)),
        _ => None,
    };

    // A pure-container rule's identity IS the resolved digest — not a hash of
    // a hash — matching the two-arm comparison the audit calls for.
    if pairs.is_empty() {
        if let Some((backend, spec)) = container {
            let digest = resolve_or_sentinel(container_digest(backend, spec));
            return format!("{backend}|{digest}");
        }
        return format!("{kind}|{ENV_LOCK_UNAVAILABLE}");
    }

    if let Some((backend, spec)) = container {
        let digest = resolve_or_sentinel(container_digest(backend, spec));
        pairs.push((backend.to_string(), digest));
    }

    // If any component is an explicit sentinel, the rule's lock is NOT fully
    // resolved. Surface that as a detectable sentinel rather than baking the
    // placeholder text into a hash: two hosts that each failed to resolve a
    // *different* spec would otherwise hash to the same `sha256:...` value and
    // read as equal evidence — a false cross-arch match.
    if pairs.iter().any(|(_, value)| !env_lock_is_resolved(value)) {
        return format!("{kind}|{ENV_LOCK_UNRESOLVED}");
    }

    format!("{kind}|sha256:{}", lock_hash(&pairs))
}

fn resolve_or_sentinel(resolved: String) -> String {
    if resolved.trim().is_empty() {
        ENV_LOCK_UNRESOLVED.to_string()
    } else {
        resolved
    }
}

/// Default container-digest resolver: best-effort, offline, never pulls.
fn default_container_digest(backend: &str, spec: &str) -> String {
    local_container_digest(backend, spec).unwrap_or_default()
}

/// The container digest a LOCAL runtime can report offline for `spec`, or
/// `None` when it cannot (issue #1388 reuses this for the cluster-image
/// provenance record).
///
/// Only `docker` is queried, with `docker image inspect` — the same offline
/// check [`compute_env_lock_identity`] uses. It never pulls (a pull is a
/// network side effect the recording layer must not have) and never invents a
/// value: an absent image or unreachable daemon is `None`.
#[must_use]
pub fn local_container_digest(backend: &str, spec: &str) -> Option<String> {
    match backend {
        "docker" => {
            let digest = docker_image_digest(spec);
            if digest.trim().is_empty() {
                None
            } else {
                Some(digest)
            }
        }
        _ => None,
    }
}

/// Local, offline `docker image inspect` digest query. Returns the empty
/// string when the image is absent or the daemon is unreachable — it never
/// pulls (a pull is a network side effect the recording layer must not have).
///
/// Bounded by [`DOCKER_DIGEST_TIMEOUT`]: a blackholed `DOCKER_HOST` would
/// otherwise stall run start for the docker CLI's own connect timeout on every
/// ruled image (issue #1388 review M11). A timeout is the same "unresolved"
/// answer as a missing image — never a fabricated digest.
fn docker_image_digest(spec: &str) -> String {
    use std::io::Read;
    use std::process::Stdio;
    let Ok(mut child) = std::process::Command::new("docker")
        .args([
            "image",
            "inspect",
            "--format",
            "{{if .RepoDigests}}{{index .RepoDigests 0}}{{end}}",
            spec,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return String::new();
    };
    let deadline = std::time::Instant::now() + DOCKER_DIGEST_TIMEOUT;
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return String::new();
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return String::new();
            }
        }
    };
    if !outcome.is_some_and(|status| status.success()) {
        return String::new();
    }
    let mut digest = String::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_string(&mut digest);
    }
    digest.trim().to_string()
}

/// Ceiling for one offline container-digest query (see
/// [`docker_image_digest`]).
const DOCKER_DIGEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Key-ordered lock hash over `(label, value)` pairs: sorts a copy so
/// insertion/host order never leaks into the digest (the persisted-artifact
/// order-independence invariant).
fn lock_hash(pairs: &[(String, String)]) -> String {
    let mut sorted: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    sorted.sort();
    nulframed_sha256(&sorted)
}

/// NUL-framed SHA-256 over label/value pairs — the same unambiguous framing
/// `config_impact::rule_fingerprint_impl` uses.
fn nulframed_sha256(pairs: &[(&str, &str)]) -> String {
    let mut hasher = Sha256::new();
    for (label, content) in pairs {
        hasher.update(label.as_bytes());
        hasher.update([0u8]);
        hasher.update(content.as_bytes());
        hasher.update([0u8]);
    }
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a config through the canonical TOML parse path from a `[[rules]]`
    /// fragment, so the fixtures exercise the real resolver, not hand-built
    /// structs.
    fn config_with(rules_toml: &str) -> crate::config::WorkflowConfig {
        let toml = format!("[workflow]\nname = \"t\"\nversion = \"1.0\"\n\n{rules_toml}");
        crate::config::WorkflowConfig::parse(&toml).unwrap()
    }

    // (a) determinism: the same resolved spec hashes to the same identity.
    #[test]
    fn lock_identity_is_deterministic() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("env.yaml"),
            "dependencies:\n  - bwa=0.7.17\n",
        )
        .unwrap();
        let cfg = config_with(
            "[[rules]]\nname = \"align\"\nshell = \"true\"\n\n[rules.environment]\nconda = \"env.yaml\"\n",
        );
        let wf = dir.path().join("wf.oxoflow");

        let a = compute_env_lock_identity(&cfg, Some(&wf));
        let b = compute_env_lock_identity(&cfg, Some(&wf));
        assert_eq!(a, b, "lock identity must be deterministic");
        assert!(a.contains_key("align"));
        assert!(env_lock_is_resolved(a.get("align").unwrap()));
    }

    // (b) key-order independence: the lock hash must not depend on pair order.
    #[test]
    fn lock_hash_is_order_independent() {
        let forward = lock_hash(&[
            (
                "environment_file:conda:env.yaml".to_string(),
                "sha256:aa".to_string(),
            ),
            ("modules".to_string(), "gcc/11.2".to_string()),
        ]);
        let reverse = lock_hash(&[
            ("modules".to_string(), "gcc/11.2".to_string()),
            (
                "environment_file:conda:env.yaml".to_string(),
                "sha256:aa".to_string(),
            ),
        ]);
        assert_eq!(
            forward, reverse,
            "the lock hash must be independent of pair insertion order"
        );
    }

    // (c) sensitive to the resolved spec: editing an in-place spec file must
    // change the identity (falsifiable — if the content were ignored, equal).
    #[test]
    fn lock_identity_changes_when_resolved_spec_changes() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("pixi.toml");
        // The pixi env spec includes the sibling pixi.lock, so a fully resolved
        // pixi lock requires both files present.
        std::fs::write(&manifest, "[dependencies]\nbwa = \"0.7.17\"\n").unwrap();
        std::fs::write(
            dir.path().join("pixi.lock"),
            "[[package]]\nname = \"bwa\"\nversion = \"0.7.17\"\n",
        )
        .unwrap();
        let cfg = config_with(
            "[[rules]]\nname = \"align\"\nshell = \"true\"\n\n[rules.environment]\npixi = \"pixi.toml\"\n",
        );
        let wf = dir.path().join("wf.oxoflow");

        let before = compute_env_lock_identity(&cfg, Some(&wf));
        assert!(
            env_lock_is_resolved(before.get("align").unwrap()),
            "fixture must resolve: {:?}",
            before
        );
        std::fs::write(&manifest, "[dependencies]\nbwa = \"0.7.18\"\n").unwrap();
        let after = compute_env_lock_identity(&cfg, Some(&wf));
        assert_ne!(
            before, after,
            "an in-place spec edit must change the environment-lock identity"
        );
    }

    // The two explicit sentinels: container digest unresolved, system
    // unavailable. Uses an injected resolver so the container branch is
    // exercised deterministically without a container runtime.
    #[test]
    fn sentinels_injected_container_and_system() {
        let cfg = config_with(
            "[[rules]]\nname = \"d1\"\nshell = \"true\"\n\n[rules.environment]\ndocker = \"biocontainers/bwa:0.7.17\"\n\n[[rules]]\nname = \"s1\"\nshell = \"true\"\n",
        );

        let with_digest: &dyn Fn(&str, &str) -> String =
            &|_backend, _spec| "biocontainers/bwa@sha256:deadbeef".to_string();
        let resolved = compute_env_lock_identity_with(&cfg, None, with_digest, None);
        assert_eq!(
            resolved.get("d1").unwrap(),
            "docker|biocontainers/bwa@sha256:deadbeef"
        );
        assert!(env_lock_is_resolved(resolved.get("d1").unwrap()));
        assert_eq!(resolved.get("s1").unwrap(), "system|unavailable");
        assert!(!env_lock_is_resolved(resolved.get("s1").unwrap()));

        // A resolver that cannot report a digest must yield the explicit
        // sentinel, never a fabricated value.
        let empty: &dyn Fn(&str, &str) -> String = &|_b, _s| String::new();
        let unresolved = compute_env_lock_identity_with(&cfg, None, empty, None);
        assert_eq!(unresolved.get("d1").unwrap(), "docker|unresolved");
        assert!(!env_lock_is_resolved(unresolved.get("d1").unwrap()));
    }

    // The field lands in the serialized checkpoint, and stays out of the JSON
    // when empty (legacy-skip convention).
    #[test]
    fn env_lock_identity_lands_in_serialized_checkpoint() {
        let mut state = crate::executor::CheckpointState::new();
        assert!(
            !serde_json::to_string(&state)
                .unwrap()
                .contains("env_lock_identity"),
            "an empty map must not serialize (legacy-skip convention)"
        );

        let mut map = BTreeMap::new();
        map.insert("align".to_string(), "docker|unresolved".to_string());
        state.set_env_lock_identity(map);

        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("env_lock_identity"));
        let back: crate::executor::CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.env_lock_identity.get("align").unwrap(),
            "docker|unresolved"
        );
    }

    // A rule with only a bare (non-file) conda env name has no lockable content
    // resolvable offline -> the spec path is unreadable -> explicit sentinel.
    #[test]
    fn bare_conda_name_degrades_to_sentinel() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = config_with(
            "[[rules]]\nname = \"r\"\nshell = \"true\"\n\n[rules.environment]\nconda = \"myenv\"\n",
        );
        let wf = dir.path().join("wf.oxoflow");
        let map = compute_env_lock_identity(&cfg, Some(&wf));
        let value = map.get("r").unwrap();
        assert!(
            value.contains(ENV_LOCK_UNRESOLVED),
            "unreadable/bare spec must degrade to the unresolved sentinel, got {value}"
        );
    }

    // (issue #1605) flipping `prefer` between two declared backends changes
    // the identity, and the selected backend's identity equals the matching
    // single-backend identity byte for byte.
    #[test]
    fn prefer_order_selects_backend_identity() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("env.yaml"), "dependencies:\n  - bwa\n").unwrap();
        std::fs::write(
            dir.path().join("pixi.toml"),
            "[dependencies]\nbwa = \"0.7.17\"\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("pixi.lock"),
            "[[package]]\nname = \"bwa\"\nversion = \"0.7.17\"\n",
        )
        .unwrap();
        let wf = dir.path().join("wf.oxoflow");

        let single_conda = compute_env_lock_identity(
            &config_with(
                "[[rules]]\nname = \"r\"\nshell = \"true\"\n\n[rules.environment]\nconda = \"env.yaml\"\n",
            ),
            Some(&wf),
        );
        let conda_first = compute_env_lock_identity(
            &config_with(
                "[[rules]]\nname = \"r\"\nshell = \"true\"\n\n[rules.environment]\nconda = \"env.yaml\"\npixi = \"pixi.toml\"\nprefer = [\"conda\", \"pixi\"]\n",
            ),
            Some(&wf),
        );
        let pixi_first = compute_env_lock_identity(
            &config_with(
                "[[rules]]\nname = \"r\"\nshell = \"true\"\n\n[rules.environment]\nconda = \"env.yaml\"\npixi = \"pixi.toml\"\nprefer = [\"pixi\", \"conda\"]\n",
            ),
            Some(&wf),
        );
        assert_eq!(
            conda_first.get("r").unwrap(),
            single_conda.get("r").unwrap(),
            "prefer-selected conda identity must equal the single-backend identity"
        );
        assert_ne!(
            conda_first.get("r").unwrap(),
            pixi_first.get("r").unwrap(),
            "switching the selected backend must change the environment-lock identity"
        );
    }

    // (issue #1605) an operator override re-attributes the identity; a
    // singularity-selected rule reports the singularity spec, not docker.
    #[test]
    fn operator_override_re_attributes_lock_identity() {
        let cfg = config_with(
            "[[rules]]\nname = \"r\"\nshell = \"true\"\n\n[rules.environment]\ndocker = \"docker.io/biocontainers/bwa:0.7.17\"\nsingularity = \"singularity/bwa.sif\"\n",
        );
        let seen = std::cell::RefCell::new(Vec::new());
        let digest: &dyn Fn(&str, &str) -> String = &|backend, spec| {
            seen.borrow_mut()
                .push((backend.to_string(), spec.to_string()));
            format!("{backend}@sha256:abc")
        };
        let pixi_less: Vec<String> = vec!["singularity".to_string(), "docker".to_string()];
        let map = compute_env_lock_identity_with(&cfg, None, digest, Some(&pixi_less));
        assert_eq!(map.get("r").unwrap(), "singularity|singularity@sha256:abc");
        assert!(
            seen.borrow().iter().all(|(b, _)| b == "singularity"),
            "only the selected backend may be queried: {:?}",
            seen.borrow()
        );

        let only_system = vec!["system".to_string()];
        let map = compute_env_lock_identity_with(&cfg, None, digest, Some(&only_system));
        assert_eq!(map.get("r").unwrap(), "system|unavailable");
    }

    // (issue #1611) one pass opens each distinct spec path once, including a
    // shared readable spec and a shared missing spec, while preserving labels,
    // digests, sentinels, and the reference output byte for byte.
    #[test]
    fn shared_spec_file_is_read_once_and_output_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let spec = dir.path().join("env.yaml");
        let missing_spec = dir.path().join("absent.yaml");
        std::fs::write(&spec, "name: shared\ndependencies:\n  - bwa=0.7.17\n").unwrap();
        let cfg = config_with(concat!(
            "[[rules]]\nname = \"a\"\nshell = \"true\"\n\n[rules.environment]\nconda = \"env.yaml\"\n\n",
            "[[rules]]\nname = \"b\"\nshell = \"true\"\n\n[rules.environment]\nconda = \"env.yaml\"\n\n",
            "[[rules]]\nname = \"missing1\"\nshell = \"true\"\n\n[rules.environment]\nconda = \"absent.yaml\"\n\n",
            "[[rules]]\nname = \"missing2\"\nshell = \"true\"\n\n[rules.environment]\nconda = \"absent.yaml\"\n",
        ));
        let wf = dir.path().join("wf.oxoflow");
        let opened = std::cell::RefCell::new(Vec::<PathBuf>::new());
        let opener = |path: &Path| -> crate::error::Result<std::io::BufReader<std::fs::File>> {
            opened.borrow_mut().push(path.to_path_buf());
            open_env_spec_file(path)
        };
        let mut cache = EnvSpecDigestCache::with_opener(&opener);
        let map = compute_env_lock_identity_with_cache(
            &cfg,
            Some(&wf),
            &|_backend, _spec| String::new(),
            None,
            &mut cache,
        );
        let opened = opened.into_inner();
        assert_eq!(
            opened.len(),
            2,
            "one open for the shared readable spec and one for the shared missing spec"
        );
        assert_eq!(
            opened.iter().filter(|path| *path == &spec).count(),
            1,
            "shared readable spec opened once: {opened:?}"
        );
        assert_eq!(
            opened.iter().filter(|path| *path == &missing_spec).count(),
            1,
            "shared missing spec probed once: {opened:?}"
        );
        let digest = crate::executor::checkpoint::compute_file_checksum(&spec).unwrap();
        let shared_expected = format!(
            "conda|sha256:{}",
            lock_hash(&[("environment_file:conda:env.yaml".to_string(), digest)])
        );
        assert_eq!(map.get("a"), Some(&shared_expected));
        assert_eq!(map.get("b"), Some(&shared_expected));
        assert_eq!(
            map.get("missing1").map(String::as_str),
            Some("conda|unresolved")
        );
        assert_eq!(
            map.get("missing2").map(String::as_str),
            Some("conda|unresolved")
        );
        assert!(!env_lock_is_resolved(map.get("missing1").unwrap()));
        assert_eq!(
            map,
            compute_env_lock_identity(&cfg, Some(&wf)),
            "cached pass must preserve the reference identity output"
        );
    }

    // (issue #1611) the cache stays bounded; overflow paths are still opened
    // and hashed correctly, just not retained.
    #[test]
    fn digest_cache_bound_preserves_results() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("first.yaml");
        let second = dir.path().join("second.yaml");
        std::fs::write(&first, "a: 1\n").unwrap();
        std::fs::write(&second, "b: 2\n").unwrap();
        let opens = std::cell::Cell::new(0usize);
        let opener = |path: &Path| -> crate::error::Result<std::io::BufReader<std::fs::File>> {
            opens.set(opens.get() + 1);
            open_env_spec_file(path)
        };
        let mut cache = EnvSpecDigestCache::with_capacity_and_opener(1, &opener);
        let first_hash = cache.digest_or_unresolved(&first);
        let second_hash = cache.digest_or_unresolved(&second);
        assert_eq!(
            first_hash,
            crate::executor::checkpoint::compute_file_checksum(&first).unwrap()
        );
        assert_eq!(
            second_hash,
            crate::executor::checkpoint::compute_file_checksum(&second).unwrap()
        );
        assert_eq!(opens.get(), 2);
        assert_eq!(cache.entries.len(), 1, "cache must stay at its cap");
        assert_eq!(cache.digest_or_unresolved(&second), second_hash);
        assert_eq!(
            opens.get(),
            3,
            "an unretained overflow path recomputes rather than answering wrong"
        );
    }

    // (issue #1611) the streaming YAML name parser matches the previous
    // whole-file derivation, including chunk-split UTF-8 and invalid bytes.
    #[test]
    fn yaml_name_parser_preserves_whole_file_semantics() {
        let mut parser = EnvYamlNameParser::new();
        let content = "channels: []\nname: \"bwa-é\"\n".as_bytes();
        for chunk in content.chunks(2) {
            parser.feed(chunk);
        }
        assert_eq!(parser.finish().as_deref(), Some("bwa-é"));

        let mut spaced = EnvYamlNameParser::new();
        spaced.feed(b"name : spaced-value\r\n");
        assert_eq!(spaced.finish().as_deref(), Some("spaced-value"));

        // Any invalid UTF-8 byte invalidates the whole file, even if a valid
        // name line appeared first (String::from_utf8 semantics).
        let mut invalid = EnvYamlNameParser::new();
        invalid.feed(b"name: ok\n");
        invalid.feed(&[0xff, b'\n']);
        assert_eq!(invalid.finish(), None);

        // Empty name values are skipped in favor of a later non-empty name.
        let mut empty_first = EnvYamlNameParser::new();
        empty_first.feed(b"name:\nname: second\n");
        assert_eq!(empty_first.finish().as_deref(), Some("second"));
    }
}
