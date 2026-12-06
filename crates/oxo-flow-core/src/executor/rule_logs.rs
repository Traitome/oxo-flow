//! Per-run sidecar rule logs (issue #1520 OPT-02).
//!
//! The checkpoint's inline `stdout_tail`/`stderr_tail` used to carry up to
//! `OXO_FLOW_OUTPUT_TAIL_BYTES` (64 KiB) per stream per rule — and because the
//! whole checkpoint state is rewritten at every spawn and terminal
//! transition, every later rule rewrote every earlier rule's tail. A noisy
//! tool turned a diagnostic feature into the dominant execution cost
//! (measured: 6.74 MB checkpoint at N=100 noisy vs 124 KB quiet — a 54×
//! blowup, `benches/execution/results/`).
//!
//! The split this module implements:
//!
//! - The checkpoint record keeps a bounded inline **excerpt** (at most
//!   [`DEFAULT_TAIL_EXCERPT_BYTES`] per stream: the first half + the last
//!   half, engine-tunable) — enough for status/report/AI completion
//!   diagnostics.
//! - The full capped tail is written ONCE per terminal attempt to a per-run
//!   sidecar under `.oxo-flow/rule-logs/<encoded-instance>.{stdout,stderr}.tail`,
//!   referenced (path + byte length) from the checkpoint record. Sidecar
//!   bytes are bounded by `2 × rules × OXO_FLOW_OUTPUT_TAIL_BYTES` and die
//!   with the run workdir.
//! - Sidecar writes are diagnostic-only: staged (never a bare write) but
//!   **not fsynced** — a crash may lose a sidecar, never the rule verdict,
//!   and a write failure degrades to the inline excerpt without failing the
//!   rule.
//! - Sidecar reads go through the same stat-first regular-file + size gate
//!   as the checkpoint loader (OPT-05): a missing, non-regular, truncated,
//!   or oversized sidecar is [`TailRead::Unknown`], never an empty success.
//!
//! Legacy checkpoints whose records carry a full inline tail (no sidecar
//! reference) stay readable: readers fall back to the inline text.

use std::path::{Path, PathBuf};

/// Default bound on the inline stdout/stderr excerpt persisted per rule
/// (issue #1520 OPT-02): the first half and the last half of the captured
/// stream. The full capped tail lives in the per-run sidecar (see
/// [`rule_logs_dir`]); the excerpt keeps status/report/AI diagnostics cheap
/// while the checkpoint stops paying
/// `rules × 2 × DEFAULT_OUTPUT_TAIL_BYTES` on every full-state rewrite.
pub const DEFAULT_TAIL_EXCERPT_BYTES: usize = 2048;

/// Environment override for [`DEFAULT_TAIL_EXCERPT_BYTES`].
pub const TAIL_EXCERPT_BYTES_ENV: &str = "OXO_FLOW_TAIL_EXCERPT_BYTES";

/// Resolve the configured inline-excerpt size from
/// `OXO_FLOW_TAIL_EXCERPT_BYTES`.
///
/// `0` is a valid setting (no inline excerpt — sidecar-only records); an
/// unparsable value falls back to the default with a warning, mirroring
/// [`crate::executor::checkpoint::output_tail_bytes_from_env`] (a typo must
/// not silently change the diagnostic contract).
#[must_use]
pub fn tail_excerpt_bytes_from_env() -> usize {
    parse_tail_excerpt_bytes(std::env::var(TAIL_EXCERPT_BYTES_ENV).ok().as_deref())
}

/// Parse the [`TAIL_EXCERPT_BYTES_ENV`] value. `None` (unset) yields
/// [`DEFAULT_TAIL_EXCERPT_BYTES`]; `0` is a valid setting (no inline
/// excerpt — sidecar-only records); an unparsable value falls back to the
/// default with a warning. Extracted as a pure function so the fallback
/// matrix is testable without mutating the process environment (the crate
/// is edition 2024, where `std::env::set_var` is unsafe and forbidden).
#[must_use]
fn parse_tail_excerpt_bytes(raw: Option<&str>) -> usize {
    match raw {
        Some(raw) => match raw.trim().parse::<usize>() {
            Ok(bytes) => bytes,
            Err(_) => {
                tracing::warn!(
                    value = %raw,
                    "invalid {TAIL_EXCERPT_BYTES_ENV}, using the default inline tail excerpt size"
                );
                DEFAULT_TAIL_EXCERPT_BYTES
            }
        },
        None => DEFAULT_TAIL_EXCERPT_BYTES,
    }
}

/// The resolved tail policy for one run: the inline excerpt cap, the
/// full-tail (sidecar) cap, and the workdir the sidecars are written under.
///
/// `TailCapture::from_env` resolves the env-derived caps; call sites
/// construct one per `record_run` (the env reads are trivial and match the
/// historical per-record resolution of `output_tail_bytes_from_env`), and
/// hand `&TailCapture` to [`crate::executor::CheckpointState::record_run`].
#[derive(Debug, Clone)]
pub struct TailCapture {
    /// Inline excerpt cap per stream (first/last halves). Typically
    /// [`DEFAULT_TAIL_EXCERPT_BYTES`].
    pub excerpt_bytes: usize,
    /// Full-tail cap per stream — the sidecar size cap. Typically
    /// [`crate::executor::checkpoint::DEFAULT_OUTPUT_TAIL_BYTES`].
    pub full_bytes: usize,
    /// Run workdir the sidecars are written under. `None` disables sidecar
    /// writing (inline excerpts only) — checkpoints recorded this way carry
    /// exactly the legacy shape.
    pub workdir: Option<PathBuf>,
}

impl TailCapture {
    /// Resolve the policy from the process environment for one run workdir.
    #[must_use]
    pub fn from_env(workdir: &Path) -> Self {
        Self {
            excerpt_bytes: tail_excerpt_bytes_from_env(),
            full_bytes: crate::executor::checkpoint::output_tail_bytes_from_env(),
            workdir: Some(workdir.to_path_buf()),
        }
    }

    /// The policy without sidecar writing: inline excerpts only. Used by
    /// in-memory tests and by callers that have no run workdir to write
    /// into.
    #[must_use]
    pub fn inline_only() -> Self {
        Self {
            excerpt_bytes: DEFAULT_TAIL_EXCERPT_BYTES,
            full_bytes: crate::executor::checkpoint::DEFAULT_OUTPUT_TAIL_BYTES,
            workdir: None,
        }
    }
}

/// Directory holding the per-run sidecar tails, relative to the run workdir.
pub const RULE_LOGS_DIR: &str = ".oxo-flow/rule-logs";

/// Absolute path of the sidecar directory under `workdir`.
#[must_use]
pub fn rule_logs_dir(workdir: &Path) -> PathBuf {
    workdir.join(RULE_LOGS_DIR)
}

/// Encode a rule instance name for use as a sidecar filename stem.
///
/// Rule names allow `:` (see the `[rules] name` validation) and fan-out
/// suffixes append sanitized `[A-Za-z0-9_]` values, so an instance name may
/// contain `:` — invalid in Windows filenames and hostile on some
/// filesystems. Every byte outside `[A-Za-z0-9_.-]` is percent-encoded
/// (`:` → `%3A`), which is reversible: `%` itself can never appear in an
/// instance name, so the encoding is injective and two distinct rules
/// (`trim:fastq` vs `trim_fastq`) can never collide on one sidecar file.
///
/// The wildcard-value sanitizer ([`crate::wildcard::sanitize_instance_value`])
/// is deliberately NOT reused here: it maps non-alphanumerics onto `_`
/// lossily, which would collapse those same two rules onto one filename and
/// let the second rule's sidecar overwrite the first.
#[must_use]
pub fn encode_instance_name(instance: &str) -> String {
    let mut out = String::with_capacity(instance.len());
    for byte in instance.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' => {
                out.push(byte as char);
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Inverse of [`encode_instance_name`]. Percent-encoded sidecar names are an
/// internal detail; this exists for diagnostics and tests.
#[must_use]
pub fn decode_instance_name(encoded: &str) -> Option<String> {
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3)?;
            let byte = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Workdir-relative sidecar path for one instance's stream
/// (`".oxo-flow/rule-logs/<encoded>.<stdout|stderr>.tail"`). Forward
/// slashes only — the value is stored in the checkpoint as a portable
/// relative path and joined onto the run workdir at read time.
#[must_use]
pub fn sidecar_rel_path(instance: &str, stream: SidecarStream) -> String {
    format!(
        "{RULE_LOGS_DIR}/{}.{}.tail",
        encode_instance_name(instance),
        stream.name()
    )
}

/// The two captured streams a sidecar can hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidecarStream {
    Stdout,
    Stderr,
}

impl SidecarStream {
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
        }
    }
}

/// Write one sidecar file: stage into a same-directory temporary sibling
/// and rename ([`crate::atomic_file::write_file_staged`]) — never a bare
/// write, so a crash leaves either the previous sidecar or the new one,
/// never a torn file. Deliberately NOT fsynced: the sidecar is diagnostic,
/// losing it on power loss costs nothing but an unknown in a reader.
///
/// Best-effort by contract: a failure is warned and reported as `false`,
/// never propagated — a diagnostic must not fail the rule that produced it.
fn write_sidecar(workdir: &Path, rel_path: &str, content: &str) -> bool {
    let path = workdir.join(rel_path);
    if let Some(parent) = path.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        tracing::warn!(
            path = %path.display(),
            error = %e,
            "cannot create the rule-logs sidecar directory; falling back to the inline excerpt"
        );
        return false;
    }
    if let Err(e) = crate::atomic_file::write_file_staged(&path, content) {
        tracing::warn!(
            path = %path.display(),
            error = %e,
            "cannot write the rule-logs sidecar; falling back to the inline excerpt"
        );
        return false;
    }
    true
}

/// Read a sidecar through the stat-first gate.
///
/// The verdict when the reference cannot be trusted is [`TailRead::Unknown`]
/// — never an empty string, so a consumer can never present "no output" as
/// if the tool had produced none:
///
/// - the reference must be a workdir-relative path **inside**
///   [`RULE_LOGS_DIR`] with no `..` component (a checkpoint is untrusted
///   input; it must not turn a diagnostic read into an arbitrary-file read),
/// - the path must stat as a regular file (`File::open` on a writer-less
///   FIFO blocks forever — the #695/#706/#713/#714/#735 family),
/// - when the record carries the expected byte length, the file must match
///   it exactly: shorter is truncated, longer is oversized (both mean the
///   sidecar no longer holds what the engine wrote),
/// - without an expected length the file must simply be at most `cap_bytes`,
/// - and the content must be valid UTF-8.
#[must_use]
pub fn read_sidecar(
    workdir: &Path,
    rel_path: &str,
    expected_bytes: Option<u64>,
    cap_bytes: u64,
) -> TailRead {
    read_sidecar_impl(workdir, rel_path, expected_bytes, cap_bytes, false)
}

/// [`read_sidecar`] with a terminal-symlink refusal (issue #1520 third
/// delta): the web server reads sidecars out of a tenant-writable workdir
/// and must not follow a planted symlink. The CLI keeps the following
/// [`read_sidecar`] for ordinary user input.
pub fn read_sidecar_nofollow(
    workdir: &Path,
    rel_path: &str,
    expected_bytes: Option<u64>,
    cap_bytes: u64,
) -> TailRead {
    read_sidecar_impl(workdir, rel_path, expected_bytes, cap_bytes, true)
}

fn read_sidecar_impl(
    workdir: &Path,
    rel_path: &str,
    expected_bytes: Option<u64>,
    cap_bytes: u64,
    nofollow: bool,
) -> TailRead {
    if !is_valid_sidecar_ref(rel_path) {
        return TailRead::Unknown;
    }
    let path = workdir.join(rel_path);
    // Stat before opening, same as the checkpoint loader (OPT-05): one stat
    // serves the regular-file predicate and both size checks. A metadata
    // error (missing / unreadable) is Unknown. The no-follow variant refuses
    // a terminal symlink AND a symlinked parent directory (the workdir tree
    // is tenant-writable).
    let stat = if nofollow {
        std::fs::symlink_metadata(&path)
    } else {
        std::fs::metadata(&path)
    };
    let Ok(meta) = stat else {
        return TailRead::Unknown;
    };
    if nofollow
        && (meta.file_type().is_symlink()
            || !path
                .parent()
                .map(|p| {
                    std::fs::symlink_metadata(p)
                        .map(|m| m.is_dir() && !m.file_type().is_symlink())
                        .unwrap_or(false)
                })
                .unwrap_or(false))
    {
        tracing::warn!(
            path = %path.display(),
            "refusing a symlinked rule-log sidecar or parent directory (tenant-writable workdir)"
        );
        return TailRead::Unknown;
    }
    if !meta.is_file() {
        tracing::warn!(
            path = %path.display(),
            "refusing to read a non-regular rule-log sidecar (FIFO/socket/device can block forever)"
        );
        return TailRead::Unknown;
    }
    let size = meta.len();
    match expected_bytes {
        Some(expected) if size != expected => {
            tracing::warn!(
                path = %path.display(),
                size_bytes = size,
                expected_bytes = expected,
                "rule-log sidecar size does not match the recorded length (truncated or oversized); reporting unknown"
            );
            return TailRead::Unknown;
        }
        None if size > cap_bytes => {
            tracing::warn!(
                path = %path.display(),
                size_bytes = size,
                cap_bytes,
                "refusing to read an oversized rule-log sidecar"
            );
            return TailRead::Unknown;
        }
        _ => {}
    }
    let read = if nofollow {
        let mut text = String::new();
        crate::result::open_read_nofollow(&path)
            .and_then(|mut file| {
                use std::io::Read as _;
                file.read_to_string(&mut text)
            })
            .map(|_| text)
    } else {
        std::fs::read_to_string(&path)
    };
    match read {
        Ok(content) => TailRead::Tail(content),
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "cannot read rule-log sidecar");
            TailRead::Unknown
        }
    }
}

/// A sidecar reference is trusted only when it names a file inside the
/// rule-logs directory: relative, no `..` component, no leading slash, and
/// prefixed with [`RULE_LOGS_DIR`].
#[must_use]
pub fn is_valid_sidecar_ref(rel_path: &str) -> bool {
    if rel_path.is_empty() || rel_path.starts_with('/') || rel_path.starts_with('\\') {
        return false;
    }
    if std::path::Path::new(rel_path).is_absolute() {
        return false;
    }
    let mut components = rel_path.split(['/', '\\']);
    // The engine writes `<RULE_LOGS_DIR>/<stem>.<stream>.tail`; on Windows
    // the stored separator is still '/', so split covers both spellings.
    let dir = RULE_LOGS_DIR.split('/');
    for expected in dir {
        if components.next() != Some(expected) {
            return false;
        }
    }
    // The reference must name a FILE under the directory, not the directory
    // itself, and no remaining component may be empty, ".", or "..".
    let mut rest = components.skip_while(|c| c.is_empty());
    rest.next().is_some() && rest.all(|c| c != "." && c != "..")
}

/// Verdict of a sidecar read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TailRead {
    /// The sidecar's full capped tail.
    Tail(String),
    /// The sidecar is missing, non-regular, truncated, oversized,
    /// unreadable, or its reference is untrusted. Unknown is never zero:
    /// consumers must not render this as "the tool produced no output".
    Unknown,
}

impl TailRead {
    /// The tail text when the read succeeded, else `None`.
    #[must_use]
    pub fn as_tail(&self) -> Option<&str> {
        match self {
            Self::Tail(text) => Some(text),
            Self::Unknown => None,
        }
    }
}

/// The full recorded tail of one stream, resolved for a consumer that needs
/// more than the inline excerpt (report failure diagnosis, AI
/// interpretation) — issue #1520 OPT-02 reader migration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FullTail {
    /// Read from the sidecar: the full capped tail.
    Sidecar(String),
    /// No sidecar reference exists: the inline text IS the whole recorded
    /// tail — a legacy pre-OPT-02 checkpoint, a record whose output fit the
    /// excerpt, or a record whose sidecar write degraded.
    Inline(String),
    /// A sidecar was referenced but could not be trusted (missing,
    /// non-regular, truncated, oversized, unreadable). Unknown is never
    /// zero: consumers must not present this as "the tool produced no
    /// output".
    Unknown,
}

impl FullTail {
    /// The best tail text available (`None` only when nothing was recorded
    /// or the sidecar is unknown).
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Sidecar(text) | Self::Inline(text) => Some(text),
            Self::Unknown => None,
        }
    }

    /// `true` when a sidecar was referenced but could not be read — the
    /// consumer should say so instead of silently shrinking the evidence.
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown)
    }
}

/// Resolve one stream's full tail for a record. `inline` is the record's
/// `stdout_tail`/`stderr_tail` (excerpt or legacy full tail), `sidecar` its
/// workdir-relative reference and recorded byte length.
///
/// The gate is **length equality, not content identity**: a sidecar rewritten
/// with different content at the same recorded length is indistinguishable
/// from the recorded tail. Sidecars are diagnostic evidence, never a verified
/// manifest (checksums live in the output manifests, issue #1426). A record
/// that references a sidecar without a recorded length (foreign/hand-edited
/// writer) is read bounded by the configured full-tail cap
/// ([`crate::executor::checkpoint::output_tail_bytes_from_env`]) — a larger
/// file is reported as unknown, never slurped unbounded.
#[must_use]
pub fn resolve_full_tail(
    workdir: &Path,
    inline: Option<&str>,
    sidecar: Option<&str>,
    sidecar_bytes: Option<u64>,
) -> FullTail {
    resolve_full_tail_impl(workdir, inline, sidecar, sidecar_bytes, false)
}

/// [`resolve_full_tail`] with the sidecar read symlink-refusing (issue
/// #1520 third delta); the web server uses this variant.
pub fn resolve_full_tail_nofollow(
    workdir: &Path,
    inline: Option<&str>,
    sidecar: Option<&str>,
    sidecar_bytes: Option<u64>,
) -> FullTail {
    resolve_full_tail_impl(workdir, inline, sidecar, sidecar_bytes, true)
}

fn resolve_full_tail_impl(
    workdir: &Path,
    inline: Option<&str>,
    sidecar: Option<&str>,
    sidecar_bytes: Option<u64>,
    nofollow: bool,
) -> FullTail {
    match sidecar {
        None => match inline {
            Some(text) => FullTail::Inline(text.to_string()),
            None => FullTail::Inline(String::new()),
        },
        Some(rel) => {
            let cap = sidecar_bytes.unwrap_or_else(|| {
                crate::executor::checkpoint::output_tail_bytes_from_env() as u64
            });
            let read = if nofollow {
                read_sidecar_nofollow(workdir, rel, sidecar_bytes, cap)
            } else {
                read_sidecar(workdir, rel, sidecar_bytes, cap)
            };
            match read {
                TailRead::Tail(text) => FullTail::Sidecar(text),
                TailRead::Unknown => FullTail::Unknown,
            }
        }
    }
}

/// The run workdir a checkpoint's sidecars live under: the recorded
/// `workdir` field when present, else derived from the checkpoint path
/// (`<workdir>/.oxo-flow/checkpoint.json`). `None` when neither is known —
/// consumers then fall back to the inline excerpt.
#[must_use]
pub fn checkpoint_sidecar_workdir(
    checkpoint: &crate::executor::checkpoint::CheckpointState,
    checkpoint_path: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(workdir) = checkpoint.workdir.as_deref() {
        let workdir = Path::new(workdir);
        if workdir.is_absolute() {
            return Some(workdir.to_path_buf());
        }
    }
    // `<workdir>/.oxo-flow/checkpoint.json` — the engine's default layout
    // (`CheckpointState::default_path`); a caller-supplied non-default
    // checkpoint path has no derivable workdir.
    let derived = checkpoint_path
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|p| p.file_name().is_some_and(|n| n == ".oxo-flow"))
        .and_then(Path::parent);
    derived
        .filter(|p| p.is_dir())
        .map(std::path::Path::to_path_buf)
}

/// The per-attempt tail outcome [`crate::executor::CheckpointState::record_run`]
/// persists: inline excerpts plus, when the full capped tail carries more
/// than the excerpt, the sidecar reference and its exact byte length.
#[derive(Debug, Default, Clone)]
pub struct TailTexts {
    pub stdout_excerpt: Option<String>,
    pub stderr_excerpt: Option<String>,
    pub stdout_sidecar: Option<String>,
    pub stdout_sidecar_bytes: Option<u64>,
    pub stderr_sidecar: Option<String>,
    pub stderr_sidecar_bytes: Option<u64>,
}

/// Compute the inline excerpts and write the sidecars for one terminal
/// attempt.
///
/// A sidecar is written only when the full capped tail carries MORE than the
/// inline excerpt shows — a quiet rule whose whole output fits the excerpt
/// gets no sidecar at all (no file-count tax on quiet runs), and a tail cap
/// at or below the excerpt cap disables sidecars entirely. On a sidecar
/// write failure the reference is simply not recorded: the record degrades
/// to the inline excerpt.
#[must_use]
pub fn capture_tails(
    record: &crate::executor::process::JobRecord,
    policy: &TailCapture,
) -> TailTexts {
    let stderr_excerpt = excerpt_tail(record.stderr.as_deref(), policy.excerpt_bytes);
    let stdout_excerpt = excerpt_tail(record.stdout.as_deref(), policy.excerpt_bytes);
    let mut texts = TailTexts {
        stdout_excerpt,
        stderr_excerpt,
        ..TailTexts::default()
    };
    let Some(workdir) = policy.workdir.as_deref() else {
        return texts;
    };
    for (stream, full, excerpt, rel, bytes_slot) in [
        (
            SidecarStream::Stderr,
            record.stderr.as_deref(),
            texts.stderr_excerpt.as_deref(),
            &mut texts.stderr_sidecar,
            &mut texts.stderr_sidecar_bytes,
        ),
        (
            SidecarStream::Stdout,
            record.stdout.as_deref(),
            texts.stdout_excerpt.as_deref(),
            &mut texts.stdout_sidecar,
            &mut texts.stdout_sidecar_bytes,
        ),
    ] {
        let Some(full_tail) = crate::executor::checkpoint::stream_tail(full, policy.full_bytes)
        else {
            continue;
        };
        // Sidecar only when it carries strictly more than the excerpt does.
        // A stream that fits the excerpt entirely (a quiet rule) gets no
        // sidecar — no per-rule file-count tax on quiet runs — and a full
        // cap at or below the excerpt cap disables sidecars entirely. An
        // explicitly zero excerpt (`bytes == 0`) is sidecar-only by design,
        // so its absent excerpt counts as zero length here.
        let excerpt_len = excerpt.map_or(0, str::len);
        if full_tail.len() <= excerpt_len {
            continue;
        }
        let rel_path = sidecar_rel_path(&record.rule, stream);
        if write_sidecar(workdir, &rel_path, &full_tail) {
            *rel = Some(rel_path);
            *bytes_slot = Some(full_tail.len() as u64);
        }
    }
    texts
}

/// The inline excerpt of a captured stream: at most `bytes` bytes per
/// stream — the first `bytes`/2 and the last `bytes`/2, joined by the same
/// `…\n` truncation marker the crate-private full-tail cutter
/// (`checkpoint::stream_tail`) uses, so a reader can tell a truncated
/// excerpt from a full one. The content portion never exceeds `bytes`
/// (each half is walked back onto a UTF-8 character boundary by SHRINKING,
/// so the persisted total is at most `bytes + 4`).
///
/// A stream that fits within `bytes` is kept whole. `bytes == 0` records no
/// excerpt at all (`None`) — the sidecar still carries the tail.
#[must_use]
pub fn excerpt_tail(stream: Option<&str>, bytes: usize) -> Option<String> {
    let stream = stream?;
    if bytes == 0 {
        return None;
    }
    if stream.len() <= bytes {
        return Some(stream.to_string());
    }
    let half = bytes / 2;
    let mut head_end = half;
    while head_end > 0 && !stream.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = stream.len() - half;
    while !stream.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    Some(format!(
        "{}\u{2026}\n{}",
        &stream[..head_end],
        &stream[tail_start..]
    ))
}

#[cfg(test)]
mod tests;
