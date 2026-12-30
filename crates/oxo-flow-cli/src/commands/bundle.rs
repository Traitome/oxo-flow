//! Bundle consumption — extract, verify, and execute published bundles.
//!
//! A bundle is a compressed tar archive produced by `oxo-flow publish` containing
//! a workflow file, environment specs, scripts, and a checksum-verified manifest.
//!
//! Supported formats: `.tar.zst` (default), `.tar.gz`. The format is
//! derived from the path extension and checked against the archive's magic
//! bytes (zstd `28 B5 2F FD`, gzip `1F 8B`) so a contradicting extension
//! fails clearly instead of surfacing a confusing decompressor error.

use anyhow::{Context, Result};
use colored::Colorize;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::commands::compute_sha256;

/// Supported bundle archive formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleFormat {
    TarZst,
    TarGz,
}

impl BundleFormat {
    pub fn extension(&self) -> &str {
        match self {
            Self::TarZst => "tar.zst",
            Self::TarGz => "tar.gz",
        }
    }

    /// Short compression-format name for error messages.
    fn label(&self) -> &'static str {
        match self {
            Self::TarZst => "zstd",
            Self::TarGz => "gzip",
        }
    }

    /// Detect the bundle format from a payload's leading magic bytes:
    /// zstd frames start with `28 B5 2F FD`, gzip streams with `1F 8B`.
    pub fn from_magic(data: &[u8]) -> Option<Self> {
        if data.starts_with(&[0x28, 0xB5, 0x2F, 0xFD]) {
            Some(Self::TarZst)
        } else if data.starts_with(&[0x1F, 0x8B]) {
            Some(Self::TarGz)
        } else {
            None
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let s = path.to_string_lossy();
        if s.ends_with(".tar.zst") {
            Some(Self::TarZst)
        } else if s.ends_with(".tar.gz") || s.ends_with(".tgz") {
            Some(Self::TarGz)
        } else {
            None
        }
    }

    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "tar.zst" | "zst" => Ok(Self::TarZst),
            "tar.gz" | "gz" | "tgz" => Ok(Self::TarGz),
            _ => anyhow::bail!("unsupported format '{}'. Use 'tar.zst' or 'tar.gz'", s),
        }
    }
}

/// Check that a bundle payload's magic-byte format agrees with the format
/// declared by the path's extension. `detected` is `None` when the payload
/// starts with neither zstd nor gzip magic (empty or non-archive data).
pub fn ensure_payload_matches_path(
    path: &Path,
    declared: BundleFormat,
    detected: Option<BundleFormat>,
) -> Result<()> {
    match detected {
        Some(actual) if actual == declared => Ok(()),
        Some(actual) => anyhow::bail!(
            "bundle extension mismatch for {}: the path names a {} archive (.{}), but the \
             payload is {} data — rename the file to end in .{}",
            path.display(),
            declared.label(),
            declared.extension(),
            actual.label(),
            actual.extension(),
        ),
        None => anyhow::bail!(
            "unrecognized bundle payload in {}: the .{} extension expects {} data, but the \
             file starts with neither zstd nor gzip magic — it is corrupt or not an \
             oxo-flow bundle",
            path.display(),
            declared.extension(),
            declared.label(),
        ),
    }
}

/// Extract a bundle, verify all file checksums against the manifest,
/// and return `(workflow_path, extraction_dir)`. Derives the format from the
/// file extension and requires the payload magic bytes to agree with it.
pub fn extract_and_verify_bundle(bundle_path: &Path) -> Result<(PathBuf, PathBuf)> {
    let bundle_abs = std::path::absolute(bundle_path)
        .with_context(|| format!("failed to resolve bundle path: {}", bundle_path.display()))?;

    // Extract to a freshly created temp directory.
    //
    // The previous `temp_dir()/oxo-bundle-<pid>` path was predictable and created
    // with `create_dir_all`, which succeeds against a directory that already
    // exists — on a shared machine another user can pre-create it, and PIDs are
    // reused. `tempdir()` creates a uniquely named directory with 0700
    // permissions, failing if it cannot create it exclusively.
    //
    // The directory becomes the working directory for the run and holds the
    // workflow's output files, so it is `.keep()`-ed on success only —
    // every failure path below drops the TempDir and cleans up automatically.
    let extract_dir = tempfile::Builder::new()
        .prefix("oxo-bundle-")
        .tempdir()
        .context("failed to create temporary directory for bundle extraction")?;

    // Auto-detect format from extension and open archive. An unrecognized
    // extension must not silently guess zstd — zstd would then reject the
    // bytes with a confusing frame error instead of naming the actual
    // problem (wrong/unreadable file).
    let format = BundleFormat::from_path(&bundle_abs).with_context(|| {
        format!(
            "unrecognized bundle extension: {} (expected .tar.zst or .tar.gz)",
            bundle_abs.display()
        )
    })?;
    let mut file = std::fs::File::open(&bundle_abs)
        .with_context(|| format!("failed to open bundle: {}", bundle_abs.display()))?;
    // Validate the payload magic before handing the stream to a decompressor:
    // an extension that contradicts the bytes is reported as a mismatch naming
    // both formats instead of a misleading frame/deflate error (issue #1896).
    let mut magic = Vec::with_capacity(4);
    (&file)
        .take(4)
        .read_to_end(&mut magic)
        .with_context(|| format!("failed to read bundle header: {}", bundle_abs.display()))?;
    ensure_payload_matches_path(&bundle_abs, format, BundleFormat::from_magic(&magic))?;
    file.seek(SeekFrom::Start(0))
        .with_context(|| format!("failed to rewind bundle: {}", bundle_abs.display()))?;
    let reader: Box<dyn Read> = match format {
        BundleFormat::TarZst => Box::new(
            zstd::stream::read::Decoder::new(file).context("failed to decompress bundle (zstd)")?,
        ),
        BundleFormat::TarGz => Box::new(flate2::read::GzDecoder::new(file)),
    };

    // Extract all files through the shared validated extractor (issue #1157,
    // audit CL-04): absolute paths, `..` members, and symlink/hard-link
    // targets escaping the extraction root are rejected by name instead of
    // being silently skipped, rewritten, or created — and every member is
    // re-checked on disk after extraction.
    let extracted = oxo_flow_core::archive::extract_tar(reader, extract_dir.path())
        .context("failed to extract bundle")?;

    // Read and verify manifest
    let manifest_path = extract_dir.path().join("manifest.json");
    let manifest_json = std::fs::read_to_string(&manifest_path)
        .context("bundle is missing manifest.json — not a valid oxo-flow bundle")?;
    let manifest: serde_json::Value =
        serde_json::from_str(&manifest_json).context("failed to parse manifest.json")?;

    let format = manifest["format"].as_str().unwrap_or("unknown");
    if format != "oxoflow-bundle-v1" {
        anyhow::bail!(
            "unsupported bundle format '{}' — expected 'oxoflow-bundle-v1'",
            format
        );
    }

    let entrypoint = manifest["entrypoint"]
        .as_str()
        .context("manifest missing 'entrypoint' field")?;
    // The consumer-side reciprocal of publish's path containment (#297
    // item 7 fixed the write side; audit #669): a crafted manifest must
    // not escape the verified archive via the entrypoint — an absolute
    // path or `..` would execute a file OUTSIDE the checksum-verified
    // bundle with verified-bundle trust.
    crate::commands::publish::ensure_safe_bundle_path(entrypoint)?;
    let workflow_path = extract_dir.path().join(entrypoint);
    if !workflow_path.exists() {
        anyhow::bail!(
            "bundle entrypoint '{}' not found in archive",
            workflow_path.display()
        );
    }

    // Display resource requirements from manifest (if present)
    if let Some(resources) = manifest.get("resources") {
        if let Some(recommendations) = resources.get("recommendations") {
            eprintln!("{}", "Bundle resource requirements:".bold().underline());
            if let Some(t) = recommendations["min_threads"].as_u64() {
                eprintln!("  Min threads: {}", t.to_string().cyan());
            }
            if let Some(m) = recommendations["min_memory_mb"].as_u64() {
                let gb = m as f64 / 1024.0;
                eprintln!("  Min memory:  {} ({:.1} GB)", m.to_string().cyan(), gb);
            }
            if let Some(g) = recommendations["min_gpu"].as_u64()
                && g > 0
            {
                eprintln!("  Min GPU:     {}", g.to_string().cyan());
            }
        }
        if let Some(rules) = resources.get("rules").and_then(|r| r.as_array()) {
            eprintln!(
                "  {} rules with resource declarations",
                rules.len().to_string().cyan()
            );
        }
        eprintln!();
    }

    // Verify checksums
    let files = manifest["files"]
        .as_array()
        .context("manifest missing 'files' array")?;
    let mut verified = 0usize;
    for file_entry in files {
        let path = file_entry["path"]
            .as_str()
            .context("file entry missing 'path'")?;
        let expected_sha = file_entry["sha256"]
            .as_str()
            .context("file entry missing 'sha256'")?;

        // The manifest is attacker-supplied data too: a `..`/absolute path
        // here would make the checksum read files OUTSIDE the verified
        // extraction (audit #669 sibling). Reject before touching disk.
        crate::commands::publish::ensure_safe_bundle_path(path)?;
        if !extracted.contains(path) {
            anyhow::bail!(
                "file '{}' declared in manifest but missing from archive",
                path
            );
        }
        let file_path = extract_dir.path().join(path);

        let actual_sha = compute_sha256(&file_path)?;
        if actual_sha != expected_sha {
            // The TempDir drop cleans up the extraction on this bail.
            anyhow::bail!(
                "checksum mismatch for '{}':\n  expected: {}\n  actual:   {}\nBundle verification failed.",
                path,
                expected_sha,
                actual_sha
            );
        }
        verified += 1;
    }

    eprintln!(
        "{} Bundle verified: {}/{} files OK",
        "✓".green(),
        verified,
        files.len()
    );

    // Signature verification runs AFTER checksums: every file hash in the
    // manifest has been confirmed on disk, so a manifest signature (which
    // covers those hashes) transitively attests the whole archive. A bundle
    // that carries signatures must have all of them verify — an unsigned
    // (empty/absent) array keeps the checksums-only behavior.
    let signature_count = crate::commands::bundle_signing::verify_manifest_signatures(&manifest)
        .map_err(|e| {
            anyhow::anyhow!(
                "bundle signature verification failed:\n{e}\n\
                     The manifest or its signature was altered after publishing."
            )
        })?;
    if signature_count > 0 {
        eprintln!(
            "{} Manifest signature verified: {signature_count} ed25519 signature(s) OK",
            "✓".green()
        );
    } else {
        eprintln!("  (unsigned bundle — checksums only)");
    }

    // Verified successfully — hand ownership of the directory to the run.
    Ok((workflow_path, extract_dir.keep()))
}

/// Find manifest.json in an extracted bundle directory.
pub fn find_manifest_in_dir(dir: &Path) -> Result<PathBuf> {
    let manifest_path = dir.join("manifest.json");
    if manifest_path.exists() {
        Ok(manifest_path)
    } else {
        anyhow::bail!(
            "manifest.json not found in extracted bundle: {}",
            dir.display()
        )
    }
}

/// Whether the bundle confirmation prompt can be shown and answered.
///
/// Writing the prompt needs a terminal on stderr, and reading the answer needs
/// an interactive stdin — a redirected stdin reaches `read_line`, hits EOF, and
/// looks like a cancellation the user never made. `--json` marks the invocation
/// as machine-driven, so it is never interactive regardless of the terminal.
pub fn can_prompt_for_confirmation(json: bool, stderr_is_tty: bool, stdin_is_tty: bool) -> bool {
    !json && stderr_is_tty && stdin_is_tty
}

#[cfg(test)]
mod tests {
    use super::{BundleFormat, can_prompt_for_confirmation, ensure_payload_matches_path};
    use std::path::Path;

    #[test]
    fn prompts_only_on_a_fully_interactive_terminal() {
        assert!(can_prompt_for_confirmation(false, true, true));
    }

    #[test]
    fn redirected_stdin_is_not_promptable() {
        // `oxo-flow run --bundle b.tar.zst < /dev/null` from a terminal: stderr
        // is still a tty, but there is nobody to answer.
        assert!(!can_prompt_for_confirmation(false, true, false));
    }

    #[test]
    fn piped_stderr_is_not_promptable() {
        assert!(!can_prompt_for_confirmation(false, false, true));
    }

    #[test]
    fn json_is_never_promptable() {
        assert!(!can_prompt_for_confirmation(true, true, true));
    }

    #[test]
    fn magic_bytes_select_the_bundle_format() {
        // zstd frame magic: 28 B5 2F FD.
        assert_eq!(
            BundleFormat::from_magic(&[0x28, 0xB5, 0x2F, 0xFD, 0x00]),
            Some(BundleFormat::TarZst)
        );
        // gzip stream magic: 1F 8B.
        assert_eq!(
            BundleFormat::from_magic(&[0x1F, 0x8B, 0x08, 0x00]),
            Some(BundleFormat::TarGz)
        );
        // Anything else (empty, plain text, truncated magic) is unknown.
        assert_eq!(BundleFormat::from_magic(&[]), None);
        assert_eq!(BundleFormat::from_magic(b"plain text"), None);
        assert_eq!(BundleFormat::from_magic(&[0x28, 0xB5]), None);
        assert_eq!(BundleFormat::from_magic(&[0x1F]), None);
    }

    #[test]
    fn payload_matching_its_extension_is_accepted() {
        ensure_payload_matches_path(
            Path::new("b.tar.zst"),
            BundleFormat::TarZst,
            Some(BundleFormat::TarZst),
        )
        .expect("zstd payload in .tar.zst");
        ensure_payload_matches_path(
            Path::new("b.tar.gz"),
            BundleFormat::TarGz,
            Some(BundleFormat::TarGz),
        )
        .expect("gzip payload in .tar.gz");
    }

    #[test]
    fn contradicting_extension_names_both_formats() {
        let err = ensure_payload_matches_path(
            Path::new("b.tar.gz"),
            BundleFormat::TarGz,
            Some(BundleFormat::TarZst),
        )
        .expect_err("zstd payload must not pass as .tar.gz")
        .to_string();
        assert!(err.contains("extension mismatch"), "{err}");
        assert!(err.contains("gzip archive (.tar.gz)"), "{err}");
        assert!(err.contains("payload is zstd data"), "{err}");
        assert!(err.contains("rename the file to end in .tar.zst"), "{err}");
    }

    #[test]
    fn unknown_payload_fails_with_actionable_error() {
        let err = ensure_payload_matches_path(Path::new("b.tar.zst"), BundleFormat::TarZst, None)
            .expect_err("plain text must not pass as a bundle")
            .to_string();
        assert!(err.contains("unrecognized bundle payload"), "{err}");
        assert!(err.contains("neither zstd nor gzip magic"), "{err}");
    }
}
