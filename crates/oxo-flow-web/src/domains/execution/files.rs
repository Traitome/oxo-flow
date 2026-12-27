//! Read-only file layer for run results + user input uploads (issue #82
//! P0-1 / P0-2).
//!
//! - `GET /api/runs/{id}/files?path=` — download (Range/ETag), text preview,
//!   or a streaming STORE-mode zip of a directory. Paths are strictly
//!   sandboxed to the run workdir; sensitive filenames (.env, keys, …) are
//!   never served.
//! - `POST /api/files` — multipart upload into the user's inputs workspace,
//!   chunked to disk with a per-file size cap.
//! - `GET /api/files` — list the user's uploaded inputs.

use axum::body::Body;
use axum::extract::{Multipart, Path};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use serde::Deserialize;
use std::io::Read as _;
use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::domains::auth::current_user::{CurrentUser, resolve};
use crate::domains::workflow::handlers::{ApiError, err, get_backend};

type ApiErrorRes = (StatusCode, Json<ApiError>);

/// Per-file upload cap. 8 GiB covers the largest realistic single upload
/// (paired-end fastqs, archives); total-request abuse is bounded by the
/// global rate limiter.
pub const MAX_UPLOAD_FILE_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Whole-request body limit for `POST /api/files`.
///
/// Axum's `Multipart` extractor applies `DefaultBodyLimit` (2 MiB) unless the
/// route overrides it, which silently truncated every larger upload while the
/// handler still answered 200 (audit finding C2). This sits one MiB above the
/// per-file cap so multipart boundary overhead cannot trip it first.
pub const MAX_UPLOAD_BODY_BYTES: usize = MAX_UPLOAD_FILE_BYTES as usize + 1024 * 1024;
/// Zip archive bounds: entry count and total size.
const MAX_ZIP_ENTRIES: usize = 4096;
const MAX_ZIP_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Text preview truncation.
const PREVIEW_MAX_BYTES: usize = 100 * 1024;

/// Monotonic counter making every staged upload filename unique within this
/// process (combined with the PID, unique on the machine).
static STAGED_UPLOAD_SEQ: AtomicU64 = AtomicU64::new(0);

/// `dest` → `dest.<seq>.<pid>.tmp`: a sibling staged name in the destination
/// directory, so every concurrent upload (and every retried re-upload) gets
/// its own temp file and no two writers can clobber or remove each other's
/// (same discipline as the checkpoint stager). Staging beside `dest` keeps
/// the final `rename` on one filesystem, where it replaces atomically.
fn staged_upload_path(dest: &FsPath) -> PathBuf {
    let seq = STAGED_UPLOAD_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut name = dest
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "upload".into());
    // The `.oxoupload-` marker segment makes the shape collision-proof:
    // a plain `<base>.<seq>.<pid>.tmp` would swallow genuine versioned
    // user files like `align.1.1.tmp` (independent-review finding on the
    // first cut — a sweep that can delete a real input is strictly worse
    // than the phantom listing it prevents).
    name.push(format!(".oxoupload-{seq}-{}.tmp", std::process::id()));
    dest.with_file_name(name)
}

/// Whether `name` is a staged-upload temp (`<name>.oxoupload-<seq>-<pid>.tmp`),
/// the sibling shape [`staged_upload_path`] hands the upload handler. A
/// process killed between `File::create` and the final `rename`/`remove_file`
/// leaves one behind; it is engine scratch, never a user upload, so the file
/// listing and run staging must both skip it — otherwise the user is shown a
/// phantom input and it is mirrored into every run directory (issue #1161).
///
/// The marker segment (`oxoupload-<digits>-<digits>` before `.tmp`) names the
/// engine: a genuine user upload would have to carry that literal marker with
/// two all-numeric fields to be hidden, which is not a realistic filename —
/// unlike the bare numeric stamp the first cut used, which collided with
/// versioned names like `assembly.2024.11.tmp`.
pub(crate) fn is_staged_upload_tmp(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".tmp") else {
        return false;
    };
    // Last dot component is the engine marker `oxoupload-<seq>-<pid>`;
    // everything before it is the user's base name.
    let Some((base, marker)) = stem.rsplit_once('.') else {
        return false;
    };
    let Some(rest) = marker.strip_prefix("oxoupload-") else {
        return false;
    };
    let Some((seq, pid)) = rest.split_once('-') else {
        return false;
    };
    !base.is_empty()
        && !seq.is_empty()
        && seq.bytes().all(|b| b.is_ascii_digit())
        && !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
}

/// Best-effort removal of staged-upload temps under `dir` (recursive —
/// uploads accept a `path` subdir, so orphan temps can sit at any depth)
/// left by a process that no longer exists. Temps stamped with the current
/// PID are skipped — they may belong to an upload still streaming in this
/// process. Returns the number removed. Errors are swallowed: this is
/// tidying, not a correctness gate.
pub(crate) fn prune_staged_upload_temps(dir: &FsPath) -> usize {
    // Live temps end `oxoupload-<seq>-<own pid>.tmp`; the hyphen delimiter
    // keeps a pid-suffix match exact (pid 424 never matches pid 42424).
    let own_suffix = format!("-{}.tmp", std::process::id());
    fn walk(dir: &FsPath, own_suffix: &str) -> usize {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return 0;
        };
        let mut removed = 0usize;
        for item in rd.flatten() {
            let path = item.path();
            let Ok(file_type) = item.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                removed += walk(&path, own_suffix);
                continue;
            }
            let file_name = item.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if !is_staged_upload_tmp(name) || name.ends_with(own_suffix) {
                continue;
            }
            if std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }
    walk(dir, &own_suffix)
}

/// Filenames that must never be downloadable (secrets often end up in
/// workdirs next to results).
fn is_blocked_name(name: &str) -> bool {
    const BLOCKED: &[&str] = &[
        ".env",
        ".key",
        ".pem",
        ".p12",
        ".pfx",
        ".keystore",
        ".secret",
        ".token",
        ".credentials",
        "id_rsa",
        "id_ed25519",
        "authorized_keys",
        "kubeconfig",
        "web.config",
    ];
    BLOCKED.contains(&name.to_lowercase().as_str())
}

/// Extension → MIME. Unknown extensions serve as octet-stream; common
/// bioinformatics text formats get text/* so previews and browsers handle
/// them sensibly.
fn mime_for(path: &FsPath) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "txt" | "log" | "out" | "err" | "sam" | "vcf" | "bed" | "gtf" | "gff" | "fasta" | "fa"
        | "fastq" | "fq" | "bai" | "dict" => "text/plain",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "json" => "application/json",
        "toml" => "application/toml",
        "yaml" | "yml" => "application/yaml",
        "md" => "text/markdown",
        "html" | "htm" => "text/html",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "svg" => "image/svg+xml",
        "gif" => "image/gif",
        "gz" => "application/gzip",
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        _ => "application/octet-stream",
    }
}

fn is_previewable(mime: &str) -> bool {
    mime.starts_with("text/")
        || matches!(
            mime,
            "application/json" | "application/toml" | "application/yaml"
        )
}

/// Join a relative path onto `base`, rejecting traversal (`..`, absolute
/// paths). A canonicalized prefix check is the second line of defense
/// against symlink tricks.
/// Whether the final component is expected to be a file or a directory.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leaf {
    File,
    Dir,
}

/// Maximum component depth walked by [`chain_is_real`]. Run trees are
/// shallow; a deeper path is refused rather than walked.
const MAX_CHAIN_DEPTH: usize = 64;

/// Delivery-tree chain gate (issue #1520 sixth delta): true only when
/// `path` is reachable from `workdir` through REAL components (no symlink,
/// no non-directory intermediate, every intermediate a real directory).
///
/// `O_NOFOLLOW` covers the terminal component only; a rule can swap a real
/// subdirectory for a symlink AFTER the walker's `lstat`/`read_dir` (or the
/// containment canonicalize) and every later stat/CRC/open would traverse
/// the link. Every `read_dir`, CRC open, and delivery open therefore
/// re-checks the full chain here.
///
/// RESIDUAL (documented): a swap between this check and the immediately
/// following syscall is a small TOCTOU window; it is narrowed to the
/// check→syscall gap and the terminal remains `O_NOFOLLOW`-protected, but
/// the check is not atomic with the open. An openat-style fd chain would
/// close it fully; the check is chosen here to keep the delivery path
/// portable.
fn chain_is_real(workdir: &FsPath, path: &FsPath, leaf: Leaf) -> bool {
    let Ok(rel) = path.strip_prefix(workdir) else {
        return false;
    };
    let Ok(meta) = std::fs::symlink_metadata(workdir) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    let components: Vec<_> = rel.components().collect();
    if components.len() > MAX_CHAIN_DEPTH {
        return false;
    }
    let mut current = workdir.to_path_buf();
    for (index, component) in components.iter().enumerate() {
        let std::path::Component::Normal(name) = component else {
            if matches!(component, std::path::Component::CurDir) {
                continue;
            }
            return false;
        };
        current.push(name);
        let Ok(meta) = std::fs::symlink_metadata(&current) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        let last = index == components.len() - 1;
        if last {
            return match leaf {
                Leaf::File => meta.is_file(),
                Leaf::Dir => meta.is_dir(),
            };
        }
        if !meta.is_dir() {
            return false;
        }
    }
    // The path IS the workdir: valid only when a directory is expected.
    leaf == Leaf::Dir
}

/// Structured refusal for a delivery path that is, or runs through, a
/// symlink (issue #1621). Names only the client-supplied relative path —
/// never the link target — and states the policy plus remediation.
fn symlink_not_served_error(rel: &str) -> ApiErrorRes {
    (
        StatusCode::UNSUPPORTED_MEDIA_TYPE,
        Json(ApiError {
            code: "NOT_REGULAR_FILE".into(),
            message: format!(
                "Not a regular file — '{rel}' is or passes through a symlink; Web file serving \
                 never follows symlinks and directory zip downloads skip symlink entries"
            ),
            detail: Some(
                "Local CLI/Slurm output verification follows symlinks and remote result-pull \
                 extraction accepts relative in-tree targets without '..', but the Web result \
                 delivery layer refuses every symlink (terminal or intermediate)."
                    .into(),
            ),
            suggestion: Some(
                "If this declared output must be served or downloaded over the Web API, write a \
                 regular file (copy or reflink the target) instead of a symlink; see \
                 how-to/run-on-cluster.md (Symlink outputs policy)."
                    .into(),
            ),
        }),
    )
}

/// The engine's internal state directory inside a run workdir (checkpoint,
/// resolved snapshot, per-rule log sidecars, repair patches). Never served
/// by the run delivery layer (issue #1764).
pub(crate) const ENGINE_STATE_DIR: &str = ".oxo-flow";

fn resolve_rel(base: &FsPath, rel: &str) -> Result<(PathBuf, PathBuf), ApiErrorRes> {
    if rel.is_empty() || rel.starts_with('/') {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_PATH",
            "path must be a non-empty relative path".into(),
        ));
    }
    let mut parts: Vec<&str> = Vec::new();
    for comp in rel.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "INVALID_PATH",
                "path must not escape the run directory".into(),
            ));
        }
        parts.push(comp);
    }
    // `.oxo-flow` internals are never served (issue #1764): a requested
    // path whose first normal component is `.oxo-flow` (after `.` and
    // repeated-slash normalization, so `./.oxo-flow/...` is covered too)
    // is refused with the structured 400 INVALID_PATH. The zip walker and
    // the recursive listing skip the subtree at any depth as belt and
    // braces.
    if parts.first() == Some(&ENGINE_STATE_DIR) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_PATH",
            format!("'{ENGINE_STATE_DIR}' is engine-internal state and is never served"),
        ));
    }
    let canonical_base = base.canonicalize().map_err(|_| {
        err(
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
            "Run workdir missing".into(),
        )
    })?;
    // Raw component walk WITHOUT following symlinks (issue #1621): a
    // requested path that is, or passes through, a symlink is refused with
    // the policy error before canonicalization can resolve it away. This
    // matches `chain_is_real`/`O_NOFOLLOW` at open time and keeps the
    // declared "no symlinked component" delivery contract even when the
    // target happens to live inside the workdir.
    let mut requested = canonical_base.clone();
    for part in &parts {
        requested.push(part);
        match std::fs::symlink_metadata(&requested) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(symlink_not_served_error(rel));
            }
            Ok(_) => {}
            Err(_) => {
                return Err(err(
                    StatusCode::NOT_FOUND,
                    "NOT_FOUND",
                    "File not found".into(),
                ));
            }
        }
    }
    // Canonical containment stays as the second line of defense (a swap
    // between the lstat walk above and here that resolves outside).
    let target = requested
        .canonicalize()
        .map_err(|_| err(StatusCode::NOT_FOUND, "NOT_FOUND", "File not found".into()))?;
    if !target.starts_with(&canonical_base) {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "INVALID_PATH",
            "path must not escape the run directory".into(),
        ));
    }
    // Return the canonical base alongside the non-symlink requested path:
    // downstream `chain_is_real` re-checks the delivery chain from the
    // canonical workdir down.
    Ok((canonical_base, requested))
}

/// Parse a single `Range: bytes=a-b` header. `Err(true)` = unsatisfiable
/// (416), `Err(false)` = malformed/multi-range (serve the full body, which
/// RFC 9110 §14.2 explicitly permits).
fn parse_single_range(spec: &str, size: u64) -> Result<(u64, u64), bool> {
    let Some(rest) = spec.strip_prefix("bytes=") else {
        return Err(false);
    };
    if rest.contains(',') {
        return Err(false);
    }
    let (a, b) = rest.split_once('-').ok_or(false)?;
    if a.is_empty() {
        let n: u64 = b.parse().map_err(|_| false)?;
        if n == 0 {
            return Err(true);
        }
        let start = size.saturating_sub(n);
        return Ok((start, size - 1));
    }
    let start: u64 = a.parse().map_err(|_| false)?;
    let end: u64 = if b.is_empty() {
        size - 1
    } else {
        b.parse::<u64>().map_err(|_| false)?.min(size - 1)
    };
    if start > end || start >= size {
        return Err(true);
    }
    Ok((start, end))
}

fn etag(path: &FsPath, size: u64) -> String {
    // symlink_metadata: the ETag may only describe a real file; a swapped
    // symlink yields mtime 0 (the content is refused at open anyway).
    let mtime = std::fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("\"{mtime:x}-{size:x}\"")
}

/// Read at most `limit` bytes from `path` (streaming — the file is never
/// fully materialized, so previews of huge files stay memory-bounded).
async fn read_capped(workdir: &FsPath, path: &FsPath, limit: u64) -> std::io::Result<Vec<u8>> {
    if !chain_is_real(workdir, path, Leaf::File) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "path component is a symlink or non-directory",
        ));
    }
    // O_NOFOLLOW: the containment gate canonicalized this path, but a live
    // rule can swap the canonical file for a symlink before the OPEN; the
    // no-follow open fails closed (ELOOP) instead of shipping the target
    // (issue #1520 fifth delta).
    let file = tokio::fs::File::from_std(oxo_flow_core::result::open_read_nofollow(path)?);
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes).await?;
    Ok(bytes)
}

/// Serve one file: preview JSON, or bytes with Range/ETag/disposition.
async fn serve_file(
    workdir: &FsPath,
    path: &FsPath,
    preview: bool,
    range: Option<String>,
) -> Response {
    // Full-chain gate (issue #1520 sixth delta): every component from the
    // canonical workdir down must be real; a swapped INTERMEDIATE directory
    // symlink must not be traversed. The terminal is additionally
    // O_NOFOLLOW at each open. (Issue #1621: the HTTP route also refuses
    // any initial symlink in `resolve_rel`; this is defense-in-depth for
    // direct callers and post-gate swaps.)
    if !chain_is_real(workdir, path, Leaf::File) {
        let rel = path
            .strip_prefix(workdir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string_lossy().into_owned());
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            return symlink_not_served_error(&rel).into_response();
        }
        return err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "NOT_REGULAR_FILE",
            "Not a regular file — cannot serve".into(),
        )
        .into_response();
    }
    // symlink_metadata: a live rule can swap the canonical target for a
    // symlink after the containment gate; refuse it here and at every open
    // (issue #1520 fifth delta).
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => {
            return err(StatusCode::NOT_FOUND, "NOT_FOUND", "File not found".into())
                .into_response();
        }
    };
    // Stat-first regular-file gate (issue #714, pattern from #695/#706):
    // File::open on a writer-less FIFO blocks the async worker forever, and
    // sockets / devices have no servable content. A terminal symlink is
    // refused for the same reason as a swapped target: never serve it.
    if meta.file_type().is_symlink() {
        let rel = path
            .strip_prefix(workdir)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string_lossy().into_owned());
        return symlink_not_served_error(&rel).into_response();
    }
    if !meta.is_file() {
        return err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "NOT_REGULAR_FILE",
            "Not a regular file — cannot serve".into(),
        )
        .into_response();
    }
    let size = meta.len();
    let mime = mime_for(path);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();

    // Preview: JSON for text, inline bytes for images, 415 for the rest.
    if preview {
        if is_previewable(mime) {
            // Stream at most one byte past the cap: a multi-GB .vcf in a run
            // workdir must never be pulled into memory just to show 100 KiB
            // (the cap used to be applied only after a full read).
            let bytes = match read_capped(workdir, path, PREVIEW_MAX_BYTES as u64 + 1).await {
                Ok(b) => b,
                Err(e) => {
                    tracing::error!("Failed to read preview file {path:?}: {e}");
                    return err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "READ_ERROR",
                        "Failed to read file".to_string(),
                    )
                    .into_response();
                }
            };
            let truncated = bytes.len() > PREVIEW_MAX_BYTES;
            let content = String::from_utf8_lossy(&bytes[..bytes.len().min(PREVIEW_MAX_BYTES)]);
            return Json(serde_json::json!({
                "name": name,
                "size_bytes": size,
                "mime": mime,
                "truncated": truncated,
                "content": content,
            }))
            .into_response();
        }
        if mime.starts_with("image/") {
            // Inline images are bounded like text previews. A truncated image
            // is a corrupt image, so an oversized one is refused up front
            // (the size is already known from metadata — no read at all).
            if size > PREVIEW_MAX_BYTES as u64 {
                return err(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "PREVIEW_TOO_LARGE",
                    format!(
                        "Image is {size} bytes — too large to preview (limit \
                         {PREVIEW_MAX_BYTES}); download it instead"
                    ),
                )
                .into_response();
            }
            let data = match read_capped(workdir, path, PREVIEW_MAX_BYTES as u64 + 1).await {
                Ok(d) => d,
                Err(e) => {
                    tracing::error!("Failed to read image {path:?}: {e}");
                    return err(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "READ_ERROR",
                        "Failed to read image".to_string(),
                    )
                    .into_response();
                }
            };
            let mut headers = HeaderMap::new();
            headers.insert("content-type", HeaderValue::from_static(mime));
            headers.insert(
                "cache-control",
                HeaderValue::from_static("private, max-age=300"),
            );
            return (StatusCode::OK, headers, data).into_response();
        }
        return err(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "NO_PREVIEW",
            format!("No preview for {mime} — download the file instead"),
        )
        .into_response();
    }

    let tag = etag(path, size);
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static(mime));
    headers.insert("accept-ranges", HeaderValue::from_static("bytes"));
    headers.insert(
        "etag",
        HeaderValue::from_str(&tag).unwrap_or(HeaderValue::from_static("\"\"")),
    );
    headers.insert(
        "content-disposition",
        HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))
            .unwrap_or(HeaderValue::from_static("attachment")),
    );
    headers.insert(
        "cache-control",
        HeaderValue::from_static("private, max-age=300"),
    );

    // Range support: exactly one range is served; multi-range requests
    // degrade to the full body (RFC 9110 §14.2).
    if size > 0
        && let Some(spec) = range.as_deref()
        && let Ok((start, end)) = parse_single_range(spec, size)
    {
        let len = end - start + 1;
        if !chain_is_real(workdir, path, Leaf::File) {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "READ_ERROR",
                "File changed during delivery".into(),
            )
            .into_response();
        }
        let Ok(std_f) = oxo_flow_core::result::open_read_nofollow(path) else {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "READ_ERROR",
                "Failed to open file".into(),
            )
            .into_response();
        };
        let mut f = tokio::fs::File::from_std(std_f);
        if f.seek(std::io::SeekFrom::Start(start)).await.is_err() {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "READ_ERROR",
                "Failed to seek file".into(),
            )
            .into_response();
        }
        headers.insert(
            "content-range",
            HeaderValue::from_str(&format!("bytes {start}-{end}/{size}"))
                .expect("u64 digits and ASCII separators form a valid header value"),
        );
        headers.insert("content-length", HeaderValue::from(len));
        let stream = tokio_util::io::ReaderStream::with_capacity(f.take(len), 64 * 1024);
        return (
            StatusCode::PARTIAL_CONTENT,
            headers,
            Body::from_stream(stream),
        )
            .into_response();
    }
    if size > 0
        && let Some(spec) = range.as_deref()
        && parse_single_range(spec, size) == Err(true)
    {
        return unsat_range(size);
    }

    if !chain_is_real(workdir, path, Leaf::File) {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "READ_ERROR",
            "File changed during delivery".into(),
        )
        .into_response();
    }
    let Ok(std_f) = oxo_flow_core::result::open_read_nofollow(path) else {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "READ_ERROR",
            "Failed to open file".into(),
        )
        .into_response();
    };
    let f = tokio::fs::File::from_std(std_f);
    headers.insert("content-length", HeaderValue::from(size));
    let stream = tokio_util::io::ReaderStream::with_capacity(f, 64 * 1024);
    (StatusCode::OK, headers, Body::from_stream(stream)).into_response()
}

/// Range-unsatisfiable responses need the spec's `Content-Range: bytes */N`.
fn unsat_range(size: u64) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        "content-range",
        HeaderValue::from_str(&format!("bytes */{size}"))
            .expect("u64 digits and ASCII separators form a valid header value"),
    );
    headers.insert("accept-ranges", HeaderValue::from_static("bytes"));
    (StatusCode::RANGE_NOT_SATISFIABLE, headers, "").into_response()
}

/// One entry in the zip archive.
struct ZipEntry {
    rel: String,
    size: u64,
    crc: u32,
    data: PathBuf,
}

/// Collect directory entries for the zip, computing CRCs upfront so headers
/// can precede data in the STORE stream.
fn collect_zip_entries(workdir: &FsPath, dir: &FsPath) -> Result<Vec<ZipEntry>, String> {
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    let mut stack: Vec<PathBuf> = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        // Re-check the FULL chain immediately before read_dir: the walker
        // lstat'ed this directory earlier, and a rule can swap it for a
        // symlink in between; read_dir would follow it into a victim tree
        // (issue #1520 sixth delta). The root target failing closes the
        // whole request; an inner directory is skipped.
        if !chain_is_real(workdir, &current, Leaf::Dir) {
            if current == *dir {
                return Err(
                    "directory changed during the walk (symlinked component); refusing".into(),
                );
            }
            continue;
        }
        let rd = std::fs::read_dir(&current).map_err(|e| e.to_string())?;
        for item in rd {
            let item = item.map_err(|e| e.to_string())?;
            let path = item.path();
            // symlink_metadata deliberately does not follow symlinks: a
            // pipeline rule can create links that point anywhere, and the
            // download zip must never read outside the run workdir.
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                // Skip the engine state subtree at any depth (issue #1764);
                // a user output legitimately named `checkpoint.json` stays
                // served — only the `.oxo-flow` directory name is the lever.
                if path.file_name().and_then(|n| n.to_str()) == Some(ENGINE_STATE_DIR) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            // FIFOs / sockets / devices are not zip content, and opening one
            // (crc32, body streaming) would block (#714 addendum: the #724
            // sweep gated the file-serving paths but not this walker).
            if !meta.is_file() {
                continue;
            }
            if is_blocked_name(path.file_name().and_then(|n| n.to_str()).unwrap_or("")) {
                continue;
            }
            // Chain check for the file before the CRC open: the entry path
            // may traverse a directory that was swapped for a symlink
            // after the walker saw it.
            if !chain_is_real(workdir, &path, Leaf::File) {
                continue;
            }
            total += meta.len();
            if total > MAX_ZIP_TOTAL_BYTES {
                return Err(format!("Directory exceeds {MAX_ZIP_TOTAL_BYTES} bytes"));
            }
            entries.push(ZipEntry {
                rel: path
                    .strip_prefix(dir)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/"),
                size: meta.len(),
                crc: crc32(workdir, &path, meta.len()).ok_or("Failed to compute CRC")?,
                data: path,
            });
            if entries.len() > MAX_ZIP_ENTRIES {
                return Err(format!("Directory has more than {MAX_ZIP_ENTRIES} files"));
            }
        }
    }
    entries.sort_by(|a, b| a.rel.cmp(&b.rel));
    Ok(entries)
}

fn crc32(workdir: &FsPath, path: &FsPath, size: u64) -> Option<u32> {
    // Full-chain check before the CRC open: a swapped INTERMEDIATE
    // directory symlink must not be traversed either (issue #1520 sixth
    // delta; the terminal is additionally O_NOFOLLOW).
    if !chain_is_real(workdir, path, Leaf::File) {
        return None;
    }
    // crc32fast updates from chunks; large files get read once here and
    // once for the zip body — bounded by MAX_ZIP_TOTAL_BYTES.
    // O_NOFOLLOW: the walker skips symlinks, but the file can be swapped
    // between the walk's symlink_metadata and this open (issue #1520 fifth
    // delta); a refusal drops the entry instead of checksumming a victim.
    let mut reader = oxo_flow_core::result::open_read_nofollow(path).ok()?;
    let mut hasher = crc32fast::Hasher::new();
    let mut remaining = size;
    let mut buf = vec![0u8; 256 * 1024];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = reader.read(&mut buf[..want]).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        remaining -= n as u64;
    }
    Some(hasher.finalize())
}

/// Streaming STORE-mode zip: local headers + file bytes + central
/// directory + EOCD, written into a channel that feeds the HTTP body
/// directly — no temporary archive on disk.
fn zip_body_stream(workdir: PathBuf, entries: Vec<ZipEntry>) -> Body {
    let (tx, rx) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(8);
    tokio::spawn(async move {
        let _ = zip_into_channel(&workdir, entries, &tx).await;
    });
    Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx))
}

async fn zip_into_channel(
    workdir: &FsPath,
    entries: Vec<ZipEntry>,
    tx: &tokio::sync::mpsc::Sender<std::io::Result<Vec<u8>>>,
) -> std::io::Result<()> {
    let mut offset: u64 = 0;
    let mut central: Vec<u8> = Vec::new();
    for entry in &entries {
        // Re-check the FULL chain and re-open at STREAM time: the entry
        // path was collected earlier, and a live rule can swap the file OR
        // an intermediate directory for a symlink in between. A refusal
        // SKIPS the entry entirely (no header, no bytes, no central
        // record) rather than shipping the target (issue #1520
        // fifth/sixth deltas). RESIDUAL: a swap between this check and the
        // open below is a small TOCTOU window (the terminal is
        // O_NOFOLLOW-protected).
        if !chain_is_real(workdir, &entry.data, Leaf::File) {
            tracing::warn!(
                "skipping zip entry {} (symlinked component at stream time)",
                entry.rel
            );
            continue;
        }
        let Ok(std_file) = oxo_flow_core::result::open_read_nofollow(&entry.data) else {
            tracing::warn!(
                "skipping zip entry {} (symlink or unreadable at stream time)",
                entry.rel
            );
            continue;
        };
        let mut file = tokio::fs::File::from_std(std_file);
        let name = entry.rel.as_bytes();
        // Local file header (STORE, UTF-8 names).
        let mut header = Vec::with_capacity(30 + name.len());
        header.extend_from_slice(&0x04034b50u32.to_le_bytes());
        header.extend_from_slice(&20u16.to_le_bytes()); // version needed
        header.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        header.extend_from_slice(&0u16.to_le_bytes()); // method: store
        header.extend_from_slice(&0u32.to_le_bytes()); // mod time/date
        header.extend_from_slice(&entry.crc.to_le_bytes());
        header.extend_from_slice(&(entry.size as u32).to_le_bytes());
        header.extend_from_slice(&(entry.size as u32).to_le_bytes());
        header.extend_from_slice(&(name.len() as u16).to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes()); // extra len
        header.extend_from_slice(name);

        // Central directory record.
        let mut cd = Vec::with_capacity(46 + name.len());
        cd.extend_from_slice(&0x02014b50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes()); // version made by
        cd.extend_from_slice(&20u16.to_le_bytes()); // version needed
        cd.extend_from_slice(&0x0800u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&entry.crc.to_le_bytes());
        cd.extend_from_slice(&(entry.size as u32).to_le_bytes());
        cd.extend_from_slice(&(entry.size as u32).to_le_bytes());
        cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        cd.extend_from_slice(&(offset as u32).to_le_bytes());
        cd.extend_from_slice(name);
        central.extend_from_slice(&cd);

        offset += header.len() as u64 + entry.size;
        tx.send(Ok(header))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "client gone"))?;

        // Stream the file data in 256 KiB chunks (the descriptor opened
        // above — never a second path-based open).
        let mut remaining = entry.size;
        let mut buf = vec![0u8; 256 * 1024];
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = file.read(&mut buf[..want]).await?;
            if n == 0 {
                break;
            }
            tx.send(Ok(buf[..n].to_vec()))
                .await
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "client gone"))?;
            remaining -= n as u64;
        }
    }

    // End of central directory record.
    let cd_offset = offset;
    let mut eocd = Vec::with_capacity(22);
    eocd.extend_from_slice(&0x06054b50u32.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    eocd.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    eocd.extend_from_slice(&(central.len() as u32).to_le_bytes());
    eocd.extend_from_slice(&(cd_offset as u32).to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    tx.send(Ok(central)).await.ok();
    tx.send(Ok(eocd)).await.ok();
    Ok(())
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct FileQuery {
    pub path: String,
    #[serde(default)]
    pub preview: Option<bool>,
}

#[utoipa::path(
    get,
    path = "/api/runs/{id}/files",
    tag = "files",
    params(FileQuery),
    responses(
        (status = 200, description = "Success", content_type = "application/octet-stream"),
        (status = 404, description = "Error", body = ApiError),
    )
)]
/// GET /api/runs/{id}/files — download / preview / zip a run's products.
pub async fn get_run_file(
    authenticated: Option<Extension<CurrentUser>>,
    Path(id): Path<String>,
    crate::extract::ApiQuery(q): crate::extract::ApiQuery<FileQuery>,
    headers: axum::http::HeaderMap,
) -> Response {
    let user = resolve(authenticated.as_ref());
    // Shared backend gate: 503 DB_ERROR "Database not available".
    let backend = match get_backend() {
        Ok(backend) => backend,
        Err(denied) => return denied.into_response(),
    };
    let run = match super::handlers::load_owned_run(backend.as_ref(), &user, &id).await {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    let workdir = match run.workdir.as_deref() {
        Some(wd) if !wd.is_empty() => PathBuf::from(wd),
        _ => {
            return err(
                StatusCode::NOT_FOUND,
                "NO_WORKDIR",
                "Run has no workdir".into(),
            )
            .into_response();
        }
    };
    // `base` is the CANONICAL workdir the delivery-tree chain gate walks
    // down from (issue #1520 sixth delta).
    let (base, target) = match resolve_rel(&workdir, &q.path) {
        Ok(t) => t,
        Err(e) => return e.into_response(),
    };
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    if is_blocked_name(&name) {
        return err(
            StatusCode::FORBIDDEN,
            "BLOCKED",
            "This file type is never served".into(),
        )
        .into_response();
    }
    if target.is_dir() {
        // collect_zip_entries walks the whole tree and CRC32s every file
        // (up to MAX_ZIP_TOTAL_BYTES) — blocking IO that must not park the
        // async worker (same #268 item 4 discipline as the 500-entry walk).
        let zip_base = base.clone();
        let zip_target = target.clone();
        let zipped =
            tokio::task::spawn_blocking(move || collect_zip_entries(&zip_base, &zip_target)).await;
        let zipped = zipped.unwrap_or_else(|e| Err(format!("zip task failed: {e}")));
        match zipped {
            Ok(entries) => {
                let dir_name = if q.path == "." {
                    workdir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("run")
                        .to_string()
                } else {
                    name
                };
                let mut headers = HeaderMap::new();
                headers.insert("content-type", HeaderValue::from_static("application/zip"));
                headers.insert("content-disposition", zip_content_disposition(&dir_name));
                headers.insert(
                    "cache-control",
                    HeaderValue::from_static("private, max-age=60"),
                );
                return (
                    StatusCode::OK,
                    headers,
                    zip_body_stream(base.clone(), entries),
                )
                    .into_response();
            }
            Err(e) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "ZIP_ERROR",
                    format!("Cannot archive directory: {e}"),
                )
                .into_response();
            }
        }
    }
    let range = headers
        .get("range")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    serve_file(&base, &target, q.preview.unwrap_or(false), range).await
}

/// `content-disposition` for a directory zip download. Directory names are
/// filesystem data and are NOT guaranteed to be printable ASCII: control
/// bytes are legal filename characters on Linux, and `HeaderValue::from_str`
/// rejects them — fall back to a stable name instead of panicking the
/// handler (audit #643; the single-file download path has the same
/// fallback). Non-ASCII but http-legal names (CJK, em-dash — the crate
/// accepts obs-text bytes) would "send" fine yet arrive mojibake'd through
/// every header-decoding browser, so they get the ASCII fallback too.
fn zip_content_disposition(dir_name: &str) -> HeaderValue {
    if dir_name.is_ascii() {
        HeaderValue::from_str(&format!("attachment; filename=\"{dir_name}.zip\""))
            .unwrap_or(HeaderValue::from_static("attachment; filename=\"run.zip\""))
    } else {
        HeaderValue::from_static("attachment; filename=\"run.zip\"")
    }
}

#[utoipa::path(
    post,
    path = "/api/files",
    tag = "files",
    request_body(content = serde_json::Value, content_type = "multipart/form-data"),
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// POST /api/files — multipart upload into the acting user's inputs
/// workspace (`workspace/users/{user}/inputs/...`).
pub async fn upload_files(
    authenticated: Option<Extension<CurrentUser>>,
    multipart: Result<Multipart, axum::extract::multipart::MultipartRejection>,
) -> Response {
    // Audit F8c: a request without a readable multipart boundary used to be
    // rejected by the extractor with axum's plain-text body, bypassing the
    // structured `{code, message, detail, suggestion}` envelope.
    let mut multipart = match multipart {
        Ok(multipart) => multipart,
        Err(rejection) => {
            return err(
                StatusCode::BAD_REQUEST,
                "INVALID_MULTIPART",
                format!("the request is not a readable multipart/form-data body: {rejection}"),
            )
            .into_response();
        }
    };
    let user = resolve(authenticated.as_ref());
    if let Err(denied) = crate::domains::auth::current_user::require_role_outside_personal(
        &user,
        "user",
        "Viewer role is read-only — the user role (or admin) is required to upload files",
    ) {
        return denied.into_response();
    }
    let mut subdir = String::new();
    let mut saved: Vec<serde_json::Value> = Vec::new();

    // Errors are explicit: the old `while let Ok(Some(..))` / `while let
    // Ok(Some(chunk))` shape ended the loop silently on a body-limit or
    // transport error and still answered 200 with a truncated file (audit
    // finding C2). A read error now aborts the request and removes any
    // partial file.
    loop {
        let mut field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(e) => {
                return err(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "UPLOAD_READ_ERROR",
                    format!("Upload aborted while reading the request body: {e}"),
                )
                .into_response();
            }
        };
        let field_name = field.name().unwrap_or("").to_string();
        if field_name == "path" {
            match field.text().await {
                Ok(value) => {
                    subdir = value.trim().trim_matches('/').to_string();
                    if subdir
                        .split('/')
                        .any(|c| c.is_empty() || c == ".." || c.contains('\\'))
                    {
                        return err(
                            StatusCode::BAD_REQUEST,
                            "INVALID_PATH",
                            "path must be a clean relative directory".into(),
                        )
                        .into_response();
                    }
                }
                Err(e) => {
                    return err(
                        StatusCode::BAD_REQUEST,
                        "UPLOAD_READ_ERROR",
                        format!("Failed to read the 'path' field: {e}"),
                    )
                    .into_response();
                }
            }
            continue;
        }
        // File field: basename only, no traversal.
        let Some(raw_name) = field.file_name().map(String::from) else {
            continue;
        };
        let name = FsPath::new(&raw_name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() || name.contains('/') || name.contains('\\') || name == ".." {
            return err(
                StatusCode::BAD_REQUEST,
                "INVALID_NAME",
                format!("Rejected filename '{raw_name}'"),
            )
            .into_response();
        }

        let mut dest = match crate::workspace::inputs_directory(&user.id) {
            Ok(d) => d,
            Err(e) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "INVALID_USER",
                    format!("Invalid user directory: {e}"),
                )
                .into_response();
            }
        };
        if !subdir.is_empty() {
            dest = dest.join(&subdir);
        }
        dest = dest.join(&name);
        if let Some(parent) = dest.parent()
            && tokio::fs::create_dir_all(parent).await.is_err()
        {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "IO_ERROR",
                "Failed to create upload directory".into(),
            )
            .into_response();
        }

        // Chunked write: large fastqs must never be buffered in memory.
        // Stream into a sibling temp file, then rename over `dest` only once
        // the size cap and the full read have both succeeded — a failed
        // re-upload (oversize, aborted stream) must not destroy the
        // previously-good file still living at `dest` (audit ledger RB-08).
        let tmp = staged_upload_path(&dest);
        let mut written: u64 = 0;
        let mut file = match tokio::fs::File::create(&tmp).await {
            Ok(f) => f,
            Err(e) => {
                tracing::error!("Failed to create temp upload file {tmp:?}: {e}");
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "IO_ERROR",
                    "Failed to create file".to_string(),
                )
                .into_response();
            }
        };
        let mut over = false;
        let mut read_error: Option<String> = None;
        loop {
            match field.chunk().await {
                Ok(Some(chunk)) => {
                    written += chunk.len() as u64;
                    if written > MAX_UPLOAD_FILE_BYTES {
                        over = true;
                        break;
                    }
                    if file.write_all(&chunk).await.is_err() {
                        drop(file);
                        let _ = tokio::fs::remove_file(&tmp).await;
                        return err(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "IO_ERROR",
                            "Failed to write upload".into(),
                        )
                        .into_response();
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    read_error = Some(e.to_string());
                    break;
                }
            }
        }
        let _ = file.flush().await;
        drop(file);
        if over {
            let _ = tokio::fs::remove_file(&tmp).await;
            return err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "FILE_TOO_LARGE",
                format!("File exceeds the {MAX_UPLOAD_FILE_BYTES}-byte upload cap"),
            )
            .into_response();
        }
        if let Some(e) = read_error {
            // Never report success for a partial file, and never replace the
            // good file already at `dest` with that partial.
            let _ = tokio::fs::remove_file(&tmp).await;
            return err(
                StatusCode::PAYLOAD_TOO_LARGE,
                "UPLOAD_READ_ERROR",
                format!("Upload aborted after {written} bytes: {e}"),
            )
            .into_response();
        }
        // Validation passed: swap the temp in atomically. On the same
        // filesystem `rename` replaces `dest` in one step, so readers never
        // observe a truncated file.
        if let Err(e) = tokio::fs::rename(&tmp, &dest).await {
            tracing::error!("Failed to move temp upload {tmp:?} onto {dest:?}: {e}");
            let _ = tokio::fs::remove_file(&tmp).await;
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "IO_ERROR",
                "Failed to finalize upload".into(),
            )
            .into_response();
        }
        let rel = if subdir.is_empty() {
            name.clone()
        } else {
            format!("{subdir}/{name}")
        };
        saved.push(serde_json::json!({
            "name": name,
            "path": rel,
            "size_bytes": written,
        }));
    }

    Json(serde_json::json!({"files": saved})).into_response()
}

/// Maximum number of entries `GET /api/files` returns.
pub(crate) const UPLOADED_FILES_CAP: usize = 1000;

/// Collect uploaded files under `root` (recursive), enforcing `limit` across
/// the WHOLE traversal — the cap is checked before every push and aborts the
/// walk, so additional directories can never push the result past it.
/// Entries are sorted by workspace-relative path after truncation.
pub(crate) fn collect_uploaded_files(
    root: &std::path::Path,
    limit: usize,
) -> Vec<serde_json::Value> {
    let mut out: Vec<serde_json::Value> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    'walk: while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in rd.flatten() {
            if out.len() >= limit {
                break 'walk;
            }
            let path = item.path();
            let Ok(meta) = item.metadata() else { continue };
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            // A staged temp is engine scratch, not a user upload.
            if is_staged_upload_tmp(name) {
                continue;
            }
            out.push(serde_json::json!({
                "name": name,
                "path": path.strip_prefix(root).unwrap_or(&path).to_string_lossy(),
                "size_bytes": meta.len(),
            }));
        }
    }
    out.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    out
}

#[utoipa::path(
    get,
    path = "/api/files",
    tag = "files",
    responses(
        (status = 200, description = "Success", body = serde_json::Value),
        (status = 400, description = "Error", body = ApiError),
    )
)]
/// GET /api/files — list the acting user's uploaded inputs (recursive,
/// capped at 1000 entries).
pub async fn list_uploaded_files(authenticated: Option<Extension<CurrentUser>>) -> Response {
    let user = resolve(authenticated.as_ref());
    let Ok(root) = crate::workspace::inputs_directory(&user.id) else {
        return err(
            StatusCode::BAD_REQUEST,
            "INVALID_USER",
            "Invalid user directory".into(),
        )
        .into_response();
    };
    // Clear staged temps orphaned by a previous process before walking the
    // tree, so a crashed upload neither appears in this listing nor (via
    // `stage_user_inputs`) reaches a run directory (issue #1161).
    prune_staged_upload_temps(&root);
    Json(collect_uploaded_files(&root, UPLOADED_FILES_CAP)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cap is global to the traversal: ten directories of 200 files used
    /// to return 1005+ entries because the inner loop's `break` only ended
    /// the current directory.
    #[test]
    fn uploaded_file_listing_caps_across_directories() {
        let dir = tempfile::tempdir().unwrap();
        for sub in 0..10 {
            let d = dir.path().join(format!("dir{sub:02}"));
            std::fs::create_dir_all(&d).unwrap();
            for file in 0..200 {
                std::fs::write(d.join(format!("f{file:03}.txt")), b"x").unwrap();
            }
        }
        let entries = collect_uploaded_files(dir.path(), UPLOADED_FILES_CAP);
        assert_eq!(
            entries.len(),
            UPLOADED_FILES_CAP,
            "the cap must hold across directory boundaries"
        );
    }

    /// Exactly the cap must be returned in full: no off-by-one truncation.
    #[test]
    fn uploaded_file_listing_keeps_exactly_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        for sub in 0..10 {
            let d = dir.path().join(format!("dir{sub:02}"));
            std::fs::create_dir_all(&d).unwrap();
            for file in 0..100 {
                std::fs::write(d.join(format!("f{file:03}.txt")), b"x").unwrap();
            }
        }
        let entries = collect_uploaded_files(dir.path(), UPLOADED_FILES_CAP);
        assert_eq!(
            entries.len(),
            UPLOADED_FILES_CAP,
            "exactly {UPLOADED_FILES_CAP} files must all be listed"
        );
    }

    /// Delivery-time no-follow opens (issue #1520 fifth delta): a file
    /// swapped for a symlink after the containment/collection gate must be
    /// refused at READ/CRC/ZIP time, never served.
    #[cfg(unix)]
    #[tokio::test]
    async fn delivery_opens_refuse_a_swapped_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let marker = "VICTIM-FILE-SECRET";
        let victim = dir.path().join("victim.bin");
        std::fs::write(&victim, marker).unwrap();

        // A "collected" entry whose path has since been swapped for a
        // symlink to the victim.
        let swapped = dir.path().join("out.txt");
        std::os::unix::fs::symlink(&victim, &swapped).unwrap();

        let wd = tempfile::tempdir().unwrap();
        // The swapped path is OUTSIDE the workdir: the chain gate refuses
        // it before the open; the no-follow open would refuse the terminal.
        assert!(read_capped(wd.path(), &swapped, 1024).await.is_err());
        assert!(crc32(wd.path(), &swapped, victim.metadata().unwrap().len()).is_none());
        // A symlink INSIDE the workdir: the chain gate refuses the leaf.
        let inside = wd.path().join("planted.bin");
        std::os::unix::fs::symlink(&victim, &inside).unwrap();
        assert!(read_capped(wd.path(), &inside, 1024).await.is_err());
        assert!(crc32(wd.path(), &inside, victim.metadata().unwrap().len()).is_none());

        // A symlink inside a directory walk is skipped at collection, but
        // even a forged entry must not stream its target.
        let entries = vec![ZipEntry {
            rel: "out.txt".to_string(),
            size: 0,
            crc: 0,
            data: swapped.clone(),
        }];
        let (tx, mut rx) = tokio::sync::mpsc::channel::<std::io::Result<Vec<u8>>>(8);
        zip_into_channel(wd.path(), entries, &tx)
            .await
            .expect("zip completes");
        drop(tx);
        let mut body = Vec::new();
        while let Some(chunk) = rx.recv().await {
            body.extend_from_slice(&chunk.expect("chunk ok"));
        }
        assert!(
            !body.windows(marker.len()).any(|w| w == marker.as_bytes()),
            "the zip must never contain the swapped target's bytes"
        );
        // The skipped entry is absent from the archive's central directory.
        assert!(
            !body.windows("out.txt".len()).any(|w| w == b"out.txt"),
            "a skipped entry must not appear in the archive at all"
        );
    }

    /// The delivery-tree chain gate refuses an intermediate directory
    /// symlink, and the zip walker skips entries under it (issue #1520
    /// sixth delta).
    #[cfg(unix)]
    #[test]
    fn delivery_chain_refuses_intermediate_directory_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let wd = dir.path().join("wd");
        std::fs::create_dir(&wd).unwrap();
        std::fs::create_dir(wd.join("aaa")).unwrap();
        std::fs::write(wd.join("aaa/keep.txt"), b"ok").unwrap();

        let victim = dir.path().join("victim");
        std::fs::create_dir(&victim).unwrap();
        std::fs::write(victim.join("secret.txt"), b"VICTIM-DIR-SECRET").unwrap();

        // Real chain: both files load.
        assert!(chain_is_real(&wd, &wd.join("aaa/keep.txt"), Leaf::File));
        assert!(chain_is_real(&wd, &wd.join("aaa"), Leaf::Dir));

        // Swap the real directory for an intermediate symlink.
        std::fs::rename(wd.join("aaa"), wd.join("aaa.real")).unwrap();
        std::os::unix::fs::symlink(&victim, wd.join("aaa")).unwrap();
        assert!(!chain_is_real(&wd, &wd.join("aaa/secret.txt"), Leaf::File));
        assert!(!chain_is_real(&wd, &wd.join("aaa"), Leaf::Dir));
        assert!(crc32(&wd, &wd.join("aaa/secret.txt"), 16).is_none());

        // The walker must not surface the victim's file name.
        let entries = collect_zip_entries(&wd, &wd).expect("walk completes");
        assert!(
            entries.iter().all(|e| !e.rel.contains("secret.txt")),
            "the walk must not enter the swapped directory: {:?}",
            entries.iter().map(|e| &e.rel).collect::<Vec<_>>()
        );

        std::fs::remove_file(wd.join("aaa")).unwrap();
        std::fs::rename(wd.join("aaa.real"), wd.join("aaa")).unwrap();
    }

    /// Issue #1161: the staged-upload temp shape (engine marker segment
    /// `.oxoupload-<seq>-<pid>.tmp`) is recognised; real uploads — including
    /// versioned names that a bare numeric stamp used to swallow
    /// (`align.1.1.tmp`) — are not.
    #[test]
    fn staged_upload_tmp_shape_is_narrow() {
        assert!(is_staged_upload_tmp("sample.bam.oxoupload-3-4242.tmp"));
        assert!(is_staged_upload_tmp("meta.tsv.oxoupload-0-1.tmp"));
        assert!(
            !is_staged_upload_tmp("notes.tmp"),
            "real upload, not scratch"
        );
        assert!(!is_staged_upload_tmp("sample.bam.tmp"), "no marker stamp");
        assert!(
            !is_staged_upload_tmp("sample.bam.3.4242.tmp"),
            "bare numeric stamp is NOT the engine marker — a real versioned \
             file like align.1.1.tmp must stay visible"
        );
        assert!(
            !is_staged_upload_tmp("sample.bam.oxoupload-x-4242.tmp"),
            "seq not numeric"
        );
        assert!(
            !is_staged_upload_tmp("sample.bam.oxoupload-3.tmp"),
            "pid missing"
        );
        assert!(
            !is_staged_upload_tmp("sample.bam.oxoupload-.tmp"),
            "empty seq/pid"
        );
        assert!(
            !is_staged_upload_tmp("oxoupload-3-4242.tmp"),
            "no base name before the marker"
        );
        assert!(!is_staged_upload_tmp("sample.bam"));
    }

    /// Issue #1161: temps stamped with a dead process are swept; the current
    /// process's own in-flight temps are left alone.
    #[test]
    fn prune_staged_upload_temps_spares_live_process_files() {
        let dir = tempfile::tempdir().unwrap();
        let orphan = dir.path().join("sample.bam.oxoupload-1-999999.tmp");
        std::fs::write(&orphan, "partial").unwrap();
        let live = dir
            .path()
            .join(format!("sample.bam.oxoupload-2-{}.tmp", std::process::id()));
        std::fs::write(&live, "streaming").unwrap();
        let real = dir.path().join("sample.bam");
        std::fs::write(&real, "data").unwrap();

        let removed = prune_staged_upload_temps(dir.path());

        assert_eq!(removed, 1, "only the orphaned temp is removed");
        assert!(!orphan.exists());
        assert!(live.exists(), "this process's own temp must survive");
        assert!(real.exists(), "a real upload is never touched");
    }

    /// Independent-review finding: the sweep must recurse — uploads accept a
    /// `path` subdir, so orphan temps can sit below the inputs root.
    #[test]
    fn prune_staged_upload_temps_walks_subdirectories() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("reads");
        std::fs::create_dir_all(&sub).unwrap();
        let nested_orphan = sub.join("a.fq.oxoupload-7-999999.tmp");
        std::fs::write(&nested_orphan, "partial").unwrap();
        let nested_real = sub.join("a.fq");
        std::fs::write(&nested_real, "data").unwrap();

        let removed = prune_staged_upload_temps(dir.path());

        assert_eq!(removed, 1, "the nested orphan is swept");
        assert!(!nested_orphan.exists());
        assert!(nested_real.exists(), "real nested upload survives");
    }

    /// The generated temp name must itself satisfy the predicate and must
    /// round-trip through rename-to-dest unchanged in spirit (same dir).
    #[test]
    fn staged_upload_path_produces_recognizable_temps() {
        let dest = std::path::Path::new("/ws/inputs/reads.fq");
        let tmp = staged_upload_path(dest);
        let name = tmp.file_name().unwrap().to_str().unwrap();
        assert!(
            is_staged_upload_tmp(name),
            "generated temp {name} must match the predicate"
        );
        assert!(name.starts_with("reads.fq.oxoupload-"), "sibling of dest");
    }

    /// A directory whose name is not visible ASCII (CJK, em-dash, ...) must
    /// produce a fallback header, not a panicked handler (audit #643).
    #[test]
    fn zip_disposition_falls_back_for_non_ascii_names() {
        assert_eq!(
            zip_content_disposition("结果").as_bytes(),
            &b"attachment; filename=\"run.zip\""[..]
        );
        assert_eq!(
            zip_content_disposition("2026\u{2014}09\u{2014}28").as_bytes(),
            &b"attachment; filename=\"run.zip\""[..]
        );
        assert!(
            zip_content_disposition("sample-1")
                .to_str()
                .unwrap()
                .contains("sample-1.zip"),
            "ASCII names keep the real directory name"
        );
    }

    /// A preview of a file far larger than the cap must return only the
    /// capped prefix (the read itself is streamed — reading the whole file
    /// into memory is what OOMed the server on multi-GB workdir files).
    #[tokio::test]
    async fn preview_caps_oversized_text_files() {
        // Arrange — 4 MiB, 40x the 100 KiB preview cap.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.vcf");
        std::fs::write(&path, "A".repeat(4 * 1024 * 1024)).unwrap();

        // Act
        let response = serve_file(dir.path(), FsPath::new(&path), true, None).await;

        // Assert
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["truncated"], true);
        assert_eq!(json["size_bytes"], 4 * 1024 * 1024);
        assert_eq!(
            json["content"].as_str().unwrap().len(),
            PREVIEW_MAX_BYTES,
            "preview content must stop at the cap"
        );
    }

    /// Oversized images are refused before any read; small ones still inline.
    #[tokio::test]
    async fn preview_refuses_oversized_images_but_serves_small_ones() {
        let dir = tempfile::tempdir().unwrap();

        let big = dir.path().join("huge.png");
        std::fs::write(&big, vec![0u8; 2 * 1024 * 1024]).unwrap();
        let response = serve_file(dir.path(), FsPath::new(&big), true, None).await;
        assert_eq!(
            response.status(),
            StatusCode::PAYLOAD_TOO_LARGE,
            "an oversized image must be refused, not buffered"
        );

        let small = dir.path().join("small.png");
        std::fs::write(&small, b"\x89PNG\r\n\x1a\n").unwrap();
        let response = serve_file(dir.path(), FsPath::new(&small), true, None).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers().get("content-type").unwrap(), "image/png");
    }

    #[cfg(unix)]
    #[test]
    fn zip_collection_skips_symlinks_to_outside_the_workdir() {
        // Arrange — a run workdir containing a regular file and a symlink
        // pointing outside the tree.
        let workdir = tempfile::tempdir().unwrap();
        std::fs::write(workdir.path().join("results.tsv"), "a\tb\n").unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret\n").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            workdir.path().join("leak.txt"),
        )
        .unwrap();
        std::os::unix::fs::symlink(outside.path(), workdir.path().join("leak-dir")).unwrap();

        // Act
        let entries = collect_zip_entries(workdir.path(), workdir.path()).unwrap();

        // Assert — only the real file is archived; the symlink (to a file)
        // and the symlink (to a directory) are both skipped.
        let rels: Vec<String> = entries.into_iter().map(|e| e.rel).collect();
        assert_eq!(rels, vec!["results.tsv".to_string()]);
    }

    /// Issue #1621: a relative in-tree symlink is accepted by remote archive
    /// extraction, but Web delivery never follows symlinks — the zip walker
    /// skips it too.
    #[cfg(unix)]
    #[test]
    fn zip_collection_skips_relative_in_tree_symlinks() {
        let workdir = tempfile::tempdir().unwrap();
        std::fs::write(workdir.path().join("results.tsv"), "a\tb\n").unwrap();
        std::os::unix::fs::symlink("results.tsv", workdir.path().join("alias.tsv")).unwrap();

        let entries = collect_zip_entries(workdir.path(), workdir.path()).unwrap();
        let rels: Vec<String> = entries.into_iter().map(|e| e.rel).collect();
        assert_eq!(rels, vec!["results.tsv".to_string()]);
    }

    /// Issue #1621: the HTTP delivery path refuses a requested path that is
    /// or passes through a symlink — terminal or intermediate, in-tree or
    /// escaping — with the policy and remediation named. Regular files are
    /// still served.
    #[cfg(unix)]
    #[test]
    fn resolve_rel_refuses_symlink_paths_with_policy_message() {
        let workdir = tempfile::tempdir().unwrap();
        std::fs::write(workdir.path().join("real.txt"), b"ok").unwrap();
        std::os::unix::fs::symlink("real.txt", workdir.path().join("link.txt")).unwrap();
        std::fs::create_dir(workdir.path().join("real-dir")).unwrap();
        std::fs::write(workdir.path().join("real-dir/keep.txt"), b"ok").unwrap();
        std::os::unix::fs::symlink("real-dir", workdir.path().join("link-dir")).unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), b"secret").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            workdir.path().join("abs.txt"),
        )
        .unwrap();

        // The in-tree terminal symlink would have canonicalized inside the
        // workdir; policy is still "never follow".
        for rel in ["link.txt", "link-dir", "link-dir/keep.txt", "abs.txt"] {
            let Err((status, Json(error))) = resolve_rel(workdir.path(), rel) else {
                panic!("symlink path {rel} must be refused but resolved");
            };
            assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{rel}");
            assert_eq!(error.code, "NOT_REGULAR_FILE", "{rel}");
            assert!(
                error.message.contains("symlink")
                    && error.message.contains("never follows symlinks"),
                "{rel}: {}",
                error.message
            );
            assert!(
                error.suggestion.as_deref().is_some_and(
                    |s| s.contains("regular file") && s.contains("Symlink outputs policy")
                ),
                "{rel}: missing remediation suggestion: code={} message={} suggestion={:?}",
                error.code,
                error.message,
                error.suggestion
            );
        }

        let (_, target) =
            resolve_rel(workdir.path(), "real.txt").unwrap_or_else(|(status, Json(err))| {
                panic!(
                    "regular file refused ({status}): {} {}",
                    err.code, err.message
                )
            });
        assert!(target.ends_with("real.txt"));
    }

    /// Issue #1621: `serve_file` itself refuses a terminal symlink with the
    /// same structured policy message (defense-in-depth beyond the route).
    #[cfg(unix)]
    #[tokio::test]
    async fn serve_file_refuses_terminal_symlink_with_policy_message() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("target.txt"), b"payload").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink("target.txt", &link).unwrap();

        let response = serve_file(dir.path(), &link, false, None).await;
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["code"], "NOT_REGULAR_FILE");
        assert!(
            json["message"]
                .as_str()
                .is_some_and(|m| m.contains("never follows symlinks")),
            "policy must be named: {json}"
        );
        assert!(
            json["suggestion"]
                .as_str()
                .is_some_and(|s| s.contains("regular file")),
            "remediation must be present: {json}"
        );
    }
}
