//! Pull — fetch an oxo-flow workflow from a remote source.
//!
//! Two modes:
//!
//! **Bundle mode** (versioned, checksummed artifact):
//! - `https://example.com/path/to/bundle.tar.zst` — direct download (.tar.zst or .tar.gz)
//! - `gh:owner/repo@v1.0.0` — GitHub release asset (finds .tar.zst or .tar.gz)
//! - `file:///path/to/bundle.tar.zst` — local file copy
//!
//! **Repository mode** (non-bundle — plain git checkout, no packaging step):
//! - `gh:owner/repo` — clone the default branch via git
//! - `https://example.com/team/pipeline.git` — any git URL ending in `.git`
//! - `file:///path/to/repo` — clone a local repository (a directory)
//!
//! Repository mode runs `git clone`, auto-discovers the `.oxoflow` file
//! (main.oxoflow first, else the alphabetically first), and sanity-parses
//! it with the engine. Private repositories work through the user's normal
//! git credentials.

use anyhow::{Context, Result};
use colored::Colorize;
use std::path::{Path, PathBuf};

/// What a pull URL points at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PullSource {
    /// GitHub Release asset bundle (`gh:owner/repo@tag`).
    BundleGithub { repo: String, tag: String },
    /// Direct bundle file download (http/https, not ending in `.git`).
    BundleHttp(String),
    /// Local path — a file is a bundle copy, a directory is a git repo.
    FileLocal(String),
    /// A git repository to clone.
    RepoGit { url: String, dir_name: String },
}

/// Classify a pull URL deterministically — no silent fallbacks between modes.
///
/// An unsupported scheme (`foo://bar`, `ftp://…`) is a usage error naming the
/// accepted forms, never a local path: treating it as one surfaced a
/// confusing `ENOENT` for a relative directory called `foo:` (audit C14).
pub(crate) fn classify_pull_source(url: &str) -> Result<PullSource> {
    if let Some(spec) = url.strip_prefix("gh:") {
        return Ok(match spec.split_once('@') {
            Some((repo, tag)) => PullSource::BundleGithub {
                repo: repo.to_string(),
                tag: tag.to_string(),
            },
            // No @ref: the release namespace is unambiguous — clone the repo.
            None => PullSource::RepoGit {
                url: format!("https://github.com/{spec}.git"),
                dir_name: repo_dir_name(spec),
            },
        });
    }
    if url.starts_with("https://") || url.starts_with("http://") {
        if url.ends_with(".git") {
            return Ok(PullSource::RepoGit {
                url: url.to_string(),
                dir_name: repo_dir_name(url.trim_end_matches(".git")),
            });
        }
        return Ok(PullSource::BundleHttp(url.to_string()));
    }
    if url.starts_with("file://") {
        return Ok(PullSource::FileLocal(
            url.trim_start_matches("file://").to_string(),
        ));
    }
    // A `scheme://` prefix that is not one of the supported schemes is a
    // usage error. Plain local paths never contain `://`, so this cannot
    // misclassify a file name.
    if url.split_once("://").is_some_and(|(scheme, _)| {
        !scheme.is_empty()
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    }) {
        anyhow::bail!(
            "unsupported pull source '{url}': unknown URL scheme. Supported forms: \
             `gh:owner/repo[@ref]` (GitHub repo or release bundle), `https://…` / \
             `http://…` (bundle download, or a `.git` repository clone), `file://…` \
             (local bundle file or git repository), or a local path"
        );
    }
    // Bare local path (bundle file or repo directory).
    Ok(PullSource::FileLocal(url.to_string()))
}

/// Derive a clone directory name from a repo spec (last path segment).
fn repo_dir_name(spec: &str) -> String {
    spec.rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("workflow")
        .trim_end_matches(".git")
        .to_string()
}

/// `git clone` with mirror fallback: the official URL is tried first, then
/// each China mirror in turn (github.com URLs only). Every failure is
/// reported; a partial clone directory left behind by a failed attempt is
/// removed so callers can retry cleanly.
pub(crate) async fn clone_repo(repo_url: &str, git_ref: Option<&str>, target: &Path) -> Result<()> {
    // An invalid ref name (space, ':' etc.) can never be a branch — fail
    // before touching the network instead of three mirror round-trips.
    if let Some(branch) = git_ref
        && is_invalid_git_ref(branch)
    {
        anyhow::bail!(
            "invalid git ref {branch:?}: refs cannot be empty; contain spaces, ~, ^, :, ?, *, [, \\, \
             '..', '@{{', or start/end with '/', '.', or end with '.'"
        );
    }
    let mut failures: Vec<String> = Vec::new();
    for (index, candidate) in oxo_flow_core::git::mirror_candidates(repo_url)
        .iter()
        .enumerate()
    {
        if index > 0 {
            eprintln!(
                "{} official clone failed — trying mirror {candidate}...",
                "↻".yellow()
            );
        }
        let mut cmd = tokio::process::Command::new("git");
        cmd.args(["clone", "--depth", "1"]);
        if let Some(branch) = git_ref {
            cmd.args(["--branch", branch]);
        }
        cmd.arg(candidate).arg(target);
        match cmd.status().await {
            Ok(status) if status.success() => {
                eprintln!("{} Cloned {candidate}", "✓".green().bold());
                return Ok(());
            }
            Ok(status) => failures.push(format!(
                "{candidate} (exit {})",
                status.code().unwrap_or(-1)
            )),
            Err(e) => failures.push(format!("{candidate} ({e})")),
        }
    }
    // A failed attempt can leave a partial directory — never leave it behind.
    if target.exists() {
        let _ = std::fs::remove_dir_all(target);
    }
    anyhow::bail!(
        "git clone failed — tried:\n  {}\n\
         Check network access or use a VPN/proxy. For China networks see \
         docs/guide/src/how-to/china-mirrors.md (mirrors are tried \
         automatically for github.com URLs).",
        failures.join("\n  ")
    )
}

/// Download and verify a bundle, or clone a repository — see [`PullSource`].
pub async fn pull_command(url: &str, output: Option<PathBuf>) -> Result<()> {
    match classify_pull_source(url)? {
        PullSource::RepoGit { url: repo_url, .. } => {
            pull_repo_git(&repo_url, output).await?;
            Ok(())
        }
        PullSource::FileLocal(path) if Path::new(&path).is_dir() => {
            // A local directory is a git repository to clone — useful for
            // testing and air-gapped distribution.
            pull_repo_git(&path, output).await?;
            Ok(())
        }
        source => pull_bundle(&source, url, output).await,
    }
}

/// Clone a git repository, discover its workflow file, and sanity-parse it.
///
/// Returns the discovered workflow path. The clone target defaults to the
/// repo's directory name in the current directory.
pub(crate) async fn pull_repo_git(repo_url: &str, target: Option<PathBuf>) -> Result<PathBuf> {
    let target = target.unwrap_or_else(|| PathBuf::from(repo_dir_name(repo_url)));
    if target.exists() {
        anyhow::bail!(
            "target directory {} already exists — remove it first or pass --output",
            target.display()
        );
    }

    clone_repo(repo_url, None, &target).await?;

    let workflow = crate::commands::discover_workflow_file_in(&target)?;
    let config = oxo_flow_core::config::WorkflowConfig::from_file(&workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;

    eprintln!(
        "{} Cloned into {} (workflow: {}, {} rules)",
        "✓".green().bold(),
        target.display(),
        workflow.display(),
        config.rules.len()
    );
    eprintln!("  {}", "Run with:".bold().cyan());
    eprintln!("    oxo-flow run {}", workflow.display());
    eprintln!("  (Data belongs outside the clone — use --workdir / --arg overrides.)");
    Ok(workflow)
}

// ── Run-mode repository sources (nextflow-style `oxo-flow run <repo>`) ──────

/// A run-mode source: a git repository to clone and execute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RunSource {
    Repo {
        url: String,
        git_ref: Option<String>,
    },
}

/// Classify a `run` workflow argument as a repository URL.
///
/// NOTE: for `run`, `@ref` selects a git branch/tag — unlike `pull`, it
/// never means a GitHub Release asset. Run executes source, not artifacts.
/// Longest allowed GitHub owner (user/org) handle: letters, digits, `-`.
const GH_OWNER_MAX_LEN: usize = 39;

/// A git ref name `git check-ref-format` rejects: empty, whitespace or
/// `~ ^ : ? * [ \` (and the `..` / `@{` / delimiter patterns). Detected at
/// parse time so an invalid branch costs an immediate error instead of
/// three clone attempts (official URL + China mirrors).
fn is_invalid_git_ref(git_ref: &str) -> bool {
    git_ref.is_empty()
        || git_ref != git_ref.trim()
        || git_ref.starts_with('/')
        || git_ref.ends_with('/')
        || git_ref.ends_with('.')
        || git_ref.contains("..")
        || git_ref.contains("@{")
        || git_ref
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\'))
}

pub(crate) fn classify_run_source(text: &str) -> Option<RunSource> {
    if let Some(spec) = text.strip_prefix("gh:") {
        if spec.is_empty() {
            return None;
        }
        let (repo, git_ref) = match spec.split_once('@') {
            Some((repo, git_ref)) => (repo, Some(git_ref.to_string())),
            None => (spec, None),
        };
        return Some(RunSource::Repo {
            url: github_clone_url(repo),
            git_ref: git_ref.filter(|r| !r.is_empty()),
        });
    }
    if (text.starts_with("https://") || text.starts_with("http://")) && text.ends_with(".git") {
        return Some(RunSource::Repo {
            url: text.to_string(),
            git_ref: None,
        });
    }
    if let Some(local) = text.strip_prefix("file://")
        && Path::new(local).is_dir()
    {
        return Some(RunSource::Repo {
            url: local.to_string(),
            git_ref: None,
        });
    }
    // Bare GitHub shorthand: `owner/repo[@ref]` — the `gh:` prefix is
    // optional, nextflow-style. Only single-slash owner/repo shapes that
    // do not exist locally are interpreted as repositories; `.oxoflow`
    // paths, paths starting with `.`, and anything the filesystem has are
    // left to the normal local-path handling (a missing `.oxoflow` file
    // keeps its "workflow file not found" error instead of a failed clone).
    if !text.starts_with('.')
        && !text.ends_with(".oxoflow")
        && let Some((owner, rest)) = text.split_once('/')
        && !owner.is_empty()
        && owner.len() <= GH_OWNER_MAX_LEN
        && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && let Some((repo, git_ref)) = split_repo_ref(rest).filter(|(r, _)| !r.is_empty())
        && !repo.contains('/')
        && repo != "."
        && repo != ".."
        && !Path::new(text).exists()
    {
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        if repo.is_empty() || repo == "." || repo == ".." {
            return None;
        }
        return Some(RunSource::Repo {
            url: github_clone_url(&format!("{owner}/{repo}")),
            git_ref,
        });
    }
    None
}

/// Split `repo[@ref]` into its parts with run-mode rules: no `@` means no
/// ref, an empty ref is a typo (`repo@`) and resolves to the default
/// branch, and a trailing `.git` on the repo part is normalized once.
fn split_repo_ref(spec: &str) -> Option<(&str, Option<String>)> {
    let (repo, git_ref) = match spec.split_once('@') {
        Some((repo, git_ref)) => (repo, Some(git_ref.to_string())),
        None => (spec, None),
    };
    if repo.is_empty() {
        return None;
    }
    Some((repo, git_ref.filter(|r| !r.is_empty())))
}

/// GitHub clone URL for a `owner/repo` spec (trailing `.git` normalized).
fn github_clone_url(repo: &str) -> String {
    format!("https://github.com/{}.git", repo.trim_end_matches(".git"))
}

/// Cache directory name for a repo checkout (git refs are sanitized).
///
/// The host and owner are part of the name so unrelated repositories can
/// never alias one cache dir: `gitlab.com/a/foo` and `github.com/a/foo` both
/// reduce to `a-foo` without the host, and a reused cache dir runs whatever
/// it holds (audit finding).
pub(crate) fn repo_cache_name(repo_url: &str, git_ref: Option<&str>) -> String {
    let segments: Vec<&str> = repo_url.rsplit('/').filter(|s| !s.is_empty()).collect();
    let base = match segments.as_slice() {
        [leaf, owner, host, ..] => format!(
            "{}-{owner}-{}",
            sanitize_host(host),
            leaf.trim_end_matches(".git")
        ),
        _ => repo_dir_name(repo_url),
    };
    match git_ref {
        Some(r) if !r.is_empty() => format!("{base}-{}", r.replace(['/', '\\'], "-")),
        _ => base,
    }
}

/// Host component of a cache directory name: drops any `user@` prefix and
/// replaces the characters that are unsafe or confusing in a path.
fn sanitize_host(host: &str) -> String {
    let host = host.rsplit('@').next().unwrap_or(host);
    host.replace([':', '/', '\\'], "-")
}

/// Whether a cached checkout's `origin` is the requested repository.
///
/// The mirror fallback can leave a mirror URL in `origin` (it embeds the
/// canonical URL), so a suffix match counts as the same repository.
fn same_repo(origin: &str, requested: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_end_matches('/')
            .trim_end_matches(".git")
            .to_string()
    };
    let origin = norm(origin);
    let requested = norm(requested);
    origin == requested || origin.ends_with(&format!("/{requested}"))
}

/// Cache directory for a repo checkout: `<cwd>/.oxo-flow/repos/<name>`.
pub(crate) fn repo_cache_dir(repo_url: &str, git_ref: Option<&str>) -> Result<PathBuf> {
    Ok(std::env::current_dir()
        .context("cannot determine current directory")?
        .join(".oxo-flow")
        .join("repos")
        .join(repo_cache_name(repo_url, git_ref)))
}

/// Clone (or reuse) a repository checkout and return the discovered workflow.
///
/// A cache directory is reused only when its `origin` is the requested
/// repository: the name is the key, but a stale or hand-populated directory
/// must never silently run a different repository (audit finding). Delete
/// the directory to force a fresh clone.
pub(crate) async fn checkout_repo_workflow(
    repo_url: &str,
    git_ref: Option<&str>,
    cache_dir: &Path,
) -> Result<PathBuf> {
    if cache_dir.exists() && !checkout_origin_matches(cache_dir, repo_url).await {
        eprintln!(
            "{} cached checkout at {} is not {} — re-cloning",
            "↻".yellow(),
            cache_dir.display(),
            repo_url
        );
        std::fs::remove_dir_all(cache_dir).with_context(|| {
            format!(
                "failed to remove the stale checkout at {}",
                cache_dir.display()
            )
        })?;
    }
    if cache_dir.exists() {
        eprintln!(
            "{} reusing cached checkout at {}",
            "↻".cyan(),
            cache_dir.display()
        );
    } else {
        clone_repo(repo_url, git_ref, cache_dir).await?;
    }
    let workflow = crate::commands::discover_workflow_file_in(cache_dir)?;
    let config = oxo_flow_core::config::WorkflowConfig::from_file(&workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;
    eprintln!(
        "{} running workflow from {} ({}, {} rules)",
        "→".cyan().bold(),
        workflow.display(),
        config.workflow.name,
        config.rules.len()
    );
    Ok(workflow)
}

/// Whether the checkout at `cache_dir` was cloned from `repo_url`.
async fn checkout_origin_matches(cache_dir: &Path, repo_url: &str) -> bool {
    let output = tokio::process::Command::new("git")
        .arg("-C")
        .arg(cache_dir)
        .args(["remote", "get-url", "origin"])
        .output()
        .await;
    match output {
        Ok(o) if o.status.success() => {
            let origin = String::from_utf8_lossy(&o.stdout);
            same_repo(&origin, repo_url)
        }
        // Not a git repository (or no origin): never reuse it.
        _ => false,
    }
}

/// Fail with guidance when an output path points at a directory —
/// `fs::write` would otherwise surface a raw "Is a directory (os error 21)".
fn ensure_output_path_not_directory(path: &Path) -> Result<()> {
    if path.is_dir() {
        anyhow::bail!(
            "output path {} is a directory — pass a file path, e.g. -o {}/bundle.tar.zst",
            path.display(),
            path.display()
        );
    }
    Ok(())
}

/// Base name for a bundle whose output path was not given: the URL's last
/// path segment with any bundle extension stripped and `@` replaced (gh:
/// tags), falling back to `bundle` when that leaves nothing.
fn derived_bundle_base_name(original_url: &str) -> String {
    let name = original_url
        .rsplit('/')
        .next()
        .unwrap_or("bundle")
        .trim_end_matches(".tar.zst")
        .trim_end_matches(".tar.gz")
        .trim_end_matches(".tgz")
        .replace('@', "-");
    if name.is_empty() {
        "bundle".to_string()
    } else {
        name
    }
}

fn unrecognized_payload_error(original_url: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "cannot determine the bundle format for {original_url}: the downloaded payload \
         starts with neither zstd magic (28 B5 2F FD) nor gzip magic (1F 8B) — expected an \
         oxo-flow bundle (.tar.zst or .tar.gz)"
    )
}

/// Append `.tar.zst` / `.tar.gz` to a path without re-encoding its bytes
/// through a lossy string.
fn with_bundle_extension(path: &Path, format: super::bundle::BundleFormat) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".");
    name.push(format.extension());
    PathBuf::from(name)
}

/// Resolve the output path for a downloaded bundle payload (issue #1896).
///
/// * An explicit `-o` with a recognized extension (`.tar.zst`, `.tar.gz`,
///   `.tgz`) is kept verbatim, and the payload must agree with it — a
///   contradicting extension fails clearly instead of being silently
///   decompressed with the wrong codec.
/// * An explicit `-o` without a recognized bundle extension gets the
///   extension matching the payload's magic bytes appended.
/// * With no `-o`, the URL-derived base name gets the same detected
///   extension.
///
/// A payload that is neither zstd nor gzip fails before anything is written.
fn resolve_bundle_output_path(
    output: Option<&Path>,
    original_url: &str,
    data: &[u8],
) -> Result<PathBuf> {
    let detected = super::bundle::BundleFormat::from_magic(data);
    if let Some(out) = output {
        if let Some(declared) = super::bundle::BundleFormat::from_path(out) {
            super::bundle::ensure_payload_matches_path(out, declared, detected)?;
            return Ok(out.to_path_buf());
        }
        let format = detected.ok_or_else(|| unrecognized_payload_error(original_url))?;
        return Ok(with_bundle_extension(out, format));
    }
    let format = detected.ok_or_else(|| unrecognized_payload_error(original_url))?;
    Ok(with_bundle_extension(
        Path::new(&derived_bundle_base_name(original_url)),
        format,
    ))
}

/// Download a bundle (http / GitHub release / local file) and verify it.
async fn pull_bundle(
    source: &PullSource,
    original_url: &str,
    output: Option<PathBuf>,
) -> Result<()> {
    // Fail with guidance before downloading anything if -o points at a
    // directory.
    if let Some(out) = &output {
        ensure_output_path_not_directory(out)?;
    }

    eprintln!("{} Pulling bundle from {}", "→".cyan().bold(), original_url);

    let data = match source {
        PullSource::BundleGithub { .. } => pull_github_release(original_url).await?,
        PullSource::BundleHttp(u) => pull_http(u).await?,
        PullSource::FileLocal(path) => read_local_bundle_bounded(Path::new(path))?,
        PullSource::RepoGit { .. } => unreachable!("repo mode handled by caller"),
    };

    // Resolve the final name from the payload bytes: a recognized extension
    // is honored, a missing one is appended, and an unknown/mismatched
    // payload fails before any file is written (issue #1896).
    let bundle_path = resolve_bundle_output_path(output.as_deref(), original_url, &data)?;
    if let Some(out) = &output
        && super::bundle::BundleFormat::from_path(out).is_none()
    {
        eprintln!(
            "  {} no recognized bundle extension on {} — saving as {}",
            "→".cyan(),
            out.display(),
            bundle_path.display()
        );
    }
    ensure_output_path_not_directory(&bundle_path)?;

    std::fs::write(&bundle_path, &data)
        .with_context(|| format!("failed to write bundle: {}", bundle_path.display()))?;

    // Verify the downloaded bundle. A failed verification must not leave the
    // invalid file at the output path: a later `run --bundle <path>` would
    // consume it, and the error message would point at a "verified" file
    // (audit finding).
    eprintln!("{} Verifying bundle integrity...", "→".cyan().bold());
    if let Err(e) = super::bundle::extract_and_verify_bundle(&bundle_path) {
        // #541: a local SOURCE file the user asked us to inspect must
        // survive a failed verification — when no -o was given, the derived
        // bundle path can equal the source, and removal deleted the user's
        // original file.
        let is_user_source = matches!(&source, PullSource::FileLocal(p) if p == &bundle_path);
        if !is_user_source && let Err(remove_err) = std::fs::remove_file(&bundle_path) {
            tracing::warn!(
                error = %remove_err,
                path = %bundle_path.display(),
                "failed to remove the bundle that failed verification"
            );
        } else if is_user_source {
            eprintln!(
                "  {} local source {} kept (it failed verification as a bundle)",
                "⚠".yellow(),
                bundle_path.display()
            );
        }
        return Err(e);
    }

    let size = data.len();
    let size_str = if size > 1_048_576 {
        format!("{:.1} MB", size as f64 / 1_048_576.0)
    } else if size > 1_024 {
        format!("{:.1} KB", size as f64 / 1_024.0)
    } else {
        format!("{} B", size)
    };

    eprintln!(
        "{} Pulled and verified {} ({})",
        "✓".green().bold(),
        bundle_path.display(),
        size_str
    );
    eprintln!(
        "  Run with: oxo-flow run --bundle {}",
        bundle_path.display()
    );

    Ok(())
}

/// Download a GitHub release asset.
///
/// Format: `gh:owner/repo@tag`
///
/// Resolves the GitHub release by tag, then downloads the first `.tar.zst` asset.
/// Default upper bound for bundle downloads (1 GiB).
///
/// Bundles are buffered before their checksums are verified, so an
/// unbounded read lets a hostile URL exhaust disk/memory first. Override
/// via `OXO_FLOW_PULL_MAX_BYTES`.
const DEFAULT_MAX_PULL_BYTES: u64 = 1 << 30;

/// Effective bundle byte cap: `OXO_FLOW_PULL_MAX_BYTES` override or the
/// 1 GiB default. Shared by network reads and the local-file source so
/// every buffered bundle honors the same limit.
fn pull_max_bytes() -> u64 {
    std::env::var("OXO_FLOW_PULL_MAX_BYTES")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(DEFAULT_MAX_PULL_BYTES)
}

/// Read a local bundle file under the same byte cap as network downloads:
/// the whole file is buffered before verification, so an oversized source
/// would exhaust memory before the checksum check ever runs. The size is
/// taken from the file's metadata first (no full read needed to reject),
/// then the read itself is chunked so a file that grows mid-read (or sits
/// on a pathological FS where metadata lies) still cannot exceed the cap.
fn read_local_bundle_bounded(path: &std::path::Path) -> Result<Vec<u8>> {
    // A directory can't be a bundle — fail with guidance instead of the raw
    // OS error 21 (EISDIR) File::open would surface.
    if path.is_dir() {
        anyhow::bail!(
            "local bundle path {} is a directory — pass a bundle file \
             (.tar.zst/.tar.gz), or omit -o and let pull derive the name",
            path.display()
        );
    }
    read_local_bounded_with_cap(path, pull_max_bytes())
}

/// Pure inner half of [`read_local_bundle_bounded`]: the cap is injected so
/// tests never touch process-global env state (unsafe in Edition 2024).
fn read_local_bounded_with_cap(path: &std::path::Path, max: u64) -> Result<Vec<u8>> {
    let display = path.display();
    let len = std::fs::metadata(path)
        .with_context(|| format!("failed to read local bundle: {display}"))?
        .len();
    if len > max {
        anyhow::bail!(
            "local bundle {display} exceeds the {max}-byte download limit \
             (raise it with OXO_FLOW_PULL_MAX_BYTES)"
        );
    }
    let file = std::fs::File::open(path)
        .with_context(|| format!("failed to read local bundle: {display}"))?;
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let mut data: Vec<u8> = Vec::new();
    loop {
        let mut chunk = [0u8; 64 * 1024];
        let n = std::io::Read::read(&mut reader, &mut chunk)
            .with_context(|| format!("failed to read local bundle: {display}"))?;
        if n == 0 {
            break;
        }
        if data.len() as u64 + n as u64 > max {
            anyhow::bail!(
                "local bundle {display} exceeds the {max}-byte download limit \
                 (raise it with OXO_FLOW_PULL_MAX_BYTES)"
            );
        }
        data.extend_from_slice(&chunk[..n]);
    }
    Ok(data)
}

/// Stream `response` into memory with a hard size cap.
async fn download_bounded(mut response: reqwest::Response, what: &str) -> Result<Vec<u8>> {
    let max = pull_max_bytes();
    let mut data: Vec<u8> = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .with_context(|| format!("failed to read {what}"))?
    {
        if data.len() as u64 + chunk.len() as u64 > max {
            anyhow::bail!(
                "{what} exceeds the {max}-byte download limit \
                 (raise it with OXO_FLOW_PULL_MAX_BYTES)"
            );
        }
        data.extend_from_slice(&chunk);
    }
    Ok(data)
}

async fn pull_github_release(url: &str) -> Result<Vec<u8>> {
    let spec = url.trim_start_matches("gh:");
    let (repo, tag) = spec
        .split_once('@')
        .context("gh: URL must be in format 'gh:owner/repo@tag'")?;

    let api_url = format!("https://api.github.com/repos/{repo}/releases/tags/{tag}");
    let client = reqwest::Client::new();
    let release: serde_json::Value = client
        .get(&api_url)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "oxo-flow")
        .send()
        .await
        .context("failed to fetch GitHub release")?
        .json()
        .await
        .context("failed to parse GitHub release JSON")?;

    let assets = release["assets"]
        .as_array()
        .context("GitHub release has no assets")?;

    // Find the first bundle asset (.tar.zst or .tar.gz)
    let asset = assets
        .iter()
        .find(|a| {
            a["name"]
                .as_str()
                .is_some_and(|n| n.ends_with(".tar.zst") || n.ends_with(".tar.gz"))
        })
        .context("no .tar.zst or .tar.gz asset found in GitHub release")?;

    let download_url = asset["browser_download_url"]
        .as_str()
        .context("asset missing download URL")?;
    let asset_name = asset["name"].as_str().unwrap_or("bundle.tar.zst");

    eprintln!("  Downloading {}...", asset_name);
    let data = download_bounded(
        client
            .get(download_url)
            .header("User-Agent", "oxo-flow")
            .send()
            .await
            .context("failed to download release asset")?,
        "release asset",
    )
    .await?;

    Ok(data)
}

/// Download a bundle from an HTTP(S) URL.
async fn pull_http(url: &str) -> Result<Vec<u8>> {
    let client = reqwest::Client::new();
    let response = client
        .get(url)
        .send()
        .await
        .context("failed to download bundle")?;

    if !response.status().is_success() {
        anyhow::bail!("HTTP {} downloading bundle", response.status());
    }

    download_bounded(response, "bundle").await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_bundle_bounded_respects_cap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let big = dir.path().join("big.tar.zst");
        std::fs::write(&big, vec![0u8; 4096]).expect("write bundle");

        // Cap is injected directly (no env mutation — unsafe in Edition 2024
        // and racy across test threads).
        let err = read_local_bounded_with_cap(&big, 1024)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("exceeds the 1024-byte download limit"),
            "{err}"
        );
        assert!(err.contains("OXO_FLOW_PULL_MAX_BYTES"), "{err}");

        // Under the cap the read succeeds byte-for-byte.
        let data = read_local_bounded_with_cap(&big, u64::MAX).expect("bounded read");
        assert_eq!(data.len(), 4096);
    }

    #[test]
    fn local_bundle_directory_gets_guidance_not_eisdir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let err = read_local_bundle_bounded(dir.path())
            .unwrap_err()
            .to_string();
        assert!(err.contains("is a directory"), "{err}");
        assert!(!err.contains("os error 21"), "{err}");
    }

    #[test]
    fn mirror_candidates_prefix_github_urls_only() {
        let github = oxo_flow_core::git::mirror_candidates("https://github.com/owner/repo.git");
        assert_eq!(github.len(), 1 + 2); // official + ghfast.top + gh-proxy.com
        assert_eq!(github[0], "https://github.com/owner/repo.git");
        assert!(github[1].starts_with("https://ghfast.top/"));
        assert!(github[1].contains("github.com/owner/repo.git"));

        let other = oxo_flow_core::git::mirror_candidates("https://example.com/team/repo.git");
        assert_eq!(other.len(), 1, "non-GitHub URLs get no mirror fallback");
    }

    #[test]
    fn repo_cache_name_sanitizes_ref() {
        assert_eq!(
            repo_cache_name("https://github.com/o/r.git", None),
            "github.com-o-r"
        );
        assert_eq!(
            repo_cache_name("https://github.com/o/r.git", Some("v1.0.0")),
            "github.com-o-r-v1.0.0"
        );
        assert_eq!(
            repo_cache_name("https://github.com/o/r.git", Some("feature/x")),
            "github.com-o-r-feature-x"
        );
    }

    #[test]
    fn classify_run_source_variants() {
        // gh: without ref — default branch clone.
        match classify_run_source("gh:owner/repo").unwrap() {
            RunSource::Repo { url, git_ref } => {
                assert_eq!(url, "https://github.com/owner/repo.git");
                assert!(git_ref.is_none());
            }
        }
        // gh: with ref — for run this is a git branch/tag, NOT a release.
        match classify_run_source("gh:owner/repo@v1.0.0").unwrap() {
            RunSource::Repo { url, git_ref } => {
                assert_eq!(url, "https://github.com/owner/repo.git");
                assert_eq!(git_ref.as_deref(), Some("v1.0.0"));
            }
        }
        // .git https URL.
        assert!(matches!(
            classify_run_source("https://example.com/team/p.git"),
            Some(RunSource::Repo { .. })
        ));
        // A plain workflow path is not a repo.
        assert!(classify_run_source("workflows/wgs.oxoflow").is_none());
        assert!(classify_run_source("gh:").is_none());
    }

    #[test]
    fn classify_bare_owner_repo_is_github_repo() {
        // The `gh:` prefix may be dropped: `owner/repo` means github.com.
        match classify_run_source("owner/repo").unwrap() {
            RunSource::Repo { url, git_ref } => {
                assert_eq!(url, "https://github.com/owner/repo.git");
                assert!(git_ref.is_none());
            }
        }
        // @ref keeps run semantics (a git branch/tag, never a Release).
        match classify_run_source("owner/repo@v1.0.0").unwrap() {
            RunSource::Repo { url, git_ref } => {
                assert_eq!(url, "https://github.com/owner/repo.git");
                assert_eq!(git_ref.as_deref(), Some("v1.0.0"));
            }
        }
    }

    #[test]
    fn classify_bare_shorthand_normalizes_repo_segment() {
        // Dots are legal in GitHub repo names.
        match classify_run_source("owner/my.repo").unwrap() {
            RunSource::Repo { url, git_ref } => {
                assert_eq!(url, "https://github.com/owner/my.repo.git");
                assert!(git_ref.is_none());
            }
        }
        // A trailing .git is not doubled into the clone URL.
        match classify_run_source("owner/repo.git").unwrap() {
            RunSource::Repo { url, git_ref } => {
                assert_eq!(url, "https://github.com/owner/repo.git");
                assert!(git_ref.is_none());
            }
        }
    }

    #[test]
    fn classify_refs_allow_slashes_and_gh_parity() {
        // A git ref may itself contain '/' (branch names like feature/x) —
        // the @ split must come before the single-slash guard.
        match classify_run_source("owner/repo@feature/coverage").unwrap() {
            RunSource::Repo { url, git_ref } => {
                assert_eq!(url, "https://github.com/owner/repo.git");
                assert_eq!(git_ref.as_deref(), Some("feature/coverage"));
            }
        }
        // The gh: form gets the same normalization as the bare form: a
        // trailing .git is never doubled, an empty ref is a typo (not a
        // branch) and resolves to the default branch.
        match classify_run_source("gh:owner/repo.git").unwrap() {
            RunSource::Repo { url, git_ref } => {
                assert_eq!(url, "https://github.com/owner/repo.git");
                assert!(git_ref.is_none());
            }
        }
        for text in ["gh:owner/repo@", "owner/repo@"] {
            match classify_run_source(text).unwrap() {
                RunSource::Repo { git_ref, .. } => {
                    assert!(
                        git_ref.is_none(),
                        "empty ref in {text} must resolve to default"
                    );
                }
            }
        }
    }

    #[test]
    fn repo_cache_name_includes_host_and_owner() {
        // Distinct repositories sharing a leaf name must not alias one cache
        // dir: a/foo on two forges, and a/foo vs b/foo, are different repos
        // and a reused cache dir runs whatever it holds.
        assert_eq!(
            repo_cache_name("https://github.com/a/foo.git", None),
            "github.com-a-foo"
        );
        assert_eq!(
            repo_cache_name("https://gitlab.com/a/foo.git", None),
            "gitlab.com-a-foo"
        );
        assert_eq!(
            repo_cache_name("https://github.com/b/foo.git", None),
            "github.com-b-foo"
        );
        assert_eq!(
            repo_cache_name("https://github.com/a/foo.git", Some("v1.0.0")),
            "github.com-a-foo-v1.0.0"
        );
        assert_eq!(
            repo_cache_name("https://github.com/a/foo.git", Some("feature/x")),
            "github.com-a-foo-feature-x"
        );
        assert_eq!(
            repo_cache_name("https://example.com/team/p.git", None),
            "example.com-team-p"
        );
        // A port (or any `:` in the host segment) is path-safe.
        assert_eq!(
            repo_cache_name("https://localhost:3000/team/p.git", None),
            "localhost-3000-team-p"
        );
    }

    #[test]
    fn same_repo_accepts_the_canonical_url_and_mirrors() {
        assert!(same_repo(
            "https://github.com/o/r.git",
            "https://github.com/o/r.git"
        ));
        assert!(same_repo(
            "https://github.com/o/r",
            "https://github.com/o/r.git"
        ));
        // The mirror fallback leaves a prefixed URL in origin.
        assert!(same_repo(
            "https://ghfast.top/https://github.com/o/r.git",
            "https://github.com/o/r.git"
        ));
        // A different repository (or a non-git directory) never matches.
        assert!(!same_repo(
            "https://github.com/other/r.git",
            "https://github.com/o/r.git"
        ));
        assert!(!same_repo("", "https://github.com/o/r.git"));
    }

    #[test]
    fn invalid_git_refs_fail_before_network() {
        assert!(is_invalid_git_ref("a:b"));
        assert!(is_invalid_git_ref("has space"));
        assert!(is_invalid_git_ref("trailing."));
        assert!(is_invalid_git_ref("..double-dot"));
        assert!(is_invalid_git_ref("@{brace"));
        assert!(is_invalid_git_ref(""));
        assert!(!is_invalid_git_ref("v1.0.0"));
        assert!(!is_invalid_git_ref("feature/coverage"));
    }

    #[test]
    fn classify_bare_shorthand_keeps_local_paths_local() {
        // A .oxoflow path is a workflow path, never a repo — a missing file
        // keeps the normal "workflow file not found" error instead of
        // silently attempting a clone.
        assert!(classify_run_source("data/pipeline.oxoflow").is_none());
        // Multi-segment or empty-repo shapes are not owner/repo.
        assert!(classify_run_source("a/b/c").is_none());
        assert!(classify_run_source("owner/").is_none());
        // An existing local path wins over the shorthand interpretation.
        let sub = format!(
            "tmp-classify-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        std::fs::create_dir_all(Path::new(&sub).join("repo")).unwrap();
        assert!(classify_run_source(&format!("{sub}/repo")).is_none());
        let _ = std::fs::remove_dir_all(&sub);
    }

    #[tokio::test]
    async fn checkout_repo_workflow_clones_and_reuses_cache() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git_repo_with_workflow(dir.path(), "main.oxoflow");
        let cache = dir
            .path()
            .join(".oxo-flow/repos")
            .join(repo_cache_name(&repo.display().to_string(), None));

        let wf = checkout_repo_workflow(&repo.display().to_string(), None, &cache)
            .await
            .unwrap();
        assert_eq!(wf, cache.join("main.oxoflow"));

        // Second checkout reuses the cache without touching git.
        let before = std::fs::read(cache.join("main.oxoflow")).unwrap();
        let wf2 = checkout_repo_workflow(&repo.display().to_string(), None, &cache)
            .await
            .unwrap();
        assert_eq!(wf, wf2);
        assert_eq!(before, std::fs::read(cache.join("main.oxoflow")).unwrap());
    }

    #[test]
    fn classify_gh_repo_without_tag_is_git_clone() {
        match classify_pull_source("gh:owner/pipeline").unwrap() {
            PullSource::RepoGit { url, dir_name } => {
                assert_eq!(url, "https://github.com/owner/pipeline.git");
                assert_eq!(dir_name, "pipeline");
            }
            other => panic!("expected RepoGit, got {other:?}"),
        }
    }

    #[test]
    fn classify_gh_with_tag_is_release_bundle() {
        match classify_pull_source("gh:owner/pipeline@v1.0.0").unwrap() {
            PullSource::BundleGithub { repo, tag } => {
                assert_eq!(repo, "owner/pipeline");
                assert_eq!(tag, "v1.0.0");
            }
            other => panic!("expected BundleGithub, got {other:?}"),
        }
    }

    #[test]
    fn classify_dot_git_https_url_is_clone() {
        match classify_pull_source("https://example.com/team/pipeline.git").unwrap() {
            PullSource::RepoGit { url, dir_name } => {
                assert_eq!(url, "https://example.com/team/pipeline.git");
                assert_eq!(dir_name, "pipeline");
            }
            other => panic!("expected RepoGit, got {other:?}"),
        }
    }

    #[test]
    fn classify_archive_url_is_bundle() {
        match classify_pull_source("https://example.com/pipeline.tar.zst").unwrap() {
            PullSource::BundleHttp(u) => assert_eq!(u, "https://example.com/pipeline.tar.zst"),
            other => panic!("expected BundleHttp, got {other:?}"),
        }
    }

    #[test]
    fn classify_unknown_scheme_is_a_structured_usage_error() {
        // Audit C14: `pull foo://bar` used to be treated as a local path and
        // reported ENOENT; the error must name the supported forms instead.
        for url in [
            "foo://bar",
            "ftp://example.com/x.tar.zst",
            "git://host/repo",
        ] {
            let err = classify_pull_source(url).unwrap_err().to_string();
            assert!(err.contains("unsupported pull source"), "{url}: {err}");
            assert!(err.contains("gh:owner/repo"), "{url}: {err}");
            assert!(err.contains("https://"), "{url}: {err}");
            assert!(err.contains("file://"), "{url}: {err}");
        }
        // A plain local path (no scheme) still classifies as local.
        assert!(matches!(
            classify_pull_source("bundles/pipeline.tar.zst").unwrap(),
            PullSource::FileLocal(_)
        ));
    }

    #[test]
    fn classify_file_url_is_local() {
        match classify_pull_source("file:///tmp/pipeline").unwrap() {
            PullSource::FileLocal(p) => assert_eq!(p, "/tmp/pipeline"),
            other => panic!("expected FileLocal, got {other:?}"),
        }
    }

    /// Create a local git repo with one committed workflow file.
    fn git_repo_with_workflow(dir: &std::path::Path, wf_name: &str) -> std::path::PathBuf {
        let repo = dir.join("source-repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(
            repo.join(wf_name),
            "[workflow]\nname = \"t\"\nversion = \"1.0\"\n",
        )
        .unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "test"]);
        run(&["add", wf_name]);
        run(&["commit", "-qm", "initial"]);
        repo
    }

    #[tokio::test]
    async fn checkout_repo_workflow_reclones_a_mismatched_cache() {
        // A cache dir that holds a DIFFERENT repository (a stale key, a
        // hand-populated path) must be re-cloned, never reused: reusing it
        // would silently run the wrong pipeline (audit finding).
        let dir = tempfile::tempdir().unwrap();
        let repo_a = git_repo_with_workflow(dir.path().join("a").as_path(), "main.oxoflow");
        let repo_b = git_repo_with_workflow(dir.path().join("b").as_path(), "main.oxoflow");
        let cache = dir.path().join("cache");

        checkout_repo_workflow(&repo_a.display().to_string(), None, &cache)
            .await
            .unwrap();
        let wf = checkout_repo_workflow(&repo_b.display().to_string(), None, &cache)
            .await
            .unwrap();
        assert_eq!(wf, cache.join("main.oxoflow"));

        let out = tokio::process::Command::new("git")
            .arg("-C")
            .arg(&cache)
            .args(["remote", "get-url", "origin"])
            .output()
            .await
            .unwrap();
        let origin = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert!(
            origin.ends_with("/b/source-repo"),
            "the cache must hold the requested repository, got origin {origin}"
        );
    }

    #[tokio::test]
    async fn repo_pull_clones_and_discovers_workflow() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git_repo_with_workflow(dir.path(), "main.oxoflow");
        let target = dir.path().join("clone-target");

        let workflow = pull_repo_git(&repo.display().to_string(), Some(target.clone()))
            .await
            .unwrap();
        assert_eq!(workflow, target.join("main.oxoflow"));
        assert!(target.join("main.oxoflow").exists());
    }

    #[tokio::test]
    async fn repo_pull_errors_when_no_workflow_in_repo() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("empty-repo");
        std::fs::create_dir_all(&repo).unwrap();
        let run = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "t@e.com"]);
        run(&["config", "user.name", "t"]);
        std::fs::write(repo.join("README.md"), "# hi\n").unwrap();
        run(&["add", "README.md"]);
        run(&["commit", "-qm", "initial"]);

        let target = dir.path().join("clone-target");
        let err = pull_repo_git(&repo.display().to_string(), Some(target))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(".oxoflow"),
            "error should point at the missing workflow: {err}"
        );
    }

    #[tokio::test]
    async fn repo_pull_errors_when_target_exists() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git_repo_with_workflow(dir.path(), "w.oxoflow");
        let target = dir.path().join("clone-target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), "mine").unwrap();

        let err = pull_repo_git(&repo.display().to_string(), Some(target.clone()))
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("already exists"), "{err}");
        assert!(
            target.join("keep.txt").exists(),
            "target must not be touched"
        );
    }

    // ── Issue #1896: output path extension resolution ──────────────────

    const ZSTD_PAYLOAD: &[u8] = &[0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x00];
    const GZIP_PAYLOAD: &[u8] = &[0x1F, 0x8B, 0x08, 0x00, 0x00, 0x00];

    #[test]
    fn pull_output_without_extension_gets_payload_extension() {
        let url = "https://example.com/demo.tar.zst";
        assert_eq!(
            resolve_bundle_output_path(Some(Path::new("mybundle")), url, ZSTD_PAYLOAD)
                .expect("zstd payload"),
            PathBuf::from("mybundle.tar.zst")
        );
        assert_eq!(
            resolve_bundle_output_path(Some(Path::new("mybundle")), url, GZIP_PAYLOAD)
                .expect("gzip payload"),
            PathBuf::from("mybundle.tar.gz")
        );
        // A dotted name that is not a recognized bundle extension is also
        // suffixed, not overwritten.
        assert_eq!(
            resolve_bundle_output_path(Some(Path::new("bundle.v2")), url, ZSTD_PAYLOAD)
                .expect("zstd payload"),
            PathBuf::from("bundle.v2.tar.zst")
        );
    }

    #[test]
    fn pull_output_with_recognized_extension_is_kept_verbatim() {
        for out in [
            "mybundle.tar.zst",
            "dir/mybundle.tar.zst",
            "mybundle.tar.gz",
            "dir/mybundle.tar.gz",
            "mybundle.tgz",
        ] {
            let payload = if out.ends_with(".tar.zst") {
                ZSTD_PAYLOAD
            } else {
                GZIP_PAYLOAD
            };
            assert_eq!(
                resolve_bundle_output_path(
                    Some(Path::new(out)),
                    "https://example.com/demo.tar.zst",
                    payload
                )
                .expect("matching payload"),
                PathBuf::from(out),
                "a matching recognized extension must be honored unchanged"
            );
        }
    }

    #[test]
    fn pull_output_extension_contradicting_payload_fails() {
        // zstd bytes handed to a .tar.gz (or .tgz) path.
        for out in ["wrong.tar.gz", "wrong.tgz"] {
            let err = resolve_bundle_output_path(
                Some(Path::new(out)),
                "https://example.com/demo.tar.zst",
                ZSTD_PAYLOAD,
            )
            .expect_err("zstd payload must not pass as gzip")
            .to_string();
            assert!(err.contains("extension mismatch"), "{out}: {err}");
            assert!(err.contains("payload is zstd data"), "{out}: {err}");
        }
        // gzip bytes handed to a .tar.zst path.
        let err = resolve_bundle_output_path(
            Some(Path::new("wrong.tar.zst")),
            "https://example.com/demo.tar.gz",
            GZIP_PAYLOAD,
        )
        .expect_err("gzip payload must not pass as zstd")
        .to_string();
        assert!(err.contains("extension mismatch"), "{err}");
        assert!(err.contains("payload is gzip data"), "{err}");
    }

    #[test]
    fn pull_unknown_payload_fails_actionably_with_and_without_output() {
        let bogus = b"this is not a compressed archive";
        // No -o: URL-derived name cannot get an extension.
        let err = resolve_bundle_output_path(None, "https://example.com/bad-bundle", bogus)
            .expect_err("unknown payload must fail")
            .to_string();
        assert!(err.contains("cannot determine the bundle format"), "{err}");
        assert!(err.contains("neither zstd magic"), "{err}");
        assert!(err.contains(".tar.zst or .tar.gz"), "{err}");

        // -o without extension: also fails; no guessed path is produced.
        let err = resolve_bundle_output_path(
            Some(Path::new("mybundle")),
            "https://example.com/bad-bundle",
            bogus,
        )
        .expect_err("unknown payload must fail")
        .to_string();
        assert!(err.contains("cannot determine the bundle format"), "{err}");

        // -o with a recognized extension: mismatch names the corrupt payload.
        let err = resolve_bundle_output_path(
            Some(Path::new("bad.tar.zst")),
            "https://example.com/bad-bundle",
            bogus,
        )
        .expect_err("unknown payload must fail")
        .to_string();
        assert!(err.contains("unrecognized bundle payload"), "{err}");
        assert!(err.contains("neither zstd nor gzip magic"), "{err}");
    }

    #[test]
    fn pull_without_output_derives_extension_from_payload() {
        assert_eq!(
            resolve_bundle_output_path(None, "https://example.com/demo.tar.zst", ZSTD_PAYLOAD)
                .expect("zstd payload"),
            PathBuf::from("demo.tar.zst")
        );
        // URL without an extension: the payload format decides.
        assert_eq!(
            resolve_bundle_output_path(None, "https://example.com/demo", GZIP_PAYLOAD)
                .expect("gzip payload"),
            PathBuf::from("demo.tar.gz")
        );
        // gh: release URL: `@` becomes `-` in the derived base name.
        assert_eq!(
            resolve_bundle_output_path(None, "gh:owner/repo@v1.0.0", ZSTD_PAYLOAD)
                .expect("zstd payload"),
            PathBuf::from("repo-v1.0.0.tar.zst")
        );
        // An explicit .tgz source name is stripped and re-suffixed from the
        // payload format.
        assert_eq!(
            resolve_bundle_output_path(None, "https://example.com/demo.tgz", GZIP_PAYLOAD)
                .expect("gzip payload"),
            PathBuf::from("demo.tar.gz")
        );
    }

    #[tokio::test]
    async fn pull_bundle_appends_extension_and_writes_the_resolved_path() {
        let dir = tempfile::tempdir().unwrap();
        // A real published bundle so the post-write verification succeeds.
        let wf = dir.path().join("demo.oxoflow");
        std::fs::write(
            &wf,
            "[workflow]\nname = \"demo\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo ok > {output[0]}\"\n",
        )
        .expect("write workflow");
        let bundle = dir.path().join("demo-bundle.tar.zst");
        crate::commands::publish::publish_command(wf, Some(bundle.clone()), false, None, None)
            .expect("publish fixture bundle");
        assert!(bundle.exists(), "fixture bundle must exist");

        let out = dir.path().join("mybundle");
        pull_bundle(
            &PullSource::FileLocal(bundle.display().to_string()),
            &format!("file://{}", bundle.display()),
            Some(out.clone()),
        )
        .await
        .expect("pull without an extension must succeed");

        assert!(dir.path().join("mybundle.tar.zst").is_file());
        assert!(!out.exists(), "the bare path must not be written");
    }

    #[tokio::test]
    async fn pull_bundle_writes_nothing_for_a_contradicting_extension() {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("demo.oxoflow");
        std::fs::write(
            &wf,
            "[workflow]\nname = \"demo\"\nversion = \"1.0.0\"\n\n[[rules]]\nname = \"s\"\noutput = [\"out.txt\"]\nshell = \"echo ok > {output[0]}\"\n",
        )
        .expect("write workflow");
        let bundle = dir.path().join("demo-bundle.tar.zst");
        crate::commands::publish::publish_command(wf, Some(bundle.clone()), false, None, None)
            .expect("publish fixture bundle");

        let wrong = dir.path().join("wrong.tar.gz");
        let err = pull_bundle(
            &PullSource::FileLocal(bundle.display().to_string()),
            &format!("file://{}", bundle.display()),
            Some(wrong.clone()),
        )
        .await
        .expect_err("zstd payload must not be accepted as .tar.gz")
        .to_string();
        assert!(err.contains("extension mismatch"), "{err}");
        assert!(
            !wrong.exists(),
            "a rejected extension must not leave a misleading file on disk"
        );

        // Unknown payload (not an archive at all) leaves nothing either.
        let junk = dir.path().join("junk.bin");
        std::fs::write(&junk, b"not a bundle").expect("write junk");
        let out = dir.path().join("junk-out");
        let err = pull_bundle(
            &PullSource::FileLocal(junk.display().to_string()),
            &format!("file://{}", junk.display()),
            Some(out.clone()),
        )
        .await
        .expect_err("unknown payload must fail")
        .to_string();
        assert!(err.contains("cannot determine the bundle format"), "{err}");
        assert!(!out.exists(), "no output file for an unknown payload");
        assert!(
            !dir.path().join("junk-out.tar.zst").exists(),
            "no guessed output file either"
        );
    }
}
