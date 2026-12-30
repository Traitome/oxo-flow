use crate::error::{OxoFlowError, Result};
use crate::executor::JobRecord;
use crate::executor::rule_logs::TailCapture;
use crate::resource_ledger::{ResourceSource, ResourceUsage};
use crate::rule::{FilePatterns, Rule};
use chrono::{DateTime, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// `skipped_attempts` marker written by
/// [`CheckpointState::begin_execution_pass`] for work preserved from an
/// earlier invocation. A terminal record (success, failure, or a current
/// skip) replaces or clears it, which is how interrupt teardown tells settled
/// work from an in-flight rule (issue #1655).
pub const PRESERVED_ATTEMPT_REASON: &str =
    "preserved from an earlier invocation — not executed in this run";

/// `BenchmarkRecord::recorded_as` marker for the synthetic 0.0 s placeholder
/// written when a rule's outputs were verdicted up-to-date on resume (issue
/// #324 F-1). It is the ONLY `recorded_as` value that means "no
/// measurement": a real adopted cluster measurement carries
/// `"adopted from <backend> job <id>"` alongside its measured wall time.
pub const OUTPUTS_UP_TO_DATE_MARKER: &str = "outputs up-to-date";

/// Workdir-relative directory holding the engine-managed chunk intermediates
/// of transform rules (see `Rule::cleanup_chunks`). Input tracking skips
/// patterns under it, and the producers (`config::expand`) and orphan cleanup
/// (`commands::clean`) write to it, so the prefix is defined once.
pub const ENGINE_CHUNKS_PREFIX: &str = ".oxo-flow/chunks";

/// `checkpoint.json` → `checkpoint.json.<seq>.<pid>.tmp`: a sibling staged
/// name no other concurrent save can collide with. Delegates to the shared
/// staged-write discipline ([`crate::atomic_file::staged_tmp_path`]) so the
/// naming scheme lives in exactly one place.
fn unique_staged_path(path: &Path) -> PathBuf {
    crate::atomic_file::staged_tmp_path(path)
}

/// Shared save body for [`CheckpointState::save_to_file`] and
/// [`save_to_file_async`](CheckpointState::save_to_file_async): create the
/// parent dir, write + fsync the staged file, rename it over the target,
/// fsync the parent dir. The staged path is caller-chosen and unique per
/// call, so concurrent saves never rename or delete each other's file. The
/// write/fsync/rename/fsync body is the shared
/// [`crate::atomic_file::publish_staged_bytes`] discipline; this wrapper
/// adds the checkpoint-specific parent-dir creation and error mapping.
fn write_checkpoint_staged(bytes: &[u8], path: &Path, tmp_path: &Path) -> Result<()> {
    let parent = crate::parent_dir(path);
    if parent != std::path::Path::new(".") {
        std::fs::create_dir_all(parent).map_err(|e| OxoFlowError::Config {
            message: format!("failed to create checkpoint directory: {e}"),
        })?;
    }
    crate::atomic_file::publish_staged_bytes(bytes, path, tmp_path).map_err(|e| {
        OxoFlowError::Config {
            message: format!("failed to save checkpoint to {}: {e}", path.display()),
        }
    })
}

/// Ordered single-flight durability channel for one checkpoint identity
/// (issue #1520 OPT-03, stage 1). Every save of a run's checkpoint stages a
/// compact snapshot under the checkpoint mutex and then writes/fsyncs it
/// OUTSIDE that mutex through this channel, so rule bookkeeping never
/// serializes behind another save's disk I/O.
///
/// Byte ordering: [`SaveTicket::commit`] takes the channel's write lock,
/// skips the write when a snapshot with a HIGHER sequence is already durable
/// (same shared state, snapshotted later — its bytes are a superset), and
/// otherwise stages + fsyncs + renames. Sequences are issued under the
/// checkpoint mutex in snapshot order, so the durable file only moves
/// forward: an older snapshot either writes first (a newer one follows) or
/// is skipped. The synchronous [`CheckpointState::save_to_file`] shares the
/// sequence/durable bookkeeping without taking the write lock; the skip rule
/// keeps a late staged commit from regressing its newer content.
///
/// `dirty` counts mutations recorded without a save (OPT-03 stage 2's
/// debounced terminal records); `stage_save` consumes it and a failed or
/// dropped commit restores it, so the run loop's flush triggers stay honest.
#[derive(Default, Debug)]
pub struct SaveChannel {
    /// Serializes staged writes so at most one commit is in flight per
    /// checkpoint identity.
    write_lock: tokio::sync::Mutex<()>,
    /// Issued under the checkpoint mutex in snapshot order.
    issue_seq: std::sync::atomic::AtomicU64,
    /// Highest sequence known durable on disk.
    durable_seq: std::sync::atomic::AtomicU64,
    /// Mutations since the last snapshot.
    dirty: std::sync::atomic::AtomicUsize,
}

/// One staged save: compact bytes + sequence + channel, produced by
/// [`CheckpointState::stage_save`] under the checkpoint mutex and committed
/// outside it. `Ok` from [`Self::commit`] means the ticket's mutations are
/// durable — either its own bytes were written, or a strictly newer durable
/// snapshot (which contains them) already landed.
#[must_use = "a staged save that is never committed leaves the checkpoint dirty"]
pub struct SaveTicket {
    channel: std::sync::Arc<SaveChannel>,
    path: PathBuf,
    bytes: Vec<u8>,
    seq: u64,
    dirty_taken: usize,
    committed: bool,
}

impl SaveTicket {
    /// Serialized size of this snapshot (compact bytes), for callers that
    /// narrate write volume.
    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    /// Sequence of this snapshot (mutation order across the run).
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// Write the staged bytes: single-flight through the channel, skipped
    /// when a newer snapshot is already durable, fsynced + renamed otherwise.
    /// On failure the dirty counter is restored (the mutations are NOT
    /// durable) and the error propagates to the caller — the dispatch-batch
    /// running-mark save treats that as fail-closed (issue #685/#1083).
    pub async fn commit(mut self) -> Result<()> {
        let mut _writer = self.channel.write_lock.lock().await;
        if self
            .channel
            .durable_seq
            .load(std::sync::atomic::Ordering::Relaxed)
            >= self.seq
        {
            // A strictly newer snapshot of the same shared state is already
            // durable; it contains every mutation this ticket staged.
            self.committed = true;
            return Ok(());
        }
        let bytes = std::mem::take(&mut self.bytes);
        let path = self.path.clone();
        let tmp_path = unique_staged_path(&path);
        let written =
            tokio::task::spawn_blocking(move || write_checkpoint_staged(&bytes, &path, &tmp_path))
                .await
                .map_err(|e| OxoFlowError::Config {
                    message: format!("checkpoint save task failed: {e}"),
                })?;
        match written {
            Ok(()) => {
                self.channel
                    .durable_seq
                    .fetch_max(self.seq, std::sync::atomic::Ordering::Relaxed);
                self.committed = true;
                Ok(())
            }
            Err(e) => {
                self.channel
                    .dirty
                    .fetch_add(self.dirty_taken, std::sync::atomic::Ordering::Relaxed);
                self.dirty_taken = 0;
                Err(e)
            }
        }
    }
}

impl Drop for SaveTicket {
    fn drop(&mut self) {
        if !self.committed && self.dirty_taken > 0 {
            // The save never happened; the mutations it covered are still
            // owed to the next flush.
            self.channel
                .dirty
                .fetch_add(self.dirty_taken, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// One file in an input manifest: part of the file set a rule's inputs
/// resolved to when the rule completed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputManifestEntry {
    /// Path relative to the working directory.
    pub path: String,
    /// File size in bytes at snapshot time.
    pub size: u64,
    /// Last-modified time (nanoseconds since the Unix epoch) at snapshot time.
    pub mtime_nanos: i128,
    /// `sha256:<hex>` content hash for files up to
    /// [`MANIFEST_HASH_MAX_BYTES`]. `None` for larger files (size+mtime
    /// policy) and for legacy checkpoints written before hashing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    /// Remote-object identity for `s3://` / `gs://` / `az://` inputs
    /// (issue #78 P2). `None` for local files and legacy checkpoints —
    /// those keep the size+mtime+sha256 policy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteManifestEntry>,
    /// Whether the path resolved through a symlink at snapshot time
    /// (issue #926 P0). `false` for direct files, remote objects, and
    /// legacy checkpoints — display-only, never compared by
    /// `entry_matches`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_symlink: bool,
    /// Resolved symlink target (lexical `read_link` result, absolute when
    /// the link was absolute) for symlinked inputs (issue #926 P0).
    /// `None` for direct files, remote objects, and legacy checkpoints —
    /// display-only, never compared by `entry_matches`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_target: Option<String>,
}

/// Content identity of a remote input object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteManifestEntry {
    /// URI scheme: `"s3"`, `"gs"`, or `"az"`.
    pub scheme: String,
    /// The full URI as declared in the workflow.
    pub key: String,
    /// Object size in bytes at snapshot time.
    pub size: u64,
    /// Content identity as reported by the store: S3 ETag (raw hex,
    /// possibly a composite multipart hash), GCS `md5Hash` (base64), or
    /// Azure `Content-MD5` (base64). `None` when the store cannot provide
    /// one — matching then degrades to size-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
}

/// Files up to this size are content-hashed in input manifests. Hashing
/// multi-gigabyte intermediates (BAM, CRAM) on every run would cost more
/// than the invalidation precision buys — those keep the size+mtime policy.
pub const MANIFEST_HASH_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Override for the output-manifest content-hash cap (issue #1426). Read on
/// every completion (see [`output_manifest_hash_max_bytes`]) so one run can
/// raise/lower the cap without a rebuild.
pub const MANIFEST_HASH_MAX_BYTES_ENV: &str = "OXO_FLOW_MANIFEST_HASH_MAX_BYTES";

/// Resolve the output-manifest content-hash cap from
/// [`MANIFEST_HASH_MAX_BYTES_ENV`] (issue #1426).
///
/// A missing variable yields the [`MANIFEST_HASH_MAX_BYTES`] default; an
/// unparsable or zero value falls back to the default with a warning — a
/// typo must never silently disable content hashing, because an unhashed
/// entry is treated as unverified by strict resume.
pub fn output_manifest_hash_max_bytes() -> u64 {
    static RESOLVED: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *RESOLVED.get_or_init(|| {
        match std::env::var(MANIFEST_HASH_MAX_BYTES_ENV) {
            Ok(raw) => match raw.trim().parse::<u64>() {
                Ok(0) | Err(_) => {
                    // Resolved once per process: an invalid value warns once,
                    // not once per completed rule.
                    tracing::warn!(
                        value = %raw,
                        "invalid {MANIFEST_HASH_MAX_BYTES_ENV}, using the default output-manifest hash cap"
                    );
                    MANIFEST_HASH_MAX_BYTES
                }
                Ok(bytes) => bytes,
            },
            Err(_) => MANIFEST_HASH_MAX_BYTES,
        }
    })
}

/// Upper bound on the on-disk size of a checkpoint file the loader will read
/// (issue #1520 OPT-05). A checkpoint is a machine-written JSON snapshot; a
/// multi-hundred-megabyte file at that path is far more likely to be a wrong
/// path or a corrupt/hostile artifact than a real checkpoint, and slurping it
/// into memory only to fail to parse it is pure waste.
///
/// Tightened from the initial generous 256 MiB once OPT-02 landed (issue
/// #1520): the inline tails — the only thing that ever legitimately grew a
/// checkpoint to hundreds of megabytes — moved into per-run sidecars, and
/// the measured noisy 1000-rule chain collapses to a few megabytes
/// (`benches/execution/results/`: ~1.2 MB quiet / ≤ ~6 MB noisy at N=1000).
/// 64 MiB is ~10× that measured ceiling and still covers quiet
/// ~100k-rule-class snapshots; a legitimate run beyond it raises
/// [`CHECKPOINT_MAX_BYTES_ENV`] explicitly. Note a LEGACY pre-OPT-02
/// checkpoint with inline tails can still exceed this cap — reading one
/// needs the override (the error names it).
pub const DEFAULT_CHECKPOINT_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Override for the checkpoint read-side size cap (issue #1520 OPT-05). An
/// invalid or zero value falls back to [`DEFAULT_CHECKPOINT_MAX_BYTES`] with a
/// warning — a typo must never silently disable the gate.
pub const CHECKPOINT_MAX_BYTES_ENV: &str = "OXO_FLOW_CHECKPOINT_MAX_BYTES";

/// Resolve the checkpoint read-side size cap from
/// [`CHECKPOINT_MAX_BYTES_ENV`] (issue #1520 OPT-05). See
/// [`parse_checkpoint_max_bytes`] for the value semantics. Resolved once per
/// process via `OnceLock` — same as [`output_manifest_hash_max_bytes`] — so
/// an invalid value warns once, not once per polled read.
pub fn checkpoint_max_bytes_from_env() -> u64 {
    static RESOLVED: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *RESOLVED.get_or_init(|| {
        parse_checkpoint_max_bytes(std::env::var(CHECKPOINT_MAX_BYTES_ENV).ok().as_deref())
    })
}

/// Parse the [`CHECKPOINT_MAX_BYTES_ENV`] value. `None` (unset) yields
/// [`DEFAULT_CHECKPOINT_MAX_BYTES`]; an unparsable or zero value falls back to
/// the default with a warning. Extracted as a pure function so the fallback
/// matrix is testable without mutating the process environment (the crate is
/// edition 2024, where `std::env::set_var` is unsafe and forbidden).
pub fn parse_checkpoint_max_bytes(raw: Option<&str>) -> u64 {
    match raw {
        Some(raw) => match raw.trim().parse::<u64>() {
            Ok(0) | Err(_) => {
                tracing::warn!(
                    value = %raw,
                    "invalid {CHECKPOINT_MAX_BYTES_ENV}, using the default checkpoint read cap"
                );
                DEFAULT_CHECKPOINT_MAX_BYTES
            }
            Ok(bytes) => bytes,
        },
        None => DEFAULT_CHECKPOINT_MAX_BYTES,
    }
}

/// Sorted, deduplicated snapshot of a rule's resolved input files.
pub type InputManifest = Vec<InputManifestEntry>;

/// One declared output of a rule, recorded when the rule completed
/// successfully (issue #1426).
///
/// The manifest is written on EVERY successful rule, independent of
/// `--provenance`, so `resume` can verify that a completed rule's artifacts
/// still match what the rule produced before trusting a size+mtime
/// freshness verdict. `sha256` is present only for regular files at or
/// under [`output_manifest_hash_max_bytes`]; a `None` entry (large file,
/// directory, or a disk that failed mid-hash) is UNVERIFIED — strict resume
/// re-runs the rule unless `--trust-mtime` explicitly accepts mtime
/// evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputManifestEntry {
    /// Path relative to the working directory, after config/wildcard
    /// expansion (the same expanded key `checksums` records).
    pub path: String,
    /// File size in bytes at completion time.
    pub size: u64,
    /// `sha256:<hex>` content hash for regular files up to the configured
    /// cap. `None` for larger/special files — see the type-level docs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// The declared-output snapshot recorded for one rule instance.
pub type OutputManifest = Vec<OutputManifestEntry>;

/// Why strict output verification refused to reuse a completed rule
/// (issue #1426). The first mismatch in declaration order is reported; the
/// caller names the rule and re-executes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestFailure {
    /// The checkpoint has no output manifest for this rule — a legacy
    /// checkpoint, or a completion recorded before manifests existed.
    MissingManifest,
    /// A declared output has no entry in the recorded manifest (the output
    /// was declared after the record was written, or the rule declares a
    /// path the collector could not record).
    MissingEntry { path: String },
    /// The recorded output file is gone.
    MissingFile { path: String },
    /// The file's size no longer matches the manifest.
    SizeMismatch {
        path: String,
        recorded: u64,
        actual: u64,
    },
    /// The recomputed content hash differs from the manifest's.
    HashMismatch { path: String },
    /// The entry has no recorded hash (large or non-regular output), so its
    /// content cannot be verified.
    Unverified { path: String },
    /// Internal failure while hashing — never treated as verification.
    VerificationUnavailable,
}

impl ManifestFailure {
    /// The output path this failure concerns, when it names one.
    pub fn path(&self) -> Option<&str> {
        match self {
            Self::MissingManifest | Self::VerificationUnavailable => None,
            Self::MissingEntry { path }
            | Self::MissingFile { path }
            | Self::SizeMismatch { path, .. }
            | Self::HashMismatch { path }
            | Self::Unverified { path } => Some(path),
        }
    }

    /// Human-readable reason for the warning emitted when verification
    /// forces a re-run.
    pub fn describe(&self) -> String {
        match self {
            Self::MissingManifest => {
                "no output manifest is recorded for this rule (legacy checkpoint)".to_string()
            }
            Self::MissingEntry { path } => {
                format!("declared output '{path}' has no manifest entry")
            }
            Self::MissingFile { path } => format!("recorded output '{path}' is missing"),
            Self::SizeMismatch {
                path,
                recorded,
                actual,
            } => format!("output '{path}' is {actual} bytes but the manifest recorded {recorded}"),
            Self::HashMismatch { path } => {
                format!("output '{path}' content hash does not match the manifest")
            }
            Self::Unverified { path } => format!(
                "output '{path}' has no recorded content hash (large or non-regular file) — unverified"
            ),
            Self::VerificationUnavailable => {
                "the output-manifest verification task failed".to_string()
            }
        }
    }
}

/// Whether a recorded manifest still matches the current file set —
/// the hash-aware version of plain equality (see [`InputManifestEntry`]).
///
/// Entries WITH a recorded hash compare content (mtime is irrelevant —
/// touching a file no longer invalidates); legacy entries without one keep
/// the size+mtime policy instead of invalidating everything once.
pub fn manifests_match(recorded: &[InputManifestEntry], current: &[InputManifestEntry]) -> bool {
    if recorded.len() != current.len() {
        return false;
    }
    recorded
        .iter()
        .zip(current)
        .all(|(r, c)| entry_matches(r, c))
}

/// Whether two input manifests are PROVEN to describe the same file set with
/// the same content: same paths, and a matching content hash on every entry.
///
/// Stricter than [`manifests_match`], which accepts size+mtime (or a remote
/// size) when no hash exists. Here an entry without a hash (over the size
/// cap, a symlinked directory, a remote object, a legacy checkpoint) or an
/// empty manifest proves nothing.
pub fn manifests_proven_identical(
    recorded: &[InputManifestEntry],
    current: &[InputManifestEntry],
) -> bool {
    !recorded.is_empty()
        && recorded.len() == current.len()
        && recorded.iter().zip(current).all(|(r, c)| {
            r.path == c.path && r.size == c.size && r.hash.is_some() && r.hash == c.hash
        })
}

/// Whether one manifest entry still describes the current file state.
fn entry_matches(recorded: &InputManifestEntry, current: &InputManifestEntry) -> bool {
    match (&recorded.remote, &current.remote) {
        // Local entries: the existing size+mtime(+sha256) policy.
        (None, None) => {
            recorded.path == current.path
                && recorded.size == current.size
                && match &recorded.hash {
                    Some(rec_hash) => current.hash.as_deref() == Some(rec_hash.as_str()),
                    None => recorded.mtime_nanos == current.mtime_nanos,
                }
        }
        // Remote entries (issue #78 P2): scheme+key+size+etag. When neither
        // side has an etag, size is the only identity left (documented
        // conservative-for-availability fallback).
        (Some(rr), Some(rc)) => {
            rr.scheme == rc.scheme
                && rr.key == rc.key
                && rr.size == rc.size
                && match (&rr.etag, &rc.etag) {
                    (Some(a), Some(b)) => a == b,
                    _ => true,
                }
        }
        _ => false,
    }
}

/// One observed change between a recorded manifest entry and the current
/// file set — the diff unit behind [`manifest_changes`] (issue #926 P0).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestChange {
    /// Path relative to the working directory.
    pub path: String,
    /// What kind of change this is.
    pub kind: ManifestChangeKind,
}

/// The kind of input-manifest change (issue #926 P0). A size collapse to
/// zero inside `Changed` gets the loud `(TRUNCATED)` label in
/// [`ManifestChange::describe`] — qualitatively different from a content
/// update (the vendor-data incident #926 was four ~60 GB FASTQs truncated
/// to 0 B by a write through a symlink).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestChangeKind {
    /// Same path, file state no longer matches the recorded snapshot.
    Changed {
        /// Recorded size in bytes.
        old_size: u64,
        /// Current size in bytes.
        new_size: u64,
        /// Recorded mtime (nanoseconds; 0 = unknown sentinel).
        old_mtime_nanos: i128,
        /// Current mtime (nanoseconds; 0 = unknown sentinel).
        new_mtime_nanos: i128,
        /// Recorded content hash (`sha256:…`), when one was captured.
        old_hash: Option<String>,
        /// Current content hash (`sha256:…`), when one was captured.
        new_hash: Option<String>,
        /// The recorded path resolved through a symlink.
        was_symlink: bool,
        /// The current file resolves through a symlink.
        is_symlink: bool,
    },
    /// The recorded path no longer exists.
    Removed,
    /// A new path appeared that was not in the recorded snapshot.
    Added,
}

impl ManifestChange {
    /// One-line human description: `raw/X.fastq.gz: 21.2 GiB
    /// @2026-07-14T…Z → 0 B @2026-10-24T…Z (TRUNCATED) [symlink]` (issue
    /// #926 P0).
    ///
    /// Sizes are rendered in binary units via the same formatter the
    /// provenance report uses (which carries its own unit, including
    /// "0 B" for zero); mtime 0 (the unknown sentinel) renders as `-`.
    /// A same-size/same-mtime change (hash-only drift) appends the
    /// truncated content hashes.
    #[must_use]
    pub fn describe(&self) -> String {
        match &self.kind {
            ManifestChangeKind::Removed => format!("{} (removed)", self.path),
            ManifestChangeKind::Added => format!("{} (added)", self.path),
            ManifestChangeKind::Changed {
                old_size,
                new_size,
                old_mtime_nanos,
                new_mtime_nanos,
                old_hash,
                new_hash,
                was_symlink,
                is_symlink,
            } => {
                let mut s = format!(
                    "{}: {} @{} → {} @{}",
                    self.path,
                    crate::report::human_size(*old_size),
                    crate::report::format_mtime_nanos(*old_mtime_nanos),
                    crate::report::human_size(*new_size),
                    crate::report::format_mtime_nanos(*new_mtime_nanos),
                );
                // Same size and mtime but flagged changed means the content
                // hash moved (hash-aware matching) — show it, truncated.
                // Byte-slice truncation on the known `sha256:<hex>` prefix
                // (ASCII); a defensive fallback keeps non-ASCII future
                // formats from panicking on a char boundary.
                let short = |h: &Option<String>| match h {
                    Some(h) if h.len() > 18 => {
                        format!("{}…", h.get(..18).unwrap_or(h))
                    }
                    Some(h) => h.clone(),
                    None => "none".to_string(),
                };
                if old_hash != new_hash && (old_hash.is_some() || new_hash.is_some()) {
                    s.push_str(&format!(
                        " (content {} → {})",
                        short(old_hash),
                        short(new_hash)
                    ));
                }
                // A size collapse to zero is qualitatively different from a
                // content update (issue #926): label it TRUNCATED.
                if *new_size == 0 && *old_size > 0 {
                    s.push_str(" (TRUNCATED)");
                }
                if *is_symlink || *was_symlink {
                    s.push_str(" [symlink]");
                }
                s
            }
        }
    }
}

/// Human-readable description of what changed between a recorded manifest
/// and the current file set — the explanatory side of [`manifests_match`]
/// (issue #194 §2.10: post-run re-verification reports WHICH inputs moved).
///
/// Each [`ManifestChange`] carries the old→new size/mtime facts so callers
/// can surface per-entry diffs; `describe()` renders them (issue #926 P0).
pub fn manifest_changes(
    recorded: &[InputManifestEntry],
    current: &[InputManifestEntry],
) -> Vec<ManifestChange> {
    let mut changes = Vec::new();
    let recorded_by_path: HashMap<&str, &InputManifestEntry> =
        recorded.iter().map(|e| (e.path.as_str(), e)).collect();
    let current_by_path: HashMap<&str, &InputManifestEntry> =
        current.iter().map(|e| (e.path.as_str(), e)).collect();

    for (path, recorded_entry) in &recorded_by_path {
        match current_by_path.get(path) {
            Some(current_entry) if !entry_matches(recorded_entry, current_entry) => {
                changes.push(ManifestChange {
                    path: (*path).to_string(),
                    kind: ManifestChangeKind::Changed {
                        old_size: recorded_entry.size,
                        new_size: current_entry.size,
                        old_mtime_nanos: recorded_entry.mtime_nanos,
                        new_mtime_nanos: current_entry.mtime_nanos,
                        old_hash: recorded_entry.hash.clone(),
                        new_hash: current_entry.hash.clone(),
                        was_symlink: recorded_entry.is_symlink,
                        is_symlink: current_entry.is_symlink,
                    },
                });
            }
            Some(_) => {}
            None => changes.push(ManifestChange {
                path: (*path).to_string(),
                kind: ManifestChangeKind::Removed,
            }),
        }
    }
    for path in current_by_path.keys() {
        if !recorded_by_path.contains_key(path) {
            changes.push(ManifestChange {
                path: (*path).to_string(),
                kind: ManifestChangeKind::Added,
            });
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

/// Performance metrics recorded after executing a rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkRecord {
    /// Name of the rule that was benchmarked.
    pub rule: String,
    /// Wall-clock time in seconds.
    pub wall_time_secs: f64,
    /// Peak RSS in megabytes (issue #67 §4) — sampled by the local
    /// executor, read from the scheduler's accounting store on the cluster
    /// path. `None` for legacy checkpoints and whenever the source did not
    /// report it.
    pub max_memory_mb: Option<u64>,
    /// The rule's declared memory limit in megabytes (`effective_memory()`
    /// resolved at execution time) — the "limit" side of bottleneck
    /// detection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_limit_mb: Option<u64>,
    /// CPU time in seconds — sampled over the rule's process subtree by the
    /// local executor (each process's time already covers its own threads;
    /// child processes are included — issue #83 P1-13, issue #1445 L1),
    /// reported by the accounting store on the cluster path, where it DOES
    /// span every step of the job. `None` for legacy checkpoints and
    /// whenever the source did not report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_seconds: Option<f64>,
    /// Number of retry attempts before success (0 = first attempt succeeded).
    #[serde(default)]
    pub retries: u32,
    /// Provenance for this benchmark's numbers. `Some("outputs up-to-date")`
    /// ([`OUTPUTS_UP_TO_DATE_MARKER`]) marks the synthetic record written on
    /// resume when an interrupted rule's outputs are verdicted up-to-date
    /// (issue #324 F-1): the entry exists so later runs short-circuit it as
    /// completed, but its `wall_time_secs` is a 0.0 placeholder, not a
    /// measurement — displays use [`Self::is_synthetic_up_to_date`] to show
    /// `-`/exclude it instead of a fake `0.0s`. A real adopted cluster
    /// measurement carries `Some("adopted from <backend> job <id>")` WITH a
    /// measured wall time, so it is not synthetic. `None` for every
    /// normally-executed rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_as: Option<String>,
}

impl BenchmarkRecord {
    /// Whether this record is the synthetic 0.0 s placeholder written for an
    /// up-to-date completion (`recorded_as == "outputs up-to-date"`) rather
    /// than a measurement. Adopted cluster benchmarks carry a different
    /// `recorded_as` provenance string and are NOT synthetic.
    #[must_use]
    pub fn is_synthetic_up_to_date(&self) -> bool {
        self.recorded_as.as_deref() == Some(OUTPUTS_UP_TO_DATE_MARKER)
    }
}

/// Whether a `recorded_as` marker denotes the synthetic "outputs up-to-date"
/// placeholder (the shared classifier for call sites holding only the
/// marker, e.g. [`crate::resource_ledger::LedgerRule`]).
#[must_use]
pub fn is_synthetic_recorded_as(recorded_as: Option<&str>) -> bool {
    recorded_as == Some(OUTPUTS_UP_TO_DATE_MARKER)
}

/// Per-rule execution record persisted for reporting (issue #83 WS2):
/// the exit code and expanded command that actually ran, plus a bounded
/// stderr excerpt for failure diagnosis.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuleRunRecord {
    /// Process exit code; `None` when the record predates execution or the
    /// rule was skipped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Wall-clock start of the execution attempt (post resource acquisition,
    /// same stamp the benchmark wall time is measured from). Persisted so
    /// status consumers can report `started_at` alongside `duration_ms`
    /// instead of dropping one of the pair; absent in legacy checkpoints and
    /// for rules that never actually started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// Wall-clock end of the execution attempt. With `started_at` this
    /// yields a duration for failed rules (whose failures carry no
    /// benchmark record); absent in legacy checkpoints and for rules that
    /// never actually started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
    /// The expanded command that was executed (wildcards and `{config.x}`
    /// resolved). Absent in legacy checkpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Tail of the rule's stderr for failure diagnosis. Since issue #1520
    /// OPT-02 this is the bounded inline EXCERPT (first/last halves, at
    /// most [`crate::executor::rule_logs::DEFAULT_TAIL_EXCERPT_BYTES`]);
    /// checkpoints written before OPT-02 carry the full
    /// [`DEFAULT_OUTPUT_TAIL_BYTES`] tail here instead, and readers fall
    /// back to it when no sidecar reference is present. Absent when the
    /// rule produced no stderr.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_tail: Option<String>,
    /// Tail of the rule's stdout (issue #691): some tools print their root
    /// cause or key diagnostics on stdout, which used to be visible only
    /// live in the terminal. Same excerpt contract as [`Self::stderr_tail`]
    /// since OPT-02. Absent when the rule produced no stdout or the record
    /// predates the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_tail: Option<String>,
    /// Workdir-relative path of the sidecar file holding the full capped
    /// stderr tail (issue #1520 OPT-02), e.g.
    /// `.oxo-flow/rule-logs/trim%3Afastq.stderr.tail`. Written only when
    /// the full tail carries more than the inline excerpt; read through the
    /// stat-first gate ([`crate::executor::rule_logs::read_sidecar`]) — a
    /// missing, non-regular, truncated, or oversized sidecar is unknown,
    /// never an empty success. Absent in legacy records and when the write
    /// degraded to the excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_tail_sidecar: Option<String>,
    /// Exact byte length of the [`Self::stderr_tail_sidecar`] content as the
    /// engine wrote it: a reader verifying length finds a shorter file
    /// truncated and a longer one oversized — both unknown, never a silent
    /// partial tail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_tail_sidecar_bytes: Option<u64>,
    /// Sidecar for the stdout tail; see [`Self::stderr_tail_sidecar`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_tail_sidecar: Option<String>,
    /// Exact byte length of the [`Self::stdout_tail_sidecar`] content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_tail_sidecar_bytes: Option<u64>,
    /// The rule's resolved report caption (inline text or the content of its
    /// `report.file`), captured at execution time (issue #281). Absent in
    /// legacy checkpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    /// Terminal status of the run ("failed", "cancelled", "timed_out", …)
    /// — lets `rule_runs` express a cancellation as distinct from a
    /// failure (issue #498). Absent in legacy checkpoints, which keep the
    /// old inference: exit_code present → failed/completed as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Why the rule did not run to completion (`"run aborted before this
    /// rule finished — required rule 'x' failed"`, …). Absent in legacy
    /// checkpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    /// Terminating signal when the process died to one — the evidence
    /// that a recorded failure was the abort's kill, not a self-caused
    /// failure (issue #498). Absent in legacy checkpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// The environment backend actually selected for this rule attempt
    /// (issue #1605): the first declared/preferred candidate that was usable,
    /// or the offline-resolved candidate recorded before execution. `None`
    /// when the rule declares no environment backend or in legacy checkpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_backend: Option<String>,
    /// Placement decision recorded at cluster submission time (issue
    /// #1663): chosen partition/node and placement source. Absent for local
    /// runs and when `[cluster.placement]` was not configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::placement::PlacementDecision>,
}

/// AI-repair loop outcome (issue #1164): what the engine did after a rule
/// failure triggered AI recovery — whether a fix was applied to the workflow
/// and whether the bounded verification rerun completed it.
///
/// Schema-additive: legacy checkpoints load with `None` (the field is
/// `Option` with a serde default), and the whole record is skipped when
/// absent so pre-#1164 checkpoints round-trip byte-stably.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairRecord {
    /// Whether an AI-proposed fix was actually written to the workflow file
    /// (authorization gates passed and `apply_fix` succeeded).
    pub applied: bool,
    /// AI session id of the diagnosis that produced the fix; links the
    /// repair record to the archived session and the before-fix workflow
    /// snapshot.
    pub session_id: String,
    /// Whether the verification rerun was attempted (guards, binary
    /// resolution, and spawn failures leave this false).
    pub rerun_attempted: bool,
    /// Whether the verification rerun completed the workflow (exit 0).
    /// Meaningful only when `rerun_attempted` is true.
    pub rerun_succeeded: bool,
    /// Human-readable detail: why the rerun was skipped, or its exit code.
    pub detail: String,
    /// RFC3339 timestamp of the last record update.
    pub timestamp: String,
}

/// On-disk checkpoint format version this engine writes (issue #1309).
///
/// Bumped ONLY on a breaking change to the checkpoint model — one that would
/// make this engine *misinterpret* a checkpoint written by a different build
/// (a field removed or retyped, or an existing field carrying a different
/// meaning). Purely additive fields must NOT bump it: an older build tolerates
/// them (unknown JSON keys are ignored) and every added field carries
/// `#[serde(default)]`.
///
/// The marker is additive, so an OLD build ignores it on read. That is
/// deliberate: the gate protects a *reader* from a *newer writer*, the one
/// direction the schema-additive serde model cannot otherwise guard (an old
/// binary cannot know to look for a field it predates). The complementary
/// direction — an older checkpoint read by a newer engine — is served by the
/// unknown/absent-version handling in [`CheckpointState::compat`].
pub const CHECKPOINT_FORMAT_VERSION: u32 = 1;

/// Verdict of comparing a checkpoint's recorded format version against the
/// running engine (issue #1309). Fail-safe resume trusts a completion set only
/// when the engine can prove the format compatible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointCompat {
    /// Written at (or below) this engine's [`CHECKPOINT_FORMAT_VERSION`]: the
    /// format is understood, so recorded completion state may be trusted.
    Compatible,
    /// Written by a NEWER build (recorded version > this engine's). The newer
    /// build may have changed the meaning of fields this engine still parses,
    /// so its completion set cannot be trusted. Resume refuses (Execute) /
    /// degrades (read-only preview).
    Newer,
}

/// One rule's container environment as a cluster run rendered it
/// (issue #1388).
///
/// Recorded on the run checkpoint so `provenance verify` can answer "which
/// image did each rule's job run as, or which rule fell back to the folded
/// wrapper?" — without claiming a digest the submit host never resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterImageRecord {
    /// [`Self::IMAGE`] when the environment was rendered as the job's own
    /// image, [`Self::WRAPPER_FALLBACK`] when the local environment wrapper
    /// stayed folded into the command, or [`Self::SYSTEM`] for a rule that
    /// declares no environment (no wrapper exists).
    pub render: String,
    /// Environment backend kind (`docker`, `singularity`, `conda`, …).
    pub kind: String,
    /// The workflow-declared container reference for an image render (the
    /// mirror-neutral identity). Empty for a fallback with no container spec.
    pub spec: String,
    /// The `image:` reference the job body carries — `OXO_REGISTRY_MIRRORS`
    /// applied at render time. For a fallback this is the base image the
    /// folded wrapper executes in, not the environment that does the work.
    pub image: String,
    /// Digest of [`Self::image`] as the submit host's LOCAL runtime reported
    /// it offline. `None` means "not resolved here" — never an invented
    /// digest, and never proof of what a compute node pulled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_digest: Option<String>,
}

impl ClusterImageRecord {
    /// The environment was rendered as the job's own image.
    pub const IMAGE: &'static str = "image";
    /// The local environment wrapper stayed folded into the job command.
    pub const WRAPPER_FALLBACK: &'static str = "wrapper-fallback";
    /// The rule declares no environment at all, so there is no wrapper to
    /// fall back to; the pod ran the command in its base image.
    pub const SYSTEM: &'static str = "system";
}

/// One scheduler submission a cluster run recorded for a rule instance
/// (issue #1427).
///
/// Written by the driver's submit hook the moment the scheduler accepts the
/// job, and removed when the job settles. An entry still present in a
/// checkpoint therefore means exactly "submitted, never settled by the
/// writing process" — the evidence `resume` needs to re-attach to a live
/// job instead of re-running the rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterJobRecord {
    /// Scheduler-assigned job id. For a job-array element this is the element
    /// handle the driver polls (`{base}_{index}` on SLURM).
    pub job_id: String,
    /// Base id of the array submission (`None` for a plain job). Schedulers
    /// that report arrays only by their base id (PBS/SGE/LSF) poll and cancel
    /// through it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub array_base: Option<String>,
    /// Backend the job was submitted to (`slurm`, `pbs`, …), as
    /// [`crate::cluster::ClusterBackend`] renders it. Re-attach reconciles
    /// through the backend that actually owns the job id — never through a
    /// guess derived from a profile that may since have changed.
    pub backend: String,
    /// When the scheduler accepted the job (UTC).
    pub submitted_at: DateTime<Utc>,
    /// Placement decision recorded at submission time (issue #1663):
    /// chosen partition/node and placement source. Absent when placement
    /// was not configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placement: Option<crate::placement::PlacementDecision>,
}

/// Identity of the cluster run that wrote a checkpoint (issue #1427).
///
/// Recorded once when a cluster run starts, before its first submission, so
/// a later `resume` can answer "which profile/backend/queue produced these
/// job ids?" without asking the operator to reconstruct it. Absent in
/// checkpoints written by local runs and by older binaries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClusterRunRecord {
    /// Profile name the run was launched with (`run --profile <NAME>`).
    pub profile: String,
    /// Scheduler backend the profile resolved to.
    pub backend: String,
    /// Partition/queue the profile carried (GCP location / Tencent zone for
    /// the cloud backends).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<String>,
    /// Billing account the profile carried.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The run's `.oxo-flow/runs/<timestamp>/` directory (submit-host path),
    /// for `cluster status`-style inspection of the recorded jobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_dir: Option<String>,
}

/// Persistent checkpoint state for resumable workflow execution.
///
/// Tracks which rules have completed or failed so that a restarted workflow
/// can skip already-finished work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointState {
    /// On-disk format version of this checkpoint (issue #1309). Written by
    /// this engine as [`CHECKPOINT_FORMAT_VERSION`]; absent (→ `0`) in a
    /// legacy checkpoint that predates the marker. [`CheckpointState::compat`]
    /// compares it against the running engine so resume can refuse to trust a
    /// completion set written in an unknown format.
    #[serde(default)]
    pub checkpoint_format_version: u32,
    /// Rules that completed successfully.
    pub completed_rules: BTreeSet<String>,
    /// Rules that failed during execution.
    pub failed_rules: BTreeSet<String>,
    /// Rules submitted to the scheduler whose process had not finished when
    /// the checkpoint was last written (issue #685). Persisted at spawn time
    /// so an interrupted run's resume sees an honest in-flight set instead of
    /// treating those rules as "not yet executed". Entries are transient:
    /// every terminal transition removes the rule, and a resume clears stale
    /// entries once (the processes they describe died with the run).
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub running: BTreeSet<String>,
    /// Rules whose execution was interrupted by a previous invocation that
    /// died without a terminal verdict (issue #1630). Populated when the
    /// persisted spawn-time `running` set is cleared on load: clearing the
    /// in-flight mark keeps `running` honest (no process is alive), while
    /// this durable marker remembers that the rule's outputs may be partial
    /// until it reaches a terminal verdict or is explicitly invalidated.
    /// Legacy checkpoints load with an empty set; empty stays out of JSON.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub interrupted_rules: BTreeSet<String>,
    /// Rules whose declared outputs must not be trusted until a terminal
    /// execution or explicit invalidation resolves them (issue #1630
    /// re-review). When a stale interruption marker is resolved through a
    /// terminal skip or prune (when-false, removed from the workflow), the
    /// transient running/interrupted state is cleared so status/wait/resume
    /// do not show a phantom running rule, but the untrusted-output veto is
    /// retained here. Planning gates (`was_interrupted`, preview, force
    /// rules) consult this set, so when the rule becomes eligible again
    /// (gate re-enabled, rule re-added) its partial outputs still re-run.
    /// Terminal execution and explicit invalidation clear it; legacy
    /// checkpoints load with an empty set; empty stays out of JSON.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub rerun_required: BTreeSet<String>,
    /// Benchmark records keyed by rule name.
    pub benchmarks: BTreeMap<String, BenchmarkRecord>,
    /// Path to the workflow file that generated this checkpoint.
    /// Enables the `resume` command to locate the original workflow.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_path: Option<String>,
    /// HEAD commit SHA of the git repository the workflow lives in, recorded
    /// at run start (issue #115 pillar 1): which workflow VERSION produced
    /// these results, auditably. `None` when the workflow is not inside a
    /// git repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_git_sha: Option<String>,
    /// Content digest (`sha256:<hex>`) of the workflow file as read at run
    /// start (issue #1324). The HEAD SHA alone cannot tell
    /// two runs of the SAME uncommitted workflow apart — HEAD never moves
    /// when the file is edited — so this is the byte-level record of the
    /// workflow file that produced the results. It covers the top-level
    /// workflow file only; for `[[include]]` workflows the full identity is
    /// this file plus the separately recorded include resolutions
    /// (`include_resolutions`, the per-include checkout SHAs). `None` when
    /// the file could not be read (best-effort, never fails the run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_content_hash: Option<String>,
    /// Override-aware fingerprint of the executed workflow (issue #1350): a
    /// SHA-256 over the canonical JSON of the raw content digest combined
    /// with the engine's resolved config snapshot (`config_snapshot`, the
    /// same order-independent map that drives config-change invalidation —
    /// built after CLI `--arg` overrides, profile merge, and wildcard
    /// expansion, with engine-injected keys excluded and sensitive values
    /// stored as digests). Two runs of the SAME workflow file invoked with
    /// different overrides share `workflow_content_hash` (raw bytes) but
    /// never this value. It is an identity label for run-to-run comparison:
    /// re-deriving it at verify time would need the full invocation
    /// context, so `provenance verify` re-checks the raw content hash, not
    /// this fingerprint. `None` when the raw digest could not be recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_resolved_hash: Option<String>,
    /// Whether the workflow's git repository had uncommitted changes at run
    /// start (issue #1324), from `git status --porcelain`. `Some(true)`
    /// means the executed bytes did NOT come from any commit — the recorded
    /// content hash, not the HEAD SHA, is authoritative. `None` when the
    /// workflow is not inside a git repository or git is unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_git_dirty: Option<bool>,
    /// Host name of the pass that executed this checkpoint's work (issue
    /// #1562), so a report is attributable to a machine. A pass records it
    /// only at terminal finalization after observing execution (completed,
    /// failed, or interrupted rules); an all-skipped pass preserves the
    /// existing value, and a legacy checkpoint with no recorded execution
    /// stays `None`. Best-effort from `$HOSTNAME`/`$COMPUTERNAME`, falling
    /// back to the OS-reported name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Canonical digest of the executed metadata contract (issue #1368):
    /// `sha256:<hex>` over the resolved `[workflow.metadata_schema]` plus
    /// the effective metadata rows, with rows sorted by id, columns by name,
    /// values trimmed, and empty values omitted. Byte-stable across
    /// TSV/CSV/JSON sources carrying the same logical rows and across input
    /// row order, so two runs whose metadata table or declared contract
    /// differs in any checked value record different digests. `None` when
    /// the workflow declares neither a metadata table nor a schema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata_digest: Option<String>,
    /// Resolved include provenance (issue #899): per repo-include, the
    /// repo@ref and the checkout's HEAD SHA recorded at include resolution
    /// time. Branch/tag pins re-fetch on every activation, so this is the
    /// evidence a run/resume pair needs to prove module content did not
    /// drift. Keyed `repo@ref path` for stable JSON ordering. Absent in
    /// legacy checkpoints and workflows without repo includes.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub include_resolutions: BTreeMap<String, String>,
    /// Shared env-store bookkeeping (issue #904): per rule name, the
    /// content-addressed store directory backing its environment. `env gc`
    /// counts references across checkpoints instead of parsing workflow
    /// files, so a store dir referenced here is never deleted by GC
    /// regardless of age (the #893 lesson — no auto-delete of anything a
    /// run may still resume against). Rule names as keys for stable JSON
    /// ordering. Absent in legacy checkpoints and store-unmanaged envs.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env_store_refs: BTreeMap<String, super::env_store::EnvStoreRecord>,
    /// Working directory the rules executed in (issue #68). `resume` re-runs
    /// from this directory so completed rules' outputs resolve the same way;
    /// absent in legacy checkpoints, which fall back to the workflow's
    /// directory.
    #[serde(default)]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    /// Output file checksums for provenance verification.
    /// Maps relative output file path → `sha256:<hex>`.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub checksums: BTreeMap<String, String>,
    /// Declared-output manifests recorded on every successful rule (issue
    /// #1426), independent of `--provenance`. Maps rule instance name →
    /// expanded outputs with size and (capped) sha256. Strict `resume`
    /// verifies these before trusting a size+mtime freshness verdict, so a
    /// truncated or rewritten artifact re-executes instead of being silently
    /// reused. Absent in legacy checkpoints — their completed rules re-run on
    /// the next strict `resume` unless `--trust-mtime` is passed.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub output_manifests: BTreeMap<String, OutputManifest>,
    /// Checksums of outputs the engine deletes by design at the end of a
    /// successful run (transform chunk intermediates with `cleanup = true`,
    /// issue #315 F2). Preserved for the audit trail; `provenance verify`
    /// reports them as "cleaned", never "missing". Absent in legacy
    /// checkpoints, which keep the old behavior (empty = nothing cleaned).
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub cleaned_checksums: BTreeMap<String, String>,
    /// Config value snapshot at the time rules completed.
    /// Maps config key → canonical value string (sensitive keys store a
    /// SHA-256 digest instead of the plaintext value). Compared against the
    /// current config on every run to drive precise invalidation (issue #62).
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub config_snapshot: BTreeMap<String, String>,
    /// Per-rule structural fingerprints at completion time.
    /// Maps rule name → `sha256:<hex>` of the fields that determine rule
    /// output content (shell, script, inputs, outputs, envvars, params,
    /// conditions, environment). A mismatch invalidates the rule and its
    /// downstream (issue #62).
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rule_fingerprints: BTreeMap<String, String>,
    /// Per-rule fingerprints with the input field EXCLUDED (issue #142 M1).
    /// Distinguishes a genuine rule edit from a pure `--samples` selection
    /// change: expand_inputs-over-injected-key rules bake the selection into
    /// their input list, so the full fingerprint differs on every subset
    /// run while this one stays identical. Absent for checkpoints written by
    /// older binaries — those keep invalidating (safe default).
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rule_fingerprints_no_input: BTreeMap<String, String>,
    /// Per-field fingerprint digests at completion time (issue #1719),
    /// stored sparsely and compactly (issue #1872): maps rule name →
    /// `{field label → 128-bit hex digest}` for the labels whose content is
    /// non-empty only (an absent label means empty content), never `name`
    /// (the map key is the rule name). The config-change summary diffs these
    /// maps to report WHICH fields changed; a stored full `sha256:<hex>` map
    /// written by earlier builds is compared by its 128-bit prefix. Absent
    /// in checkpoints written by older binaries — those fall back to the
    /// un-detailed mismatch path.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rule_fingerprint_fields: BTreeMap<String, BTreeMap<String, String>>,
    /// Human-readable environment spec summary at completion time (issue
    /// #1719), for the old → new environment detail on a rule-definition
    /// change. Written only for rules that declare an environment: an absent
    /// entry means "no environment spec" (issue #1872). Absent in older
    /// checkpoints.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub rule_environment_summary: BTreeMap<String, String>,
    /// Per-rule input manifests at completion time (issue #72).
    /// Maps rule name → sorted list of (relative path, size, mtime) for every
    /// file the rule's inputs resolved to. A mismatch with the current file
    /// set invalidates the rule and its downstream.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub input_manifests: BTreeMap<String, InputManifest>,
    /// Per-rule `when`-condition verdicts under the run's config (issue
    /// #198). Maps rule name → the boolean the gate evaluated to at config-
    /// change detection time. A completed rule whose gate references changed
    /// keys but whose verdict is unchanged keeps its checkpoint entry; a
    /// flipped verdict invalidates it. Absent in checkpoints written by
    /// older binaries — referencing rules keep invalidating until adopted.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub when_verdicts: BTreeMap<String, bool>,

    /// Tombstones for outputs the engine deletes by design after a fully
    /// successful run: `temporary = true` rules' outputs, and transform
    /// map-rule outputs consumed by a `transform.cleanup = true` combine
    /// (issue #1426 LOW-4). Maps rule name → deleted output paths; a future
    /// run skips the producer while every dependent stays complete, and
    /// regenerates it via cascade-up when a dependent needs the missing
    /// inputs again.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tombstones: BTreeMap<String, Vec<String>>,

    /// Checkpoint re-entries (issue #78 P3): the values each checkpoint rule
    /// contributed to the plan, so resumes replay them deterministically and
    /// revoke them when the rule is invalidated. Legacy checkpoints load
    /// with an empty list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reentries: Vec<crate::reentry::ReentryRecord>,

    /// Per-rule execution records for reporting (issue #83 WS2): exit code,
    /// expanded command, and stderr excerpt. Legacy checkpoints load with an
    /// empty map; the report falls back to declared workflow templates for
    /// rules without a record.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rule_runs: BTreeMap<String, RuleRunRecord>,

    /// Runtime-discovered output_pattern domains (issue #227 item 5):
    /// producer template → the wildcard combos discovered after its
    /// instances completed. Persisted so `resume` re-instantiates the
    /// deferred consumers WITHOUT re-running the producer. Legacy
    /// checkpoints load with an empty map.
    ///
    /// Serializes canonically (#528): combos as key-sorted pairs (and the
    /// combo list itself sorted), so identical state produces identical
    /// bytes — the in-memory `WildcardValues` is a `HashMap`, whose
    /// iteration order is per-process random and made provenance diffs
    /// noisy. Dedup semantics only ever compare `wildcard_combo_key`, so
    /// canonical ordering cannot change behavior.
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        serialize_with = "serialize_output_pattern_domains",
        deserialize_with = "deserialize_output_pattern_domains"
    )]
    pub output_pattern_domains: BTreeMap<String, Vec<crate::wildcard::WildcardValues>>,

    /// Samples discovered from the workflow's `sample_pattern` when this
    /// checkpoint's completion records were built (issue #1486 A2):
    /// declared pattern → the `{"sample": …}` wildcard combos the filesystem
    /// scan found. The discovery domain is re-derived from disk on every
    /// plan, so without this record a sample file that disappears leaves
    /// `completed_rules` claiming an instance the current plan no longer
    /// contains — with its stale output still on disk and nothing reported.
    /// Persisting the domain lets `run`/`dry-run`/`status` name those
    /// orphaned completions instead of silently planning without them.
    ///
    /// Entries are unioned per pattern by [`Self::record_sample_pattern_domain`]
    /// (a vanished sample stays recorded so the report persists until the
    /// completion claim is resolved), and serialized canonically through the
    /// same helpers as [`Self::output_pattern_domains`] — the in-memory
    /// `WildcardValues` is a `HashMap`, so the key-sorted form keeps
    /// identical state byte-identical. Legacy checkpoints load with an
    /// empty map (no orphan reporting until the next run records a domain).
    #[serde(
        default,
        skip_serializing_if = "BTreeMap::is_empty",
        serialize_with = "serialize_output_pattern_domains",
        deserialize_with = "deserialize_output_pattern_domains"
    )]
    pub sample_pattern_domains: BTreeMap<String, Vec<crate::wildcard::WildcardValues>>,

    /// Protected-tree baseline manifests (issue #935): declared tree path
    /// (workdir-relative, normalized) → the file manifest recorded at first
    /// observation. Drift against a baseline is reported by plan/dry-run/run
    /// preflight and fails `run` unless `--allow-protected-drift` is passed.
    /// Legacy checkpoints load with an empty map; trees adopted on the next
    /// observation.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub protected_tree_baselines: BTreeMap<String, InputManifest>,

    /// Environment reproducibility degraded (issue #1011 P1): set when a
    /// pixi environment's committed lock proved stale and the engine
    /// re-solved from the manifest, parking the fresh solution in
    /// `pixi.lock.new`. Surfaced in the run report's environment section so
    /// methods/README layers can disclose the divergence. One-way flag —
    /// any degraded env marks the whole run. Legacy checkpoints load false.
    #[serde(default)]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub env_repro_degraded: bool,

    /// AI-repair loop outcome (issue #1164): set when AI error recovery
    /// applied a fix to the workflow, updated after the bounded verification
    /// rerun completes (or is skipped). Absent in legacy checkpoints and
    /// whenever no repair was applied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repair_record: Option<RepairRecord>,

    /// Environment-lock identity per rule (issue #1274, design bet 4): the
    /// resolved environment identity the rule actually ran under, recorded so
    /// a future cross-architecture comparison can PROVE OR DENY that both
    /// observation arms shared an identical environment lock instead of
    /// assuming it. Value shape is the self-describing `"<kind>|<value>"`
    /// string produced by [`crate::env_lock::compute_env_lock_identity`] —
    /// e.g. `docker|repo@sha256:...` (resolved image digest), `pixi|sha256:...`
    /// (key-ordered lock hash), or an explicit sentinel
    /// (`...|unresolved` / `...|unavailable`) a caller can test with
    /// [`crate::env_lock::env_lock_is_resolved`]. Never a fabricated digest.
    /// Legacy checkpoints load with an empty map.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env_lock_identity: BTreeMap<String, String>,

    /// Container images a cluster run planned for its jobs (issue #1388),
    /// keyed by rule instance. Recorded on the cluster path only (Kubernetes,
    /// the one image-rendering backend), before submission: the resolved image
    /// reference and the offline-resolved digest when the submit host had one,
    /// an explicit `wrapper-fallback` entry for rules whose environment could
    /// not be rendered as an image, and `system` for rules with no
    /// environment. See [`ClusterImageRecord`] for what is and is not bound.
    /// Legacy checkpoints load with an empty map.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub cluster_images: BTreeMap<String, ClusterImageRecord>,

    /// Identity of the cluster run that wrote this checkpoint (issue #1427):
    /// profile name, backend, queue/account, and run directory. Written
    /// before the first submission and left in place after the run ends (it
    /// describes the checkpoint's origin, not its liveness). Absent for
    /// local runs, legacy checkpoints, and workflows resumed locally.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster_run: Option<ClusterRunRecord>,

    /// Scheduler jobs a cluster run submitted and never observed settling
    /// (issue #1427), keyed by rule instance name for stable JSON ordering.
    ///
    /// Written by the driver's submit hook and removed as each job settles,
    /// so a non-empty map means exactly "these job ids may still be live".
    /// `resume` refuses to re-run those rules locally without a profile or an
    /// explicit `--abandon-jobs`, and re-attaches by polling these ids.
    /// Legacy checkpoints (pre-#1427) load with an empty map — their lost job
    /// ids cannot be reconstructed, so their resume behavior is unchanged.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cluster_jobs: BTreeMap<String, ClusterJobRecord>,

    /// Normalized per-rule resource measurements (issue #1371): I/O bytes,
    /// scheduler queue wait, node/core allocation, and the source metadata
    /// every number needs. Kept beside — not inside — `benchmarks` because it
    /// also covers failed and cancelled rules, which have no
    /// [`BenchmarkRecord`]. Populated by [`Self::record_run`]. Legacy
    /// checkpoints load with an empty map, and the resource ledger renders
    /// those rules' unknown metrics as absent, never zero.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub resource_usage: BTreeMap<String, ResourceUsage>,

    /// Rules whose LATEST attempt was a skip, keyed by rule name → the skip
    /// reason (`outputs up-to-date`, a false `when`, …). Kept separate from
    /// `rule_runs` so the last REAL execution's record — exit code, command,
    /// output tails, timings — survives a later no-op run, while the resource
    /// ledger can still tell that this run did not execute the rule (issue
    /// #1371 review I4). A real `record_run` clears the entry; invalidation
    /// drops it with the other reuse records. Legacy checkpoints load with an
    /// empty map.
    #[serde(default)]
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub skipped_attempts: BTreeMap<String, String>,
    /// Digest of the workflow lock this run verified before executing
    /// (issue #1399): the `lock_digest` of the `oxo-flow.lock` document.
    /// `None` for every run without an enforced lock — legacy checkpoints
    /// load unchanged and a legacy run's serialized bytes are identical.
    /// The digest is internal-consistency evidence, not a signature: it
    /// proves the lock document's fields were the ones hashed together, not
    /// that a trusted party produced them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_digest: Option<String>,
    /// Ordered single-flight save channel (issue #1520 OPT-03): sequence and
    /// durable bookkeeping plus the one write lock every staged save of this
    /// identity commits through. NOT part of the persisted state — every
    /// load/clone that constructs a fresh checkpoint starts a fresh channel;
    /// `Clone` shares the Arc so an in-process clone of a run's checkpoint
    /// (`plan_submissions` snapshots) stays ordered against the original.
    #[serde(skip)]
    pub(crate) save_channel: std::sync::Arc<SaveChannel>,
}

/// Canonical on-the-wire form: template → combos → key-sorted
/// `(key, value)` pairs, combos sorted among themselves.
type CanonicalDomains = BTreeMap<String, Vec<Vec<(String, String)>>>;

fn canonical_domains(
    domains: &BTreeMap<String, Vec<crate::wildcard::WildcardValues>>,
) -> CanonicalDomains {
    domains
        .iter()
        .map(|(template, combos)| {
            let mut canonical_combos: Vec<Vec<(String, String)>> = combos
                .iter()
                .map(|combo| {
                    let mut pairs: Vec<(String, String)> =
                        combo.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                    pairs.sort();
                    pairs
                })
                .collect();
            canonical_combos.sort();
            (template.clone(), canonical_combos)
        })
        .collect()
}

fn serialize_output_pattern_domains<S: serde::Serializer>(
    domains: &BTreeMap<String, Vec<crate::wildcard::WildcardValues>>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    canonical_domains(domains).serialize(serializer)
}

fn deserialize_output_pattern_domains<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<BTreeMap<String, Vec<crate::wildcard::WildcardValues>>, D::Error> {
    let raw: CanonicalDomains = serde::Deserialize::deserialize(deserializer)?;
    Ok(raw
        .into_iter()
        .map(|(template, combos)| {
            (
                template,
                combos
                    .into_iter()
                    .map(|pairs| {
                        pairs
                            .into_iter()
                            .collect::<crate::wildcard::WildcardValues>()
                    })
                    .collect(),
            )
        })
        .collect())
}

/// Default bound on the FULL stdout/stderr tail kept per rule (issue #1520
/// OPT-02): since the sidecar split this caps the per-run sidecar file
/// (`.oxo-flow/rule-logs/<instance>.{stdout,stderr}.tail`), while the
/// checkpoint's inline excerpt is bounded separately by
/// [`crate::executor::rule_logs::DEFAULT_TAIL_EXCERPT_BYTES`]. The tail is
/// the last bytes of the captured output: enough for failure diagnosis
/// without growing unbounded on noisy tools. Override with
/// `OXO_FLOW_OUTPUT_TAIL_BYTES` (see
/// [`crate::executor::ExecutorConfig::output_tail_bytes`]).
pub const DEFAULT_OUTPUT_TAIL_BYTES: usize = 64 * 1024;

/// Resolve the configured output-tail size from `OXO_FLOW_OUTPUT_TAIL_BYTES`.
///
/// Callers without access to an
/// [`crate::executor::ExecutorConfig`]-derived value (the signal
/// handler, cluster submission paths) use this to honor the same override.
/// A missing variable yields the default; an unparsable or zero value falls
/// back to the default with a warning — an explicit-but-broken setting must
/// not silently disable the tail.
pub fn output_tail_bytes_from_env() -> usize {
    const ENV_VAR: &str = "OXO_FLOW_OUTPUT_TAIL_BYTES";
    match std::env::var(ENV_VAR) {
        Ok(raw) => match raw.trim().parse::<usize>() {
            Ok(0) | Err(_) => {
                tracing::warn!(value = %raw, "invalid {ENV_VAR}, using the default output tail size");
                DEFAULT_OUTPUT_TAIL_BYTES
            }
            Ok(bytes) => bytes,
        },
        Err(_) => DEFAULT_OUTPUT_TAIL_BYTES,
    }
}

/// Last `bytes` bytes of a stream capture, prefixed with an ellipsis marker
/// when truncated. The cut point is walked back to a UTF-8 character
/// boundary so the persisted tail is always valid `String` content. The
/// `"…\n"` marker (4 UTF-8 bytes) is additive metadata — the content
/// portion never exceeds `bytes`, so the persisted total is at most
/// `bytes + 4`.
///
/// This is the full-tail cap applied to the sidecar content (OPT-02);
/// [`crate::executor::rule_logs::excerpt_tail`] layers the inline excerpt
/// on top of it with the same marker convention.
pub(crate) fn stream_tail(stream: Option<&str>, bytes: usize) -> Option<String> {
    let stream = stream?;
    if bytes == 0 {
        return Some(String::from("…\n"));
    }
    if stream.len() <= bytes {
        return Some(stream.to_string());
    }
    let mut start = stream.len() - bytes;
    while !stream.is_char_boundary(start) {
        start += 1;
    }
    Some(format!("…\n{}", &stream[start..]))
}

/// How [`CheckpointState::load_from_file`] and
/// [`CheckpointState::load_from_file_nofollow`] treat a terminal symlink at
/// the checkpoint path (issue #1520 third delta). The default preserves the CLI's historical following behavior;
/// the web server selects `RefuseSymlinks` because it reads a
/// tenant-writable workdir.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CheckpointReadPolicy {
    /// Follow a terminal symlink (the historical behavior; CLI input).
    #[default]
    FollowSymlinks,
    /// Refuse to read through a terminal symlink (`O_NOFOLLOW`).
    RefuseSymlinks,
}

impl CheckpointState {
    /// Create a new, empty checkpoint state.
    pub fn new() -> Self {
        Self {
            checkpoint_format_version: CHECKPOINT_FORMAT_VERSION,
            completed_rules: BTreeSet::new(),
            failed_rules: BTreeSet::new(),
            running: BTreeSet::new(),
            interrupted_rules: BTreeSet::new(),
            rerun_required: BTreeSet::new(),
            benchmarks: BTreeMap::new(),
            workflow_path: None,
            workflow_git_sha: None,
            workflow_content_hash: None,
            workflow_resolved_hash: None,
            workflow_git_dirty: None,
            hostname: None,
            metadata_digest: None,
            include_resolutions: BTreeMap::new(),
            env_store_refs: BTreeMap::new(),
            workdir: None,
            checksums: BTreeMap::new(),
            output_manifests: BTreeMap::new(),
            cleaned_checksums: BTreeMap::new(),
            config_snapshot: BTreeMap::new(),
            rule_fingerprints: BTreeMap::new(),
            rule_fingerprints_no_input: BTreeMap::new(),
            rule_fingerprint_fields: BTreeMap::new(),
            rule_environment_summary: BTreeMap::new(),
            input_manifests: BTreeMap::new(),
            when_verdicts: BTreeMap::new(),
            tombstones: BTreeMap::new(),
            reentries: Vec::new(),
            rule_runs: BTreeMap::new(),
            output_pattern_domains: BTreeMap::new(),
            sample_pattern_domains: BTreeMap::new(),
            protected_tree_baselines: BTreeMap::new(),
            env_repro_degraded: false,
            repair_record: None,
            env_lock_identity: BTreeMap::new(),
            cluster_images: BTreeMap::new(),
            cluster_run: None,
            cluster_jobs: BTreeMap::new(),
            resource_usage: BTreeMap::new(),
            skipped_attempts: BTreeMap::new(),
            lock_digest: None,
            save_channel: std::sync::Arc::new(SaveChannel::default()),
        }
    }

    /// Merge this checkpoint's `checksums` and `cleaned_checksums` maps into
    /// one `{path: cleaned-value}` map for diffing, cleaned entries winning on
    /// collision. Delegates to the module-level [`merge_recorded_checksums`],
    /// the single shared implementation both `report --diff` (issue #315 F2)
    /// and `provenance diff` (issue #1320) call — so the two surfaces can
    /// never disagree on the same input pair.
    pub fn merged_checksums(&self) -> BTreeMap<String, String> {
        merge_recorded_checksums(&self.checksums, &self.cleaned_checksums)
    }

    /// Record the AI-repair loop outcome (issue #1164). `applied` is set
    /// when the fix is written; `rerun_attempted`/`rerun_succeeded` are
    /// updated after the verification rerun completes (or is skipped).
    /// The timestamp is refreshed on every call.
    pub fn record_repair(&mut self, record: RepairRecord) {
        self.repair_record = Some(record);
    }

    /// Record a runtime-discovered output_pattern domain for a producer
    /// template (issue #227 item 5): the union across the producer's
    /// instances, deduped by sorted key=value — the same canonical form
    /// `contribute_output_pattern_domain` uses, so repeated contributions
    /// are idempotent.
    pub fn record_output_pattern_domain(
        &mut self,
        producer_template: &str,
        combos: Vec<crate::wildcard::WildcardValues>,
    ) {
        let entry = self
            .output_pattern_domains
            .entry(producer_template.to_string())
            .or_default();
        for combo in combos {
            let key = crate::wildcard::wildcard_combo_key(&combo);
            if !entry
                .iter()
                .any(|e| crate::wildcard::wildcard_combo_key(e) == key)
            {
                entry.push(combo);
            }
        }
    }

    /// Record the union of the samples a `sample_pattern` discovery has seen
    /// so far (issue #1486 A2), keyed by the declared pattern. Union — not
    /// replacement — so a sample file that disappears stays recorded and the
    /// orphaned-completion report persists on later surfaces instead of
    /// vanishing after the first run; restoring the file clears the report
    /// naturally (the sample is discovered again). Combos are deduped by
    /// the engine's canonical combo key, so repeated runs converge on the
    /// same set.
    pub fn record_sample_pattern_domain(
        &mut self,
        pattern: &str,
        combos: Vec<crate::wildcard::WildcardValues>,
    ) {
        let entry = self
            .sample_pattern_domains
            .entry(pattern.to_string())
            .or_default();
        for combo in combos {
            let key = crate::wildcard::wildcard_combo_key(&combo);
            if !entry
                .iter()
                .any(|e| crate::wildcard::wildcard_combo_key(e) == key)
            {
                entry.push(combo);
            }
        }
    }

    /// Record a checkpoint re-entry, superseding any previous record for the
    /// same checkpoint rule (issue #78 P3).
    pub fn record_reentry(&mut self, record: crate::reentry::ReentryRecord) {
        self.reentries.retain(|r| r.rule != record.rule);
        self.reentries.push(record);
    }

    /// Record a checksum for an output file (provenance tracking).
    pub fn record_checksum(&mut self, path: &str, checksum: String) {
        self.checksums.insert(path.to_string(), checksum);
    }

    /// Record the declared-output manifest for a rule (issue #1426). Written
    /// on every successful rule, independent of `--provenance`. An EMPTY
    /// manifest is never stored: a successful rule that produced no
    /// recordable output (no declared outputs, or only unresolved templates)
    /// must not serialize `"rule": []`, and strict verification treats both
    /// "absent" and "empty" as no evidence anyway.
    pub fn record_output_manifest(&mut self, rule: &str, manifest: OutputManifest) {
        if manifest.is_empty() {
            self.output_manifests.remove(rule);
            return;
        }
        self.output_manifests.insert(rule.to_string(), manifest);
    }

    /// Drop manifest entries for outputs the engine removed (temporary
    /// tombstone, mid-run reclaim, issue #1426). Called beside the existing
    /// checksum→cleaned migration so a later strict `resume` never treats a
    /// deliberately deleted file as a verified output; entries for outputs
    /// that remain on disk stay verifiable.
    pub fn clear_output_manifest_paths(&mut self, rule: &str, paths: &[String]) {
        let Some(manifest) = self.output_manifests.get_mut(rule) else {
            return;
        };
        manifest.retain(|entry| !paths.iter().any(|path| path == &entry.path));
        if manifest.is_empty() {
            self.output_manifests.remove(rule);
        }
    }

    /// Remove manifest entries for `paths` from EVERY rule's manifest,
    /// returning the manifests that changed so a failed persistence can roll
    /// them back (issue #1426 LOW-4).
    ///
    /// Used by transform-chunk cleanup: the deleted chunk files are the
    /// combine rule's *inputs*, declared as outputs of a DIFFERENT producer
    /// rule, so the cleanup site cannot name the manifest owner. The removed
    /// files are engine-managed intermediates; keeping their entries would
    /// make a later strict `resume` report them missing and re-run the
    /// producer needlessly.
    pub fn take_output_manifest_paths(
        &mut self,
        paths: &[String],
    ) -> BTreeMap<String, OutputManifest> {
        let mut previous = BTreeMap::new();
        let mut emptied = Vec::new();
        for (rule, manifest) in self.output_manifests.iter_mut() {
            if !manifest
                .iter()
                .any(|entry| paths.iter().any(|path| path == &entry.path))
            {
                continue;
            }
            previous.insert(rule.clone(), manifest.clone());
            manifest.retain(|entry| !paths.iter().any(|path| path == &entry.path));
            if manifest.is_empty() {
                emptied.push(rule.clone());
            }
        }
        for rule in emptied {
            self.output_manifests.remove(&rule);
        }
        previous
    }

    /// Restore manifests captured by [`Self::take_output_manifest_paths`]
    /// (rollback path when their persistence failed).
    pub fn restore_output_manifests(&mut self, previous: BTreeMap<String, OutputManifest>) {
        self.output_manifests.extend(previous);
    }

    /// Record a checksum for an output the engine deletes by design
    /// (transform chunk intermediates with `cleanup = true`, issue #315 F2).
    /// Kept out of `checksums` so `provenance verify` reports these as
    /// "cleaned" instead of "missing".
    pub fn record_cleaned_checksum(&mut self, path: &str, checksum: String) {
        self.cleaned_checksums.insert(path.to_string(), checksum);
    }

    /// Record the input manifest for a rule (issue #72).
    pub fn record_input_manifest(&mut self, rule: &str, manifest: InputManifest) {
        self.input_manifests.insert(rule.to_string(), manifest);
    }

    /// Record the baseline manifest for a protected tree (issue #935).
    /// `key` is the normalized workdir-relative tree path.
    pub fn record_protected_tree_baseline(&mut self, key: &str, manifest: InputManifest) {
        self.protected_tree_baselines
            .insert(key.to_string(), manifest);
    }

    /// Set the workflow path that generated this checkpoint.
    pub fn set_workflow_path(&mut self, path: &Path) {
        self.workflow_path = Some(path.to_string_lossy().to_string());
    }

    /// Compare this checkpoint's recorded format version against the running
    /// engine (issue #1309) — the fail-safe resume gate.
    ///
    /// A checkpoint written by a newer build (a higher recorded version) may
    /// have changed the meaning of fields this engine still parses, so its
    /// completion set cannot be trusted; callers refuse (Execute) or degrade
    /// (read-only preview) rather than silently skipping rules. An equal or
    /// older version (including a legacy checkpoint with no marker → `0`) is
    /// [`CheckpointCompat::Compatible`]: the fields this engine reads have the
    /// meaning it expects.
    pub fn compat(&self) -> CheckpointCompat {
        if self.checkpoint_format_version > CHECKPOINT_FORMAT_VERSION {
            CheckpointCompat::Newer
        } else {
            CheckpointCompat::Compatible
        }
    }

    /// Whether this checkpoint was written by a DIFFERENT workflow than
    /// `current` (audit B8). A checkpoint lives under a shared workdir, so
    /// two workflows pointed at the same directory read each other's
    /// completed-rule records and reuse one another's artifacts; freshness
    /// is per-workflow identity, not per-path.
    ///
    /// `None` means the checkpoint predates workflow tracking — callers
    /// keep the historical behavior and surface a note.
    pub fn foreign_workflow(&self, current: &Path) -> Option<bool> {
        let recorded = self.workflow_path.as_deref()?;
        Some(!same_workflow_path(Path::new(recorded), current))
    }

    /// Drop every reuse record a foreign checkpoint contributed (audit B8):
    /// completed and failed rules, benchmark and provenance records, and the
    /// per-rule fingerprints/manifests that gate re-execution. Structural
    /// fields that describe THIS run (workflow identity, workdir) are left
    /// for the caller to set.
    pub fn invalidate_reuse_records(&mut self) {
        self.completed_rules.clear();
        self.failed_rules.clear();
        // A foreign checkpoint's running entries describe processes from a
        // different workflow's run — meaningless here (issue #685).
        self.running.clear();
        // Interrupted markers are reuse evidence from the same foreign run.
        self.interrupted_rules.clear();
        // A foreign workflow's untrusted-output veto is meaningless here.
        self.rerun_required.clear();
        self.benchmarks.clear();
        self.checksums.clear();
        self.output_manifests.clear();
        self.config_snapshot.clear();
        self.rule_fingerprints.clear();
        self.rule_fingerprints_no_input.clear();
        self.rule_fingerprint_fields.clear();
        self.rule_environment_summary.clear();
        self.input_manifests.clear();
        self.when_verdicts.clear();
        self.tombstones.clear();
        self.rule_runs.clear();
        self.resource_usage.clear();
        self.skipped_attempts.clear();
        self.reentries.clear();
        self.output_pattern_domains.clear();
        self.sample_pattern_domains.clear();
        // A foreign checkpoint's protected-tree baselines describe another
        // workflow's view of the shared workdir (issue #935) — same reasoning
        // as `input_manifests` above.
        self.protected_tree_baselines.clear();
        // The "deleted by design" ledger of a foreign workflow must not
        // survive either: `provenance verify` would otherwise report the
        // other workflow's cleaned intermediates against this one's
        // provenance view.
        self.cleaned_checksums.clear();
        // A foreign checkpoint's cluster identity and unsettled job ids
        // describe another workflow's scheduler submissions (issue #1427):
        // re-attaching to them from this workflow would poll and cancel jobs
        // that belong to a different run.
        self.cluster_run = None;
        self.cluster_jobs.clear();
    }

    /// Invalidate checkpoint records for a set of rules so that they will be
    /// re-executed even if their outputs appear fresh (issue #1017).
    ///
    /// Called when an ancestor rule is re-run via `--from-rule`: the transitive
    /// downstream closure of the re-run root must not silently pass the
    /// freshness gate with outputs built from the old ancestor. This clears the
    /// completed/failed/running status, benchmarks, checksums, fingerprints,
    /// input manifests, and recorded run details for every rule in
    /// `closure_rules`, forcing re-execution of the entire closure.
    ///
    /// Tombstones are left intact: they describe on-disk state, not the
    /// lineage of the data that produced it, so they remain accurate.
    pub fn invalidate_closure(&mut self, closure_rules: &[String]) {
        for rule in closure_rules {
            self.completed_rules.remove(rule);
            self.failed_rules.remove(rule);
            self.running.remove(rule);
            self.interrupted_rules.remove(rule);
            self.rerun_required.remove(rule);
            self.benchmarks.remove(rule);
            self.checksums.remove(rule);
            self.output_manifests.remove(rule);
            self.rule_fingerprints.remove(rule);
            self.rule_fingerprints_no_input.remove(rule);
            self.rule_fingerprint_fields.remove(rule);
            self.rule_environment_summary.remove(rule);
            self.input_manifests.remove(rule);
            self.when_verdicts.remove(rule);
            self.rule_runs.remove(rule);
            self.resource_usage.remove(rule);
            self.skipped_attempts.remove(rule);
            // Deliberately NOT `cluster_jobs`: invalidation is about reuse,
            // not scheduler liveness — a job the previous run submitted may
            // still be running, and dropping its id here would hide it from
            // the resume re-attach (issue #1427).
            self.reentries.retain(|r| r.rule != *rule);
        }
    }

    /// Record the workflow repository's HEAD SHA (issue #115 pillar 1).
    pub fn set_workflow_git_sha(&mut self, sha: String) {
        self.workflow_git_sha = Some(sha);
    }

    /// Record the content digest (`sha256:<hex>`) of the workflow file as it
    /// was executed (issue #1324). Unlike the HEAD SHA, this changes when the
    /// executed bytes change — including uncommitted edits.
    pub fn set_workflow_content_hash(&mut self, hash: String) {
        self.workflow_content_hash = Some(hash);
    }

    /// Record the override-aware workflow fingerprint (issue #1350) — see
    /// [`CheckpointState::workflow_resolved_hash`].
    pub fn set_workflow_resolved_hash(&mut self, hash: String) {
        self.workflow_resolved_hash = Some(hash);
    }

    /// Record the canonical metadata-contract digest (issue #1368). `None`
    /// clears it (a workflow that declares no metadata contract records
    /// nothing).
    pub fn set_metadata_digest(&mut self, digest: Option<String>) {
        self.metadata_digest = digest;
    }

    /// Record whether the workflow's git repository had uncommitted changes
    /// at run start (issue #1324).
    pub fn set_workflow_git_dirty(&mut self, dirty: bool) {
        self.workflow_git_dirty = Some(dirty);
    }

    /// Record the execution host for a pass (issue #1562).
    ///
    /// Callers must only invoke this after observing execution in the pass
    /// (a completed, failed, or interrupted rule). An all-skipped pass never
    /// calls it, so re-reading a finished checkpoint on a different host
    /// preserves the machine that actually produced the work.
    pub fn record_execution_host(&mut self, hostname: String) {
        self.hostname = Some(hostname);
    }

    /// Record resolved include provenance (issue #899): one `repo@ref path`
    /// → `resolved_sha` entry per repo-include, collected during include
    /// resolution. Later entries for the same key overwrite earlier ones —
    /// two includes resolving one repo@ref must agree (same pinned
    /// checkout), so the map stays consistent either way.
    pub fn set_include_resolutions(&mut self, provenance: &[crate::config::IncludeProvenance]) {
        self.include_resolutions.clear();
        for p in provenance {
            let key = format!("{}@{} {}", p.repo, p.git_ref, p.path);
            self.include_resolutions.insert(key, p.resolved_sha.clone());
        }
    }

    /// Record the per-rule environment-lock identity (issue #1274, design bet
    /// 4). The map is keyed by rule name and each value is the self-describing
    /// `"<kind>|<value>"` string from
    /// [`crate::env_lock::compute_env_lock_identity`]. Overwrites the whole
    /// map: it is recomputed once at run start from the resolved workflow.
    pub fn set_env_lock_identity(&mut self, identity: BTreeMap<String, String>) {
        self.env_lock_identity = identity;
    }

    /// Record the workflow-lock digest this run verified (issue #1399).
    /// `None` (the default) leaves the field absent from the serialized
    /// checkpoint, keeping every legacy run's bytes unchanged.
    pub fn set_lock_digest(&mut self, digest: Option<String>) {
        self.lock_digest = digest;
    }

    /// Record the per-rule container images a cluster run rendered (issue
    /// #1388). Merges into the existing map: a resume/retry submits a subset
    /// of rules, and the images its predecessor already recorded must survive.
    /// A re-submitted rule's entry is overwritten with its current rendering.
    pub fn record_cluster_images(&mut self, images: BTreeMap<String, ClusterImageRecord>) {
        self.cluster_images.extend(images);
    }

    /// Record the identity of the cluster run that owns this checkpoint
    /// (issue #1427). `None` clears it — used when a foreign checkpoint's
    /// records are discarded, so another workflow's origin cannot be
    /// presented as this one's.
    pub fn set_cluster_run(&mut self, record: Option<ClusterRunRecord>) {
        self.cluster_run = record;
    }

    /// Record one accepted scheduler submission for a rule instance (issue
    /// #1427). Called by the driver's submit hook; the entry survives until
    /// [`Self::clear_cluster_job`] observes the job settling.
    pub fn record_cluster_job(&mut self, rule: &str, record: ClusterJobRecord) {
        self.cluster_jobs.insert(rule.to_string(), record);
    }

    /// Drop a rule's recorded scheduler submission once its fate is known
    /// (settled, adopted, cancelled, or deliberately abandoned).
    pub fn clear_cluster_job(&mut self, rule: &str) {
        self.cluster_jobs.remove(rule);
    }

    /// Every rule with a submitted-but-never-settled scheduler job, sorted by
    /// rule name (the map is a `BTreeMap`, so iteration order is stable).
    /// Resume refuses to re-run these rules without first reconciling them
    /// with the scheduler (issue #1427).
    pub fn unsettled_cluster_jobs(&self) -> impl Iterator<Item = (&str, &ClusterJobRecord)> {
        self.cluster_jobs
            .iter()
            .map(|(rule, job)| (rule.as_str(), job))
    }

    /// Resolve the HEAD commit SHA of the git repository containing
    /// `workflow_path`, if any. Walks up from the workflow's directory to
    /// find `.git`, then runs `git rev-parse HEAD`. Returns `None` when the
    /// workflow is not in a git repository or git is unavailable.
    pub fn workflow_git_sha(workflow_path: &Path) -> Option<String> {
        let root = crate::git::find_repo_root(workflow_path)?;
        let out = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(root)
            .output()
            .ok()?;
        if out.status.success() {
            let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !sha.is_empty() {
                return Some(sha);
            }
        }
        None
    }

    /// Whether the workflow file at `workflow_path` has uncommitted changes
    /// relative to its git HEAD (issue #1324), from `git status --porcelain
    /// -- <path>` (empty output = tracked and unmodified). Returns `None`
    /// when the workflow is not in a git repository or git is unavailable;
    /// best-effort, never fails the run.
    ///
    /// Scoped to the workflow file, NOT the whole tree: a run creates
    /// `.oxo-flow/` and its outputs inside the workdir, which would make an
    /// unscoped `git status` report "dirty" on every run and render the flag
    /// meaningless. What matters for reproducibility is whether the executed
    /// workflow bytes still match what HEAD records — an untracked or
    /// modified workflow file is exactly the case where HEAD cannot identify
    /// the run and the content hash is authoritative.
    pub fn workflow_git_dirty(workflow_path: &Path) -> Option<bool> {
        let root = crate::git::find_repo_root(workflow_path)?;
        let out = std::process::Command::new("git")
            .args(["status", "--porcelain", "--"])
            .arg(workflow_path)
            .current_dir(root)
            .output()
            .ok()?;
        if out.status.success() {
            return Some(!out.stdout.iter().all(|b| b.is_ascii_whitespace()));
        }
        None
    }

    /// Set the working directory rules executed in (issue #68).
    pub fn set_workdir(&mut self, path: &Path) {
        self.workdir = Some(path.to_string_lossy().to_string());
    }

    /// Record that a rule's process has been submitted for execution
    /// (issue #685). Written at spawn time, NOT plan time, so the persisted
    /// running set is authoritative: a checkpoint written after spawn always
    /// lists the rule until a terminal transition removes it.
    pub fn mark_running(&mut self, rule: &str) {
        self.running.insert(rule.to_string());
    }

    /// Whether the rule is currently recorded as in-flight (issue #685).
    pub fn is_running(&self, rule: &str) -> bool {
        self.running.contains(rule)
    }

    /// The set of rules recorded as in-flight (issue #685).
    pub fn running_rules(&self) -> &BTreeSet<String> {
        &self.running
    }

    /// Remove a rule from the running set without a terminal verdict
    /// (issue #685). Used by non-terminal transitions (for example the
    /// spawn-watchdog requeue); this deliberately leaves the durable
    /// `interrupted_rules` evidence untouched (issue #1630). Terminal
    /// verdicts use [`Self::clear_unsettled_markers`] or a terminal
    /// `record_run`/`mark_*` transition, which clear both.
    pub fn clear_running(&mut self, rule: &str) {
        self.running.remove(rule);
    }

    /// Clear every unsettled-execution marker for a rule that reached a
    /// terminal executed verdict or explicit invalidation (issue #1630):
    /// removes the transient `running`/`interrupted_rules` entries and the
    /// durable `rerun_required` veto. Terminal skip/prune paths use
    /// [`Self::resolve_unsettled_skip`], which keeps the untrusted-output
    /// veto while clearing the transient state.
    pub fn clear_unsettled_markers(&mut self, rule: &str) {
        self.running.remove(rule);
        self.interrupted_rules.remove(rule);
        self.rerun_required.remove(rule);
    }

    /// Resolve the transient unsettled state for a rule that reached a
    /// terminal skip or prune verdict (when-false, optional inputs missing,
    /// no shell, removed from the workflow, or cluster-skipped):
    /// - clears `running` and `interrupted_rules` so status/wait/resume no
    ///   longer report a phantom running rule;
    /// - rewrites a still-nonterminal `rule_runs` record (`running`/`pending`)
    ///   to terminal `skipped` with `reason`, preserving command/timestamps/
    ///   tails as history; and
    /// - when there WAS durable interrupted evidence (`interrupted_rules` was
    ///   set, a nonterminal `rule_runs` record existed, or `rerun_required`
    ///   was already set), retains the durable `rerun_required` veto so a
    ///   later eligible run (gate re-enabled, rule re-added) still invalidates
    ///   and re-executes the rule instead of trusting partial outputs.
    ///
    /// The live spawn-time `running` mark is always cleared but is NOT
    /// evidence of partial outputs: every dispatched rule carries it while
    /// the executor evaluates its gate, so an ordinary live when-false skip
    /// must not invent a rerun requirement.
    pub fn resolve_unsettled_skip(&mut self, rule: &str, reason: &str) {
        self.running.remove(rule);
        let had_interrupted = self.interrupted_rules.remove(rule);
        let mut resolved_nonterminal_runs = false;
        if let Some(record) = self.rule_runs.get_mut(rule)
            && matches!(record.status.as_deref(), Some("running") | Some("pending"))
        {
            record.status = Some("skipped".to_string());
            record.skip_reason = Some(reason.to_string());
            resolved_nonterminal_runs = true;
        }
        if had_interrupted || resolved_nonterminal_runs || self.rerun_required.contains(rule) {
            self.rerun_required.insert(rule.to_string());
        }
    }

    /// Record that a rule was interrupted by a previous invocation that
    /// died without a terminal verdict (issue #1630). Durable evidence that
    /// its outputs may be partial; cleared by terminal transitions and
    /// explicit invalidation.
    pub fn mark_interrupted(&mut self, rule: &str) {
        self.interrupted_rules.insert(rule.to_string());
    }

    /// Remove a rule's durable interrupted marker (it settled or was
    /// explicitly invalidated).
    pub fn clear_interrupted(&mut self, rule: &str) {
        self.interrupted_rules.remove(rule);
    }

    /// Every rule with durable evidence that its outputs must be re-executed
    /// (issue #1630): `interrupted_rules` markers, durable `rerun_required`
    /// vetoes, and `rule_runs` records still reading `running`/`pending`.
    ///
    /// Deliberately excludes the live spawn-time `running` set: the local
    /// scheduler adds a rule to `running` immediately before dispatching it,
    /// and the executor's freshness gate must still see normal up-to-date
    /// skipping for that live rule. Stale `running` entries are converted to
    /// `interrupted_rules` at load (`take_stale_running_markers`); raw
    /// plan/read surfaces that cannot know whether a process is live use
    /// [`Self::stale_interrupted_rule_names`].
    pub fn interrupted_rule_names(&self) -> BTreeSet<String> {
        let mut names = self.interrupted_rules.clone();
        names.extend(self.rerun_required.iter().cloned());
        for (rule, record) in &self.rule_runs {
            if matches!(record.status.as_deref(), Some("running") | Some("pending")) {
                names.insert(rule.clone());
            }
        }
        names
    }

    /// Plan-facing unsettled names for raw/restart surfaces that do not own
    /// a live executor (dry-run previews, restart planning): durable
    /// interrupted/rerun-required evidence, non-terminal `rule_runs` records,
    /// and persisted `running` entries (treated as stale from a dead run).
    pub fn stale_interrupted_rule_names(&self) -> BTreeSet<String> {
        let mut names = self.interrupted_rule_names();
        names.extend(self.running.iter().cloned());
        names
    }

    /// Names with transient unsettled execution state, for status/wait
    /// running views and terminal-skip resolution: the persisted `running`
    /// set, transient `interrupted_rules` markers, and non-terminal
    /// `rule_runs` records. Deliberately EXCLUDES durable `rerun_required`
    /// (already resolved through a skip/prune — the rule is not running now,
    /// even though its outputs remain untrusted until a later eligible run
    /// re-executes it).
    pub fn transient_unsettled_rule_names(&self) -> BTreeSet<String> {
        let mut names = self.running.clone();
        names.extend(self.interrupted_rules.iter().cloned());
        for (rule, record) in &self.rule_runs {
            if matches!(record.status.as_deref(), Some("running") | Some("pending")) {
                names.insert(rule.clone());
            }
        }
        names
    }

    /// Move every stale persisted `running` entry into the durable
    /// interrupted marker set and clear the in-flight set (issue #1630).
    /// Returns the names moved, sorted. A caller that persists the state
    /// (Execute) keeps the crash evidence across restarts while `running`
    /// stays an honest "a process is alive now" view for `status`/Web.
    pub fn take_stale_running_markers(&mut self) -> Vec<String> {
        let stale: Vec<String> = self.running.iter().cloned().collect();
        for rule in &stale {
            self.running.remove(rule);
            self.interrupted_rules.insert(rule.clone());
        }
        stale
    }

    /// Mark a rule as successfully completed and store its benchmark.
    pub fn mark_completed(&mut self, rule: &str, benchmark: BenchmarkRecord) {
        self.completed_rules.insert(rule.to_string());
        self.failed_rules.remove(rule);
        self.clear_unsettled_markers(rule);
        self.benchmarks.insert(rule.to_string(), benchmark);
    }

    /// Record that a rule's LATEST attempt was skipped without executing
    /// (issue #1371 review I4). Unlike [`Self::record_run`], this leaves the
    /// rule's last real execution record — exit code, command, tails, and
    /// timings in `rule_runs` — untouched; the resource ledger reads this
    /// marker to avoid presenting a previous run's measurements as this
    /// run's. A real attempt clears it (see [`Self::record_run`]).
    pub fn record_skipped_attempt(&mut self, rule: &str, reason: &str) {
        self.skipped_attempts
            .insert(rule.to_string(), reason.to_string());
    }

    /// Start a new execution invocation: mark every rule that already has a
    /// recorded attempt as "not executed in this invocation".
    ///
    /// A checkpoint is shared across invocations of the same workdir, so
    /// preserved completions (a cluster re-run with nothing to submit, a
    /// local `--target`/`--from-rule` subset, a rule blocked behind a
    /// failure) must not be reported as work this invocation performed. A
    /// terminal [`Self::record_run`] clears the marker; a skip rewrites it;
    /// a crash mid-flight leaves it, which is the honest answer — the
    /// invocation did not complete that rule.
    ///
    /// Call at run start on both execution paths, before any scheduling
    /// decision, and persist the result.
    pub fn begin_execution_pass(&mut self) {
        let names: BTreeSet<String> = self
            .benchmarks
            .keys()
            .chain(self.completed_rules.iter())
            .chain(self.failed_rules.iter())
            .chain(self.rule_runs.keys())
            .chain(self.skipped_attempts.keys())
            .cloned()
            .collect();
        for name in names {
            self.skipped_attempts
                .insert(name, PRESERVED_ATTEMPT_REASON.to_string());
        }
    }

    /// Mark a rule as completed without touching its benchmark.
    ///
    /// Used when a skip verdict ("outputs up-to-date") re-completes a rule
    /// that already has a measured benchmark — the placeholder must not
    /// overwrite real wall-time history.
    pub fn mark_completed_quiet(&mut self, rule: &str) {
        self.completed_rules.insert(rule.to_string());
        self.failed_rules.remove(rule);
        self.clear_unsettled_markers(rule);
    }

    /// Mark a rule as failed.
    pub fn mark_failed(&mut self, rule: &str) {
        self.failed_rules.insert(rule.to_string());
        self.completed_rules.remove(rule);
        self.clear_unsettled_markers(rule);
    }

    /// Persist execution detail for reporting (issue #83 WS2): the exit
    /// code and expanded command that actually ran, plus a bounded excerpt
    /// of each output stream. Call at completion/failure time, before the
    /// corresponding `mark_completed`/`mark_failed`. `tails` carries the
    /// inline-excerpt cap, the full-tail (sidecar) cap, and the run workdir
    /// the sidecars are written under (issue #1520 OPT-02).
    ///
    /// The inline excerpt is at most `tails.excerpt_bytes` per stream (first
    /// half + last half — see
    /// [`crate::executor::rule_logs::excerpt_tail`]); when the full capped
    /// tail (at most `tails.full_bytes`, the historical
    /// `OXO_FLOW_OUTPUT_TAIL_BYTES` contract) carries more than the
    /// excerpt, it is written ONCE to a per-run sidecar under
    /// `.oxo-flow/rule-logs/` and referenced from the record. Sidecar
    /// writes are diagnostic-only: staged but not fsynced, best-effort — a
    /// failure simply leaves no sidecar reference and the excerpt stands.
    ///
    /// Also persists the attempt's normalized resource measurements (issue
    /// #1371) into `resource_usage` — the one collection point both the
    /// local executor and the cluster driver flow through, so a failed
    /// rule's CPU/I-O/wait/source survive even though it has no benchmark
    /// record — and maintains the skip marker: a skip attempt marks the
    /// rule, any real attempt clears the marker.
    ///
    /// Every TERMINAL attempt owns `resource_usage` (issue #1445 L1). A
    /// terminal record with no measurements replaces an entry preserved from
    /// an EARLIER invocation (the CLI's pre-spawn/staging/security failure
    /// path builds `JobRecord { resources: None }`) with an explicit
    /// unknown/source-only record instead of leaving that attempt's
    /// values behind: the ledger reported its CPU/RSS/source as this
    /// attempt's, and cost accrual priced them. A measurement recorded by
    /// THIS invocation is never discarded by a later unmeasured terminal
    /// record (the post-completion re-entry/output_pattern bookkeeping
    /// failure): the work really happened here. Unknown is never zero — and
    /// never a stale number either.
    pub fn record_run(&mut self, record: &JobRecord, tails: &TailCapture) {
        match record.status {
            crate::executor::JobStatus::Skipped => {
                self.record_skipped_attempt(
                    &record.rule,
                    record.skip_reason.as_deref().unwrap_or("skipped"),
                );
                // A skip is not an attempt: a measurement the record carries
                // is still persisted, but an earlier attempt's entry stays
                // for history — the ledger's skip marker suppresses it for
                // this run.
                if let Some(usage) = &record.resources {
                    self.resource_usage
                        .insert(record.rule.clone(), usage.clone());
                }
                // A skip is a terminal skip verdict (issue #1630): clear the
                // transient in-flight/interrupted state (and resolve a
                // nonterminal rule_runs record) while RETAINING the durable
                // rerun requirement if the rule had unsettled evidence, so
                // its partial outputs still re-execute when it is eligible.
                self.resolve_unsettled_skip(
                    &record.rule,
                    record.skip_reason.as_deref().unwrap_or("skipped"),
                );
            }
            // Only a TERMINAL attempt proves this invocation executed the
            // rule. The cluster path persists a `Running` placeholder at
            // submit time; clearing the marker there would let a crashed
            // invocation present the previous run's metrics as its own.
            crate::executor::JobStatus::Success
            | crate::executor::JobStatus::Failed
            | crate::executor::JobStatus::Cancelled
            | crate::executor::JobStatus::TimedOut => {
                // A terminal attempt clears the in-flight and interrupted
                // markers (issue #1630) — every terminal verdict resolves the
                // crash evidence, including abort-collateral cancellations
                // recorded here without a mark_failed().
                self.clear_unsettled_markers(&record.rule);
                // Was this rule's recorded state preserved from an earlier
                // invocation? `begin_execution_pass` marks every previously
                // recorded rule; a terminal attempt of THIS invocation
                // clears the mark.
                let was_preserved = self.skipped_attempts.remove(&record.rule).is_some();
                match &record.resources {
                    Some(usage) => {
                        self.resource_usage
                            .insert(record.rule.clone(), usage.clone());
                    }
                    // The attempt measured nothing and the entry (if any)
                    // belongs to an earlier invocation or does not exist:
                    // replace it with an explicit unknown record. The
                    // pre-spawn failure path is the common case; cancelled
                    // attempts the sampler never observed and legacy
                    // entries take the same route.
                    None if was_preserved || !self.resource_usage.contains_key(&record.rule) => {
                        self.resource_usage.insert(
                            record.rule.clone(),
                            ResourceUsage::source_only(ResourceSource::unknown(
                                "the latest terminal record carried no resource measurement (the \
                                 attempt never spawned, the collector's values were not attached, \
                                 or none observed it); measurements from an earlier attempt are \
                                 not this attempt's",
                            )),
                        );
                    }
                    // This invocation already recorded the rule's
                    // measurements (the executor's Success record) and a
                    // LATER terminal record for the same rule carries none —
                    // the CLI's post-completion re-entry / output_pattern
                    // bookkeeping failure. Keeping the measurement is the
                    // truth: this run performed and observed the work, and
                    // discarding it would drop real CPU/RSS/I-O from the
                    // ledger and turn cost accrual unknown.
                    None => {}
                }
            }
            crate::executor::JobStatus::Pending | crate::executor::JobStatus::Running => {
                // Submit-time placeholders carry no measurement; a live
                // observation the record does carry is persisted.
                if let Some(usage) = &record.resources {
                    self.resource_usage
                        .insert(record.rule.clone(), usage.clone());
                }
            }
        }
        let tails_text = crate::executor::rule_logs::capture_tails(record, tails);
        // Preserve the submission-time placement decision across the
        // terminal record update (issue #1663): the cluster path folds the
        // same terminal record twice (settle hook + post-run loop), so a
        // same-attempt re-fold keeps the placement, while a later local or
        // non-placed attempt must not inherit an old cluster placement.
        let new_status = record.status.to_string();
        let previous_placement = self.rule_runs.get(&record.rule).and_then(|run| {
            let in_flight = run
                .status
                .as_deref()
                .is_none_or(|status| matches!(status, "pending" | "running"));
            let same_attempt = run.status.as_deref() == Some(new_status.as_str())
                && run.started_at == record.started_at
                && run.finished_at == record.finished_at;
            (in_flight || same_attempt)
                .then(|| run.placement.clone())
                .flatten()
        });
        self.rule_runs.insert(
            record.rule.clone(),
            RuleRunRecord {
                exit_code: record.exit_code,
                started_at: record.started_at,
                finished_at: record.finished_at,
                command: record.command.clone(),
                stderr_tail: tails_text.stderr_excerpt,
                stdout_tail: tails_text.stdout_excerpt,
                stderr_tail_sidecar: tails_text.stderr_sidecar,
                stderr_tail_sidecar_bytes: tails_text.stderr_sidecar_bytes,
                stdout_tail_sidecar: tails_text.stdout_sidecar,
                stdout_tail_sidecar_bytes: tails_text.stdout_sidecar_bytes,
                caption: record.caption.clone(),
                status: Some(record.status.to_string()),
                skip_reason: record.skip_reason.clone(),
                signal: record.signal,
                selected_backend: record.selected_backend.clone(),
                placement: previous_placement,
            },
        );
    }

    /// Demote a recorded failure to a cancellation when the only evidence
    /// is a signal death with no exit code (issue #498): during a fail-fast
    /// abort, siblings killed by the process-tree signal used to be counted
    /// as self-caused failures because their closures completed their
    /// bookkeeping before the abort's reconciliation ran. Removes the rule
    /// from `failed_rules` and re-records the run as cancelled, preserving
    /// the command and stderr tail for the audit trail. Returns `false`
    /// (no-op) for rules without pure signal-death evidence — a genuine
    /// failure keeps its record.
    pub fn demote_failed_to_cancelled(&mut self, rule: &str, skip_reason: String) -> bool {
        let is_signal_death = self.failed_rules.contains(rule)
            && self
                .rule_runs
                .get(rule)
                .is_some_and(|r| r.exit_code.is_none() && r.signal.is_some());
        if !is_signal_death {
            return false;
        }
        self.failed_rules.remove(rule);
        self.clear_unsettled_markers(rule);
        if let Some(existing) = self.rule_runs.get(rule) {
            let command = existing.command.clone();
            let stderr_tail = existing.stderr_tail.clone();
            let stdout_tail = existing.stdout_tail.clone();
            let stderr_tail_sidecar = existing.stderr_tail_sidecar.clone();
            let stderr_tail_sidecar_bytes = existing.stderr_tail_sidecar_bytes;
            let stdout_tail_sidecar = existing.stdout_tail_sidecar.clone();
            let stdout_tail_sidecar_bytes = existing.stdout_tail_sidecar_bytes;
            let caption = existing.caption.clone();
            let signal = existing.signal;
            let started_at = existing.started_at;
            let finished_at = existing.finished_at;
            let selected_backend = existing.selected_backend.clone();
            let placement = existing.placement.clone();
            self.rule_runs.insert(
                rule.to_string(),
                RuleRunRecord {
                    exit_code: None,
                    started_at,
                    finished_at,
                    command,
                    stderr_tail,
                    stdout_tail,
                    stderr_tail_sidecar,
                    stderr_tail_sidecar_bytes,
                    stdout_tail_sidecar,
                    stdout_tail_sidecar_bytes,
                    caption,
                    status: Some(crate::executor::JobStatus::Cancelled.to_string()),
                    skip_reason: Some(skip_reason),
                    signal,
                    selected_backend,
                    placement,
                },
            );
        }
        true
    }

    /// Returns `true` if the rule finished successfully.
    pub fn is_completed(&self, rule: &str) -> bool {
        self.completed_rules.contains(rule)
    }

    /// Whether the rule's last recorded execution attempt ended without a
    /// terminal verdict, or its outputs remain vetoed until re-execution:
    /// the scheduler-backed paths persist a `running`/`pending` record at
    /// submit time (issue #1083), a restart converts a stale spawn-time
    /// `running` mark into `interrupted_rules` (issue #1630), or a terminal
    /// skip/prune moved that evidence into the durable `rerun_required` veto
    /// (issue #1630 re-review).
    ///
    /// Deliberately excludes the live spawn-time `running` set: the local
    /// scheduler marks a rule running immediately before dispatching it, and
    /// the executor's freshness gate must still allow normal up-to-date
    /// skipping for that live rule. Only the load-time conversion
    /// (`take_stale_running_markers`) turns a *stale* running mark into
    /// interruption evidence.
    ///
    /// A rule in this state may have written part of its declared outputs
    /// before the process died. Completion must therefore never be inferred
    /// from output existence: the restart has to re-queue it (and invalidate
    /// its completed downstream). Terminal failures stay out — `failed` is an
    /// answer, just not a successful one, and `--resume-failed` governs those.
    pub fn was_interrupted(&self, rule: &str) -> bool {
        self.interrupted_rules.contains(rule)
            || self.rerun_required.contains(rule)
            || matches!(
                self.rule_runs.get(rule).and_then(|r| r.status.as_deref()),
                Some("running") | Some("pending")
            )
    }

    /// Returns `true` if the rule should be skipped (i.e., it already completed).
    pub fn should_skip(&self, rule: &str) -> bool {
        self.is_completed(rule)
    }

    /// Deserialize a checkpoint state from a JSON string.
    #[must_use = "deserialization returns a Result that must be used"]
    pub fn from_json(json: &str) -> Result<Self> {
        serde_json::from_str(json).map_err(|e| OxoFlowError::Checkpoint {
            message: format!("failed to deserialize checkpoint: {e}"),
            path: None,
        })
    }

    /// Serialize the checkpoint state to a JSON string.
    #[must_use = "serialization returns a Result that must be used"]
    pub fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).map_err(|e| OxoFlowError::Config {
            message: format!("failed to serialize checkpoint: {e}"),
        })
    }

    /// Serialize the checkpoint state to compact JSON bytes — the on-disk
    /// save format (issue #1520 OPT-03, stage 1). Same schema as
    /// [`Self::to_json`]: the pretty printer stays on the textual/debug
    /// surfaces (`to_json`, the fixture builders), while every staged save
    /// writes the compact form. A whole-state save's byte volume is the
    /// OPT-03 target and pretty-printing whitespace is pure write
    /// amplification — measured on the OPT-01 host, compact JSON is roughly
    /// 40% smaller per save with no schema change (serde still round-trips
    /// both).
    pub fn to_writer_bytes(&self) -> Result<Vec<u8>> {
        let mut buf = Vec::with_capacity(4096);
        serde_json::to_writer(&mut buf, self).map_err(|e| OxoFlowError::Config {
            message: format!("failed to serialize checkpoint: {e}"),
        })?;
        Ok(buf)
    }

    /// Stage one durable save of the CURRENT state: serialize compact bytes,
    /// claim a sequence number, and consume the dirty counter. MUST be called
    /// while holding the checkpoint mutex — the sequence order is the
    /// mutation order, and that is what makes the durable file monotonic
    /// (issue #1520 OPT-03 stage 1). The returned ticket performs the actual
    /// write OUTSIDE the mutex via [`SaveTicket::commit`]; drop nothing — a
    /// ticket that is neither committed nor explicitly cancelled restores the
    /// dirty counter on Drop so the debounced flush (stage 2) still sees the
    /// mutations.
    ///
    /// Snapshot the bytes under the guard, drop the guard, then commit: the
    /// write/fsync no longer serializes every other rule's bookkeeping behind
    /// disk latency.
    pub fn stage_save(&self, path: &Path) -> Result<SaveTicket> {
        let bytes = self.to_writer_bytes()?;
        let seq = self
            .save_channel
            .issue_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let dirty_taken = self
            .save_channel
            .dirty
            .swap(0, std::sync::atomic::Ordering::Relaxed);
        Ok(SaveTicket {
            channel: std::sync::Arc::clone(&self.save_channel),
            path: path.to_path_buf(),
            bytes,
            seq,
            dirty_taken,
            committed: false,
        })
    }

    /// Record that state mutated in memory without a save (the debounced
    /// terminal records of OPT-03 stage 2). The run loop's dispatch-batch
    /// save, the debounced flush, and the final settle save persist these
    /// mutations; a lost terminal write costs re-execution on resume (the
    /// existing contract), which is exactly what the debounce buys.
    pub fn mark_dirty(&self) {
        self.save_channel
            .dirty
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Mutations staged since the last snapshot (`mark_dirty` minus what an
    /// issued ticket consumed). Non-zero means the durable file is behind
    /// memory and a flush is owed.
    pub fn dirty_count(&self) -> usize {
        self.save_channel
            .dirty
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Blocking-pool variant of [`Self::save_to_file`] (#527): every rule
    /// completion serializes and fsyncs the whole checkpoint — the write +
    /// two fsyncs belong on the blocking pool, not a runtime worker.
    /// Call it while holding the checkpoint mutex; `&self` stays borrowed,
    /// the serialized bytes move to the pool.
    ///
    /// OPT-03 (issue #1520): the save is COMPACT (see
    /// [`Self::to_writer_bytes`]) and ordered through the run's single
    /// [`SaveChannel`]. Note this convenience still spans the caller's
    /// checkpoint-mutex guard across the write — hot paths stage with
    /// [`Self::stage_save`], drop the guard, and commit, so rule bookkeeping
    /// never queues behind another save's disk I/O.
    ///
    /// The staged file carries a per-call unique suffix instead of a fixed
    /// `.tmp` name: a concurrent writer (e.g. a rule task orphaned by
    /// `abort_all()` whose save future was dropped mid-`await` — the spawned
    /// blocking task still runs to completion) would otherwise rename/delete
    /// a sibling save's staged file out from under it, surfacing as an
    /// intermittent `No such file or directory` on the abort path.
    pub async fn save_to_file_async(&self, path: &Path) -> Result<()> {
        self.stage_save(path)?.commit().await
    }

    /// Synchronous save, compact format (OPT-03). Participates in the
    /// channel's sequence/durable bookkeeping (it holds the checkpoint
    /// mutex, so its snapshot cannot interleave with a staged one) WITHOUT
    /// taking the channel's write lock.
    ///
    /// CALL-GRAPH CONSTRAINT (do not casually violate): the durable-sequence
    /// skip rule only neutralizes tickets that START after `durable_seq`
    /// advances — a ticket already past its check and inside its rename is
    /// unconditional. This sync path is therefore only regression-safe
    /// because no caller may save here while a staged commit can be in
    /// flight: every staged commit lives in the scheduler loop body and is
    /// awaited before the loop proceeds, and the one concurrent sync caller
    /// (the signal handler's select arm) cannot overlap that await. Adding
    /// a save outside the dispatch loop requires either taking the write
    /// lock or re-proving this property.
    pub fn save_to_file(&self, path: &Path) -> Result<()> {
        let bytes = self.to_writer_bytes()?;
        let seq = self
            .save_channel
            .issue_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let tmp_path = unique_staged_path(path);
        let res = write_checkpoint_staged(&bytes, path, &tmp_path);
        if res.is_ok() {
            self.save_channel
                .durable_seq
                .fetch_max(seq, std::sync::atomic::Ordering::Relaxed);
        }
        res
    }

    /// Load checkpoint state from a file.
    ///
    /// A stat-first gate (issue #1520 OPT-05) runs before any read. Every
    /// failure is a typed [`OxoFlowError::Checkpoint`] (issue #1844) so a
    /// consumer can tell a checkpoint problem from a workflow config/parse
    /// error:
    ///
    /// - A path that does not exist keeps the historical contract — the read
    ///   fails.
    /// - A path that exists but is **not a regular file** (FIFO, socket,
    ///   device, directory) is rejected with a typed error *without opening
    ///   it*: `File::open` on a writer-less FIFO blocks forever, which is the
    ///   FIFO-hang family #695/#706/#713/#714/#735. The regular-file test is
    ///   the same `Metadata::is_file` predicate
    ///   [`crate::result::is_regular_file`] applies, applied to the one stat
    ///   this gate already took. A file swapped in between the stat and the
    ///   open is the documented residual of every stat-then-open reader in
    ///   this family (see the sampler's per-tick gate note).
    /// - A regular file larger than the read-side cap is rejected. The cap
    ///   defaults to [`DEFAULT_CHECKPOINT_MAX_BYTES`] (64 MiB since OPT-02;
    ///   256 MiB before) and is
    ///   overridable with the `OXO_FLOW_CHECKPOINT_MAX_BYTES` environment
    ///   variable ([`CHECKPOINT_MAX_BYTES_ENV`]).
    pub fn load_from_file(path: &Path) -> Result<Self> {
        Self::load_from_file_with_policy(
            path,
            checkpoint_max_bytes_from_env(),
            CheckpointReadPolicy::FollowSymlinks,
        )
    }

    /// [`Self::load_from_file`] with a terminal-symlink refusal (issue #1520
    /// third delta). The web server reads checkpoints out of tenant-writable
    /// run workdirs and must not follow a planted `checkpoint.json` symlink
    /// (it would surface another run's data to the requesting owner). The
    /// CLI keeps [`Self::load_from_file`]'s historical following semantics —
    /// ordinary user input may legitimately be symlinked.
    pub fn load_from_file_nofollow(path: &Path) -> Result<Self> {
        Self::load_from_file_with_policy(
            path,
            checkpoint_max_bytes_from_env(),
            CheckpointReadPolicy::RefuseSymlinks,
        )
    }

    /// [`Self::load_from_file`] with an explicit size cap. The cap is a
    /// parameter (rather than only an env read) so tests can exercise the
    /// oversized-rejection path without a multi-hundred-megabyte fixture and
    /// without mutating the process environment.
    #[cfg(test)]
    fn load_from_file_with_cap(path: &Path, max_bytes: u64) -> Result<Self> {
        Self::load_from_file_with_policy(path, max_bytes, CheckpointReadPolicy::FollowSymlinks)
    }

    /// The read policy is a caller-supplied parameter rather than a global
    /// switch: the web server passes [`CheckpointReadPolicy::RefuseSymlinks`],
    /// the CLI leaves the default.
    fn load_from_file_with_policy(
        path: &Path,
        max_bytes: u64,
        policy: CheckpointReadPolicy,
    ) -> Result<Self> {
        // Stat before opening. A metadata error means "missing / unreadable"
        // and preserves the historical read-failure path; a successful stat
        // of a non-regular file is an explicit rejection (read never
        // happens). One stat serves both the regular-file predicate and the
        // size check.
        let stat = match policy {
            CheckpointReadPolicy::FollowSymlinks => std::fs::metadata(path),
            CheckpointReadPolicy::RefuseSymlinks => std::fs::symlink_metadata(path),
        };
        match stat {
            Err(_) => {}
            Ok(meta)
                if policy == CheckpointReadPolicy::RefuseSymlinks
                    && meta.file_type().is_symlink() =>
            {
                tracing::error!(
                    path = %path.display(),
                    "refusing to read a symlinked checkpoint path (the web server reads a tenant-writable workdir)"
                );
                return Err(OxoFlowError::Checkpoint {
                    message: format!(
                        "checkpoint path {} is a symlink; refusing to read it through the \
                         link (tenant-writable workdir)",
                        path.display()
                    ),
                    path: Some(path.to_path_buf()),
                });
            }
            Ok(meta) if !meta.is_file() => {
                tracing::error!(
                    path = %path.display(),
                    "refusing to read a non-regular checkpoint path (FIFO/socket/device can block forever)"
                );
                return Err(OxoFlowError::Checkpoint {
                    message: format!(
                        "checkpoint path {} is not a regular file; refusing to read \
                         (FIFO/socket/device can block forever)",
                        path.display()
                    ),
                    path: Some(path.to_path_buf()),
                });
            }
            Ok(meta) => {
                let size = meta.len();
                if size > max_bytes {
                    tracing::error!(
                        path = %path.display(),
                        size_bytes = size,
                        cap_bytes = max_bytes,
                        "refusing to read an oversized checkpoint file"
                    );
                    return Err(OxoFlowError::Checkpoint {
                        message: format!(
                            "checkpoint file {} is {size} bytes, which exceeds the {max_bytes}-byte \
                             read cap; raise or clear {CHECKPOINT_MAX_BYTES_ENV} to allow larger \
                             checkpoints",
                            path.display()
                        ),
                        path: Some(path.to_path_buf()),
                    });
                }
            }
        }
        let json = match policy {
            CheckpointReadPolicy::FollowSymlinks => {
                std::fs::read_to_string(path).map_err(|e| OxoFlowError::Checkpoint {
                    message: format!("failed to read checkpoint from {}: {e}", path.display()),
                    path: Some(path.to_path_buf()),
                })?
            }
            CheckpointReadPolicy::RefuseSymlinks => {
                use std::io::Read as _;
                let mut text = String::new();
                crate::result::open_read_nofollow(path)
                    .and_then(|mut file| file.read_to_string(&mut text))
                    .map(|_| text)
                    .map_err(|e| OxoFlowError::Checkpoint {
                        message: format!("failed to read checkpoint from {}: {e}", path.display()),
                        path: Some(path.to_path_buf()),
                    })?
            }
        };
        if json.trim().is_empty() {
            return Ok(Self::default());
        }
        // The same `serde_json` decode as `from_json`, with the path named
        // in the message and the typed error (issue #1844) so a consumer
        // can tell a checkpoint failure from a workflow parse error.
        serde_json::from_str(&json).map_err(|e| OxoFlowError::Checkpoint {
            message: format!(
                "failed to deserialize checkpoint from {}: {e}",
                path.display()
            ),
            path: Some(path.to_path_buf()),
        })
    }

    /// Returns the default checkpoint file path for a workflow.
    pub fn default_path(workdir: &Path) -> std::path::PathBuf {
        workdir.join(".oxo-flow").join("checkpoint.json")
    }

    /// Generate Prometheus-style text metrics from checkpoint state.
    ///
    /// Returns metrics in the Prometheus text exposition format suitable
    /// for scraping by Prometheus or compatible monitoring tools.
    pub fn to_prometheus_metrics(&self) -> String {
        let mut output = String::new();

        output.push_str(
            "# HELP oxo_flow_rules_completed_total Number of rules completed successfully.\n",
        );
        output.push_str("# TYPE oxo_flow_rules_completed_total counter\n");
        output.push_str(&format!(
            "oxo_flow_rules_completed_total {}\n",
            self.completed_rules.len()
        ));

        output.push_str("# HELP oxo_flow_rules_failed_total Number of rules that failed.\n");
        output.push_str("# TYPE oxo_flow_rules_failed_total counter\n");
        output.push_str(&format!(
            "oxo_flow_rules_failed_total {}\n",
            self.failed_rules.len()
        ));

        output.push_str("# HELP oxo_flow_rule_duration_seconds Wall-clock time per rule.\n");
        output.push_str("# TYPE oxo_flow_rule_duration_seconds gauge\n");
        let measured: Vec<(&String, f64)> = self
            .benchmarks
            .iter()
            .filter(|(_, b)| !b.is_synthetic_up_to_date())
            .map(|(rule, b)| (rule, b.wall_time_secs))
            .collect();
        for (rule, wall_time_secs) in &measured {
            output.push_str(&format!(
                "oxo_flow_rule_duration_seconds{{rule=\"{}\"}} {:.3}\n",
                rule, wall_time_secs
            ));
        }

        if !measured.is_empty() {
            // An empty f64 sum is -0.0; report a computed zero as 0.0.
            let total_time: f64 = measured.iter().map(|(_, secs)| secs).sum();
            let total_time = if total_time == 0.0 { 0.0 } else { total_time };
            output.push_str("# HELP oxo_flow_total_duration_seconds Total execution time.\n");
            output.push_str("# TYPE oxo_flow_total_duration_seconds gauge\n");
            output.push_str(&format!(
                "oxo_flow_total_duration_seconds {:.3}\n",
                total_time
            ));
        }

        output
    }
}

impl Default for CheckpointState {
    fn default() -> Self {
        Self::new()
    }
}

/// Merge a checkpoint's `checksums` and `cleaned_checksums` maps into one
/// `{path: value}` map for diffing, cleaned entries winning on collision.
///
/// This is the SINGLE shared implementation of the issue #315 F2 merge:
/// `report --diff` (via [`CheckpointState::merged_checksums`]) and
/// `provenance diff` (issue #1320) both call it, so the two surfaces can
/// never disagree on the same input pair. A chunk moved into the cleaned
/// bucket is a bookkeeping change, not a file change — and a diff against a
/// legacy checkpoint whose chunks still sit under `checksums` must not report
/// the artifact as a spurious add/remove. Annotating the cleaned value with a
/// `" (cleaned by design)"` suffix makes such a mixed pair classify as a
/// `changed`/`differing` artifact instead of silently matching.
pub fn merge_recorded_checksums(
    checksums: &BTreeMap<String, String>,
    cleaned_checksums: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut merged = checksums.clone();
    for (path, sha) in cleaned_checksums {
        merged.insert(path.clone(), format!("{sha} (cleaned by design)"));
    }
    merged
}

/// Returns `true` if `source` is newer than `target` (Make-style freshness check).
///
/// If either file does not exist or its metadata cannot be read, returns `false`.
pub fn file_is_newer(source: &Path, target: &Path) -> bool {
    let source_modified = match std::fs::metadata(source).and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return false,
    };
    let target_modified = match std::fs::metadata(target).and_then(|m| m.modified()) {
        Ok(t) => t,
        Err(_) => return false,
    };
    source_modified > target_modified
}

/// Compute a checksum of a file for integrity and non-determinism detection.
///
/// Uses SHA-256 for clinical-grade integrity verification.
///
/// Returns the hex-encoded SHA-256 hash string prefixed with "sha256:",
/// or an error if the file cannot be read.
pub fn compute_file_checksum(path: &Path) -> Result<String> {
    hash_file_with_algorithm(path, OutputChecksumAlgorithm::Sha256)
}

/// Override-aware workflow fingerprint (issue #1350): `sha256:<hex>` over
/// the canonical JSON of the raw workflow content digest combined with the
/// engine's resolved config snapshot.
///
/// The raw digest alone cannot tell two runs of the same file apart when
/// they were invoked with different `--arg KEY=VALUE` overrides — it hashes
/// bytes, not the resolved workflow. This fingerprint hashes the identity
/// the engine ALREADY canonicalizes for config-change invalidation: the
/// [`CheckpointState::config_snapshot`] map (post-CLI-override, post-
/// profile, post-defaults, post-expansion; engine-injected keys excluded;
/// sensitive values stored as digests, never plaintext). Callers pass that
/// map as recorded — the fingerprint deliberately derives from the same
/// structure instead of building a second expansion (expand before
/// deriving; reuse, never retype).
///
/// Serialization is order-independent by construction: the snapshot is a
/// `BTreeMap`, and `serde_json` emits its entries in sorted key order, so
/// the same resolved state always hashes to the same digest regardless of
/// insertion order. The `format` tag versions the canonical form, letting a
/// future change to the snapshot shape coexist with old checkpoints.
///
/// `metadata_digest` (issue #1368) folds the canonical metadata contract
/// into the identity: the config snapshot covers `[config]` values only, so
/// without it two runs whose metadata rows differ would share a resolved
/// hash. The field is omitted when there is no metadata contract, keeping
/// the digest of metadata-free workflows byte-identical to earlier
/// releases.
pub fn compute_workflow_resolved_hash(
    workflow_content_hash: &str,
    config_snapshot: &BTreeMap<String, String>,
    metadata_digest: Option<&str>,
) -> String {
    compute_workflow_resolved_hash_with_lock(
        workflow_content_hash,
        config_snapshot,
        metadata_digest,
        None,
    )
}

/// [`compute_workflow_resolved_hash`] with the verified workflow-lock digest
/// folded into the identity (issue #1399).
///
/// The lock digest is included **only when a lock is in effect** — a run
/// under `--locked` / `[engine] locked = true` that verified the lock. The
/// field is omitted otherwise, so every legacy run's `workflow_resolved_hash`
/// is byte-identical to earlier releases and the lock's own stored
/// `workflow.resolved_hash` (computed WITHOUT the digest, since it cannot
/// contain itself) remains the value verification compares.
pub fn compute_workflow_resolved_hash_with_lock(
    workflow_content_hash: &str,
    config_snapshot: &BTreeMap<String, String>,
    metadata_digest: Option<&str>,
    lock_digest: Option<&str>,
) -> String {
    #[derive(serde::Serialize)]
    struct ResolvedWorkflowIdentity<'a> {
        format: &'static str,
        workflow_content_hash: &'a str,
        config_snapshot: &'a BTreeMap<String, String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        metadata_digest: Option<&'a str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        lock_digest: Option<&'a str>,
    }
    let identity = ResolvedWorkflowIdentity {
        format: "oxo-flow.resolved-workflow/v1",
        workflow_content_hash,
        config_snapshot,
        metadata_digest,
        lock_digest,
    };
    let canonical = serde_json::to_vec(&identity)
        .expect("serializing the resolved-workflow identity cannot fail");
    use sha2::Digest;
    format!("sha256:{}", hex::encode(sha2::Sha256::digest(&canonical)))
}

/// The digest algorithm a rule's outputs are checksummed with (issue #1013
/// E6): the per-rule `checksum` field opts individual rules into recorded
/// output integrity, and verification must recompute with the SAME
/// algorithm the record used — a sha256 recompute can never equal an md5
/// record, so the algorithm travels inside the recorded value's prefix
/// (`"sha256:<hex>"` / `"md5:<hex>"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputChecksumAlgorithm {
    Sha256,
    Md5,
}

impl OutputChecksumAlgorithm {
    /// Parse a rule-level `checksum = "…"` spec. Exact lowercase spellings
    /// as documented (workflow-format.md); anything else is rejected at
    /// parse time — this constructor stays total for the caller that wants
    /// to attach rule context to the error.
    pub fn from_rule_spec(spec: &str) -> Option<Self> {
        match spec.trim().to_ascii_lowercase().as_str() {
            "sha256" => Some(Self::Sha256),
            "md5" => Some(Self::Md5),
            _ => None,
        }
    }

    /// Parse the algorithm of an already-recorded value from its
    /// `"algo:hex"` prefix. Unknown or missing prefixes return `None` —
    /// verification degrades (never fails) on records it cannot interpret.
    pub fn from_recorded_prefix(recorded: &str) -> Option<Self> {
        let (algo, _) = recorded.split_once(':')?;
        Self::from_rule_spec(algo)
    }

    /// The prefix every recorded value of this algorithm carries.
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Sha256 => "sha256",
            Self::Md5 => "md5",
        }
    }
}

/// Streaming checksum read buffer size (64KB — avoids loading entire files
/// into memory; BAM/FASTQ can be >100GB).
const CHECKSUM_READ_BUFFER_BYTES: usize = 65536;

/// Open `path` for checksumming after the stat-first regular-file gate.
///
/// Refuses special files before opening: `File::open` on a writer-less FIFO
/// blocks forever (seen with STAR's leftover `tmp.fifo.read*` under
/// `.oxo-flow/tmp/` after a killed run, issue #695), and sockets / char
/// devices have no meaningful content checksum. Shared by the file checksum
/// path and the per-pass environment-spec digest cache (issue #1611), and is
/// the injectable seam tests wrap to count actual opens.
pub(crate) fn open_buffered_file_for_checksum(
    path: &Path,
) -> Result<std::io::BufReader<std::fs::File>> {
    let md = std::fs::metadata(path).map_err(|e| OxoFlowError::Execution {
        rule: String::new(),
        message: format!("failed to stat {} for checksum: {e}", path.display()),
    })?;
    if !md.is_file() {
        return Err(OxoFlowError::Execution {
            rule: String::new(),
            message: format!("cannot checksum {}: not a regular file", path.display()),
        });
    }

    let file = std::fs::File::open(path).map_err(|e| OxoFlowError::Execution {
        rule: String::new(),
        message: format!("failed to open {} for checksum: {e}", path.display()),
    })?;
    Ok(std::io::BufReader::with_capacity(
        CHECKSUM_READ_BUFFER_BYTES,
        file,
    ))
}

/// Hash every byte read from `reader` with `algorithm`, returning
/// `"<algo>:<hex>"`.
///
/// `observe` receives each chunk exactly as it is hashed (the environment
/// spec cache parses a conda/mamba YAML `name:` from the same streaming
/// pass, issue #1611). Read errors are returned as `io::Error`; callers map
/// them with their own path context.
pub(crate) fn hash_reader_with_algorithm<R: std::io::Read>(
    mut reader: R,
    algorithm: OutputChecksumAlgorithm,
    mut observe: impl FnMut(&[u8]),
) -> std::io::Result<String> {
    // Streaming hash with 64KB buffer — avoids loading entire file into memory.
    // Critical for large bioinformatics files (BAM, FASTQ can be >100GB).
    let mut buffer = [0u8; CHECKSUM_READ_BUFFER_BYTES];
    let hash_hex = match algorithm {
        OutputChecksumAlgorithm::Sha256 => {
            use sha2::Digest;
            let mut hasher = sha2::Sha256::new();
            loop {
                let n = reader.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buffer[..n]);
                observe(&buffer[..n]);
            }
            hex::encode(hasher.finalize())
        }
        OutputChecksumAlgorithm::Md5 => {
            use md5::Digest;
            let mut hasher = md5::Md5::new();
            loop {
                let n = reader.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buffer[..n]);
                observe(&buffer[..n]);
            }
            hex::encode(hasher.finalize())
        }
    };
    Ok(format!("{}:{}", algorithm.prefix(), hash_hex))
}

/// Hash a regular file with the requested algorithm, returning
/// `"<algo>:<hex>"`. Streaming with a 64KB buffer — avoids loading entire
/// files into memory (BAM, FASTQ can be >100GB).
///
/// Refuses special files before opening: `File::open` on a writer-less
/// FIFO blocks forever (seen with STAR's leftover `tmp.fifo.read*`
/// under `.oxo-flow/tmp/` after a killed run, issue #695), and sockets /
/// char devices have no meaningful content checksum.
pub fn hash_file_with_algorithm(path: &Path, algorithm: OutputChecksumAlgorithm) -> Result<String> {
    let reader = open_buffered_file_for_checksum(path)?;
    hash_reader_with_algorithm(reader, algorithm, |_| {}).map_err(|e| OxoFlowError::Execution {
        rule: String::new(),
        message: format!("failed to read {} for checksum: {e}", path.display()),
    })
}

/// mtime in nanoseconds since the UNIX epoch, for change detection.
///
/// Shared by input manifests (issue #72) and reference fingerprints
/// (issue #97): the two invalidation layers must agree on what counts as
/// "changed". An unreadable mtime degrades to 0 — never an error — and is
/// traced for diagnosis.
pub fn mtime_nanos(md: &std::fs::Metadata) -> i128 {
    match md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
    {
        Some(d) => d.as_nanos() as i128,
        None => {
            tracing::debug!("mtime unavailable for change detection, degrading to 0");
            0
        }
    }
}

/// Content hash for small files, under the shared input-manifest policy:
/// `Some("sha256:…")` when the path is a regular file at most
/// [`MANIFEST_HASH_MAX_BYTES`]; `None` for larger files (guarded by
/// size+mtime), for unreadable files (best-effort degrade, never an
/// error), and for special files — hashing a FIFO would block forever
/// on open (issue #695), so those entries keep the size+mtime policy.
pub fn content_hash_if_small(path: &Path, md: &std::fs::Metadata) -> Option<String> {
    #[cfg(test)]
    MANIFEST_HASH_CALLS.with(|calls| calls.set(calls.get() + 1));
    (md.is_file() && md.len() <= MANIFEST_HASH_MAX_BYTES)
        .then(|| compute_file_checksum(path).ok())
        .flatten()
}

// Test-only counters proving the missing-source resolver never hashes file
// content and walks a filtered directory once (issue #1670).
#[cfg(test)]
thread_local! {
    static MANIFEST_HASH_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INPUT_GLOB_WALK_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn reset_missing_input_instrumentation() {
    MANIFEST_HASH_CALLS.with(|calls| calls.set(0));
    INPUT_GLOB_WALK_CALLS.with(|calls| calls.set(0));
}

#[cfg(test)]
fn manifest_hash_call_count() -> usize {
    MANIFEST_HASH_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
fn input_glob_walk_call_count() -> usize {
    INPUT_GLOB_WALK_CALLS.with(std::cell::Cell::get)
}

/// Same policy as [`content_hash_if_small`], hashed with the caller's
/// algorithm (E6, issue #1013): the freshness gate recomputes a recorded
/// output digest with the algorithm its record declares. Returns the bare
/// hex digest — the caller re-attaches the prefix.
fn content_hash_if_small_with_algorithm(
    path: &Path,
    md: &std::fs::Metadata,
    algorithm: OutputChecksumAlgorithm,
) -> Option<String> {
    (md.is_file() && md.len() <= MANIFEST_HASH_MAX_BYTES)
        .then(|| hash_file_with_algorithm(path, algorithm).ok())
        .flatten()
        .map(|prefixed| match prefixed.split_once(':') {
            Some((_, hex)) => hex.to_owned(),
            None => prefixed,
        })
}

/// Snapshot the file set a rule's inputs resolve to (issue #72).
///
/// Returns `Ok(None)` when the rule has no resolvable inputs: the input list
/// is empty, every pattern still contains an engine wildcard (`{sample}`,
/// `{threads}`, …) after config expansion, or the rule declares
/// `cleanup_chunks` / consumes engine-managed `.oxo-flow/chunks/` files
/// (ephemeral intermediates whose lifecycle the engine already governs).
///
/// Otherwise returns the sorted, deduplicated list of (relative path, size,
/// mtime) entries covering:
///
/// - plain file inputs (one entry each),
/// - literal glob inputs (`*`, `?`, `[`) expanded with `glob`-crate
///   semantics (the same expander used by sample discovery),
/// - `FilePatterns::Dir` inputs — a recursive listing, optionally filtered
///   by the Dir `pattern` glob,
/// - plain paths that resolve to directories (recursive listing).
///
/// Symlinked directories are traversed by recursive glob inputs (and by glob
/// filters) with ancestor-chain canonical-path cycle detection, so distinct
/// aliases are each enumerated while loops terminate; unfiltered `Dir` and
/// plain path inputs record a symlinked directory as a single entry without
/// traversing it.
///
/// Returns `Err` when an input cannot be resolved (missing file/dir,
/// unreadable metadata, invalid glob pattern). Callers treat that as "cannot
/// verify" and invalidate the rule rather than reuse it.
/// Blocking-pool wrapper for [`snapshot_input_manifest`] (#527): the
/// manifest hashes every (small) input file — keep it off the workers.
/// `memo` is the run's in-run content-hash memo (issue #1520 OPT-04): pass
/// `Some` so a producer-hash stat identity resolves without a second read;
/// `None` keeps the always-recompute behavior.
pub async fn snapshot_input_manifest_async(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    resolver: &crate::storage::StorageResolver,
    memo: Option<std::sync::Arc<crate::executor::content_hash_memo::ContentHashMemo>>,
) -> Result<Option<InputManifest>> {
    let owned_rule = rule.clone();
    let rule_name = rule.name.clone();
    let workdir = workdir.to_path_buf();
    let wildcard_values = wildcard_values.clone();
    let resolver = resolver.clone();
    tokio::task::spawn_blocking(move || {
        snapshot_input_manifest(
            &owned_rule,
            &workdir,
            &wildcard_values,
            &resolver,
            memo.as_deref(),
        )
    })
    .await
    .map_err(|e| crate::error::OxoFlowError::Execution {
        rule: rule_name,
        message: format!("input manifest task failed: {e}"),
    })?
}

/// Snapshot a protected tree's file manifest (issue #935): the sorted,
/// deduplicated (relative path, size, mtime, optional content-hash) entry
/// list for every file under `tree`, reusing the exact machinery the rule
/// input manifests use (`insert_manifest_entry` semantics — symlinked
/// files recorded with target stats, symlinked directories as single
/// entries, real directories walked recursively).
///
/// `tree` must already be resolved to an absolute path anchored at the
/// workdir (callers apply the `protected_data_trees` workdir-relative
/// resolution). Returns `Ok(None)` when the tree does not exist yet —
/// adoption is deferred to the first observation where it does, rather
/// than baselining an empty manifest that would flag the tree's eventual
/// population as wholesale drift.
pub fn snapshot_protected_tree(tree: &Path, workdir: &Path) -> Result<Option<InputManifest>> {
    if !tree.exists() {
        return Ok(None);
    }
    let mut entries = std::collections::BTreeMap::new();
    {
        let mut sink = InputEntrySink::Manifest {
            entries: &mut entries,
            memo: None,
        };
        insert_manifest_entry(tree, workdir, &mut sink, true)?;
    }
    Ok(Some(entries.into_values().collect()))
}

/// How one declared input pattern takes part in input tracking: the single
/// classification shared by [`snapshot_input_manifest`],
/// [`all_declared_inputs_tracked`], and [`rendered_input_patterns`], so the
/// walks that snapshot, vouch for, and resolve inputs cannot drift on which
/// patterns the engine leaves out.
enum DeclaredInputClass {
    /// Config-optional input resolved to the empty string (e.g.
    /// `input = ["{config.annotation_gtf}"]` with an empty default for the
    /// download branch). `workdir.join("")` is the workdir root — walking it
    /// would record the ENTIRE workdir (logs, .git, other rules' outputs) as
    /// the rule's input manifest, making every volatile file change
    /// spuriously invalidate the rule and its whole downstream DAG. The
    /// empty pattern contributes nothing and is not a missing file.
    Empty,
    /// Still carries an engine wildcard (`{sample}`, `{threads}`, …) —
    /// expanded per instance before checkpointing, not resolvable here.
    UnresolvedWildcard,
    /// Engine-managed ephemeral chunk intermediate (see `cleanup_chunks`).
    EngineChunks,
    /// Matches an `ancient` declaration: exempt from invalidation (issue #469).
    Ancient,
    /// Remote object resolved through a storage backend, not the workdir.
    Remote(String),
    /// Locally resolvable pattern, config-expanded.
    Local(String),
}

fn classify_declared_input(
    rule: &Rule,
    pattern: &str,
    wildcard_values: &HashMap<String, String>,
) -> DeclaredInputClass {
    let expanded = expand_config_in_path(pattern, wildcard_values);
    if expanded.is_empty() {
        return DeclaredInputClass::Empty;
    }
    if expanded.contains('{') {
        return DeclaredInputClass::UnresolvedWildcard;
    }
    if expanded.starts_with(ENGINE_CHUNKS_PREFIX) {
        return DeclaredInputClass::EngineChunks;
    }
    if input_is_ancient(rule, &expanded, wildcard_values) {
        return DeclaredInputClass::Ancient;
    }
    if crate::storage::StoragePath::parse(&expanded).is_remote() {
        return DeclaredInputClass::Remote(expanded);
    }
    DeclaredInputClass::Local(expanded)
}

/// Record a remote input's manifest entry (issue #78 P2): (scheme, key, size,
/// etag) so the same `manifests_match` path serves local and cloud inputs.
/// An unavailable object is warned and left out, like a skipped entry.
fn record_remote_input(
    entries: &mut std::collections::BTreeMap<String, InputManifestEntry>,
    resolver: &crate::storage::StorageResolver,
    expanded: &str,
) {
    let storage_path = crate::storage::StoragePath::parse(expanded);
    match resolve_remote_stat(resolver, &storage_path) {
        Ok(Some(stat)) => {
            entries.insert(
                expanded.to_string(),
                InputManifestEntry {
                    path: expanded.to_string(),
                    size: stat.size,
                    mtime_nanos: 0,
                    hash: None,
                    remote: Some(RemoteManifestEntry {
                        scheme: match storage_path.scheme {
                            crate::storage::StorageScheme::S3 => "s3",
                            crate::storage::StorageScheme::Gcs => "gs",
                            crate::storage::StorageScheme::Azure => "az",
                            crate::storage::StorageScheme::Local => "local",
                        }
                        .to_string(),
                        key: expanded.to_string(),
                        size: stat.size,
                        etag: stat.etag,
                    }),
                    is_symlink: false,
                    link_target: None,
                },
            );
        }
        Ok(None) => {
            tracing::warn!(input = %expanded, "remote input does not exist at snapshot time; entry skipped");
        }
        Err(e) => {
            tracing::warn!(input = %expanded, error = %e, "remote input metadata unavailable; entry skipped");
        }
    }
}

/// Snapshot the file set a rule's inputs resolve to (issue #72), hashing
/// each small input's content — or reusing the run's memoized hash when
/// `memo` carries the file's exact stat identity (issue #1520 OPT-04).
pub fn snapshot_input_manifest(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    resolver: &crate::storage::StorageResolver,
    memo: Option<&crate::executor::content_hash_memo::ContentHashMemo>,
) -> Result<Option<InputManifest>> {
    if rule.input.is_empty() {
        return Ok(None);
    }
    // Chunk consumers clean their inputs at the end of a successful run —
    // snapshotting them would flag every completed transform as "inputs
    // deleted" on the next run. The engine's own invalidation (upstream
    // re-runs cascade downstream) already governs those intermediates.
    if rule.cleanup_chunks {
        return Ok(None);
    }

    // The Dir variant carries an optional filter glob that to_vec() omits.
    let dir_filter = match &rule.input {
        FilePatterns::Dir { pattern, .. } => pattern
            .as_ref()
            .map(|p| expand_config_in_path(p, wildcard_values)),
        _ => None,
    };

    let mut entries: std::collections::BTreeMap<String, InputManifestEntry> =
        std::collections::BTreeMap::new();
    let mut saw_resolvable = false;
    for pattern in rule.input.to_vec() {
        let expanded = match classify_declared_input(rule, &pattern, wildcard_values) {
            DeclaredInputClass::Empty
            | DeclaredInputClass::UnresolvedWildcard
            | DeclaredInputClass::EngineChunks
            | DeclaredInputClass::Ancient => continue,
            DeclaredInputClass::Remote(expanded) => {
                saw_resolvable = true;
                record_remote_input(&mut entries, resolver, &expanded);
                continue;
            }
            DeclaredInputClass::Local(expanded) => expanded,
        };
        saw_resolvable = true;
        if let Err(e) = collect_pattern_entries(
            &expanded,
            dir_filter.as_deref(),
            matches!(rule.input, FilePatterns::Dir { .. }),
            workdir,
            &mut entries,
            memo,
        ) {
            if rule.optional.is_optional() {
                // Optional rule (`optional = true`/`"any"`, issue #633): a
                // permanently-absent declared input — its producer was never
                // instantiated (input_groups matched no files, or the
                // endedness filter dropped it) — must not poison the whole
                // snapshot. `collect_pattern_entries` stages this input
                // atomically, so a failed pattern contributes no partial
                // entries; earlier inputs stay recorded. Non-optional rules
                // still propagate — a missing required input is genuine
                // invalidation.
                warn_optional_snapshot_absent_once(workdir, &expanded, &e);
                continue;
            }
            if rule.expand_inputs_baked.contains(&expanded) {
                // expand_inputs-baked literal absent by design (issue
                // #757): the producer is gated off under the active
                // config, so the baked path can never exist right now —
                // but a later config flip that produces it must still
                // invalidate. Record the existing subset: the manifest
                // then mismatches when the file set changes, which is
                // exactly the desired invalidation. Hard-erroring here
                // instead forfeited the manifest AND invalidated the
                // completed rule on every subsequent no-op rerun (a
                // 50-producer cascade in the rnaseq fixture).
                tracing::warn!(
                    input = %expanded,
                    "expand_inputs-baked input absent at snapshot time (producer \
                     gated off under the active config?); entry skipped"
                );
                continue;
            }
            return Err(e);
        }
    }

    if !saw_resolvable {
        return Ok(None);
    }
    Ok(Some(entries.into_values().collect()))
}

/// Whether [`snapshot_input_manifest`] covers every declared input of `rule`,
/// so that an equal manifest speaks for all of them. The snapshot leaves out
/// `ancient` inputs, unresolved wildcards, engine-managed chunks, unavailable
/// remote objects, and absent inputs it tolerates; one of those means the
/// manifest cannot vouch for the rule. An input expanded to the empty string
/// contributes nothing and is fine.
#[must_use]
pub fn all_declared_inputs_tracked(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> bool {
    rule.input.to_vec().iter().all(|pattern| {
        match classify_declared_input(rule, pattern, wildcard_values) {
            DeclaredInputClass::Empty => true,
            DeclaredInputClass::Local(expanded) => {
                is_glob_pattern(&expanded) || workdir.join(&expanded).exists()
            }
            DeclaredInputClass::UnresolvedWildcard
            | DeclaredInputClass::EngineChunks
            | DeclaredInputClass::Ancient
            | DeclaredInputClass::Remote(_) => false,
        }
    })
}

/// Resolve a remote object's metadata through the registered backend.
///
/// The snapshot function is synchronous (the preview path calls it from
/// sync code); remote HEAD requests bridge onto the ambient tokio runtime.
/// Local-only workflows never reach this function.
fn resolve_remote_stat(
    resolver: &crate::storage::StorageResolver,
    path: &crate::storage::StoragePath,
) -> Result<Option<crate::storage::RemoteStat>> {
    let backend = match resolver.get_backend(&path.scheme) {
        Some(b) => b.clone(),
        None => {
            return Err(OxoFlowError::Config {
                message: format!("no storage backend registered for scheme '{}'", path.raw),
            });
        }
    };
    backend.head_blocking(path)
}

/// Input patterns (config-expanded) of `rule` that currently fail to
/// resolve, in declaration order. Mirrors [`snapshot_input_manifest`]'s
/// per-pattern walk — same expansion, same skip rules, same traversal/error
/// handling — so callers can tell WHICH inputs are missing: tombstone-aware
/// callers need the exact producers, not just "cannot verify". A patterned
/// `FilePatterns::Dir` with an existing directory but no matching entry is
/// missing; a filter that matches a directory entry (even an empty
/// subdirectory) counts as present consistently with readiness/static checks
/// (issue #1668).
///
/// Metadata-only (issue #1670): the shared walk runs with a presence-only
/// sink, so inputs are never opened, read, or content-hashed here. `run`
/// snapshots the same inputs later in the run, and `dry-run`/validate never
/// need a content digest merely to decide whether a pattern resolves. The
/// declared-`Dir` filter check reuses the same walk's match count instead of
/// walking the directory a second time.
#[must_use]
pub fn missing_input_patterns(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Vec<String> {
    if rule.input.is_empty() || rule.cleanup_chunks {
        return Vec::new();
    }
    let dir_filter = match &rule.input {
        FilePatterns::Dir { pattern, .. } => pattern
            .as_ref()
            .map(|p| expand_config_in_path(p, wildcard_values)),
        _ => None,
    };
    let mut missing = Vec::new();
    let declared_dir = matches!(rule.input, FilePatterns::Dir { .. });
    for expanded in rendered_input_patterns(rule, wildcard_values) {
        let mut sink = InputEntrySink::PresenceOnly;
        let outcome = collect_pattern_entries_into(
            &expanded,
            dir_filter.as_deref(),
            declared_dir,
            workdir,
            &mut sink,
        );
        let is_missing = match outcome {
            Err(_) => true,
            Ok(outcome) => declared_dir && dir_filter.is_some() && !outcome.filter_matched,
        };
        if is_missing {
            missing.push(expanded);
        }
    }
    missing
}

/// Config-expanded input patterns of `rule` that this run must resolve
/// locally, in declaration order — the SAME walk (and skip rules) as
/// [`missing_input_patterns`] but WITHOUT any existence requirement:
/// empty/`{`-residual/`.oxo-flow/chunks` state, `ancient` inputs, remote
/// objects, and `expand_inputs_baked` literals are all skipped. Issue #837
/// workdir source linking consumes these to decide which workflow-repo
/// files must be reachable from the run workdir.
#[must_use]
pub fn rendered_input_patterns(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
) -> Vec<String> {
    if rule.input.is_empty() || rule.cleanup_chunks {
        return Vec::new();
    }
    let mut rendered = Vec::new();
    for pattern in rule.input.to_vec() {
        // Same classification as snapshot_input_manifest — an empty
        // config-optional input is not a missing file; remote objects
        // resolve via HEAD requests and are never reported as locally
        // missing (a workdir.join("s3://…") stat always fails and would
        // poison the tombstone explanation with a phantom); and `ancient`
        // inputs are exempt from invalidation entirely (issue #469; audit
        // #649).
        let DeclaredInputClass::Local(expanded) =
            classify_declared_input(rule, &pattern, wildcard_values)
        else {
            continue;
        };
        // Same skip as the snapshot walk (issue #757): a baked literal
        // absent by design is tolerated, not reported missing.
        if rule.expand_inputs_baked.contains(&expanded) {
            continue;
        }
        rendered.push(expanded);
    }
    rendered
}

/// Concrete regular files matched by an input `pattern` under `base_dir`:
/// globs resolve (no match → empty), plain paths are taken literally and
/// must exist as files. Used by workdir source linking (#837) to expand
/// repo-side globs into linkable files; a missing path yields `Ok(vec![])`
/// — absence is the CALLER's signal, not an error.
pub fn resolve_pattern_files(pattern: &str, base_dir: &Path) -> Vec<PathBuf> {
    let full = base_dir.join(pattern);
    let mut files = Vec::new();
    if is_glob_pattern(pattern) && !pattern.ends_with('/') {
        for matched in glob_paths_for_pattern(base_dir, pattern).unwrap_or_default() {
            if matched.is_file() {
                files.push(matched);
            }
        }
        files.sort();
    } else if full.is_file() {
        files.push(full);
    }
    files
}

/// Literal glob characters — distinct from `{engine}` wildcards
/// (`crate::wildcard::has_wildcards` only matches braces). Shared by path
/// resolution, readiness, and the workdir source view (issue #1644) so every
/// surface classifies `*`, `?`, and `[` patterns identically.
pub fn is_glob_pattern(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?') || pattern.contains('[')
}

/// Build a glob pattern string for a pattern relative to the fixed
/// `base_dir`, escaping glob metacharacters in `base_dir` so a directory
/// named e.g. `qc[1]` is matched literally (issue #1668). An absolute pattern
/// is used as-is.
#[must_use]
pub fn glob_pattern_under(base_dir: &Path, pattern: &str) -> String {
    if Path::new(pattern).is_absolute() {
        pattern.to_string()
    } else {
        let escaped_base = glob::Pattern::escape(&base_dir.to_string_lossy());
        format!(
            "{}/{}",
            escaped_base.trim_end_matches('/'),
            pattern.trim_start_matches('/')
        )
    }
}

/// Whether `pattern` (a glob relative to the fixed `base_dir`) matches at
/// least one filesystem entry, escaping the fixed base path (issue #1668).
/// Recursive `**` components use the same walk semantics as
/// `collect_pattern_entries` (issue #1668 sixth review).
#[must_use]
pub fn glob_matches_under(base_dir: &Path, pattern: &str) -> bool {
    glob_paths_for_pattern(base_dir, pattern)
        .map(|paths| !paths.is_empty())
        .unwrap_or(false)
}

/// Whether `pattern` parses with the same glob syntax `glob::glob`, the
/// filesystem walk, DAG matcher, and static checks use (issue #1668 eighth
/// review). Mirrors `glob_with` component validation, so classes containing
/// `/` (`ref/[/]`, `ref/[a/b]`) are invalid; malformed patterns (`ref/[abc`,
/// `ref/a**b`) remain invalid and valid recursive `**` forms remain valid.
#[must_use]
pub fn is_valid_glob_pattern(pattern: &str) -> bool {
    crate::dag::glob_pattern_is_valid(pattern)
}

fn pattern_has_recursive_component(pattern: &str) -> bool {
    pattern.split('/').any(|component| component == "**")
}

/// Split a relative/absolute glob into the literal directory root and the
/// remaining recursive pattern relative to that root (issue #1668 eighth
/// review). Relative patterns now prune at the literal prefix instead of
/// walking all of `base_dir`, so an unreadable or large sibling subtree is
/// never touched.
struct RecursiveGlobParts {
    root: PathBuf,
    relative_pattern: String,
    trailing_slash: bool,
    has_literal_prefix: bool,
}

fn recursive_glob_parts(base_dir: &Path, pattern: &str) -> RecursiveGlobParts {
    let normalized = crate::dag::normalize_glob_pattern(pattern);
    let absolute = normalized.starts_with('/');
    let trailing_slash = normalized.ends_with('/');
    let mut root = if absolute {
        PathBuf::from("/")
    } else {
        base_dir.to_path_buf()
    };
    let mut rest = Vec::new();
    let mut literal_prefix = true;
    let mut has_literal_prefix = false;
    for (index, component) in normalized.split('/').enumerate() {
        if absolute && index == 0 {
            continue;
        }
        if literal_prefix
            && !component.is_empty()
            && let Some(literal) = crate::dag::literal_glob_component(component)
        {
            root.push(literal);
            has_literal_prefix = true;
            continue;
        }
        literal_prefix = false;
        rest.push(component);
    }
    RecursiveGlobParts {
        root,
        relative_pattern: rest.join("/"),
        trailing_slash,
        has_literal_prefix,
    }
}

/// Resolve a glob relative to `base_dir` with the shared metadata/cycle/
/// trailing-slash semantics used by readiness, validate, dry-run, and run
/// (issue #1668 eighth review). Returns concrete matching paths (files or
/// directories); absence and invalid patterns yield an empty vector.
#[must_use]
pub fn resolve_pattern_paths(base_dir: &Path, pattern: &str) -> Vec<PathBuf> {
    glob_paths_for_pattern(base_dir, pattern).unwrap_or_default()
}

/// Resolve a glob relative to `base_dir`. Non-recursive patterns keep the
/// `glob::glob` walk; patterns with a whole `**` component walk the filesystem
/// with [`crate::dag::glob_pattern_to_regex`] so `**` matches any depth
/// including zero (trailing `/**` matches direct files too) — the same
/// semantics the DAG/overlap matcher and docs use (issue #1668 sixth review).
/// Both branches share [`crate::dag::glob_pattern_is_valid`] validation and
/// per-entry metadata filtering; recursive walks use an ancestor-chain cycle
/// guard so distinct aliases are each enumerated while loops terminate
/// (issue #1668 eighth review).
fn glob_paths_for_pattern(
    base_dir: &Path,
    pattern: &str,
) -> std::result::Result<Vec<PathBuf>, String> {
    #[cfg(test)]
    INPUT_GLOB_WALK_CALLS.with(|calls| calls.set(calls.get() + 1));
    if pattern.is_empty() {
        // Empty config-optional inputs contribute nothing (issue #1668 tenth
        // review).
        return Ok(Vec::new());
    }
    if !crate::dag::glob_pattern_is_valid(pattern) {
        return Err(format!("invalid glob pattern '{pattern}'"));
    }
    if !pattern_has_recursive_component(pattern) {
        let full_glob = glob_pattern_under(base_dir, pattern);
        let mut paths = Vec::new();
        for matched in glob::glob(&full_glob)
            .map_err(|e| format!("invalid glob pattern '{full_glob}': {e}"))?
        {
            let matched = matched.map_err(|e| format!("glob error: {e}"))?;
            // Entries whose target cannot be stat'ed (dangling symlink) are
            // not consumable inputs and must not count as present anywhere
            // (issue #1668 seventh review).
            match std::fs::metadata(&matched) {
                Ok(_) => paths.push(matched),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    warn_unreadable_path_once(&matched, "skipping unstat-able glob entry", &error)
                }
            }
        }
        return Ok(paths);
    }
    let parts = recursive_glob_parts(base_dir, pattern);
    let regex = crate::dag::glob_pattern_to_regex(&parts.relative_pattern).ok_or_else(|| {
        format!("invalid glob pattern '{pattern}': unsupported recursive pattern")
    })?;
    if !parts.root.is_dir() {
        return Ok(Vec::new());
    }
    let mut matches = Vec::new();
    // Ancestor-chain cycle guard (not a global visited set): each alias is
    // enumerated, while a symlink back to any active ancestor is skipped.
    // Seed the chain with the root's lexical ancestors too, so a pattern
    // rooted *through* a loop (`ref/loop -> ..`) is excluded rather than
    // escaping the literal subtree (issue #1668 eighth review).
    let mut ancestors = Vec::new();
    let mut lexical_parent = parts.root.parent();
    while let Some(parent) = lexical_parent {
        ancestors.push(std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf()));
        lexical_parent = parent.parent();
    }
    let root_identity = std::fs::canonicalize(&parts.root).unwrap_or_else(|_| parts.root.clone());
    let root_has_parent_segment = parts
        .root
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir));
    if !root_has_parent_segment && ancestors.contains(&root_identity) {
        return Ok(Vec::new());
    }
    ancestors.push(root_identity);
    if parts.has_literal_prefix && parts.trailing_slash && regex.is_match("") {
        // The literal prefix directory itself is not visited as an entry
        // under `root`; test it explicitly for trailing-slash/zero-depth
        // patterns such as `sub/**/` on an empty `sub` (issue #1668 eighth
        // review).
        matches.push(parts.root.clone());
    }
    let _ = walk_recursive_glob(
        &parts.root,
        "",
        &regex,
        parts.trailing_slash,
        true,
        &mut ancestors,
        &mut matches,
    )?;
    matches.sort();
    Ok(matches)
}

/// Deduplicate a warning key for the lifetime of this process. CLI commands
/// are separate processes (one warning per command); long-lived web/desktop
/// processes intentionally suppress repeated warnings for the same key
/// (issue #1668 twelfth review documents this lifetime).
fn warn_once_by_key(key: String) -> bool {
    static WARNED: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
        std::sync::OnceLock::new();
    WARNED
        .get_or_init(|| std::sync::Mutex::new(HashSet::new()))
        .lock()
        .map(|mut warned| warned.insert(key))
        .unwrap_or(true)
}

/// Build an absolute, symlink-resolved-as-deep-as-possible path key for
/// warning deduplication. `canonicalize` fails for children of a mode-400
/// directory, so fall back to canonicalizing the deepest existing ancestor
/// and appending the remaining lexical components; relative and absolute
/// spellings of the same path then map to one key (issue #1668 thirteenth
/// review).
fn normalized_warning_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    });
    if let Ok(canonical) = std::fs::canonicalize(&absolute) {
        return canonical;
    }
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let mut prefix = absolute.clone();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(&prefix) {
            let mut key = canonical;
            for component in tail.iter().rev() {
                key.push(component);
            }
            return key;
        }
        let Some(name) = prefix.file_name().map(std::ffi::OsStr::to_os_string) else {
            return absolute;
        };
        tail.push(name);
        if !prefix.pop() {
            return absolute;
        }
    }
}

/// Emit an unreadable-directory warning once per canonical path per process,
/// so repeated internal resolution passes (readiness, validate, dry-run,
/// snapshot, optional gates) do not duplicate the same line (issue #1668
/// eleventh/twelfth/thirteenth reviews).
fn warn_unreadable_path_once(dir: &Path, context: &str, error: &dyn std::fmt::Display) {
    let key = normalized_warning_path(dir);
    if warn_once_by_key(format!("unreadable:{key:?}")) {
        tracing::warn!("{context} {}: {error}", dir.display());
    }
}

/// Optional rules tolerate snapshot errors by skipping the input; warn once
/// per input per process so pre- and post-snapshot passes do not duplicate
/// the line (issue #1668 twelfth/thirteenth reviews).
fn warn_optional_snapshot_absent_once(
    workdir: &Path,
    expanded: &str,
    error: &dyn std::fmt::Display,
) {
    let workdir_key = normalized_warning_path(workdir);
    if warn_once_by_key(format!("optional-snapshot:{:?}:{expanded}", workdir_key)) {
        tracing::warn!(
            input = %expanded,
            error = %error,
            "optional input absent at snapshot time; entry skipped"
        );
    }
}

/// Returns `Ok(false)` for an unreadable child directory (skipped, including
/// its own match if it had matched) and `Ok(true)` for a readable directory;
/// an unreadable root is an explicit `Err`.
fn walk_recursive_glob(
    dir: &Path,
    relative_prefix: &str,
    regex: &Regex,
    trailing_slash: bool,
    is_root: bool,
    ancestors: &mut Vec<PathBuf>,
    matches: &mut Vec<PathBuf>,
) -> std::result::Result<bool, String> {
    // An unreadable root is surfaced explicitly as an error; an unreadable
    // child subtree is skipped so the rest of the pattern still matches,
    // mirroring `glob::glob` callers that filter error entries
    // (issue #1668 ninth review).
    let read_dir = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if !is_root => {
            warn_unreadable_path_once(dir, "skipping unreadable recursive glob subtree", &error);
            return Ok(false);
        }
        Err(error) => {
            warn_unreadable_path_once(dir, "cannot read recursive glob directory", &error);
            return Err(format!(
                "glob error: cannot read directory {}: {error}",
                dir.display()
            ));
        }
    };
    let mut entries: Vec<std::fs::DirEntry> = Vec::new();
    for entry in read_dir {
        match entry {
            Ok(entry) => entries.push(entry),
            Err(error) if is_root => {
                warn_unreadable_path_once(dir, "cannot read recursive glob directory", &error);
                return Err(format!(
                    "glob error: cannot read directory {}: {error}",
                    dir.display()
                ));
            }
            Err(error) => {
                warn_unreadable_path_once(
                    dir,
                    "skipping unreadable recursive glob entry in",
                    &error,
                );
            }
        }
    }
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        // Match `glob::glob`'s UTF-8 path matching: skip non-UTF-8 names
        // instead of lossily converting them (which could collide manifest
        // keys) — issue #1668 eighth review.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let relative = if relative_prefix.is_empty() {
            name
        } else {
            format!("{relative_prefix}/{name}")
        };
        let path = entry.path();
        // Follow symlinks for directory traversal and exclude dangling or
        // otherwise unstat-able entries everywhere (issue #1668 seventh
        // review).
        let metadata = match std::fs::metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                warn_unreadable_path_once(
                    &path,
                    "skipping unstat-able recursive glob entry",
                    &error,
                );
                continue;
            }
        };
        let is_dir = metadata.is_dir();
        let matched = regex.is_match(&relative)
            || (trailing_slash && is_dir && regex.is_match(&format!("{relative}/")));
        if !is_dir {
            if matched {
                matches.push(path);
            }
            continue;
        }
        let identity = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        let readable = if ancestors.contains(&identity) {
            true
        } else {
            ancestors.push(identity);
            let result = walk_recursive_glob(
                &path,
                &relative,
                regex,
                trailing_slash,
                false,
                ancestors,
                matches,
            );
            ancestors.pop();
            result?
        };
        if matched && readable {
            matches.push(path);
        }
    }
    Ok(true)
}

/// Where the shared input-pattern walk sends each resolved path.
///
/// `Manifest` records size/mtime/content-hash entries for
/// [`snapshot_input_manifest`]; `PresenceOnly` runs the exact same traversal,
/// skipping, and error semantics without opening, reading, or hashing any
/// file — the metadata-only resolver for [`missing_input_patterns`]
/// (issue #1670).
enum InputEntrySink<'a> {
    Manifest {
        entries: &'a mut std::collections::BTreeMap<String, InputManifestEntry>,
        memo: Option<&'a crate::executor::content_hash_memo::ContentHashMemo>,
    },
    PresenceOnly,
}

impl InputEntrySink<'_> {
    fn record(&mut self, path: &Path, workdir: &Path, md: &std::fs::Metadata, is_symlink: bool) {
        let Self::Manifest { entries, memo } = self else {
            return;
        };
        // The symlink target is display-only manifest state; the
        // presence-only walk never needs the extra read_link syscall.
        let link_target = if is_symlink {
            symlink_target(path)
        } else {
            None
        };
        // Relative keys normalize `.` segments on both sides (issue #1671):
        // glob expansion drops a leading `./` from matched paths, so a raw
        // `./sub` base must strip that spelling consistently.
        let rel = crate::strip_prefix_normalized(path, workdir)
            .unwrap_or_else(|| path.to_path_buf())
            .to_string_lossy()
            .to_string();
        let mtime = mtime_nanos(md);
        // Same small-file policy as before (issue #1520 OPT-04): the memo
        // only removes the redundant read when THIS run already hashed the
        // same stat identity — `None` keeps the always-recompute behavior.
        let hash = match *memo {
            Some(memo) => memo.manifest_sha256(path, md),
            None => content_hash_if_small(path, md),
        };
        entries.insert(
            rel.clone(),
            InputManifestEntry {
                path: rel,
                size: md.len(),
                mtime_nanos: mtime,
                hash,
                remote: None,
                is_symlink: link_target.is_some(),
                link_target,
            },
        );
    }
}

/// Outcome of walking one input pattern with [`collect_pattern_entries_into`].
struct PatternWalkOutcome {
    /// For a filtered `FilePatterns::Dir`, whether the filter matched at
    /// least one entry (zero matches is a missing input for the
    /// missing-source gate). `true` for every other pattern shape.
    filter_matched: bool,
}

fn collect_pattern_entries(
    pattern: &str,
    dir_filter: Option<&str>,
    declared_dir: bool,
    workdir: &Path,
    entries: &mut std::collections::BTreeMap<String, InputManifestEntry>,
    memo: Option<&crate::executor::content_hash_memo::ContentHashMemo>,
) -> Result<()> {
    // Stage one input's entries atomically: an error must not leak a partial
    // manifest for the pattern (issue #1668 twelfth review).
    let mut staged = std::collections::BTreeMap::new();
    {
        let mut sink = InputEntrySink::Manifest {
            entries: &mut staged,
            memo,
        };
        collect_pattern_entries_into(pattern, dir_filter, declared_dir, workdir, &mut sink)?;
    }
    entries.extend(staged);
    Ok(())
}

fn collect_pattern_entries_into(
    pattern: &str,
    dir_filter: Option<&str>,
    declared_dir: bool,
    workdir: &Path,
    sink: &mut InputEntrySink<'_>,
) -> Result<PatternWalkOutcome> {
    if pattern.is_empty() {
        // Empty config-optional inputs contribute nothing (issue #1668 tenth
        // review).
        return Ok(PatternWalkOutcome {
            filter_matched: true,
        });
    }
    let full = workdir.join(pattern);

    // Declared `FilePatterns::Dir` paths are fixed literal directories even
    // when their name contains glob metacharacters (issue #1668); without a
    // filter the whole directory is the input.
    if declared_dir && dir_filter.is_none() {
        if !full.is_dir() {
            return Err(OxoFlowError::Execution {
                rule: String::new(),
                message: format!(
                    "cannot verify input directory {}: it does not exist or is not a directory",
                    full.display()
                ),
            });
        }
        insert_manifest_entry(&full, workdir, sink, true)?;
        return Ok(PatternWalkOutcome {
            filter_matched: true,
        });
    }

    // A Dir input with a filter globs inside the directory; the directory
    // itself must exist as a directory or the rule cannot be verified.
    if let Some(filter) = dir_filter {
        if !full.is_dir() {
            return Err(OxoFlowError::Execution {
                rule: String::new(),
                message: format!(
                    "cannot verify input directory {}: it does not exist or is not a directory",
                    full.display()
                ),
            });
        }
        let matches =
            glob_paths_for_pattern(&full, filter).map_err(|message| OxoFlowError::Execution {
                rule: String::new(),
                message,
            })?;
        let filter_matched = !matches.is_empty();
        for matched in matches {
            insert_manifest_entry(&matched, workdir, sink, false)?;
        }
        return Ok(PatternWalkOutcome { filter_matched });
    }

    if is_glob_pattern(pattern) && !pattern.ends_with('/') {
        for matched in
            glob_paths_for_pattern(workdir, pattern).map_err(|message| OxoFlowError::Execution {
                rule: String::new(),
                message,
            })?
        {
            insert_manifest_entry(&matched, workdir, sink, false)?;
        }
        // A glob matching nothing is a legitimate (if degenerate) input set.
        return Ok(PatternWalkOutcome {
            filter_matched: true,
        });
    }

    insert_manifest_entry(&full, workdir, sink, true)?;
    Ok(PatternWalkOutcome {
        filter_matched: true,
    })
}

/// Record (or merely verify existence of) one path (file or directory) in
/// the manifest.
///
/// Symlinked files are recorded with their target's size/mtime plus the
/// symlink fact (`is_symlink`/`link_target`, issue #926 P0); a symlinked
/// directory passed here directly is recorded as a single entry without
/// traversal (recursive glob walks traverse symlinked directories separately
/// with ancestor-chain cycle detection, issue #1668 eighth review); real
/// directories are walked recursively.
fn insert_manifest_entry(
    path: &Path,
    workdir: &Path,
    sink: &mut InputEntrySink<'_>,
    is_root: bool,
) -> Result<()> {
    let smd = std::fs::symlink_metadata(path).map_err(|e| OxoFlowError::Execution {
        rule: String::new(),
        message: format!("cannot stat input {}: {}", path.display(), e),
    })?;
    if smd.file_type().is_dir() {
        return walk_dir(path, workdir, sink, is_root);
    }
    if smd.file_type().is_symlink() {
        // Stat the target (size/mtime) without traversing into it.
        let md = std::fs::metadata(path).map_err(|e| OxoFlowError::Execution {
            rule: String::new(),
            message: format!("cannot stat symlink target {}: {}", path.display(), e),
        })?;
        sink.record(path, workdir, &md, true);
        return Ok(());
    }
    sink.record(path, workdir, &smd, false);
    Ok(())
}

/// Recursively list regular files under `dir` (no symlink traversal).
///
/// An unreadable root is an explicit error; an unreadable child directory is
/// skipped with a warning so readable files remain tracked (issue #1668
/// tenth review).
fn walk_dir(
    dir: &Path,
    workdir: &Path,
    sink: &mut InputEntrySink<'_>,
    is_root: bool,
) -> Result<()> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(error) if !is_root => {
            warn_unreadable_path_once(dir, "skipping unreadable input subdirectory", &error);
            return Ok(());
        }
        Err(e) => {
            warn_unreadable_path_once(dir, "cannot list input directory", &e);
            return Err(OxoFlowError::Execution {
                rule: String::new(),
                message: format!("cannot list input directory {}: {}", dir.display(), e),
            });
        }
    };
    for item in rd {
        let item = match item {
            Ok(item) => item,
            Err(e) if is_root => {
                warn_unreadable_path_once(dir, "cannot list input directory", &e);
                return Err(OxoFlowError::Execution {
                    rule: String::new(),
                    message: format!("cannot read directory {}: {}", dir.display(), e),
                });
            }
            Err(e) => {
                warn_unreadable_path_once(dir, "skipping unreadable entry in", &e);
                continue;
            }
        };
        // Manifest keys are UTF-8 strings; skip non-UTF-8 names instead of
        // lossily converting them (which could collide keys), matching the
        // recursive glob walker and `glob::glob` (issue #1668 eighth review).
        if item.file_name().to_str().is_none() {
            continue;
        }
        let path = item.path();
        let ft = match item.file_type() {
            Ok(ft) => ft,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    warn_unreadable_path_once(&path, "skipping unstat-able input entry", &error);
                }
                continue;
            }
        };
        if ft.is_dir() {
            walk_dir(&path, workdir, &mut *sink, false)?;
        } else if ft.is_symlink() {
            // Dangling symlink targets are excluded silently; permission or
            // other metadata errors skip with a warning (issue #1668).
            match std::fs::metadata(&path) {
                Ok(md) => sink.record(&path, workdir, &md, true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    warn_unreadable_path_once(&path, "skipping unstat-able symlink input", &error);
                    continue;
                }
            }
        } else {
            match item.metadata() {
                Ok(md) => sink.record(&path, workdir, &md, false),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    warn_unreadable_path_once(&path, "skipping unstat-able input entry", &error);
                    continue;
                }
            }
        }
    }
    Ok(())
}

/// The lexical symlink target (`read_link`); `None` when the path is not a
/// symlink or the read fails (defensive — the caller only invokes this for
/// symlinks). Used purely for the display-only manifest fields.
fn symlink_target(path: &Path) -> Option<String> {
    std::fs::read_link(path)
        .ok()
        .map(|t| t.to_string_lossy().into_owned())
}

/// Returns `true` when a rule declares `optional = true` and at least one of
/// its inputs does not exist (issue #75).
///
/// Existence rules: `{config.x}` placeholders are expanded first; engine
/// wildcards (`{sample}` etc.) are assumed present (they resolve
/// per-instance); literal globs count as present when they match at least
/// one file; plain paths must exist (file or directory).
pub fn optional_inputs_missing(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> bool {
    optional_missing_inputs(rule, workdir, wildcard_values).is_some()
}

/// Missing concrete inputs that cause an optional rule to be skipped, or
/// `None` when the rule is not optional or has enough inputs to run.
///
/// The single definition behind [`optional_inputs_missing`] and the
/// plan-time optional-skip classification (`readiness::optional_skip_statuses`,
/// `validate`/`dry-run` JSON): `optional = true` (`All`) skips on ANY missing
/// input and reports every missing concrete path; `optional = "any"` skips
/// only when NONE exist and reports all of them. Engine wildcard inputs are
/// assumed present (a "any" rule with one runs), matching the executor;
/// remote storage URIs are likewise unknown here (skipped like
/// `rendered_input_patterns`), never counted as locally missing.
/// [`optional_missing_inputs_with_planned`] extends this with planned
/// producers (issue #1667).
pub fn optional_missing_inputs(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Option<Vec<String>> {
    let mut presence_cache = crate::dag::InputPresenceCache::default();
    optional_missing_inputs_with_planned_impl(
        rule,
        workdir,
        wildcard_values,
        &HashSet::new(),
        None,
        None,
        &mut presence_cache,
    )
}

/// [`optional_missing_inputs`] with planned-producer awareness (issue #1667):
/// an input absent on disk is also satisfiable when covered by
/// `planned_produced` — the declared outputs of earlier rules that will
/// provide outputs in this plan. Every entry in `planned_produced` is a
/// literal path; use [`optional_missing_inputs_with_planned_paths`] when the
/// caller tracks origin-tagged `protected_output` shell globs. Matching uses
/// the shared DAG matcher ([`crate::dag::input_is_produced_excluding`],
/// covering exact, glob and directory inputs) and excludes `own_outputs` (the
/// consuming rule's own exclusive write-back outputs). Engine wildcard and
/// remote inputs keep the [`optional_missing_inputs`] semantics.
pub fn optional_missing_inputs_with_planned(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    planned_produced: &HashSet<String>,
    own_outputs: Option<&HashSet<String>>,
) -> Option<Vec<String>> {
    let mut presence_cache = crate::dag::InputPresenceCache::default();
    optional_missing_inputs_with_planned_impl(
        rule,
        workdir,
        wildcard_values,
        planned_produced,
        None,
        own_outputs,
        &mut presence_cache,
    )
}

/// [`optional_missing_inputs_with_planned`] over origin-tagged
/// [`crate::dag::ProducedPaths`]: ordinary output paths stay literal even
/// when they contain glob metacharacters, while glob-shaped `protected_output`
/// declarations match concrete consumers as shell globs (issue #1668).
pub fn optional_missing_inputs_with_planned_paths(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    planned_produced: &crate::dag::ProducedPaths,
    own_outputs: Option<&HashSet<String>>,
) -> Option<Vec<String>> {
    let mut presence_cache = crate::dag::InputPresenceCache::default();
    optional_missing_inputs_with_planned_paths_cached(
        rule,
        workdir,
        wildcard_values,
        planned_produced,
        own_outputs,
        &mut presence_cache,
    )
}

/// [`optional_missing_inputs_with_planned_paths`] sharing a per-pass
/// [`crate::dag::InputPresenceCache`] across rules (issue #1670).
pub(crate) fn optional_missing_inputs_with_planned_paths_cached(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    planned_produced: &crate::dag::ProducedPaths,
    own_outputs: Option<&HashSet<String>>,
    presence_cache: &mut crate::dag::InputPresenceCache,
) -> Option<Vec<String>> {
    optional_missing_inputs_with_planned_impl(
        rule,
        workdir,
        wildcard_values,
        &planned_produced.paths,
        Some(&planned_produced.glob_patterns),
        own_outputs,
        presence_cache,
    )
}

fn optional_missing_inputs_with_planned_impl(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    planned_produced: &HashSet<String>,
    planned_glob_patterns: Option<&HashSet<String>>,
    own_outputs: Option<&HashSet<String>>,
    presence_cache: &mut crate::dag::InputPresenceCache,
) -> Option<Vec<String>> {
    if !rule.optional.is_optional() || rule.input.is_empty() {
        return None;
    }
    let any_mode = rule.optional.is_any();
    let input_kind = crate::dag::InputPathKind::of_with_config(rule, wildcard_values);
    let mut missing = Vec::new();
    let mut any_unknown = false;
    for input in rule.input.to_vec() {
        let expanded = expand_config_in_path(&input, wildcard_values);
        if expanded.is_empty() {
            // Empty config-optional inputs contribute nothing (issue #1668
            // tenth review).
            continue;
        }
        if expanded.contains('{') {
            // Engine wildcard — assume present. In "any" mode one assumed
            // present is enough to run the rule.
            if any_mode {
                return None;
            }
            continue;
        }
        if crate::storage::StoragePath::parse(&expanded).is_remote() {
            // Remote URI: resolved by staging, not a local path — unknown
            // here (never counted as missing). For `"any"`, an unknown input
            // may be the one that exists, so it also vetoes a skip.
            if any_mode {
                any_unknown = true;
            }
            continue;
        }
        let input_path = workdir.join(&expanded);
        let disk_exists = if matches!(&input_kind, crate::dag::InputPathKind::Plain)
            && is_glob_pattern(&expanded)
            && !expanded.ends_with('/')
        {
            presence_cache.glob_matches_under(workdir, &expanded)
        } else {
            crate::dag::input_path_present_cached(
                &input_kind,
                &expanded,
                &input_path,
                presence_cache,
            )
        };
        let exists = disk_exists
            || (!planned_produced.is_empty()
                && crate::dag::input_is_produced_excluding_claims(
                    planned_produced,
                    planned_glob_patterns.unwrap_or(&HashSet::new()),
                    &expanded,
                    input_kind.clone(),
                    own_outputs,
                ));
        if any_mode {
            if exists {
                return None; // at least one input exists — run
            }
            missing.push(expanded);
        } else if !exists {
            missing.push(expanded); // "all" mode — any missing input skips
        }
    }
    if any_mode {
        // "any" mode: none of the inputs existed — skip, unless an unknown
        // remote input could satisfy the rule. Skipped empty inputs impose
        // no constraint (issue #1668 tenth review).
        if missing.is_empty() {
            None
        } else {
            (!any_unknown).then_some(missing)
        }
    } else if missing.is_empty() {
        None
    } else {
        Some(missing)
    }
}

/// Check if a rule should be skipped based on output freshness, optionally
/// consulting recorded provenance checksums (issue #194 B2).
///
/// When `checksums` holds a recorded content hash for EVERY expanded output
/// of the rule, freshness requires the CURRENT content to match — mtime
/// alone no longer decides (a `touch` or clock skew cannot fake reuse).
/// Two honest fallbacks keep the old behavior: any output beyond the hash
/// cap (no re-verifiable digest), and rules with no recorded checksums at
/// all, both degrade to the mtime comparison.
/// Whether `expanded_input` is covered by the rule's `ancient` declarations
/// (issue #469): ancient inputs never trigger re-execution, so the
/// freshness gate and input manifests must ignore them. A literal
/// declaration matches after `{config.*}` expansion; a declaration that
/// still carries engine wildcards (`ref/{build}/hg38.fa`) matches
/// structurally via the template matcher.
pub fn input_is_ancient(
    rule: &Rule,
    expanded_input: &str,
    wildcard_values: &HashMap<String, String>,
) -> bool {
    rule.ancient.iter().any(|ancient| {
        let expanded = expand_config_in_path(ancient, wildcard_values);
        if expanded == expanded_input {
            return true;
        }
        if expanded.contains('{')
            && let Ok(re) = crate::wildcard::pattern_to_regex(&expanded)
        {
            return re.is_match(expanded_input);
        }
        false
    })
}

/// Blocking-pool wrapper for [`should_skip_rule_with_checksums`] (#527):
/// the checksum path hashes up to 64 MiB per output — synchronous bulk
/// work that must not run on a tokio worker.
pub async fn should_skip_rule_with_checksums_async(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    checksums: Option<&BTreeMap<String, String>>,
) -> bool {
    let rule = rule.clone();
    let workdir = workdir.to_path_buf();
    let wildcard_values = wildcard_values.clone();
    let checksums = checksums.cloned();
    tokio::task::spawn_blocking(move || {
        should_skip_rule_with_checksums(&rule, &workdir, &wildcard_values, checksums.as_ref())
    })
    .await
    .unwrap_or(false)
}

pub fn should_skip_rule_with_checksums(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    checksums: Option<&BTreeMap<String, String>>,
) -> bool {
    if rule.output.is_empty() {
        return false;
    }

    // Expand config vars in output paths (e.g. {config.sample} → SAMPLE001)
    let expanded_outputs: Vec<String> = rule
        .output
        .iter()
        .map(|o| expand_config_in_path(o, wildcard_values))
        .collect();

    // Skip if any expanded output still contains a wildcard pattern ({sample} etc.)
    if expanded_outputs.iter().any(|o| o.contains('{')) {
        return false;
    }
    // Expand config vars in inputs too (for freshness comparison)
    let expanded_inputs: Vec<String> = rule
        .input
        .iter()
        .map(|i| expand_config_in_path(i, wildcard_values))
        .collect();
    if expanded_inputs.iter().any(|i| i.contains('{')) {
        return false;
    }

    let all_outputs_exist = expanded_outputs.iter().all(|o| workdir.join(o).exists());
    if !all_outputs_exist {
        return false;
    }

    // A character device, FIFO, or socket can never prove a rule ran: its
    // mtime is effectively frozen (audit B4 — a `/dev/null` output made the
    // mtime gate report "up to date" forever), so any non-regular, non-
    // directory output forces re-execution.
    if expanded_outputs
        .iter()
        .any(|o| is_special_file(&workdir.join(o)))
    {
        return false;
    }

    // Checksum path (issue #194 B2): taken only when EVERY output has both a
    // recorded hash AND a re-computable digest (small-file cap). Content
    // identity then decides; a divergence re-executes even when mtime looks
    // fresh. Missing records or over-cap outputs degrade to the mtime path.
    // E6 (issue #1013): the recorded value carries its algorithm prefix
    // ("sha256:<hex>" / "md5:<hex>") — verification recomputes with the SAME
    // algorithm per output, so an md5-recorded rule stays verifiable without
    // every checkpoint record being forced to sha256. A record with an
    // unknown prefix degrades to the mtime path (never fails the run).
    if let Some(map) = checksums
        && expanded_outputs.iter().all(|o| map.contains_key(o))
    {
        let mut digests = Vec::with_capacity(expanded_outputs.len());
        let mut all_verifiable = true;
        for o in &expanded_outputs {
            let path = workdir.join(o);
            let Ok(md) = std::fs::metadata(&path) else {
                all_verifiable = false;
                break;
            };
            let algorithm = map
                .get(o)
                .and_then(|recorded| OutputChecksumAlgorithm::from_recorded_prefix(recorded));
            let Some(algorithm) = algorithm else {
                // Unknown/missing prefix: not verifiable — degrade to the
                // mtime path rather than guessing or forcing a rerun.
                all_verifiable = false;
                break;
            };
            match content_hash_if_small_with_algorithm(&path, &md, algorithm) {
                Some(d) => digests.push((d, algorithm)),
                None => {
                    all_verifiable = false;
                    break;
                }
            }
        }
        if all_verifiable {
            let all_match =
                expanded_outputs
                    .iter()
                    .zip(&digests)
                    .all(|(o, (current, algorithm))| {
                        map.get(o).is_some_and(|recorded| {
                            let (recorded_prefix, recorded_digest) = recorded
                                .split_once(':')
                                .map_or(("", recorded.as_str()), |(p, d)| (p, d));
                            recorded_prefix == algorithm.prefix() && recorded_digest == current
                        })
                    });
            if all_match {
                return true;
            }
            // Content diverged — even if mtime looks fresh, re-execute.
            return false;
        }
    }

    // `ancient` inputs never trigger re-execution (issue #469) — excluded
    // from the mtime comparison entirely.
    let freshness_inputs: Vec<&String> = expanded_inputs
        .iter()
        .filter(|i| !input_is_ancient(rule, i, wildcard_values))
        .collect();
    if freshness_inputs.is_empty() {
        return true; // No inputs to check freshness against
    }
    // Check if all outputs are newer than all inputs
    freshness_inputs.iter().all(|input| {
        let input_path = workdir.join(input);
        expanded_outputs.iter().all(|output| {
            let output_path = workdir.join(output);
            file_is_newer(&output_path, &input_path)
        })
    })
}

/// Verify a rule's currently expanded declared outputs against its recorded
/// output manifest (issue #1426) — the strict-`resume` content check.
///
/// Semantics:
/// - a rule with no declared outputs has nothing to verify (`Ok`);
/// - outputs that still carry a `{...}` template after config/wildcard
///   expansion are exempt — the freshness gate never skips such a rule, so
///   no unverified path can be accepted;
/// - every remaining declared output must have a manifest entry, exist on
///   disk, and match its recorded size;
/// - an entry WITH a `sha256` has its content recomputed in FULL (regardless
///   of the recording cap) and compared;
/// - an entry WITHOUT a `sha256` (large or non-regular output) is unverified
///   and reports [`ManifestFailure::Unverified`];
/// - a completed rule with declared outputs but no manifest reports
///   [`ManifestFailure::MissingManifest`].
pub fn verify_output_manifest(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    manifest: Option<&[OutputManifestEntry]>,
) -> std::result::Result<(), ManifestFailure> {
    if rule.output.is_empty() {
        return Ok(());
    }
    let expanded: Vec<String> = rule
        .output
        .iter()
        .map(|output| expand_config_in_path(output, wildcard_values))
        .filter(|output| !output.contains('{'))
        .collect();
    if expanded.is_empty() {
        return Ok(());
    }
    let entries = manifest.ok_or(ManifestFailure::MissingManifest)?;
    for path in expanded {
        let Some(entry) = entries.iter().find(|entry| entry.path == path) else {
            return Err(ManifestFailure::MissingEntry { path });
        };
        let resolved = workdir.join(&path);
        let md = std::fs::metadata(&resolved)
            .map_err(|_| ManifestFailure::MissingFile { path: path.clone() })?;
        if md.len() != entry.size {
            return Err(ManifestFailure::SizeMismatch {
                path,
                recorded: entry.size,
                actual: md.len(),
            });
        }
        match &entry.sha256 {
            Some(recorded) => {
                let current = compute_file_checksum(&resolved)
                    .map_err(|_| ManifestFailure::HashMismatch { path: path.clone() })?;
                if &current != recorded {
                    return Err(ManifestFailure::HashMismatch { path });
                }
            }
            None => return Err(ManifestFailure::Unverified { path }),
        }
    }
    Ok(())
}

/// Blocking-pool wrapper for [`verify_output_manifest`]: hashing a large
/// output must not stall a runtime worker. A panicked/failed blocking task
/// is never treated as verified.
pub async fn verify_output_manifest_async(
    rule: Rule,
    workdir: PathBuf,
    wildcard_values: HashMap<String, String>,
    manifest: Option<OutputManifest>,
) -> std::result::Result<(), ManifestFailure> {
    match tokio::task::spawn_blocking(move || {
        verify_output_manifest(&rule, &workdir, &wildcard_values, manifest.as_deref())
    })
    .await
    {
        Ok(verdict) => verdict,
        Err(e) => {
            tracing::warn!(error = %e, "output-manifest verification task failed");
            Err(ManifestFailure::VerificationUnavailable)
        }
    }
}

/// Compare two recorded workflow paths for identity: canonicalized when both
/// resolve (so a moved workdir or a different mount spelling does not
/// invalidate an honest checkpoint), falling back to the raw strings.
fn same_workflow_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Returns `true` when `path` is a character device, block device, FIFO, or
/// socket — file types whose mtime says nothing about a rule having run, so
/// the freshness gate must never treat them as up to date (audit B4).
/// Directories stay eligible: a rule may legitimately declare one.
fn is_special_file(path: &Path) -> bool {
    let Ok(md) = std::fs::metadata(path) else {
        return false;
    };
    let ft = md.file_type();
    if ft.is_file() || ft.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        ft.is_char_device() || ft.is_block_device() || ft.is_fifo() || ft.is_socket()
    }
    #[cfg(not(unix))]
    {
        // No device/FIFO/socket types on this platform: nothing to exclude.
        false
    }
}

/// Expand `{key}` placeholders in a path string using the provided values map.
///
/// Only performs simple key-value substitution (no `{input[N]}` / `{output[N]}` logic).
/// Used for checking output file existence after expansion of config variables.
pub fn expand_config_in_path(path: &str, wildcard_values: &HashMap<String, String>) -> String {
    super::expand_to_fixed_point(path, wildcard_values, |value| value.to_owned())
}

/// Whether every declared output of the rule exists (the same check `run`
/// performs before re-submitting a completed rule). Paths that still carry
/// `{` after config expansion are assumed present — they resolve per
/// wildcard instance. Shared by the CLI preview/replay gates and the #843
/// reclaim gate so "will this rule re-execute?" cannot drift between them.
pub fn rule_outputs_exist(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> bool {
    rule.output.iter().all(|output| {
        let expanded = expand_config_in_path(output, wildcard_values);
        expanded.contains('{') || workdir.join(&expanded).exists()
    })
}

/// Whether every declared output of the rule exists, treating an
/// `output_pattern` as present when at least one concrete instance path
/// exists on disk (issue #843: fan-out producers keep `output` empty, so
/// `rule_outputs_exist` would report them as missing forever). The
/// recorded domains supply the concrete instance paths.
///
/// Domains are recorded under the producer TEMPLATE name — the key
/// `record_output_pattern_domain` receives from the run loop, matching
/// `config.output_pattern_template_of` — so the lookup resolves the
/// dependent's name through `expansion_templates` before consulting the
/// map. When no domains were recorded the dependent cannot be verified:
/// for the reclaim gate that means "not proven done" (its producer's
/// inputs must stay) — never delete on a guess.
pub fn rule_outputs_exist_with_patterns(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
    output_pattern_domains: &BTreeMap<String, Vec<crate::wildcard::WildcardValues>>,
    expansion_templates: &HashMap<String, String>,
) -> bool {
    if rule.output.iter().all(|output| {
        let expanded = expand_config_in_path(output, wildcard_values);
        expanded.contains('{') || workdir.join(&expanded).exists()
    }) && rule.output_pattern.is_none()
    {
        return true;
    }
    if let Some(pattern) = &rule.output_pattern {
        // Expand config vars BEFORE deriving the domains key — the run loop
        // records under the template of the config-expanded pattern
        // ("expand before deriving").
        let expanded = expand_config_in_path(pattern, wildcard_values);
        if expanded.contains('{') {
            // Pattern-level: present if any recorded combo names an
            // existing path. No recorded domains → not proven done: the
            // reclaim gate must treat the dependent as pending and keep
            // the producer's inputs (deleting them on a guess would
            // strand the dependent's re-execution).
            let template = expansion_templates
                .get(&rule.name)
                .cloned()
                .unwrap_or_else(|| rule.name.clone());
            let Some(combos) = output_pattern_domains.get(&template) else {
                return false;
            };
            return combos.iter().any(|combo| {
                let instance = crate::wildcard::expand_pattern(&expanded, combo)
                    .unwrap_or_else(|_| expanded.clone());
                !instance.contains('{') && workdir.join(&instance).exists()
            });
        }
        return workdir.join(&expanded).exists();
    }
    false
}

/// Validate that declared output files exist after execution.
/// Returns a list of missing output file paths (after expanding config variables).
pub fn validate_outputs(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Vec<String> {
    rule.output
        .iter()
        .filter_map(|output| {
            // Expand config variables (e.g. {config.sample}) before checking
            let expanded = expand_config_in_path(output, wildcard_values);
            // Skip paths that still contain wildcard patterns (e.g. {sample} from wildcard rules)
            if crate::wildcard::has_wildcards(&expanded) {
                return None;
            }
            let path = workdir.join(&expanded);
            if path.exists() { None } else { Some(expanded) }
        })
        .collect()
}

/// Clean up temporary output files produced by a rule.
pub async fn cleanup_temp_outputs(rule: &Rule, workdir: &Path) {
    for temp in &rule.temp_output {
        let path = workdir.join(temp);
        if tokio::fs::try_exists(&path).await.ok() == Some(true) {
            if let Err(e) = tokio::fs::remove_file(&path).await {
                tracing::warn!(file = %path.display(), error = %e, "failed to remove temp output");
            } else {
                tracing::debug!(file = %path.display(), "removed temp output");
            }
        }
    }
}

/// Clean up transform chunk files after a successful combine.
/// Deletes each chunk (the rule's inputs) and removes chunk directories
/// that became empty as a result. Directories holding chunks from other
/// rules are left untouched.
///
/// Returns the successfully deleted relative paths so the caller can move
/// their checksums into the `cleaned_checksums` bucket (issue #315 F2) —
/// deletion and record-migration happen in the same step.
pub async fn cleanup_transform_chunks(rule: &Rule, workdir: &Path) -> Vec<String> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    let mut deleted: Vec<String> = Vec::new();
    for chunk in rule.input.iter() {
        let path = workdir.join(chunk);
        if tokio::fs::try_exists(&path).await.ok() == Some(true) {
            match tokio::fs::remove_file(&path).await {
                Ok(()) => {
                    tracing::debug!(file = %path.display(), "removed transform chunk");
                    deleted.push(chunk.to_string());
                    if let Some(parent) = path.parent() {
                        dirs.push(parent.to_path_buf());
                    }
                }
                Err(e) => {
                    tracing::warn!(file = %path.display(), error = %e, "failed to remove transform chunk")
                }
            }
        }
    }

    // Best-effort removal of emptied directories, deepest first.
    // remove_dir only succeeds when the directory is empty, so chunks
    // belonging to other rules keep their directories alive.
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    dirs.dedup();
    for dir in dirs {
        let _ = tokio::fs::remove_dir(&dir).await;
    }
    deleted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_equal_hashes_prove_input_manifests_identical() {
        fn entry(path: &str, mtime_nanos: i128, hash: Option<&str>) -> InputManifestEntry {
            InputManifestEntry {
                path: path.to_string(),
                size: 4,
                mtime_nanos,
                hash: hash.map(str::to_string),
                remote: None,
                is_symlink: false,
                link_target: None,
            }
        }
        let recorded = vec![entry("a.txt", 1, Some("sha256:aa"))];
        let rewritten = vec![entry("a.txt", 2, Some("sha256:aa"))];
        assert!(manifests_proven_identical(&recorded, &rewritten));

        let changed = vec![entry("a.txt", 1, Some("sha256:bb"))];
        assert!(!manifests_proven_identical(&recorded, &changed));
        let mut grown = rewritten.clone();
        grown.push(entry("b.txt", 1, Some("sha256:bb")));
        assert!(!manifests_proven_identical(&recorded, &grown));

        // Equal size and mtime satisfy `manifests_match`, but prove nothing.
        let unhashed = vec![entry("a.txt", 1, None)];
        assert!(manifests_match(&unhashed, &unhashed));
        assert!(!manifests_proven_identical(&unhashed, &unhashed));
        assert!(!manifests_proven_identical(&recorded, &unhashed));
        assert!(!manifests_proven_identical(&[], &[]));
    }

    #[test]
    fn inputs_the_snapshot_leaves_out_are_not_tracked() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        let tracked = |inputs: &[&str], ancient: &[&str]| {
            let rule = Rule {
                name: "r".to_string(),
                input: inputs
                    .iter()
                    .map(|input| (*input).to_string())
                    .collect::<Vec<_>>()
                    .into(),
                ancient: ancient.iter().map(|input| (*input).to_string()).collect(),
                ..Default::default()
            };
            all_declared_inputs_tracked(&rule, dir.path(), &HashMap::new())
        };
        assert!(tracked(&["a.txt", "*.txt", "", "."], &[]));
        assert!(!tracked(&["a.txt"], &["a.txt"]));
        assert!(!tracked(&["a.txt", "absent.txt"], &[]));
        assert!(!tracked(&["a.txt", "{sample}.txt"], &[]));
        assert!(!tracked(&["a.txt", "s3://bucket/key"], &[]));
        assert!(!tracked(&["a.txt", ".oxo-flow/chunks/1"], &[]));
    }

    /// The three input walks (snapshot, all-tracked, rendered) classify every
    /// declared pattern through `classify_declared_input`; this pins the
    /// parity `all_declared_inputs_tracked` and the cutoff's all-inputs-hashed
    /// proof rely on.
    #[test]
    fn input_walks_agree_on_which_declared_patterns_are_tracked() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        std::fs::write(dir.path().join("b.txt"), "b").unwrap();
        std::fs::create_dir_all(dir.path().join(ENGINE_CHUNKS_PREFIX)).unwrap();
        std::fs::write(dir.path().join(ENGINE_CHUNKS_PREFIX).join("x.out"), "c").unwrap();

        let make = |inputs: &[&str], ancient: &[&str], baked: &[&str]| Rule {
            name: "r".to_string(),
            input: inputs
                .iter()
                .map(|input| (*input).to_string())
                .collect::<Vec<_>>()
                .into(),
            ancient: ancient.iter().map(|input| (*input).to_string()).collect(),
            expand_inputs_baked: baked.iter().map(|input| (*input).to_string()).collect(),
            ..Default::default()
        };
        let chunk_pattern = format!("{ENGINE_CHUNKS_PREFIX}/x.out");
        let values = HashMap::new();
        let resolver = crate::storage::StorageResolver::with_local();
        let cases: Vec<(Rule, Vec<&str>, bool, bool)> = vec![
            // (rule, expected rendered patterns, all inputs tracked,
            //  snapshot resolves without error)
            (
                make(&["a.txt", "b.txt"], &[], &[]),
                vec!["a.txt", "b.txt"],
                true,
                true,
            ),
            (
                make(&["a.txt", "", "*.txt"], &[], &[]),
                vec!["a.txt", "*.txt"],
                true,
                true,
            ),
            (make(&["a.txt"], &["a.txt"], &[]), vec![], false, true),
            (
                make(&["a.txt", &chunk_pattern], &[], &[]),
                vec!["a.txt"],
                false,
                true,
            ),
            (
                make(&["a.txt", "{sample}.txt"], &[], &[]),
                vec!["a.txt"],
                false,
                true,
            ),
            (
                make(&["a.txt", "absent.txt"], &[], &[]),
                vec!["a.txt", "absent.txt"],
                false,
                false,
            ),
            (
                make(&["a.txt", "s3://bucket/key"], &[], &[]),
                vec!["a.txt"],
                false,
                true,
            ),
            (
                make(&["a.txt", "absent.txt"], &[], &["absent.txt"]),
                vec!["a.txt"],
                false,
                true,
            ),
        ];
        for (rule, expected_rendered, expected_tracked, snapshot_ok) in cases {
            let rendered = rendered_input_patterns(&rule, &values);
            assert_eq!(rendered, expected_rendered, "rule: {rule:?}");
            assert_eq!(
                all_declared_inputs_tracked(&rule, dir.path(), &values),
                expected_tracked,
                "rule: {rule:?}"
            );
            let snapshot = snapshot_input_manifest(&rule, dir.path(), &values, &resolver, None);
            assert_eq!(snapshot.is_ok(), snapshot_ok, "rule: {rule:?}");
            let snapshotted: Vec<String> = snapshot
                .ok()
                .flatten()
                .unwrap_or_default()
                .into_iter()
                .map(|entry| entry.path)
                .collect();
            // A snapshot that resolves covers every rendered pattern that is
            // not tolerated absent by design (globs by their matches); one
            // that fails is the absent non-optional input the rendered walk
            // names, and no snapshot entry ever comes from a skipped class.
            for entry in &snapshotted {
                assert!(
                    !entry.starts_with(ENGINE_CHUNKS_PREFIX) && !entry.contains('{'),
                    "rule: {rule:?}, entry: {entry}"
                );
            }
            if snapshot_ok {
                for pattern in &rendered {
                    if *pattern == "absent.txt" {
                        continue;
                    }
                    let covered = if is_glob_pattern(pattern) {
                        let glob = glob::Pattern::new(pattern).unwrap();
                        snapshotted.iter().any(|entry| glob.matches(entry))
                    } else {
                        snapshotted.contains(pattern)
                    };
                    assert!(covered, "rule: {rule:?}, pattern: {pattern}");
                }
            }
        }
    }
    use crate::rule::FilePatterns;
    use crate::storage::{RemoteStat, StorageBackend, StoragePath, StorageResolver, StorageScheme};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    #[test]
    fn execution_host_is_recorded_only_when_execution_is_observed() {
        // Issue #1562: a legacy checkpoint starts with no host; the terminal
        // finalization of a pass that executed work records the machine.
        // No-op passes never call this method, so they cannot fabricate one.
        let mut ck = CheckpointState::new();
        assert_eq!(ck.hostname, None);
        ck.record_execution_host("host-a".into());
        assert_eq!(ck.hostname.as_deref(), Some("host-a"));
        // A later pass that executes work takes attribution.
        ck.record_execution_host("host-b".into());
        assert_eq!(ck.hostname.as_deref(), Some("host-b"));
    }

    /// The no-follow loader refuses a terminal symlink; the default loader
    /// keeps the CLI's historical following semantics (issue #1520 third
    /// delta).
    #[cfg(unix)]
    #[test]
    fn load_from_file_nofollow_refuses_symlinks_while_default_follows() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("victim-checkpoint.json");
        let mut victim = CheckpointState::new();
        victim.completed_rules.insert("victim-rule".to_string());
        victim.save_to_file(&target).unwrap();
        let link = dir.path().join("checkpoint.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let err = CheckpointState::load_from_file_nofollow(&link)
            .expect_err("a symlinked checkpoint must be refused");
        assert!(
            err.to_string().contains("symlink"),
            "the refusal must name the symlink: {err}"
        );
        let followed = CheckpointState::load_from_file(&link)
            .expect("the CLI default must keep following symlinks");
        assert!(followed.completed_rules.contains("victim-rule"));
    }

    /// Two staged saves of one shared state: committing the NEWER snapshot
    /// first must make the older ticket's commit a durable-skip (both Ok —
    /// the older mutations are subsumed) and the file must hold the newer
    /// content (OPT-03 stage 1: the durable file never regresses).
    #[tokio::test]
    async fn save_channel_newer_durable_write_subsumes_older_ticket() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checkpoint.json");
        let mut state = CheckpointState::new();

        let ticket_a = state.stage_save(&path).unwrap();
        state.mark_completed(
            "rule-b",
            BenchmarkRecord {
                rule: "rule-b".to_string(),
                wall_time_secs: 1.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        let ticket_b = state.stage_save(&path).unwrap();
        assert!(
            ticket_b.seq() > ticket_a.seq(),
            "sequence numbers are issued in snapshot order"
        );

        // Out of order: the NEWER snapshot lands first.
        ticket_b.commit().await.unwrap();
        ticket_a.commit().await.unwrap();

        let on_disk = std::fs::read(&path).unwrap();
        let expected = state.to_writer_bytes().unwrap();
        assert_eq!(
            on_disk, expected,
            "the durable file must hold the newest snapshot's bytes"
        );
        let parsed =
            CheckpointState::from_json(&String::from_utf8(on_disk.clone()).unwrap()).unwrap();
        assert!(
            parsed.is_completed("rule-b"),
            "compact JSON round-trips the newest state"
        );
    }

    /// A dropped (never committed) ticket restores the dirty counter so the
    /// debounced flush still sees the mutations it would have covered
    /// (OPT-03 stage 2).
    #[test]
    fn save_ticket_drop_restores_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let state = CheckpointState::new();
        state.mark_dirty();
        assert_eq!(state.dirty_count(), 1);
        let path = dir.path().join("checkpoint.json");
        let ticket = state.stage_save(&path).unwrap();
        assert_eq!(state.dirty_count(), 0, "stage_save consumes the counter");
        drop(ticket);
        assert_eq!(
            state.dirty_count(),
            1,
            "a dropped ticket restores what it consumed"
        );
    }

    /// A commit that cannot write (unwritable directory) returns Err AND
    /// restores the dirty counter — the dispatch-batch save's fail-closed
    /// contract depends on the caller seeing the failure and the debounced
    /// flush retrying the mutations (#685/#1083).
    #[cfg(unix)]
    #[tokio::test]
    async fn save_ticket_commit_failure_restores_dirty() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let ro = dir.path().join("ro");
        std::fs::create_dir(&ro).unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();

        let state = CheckpointState::new();
        state.mark_dirty();
        let path = ro.join("checkpoint.json");
        let ticket = state.stage_save(&path).unwrap();
        assert!(
            ticket.commit().await.is_err(),
            "a staged write into a read-only directory must fail"
        );
        assert_eq!(
            state.dirty_count(),
            1,
            "a failed commit restores the mutations it could not persist"
        );
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Compact save bytes round-trip through the loader with the same
    /// fidelity as the pretty printer (OPT-03 stage 1: format change only).
    #[test]
    fn to_writer_bytes_round_trips_the_state() {
        let mut state = CheckpointState::new();
        state.completed_rules.insert("step_0".to_string());
        state.running.insert("step_1".to_string());
        state.mark_completed(
            "step_0",
            BenchmarkRecord {
                rule: "step_0".to_string(),
                wall_time_secs: 2.5,
                max_memory_mb: Some(512),
                memory_limit_mb: None,
                cpu_seconds: Some(1.25),
                retries: 0,
                recorded_as: None,
            },
        );
        let compact = state.to_writer_bytes().unwrap();
        let pretty = state.to_json().unwrap();
        assert!(
            compact.len() < pretty.len(),
            "compact JSON is strictly smaller than the pretty printer"
        );
        let parsed = CheckpointState::from_json(&String::from_utf8(compact).unwrap()).unwrap();
        assert_eq!(parsed.completed_rules, state.completed_rules);
        assert_eq!(parsed.running, state.running);
        assert_eq!(parsed.benchmarks.get("step_0").unwrap().wall_time_secs, 2.5);
    }

    #[test]
    fn cluster_images_serialize_only_when_recorded() {
        // Issue #1388: the per-rule image record is additive and legacy-safe
        // (empty stays out of the JSON), and a recorded digest resolves back
        // exactly — no sentinel or fabricated value appears.
        let mut state = CheckpointState::new();
        assert!(
            !serde_json::to_string(&state)
                .unwrap()
                .contains("cluster_images"),
            "an empty map must not serialize (legacy-skip convention)"
        );

        let mut map = BTreeMap::new();
        map.insert(
            "align".to_string(),
            ClusterImageRecord {
                render: ClusterImageRecord::IMAGE.to_string(),
                kind: "docker".to_string(),
                spec: "busybox:1.36".to_string(),
                image: "mirror.example.com/busybox:1.36".to_string(),
                resolved_digest: None,
            },
        );
        map.insert(
            "qc".to_string(),
            ClusterImageRecord {
                render: ClusterImageRecord::WRAPPER_FALLBACK.to_string(),
                kind: "conda".to_string(),
                spec: String::new(),
                image: "ubuntu:latest".to_string(),
                resolved_digest: None,
            },
        );
        state.record_cluster_images(map);

        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("cluster_images"));
        // An unresolved digest is absent, never a null claim or sentinel.
        assert!(
            !json.contains("resolved_digest"),
            "an unresolved digest must stay out of the artifact: {json}"
        );
        let mut back: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(back.cluster_images["align"].render, "image");
        assert_eq!(
            back.cluster_images["align"].image,
            "mirror.example.com/busybox:1.36"
        );
        assert_eq!(back.cluster_images["qc"].render, "wrapper-fallback");

        // A checkpoint written before this field existed loads with an empty
        // map (skip-serialized ⇒ absent ⇒ serde default).
        let legacy_json = serde_json::to_string(&CheckpointState::new()).unwrap();
        let legacy: CheckpointState = serde_json::from_str(&legacy_json).unwrap();
        assert!(legacy.cluster_images.is_empty());

        // Re-submission MERGES (a resume submits a subset; the predecessor's
        // records must survive) and overwrites a re-rendered rule.
        let mut resumed = BTreeMap::new();
        resumed.insert(
            "align".to_string(),
            ClusterImageRecord {
                render: ClusterImageRecord::IMAGE.to_string(),
                kind: "docker".to_string(),
                spec: "busybox:1.37".to_string(),
                image: "busybox:1.37".to_string(),
                resolved_digest: None,
            },
        );
        resumed.insert(
            "report".to_string(),
            ClusterImageRecord {
                render: ClusterImageRecord::SYSTEM.to_string(),
                kind: "system".to_string(),
                spec: String::new(),
                image: "ubuntu:latest".to_string(),
                resolved_digest: None,
            },
        );
        back.record_cluster_images(resumed);
        assert_eq!(back.cluster_images.len(), 3, "unsent rules must survive");
        assert_eq!(back.cluster_images["qc"].render, "wrapper-fallback");
        assert_eq!(
            back.cluster_images["align"].spec, "busybox:1.37",
            "a re-submitted rule's record is refreshed"
        );
    }

    #[test]
    fn cluster_resume_records_are_additive_and_legacy_bytes_unchanged() {
        // Issue #1427: the cluster identity + per-rule job ids are additive.
        // A checkpoint carrying neither serializes exactly as before (no new
        // key appears), and a pre-#1427 checkpoint round-trips byte-stably.
        let empty = CheckpointState::new();
        let json = serde_json::to_string(&empty).unwrap();
        assert!(
            !json.contains("cluster_run"),
            "absent record must not serialize"
        );
        assert!(
            !json.contains("cluster_jobs"),
            "empty map must not serialize"
        );

        // The exact pre-#1427 shape: every field here is required or
        // non-default, and no new key may be introduced by re-serialization.
        let legacy = r#"{"checkpoint_format_version":1,"completed_rules":["a"],"failed_rules":[],"benchmarks":{},"workflow_path":"/wf/p.oxoflow"}"#;
        let loaded: CheckpointState = serde_json::from_str(legacy).unwrap();
        assert!(loaded.cluster_run.is_none());
        assert!(loaded.cluster_jobs.is_empty());
        assert_eq!(
            serde_json::to_string(&loaded).unwrap(),
            legacy,
            "a legacy checkpoint must serialize back to the same bytes"
        );

        // Recorded state round-trips, round-ordered by rule (the BTreeMap
        // ordering is part of the persisted artifact contract).
        let mut ck = CheckpointState::new();
        ck.set_cluster_run(Some(ClusterRunRecord {
            profile: "slurm".to_string(),
            backend: "slurm".to_string(),
            queue: Some("gpu".to_string()),
            account: None,
            run_dir: Some("/wf/.oxo-flow/runs/20260101-000000".to_string()),
        }));
        let submitted_at = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        ck.record_cluster_job(
            "z_rule",
            ClusterJobRecord {
                job_id: "44_1".to_string(),
                array_base: Some("44".to_string()),
                backend: "slurm".to_string(),
                submitted_at,
                placement: None,
            },
        );
        ck.record_cluster_job(
            "a_rule",
            ClusterJobRecord {
                job_id: "45".to_string(),
                array_base: None,
                backend: "slurm".to_string(),
                submitted_at,
                placement: None,
            },
        );
        let with_jobs = ck.to_json().unwrap();
        assert!(
            with_jobs.find("\"a_rule\"").unwrap() < with_jobs.find("\"z_rule\"").unwrap(),
            "job records must persist in key order"
        );
        assert!(
            !with_jobs.contains("\"array_base\": null"),
            "a plain job must not persist a null array base"
        );
        let mut back: CheckpointState = serde_json::from_str(&with_jobs).unwrap();
        assert_eq!(back.cluster_run, ck.cluster_run);
        assert_eq!(back.cluster_jobs, ck.cluster_jobs);
        assert_eq!(
            back.unsettled_cluster_jobs()
                .map(|(r, _)| r)
                .collect::<Vec<_>>(),
            vec!["a_rule", "z_rule"]
        );

        // Terminal transitions clear the per-rule record, so a settled job is
        // never re-attached by a later resume; the cluster identity stays.
        back.clear_cluster_job("a_rule");
        assert!(!back.cluster_jobs.contains_key("a_rule"));
        assert!(back.cluster_run.is_some());
    }

    #[test]
    fn mark_completed_quiet_preserves_measured_benchmark() {
        // The "outputs up-to-date" skip path re-completes a rule with a
        // synthetic 0.0s placeholder; that must not overwrite the real
        // benchmark (Dashboard Total Runtime, `status --timing`, and
        // Prometheus duration gauges read these records; the synthetic
        // placeholder is filtered out by `is_synthetic_up_to_date`).
        let mut ck = CheckpointState::default();
        ck.mark_completed(
            "fastqc",
            BenchmarkRecord {
                rule: "fastqc".into(),
                wall_time_secs: 2.75,
                max_memory_mb: Some(512),
                memory_limit_mb: None,
                cpu_seconds: Some(2.1),
                retries: 0,
                recorded_as: None,
            },
        );
        ck.mark_completed_quiet("fastqc");
        assert!(ck.completed_rules.contains("fastqc"));
        assert_eq!(ck.benchmarks["fastqc"].wall_time_secs, 2.75);
        assert_eq!(ck.benchmarks["fastqc"].recorded_as, None);
        // And mark_completed still overwrites when a caller genuinely wants
        // to insert a new record (unchanged contract).
        ck.mark_completed(
            "fastqc",
            BenchmarkRecord {
                rule: "fastqc".into(),
                wall_time_secs: 0.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: Some("outputs up-to-date".into()),
            },
        );
        assert_eq!(
            ck.benchmarks["fastqc"].recorded_as.as_deref(),
            Some("outputs up-to-date")
        );
        assert!(ck.benchmarks["fastqc"].is_synthetic_up_to_date());
    }

    #[test]
    fn benchmark_record_classifies_only_up_to_date_markers_as_synthetic() {
        let bench = |recorded_as: Option<&str>| BenchmarkRecord {
            rule: "r".into(),
            wall_time_secs: 12.0,
            max_memory_mb: None,
            memory_limit_mb: None,
            cpu_seconds: None,
            retries: 0,
            recorded_as: recorded_as.map(str::to_string),
        };
        assert!(bench(Some(OUTPUTS_UP_TO_DATE_MARKER)).is_synthetic_up_to_date());
        assert!(is_synthetic_recorded_as(Some(OUTPUTS_UP_TO_DATE_MARKER)));
        // An adopted cluster measurement names its provenance but is real.
        assert!(!bench(Some("adopted from slurm job 101")).is_synthetic_up_to_date());
        assert!(!is_synthetic_recorded_as(Some(
            "adopted from slurm job 101"
        )));
        assert!(!bench(None).is_synthetic_up_to_date());
        assert!(!is_synthetic_recorded_as(None));
    }

    #[test]
    fn prometheus_metrics_exclude_synthetic_placeholders_and_keep_adopted_measurements() {
        let mut ck = CheckpointState::default();
        ck.mark_completed(
            "cached",
            BenchmarkRecord {
                rule: "cached".into(),
                wall_time_secs: 0.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: Some(OUTPUTS_UP_TO_DATE_MARKER.into()),
            },
        );
        let metrics = ck.to_prometheus_metrics();
        assert!(!metrics.contains("oxo_flow_rule_duration_seconds{rule=\"cached\"}"));
        assert!(
            !metrics.contains("oxo_flow_total_duration_seconds"),
            "a checkpoint with only synthetic placeholders has no measured total: {metrics}"
        );

        ck.mark_completed(
            "adopted",
            BenchmarkRecord {
                rule: "adopted".into(),
                wall_time_secs: 12.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: Some("adopted from slurm job 101".into()),
            },
        );
        ck.mark_completed(
            "measured",
            BenchmarkRecord {
                rule: "measured".into(),
                wall_time_secs: 2.5,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        let metrics = ck.to_prometheus_metrics();
        assert!(!metrics.contains("oxo_flow_rule_duration_seconds{rule=\"cached\"}"));
        assert!(metrics.contains("oxo_flow_rule_duration_seconds{rule=\"adopted\"} 12.000"));
        assert!(metrics.contains("oxo_flow_rule_duration_seconds{rule=\"measured\"} 2.500"));
        assert!(metrics.contains("oxo_flow_total_duration_seconds 14.500"));
    }

    #[test]
    fn record_run_captures_status_skip_reason_and_signal() {
        // Issue #498: rule_runs can now express a cancellation (or any
        // terminal status) distinct from a failure, and carry the
        // signal-death evidence.
        let mut ck = CheckpointState::default();
        let started_at = chrono::Utc::now() - chrono::Duration::seconds(3);
        let finished_at = chrono::Utc::now();
        let record = JobRecord {
            selected_backend: None,
            resources: None,
            rule: "slow_scan".into(),
            status: crate::executor::JobStatus::Cancelled,
            enqueued_at: None,
            started_at: Some(started_at),
            finished_at: Some(finished_at),
            exit_code: None,
            stdout: None,
            stderr: Some("[oxo-flow] command terminated by SIGTERM (15)".into()),
            command: Some("sleep 30".into()),
            retries: 0,
            skip_reason: Some("run aborted".into()),
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: Some(15),
        };
        ck.record_run(&record, &TailCapture::inline_only());
        let r = &ck.rule_runs["slow_scan"];
        assert_eq!(r.status.as_deref(), Some("cancelled"));
        assert_eq!(r.skip_reason.as_deref(), Some("run aborted"));
        assert_eq!(r.signal, Some(15));
        // Issue #1040 P3-3: the execution timestamps are part of the
        // persisted record, not dropped at the checkpoint boundary — status
        // consumers derive both `started_at` and a duration from them.
        assert_eq!(r.started_at, Some(started_at));
        assert_eq!(r.finished_at, Some(finished_at));
    }

    #[test]
    fn skip_marker_is_set_by_skips_and_cleared_by_real_attempts() {
        // Issue #1371 review I4: the marker lives beside rule_runs so a
        // no-op re-run does not erase the last real execution record.
        let mut ck = CheckpointState::default();
        ck.record_skipped_attempt("fastqc", "outputs up-to-date");
        assert_eq!(
            ck.skipped_attempts.get("fastqc").map(String::as_str),
            Some("outputs up-to-date")
        );

        let mut record = JobRecord {
            selected_backend: None,
            resources: None,
            rule: "fastqc".into(),
            status: crate::executor::JobStatus::Success,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: None,
        };
        ck.record_run(&record, &TailCapture::inline_only());
        assert!(
            !ck.skipped_attempts.contains_key("fastqc"),
            "a real attempt clears the skip marker"
        );

        record.status = crate::executor::JobStatus::Skipped;
        record.skip_reason = Some("outputs up-to-date".into());
        ck.record_run(&record, &TailCapture::inline_only());
        assert_eq!(
            ck.skipped_attempts.get("fastqc").map(String::as_str),
            Some("outputs up-to-date")
        );

        // A legacy checkpoint never carried the marker.
        let legacy = CheckpointState::from_json(
            r#"{"completed_rules": [], "failed_rules": [], "benchmarks": {}}"#,
        )
        .unwrap();
        assert!(legacy.skipped_attempts.is_empty());
    }

    #[test]
    fn begin_execution_pass_marks_preserved_work_until_it_really_runs() {
        // Issue #1371 re-review N1: a new invocation must not present a
        // preserved completion as work it performed.
        let mut ck = CheckpointState::default();
        ck.mark_completed(
            "kept",
            BenchmarkRecord {
                rule: "kept".into(),
                wall_time_secs: 2.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        ck.begin_execution_pass();
        assert!(
            ck.skipped_attempts.contains_key("kept"),
            "preserved work starts the invocation marked as not executed"
        );

        // An in-flight placeholder (the cluster submit record) must NOT
        // clear the marker: the invocation has not proved execution yet.
        let mut record = JobRecord {
            selected_backend: None,
            resources: None,
            rule: "kept".into(),
            status: crate::executor::JobStatus::Running,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: None,
        };
        ck.record_run(&record, &TailCapture::inline_only());
        assert!(
            ck.skipped_attempts.contains_key("kept"),
            "a Running placeholder does not prove execution"
        );

        // A terminal record does.
        record.status = crate::executor::JobStatus::Failed;
        ck.record_run(&record, &TailCapture::inline_only());
        assert!(
            !ck.skipped_attempts.contains_key("kept"),
            "a terminal attempt clears the preserved marker"
        );
    }

    #[test]
    fn demote_failed_to_cancelled_only_for_signal_deaths() {
        // Issue #498: the abort reconciliation may demote a failure to a
        // cancellation ONLY when the failure's evidence is a signal death
        // with no exit code — a self-caused failure (exit code) and a
        // legacy record (no status/signal fields) both keep their record.
        let mk = |record: JobRecord| {
            let mut ck = CheckpointState::default();
            ck.mark_failed(&record.rule);
            ck.record_run(&record, &TailCapture::inline_only());
            ck
        };
        let base = |status: crate::executor::JobStatus,
                    exit_code: Option<i32>,
                    signal: Option<i32>|
         -> JobRecord {
            JobRecord {
                selected_backend: None,
                resources: None,
                rule: "slow_scan".into(),
                status,
                enqueued_at: None,
                started_at: Some(chrono::Utc::now() - chrono::Duration::seconds(2)),
                finished_at: Some(chrono::Utc::now()),
                exit_code,
                stdout: None,
                stderr: None,
                command: Some("sleep 30".into()),
                retries: 0,
                skip_reason: None,
                max_rss_mb: None,
                cpu_seconds: None,
                caption: None,
                signal,
            }
        };

        // Signal death → demoted: out of failed_rules, record cancelled.
        let mut ck = mk(base(crate::executor::JobStatus::Failed, None, Some(15)));
        assert!(ck.demote_failed_to_cancelled(
            "slow_scan",
            "run aborted before this rule finished".into()
        ));
        assert!(!ck.failed_rules.contains("slow_scan"));
        let r = &ck.rule_runs["slow_scan"];
        assert_eq!(r.status.as_deref(), Some("cancelled"));
        assert!(r.stderr_tail.is_none() || r.signal == Some(15));
        assert!(
            r.started_at.is_some() && r.finished_at.is_some(),
            "demotion must preserve the execution timestamps (issue #1040 P3-3)"
        );

        // Exit-code failure → kept.
        let mut ck = mk(base(crate::executor::JobStatus::Failed, Some(1), None));
        assert!(!ck.demote_failed_to_cancelled("slow_scan", "run aborted".into()));
        assert!(ck.failed_rules.contains("slow_scan"));

        // Legacy record (no status/signal fields) → kept, never demoted.
        let mut ck = CheckpointState::default();
        ck.mark_failed("legacy");
        ck.rule_runs.insert(
            "legacy".into(),
            RuleRunRecord {
                exit_code: None,
                started_at: None,
                finished_at: None,
                command: None,
                stderr_tail: None,
                stdout_tail: None,
                caption: None,
                status: None,
                skip_reason: None,
                signal: None,
                ..Default::default()
            },
        );
        assert!(!ck.demote_failed_to_cancelled("legacy", "run aborted".into()));
        assert!(ck.failed_rules.contains("legacy"));
    }

    #[test]
    fn ancient_inputs_never_trigger_reexecution() {
        // Issue #469: an `ancient` input is excluded from the mtime
        // comparison — even strictly NEWER than the output, it must not
        // force re-execution; without the declaration it must.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("reads.fq"), b"READS").unwrap();
        std::fs::write(dir.path().join("ref.fa"), b"REF").unwrap();
        std::fs::write(dir.path().join("out.txt"), b"OUT").unwrap();
        // Pin explicit filetimes (issue #249 family): write order is not
        // enough on filesystems with coarse mtime granularity — equal
        // mtimes make reads.fq look "not older" than the output. T0 <
        // out < ref (ref is the ancient input).
        let t0 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        for (name, offset) in [("reads.fq", -120i64), ("out.txt", -60), ("ref.fa", 60)] {
            filetime::set_file_mtime(
                dir.path().join(name),
                filetime::FileTime::from_unix_time(t0 + offset, 0),
            )
            .unwrap();
        }
        let mk = |ancient: Vec<String>| crate::rule::Rule {
            name: "align".into(),
            input: vec!["ref.fa".to_string(), "reads.fq".to_string()].into(),
            output: vec!["out.txt".to_string()].into(),
            ancient,
            ..Default::default()
        };
        let values = HashMap::new();

        assert!(
            should_skip_rule_with_checksums(&mk(vec!["ref.fa".into()]), dir.path(), &values, None),
            "an ancient input must never trigger re-execution"
        );
        assert!(
            !should_skip_rule_with_checksums(&mk(vec![]), dir.path(), &values, None),
            "without the ancient declaration the fresh mtime forces re-execution"
        );

        // Manifest: the ancient input is not tracked; the regular one is.
        let rule = mk(vec!["ref.fa".into()]);
        let manifest = snapshot_input_manifest(
            &rule,
            dir.path(),
            &values,
            &crate::storage::StorageResolver::with_local(),
            None,
        )
        .unwrap()
        .expect("manifest exists for the regular input");
        assert!(
            manifest.iter().any(|e| e.path == "reads.fq"),
            "regular inputs stay tracked: {manifest:?}"
        );
        assert!(
            !manifest.iter().any(|e| e.path == "ref.fa"),
            "ancient inputs must be excluded from the input manifest: {manifest:?}"
        );
    }

    #[test]
    fn ancient_template_matches_expanded_input() {
        // An ancient declaration carrying an engine wildcard matches the
        // expanded input structurally.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("refs")).unwrap();
        std::fs::write(dir.path().join("refs/hg38.fa"), b"R").unwrap();
        std::fs::write(dir.path().join("out.txt"), b"O").unwrap();
        let t0 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        filetime::set_file_mtime(
            dir.path().join("refs/hg38.fa"),
            filetime::FileTime::from_unix_time(t0 + 60, 0),
        )
        .unwrap();
        filetime::set_file_mtime(
            dir.path().join("out.txt"),
            filetime::FileTime::from_unix_time(t0 - 60, 0),
        )
        .unwrap();
        let rule = crate::rule::Rule {
            name: "align".into(),
            input: vec!["refs/hg38.fa".to_string()].into(),
            output: vec!["out.txt".to_string()].into(),
            ancient: vec!["refs/{build}.fa".to_string()],
            ..Default::default()
        };
        assert!(
            should_skip_rule_with_checksums(&rule, dir.path(), &HashMap::new(), None),
            "an ancient template declaration must cover its expanded input"
        );
    }

    #[test]
    fn checkpoint_json_is_insertion_order_independent() {
        // checkpoint.json is the provenance/audit artifact (resume,
        // `provenance verify`): identical state must serialize to identical
        // bytes regardless of the order keys were inserted in — which with
        // HashMap/HashSet fields used to vary per process and defeat
        // byte-level diffs between runs. BTreeMap/BTreeSet fields pin the
        // order to sorted.
        let build = |order: &[&str]| -> CheckpointState {
            let mut ck = CheckpointState::default();
            for rule in order {
                ck.completed_rules.insert(rule.to_string());
                ck.checksums
                    .insert(format!("out/{rule}.txt"), format!("sha256:{rule}"));
                ck.config_snapshot
                    .insert(format!("k_{rule}"), rule.to_string());
            }
            ck
        };
        let forward = build(&["r1", "r2", "r3"]);
        let backward = build(&["r3", "r2", "r1"]);
        assert_eq!(
            forward.to_json().unwrap(),
            backward.to_json().unwrap(),
            "identical checkpoint state must serialize identically regardless of insertion order"
        );
    }

    #[test]
    fn output_pattern_domains_serialize_canonically() {
        // #528: each domain combo is a HashMap — its key order is
        // per-process random, and the combo list followed discovery order.
        // Identical state must still produce identical checkpoint bytes,
        // whatever order the keys were inserted in and whichever combo was
        // discovered first.
        use crate::wildcard::WildcardValues;
        let build = |first: bool| -> CheckpointState {
            let mut ck = CheckpointState::default();
            let mut combo_a = WildcardValues::new();
            combo_a.insert("build".to_string(), "37".to_string());
            combo_a.insert("part".to_string(), "1".to_string());
            let mut combo_b = WildcardValues::new();
            combo_b.insert("part".to_string(), "2".to_string());
            combo_b.insert("build".to_string(), "38".to_string());
            let combos = if first {
                vec![combo_a, combo_b]
            } else {
                vec![combo_b, combo_a]
            };
            ck.record_output_pattern_domain("idx/{build}/{part}.bt2", combos);
            ck
        };
        let forward = build(true);
        let backward = build(false);
        assert_eq!(
            forward.to_json().unwrap(),
            backward.to_json().unwrap(),
            "identical domains must serialize identically regardless of HashMap order"
        );
        // Round-trip: resume reads the canonical form back into HashMaps.
        let loaded = CheckpointState::from_json(&forward.to_json().unwrap()).unwrap();
        let combos = loaded
            .output_pattern_domains
            .get("idx/{build}/{part}.bt2")
            .unwrap();
        assert_eq!(combos.len(), 2);
        assert!(
            combos
                .iter()
                .any(|c| c.get("build").map(String::as_str) == Some("37"))
        );
        assert!(
            combos
                .iter()
                .any(|c| c.get("part").map(String::as_str) == Some("2"))
        );
    }

    #[test]
    fn checkpoint_save_is_atomic_and_leaves_no_tmp() {
        // issue #194 A1: the save goes through a sibling tmp + rename, so a
        // failed save never leaves a partial tmp behind and a successful one
        // yields a fully-parseable document.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checkpoint.json");
        let mut ck = CheckpointState::default();
        ck.completed_rules.insert("rule_a".to_string());
        ck.save_to_file(&path).unwrap();
        assert!(path.exists());
        assert!(!dir_has_staged_tmp(dir.path()));
        let loaded = CheckpointState::load_from_file(&path).unwrap();
        assert!(loaded.completed_rules.contains("rule_a"));
        // A second save overwrites cleanly.
        ck.completed_rules.insert("rule_b".to_string());
        ck.save_to_file(&path).unwrap();
        let loaded = CheckpointState::load_from_file(&path).unwrap();
        assert!(loaded.completed_rules.contains("rule_b"));
        assert!(!dir_has_staged_tmp(dir.path()));
    }

    #[test]
    fn parse_checkpoint_max_bytes_fallback_matrix() {
        // issue #1520 OPT-05: unset -> default; invalid/zero -> default (with a
        // warning the test cannot observe, but the value must be the default);
        // a valid positive integer is honored, whitespace-trimmed.
        assert_eq!(
            parse_checkpoint_max_bytes(None),
            DEFAULT_CHECKPOINT_MAX_BYTES
        );
        assert_eq!(
            parse_checkpoint_max_bytes(Some("0")),
            DEFAULT_CHECKPOINT_MAX_BYTES
        );
        assert_eq!(
            parse_checkpoint_max_bytes(Some("not-a-number")),
            DEFAULT_CHECKPOINT_MAX_BYTES
        );
        assert_eq!(
            parse_checkpoint_max_bytes(Some("  ")),
            DEFAULT_CHECKPOINT_MAX_BYTES
        );
        assert_eq!(parse_checkpoint_max_bytes(Some("1048576")), 1_048_576);
        assert_eq!(parse_checkpoint_max_bytes(Some("  4096  ")), 4096);
    }

    #[cfg(unix)]
    #[test]
    fn load_from_file_rejects_fifo_without_hanging() {
        // issue #1520 OPT-05 / FIFO-hang family #695/#706/#713/#714/#735: a
        // writer-less FIFO at the checkpoint path must be rejected by the
        // stat-first gate. If the gate were removed, `std::fs::read_to_string`
        // would block on `open(2)` forever and this test would hang.
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("checkpoint.json");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo must exist on unix");
        assert!(status.success(), "mkfifo failed");

        let err = CheckpointState::load_from_file(&fifo)
            .expect_err("a FIFO must be rejected, not opened");
        let msg = err.to_string();
        assert!(
            msg.contains("not a regular file"),
            "error must name the non-regular rejection: {msg}"
        );
    }

    #[test]
    fn load_from_file_rejects_oversized_regular_file() {
        // issue #1520 OPT-05: a regular file over the cap is rejected with an
        // error naming the size and the cap. The cap is injected directly so
        // the test never writes a 256 MiB fixture.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checkpoint.json");
        write_file(dir.path(), "checkpoint.json", "0123456789");
        let err = CheckpointState::load_from_file_with_cap(&path, 4)
            .expect_err("a file over the cap must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("10 bytes"), "error must name the size: {msg}");
        assert!(msg.contains("4-byte"), "error must name the cap: {msg}");
        assert!(
            msg.contains(CHECKPOINT_MAX_BYTES_ENV),
            "error must name the override env var: {msg}"
        );
    }

    #[test]
    fn load_from_file_preserves_missing_and_valid_contracts() {
        // issue #1520 OPT-05: the gate must not change the historical contract.
        // A missing path still fails the read (a Checkpoint error, #1844); a
        // valid regular file still loads.
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("absent.json");
        assert!(
            CheckpointState::load_from_file(&missing).is_err(),
            "a missing checkpoint must still error (unchanged contract)"
        );

        let path = dir.path().join("checkpoint.json");
        let mut ck = CheckpointState::default();
        ck.completed_rules.insert("rule_x".to_string());
        ck.save_to_file(&path).unwrap();
        let loaded = CheckpointState::load_from_file(&path).unwrap();
        assert!(loaded.completed_rules.contains("rule_x"));
    }

    /// Issue #1844: every checkpoint load failure is the typed
    /// [`OxoFlowError::Checkpoint`] variant (never `Config`), so a CLI
    /// `--json` consumer can tell a checkpoint problem from a workflow
    /// parse/config error (`CHECKPOINT` vs `PARSE`).
    #[test]
    fn load_failures_are_the_typed_checkpoint_error() {
        let dir = tempfile::tempdir().unwrap();

        let missing = dir.path().join("absent.json");
        let err =
            CheckpointState::load_from_file(&missing).expect_err("a missing checkpoint must error");
        assert!(
            matches!(err, OxoFlowError::Checkpoint { path: Some(ref p), .. } if p == &missing),
            "missing checkpoint must be Checkpoint{{path: Some(_)}}: {err:?}"
        );

        let malformed = dir.path().join("malformed.json");
        write_file(dir.path(), "malformed.json", "{ this is not valid json");
        let err = CheckpointState::load_from_file(&malformed)
            .expect_err("a malformed checkpoint must error");
        assert!(
            matches!(err, OxoFlowError::Checkpoint { path: Some(ref p), ref message } if p == &malformed && message.contains("failed to deserialize checkpoint from")),
            "malformed checkpoint must be Checkpoint{{path: Some(_)}}: {err:?}"
        );

        let from_json =
            CheckpointState::from_json("{ not json").expect_err("from_json on bad JSON must error");
        assert!(
            matches!(from_json, OxoFlowError::Checkpoint { path: None, .. }),
            "from_json failure must be Checkpoint{{path: None}}: {from_json:?}"
        );

        let oversized = dir.path().join("oversized.json");
        write_file(dir.path(), "oversized.json", "0123456789");
        let err = CheckpointState::load_from_file_with_cap(&oversized, 4)
            .expect_err("oversized checkpoint must error");
        assert!(
            matches!(err, OxoFlowError::Checkpoint { .. }),
            "oversized checkpoint must be Checkpoint: {err:?}"
        );

        #[cfg(unix)]
        {
            let fifo = dir.path().join("fifo.json");
            let status = std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .expect("mkfifo must exist on unix");
            assert!(status.success(), "mkfifo failed");
            let err = CheckpointState::load_from_file(&fifo)
                .expect_err("a FIFO must be rejected, not opened");
            assert!(
                matches!(err, OxoFlowError::Checkpoint { .. }),
                "FIFO checkpoint must be Checkpoint: {err:?}"
            );

            let target = dir.path().join("target.json");
            CheckpointState::new().save_to_file(&target).unwrap();
            let link = dir.path().join("link.json");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let err = CheckpointState::load_from_file_nofollow(&link)
                .expect_err("a symlinked checkpoint must be refused");
            assert!(
                matches!(err, OxoFlowError::Checkpoint { .. }),
                "symlink refusal must be Checkpoint: {err:?}"
            );
        }
    }

    /// Any leftover `*.tmp` sibling (staged names are unique per call now,
    /// so the no-litter assertion must scan the directory, not one name).
    fn dir_has_staged_tmp(dir: &Path) -> bool {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .any(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            })
            .unwrap_or(false)
    }

    #[test]
    fn checkpoint_save_failure_cleans_tmp() {
        // Rename fails when the target path is a directory: the error must
        // surface AND the tmp sibling must be removed (no litter).
        let dir = tempfile::tempdir().unwrap();
        let target_dir = dir.path().join("checkpoint.json");
        std::fs::create_dir(&target_dir).unwrap();
        let ck = CheckpointState::default();
        assert!(ck.save_to_file(&target_dir).is_err());
        assert!(!dir_has_staged_tmp(dir.path()));
    }

    #[test]
    fn checkpoint_staged_names_are_unique_per_call() {
        // Concurrent saves (rule completion racing an abort-path save) must
        // never share a staged file: each call gets a fresh name, so one
        // save's rename cannot yank another's staged file (live ENOENT seen
        // on the abort path with the old fixed `.tmp` name).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("checkpoint.json");
        let a = unique_staged_path(&path);
        let b = unique_staged_path(&path);
        assert_ne!(a, b, "staged names must be unique within a process");
        assert!(a.starts_with(dir.path()));
        assert!(a.to_string_lossy().ends_with(".tmp"));
    }

    #[test]
    fn checksum_aware_skip_uses_content_identity_over_mtime() {
        // issue #194 B2: with a recorded checksum for every output, a fresh
        // mtime alone must NOT decide reuse — matching content skips even
        // when the input is newer (touch), diverging content re-executes
        // even when mtimes look fresh.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("in.txt"), "input").unwrap();
        std::fs::write(dir.path().join("out.txt"), "content-v1").unwrap();
        let rule = crate::rule::Rule {
            name: "r".to_string(),
            input: vec!["in.txt".to_string()].into(),
            output: vec!["out.txt".to_string()].into(),
            ..Default::default()
        };
        let recorded: BTreeMap<String, String> = [(
            "out.txt".to_string(),
            format!("sha256:{}", sha256_hex(b"content-v1")),
        )]
        .into_iter()
        .collect();

        // Input made NEWER than the output (mtime path would re-execute):
        // the recorded checksum matches, so the skip still holds.
        filetime_touch_newer(dir.path().join("in.txt"));
        assert!(
            should_skip_rule_with_checksums(&rule, dir.path(), &HashMap::new(), Some(&recorded)),
            "matching content must skip even when the input mtime is newer"
        );

        // Content diverged (simulated rewrite): even fresh mtimes must
        // re-execute.
        std::fs::write(dir.path().join("out.txt"), "content-v2").unwrap();
        assert!(
            !should_skip_rule_with_checksums(&rule, dir.path(), &HashMap::new(), Some(&recorded)),
            "diverging content must re-execute despite fresh-looking mtime"
        );
    }

    /// SHA-256 hex for the test above (the production hash is
    /// `compute_file_checksum`; hashing bytes directly keeps the test free
    /// of file-format coupling).
    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::Digest;
        let digest = sha2::Sha256::digest(bytes);
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// MD5 hex for the E6 per-rule checksum tests (production hashing is
    /// `hash_file_with_algorithm`; hashing bytes directly keeps the test
    /// free of file-format coupling).
    fn md5_hex(bytes: &[u8]) -> String {
        use md5::Digest;
        let digest = md5::Md5::digest(bytes);
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// E6: the algorithm dispatch parses documented specs, round-trips the
    /// recorded prefix, and refuses unknown spellings.
    #[test]
    fn output_checksum_algorithm_parses_specs_and_prefixes() {
        use OutputChecksumAlgorithm::{Md5, Sha256};
        assert_eq!(
            OutputChecksumAlgorithm::from_rule_spec("sha256"),
            Some(Sha256)
        );
        assert_eq!(OutputChecksumAlgorithm::from_rule_spec("md5"), Some(Md5));
        assert_eq!(
            OutputChecksumAlgorithm::from_recorded_prefix("sha256:deadbeef"),
            Some(Sha256)
        );
        assert_eq!(
            OutputChecksumAlgorithm::from_recorded_prefix("md5:deadbeef"),
            Some(Md5)
        );
        // Unknown spec and unknown/missing recorded prefix degrade to None.
        assert_eq!(OutputChecksumAlgorithm::from_rule_spec("crc32"), None);
        assert_eq!(
            OutputChecksumAlgorithm::from_recorded_prefix("crc32:deadbeef"),
            None
        );
        assert_eq!(
            OutputChecksumAlgorithm::from_recorded_prefix("deadbeef"),
            None
        );
        assert_eq!(Sha256.prefix(), "sha256");
        assert_eq!(Md5.prefix(), "md5");
    }

    /// E6: per-algorithm hashing produces the documented `algo:hex` record
    /// shape, and the sha256 wrapper keeps its exact legacy output.
    #[test]
    fn hash_file_with_algorithm_matches_reference_digests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.txt");
        std::fs::write(&path, b"checksum-algorithm-content").unwrap();

        let sha = hash_file_with_algorithm(&path, OutputChecksumAlgorithm::Sha256).unwrap();
        assert_eq!(
            sha,
            format!("sha256:{}", sha256_hex(b"checksum-algorithm-content"))
        );
        // `compute_file_checksum` must stay the exact sha256 wrapper it has
        // always been — provenance flows and input manifests depend on it.
        assert_eq!(compute_file_checksum(&path).unwrap(), sha);

        let md5 = hash_file_with_algorithm(&path, OutputChecksumAlgorithm::Md5).unwrap();
        assert_eq!(
            md5,
            format!("md5:{}", md5_hex(b"checksum-algorithm-content"))
        );
    }

    /// E6: the freshness gate verifies with the algorithm the record
    /// declares — md5-recorded outputs skip when content matches and
    /// re-execute when tampered, and an unknown prefix degrades to the
    /// mtime path instead of failing the run.
    #[test]
    fn checksum_aware_skip_dispatches_on_recorded_prefix() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), "content-v1").unwrap();
        let rule = crate::rule::Rule {
            name: "r".to_string(),
            output: vec!["out.txt".to_string()].into(),
            ..Default::default()
        };

        // md5 record + unchanged content → skip (the whole point of E6:
        // verification must not silently force sha256).
        let md5_recorded: BTreeMap<String, String> = [(
            "out.txt".to_string(),
            format!("md5:{}", md5_hex(b"content-v1")),
        )]
        .into_iter()
        .collect();
        assert!(
            should_skip_rule_with_checksums(
                &rule,
                dir.path(),
                &HashMap::new(),
                Some(&md5_recorded)
            ),
            "md5-recorded output with matching content must skip"
        );

        // Tampered content → re-execute despite the file being fresh.
        std::fs::write(dir.path().join("out.txt"), "tampered").unwrap();
        assert!(
            !should_skip_rule_with_checksums(
                &rule,
                dir.path(),
                &HashMap::new(),
                Some(&md5_recorded)
            ),
            "md5-recorded output with diverging content must re-execute"
        );

        // Unknown prefix → not verifiable, degrade to the mtime path (skip
        // here because out.txt is newer than nothing) — never fail the run.
        let unknown: BTreeMap<String, String> =
            [("out.txt".to_string(), "crc32:deadbeef".to_string())]
                .into_iter()
                .collect();
        assert!(
            should_skip_rule_with_checksums(&rule, dir.path(), &HashMap::new(), Some(&unknown)),
            "unverifiable records must degrade to the mtime path"
        );

        // A bare (legacy) record with no prefix is not verifiable — it
        // degrades to the mtime path (skip here: the rule has no inputs, so
        // a fresh mtime is fresh enough).
        std::fs::write(dir.path().join("out.txt"), "content-v1").unwrap();
        let bare: BTreeMap<String, String> = [("out.txt".to_string(), sha256_hex(b"content-v1"))]
            .into_iter()
            .collect();
        assert!(
            should_skip_rule_with_checksums(&rule, dir.path(), &HashMap::new(), Some(&bare)),
            "bare sha256 record (legacy shape) with matching content must skip"
        );
    }

    /// Bump `path`'s mtime forward one second (test helper; production
    /// never mutates mtimes).
    fn filetime_touch_newer(path: std::path::PathBuf) {
        let md = std::fs::metadata(&path).unwrap();
        let modified = md.modified().unwrap();
        let future = modified + std::time::Duration::from_secs(2);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(future)
            .unwrap();
    }

    /// A character device output must never read as up to date (audit B4):
    /// its mtime is effectively constant, so the mtime comparison would skip
    /// the rule forever regardless of what the rule was supposed to produce.
    /// `/dev/null` is the only portable char device a test can declare.
    #[cfg(unix)]
    #[test]
    fn character_device_output_is_never_fresh() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("in.txt"), "input").unwrap();
        let rule = crate::rule::Rule {
            name: "devnull".to_string(),
            input: vec!["in.txt".to_string()].into(),
            output: vec!["/dev/null".to_string()].into(),
            ..Default::default()
        };
        assert!(
            !should_skip_rule_with_checksums(&rule, dir.path(), &HashMap::new(), None),
            "a char-device output must be re-executed, never skipped as up to date"
        );
        // A regular output under the same inputs stays skippable: the gate is
        // about the file TYPE, not the absolute path.
        let regular = crate::rule::Rule {
            name: "regular".to_string(),
            input: vec!["in.txt".to_string()].into(),
            output: vec!["out.txt".to_string()].into(),
            ..Default::default()
        };
        std::fs::write(dir.path().join("out.txt"), "out").unwrap();
        // Pin explicit filetimes: a fresh tempdir can host both writes inside
        // one filesystem timestamp tick, and equal mtimes read as "not
        // fresher than input" — an mtime-comparison flake, not a gate bug
        // (issue #249 family). in.txt strictly older than out.txt.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        filetime::set_file_mtime(
            dir.path().join("in.txt"),
            filetime::FileTime::from_unix_time(now.as_secs() as i64 - 60, 0),
        )
        .unwrap();
        filetime::set_file_mtime(
            dir.path().join("out.txt"),
            filetime::FileTime::from_unix_time(now.as_secs() as i64, 0),
        )
        .unwrap();
        assert!(
            should_skip_rule_with_checksums(&regular, dir.path(), &HashMap::new(), None),
            "a regular file output with fresh mtime must still skip"
        );
    }

    /// A checkpoint written by another workflow must be reported as foreign
    /// (audit B8) — even when the two workflows share rule names and output
    /// paths, their artifacts must not be reused — while a checkpoint from
    /// the same workflow (same path, different spelling) is not.
    #[test]
    fn foreign_workflow_detection_and_reuse_invalidation() {
        let dir = tempfile::tempdir().unwrap();
        let wf_a = dir.path().join("a.oxoflow");
        let wf_b = dir.path().join("b.oxoflow");
        std::fs::write(&wf_a, "").unwrap();
        std::fs::write(&wf_b, "").unwrap();

        let mut ck = CheckpointState::new();
        // No recorded path: legacy checkpoint, caller keeps the old behavior.
        assert_eq!(ck.foreign_workflow(&wf_a), None);

        ck.set_workflow_path(&wf_a);
        ck.completed_rules.insert("fastqc".to_string());
        ck.checksums
            .insert("out.txt".to_string(), "sha256:deadbeef".to_string());
        ck.rule_fingerprints
            .insert("fastqc".to_string(), "sha256:01".to_string());
        assert_eq!(ck.foreign_workflow(&wf_a), Some(false));
        assert_eq!(ck.foreign_workflow(&wf_b), Some(true));

        // Dropping the reuse records leaves nothing to reuse.
        ck.invalidate_reuse_records();
        assert!(ck.completed_rules.is_empty());
        assert!(ck.checksums.is_empty());
        assert!(ck.rule_fingerprints.is_empty());
    }

    /// In-memory cloud backend with a mutable etag per key — the semantic
    /// proof for issue #78 P2 (same-size remote rewrites invalidate).
    struct FakeCloudStorage {
        etags: Arc<Mutex<HashMap<String, String>>>,
    }

    #[async_trait::async_trait]
    impl StorageBackend for FakeCloudStorage {
        async fn exists(&self, path: &StoragePath) -> Result<bool> {
            Ok(self.etags.lock().unwrap().contains_key(&path.raw))
        }

        async fn head(&self, path: &StoragePath) -> Result<Option<RemoteStat>> {
            let etag = self.etags.lock().unwrap().get(&path.raw).cloned();
            Ok(etag.map(|e| RemoteStat {
                size: 100,
                etag: Some(e),
            }))
        }

        async fn read_to_string(&self, _path: &StoragePath) -> Result<String> {
            Ok(String::new())
        }

        async fn read_range(
            &self,
            _path: &StoragePath,
            _offset: u64,
            len: usize,
        ) -> Result<Vec<u8>> {
            Ok(vec![0u8; len])
        }

        async fn write(&self, _path: &StoragePath, _data: &[u8]) -> Result<()> {
            Ok(())
        }

        async fn stage(&self, _path: &StoragePath, _workdir: &Path) -> Result<PathBuf> {
            Ok(PathBuf::new())
        }

        async fn upload(&self, _local: &Path, _remote: &StoragePath) -> Result<()> {
            Ok(())
        }

        fn name(&self) -> &'static str {
            "fake-cloud"
        }
    }

    fn remote_rule() -> Rule {
        Rule {
            name: "remote-consumer".to_string(),
            input: FilePatterns::List(vec!["s3://bucket/key".to_string()]),
            output: FilePatterns::List(vec!["out.txt".to_string()]),
            shell: Some("true".to_string()),
            ..Default::default()
        }
    }

    fn resolver_with_fake(fake: Arc<FakeCloudStorage>) -> StorageResolver {
        let mut resolver = StorageResolver::with_local();
        resolver.add_backend(StorageScheme::S3, fake);
        resolver
    }

    fn snapshot_remote(rule: &Rule, resolver: &StorageResolver) -> Option<InputManifest> {
        snapshot_input_manifest(rule, Path::new("."), &HashMap::new(), resolver, None).unwrap()
    }

    #[tokio::test]
    async fn same_size_etag_change_invalidates_remote_input() {
        let fake = Arc::new(FakeCloudStorage {
            etags: Arc::new(Mutex::new(HashMap::from([(
                "s3://bucket/key".to_string(),
                "v1".to_string(),
            )]))),
        });
        let resolver = resolver_with_fake(fake.clone());
        let rule = remote_rule();

        let recorded = snapshot_remote(&rule, &resolver).expect("remote input snapshots");
        assert_eq!(recorded.len(), 1);
        let remote = recorded[0].remote.as_ref().expect("remote entry recorded");
        assert_eq!(remote.scheme, "s3");
        assert_eq!(remote.etag.as_deref(), Some("v1"));

        // Same size, new etag → invalidated (the exact issue #78 P2 scenario).
        *fake
            .etags
            .lock()
            .unwrap()
            .get_mut("s3://bucket/key")
            .unwrap() = "v2".to_string();
        let current = snapshot_remote(&rule, &resolver).unwrap();
        assert!(!manifests_match(&recorded, &current));

        // Unchanged etag → still matches.
        let again = snapshot_remote(&rule, &resolver).unwrap();
        assert!(manifests_match(&current, &again));
    }

    fn entry(remote: Option<RemoteManifestEntry>) -> InputManifestEntry {
        InputManifestEntry {
            path: "k".to_string(),
            size: 100,
            mtime_nanos: 0,
            hash: None,
            remote,
            is_symlink: false,
            link_target: None,
        }
    }

    fn remote_entry(scheme: &str, size: u64, etag: Option<&str>) -> Option<RemoteManifestEntry> {
        Some(RemoteManifestEntry {
            scheme: scheme.to_string(),
            key: "s3://b/k".to_string(),
            size,
            etag: etag.map(str::to_string),
        })
    }

    #[test]
    fn manifests_match_remote_matrix() {
        let r = remote_entry("s3", 100, Some("a"));
        // etag equal → match
        assert!(manifests_match(
            &[entry(remote_entry("s3", 100, Some("a")))],
            &[entry(remote_entry("s3", 100, Some("a")))]
        ));
        // etag differs → mismatch
        assert!(!manifests_match(
            &[entry(remote_entry("s3", 100, Some("a")))],
            &[entry(remote_entry("s3", 100, Some("b")))]
        ));
        // size differs → mismatch
        assert!(!manifests_match(
            &[entry(remote_entry("s3", 100, Some("a")))],
            &[entry(remote_entry("s3", 200, Some("a")))]
        ));
        // scheme differs → mismatch
        assert!(!manifests_match(
            &[entry(remote_entry("s3", 100, Some("a")))],
            &[entry(remote_entry("gs", 100, Some("a")))]
        ));
        // etag unavailable on both sides → size decides
        assert!(manifests_match(
            &[entry(remote_entry("s3", 100, None))],
            &[entry(remote_entry("s3", 100, None))]
        ));
        assert!(!manifests_match(
            &[entry(remote_entry("s3", 100, None))],
            &[entry(remote_entry("s3", 200, None))]
        ));
        // local vs remote → mismatch
        assert!(!manifests_match(
            &[entry(None)],
            &[entry(remote_entry("s3", 100, Some("a")))]
        ));
        assert!(!manifests_match(
            &[entry(remote_entry("s3", 100, Some("a")))],
            &[entry(None)]
        ));
        // local vs local unchanged behaviour
        let local = entry(None);
        assert!(manifests_match(
            std::slice::from_ref(&local),
            std::slice::from_ref(&local)
        ));
        let _ = r;
    }

    fn small_file_manifest(dir: &Path, name: &str, content: &[u8]) -> InputManifest {
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        let rule = Rule {
            name: "r".to_string(),
            input: FilePatterns::List(vec![name.to_string()]),
            ..Default::default()
        };
        snapshot_input_manifest(
            &rule,
            dir,
            &Default::default(),
            &StorageResolver::with_local(),
            None,
        )
        .unwrap()
        .expect("small file input snapshots")
    }

    #[test]
    fn manifest_snapshot_hashes_small_files() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = small_file_manifest(dir.path(), "in.txt", b"data");
        let entry = &manifest[0];
        assert_eq!(entry.size, 4);
        let hash = entry
            .hash
            .as_deref()
            .expect("small files get content hashes");
        assert!(hash.starts_with("sha256:"), "{hash}");
    }

    #[test]
    fn manifest_snapshot_skips_hash_for_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.bam");
        // Sparse file: declares the size without writing 64 MiB.
        std::fs::File::create(&big)
            .unwrap()
            .set_len(MANIFEST_HASH_MAX_BYTES + 1)
            .unwrap();
        let rule = Rule {
            name: "r".to_string(),
            input: FilePatterns::List(vec!["big.bam".to_string()]),
            ..Default::default()
        };
        let manifest = snapshot_input_manifest(
            &rule,
            dir.path(),
            &Default::default(),
            &StorageResolver::with_local(),
            None,
        )
        .unwrap()
        .unwrap();
        assert!(
            manifest[0].hash.is_none(),
            "files above the threshold keep the size+mtime policy"
        );
    }

    #[test]
    fn manifests_match_detects_same_size_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let before = small_file_manifest(dir.path(), "in.txt", b"aaaa");
        std::fs::write(dir.path().join("in.txt"), b"bbbb").unwrap();
        let after = small_file_manifest(dir.path(), "in.txt", b"bbbb");

        assert!(manifests_match(&before, &before));
        assert!(
            !manifests_match(&before, &after),
            "same size + different content must invalidate (hash policy)"
        );
    }

    #[test]
    fn manifests_match_legacy_entries_keep_size_mtime_policy() {
        // Pre-hash checkpoints have entries without hashes: they compare
        // size+mtime against a fresh snapshot (which now carries hashes)
        // instead of invalidating everything once.
        let recorded = vec![InputManifestEntry {
            path: "in.txt".to_string(),
            size: 4,
            mtime_nanos: 42,
            hash: None,
            remote: None,
            is_symlink: false,
            link_target: None,
        }];
        let current = vec![InputManifestEntry {
            path: "in.txt".to_string(),
            size: 4,
            mtime_nanos: 42,
            hash: Some("sha256:abc".to_string()),
            remote: None,
            is_symlink: false,
            link_target: None,
        }];
        assert!(manifests_match(&recorded, &current));

        let current_changed = vec![InputManifestEntry {
            path: "in.txt".to_string(),
            size: 5,
            mtime_nanos: 42,
            hash: Some("sha256:abc".to_string()),
            remote: None,
            is_symlink: false,
            link_target: None,
        }];
        assert!(!manifests_match(&recorded, &current_changed));
    }

    #[test]
    fn manifests_match_hash_wins_over_mtime() {
        let recorded = vec![InputManifestEntry {
            path: "in.txt".to_string(),
            size: 4,
            mtime_nanos: 1,
            hash: Some("sha256:abc".to_string()),
            remote: None,
            is_symlink: false,
            link_target: None,
        }];
        let current = vec![InputManifestEntry {
            path: "in.txt".to_string(),
            size: 4,
            mtime_nanos: 999,
            hash: Some("sha256:abc".to_string()),
            remote: None,
            is_symlink: false,
            link_target: None,
        }];
        // Content identical: an mtime-only touch no longer invalidates.
        assert!(manifests_match(&recorded, &current));
    }

    #[test]
    fn manifest_changes_lists_added_removed_and_changed_paths() {
        fn local(path: &str, size: u64, mtime: i128, hash: Option<&str>) -> InputManifestEntry {
            InputManifestEntry {
                path: path.to_string(),
                size,
                mtime_nanos: mtime,
                hash: hash.map(str::to_string),
                remote: None,
                is_symlink: false,
                link_target: None,
            }
        }
        let recorded = vec![
            local("a.txt", 10, 100, Some("sha256:aaa")),
            local("b.txt", 20, 200, Some("sha256:bbb")),
            local("gone.txt", 5, 50, None),
        ];
        let current = vec![
            // mtime moved but the content hash matches — not a change.
            local("a.txt", 10, 999, Some("sha256:aaa")),
            // Same path, different content — a real change.
            local("b.txt", 20, 200, Some("sha256:CHANGED")),
            local("new.txt", 1, 1, None),
        ];
        let changes = manifest_changes(&recorded, &current);
        let described: Vec<String> = changes.iter().map(|c| c.describe()).collect();
        // b.txt changed by content hash only (size/mtime equal) — describe()
        // must surface the hash drift, not a bare "(changed)".
        assert_eq!(
            described,
            vec![
                "b.txt: 20 B @1970-01-01T00:00:00Z → 20 B @1970-01-01T00:00:00Z (content sha256:bbb → sha256:CHANGED)",
                "gone.txt (removed)",
                "new.txt (added)"
            ]
        );
        // The Changed variant carries the old→new facts for richer surfaces.
        assert!(matches!(
            changes[0].kind,
            ManifestChangeKind::Changed {
                was_symlink: false,
                is_symlink: false,
                ..
            }
        ));
        assert!(!manifests_match(&recorded, &current));
    }

    #[test]
    fn manifest_change_describe_labels_truncation_and_symlinks() {
        // Size collapse to zero is the vendor-data incident shape (issue
        // #926): it must read as TRUNCATED, not a plain content update.
        let truncated = ManifestChange {
            path: "raw/X.fastq.gz".to_string(),
            kind: ManifestChangeKind::Changed {
                old_size: 22_730_381_448,
                new_size: 0,
                old_mtime_nanos: 1_700_000_000_000_000_000,
                new_mtime_nanos: 1_760_000_000_000_000_000,
                old_hash: Some("sha256:vendor-aaaa".to_string()),
                new_hash: None,
                was_symlink: true,
                is_symlink: true,
            },
        };
        let d = truncated.describe();
        assert!(d.contains("21.2 GiB"), "human-readable old size in {d}");
        assert!(d.contains("0 B"), "zero renders with its unit in {d}");
        assert!(d.contains("(TRUNCATED)"), "truncation label in {d}");
        assert!(d.contains("[symlink]"), "symlink label in {d}");
        assert!(!d.contains(" B B"), "no doubled unit in {d}");

        // A grown file is a plain diff, no TRUNCATED label.
        let grew = ManifestChange {
            path: "raw/Y.fastq.gz".to_string(),
            kind: ManifestChangeKind::Changed {
                old_size: 10,
                new_size: 20,
                old_mtime_nanos: 1,
                new_mtime_nanos: 2,
                old_hash: None,
                new_hash: None,
                was_symlink: false,
                is_symlink: false,
            },
        };
        let d = grew.describe();
        assert!(!d.contains("(TRUNCATED)"));
        assert!(!d.contains("[symlink]"));
    }

    #[tokio::test]
    async fn cleanup_transform_chunks_removes_chunk_files_and_empty_dirs() {
        let workdir = std::env::temp_dir().join(format!("oxo-cleanup-test-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&workdir).await;
        tokio::fs::create_dir_all(workdir.join(".oxo-flow/chunks/chr"))
            .await
            .unwrap();
        tokio::fs::create_dir_all(workdir.join(".oxo-flow/chunks/sample"))
            .await
            .unwrap();

        let rule = Rule {
            name: "variant_calling_combine".to_string(),
            input: FilePatterns::List(vec![
                ".oxo-flow/chunks/chr/chr1.g.vcf.gz".to_string(),
                ".oxo-flow/chunks/chr/chr2.g.vcf.gz".to_string(),
            ]),
            cleanup_chunks: true,
            ..Default::default()
        };

        // Chunk files owned by the combine rule
        tokio::fs::write(workdir.join(".oxo-flow/chunks/chr/chr1.g.vcf.gz"), b"x")
            .await
            .unwrap();
        tokio::fs::write(workdir.join(".oxo-flow/chunks/chr/chr2.g.vcf.gz"), b"x")
            .await
            .unwrap();
        // Unrelated chunk from another rule keeps the chunks dir alive
        tokio::fs::write(workdir.join(".oxo-flow/chunks/sample/keep.out"), b"x")
            .await
            .unwrap();

        let deleted = cleanup_transform_chunks(&rule, &workdir).await;
        // The returned paths feed the caller's checksum migration
        // (issue #315 F2): deletion and record-move happen together.
        assert_eq!(deleted.len(), 2);

        assert!(!workdir.join(".oxo-flow/chunks/chr/chr1.g.vcf.gz").exists());
        assert!(!workdir.join(".oxo-flow/chunks/chr/chr2.g.vcf.gz").exists());
        // The {by} directory became empty and was removed
        assert!(!workdir.join(".oxo-flow/chunks/chr").exists());
        // Unrelated files and their directories are untouched
        assert!(workdir.join(".oxo-flow/chunks/sample/keep.out").exists());
        assert!(workdir.join(".oxo-flow/chunks").exists());

        let _ = tokio::fs::remove_dir_all(&workdir).await;
    }

    #[test]
    fn cleaned_checksums_roundtrip_and_legacy_default() {
        // issue #315 F2: cleaned chunk checksums serialize separately from
        // normal checksums, and legacy checkpoints without the field read
        // back empty (old behavior: chunks treated as ordinary outputs).
        let mut state = CheckpointState::new();
        state.record_cleaned_checksum(".oxo-flow/chunks/chr/chr1.out", "sha256:aaaa".into());

        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("cleaned_checksums"));
        assert!(!json.contains("\"checksums\""));

        let back: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(back.cleaned_checksums.len(), 1);
        assert!(back.checksums.is_empty());

        let legacy: CheckpointState = serde_json::from_str(
            r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{},"checksums":{"a":"sha256:bb"}}"#,
        )
        .unwrap();
        assert!(legacy.cleaned_checksums.is_empty());
        assert_eq!(legacy.checksums.len(), 1);
    }

    #[test]
    fn checkpoint_roundtrip_preserves_workdir() {
        // issue #68: resume must re-run from the same working directory the
        // original run used, or completed rules are misjudged as stale.
        let mut state = CheckpointState::new();
        state.set_workflow_path(std::path::Path::new("/wf/p.oxoflow"));
        state.set_workdir(std::path::Path::new("/custom/wd"));
        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("workdir"));
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.workdir.as_deref(), Some("/custom/wd"));
    }

    #[test]
    fn legacy_checkpoint_without_workdir_still_loads() {
        // Older checkpoints have no workdir field — deserialization must
        // not break, and resume falls back to the workflow's directory.
        let json = r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{},"workflow_path":"/wf/p.oxoflow"}"#;
        let loaded: CheckpointState = serde_json::from_str(json).unwrap();
        assert_eq!(loaded.workdir, None);
        assert_eq!(loaded.workflow_path.as_deref(), Some("/wf/p.oxoflow"));
    }

    #[test]
    fn checkpoint_new_records_current_format_version() {
        let ck = CheckpointState::new();
        assert_eq!(ck.checkpoint_format_version, CHECKPOINT_FORMAT_VERSION);
        assert_eq!(ck.compat(), CheckpointCompat::Compatible);
    }

    #[test]
    fn legacy_checkpoint_without_format_version_is_compatible() {
        // A checkpoint written before the marker existed has no field; serde
        // defaults it to 0, which is <= our version, so it stays trusted.
        let json = r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#;
        let loaded: CheckpointState = serde_json::from_str(json).unwrap();
        assert_eq!(loaded.checkpoint_format_version, 0);
        assert_eq!(loaded.compat(), CheckpointCompat::Compatible);
    }

    #[test]
    fn newer_checkpoint_format_version_is_flagged() {
        // A checkpoint from a future build records a version we cannot prove
        // compatible; compat() must flag it so resume refuses/degrade.
        let json = r#"{"checkpoint_format_version":9999,"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#;
        let loaded: CheckpointState = serde_json::from_str(json).unwrap();
        assert_eq!(loaded.checkpoint_format_version, 9999);
        assert_eq!(loaded.compat(), CheckpointCompat::Newer);
    }

    #[test]
    fn running_set_roundtrip_and_mutator_cleanup() {
        // issue #685: the running set is written at spawn time so a crashed
        // run leaves an honest record. Every terminal mutator must clear
        // the entry — a stale running mark must never survive a completed
        // or failed transition.
        let mut ck = CheckpointState::new();
        ck.mark_running("trim_S1");
        ck.mark_running("align_S1");
        assert!(ck.is_running("trim_S1"));
        assert_eq!(ck.running_rules().len(), 2);

        let json = serde_json::to_string(&ck).unwrap();
        assert!(json.contains("\"running\""));
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert!(loaded.is_running("align_S1"));

        // Terminal transitions remove the running mark.
        ck.mark_completed_quiet("trim_S1");
        assert!(!ck.is_running("trim_S1"));
        ck.mark_failed("align_S1");
        assert!(!ck.is_running("align_S1"));
        assert!(ck.running_rules().is_empty());

        // mark_completed (full variant) clears it too, and clear_running is
        // available for the resume-time stale cleanup.
        ck.mark_running("qc_S1");
        ck.mark_completed(
            "qc_S1",
            BenchmarkRecord {
                rule: "qc_S1".into(),
                wall_time_secs: 1.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        assert!(!ck.is_running("qc_S1"));
        ck.mark_running("qc_S1");
        ck.clear_running("qc_S1");
        assert!(!ck.is_running("qc_S1"));
    }

    #[test]
    fn running_set_skipped_when_empty_and_legacy_loads_empty() {
        // Empty running set stays out of the persisted JSON (smaller
        // artifacts, order-independent persistence invariant), and legacy
        // checkpoints without the field deserialize to an empty set.
        let mut state = CheckpointState::new();
        state.mark_running("a");
        state.clear_running("a");
        let json = serde_json::to_string(&state).unwrap();
        assert!(!json.contains("\"running\""));

        let legacy: CheckpointState =
            serde_json::from_str(r#"{"completed_rules":["x"],"failed_rules":[],"benchmarks":{}}"#)
                .unwrap();
        assert!(legacy.running_rules().is_empty());
    }

    /// A `rule_runs` record with only its status populated (the shape the
    /// cluster path persists at submit time).
    fn run_record(status: Option<&str>) -> RuleRunRecord {
        RuleRunRecord {
            exit_code: None,
            started_at: None,
            finished_at: None,
            command: None,
            stderr_tail: None,
            stdout_tail: None,
            caption: None,
            status: status.map(str::to_string),
            skip_reason: None,
            signal: None,
            ..Default::default()
        }
    }

    #[test]
    fn interrupted_rules_are_not_completed() {
        // Issue #1083: the cluster path persists a `running` record at
        // submit time. If the driver dies before the job settles, that
        // record is the only completion evidence — and it says the rule
        // did NOT finish. Outputs on disk may be half-written.
        let mut ck = CheckpointState::new();
        ck.rule_runs
            .insert("mixcr_all_X".into(), run_record(Some("running")));
        ck.rule_runs
            .insert("trust4_all_X".into(), run_record(Some("pending")));
        ck.rule_runs
            .insert("standardize_all_X".into(), run_record(Some("success")));
        ck.rule_runs
            .insert("cleanup_all_X".into(), run_record(Some("failed")));
        ck.rule_runs.insert("legacy".into(), run_record(None));

        assert!(ck.was_interrupted("mixcr_all_X"));
        assert!(ck.was_interrupted("trust4_all_X"));
        assert!(!ck.was_interrupted("standardize_all_X"));
        // A failure is a terminal answer, not an interruption: it is
        // governed by --resume-failed instead.
        assert!(!ck.was_interrupted("cleanup_all_X"));
        assert!(!ck.was_interrupted("legacy"));
        assert!(!ck.was_interrupted("never_recorded"));

        // Issue #1630: the local scheduler persists only the spawn-time
        // `running` set (no `rule_runs` record). That mark is *live* while
        // the rule is being dispatched — it must not make the executor
        // bypass normal up-to-date skipping. Raw stale reads still see it
        // through the dedicated stale helper; loading converts it into
        // durable interruption evidence.
        let mut local = CheckpointState::new();
        local.mark_running("local_crash");
        assert!(
            !local.was_interrupted("local_crash"),
            "a live running mark must not be treated as interrupted"
        );
        assert!(!local.interrupted_rule_names().contains("local_crash"));
        assert!(local.stale_interrupted_rule_names().contains("local_crash"));

        // Loading moves stale `running` marks into the durable interrupted
        // marker set: `running` stays honest (no live process), and the
        // interruption evidence survives for preview/executor/gates.
        assert_eq!(
            local.take_stale_running_markers(),
            vec!["local_crash".to_string()]
        );
        assert!(!local.is_running("local_crash"));
        assert!(local.was_interrupted("local_crash"));
        assert_eq!(
            local.interrupted_rule_names(),
            BTreeSet::from(["local_crash".to_string()])
        );
        assert_eq!(
            local.stale_interrupted_rule_names(),
            BTreeSet::from(["local_crash".to_string()])
        );
        assert_eq!(
            local.transient_unsettled_rule_names(),
            BTreeSet::from(["local_crash".to_string()])
        );

        // Terminal transitions clear the durable marker.
        local.mark_completed_quiet("local_crash");
        assert!(!local.was_interrupted("local_crash"));

        local.mark_interrupted("failed_later");
        local.mark_failed("failed_later");
        assert!(!local.was_interrupted("failed_later"));

        local.mark_interrupted("done_later");
        local.mark_completed(
            "done_later",
            BenchmarkRecord {
                rule: "done_later".into(),
                wall_time_secs: 1.0,
                max_memory_mb: None,
                memory_limit_mb: None,
                cpu_seconds: None,
                retries: 0,
                recorded_as: None,
            },
        );
        assert!(!local.was_interrupted("done_later"));
        assert!(local.interrupted_rules.is_empty());
    }

    #[test]
    fn interrupted_rules_serialize_only_when_present_and_clear_on_invalidation() {
        // Issue #1630: the durable interrupted marker is schema-additive —
        // empty states keep their exact prior JSON bytes, and invalidation
        // paths drop it alongside the other reuse records.
        let mut state = CheckpointState::new();
        let json = serde_json::to_string(&state).unwrap();
        assert!(!json.contains("interrupted_rules"));

        state.mark_interrupted("a");
        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("\"interrupted_rules\""));
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert!(loaded.was_interrupted("a"));

        state.invalidate_closure(&["a".to_string()]);
        assert!(!state.was_interrupted("a"));

        state.mark_interrupted("b");
        state.invalidate_reuse_records();
        assert!(!state.was_interrupted("b"));
        assert!(state.interrupted_rules.is_empty());

        // Durable rerun-required veto: resolving a transient marker moves it
        // here (schema-additive, skipped when empty), hidden from display
        // views but still consulted by planning, and cleared by invalidation.
        let mut rerun = CheckpointState::new();
        assert!(
            !serde_json::to_string(&rerun)
                .unwrap()
                .contains("rerun_required")
        );
        rerun.mark_interrupted("c");
        rerun.resolve_unsettled_skip("c", "rule removed from the current workflow");
        assert!(rerun.interrupted_rules.is_empty());
        assert!(rerun.rerun_required.contains("c"));
        assert!(rerun.was_interrupted("c"));
        assert!(rerun.stale_interrupted_rule_names().contains("c"));
        assert!(
            rerun.transient_unsettled_rule_names().is_empty(),
            "display views must not report a skipped/pruned rule as running"
        );
        let json = serde_json::to_string(&rerun).unwrap();
        assert!(json.contains("\"rerun_required\""));
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert!(loaded.was_interrupted("c"));
        rerun.invalidate_closure(&["c".to_string()]);
        assert!(!rerun.was_interrupted("c"));
        assert!(rerun.rerun_required.is_empty());

        rerun.mark_interrupted("d");
        rerun.resolve_unsettled_skip("d", "condition evaluated to false");
        rerun.invalidate_reuse_records();
        assert!(!rerun.was_interrupted("d"));
        assert!(rerun.rerun_required.is_empty());
    }

    #[test]
    fn terminal_record_run_clears_running_and_interrupted_markers() {
        // Issue #1630 review: every terminal verdict — including Skipped and
        // abort-collateral Cancelled records that bypass mark_completed/
        // mark_failed — must clear both the live running mark and the durable
        // interrupted marker. Non-terminal submit placeholders keep them.
        let record = |rule: &str, status: crate::executor::JobStatus| JobRecord {
            selected_backend: None,
            resources: None,
            rule: rule.to_string(),
            status,
            enqueued_at: None,
            started_at: None,
            finished_at: None,
            exit_code: None,
            stdout: None,
            stderr: None,
            command: None,
            retries: 0,
            skip_reason: None,
            max_rss_mb: None,
            cpu_seconds: None,
            caption: None,
            signal: None,
        };
        let mut ck = CheckpointState::new();
        for status in [
            crate::executor::JobStatus::Success,
            crate::executor::JobStatus::Failed,
            crate::executor::JobStatus::Cancelled,
            crate::executor::JobStatus::TimedOut,
        ] {
            ck.mark_running("r");
            ck.mark_interrupted("r");
            ck.rerun_required.insert("r".into());
            ck.record_run(&record("r", status), &TailCapture::inline_only());
            assert!(!ck.is_running("r"), "{status} must clear running");
            assert!(
                !ck.was_interrupted("r"),
                "{status} terminal execution must clear the interruption/rerun veto"
            );
            assert!(ck.interrupted_rules.is_empty());
            assert!(ck.rerun_required.is_empty());
        }

        // A Skipped record is a terminal skip: transient markers clear, but
        // any unsettled evidence becomes the durable rerun_required veto.
        ck.mark_running("skip_r");
        ck.mark_interrupted("skip_r");
        ck.record_run(
            &record("skip_r", crate::executor::JobStatus::Skipped),
            &TailCapture::inline_only(),
        );
        assert!(!ck.is_running("skip_r"));
        assert!(ck.interrupted_rules.is_empty());
        assert!(ck.transient_unsettled_rule_names().is_empty());
        assert!(
            ck.rerun_required.contains("skip_r"),
            "resolving an interrupted marker on skip keeps the rerun veto"
        );
        assert!(ck.was_interrupted("skip_r"));
        assert_eq!(ck.rule_runs["skip_r"].status.as_deref(), Some("skipped"));
        // A later terminal execution clears the veto.
        ck.record_run(
            &record("skip_r", crate::executor::JobStatus::Success),
            &TailCapture::inline_only(),
        );
        assert!(!ck.was_interrupted("skip_r"));
        assert!(ck.rerun_required.is_empty());

        for status in [
            crate::executor::JobStatus::Running,
            crate::executor::JobStatus::Pending,
        ] {
            ck.mark_running("r");
            ck.mark_interrupted("r");
            ck.record_run(&record("r", status), &TailCapture::inline_only());
            assert!(ck.is_running("r"), "{status} placeholder keeps running");
            assert!(ck.was_interrupted("r"));
            ck.clear_unsettled_markers("r");
        }

        // Terminal skip/prune resolution also rewrites a nonterminal
        // rule_runs record to `skipped` while preserving its history, and
        // retains the durable rerun veto separate from display state.
        let mut pending = run_record(Some("pending"));
        pending.command = Some("cat in.txt > out.txt".into());
        ck.rule_runs.insert("r".into(), pending);
        ck.mark_running("r");
        ck.mark_interrupted("r");
        ck.resolve_unsettled_skip("r", "condition evaluated to false");
        assert!(!ck.is_running("r"));
        assert!(ck.interrupted_rules.is_empty());
        assert!(
            ck.transient_unsettled_rule_names().is_empty(),
            "status/wait/resume display views must not show the resolved rule as running"
        );
        assert!(ck.rerun_required.contains("r"));
        assert!(
            ck.was_interrupted("r"),
            "planning/freshness gates must still veto partial outputs"
        );
        assert!(ck.stale_interrupted_rule_names().contains("r"));
        let resolved = ck.rule_runs.get("r").expect("record preserved");
        assert_eq!(resolved.status.as_deref(), Some("skipped"));
        assert_eq!(
            resolved.skip_reason.as_deref(),
            Some("condition evaluated to false")
        );
        assert_eq!(
            resolved.command.as_deref(),
            Some("cat in.txt > out.txt"),
            "resolution preserves the recorded command history"
        );

        // Terminal execution clears the durable rerun veto.
        ck.record_run(
            &record("r", crate::executor::JobStatus::Success),
            &TailCapture::inline_only(),
        );
        assert!(!ck.was_interrupted("r"));
        assert!(ck.rerun_required.is_empty());
    }

    #[test]
    fn tombstones_roundtrip_and_legacy_checkpoints_load_empty() {
        let mut state = CheckpointState::new();
        state
            .tombstones
            .insert("trim_S1".to_string(), vec!["trimmed/S1.fq".to_string()]);
        let json = serde_json::to_string(&state).unwrap();
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(
            loaded.tombstones.get("trim_S1").map(Vec::as_slice),
            Some(&["trimmed/S1.fq".to_string()][..])
        );

        // Pre-tombstone checkpoints load with an empty map.
        let legacy: CheckpointState = serde_json::from_str(
            r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{},"workflow_path":"/wf/p.oxoflow"}"#,
        )
        .unwrap();
        assert!(legacy.tombstones.is_empty());
        assert!(legacy.reentries.is_empty());
    }

    #[test]
    fn checkpoint_reentry_roundtrip_and_supersede() {
        let mut ck = CheckpointState::new();
        ck.record_reentry(crate::reentry::ReentryRecord {
            round: 1,
            rule: "discover".into(),
            group: None,
            samples: vec!["S2".into()],
            pairs: vec![],
            values: Default::default(),
        });
        ck.record_reentry(crate::reentry::ReentryRecord {
            round: 2,
            rule: "discover".into(),
            group: None,
            samples: vec!["S2".into(), "S3".into()],
            pairs: vec![],
            values: Default::default(),
        });
        // Same rule → superseded, not appended.
        assert_eq!(ck.reentries.len(), 1);
        assert_eq!(ck.reentries[0].samples, vec!["S2", "S3"]);

        let json = ck.to_json().unwrap();
        let back = CheckpointState::from_json(&json).unwrap();
        assert_eq!(back.reentries, ck.reentries);
    }

    // ─── Input manifest snapshots (issue #72) ─────────────────────────────

    fn temp_workdir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("oxo-manifest-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(workdir: &Path, rel: &str, content: &str) {
        let path = workdir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn list_rule(name: &str, inputs: &[&str]) -> Rule {
        Rule {
            name: name.to_string(),
            input: FilePatterns::List(inputs.iter().map(|s| s.to_string()).collect()),
            ..Default::default()
        }
    }

    fn snapshot(rule: &Rule, workdir: &Path) -> Option<InputManifest> {
        snapshot_input_manifest(
            rule,
            workdir,
            &HashMap::new(),
            &StorageResolver::with_local(),
            None,
        )
        .unwrap()
    }

    #[test]
    fn manifest_plain_file_records_path_size_and_mtime() {
        let wd = temp_workdir("plain");
        write_file(&wd, "data/a.txt", "hello");
        let rule = list_rule("r", &["data/a.txt"]);
        let manifest = snapshot(&rule, &wd).expect("plain input is trackable");
        assert_eq!(manifest.len(), 1);
        assert_eq!(manifest[0].path, "data/a.txt");
        assert_eq!(manifest[0].size, 5);
        assert!(manifest[0].mtime_nanos > 0);
        let _ = std::fs::remove_dir_all(&wd);
    }

    /// A writer-less FIFO (STAR's leftover `tmp.fifo.read*` after a killed
    /// run, issue #695) must not hang the manifest snapshot: opening it to
    /// hash would block forever, so the entry is recorded with size+mtime
    /// only (no hash) — same policy as a large file.
    #[cfg(unix)]
    #[test]
    fn manifest_snapshot_completes_with_fifo_input() {
        let wd = temp_workdir("fifo");
        std::fs::create_dir_all(wd.join("STARtmp")).unwrap();
        let fifo = wd.join("STARtmp/tmp.fifo.read1");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo must exist on unix");
        assert!(status.success(), "mkfifo failed");
        let rule = list_rule("star_align", &["STARtmp"]);

        // Would hang forever before the fix (compute_file_checksum opened
        // the FIFO and blocked in wait_for_partner). Must now complete.
        let manifest = snapshot(&rule, &wd).expect("dir input with FIFO is trackable");
        let entry = manifest
            .iter()
            .find(|e| e.path == "STARtmp/tmp.fifo.read1")
            .expect("FIFO is recorded in the manifest");
        assert!(entry.hash.is_none(), "FIFO must not be content-hashed");

        // Direct hashing of the FIFO refuses instead of blocking.
        assert!(
            compute_file_checksum(&fifo).is_err(),
            "checksum on a writer-less FIFO must error, never open it"
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    /// Issue #926 P0: a symlinked input is recorded with its symlink facts —
    /// `is_symlink` + lexical `link_target` — while size/mtime/hash come
    /// from the TARGET (what the rule actually reads). The facts are
    /// display-only: manifests_match never compares them, so a same-content
    /// rewrite through the link stays "matching" and the notice (not an
    /// invalidation) is the mitigation.
    #[cfg(unix)]
    #[test]
    fn manifest_symlink_input_records_target_facts_and_still_matches() {
        let wd = temp_workdir("symlink");
        write_file(&wd, "vendor/raw/S1.fq", "real-sequencing-data");
        std::fs::create_dir_all(wd.join("raw")).unwrap();
        std::os::unix::fs::symlink(wd.join("vendor/raw/S1.fq"), wd.join("raw/S1.fq")).unwrap();
        let rule = list_rule("trim", &["raw/S1.fq"]);
        let manifest = snapshot(&rule, &wd).expect("symlinked input is trackable");
        assert_eq!(manifest.len(), 1);
        let entry = &manifest[0];
        assert_eq!(entry.path, "raw/S1.fq");
        assert!(entry.is_symlink, "symlink fact recorded");
        assert_eq!(
            entry.link_target.as_deref(),
            Some(wd.join("vendor/raw/S1.fq").to_str().unwrap()),
            "lexical read_link target (not canonicalized)"
        );
        // Size/mtime describe the TARGET, not the link inode.
        assert_eq!(entry.size, 20);
        assert!(entry.mtime_nanos > 0);
        assert!(
            entry.hash.is_some(),
            "the target is hashed (under the cap), so the content identity is real"
        );

        // Display-only: replacing the link with a DIFFERENT link pointing at
        // an identical-content copy keeps manifests_match true.
        write_file(&wd, "vendor/raw/S1-copy.fq", "real-sequencing-data");
        std::fs::remove_file(wd.join("raw/S1.fq")).unwrap();
        std::os::unix::fs::symlink(wd.join("vendor/raw/S1-copy.fq"), wd.join("raw/S1.fq")).unwrap();
        let re_snapshot = snapshot(&rule, &wd).expect("re-snapshot after retarget");
        assert!(
            manifests_match(&manifest, &re_snapshot),
            "symlink facts are display-only — a same-content retarget must not invalidate"
        );

        // But a genuine content change THROUGH the link still invalidates —
        // written via the link path itself, exactly like the incident #926
        // documents (the write lands in the target).
        std::fs::write(wd.join("raw/S1.fq"), b"truncated!").unwrap();
        let after_write = snapshot(&rule, &wd).expect("snapshot after content edit");
        assert!(
            !manifests_match(&manifest, &after_write),
            "a real content change via the link must invalidate"
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn missing_input_patterns_lists_only_unresolvable_patterns() {
        let wd = temp_workdir("missing");
        write_file(&wd, "data/a.txt", "a");
        let rule = list_rule("r", &["data/a.txt", "data/missing.txt"]);
        assert_eq!(
            missing_input_patterns(&rule, &wd, &HashMap::new()),
            vec!["data/missing.txt".to_string()]
        );
        // Engine wildcards and chunk paths are skipped, like the snapshot walk.
        let wildcard_rule = list_rule("w", &["{sample}.fq", ".oxo-flow/chunks/x.bam"]);
        assert!(missing_input_patterns(&wildcard_rule, &wd, &HashMap::new()).is_empty());
        // Remote and ancient inputs are never locally missing (audit #649):
        // the snapshot resolves remote objects via HEAD (never local stats —
        // a workdir.join("s3://…") always fails) and exempts ancient inputs
        // from invalidation entirely (issue #469).
        let remote_rule = list_rule("r2", &["s3://bucket/ref.fq", "data/missing.txt"]);
        assert_eq!(
            missing_input_patterns(&remote_rule, &wd, &HashMap::new()),
            vec!["data/missing.txt".to_string()],
            "a remote URI must not appear as a phantom local missing pattern"
        );
        let mut ancient_rule = list_rule("r3", &["data/missing.txt", "data/also-missing.txt"]);
        ancient_rule.ancient = vec!["data/missing.txt".to_string()];
        assert_eq!(
            missing_input_patterns(&ancient_rule, &wd, &HashMap::new()),
            vec!["data/also-missing.txt".to_string()],
            "an ancient input is exempt from missing-input reporting"
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn missing_input_patterns_is_metadata_only_and_walks_filtered_dir_once() {
        let wd = temp_workdir("missing-metadata");
        write_file(&wd, "data/a.txt", "important-content");
        write_file(&wd, "data/sub/b.txt", "nested-content");
        write_file(&wd, "data/c.log", "ignored");

        // Plain directory input: the shared walk must not open/hash files.
        let plain = list_rule("plain", &["data/"]);
        reset_missing_input_instrumentation();
        assert!(missing_input_patterns(&plain, &wd, &HashMap::new()).is_empty());
        assert_eq!(
            manifest_hash_call_count(),
            0,
            "missing-source check must not hash input content"
        );
        assert_eq!(input_glob_walk_call_count(), 0);

        // Declared filtered Dir: one walk answers matches + presence.
        let dir_rule = Rule {
            name: "dir".to_string(),
            input: FilePatterns::Dir {
                path: "data".to_string(),
                pattern: Some("*.txt".to_string()),
            },
            ..Default::default()
        };
        reset_missing_input_instrumentation();
        assert!(missing_input_patterns(&dir_rule, &wd, &HashMap::new()).is_empty());
        assert_eq!(manifest_hash_call_count(), 0);
        assert_eq!(
            input_glob_walk_call_count(),
            1,
            "filtered Dir must be walked once for match + presence"
        );

        // Zero filter matches is still reported missing, with the single
        // walk reused for the presence verdict.
        let no_match = Rule {
            name: "nomatch".to_string(),
            input: FilePatterns::Dir {
                path: "data".to_string(),
                pattern: Some("*.bam".to_string()),
            },
            ..Default::default()
        };
        reset_missing_input_instrumentation();
        assert_eq!(
            missing_input_patterns(&no_match, &wd, &HashMap::new()),
            vec!["data".to_string()]
        );
        assert_eq!(manifest_hash_call_count(), 0);
        assert_eq!(input_glob_walk_call_count(), 1);

        // Positive control: the manifest snapshot still hashes small files,
        // so the instrumentation detects the read/hash path it guards.
        reset_missing_input_instrumentation();
        let manifest = snapshot_input_manifest(
            &plain,
            &wd,
            &HashMap::new(),
            &StorageResolver::with_local(),
            None,
        )
        .unwrap()
        .expect("directory snapshots");
        assert_eq!(manifest.len(), 3);
        assert!(
            manifest_hash_call_count() >= 3,
            "snapshot must still hash matched small files"
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn baked_absent_expand_inputs_entry_is_tolerated() {
        // Issue #757: a missing expand_inputs-baked literal (its producer
        // is gated off under the active config) must not poison the whole
        // snapshot — record the existing subset. WITHOUT the baked flag
        // the same missing literal still hard-errors (genuine invalidation
        // for non-baken inputs).
        let wd = temp_workdir("baked-manifest");
        write_file(&wd, "data/a.txt", "a");
        let resolver = crate::storage::StorageResolver::new();

        let mut rule = list_rule(
            "r",
            &["data/a.txt", "results/star_salmon/log/S1.bowtie2.log"],
        );
        let snapshot = snapshot_input_manifest(&rule, &wd, &HashMap::new(), &resolver, None);
        assert!(snapshot.is_err(), "non-baken missing input must error");

        rule.expand_inputs_baked
            .insert("results/star_salmon/log/S1.bowtie2.log".to_string());
        let snapshot = snapshot_input_manifest(&rule, &wd, &HashMap::new(), &resolver, None)
            .expect("tolerated");
        let manifest = snapshot.expect("existing subset recorded");
        assert_eq!(manifest.len(), 1, "only the existing input recorded");
        assert_eq!(manifest[0].path, "data/a.txt");

        // The mirror walk reports the tolerated entry as not-missing.
        assert!(missing_input_patterns(&rule, &wd, &HashMap::new()).is_empty());
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_empty_config_input_does_not_walk_the_workdir() {
        // Live failure (rnaseq-sd get_annotation/get_genome): a rule declares
        // `input = ["{config.annotation_gtf}"]` whose default is "" for the
        // download branch. The expanded empty string reached
        // collect_pattern_entries, where `workdir.join("")` is the workdir
        // ROOT — the manifest then recorded every file in the workdir
        // (.git, logs, other rules' outputs), and any volatile change
        // cascaded into a full-DAG invalidation (121 rules → ~96-min
        // star_index rebuild).
        let wd = temp_workdir("empty-config-input");
        write_file(&wd, "some/volatile.log", "grows across runs");
        let mut wildcard_values = HashMap::new();
        wildcard_values.insert("config.annotation_gtf".to_string(), String::new());
        let rule = list_rule("get_annotation", &["{config.annotation_gtf}"]);

        let manifest = snapshot_input_manifest(
            &rule,
            &wd,
            &wildcard_values,
            &StorageResolver::with_local(),
            None,
        )
        .unwrap();
        // The empty pattern is not a resolvable input: no manifest at all —
        // NOT a workdir-wide entry list.
        assert!(
            manifest.is_none(),
            "empty config-optional input must not produce a workdir walk; got {} entries",
            manifest.map(|m| m.len()).unwrap_or(0)
        );
        // And it is not reported missing either (same skip rules as the
        // snapshot walk — missing_input_patterns mirrors it).
        assert!(missing_input_patterns(&rule, &wd, &wildcard_values).is_empty());

        // Contrast: a NON-empty config value still snapshots the real file.
        write_file(&wd, "refs/genes.gtf", "chr1\tsrc\texon\t1\t9\t.\t+\t.\t");
        let mut filled = HashMap::new();
        filled.insert(
            "config.annotation_gtf".to_string(),
            "refs/genes.gtf".to_string(),
        );
        let manifest =
            snapshot_input_manifest(&rule, &wd, &filled, &StorageResolver::with_local(), None)
                .unwrap();
        assert_eq!(manifest.as_ref().map(|m| m.len()), Some(1));
        assert_eq!(manifest.unwrap()[0].path, "refs/genes.gtf");
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_glob_matches_only_matching_files_sorted_and_deduped() {
        let wd = temp_workdir("glob");
        write_file(&wd, "data/a.txt", "a");
        write_file(&wd, "data/b.txt", "b");
        write_file(&wd, "data/c.log", "c");
        let rule = list_rule("r", &["data/*.txt"]);
        let manifest = snapshot(&rule, &wd).unwrap();
        let paths: Vec<&str> = manifest.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["data/a.txt", "data/b.txt"]);
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_dir_input_lists_files_recursively() {
        let wd = temp_workdir("dir");
        write_file(&wd, "results/summary.txt", "s");
        write_file(&wd, "results/sub/x.log", "x");
        let rule = Rule {
            name: "r".to_string(),
            input: FilePatterns::Dir {
                path: "results".to_string(),
                pattern: None,
            },
            ..Default::default()
        };
        let manifest = snapshot(&rule, &wd).unwrap();
        let paths: Vec<&str> = manifest.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["results/sub/x.log", "results/summary.txt"]);
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_dir_pattern_filters_files() {
        let wd = temp_workdir("dirpat");
        write_file(&wd, "results/a.fastq", "a");
        write_file(&wd, "results/b.txt", "b");
        let rule = Rule {
            name: "r".to_string(),
            input: FilePatterns::Dir {
                path: "results".to_string(),
                pattern: Some("*.fastq".to_string()),
            },
            ..Default::default()
        };
        let manifest = snapshot(&rule, &wd).unwrap();
        let paths: Vec<&str> = manifest.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["results/a.fastq"]);
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_dir_recursive_double_star_matches_direct_and_nested_files() {
        let wd = temp_workdir("dirrec");
        write_file(&wd, "results/direct.secret", "d");
        write_file(&wd, "results/sub/deep/nested.secret", "n");
        for pattern in ["**", "**/*.secret"] {
            let rule = Rule {
                name: "r".to_string(),
                input: FilePatterns::Dir {
                    path: "results".to_string(),
                    pattern: Some(pattern.to_string()),
                },
                ..Default::default()
            };
            let manifest = snapshot(&rule, &wd).unwrap();
            let paths: Vec<&str> = manifest.iter().map(|e| e.path.as_str()).collect();
            assert_eq!(
                paths,
                ["results/direct.secret", "results/sub/deep/nested.secret"],
                "pattern {pattern}"
            );
        }
        let sub_rule = Rule {
            name: "r".to_string(),
            input: FilePatterns::Dir {
                path: "results".to_string(),
                pattern: Some("sub/**".to_string()),
            },
            ..Default::default()
        };
        let manifest = snapshot(&sub_rule, &wd).unwrap();
        let paths: Vec<&str> = manifest.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["results/sub/deep/nested.secret"]);
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn glob_matches_under_recursive_double_star_matches_direct_files() {
        let wd = temp_workdir("globrec");
        write_file(&wd, "ref/a.secret", "a");
        assert!(glob_matches_under(&wd, "ref/**"));
        assert!(glob_matches_under(&wd, "**"));
        assert!(glob_matches_under(&wd, "**/*.secret"));
        assert!(!glob_matches_under(&wd, "ref/*.bam"));
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn valid_glob_pattern_matches_parser_and_recursive_rules() {
        for valid in [
            "ref/*.txt",
            "ref/[ab].txt",
            "ref/**",
            "**",
            "**/",
            "sub/**/",
            "**/*.secret/",
            "data[[]1].txt",
            "./ref/**/*.txt",
            "ref//**/*.txt",
            "ref/./**/*.txt",
        ] {
            assert!(is_valid_glob_pattern(valid), "valid {valid}");
        }
        for invalid in [
            "ref/[abc",
            "ref/a**b",
            "ref/***",
            "***",
            "ref/[/]",
            "ref/[a/]",
            "ref/[a/b]",
            "ref/a[/b]",
            "ref/[!a/b]",
            "ref/**/[a/b]",
        ] {
            assert!(!is_valid_glob_pattern(invalid), "invalid {invalid}");
        }
    }

    #[test]
    fn recursive_glob_normalizes_dot_and_repeated_slashes() {
        let wd = temp_workdir("glob-normalize");
        write_file(&wd, "ref/a.txt", "a");
        for pattern in [
            "./ref/**/*.txt",
            "ref//**/*.txt",
            "ref/./**/*.txt",
            ".//ref/./**/*.txt",
        ] {
            assert!(
                glob_matches_under(&wd, pattern),
                "normalized pattern {pattern} must match"
            );
        }
        assert!(!glob_matches_under(&wd, "ref/a**b"));
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn recursive_glob_trailing_double_star_requires_a_component() {
        let wd = temp_workdir("glob-trailing");
        std::fs::create_dir_all(wd.join("sub")).unwrap();
        assert!(!glob_matches_under(&wd, "sub/**"));
        assert!(glob_matches_under(&wd, "sub/**/"));
        let absolute_trailing = format!("{}/sub/**", wd.display());
        let absolute_slash = format!("{}/sub/**/", wd.display());
        assert!(!glob_matches_under(&wd, &absolute_trailing));
        assert!(glob_matches_under(&wd, &absolute_slash));

        // Empty prefix: `**` matches entries at any depth, while `**/` does
        // not invent the base directory itself.
        let empty = temp_workdir("glob-empty");
        assert!(!glob_matches_under(&empty, "**/"));
        std::fs::create_dir_all(empty.join("sub")).unwrap();
        assert!(glob_matches_under(&empty, "**/"));
        let _ = std::fs::remove_dir_all(&wd);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn recursive_glob_double_star_matches_newline_names() {
        let wd = temp_workdir("glob-newline");
        write_file(&wd, "ref/x\ny/a\nb.txt", "x");
        assert!(glob_matches_under(&wd, "ref/**"));
        assert!(glob_matches_under(&wd, "ref/**/*.txt"));
        assert!(glob_matches_under(&wd, "**/*.txt"));
        assert!(glob_matches_under(&wd.join("ref"), "**"));
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[cfg(unix)]
    #[test]
    fn recursive_glob_visits_distinct_aliases_but_breaks_cycles() {
        let wd = temp_workdir("glob-alias");
        write_file(&wd, "b/f.txt", "f");
        std::fs::create_dir_all(wd.join("a")).unwrap();
        std::fs::create_dir_all(wd.join("z")).unwrap();
        std::os::unix::fs::symlink("../b", wd.join("a/b_link")).unwrap();
        std::os::unix::fs::symlink("../b", wd.join("z/b_link")).unwrap();
        std::os::unix::fs::symlink("..", wd.join("b/loop")).unwrap();

        // Both the real path and each alias are enumerated; the cycle
        // terminates.
        let mut expected = vec![
            wd.join("a/b_link/f.txt"),
            wd.join("b/f.txt"),
            wd.join("z/b_link/f.txt"),
        ];
        expected.sort();
        assert_eq!(resolve_pattern_paths(&wd, "**/*.txt"), expected);
        assert!(glob_matches_under(&wd, "b/**/*.txt"));
        assert!(glob_matches_under(&wd, "a/b_link/**/*.txt"));
        assert!(glob_matches_under(&wd, "z/b_link/**/*.txt"));
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[cfg(unix)]
    #[test]
    fn recursive_glob_skips_non_utf8_names_like_glob_crate() {
        use std::os::unix::ffi::OsStrExt;
        let wd = temp_workdir("glob-nonutf8");
        write_file(&wd, "ref/ok.txt", "ok");
        let bad = std::ffi::OsStr::from_bytes(b"ref/bad\xff.txt");
        // Some filesystems (notably macOS APFS/HFS+) reject non-UTF-8 names
        // at the syscall layer; the walker behavior is exercised on the
        // filesystems that permit them.
        if std::fs::write(wd.join(bad), "bad").is_err() {
            let _ = std::fs::remove_dir_all(&wd);
            return;
        }
        let matches = resolve_pattern_paths(&wd, "ref/**/*.txt");
        assert_eq!(matches, vec![wd.join("ref/ok.txt")]);
        let dir_rule = Rule {
            name: "r".to_string(),
            input: FilePatterns::Dir {
                path: "ref".to_string(),
                pattern: None,
            },
            ..Default::default()
        };
        let manifest = snapshot(&dir_rule, &wd).unwrap();
        let paths: Vec<&str> = manifest.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(
            paths,
            ["ref/ok.txt"],
            "unfiltered directory scans skip non-UTF-8 names consistently"
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn recursive_glob_prefix_pruning_ignores_unreadable_siblings() {
        let wd = temp_workdir("glob-prune");
        write_file(&wd, "sub/a.txt", "a");
        std::fs::create_dir_all(wd.join("locked")).unwrap();
        write_file(&wd, "locked/b.txt", "b");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(wd.join("locked"), std::fs::Permissions::from_mode(0o000))
                .unwrap();
        }
        let result = glob_matches_under(&wd, "sub/**/*.txt");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ =
                std::fs::set_permissions(wd.join("locked"), std::fs::Permissions::from_mode(0o755));
        }
        assert!(result, "anchored glob must not read a sibling subtree");
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn recursive_glob_literal_prefix_ignores_large_sibling_tree() {
        let wd = temp_workdir("glob-large-sibling");
        write_file(&wd, "sub/a.txt", "a");
        std::fs::create_dir_all(wd.join("big")).unwrap();
        for index in 0..10_000 {
            std::fs::write(wd.join(format!("big/f{index:05}.txt")), "x").unwrap();
        }
        let started = std::time::Instant::now();
        let matched = resolve_pattern_paths(&wd, "sub/**/*.txt");
        let elapsed = started.elapsed();
        assert_eq!(matched, vec![wd.join("sub/a.txt")]);
        assert!(
            elapsed < std::time::Duration::from_millis(500),
            "literal-prefix pruning must skip the 10k-file sibling (took {elapsed:?})"
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[cfg(unix)]
    #[test]
    fn recursive_glob_skips_unreadable_child_subtrees() {
        use std::os::unix::fs::PermissionsExt;
        let wd = temp_workdir("glob-unreadable-child");
        write_file(&wd, "ref/a.txt", "a");
        write_file(&wd, "ref/locked/x.txt", "x");
        std::fs::set_permissions(
            wd.join("ref/locked"),
            std::fs::Permissions::from_mode(0o000),
        )
        .unwrap();
        let all = resolve_pattern_paths(&wd, "**/*.txt");
        let anchored = resolve_pattern_paths(&wd, "ref/**/*.txt");
        let broad = resolve_pattern_paths(&wd, "ref/**");
        let matched = glob_matches_under(&wd, "ref/**/*.txt");
        let rule = list_rule("r", &["ref/**/*.txt"]);
        let manifest = snapshot(&rule, &wd);
        let dir_rule = Rule {
            name: "d".to_string(),
            input: FilePatterns::Dir {
                path: "ref".to_string(),
                pattern: None,
            },
            ..Default::default()
        };
        let dir_manifest = snapshot(&dir_rule, &wd);
        let nonrecursive_dirs = resolve_pattern_paths(&wd, "ref/*/");
        let recursive_dirs = resolve_pattern_paths(&wd, "ref/**/");
        let _ = std::fs::set_permissions(
            wd.join("ref/locked"),
            std::fs::Permissions::from_mode(0o755),
        );
        assert_eq!(all, vec![wd.join("ref/a.txt")]);
        assert_eq!(anchored, vec![wd.join("ref/a.txt")]);
        assert_eq!(
            broad,
            vec![wd.join("ref/a.txt")],
            "unreadable matched directory itself is skipped"
        );
        assert!(matched);
        let manifest = manifest.expect("readable match must not be aborted by a child error");
        assert_eq!(manifest.len(), 1);
        assert_eq!(manifest[0].path, "ref/a.txt");
        let dir_manifest =
            dir_manifest.expect("unfiltered Dir snapshot must survive an unreadable child");
        let dir_paths: Vec<&str> = dir_manifest.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(dir_paths, ["ref/a.txt"]);
        assert_eq!(
            nonrecursive_dirs,
            vec![wd.join("ref/locked")],
            "non-recursive `*/` matches an unreadable directory by stat"
        );
        assert_eq!(
            recursive_dirs,
            vec![wd.join("ref")],
            "recursive `**/` skips the unreadable child directory"
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[cfg(unix)]
    #[test]
    fn recursive_glob_root_read_error_is_explicit() {
        use std::os::unix::fs::PermissionsExt;
        let wd = temp_workdir("glob-unreadable-root");
        write_file(&wd, "ref/a.txt", "a");
        std::fs::set_permissions(wd.join("ref"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let direct = glob_paths_for_pattern(&wd, "ref/**/*.txt");
        let resolved = resolve_pattern_paths(&wd, "ref/**/*.txt");
        let matched = glob_matches_under(&wd, "ref/**/*.txt");
        let dir_rule = Rule {
            name: "d".to_string(),
            input: FilePatterns::Dir {
                path: "ref".to_string(),
                pattern: None,
            },
            ..Default::default()
        };
        let dir_snapshot = snapshot_input_manifest(
            &dir_rule,
            &wd,
            &HashMap::new(),
            &StorageResolver::with_local(),
            None,
        );
        let _ = std::fs::set_permissions(wd.join("ref"), std::fs::Permissions::from_mode(0o755));
        assert!(
            direct.is_err(),
            "an unreadable literal root is an explicit error, not silently empty"
        );
        assert!(resolved.is_empty());
        assert!(!matched);
        assert!(
            dir_snapshot.is_err(),
            "unreadable unfiltered Dir root must remain an explicit snapshot error"
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[cfg(unix)]
    #[test]
    fn matched_unreadable_child_dirs_are_skipped_in_manifests() {
        use std::os::unix::fs::PermissionsExt;
        for (tag, locked, readable) in [
            ("locked-first", "a_locked", "z_ok"),
            ("readable-first", "a_ok", "z_locked"),
        ] {
            let wd = temp_workdir(&format!("glob-matched-child-{tag}"));
            write_file(&wd, &format!("ref/{locked}/x.txt"), "locked");
            write_file(&wd, &format!("ref/{readable}/a.txt"), "readable");
            std::fs::set_permissions(
                wd.join(format!("ref/{locked}")),
                std::fs::Permissions::from_mode(0o000),
            )
            .unwrap();
            let dir_rule = Rule {
                name: "d".to_string(),
                input: FilePatterns::Dir {
                    path: "ref".to_string(),
                    pattern: Some("*/".to_string()),
                },
                ..Default::default()
            };
            let plain_rule = list_rule("p", &["ref/*"]);
            let dir_manifest = snapshot(&dir_rule, &wd);
            let plain_manifest = snapshot(&plain_rule, &wd);
            let _ = std::fs::set_permissions(
                wd.join(format!("ref/{locked}")),
                std::fs::Permissions::from_mode(0o755),
            );
            let expected = format!("ref/{readable}/a.txt");
            let dir_manifest = dir_manifest.expect("dir filter snapshot must not abort");
            let dir_paths: Vec<&str> = dir_manifest.iter().map(|e| e.path.as_str()).collect();
            assert_eq!(dir_paths, [expected.as_str()], "tag={tag} dir");
            let plain_manifest = plain_manifest.expect("plain glob snapshot must not abort");
            let plain_paths: Vec<&str> = plain_manifest.iter().map(|e| e.path.as_str()).collect();
            assert_eq!(plain_paths, [expected.as_str()], "tag={tag} plain");
            let _ = std::fs::remove_dir_all(&wd);
        }
    }

    #[cfg(unix)]
    #[test]
    fn declared_dir_snapshot_rejects_file_and_accepts_symlink_entry() {
        let wd = temp_workdir("declared-dir-branches");
        write_file(&wd, "file.txt", "file");
        write_file(&wd, "real/a.txt", "a");
        std::os::unix::fs::symlink("real", wd.join("linkref")).unwrap();
        let file_rule = Rule {
            name: "f".to_string(),
            input: FilePatterns::Dir {
                path: "file.txt".to_string(),
                pattern: None,
            },
            ..Default::default()
        };
        let file_snapshot = snapshot_input_manifest(
            &file_rule,
            &wd,
            &HashMap::new(),
            &StorageResolver::with_local(),
            None,
        );
        assert!(
            file_snapshot.is_err(),
            "declared Dir on a regular file must be rejected in snapshot/collect"
        );
        let link_rule = Rule {
            name: "l".to_string(),
            input: FilePatterns::Dir {
                path: "linkref".to_string(),
                pattern: None,
            },
            ..Default::default()
        };
        let link_manifest = snapshot(&link_rule, &wd).expect("symlinked dir is a single entry");
        let paths: Vec<&str> = link_manifest.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["linkref"]);
        assert!(link_manifest[0].is_symlink);
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[cfg(unix)]
    #[test]
    fn recursive_glob_unescapes_bracket_literal_prefixes() {
        use std::os::unix::fs::PermissionsExt;
        let wd = temp_workdir("glob-escaped-prefix");
        write_file(&wd, "qc[1]/a.txt", "a");
        write_file(&wd, "locked/b.txt", "b");
        std::fs::set_permissions(wd.join("locked"), std::fs::Permissions::from_mode(0o000))
            .unwrap();
        let bare = resolve_pattern_paths(&wd, "qc[[]1]/**/*.txt");
        let dotted = resolve_pattern_paths(&wd, "./qc[[]1]/**/*.txt");
        let matched = glob_matches_under(&wd, "qc[[]1]/**/*.txt");
        let _ = std::fs::set_permissions(wd.join("locked"), std::fs::Permissions::from_mode(0o755));
        assert_eq!(bare, vec![wd.join("qc[1]/a.txt")]);
        assert_eq!(dotted, vec![wd.join("qc[1]/a.txt")]);
        assert!(matched);
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn recursive_glob_escaped_parent_spellings_do_not_traverse() {
        let outer = tempfile::tempdir().unwrap();
        let base = outer.path().join("base");
        std::fs::create_dir_all(base.join("ref")).unwrap();
        std::fs::write(base.join("ref/inside.txt"), "inside").unwrap();
        std::fs::write(outer.path().join("outside.txt"), "outside").unwrap();
        for pattern in [
            "[.][.]/**/*.txt",
            "[.]./**/*.txt",
            ".[.]/**/*.txt",
            "ref/[.][.]/**/*.txt",
        ] {
            assert!(
                resolve_pattern_paths(&base, pattern).is_empty(),
                "escaped parent pattern {pattern} must resolve empty"
            );
            assert!(
                !glob_matches_under(&base, pattern),
                "escaped parent pattern {pattern} must not match parent entries"
            );
        }
        // A raw explicit `..` component is still allowed to traverse.
        let raw = resolve_pattern_paths(&base, "../**/*.txt");
        assert!(
            raw.iter().any(|path| path.ends_with("outside.txt")),
            "raw explicit parent traversal remains available: {raw:?}"
        );
    }

    #[test]
    fn empty_glob_pattern_matches_nothing() {
        let wd = temp_workdir("glob-empty-pattern");
        write_file(&wd, "a.txt", "a");
        assert!(!glob_matches_under(&wd, ""));
        assert!(resolve_pattern_paths(&wd, "").is_empty());
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_empty_inputs_return_none() {
        let wd = temp_workdir("empty");
        let rule = list_rule("r", &[]);
        assert!(snapshot(&rule, &wd).is_none());
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_engine_wildcards_return_none() {
        let wd = temp_workdir("wild");
        write_file(&wd, "data/a.txt", "a");
        // {sample} is expanded per-instance before checkpointing — the raw
        // pattern is not resolvable here and must not be globbed.
        let rule = list_rule("r", &["data/{sample}.txt"]);
        assert!(snapshot(&rule, &wd).is_none());
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_cleanup_chunks_rule_returns_none() {
        let wd = temp_workdir("cleanup");
        write_file(&wd, "x.txt", "x");
        let rule = Rule {
            name: "r".to_string(),
            input: FilePatterns::List(vec!["x.txt".to_string()]),
            cleanup_chunks: true,
            ..Default::default()
        };
        assert!(snapshot(&rule, &wd).is_none());
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_chunk_inputs_are_excluded() {
        let wd = temp_workdir("chunks");
        write_file(&wd, "src.txt", "s");
        write_file(&wd, ".oxo-flow/chunks/0/chunk1.txt", "c");
        let rule = list_rule("r", &["src.txt", ".oxo-flow/chunks/0/chunk1.txt"]);
        let manifest = snapshot(&rule, &wd).unwrap();
        let paths: Vec<&str> = manifest.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(paths, ["src.txt"]);
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_missing_input_is_err() {
        let wd = temp_workdir("missing");
        let rule = list_rule("r", &["data/nope.txt"]);
        assert!(
            snapshot_input_manifest(
                &rule,
                &wd,
                &HashMap::new(),
                &StorageResolver::with_local(),
                None
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_optional_rule_records_partial_snapshot_for_absent_input() {
        // Issue #633: an optional rule (`optional = true`/`"any"`) whose
        // producer was never instantiated (input_groups matched no files /
        // endedness filter) has a permanently-absent declared input. The
        // snapshot must skip that entry and record the rest — otherwise no
        // manifest is ever written and every run fully re-runs the rule.
        let wd = temp_workdir("optional-absent");
        write_file(&wd, "data/a.txt", "a");
        let mut rule = list_rule("r", &["data/a.txt", "data/never_produced.txt"]);
        rule.optional = crate::rule::OptionalMode::Any;
        let manifest = snapshot_input_manifest(
            &rule,
            &wd,
            &HashMap::new(),
            &StorageResolver::with_local(),
            None,
        )
        .expect("optional rule with an absent input still snapshots");
        let paths: Vec<&str> = manifest
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|e| e.path.as_str())
            .collect();
        assert_eq!(paths, ["data/a.txt"]);

        // Same shape with `optional = true`.
        let mut all_mode = list_rule("all_mode", &["data/never_produced.txt"]);
        all_mode.optional = crate::rule::OptionalMode::All(true);
        let all_manifest = snapshot_input_manifest(
            &all_mode,
            &wd,
            &HashMap::new(),
            &StorageResolver::with_local(),
            None,
        )
        .unwrap();
        assert!(all_manifest.is_some());
        assert!(all_manifest.unwrap().is_empty());

        // And the detection side still names the absent pattern so
        // tombstone-aware callers can find its (non-existent) producer.
        assert_eq!(
            missing_input_patterns(&rule, &wd, &HashMap::new()),
            vec!["data/never_produced.txt".to_string()]
        );

        // A required rule with the same absent input still errs — a missing
        // required input is genuine invalidation, not absence by design.
        let required = list_rule("req", &["data/never_produced.txt"]);
        assert!(
            snapshot_input_manifest(
                &required,
                &wd,
                &HashMap::new(),
                &StorageResolver::with_local(),
                None,
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_comparison_detects_add_remove_and_mtime_change() {
        // The issue #72 core comparison: a changed file set (or a changed
        // file) invalidates; an untouched set compares equal.
        let wd = temp_workdir("compare");
        write_file(&wd, "data/a.txt", "a");
        let rule = list_rule("r", &["data/*.txt"]);
        let baseline = snapshot(&rule, &wd).unwrap();
        assert_eq!(baseline.len(), 1);

        // Unchanged → equal.
        assert_eq!(snapshot(&rule, &wd).unwrap(), baseline);

        // Added file → different.
        write_file(&wd, "data/b.txt", "b");
        assert_ne!(snapshot(&rule, &wd).unwrap(), baseline);

        // Restore original set → equal again.
        std::fs::remove_file(wd.join("data/b.txt")).unwrap();
        assert_eq!(snapshot(&rule, &wd).unwrap(), baseline);

        // Content change bumps mtime → different.
        std::thread::sleep(std::time::Duration::from_millis(20));
        write_file(&wd, "data/a.txt", "longer content");
        assert_ne!(snapshot(&rule, &wd).unwrap(), baseline);

        // Removed file → different.
        let with_b = {
            write_file(&wd, "data/b.txt", "b");
            snapshot(&rule, &wd).unwrap()
        };
        std::fs::remove_file(wd.join("data/a.txt")).unwrap();
        assert_ne!(snapshot(&rule, &wd).unwrap(), with_b);
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_expands_config_placeholders() {
        let wd = temp_workdir("cfg");
        write_file(&wd, "out/x.txt", "x");
        let rule = list_rule("r", &["{config.results_dir}/x.txt"]);
        let mut values = HashMap::new();
        values.insert("config.results_dir".to_string(), "out".to_string());
        let manifest =
            snapshot_input_manifest(&rule, &wd, &values, &StorageResolver::with_local(), None)
                .unwrap()
                .unwrap();
        assert_eq!(manifest[0].path, "out/x.txt");
        let _ = std::fs::remove_dir_all(&wd);
    }

    #[test]
    fn manifest_roundtrip_and_legacy_compat() {
        let mut state = CheckpointState::new();
        state.record_input_manifest(
            "r",
            vec![InputManifestEntry {
                path: "data/a.txt".to_string(),
                size: 7,
                mtime_nanos: 42,
                hash: None,
                remote: None,
                is_symlink: false,
                link_target: None,
            }],
        );
        let json = state.to_json().unwrap();
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(
            loaded.input_manifests["r"],
            vec![InputManifestEntry {
                path: "data/a.txt".to_string(),
                size: 7,
                mtime_nanos: 42,
                hash: None,
                remote: None,
                is_symlink: false,
                link_target: None,
            }]
        );
        // Older checkpoints without input_manifests still load.
        let legacy = r#"{"completed_rules":["r"],"failed_rules":[],"benchmarks":{}}"#;
        let loaded: CheckpointState = serde_json::from_str(legacy).unwrap();
        assert!(loaded.input_manifests.is_empty());
    }

    #[test]
    fn workflow_git_sha_roundtrip_preserves_value() {
        let mut state = CheckpointState::new();
        state.set_workflow_git_sha("0123456789abcdef".to_string());
        let json = state.to_json().unwrap();
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.workflow_git_sha.as_deref(), Some("0123456789abcdef"));
        // A checkpoint without the field (legacy) loads as None.
        let legacy = r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#;
        let loaded: CheckpointState = serde_json::from_str(legacy).unwrap();
        assert!(loaded.workflow_git_sha.is_none());
    }

    #[test]
    fn workflow_git_sha_absent_from_json_by_default() {
        // Fresh checkpoints only carry the field once a git repo is detected
        // (skip_serializing_if) — legacy consumers never see a null key.
        let json = CheckpointState::new().to_json().unwrap();
        assert!(!json.contains("workflow_git_sha"));
    }

    #[test]
    fn workflow_content_hash_and_dirty_roundtrip_and_legacy_default() {
        // Issue #1324: both new fields survive a save/load roundtrip and are
        // absent (skip_serializing_if) on a fresh checkpoint, so a
        // pre-#1324 checkpoint stays byte-identical.
        let mut state = CheckpointState::new();
        state.set_workflow_content_hash("sha256:deadbeef".to_string());
        state.set_workflow_git_dirty(true);
        let json = state.to_json().unwrap();
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(
            loaded.workflow_content_hash.as_deref(),
            Some("sha256:deadbeef")
        );
        assert_eq!(loaded.workflow_git_dirty, Some(true));
        // A checkpoint without the fields (legacy) loads as None.
        let legacy = r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#;
        let loaded: CheckpointState = serde_json::from_str(legacy).unwrap();
        assert!(loaded.workflow_content_hash.is_none());
        assert!(loaded.workflow_git_dirty.is_none());
    }

    #[test]
    fn workflow_content_hash_and_dirty_absent_from_json_by_default() {
        let json = CheckpointState::new().to_json().unwrap();
        assert!(!json.contains("workflow_content_hash"));
        assert!(!json.contains("workflow_git_dirty"));
    }

    #[test]
    fn workflow_resolved_hash_roundtrip_and_legacy_default() {
        // Issue #1350: the override-aware fingerprint survives a save/load
        // roundtrip and is absent (skip_serializing_if) on a fresh
        // checkpoint, so a pre-#1350 checkpoint stays byte-identical.
        let mut state = CheckpointState::new();
        state.set_workflow_resolved_hash("sha256:cafebabe".to_string());
        let json = state.to_json().unwrap();
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(
            loaded.workflow_resolved_hash.as_deref(),
            Some("sha256:cafebabe")
        );
        // A checkpoint without the field (legacy) loads as None.
        let legacy = r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#;
        let loaded: CheckpointState = serde_json::from_str(legacy).unwrap();
        assert!(loaded.workflow_resolved_hash.is_none());
    }

    #[test]
    fn metadata_digest_roundtrip_legacy_default_and_resolved_hash_fold() {
        // Issue #1368: the metadata digest is recorded provenance — it
        // survives a save/load roundtrip and is absent on legacy checkpoints.
        let mut state = CheckpointState::new();
        state.set_metadata_digest(Some("sha256:feedface".to_string()));
        let json = state.to_json().unwrap();
        assert!(json.contains("metadata_digest") && json.contains("sha256:feedface"));
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.metadata_digest.as_deref(), Some("sha256:feedface"));
        let legacy = r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#;
        let loaded: CheckpointState = serde_json::from_str(legacy).unwrap();
        assert!(loaded.metadata_digest.is_none());
        // A fresh checkpoint omits the key entirely (byte-stable legacy JSON).
        assert!(
            !CheckpointState::new()
                .to_json()
                .unwrap()
                .contains("metadata_digest")
        );

        // The resolved-workflow identity folds the metadata digest in, and
        // omitting it keeps the historical bytes (metadata-free workflows
        // hash exactly as before).
        let snapshot: BTreeMap<String, String> = [("min_reads".to_string(), "20000".to_string())]
            .into_iter()
            .collect();
        let without = compute_workflow_resolved_hash("sha256:abc", &snapshot, None);
        let with_a = compute_workflow_resolved_hash("sha256:abc", &snapshot, Some("sha256:aaaa"));
        let with_b = compute_workflow_resolved_hash("sha256:abc", &snapshot, Some("sha256:bbbb"));
        assert_ne!(without, with_a);
        assert_ne!(with_a, with_b);
        assert_eq!(
            without,
            compute_workflow_resolved_hash("sha256:abc", &snapshot, None)
        );
    }

    #[test]
    fn resolved_hash_is_byte_stable_and_formatted_like_a_recorded_digest() {
        // Same inputs → byte-identical digest, `sha256:<hex>` shape. The
        // canonical form is hashed twice to pin determinism (the same
        // convention the output-checksum tests follow).
        let snapshot: BTreeMap<String, String> = [("min_reads", "20000"), ("species", "hg38")]
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let first = compute_workflow_resolved_hash("sha256:abc", &snapshot, None);
        let second = compute_workflow_resolved_hash("sha256:abc", &snapshot, None);
        assert_eq!(first, second);
        assert!(first.starts_with("sha256:"));
        assert_eq!(first["sha256:".len()..].len(), 64);
    }

    #[test]
    fn resolved_hash_separates_runs_the_raw_digest_cannot() {
        // The whole point (issue #1350): identical raw bytes + different
        // resolved config → different fingerprint; identical raw bytes +
        // identical resolved config → identical fingerprint; and a moved
        // raw digest alone changes it too.
        let mut snapshot: BTreeMap<String, String> = BTreeMap::new();
        snapshot.insert("min_reads".to_string(), "20000".to_string());
        let base = compute_workflow_resolved_hash("sha256:abc", &snapshot, None);
        let mut overridden = snapshot.clone();
        overridden.insert("min_reads".to_string(), "30000".to_string());
        let overridden_hash = compute_workflow_resolved_hash("sha256:abc", &overridden, None);
        assert_ne!(base, overridden_hash);
        assert_eq!(
            base,
            compute_workflow_resolved_hash("sha256:abc", &snapshot, None)
        );
        assert_ne!(
            base,
            compute_workflow_resolved_hash("sha256:def", &snapshot, None)
        );
        // Key insertion order cannot leak into the digest: a snapshot built
        // in reverse pair order hashes identically (BTreeMap canonicalizes).
        let mut reversed: BTreeMap<String, String> = BTreeMap::new();
        reversed.insert("species".to_string(), "hg38".to_string());
        reversed.insert("min_reads".to_string(), "20000".to_string());
        let mut forward: BTreeMap<String, String> = BTreeMap::new();
        forward.insert("min_reads".to_string(), "20000".to_string());
        forward.insert("species".to_string(), "hg38".to_string());
        assert_eq!(
            compute_workflow_resolved_hash("sha256:abc", &forward, None),
            compute_workflow_resolved_hash("sha256:abc", &reversed, None)
        );
        // The empty snapshot is still a distinct identity (a workflow with
        // no [config] keys hashes differently from one that has them).
        assert_ne!(
            compute_workflow_resolved_hash("sha256:abc", &BTreeMap::new(), None),
            base
        );
    }

    #[test]
    fn workflow_git_dirty_resolver_returns_none_outside_git_repo() {
        let dir = tempfile::tempdir().unwrap();
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(&wf, "x").unwrap();
        assert!(CheckpointState::workflow_git_dirty(&wf).is_none());
    }

    #[test]
    fn workflow_git_dirty_resolver_flags_untracked_workflow_file() {
        // A committed-then-edited workflow (the case HEAD cannot identify)
        // reports Some(true); a clean tree reports Some(false). Scoping to
        // the workflow path is what keeps `.oxo-flow/` outputs from making
        // every run look dirty (see the resolver doc comment).
        let dir = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .output()
                .unwrap();
            assert!(out.status.success(), "git {:?}", args);
        };
        git(&["init", "-q"]);
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(&wf, "v1\n").unwrap();
        git(&["add", "wf.oxoflow"]);
        git(&[
            "-c",
            "user.name=oxo-test",
            "-c",
            "user.email=t@e.local",
            "commit",
            "-q",
            "-m",
            "v1",
        ]);
        assert_eq!(CheckpointState::workflow_git_dirty(&wf), Some(false));
        std::fs::write(&wf, "v2 uncommitted\n").unwrap();
        assert_eq!(CheckpointState::workflow_git_dirty(&wf), Some(true));
        // Untracked run artifacts elsewhere in the tree do NOT flag the
        // workflow file itself as dirty.
        std::fs::write(dir.path().join("out.txt"), "x").unwrap();
        git(&["add", "wf.oxoflow"]);
        git(&[
            "-c",
            "user.name=oxo-test",
            "-c",
            "user.email=t@e.local",
            "commit",
            "-q",
            "-m",
            "v2",
        ]);
        assert_eq!(CheckpointState::workflow_git_dirty(&wf), Some(false));
    }

    #[test]
    fn repair_record_roundtrip_and_legacy_default() {
        // Issue #1164: the repair-loop outcome survives a save/load roundtrip
        // with every field intact.
        let mut state = CheckpointState::new();
        assert!(state.repair_record.is_none());
        state.record_repair(RepairRecord {
            applied: true,
            session_id: "sess-1164".into(),
            rerun_attempted: true,
            rerun_succeeded: true,
            detail: "verification rerun exited 0".into(),
            timestamp: "2026-11-18T00:00:00Z".into(),
        });
        let json = state.to_json().unwrap();
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        let record = loaded
            .repair_record
            .expect("repair_record survives roundtrip");
        assert!(record.applied);
        assert_eq!(record.session_id, "sess-1164");
        assert!(record.rerun_attempted);
        assert!(record.rerun_succeeded);
        assert_eq!(record.detail, "verification rerun exited 0");
        assert_eq!(record.timestamp, "2026-11-18T00:00:00Z");
        // Legacy checkpoint without the field loads fine (schema-additive).
        let legacy = r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#;
        let loaded: CheckpointState = serde_json::from_str(legacy).unwrap();
        assert!(loaded.repair_record.is_none());
    }

    #[test]
    fn repair_record_absent_from_json_by_default() {
        // Runs without an AI repair never carry the key
        // (skip_serializing_if) — checkpoint JSON stays byte-identical to
        // pre-#1164 for them.
        let json = CheckpointState::new().to_json().unwrap();
        assert!(!json.contains("repair_record"));
    }

    #[test]
    fn include_resolutions_roundtrip_and_legacy_compat() {
        // Roundtrip: set provenance, serialize, reload, compare.
        let mut state = CheckpointState::new();
        state.set_include_resolutions(&[
            crate::config::IncludeProvenance {
                repo: "https://github.com/org/modules.git".to_string(),
                git_ref: "v1.2.0".to_string(),
                path: "qc.oxoflow".to_string(),
                resolved_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
            },
            crate::config::IncludeProvenance {
                repo: "https://github.com/org/modules.git".to_string(),
                git_ref: "v1.2.0".to_string(),
                path: "align.oxoflow".to_string(),
                resolved_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
            },
        ]);
        let json = state.to_json().unwrap();
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(
            loaded
                .include_resolutions
                .get("https://github.com/org/modules.git@v1.2.0 align.oxoflow"),
            Some(&"0123456789abcdef0123456789abcdef01234567".to_string())
        );
        // Order-independence: JSON keys are sorted (BTreeMap) regardless of
        // insertion order (persisted-artifacts invariant).
        assert!(json.find("align.oxoflow") < json.find("qc.oxoflow"));
        // Older checkpoints without the field still load.
        let legacy = r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#;
        let loaded: CheckpointState = serde_json::from_str(legacy).unwrap();
        assert!(loaded.include_resolutions.is_empty());
    }

    #[test]
    fn include_resolutions_absent_from_json_by_default() {
        // Workflows without repo includes never carry the key
        // (skip_serializing_if) — checkpoint JSON stays byte-identical to
        // pre-#899 for them.
        let json = CheckpointState::new().to_json().unwrap();
        assert!(!json.contains("include_resolutions"));
    }

    #[test]
    fn workflow_git_sha_resolver_returns_none_outside_git_repo() {
        let dir = std::env::temp_dir().join(format!("oxo-sha-outside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wf = dir.join("wf.oxoflow");
        std::fs::write(&wf, "[workflow]").unwrap();
        assert_eq!(CheckpointState::workflow_git_sha(&wf), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workflow_git_sha_resolver_finds_repo_head() {
        // oxo-flow-core's manifest sits at the workspace root, which is a git
        // repository: any path inside it must walk up to the current HEAD.
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let wf = root.join("Cargo.toml");
        let sha = CheckpointState::workflow_git_sha(&wf);
        let expected = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(expected.status.success());
        let expected_sha = String::from_utf8_lossy(&expected.stdout).trim().to_string();
        assert!(!expected_sha.is_empty());
        assert_eq!(sha.as_deref(), Some(expected_sha.as_str()));
    }
}

// ─── Optional-input skipping (issue #75) ──────────────────────────────────

#[cfg(test)]
mod optional_tests {
    use super::*;

    fn rule_optional(name: &str, inputs: &[&str]) -> Rule {
        Rule {
            name: name.to_string(),
            input: FilePatterns::List(inputs.iter().map(|s| s.to_string()).collect()),
            optional: crate::rule::OptionalMode::All(true),
            ..Default::default()
        }
    }

    fn rule_optional_any(name: &str, inputs: &[&str]) -> Rule {
        Rule {
            name: name.to_string(),
            input: FilePatterns::List(inputs.iter().map(|s| s.to_string()).collect()),
            optional: crate::rule::OptionalMode::Any,
            ..Default::default()
        }
    }

    fn wd(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("oxo-optional-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_plain_input_is_missing() {
        let dir = wd("plain");
        let rule = rule_optional("r", &["data/nope.txt"]);
        assert!(optional_inputs_missing(&rule, &dir, &HashMap::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn present_plain_input_is_not_missing() {
        let dir = wd("present");
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/a.txt"), "x").unwrap();
        let rule = rule_optional("r", &["data/a.txt"]);
        assert!(!optional_inputs_missing(&rule, &dir, &HashMap::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_optional_rule_is_never_missing() {
        let dir = wd("nonopt");
        let rule = Rule {
            name: "r".to_string(),
            input: FilePatterns::List(vec!["missing.txt".to_string()]),
            optional: crate::rule::OptionalMode::All(false),
            ..Default::default()
        };
        assert!(!optional_inputs_missing(&rule, &dir, &HashMap::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_input_missing_only_when_nothing_matches() {
        let dir = wd("glob");
        let rule = rule_optional("r", &["data/*.txt"]);
        assert!(optional_inputs_missing(&rule, &dir, &HashMap::new()));
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/a.txt"), "x").unwrap();
        assert!(!optional_inputs_missing(&rule, &dir, &HashMap::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn engine_wildcard_input_is_assumed_present() {
        let dir = wd("engine");
        let rule = rule_optional("r", &["out/{sample}.txt"]);
        assert!(!optional_inputs_missing(&rule, &dir, &HashMap::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn config_placeholder_is_expanded_before_checking() {
        let dir = wd("config");
        std::fs::create_dir_all(dir.join("real")).unwrap();
        std::fs::write(dir.join("real/x.txt"), "x").unwrap();
        let rule = rule_optional("r", &["{config.datadir}/x.txt"]);
        let mut values = HashMap::new();
        values.insert("config.datadir".to_string(), "real".to_string());
        assert!(!optional_inputs_missing(&rule, &dir, &values));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ── "any" mode (alternative-input pattern, issue #200) ────────────────

    #[test]
    fn all_mode_skips_when_one_of_several_inputs_is_missing() {
        // Regression guard: optional = true keeps "skip when ANY input is
        // missing" (e.g. chipseq macs3 whose control BAM may not exist).
        let dir = wd("allmulti");
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/a.txt"), "x").unwrap();
        let rule = rule_optional("r", &["data/a.txt", "data/b.txt"]);
        assert!(optional_inputs_missing(&rule, &dir, &HashMap::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn any_mode_runs_when_one_of_several_inputs_exists() {
        // live: eager's samtools_filter across mapper naming schemes —
        // only the configured mapper's BAM exists, yet the rule must run.
        let dir = wd("anyone");
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/b.txt"), "x").unwrap();
        let rule = rule_optional_any("r", &["data/a.txt", "data/b.txt", "data/c.txt"]);
        assert!(!optional_inputs_missing(&rule, &dir, &HashMap::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn any_mode_skips_when_no_input_exists() {
        let dir = wd("anynone");
        let rule = rule_optional_any("r", &["data/a.txt", "data/b.txt"]);
        assert!(optional_inputs_missing(&rule, &dir, &HashMap::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn any_mode_with_engine_wildcard_runs() {
        let dir = wd("anyengine");
        let rule = rule_optional_any("r", &["out/{sample}.txt"]);
        assert!(!optional_inputs_missing(&rule, &dir, &HashMap::new()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_pattern_domains_roundtrip_and_replay() {
        // issue #227 item 5: discovered domains persist through the
        // checkpoint so `resume` re-instantiates consumers without
        // re-running the producer. Round-trips serde, dedups unions, and
        // legacy checkpoints load with an empty map.
        use crate::wildcard::WildcardValues;

        let mut state = CheckpointState::new();
        let mut combo = WildcardValues::new();
        combo.insert("sample".to_string(), "S1".to_string());
        combo.insert("part".to_string(), "p1".to_string());
        state.record_output_pattern_domain("split", vec![combo.clone()]);
        // Union across instances: same combo again is a no-op, a new combo
        // appends.
        state.record_output_pattern_domain("split", vec![combo.clone()]);
        let mut combo2 = WildcardValues::new();
        combo2.insert("sample".to_string(), "S2".to_string());
        combo2.insert("part".to_string(), "p1".to_string());
        state.record_output_pattern_domain("split", vec![combo2.clone()]);

        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("output_pattern_domains"));
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        let domain = loaded.output_pattern_domains.get("split").unwrap();
        assert_eq!(domain.len(), 2, "deduped union of two distinct combos");
        assert!(domain.contains(&combo));
        assert!(domain.contains(&combo2));

        // Legacy checkpoints load empty (safe default).
        let legacy: CheckpointState =
            serde_json::from_str(r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#)
                .unwrap();
        assert!(legacy.output_pattern_domains.is_empty());
    }

    #[test]
    fn sample_pattern_domains_roundtrip_union_and_legacy() {
        // issue #1486 A2: the discovered sample_pattern domain persists so a
        // vanished sample is reported instead of silently dropped from the
        // plan. Union semantics keep a vanished sample recorded across
        // later runs; the serialized form is the shared canonical
        // combos-as-sorted-pairs shape; legacy checkpoints load empty.
        use crate::wildcard::WildcardValues;

        let combo = |sample: &str| {
            let mut values = WildcardValues::new();
            values.insert("sample".to_string(), sample.to_string());
            values
        };

        let mut state = CheckpointState::new();
        assert!(state.sample_pattern_domains.is_empty());
        state.record_sample_pattern_domain(
            "data/{sample}.txt",
            vec![combo("a"), combo("b"), combo("c")],
        );
        // Same combos again are a no-op; a later narrower discovery keeps
        // the vanished sample so the orphan report survives reruns.
        state.record_sample_pattern_domain("data/{sample}.txt", vec![combo("a"), combo("c")]);
        let stored = state
            .sample_pattern_domains
            .get("data/{sample}.txt")
            .unwrap();
        assert_eq!(stored.len(), 3, "union keeps the vanished sample 'b'");
        let mut samples: Vec<&str> = stored
            .iter()
            .filter_map(|values| values.get("sample").map(String::as_str))
            .collect();
        samples.sort_unstable();
        assert_eq!(samples, ["a", "b", "c"]);

        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("sample_pattern_domains"));
        // Canonical wire form: combo pairs sorted by key, combos sorted.
        let wire: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(
            wire["sample_pattern_domains"]["data/{sample}.txt"],
            serde_json::json!([[["sample", "a"]], [["sample", "b"]], [["sample", "c"]]])
        );
        let loaded: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.sample_pattern_domains, state.sample_pattern_domains);

        // Legacy checkpoints (written before this field existed) load with
        // an empty map — no orphan reporting until a run records a domain.
        let legacy: CheckpointState =
            serde_json::from_str(r#"{"completed_rules":[],"failed_rules":[],"benchmarks":{}}"#)
                .unwrap();
        assert!(legacy.sample_pattern_domains.is_empty());
        // Foreign-workflow adoption drops the recorded domain with the rest
        // of the reuse records: it describes another workflow's disk.
        let mut foreign = loaded;
        foreign.invalidate_reuse_records();
        assert!(foreign.sample_pattern_domains.is_empty());
    }

    #[test]
    fn output_pattern_domain_replay_reinstantiates_consumers() {
        // The resume path: load the persisted domain into a fresh config
        // (producer never re-runs — it is already completed), replay the
        // domain, and the deferred consumer re-instantiates with the same
        // deterministic names.
        let dir = tempfile::tempdir().unwrap();
        let workflow_path = dir.path().join("replay.oxoflow");
        for part in ["1", "2"] {
            let path = dir.path().join(format!("results/chunks/{part}.txt"));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, part).unwrap();
        }
        std::fs::write(
            &workflow_path,
            r#"
            [workflow]
            name = "replay"

            [[rules]]
            name = "split"
            output_pattern = "results/chunks/{part}.txt"
            shell = "mkdir -p results/chunks && echo x > results/chunks/1.txt"

            [[rules]]
            name = "collect"
            input = ["results/chunks/{part}.txt"]
            output = ["results/merged/{part}.txt"]
            shell = "cat {input} > {output}"
            "#,
        )
        .unwrap();

        // Run 1: producer completes, domain discovered and persisted.
        let mut state = CheckpointState::new();
        let mut config = crate::config::WorkflowConfig::from_file(&workflow_path).unwrap();
        config.apply_defaults();
        config.expand_wildcards().unwrap();
        let split = config.get_rule("split").cloned().unwrap();
        let combos = config
            .discover_output_pattern_files(&split, dir.path())
            .unwrap();
        state.record_output_pattern_domain("split", combos);
        assert!(
            !state
                .output_pattern_domains
                .get("split")
                .unwrap()
                .is_empty()
        );

        // Resume: a FRESH config from the same workflow (no producer re-run
        // simulated), the persisted domain replayed into it.
        let mut resumed = crate::config::WorkflowConfig::from_file(&workflow_path).unwrap();
        resumed.apply_defaults();
        resumed.expand_wildcards().unwrap();
        resumed.discovered_output_patterns = state.output_pattern_domains.clone();
        let new_names = resumed.expand_output_pattern_consumers().unwrap();
        assert_eq!(new_names, vec!["collect_1", "collect_2"]);
        let c = resumed.get_rule("collect_1").unwrap();
        assert_eq!(c.input.to_vec(), vec!["results/chunks/1.txt"]);
    }

    // ── Issue #1017: invalidate_closure ───────────────────────────────────

    #[test]
    fn invalidate_closure_removes_records_and_forces_rerun() {
        let mut ck = CheckpointState::new();
        // Simulate three completed rules: A, B (the from-rule root), C and D
        // (downstream of B that must be invalidated).
        for rule in &["a", "b", "c", "d"] {
            ck.mark_completed(
                rule,
                BenchmarkRecord {
                    rule: rule.to_string(),
                    wall_time_secs: 0.1,
                    max_memory_mb: Some(10),
                    memory_limit_mb: None,
                    cpu_seconds: Some(1.0),
                    retries: 0,
                    recorded_as: None,
                },
            );
        }
        // Record checksums so we can verify they are gone.
        ck.checksums.insert("c".into(), "abc123".into());
        ck.checksums.insert("d".into(), "def456".into());

        // Invalidate C and D (transitive dependents of B).
        ck.invalidate_closure(&["c".to_string(), "d".to_string()]);

        // A and B stay completed.
        assert!(ck.is_completed("a"));
        assert!(ck.is_completed("b"));
        // C and D are no longer completed → freshness gate will re-execute.
        assert!(!ck.is_completed("c"));
        assert!(!ck.is_completed("d"));
        // Their checksums are gone too.
        assert!(!ck.checksums.contains_key("c"));
        assert!(!ck.checksums.contains_key("d"));
        // A's checksums untouched (we didn't add any, but the map exists).
        assert!(!ck.checksums.contains_key("a"));
    }

    #[test]
    fn fingerprint_detail_fields_round_trip_and_lifecycle() {
        // Issue #1719: the per-field digest and environment-summary maps are
        // additive checkpoint state — they survive a JSON round trip, clear
        // with reuse records, and drop per rule on closure invalidation.
        let mut ck = CheckpointState::new();
        ck.rule_fingerprints
            .insert("a".to_string(), "sha256:whole".to_string());
        ck.rule_fingerprint_fields.insert(
            "a".to_string(),
            BTreeMap::from([
                ("shell".to_string(), "sha256:shell-a".to_string()),
                ("environment".to_string(), "sha256:env-a".to_string()),
            ]),
        );
        ck.rule_environment_summary
            .insert("a".to_string(), "img.sif".to_string());
        ck.rule_fingerprint_fields.insert(
            "b".to_string(),
            BTreeMap::from([("params".to_string(), "sha256:params-b".to_string())]),
        );
        ck.rule_environment_summary
            .insert("b".to_string(), "(none)".to_string());

        let json = serde_json::to_string(&ck).unwrap();
        let restored: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(restored.rule_fingerprint_fields, ck.rule_fingerprint_fields);
        assert_eq!(
            restored.rule_environment_summary,
            ck.rule_environment_summary
        );

        // An older checkpoint without the new maps deserializes cleanly.
        let mut legacy_value: serde_json::Value =
            serde_json::to_value(CheckpointState::new()).unwrap();
        legacy_value
            .as_object_mut()
            .unwrap()
            .remove("rule_fingerprint_fields");
        legacy_value
            .as_object_mut()
            .unwrap()
            .remove("rule_environment_summary");
        legacy_value["completed_rules"] = serde_json::json!(["a"]);
        let legacy_ck: CheckpointState = serde_json::from_value(legacy_value).unwrap();
        assert!(legacy_ck.rule_fingerprint_fields.is_empty());
        assert!(legacy_ck.rule_environment_summary.is_empty());

        // Empty maps stay out of the serialized form (additive, byte-compatible).
        let empty_json = serde_json::to_string(&CheckpointState::new()).unwrap();
        assert!(
            !empty_json.contains("rule_fingerprint_fields"),
            "{empty_json}"
        );
        assert!(
            !empty_json.contains("rule_environment_summary"),
            "{empty_json}"
        );

        ck.invalidate_closure(&["a".to_string()]);
        assert!(!ck.rule_fingerprint_fields.contains_key("a"));
        assert!(!ck.rule_environment_summary.contains_key("a"));
        assert!(ck.rule_fingerprint_fields.contains_key("b"));
        assert!(ck.rule_environment_summary.contains_key("b"));

        ck.invalidate_reuse_records();
        assert!(ck.rule_fingerprint_fields.is_empty());
        assert!(ck.rule_environment_summary.is_empty());
    }

    #[test]
    fn invalidate_closure_empty_is_noop() {
        let mut ck = CheckpointState::new();
        ck.mark_completed(
            "x",
            BenchmarkRecord {
                rule: "x".to_string(),
                wall_time_secs: 0.05,
                max_memory_mb: Some(5),
                memory_limit_mb: None,
                cpu_seconds: Some(0.0),
                retries: 0,
                recorded_as: None,
            },
        );
        ck.invalidate_closure(&[]);
        assert!(ck.is_completed("x"));
    }

    // ── Output manifests (issue #1426) ───────────────────────────────────

    fn manifest_rule(outputs: &[&str]) -> Rule {
        Rule {
            name: "r".to_string(),
            output: FilePatterns::List(outputs.iter().map(|o| o.to_string()).collect()),
            ..Default::default()
        }
    }

    fn manifest_entry(path: &str, workdir: &Path) -> OutputManifestEntry {
        let resolved = workdir.join(path);
        let md = std::fs::metadata(&resolved).unwrap();
        OutputManifestEntry {
            path: path.to_string(),
            size: md.len(),
            sha256: compute_file_checksum(&resolved).ok(),
        }
    }

    #[test]
    fn verify_output_manifest_accepts_matching_size_and_hash() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), "hello").unwrap();
        let rule = manifest_rule(&["out.txt"]);
        let manifest = vec![manifest_entry("out.txt", dir.path())];
        assert_eq!(
            verify_output_manifest(&rule, dir.path(), &HashMap::new(), Some(&manifest)),
            Ok(())
        );
    }

    #[test]
    fn verify_output_manifest_rejects_size_and_hash_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), "hello").unwrap();
        let rule = manifest_rule(&["out.txt"]);
        let mut manifest = vec![manifest_entry("out.txt", dir.path())];

        // Size mismatch.
        manifest[0].size = 4;
        match verify_output_manifest(&rule, dir.path(), &HashMap::new(), Some(&manifest)) {
            Err(ManifestFailure::SizeMismatch {
                path,
                recorded,
                actual,
            }) => {
                assert_eq!(path, "out.txt");
                assert_eq!(recorded, 4);
                assert_eq!(actual, 5);
            }
            other => panic!("expected SizeMismatch, got {other:?}"),
        }

        // Hash mismatch at the same size.
        std::fs::write(dir.path().join("out.txt"), "HELLO").unwrap();
        manifest[0].size = 5;
        assert_eq!(
            verify_output_manifest(&rule, dir.path(), &HashMap::new(), Some(&manifest)),
            Err(ManifestFailure::HashMismatch {
                path: "out.txt".to_string()
            })
        );
    }

    #[test]
    fn verify_output_manifest_rejects_missing_entry_file_and_manifest() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), "hello").unwrap();
        let rule = manifest_rule(&["out.txt"]);

        // No manifest recorded at all (legacy checkpoint).
        assert_eq!(
            verify_output_manifest(&rule, dir.path(), &HashMap::new(), None),
            Err(ManifestFailure::MissingManifest)
        );

        // Manifest exists but does not cover the declared output.
        assert_eq!(
            verify_output_manifest(&rule, dir.path(), &HashMap::new(), Some(&[])),
            Err(ManifestFailure::MissingEntry {
                path: "out.txt".to_string()
            })
        );

        // Entry exists but the file is gone.
        let manifest = vec![manifest_entry("out.txt", dir.path())];
        std::fs::remove_file(dir.path().join("out.txt")).unwrap();
        assert_eq!(
            verify_output_manifest(&rule, dir.path(), &HashMap::new(), Some(&manifest)),
            Err(ManifestFailure::MissingFile {
                path: "out.txt".to_string()
            })
        );
    }

    #[test]
    fn verify_output_manifest_rejects_unhashed_entry() {
        // A large (size-only) entry is UNVERIFIED — strict resume must not
        // accept it without --trust-mtime.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("big.bin"), [0u8; 16]).unwrap();
        let rule = manifest_rule(&["big.bin"]);
        let manifest = vec![OutputManifestEntry {
            path: "big.bin".to_string(),
            size: 16,
            sha256: None,
        }];
        assert_eq!(
            verify_output_manifest(&rule, dir.path(), &HashMap::new(), Some(&manifest)),
            Err(ManifestFailure::Unverified {
                path: "big.bin".to_string()
            })
        );
    }

    #[test]
    fn verify_output_manifest_hashes_beyond_the_recording_cap() {
        // Verification recomputes in full: an entry recorded with a hash is
        // checked even when the file is now above the current cap.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("big.bin"), [7u8; 32]).unwrap();
        let rule = manifest_rule(&["big.bin"]);
        let manifest = vec![manifest_entry("big.bin", dir.path())];
        assert_eq!(
            verify_output_manifest(&rule, dir.path(), &HashMap::new(), Some(&manifest)),
            Ok(())
        );
    }

    #[test]
    fn verify_output_manifest_expands_scope_and_skips_unresolved_templates() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("aln")).unwrap();
        std::fs::write(dir.path().join("aln/S1.bam"), "bam").unwrap();
        let rule = manifest_rule(&["aln/{sample}.bam"]);

        // Unresolved template: exempt (the freshness gate never skips it).
        assert_eq!(
            verify_output_manifest(&rule, dir.path(), &HashMap::new(), None),
            Ok(())
        );

        let mut scope = HashMap::new();
        scope.insert("sample".to_string(), "S1".to_string());
        let manifest = vec![manifest_entry("aln/S1.bam", dir.path())];
        assert_eq!(
            verify_output_manifest(&rule, dir.path(), &scope, Some(&manifest)),
            Ok(())
        );
    }

    #[test]
    fn output_manifests_roundtrip_serialize_only_when_recorded_and_legacy_stable() {
        let empty = CheckpointState::new();
        let json = serde_json::to_string(&empty).unwrap();
        assert!(
            !json.contains("output_manifests"),
            "an empty manifest map must not serialize"
        );

        // Pre-#1426 checkpoint bytes survive a load/serialize round-trip.
        let legacy = r#"{"checkpoint_format_version":1,"completed_rules":["a"],"failed_rules":[],"benchmarks":{},"workflow_path":"/wf/p.oxoflow"}"#;
        let loaded: CheckpointState = serde_json::from_str(legacy).unwrap();
        assert!(loaded.output_manifests.is_empty());
        assert_eq!(serde_json::to_string(&loaded).unwrap(), legacy);

        // Recorded manifests round-trip with key-ordered rule entries.
        let mut ck = CheckpointState::new();
        ck.record_output_manifest(
            "b_rule",
            vec![OutputManifestEntry {
                path: "b.txt".to_string(),
                size: 1,
                sha256: Some("sha256:aa".to_string()),
            }],
        );
        ck.record_output_manifest(
            "a_rule",
            vec![OutputManifestEntry {
                path: "a.txt".to_string(),
                size: 0,
                sha256: None,
            }],
        );
        let json = serde_json::to_string(&ck).unwrap();
        assert!(
            json.find("a_rule").unwrap() < json.find("b_rule").unwrap(),
            "manifest keys must be sorted: {json}"
        );
        let back: CheckpointState = serde_json::from_str(&json).unwrap();
        assert_eq!(back.output_manifests, ck.output_manifests);
        // An unhashed entry omits the field entirely (no null claim).
        assert!(!json.contains("\"sha256\":null"));
    }

    #[test]
    fn invalidation_clears_output_manifests() {
        let mut ck = CheckpointState::new();
        for rule in ["a", "b"] {
            ck.record_output_manifest(
                rule,
                vec![OutputManifestEntry {
                    path: format!("{rule}.txt"),
                    size: 1,
                    sha256: Some("sha256:aa".to_string()),
                }],
            );
        }

        // --from-rule closure invalidation drops the rule's manifest.
        ck.invalidate_closure(&["b".to_string()]);
        assert!(ck.output_manifests.contains_key("a"));
        assert!(!ck.output_manifests.contains_key("b"));

        // Foreign-checkpoint adoption clears every reuse record.
        ck.invalidate_reuse_records();
        assert!(ck.output_manifests.is_empty());
    }

    #[test]
    fn clearing_tombstoned_paths_keeps_remaining_entries() {
        let mut ck = CheckpointState::new();
        ck.record_output_manifest(
            "r",
            vec![
                OutputManifestEntry {
                    path: "keep.txt".to_string(),
                    size: 1,
                    sha256: Some("sha256:aa".to_string()),
                },
                OutputManifestEntry {
                    path: "gone.txt".to_string(),
                    size: 1,
                    sha256: Some("sha256:bb".to_string()),
                },
            ],
        );
        ck.clear_output_manifest_paths("r", &["gone.txt".to_string()]);
        let remaining = &ck.output_manifests["r"];
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].path, "keep.txt");

        // The last removed entry drops the rule's empty manifest entirely.
        ck.clear_output_manifest_paths("r", &["keep.txt".to_string()]);
        assert!(!ck.output_manifests.contains_key("r"));
    }

    #[test]
    fn empty_output_manifest_is_never_stored_or_serialized() {
        // A successful rule with no recordable outputs must not serialize
        // `"rule": []` (issue #1426 review LOW-7), and a fresh success
        // replaces/clears a previous record.
        let mut ck = CheckpointState::new();
        ck.record_output_manifest(
            "r",
            vec![OutputManifestEntry {
                path: "out.txt".to_string(),
                size: 1,
                sha256: None,
            }],
        );
        ck.record_output_manifest("r", Vec::new());
        assert!(!ck.output_manifests.contains_key("r"));
        ck.record_output_manifest("r", Vec::new());
        assert!(
            !serde_json::to_string(&ck)
                .unwrap()
                .contains("output_manifests")
        );
    }

    #[test]
    fn take_output_manifest_paths_clears_across_rules_and_restores() {
        // Transform-chunk cleanup deletes files produced by a DIFFERENT rule
        // than the cleanup owner (issue #1426 LOW-4): the path-based sweep
        // must clear the entries wherever they live, and the returned map
        // must roll the state back intact.
        let entry = |path: &str| OutputManifestEntry {
            path: path.to_string(),
            size: 1,
            sha256: Some("sha256:aa".to_string()),
        };
        let mut ck = CheckpointState::new();
        ck.record_output_manifest("chunk_producer", vec![entry("chunks/1.txt")]);
        ck.record_output_manifest("mixed", vec![entry("chunks/1.txt"), entry("keep.txt")]);

        let previous = ck.take_output_manifest_paths(&["chunks/1.txt".to_string()]);
        assert_eq!(previous.len(), 2, "both owning rules are captured");
        assert!(!ck.output_manifests.contains_key("chunk_producer"));
        assert_eq!(ck.output_manifests["mixed"].len(), 1);
        assert_eq!(ck.output_manifests["mixed"][0].path, "keep.txt");

        ck.restore_output_manifests(previous);
        assert_eq!(ck.output_manifests["chunk_producer"].len(), 1);
        assert_eq!(ck.output_manifests["mixed"].len(), 2);
    }

    // ── Planned-producer awareness (issue #1667) ──────────────────────────

    #[test]
    fn planned_outputs_satisfy_all_and_any_optional_inputs() {
        let dir = wd("planned-modes");
        let all = rule_optional("r", &["data/a.txt", "data/b.txt"]);
        let only_a: HashSet<String> = ["data/a.txt"].to_string_set();
        assert_eq!(
            optional_missing_inputs_with_planned(&all, &dir, &HashMap::new(), &only_a, None),
            Some(vec!["data/b.txt".to_string()]),
            "optional = true requires every input to be planned"
        );
        let both: HashSet<String> = ["data/a.txt", "data/b.txt"].to_string_set();
        assert_eq!(
            optional_missing_inputs_with_planned(&all, &dir, &HashMap::new(), &both, None),
            None
        );
        let any = rule_optional_any("r", &["data/a.txt", "data/b.txt"]);
        assert_eq!(
            optional_missing_inputs_with_planned(&any, &dir, &HashMap::new(), &only_a, None),
            None,
            "optional = \"any\" runs when one planned input exists"
        );
        assert_eq!(
            optional_missing_inputs_with_planned(
                &any,
                &dir,
                &HashMap::new(),
                &HashSet::new(),
                None
            ),
            Some(vec!["data/a.txt".to_string(), "data/b.txt".to_string()])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn planned_outputs_match_directory_glob_and_exclude_own_write_back() {
        let dir = wd("planned-match");
        let dir_rule = rule_optional("dir_r", &["qc/"]);
        let planned: HashSet<String> = ["qc/a.txt"].to_string_set();
        assert_eq!(
            optional_missing_inputs_with_planned(&dir_rule, &dir, &HashMap::new(), &planned, None,),
            None,
            "a directory input is satisfied by a planned output under it"
        );
        let own: HashSet<String> = ["qc/a.txt"].to_string_set();
        assert_eq!(
            optional_missing_inputs_with_planned(
                &dir_rule,
                &dir,
                &HashMap::new(),
                &own,
                Some(&own),
            ),
            Some(vec!["qc/".to_string()]),
            "a rule's own write-back output never satisfies its directory input"
        );
        let glob_rule = rule_optional_any("glob_r", &["reads/*.fq"]);
        let read: HashSet<String> = ["reads/S1.fq"].to_string_set();
        assert_eq!(
            optional_missing_inputs_with_planned(&glob_rule, &dir, &HashMap::new(), &read, None,),
            None,
            "a glob input matches a planned output through the DAG glob matcher"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patterned_dir_optional_input_honors_filter_on_disk_and_planned() {
        let dir = wd("dir-filter-opt");
        std::fs::create_dir_all(dir.join("qc")).unwrap();
        std::fs::write(dir.join("qc/a.txt"), "a").unwrap();
        let mut rule = rule_optional("r", &["qc"]);
        rule.input = FilePatterns::Dir {
            path: "qc".to_string(),
            pattern: Some("*.bam".to_string()),
        };
        assert_eq!(
            optional_missing_inputs_with_planned(
                &rule,
                &dir,
                &HashMap::new(),
                &HashSet::new(),
                None
            ),
            Some(vec!["qc".to_string()]),
            "existing dir with no pattern match is an absent optional input"
        );
        let planned: HashSet<String> = ["qc/a.bam"].to_string_set();
        assert_eq!(
            optional_missing_inputs_with_planned(&rule, &dir, &HashMap::new(), &planned, None,),
            None,
            "a planned output matching the filter satisfies the Dir input"
        );
        let nonmatching: HashSet<String> = ["qc/a.txt"].to_string_set();
        assert_eq!(
            optional_missing_inputs_with_planned(&rule, &dir, &HashMap::new(), &nonmatching, None,),
            Some(vec!["qc".to_string()]),
            "a planned output outside the filter does not satisfy the Dir input"
        );
        rule.input = FilePatterns::Dir {
            path: "qc".to_string(),
            pattern: Some("*.txt".to_string()),
        };
        assert_eq!(
            optional_missing_inputs_with_planned(
                &rule,
                &dir,
                &HashMap::new(),
                &HashSet::new(),
                None
            ),
            None,
            "disk match honors the pattern filter"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    trait ToStringSet {
        fn to_string_set(&self) -> HashSet<String>;
    }

    impl ToStringSet for [&str] {
        fn to_string_set(&self) -> HashSet<String> {
            self.iter().map(|s| (*s).to_string()).collect()
        }
    }
}
