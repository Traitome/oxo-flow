use anyhow::{Context, Result};
use colored::Colorize;
use oxo_flow_core::config::WorkflowConfig;
use std::path::{Path, PathBuf};

use crate::commands::print_banner;

/// Resolve a declared output path against the workdir.
///
/// Relative declarations are workdir-relative (the convention `run`,
/// `validate`, and `quality` all use); absolute ones are left untouched so the
/// caller's safety check can reject them.
fn resolve_output_path(workdir: &Path, output: &str) -> PathBuf {
    let path = Path::new(output);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        workdir.join(path)
    }
}

/// One (config-expanded) `protected_output` pattern precompiled for
/// `clean`'s repeated pattern × candidate checks.
///
/// The shared core matcher (H-4) is the primary decision: exact literal,
/// `{wildcard}` and shell-glob forms all match exactly like failure
/// invalidation and the reclaim gate — one protection semantics for every
/// destroy path. On top of that, this `clean`-specific pass resolves through
/// the filesystem (`glob::glob` walk + canonicalize), which can only ever
/// ADD protection (symlinked layouts where the strings differ): a candidate
/// is kept when either path says "protected".
///
/// Both halves are resolved once per pattern rather than once per
/// `(pattern, candidate)` pair (issue #1670).
struct CleanProtectedPattern {
    compiled: oxo_flow_core::protected::CompiledProtectedPattern,
    fs_match: CleanFsMatch,
}

enum CleanFsMatch {
    /// A shell-glob pattern resolved through `glob::glob`.
    Glob(Vec<PathBuf>),
    /// A literal pattern resolved relative to the workdir and canonicalized.
    Literal(PathBuf),
}

impl CleanProtectedPattern {
    fn new(pattern: &str, workdir: &Path) -> Self {
        let compiled = oxo_flow_core::protected::CompiledProtectedPattern::new(pattern);
        let has_glob = pattern.contains('{') && pattern.contains('}')
            || pattern.contains('*')
            || pattern.contains('?')
            || pattern.contains('[');
        let fs_match = if has_glob {
            let glob_pattern = oxo_flow_core::protected::wildcard_to_glob(pattern);
            let full_glob = if Path::new(&glob_pattern).is_absolute() {
                glob_pattern.clone()
            } else {
                workdir.join(&glob_pattern).to_string_lossy().to_string()
            };
            let matches = glob::glob(&full_glob)
                .map(|paths| {
                    paths
                        .flatten()
                        .map(|m| m.canonicalize().unwrap_or(m))
                        .collect()
                })
                .unwrap_or_default();
            CleanFsMatch::Glob(matches)
        } else {
            let resolved = resolve_output_path(workdir, pattern);
            CleanFsMatch::Literal(resolved.canonicalize().unwrap_or(resolved))
        };
        Self { compiled, fs_match }
    }

    fn matches(&self, workdir: &Path, path: &Path) -> bool {
        let relative = path
            .strip_prefix(workdir)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned();
        let absolute = path.to_string_lossy().into_owned();
        if self.compiled.matches(&relative) || self.compiled.matches(&absolute) {
            return true;
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        match &self.fs_match {
            CleanFsMatch::Glob(matches) => matches.contains(&canonical),
            CleanFsMatch::Literal(resolved) => *resolved == canonical,
        }
    }
}

/// Whether one (config-expanded) `protected_output` pattern covers `path`.
#[cfg(test)]
fn protected_pattern_matches(pattern: &str, workdir: &Path, path: &Path) -> bool {
    CleanProtectedPattern::new(pattern, workdir).matches(workdir, path)
}

pub fn clean_command(
    workflow: PathBuf,
    dry_run: bool,
    force: bool,
    orphans: bool,
    workdir: Option<PathBuf>,
) -> Result<()> {
    print_banner();

    // If neither --force nor --dry-run is provided, default to dry-run
    // to prevent accidental data loss.
    let is_dry_run = dry_run || !force;

    // Working directory for .oxo-flow artifacts: explicit --workdir wins,
    // default is the workflow file's directory (issue #68).
    let workdir = workdir.unwrap_or_else(|| oxo_flow_core::parent_dir(&workflow).to_path_buf());

    // Refuse to delete while a run is active in this workdir (issue #70):
    // the run's checkpoint and outputs must not vanish mid-flight.
    // --force overrides with a warning.
    if !is_dry_run && oxo_flow_core::executor::WorkdirLock::is_locked(&workdir) {
        if force {
            eprintln!(
                "{} workdir is locked by a running oxo-flow process — cleaning anyway (--force)",
                "Warning:".yellow()
            );
        } else {
            anyhow::bail!(
                "another oxo-flow run is active in this workdir — wait for it to finish \
                 before cleaning, or pass --force to override"
            );
        }
    }

    // Handle orphan cleanup mode
    if orphans {
        let chunks_dir = workdir.join(oxo_flow_core::executor::checkpoint::ENGINE_CHUNKS_PREFIX);

        if !chunks_dir.exists() {
            eprintln!("{} No orphan chunks directory found", "Clean:".bold());
            return Ok(());
        }

        // Collect orphan chunk directories. A failing read_dir must not
        // fall through to "No orphan chunks found" — that masquerades an
        // unreadable directory as a clean one and would also delete
        // nothing silently.
        let orphan_dirs: Vec<PathBuf> = match std::fs::read_dir(&chunks_dir) {
            Ok(entries) => entries
                .filter_map(|entry| {
                    let path = entry.ok()?.path();
                    path.is_dir().then_some(path)
                })
                .collect(),
            Err(e) => anyhow::bail!(
                "failed to read chunk directory {}: {e}",
                chunks_dir.display()
            ),
        };

        if orphan_dirs.is_empty() {
            eprintln!("{} No orphan chunks found", "Clean:".bold());
            return Ok(());
        }

        if is_dry_run {
            eprintln!("{}", "Would clean orphan chunks (dry-run):".bold().yellow());
            for dir in &orphan_dirs {
                eprintln!("  {} (directory)", dir.display());
            }
            eprintln!(
                "\n{} {} orphan chunk directories",
                "Total:".bold(),
                orphan_dirs.len()
            );
            if !dry_run && !force {
                eprintln!(
                    "\n{}",
                    "Run with --force to actually delete these directories."
                        .bold()
                        .cyan()
                );
            }
        } else {
            // Force is true at this point, proceed with deletion
            let mut deleted = 0usize;
            let mut failed = 0usize;

            for dir in &orphan_dirs {
                match std::fs::remove_dir_all(dir) {
                    Ok(()) => {
                        deleted += 1;
                        eprintln!("  {} {}", "✓".green(), dir.display());
                    }
                    Err(e) => {
                        failed += 1;
                        eprintln!("  {} {} — {}", "✗".red(), dir.display(), e);
                    }
                }
            }

            // Also clean the parent chunks_dir if it's now empty
            if deleted == orphan_dirs.len()
                && chunks_dir.exists()
                && let Ok(entries) = std::fs::read_dir(&chunks_dir)
                && entries.count() == 0
            {
                std::fs::remove_dir(&chunks_dir).ok();
                eprintln!("  {} {}", "✓".green(), chunks_dir.display());
            }

            eprintln!(
                "\n{} {} orphan directories deleted, {} failed",
                "Done:".bold(),
                deleted,
                failed
            );
            if failed > 0 {
                // #540 semantics (scripts read the exit code) apply to the
                // orphan branch too (audit #667) — exit non-zero so a
                // reclaim script knows `.oxo-flow/chunks` is not clean.
                anyhow::bail!(
                    "clean: {} failed to delete",
                    oxo_flow_core::plural(failed, "orphan directory", "orphan directories")
                );
            }
        }
        return Ok(());
    }

    // Normal clean mode - clean workflow outputs
    let config = WorkflowConfig::from_file(&workflow)
        .with_context(|| format!("failed to parse {}", workflow.display()))?;

    // Build config variable map so {config.key} paths can be expanded
    let wildcard_values = crate::commands::run::config_placeholder_values(&config.config);

    // Collect unique output paths, expanding config variable placeholders
    let mut outputs: Vec<String> = Vec::new();
    let mut protected_patterns: Vec<String> = Vec::new();
    for rule in &config.rules {
        for output in &rule.output {
            let expanded = oxo_flow_core::executor::checkpoint::expand_config_in_path(
                output,
                &wildcard_values,
            );
            if !outputs.contains(&expanded) {
                outputs.push(expanded);
            }
        }
        // `protected_output` paths are expanded the same way so patterns
        // like "results/{sample}.bam" line up with declared outputs
        // (issue #457) — clean must refuse to delete them.
        for p in &rule.protected_output {
            let expanded =
                oxo_flow_core::executor::checkpoint::expand_config_in_path(p, &wildcard_values);
            if !protected_patterns.contains(&expanded) {
                protected_patterns.push(expanded);
            }
        }
    }

    // A resolved path is protected when it is the expanded pattern itself,
    // or when a wildcarded protected pattern globs onto it. Compile/resolve
    // each protected pattern once for the whole command (issue #1670).
    let protected_matchers: Vec<CleanProtectedPattern> = protected_patterns
        .iter()
        .map(|pattern| CleanProtectedPattern::new(pattern, &workdir))
        .collect();
    let is_protected = |path: &Path| -> bool {
        protected_matchers
            .iter()
            .any(|pattern| pattern.matches(&workdir, path))
    };

    // Resolve wildcard patterns to actual files via glob.
    //
    // Declared outputs are relative to the workdir (the same convention every
    // other workflow command uses) — resolving them against the process CWD
    // deleted unrelated files when `clean` ran from another directory
    // (audit finding C1).
    let mut resolved: Vec<(String, PathBuf)> = Vec::new();
    let mut unresolved_wildcards: Vec<String> = Vec::new();
    for output in &outputs {
        let has_wildcard = output.contains('{') && output.contains('}');
        if has_wildcard {
            // Convert oxo-flow wildcard {name} to glob * for matching
            let glob_pattern = oxo_flow_core::protected::wildcard_to_glob(output);
            let full_glob = if Path::new(&glob_pattern).is_absolute() {
                glob_pattern.clone()
            } else {
                workdir.join(&glob_pattern).to_string_lossy().to_string()
            };
            match glob::glob(&full_glob) {
                Ok(paths) => {
                    let mut found = false;
                    for path in paths.flatten() {
                        if !resolved.iter().any(|(_, r)| *r == path) {
                            resolved.push((output.clone(), path));
                            found = true;
                        }
                    }
                    if !found {
                        unresolved_wildcards.push(output.clone());
                    }
                }
                Err(_) => {
                    unresolved_wildcards.push(output.clone());
                }
            }
        } else {
            let path = resolve_output_path(&workdir, output);
            if !resolved.iter().any(|(_, r)| *r == path) {
                resolved.push((output.clone(), path));
            }
        }
    }

    if is_dry_run {
        eprintln!("{}", "Would clean (dry-run):".bold().yellow());
        for (_, path) in &resolved {
            if is_protected(path) {
                eprintln!(
                    "  {} (protected — skipped)",
                    path.display().to_string().dimmed()
                );
            } else if path.exists() {
                eprintln!("  {} (exists)", path.display().to_string().dimmed());
            } else {
                eprintln!("  {} (not found)", path.display().to_string().dimmed());
            }
        }
        for pattern in &unresolved_wildcards {
            eprintln!("  {} (no files matched)", pattern.dimmed());
        }
        eprintln!(
            "\n{} {} patterns → {} files{}",
            "Total:".bold(),
            outputs.len(),
            resolved.len(),
            if unresolved_wildcards.is_empty() {
                "".to_string()
            } else {
                format!(" (+ {} unresolved wildcards)", unresolved_wildcards.len())
            }
        );
        if !dry_run && !force {
            eprintln!(
                "\n{}",
                "Run with --force to actually delete these files."
                    .bold()
                    .cyan()
            );
        }
    } else {
        // Determine which files are deletable. The declared string is what
        // the safety check inspects (`..`, absolute, `~`); deletion uses the
        // workdir-resolved path.
        let mut deletable: Vec<PathBuf> = Vec::new();
        let skipped_wildcard = unresolved_wildcards.len();
        let mut not_found = 0usize;
        let mut rejected = 0usize;
        let mut protected = 0usize;
        let mut total_failed = 0usize; // #540: survives the deletion block

        for (declared, path) in &resolved {
            if declared.contains("..") || declared.starts_with('/') || declared.starts_with('~') {
                eprintln!(
                    "  {} {} (rejected: unsafe path)",
                    "✗".red().bold(),
                    declared
                );
                rejected += 1;
            } else if is_protected(path) {
                // `protected_output` is never deletable via `clean` (issue
                // #457) — not in dry-run listing as deletable, not with
                // --force, not with confirmation. The file may still be
                // managed manually by the user.
                eprintln!(
                    "  {} {} (protected — skipped)",
                    "⊘".yellow(),
                    path.display()
                );
                protected += 1;
            } else if path.exists() {
                deletable.push(path.clone());
            } else {
                not_found += 1;
            }
        }

        if deletable.is_empty() {
            eprintln!(
                "{} Nothing to delete ({} not found, {} wildcard skipped, {} rejected, {} protected)",
                "Clean:".bold(),
                not_found,
                skipped_wildcard,
                rejected,
                protected
            );
        } else {
            // Confirmation prompt before destructive action (interactive only)
            if std::io::IsTerminal::is_terminal(&std::io::stdin()) {
                eprintln!(
                    "\n{} {} will be deleted. Continue? [y/N]",
                    "⚠".yellow(),
                    oxo_flow_core::plural(deletable.len(), "file", "files")
                );
                let mut input = String::new();
                std::io::stdin().read_line(&mut input).ok();
                // Accept `y` AND `yes`, matching the bundle-run and AI-tool
                // approval prompts — muscle memory typing `yes` here used to
                // silently cancel with exit 0 (audit #671).
                let answer = input.trim();
                if !answer.eq_ignore_ascii_case("y") && !answer.eq_ignore_ascii_case("yes") {
                    eprintln!("  Cancelled.");
                    return Ok(());
                }
            }

            let mut deleted = 0usize;
            let mut failed = 0usize;

            for path in &deletable {
                // #540: outputs are routinely directories — remove_file
                // failed with EISDIR and the command still exited 0 while
                // the output stayed on disk.
                let result = if path.is_dir() {
                    std::fs::remove_dir_all(path)
                } else {
                    std::fs::remove_file(path)
                };
                match result {
                    Ok(()) => {
                        deleted += 1;
                        eprintln!("  {} {}", "✓".green(), path.display());
                    }
                    Err(e) => {
                        failed += 1;
                        total_failed += 1;
                        eprintln!("  {} {} — {}", "✗".red(), path.display(), e);
                    }
                }
            }

            eprintln!(
                "\n{} {} deleted, {} failed, {} not found, {} wildcard skipped, {} rejected, {} protected",
                "Done:".bold(),
                deleted,
                failed,
                not_found,
                skipped_wildcard,
                rejected,
                protected
            );

            // #540: scripts read the exit code — deletions that failed must
            // not read as success.
            if total_failed > 0 {
                return Err(anyhow::anyhow!(
                    "clean: {} failed to delete",
                    oxo_flow_core::plural(total_failed, "path", "paths")
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_pattern_honors_all_three_forms() {
        // Issue #473: the shell-glob form (`results/*.bam`) used to fall
        // through to the literal compare and NEVER match — protection
        // silently lost. All three documented forms must cover the file.
        let dir = tempfile::tempdir().unwrap();
        let results = dir.path().join("results");
        std::fs::create_dir_all(&results).unwrap();
        let bam = results.join("S1.bam");
        std::fs::write(&bam, b"data").unwrap();

        let path = bam.as_path();
        assert!(protected_pattern_matches(
            "results/S1.bam",
            dir.path(),
            path
        ));
        assert!(protected_pattern_matches(
            "results/{sample}.bam",
            dir.path(),
            path
        ));
        assert!(
            protected_pattern_matches("results/*.bam", dir.path(), path),
            "shell-glob protected patterns must match (issue #473)"
        );

        // Negatives: another sample, another extension, another directory
        // (glob `*` does not cross `/`).
        assert!(!protected_pattern_matches(
            "results/S2.bam",
            dir.path(),
            path
        ));
        assert!(!protected_pattern_matches(
            "results/*.txt",
            dir.path(),
            path
        ));
        assert!(!protected_pattern_matches("other/*.bam", dir.path(), path));
    }
}
