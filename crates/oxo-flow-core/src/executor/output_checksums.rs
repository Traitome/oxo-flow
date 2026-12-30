//! Output checksum/manifest collection shared by both execution paths
//! (issues #1093, #1426).
//!
//! `--provenance` and per-rule `checksum = "sha256" | "md5"` record output
//! digests into the checkpoint's `checksums` map. The local executor and
//! the cluster settle hook must record the SAME entries for the same
//! workflow — same expanded keys, same algorithms — or `provenance verify`
//! and the freshness gate would read different shapes depending on where
//! the workflow ran. This module owns that one collection routine; callers
//! only persist what it returns (inside whatever checkpoint lock they
//! already hold).
//!
//! [`collect_output_manifest`] is the always-on companion (issue #1426):
//! every successful rule records its declared outputs with size and a
//! capped `sha256`, so `resume` can verify content without `--provenance`.

use crate::executor::checkpoint::{
    OutputChecksumAlgorithm, OutputManifestEntry, compute_file_checksum, expand_config_in_path,
    hash_file_with_algorithm,
};
use crate::executor::content_hash_memo::ContentHashMemo;
use crate::rule::Rule;
use std::collections::HashMap;
use std::path::Path;

/// Hash every declared output of `rule` that resolves to an existing file.
///
/// `wildcard_scope` carries the run's `{config.*}` values plus the
/// instance's fan-out bindings (see [`crate::config::WorkflowConfig::instance_bindings`]),
/// exactly the merge both execution paths already perform for path
/// handling. Returns `(expanded_path, checksum)` pairs, in declaration
/// order; recorded values carry their algorithm prefix (`"sha256:<hex>"` /
/// `"md5:<hex>"`).
///
/// `memo` is the run's in-run content-hash memo (issue #1520 OPT-04): a
/// `sha256` output whose stat identity the producer's output manifest
/// already hashed resolves from the memo instead of a second read; `md5`
/// is a different digest by design and is ALWAYS computed fresh (it never
/// consults or populates the memo). `reuse_cap` bounds the memo reuse to
/// the same cap the output manifest used — outputs above it hash fresh
/// with no size cap, exactly the pre-OPT-04 provenance behavior.
///
/// Two shapes are skipped by design, matching the pre-existing local
/// contract:
/// - paths that still contain `{` after expansion are per-instance
///   templates no executor can resolve here — a template never names a
///   file that exists;
/// - paths with no file on disk record nothing (an unreadable output is
///   the diagnostic's job, not provenance's).
pub fn collect_output_checksums(
    rule: &Rule,
    workdir: &Path,
    wildcard_scope: &HashMap<String, String>,
    memo: Option<&ContentHashMemo>,
    reuse_cap: u64,
) -> Vec<(String, String)> {
    let algorithm = rule
        .checksum
        .as_deref()
        .and_then(OutputChecksumAlgorithm::from_rule_spec);
    let mut entries = Vec::new();
    for output in &rule.output {
        let expanded = expand_config_in_path(output, wildcard_scope);
        if expanded.contains('{') {
            continue; // per-instance wildcard: resolved only at fan-out
        }
        let output_path = workdir.join(&expanded);
        let checksum_result = match algorithm {
            // Declared non-default algorithm: always fresh, never memoized.
            Some(alg) => hash_file_with_algorithm(&output_path, alg),
            None => match memo {
                // Default sha256: reuse this run's memoized digest for the
                // same stat identity under the manifest cap; compute (and
                // record) on a miss.
                Some(memo) => {
                    let reuse = std::fs::metadata(&output_path)
                        .ok()
                        .and_then(|md| memo.sha256_under(&output_path, &md, reuse_cap));
                    reuse
                        .map(Ok)
                        .unwrap_or_else(|| compute_file_checksum(&output_path))
                }
                None => compute_file_checksum(&output_path),
            },
        };
        if let Ok(checksum) = checksum_result {
            entries.push((expanded, checksum));
        }
    }
    entries
}

/// Snapshot a rule's declared outputs for the checkpoint's
/// `output_manifests` map (issue #1426) — recorded on every successful
/// rule, independent of `--provenance`.
///
/// Same expansion as [`collect_output_checksums`]: `wildcard_scope` carries
/// the run's `{config.*}` values plus the instance's fan-out bindings, and
/// paths that still contain `{` after expansion are skipped (a per-instance
/// template never names a file that exists here). Missing/unreadable
/// outputs record no entry — strict resume then reports the declared output
/// as unverified and re-runs the rule, which is the safe verdict.
///
/// A regular file at or under `hash_max_bytes` records its
/// `sha256:<hex>`; larger or non-regular outputs record size only, and
/// strict resume treats such an entry as unverified. With `memo`, every
/// computed digest is recorded under the file's stat identity so the
/// rule's consumers (and this rule's own provenance records) resolve
/// without a second read (issue #1520 OPT-04).
pub fn collect_output_manifest(
    rule: &Rule,
    workdir: &Path,
    wildcard_scope: &HashMap<String, String>,
    hash_max_bytes: u64,
    memo: Option<&ContentHashMemo>,
) -> Vec<OutputManifestEntry> {
    let mut entries = Vec::new();
    for output in &rule.output {
        let expanded = expand_config_in_path(output, wildcard_scope);
        if expanded.contains('{') {
            continue; // per-instance wildcard: resolved only at fan-out
        }
        let output_path = workdir.join(&expanded);
        let Ok(md) = std::fs::metadata(&output_path) else {
            continue; // missing/unreadable: no verifiable entry to record
        };
        let sha256 = if md.is_file() && md.len() <= hash_max_bytes {
            match memo {
                Some(memo) => match memo.sha256_under(&output_path, &md, hash_max_bytes) {
                    Some(hash) => Some(hash),
                    None => {
                        let hash = compute_file_checksum(&output_path).ok();
                        if let Some(hash) = &hash {
                            memo.record(&output_path, &md, hash);
                        }
                        hash
                    }
                },
                None => compute_file_checksum(&output_path).ok(),
            }
        } else {
            None
        };
        entries.push(OutputManifestEntry {
            path: expanded,
            size: md.len(),
            sha256,
        });
    }
    entries
}

/// Blocking-pool wrapper for [`collect_output_manifest`] (issue #1426 LOW-5):
/// rule completion and cluster adoption run on async workers and must not
/// hash up to the cap inline. A panicked/failed blocking task degrades to an
/// empty manifest with a warning — strict resume then re-runs the rule
/// (never silently accepts it).
pub async fn collect_output_manifest_async(
    rule: Rule,
    workdir: std::path::PathBuf,
    wildcard_scope: HashMap<String, String>,
    hash_max_bytes: u64,
    memo: Option<std::sync::Arc<ContentHashMemo>>,
) -> Vec<OutputManifestEntry> {
    match tokio::task::spawn_blocking(move || {
        collect_output_manifest(
            &rule,
            &workdir,
            &wildcard_scope,
            hash_max_bytes,
            memo.as_deref(),
        )
    })
    .await
    {
        Ok(manifest) => manifest,
        Err(e) => {
            tracing::warn!(
                error = %e,
                "output manifest collection task failed — this rule will have no recorded output manifest"
            );
            Vec::new()
        }
    }
}

/// Blocking-pool wrapper for [`collect_output_checksums`] (issue #1520
/// OPT-04): provenance hashing used to run inline UNDER the local run's
/// checkpoint mutex — every concurrent completion paused behind one rule's
/// output hashing. Collection now runs on the blocking pool BEFORE the
/// mutex is taken (mirroring the cluster settle structure), so completions
/// record pre-computed entries and never wait on hashing. A
/// panicked/failed task degrades to no recorded entries with a warning —
/// the freshness gate then degrades to the mtime path (never fails the
/// run).
pub async fn collect_output_checksums_async(
    rule: Rule,
    workdir: std::path::PathBuf,
    wildcard_scope: HashMap<String, String>,
    memo: Option<std::sync::Arc<ContentHashMemo>>,
    reuse_cap: u64,
) -> Vec<(String, String)> {
    match tokio::task::spawn_blocking(move || {
        collect_output_checksums(&rule, &workdir, &wildcard_scope, memo.as_deref(), reuse_cap)
    })
    .await
    {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!(
                error = %e,
                "provenance checksum collection task failed — this rule records no output checksums this run"
            );
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        collect_output_checksums, collect_output_checksums_async, collect_output_manifest,
    };
    use crate::config::WorkflowConfig;
    use crate::executor::checkpoint::MANIFEST_HASH_MAX_BYTES;
    use crate::executor::content_hash_memo::ContentHashMemo;
    use std::collections::HashMap;

    fn rule_from(toml: &str, name: &str) -> crate::rule::Rule {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wf.oxoflow");
        std::fs::write(&path, toml).unwrap();
        let config = WorkflowConfig::from_file(&path).unwrap();
        config.get_rule(name).expect("rule must exist").clone()
    }

    #[test]
    fn hashes_existing_literal_outputs_with_sha256_by_default() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), "hello").unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"out.txt\"]\nshell = \"true\"\n",
            "a",
        );
        let entries = collect_output_checksums(&rule, dir.path(), &HashMap::new(), None, 64);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "out.txt");
        assert!(entries[0].1.starts_with("sha256:"));
    }

    #[test]
    fn uses_the_rules_declared_algorithm() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), "hello").unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"out.txt\"]\nchecksum = \"md5\"\nshell = \"true\"\n",
            "a",
        );
        let entries = collect_output_checksums(&rule, dir.path(), &HashMap::new(), None, 64);
        assert_eq!(entries.len(), 1);
        assert!(entries[0].1.starts_with("md5:"));
    }

    #[test]
    fn skips_missing_outputs_without_error() {
        let dir = tempfile::tempdir().unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"absent.txt\"]\nshell = \"true\"\n",
            "a",
        );
        assert!(collect_output_checksums(&rule, dir.path(), &HashMap::new(), None, 64).is_empty());
    }

    #[test]
    fn skips_paths_that_still_carry_a_template() {
        // `{sample}` survives expansion when the scope has no binding for
        // it — exactly the runtime-discovered case; a template must never
        // become a recorded key.
        let dir = tempfile::tempdir().unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"aln/{sample}.bam\"]\nshell = \"true\"\n",
            "a",
        );
        assert!(collect_output_checksums(&rule, dir.path(), &HashMap::new(), None, 64).is_empty());

        // With the binding in scope the same output resolves and hashes.
        std::fs::create_dir_all(dir.path().join("aln")).unwrap();
        std::fs::write(dir.path().join("aln/S1.bam"), "bam").unwrap();
        let mut scope = HashMap::new();
        scope.insert("sample".to_string(), "S1".to_string());
        let entries = collect_output_checksums(&rule, dir.path(), &scope, None, 64);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "aln/S1.bam");
    }

    #[test]
    fn expands_config_values_in_output_paths() {
        // `{config.outdir}`-style references expand before hashing, so the
        // recorded key names the file that exists (issue #276's lesson).
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("results")).unwrap();
        std::fs::write(dir.path().join("results/out.txt"), "hello").unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[config]\noutdir = \"results\"\n\
             [[rules]]\nname = \"a\"\noutput = [\"{config.outdir}/out.txt\"]\n\
             shell = \"true\"\n",
            "a",
        );
        // `wildcard_values` keys carry the `config.` prefix (the run loop
        // builds the map that way: `config.<key>` → value).
        let mut scope = HashMap::new();
        scope.insert("config.outdir".to_string(), "results".to_string());
        let entries = collect_output_checksums(&rule, dir.path(), &scope, None, 64);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "results/out.txt");
    }

    // ── Output manifest (issue #1426) ────────────────────────────────────

    #[test]
    fn manifest_hashes_regular_outputs_and_records_size() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), "hello").unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"out.txt\"]\nshell = \"true\"\n",
            "a",
        );
        let entries = collect_output_manifest(&rule, dir.path(), &HashMap::new(), 64, None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "out.txt");
        assert_eq!(entries[0].size, 5);
        assert!(
            entries[0]
                .sha256
                .as_deref()
                .is_some_and(|h| h.starts_with("sha256:")),
            "a small regular file must record a sha256: {entries:?}"
        );
    }

    #[test]
    fn manifest_records_size_only_above_the_cap() {
        // Above the cap the entry is deliberately UNVERIFIED (size only) —
        // strict resume then re-runs unless --trust-mtime.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("big.bin"), [0u8; 16]).unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"big.bin\"]\nshell = \"true\"\n",
            "a",
        );
        let entries = collect_output_manifest(&rule, dir.path(), &HashMap::new(), 8, None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].size, 16);
        assert_eq!(
            entries[0].sha256, None,
            "over-cap output must record size only"
        );

        // A cap at/above the size records the hash (boundary: <=).
        let entries = collect_output_manifest(&rule, dir.path(), &HashMap::new(), 16, None);
        assert!(entries[0].sha256.is_some());
    }

    #[test]
    fn manifest_skips_unresolved_templates_and_missing_outputs() {
        let dir = tempfile::tempdir().unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"aln/{sample}.bam\", \"absent.txt\"]\nshell = \"true\"\n",
            "a",
        );
        let entries = collect_output_manifest(&rule, dir.path(), &HashMap::new(), 64, None);
        assert!(
            entries.iter().all(|e| !e.path.contains('{')),
            "an unresolved template must never become a recorded key: {entries:?}"
        );

        // With the binding in scope the same output resolves and hashes.
        std::fs::create_dir_all(dir.path().join("aln")).unwrap();
        std::fs::write(dir.path().join("aln/S1.bam"), "bam").unwrap();
        let mut scope = HashMap::new();
        scope.insert("sample".to_string(), "S1".to_string());
        let entries = collect_output_manifest(&rule, dir.path(), &scope, 64, None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "aln/S1.bam");
    }

    #[test]
    fn manifest_uses_the_shared_expansion_before_recording() {
        // Same expansion contract as collect_output_checksums: config values
        // (and fan-out bindings merged by the caller) expand before the key
        // is derived.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("results")).unwrap();
        std::fs::write(dir.path().join("results/out.txt"), "hello").unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[config]\noutdir = \"results\"\n\
             [[rules]]\nname = \"a\"\noutput = [\"{config.outdir}/out.txt\"]\n\
             shell = \"true\"\n",
            "a",
        );
        let mut scope = HashMap::new();
        scope.insert("config.outdir".to_string(), "results".to_string());
        let entries = collect_output_manifest(&rule, dir.path(), &scope, 64, None);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, "results/out.txt");
    }

    // ── Content-hash memo (issue #1520 OPT-04) ───────────────────────────

    #[test]
    fn manifest_populates_the_memo_and_provenance_reuses_it() {
        // The producer→provenance leg of the ≤1-read path: the output
        // manifest hashes the output once and records it in the memo; the
        // provenance collector resolves the same stat identity from the
        // memo. Proven by tampering content BEHIND a preserved stat
        // identity — a re-read would return the new digest, the memo
        // returns the recorded one.
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.txt");
        std::fs::write(&out, b"original").unwrap();
        let mtime = std::fs::metadata(&out).unwrap().modified().unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"out.txt\"]\nshell = \"true\"\n",
            "a",
        );
        let memo = ContentHashMemo::new();
        let manifest = collect_output_manifest(&rule, dir.path(), &HashMap::new(), 64, Some(&memo));
        let recorded = manifest[0].sha256.clone().unwrap();
        assert_eq!(memo.len(), 1);

        // Stat-preserving rewrite: same size, same mtime, different content.
        std::fs::write(&out, b"tampered").unwrap();
        let past = mtime.duration_since(std::time::UNIX_EPOCH).unwrap();
        filetime::set_file_mtime(
            &out,
            filetime::FileTime::from_unix_time(past.as_secs() as i64, past.subsec_nanos()),
        )
        .unwrap();

        let checksums = collect_output_checksums(
            &rule,
            dir.path(),
            &HashMap::new(),
            Some(&memo),
            MANIFEST_HASH_MAX_BYTES,
        );
        assert_eq!(
            checksums[0].1, recorded,
            "provenance must reuse the memoized digest"
        );
        assert_eq!(memo.len(), 1, "no new identity was created");
    }

    #[test]
    fn md5_provenance_is_never_served_from_the_sha256_memo() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), "hello").unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"out.txt\"]\nchecksum = \"md5\"\nshell = \"true\"\n",
            "a",
        );
        let memo = ContentHashMemo::new();
        // Populate the memo with the file's sha256 (as an output manifest
        // would).
        let sha_rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"out.txt\"]\nshell = \"true\"\n",
            "a",
        );
        let _ = collect_output_manifest(&sha_rule, dir.path(), &HashMap::new(), 64, Some(&memo));
        assert_eq!(memo.len(), 1, "sha256 population precondition");

        // The md5 rule hashes fresh: the value is a real md5 of the
        // content, NOT the memoized sha256 string — and it leaves no new
        // memo entry (the memo stays sha256-only).
        let entries = collect_output_checksums(
            &rule,
            dir.path(),
            &HashMap::new(),
            Some(&memo),
            MANIFEST_HASH_MAX_BYTES,
        );
        assert!(entries[0].1.starts_with("md5:"));
        let expected = crate::executor::checkpoint::hash_file_with_algorithm(
            &dir.path().join("out.txt"),
            crate::executor::checkpoint::OutputChecksumAlgorithm::Md5,
        )
        .unwrap();
        assert_eq!(entries[0].1, expected);
        assert_eq!(memo.len(), 1, "md5 never populates the memo");
    }

    #[test]
    fn provenance_above_the_reuse_cap_hashes_fresh_without_a_cap() {
        // Above the manifest cap there is no memoized digest: provenance
        // hashes the file fresh with NO size cap (the pre-OPT-04 contract
        // is unchanged) and records no memo entry for it.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("big.bin"), [0u8; 64]).unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"big.bin\"]\nshell = \"true\"\n",
            "a",
        );
        let memo = ContentHashMemo::new();
        let entries = collect_output_checksums(&rule, dir.path(), &HashMap::new(), Some(&memo), 8);
        let expected =
            crate::executor::checkpoint::compute_file_checksum(&dir.path().join("big.bin"))
                .unwrap();
        assert_eq!(entries[0].1, expected);
        assert!(memo.is_empty(), "an over-cap digest never enters the memo");
    }

    /// The OPT-04 ordering property: provenance collection runs on the
    /// blocking pool and takes NO checkpoint mutex, so a completion's
    /// hashing cannot pause other completions behind the checkpoint lock
    /// (the acceptance's "no longer pauses completions behind output
    /// hashing"). The collection must finish while another task still holds
    /// the checkpoint lock.
    #[tokio::test]
    async fn provenance_collection_does_not_wait_for_the_checkpoint_lock() {
        use std::sync::Arc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        // 8 MiB — enough that a fresh hash costs real milliseconds.
        std::fs::write(dir.path().join("out.bin"), vec![7u8; 8 * 1024 * 1024]).unwrap();
        let rule = rule_from(
            "[workflow]\nname = \"t\"\n[[rules]]\nname = \"a\"\n\
             output = [\"out.bin\"]\nshell = \"true\"\n",
            "a",
        );
        let checkpoint = Arc::new(tokio::sync::Mutex::new(
            crate::executor::CheckpointState::new(),
        ));

        // Hold the checkpoint lock until the collection below finishes. If
        // collection serialized behind the mutex it could never complete
        // while this task still holds the lock, so the timeout fails without
        // comparing elapsed time against a wall-clock threshold a loaded
        // runner could trip (issue #1909).
        let (acquired_tx, acquired_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let ck = checkpoint.clone();
        let holder = tokio::spawn(async move {
            let _guard = ck.lock().await;
            let _ = acquired_tx.send(());
            let _ = release_rx.await;
        });
        acquired_rx
            .await
            .expect("holder must acquire the checkpoint lock");

        let memo = Arc::new(ContentHashMemo::new());
        let entries = tokio::time::timeout(
            Duration::from_secs(30),
            collect_output_checksums_async(
                rule,
                dir.path().to_path_buf(),
                HashMap::new(),
                Some(memo),
                MANIFEST_HASH_MAX_BYTES,
            ),
        )
        .await
        .expect("collection must not serialize behind the checkpoint lock");

        let _ = release_tx.send(());
        holder.await.unwrap();

        assert_eq!(entries.len(), 1);
        assert!(
            entries[0].1.starts_with("sha256:"),
            "collection must produce real digests"
        );
    }
}
