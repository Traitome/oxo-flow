//! Per-run content-hash memo (issue #1520 OPT-04).
//!
//! One run reads the same artifact several times today: the producer's
//! output manifest hashes each declared output, every consumer's pre- and
//! post-execution input snapshots hash it again, and `--provenance` hashes
//! outputs a third time — a fan-in intermediate is read once per consumer.
//! This memo carries the `sha256` computed once per stat identity for the
//! lifetime of ONE run, so the producer→consumer→provenance path performs
//! at most one content read per artifact per run.
//!
//! Identity, not path: entries are keyed by the file's stat identity
//! (device + inode + size + nanosecond mtime on Unix; canonical path +
//! size + mtime elsewhere). A rewritten file almost always changes its
//! mtime, so it becomes a NEW key — the memo never answers for content it
//! has not seen under the identity it sees now.
//!
//! Lifecycle: strictly per run. The memo is created with the run's task
//! context (or the cluster driver's provenance state) and dropped with it;
//! nothing persists it and no static/global instance exists, so hashes are
//! never reused across runs and a checkpoint's recorded hashes always come
//! from content read during the run that recorded them.
//!
//! Documented residual (TOCTOU): a rewrite that preserves ALL identity
//! components — same size AND same nanosecond mtime on the same inode —
//! resolves to the memoized (stale) hash. Nanosecond timestamps make that
//! a deliberate stat-preserving forgery on APFS/ext4/XFS rather than an
//! accident; filesystems with coarse (e.g. 1-second) mtimes keep a wider
//! window. The engine self-heals on the next run: the recorded input
//! manifest then mismatches the freshly computed hash and the rule
//! re-executes (see `docs/guide/src/commands/run.md`, "Input changes and
//! manifest invalidation").
//!
//! Algorithm scope: the memo stores SHA-256 only (the manifest hash
//! format). An `md5` provenance record is a different digest by design and
//! is always computed fresh; it never consults or populates the memo.

use crate::executor::checkpoint::{MANIFEST_HASH_MAX_BYTES, compute_file_checksum};
use std::collections::HashMap;
use std::path::Path;

/// The stat identity behind one memo entry.
///
/// Unix keys on `(dev, ino, size, mtime_ns)` — the strongest identity the
/// platform offers without reading content; two names for the same inode
/// (hard links) share one entry, which is correct because they share
/// content. Off Unix the canonical path stands in for the inode (Windows is
/// source-compatible only; the memo degrades to path+size+mtime there).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ContentStatIdentity {
    size: u64,
    mtime_nanos: i128,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    path_key: String,
}

impl ContentStatIdentity {
    /// The identity of the file `md` describes. `path` is used only on
    /// platforms without portable inode metadata.
    pub fn of(
        #[cfg_attr(unix, allow(unused_variables))] path: &Path,
        md: &std::fs::Metadata,
    ) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                size: md.len(),
                mtime_nanos: super::checkpoint::mtime_nanos(md),
                dev: md.dev(),
                ino: md.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            let path_key = std::fs::canonicalize(path)
                .unwrap_or_else(|_| path.to_path_buf())
                .to_string_lossy()
                .into_owned();
            Self {
                size: md.len(),
                mtime_nanos: super::checkpoint::mtime_nanos(md),
                path_key,
            }
        }
    }
}

/// In-run SHA-256 memo keyed by stat identity (issue #1520 OPT-04).
///
/// All values are `"sha256:<hex>"` strings — the exact format the input
/// manifests, the output manifest, and the provenance `checksums` map
/// record, so a memoized value is stored verbatim without reformatting.
#[derive(Default, Debug)]
pub struct ContentHashMemo {
    entries: std::sync::Mutex<HashMap<ContentStatIdentity, String>>,
}

impl ContentHashMemo {
    /// A fresh, empty memo for one run.
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of distinct stat identities memoized (diagnostics/tests).
    pub fn len(&self) -> usize {
        self.entries.lock().map(|m| m.len()).unwrap_or(0)
    }

    /// Whether the memo holds no entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The memoized `sha256:<hex>` for the file `md` describes, when the
    /// file is a regular file at most `max_bytes` AND a hash for its exact
    /// stat identity was already recorded. Eligibility is re-checked on
    /// every call, so a memo can never widen a caller's hashing policy.
    pub fn sha256_under(
        &self,
        path: &Path,
        md: &std::fs::Metadata,
        max_bytes: u64,
    ) -> Option<String> {
        if !md.is_file() || md.len() > max_bytes {
            return None;
        }
        let id = ContentStatIdentity::of(path, md);
        self.entries.lock().ok().and_then(|m| m.get(&id).cloned())
    }

    /// Record `sha256_prefixed` as the hash of the file `md` describes.
    /// Best-effort: a poisoned memo lock drops the entry (the next caller
    /// recomputes) rather than panicking a completion path.
    pub fn record(&self, path: &Path, md: &std::fs::Metadata, sha256_prefixed: &str) {
        let id = ContentStatIdentity::of(path, md);
        if let Ok(mut m) = self.entries.lock() {
            m.insert(id, sha256_prefixed.to_string());
        }
    }

    /// The input-manifest hashing policy with memo reuse: a regular file at
    /// most [`MANIFEST_HASH_MAX_BYTES`] gets its `sha256:<hex>` — memoized
    /// when this run already hashed the same stat identity, computed (and
    /// recorded) otherwise; `None` for larger files, directories, and
    /// special files, exactly like the uncached policy.
    ///
    /// The cap is the input-manifest policy cap and is deliberately NOT the
    /// env-overridable output-manifest cap: this function preserves the
    /// input manifests' existing byte-for-byte semantics; the memo only
    /// removes the redundant READ.
    pub fn manifest_sha256(&self, path: &Path, md: &std::fs::Metadata) -> Option<String> {
        if !md.is_file() || md.len() > MANIFEST_HASH_MAX_BYTES {
            return None;
        }
        let id = ContentStatIdentity::of(path, md);
        if let Ok(m) = self.entries.lock()
            && let Some(hash) = m.get(&id)
        {
            return Some(hash.clone());
        }
        let hash = compute_file_checksum(path).ok()?;
        self.record(path, md, &hash);
        Some(hash)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Write `content`, then force the file's mtime to `at` so a rewrite
    /// can be made stat-identical to a previous state (the forgery shape
    /// the documented residual describes).
    fn write_preserving_mtime(path: &Path, content: &[u8], at: &std::time::SystemTime) {
        std::fs::write(path, content).expect("test write");
        let past = at
            .duration_since(std::time::UNIX_EPOCH)
            .expect("positive test clock");
        filetime::set_file_mtime(
            path,
            filetime::FileTime::from_unix_time(past.as_secs() as i64, past.subsec_nanos()),
        )
        .expect("set mtime");
    }

    fn md_of(path: &Path) -> std::fs::Metadata {
        std::fs::metadata(path).expect("test stat")
    }

    #[test]
    fn memoizes_by_stat_identity_and_reuses_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.bin");
        std::fs::write(&path, b"hello world").unwrap();
        let memo = ContentHashMemo::new();
        let md = md_of(&path);

        // First call computes and records; second call (same identity)
        // returns the same value without depending on file content.
        let first = memo.manifest_sha256(&path, &md).expect("small file hashes");
        assert!(first.starts_with("sha256:"));
        let second = memo.sha256_under(&path, &md, MANIFEST_HASH_MAX_BYTES);
        assert_eq!(first, second.expect("memo hit"));
        assert_eq!(memo.len(), 1);
    }

    #[test]
    fn content_change_with_new_mtime_and_same_size_is_detected() {
        // The acceptance case: a mid-run rewrite with the same size and a
        // new mtime is a NEW stat identity — the memo must not answer for
        // it, so the post-run snapshot hashes fresh content and
        // `manifest_changes` sees the move.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.bin");
        std::fs::write(&path, b"AAAAAAAA").unwrap();
        let memo = ContentHashMemo::new();
        let pre = memo.manifest_sha256(&path, &md_of(&path)).unwrap();

        // Same size, new mtime (a normal rewrite — not even a sleep is
        // needed, but give the clock a distinct nanosecond anyway).
        std::thread::sleep(Duration::from_millis(5));
        std::fs::write(&path, b"BBBBBBBB").unwrap();
        let post = memo.manifest_sha256(&path, &md_of(&path)).unwrap();

        assert_ne!(
            pre, post,
            "a rewritten file must hash fresh, not from the memo"
        );
        assert_eq!(memo.len(), 2, "two identities, two entries");
        // The rewritten value is the real content's digest, not the stale one.
        let expected = compute_file_checksum(&path).unwrap();
        assert_eq!(post, expected);
    }

    #[test]
    fn stat_identical_rewrite_resolves_to_the_memoized_hash() {
        // The documented residual: size + nanosecond mtime preserved on the
        // same inode → memo hit → the stale hash is returned. This pins the
        // behavior the docs state (run.md / resume.md weaker-guarantee
        // note), so a future accidental policy change is caught.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.bin");
        std::fs::write(&path, b"AAAAAAAA").unwrap();
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();
        let memo = ContentHashMemo::new();
        let pre = memo.manifest_sha256(&path, &md_of(&path)).unwrap();

        // Same size (8 B), same mtime: a stat-preserving forgery.
        write_preserving_mtime(&path, b"BBBBBBBB", &mtime);
        let post_md = md_of(&path);
        assert_eq!(
            post_md.modified().unwrap(),
            mtime,
            "test must preserve mtime"
        );
        let post = memo.manifest_sha256(&path, &post_md).unwrap();
        assert_eq!(pre, post, "stat-identical rewrite resolves to the memo");
    }

    #[test]
    fn memo_is_never_shared_across_runs() {
        // Two runs = two memo instances; nothing carries over.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.bin");
        std::fs::write(&path, b"payload").unwrap();
        let mtime = std::fs::metadata(&path).unwrap().modified().unwrap();

        let run_one = ContentHashMemo::new();
        let hash_one = run_one.manifest_sha256(&path, &md_of(&path)).unwrap();

        // "Run two" sees the same stat identity but a fresh memo — the
        // content hash must be recomputed. Prove it by tampering content
        // behind a preserved stat identity before run two snapshots: a
        // shared memo would leak run one's digest.
        write_preserving_mtime(&path, b"PAYLOAD", &mtime);
        let run_two = ContentHashMemo::new();
        assert!(
            run_two.is_empty(),
            "a new run starts with no memoized hashes"
        );
        let hash_two = run_two.manifest_sha256(&path, &md_of(&path)).unwrap();
        assert_ne!(hash_one, hash_two, "fresh run must hash fresh content");
        assert_eq!(hash_two, compute_file_checksum(&path).unwrap());
    }

    #[test]
    fn oversized_and_non_regular_files_stay_unhashed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.bin");
        // Sparse 64 MiB + 1 B file: above the input-manifest cap.
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(MANIFEST_HASH_MAX_BYTES + 1).unwrap();
        drop(f);
        let memo = ContentHashMemo::new();
        // Above the cap: no hash, no entry — the policy is unchanged.
        assert!(memo.manifest_sha256(&path, &md_of(&path)).is_none());
        assert!(
            memo.sha256_under(&path, &md_of(&path), MANIFEST_HASH_MAX_BYTES)
                .is_none()
        );
        assert!(memo.is_empty());

        // A small file hashes and records; a lookup without a prior record
        // under a tighter cap is still a miss, and an explicit record under
        // that cap resolves.
        let small = dir.path().join("small.bin");
        std::fs::write(&small, vec![0u8; 64]).unwrap();
        assert!(memo.sha256_under(&small, &md_of(&small), 8).is_none());
        memo.record(
            &small,
            &md_of(&small),
            &compute_file_checksum(&small).unwrap(),
        );
        assert!(memo.sha256_under(&small, &md_of(&small), 1024).is_some());
        assert!(
            memo.sha256_under(&small, &md_of(&small), 8).is_none(),
            "over the caller's cap the memo never answers"
        );
    }

    #[test]
    fn unix_identity_separates_distinct_files() {
        // Two files with identical size/mtime content in the same directory
        // still get distinct identities (different inodes), so one entry
        // never answers for the other's content.
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.bin");
        let b = dir.path().join("b.bin");
        std::fs::write(&a, b"same").unwrap();
        std::fs::write(&b, b"same").unwrap();
        let at = std::fs::metadata(&a).unwrap().modified().unwrap();
        write_preserving_mtime(&b, b"same", &at);
        let memo = ContentHashMemo::new();
        let ha = memo.manifest_sha256(&a, &md_of(&a)).unwrap();
        // `b` carries different content under a near-identical stat surface.
        write_preserving_mtime(&b, b"SAME", &at);
        let hb = memo.manifest_sha256(&b, &md_of(&b)).unwrap();
        assert_ne!(ha, hb);
        assert_eq!(memo.len(), 2);
    }

    /// The full OPT-04 detection chain (issue #1520 acceptance): pre-run
    /// snapshot through the memo → same-size rewrite with a new mtime →
    /// post-run snapshot through the memo → `manifest_changes` MUST report
    /// the input as changed.
    #[test]
    fn post_run_snapshot_detects_a_new_mtime_same_size_rewrite() {
        use crate::executor::checkpoint::{manifest_changes, snapshot_input_manifest};
        use crate::storage::StorageResolver;

        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("in.bin");
        std::fs::write(&input, b"AAAAAAAA").unwrap();
        let toml = "[workflow]\nname = \"t\"\n[[rules]]\nname = \"r\"\n\
                    input = [\"in.bin\"]\noutput = [\"out.bin\"]\nshell = \"true\"\n";
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(&wf, toml).unwrap();
        let config = crate::config::WorkflowConfig::from_file(&wf).unwrap();
        let rule = config.get_rule("r").unwrap().clone();

        let memo = ContentHashMemo::new();
        let resolver = StorageResolver::with_local();
        let empty = HashMap::new();
        let pre = snapshot_input_manifest(&rule, dir.path(), &empty, &resolver, Some(&memo))
            .unwrap()
            .expect("input resolves");
        assert_eq!(
            pre[0].hash.as_deref(),
            Some(
                memo.manifest_sha256(&input, &md_of(&input))
                    .unwrap()
                    .as_str()
            )
        );

        // Same size (8 B), new mtime: a normal mid-run rewrite.
        std::thread::sleep(Duration::from_millis(5));
        std::fs::write(&input, b"BBBBBBBB").unwrap();

        let post = snapshot_input_manifest(&rule, dir.path(), &empty, &resolver, Some(&memo))
            .unwrap()
            .expect("input still resolves");
        let changes = manifest_changes(&pre, &post);
        assert!(
            !changes.is_empty(),
            "a same-size new-mtime rewrite must be detected: {changes:?}"
        );
        // The change is content-backed (both hashes present and different),
        // not a degraded mtime-only verdict.
        assert_eq!(changes.len(), 1);
        assert!(
            pre[0].hash.is_some() && post[0].hash.is_some(),
            "small files keep content hashes under the memo"
        );
    }

    /// A producer-populated memo serves a consumer's input snapshot: the
    /// consumer's manifest entry carries the producer's digest without a
    /// second read (pinned by a stat-preserving rewrite — a re-read would
    /// return the new digest).
    #[test]
    fn consumer_input_snapshot_reuses_the_producer_hash() {
        use crate::executor::checkpoint::snapshot_input_manifest;
        use crate::storage::StorageResolver;

        let dir = tempfile::tempdir().unwrap();
        let artifact = dir.path().join("mid.bin");
        std::fs::write(&artifact, b"producer content").unwrap();
        let mtime = std::fs::metadata(&artifact).unwrap().modified().unwrap();

        // Producer leg: hash the artifact as an output manifest would and
        // populate the memo.
        let memo = ContentHashMemo::new();
        let md = md_of(&artifact);
        let producer_hash = compute_file_checksum(&artifact).unwrap();
        memo.record(&artifact, &md, &producer_hash);

        // Stat-preserving rewrite BEHIND the memo (the TOCTOU window): the
        // consumer snapshot must still resolve the producer digest — and
        // that is the documented weaker guarantee, asserted here so it
        // cannot silently regress.
        std::fs::write(&artifact, b"REWRITTEN conten").unwrap();
        assert_eq!(std::fs::metadata(&artifact).unwrap().len(), md.len());
        let past = mtime.duration_since(std::time::UNIX_EPOCH).unwrap();
        filetime::set_file_mtime(
            &artifact,
            filetime::FileTime::from_unix_time(past.as_secs() as i64, past.subsec_nanos()),
        )
        .unwrap();

        let toml = "[workflow]\nname = \"t\"\n[[rules]]\nname = \"c\"\n\
                    input = [\"mid.bin\"]\noutput = [\"out.bin\"]\nshell = \"true\"\n";
        let wf = dir.path().join("wf.oxoflow");
        std::fs::write(&wf, toml).unwrap();
        let config = crate::config::WorkflowConfig::from_file(&wf).unwrap();
        let rule = config.get_rule("c").unwrap().clone();
        let snapshot = snapshot_input_manifest(
            &rule,
            dir.path(),
            &HashMap::new(),
            &StorageResolver::with_local(),
            Some(&memo),
        )
        .unwrap()
        .expect("input resolves");
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].hash.as_deref(), Some(producer_hash.as_str()));
        assert_eq!(memo.len(), 1);
    }
}
