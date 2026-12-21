//! Shared `protected_output` semantics.
//!
//! Every destroy path — failure invalidation, the disk-reclaim gate, `clean` —
//! must apply identical protection semantics. This module is the single
//! matcher they all call; hand-copied per-file matchers drifted in the past
//! (one of them failed open: an unparseable pattern read as "unprotected"
//! and the engine deleted a file the user asked to protect).
//!
//! Config validation rejects patterns the glob parser/component validator
//! refuses (`***`, mid-component `**`, invalid `[a-b]` ranges, and classes
//! containing `/`) so a protection typo is a hard error at load time. At
//! match time an unparseable pattern fails closed — it protects — as defense
//! in depth for callers that skip config validation.

use glob::MatchOptions;

/// Match options pinned for every protected-output match.
///
/// `require_literal_separator` keeps `*` to a single path component — the
/// same semantics the filesystem-walking `glob::glob` applies, so a pattern
/// cannot protect more in one destroy path than in another.
fn match_options() -> MatchOptions {
    MatchOptions {
        case_sensitive: true,
        require_literal_separator: true,
        require_literal_leading_dot: false,
    }
}

/// Replace oxo-flow `{wildcard}` chunks with a single-component `*` so
/// `results/{sample}.bam` matches concrete per-instance paths. Raw shell
/// globs (`*`, `?`, `[...]`) pass through untouched.
#[must_use]
pub fn wildcard_to_glob(pattern: &str) -> String {
    let mut result = String::new();
    let mut in_wildcard = false;
    for character in pattern.chars() {
        match character {
            '{' => {
                in_wildcard = true;
                result.push('*');
            }
            '}' => {
                in_wildcard = false;
            }
            _ if !in_wildcard => result.push(character),
            _ => {}
        }
    }
    result
}

/// Validate one `protected_output` declaration. Returns a human-readable
/// reason when the glob parser or shared component validator refuses it —
/// config validation surfaces this as a hard error so the pattern can never
/// silently degrade to "unprotected" on a destroy path.
///
/// # Errors
/// The parser/validator rejection reason for the (wildcard-converted)
/// pattern.
pub fn validate_protected_pattern(pattern: &str) -> Result<(), String> {
    let glob = wildcard_to_glob(pattern);
    glob::Pattern::new(&glob)
        .map_err(|error| format!("invalid protected_output pattern {pattern:?}: {error}"))?;
    if !crate::dag::glob_pattern_is_valid(&glob) {
        return Err(format!(
            "invalid protected_output pattern {pattern:?}: unsupported glob syntax"
        ));
    }
    Ok(())
}

/// Whether one protected-output declaration covers a candidate path
/// (pure string match — the invalidation snapshot must match before any
/// output exists on disk). Honored forms: exact literal paths, `{wildcard}`
/// patterns, and shell-glob patterns.
///
/// Pattern and candidate are normalized with the DAG's shared path spelling
/// (`./`, repeated `/`, `/./`) and validated with the shared component
/// validator (issue #1668 ninth review), so protection agrees with DAG
/// matching. Fail-closed: an unparseable pattern protects the candidate — the
/// user's intent was to protect, and config validation rejects such patterns
/// upstream.
#[must_use]
pub fn protected_pattern_matches(pattern: &str, candidate: &str) -> bool {
    if pattern == candidate {
        return true;
    }
    let glob = wildcard_to_glob(pattern);
    if !crate::dag::glob_pattern_is_valid(&glob) {
        tracing::warn!(
            "invalid protected_output pattern {pattern:?} — treating candidates as protected"
        );
        return true;
    }
    let normalized_pattern = crate::dag::normalize_glob_pattern(&glob);
    let normalized_candidate = crate::dag::normalize_glob_pattern(candidate);
    if normalized_pattern == normalized_candidate {
        return true;
    }
    match glob::Pattern::new(&normalized_pattern) {
        Ok(pat) => pat.matches_with(&normalized_candidate, match_options()),
        Err(error) => {
            tracing::warn!(
                "invalid protected_output pattern {pattern:?} ({error}) — treating candidates as protected"
            );
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_literal_matches_only_itself() {
        assert!(protected_pattern_matches(
            "results/final.bam",
            "results/final.bam"
        ));
        assert!(!protected_pattern_matches(
            "results/final.bam",
            "results/other.bam"
        ));
    }

    #[test]
    fn wildcard_form_matches_concrete_instances_within_one_component() {
        assert!(protected_pattern_matches(
            "results/{sample}.bam",
            "results/S1.bam"
        ));
        assert!(!protected_pattern_matches(
            "results/{sample}.bam",
            "results/S1/extra.bam"
        ));
    }

    #[test]
    fn shell_glob_stays_within_one_path_component() {
        assert!(protected_pattern_matches("results/*.bam", "results/S1.bam"));
        assert!(!protected_pattern_matches(
            "results/*.bam",
            "results/S1/extra.bam"
        ));
    }

    #[test]
    fn invalid_pattern_fails_closed() {
        assert!(validate_protected_pattern("***").is_err());
        assert!(validate_protected_pattern("results/[a-b").is_err());
        assert!(validate_protected_pattern("results/*.bam").is_ok());
        assert!(validate_protected_pattern("results/{sample}.bam").is_ok());
        assert!(protected_pattern_matches("***", "anything/at/all"));
    }

    #[test]
    fn protected_pattern_normalizes_path_spellings() {
        for spelling in [
            "./ref/*.secret",
            "ref//*.secret",
            "ref/./*.secret",
            ".//ref/./*.secret",
        ] {
            assert!(
                validate_protected_pattern(spelling).is_ok(),
                "spelling {spelling}"
            );
            for candidate in ["ref/a.secret", "./ref//a.secret"] {
                assert!(
                    protected_pattern_matches(spelling, candidate),
                    "spelling {spelling} must match candidate {candidate}"
                );
            }
            assert!(
                !protected_pattern_matches(spelling, "ref/a.txt"),
                "spelling {spelling} must not match an unrelated output"
            );
        }
        assert!(protected_pattern_matches("ref/*.secret", "./ref/a.secret"));
    }

    #[test]
    fn protected_validation_rejects_component_split_classes() {
        for bad in [
            "ref/[/]",
            "ref/[a/]",
            "ref/[a/b]",
            "ref/a[/b]",
            "ref/[!a/b]",
        ] {
            assert!(
                validate_protected_pattern(bad).is_err(),
                "slash class {bad} must be rejected"
            );
        }
    }
}
