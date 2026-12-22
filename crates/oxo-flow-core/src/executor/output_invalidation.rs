//! Output invalidation for failed rules (issue #118).
//!
//! A rule that fails mid-write leaves its declared outputs on disk. Without
//! cleanup, the freshness gate (`should_skip_rule` — outputs exist and are
//! newer than inputs) treats the failed rule as up-to-date on the next run
//! and skips it, so downstream rules consume partial or garbage files (live:
//! a failed postprocess left a 0-byte BAM; the re-run skipped the rule and
//! the downstream sort died reading the header).
//!
//! Fix: before executing, snapshot each declared output's existence and
//! mtime; on failure, invalidate the declared outputs:
//!
//! - created during the attempt → deleted;
//! - pre-existing (modified or untouched) → moved aside as
//!   `<name>.oxo-failed` (recoverable, never silently destroyed). Keeping
//!   untouched pre-existing files used to block the re-execution the
//!   recorded failure schedules: a stale output from an earlier run era
//!   made the retry die inside the script (`ln: File exists`,
//!   `mv: cannot move ... File exists`) even though it would succeed on a
//!   clean tree (issue #756). The checkpoint records the rule as failed,
//!   so nothing of its outputs is trusted anyway — and `protected_output`
//!   remains the escape hatch for files that must survive any failure.

use crate::rule::Rule;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Pre-execution snapshot of one declared output path.
#[derive(Debug, Clone)]
pub struct OutputSnapshot {
    path: PathBuf,
    existed: bool,
    mtime: Option<std::time::SystemTime>,
    size: Option<u64>,
    /// Declared via `protected_output` — a failed attempt must never delete
    /// or move this file aside (issue #457); protection wins over cleanup.
    protected: bool,
}

/// Compile a rule's `protected_output` declarations (config-expanded the
/// same way as outputs) for matching multiple candidate paths without
/// recompiling each pattern per candidate (issue #1670). The shared matcher
/// (H-4): one protection semantics for every destroy path, and an
/// unparseable pattern fails closed (protects) instead of silently reading
/// as "unprotected".
#[must_use]
pub fn compiled_protected_patterns(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
) -> Vec<crate::protected::CompiledProtectedPattern> {
    rule.protected_output
        .iter()
        .map(|pattern| {
            let expanded = super::checkpoint::expand_config_in_path(pattern, wildcard_values);
            crate::protected::CompiledProtectedPattern::new(&expanded)
        })
        .collect()
}

/// Match an expanded output path against a rule's `protected_output`
/// declarations (issue #457 exact-equality, #473 shell-glob patterns),
/// with config placeholders expanded the same way as outputs. Shared by
/// output invalidation and the #843 disk-reclaim gate — both are destroy
/// paths and must apply identical protection semantics.
pub fn is_protected_path(
    rule: &Rule,
    wildcard_values: &HashMap<String, String>,
    expanded: &str,
) -> bool {
    // Protected declarations are expanded the same way as outputs so
    // `protected_output = ["results/{sample}.bam"]` matches the concrete
    // snapshot path of a per-sample instance. Shell-glob patterns
    // (`results/*.bam`, issue #473) match through `glob::Pattern` — a pure
    // string match: the snapshot may run before any output exists, so the
    // filesystem-walking `glob::glob` is not usable here.
    compiled_protected_patterns(rule, wildcard_values)
        .iter()
        .any(|pattern| pattern.matches(expanded))
}

/// Snapshot a rule's declared outputs (config placeholders expanded using
/// `wildcard_values`, mirroring `should_skip_rule`'s expansion rules).
/// Paths that still contain wildcard patterns after expansion are skipped —
/// the same conservative behavior as the freshness gate.
pub fn snapshot_outputs(
    rule: &Rule,
    workdir: &Path,
    wildcard_values: &HashMap<String, String>,
) -> Vec<OutputSnapshot> {
    // Compile the rule's protection patterns once and reuse them across every
    // declared output (issue #1670).
    let protected_matchers = compiled_protected_patterns(rule, wildcard_values);
    rule.output
        .iter()
        .filter_map(|output| {
            let expanded = super::checkpoint::expand_config_in_path(output, wildcard_values);
            if expanded.contains('{') {
                return None;
            }
            let path = workdir.join(&expanded);
            let meta = std::fs::metadata(&path).ok();
            let existed = meta.is_some();
            let mtime = meta.as_ref().and_then(|m| m.modified().ok());
            let size = meta.map(|m| m.len());
            Some(OutputSnapshot {
                path,
                existed,
                mtime,
                size,
                protected: protected_matchers
                    .iter()
                    .any(|pattern| pattern.matches(&expanded)),
            })
        })
        .collect()
}

/// Invalidate the outputs of a failed rule attempt.
///
/// Deletes files created during the attempt; moves every pre-existing
/// declared output aside to `<name>.oxo-failed` — modified or untouched —
/// so the failure is recoverable and the re-execution the recorded failure
/// schedules starts from a clean slate instead of dying on stale files
/// from an earlier run era (issue #756). A pre-existing file is considered
/// modified when its mtime or its size differs from the snapshot — the
/// size check catches rewrites that restore the old timestamp; the
/// distinction only refines the log message, both cases move aside.
/// Outputs declared `protected_output` are skipped entirely (issue #457).
/// Every step is best-effort with a warning — cleanup must never mask the
/// rule's own failure.
///
/// Returns the declared-output paths this call actually rolled back
/// (deleted or moved aside) so the rule failure message can name them
/// (issue #1078 F3).
pub async fn invalidate_failed_outputs(snapshots: &[OutputSnapshot]) -> Vec<PathBuf> {
    let mut rolled_back = Vec::new();
    for snapshot in snapshots {
        // Protected outputs are never deleted or moved aside by failure
        // cleanup (issue #457) — the user declared them irreplaceable, and
        // destroying the original would be worse than a stale-but-intact
        // file the freshness gate may re-run over. Left exactly as-is.
        if snapshot.protected {
            tracing::info!(
                file = %snapshot.path.display(),
                "protected_output: skipped failure invalidation — file left in place"
            );
            continue;
        }
        let current_meta = match tokio::fs::metadata(&snapshot.path).await {
            Ok(meta) => meta,
            Err(_) => continue, // gone already — nothing to invalidate
        };
        if !snapshot.existed {
            // Created during the failed attempt — remove outright.
            // Directories need `remove_dir_all`: `remove_file` EISDIRs on
            // them (warned and swallowed), leaving a stale dir that the
            // freshness gate then treats as a fresh output — the re-run is
            // skipped and downstream rules consume the partial contents
            // (#118's residual form).
            let removal = if current_meta.is_dir() {
                tokio::fs::remove_dir_all(&snapshot.path).await
            } else {
                tokio::fs::remove_file(&snapshot.path).await
            };
            if let Err(e) = removal {
                tracing::warn!(
                    file = %snapshot.path.display(),
                    is_dir = current_meta.is_dir(),
                    error = %e,
                    "failed to remove output created by a failed rule"
                );
            } else {
                tracing::debug!(
                    file = %snapshot.path.display(),
                    "removed output created by a failed rule"
                );
                rolled_back.push(snapshot.path.clone());
            }
            continue;
        }
        // Pre-existing: move aside, modified or untouched (issue #756).
        // The recorded failure means the engine re-executes this rule, and
        // a stale output from an earlier era blocks that re-run inside the
        // script (`ln: File exists`, `mv: cannot move ... File exists`).
        // The checkpoint does not trust anything of a failed rule's
        // outputs, so move-aside — recoverable, never a delete — is the
        // uniform treatment. The mtime comparison alone misses rewrites
        // that restore the old timestamp (tools doing that are rare but
        // real, and coarse filesystems can share mtimes) — a size change
        // catches those (issue #136); the result only refines the message.
        let mtime_changed = match (&snapshot.mtime, current_meta.modified().ok()) {
            (Some(before), Some(after)) => after != *before,
            _ => false,
        };
        let size_changed = snapshot.size != Some(current_meta.len());
        let modified = mtime_changed || size_changed;
        let aside = aside_path(&snapshot.path);
        if tokio::fs::metadata(&aside).await.is_ok() {
            // `rename` would silently overwrite a previous failure's
            // evidence — skip it so recovery keeps every snapshot of
            // what failed, and leave the current file in place (issue
            // #136).
            tracing::warn!(
                file = %snapshot.path.display(),
                aside = %aside.display(),
                "not moving failed output aside: the aside name is already \
                 held by a previous failure — keeping the current file in place"
            );
        } else if let Err(e) = tokio::fs::rename(&snapshot.path, &aside).await {
            tracing::warn!(
                file = %snapshot.path.display(),
                error = %e,
                "failed to move aside pre-existing output of a failed rule"
            );
        } else {
            tracing::warn!(
                file = %snapshot.path.display(),
                aside = %aside.display(),
                modified,
                "moved aside pre-existing output of a failed rule (stale from an \
                 earlier era — the recorded failure schedules a re-execution)"
            );
            rolled_back.push(snapshot.path.clone());
        }
    }
    rolled_back
}

/// `<path>.oxo-failed` sibling for a moved-aside output. A previous failure
/// already holding that name is never overwritten — the caller skips the
/// rename with a warning so recovery evidence is never destroyed.
fn aside_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(".oxo-failed");
    path.with_file_name(name)
}

/// Retention policy for `.oxo-failed` aside files (issue #194 C2): a run
/// start removes aside files older than this many days so failure evidence
/// ages out instead of accumulating indefinitely.
pub const OXOX_FAILED_RETENTION_DAYS: u64 = 7;

/// Remove `.oxo-failed` aside files older than `max_age_days` anywhere
/// under `workdir` (production passes [`OXOX_FAILED_RETENTION_DAYS`]).
/// Called once at run start; best-effort with a count — cleanup must never
/// block a run.
pub fn cleanup_stale_failed_asides(workdir: &Path, max_age_days: u64) -> usize {
    use std::collections::{HashSet, VecDeque};
    let max_age = std::time::Duration::from_secs(max_age_days * 24 * 3600);
    let now = std::time::SystemTime::now();
    let mut removed = 0usize;
    // Cycle guard: a symlinked dir used to be followed (`path.is_dir()`
    // resolves links), so `loop -> .` walked forever and a link out of the
    // workdir let retention delete `.oxo-failed` files in unrelated trees.
    // `checkpoint::walk_dir` never traverses symlinks; this walk must not
    // either. The visited set additionally bounds bind-mounted/hardlinked
    // aliases of the same directory.
    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut queue: VecDeque<PathBuf> = VecDeque::from([workdir.to_path_buf()]);
    while let Some(dir) = queue.pop_front() {
        let Ok(real) = std::fs::canonicalize(&dir) else {
            continue;
        };
        if !visited.insert(real) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            // `DirEntry::file_type` is the entry's own type (no symlink
            // following) — the whole point of the guard.
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                // Never descend into the engine's own state dir — asides
                // live next to workflow outputs, not inside .oxo-flow.
                if path.file_name().and_then(|n| n.to_str()) == Some(".oxo-flow") {
                    continue;
                }
                queue.push_back(path);
            } else if file_type.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".oxo-failed"))
                && std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|modified| now.duration_since(modified).ok())
                    .is_some_and(|age| age > max_age)
                && std::fs::remove_file(&path).is_ok()
            {
                tracing::debug!(file = %path.display(), "removed stale .oxo-failed aside (retention)");
                removed += 1;
            }
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rule::Rule;
    use std::collections::HashMap;

    fn rule_with_outputs(outputs: &[&str]) -> Rule {
        Rule {
            name: "r".to_string(),
            output: outputs.iter().map(|o| o.to_string()).collect(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn created_output_is_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let rule = rule_with_outputs(&["out.txt"]);
        let values = HashMap::new();
        // Snapshot before anything exists.
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        assert_eq!(snapshots.len(), 1);
        assert!(!snapshots[0].existed);
        // The failed attempt "writes" the output, then we invalidate.
        std::fs::write(dir.path().join("out.txt"), b"partial").unwrap();
        let rolled_back = invalidate_failed_outputs(&snapshots).await;
        assert!(!dir.path().join("out.txt").exists());
        assert_eq!(
            rolled_back,
            vec![dir.path().join("out.txt")],
            "the returned list feeds the failure message (issue #1078 F3)"
        );
    }

    #[tokio::test]
    async fn partially_created_outputs_report_only_the_rolled_back_files() {
        // Issue #1078 F3 live shape: a rule created one of two declared
        // outputs, failed on the other, and the present file vanished
        // without a word. The returned list names the file that was
        // actually rolled back.
        let dir = tempfile::tempdir().unwrap();
        let rule = rule_with_outputs(&["created.txt", "missing.txt"]);
        let snapshots = snapshot_outputs(&rule, dir.path(), &HashMap::new());
        std::fs::write(dir.path().join("created.txt"), b"ok").unwrap();
        let rolled_back = invalidate_failed_outputs(&snapshots).await;
        assert_eq!(rolled_back, vec![dir.path().join("created.txt")]);
        assert!(!dir.path().join("created.txt").exists());
    }

    /// A rule that also declares `protected_output` (issue #457).
    fn rule_with_protected(outputs: &[&str], protected: &[&str]) -> Rule {
        Rule {
            name: "r".to_string(),
            output: outputs.iter().map(|o| o.to_string()).collect(),
            protected_output: protected.iter().map(|o| o.to_string()).collect(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn protected_created_output_is_never_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let rule = rule_with_protected(&["out.txt"], &["out.txt"]);
        let values = HashMap::new();
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        assert!(snapshots[0].protected, "declared path must be flagged");
        // The failed attempt "writes" the protected output — invalidation
        // must leave it in place instead of deleting it.
        std::fs::write(dir.path().join("out.txt"), b"partial").unwrap();
        invalidate_failed_outputs(&snapshots).await;
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            "partial",
            "protected_output must survive failure cleanup even when the attempt created it"
        );
    }

    #[tokio::test]
    async fn protected_path_spelling_variants_survive_failure_cleanup() {
        for protected in [
            "./ref/*.secret",
            "ref//*.secret",
            "ref/./*.secret",
            ".//ref/./*.secret",
        ] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("ref")).unwrap();
            let rule = rule_with_protected(&["ref/a.secret"], &[protected]);
            let values = HashMap::new();
            let snapshots = snapshot_outputs(&rule, dir.path(), &values);
            assert!(
                snapshots[0].protected,
                "spelling {protected} must flag the output as protected"
            );
            std::fs::write(dir.path().join("ref/a.secret"), b"partial").unwrap();
            invalidate_failed_outputs(&snapshots).await;
            assert!(
                dir.path().join("ref/a.secret").exists(),
                "spelling {protected} must survive failure cleanup"
            );
        }
        // Candidate spelling normalization too: a literal output written as
        // `./ref/a.secret` is protected by `ref/*.secret`.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ref")).unwrap();
        let rule = rule_with_protected(&["./ref/a.secret"], &["ref/*.secret"]);
        let values = HashMap::new();
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        assert!(snapshots[0].protected);
        std::fs::write(dir.path().join("ref/a.secret"), b"partial").unwrap();
        invalidate_failed_outputs(&snapshots).await;
        assert!(dir.path().join("ref/a.secret").exists());
    }

    #[tokio::test]
    async fn protected_modified_output_is_never_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), b"user-data").unwrap();
        let rule = rule_with_protected(&["out.txt"], &["out.txt"]);
        let values = HashMap::new();
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        // The attempt overwrites the pre-existing protected file.
        std::fs::write(dir.path().join("out.txt"), b"corrupt").unwrap();
        invalidate_failed_outputs(&snapshots).await;
        assert!(
            !dir.path().join("out.txt.oxo-failed").exists(),
            "protected_output must never be moved aside"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt")).unwrap(),
            "corrupt",
            "the file itself is left exactly as the attempt wrote it"
        );
    }

    #[tokio::test]
    async fn protected_shell_glob_pattern_is_honored() {
        // Issue #473: `results/*.bam` used to fall through the exact-string
        // compare and the file was destroyed despite the declaration. The
        // glob form must flag (and spare) the concrete output, and `*` must
        // not cross a `/`.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("results")).unwrap();
        std::fs::write(dir.path().join("results/S1.bam"), b"user-data").unwrap();
        let rule = rule_with_protected(&["results/S1.bam"], &["results/*.bam"]);
        let values = HashMap::new();
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        assert!(
            snapshots[0].protected,
            "shell-glob protected patterns must flag the concrete output"
        );
        std::fs::write(dir.path().join("results/S1.bam"), b"corrupt").unwrap();
        invalidate_failed_outputs(&snapshots).await;
        assert!(!dir.path().join("results/S1.bam.oxo-failed").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("results/S1.bam")).unwrap(),
            "corrupt",
            "the file itself is left exactly as the attempt wrote it"
        );

        // Negatives: different extension, and a deeper path glob `*` must
        // not reach (`*` does not cross `/`).
        let other = rule_with_protected(&["results/S1.txt"], &["results/*.bam"]);
        assert!(!snapshot_outputs(&other, dir.path(), &values)[0].protected);
        std::fs::create_dir_all(dir.path().join("results/deep")).unwrap();
        let deep = rule_with_protected(&["results/deep/S1.bam"], &["results/*.bam"]);
        assert!(!snapshot_outputs(&deep, dir.path(), &values)[0].protected);
    }

    #[tokio::test]
    async fn protected_output_with_wildcard_expansion_matches() {
        let dir = tempfile::tempdir().unwrap();
        // Per-sample instance: `{sample}` in both output and protected_output
        // must expand to the same concrete path to match.
        let rule = rule_with_protected(&["results/S1.bam"], &["results/{sample}.bam"]);
        let mut values = HashMap::new();
        values.insert("sample".to_string(), "S1".to_string());
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        assert_eq!(snapshots.len(), 1);
        assert!(
            snapshots[0].protected,
            "expanded protected pattern must match the concrete output"
        );
    }

    #[tokio::test]
    async fn created_directory_output_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let rule = rule_with_outputs(&["out/"]);
        let values = HashMap::new();
        // Snapshot before anything exists.
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        assert_eq!(snapshots.len(), 1);
        assert!(!snapshots[0].existed);
        // The failed attempt "writes" a directory output with content.
        std::fs::create_dir_all(dir.path().join("out")).unwrap();
        std::fs::write(dir.path().join("out/partial.txt"), b"partial").unwrap();
        invalidate_failed_outputs(&snapshots).await;
        assert!(
            !dir.path().join("out").exists(),
            "a directory created by a failed attempt must be removed — remove_file \
             EISDIRs on directories, so the stale dir would look fresh to the \
             freshness gate and the re-run would be skipped"
        );
    }

    #[tokio::test]
    async fn untouched_preexisting_output_is_moved_aside() {
        // #756: a stale output from an earlier run era blocks the
        // re-execution the recorded failure schedules (`ln: File exists`,
        // `mv: cannot move ... File exists`) — untouched pre-existing
        // outputs now move aside (recoverably) instead of surviving to
        // block the retry.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), b"user-data").unwrap();
        let rule = rule_with_outputs(&["out.txt"]);
        let values = HashMap::new();
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        assert!(snapshots[0].existed);
        // No modification during the attempt — the file still moves aside,
        // byte-identical, recoverable under the .oxo-failed name.
        invalidate_failed_outputs(&snapshots).await;
        assert!(
            !dir.path().join("out.txt").exists(),
            "the stale output must leave the declared path"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt.oxo-failed")).unwrap(),
            "user-data",
            "the moved-aside file stays recoverable"
        );
    }

    #[tokio::test]
    async fn stale_directory_output_is_moved_aside_for_rerun() {
        // #756 live case: `mv: cannot move 'size_factors' ... File exists`
        // — a whole stale DIRECTORY from an earlier era at the declared
        // output path must not survive to block the retry.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("size_factors")).unwrap();
        std::fs::write(dir.path().join("size_factors/old.tsv"), b"stale").unwrap();
        let rule = rule_with_outputs(&["size_factors"]);
        let values = HashMap::new();
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        invalidate_failed_outputs(&snapshots).await;
        assert!(!dir.path().join("size_factors").exists());
        assert!(dir.path().join("size_factors.oxo-failed").exists());
    }

    #[tokio::test]
    async fn existing_failed_aside_is_never_clobbered() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.txt");
        std::fs::write(&path, b"user-data").unwrap();
        // A previous failure's evidence already holds the aside name.
        let aside = dir.path().join("out.txt.oxo-failed");
        std::fs::write(&aside, b"previous-failure-evidence").unwrap();
        let rule = rule_with_outputs(&["out.txt"]);
        let values = HashMap::new();
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        // The attempt overwrites the pre-existing output.
        std::fs::write(&path, b"corrupt").unwrap();
        invalidate_failed_outputs(&snapshots).await;
        assert_eq!(
            std::fs::read_to_string(&aside).unwrap(),
            "previous-failure-evidence",
            "a second failure must never destroy the first failure's evidence"
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "corrupt",
            "the current failure's output stays put when the aside name is taken"
        );
    }

    #[tokio::test]
    async fn same_mtime_but_resized_output_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.txt");
        std::fs::write(&path, b"user-data").unwrap();
        // Pin the mtime so the failed attempt's rewrite can restore it —
        // the old mtime-only check then sees no change at all.
        let mtime =
            filetime::FileTime::from_last_modification_time(&std::fs::metadata(&path).unwrap());
        let rule = rule_with_outputs(&["out.txt"]);
        let values = HashMap::new();
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        // The attempt overwrites the file with different content, then a
        // coarse-grained filesystem (or a tool preserving timestamps)
        // restores the original mtime.
        std::fs::write(&path, b"partial-corrupt-output").unwrap();
        filetime::set_file_mtime(&path, mtime).unwrap();
        invalidate_failed_outputs(&snapshots).await;
        assert!(
            !path.exists(),
            "a resized rewrite must invalidate even when the mtime matches"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt.oxo-failed")).unwrap(),
            "partial-corrupt-output",
            "the failed content must be preserved for recovery"
        );
    }

    #[tokio::test]
    async fn modified_preexisting_output_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("out.txt"), b"user-data").unwrap();
        let rule = rule_with_outputs(&["out.txt"]);
        let values = HashMap::new();
        let snapshots = snapshot_outputs(&rule, dir.path(), &values);
        // The attempt overwrites the pre-existing file.
        std::fs::write(dir.path().join("out.txt"), b"corrupt").unwrap();
        invalidate_failed_outputs(&snapshots).await;
        assert!(!dir.path().join("out.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("out.txt.oxo-failed")).unwrap(),
            "corrupt",
            "the failed content must be preserved for recovery"
        );
    }

    #[tokio::test]
    async fn wildcard_outputs_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let rule = rule_with_outputs(&["results/{sample}.txt"]);
        let values = HashMap::new();
        assert!(snapshot_outputs(&rule, dir.path(), &values).is_empty());
    }

    #[test]
    fn cleanup_stale_failed_asides_removes_aged_evidence_and_spares_fresh() {
        // issue #194 C2: retention with max_age_days = 0 removes every
        // `.oxo-failed` aside (all files are older than an instant-old
        // threshold), spares non-aside files, and does not descend into
        // `.oxo-flow`.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("results")).unwrap();
        std::fs::create_dir_all(dir.path().join(".oxo-flow")).unwrap();
        std::fs::write(dir.path().join("results/a.txt.oxo-failed"), "x").unwrap();
        std::fs::write(dir.path().join("results/b.txt"), "keep").unwrap();
        std::fs::write(dir.path().join(".oxo-flow/secret.oxo-failed"), "keep").unwrap();
        let removed = cleanup_stale_failed_asides(dir.path(), 0);
        assert_eq!(removed, 1, "only the results aside is aged out");
        assert!(!dir.path().join("results/a.txt.oxo-failed").exists());
        assert!(dir.path().join("results/b.txt").exists());
        assert!(dir.path().join(".oxo-flow/secret.oxo-failed").exists());
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_stale_failed_asides_never_follows_symlinked_dirs() {
        // A symlinked directory must not be traversed: `loop -> .` makes the
        // walk unbounded (it hung before the guard), and a link out of the
        // workdir let retention delete `.oxo-failed` evidence in unrelated
        // trees.
        let workdir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("keep.oxo-failed"), "x").unwrap();
        std::os::unix::fs::symlink(outside.path(), workdir.path().join("link-out")).unwrap();
        std::os::unix::fs::symlink(workdir.path(), workdir.path().join("loop")).unwrap();
        std::fs::write(workdir.path().join("local.oxo-failed"), "x").unwrap();

        let removed = cleanup_stale_failed_asides(workdir.path(), 0);

        assert_eq!(removed, 1, "only the real local aside is aged out");
        assert!(!workdir.path().join("local.oxo-failed").exists());
        assert!(
            outside.path().join("keep.oxo-failed").exists(),
            "a symlink out of the workdir must not expose external files"
        );
    }
}
