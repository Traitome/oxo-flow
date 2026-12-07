//! Wildcard pattern expansion for oxo-flow.
//!
//! Supports `{wildcard}` patterns in file paths, expanding them
//! against provided values or input file discovery.

use crate::error::{OxoFlowError, Result};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// The grammar of a wildcard NAME (the body between the braces). Shared by
/// the plain and shell-aware extractors so the two cannot drift.
const WILDCARD_NAME_PATTERN: &str = r"\w+";

/// Compiled regex that matches a single `{name}` wildcard placeholder.
///
/// Using a module-level static avoids recompiling the same regex on every
/// call to `extract_wildcards`, `expand_pattern`, `has_wildcards`, etc.
static WILDCARD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(r"\{{({WILDCARD_NAME_PATTERN})\}}")).expect("valid wildcard regex")
});

/// A brace BODY that is a wildcard name (no braces, word characters only).
static WILDCARD_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!("^{WILDCARD_NAME_PATTERN}$")).expect("valid wildcard name regex")
});

/// A single wildcard binding, e.g., `sample = "TUMOR_01"`.
pub type WildcardValues = HashMap<String, String>;

/// A set of wildcard value combinations for expanding rules.
pub type WildcardCombinations = Vec<WildcardValues>;

/// A map of wildcard names to regex constraints for validation.
///
/// When constraints are provided, wildcard values must match the corresponding
/// regex pattern. This enables stricter validation of file patterns.
///
/// # Example
///
/// ```
/// use oxo_flow_core::wildcard::{WildcardConstraints, validate_wildcard_constraints};
///
/// let mut constraints = WildcardConstraints::new();
/// constraints.insert("sample".to_string(), r"^[A-Za-z0-9_]+$".to_string());
/// constraints.insert("chr".to_string(), r"^chr([0-9]+|[XYM])$".to_string());
///
/// let mut values = std::collections::HashMap::new();
/// values.insert("sample".to_string(), "TUMOR_01".to_string());
/// values.insert("chr".to_string(), "chr1".to_string());
///
/// assert!(validate_wildcard_constraints(&values, &constraints).is_ok());
/// ```
pub type WildcardConstraints = HashMap<String, String>;

/// Validate wildcard values against pre-compiled regex constraints.
pub fn validate_wildcard_constraints_compiled(
    values: &WildcardValues,
    constraints: &HashMap<String, Regex>,
) -> Result<()> {
    let mut violations = Vec::new();

    for (name, re) in constraints {
        if let Some(value) = values.get(name).filter(|v| !re.is_match(v)) {
            violations.push(format!(
                "wildcard '{}' value '{}' does not match constraint '{}'",
                name,
                value,
                re.as_str()
            ));
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(OxoFlowError::Wildcard {
            rule: String::new(),
            message: violations.join("; "),
        })
    }
}

/// Compile a constraints map into regexes, sharing the error shape with
/// every consumer that surfaces invalid `[wildcard_constraints]` entries
/// (plan-time fan-out, validate-time diagnostics). A single error is
/// returned per call — the FIRST invalid entry in iteration order.
pub fn compile_wildcard_constraint_map(
    constraints: &WildcardConstraints,
) -> Result<HashMap<String, Regex>> {
    let mut compiled = HashMap::new();
    for (name, pattern) in constraints {
        match Regex::new(pattern) {
            Ok(re) => {
                compiled.insert(name.clone(), re);
            }
            Err(e) => {
                return Err(OxoFlowError::Wildcard {
                    rule: String::new(),
                    message: format!(
                        "invalid regex constraint '{}' for wildcard '{}': {}",
                        pattern, name, e
                    ),
                });
            }
        }
    }
    Ok(compiled)
}

/// Validate wildcard values against regex constraints.
///
/// NOTE: This function compiles regexes on every call. Use `validate_wildcard_constraints_compiled`
/// for better performance when validating multiple combinations.
pub fn validate_wildcard_constraints(
    values: &WildcardValues,
    constraints: &WildcardConstraints,
) -> Result<()> {
    let compiled = compile_wildcard_constraint_map(constraints)?;
    validate_wildcard_constraints_compiled(values, &compiled)
}

/// Convert a wildcard pattern (e.g., `{sample}_R{read}.fastq.gz`) to a regex
/// for file discovery against directory listings.
///
/// The `{name}` placeholders are replaced with named capture groups.
pub fn pattern_to_regex(pattern: &str) -> Result<Regex> {
    let mut regex_str = String::from("^");
    let mut last_end = 0;
    // A pattern may repeat the same wildcard (e.g. "consensus/{antibody}/
    // {antibody}.peaks.bed") — the regex crate forbids duplicate capture
    // names, so the first occurrence captures and later ones match
    // anonymously. Anonymous groups alone cannot enforce that both
    // positions hold the SAME value; the discovery walkers add a
    // round-trip check (expand back and compare) for that guarantee.
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    for mat in WILDCARD_RE.find_iter(pattern) {
        let literal = &pattern[last_end..mat.start()];
        regex_str.push_str(&regex::escape(literal));

        let cap = WILDCARD_RE
            .captures(&pattern[mat.start()..mat.end()])
            .ok_or_else(|| OxoFlowError::Wildcard {
                rule: String::new(),
                message: format!(
                    "internal error: wildcard regex match failed to capture on pattern part '{}'",
                    &pattern[mat.start()..mat.end()]
                ),
            })?;
        let name = &cap[1];
        if seen.insert(name.to_string()) {
            regex_str.push_str(&format!("(?P<{}>\\S+)", name));
        } else {
            regex_str.push_str("(?:\\S+)");
        }

        last_end = mat.end();
    }

    let remaining = &pattern[last_end..];
    regex_str.push_str(&regex::escape(remaining));
    regex_str.push('$');

    Regex::new(&regex_str).map_err(|e| OxoFlowError::Wildcard {
        rule: String::new(),
        message: format!("failed to compile pattern regex: {}", e),
    })
}

/// The literal text of `pattern` before its FIRST wildcard placeholder —
/// the necessary prefix of everything [`pattern_to_regex`]'s anchored
/// regex can match (the regex starts at `^` and turns only the
/// placeholders into `\S+` groups; the literal text before the first one
/// is escaped, character for character, into the regex front).
///
/// Candidate-index builders (issue #1520 OPT-10) bucket input paths by
/// this prefix so a producer only regex-tests the inputs that could
/// possibly match — narrowing candidate DISCOVERY without changing what
/// matches. A `split('{')`-style approximation is NOT sound here: an
/// unexpanded `{config.x}` placeholder is literal text to the matcher
/// (`\w` has no dot), so the first wildcard may sit behind it. Returns
/// the whole pattern when it carries no wildcard (the anchored regex
/// degenerates to an exact-match literal).
pub fn pattern_literal_prefix(pattern: &str) -> &str {
    match WILDCARD_RE.find(pattern) {
        Some(mat) => &pattern[..mat.start()],
        None => pattern,
    }
}

/// Glob semantics for discovery patterns (issue #246): identical to
/// [`pattern_to_regex`] except that a bare `*` outside `{wildcard}` spans
/// matches any run of non-separator characters (`[^/]*`), like a shell
/// glob — `raw/{sample}_*.fq` groups "every fq under this sample". The
/// captured star text is unnamed (callers reconstruct matched paths with
/// [`expand_pattern_with_glob`]). `**` (issue #1013 O4) recurses across
/// segment separators — `raw/**/{sample}.fq` groups "every fq of a sample
/// at any depth"; the idiomatic `**/` form also matches zero directories
/// (the trailing `/` folds into the star capture, so `raw/S1.fq` matches
/// with an empty star value). Inside a `**` pattern a `{wildcard}` is
/// pinned to a single path segment, so the recursive star takes the
/// surrounding segments instead of corrupting the group key with a
/// `/`-bearing value.
///
/// Only discovery-facing callers (input_groups) use this; rule
/// input/output patterns keep the strict literal-`*` matcher so a
/// literally-named `*` file still round-trips exactly.
pub fn pattern_to_regex_glob(pattern: &str) -> Result<Regex> {
    let is_double_star = pattern.contains("**");
    let mut regex_str = String::from("^");
    let mut last_end = 0;
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut star_index = 0usize;

    for mat in WILDCARD_RE.find_iter(pattern) {
        let literal = &pattern[last_end..mat.start()];
        push_glob_literal(&mut regex_str, literal, &mut star_index);

        let cap = WILDCARD_RE
            .captures(&pattern[mat.start()..mat.end()])
            .ok_or_else(|| OxoFlowError::Wildcard {
                rule: String::new(),
                message: format!(
                    "internal error: wildcard regex match failed to capture on pattern part '{}'",
                    &pattern[mat.start()..mat.end()]
                ),
            })?;
        let name = &cap[1];
        // In a `**` pattern the wildcard is pinned to one segment so the
        // recursive star takes the surrounding segments — a group key like
        // "S1/x" would mis-group the fan-out.
        let wildcard_span = if is_double_star { "[^/]+" } else { "\\S+" };
        if seen.insert(name.to_string()) {
            regex_str.push_str(&format!("(?P<{name}>{wildcard_span})"));
        } else {
            regex_str.push_str(&format!("(?:{wildcard_span})"));
        }

        last_end = mat.end();
    }

    let remaining = &pattern[last_end..];
    push_glob_literal(&mut regex_str, remaining, &mut star_index);
    regex_str.push('$');

    Regex::new(&regex_str).map_err(|e| OxoFlowError::Wildcard {
        rule: String::new(),
        message: format!("failed to compile pattern regex: {}", e),
    })
}

/// Escape a literal pattern segment for the glob regex, turning each bare
/// `*` into a segment-local anonymous match. Names are `__star<N>` so
/// callers can reconstruct the matched path. A `**` run (issue #1013 O4)
/// recurses across separators: when the run is immediately followed by
/// `/`, that slash folds into the capture — `(?P<__starN>(?:.*/)?)` — so
/// `**/` also matches zero directories; otherwise it is a plain `.*`.
/// A single `*` always stays segment-local (`[^/]*`), matching shell glob
/// behavior where only `**` crosses separators.
fn push_glob_literal(regex_str: &mut String, literal: &str, star_index: &mut usize) {
    let mut piece_start = 0;
    let bytes = literal.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            regex_str.push_str(&regex::escape(&literal[piece_start..i]));
            let mut run_end = i;
            while run_end < bytes.len() && bytes[run_end] == b'*' {
                run_end += 1;
            }
            if run_end - i >= 2 {
                // `**` run: one capture recursing across separators; a
                // following `/` folds into the capture so `**/` also
                // matches zero directories.
                if run_end < bytes.len() && bytes[run_end] == b'/' {
                    regex_str.push_str(&format!("(?P<__star{}>(?:.*/)?)", star_index));
                    piece_start = run_end + 1;
                } else {
                    regex_str.push_str(&format!("(?P<__star{}>.*)", star_index));
                    piece_start = run_end;
                }
            } else {
                regex_str.push_str(&format!("(?P<__star{}>[^/]*)", star_index));
                piece_start = run_end;
            }
            *star_index += 1;
            i = run_end;
            continue;
        }
        i += 1;
    }
    regex_str.push_str(&regex::escape(&literal[piece_start..]));
}

/// Render a literal pattern chunk's star runs into `out`, consuming one
/// `star_values` entry per run. Mirrors [`push_glob_literal`]: a `**` run
/// recurses and — when a `/` immediately follows the run — its star value
/// is slash-inclusive and that slash is consumed here; a single `*`
/// renders its segment-local capture verbatim.
fn push_glob_star_runs(
    out: &mut String,
    chunk: &str,
    star_values: &[String],
    star_index: &mut usize,
) -> Result<()> {
    let bytes = chunk.as_bytes();
    let mut piece_start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'*' {
            out.push_str(&chunk[piece_start..i]);
            let value = star_values
                .get(*star_index)
                .ok_or_else(|| OxoFlowError::Wildcard {
                    rule: String::new(),
                    message: format!("missing value for glob star #{}", *star_index),
                })?;
            out.push_str(value);
            let mut run_end = i;
            while run_end < bytes.len() && bytes[run_end] == b'*' {
                run_end += 1;
            }
            // A slash-folded `**/` renders only the value — the folded
            // `/` is already part of the captured star value.
            if run_end - i >= 2 && run_end < bytes.len() && bytes[run_end] == b'/' {
                piece_start = run_end + 1;
            } else {
                piece_start = run_end;
            }
            *star_index += 1;
            i = run_end;
            continue;
        }
        i += 1;
    }
    out.push_str(&chunk[piece_start..]);
    Ok(())
}

/// Reconstruct the concrete path a glob pattern matched: `{wildcard}`
/// spans render their combo values, each star renders the text its
/// `__star<N>` capture matched. A `**` run consumes one `star_values`
/// entry and — when the run is immediately followed by `/`, mirroring
/// the private `push_glob_literal` helper — folds that slash into the
/// rendered value, so slash-inclusive star values round-trip exactly.
/// Mirrors [`expand_pattern`] for glob-bearing discovery patterns
/// (issue #246, `**` recursion issue #1013 O4).
pub fn expand_pattern_with_glob(
    pattern: &str,
    combo: &WildcardValues,
    star_values: &[String],
) -> Result<String> {
    let mut out = String::new();
    let mut last_end = 0;
    let mut star_index = 0usize;

    for mat in WILDCARD_RE.find_iter(pattern) {
        // The literal chunk before this wildcard may itself carry star
        // runs — they consume their star_values entries in pattern order.
        push_glob_star_runs(
            &mut out,
            &pattern[last_end..mat.start()],
            star_values,
            &mut star_index,
        )?;
        let cap = WILDCARD_RE
            .captures(&pattern[mat.start()..mat.end()])
            .ok_or_else(|| OxoFlowError::Wildcard {
                rule: String::new(),
                message: "internal error: wildcard regex match failed".to_string(),
            })?;
        let name = &cap[1];
        match combo.get(name) {
            Some(v) => out.push_str(v),
            None => {
                return Err(OxoFlowError::Wildcard {
                    rule: String::new(),
                    message: format!("missing value for wildcard '{name}'"),
                });
            }
        }
        last_end = mat.end();
    }

    let remaining = &pattern[last_end..];
    push_glob_star_runs(&mut out, remaining, star_values, &mut star_index)?;
    Ok(out)
}

/// Expands a pattern into a list of strings by taking the Cartesian product
/// of provided variable values.
///
/// This is similar to Snakemake's `expand()` function.
///
/// # Examples
///
/// ```
/// use oxo_flow_core::wildcard::cartesian_expand;
/// use std::collections::HashMap;
///
/// let mut variables = HashMap::new();
/// variables.insert("sample".to_string(), vec!["S1".to_string(), "S2".to_string()]);
/// variables.insert("read".to_string(), vec!["1".to_string(), "2".to_string()]);
///
/// let results = cartesian_expand("{sample}_R{read}.fastq.gz", &variables).unwrap();
/// assert_eq!(results.len(), 4);
/// assert!(results.contains(&"S1_R1.fastq.gz".to_string()));
/// assert!(results.contains(&"S2_R2.fastq.gz".to_string()));
/// ```
pub fn cartesian_expand(
    pattern: &str,
    variables: &HashMap<String, Vec<String>>,
) -> Result<Vec<String>> {
    // Identify which wildcards in the pattern have provided values
    let wildcards = extract_wildcards(pattern);
    let mut active_vars = Vec::new();
    for name in &wildcards {
        if let Some(vals) = variables.get(name).filter(|v| !v.is_empty()) {
            active_vars.push((name.clone(), vals));
        }
    }

    if active_vars.is_empty() {
        // Two very different cases share this branch: a literal pattern
        // (no wildcards at all) round-trips as-is, but a pattern WITH
        // wildcards whose values are all empty/missing has an EMPTY
        // Cartesian product — zero expansions. Returning the raw pattern
        // for the latter injects literal `{gene_set}` tokens into
        // {input} (enrichment port finding, the #199/#239 literal-token
        // family).
        return if wildcards.is_empty() {
            Ok(vec![pattern.to_string()])
        } else {
            Ok(Vec::new())
        };
    }

    // Hard ceiling on the product (H-8): expansion runs during config
    // expansion, before any DAG validation or resource accounting can
    // object — the first symptom of an unbounded product was memory
    // exhaustion. Refuse with a diagnostic instead of allocating.
    let total: usize = active_vars
        .iter()
        .map(|(_, vals)| vals.len())
        .product::<usize>()
        .max(1);
    if total > MAX_COMBINATIONS {
        return Err(OxoFlowError::Wildcard {
            rule: String::new(),
            message: format!(
                "wildcard expansion of {pattern:?} would produce {total} combinations \
                 (limit {MAX_COMBINATIONS}) — reduce wildcard values or split the workflow"
            ),
        });
    }

    // Pre-calculate pattern parts to avoid string searching/replacement in loops
    #[derive(Debug)]
    enum Part {
        Literal(String),
        Placeholder(usize), // Index into active_vars
    }

    let mut parts = Vec::new();
    let mut last_end = 0;
    for mat in WILDCARD_RE.find_iter(pattern) {
        if mat.start() > last_end {
            parts.push(Part::Literal(pattern[last_end..mat.start()].to_string()));
        }
        let cap = WILDCARD_RE
            .captures(mat.as_str())
            .expect("a WILDCARD_RE find_iter match always captures under the same regex");
        let name = &cap[1];

        // Find index of this wildcard in active_vars
        if let Some(idx) = active_vars.iter().position(|(n, _)| *n == name) {
            parts.push(Part::Placeholder(idx));
        } else {
            // Not an active variable, keep as literal placeholder
            parts.push(Part::Literal(format!("{{{name}}}")));
        }
        last_end = mat.end();
    }
    if last_end < pattern.len() {
        parts.push(Part::Literal(pattern[last_end..].to_string()));
    }

    // Generate combinations using recursive part assembly
    let mut results = Vec::new();
    let mut current_values = vec![""; active_vars.len()];

    fn generate<'a>(
        var_idx: usize,
        active_vars_list: &[(&String, &'a Vec<String>)],
        current_values: &mut [&'a str],
        parts: &[Part],
        results: &mut Vec<String>,
    ) {
        if var_idx == active_vars_list.len() {
            // All variables assigned, assemble the final string
            let mut assembled = String::with_capacity(256);
            for part in parts {
                match part {
                    Part::Literal(s) => assembled.push_str(s),
                    Part::Placeholder(idx) => {
                        assembled.push_str(current_values[*idx]);
                    }
                }
            }
            results.push(assembled);
            return;
        }

        let (_, vals) = active_vars_list[var_idx];
        for val in vals {
            current_values[var_idx] = val;
            generate(
                var_idx + 1,
                active_vars_list,
                current_values,
                parts,
                results,
            );
        }
    }

    let active_vars_refs: Vec<(&String, &Vec<String>)> =
        active_vars.iter().map(|(n, v)| (n, *v)).collect();

    generate(
        0,
        &active_vars_refs,
        &mut current_values,
        &parts,
        &mut results,
    );

    Ok(results)
}

/// Discovers files matching a wildcard pattern in a directory.
///
/// Returns a list of wildcard value maps, one per matching file found.
pub fn discover_wildcards_from_pattern(
    dir: &std::path::Path,
    pattern: &str,
) -> Result<WildcardCombinations> {
    let re = pattern_to_regex(pattern)?;
    let wildcard_names = extract_wildcards(pattern);
    let mut results = Vec::new();
    let mut seen = HashSet::new();

    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let filename = entry.file_name().to_string_lossy().to_string();
            if let Some(captures) = re.captures(&filename) {
                let mut values = WildcardValues::new();
                for name in &wildcard_names {
                    if let Some(m) = captures.name(name) {
                        values.insert(name.clone(), m.as_str().to_string());
                    }
                }
                // Round-trip guard against phantom instances: with a
                // repeated wildcard the regex's anonymous groups may
                // capture a DIFFERENT value than the named one (e.g.
                // "{s}.{s}.bam" regex-matches "B.A.bam" with s="B"). A
                // combo whose expansion differs from the matched file
                // name can only come from such a mismatch — skip it.
                let is_real =
                    expand_pattern(pattern, &values).is_ok_and(|expanded| expanded == filename);
                if !values.is_empty() && is_real && seen.insert(wildcard_combo_key(&values)) {
                    results.push(values);
                }
            }
        }
    }

    // Sort by combo key so the fan-out order is filesystem-independent:
    // read_dir iteration order is arbitrary (ext4/overlayfs hash order on
    // Linux differs from APFS), and downstream consumers fan rules out in
    // list order — nondeterministic instances break reproducibility and
    // made order-sensitive assertions flaky on CI.
    results.sort_by_key(wildcard_combo_key);
    Ok(results)
}

/// Discover wildcard combinations by walking a directory TREE, matching
/// each file's path (relative to `dir`, `/`-separated) against `pattern`.
///
/// The single-directory [`discover_wildcards_from_pattern`] only ever
/// sees bare file names, so patterns with literal directory components
/// (`results/adapterremoval/{sample}_{lane}_R1.fastq.gz`) can never
/// match. This walker resolves those — the filesystem source of the
/// per-sample grouping primitive (`input_groups`, issue #227 item 3).
///
/// Patterns WITHOUT a directory component deliberately keep the
/// single-directory semantics (no surprise matches in nested folders),
/// so existing `sample_pattern`-style discovery is unchanged.
pub fn discover_wildcards_from_pattern_tree(
    dir: &std::path::Path,
    pattern: &str,
) -> Result<WildcardCombinations> {
    if !pattern.contains('/') {
        return discover_wildcards_from_pattern(dir, pattern);
    }
    let re = pattern_to_regex(pattern)?;
    discover_wildcards_from_pattern_tree_with(dir, pattern, &re)
}

/// [`discover_wildcards_from_pattern_tree`] with a caller-built
/// matcher — the glob-aware input_groups face (issue #246) passes
/// [`pattern_to_regex_glob`] here and re-verifies matches with
/// [`expand_pattern_with_glob`].
pub fn discover_wildcards_from_pattern_tree_with(
    dir: &std::path::Path,
    pattern: &str,
    re: &Regex,
) -> Result<WildcardCombinations> {
    let wildcard_names = extract_wildcards(pattern);
    let mut results = Vec::new();
    let mut seen = HashSet::new();

    // Walk the tree; only files whose relative path matches the full
    // pattern contribute. `DirEntry::file_type` does NOT follow symlinks,
    // so a symlink-to-directory fails the `is_dir` recursion test: it is
    // probed as a path candidate instead (and almost never matches a file
    // pattern). Net semantics — followlinks=False, like Python's
    // os.walk default: symlinked FILES inside scanned directories still
    // match, symlinked DIRS are not descended (no runaway traversal on
    // symlink cycles). Unreadable subtrees are skipped (best-effort,
    // matching the flat walker's stance).
    fn walk(
        dir: &std::path::Path,
        base: &std::path::Path,
        pattern: &str,
        re: &Regex,
        wildcard_names: &[String],
        seen: &mut HashSet<String>,
        results: &mut Vec<WildcardValues>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_type = entry.file_type().ok();
            if file_type.is_some_and(|t| t.is_dir()) {
                walk(&path, base, pattern, re, wildcard_names, seen, results);
            } else if file_type.is_none_or(|t| t.is_file() || t.is_symlink()) {
                let rel = match path.strip_prefix(base) {
                    Ok(rel) => rel,
                    Err(_) => continue,
                };
                let rel_str = rel
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/");
                if let Some(captures) = re.captures(&rel_str) {
                    let mut values = WildcardValues::new();
                    for name in wildcard_names {
                        if let Some(m) = captures.name(name) {
                            values.insert(name.clone(), m.as_str().to_string());
                        }
                    }
                    // Round-trip guard against phantom instances — same
                    // as the flat walker: a repeated wildcard's anonymous
                    // regex groups may capture a value different from the
                    // named one, so only accept combos that re-expand to
                    // the matched relative path.
                    let is_real =
                        expand_pattern(pattern, &values).is_ok_and(|expanded| expanded == rel_str);
                    if !values.is_empty() && is_real && seen.insert(wildcard_combo_key(&values)) {
                        results.push(values);
                    }
                }
            }
        }
    }
    walk(
        dir,
        dir,
        pattern,
        re,
        &wildcard_names,
        &mut seen,
        &mut results,
    );

    // Filesystem-independent order — same rationale as the flat walker.
    results.sort_by_key(wildcard_combo_key);
    Ok(results)
}

/// Glob-aware tree discovery for input_groups (issue #246): a bare `*` in
/// the pattern matches within a path segment, and the round-trip guard
/// reconstructs the matched path via [`expand_pattern_with_glob`] so the
/// star text is verified rather than dropped. Returns each matched file's
/// relative path alongside its wildcard combo — the concrete path cannot
/// be re-rendered from the combo alone (the star text is unbound).
pub fn discover_wildcards_from_pattern_tree_glob(
    dir: &std::path::Path,
    pattern: &str,
) -> Result<Vec<(String, WildcardValues)>> {
    let re = pattern_to_regex_glob(pattern)?;
    let wildcard_names = extract_wildcards(pattern);
    let mut results: Vec<(String, WildcardValues)> = Vec::new();

    fn walk(
        dir: &std::path::Path,
        base: &std::path::Path,
        pattern: &str,
        re: &Regex,
        wildcard_names: &[String],
        results: &mut Vec<(String, WildcardValues)>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_type = entry.file_type().ok();
            if file_type.is_some_and(|t| t.is_dir()) {
                walk(&path, base, pattern, re, wildcard_names, results);
            } else if file_type.is_none_or(|t| t.is_file() || t.is_symlink()) {
                let rel = match path.strip_prefix(base) {
                    Ok(rel) => rel,
                    Err(_) => continue,
                };
                let rel_str = rel
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/");
                if let Some(captures) = re.captures(&rel_str) {
                    let mut values = WildcardValues::new();
                    for name in wildcard_names {
                        if let Some(m) = captures.name(name) {
                            values.insert(name.clone(), m.as_str().to_string());
                        }
                    }
                    // Star text in capture order — reconstructed by the
                    // round-trip check below.
                    let stars: Vec<String> = re
                        .capture_names()
                        .flatten()
                        .filter(|n| n.starts_with("__star"))
                        .filter_map(|n| captures.name(n).map(|m| m.as_str().to_string()))
                        .collect();
                    let is_real = expand_pattern_with_glob(pattern, &values, &stars)
                        .is_ok_and(|expanded| expanded == rel_str);
                    // No combo dedup: grouping many files under one combo
                    // is the POINT of glob input_groups (CAT_FASTQ) —
                    // every matched file must reach the group.
                    if !values.is_empty() && is_real {
                        results.push((rel_str, values));
                    }
                }
            }
        }
    }
    walk(dir, dir, pattern, &re, &wildcard_names, &mut results);

    // Filesystem-independent order — same rationale as the flat walker.
    // The glob face returns (path, combo) pairs; sort by the pair, with the
    // combo key computed once per element.
    results.sort_by_cached_key(|(path, combo)| (wildcard_combo_key(combo), path.clone()));
    Ok(results)
}

/// Extracts wildcard names from a pattern string.
///
/// # Examples
///
/// ```
/// use oxo_flow_core::wildcard::extract_wildcards;
///
/// let names = extract_wildcards("{sample}_R{read}.fastq.gz");
/// assert_eq!(names, vec!["sample", "read"]);
/// ```
pub fn extract_wildcards(pattern: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for cap in WILDCARD_RE.captures_iter(pattern) {
        let name = cap[1].to_string();
        if seen.insert(name.clone()) {
            names.push(name);
        }
    }
    names
}

/// Extract wildcard names from SHELL command text, using the engine's
/// shell-aware brace traversal (the `engine_brace_bodies` scanner behind
/// the execution-time placeholder gate) so the two agree on what is engine
/// syntax:
///
/// - `${VAR}` is shell parameter expansion, not an engine wildcard — the
///   execution-time gate already documents and implements that rule, and
///   W024 must not invent a wildcard out of a legitimate shell expansion.
/// - `\{...}` is an escaped literal brace.
///
/// Use [`extract_wildcards`] for PATH surfaces (input/output/log/benchmark/
/// script): paths are rendered by the engine, never by a shell, so a brace
/// token there keeps the plain scan.
#[must_use]
pub fn extract_shell_wildcards(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for body in crate::executor::placeholder_gate::engine_brace_bodies(text) {
        if WILDCARD_NAME_RE.is_match(body) && seen.insert(body.to_string()) {
            names.push(body.to_string());
        }
    }
    names
}

/// Strip `#` shell comments from a command text for *static scanning*.
///
/// Diagnostic scanners (the `{meta.<column>}` typo check, the
/// execution-time residual-placeholder guard) match placeholder grammar
/// over raw text. Shell comments are documentation, not executed code — a
/// comment that mentions `{meta.id}` or `{input[N]}` (e.g. explaining why
/// a glob pattern was NOT used) must not warn. A `#` starts a comment when
/// it begins a line or follows whitespace; `#` glued to a word
/// (`dir${x}#2`, shebang-free `a#b`) is left alone. Quote state is NOT
/// tracked: a quoted `#` preceded by whitespace is still treated as a
/// comment (`echo "a # b"` loses its tail). Callers must therefore use
/// this only for diagnostic scanning over shell text, never to rewrite
/// commands for execution.
#[must_use = "stripping returns a new String"]
pub fn strip_shell_comments(text: &str) -> String {
    if !text.contains('#') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut at_line_start = true;
    let mut last_was_space = true;
    while let Some(c) = chars.next() {
        if c == '\n' {
            at_line_start = true;
            last_was_space = true;
            out.push(c);
            continue;
        }
        // `#` at a word boundary starts a comment — drop to end of line.
        // (`#` glued to a word — `a#b` — is literal shell text.)
        if c == '#' && (at_line_start || last_was_space) {
            for skipped in chars.by_ref() {
                if skipped == '\n' {
                    at_line_start = true;
                    last_was_space = true;
                    out.push('\n');
                    break;
                }
            }
            continue;
        }
        at_line_start = false;
        last_was_space = c.is_whitespace();
        out.push(c);
    }
    out
}

/// Compact dedup key for a wildcard combo: sorted `key=value` parts joined
/// by commas — the same canonical form the discovery walkers build, so a
/// rediscovered combo can never double-contribute (issue #227 item 5).
#[must_use]
pub(crate) fn wildcard_combo_key(combo: &WildcardValues) -> String {
    let mut parts: Vec<(&str, &str)> = combo
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    parts.sort_by_key(|(k, _)| *k);
    parts.iter().flat_map(|(k, v)| [*k, "=", *v, ","]).collect()
}

/// Expands a pattern by substituting wildcard placeholders with values.
///
/// # Examples
///
/// ```
/// use oxo_flow_core::wildcard::{expand_pattern, WildcardValues};
///
/// let mut values = WildcardValues::new();
/// values.insert("sample".to_string(), "TUMOR_01".to_string());
/// values.insert("read".to_string(), "1".to_string());
///
/// let result = expand_pattern("{sample}_R{read}.fastq.gz", &values).unwrap();
/// assert_eq!(result, "TUMOR_01_R1.fastq.gz");
/// ```
#[must_use = "expanding a pattern returns a Result that must be used"]
pub fn expand_pattern(pattern: &str, values: &WildcardValues) -> Result<String> {
    if !pattern.contains('{') {
        return Ok(pattern.to_string());
    }

    let mut result = String::with_capacity(pattern.len() + 32);
    let mut last_end = 0;

    for mat in WILDCARD_RE.find_iter(pattern) {
        result.push_str(&pattern[last_end..mat.start()]);

        let cap = WILDCARD_RE
            .captures(mat.as_str())
            .expect("a WILDCARD_RE find_iter match always captures under the same regex");
        let name = &cap[1];

        match values.get(name) {
            Some(value) => {
                result.push_str(value);
            }
            None => {
                // If wildcard is not found, keep it as-is for later expansion
                // (e.g. {threads}, {input}, {memory}, etc.)
                result.push('{');
                result.push_str(name);
                result.push('}');
            }
        }
        last_end = mat.end();
    }

    result.push_str(&pattern[last_end..]);
    Ok(result)
}

/// Returns `true` if the pattern contains any wildcard placeholders.
pub fn has_wildcards(pattern: &str) -> bool {
    WILDCARD_RE.is_match(pattern)
}

/// Canonical form of a dataflow template: every `{...}` placeholder
/// replaced with `{}` so differently-named wildcards still unify.
///
/// Both `bqsr/{sample}/{sample}.bam` and `bqsr/{experiment}/{experiment}.bam`
/// canonicalize to `bqsr/{}/{}/{}.bam` — the same positional shape, so
/// comparisons on canonical forms treat them as the same path family (the
/// rule `lint` W031/W033 already applies). Literal paths canonicalize to
/// themselves. Braces are matched non-recursively, mirroring the engine's
/// single-level placeholder expansion.
#[must_use = "canonicalizing returns a new String"]
pub fn canonical_template(pattern: &str) -> String {
    static PLACEHOLDER_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\{[^{}]*\}").expect("valid placeholder regex"));
    PLACEHOLDER_RE.replace_all(pattern, "{}").into_owned()
}

/// Sanitize a wildcard value for use in an expanded rule instance name.
///
/// Non-alphanumeric characters become `_`, so `1.5` → `1_5` and
/// `K=21` → `K_21`. Instance names must be shell-safe and unambiguous
/// (`[[values]]` fan-out, e.g. `assemble_assembler_spades`).
#[must_use = "sanitizing returns a new String"]
pub fn sanitize_instance_value(value: &str) -> String {
    value
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Returns `true` if the pattern references the `{values.name}` namespace.
///
/// The engine's placeholder regex only matches `\w+` names, so the
/// namespaced form must be detected and substituted textually — see
/// [`expand_values_namespace`].
#[must_use]
pub fn contains_values_namespace(pattern: &str) -> bool {
    pattern.contains("{values.")
}

/// Expand `{values.name}` namespace placeholders with the given bindings.
///
/// `{values.assembler}` is the namespaced sibling of the bare `{assembler}`
/// form; both expand to the same value. Unbound names are left untouched —
/// the caller validates them separately.
#[must_use = "expanding returns a new String"]
pub fn expand_values_namespace(pattern: &str, bindings: &WildcardValues) -> String {
    if !pattern.contains("{values.") {
        return pattern.to_string();
    }
    let mut out = pattern.to_string();
    for (name, value) in bindings {
        out = out.replace(&format!("{{values.{name}}}"), value);
    }
    out
}

/// The per-sample metadata table: sample id → column → value
/// (issue #227 item 2).
pub type MetadataTable =
    std::collections::HashMap<String, std::collections::HashMap<String, String>>;

/// The sample-like instance bindings tried, in order, when resolving
/// `{meta.<column>}` for an instance: the `{sample}` binding first (the
/// common group/sample fan-out), then the pair vocabulary for pair
/// workflows (rows keyed by pair_id or by experiment/control names).
pub const METADATA_LOOKUP_KEYS: &[&str] = &["sample", "pair_id", "experiment", "control"];

/// Resolve an instance's metadata row: the first non-empty sample-like
/// binding that has a row in the table. `None` when no binding matches —
/// the instance renders every `{meta.<column>}` reference empty.
#[must_use]
pub fn metadata_row_for<'a>(
    bindings: &WildcardValues,
    table: &'a MetadataTable,
) -> Option<&'a std::collections::HashMap<String, String>> {
    METADATA_LOOKUP_KEYS.iter().find_map(|key| {
        let id = bindings.get(*key)?;
        if id.is_empty() {
            return None;
        }
        table.get(id)
    })
}

/// The union of column names defined by any metadata row — the known
/// `{meta.<column>}` vocabulary for plan-time typo warnings.
#[must_use]
pub fn metadata_columns(table: &MetadataTable) -> std::collections::HashSet<String> {
    table.values().flat_map(|row| row.keys().cloned()).collect()
}

/// Expand `{meta.<column>}` namespace placeholders for one instance.
///
/// The metadata row is resolved from the instance's sample-like binding
/// ([`metadata_row_for`]); a column present on the row substitutes its
/// value, and a missing row OR column substitutes an empty string (the
/// `when = "config.single_end_mode || {meta.endedness} == 'SE'"` gate
/// therefore evaluates false for samples without the data — the gate is
/// closed, never a literal token).
///
/// The engine calls this per expanded instance, and for a one-row table as
/// an unambiguous constant read. A one-shot rule with no sample-like
/// binding and more than one metadata row is deliberately left
/// unexpanded: substituting empty would silently pass `--reference ''`,
/// so the literal token survives to the execution-time placeholder gate
/// (fatal, including for `singleton = true`) — issue #1078 H1.
#[must_use = "expanding returns a new String"]
pub fn expand_meta_namespace(
    text: &str,
    table: &MetadataTable,
    bindings: &WildcardValues,
) -> String {
    if !text.contains("{meta.") {
        return text.to_string();
    }
    let row = metadata_row_for(bindings, table);
    crate::config::META_NS_RE
        .replace_all(text, |caps: &regex::Captures| {
            let column = &caps[1];
            row.and_then(|r| r.get(column)).cloned().unwrap_or_default()
        })
        .into_owned()
}

/// Hard ceiling on any wildcard expansion product (guard against
/// combinatorial explosion, e.g. 5 wildcards × 1000 values = 10^15).
/// Shared by `cartesian_expand`, `cartesian_product`, and the
/// `[[values]]` table product so every expansion path refuses the same
/// order of magnitude with the same diagnostic.
pub const MAX_COMBINATIONS: usize = 100_000;

/// Generates the Cartesian product of all wildcard value lists.
///
/// Given `{"sample": ["A", "B"], "read": ["1", "2"]}`, produces:
/// `[{sample: A, read: 1}, {sample: A, read: 2}, {sample: B, read: 1}, {sample: B, read: 2}]`
pub fn cartesian_product(wildcard_lists: &HashMap<String, Vec<String>>) -> WildcardCombinations {
    let mut keys: Vec<&String> = wildcard_lists.keys().collect();
    keys.sort_unstable();
    if keys.is_empty() {
        return vec![WildcardValues::new()];
    }

    // Pre-calculate total combinations for single allocation
    let total = keys
        .iter()
        .map(|k| wildcard_lists[*k].len().max(1))
        .product::<usize>()
        .max(1);

    if total > MAX_COMBINATIONS {
        tracing::warn!(
            "wildcard expansion would produce {total} combinations (exceeds limit of {MAX_COMBINATIONS}). \
             This may cause high memory usage. Consider reducing wildcard values or splitting the workflow."
        );
    }
    let alloc_size = total.min(MAX_COMBINATIONS);

    let mut combinations: WildcardCombinations = Vec::with_capacity(alloc_size);
    combinations.push(HashMap::with_capacity(keys.len()));

    for key in &keys {
        let values = &wildcard_lists[*key];
        if values.is_empty() {
            continue;
        }
        let prev_len = combinations.len();
        let value_count = values.len();

        // Pre-allocate space for expanded combinations
        combinations.reserve(prev_len * (value_count - 1));

        // Clone existing combinations for additional values (index 1..)
        for (_, value) in values.iter().enumerate().skip(1) {
            for j in 0..prev_len {
                let mut new_combo = combinations[j].clone();
                new_combo.insert((*key).clone(), value.clone());
                combinations.push(new_combo);
            }
        }

        // Update original combinations in-place with first value
        for combo in &mut combinations[..prev_len] {
            combo.insert((*key).clone(), values[0].clone());
        }
    }

    combinations
}

/// Extract wildcard names from multiple patterns.
pub fn extract_wildcards_from_patterns(patterns: &[String]) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = HashSet::new();
    for pattern in patterns {
        for name in extract_wildcards(pattern) {
            if seen.insert(name.clone()) {
                names.push(name);
            }
        }
    }
    names
}

/// Generate paired-end FASTQ file patterns from a sample name.
///
/// Returns a tuple of (R1_pattern, R2_pattern) for the given sample
/// with the specified directory and extension.
///
/// # Example
/// ```
/// # use oxo_flow_core::wildcard::paired_end_pattern;
/// let (r1, r2) = paired_end_pattern("data", "{sample}", "fastq.gz");
/// assert_eq!(r1, "data/{sample}_R1.fastq.gz");
/// assert_eq!(r2, "data/{sample}_R2.fastq.gz");
/// ```
#[must_use]
pub fn paired_end_pattern(dir: &str, sample_pattern: &str, extension: &str) -> (String, String) {
    let r1 = format!("{}/{}_R1.{}", dir, sample_pattern, extension);
    let r2 = format!("{}/{}_R2.{}", dir, sample_pattern, extension);
    (r1, r2)
}

// ---------------------------------------------------------------------------
// WC-01: Experiment-control pairing wildcard helpers
// ---------------------------------------------------------------------------

/// Build wildcard value combinations from a list of experiment-control pairs.
///
/// Each pair produces a [`WildcardValues`] map containing:
/// - `pair_id`    → the pair's unique identifier
/// - `experiment` → experiment sample identifier
/// - `control`    → control sample identifier
/// - `experiment_type` → experiment/condition type (when present)
/// - backward-compatible aliases: `tumor`, `normal`, `tumor_type`
/// - any additional metadata keys defined on the pair
///
/// These combinations are used by [`crate::config::WorkflowConfig::expand_wildcards`]
/// to expand rules containing `{experiment}`, `{control}`, or `{pair_id}`
/// placeholders.
///
/// # Example
///
/// ```
/// use oxo_flow_core::config::ExperimentControlPair;
/// use oxo_flow_core::wildcard::wildcard_combinations_from_pairs;
///
/// let pairs = vec![
///     ExperimentControlPair {
///         pair_id: "CASE_001".to_string(),
///         experiment: "EXP_01".to_string(),
///         control: Some("CTRL_01".to_string()),
///         experiment_type: Some("lung".to_string()),
///         metadata: Default::default(),
///         when: None,
///     },
/// ];
/// let combos = wildcard_combinations_from_pairs(&pairs);
/// assert_eq!(combos.len(), 1);
/// assert_eq!(combos[0]["experiment"], "EXP_01");
/// assert_eq!(combos[0]["control"], "CTRL_01");
/// assert_eq!(combos[0]["pair_id"], "CASE_001");
/// assert_eq!(combos[0]["experiment_type"], "lung");
/// ```
pub fn wildcard_combinations_from_pairs(
    pairs: &[crate::config::ExperimentControlPair],
) -> WildcardCombinations {
    pairs
        .iter()
        .map(|pair| {
            let mut values = WildcardValues::new();
            values.insert("pair_id".to_string(), pair.pair_id.clone());
            values.insert("experiment".to_string(), pair.experiment.clone());
            values.insert(
                "control".to_string(),
                pair.control.clone().unwrap_or_default(),
            );
            // Backward-compatible aliases
            values.insert("tumor".to_string(), pair.experiment.clone());
            values.insert(
                "normal".to_string(),
                pair.control.clone().unwrap_or_default(),
            );
            if let Some(ref t) = pair.experiment_type {
                // Trimmed like the delimited parse — JSON `[[pairs]]` files
                // bypass `csv::Trim::All`.
                let t = t.trim();
                values.insert("experiment_type".to_string(), t.to_string());
                values.insert("tumor_type".to_string(), t.to_string());
            }
            for (k, v) in &pair.metadata {
                // Trim to match the TSV/CSV parse path (`csv::Trim::All`) —
                // JSON sheets and inline TOML entries reach here untrimmed,
                // and a padded value would fail `wildcard.<key> == '…'`
                // gates that plan-time validation (which trims) accepted.
                // Keys too: JSON allows `" key "` spellings, and a padded
                // key yields a wildcard no `{wildcard.<key>}` reference can
                // match (same rationale as the groups path below).
                values.insert(k.trim().to_string(), v.trim().to_string());
            }
            values
        })
        .collect()
}

// ---------------------------------------------------------------------------
// WC-02: Multi-sample group wildcard helpers
// ---------------------------------------------------------------------------

/// Build wildcard value combinations from sample groups.
///
/// Creates one [`WildcardValues`] entry per (group, sample) combination,
/// providing:
/// - `group`  → the group name
/// - `sample` → the sample identifier within that group
/// - any additional metadata keys defined on the group
///
/// These combinations are used by [`crate::config::WorkflowConfig::expand_wildcards`]
/// to expand rules containing `{group}` or `{sample}` placeholders.
///
/// # Example
///
/// ```
/// use oxo_flow_core::config::SampleGroup;
/// use oxo_flow_core::wildcard::wildcard_combinations_from_groups;
///
/// let groups = vec![
///     SampleGroup {
///         name: "control".to_string(),
///         samples: vec!["S001".to_string(), "S002".to_string()],
///         metadata: Default::default(),
///     },
/// ];
/// let combos = wildcard_combinations_from_groups(&groups);
/// assert_eq!(combos.len(), 2);
/// assert_eq!(combos[0]["group"], "control");
/// assert_eq!(combos[0]["sample"], "S001");
/// assert_eq!(combos[1]["sample"], "S002");
/// ```
pub fn wildcard_combinations_from_groups(
    groups: &[crate::config::SampleGroup],
) -> WildcardCombinations {
    let mut combinations = Vec::new();
    for group in groups {
        for sample in &group.samples {
            let mut values = WildcardValues::new();
            values.insert("group".to_string(), group.name.clone());
            values.insert("sample".to_string(), sample.clone());
            for (k, v) in &group.metadata {
                // Trim to match the TSV/CSV parse path (`csv::Trim::All`) —
                // JSON sheets reach here untrimmed, and a padded value would
                // fail `wildcard.<key> == '…'` gates that plan-time
                // validation (which trims, see `validate_sample_group_metadata`)
                // accepted. Keys too: JSON allows `" key "` spellings.
                values.insert(k.trim().to_string(), v.trim().to_string());
            }
            combinations.push(values);
        }
    }
    combinations
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_wildcards_simple() {
        let names = extract_wildcards("{sample}_R{read}.fastq.gz");
        assert_eq!(names, vec!["sample", "read"]);
    }

    #[test]
    fn literal_prefix_ends_at_first_wildcard() {
        assert_eq!(pattern_literal_prefix("chunks/{i}.txt"), "chunks/");
        assert_eq!(pattern_literal_prefix("{sample}_R{read}.fastq.gz"), "");
        assert_eq!(pattern_literal_prefix("refs/human.fa"), "refs/human.fa");
    }

    #[test]
    fn literal_prefix_skips_unexpanded_config_placeholders() {
        // `{config.x}` is literal text to the matcher (`\w` has no dot),
        // so the first WILDCARD placeholder sits behind it — the prefix
        // must reach the real wildcard, not the first `{`.
        assert_eq!(
            pattern_literal_prefix("{config.parts_dir}/p000/chunk_{i}.txt"),
            "{config.parts_dir}/p000/chunk_"
        );
    }

    #[test]
    fn literal_prefix_never_exceeds_what_the_regex_can_match() {
        // Differential property against the matcher itself (the sweep
        // compiles the config-EXPANDED pattern; none of these carry a
        // config placeholder, so pattern == expanded): every string the
        // anchored regex matches must start with the prefix.
        for pattern in [
            "chunks/{i}.txt",
            "out/{sample}/report_{sample}.txt",
            "parts/p{part}/chunk_{i}.txt",
            "plain.txt",
        ] {
            let prefix = pattern_literal_prefix(pattern);
            let re = pattern_to_regex(pattern).unwrap();
            for input in [
                "chunks/1.txt",
                "chunks/a/b/c.txt",
                "out/S1/report_S1.txt",
                "parts/p7/chunk_12.txt",
                "plain.txt",
                "no/match",
            ] {
                if re.is_match(input) {
                    assert!(
                        input.starts_with(prefix),
                        "pattern {pattern:?} matched {input:?} but its prefix is {prefix:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn strip_shell_comments_drops_comment_text() {
        // The mag false-positive shape: a comment documents why a placeholder
        // grammar was NOT used — the scanner must not see it (issue #477).
        let text = "cp a b\n# {input[N]} would interpolate the glob-annotated pattern\ncp c d";
        assert_eq!(strip_shell_comments(text), "cp a b\n\ncp c d");
        // Inline comment after a command.
        assert_eq!(strip_shell_comments("echo hi # {meta.id} note"), "echo hi ");
        // Executable `#` glued to a word is NOT a comment.
        assert_eq!(strip_shell_comments("echo a#b"), "echo a#b");
        // Brace-groups and awk single-quotes are code — preserved.
        assert_eq!(
            strip_shell_comments("[ $? -eq 0 ] || { echo fail; exit 1; }"),
            "[ $? -eq 0 ] || { echo fail; exit 1; }"
        );
        assert_eq!(strip_shell_comments("awk '{print $1}'"), "awk '{print $1}'");
        // No `#` anywhere → returned unchanged (fast path).
        assert_eq!(
            strip_shell_comments("samtools view in.bam"),
            "samtools view in.bam"
        );
    }

    #[test]
    fn strip_shell_comments_preserves_shebang_style_hashbang() {
        // `#` at line start is a comment; the newline is kept so line-based
        // consumers (rendered-command scans) see stable line structure.
        assert_eq!(strip_shell_comments("#!/bin/bash\necho ok"), "\necho ok");
    }

    #[test]
    fn extract_wildcards_none() {
        let names = extract_wildcards("output.bam");
        assert!(names.is_empty());
    }

    #[test]
    fn extract_wildcards_duplicate() {
        let names = extract_wildcards("{sample}_{sample}.txt");
        assert_eq!(names, vec!["sample"]);
    }

    #[test]
    fn shell_extraction_ignores_shell_parameter_expansion() {
        // `${X}` is bash variable syntax — the engine never substitutes it,
        // and the execution-time gate already excludes it. W024's shell
        // surface must use the same rule (audit F1).
        assert!(extract_shell_wildcards("X=1; echo ${X} > out.txt").is_empty());
        assert!(extract_shell_wildcards("echo ${#parts[@]} ${ch##*.clones_}").is_empty());
        assert!(
            extract_shell_wildcards("echo ${x:-{sample}}").is_empty(),
            "a default value inside ${{...}} is shell text, not a wildcard"
        );
        // A real engine brace token is still a wildcard on the shell surface.
        assert_eq!(
            extract_shell_wildcards("X=1; echo ${X} {sample} > {output}"),
            vec!["sample".to_string(), "output".to_string()]
        );
        // Escaped literal braces are not engine syntax either.
        assert!(extract_shell_wildcards("echo \\{sample}").is_empty());
    }

    #[test]
    fn shell_extraction_matches_the_plain_grammar() {
        // Only `\w+` bodies are wildcards — `{config.sample}` / `{input[0]}`
        // carry a dot or bracket and keep their own diagnostics.
        assert!(extract_shell_wildcards("{config.sample} {input[0]}").is_empty());
        assert_eq!(
            extract_shell_wildcards("echo {sample} {sample}"),
            vec!["sample".to_string()]
        );
    }

    #[test]
    fn expand_pattern_success() {
        let mut values = WildcardValues::new();
        values.insert("sample".to_string(), "TUMOR".to_string());
        values.insert("read".to_string(), "1".to_string());

        let result = expand_pattern("{sample}_R{read}.fastq.gz", &values).unwrap();
        assert_eq!(result, "TUMOR_R1.fastq.gz");
    }

    #[test]
    fn cartesian_expand_empty_values_yield_empty_product() {
        // A pattern WITH wildcards whose variable lists are all empty has
        // an EMPTY Cartesian product — zero expansions. Returning the raw
        // pattern instead injects a literal `{gene_set}` token into
        // {input} (enrichment port finding, the #199/#239 literal-token
        // family).
        let mut variables = HashMap::new();
        variables.insert("gene_set".to_string(), Vec::new());
        assert!(
            cartesian_expand("{gene_set}", &variables)
                .unwrap()
                .is_empty(),
            "wildcards with empty values must expand to nothing"
        );

        // A literal pattern (no wildcards at all) still round-trips as-is.
        let mut empty = HashMap::new();
        empty.insert("gene_set".to_string(), Vec::new());
        assert_eq!(
            cartesian_expand("output.bam", &empty).unwrap(),
            vec!["output.bam".to_string()]
        );
    }

    #[test]
    fn cartesian_expand_refuses_combinatorial_explosion() {
        // H-8: expansion runs before DAG validation, so the first symptom
        // of an unbounded product was memory exhaustion. The shared
        // MAX_COMBINATIONS ceiling must refuse it with a diagnostic.
        let mut variables = HashMap::new();
        variables.insert(
            "sample".to_string(),
            (1..=600).map(|i| i.to_string()).collect::<Vec<String>>(),
        );
        variables.insert(
            "chr".to_string(),
            (1..=600)
                .map(|i| format!("chr{i}"))
                .collect::<Vec<String>>(),
        );
        let error = cartesian_expand("{sample}_{chr}", &variables).unwrap_err();
        assert!(error.to_string().contains("combinations"), "{error}");
    }

    #[test]
    fn sanitize_instance_value_alphanumeric_unchanged() {
        assert_eq!(sanitize_instance_value("spades"), "spades");
        assert_eq!(sanitize_instance_value("21"), "21");
        assert_eq!(sanitize_instance_value("NA12878"), "NA12878");
    }

    #[test]
    fn sanitize_instance_value_replaces_special_chars() {
        assert_eq!(sanitize_instance_value("1.5"), "1_5");
        assert_eq!(sanitize_instance_value("K=21"), "K_21");
        assert_eq!(sanitize_instance_value("beta-1"), "beta_1");
    }

    #[test]
    fn contains_values_namespace_detects_only_namespaced_form() {
        assert!(contains_values_namespace(
            "results/{values.assembler}/x.txt"
        ));
        assert!(!contains_values_namespace("results/{assembler}/x.txt"));
        assert!(!contains_values_namespace("plain.txt"));
    }

    #[test]
    fn expand_values_namespace_substitutes_bound_names() {
        let mut bindings = WildcardValues::new();
        bindings.insert("assembler".to_string(), "spades".to_string());
        bindings.insert("k".to_string(), "21".to_string());
        assert_eq!(
            expand_values_namespace("results/{values.assembler}/k{values.k}.txt", &bindings),
            "results/spades/k21.txt"
        );
        // Without any namespaced reference the input is returned as-is.
        assert_eq!(expand_values_namespace("plain.txt", &bindings), "plain.txt");
        // Bare `{assembler}` is not touched — expand_pattern handles it.
        assert_eq!(
            expand_values_namespace("results/{assembler}/x.txt", &bindings),
            "results/{assembler}/x.txt"
        );
    }

    #[test]
    fn expand_values_namespace_leaves_unbound_names() {
        let mut bindings = WildcardValues::new();
        bindings.insert("assembler".to_string(), "spades".to_string());
        assert_eq!(
            expand_values_namespace("results/{values.k}/x.txt", &bindings),
            "results/{values.k}/x.txt"
        );
    }

    #[test]
    fn expand_pattern_missing_wildcard() {
        // Permissive expansion: unknown wildcards are kept as-is for later expansion
        // (e.g., {threads}, {input}, {memory}, etc.)
        let values = WildcardValues::new();
        let result = expand_pattern("{sample}.bam", &values).unwrap();
        assert_eq!(result, "{sample}.bam");
    }

    #[test]
    fn expand_pattern_no_wildcards() {
        let values = WildcardValues::new();
        let result = expand_pattern("output.bam", &values).unwrap();
        assert_eq!(result, "output.bam");
    }

    #[test]
    fn has_wildcards_true() {
        assert!(has_wildcards("{sample}.bam"));
    }

    #[test]
    fn has_wildcards_false() {
        assert!(!has_wildcards("output.bam"));
    }

    #[test]
    fn cartesian_product_empty() {
        let lists = HashMap::new();
        let result = cartesian_product(&lists);
        assert_eq!(result.len(), 1);
        assert!(result[0].is_empty());
    }

    #[test]
    fn cartesian_product_single() {
        let mut lists = HashMap::new();
        lists.insert("sample".to_string(), vec!["A".to_string(), "B".to_string()]);
        let result = cartesian_product(&lists);
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn cartesian_product_two_dimensions() {
        let mut lists = HashMap::new();
        lists.insert("sample".to_string(), vec!["A".to_string(), "B".to_string()]);
        lists.insert("read".to_string(), vec!["1".to_string(), "2".to_string()]);
        let result = cartesian_product(&lists);
        assert_eq!(result.len(), 4);
    }

    #[test]
    fn paired_end_pattern_basic() {
        let (r1, r2) = paired_end_pattern("data", "{sample}", "fastq.gz");
        assert_eq!(r1, "data/{sample}_R1.fastq.gz");
        assert_eq!(r2, "data/{sample}_R2.fastq.gz");
    }

    #[test]
    fn validate_constraints_pass() {
        let mut constraints = WildcardConstraints::new();
        constraints.insert("sample".to_string(), r"^[A-Za-z0-9_]+$".to_string());

        let mut values = WildcardValues::new();
        values.insert("sample".to_string(), "TUMOR_01".to_string());

        assert!(validate_wildcard_constraints(&values, &constraints).is_ok());
    }

    #[test]
    fn validate_constraints_fail() {
        let mut constraints = WildcardConstraints::new();
        constraints.insert("chr".to_string(), r"^chr[0-9XYM]+$".to_string());

        let mut values = WildcardValues::new();
        values.insert("chr".to_string(), "invalid".to_string());

        assert!(validate_wildcard_constraints(&values, &constraints).is_err());
    }

    #[test]
    fn validate_constraints_bad_regex() {
        let mut constraints = WildcardConstraints::new();
        constraints.insert("x".to_string(), r"[invalid".to_string());

        let mut values = WildcardValues::new();
        values.insert("x".to_string(), "test".to_string());

        assert!(validate_wildcard_constraints(&values, &constraints).is_err());
    }

    #[test]
    fn pattern_to_regex_basic() {
        let re = pattern_to_regex("{sample}_R{read}.fastq.gz").unwrap();
        assert!(re.is_match("TUMOR_01_R1.fastq.gz"));
        assert!(!re.is_match("something_else.bam"));

        let caps = re.captures("TUMOR_01_R1.fastq.gz").unwrap();
        assert_eq!(&caps["sample"], "TUMOR_01");
        assert_eq!(&caps["read"], "1");
    }

    #[test]
    fn pattern_to_regex_glob_star_matches_within_segment() {
        // Issue #246: a bare `*` is a segment-local glob —
        // `raw/{sample}_*.fq` matches any lane-named fq of a sample.
        let re = pattern_to_regex_glob("raw/{sample}_*.fq").unwrap();
        assert!(re.is_match("raw/S1_L001.fq"));
        assert!(re.is_match("raw/S1_x.fq"));
        assert!(!re.is_match("raw/S1/sub/file.fq"), "star never crosses '/'");
        assert!(!re.is_match("raw/other.fq"));

        let caps = re.captures("raw/S1_L001.fq").unwrap();
        assert_eq!(&caps["sample"], "S1");

        // Round-trip: reconstruct the concrete path from combo + star text.
        let combo = WildcardValues::new();
        let mut combo = combo;
        combo.insert("sample".to_string(), "S1".to_string());
        let stars = vec!["L001".to_string()];
        assert_eq!(
            expand_pattern_with_glob("raw/{sample}_*.fq", &combo, &stars).unwrap(),
            "raw/S1_L001.fq"
        );

        // Repeated wildcards: the regex captures anonymously after the
        // first occurrence; equality is the round-trip guard's job (same
        // as the strict matcher - expand_pattern_with_glob reconstructs
        // and mismatched combos fail it).
        let re2 = pattern_to_regex_glob("{sample}_{sample}_*.fq").unwrap();
        assert!(
            re2.is_match("A_B_x.fq"),
            "regex matches; round-trip filters"
        );
        let make = |s: &str, stars: &[&str]| {
            let mut c = WildcardValues::new();
            c.insert("sample".to_string(), s.to_string());
            let stars: Vec<String> = stars.iter().map(|x| x.to_string()).collect();
            expand_pattern_with_glob("{sample}_{sample}_*.fq", &c, &stars).unwrap()
        };
        assert_eq!(make("A", &["x"]), "A_A_x.fq");
        assert_ne!(make("A", &["x"]), "A_B_x.fq");
    }

    #[test]
    fn pattern_to_regex_glob_double_star_recurses_across_segments() {
        // `**` (issue #1013 O4) matches any run of characters including
        // separators; a following `/` folds into the capture so `**/` also
        // matches zero segments (empty star value).
        let re = pattern_to_regex_glob("raw/**/{sample}.fq").unwrap();
        assert!(re.is_match("raw/a/b/S1.fq"));
        assert!(re.is_match("raw/S1.fq"), "'**/' also matches zero segments");
        assert!(!re.is_match("other/S1.fq"));
        let caps = re.captures("raw/a/b/S1.fq").unwrap();
        assert_eq!(&caps["sample"], "S1");

        let combo = WildcardValues::new();
        let mut combo = combo;
        combo.insert("sample".to_string(), "S1".to_string());
        // Round-trip: the trailing slash is part of the star capture.
        assert_eq!(
            expand_pattern_with_glob("raw/**/{sample}.fq", &combo, &["a/b/".to_string()]).unwrap(),
            "raw/a/b/S1.fq"
        );
        assert_eq!(
            expand_pattern_with_glob("raw/**/{sample}.fq", &combo, &["".to_string()]).unwrap(),
            "raw/S1.fq"
        );
    }

    #[test]
    fn pattern_to_regex_glob_wildcards_are_segment_local_in_double_star_patterns() {
        // A greedy `\S+` span would swallow the path components ahead of
        // `**` (`raw/S1/x.fq` would capture sample = "S1/x") and mis-group;
        // inside a `**` pattern a `{wildcard}` is pinned to one segment.
        let re = pattern_to_regex_glob("raw/{sample}/**.fq").unwrap();
        let caps = re.captures("raw/S1/x/y.fq").unwrap();
        assert_eq!(&caps["sample"], "S1");
        assert_eq!(&caps["__star0"], "x/y");
    }

    #[test]
    fn pattern_to_regex_glob_matches_star_free_like_strict() {
        // A star-free pattern compiles to the strict matcher's behavior
        // (both use backslash-S-plus for wildcard spans - a wildcard may
        // span a separator by design; only the bare star is segment-local).
        let strict = pattern_to_regex("raw/{sample}.fq").unwrap();
        let glob = pattern_to_regex_glob("raw/{sample}.fq").unwrap();
        assert_eq!(strict.is_match("raw/S1.fq"), glob.is_match("raw/S1.fq"));
        assert_eq!(strict.is_match("raw/S1/x.fq"), glob.is_match("raw/S1/x.fq"));
        // But a star IS segment-local: it never crosses a separator.
        let star_re = pattern_to_regex_glob("raw/*_sorted.fq").unwrap();
        assert!(star_re.is_match("raw/lanes1_sorted.fq"));
        assert!(!star_re.is_match("raw/a/b_sorted.fq"));
    }

    #[test]
    fn pattern_to_regex_no_wildcards() {
        let re = pattern_to_regex("output.bam").unwrap();
        assert!(re.is_match("output.bam"));
        assert!(!re.is_match("other.bam"));
    }

    #[test]
    fn pattern_to_regex_repeated_wildcard() {
        // "consensus/{antibody}/{antibody}.peaks.bed" repeats the wildcard
        // — the first occurrence captures, later ones match anonymously
        // (regex crate: no duplicate capture names).
        let re = pattern_to_regex("consensus/{antibody}/{antibody}.peaks.bed").unwrap();
        assert!(re.is_match("consensus/H3K4me3/H3K4me3.peaks.bed"));
        let caps = re.captures("consensus/H3K4me3/H3K4me3.peaks.bed").unwrap();
        assert_eq!(&caps["antibody"], "H3K4me3");
    }

    #[test]
    fn discover_wildcards_from_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SAMPLE_A_R1.fastq.gz"), "").unwrap();
        std::fs::write(dir.path().join("SAMPLE_A_R2.fastq.gz"), "").unwrap();
        std::fs::write(dir.path().join("SAMPLE_B_R1.fastq.gz"), "").unwrap();
        std::fs::write(dir.path().join("unrelated.txt"), "").unwrap();

        let results =
            discover_wildcards_from_pattern(dir.path(), "{sample}_R{read}.fastq.gz").unwrap();
        assert!(results.len() >= 2);
    }

    #[test]
    fn discover_wildcards_from_pattern_tree_matches_subdirectories() {
        // The recursive walker resolves patterns with literal directory
        // components (`results/adapterremoval/{sample}_{lane}_R1.fastq.gz`),
        // which the single-directory walker cannot see — the engine-level
        // input_groups primitive (issue #227 item 3) scans with this.
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("results/adapterremoval");
        std::fs::create_dir_all(&raw).unwrap();
        std::fs::write(raw.join("S1_L1_R1.fastq.gz"), "").unwrap();
        std::fs::write(raw.join("S1_L2_R1.fastq.gz"), "").unwrap();
        std::fs::write(raw.join("S2_L1_R1.fastq.gz"), "").unwrap();
        // A decoy outside the literal directory must not match.
        std::fs::write(dir.path().join("S1_L9_R1.fastq.gz"), "").unwrap();

        let results = discover_wildcards_from_pattern_tree(
            dir.path(),
            "results/adapterremoval/{sample}_{lane}_R1.fastq.gz",
        )
        .unwrap();
        let mut combos: Vec<_> = results
            .into_iter()
            .map(|c| (c["sample"].clone(), c["lane"].clone()))
            .collect();
        combos.sort();
        assert_eq!(
            combos,
            vec![
                ("S1".to_string(), "L1".to_string()),
                ("S1".to_string(), "L2".to_string()),
                ("S2".to_string(), "L1".to_string()),
            ]
        );

        // Patterns without a directory component keep the single-directory
        // semantics — no surprise matches in nested folders.
        let flat = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(flat.path().join("sub")).unwrap();
        std::fs::write(flat.path().join("sub/S1_L1_R1.fastq.gz"), "").unwrap();
        let results =
            discover_wildcards_from_pattern_tree(flat.path(), "{sample}_{lane}_R1.fastq.gz")
                .unwrap();
        assert!(results.is_empty(), "flat pattern must not scan recursively");
    }

    #[test]
    #[cfg(unix)]
    fn discover_wildcards_from_pattern_tree_symlink_semantics() {
        // The documented walker stance (followlinks=False, like Python's
        // os.walk default): a symlinked FILE inside a scanned directory
        // matches in place, a symlinked DIRECTORY is probed as a path
        // candidate but never descended into (no runaway traversal on
        // symlink cycles). The {sub} wildcard makes descent observable —
        // descending through `mirror` would surface (mirror, …) combos.
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("results/real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("S1_L1_R1.fastq.gz"), "").unwrap();
        std::os::unix::fs::symlink(
            real.join("S1_L1_R1.fastq.gz"),
            real.join("S1_L2_R1.fastq.gz"),
        )
        .unwrap();
        std::os::unix::fs::symlink(&real, dir.path().join("results/mirror")).unwrap();

        let results = discover_wildcards_from_pattern_tree(
            dir.path(),
            "results/{sub}/{sample}_{lane}_R1.fastq.gz",
        )
        .unwrap();
        let mut combos: Vec<_> = results
            .into_iter()
            .map(|c| (c["sub"].clone(), c["sample"].clone(), c["lane"].clone()))
            .collect();
        combos.sort();
        assert_eq!(
            combos,
            vec![
                ("real".to_string(), "S1".to_string(), "L1".to_string()),
                ("real".to_string(), "S1".to_string(), "L2".to_string()),
            ],
            "symlinked file must match in place; symlinked dir must not be descended"
        );
    }

    #[test]
    fn discover_wildcards_from_pattern_tree_rejects_mismatched_repeated_wildcard() {
        // A repeated wildcard must hold the SAME value at every position:
        // "consensus/{antibody}/{antibody}.peaks.bed" may regex-match
        // "consensus/H3K4me3/H3K27ac.peaks.bed" (the second position is an
        // anonymous group), but that combo re-expands to a path that does
        // not exist — it must not surface as a phantom instance. The
        // H3K27ac phantom has NO consistent counterpart file, so dedup
        // alone cannot hide it.
        let dir = tempfile::tempdir().unwrap();
        let consensus = dir.path().join("consensus");
        std::fs::create_dir_all(consensus.join("H3K4me3")).unwrap();
        std::fs::create_dir_all(consensus.join("H3K27ac")).unwrap();
        std::fs::write(consensus.join("H3K4me3/H3K4me3.peaks.bed"), "").unwrap();
        // Mixed names: the two positions disagree — must be rejected.
        std::fs::write(consensus.join("H3K27ac/H3K4me3.peaks.bed"), "").unwrap();

        let results = discover_wildcards_from_pattern_tree(
            dir.path(),
            "consensus/{antibody}/{antibody}.peaks.bed",
        )
        .unwrap();
        let combos: Vec<_> = results.into_iter().map(|c| c["antibody"].clone()).collect();
        assert_eq!(combos, vec!["H3K4me3".to_string()]);
    }

    #[test]
    fn discover_wildcards_from_pattern_rejects_mismatched_repeated_wildcard() {
        // Same guarantee for the flat walker: "{s}.{s}.bam" must not yield
        // a combo from "B.A.bam" (captured value "B" has no consistent
        // counterpart file, so dedup alone cannot hide the phantom).
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("A.A.bam"), "").unwrap();
        std::fs::write(dir.path().join("B.A.bam"), "").unwrap();

        let results = discover_wildcards_from_pattern(dir.path(), "{s}.{s}.bam").unwrap();
        let combos: Vec<_> = results.into_iter().map(|c| c["s"].clone()).collect();
        assert_eq!(combos, vec!["A".to_string()]);
    }

    // -----------------------------------------------------------------------
    // WC-01: Experiment-control pair wildcard tests
    // -----------------------------------------------------------------------

    #[test]
    fn wildcard_combinations_from_pairs_basic() {
        use crate::config::ExperimentControlPair;
        let pairs = vec![
            ExperimentControlPair {
                pair_id: "CASE_001".to_string(),
                experiment: "EXP_01".to_string(),
                control: Some("CTRL_01".to_string()),
                experiment_type: Some("lung".to_string()),
                metadata: Default::default(),
                when: None,
            },
            ExperimentControlPair {
                pair_id: "CASE_002".to_string(),
                experiment: "EXP_02".to_string(),
                control: Some("CTRL_02".to_string()),
                experiment_type: None,
                metadata: Default::default(),
                when: None,
            },
        ];
        let combos = wildcard_combinations_from_pairs(&pairs);
        assert_eq!(combos.len(), 2);

        assert_eq!(combos[0]["pair_id"], "CASE_001");
        assert_eq!(combos[0]["experiment"], "EXP_01");
        assert_eq!(combos[0]["control"], "CTRL_01");
        assert_eq!(combos[0]["experiment_type"], "lung");
        // backward-compatible aliases
        assert_eq!(combos[0]["tumor"], "EXP_01");
        assert_eq!(combos[0]["normal"], "CTRL_01");
        assert_eq!(combos[0]["tumor_type"], "lung");

        assert_eq!(combos[1]["pair_id"], "CASE_002");
        assert_eq!(combos[1]["experiment"], "EXP_02");
        assert_eq!(combos[1]["control"], "CTRL_02");
        assert!(!combos[1].contains_key("experiment_type")); // not set
    }

    #[test]
    fn wildcard_combinations_from_pairs_metadata() {
        use crate::config::ExperimentControlPair;
        let mut meta = HashMap::new();
        meta.insert("patient_id".to_string(), "PT-001".to_string());
        let pairs = vec![ExperimentControlPair {
            pair_id: "P1".to_string(),
            experiment: "E1".to_string(),
            control: Some("C1".to_string()),
            experiment_type: None,
            metadata: meta,
            when: None,
        }];
        let combos = wildcard_combinations_from_pairs(&pairs);
        assert_eq!(combos[0]["patient_id"], "PT-001");
    }

    #[test]
    fn wildcard_combinations_from_pairs_empty() {
        use crate::config::ExperimentControlPair;
        let combos = wildcard_combinations_from_pairs(&[] as &[ExperimentControlPair]);
        assert!(combos.is_empty());
    }

    // -----------------------------------------------------------------------
    // WC-02: Sample group wildcard tests
    // -----------------------------------------------------------------------

    #[test]
    fn wildcard_combinations_from_groups_basic() {
        use crate::config::SampleGroup;
        let groups = vec![
            SampleGroup {
                name: "control".to_string(),
                samples: vec!["S001".to_string(), "S002".to_string()],
                metadata: Default::default(),
            },
            SampleGroup {
                name: "case".to_string(),
                samples: vec!["S003".to_string()],
                metadata: Default::default(),
            },
        ];
        let combos = wildcard_combinations_from_groups(&groups);
        assert_eq!(combos.len(), 3); // 2 control + 1 case

        assert_eq!(combos[0]["group"], "control");
        assert_eq!(combos[0]["sample"], "S001");
        assert_eq!(combos[1]["group"], "control");
        assert_eq!(combos[1]["sample"], "S002");
        assert_eq!(combos[2]["group"], "case");
        assert_eq!(combos[2]["sample"], "S003");
    }

    #[test]
    fn wildcard_combinations_from_groups_metadata() {
        use crate::config::SampleGroup;
        let mut meta = HashMap::new();
        meta.insert("tissue".to_string(), "blood".to_string());
        let groups = vec![SampleGroup {
            name: "grp".to_string(),
            samples: vec!["S1".to_string()],
            metadata: meta,
        }];
        let combos = wildcard_combinations_from_groups(&groups);
        assert_eq!(combos[0]["tissue"], "blood");
    }

    /// Values from JSON sheets (which bypass `csv::Trim::All`) must match
    /// the trimmed comparisons plan-time validation makes: a padded
    /// `" ont"` must satisfy `wildcard.reads_layout == 'ont'` (#283 review).
    #[test]
    fn wildcard_combinations_from_groups_trim_metadata() {
        use crate::config::SampleGroup;
        let mut meta = HashMap::new();
        meta.insert(" reads_layout ".to_string(), " ont ".to_string());
        meta.insert("dose".to_string(), " 50mg ".to_string());
        let groups = vec![SampleGroup {
            name: "grp".to_string(),
            samples: vec!["S1".to_string()],
            metadata: meta,
        }];
        let combos = wildcard_combinations_from_groups(&groups);
        assert_eq!(combos[0]["reads_layout"], "ont");
        assert_eq!(combos[0]["dose"], "50mg");
    }

    /// Pair metadata takes the same path — trim at fan-out so inline-TOML
    /// `[[pairs]]` metadata behaves like the delimited parse. Keys too: a
    /// padded key would yield a wildcard no `{wildcard.<key>}` reference
    /// can match.
    #[test]
    fn wildcard_combinations_from_pairs_trim_metadata() {
        use crate::config::ExperimentControlPair;
        let mut meta = HashMap::new();
        meta.insert(" input_type ".to_string(), " srr ".to_string());
        let pairs = vec![ExperimentControlPair {
            pair_id: "P1".to_string(),
            experiment: "E1".to_string(),
            control: Some("C1".to_string()),
            experiment_type: Some(" lung ".to_string()),
            metadata: meta,
            when: None,
        }];
        let combos = wildcard_combinations_from_pairs(&pairs);
        assert_eq!(combos[0]["input_type"], "srr");
        assert_eq!(combos[0]["experiment_type"], "lung");
        assert!(
            !combos[0].contains_key(" input_type "),
            "padded metadata key must not survive into the wildcard map"
        );
    }

    #[test]
    fn wildcard_combinations_from_groups_empty() {
        use crate::config::SampleGroup;
        let combos = wildcard_combinations_from_groups(&[] as &[SampleGroup]);
        assert!(combos.is_empty());
    }

    #[test]
    fn expand_meta_namespace_renders_unresolvable_references_empty() {
        // The doc promises the code's behavior: a missing row (no
        // sample-like binding at all — a rule that never fans out) renders
        // EVERY `{meta.<column>}` empty, never a literal token. The
        // execution-time residual-placeholder guard is what catches rules
        // that skip this pass entirely.
        let mut table = MetadataTable::new();
        let mut row = std::collections::HashMap::new();
        row.insert("endedness".to_string(), "SE".to_string());
        table.insert("S1".to_string(), row);

        let empty = WildcardValues::new();
        assert_eq!(
            expand_meta_namespace("reads/{meta.endedness}/x", &table, &empty),
            "reads//x",
            "no binding → empty, not a literal token"
        );
        let mut other = WildcardValues::new();
        other.insert("sample".to_string(), "S9".to_string());
        assert_eq!(
            expand_meta_namespace("{meta.endedness}", &table, &other),
            "",
            "unknown sample → empty"
        );
        let mut known = WildcardValues::new();
        known.insert("sample".to_string(), "S1".to_string());
        assert_eq!(
            expand_meta_namespace("{meta.endedness}", &table, &known),
            "SE"
        );
        assert_eq!(
            expand_meta_namespace("{meta.absent}", &table, &known),
            "",
            "known sample, unknown column → empty"
        );
    }
}
